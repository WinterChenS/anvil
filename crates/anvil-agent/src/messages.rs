//! Generic bounded point-to-point and broadcast message bus.
//!
//! `MessageBus` is the transport between the main Anvi agent, the browser
//! operator and subagents. Browser-specific message payloads live in
//! `anvil-browser-session`; this bus only guarantees ordering, bounded
//! retention, cursor-based polling and safe (control-free, bounded) bodies.
//! It never blocks or sleeps: `wait_for_message` is a pure cursor snapshot so
//! the host owns real timers and event-loop wakeups.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::clock::{Clock, SystemClock};
use crate::error::{Error, Result};
use crate::events::AgentId;
use crate::redact::{self, MAX_ID_BYTES};

/// Maximum messages retained per agent inbox/outbox.
pub const MAX_INBOX_MESSAGES: usize = 200;
/// Maximum distinct agents tracked by one bus.
pub const MAX_BUS_AGENTS: usize = 64;
/// Maximum bytes for one message body.
pub const MAX_MESSAGE_BODY_BYTES: usize = 4 * 1024;
/// Maximum messages returned by one poll/take call.
pub const MAX_MESSAGE_PAGE: usize = 50;

/// Generic message kinds. Browser operator vocabulary is intentionally not
/// duplicated here; ARCH-02 carries its own typed protocol payloads inside
/// these envelopes or its own crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    Request,
    Reply,
    Notify,
    Steer,
    Stop,
    Handoff,
}

impl MessageKind {
    /// Wire label.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Reply => "reply",
            Self::Notify => "notify",
            Self::Steer => "steer",
            Self::Stop => "stop",
            Self::Handoff => "handoff",
        }
    }

    /// Parse a wire label.
    #[must_use]
    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "request" => Some(Self::Request),
            "reply" => Some(Self::Reply),
            "notify" => Some(Self::Notify),
            "steer" => Some(Self::Steer),
            "stop" => Some(Self::Stop),
            "handoff" => Some(Self::Handoff),
            _ => None,
        }
    }
}

/// One message delivered through the bus. `seq` is bus-global and monotonic;
/// it is the cursor used by [`MessageBus::inbox_since`] and
/// [`MessageBus::take_for`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentMessage {
    pub seq: u64,
    pub id: String,
    pub from: AgentId,
    pub to: AgentId,
    pub at: u64,
    pub kind: MessageKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
}

/// Caller-supplied message before id, sequence and timestamp assignment.
#[derive(Debug, Clone)]
pub struct MessageDraft {
    pub from: AgentId,
    pub to: AgentId,
    pub kind: MessageKind,
    pub task_id: Option<String>,
    pub body: String,
    pub correlation_id: Option<String>,
}

impl MessageDraft {
    /// Build a draft; body bounds and control stripping happen on `send`.
    #[must_use]
    pub fn new(from: AgentId, to: AgentId, kind: MessageKind, body: &str) -> Self {
        Self {
            from,
            to,
            kind,
            task_id: None,
            body: body.to_owned(),
            correlation_id: None,
        }
    }

    /// Attach a task id.
    #[must_use]
    pub fn with_task_id(mut self, task_id: &str) -> Self {
        self.task_id = Some(task_id.to_owned());
        self
    }

    /// Attach a correlation id (e.g. question/approval request id).
    #[must_use]
    pub fn with_correlation_id(mut self, correlation_id: &str) -> Self {
        self.correlation_id = Some(correlation_id.to_owned());
        self
    }
}

/// Result of a non-blocking inbox poll.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitOutcome {
    /// Messages with `seq > after_seq`.
    pub messages: Vec<AgentMessage>,
    /// Cursor to pass into the next poll: the newest message sequence, or the
    /// supplied cursor when nothing was ready.
    pub cursor: u64,
    /// True when the inbox was empty and the caller supplied a zero timeout.
    /// With a positive timeout an empty poll reports `false` so the host can
    /// keep polling; this bus never sleeps.
    pub timed_out: bool,
}

impl WaitOutcome {
    /// True when at least one message is ready.
    #[must_use]
    pub fn ready(&self) -> bool {
        !self.messages.is_empty()
    }
}

fn normalize_optional_id(raw: Option<&str>, label: &str) -> Result<Option<String>> {
    let Some(value) = raw else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > MAX_ID_BYTES || redact::has_control_chars(trimmed) {
        return Err(Error::Invalid(format!(
            "{label} must be at most {MAX_ID_BYTES} bytes without control characters"
        )));
    }
    Ok(Some(trimmed.to_owned()))
}

