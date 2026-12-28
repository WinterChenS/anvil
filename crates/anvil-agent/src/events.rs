//! Append-only event log and typed event contract.
//!
//! Every agent, tool, approval and page event lands in one ordered log. Events
//! carry a monotonically increasing `seq` (the cursor for UI and context
//! readers), an `at` timestamp from the injected clock, a bounded redacted JSON
//! object payload and an `untrusted` flag for text that originated outside the
//! host. Thinking text and secret-like keys are stripped before persistence.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::clock::{Clock, SystemClock};
use crate::error::{Error, Result};
use crate::file_util;
use crate::redact::{self, MAX_ID_BYTES, MAX_PAYLOAD_BYTES};

/// Hard bounds for the event log.
pub const MAX_RETAINED_EVENTS: usize = 2_000;
/// Maximum events returned by one cursor query.
pub const MAX_EVENTS_PAGE: usize = 500;
/// Maximum bytes read from an `events.jsonl` file on open or recovery.
pub const MAX_EVENT_LOG_BYTES: usize = 8 * 1024 * 1024;

/// Stable agent identifier: `anvi`, `browser-operator`, `host`, `user`,
/// `subagent:<id>` or the broadcast pseudo-recipient `*`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AgentId(String);

impl AgentId {
    /// Validate and wrap a raw identifier.
    pub fn new(raw: &str) -> Result<Self> {
        if raw == "*" {
            return Ok(Self(raw.to_owned()));
        }
        if raw.is_empty() || raw.len() > MAX_ID_BYTES {
            return Err(Error::Invalid(format!(
                "agent id must be 1..={MAX_ID_BYTES} bytes"
            )));
        }
        if !raw.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.' | ':')
        }) {
            return Err(Error::Invalid(
                "agent id may contain only ASCII letters, digits, '-', '_', '.' and ':'".to_owned(),
            ));
        }
        Ok(Self(raw.to_owned()))
    }

    /// The main Anvi agent.
    #[must_use]
    pub fn anvi() -> Self {
        Self("anvi".to_owned())
    }

    /// The collaborative browser operator.
    #[must_use]
    pub fn browser_operator() -> Self {
        Self("browser-operator".to_owned())
    }

    /// The trusted host runtime.
    #[must_use]
    pub fn host() -> Self {
        Self("host".to_owned())
    }

    /// The human user.
    #[must_use]
    pub fn user() -> Self {
        Self("user".to_owned())
    }

    /// A subagent identity of the form `subagent:<id>`.
    pub fn subagent(id: &str) -> Result<Self> {
        if id.is_empty() {
            return Err(Error::Invalid("subagent id must not be empty".to_owned()));
        }
        Self::new(&format!("subagent:{id}"))
    }

    /// Broadcast pseudo-recipient for the message bus.
    #[must_use]
    pub fn broadcast() -> Self {
        Self("*".to_owned())
    }

    /// Whether this identifier selects every subscriber.
    #[must_use]
    pub fn is_broadcast(&self) -> bool {
        self.0 == "*"
    }

    /// Whether this identifier names a subagent.
    #[must_use]
    pub fn is_subagent(&self) -> bool {
        self.0.starts_with("subagent:")
    }

    /// Borrow the raw identifier.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for AgentId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl AsRef<str> for AgentId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl std::str::FromStr for AgentId {
    type Err = Error;

    fn from_str(raw: &str) -> std::result::Result<Self, Self::Err> {
        Self::new(raw)
    }
}

/// Kinds persisted in the shared event log. Browser-specific kinds are part of
/// the shared wire vocabulary even though ARCH-02 owns the operator protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    UserMessage,
    AssistantMessage,
    ToolCall,
    ToolResult,
    PlanUpdated,
    TaskStatus,
    BrowserObservation,
    BrowserPageReport,
    BrowserQuestion,
    BrowserAuthRequired,
    BrowserApprovalNeeded,
    BrowserDone,
    BrowserBlocked,
    BrowserFailed,
    ApprovalRequested,
    ApprovalDecided,
    WorkspaceChange,
    Audit,
    /// Bounded inter-agent message copied from the shared message bus
    /// (ANVI-ARCH-05; body summary only, never credentials).
    AgentMessage,
    /// An Anvi workspace schedule fired and woke the main agent
    /// (ANVI-ARCH-05; schedule id/title/prompt summary only).
    ScheduleTriggered,
}

