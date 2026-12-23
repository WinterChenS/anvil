//! Per-channel inbound engine: allowlist, dedup, per-peer serial queues and
//! final-text replies.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::thread;

use anvil_catalog::channel::ChannelRecord;
use anvil_session::model::ContextRef;
use serde_json::Value;

use crate::channels::dingtalk::protocol::{InboundMessage, PeerKind, parse_robot_payload};
use crate::channels::split::{DEFAULT_MAX_CHARS, split_text};

/// Reply sent to a direct-chat sender who is not in `allowedStaffIds`.
pub const DENIED_TEXT: &str = "你不在允许名单中，无法使用这个机器人。";
/// Phase one only understands text and audio transcription; media is rejected.
pub const UNSUPPORTED_MEDIA_TEXT: &str = "当前只支持文字消息。";
/// Fallback when a completed turn produced no assistant text.
pub const EMPTY_REPLY_TEXT: &str = "（模型没有返回文字内容）";

/// Persistent dedup store for channel events (`msgId`).
pub trait ChannelEvents: Send + Sync {
    fn mark_seen(&self, channel_id: &str, event_key: &str, at: &str) -> Result<bool, String>;
}

/// Session mapping and turn execution for one peer.
pub trait ChannelSessions: Send + Sync {
    fn ensure_session(
        &self,
        channel: &ChannelRecord,
        inbound: &InboundMessage,
    ) -> Result<String, String>;

    fn run_turn(
        &self,
        session_id: &str,
        text: &str,
        context: &[ContextRef],
        permission: &str,
    ) -> Result<String, String>;
}

/// Outbound reply transport (DingTalk API in production).
pub trait ChannelReplier: Send + Sync {
    fn reply(&self, peer_kind: PeerKind, peer_key: &str, text: &str) -> Result<(), String>;
}

/// Non-blocking entry point handed to the Stream reader loop.
pub trait InboundSink: Send + Sync {
    fn dispatch_payload(&self, payload: &Value);
}

enum Job {
    Denied {
        peer_kind: PeerKind,
        peer_key: String,
    },
    Message {
        inbound: InboundMessage,
    },
}

struct EngineInner {
    channel: ChannelRecord,
    events: Arc<dyn ChannelEvents>,
    sessions: Arc<dyn ChannelSessions>,
    replier: Arc<dyn ChannelReplier>,
    clock: Arc<dyn Fn() -> String + Send + Sync>,
    queues: Mutex<HashMap<String, VecDeque<Job>>>,
}

/// One channel's inbound processor. `dispatch_payload` filters, dedups and
/// enqueues per peer; workers execute turns without holding the queue lock.
pub struct ChannelEngine {
    inner: Arc<EngineInner>,
}

impl ChannelEngine {
    pub fn new(
        channel: ChannelRecord,
        events: Arc<dyn ChannelEvents>,
        sessions: Arc<dyn ChannelSessions>,
        replier: Arc<dyn ChannelReplier>,
        clock: Arc<dyn Fn() -> String + Send + Sync>,
    ) -> Self {
        Self {
            inner: Arc::new(EngineInner {
                channel,
                events,
                sessions,
                replier,
                clock,
                queues: Mutex::new(HashMap::new()),
            }),
        }
    }
}

impl InboundSink for ChannelEngine {
    fn dispatch_payload(&self, payload: &Value) {
        EngineInner::dispatch_payload(&self.inner, payload);
    }
}

impl EngineInner {
    fn dispatch_payload(self: &Arc<Self>, payload: &Value) {
        let Some(inbound) = parse_robot_payload(payload) else {
            return;
        };
        let allowed_staff = self.channel.allowed_staff_ids();
        let staff_ok = !inbound.sender_staff_id.trim().is_empty()
            && allowed_staff
                .iter()
                .any(|id| id == inbound.sender_staff_id.trim());
        match inbound.peer_kind {
            PeerKind::Direct => {
                if !staff_ok {
                    if !self.record_seen(&inbound.msg_id) {
                        return;
                    }
                    self.enqueue(
                        inbound.peer_key.clone(),
                        Job::Denied {
                            peer_kind: inbound.peer_kind,
                            peer_key: inbound.peer_key,
                        },
                    );
                    return;
                }
            }
            PeerKind::Group => {
                let group_ok = self
                    .channel
                    .allowed_group_ids()
                    .iter()
                    .any(|id| id == inbound.conversation_id.trim());
                if !group_ok || !staff_ok {
                    // Group chats are dropped silently to avoid spamming a
                    // conversation the bot is not allowed to serve.
                    return;
                }
            }
        }
        if !self.record_seen(&inbound.msg_id) {
            return;
        }
        let peer_key = inbound.peer_key.clone();
        self.enqueue(peer_key, Job::Message { inbound });
    }

