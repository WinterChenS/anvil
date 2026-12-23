//! Per-channel inbound engine: allowlist, dedup, per-peer serial queues and
//! final-text replies.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use anvil_catalog::channel::ChannelRecord;
use anvil_session::model::ContextRef;
use serde_json::Value;

use crate::channels::dingtalk::protocol::{InboundMessage, PeerKind, parse_robot_payload};
use crate::channels::split::{DEFAULT_MAX_CHARS, split_text};

/// Reply sent to a direct-chat sender who is not in `allowedStaffIds`.
pub const DENIED_TEXT: &str = "你不在允许名单中，无法使用这个机器人。";
/// Legacy phase-one media rejection text, kept for compatibility.
pub const UNSUPPORTED_MEDIA_TEXT: &str = "当前只支持文字消息。";
/// Fallback when a completed turn produced no assistant text.
pub const EMPTY_REPLY_TEXT: &str = "（模型没有返回文字内容）";
/// Prompt used when the user sent only attachments without text.
pub const ATTACHMENT_ONLY_TEXT: &str = "请查看附件";
/// Prefix for readable attachment failures.
pub const ATTACHMENTS_FAILED_PREFIX: &str = "附件处理失败：";

/// Final assistant text plus channel-workspace files produced by a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnReply {
    pub text: String,
    pub files: Vec<PathBuf>,
}

/// Persistent dedup store for channel events (`msgId`).
pub trait ChannelEvents: Send + Sync {
    fn mark_seen(&self, channel_id: &str, event_key: &str, at: &str) -> Result<bool, String>;
}

/// Session mapping and turn execution for one peer.
pub trait ChannelSessions: Send + Sync {
    /// Permission passed to every channel turn. Explicit channel overrides
    /// (`readonly` / `full`) win; `inherit` resolves to the bound agent's own
    /// permission in the production bridge.
    fn permission(&self, channel: &ChannelRecord) -> String {
        channel.permission().to_string()
    }

    fn ensure_session(
        &self,
        channel: &ChannelRecord,
        inbound: &InboundMessage,
    ) -> Result<String, String>;

    /// Download and persist inbound media as session context references.
    fn attachments(
        &self,
        _channel: &ChannelRecord,
        _inbound: &InboundMessage,
    ) -> Result<Vec<ContextRef>, String> {
        Ok(Vec::new())
    }

    fn run_turn(
        &self,
        session_id: &str,
        text: &str,
        context: &[ContextRef],
        permission: &str,
    ) -> Result<TurnReply, String>;

    /// Inject text (and optional context references) into the turn that is
    /// currently streaming for `session_id`. `Ok(true)` means the live turn
    /// accepted it; `Ok(false)` means there was nothing to steer and the caller
    /// must fall back to the serial queue.
    fn steer(
        &self,
        _session_id: &str,
        _text: &str,
        _context: &[ContextRef],
    ) -> Result<bool, String> {
        Ok(false)
    }
}

/// Outbound reply transport (DingTalk API in production).
pub trait ChannelReplier: Send + Sync {
    fn reply(&self, peer_kind: PeerKind, peer_key: &str, text: &str) -> Result<(), String>;

    fn send_file(&self, _peer_kind: PeerKind, _peer_key: &str, _file: &Path) -> Result<(), String> {
        Err("当前渠道不支持发送文件".to_string())
    }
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
    /// peer_key -> session_id for a turn that is currently inside `run_turn`.
    active: Mutex<HashMap<String, String>>,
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
                active: Mutex::new(HashMap::new()),
            }),
        }
    }
}

impl InboundSink for ChannelEngine {
    fn dispatch_payload(&self, payload: &Value) {
        EngineInner::dispatch_payload(&self.inner, payload);
    }
}

fn object_keys(value: &Value) -> String {
    let Some(object) = value.as_object() else {
        return String::new();
    };
    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    keys.join(",")
}

fn truncate_log_value(value: &str) -> String {
    const MAX_CHARS: usize = 80;
    let mut out: String = value.chars().take(MAX_CHARS).collect();
    if value.chars().count() > MAX_CHARS {
        out.push_str("...");
    }
    out
}

/// Structural summary of an unparsed payload for diagnostics. Never prints
/// message text, download codes or credentials.
fn describe_payload(payload: &Value) -> String {
    let parsed_content: Option<Value> = match payload.get("content") {
        Some(Value::String(raw)) => serde_json::from_str::<Value>(raw.trim())
            .ok()
            .filter(Value::is_object),
        _ => None,
    };
    let content_view: Option<&Value> = payload
        .get("content")
        .filter(|value| value.is_object())
        .or(parsed_content.as_ref());
    let field = |key: &str| -> Option<&Value> {
        payload
            .get(key)
            .or_else(|| content_view.and_then(|content| content.get(key)))
    };
    let field_label = |key: &str| -> String {
        match field(key) {
            None | Some(Value::Null) => "missing".to_string(),
            Some(Value::String(text)) => {
                format!("\"{}\"", truncate_log_value(text.trim()))
            }
            Some(Value::Number(number)) => number.to_string(),
            Some(Value::Bool(flag)) => flag.to_string(),
            Some(Value::Array(items)) => format!("array(len={})", items.len()),
            Some(Value::Object(object)) => format!("object(keys=[{}])", object_keys(&Value::Object(object.clone()))),
        }
    };
    let msg_id_state = match field("msgId") {
        None | Some(Value::Null) => "missing",
        Some(Value::String(text)) if text.trim().is_empty() => "empty",
        Some(_) => "present",
    };
    let msg_type = field("msgtype").or_else(|| field("msgType"));
    let msg_type_label = match msg_type {
        None | Some(Value::Null) => "missing".to_string(),
        Some(Value::String(text)) => format!("\"{}\"", truncate_log_value(text.trim())),
        Some(other) => format!("{}", other.get("type").map(Value::to_string).unwrap_or_default()),
    };
    let content_label = match payload.get("content") {
        None | Some(Value::Null) => "missing".to_string(),
        Some(Value::Object(object)) => {
            let value = Value::Object(object.clone());
            format!("object(keys=[{}])", object_keys(&value))
        }
        Some(Value::String(raw)) => {
            let len = raw.chars().count();
            match parsed_content.as_ref() {
                Some(parsed) => format!("string(len={len},json_keys=[{}])", object_keys(parsed)),
                None => format!("string(len={len})"),
            }
        }
        Some(Value::Array(items)) => format!("array(len={})", items.len()),
        Some(Value::Number(number)) => format!("number({number})"),
        Some(Value::Bool(flag)) => format!("bool({flag})"),
    };
    format!(
        "keys=[{}] msgId={} msgtype={} conversationType={} content={}",
        object_keys(payload),
        msg_id_state,
        msg_type_label,
        field_label("conversationType"),
        content_label
    )
}