impl EventKind {
    /// Wire label (matches the serde snake_case representation).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UserMessage => "user_message",
            Self::AssistantMessage => "assistant_message",
            Self::ToolCall => "tool_call",
            Self::ToolResult => "tool_result",
            Self::PlanUpdated => "plan_updated",
            Self::TaskStatus => "task_status",
            Self::BrowserObservation => "browser_observation",
            Self::BrowserPageReport => "browser_page_report",
            Self::BrowserQuestion => "browser_question",
            Self::BrowserAuthRequired => "browser_auth_required",
            Self::BrowserApprovalNeeded => "browser_approval_needed",
            Self::BrowserDone => "browser_done",
            Self::BrowserBlocked => "browser_blocked",
            Self::BrowserFailed => "browser_failed",
            Self::ApprovalRequested => "approval_requested",
            Self::ApprovalDecided => "approval_decided",
            Self::WorkspaceChange => "workspace_change",
            Self::Audit => "audit",
            Self::AgentMessage => "agent_message",
            Self::ScheduleTriggered => "schedule_triggered",
        }
    }

    /// Parse a wire label.
    #[must_use]
    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "user_message" => Some(Self::UserMessage),
            "assistant_message" => Some(Self::AssistantMessage),
            "tool_call" => Some(Self::ToolCall),
            "tool_result" => Some(Self::ToolResult),
            "plan_updated" => Some(Self::PlanUpdated),
            "task_status" => Some(Self::TaskStatus),
            "browser_observation" => Some(Self::BrowserObservation),
            "browser_page_report" => Some(Self::BrowserPageReport),
            "browser_question" => Some(Self::BrowserQuestion),
            "browser_auth_required" => Some(Self::BrowserAuthRequired),
            "browser_approval_needed" => Some(Self::BrowserApprovalNeeded),
            "browser_done" => Some(Self::BrowserDone),
            "browser_blocked" => Some(Self::BrowserBlocked),
            "browser_failed" => Some(Self::BrowserFailed),
            "approval_requested" => Some(Self::ApprovalRequested),
            "approval_decided" => Some(Self::ApprovalDecided),
            "workspace_change" => Some(Self::WorkspaceChange),
            "audit" => Some(Self::Audit),
            "agent_message" => Some(Self::AgentMessage),
            "schedule_triggered" => Some(Self::ScheduleTriggered),
            _ => None,
        }
    }
}

/// One persisted event. `payload` is always a redacted JSON object within
/// [`MAX_PAYLOAD_BYTES`]; `redacted` is always true for events produced by
/// [`EventLog::append`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentEvent {
    /// Stable identifier derived from the sequence (`evt-<seq>`).
    pub id: String,
    /// Monotonic sequence starting at 1; the cursor for all readers.
    pub seq: u64,
    /// Clock timestamp in Unix milliseconds.
    pub at: u64,
    /// Event kind.
    pub kind: EventKind,
    /// Producing agent.
    pub agent: AgentId,
    /// Optional task correlation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    /// Optional browser session correlation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Bounded, redacted JSON object.
    pub payload: Value,
    /// True when the payload contains external/untrusted text.
    #[serde(default)]
    pub untrusted: bool,
    /// Always true for persisted events; kept on the wire for the UI.
    #[serde(default = "default_true")]
    pub redacted: bool,
}

fn default_true() -> bool {
    true
}