    /// Returns true when the event is new (or dedup failed and the message must
    /// still be processed). Logs dedup failures without swallowing user text.
    fn record_seen(&self, msg_id: &str) -> bool {
        let now = (self.clock)();
        match self.events.mark_seen(&self.channel.id, msg_id, &now) {
            Ok(false) => false,
            Ok(true) => true,
            Err(error) => {
                eprintln!(
                    "anvil: channel {}: dedup unavailable: {error}",
                    self.channel.id
                );
                true
            }
        }
    }

    fn enqueue(self: &Arc<Self>, peer_key: String, job: Job) {
        let spawn_peer = {
            let mut queues = self
                .queues
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(queue) = queues.get_mut(&peer_key) {
                queue.push_back(job);
                None
            } else {
                let mut queue = VecDeque::new();
                queue.push_back(job);
                queues.insert(peer_key.clone(), queue);
                Some(peer_key.clone())
            }
        };
        let Some(peer_key) = spawn_peer else {
            return;
        };
        let worker_key = peer_key.clone();
        let inner = Arc::clone(self);
        let name_key: String = worker_key
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let result = thread::Builder::new()
            .name(format!("anvil-channel-peer-{name_key}"))
            .spawn(move || inner.run_worker(worker_key));
        if let Err(error) = result {
            eprintln!(
                "anvil: channel {}: failed to spawn peer worker: {error}",
                self.channel.id
            );
            let mut queues = self
                .queues
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            queues.remove(&peer_key);
        }
    }

    fn run_worker(self: Arc<Self>, peer_key: String) {
        loop {
            let job = {
                let mut queues = self
                    .queues
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                match queues.get_mut(&peer_key) {
                    Some(queue) => match queue.pop_front() {
                        Some(job) => Some(job),
                        None => {
                            queues.remove(&peer_key);
                            None
                        }
                    },
                    None => None,
                }
            };
            let Some(job) = job else {
                return;
            };
            self.handle_job(job);
        }
    }

    fn handle_job(&self, job: Job) {
        match job {
            Job::Denied {
                peer_kind,
                peer_key,
            } => {
                self.reply_logged(peer_kind, &peer_key, DENIED_TEXT);
            }
            Job::Message { inbound } => self.handle_message(inbound),
        }
    }

    fn handle_message(&self, inbound: InboundMessage) {
        let peer_kind = inbound.peer_kind;
        let peer_key = inbound.peer_key.clone();
        if !inbound.media.is_empty() {
            // Phase one has no attachment download; reject media explicitly.
            self.reply_logged(peer_kind, &peer_key, UNSUPPORTED_MEDIA_TEXT);
            return;
        }
        if inbound.text.trim().is_empty() {
            return;
        }
        let session_id = match self.sessions.ensure_session(&self.channel, &inbound) {
            Ok(session_id) => session_id,
            Err(error) => {
                self.reply_logged(peer_kind, &peer_key, &format!("这条没跑成功：{error}"));
                return;
            }
        };
        let reply =
            match self
                .sessions
                .run_turn(&session_id, &inbound.text, &[], self.channel.permission())
            {
                Ok(reply) => reply,
                Err(error) => {
                    self.reply_logged(peer_kind, &peer_key, &format!("这条没跑成功：{error}"));
                    return;
                }
            };
        let reply = if reply.trim().is_empty() {
            EMPTY_REPLY_TEXT.to_string()
        } else {
            reply
        };
        for part in split_text(&reply, DEFAULT_MAX_CHARS) {
            self.reply_logged(peer_kind, &peer_key, &part);
        }
    }