fn push_capped(queue: &mut VecDeque<AgentMessage>, message: AgentMessage, cap: usize) {
    queue.push_back(message);
    while queue.len() > cap {
        queue.pop_front();
    }
}

/// In-memory bounded message bus with cursor polling.
pub struct MessageBus {
    clock: Arc<dyn Clock>,
    seq: u64,
    max_per_agent: usize,
    max_agents: usize,
    inboxes: BTreeMap<AgentId, VecDeque<AgentMessage>>,
    outboxes: BTreeMap<AgentId, VecDeque<AgentMessage>>,
    subscribers: BTreeSet<AgentId>,
    cursors: BTreeMap<AgentId, u64>,
    broadcast_log: VecDeque<AgentMessage>,
}

impl MessageBus {
    /// Create a bus with default bounds on the system clock.
    #[must_use]
    pub fn system() -> Self {
        Self::with_clock(Arc::new(SystemClock))
    }

    /// Create a bus with default bounds and an injected clock.
    #[must_use]
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self::with_limits(clock, MAX_INBOX_MESSAGES, MAX_BUS_AGENTS)
    }

    /// Create a bus with tighter bounds for tests or constrained hosts. Both
    /// limits are clamped to the crate maxima.
    #[must_use]
    pub fn with_limits(clock: Arc<dyn Clock>, max_per_agent: usize, max_agents: usize) -> Self {
        Self {
            clock,
            seq: 0,
            max_per_agent: max_per_agent.clamp(1, MAX_INBOX_MESSAGES),
            max_agents: max_agents.clamp(1, MAX_BUS_AGENTS),
            inboxes: BTreeMap::new(),
            outboxes: BTreeMap::new(),
            subscribers: BTreeSet::new(),
            cursors: BTreeMap::new(),
            broadcast_log: VecDeque::new(),
        }
    }

    fn known_agent_count(&self) -> usize {
        let mut agents: BTreeSet<&AgentId> = BTreeSet::new();
        agents.extend(self.inboxes.keys());
        agents.extend(self.outboxes.keys());
        agents.extend(self.subscribers.iter());
        agents.len()
    }

    fn is_known_agent(&self, agent: &AgentId) -> bool {
        if agent.is_broadcast() {
            return true;
        }
        self.inboxes.contains_key(agent)
            || self.outboxes.contains_key(agent)
            || self.subscribers.contains(agent)
    }

    fn reserve_agents(&self, agents: &[&AgentId]) -> Result<()> {
        let mut fresh: BTreeSet<&AgentId> = BTreeSet::new();
        for agent in agents {
            if agent.is_broadcast() || self.is_known_agent(agent) {
                continue;
            }
            fresh.insert(*agent);
        }
        let total = self.known_agent_count().saturating_add(fresh.len());
        if total > self.max_agents {
            return Err(Error::Bounded(format!(
                "message bus is limited to {} agents",
                self.max_agents
            )));
        }
        Ok(())
    }

    /// Register an agent for broadcast delivery.
    pub fn subscribe(&mut self, agent: &AgentId) -> Result<()> {
        if agent.is_broadcast() {
            return Err(Error::Rejected(
                "broadcast pseudo-agent cannot subscribe".to_owned(),
            ));
        }
        self.reserve_agents(&[agent])?;
        self.subscribers.insert(agent.clone());
        self.inboxes.entry(agent.clone()).or_default();
        Ok(())
    }

    /// Send a message. Messages addressed to `AgentId::broadcast()` are stored
    /// in the broadcast log and copied into every subscribed agent's inbox
    /// (excluding the sender). Bodies are sanitized and truncated to
    /// [`MAX_MESSAGE_BODY_BYTES`]; empty bodies are rejected.
    pub fn send(&mut self, draft: MessageDraft) -> Result<AgentMessage> {
        if draft.from == draft.to {
            return Err(Error::Rejected(
                "message sender and recipient must differ".to_owned(),
            ));
        }
        let body = redact::sanitize_text(&draft.body, MAX_MESSAGE_BODY_BYTES);
        let body = body.trim();
        if body.is_empty() {
            return Err(Error::Invalid("message body must not be empty".to_owned()));
        }
        let task_id = normalize_optional_id(draft.task_id.as_deref(), "taskId")?;
        let correlation_id =
            normalize_optional_id(draft.correlation_id.as_deref(), "correlationId")?;
        let to = draft.to;
        let from = draft.from;
        let mut touched: Vec<&AgentId> = vec![&from];
        if to.is_broadcast() {
            for subscriber in &self.subscribers {
                if subscriber != &from {
                    touched.push(subscriber);
                }
            }
        } else {
            touched.push(&to);
        }
        self.reserve_agents(&touched)?;

        let seq = self.seq.saturating_add(1);
        let message = AgentMessage {
            seq,
            id: format!("msg-{seq}"),
            from: from.clone(),
            to: to.clone(),
            at: self.clock.now_ms(),
            kind: draft.kind,
            task_id,
            body: body.to_owned(),
            correlation_id,
        };
        self.seq = seq;
        let cap = self.max_per_agent;
        let outbox = self.outboxes.entry(from.clone()).or_default();
        push_capped(outbox, message.clone(), cap);
        self.inboxes.entry(from.clone()).or_default();
        if to.is_broadcast() {
            push_capped(&mut self.broadcast_log, message.clone(), cap);
            let recipients: Vec<AgentId> = self
                .subscribers
                .iter()
                .filter(|subscriber| *subscriber != &from)
                .cloned()
                .collect();
            for recipient in recipients {
                let inbox = self.inboxes.entry(recipient).or_default();
                push_capped(inbox, message.clone(), cap);
            }
        } else {
            let inbox = self.inboxes.entry(to.clone()).or_default();
            push_capped(inbox, message.clone(), cap);
        }
        Ok(message)
    }

    /// Convenience wrapper around [`Self::send`] with a plain body.
    pub fn send_to(
        &mut self,
        from: &AgentId,
        to: &AgentId,
        kind: MessageKind,
        body: &str,
    ) -> Result<AgentMessage> {
        let draft = MessageDraft::new(from.clone(), to.clone(), kind, body);
        self.send(draft)
    }

    /// Return messages for `agent` with `seq > after_seq`, oldest first, capped
    /// at [`MAX_MESSAGE_PAGE`]. The broadcast pseudo-agent `*` reads the
    /// broadcast log. Unknown agents simply have an empty inbox.
    pub fn inbox_since(
        &self,
        agent: &AgentId,
        after_seq: u64,
        limit: usize,
    ) -> Result<Vec<AgentMessage>> {
        let capped = limit.min(MAX_MESSAGE_PAGE);
        if capped == 0 {
            return Ok(Vec::new());
        }
        let queue = if agent.is_broadcast() {
            &self.broadcast_log
        } else {
            match self.inboxes.get(agent) {
                Some(queue) => queue,
                None => return Ok(Vec::new()),
            }
        };
        Ok(queue
            .iter()
            .filter(|message| message.seq > after_seq)
            .take(capped)
            .cloned()
            .collect())
    }

    /// Return the newest `limit` messages sent by `agent`, chronological.
    pub fn outbox(&self, agent: &AgentId, limit: usize) -> Result<Vec<AgentMessage>> {
        let capped = limit.min(self.max_per_agent);
        if capped == 0 {
            return Ok(Vec::new());
        }
        let Some(queue) = self.outboxes.get(agent) else {
            return Ok(Vec::new());
        };
        let skip = queue.len().saturating_sub(capped);
        Ok(queue.iter().skip(skip).cloned().collect())
    }

    /// Current per-agent cursor used by [`Self::take_for`].
    #[must_use]
    pub fn cursor(&self, agent: &AgentId) -> u64 {
        self.cursors.get(agent).copied().unwrap_or(0)
    }

    /// Return unconsumed messages for `agent` and advance its cursor to the
    /// newest returned sequence. Returns at most [`MAX_MESSAGE_PAGE`] messages.
    pub fn take_for(&mut self, agent: &AgentId, limit: usize) -> Result<Vec<AgentMessage>> {
        let after_seq = self.cursor(agent);
        let messages = self.inbox_since(agent, after_seq, limit)?;
        if let Some(last) = messages.last() {
            self.cursors.insert(agent.clone(), last.seq);
        }
        Ok(messages)
    }

    /// Pure non-blocking poll. The bus never sleeps; see [`WaitOutcome`] for
    /// the `timed_out` contract. Does not advance the `take_for` cursor.
    pub fn wait_for_message(
        &self,
        agent: &AgentId,
        after_seq: u64,
        timeout_ms: u64,
        limit: usize,
    ) -> Result<WaitOutcome> {
        let messages = self.inbox_since(agent, after_seq, limit)?;
        if let Some(last) = messages.last() {
            return Ok(WaitOutcome {
                cursor: last.seq,
                messages,
                timed_out: false,
            });
        }
        Ok(WaitOutcome {
            messages,
            cursor: after_seq,
            timed_out: timeout_ms == 0,
        })
    }

    /// Latest message sequence assigned by this bus, or `0`.
    #[must_use]
    pub fn latest_seq(&self) -> u64 {
        self.seq
    }

    /// Number of distinct agents currently tracked.
    #[must_use]
    pub fn agent_count(&self) -> usize {
        self.known_agent_count()
    }

    /// Number of messages currently retained in `agent`'s inbox.
    #[must_use]
    pub fn inbox_len(&self, agent: &AgentId) -> usize {
        if agent.is_broadcast() {
            return self.broadcast_log.len();
        }
        self.inboxes.get(agent).map_or(0, VecDeque::len)
    }
}