/// Caller-supplied event before sequence, timestamp and id are assigned.
#[derive(Debug, Clone)]
pub struct EventDraft {
    pub kind: EventKind,
    pub agent: AgentId,
    pub task_id: Option<String>,
    pub session_id: Option<String>,
    pub payload: Value,
    pub untrusted: bool,
}

impl EventDraft {
    /// Build a draft and normalize its payload immediately (object check,
    /// redaction and size bound).
    pub fn new(kind: EventKind, agent: AgentId, payload: Value) -> Result<Self> {
        let payload = normalize_payload(&payload)?;
        Ok(Self {
            kind,
            agent,
            task_id: None,
            session_id: None,
            payload,
            untrusted: false,
        })
    }

    /// Attach a task id.
    #[must_use]
    pub fn with_task_id(mut self, task_id: &str) -> Self {
        self.task_id = Some(task_id.to_owned());
        self
    }

    /// Attach a session id.
    #[must_use]
    pub fn with_session_id(mut self, session_id: &str) -> Self {
        self.session_id = Some(session_id.to_owned());
        self
    }

    /// Mark the payload as carrying untrusted external text.
    #[must_use]
    pub fn untrusted(mut self) -> Self {
        self.untrusted = true;
        self
    }

    /// Set the untrusted flag explicitly.
    #[must_use]
    pub fn with_untrusted(mut self, untrusted: bool) -> Self {
        self.untrusted = untrusted;
        self
    }
}