fn thread_key(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn follow_up_text(inbound: &InboundMessage) -> String {
    if inbound.text.trim().is_empty() {
        ATTACHMENT_ONLY_TEXT.to_string()
    } else {
        inbound.text.clone()
    }
}

impl EngineInner {
    fn dispatch_payload(self: &Arc<Self>, payload: &Value) {
        let Some(inbound) = parse_robot_payload(payload) else {
            eprintln!(
                "anvil: channel {}: dropped unparsed robot payload: {}",
                self.channel.id,
                describe_payload(payload)
            );
            return;
        };
        if !inbound.media.is_empty() {
            let kinds: Vec<&str> = inbound
                .media
                .iter()
                .map(|media| match media.kind {
                    crate::channels::dingtalk::protocol::InboundMediaKind::Image => "image",
                    crate::channels::dingtalk::protocol::InboundMediaKind::File => "file",
                    crate::channels::dingtalk::protocol::InboundMediaKind::Video => "video",
                })
                .collect();
            eprintln!(
                "anvil: channel {}: inbound media msg {} count={} kinds=[{}]",
                self.channel.id,
                inbound.msg_id,
                inbound.media.len(),
                kinds.join(",")
            );
        }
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
        // Same-peer follow-ups can join a turn that is already running instead
        // of waiting behind it in the serial queue. Text-only follow-ups steer
        // synchronously; media follow-ups download and save attachments on a
        // worker thread so the Stream read loop stays non-blocking, then steer
        // the active turn with the saved references.
        if let Some(session_id) = self.active_session(&peer_key) {
            if self.try_steer_follow_up(&peer_key, session_id, &inbound) {
                return;
            }
        }
        self.enqueue(peer_key, Job::Message { inbound });
    }

    fn try_steer_follow_up(
        self: &Arc<Self>,
        peer_key: &str,
        session_id: String,
        inbound: &InboundMessage,
    ) -> bool {
        if inbound.media.is_empty() {
            if inbound.text.trim().is_empty() {
                return false;
            }
            return self.steer_now(peer_key, &session_id, &inbound.text, &[]);
        }
        let worker_inbound = inbound.clone();
        let worker_peer = peer_key.to_string();
        let inner = Arc::clone(self);
        let name_key = thread_key(&worker_peer);
        let spawned = thread::Builder::new()
            .name(format!("anvil-channel-steer-{name_key}"))
            .spawn(move || inner.run_media_steer(worker_peer, session_id, worker_inbound));
        match spawned {
            Ok(_) => true,
            Err(error) => {
                eprintln!(
                    "anvil: channel {}: failed to spawn media steer worker: {error}",
                    self.channel.id
                );
                false
            }
        }
    }

    fn steer_now(
        &self,
        peer_key: &str,
        session_id: &str,
        text: &str,
        context: &[ContextRef],
    ) -> bool {
        match self.sessions.steer(session_id, text, context) {
            Ok(true) => true,
            Ok(false) => false,
            Err(error) => {
                eprintln!(
                    "anvil: channel {}: steer to {peer_key} failed: {error}",
                    self.channel.id
                );
                false
            }
        }
    }

    fn run_media_steer(
        self: Arc<Self>,
        peer_key: String,
        session_id: String,
        inbound: InboundMessage,
    ) {
        let msg_id = inbound.msg_id.clone();
        let refs = match self.sessions.attachments(&self.channel, &inbound) {
            Ok(refs) => refs,
            Err(error) => {
                eprintln!(
                    "anvil: channel {}: media follow-up msg {msg_id} attachments failed while steering: {error}; falling back to queue",
                    self.channel.id
                );
                self.enqueue(peer_key, Job::Message { inbound });
                return;
            }
        };
        let text = follow_up_text(&inbound);
        if !self.steer_now(&peer_key, &session_id, &text, &refs) {
            eprintln!(
                "anvil: channel {}: media follow-up msg {msg_id} could not join active turn; falling back to queue",
                self.channel.id
            );
            self.enqueue(peer_key, Job::Message { inbound });
        }
    }

    fn active_session(&self, peer_key: &str) -> Option<String> {
        self.active
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(peer_key)
            .cloned()
    }

    fn mark_active(&self, peer_key: &str, session_id: &str) {
        self.active
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(peer_key.to_string(), session_id.to_string());
    }

    fn clear_active(&self, peer_key: &str, session_id: &str) {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if active.get(peer_key).map(String::as_str) == Some(session_id) {
            active.remove(peer_key);
        }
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
        let name_key = thread_key(&worker_key);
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
        let has_media = !inbound.media.is_empty();
        let has_text = !inbound.text.trim().is_empty();
        if !has_media && !has_text {
            return;
        }
        let session_id = match self.sessions.ensure_session(&self.channel, &inbound) {
            Ok(session_id) => session_id,
            Err(error) => {
                eprintln!(
                    "anvil: channel {}: session setup failed for msg {}: {error}",
                    self.channel.id, inbound.msg_id
                );
                self.reply_logged(peer_kind, &peer_key, &format!("这条没跑成功：{error}"));
                return;
            }
        };
        let refs = if has_media {
            match self.sessions.attachments(&self.channel, &inbound) {
                Ok(refs) => refs,
                Err(error) => {
                    eprintln!(
                        "anvil: channel {}: attachments failed for msg {} (media={}, text={}): {error}",
                        self.channel.id,
                        inbound.msg_id,
                        inbound.media.len(),
                        has_text
                    );
                    if !has_text {
                        self.reply_logged(
                            peer_kind,
                            &peer_key,
                            &format!("{ATTACHMENTS_FAILED_PREFIX}{error}"),
                        );
                        return;
                    }
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        let text = if has_text {
            inbound.text.clone()
        } else if !refs.is_empty() {
            ATTACHMENT_ONLY_TEXT.to_string()
        } else {
            return;
        };
        let turn_result = {
            let permission = self.sessions.permission(&self.channel);
            self.mark_active(&peer_key, &session_id);
            let turn = self
                .sessions
                .run_turn(&session_id, &text, &refs, &permission);
            self.clear_active(&peer_key, &session_id);
            turn
        };
        let turn = match turn_result {
            Ok(turn) => turn,
            Err(error) => {
                eprintln!(
                    "anvil: channel {}: turn failed for msg {}: {error}",
                    self.channel.id, inbound.msg_id
                );
                self.reply_logged(peer_kind, &peer_key, &format!("这条没跑成功：{error}"));
                return;
            }
        };
        let reply = if turn.text.trim().is_empty() {
            EMPTY_REPLY_TEXT.to_string()
        } else {
            turn.text
        };
        for part in split_text(&reply, DEFAULT_MAX_CHARS) {
            self.reply_logged(peer_kind, &peer_key, &part);
        }
        for file in turn.files {
            if let Err(error) = self.replier.send_file(peer_kind, &peer_key, &file) {
                eprintln!(
                    "anvil: channel {}: send file {} to {peer_key} failed: {error}",
                    self.channel.id,
                    file.display()
                );
            }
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
    use anvil_session::model::{ContextKind, ContextRef};
    use serde_json::{Map, Value, json};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct Reply {
        kind: PeerKind,
        peer: String,
        text: String,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Sent {
        Text {
            kind: PeerKind,
            peer: String,
            text: String,
        },
        File {
            kind: PeerKind,
            peer: String,
            path: PathBuf,
        },
    }

    struct FakeReplier {
        tx: Mutex<mpsc::Sender<Reply>>,
        sent: Mutex<Vec<Sent>>,
        fail_files: Mutex<Vec<PathBuf>>,
    }

    impl FakeReplier {
        fn sent(&self) -> Vec<Sent> {
            self.sent.lock().unwrap().clone()
        }

        fn fail_file(&self, path: &std::path::Path) {
            self.fail_files.lock().unwrap().push(path.to_path_buf());
        }
    }

    impl ChannelReplier for FakeReplier {
        fn reply(&self, peer_kind: PeerKind, peer_key: &str, text: &str) -> Result<(), String> {
            self.sent.lock().unwrap().push(Sent::Text {
                kind: peer_kind,
                peer: peer_key.to_string(),
                text: text.to_string(),
            });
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

        fn send_file(
            &self,
            peer_kind: PeerKind,
            peer_key: &str,
            file: &std::path::Path,
        ) -> Result<(), String> {
            self.sent.lock().unwrap().push(Sent::File {
                kind: peer_kind,
                peer: peer_key.to_string(),
                path: file.to_path_buf(),
            });
            if self
                .fail_files
                .lock()
                .unwrap()
                .iter()
                .any(|path| path == file)
            {
                return Err("模拟上传失败".to_string());
            }
            Ok(())
        }
    }

    fn fake_replier() -> (Arc<FakeReplier>, mpsc::Receiver<Reply>) {
        let (tx, rx) = mpsc::channel();
        (
            Arc::new(FakeReplier {
                tx: Mutex::new(tx),
                sent: Mutex::new(Vec::new()),
                fail_files: Mutex::new(Vec::new()),
            }),
            rx,
        )
    }

    fn text_reply(text: impl Into<String>) -> TurnReply {
        TurnReply {
            text: text.into(),
            files: Vec::new(),
        }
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
    type AttachmentsFn = Box<
        dyn Fn(&ChannelRecord, &InboundMessage) -> Result<Vec<ContextRef>, String> + Send + Sync,
    >;
    type RunFn =
        Box<dyn Fn(&str, &str, &[ContextRef], &str) -> Result<TurnReply, String> + Send + Sync>;
    type SteerFn =
        Box<dyn Fn(&str, &str, &[ContextRef]) -> Result<bool, String> + Send + Sync>;

    struct FakeSessions {
        ensure: EnsureFn,
        attachments: AttachmentsFn,
        run: RunFn,
        steer: SteerFn,
        ensure_calls: Mutex<Vec<(String, String, String)>>,
        attachment_calls: Mutex<Vec<(String, String)>>,
        run_calls: Mutex<Vec<(String, String, String)>>,
        run_contexts: Mutex<Vec<Vec<ContextRef>>>,
        steer_calls: Mutex<Vec<(String, String, Vec<ContextRef>)>>,
        permission: Mutex<Option<String>>,
    }

    impl FakeSessions {
        fn with_all<E, A, F>(ensure: E, attachments: A, run: F) -> Arc<Self>
        where
            E: Fn(&ChannelRecord, &InboundMessage) -> Result<String, String>
                + Send
                + Sync
                + 'static,
            A: Fn(&ChannelRecord, &InboundMessage) -> Result<Vec<ContextRef>, String>
                + Send
                + Sync
                + 'static,
            F: Fn(&str, &str, &[ContextRef], &str) -> Result<TurnReply, String>
                + Send
                + Sync
                + 'static,
        {
            Self::with_all_steer(ensure, attachments, run, |_sid, _text, _context| Ok(false))
        }

        fn with_all_steer<E, A, F, S>(
            ensure: E,
            attachments: A,
            run: F,
            steer: S,
        ) -> Arc<Self>
        where
            E: Fn(&ChannelRecord, &InboundMessage) -> Result<String, String>
                + Send
                + Sync
                + 'static,
            A: Fn(&ChannelRecord, &InboundMessage) -> Result<Vec<ContextRef>, String>
                + Send
                + Sync
                + 'static,
            F: Fn(&str, &str, &[ContextRef], &str) -> Result<TurnReply, String>
                + Send
                + Sync
                + 'static,
            S: Fn(&str, &str, &[ContextRef]) -> Result<bool, String> + Send + Sync + 'static,
        {
            Arc::new(Self {
                ensure: Box::new(ensure),
                attachments: Box::new(attachments),
                run: Box::new(run),
                steer: Box::new(steer),
                ensure_calls: Mutex::new(Vec::new()),
                attachment_calls: Mutex::new(Vec::new()),
                run_calls: Mutex::new(Vec::new()),
                run_contexts: Mutex::new(Vec::new()),
                steer_calls: Mutex::new(Vec::new()),
                permission: Mutex::new(None),
            })
        }

        fn with_steer<S, F>(steer: S, run: F) -> Arc<Self>
        where
            S: Fn(&str, &str, &[ContextRef]) -> Result<bool, String> + Send + Sync + 'static,
            F: Fn(&str, &str, &[ContextRef], &str) -> Result<TurnReply, String>
                + Send
                + Sync
                + 'static,
        {
            Self::with_all_steer(
                |_channel, inbound| Ok(format!("session-{}", inbound.peer_key)),
                |_channel, _inbound| Ok(Vec::new()),
                run,
                steer,
            )
        }

        fn new<F>(run: F) -> Arc<Self>
        where
            F: Fn(&str, &str, &[ContextRef], &str) -> Result<TurnReply, String>
                + Send
                + Sync
                + 'static,
        {
            Self::with_all(
                |_channel, inbound| Ok(format!("session-{}", inbound.peer_key)),
                |_channel, _inbound| Ok(Vec::new()),
                run,
            )
        }

        fn with_ensure<E, F>(ensure: E, run: F) -> Arc<Self>
        where
            E: Fn(&ChannelRecord, &InboundMessage) -> Result<String, String>
                + Send
                + Sync
                + 'static,
            F: Fn(&str, &str, &[ContextRef], &str) -> Result<TurnReply, String>
                + Send
                + Sync
                + 'static,
        {
            Self::with_all(ensure, |_channel, _inbound| Ok(Vec::new()), run)
        }

        fn with_attachments<A, F>(attachments: A, run: F) -> Arc<Self>
        where
            A: Fn(&ChannelRecord, &InboundMessage) -> Result<Vec<ContextRef>, String>
                + Send
                + Sync
                + 'static,
            F: Fn(&str, &str, &[ContextRef], &str) -> Result<TurnReply, String>
                + Send
                + Sync
                + 'static,
        {
            Self::with_all(
                |_channel, inbound| Ok(format!("session-{}", inbound.peer_key)),
                attachments,
                run,
            )
        }

        fn ensure_count(&self) -> usize {
            self.ensure_calls.lock().unwrap().len()
        }

        fn attachment_count(&self) -> usize {
            self.attachment_calls.lock().unwrap().len()
        }

        fn run_count(&self) -> usize {
            self.run_calls.lock().unwrap().len()
        }

        fn return_permission(&self, permission: &str) {
            *self.permission.lock().unwrap() = Some(permission.to_string());
        }
    }

    impl ChannelSessions for FakeSessions {
        fn permission(&self, channel: &ChannelRecord) -> String {
            self.permission
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| channel.permission().to_string())
        }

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

        fn attachments(
            &self,
            channel: &ChannelRecord,
            inbound: &InboundMessage,
        ) -> Result<Vec<ContextRef>, String> {
            self.attachment_calls
                .lock()
                .unwrap()
                .push((channel.id.clone(), inbound.msg_id.clone()));
            (self.attachments)(channel, inbound)
        }

        fn run_turn(
            &self,
            session_id: &str,
            text: &str,
            context: &[ContextRef],
            permission: &str,
        ) -> Result<TurnReply, String> {
            self.run_calls.lock().unwrap().push((
                session_id.to_string(),
                text.to_string(),
                permission.to_string(),
            ));
            self.run_contexts.lock().unwrap().push(context.to_vec());
            (self.run)(session_id, text, context, permission)
        }

        fn steer(
            &self,
            session_id: &str,
            text: &str,
            context: &[ContextRef],
        ) -> Result<bool, String> {
            self.steer_calls.lock().unwrap().push((
                session_id.to_string(),
                text.to_string(),
                context.to_vec(),
            ));
            (self.steer)(session_id, text, context)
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
        let sessions = FakeSessions::new(move |_sid, _text, _context, _permission| {
            Ok(text_reply(long_clone.clone()))
        });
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
        let sessions = FakeSessions::new(|_sid, _text, _context, _permission| {
            Ok(text_reply("should not run"))
        });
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
        let sessions = FakeSessions::new(|_sid, _text, _context, _permission| Ok(text_reply("ok")));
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
        let sessions = FakeSessions::new(|_sid, _text, _context, _permission| Ok(text_reply("ok")));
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
        let sessions = FakeSessions::new(|_sid, text, _context, _permission| {
            Ok(text_reply(format!("echo {text}")))
        });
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
            Ok(text_reply(format!("reply-{text}")))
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
            Ok(text_reply(format!("reply-{text}")))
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
        assert!(
            sessions.steer_calls.lock().unwrap().is_empty(),
            "a message from another peer must not steer the active peer's turn"
        );
    }

    #[test]
    fn follow_up_during_running_turn_steers_once_and_skips_second_turn() {
        let gate_state = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let (entered_tx, entered_rx) = mpsc::channel::<String>();
        let gate_run = Arc::clone(&gate_state);
        let sessions = FakeSessions::with_steer(
            |_sid, _text, _context| Ok(true),
            move |_sid, text, _context, _permission| {
                let _ = entered_tx.send(text.to_string());
                if text == "first" {
                    let (lock, cv) = &*gate_run;
                    let mut released = lock.lock().unwrap();
                    while !*released {
                        released = cv.wait(released).unwrap();
                    }
                }
                Ok(text_reply(format!("reply-{text}")))
            },
        );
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
        engine.dispatch_payload(&direct_payload("m2", "staff-1", "second"));

        wait_until(|| sessions.steer_calls.lock().unwrap().len() == 1);
        assert_eq!(
            sessions.steer_calls.lock().unwrap().clone(),
            vec![(
                "session-staff-1".to_string(),
                "second".to_string(),
                Vec::new()
            )]
        );
        assert_eq!(sessions.run_count(), 1);
        assert_eq!(sessions.ensure_count(), 1);
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_millis(200)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );

        {
            let (lock, cv) = &*gate_state;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        let replies = collect_replies(&rx, 1);
        assert_eq!(replies[0].text, "reply-first");
        assert_eq!(sessions.run_count(), 1);
        assert_eq!(sessions.ensure_count(), 1);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn steer_false_falls_back_to_serial_queue_and_runs_second_turn() {
        let gate_state = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let (entered_tx, entered_rx) = mpsc::channel::<String>();
        let gate_run = Arc::clone(&gate_state);
        let sessions = FakeSessions::with_steer(
            |_sid, _text, _context| Ok(false),
            move |_sid, text, _context, _permission| {
                let _ = entered_tx.send(text.to_string());
                if text == "first" {
                    let (lock, cv) = &*gate_run;
                    let mut released = lock.lock().unwrap();
                    while !*released {
                        released = cv.wait(released).unwrap();
                    }
                }
                Ok(text_reply(format!("reply-{text}")))
            },
        );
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
        engine.dispatch_payload(&direct_payload("m2", "staff-1", "second"));
        assert_eq!(
            sessions.steer_calls.lock().unwrap().clone(),
            vec![(
                "session-staff-1".to_string(),
                "second".to_string(),
                Vec::new()
            )]
        );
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
        assert_eq!(sessions.run_count(), 2);
        assert_eq!(sessions.steer_calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn steer_error_logs_and_keeps_message_in_serial_queue() {
        let gate_state = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let (entered_tx, entered_rx) = mpsc::channel::<String>();
        let gate_run = Arc::clone(&gate_state);
        let sessions = FakeSessions::with_steer(
            |_sid, _text, _context| Err("steer pipe closed".to_string()),
            move |_sid, text, _context, _permission| {
                let _ = entered_tx.send(text.to_string());
                if text == "first" {
                    let (lock, cv) = &*gate_run;
                    let mut released = lock.lock().unwrap();
                    while !*released {
                        released = cv.wait(released).unwrap();
                    }
                }
                Ok(text_reply(format!("reply-{text}")))
            },
        );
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
        engine.dispatch_payload(&direct_payload("m2", "staff-1", "second"));
        assert_eq!(sessions.steer_calls.lock().unwrap().len(), 1);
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
        assert_eq!(sessions.run_count(), 2);
    }

    fn picture_payload(msg_id: &str, staff: &str) -> Value {
        json!({
            "conversationType": "1",
            "senderStaffId": staff,
            "senderId": format!("sid-{staff}"),
            "chatbotUserId": "bot",
            "senderNick": "张三",
            "conversationId": format!("cid-{staff}"),
            "msgId": msg_id,
            "robotCode": "robot",
            "msgtype": "picture",
            "content": { "downloadCode": "dc", "pictureDownloadCode": "pc" }
        })
    }

    fn wait_until(mut condition: impl FnMut() -> bool) {
        for _ in 0..500 {
            if condition() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("condition not met in time");
    }

    #[test]
    fn media_follow_up_downloads_on_worker_and_steers_active_turn() {
        let gate_state = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let (entered_tx, entered_rx) = mpsc::channel::<String>();
        let gate_run = Arc::clone(&gate_state);
        let attachment = ContextRef {
            kind: ContextKind::File,
            path: "/tmp/channel/uploads/report.pdf".to_string(),
            label: Some("report.pdf".to_string()),
        };
        let attachment_for_attach = attachment.clone();
        let attachment_for_steer = attachment.clone();
        let attach_gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let (attach_entered_tx, attach_entered_rx) = mpsc::channel::<String>();
        let attach_gate_run = Arc::clone(&attach_gate);
        let sessions = FakeSessions::with_all_steer(
            |_channel, inbound| Ok(format!("session-{}", inbound.peer_key)),
            move |_channel, inbound| {
                let _ = attach_entered_tx.send(inbound.msg_id.clone());
                {
                    let (lock, cv) = &*attach_gate_run;
                    let mut released = lock.lock().unwrap();
                    while !*released {
                        released = cv.wait(released).unwrap();
                    }
                }
                Ok(vec![attachment_for_attach.clone()])
            },
            move |_sid, text, _context, _permission| {
                let _ = entered_tx.send(text.to_string());
                if text == "first" {
                    let (lock, cv) = &*gate_run;
                    let mut released = lock.lock().unwrap();
                    while !*released {
                        released = cv.wait(released).unwrap();
                    }
                }
                Ok(text_reply(format!("reply-{text}")))
            },
            move |_sid, text, context| {
                assert_eq!(text, ATTACHMENT_ONLY_TEXT);
                assert_eq!(context, std::slice::from_ref(&attachment_for_steer));
                Ok(true)
            },
        );
        let events = Arc::new(FakeEvents::default());
        let (replier, rx) = fake_replier();
        let engine = Arc::new(engine_with(
            channel("staff-1", "", "readonly"),
            events,
            sessions.clone(),
            replier,
        ));

        engine.dispatch_payload(&direct_payload("m1", "staff-1", "first"));
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            "first"
        );

        let (done_tx, done_rx) = mpsc::channel();
        let dispatcher = {
            let engine = Arc::clone(&engine);
            let payload = picture_payload("m-media", "staff-1");
            thread::spawn(move || {
                engine.dispatch_payload(&payload);
                let _ = done_tx.send(());
            })
        };
        assert_eq!(
            attach_entered_rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap(),
            "m-media"
        );
        assert!(
            done_rx.recv_timeout(Duration::from_secs(1)).is_ok(),
            "dispatch_payload must not block on attachment download"
        );
        assert_eq!(sessions.steer_calls.lock().unwrap().len(), 0);

        {
            let (lock, cv) = &*attach_gate;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        wait_until(|| sessions.steer_calls.lock().unwrap().len() == 1);
        assert_eq!(
            sessions.steer_calls.lock().unwrap().clone(),
            vec![(
                "session-staff-1".to_string(),
                ATTACHMENT_ONLY_TEXT.to_string(),
                vec![attachment.clone()]
            )]
        );
        assert_eq!(sessions.run_count(), 1);
        assert_eq!(sessions.ensure_count(), 1);
        assert_eq!(sessions.attachment_count(), 1);

        {
            let (lock, cv) = &*gate_state;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        let replies = collect_replies(&rx, 1);
        assert_eq!(replies[0].text, "reply-first");
        assert!(rx.try_recv().is_err());
        assert_eq!(sessions.run_count(), 1);
        assert_eq!(sessions.ensure_count(), 1);
        dispatcher.join().unwrap();
    }

    #[test]
    fn media_follow_up_with_caption_steers_original_text() {
        let gate_state = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let (entered_tx, entered_rx) = mpsc::channel::<String>();
        let gate_run = Arc::clone(&gate_state);
        let attachment = ContextRef {
            kind: ContextKind::File,
            path: "/tmp/channel/uploads/pic.png".to_string(),
            label: Some("pic.png".to_string()),
        };
        let attachment_for_attach = attachment.clone();
        let sessions = FakeSessions::with_all_steer(
            |_channel, inbound| Ok(format!("session-{}", inbound.peer_key)),
            move |_channel, _inbound| Ok(vec![attachment_for_attach.clone()]),
            move |_sid, text, _context, _permission| {
                let _ = entered_tx.send(text.to_string());
                if text == "first" {
                    let (lock, cv) = &*gate_run;
                    let mut released = lock.lock().unwrap();
                    while !*released {
                        released = cv.wait(released).unwrap();
                    }
                }
                Ok(text_reply(format!("reply-{text}")))
            },
            |_sid, _text, _context| Ok(true),
        );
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
        engine.dispatch_payload(&json!({
            "conversationType": "1",
            "senderStaffId": "staff-1",
            "senderId": "sid-staff-1",
            "chatbotUserId": "bot",
            "senderNick": "张三",
            "conversationId": "cid-staff-1",
            "msgId": "m-rich-steer",
            "robotCode": "robot",
            "msgtype": "richText",
            "content": {"richText": [
                {"text": "看这张图"},
                {"type": "picture", "downloadCode": "dc-rich"}
            ]}
        }));
        wait_until(|| sessions.steer_calls.lock().unwrap().len() == 1);
        assert_eq!(
            sessions.steer_calls.lock().unwrap().clone(),
            vec![(
                "session-staff-1".to_string(),
                "看这张图".to_string(),
                vec![attachment]
            )]
        );
        assert_eq!(sessions.run_count(), 1);
        {
            let (lock, cv) = &*gate_state;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        let replies = collect_replies(&rx, 1);
        assert_eq!(replies[0].text, "reply-first");
        assert!(rx.try_recv().is_err());
        assert_eq!(sessions.run_count(), 1);
    }

    #[test]
    fn media_follow_up_attachment_failure_falls_back_to_queue() {
        let gate_state = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let (entered_tx, entered_rx) = mpsc::channel::<String>();
        let gate_run = Arc::clone(&gate_state);
        let attachment = ContextRef {
            kind: ContextKind::File,
            path: "/tmp/channel/uploads/report.pdf".to_string(),
            label: Some("report.pdf".to_string()),
        };
        let attachment_for_attach = attachment.clone();
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_for_attach = Arc::clone(&attempts);
        let sessions = FakeSessions::with_all_steer(
            |_channel, inbound| Ok(format!("session-{}", inbound.peer_key)),
            move |_channel, _inbound| {
                if attempts_for_attach.fetch_add(1, Ordering::SeqCst) == 0 {
                    Err("第一次下载附件失败".to_string())
                } else {
                    Ok(vec![attachment_for_attach.clone()])
                }
            },
            move |_sid, text, _context, _permission| {
                let _ = entered_tx.send(text.to_string());
                if text == "first" {
                    let (lock, cv) = &*gate_run;
                    let mut released = lock.lock().unwrap();
                    while !*released {
                        released = cv.wait(released).unwrap();
                    }
                }
                Ok(text_reply(format!("reply-{text}")))
            },
            |_sid, _text, _context| Ok(true),
        );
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
        engine.dispatch_payload(&picture_payload("m-media-fail", "staff-1"));
        wait_until(|| sessions.attachment_count() >= 1);
        {
            let (lock, cv) = &*gate_state;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            ATTACHMENT_ONLY_TEXT
        );
        let replies = collect_replies(&rx, 2);
        assert_eq!(
            replies
                .iter()
                .map(|reply| reply.text.as_str())
                .collect::<Vec<_>>(),
            vec!["reply-first", "reply-请查看附件"]
        );
        assert_eq!(sessions.run_count(), 2);
        assert_eq!(sessions.attachment_count(), 2);
        assert!(sessions.steer_calls.lock().unwrap().is_empty());
    }

    #[test]
    fn media_steer_false_falls_back_to_queue_and_runs_second_turn() {
        let gate_state = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let (entered_tx, entered_rx) = mpsc::channel::<String>();
        let gate_run = Arc::clone(&gate_state);
        let attachment = ContextRef {
            kind: ContextKind::File,
            path: "/tmp/channel/uploads/report.pdf".to_string(),
            label: Some("report.pdf".to_string()),
        };
        let attachment_for_attach = attachment.clone();
        let sessions = FakeSessions::with_all_steer(
            |_channel, inbound| Ok(format!("session-{}", inbound.peer_key)),
            move |_channel, _inbound| Ok(vec![attachment_for_attach.clone()]),
            move |_sid, text, _context, _permission| {
                let _ = entered_tx.send(text.to_string());
                if text == "first" {
                    let (lock, cv) = &*gate_run;
                    let mut released = lock.lock().unwrap();
                    while !*released {
                        released = cv.wait(released).unwrap();
                    }
                }
                Ok(text_reply(format!("reply-{text}")))
            },
            |_sid, _text, _context| Ok(false),
        );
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
        engine.dispatch_payload(&picture_payload("m-media-false", "staff-1"));
        wait_until(|| sessions.steer_calls.lock().unwrap().len() == 1);
        assert_eq!(
            sessions.steer_calls.lock().unwrap().clone(),
            vec![(
                "session-staff-1".to_string(),
                ATTACHMENT_ONLY_TEXT.to_string(),
                vec![attachment.clone()]
            )]
        );
        {
            let (lock, cv) = &*gate_state;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            ATTACHMENT_ONLY_TEXT
        );
        let replies = collect_replies(&rx, 2);
        assert_eq!(
            replies
                .iter()
                .map(|reply| reply.text.as_str())
                .collect::<Vec<_>>(),
            vec!["reply-first", "reply-请查看附件"]
        );
        assert_eq!(sessions.run_count(), 2);
        assert_eq!(sessions.attachment_count(), 2);
    }

    #[test]
    fn media_steer_error_falls_back_to_queue_and_runs_second_turn() {
        let gate_state = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let (entered_tx, entered_rx) = mpsc::channel::<String>();
        let gate_run = Arc::clone(&gate_state);
        let attachment = ContextRef {
            kind: ContextKind::File,
            path: "/tmp/channel/uploads/report.pdf".to_string(),
            label: Some("report.pdf".to_string()),
        };
        let attachment_for_attach = attachment.clone();
        let sessions = FakeSessions::with_all_steer(
            |_channel, inbound| Ok(format!("session-{}", inbound.peer_key)),
            move |_channel, _inbound| Ok(vec![attachment_for_attach.clone()]),
            move |_sid, text, _context, _permission| {
                let _ = entered_tx.send(text.to_string());
                if text == "first" {
                    let (lock, cv) = &*gate_run;
                    let mut released = lock.lock().unwrap();
                    while !*released {
                        released = cv.wait(released).unwrap();
                    }
                }
                Ok(text_reply(format!("reply-{text}")))
            },
            |_sid, _text, _context| Err("media steer pipe closed".to_string()),
        );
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
        engine.dispatch_payload(&picture_payload("m-media-err", "staff-1"));
        wait_until(|| sessions.steer_calls.lock().unwrap().len() == 1);
        {
            let (lock, cv) = &*gate_state;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            ATTACHMENT_ONLY_TEXT
        );
        let replies = collect_replies(&rx, 2);
        assert_eq!(
            replies
                .iter()
                .map(|reply| reply.text.as_str())
                .collect::<Vec<_>>(),
            vec!["reply-first", "reply-请查看附件"]
        );
        assert_eq!(sessions.run_count(), 2);
        assert_eq!(sessions.attachment_count(), 2);
        assert_eq!(sessions.steer_calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn media_from_another_peer_is_not_steered() {
        let gate_state = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let (entered_tx, entered_rx) = mpsc::channel::<String>();
        let gate_run = Arc::clone(&gate_state);
        let attachment = ContextRef {
            kind: ContextKind::File,
            path: "/tmp/channel/uploads/pic.png".to_string(),
            label: Some("pic.png".to_string()),
        };
        let attachment_for_attach = attachment.clone();
        let sessions = FakeSessions::with_all_steer(
            |_channel, inbound| Ok(format!("session-{}", inbound.peer_key)),
            move |_channel, _inbound| Ok(vec![attachment_for_attach.clone()]),
            move |_sid, text, _context, _permission| {
                let _ = entered_tx.send(text.to_string());
                if text == "slow" {
                    let (lock, cv) = &*gate_run;
                    let mut released = lock.lock().unwrap();
                    while !*released {
                        released = cv.wait(released).unwrap();
                    }
                }
                Ok(text_reply(format!("reply-{text}")))
            },
            |_sid, _text, _context| Ok(true),
        );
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
        engine.dispatch_payload(&picture_payload("m2", "staff-2"));
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            ATTACHMENT_ONLY_TEXT
        );
        let fast_reply = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(fast_reply.peer, "staff-2");
        assert_eq!(fast_reply.text, "reply-请查看附件");
        assert!(sessions.steer_calls.lock().unwrap().is_empty());
        assert_eq!(sessions.attachment_count(), 1);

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
    fn inbound_image_is_downloaded_saved_and_passed_as_context() {
        let events = Arc::new(FakeEvents::default());
        let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let attachment = ContextRef {
            kind: ContextKind::File,
            path: "/tmp/channel/uploads/pic.png".to_string(),
            label: Some("pic.png".to_string()),
        };
        let attachment_for_run = attachment.clone();
        let sessions = FakeSessions::with_all(
            {
                let order = Arc::clone(&order);
                move |_channel, inbound| {
                    order.lock().unwrap().push("ensure");
                    Ok(format!("session-{}", inbound.peer_key))
                }
            },
            {
                let order = Arc::clone(&order);
                let attachment = attachment.clone();
                move |_channel, _inbound| {
                    order.lock().unwrap().push("attachments");
                    Ok(vec![attachment.clone()])
                }
            },
            {
                let order = Arc::clone(&order);
                move |_sid, text, context, _permission| {
                    order.lock().unwrap().push("run");
                    assert_eq!(text, "请查看附件");
                    assert_eq!(context, std::slice::from_ref(&attachment_for_run));
                    Ok(text_reply("看到图片了"))
                }
            },
        );
        let (replier, rx) = fake_replier();
        let engine = engine_with(
            channel("staff-1", "", "readonly"),
            events,
            sessions.clone(),
            replier,
        );
        engine.dispatch_payload(&picture_payload("m-media", "staff-1"));

        let replies = collect_replies(&rx, 1);
        assert_eq!(replies[0].text, "看到图片了");
        assert_eq!(sessions.ensure_count(), 1);
        assert_eq!(sessions.attachment_count(), 1);
        assert_eq!(sessions.run_count(), 1);
        assert_eq!(*order.lock().unwrap(), vec!["ensure", "attachments", "run"]);
        assert_eq!(sessions.run_calls.lock().unwrap()[0].1, "请查看附件");
    }

    #[test]
    fn rich_text_picture_is_dispatched_to_attachments() {
        let events = Arc::new(FakeEvents::default());
        let sessions = FakeSessions::with_all(
            |_channel, _inbound| Ok("session-staff-1".to_string()),
            |_channel, inbound| {
                assert_eq!(inbound.text, "看这张图");
                assert_eq!(inbound.media.len(), 1);
                assert_eq!(inbound.media[0].download_code, "dc-rich");
                Ok(vec![ContextRef {
                    kind: ContextKind::File,
                    path: "/tmp/channel/uploads/pic.png".to_string(),
                    label: Some("pic.png".to_string()),
                }])
            },
            |_sid, text, context, _permission| {
                assert_eq!(text, "看这张图");
                assert_eq!(context.len(), 1);
                Ok(text_reply("看到图了"))
            },
        );
        let (replier, rx) = fake_replier();
        let engine = engine_with(
            channel("staff-1", "", "readonly"),
            events,
            sessions.clone(),
            replier,
        );
        engine.dispatch_payload(&json!({
            "conversationType": "1",
            "senderStaffId": "staff-1",
            "senderId": "sid-staff-1",
            "chatbotUserId": "bot",
            "senderNick": "张三",
            "conversationId": "cid-staff-1",
            "msgId": "m-rich-media",
            "robotCode": "robot",
            "msgtype": "richText",
            "content": {"richText": [
                {"text": "看这张图"},
                {"type": "picture", "downloadCode": "dc-rich"}
            ]}
        }));

        let replies = collect_replies(&rx, 1);
        assert_eq!(replies[0].text, "看到图了");
        assert_eq!(sessions.attachment_count(), 1);
        assert_eq!(sessions.run_count(), 1);
    }

    #[test]
    fn rich_text_string_content_with_numeric_conversation_type_reaches_attachments() {
        let events = Arc::new(FakeEvents::default());
        let sessions = FakeSessions::with_all(
            |_channel, inbound| {
                assert_eq!(inbound.peer_kind, PeerKind::Group);
                assert_eq!(inbound.peer_key, "cid-group");
                Ok("session-group".to_string())
            },
            |_channel, inbound| {
                assert_eq!(inbound.text, "");
                assert_eq!(inbound.media.len(), 1);
                assert_eq!(inbound.media[0].download_code, "dc-rich-str");
                Ok(vec![ContextRef {
                    kind: ContextKind::File,
                    path: "/tmp/channel/uploads/pic.png".to_string(),
                    label: Some("pic.png".to_string()),
                }])
            },
            |sid, text, context, _permission| {
                assert_eq!(sid, "session-group");
                assert_eq!(text, "请查看附件");
                assert_eq!(context.len(), 1);
                Ok(text_reply("群里的图看到了"))
            },
        );
        let (replier, rx) = fake_replier();
        let engine = engine_with(
            channel("staff-1", "cid-group", "readonly"),
            events,
            sessions.clone(),
            replier,
        );
        engine.dispatch_payload(&json!({
            "conversationType": 2,
            "senderStaffId": "staff-1",
            "senderId": "sid-staff-1",
            "chatbotUserId": "bot",
            "conversationId": "cid-group",
            "conversationTitle": "研发群",
            "msgId": "m-rich-media-string",
            "robotCode": "robot",
            "msgtype": "richText",
            "content": "{\"richText\":[{\"type\":\"picture\",\"downloadCode\":\"dc-rich-str\"}]}"
        }));

        let replies = collect_replies(&rx, 1);
        assert_eq!(replies[0].text, "群里的图看到了");
        assert_eq!(sessions.attachment_count(), 1);
        assert_eq!(sessions.run_count(), 1);
    }

    #[test]
    fn media_attachment_failure_without_text_replies_readable_error() {
        let events = Arc::new(FakeEvents::default());
        let sessions = FakeSessions::with_attachments(
            |_channel, _inbound| Err("下载附件失败".to_string()),
            |_sid, _text, _context, _permission| Ok(text_reply("unused")),
        );
        let (replier, rx) = fake_replier();
        let engine = engine_with(
            channel("staff-1", "", "readonly"),
            events,
            sessions.clone(),
            replier,
        );
        engine.dispatch_payload(&picture_payload("m-media-fail", "staff-1"));

        let replies = collect_replies(&rx, 1);
        assert_eq!(replies[0].text, "附件处理失败：下载附件失败");
        assert_eq!(sessions.ensure_count(), 1);
        assert_eq!(sessions.attachment_count(), 1);
        assert_eq!(sessions.run_count(), 0);
    }

    #[test]
    fn media_with_caption_keeps_text_when_attachment_download_fails() {
        use crate::channels::dingtalk::protocol::{InboundMedia, InboundMediaKind};
        let events = Arc::new(FakeEvents::default());
        let sessions = FakeSessions::with_attachments(
            |_channel, _inbound| Err("下载附件失败".to_string()),
            |_sid, text, context, _permission| {
                assert_eq!(text, "看这张图");
                assert!(context.is_empty());
                Ok(text_reply("收到文字"))
            },
        );
        let (replier, rx) = fake_replier();
        let engine = engine_with(
            channel("staff-1", "", "readonly"),
            events,
            sessions.clone(),
            replier,
        );
        engine.inner.handle_message(InboundMessage {
            msg_id: "m-media-caption".to_string(),
            peer_kind: PeerKind::Direct,
            peer_key: "staff-1".to_string(),
            peer_name: "张三".to_string(),
            sender_staff_id: "staff-1".to_string(),
            sender_id: "sid-staff-1".to_string(),
            sender_nick: "张三".to_string(),
            chatbot_user_id: "bot".to_string(),
            conversation_id: "cid-staff-1".to_string(),
            conversation_title: String::new(),
            robot_code: "robot".to_string(),
            text: "看这张图".to_string(),
            media: vec![InboundMedia {
                kind: InboundMediaKind::Image,
                download_code: "dc".to_string(),
                file_name: "pic.png".to_string(),
                secondary_code: Some("pc".to_string()),
            }],
        });
        let replies = collect_replies(&rx, 1);
        assert_eq!(replies[0].text, "收到文字");
        assert_eq!(sessions.run_count(), 1);
    }

    #[test]
    fn engine_sends_text_then_files_and_keeps_text_when_file_send_fails() {
        let first = PathBuf::from("/tmp/channel/out/result.png");
        let second = PathBuf::from("/tmp/channel/out/report.pdf");
        let files = vec![first.clone(), second.clone()];
        let events = Arc::new(FakeEvents::default());
        let sessions = FakeSessions::new(move |_sid, _text, _context, _permission| {
            Ok(TurnReply {
                text: "结果如下".to_string(),
                files: files.clone(),
            })
        });
        let (replier, rx) = fake_replier();
        replier.fail_file(&first);
        let engine = engine_with(
            channel("staff-1", "", "readonly"),
            events,
            sessions,
            replier.clone(),
        );
        engine.dispatch_payload(&direct_payload("m-files", "staff-1", "执行"));

        let replies = collect_replies(&rx, 1);
        assert_eq!(replies[0].text, "结果如下");
        wait_until(|| replier.sent().len() == 3);
        assert_eq!(
            replier.sent(),
            vec![
                Sent::Text {
                    kind: PeerKind::Direct,
                    peer: "staff-1".to_string(),
                    text: "结果如下".to_string(),
                },
                Sent::File {
                    kind: PeerKind::Direct,
                    peer: "staff-1".to_string(),
                    path: first,
                },
                Sent::File {
                    kind: PeerKind::Direct,
                    peer: "staff-1".to_string(),
                    path: second,
                },
            ]
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn run_error_and_empty_response_reply_without_panicking() {
        let events = Arc::new(FakeEvents::default());
        let sessions = FakeSessions::new(|_sid, text, _context, _permission| match text {
            "boom" => Err("模型超时".to_string()),
            "empty" => Ok(text_reply("   ")),
            other => Ok(text_reply(format!("echo {other}"))),
        });
        let (replier, rx) = fake_replier();
        let engine = engine_with(
            channel("staff-1", "", "readonly"),
            events,
            sessions.clone(),
            replier,
        );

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
            |_sid, _text, _context, _permission| Ok(text_reply("unused")),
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
        let sessions = FakeSessions::new(|_sid, text, _context, _permission| {
            Ok(text_reply(format!("echo {text}")))
        });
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

    #[test]
    fn inherit_channel_uses_the_permission_resolved_by_sessions() {
        let events = Arc::new(FakeEvents::default());
        let sessions = FakeSessions::new(|_sid, text, _context, _permission| {
            Ok(text_reply(format!("echo {text}")))
        });
        sessions.return_permission("full");
        let (replier, rx) = fake_replier();
        let engine = engine_with(
            channel("staff-1", "", "inherit"),
            events,
            sessions.clone(),
            replier,
        );
        engine.dispatch_payload(&direct_payload("m1", "staff-1", "hi"));
        let replies = collect_replies(&rx, 1);
        assert_eq!(replies[0].text, "echo hi");
        let run_calls = sessions.run_calls.lock().unwrap().clone();
        assert_eq!(
            run_calls,
            vec![(
                "session-staff-1".to_string(),
                "hi".to_string(),
                "full".to_string()
            )]
        );
    }

    #[test]
    fn explicit_channel_permission_is_passed_through_by_default() {
        let events = Arc::new(FakeEvents::default());
        let sessions = FakeSessions::new(|_sid, text, _context, _permission| {
            Ok(text_reply(format!("echo {text}")))
        });
        let (replier, rx) = fake_replier();
        let engine = engine_with(
            channel("staff-1", "", "full"),
            events,
            sessions.clone(),
            replier,
        );
        engine.dispatch_payload(&direct_payload("m1", "staff-1", "hi"));
        let replies = collect_replies(&rx, 1);
        assert_eq!(replies[0].text, "echo hi");
        assert_eq!(sessions.run_calls.lock().unwrap()[0].2, "full");
    }
}