impl std::fmt::Debug for MessageBus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MessageBus")
            .field("seq", &self.seq)
            .field("agents", &self.known_agent_count())
            .field("subscribers", &self.subscribers.len())
            .finish()
    }
}

impl Default for MessageBus {
    fn default() -> Self {
        Self::system()
    }
}

/// Type-level reminder that message bodies are bounded summaries, not raw
/// transcripts.
pub const MESSAGE_BODY_HINT: &str = "bodies are bounded to MAX_MESSAGE_BODY_BYTES and must never contain credential values or model thinking";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;

    fn clock() -> Arc<ManualClock> {
        Arc::new(ManualClock::new(1_700_000_000_000))
    }

    #[test]
    fn send_inbox_and_cursor_polling() {
        let mut bus = MessageBus::with_clock(clock());
        let anvi = AgentId::anvi();
        let operator = AgentId::browser_operator();
        let first = bus
            .send_to(&anvi, &operator, MessageKind::Request, "observe page")
            .expect("send");
        let second = bus
            .send_to(&operator, &anvi, MessageKind::Reply, "page loaded")
            .expect("send");
        assert_eq!(first.seq, 1);
        assert_eq!(second.seq, 2);
        assert_eq!(first.id, "msg-1");
        assert_eq!(first.at, 1_700_000_000_000);

        let inbox = bus.inbox_since(&operator, 0, 10).expect("inbox");
        assert_eq!(inbox.len(), 1);
        assert_eq!(inbox[0].body, "observe page");
        assert!(
            bus.inbox_since(&operator, 1, 10)
                .expect("cursor")
                .is_empty()
        );

        let taken = bus.take_for(&operator, 10).expect("take");
        assert_eq!(taken.len(), 1);
        assert_eq!(bus.cursor(&operator), 1);
        assert!(bus.take_for(&operator, 10).expect("empty").is_empty());
        assert_eq!(bus.cursor(&operator), 1);

        let reply = bus.take_for(&anvi, 10).expect("take");
        assert_eq!(reply.len(), 1);
        assert_eq!(reply[0].body, "page loaded");
    }

    #[test]
    fn message_serializes_camel_case_with_kind_label() {
        let mut bus = MessageBus::with_clock(clock());
        let message = bus
            .send(
                MessageDraft::new(AgentId::user(), AgentId::anvi(), MessageKind::Notify, "hi")
                    .with_task_id("task-1")
                    .with_correlation_id("corr-1"),
            )
            .expect("send");
        let wire = serde_json::to_value(&message).expect("wire");
        assert_eq!(wire["taskId"], "task-1");
        assert_eq!(wire["correlationId"], "corr-1");
        assert_eq!(wire["kind"], "notify");
        assert_eq!(wire["from"], "user");
        assert_eq!(wire["to"], "anvi");
        for kind in [
            MessageKind::Request,
            MessageKind::Reply,
            MessageKind::Notify,
            MessageKind::Steer,
            MessageKind::Stop,
            MessageKind::Handoff,
        ] {
            assert_eq!(MessageKind::from_label(kind.as_str()), Some(kind));
        }
    }

    #[test]
    fn broadcast_reaches_subscribers_and_broadcast_log() {
        let mut bus = MessageBus::with_clock(clock());
        let anvi = AgentId::anvi();
        let operator = AgentId::browser_operator();
        let worker = AgentId::subagent("worker-1").expect("worker");
        bus.subscribe(&operator).expect("subscribe");
        bus.subscribe(&worker).expect("subscribe");
        let broadcast = AgentId::broadcast();
        let sent = bus
            .send_to(&anvi, &broadcast, MessageKind::Notify, "plan updated")
            .expect("broadcast");
        assert!(sent.to.is_broadcast());
        assert_eq!(bus.inbox_since(&operator, 0, 10).expect("op").len(), 1);
        assert_eq!(bus.inbox_since(&worker, 0, 10).expect("worker").len(), 1);
        assert_eq!(bus.inbox_since(&broadcast, 0, 10).expect("log").len(), 1);
        // Sender does not receive its own broadcast.
        assert!(bus.inbox_since(&anvi, 0, 10).expect("sender").is_empty());
        assert_eq!(bus.agent_count(), 3);
    }

    #[test]
    fn retention_caps_drop_oldest_messages() {
        let mut bus = MessageBus::with_limits(clock(), 3, 4);
        let anvi = AgentId::anvi();
        let operator = AgentId::browser_operator();
        for index in 0..5 {
            bus.send_to(&anvi, &operator, MessageKind::Notify, &format!("m{index}"))
                .expect("send");
        }
        assert_eq!(bus.inbox_len(&operator), 3);
        let inbox = bus.inbox_since(&operator, 0, 50).expect("inbox");
        assert_eq!(inbox.len(), 3);
        assert_eq!(inbox[0].seq, 3);
        assert_eq!(inbox[2].seq, 5);
        // Outbox retains the same window.
        let outbox = bus.outbox(&anvi, 10).expect("outbox");
        assert_eq!(outbox.len(), 3);
        assert_eq!(outbox[0].seq, 3);
        // Cursor older than retained history returns the retained window.
        assert_eq!(bus.take_for(&operator, 10).expect("take").len(), 3);
    }

    #[test]
    fn page_limit_and_bounds_are_enforced() {
        let mut bus = MessageBus::with_limits(clock(), MAX_INBOX_MESSAGES, 2);
        let anvi = AgentId::anvi();
        let operator = AgentId::browser_operator();
        for index in 0..(MAX_MESSAGE_PAGE + 5) {
            bus.send_to(&anvi, &operator, MessageKind::Notify, &format!("m{index}"))
                .expect("send");
        }
        let page = bus.inbox_since(&operator, 0, 500).expect("page");
        assert_eq!(page.len(), MAX_MESSAGE_PAGE);
        assert!(bus.inbox_since(&operator, 0, 0).expect("zero").is_empty());

        let third = AgentId::subagent("third").expect("third");
        let error = bus
            .send_to(&anvi, &third, MessageKind::Notify, "too many")
            .err()
            .expect("bounded");
        assert_eq!(error.code(), "bounded");
        assert_eq!(bus.latest_seq(), (MAX_MESSAGE_PAGE + 5) as u64);
    }

    #[test]
    fn wait_for_message_is_pure_polling_cursor() {
        let mut bus = MessageBus::with_clock(clock());
        let anvi = AgentId::anvi();
        let operator = AgentId::browser_operator();
        let empty_zero = bus.wait_for_message(&operator, 0, 0, 10).expect("poll");
        assert!(empty_zero.messages.is_empty());
        assert!(empty_zero.timed_out);
        assert!(!empty_zero.ready());
        assert_eq!(empty_zero.cursor, 0);

        let empty_positive = bus.wait_for_message(&operator, 0, 5_000, 10).expect("poll");
        assert!(empty_positive.messages.is_empty());
        assert!(!empty_positive.timed_out);
        assert_eq!(empty_positive.cursor, 0);

        bus.send_to(&anvi, &operator, MessageKind::Request, "go")
            .expect("send");
        let ready = bus.wait_for_message(&operator, 0, 0, 10).expect("poll");
        assert!(ready.ready());
        assert!(!ready.timed_out);
        assert_eq!(ready.cursor, 1);
        let next = bus
            .wait_for_message(&operator, ready.cursor, 0, 10)
            .expect("poll");
        assert!(next.messages.is_empty());
        assert_eq!(next.cursor, 1);
    }

    #[test]
    fn bodies_are_sanitized_bounded_and_validated() {
        let mut bus = MessageBus::with_clock(clock());
        let anvi = AgentId::anvi();
        let operator = AgentId::browser_operator();
        let long = format!("a\u{7}b\n{}", "x".repeat(MAX_MESSAGE_BODY_BYTES + 100));
        let message = bus
            .send_to(&anvi, &operator, MessageKind::Notify, &long)
            .expect("send");
        assert!(message.body.len() <= MAX_MESSAGE_BODY_BYTES);
        assert!(!message.body.contains('\u{7}'));
        assert!(matches!(
            bus.send_to(&anvi, &operator, MessageKind::Notify, " \n \u{7} "),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            bus.send_to(&anvi, &anvi, MessageKind::Notify, "self"),
            Err(Error::Rejected(_))
        ));
        let bad = MessageDraft::new(anvi.clone(), operator.clone(), MessageKind::Notify, "x")
            .with_task_id("bad\ntask");
        assert!(matches!(bus.send(bad), Err(Error::Invalid(_))));
        assert_eq!(bus.latest_seq(), 1);
    }
}