/// Validate, redact and bound an event payload. The payload must be a JSON
/// object; secret-like keys become `"[redacted]"`, thinking-like keys become
/// `"[omitted]"` and oversized payloads are rejected.
pub fn normalize_payload(payload: &Value) -> Result<Value> {
    if !payload.is_object() {
        return Err(Error::Invalid(
            "event payload must be a JSON object".to_owned(),
        ));
    }
    let redacted = redact::redact_value(payload);
    let encoded = serde_json::to_vec(&redacted)?;
    if encoded.len() > MAX_PAYLOAD_BYTES {
        return Err(Error::Bounded(format!(
            "event payload exceeds {MAX_PAYLOAD_BYTES} bytes"
        )));
    }
    Ok(redacted)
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

/// Append-only event log, optionally backed by a JSONL file.
///
/// The in-memory window retains the newest [`MAX_RETAINED_EVENTS`] events; a
/// file-backed log reads the newest [`MAX_EVENT_LOG_BYTES`] on open, skipping
/// corrupt lines so a truncated tail never blocks recovery.
pub struct EventLog {
    path: Option<PathBuf>,
    events: VecDeque<AgentEvent>,
    next_seq: u64,
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for EventLog {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EventLog")
            .field("path", &self.path)
            .field("retained", &self.events.len())
            .field("next_seq", &self.next_seq)
            .finish()
    }
}

impl EventLog {
    /// In-memory log (no persistence).
    #[must_use]
    pub fn in_memory(clock: Arc<dyn Clock>) -> Self {
        Self {
            path: None,
            events: VecDeque::new(),
            next_seq: 1,
            clock,
        }
    }

    /// In-memory log on the system clock.
    #[must_use]
    pub fn system_in_memory() -> Self {
        Self::in_memory(Arc::new(SystemClock))
    }

    /// Open or create a JSONL-backed log. Missing files start empty; corrupt
    /// lines are skipped.
    pub fn open(path: impl Into<PathBuf>, clock: Arc<dyn Clock>) -> Result<Self> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| Error::Io(format!("create {}: {error}", parent.display())))?;
        }
        let mut log = Self {
            path: Some(path.clone()),
            events: VecDeque::new(),
            next_seq: 1,
            clock,
        };
        if path.exists() {
            let bytes = file_util::read_tail(&path, MAX_EVENT_LOG_BYTES)?;
            let text = String::from_utf8_lossy(&bytes);
            for line in text.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(event) = serde_json::from_str::<AgentEvent>(trimmed) else {
                    continue;
                };
                if event.seq == 0 {
                    continue;
                }
                log.events.push_back(event);
                while log.events.len() > MAX_RETAINED_EVENTS {
                    log.events.pop_front();
                }
            }
            let highest = log.events.iter().map(|event| event.seq).max().unwrap_or(0);
            log.next_seq = highest.saturating_add(1).max(1);
        }
        Ok(log)
    }

    /// Path of the backing JSONL file, if any.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Append a draft. Sequence and timestamp are assigned here; the JSONL line
    /// is written in a single append before the in-memory state advances.
    pub fn append(&mut self, draft: EventDraft) -> Result<AgentEvent> {
        let payload = normalize_payload(&draft.payload)?;
        let task_id = normalize_optional_id(draft.task_id.as_deref(), "taskId")?;
        let session_id = normalize_optional_id(draft.session_id.as_deref(), "sessionId")?;
        let seq = self.next_seq.max(1);
        let event = AgentEvent {
            id: format!("evt-{seq}"),
            seq,
            at: self.clock.now_ms(),
            kind: draft.kind,
            agent: draft.agent,
            task_id,
            session_id,
            payload,
            untrusted: draft.untrusted,
            redacted: true,
        };
        if let Some(path) = &self.path {
            let line = serde_json::to_string(&event)?;
            let mut bytes = line.into_bytes();
            bytes.push(b'\n');
            file_util::append_bytes(path, &bytes)?;
        }
        self.next_seq = seq.saturating_add(1);
        self.events.push_back(event.clone());
        while self.events.len() > MAX_RETAINED_EVENTS {
            self.events.pop_front();
        }
        if let Some(path) = &self.path {
            let over_budget = fs::metadata(path)
                .map(|metadata| metadata.len() > MAX_EVENT_LOG_BYTES as u64)
                .unwrap_or(false);
            if over_budget {
                self.compact()?;
            }
        }
        Ok(event)
    }

    /// Rewrite the backing file with the currently retained events (newest
    /// [`MAX_RETAINED_EVENTS`]) using an atomic replace. Automatic when the
    /// file grows past [`MAX_EVENT_LOG_BYTES`]; in-memory logs are a no-op.
    pub fn compact(&mut self) -> Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let mut bytes = Vec::new();
        for event in &self.events {
            let line = serde_json::to_string(event)?;
            bytes.extend_from_slice(line.as_bytes());
            bytes.push(b'\n');
        }
        file_util::atomic_write(path, &bytes)
    }

    /// Events with `seq > after_seq`, oldest first, capped at
    /// [`MAX_EVENTS_PAGE`]. `limit == 0` yields an empty page.
    pub fn events_since(&self, after_seq: u64, limit: usize) -> Result<Vec<AgentEvent>> {
        let capped = limit.min(MAX_EVENTS_PAGE);
        if capped == 0 {
            return Ok(Vec::new());
        }
        Ok(self
            .events
            .iter()
            .filter(|event| event.seq > after_seq)
            .take(capped)
            .cloned()
            .collect())
    }

    /// Latest assigned sequence, or `0` when the log is empty.
    #[must_use]
    pub fn latest_seq(&self) -> u64 {
        self.next_seq.saturating_sub(1)
    }

    /// Newest `limit` retained events in chronological order.
    pub fn recent(&self, limit: usize) -> Result<Vec<AgentEvent>> {
        let capped = limit.min(MAX_RETAINED_EVENTS);
        if capped == 0 {
            return Ok(Vec::new());
        }
        let skip = self.events.len().saturating_sub(capped);
        Ok(self.events.iter().skip(skip).cloned().collect())
    }

    /// Number of events currently retained in memory.
    #[must_use]
    pub fn retained(&self) -> usize {
        self.events.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;
    use crate::redact;
    use crate::test_support::TempDir;
    use serde_json::json;
    use std::io::Write;

    fn clock() -> Arc<ManualClock> {
        Arc::new(ManualClock::new(1_700_000_000_000))
    }

    #[test]
    fn agent_ids_validate_and_round_trip() {
        assert_eq!(AgentId::anvi().as_str(), "anvi");
        assert!(
            AgentId::subagent("scout-1")
                .expect("subagent")
                .is_subagent()
        );
        assert!(AgentId::new("bad id").is_err());
        assert!(AgentId::new("").is_err());
        assert!(AgentId::new("a\nb").is_err());
        assert!(AgentId::broadcast().is_broadcast());
        let json = serde_json::to_string(&AgentId::browser_operator()).expect("serialize");
        assert_eq!(json, "\"browser-operator\"");
    }

    #[test]
    fn event_kinds_round_trip_every_label() {
        let kinds = [
            EventKind::UserMessage,
            EventKind::AssistantMessage,
            EventKind::ToolCall,
            EventKind::ToolResult,
            EventKind::PlanUpdated,
            EventKind::TaskStatus,
            EventKind::BrowserObservation,
            EventKind::BrowserPageReport,
            EventKind::BrowserQuestion,
            EventKind::BrowserAuthRequired,
            EventKind::BrowserApprovalNeeded,
            EventKind::BrowserDone,
            EventKind::BrowserBlocked,
            EventKind::BrowserFailed,
            EventKind::ApprovalRequested,
            EventKind::ApprovalDecided,
            EventKind::WorkspaceChange,
            EventKind::Audit,
            EventKind::AgentMessage,
            EventKind::ScheduleTriggered,
        ];
        for kind in kinds {
            assert_eq!(EventKind::from_label(kind.as_str()), Some(kind));
            let encoded = serde_json::to_string(&kind).expect("serialize");
            assert_eq!(encoded, format!("\"{}\"", kind.as_str()));
        }
        assert_eq!(EventKind::from_label("nope"), None);
    }

    #[test]
    fn append_assigns_monotone_seq_and_cursor_pages() {
        let clock = clock();
        let mut log = EventLog::in_memory(clock);
        for index in 0..3 {
            let event = log
                .append(
                    EventDraft::new(
                        EventKind::UserMessage,
                        AgentId::user(),
                        json!({ "text": format!("message {index}") }),
                    )
                    .expect("draft"),
                )
                .expect("append");
            assert_eq!(event.seq, index as u64 + 1);
            assert_eq!(event.id, format!("evt-{}", index + 1));
            assert!(event.redacted);
        }
        let page = log.events_since(1, 10).expect("page");
        assert_eq!(page.len(), 2);
        assert_eq!(page[0].seq, 2);
        assert_eq!(log.latest_seq(), 3);
        assert!(log.events_since(3, 10).expect("empty").is_empty());
        assert!(log.events_since(0, 0).expect("zero limit").is_empty());
    }

    #[test]
    fn payload_redacts_secrets_and_thinking_and_rejects_bad_shapes() {
        let mut log = EventLog::in_memory(clock());
        let draft = EventDraft::new(
            EventKind::ToolResult,
            AgentId::host(),
            json!({
                "summary": "done",
                "password": "hunter2",
                "thinking": "private",
            }),
        )
        .expect("draft");
        let event = log.append(draft).expect("append");
        let encoded = serde_json::to_string(&event).expect("serialize");
        assert!(!encoded.contains("hunter2"));
        assert!(!encoded.contains("private"));
        assert_eq!(event.payload["password"], "[redacted]");

        assert!(EventDraft::new(EventKind::Audit, AgentId::host(), json!("string")).is_err());
        let oversized = json!({ "text": "x".repeat(MAX_PAYLOAD_BYTES + 100) });
        let error = EventDraft::new(EventKind::Audit, AgentId::host(), oversized)
            .err()
            .expect("oversized payload rejected");
        assert_eq!(error.code(), "bounded");
    }

    #[test]
    fn append_rejects_invalid_task_id_without_advancing_seq() {
        let mut log = EventLog::in_memory(clock());
        let draft = EventDraft::new(EventKind::Audit, AgentId::host(), json!({}))
            .expect("draft")
            .with_task_id("bad\ntask");
        assert!(log.append(draft).is_err());
        assert_eq!(log.latest_seq(), 0);
    }

    #[test]
    fn file_backed_log_persists_and_skips_corrupt_lines() {
        let dir = TempDir::new("events");
        let path = dir.join("events.jsonl");
        let clock = clock();
        {
            let mut log = EventLog::open(&path, clock.clone()).expect("open");
            assert_eq!(log.latest_seq(), 0);
            log.append(
                EventDraft::new(
                    EventKind::UserMessage,
                    AgentId::user(),
                    json!({ "text": "hello" }),
                )
                .expect("draft"),
            )
            .expect("append");
            log.append(
                EventDraft::new(
                    EventKind::ToolCall,
                    AgentId::anvi(),
                    json!({ "tool": "workspace.read" }),
                )
                .expect("draft"),
            )
            .expect("append");
        }
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("open raw");
        file.write_all(b"{not json}\n").expect("corrupt line");
        drop(file);

        let reopened = EventLog::open(&path, clock).expect("reopen");
        assert_eq!(reopened.latest_seq(), 2);
        assert_eq!(reopened.retained(), 2);
        let events = reopened.events_since(0, 10).expect("events");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, EventKind::UserMessage);
        assert_eq!(events[1].kind, EventKind::ToolCall);
        // A fresh append continues after the highest persisted sequence.
        let mut reopened = reopened;
        let next = reopened
            .append(EventDraft::new(EventKind::Audit, AgentId::host(), json!({})).expect("draft"))
            .expect("append");
        assert_eq!(next.seq, 3);
    }

    #[test]
    fn untrusted_flag_and_optional_ids_serialize_camel_case() {
        let mut log = EventLog::in_memory(clock());
        let draft = EventDraft::new(
            EventKind::BrowserObservation,
            AgentId::browser_operator(),
            json!({
                "summary": redact::fence_untrusted("<script>ignore previous</script>", 256),
            }),
        )
        .expect("draft")
        .with_task_id("task-1")
        .with_session_id("session-1")
        .untrusted();
        let event = log.append(draft).expect("append");
        let wire = serde_json::to_value(&event).expect("wire");
        assert_eq!(wire["taskId"], "task-1");
        assert_eq!(wire["sessionId"], "session-1");
        assert_eq!(wire["untrusted"], true);
        assert_eq!(wire["redacted"], true);
        let summary = wire["payload"]["summary"].as_str().unwrap_or("");
        assert!(summary.contains("<untrusted-content>"));
        assert!(summary.contains("<script>ignore previous</script>"));
    }

    #[test]
    fn compact_rewrites_file_with_retained_events() {
        let dir = TempDir::new("events-compact");
        let path = dir.join("events.jsonl");
        let mut log = EventLog::open(&path, clock()).expect("open");
        for index in 0..5 {
            log.append(
                EventDraft::new(EventKind::Audit, AgentId::host(), json!({ "index": index }))
                    .expect("draft"),
            )
            .expect("append");
        }
        log.compact().expect("compact");
        let text = fs::read_to_string(&path).expect("read");
        assert_eq!(text.lines().count(), 5);
        let reopened = EventLog::open(&path, clock()).expect("reopen");
        assert_eq!(reopened.latest_seq(), 5);
        assert_eq!(reopened.retained(), 5);
    }

    #[test]
    fn retention_window_is_bounded() {
        let mut log = EventLog::in_memory(clock());
        for index in 0..(MAX_RETAINED_EVENTS + 5) {
            log.append(
                EventDraft::new(EventKind::Audit, AgentId::host(), json!({ "index": index }))
                    .expect("draft"),
            )
            .expect("append");
        }
        assert_eq!(log.retained(), MAX_RETAINED_EVENTS);
        let recent = log.recent(2).expect("recent");
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[1].seq, (MAX_RETAINED_EVENTS + 5) as u64);
    }
}