    fn reply_logged(&self, peer_kind: PeerKind, peer_key: &str, text: &str) {
        if let Err(error) = self.replier.reply(peer_kind, peer_key, text) {
            eprintln!(
                "anvil: channel {}: reply to {peer_key} failed: {error}",
                self.channel.id
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anvil_catalog::channel::ChannelRecord;
    use anvil_session::model::ContextRef;
    use serde_json::{Map, Value, json};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct Reply {
        kind: PeerKind,
        peer: String,
        text: String,
    }

    struct FakeReplier {
        tx: Mutex<mpsc::Sender<Reply>>,
    }

    impl ChannelReplier for FakeReplier {
        fn reply(&self, peer_kind: PeerKind, peer_key: &str, text: &str) -> Result<(), String> {
            self.tx
                .lock()
                .unwrap()
                .send(Reply {
                    kind: peer_kind,
                    peer: peer_key.to_string(),
                    text: text.to_string(),
                })
                .map_err(|error| error.to_string())
        }
    }

    fn fake_replier() -> (Arc<FakeReplier>, mpsc::Receiver<Reply>) {
        let (tx, rx) = mpsc::channel();
        (Arc::new(FakeReplier { tx: Mutex::new(tx) }), rx)
    }

    #[derive(Default)]
    struct FakeEvents {
        seen: Mutex<std::collections::HashSet<String>>,
        calls: Mutex<Vec<(String, String, String)>>,
        fail: AtomicBool,
    }

    impl ChannelEvents for FakeEvents {
        fn mark_seen(&self, channel_id: &str, event_key: &str, at: &str) -> Result<bool, String> {
            if self.fail.load(Ordering::SeqCst) {
                return Err("db down".to_string());
            }
            self.calls.lock().unwrap().push((
                channel_id.to_string(),
                event_key.to_string(),
                at.to_string(),
            ));
            Ok(self.seen.lock().unwrap().insert(event_key.to_string()))
        }
    }

    type EnsureFn =
        Box<dyn Fn(&ChannelRecord, &InboundMessage) -> Result<String, String> + Send + Sync>;
    type RunFn =
        Box<dyn Fn(&str, &str, &[ContextRef], &str) -> Result<String, String> + Send + Sync>;

    struct FakeSessions {
        ensure: EnsureFn,
        run: RunFn,
        ensure_calls: Mutex<Vec<(String, String, String)>>,
        run_calls: Mutex<Vec<(String, String, String)>>,
    }

    impl FakeSessions {
        fn new<F>(run: F) -> Arc<Self>
        where
            F: Fn(&str, &str, &[ContextRef], &str) -> Result<String, String>
                + Send
                + Sync
                + 'static,
        {
            Arc::new(Self {
                ensure: Box::new(|_channel, inbound| Ok(format!("session-{}", inbound.peer_key))),
                run: Box::new(run),
                ensure_calls: Mutex::new(Vec::new()),
                run_calls: Mutex::new(Vec::new()),
            })
        }

        fn with_ensure<E, F>(ensure: E, run: F) -> Arc<Self>
        where
            E: Fn(&ChannelRecord, &InboundMessage) -> Result<String, String>
                + Send
                + Sync
                + 'static,
            F: Fn(&str, &str, &[ContextRef], &str) -> Result<String, String>
                + Send
                + Sync
                + 'static,
        {
            Arc::new(Self {
                ensure: Box::new(ensure),
                run: Box::new(run),
                ensure_calls: Mutex::new(Vec::new()),
                run_calls: Mutex::new(Vec::new()),
            })
        }

        fn ensure_count(&self) -> usize {
            self.ensure_calls.lock().unwrap().len()
        }

        fn run_count(&self) -> usize {
            self.run_calls.lock().unwrap().len()
        }
    }

    impl ChannelSessions for FakeSessions {
        fn ensure_session(
            &self,
            channel: &ChannelRecord,
            inbound: &InboundMessage,
        ) -> Result<String, String> {
            self.ensure_calls.lock().unwrap().push((
                channel.id.clone(),
                inbound.peer_key.clone(),
                inbound.peer_kind.as_str().to_string(),
            ));
            (self.ensure)(channel, inbound)
        }

        fn run_turn(
            &self,
            session_id: &str,
            text: &str,
            context: &[ContextRef],
            permission: &str,
        ) -> Result<String, String> {
            self.run_calls.lock().unwrap().push((
                session_id.to_string(),
                text.to_string(),
                permission.to_string(),
            ));
            (self.run)(session_id, text, context, permission)
        }
    }

    fn channel(staff: &str, groups: &str, permission: &str) -> ChannelRecord {
        let mut config = Map::new();
        config.insert("appKey".into(), Value::String("key".into()));
        config.insert("allowedStaffIds".into(), Value::String(staff.to_string()));
        config.insert("allowedGroupIds".into(), Value::String(groups.to_string()));
        config.insert("permission".into(), Value::String(permission.to_string()));
        ChannelRecord {
            id: "ch_1_0".to_string(),
            kind: anvil_catalog::channel::KIND_DINGTALK_BOT.to_string(),
            name: "测试渠道".to_string(),
            agent_id: "agent-1".to_string(),
            config,
            enabled: true,
            status: anvil_catalog::channel::STATUS_RUNNING.to_string(),
            last_error: None,
            last_connected_at: None,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-01T00:00:00Z".to_string(),
        }
    }

    fn fixed_clock() -> Arc<dyn Fn() -> String + Send + Sync> {
        Arc::new(|| "2026-01-01T00:00:00Z".to_string())
    }

    fn engine_with(
        channel: ChannelRecord,
        events: Arc<FakeEvents>,
        sessions: Arc<FakeSessions>,
        replier: Arc<FakeReplier>,
    ) -> ChannelEngine {
        ChannelEngine::new(channel, events, sessions, replier, fixed_clock())
    }

    fn direct_payload(msg_id: &str, staff: &str, text: &str) -> Value {
        json!({
            "conversationType": "1",
            "senderStaffId": staff,
            "senderId": format!("sid-{staff}"),
            "chatbotUserId": "bot",
            "senderNick": "张三",
            "conversationId": format!("cid-{staff}"),
            "msgId": msg_id,
            "robotCode": "robot",
            "msgtype": "text",
            "text": { "content": text }
        })
    }

    fn group_payload(msg_id: &str, staff: &str, conversation_id: &str, text: &str) -> Value {
        json!({
            "conversationType": "2",
            "senderStaffId": staff,
            "senderId": format!("sid-{staff}"),
            "chatbotUserId": "bot",
            "senderNick": "张三",
            "conversationId": conversation_id,
            "conversationTitle": "研发群",
            "msgId": msg_id,
            "robotCode": "robot",
            "msgtype": "text",
            "text": { "content": text }
        })
    }

    fn collect_replies(rx: &mpsc::Receiver<Reply>, count: usize) -> Vec<Reply> {
        let mut replies = Vec::with_capacity(count);
        for _ in 0..count {
            replies.push(
                rx.recv_timeout(Duration::from_secs(5))
                    .expect("expected a reply from worker"),
            );
        }
        replies
    }

    #[test]
    fn allowlisted_message_runs_one_session_then_replies_split_chunks() {
        let long = "好".repeat(2500);
        let long_clone = long.clone();
        let events = Arc::new(FakeEvents::default());
        let sessions =
            FakeSessions::new(move |_sid, _text, _context, _permission| Ok(long_clone.clone()));
        let (replier, rx) = fake_replier();
        let engine = engine_with(
            channel("staff-1", "", "readonly"),
            events,
            sessions.clone(),
            replier,
        );
        engine.dispatch_payload(&direct_payload("m1", "staff-1", "你好"));

        let expected = split_text(&long, DEFAULT_MAX_CHARS);
        assert!(expected.len() > 1);
        let replies = collect_replies(&rx, expected.len());
        assert_eq!(replies[0].kind, PeerKind::Direct);
        assert_eq!(replies[0].peer, "staff-1");
        assert!(
            replies[0]
                .text
                .starts_with(&format!("（1/{}）", replies.len()))
        );
        assert!(
            replies
                .iter()
                .all(|reply| reply.text.chars().count() <= 2000)
        );
        assert_eq!(
            replies
                .iter()
                .map(|reply| reply.text.clone())
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(sessions.ensure_count(), 1);
        assert_eq!(sessions.run_count(), 1);
        let run_calls = sessions.run_calls.lock().unwrap().clone();
        assert_eq!(
            run_calls[0],
            (
                "session-staff-1".to_string(),
                "你好".to_string(),
                "readonly".to_string()
            )
        );
    }

    #[test]
    fn non_allowlisted_direct_gets_denial_and_never_runs_session() {
        let events = Arc::new(FakeEvents::default());
        let sessions =
            FakeSessions::new(
                |_sid, _text, _context, _permission| Ok("should not run".to_string()),
            );
        let (replier, rx) = fake_replier();
        let engine = engine_with(
            channel("staff-ok", "", "readonly"),
            events,
            sessions.clone(),
            replier,
        );
        engine.dispatch_payload(&direct_payload("m1", "staff-bad", "你好"));

        let replies = collect_replies(&rx, 1);
        assert_eq!(replies[0].kind, PeerKind::Direct);
        assert_eq!(replies[0].peer, "staff-bad");
        assert_eq!(replies[0].text, DENIED_TEXT);
        assert_eq!(sessions.ensure_count(), 0);
        assert_eq!(sessions.run_count(), 0);
    }

    #[test]
    fn group_requires_both_group_and_sender_allowlists() {
        // Group not in allowedGroupIds: drop silently.
        let events = Arc::new(FakeEvents::default());
        let sessions = FakeSessions::new(|_sid, _text, _context, _permission| Ok("ok".to_string()));
        let (replier, rx) = fake_replier();
        let engine = engine_with(
            channel("staff-1", "", "readonly"),
            events.clone(),
            sessions.clone(),
            replier,
        );
        engine.dispatch_payload(&group_payload("m1", "staff-1", "cid-1", "hi"));
        assert!(rx.try_recv().is_err());
        assert_eq!(sessions.ensure_count(), 0);
        assert_eq!(sessions.run_count(), 0);
        assert!(events.calls.lock().unwrap().is_empty());

        // Group allowed but sender not in allowedStaffIds: drop silently.
        let events = Arc::new(FakeEvents::default());
        let sessions = FakeSessions::new(|_sid, _text, _context, _permission| Ok("ok".to_string()));
        let (replier, rx) = fake_replier();
        let engine = engine_with(
            channel("staff-1", "cid-1", "readonly"),
            events.clone(),
            sessions.clone(),
            replier,
        );
        engine.dispatch_payload(&group_payload("m2", "staff-2", "cid-1", "hi"));
        assert!(rx.try_recv().is_err());
        assert_eq!(sessions.ensure_count(), 0);
        assert_eq!(sessions.run_count(), 0);
        assert!(events.calls.lock().unwrap().is_empty());

        // Both group and sender allowlisted: run and reply to conversation.
        let events = Arc::new(FakeEvents::default());
        let sessions =
            FakeSessions::new(|_sid, text, _context, _permission| Ok(format!("echo {text}")));
        let (replier, rx) = fake_replier();
        let engine = engine_with(
            channel("staff-1\nstaff-2", "cid-1", "readonly"),
            events.clone(),
            sessions.clone(),
            replier,
        );
        engine.dispatch_payload(&group_payload("m3", "staff-1", "cid-1", "hi"));
        let replies = collect_replies(&rx, 1);
        assert_eq!(replies[0].kind, PeerKind::Group);
        assert_eq!(replies[0].peer, "cid-1");
        assert_eq!(replies[0].text, "echo hi");
        assert_eq!(sessions.ensure_count(), 1);
        assert_eq!(sessions.run_count(), 1);
        assert_eq!(events.calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn duplicate_msg_id_is_dropped_and_same_peer_runs_serially() {
        // First message is blocked inside run_turn; duplicate msgId is dropped;
        // a third distinct message queues behind the first on the same peer.
        let gate_state = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let (entered_tx, entered_rx) = mpsc::channel::<String>();
        let gate_run = Arc::clone(&gate_state);
        let sessions = FakeSessions::new(move |_sid, text, _context, _permission| {
            let _ = entered_tx.send(text.to_string());
            if text == "first" {
                let (lock, cv) = &*gate_run;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = cv.wait(released).unwrap();
                }
            }
            Ok(format!("reply-{text}"))
        });
        let events = Arc::new(FakeEvents::default());
        let (replier, rx) = fake_replier();
        let engine = engine_with(
            channel("staff-1", "", "readonly"),
            events,
            sessions.clone(),
            replier,
        );

        engine.dispatch_payload(&direct_payload("m1", "staff-1", "first"));
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            "first"
        );
        // Duplicate msgId must not start another session run.
        engine.dispatch_payload(&direct_payload("m1", "staff-1", "first"));
        // Same peer, new msgId: queued behind the blocked first turn.
        engine.dispatch_payload(&direct_payload("m2", "staff-1", "second"));
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_millis(200)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        assert_eq!(sessions.run_count(), 1);

        {
            let (lock, cv) = &*gate_state;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            "second"
        );
        let replies = collect_replies(&rx, 2);
        assert_eq!(
            replies
                .iter()
                .map(|reply| reply.text.as_str())
                .collect::<Vec<_>>(),
            vec!["reply-first", "reply-second"]
        );
        assert_eq!(
            sessions
                .run_calls
                .lock()
                .unwrap()
                .iter()
                .map(|(_, text, _)| text.as_str())
                .collect::<Vec<_>>(),
            vec!["first", "second"]
        );
        assert_eq!(sessions.run_count(), 2);
    }

    #[test]
    fn different_peers_do_not_block_each_other() {
        let gate_state = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let (entered_tx, entered_rx) = mpsc::channel::<String>();
        let gate_run = Arc::clone(&gate_state);
        let sessions = FakeSessions::new(move |_sid, text, _context, _permission| {
            let _ = entered_tx.send(text.to_string());
            if text == "slow" {
                let (lock, cv) = &*gate_run;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = cv.wait(released).unwrap();
                }
            }
            Ok(format!("reply-{text}"))
        });
        let events = Arc::new(FakeEvents::default());
        let (replier, rx) = fake_replier();
        let engine = engine_with(
            channel("staff-1,staff-2", "", "readonly"),
            events,
            sessions.clone(),
            replier,
        );

        engine.dispatch_payload(&direct_payload("m1", "staff-1", "slow"));
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            "slow"
        );
        engine.dispatch_payload(&direct_payload("m2", "staff-2", "fast"));
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            "fast"
        );
        let fast_reply = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(fast_reply.peer, "staff-2");
        assert_eq!(fast_reply.text, "reply-fast");

        {
            let (lock, cv) = &*gate_state;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        let slow_reply = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(slow_reply.peer, "staff-1");
        assert_eq!(slow_reply.text, "reply-slow");
        assert_eq!(sessions.run_count(), 2);
    }

    #[test]
    fn media_and_run_error_reply_without_panicking() {
        let events = Arc::new(FakeEvents::default());
        let sessions = FakeSessions::new(|_sid, text, _context, _permission| match text {
            "boom" => Err("模型超时".to_string()),
            "empty" => Ok("   ".to_string()),
            other => Ok(format!("echo {other}")),
        });
        let (replier, rx) = fake_replier();
        let engine = engine_with(
            channel("staff-1", "", "readonly"),
            events,
            sessions.clone(),
            replier,
        );

        // Phase one rejects media with a readable message and never opens a session.
        let media = json!({
            "conversationType": "1",
            "senderStaffId": "staff-1",
            "senderId": "sid-staff-1",
            "chatbotUserId": "bot",
            "senderNick": "张三",
            "conversationId": "cid-staff-1",
            "msgId": "m-media",
            "msgtype": "picture",
            "content": { "downloadCode": "dc", "pictureDownloadCode": "pc" }
        });
        engine.dispatch_payload(&media);
        let replies = collect_replies(&rx, 1);
        assert_eq!(replies[0].text, UNSUPPORTED_MEDIA_TEXT);
        assert_eq!(sessions.ensure_count(), 0);
        assert_eq!(sessions.run_count(), 0);

        engine.dispatch_payload(&direct_payload("m-boom", "staff-1", "boom"));
        engine.dispatch_payload(&direct_payload("m-empty", "staff-1", "empty"));
        let replies = collect_replies(&rx, 2);
        assert!(replies[0].text.contains("这条没跑成功"));
        assert!(replies[0].text.contains("模型超时"));
        assert_eq!(replies[1].text, EMPTY_REPLY_TEXT);
    }

    #[test]
    fn ensure_session_failure_replies_with_readable_error() {
        let events = Arc::new(FakeEvents::default());
        let sessions = FakeSessions::with_ensure(
            |_channel, _inbound| Err("没有这个 Agent".to_string()),
            |_sid, _text, _context, _permission| Ok("unused".to_string()),
        );
        let (replier, rx) = fake_replier();
        let engine = engine_with(
            channel("staff-1", "", "readonly"),
            events,
            sessions.clone(),
            replier,
        );
        engine.dispatch_payload(&direct_payload("m1", "staff-1", "hi"));
        let replies = collect_replies(&rx, 1);
        assert!(replies[0].text.contains("这条没跑成功"));
        assert!(replies[0].text.contains("没有这个 Agent"));
        assert_eq!(sessions.run_count(), 0);
    }

    #[test]
    fn dedup_failure_does_not_swallow_message() {
        let events = Arc::new(FakeEvents::default());
        events.fail.store(true, Ordering::SeqCst);
        let sessions =
            FakeSessions::new(|_sid, text, _context, _permission| Ok(format!("echo {text}")));
        let (replier, rx) = fake_replier();
        let engine = engine_with(
            channel("staff-1", "", "readonly"),
            events,
            sessions.clone(),
            replier,
        );
        engine.dispatch_payload(&direct_payload("m1", "staff-1", "hi"));
        let replies = collect_replies(&rx, 1);
        assert_eq!(replies[0].text, "echo hi");
        assert_eq!(sessions.run_count(), 1);
    }
}
