//! Independent, bounded persistence for the SUPERBOT-CORE timeline.
//!
//! Storage is one JSON file under `<dataDir>/superbot/state.json`, never the
//! chat ledger or catalog. It is created only on the first enabled mutation,
//! written atomically (temp + rename) and read tolerantly: a missing, damaged or
//! unwritable file must never stop the app or leak into ordinary chat.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(crate) const MAX_TASKS: usize = 100;
pub(crate) const MAX_PENDING: usize = 50;
pub(crate) const MAX_FOLLOWED: usize = 200;
pub(crate) const MAX_RESOLVED_APPROVALS: usize = 200;
pub(crate) const MAX_APPROVAL_HISTORY: usize = 100;
pub(crate) const MAX_PENDING_HISTORY: usize = 100;
pub(crate) const MAX_TASK_ATTACHMENTS: usize = 8;
pub(crate) const MAX_TASK_SESSION_ID_CHARS: usize = 160;
pub(crate) const MAX_TEXT_CHARS: usize = 16_000;
pub(crate) const CONTEXT_TRIGGER_CHARS: usize = 10_000;
pub(crate) const CONTEXT_SUMMARY_MAX_CHARS: usize = 3_000;
pub(crate) const CONTEXT_KEEP_RECENT_MESSAGES: usize = 4;
pub(crate) const MAX_COMPACTIONS: usize = 50;
pub(crate) const MAX_GOALS: usize = 100;
pub(crate) const MAX_GOAL_STEPS: usize = 20;
pub(crate) const MAX_GOAL_TITLE_CHARS: usize = 120;
pub(crate) const MAX_GOAL_DESCRIPTION_CHARS: usize = 1_000;
pub(crate) const MAX_GOAL_STEP_CHARS: usize = 200;
pub(crate) const MAX_INPUT_ATTACHMENTS: usize = 8;
pub(crate) const MAX_ATTACHMENT_PATH_CHARS: usize = 1024;
pub(crate) const MAX_ATTACHMENT_NAME_CHARS: usize = 200;
pub(crate) const MAX_ATTACHMENT_LABEL_CHARS: usize = 80;

/// Persisted switches. Defaults: enabled on (but idle until a send; no Pi
/// starts and the scheduler stays dormant while proactive is off), proactive
/// off, content-driven proactive replies off, idle 60 minutes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Config {
    pub enabled: bool,
    pub proactive: bool,
    pub proactive_auto_reply: bool,
    pub idle_minutes: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            proactive: false,
            proactive_auto_reply: false,
            idle_minutes: 60,
        }
    }
}

/// One user-selected file or folder carried into a Super Bot turn. Paths are
/// absolute and canonicalized when the command is accepted; file content is
/// never stored here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InputAttachment {
    /// `file` | `dir`.
    pub kind: String,
    pub name: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
}

/// One line in the superbot timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Message {
    pub id: String,
    /// `user` | `assistant` | `followup` | `system`.
    pub role: String,
    pub text: String,
    pub at: i64,
    /// Attachment metadata for one user turn. Empty on older saved states and
    /// non-user messages; serialized only when present.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<InputAttachment>,
    /// Model-facing text when it must differ from the visible `text` (for
    /// example an inline login credential the host replaced by the safe
    /// marker). Serialized as `modelText`; absent when identical to `text`
    /// and never exposed in the UI snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_text: Option<String>,
}

/// Enforce the stored attachment bounds on load and before every write.
pub(crate) fn bound_input_attachments(attachments: &mut Vec<InputAttachment>) {
    attachments.truncate(MAX_INPUT_ATTACHMENTS);
    for attachment in attachments.iter_mut() {
        attachment.name = truncate_chars(&attachment.name, MAX_ATTACHMENT_NAME_CHARS);
        attachment.path = truncate_chars(&attachment.path, MAX_ATTACHMENT_PATH_CHARS);
        if let Some(label) = &attachment.label {
            attachment.label = Some(truncate_chars(label, MAX_ATTACHMENT_LABEL_CHARS));
        }
    }
}

/// Text the model sees for one timeline message: the host-sanitized
/// `model_text` when it differs from the visible text, otherwise the visible
/// text itself (older saved states and every non-credential message).
pub(crate) fn message_model_text(message: &Message) -> &str {
    match message.model_text.as_deref() {
        Some(text) if !text.is_empty() => text,
        _ => &message.text,
    }
}

/// Enforce the stored message bounds on load and before every write. The
/// visible text and the model-only text are each capped at [`MAX_TEXT_CHARS`];
/// a `model_text` equal to the visible text carries no separation and is
/// dropped.
pub(crate) fn bound_message(message: &mut Message) {
    message.text = truncate_chars(&message.text, MAX_TEXT_CHARS);
    if let Some(model_text) = message.model_text.as_deref() {
        let bounded = truncate_chars(model_text, MAX_TEXT_CHARS);
        message.model_text = (!bounded.is_empty() && bounded != message.text).then_some(bounded);
    }
    bound_input_attachments(&mut message.attachments);
}

/// One browser/action task as shown in the timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Task {
    pub id: String,
    /// `browser` | `action` | `subagent`.
    pub kind: String,
    pub title: String,
    pub status: String,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<String>,
    /// Host-owned native run id for a generic subagent task, when started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// Host session id of the delegated Bot session this task drives, when the
    /// action layer reports one. Absent on browser tasks and older saved tasks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Host-derived rich attachment cards from this task's real action result.
    /// Empty for browser tasks, failed actions and older saved tasks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Value>,
    /// Assistant message the task was requested from; absent on older saved
    /// tasks and when the turn produced no assistant reply.
    #[serde(default)]
    pub anchor_message_id: Option<String>,
    /// Host time the task was created (Unix ms); 0 on older saved tasks.
    #[serde(default)]
    pub created_at: i64,}

/// A pending decision recorded by the main bot for proactive follow-up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Pending {
    pub id: String,
    /// Stable content key used for cross-restart de-duplication.
    pub key: String,
    pub title: String,
    pub background: String,
    pub options: Vec<String>,
    pub next: String,
    pub at: i64,
    /// Assistant message the pending card was attached to when recorded;
    /// absent on older entries and when no assistant reply exists yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_message_id: Option<String>,
}

/// De-duplication record: one pending item was already followed up at `at`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Followed {
    pub key: String,
    pub at: i64,
}

/// One chosen pending decision kept for the trusted UI history.
///
/// Only display-safe fields: the pending card is restored from these bounded,
/// host-redacted fields and the user's echo is the real appended user message.
/// `id` is the pending id and de-duplication key; one pending chooses once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PendingChoice {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub background: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub next: String,
    pub selected_index: u32,
    pub selected_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_message_id: Option<String>,
    pub at: i64,
}

/// One resolved approval decision kept for the trusted UI history.
///
/// Only display-safe fields: no prepared payload, token, preconditions or
/// secrets. `preview` is host-redacted before storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ApprovalHistory {
    /// The host approval id. Reused as the de-duplication key.
    pub id: String,
    pub task_id: String,
    /// Assistant message the approval card was attached to; absent on older
    /// entries and in snapshots built without an assistant message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_message_id: Option<String>,
    pub title: String,
    pub preview: String,
    /// `approved` | `rejected` | `expired`.
    pub decision: String,
    pub decided_at: i64,
}

/// Rolling host-side summary of compacted timeline messages.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct ContextSummary {
    pub text: String,
    /// Id of the newest message already covered by this summary. Messages after
    /// it remain uncompacted and travel verbatim in the prompt.
    pub through_message_id: Option<String>,
    /// Cumulative count of messages covered by the active summary.
    pub covered_messages: u32,
    pub updated_at: i64,
    /// `auto` | `manual`.
    pub trigger: String,
}

/// One completed host-side compaction, recorded as a timeline marker.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Compaction {
    pub id: String,
    pub at: i64,
    /// `auto` | `manual`.
    pub trigger: String,
    pub through_message_id: Option<String>,
    /// Number of messages folded by this compaction.
    pub covered_messages: u32,
    /// Raw characters of the messages folded in this compaction.
    pub before_chars: u32,
    /// Characters of the resulting summary.
    pub after_chars: u32,
}

/// One plan step of a persistent goal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GoalStep {
    pub text: String,
    /// `pending` | `active` | `completed` | `skipped`.
    pub status: String,
}

/// One persistent long-running goal with its plan steps. Goals only record
/// state: nothing here executes on its own after a restart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Goal {
    pub id: String,
    pub title: String,
    pub description: String,
    /// `active` | `paused` | `completed` | `cancelled`.
    pub status: String,
    pub steps: Vec<GoalStep>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_message_id: Option<String>,
}

/// Everything that survives a restart. Pending approvals are deliberately not
/// here: an operation must never become executable again after restart.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Persisted {
    #[serde(default)]
    pub config: Config,
    #[serde(default)]
    pub messages: Vec<Message>,
    #[serde(default)]
    pub tasks: Vec<Task>,
    #[serde(default)]
    pub pending: Vec<Pending>,
    #[serde(default)]
    pub followed: Vec<Followed>,
    #[serde(default)]
    pub last_followup_day: Option<String>,
    #[serde(default)]
    pub resolved_approvals: Vec<String>,
    #[serde(default)]
    pub approval_history: Vec<ApprovalHistory>,
    #[serde(default)]
    pub pending_history: Vec<PendingChoice>,
    #[serde(default)]
    pub context_summary: Option<ContextSummary>,
    #[serde(default)]
    pub compactions: Vec<Compaction>,
    #[serde(default)]
    pub goals: Vec<Goal>,
    #[serde(default)]
    pub seq: u64,
}

impl Persisted {
    /// Enforce the bounds on load and before every write.
    /// Enforce the bounds on load and before every write. Messages are never
    /// drained: the full timeline is kept and older turns move into the host
    /// side context summary instead of disappearing.
    pub(crate) fn bound(&mut self) {
        if self.tasks.len() > MAX_TASKS {
            let drain = self.tasks.len() - MAX_TASKS;
            self.tasks.drain(0..drain);
        }
        if self.pending.len() > MAX_PENDING {
            let drain = self.pending.len() - MAX_PENDING;
            self.pending.drain(0..drain);
        }
        if self.followed.len() > MAX_FOLLOWED {
            self.followed.sort_by_key(|entry| entry.at);
            let drain = self.followed.len() - MAX_FOLLOWED;
            self.followed.drain(0..drain);
        }
        if self.resolved_approvals.len() > MAX_RESOLVED_APPROVALS {
            let drain = self.resolved_approvals.len() - MAX_RESOLVED_APPROVALS;
            self.resolved_approvals.drain(0..drain);
        }
        if self.approval_history.len() > MAX_APPROVAL_HISTORY {
            let drain = self.approval_history.len() - MAX_APPROVAL_HISTORY;
            self.approval_history.drain(0..drain);
        }
        if self.pending_history.len() > MAX_PENDING_HISTORY {
            let drain = self.pending_history.len() - MAX_PENDING_HISTORY;
            self.pending_history.drain(0..drain);
        }
        if self.compactions.len() > MAX_COMPACTIONS {
            self.compactions.sort_by_key(|entry| entry.at);
            let drain = self.compactions.len() - MAX_COMPACTIONS;
            self.compactions.drain(0..drain);
        }
        bound_goals(&mut self.goals);
        if let Some(summary) = &mut self.context_summary {
            summary.text = truncate_chars(&summary.text, CONTEXT_SUMMARY_MAX_CHARS);
        }
        for message in &mut self.messages {
            bound_message(message);
        }
        for task in &mut self.tasks {
            bound_task_session_id(&mut task.session_id);
            let task_id = task.id.clone();
            task.attachments = task
                .attachments
                .drain(..)
                .filter_map(|attachment| {
                    if attachment.get("kind").and_then(serde_json::Value::as_str)
                        == Some("credential_request")
                    {
                        super::credential::sanitize_persisted_attachment(&attachment, &task_id)
                    } else {
                        Some(attachment)
                    }
                })
                .collect();
            task.attachments.truncate(MAX_TASK_ATTACHMENTS);
        }
    }
}

/// Enforce the stored bound on one task session id: trimmed, no control
/// characters, bounded to [`MAX_TASK_SESSION_ID_CHARS`]; an empty or invalid
/// value clears the field instead of persisting a broken binding.
pub(crate) fn bound_task_session_id(session_id: &mut Option<String>) {
    if let Some(raw) = session_id.as_deref() {
        let cleaned = truncate_chars(raw.trim(), MAX_TASK_SESSION_ID_CHARS);
        if cleaned.is_empty() || cleaned.chars().any(char::is_control) {
            *session_id = None;
        } else {
            *session_id = Some(cleaned);
        }
    }
}

/// Bound goals to [`MAX_GOALS`] and their fields to the stored limits. Active
/// and paused goals are kept first: when over the limit the oldest terminal
/// goal (by updated, then created time and id) is removed; if every goal is
/// still open, the oldest goal by created time is removed. The result is
/// deterministic for a given input list.
pub(crate) fn bound_goals(goals: &mut Vec<Goal>) {
    for goal in goals.iter_mut() {
        goal.title = truncate_chars(&goal.title, MAX_GOAL_TITLE_CHARS);
        goal.description = truncate_chars(&goal.description, MAX_GOAL_DESCRIPTION_CHARS);
        if goal.steps.len() > MAX_GOAL_STEPS {
            goal.steps.truncate(MAX_GOAL_STEPS);
        }
        for step in &mut goal.steps {
            step.text = truncate_chars(&step.text, MAX_GOAL_STEP_CHARS);
        }
    }
    while goals.len() > MAX_GOALS {
        let terminal = goals
            .iter()
            .enumerate()
            .filter(|(_, goal)| !matches!(goal.status.as_str(), "active" | "paused"))
            .min_by(|(_, left), (_, right)| {
                (left.updated_at, left.created_at, left.id.as_str())
                    .cmp(&(right.updated_at, right.created_at, right.id.as_str()))
            })
            .map(|(index, _)| index);
        let index = terminal.unwrap_or_else(|| {
            goals
                .iter()
                .enumerate()
                .min_by(|(_, left), (_, right)| {
                    (left.created_at, left.updated_at, left.id.as_str())
                        .cmp(&(right.created_at, right.updated_at, right.id.as_str()))
                })
                .map(|(index, _)| index)
                .unwrap_or(0)
        });
        goals.remove(index);
    }
}

pub(crate) fn state_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("superbot")
}

pub(crate) fn state_file(data_dir: &Path) -> PathBuf {
    state_dir(data_dir).join("state.json")
}

/// Read the state. Never fails: missing/damaged files yield defaults.
pub(crate) fn load(data_dir: &Path) -> (Persisted, Option<String>) {
    let path = state_file(data_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (Persisted::default(), None);
        }
        Err(error) => {
            return (
                Persisted::default(),
                Some(format!(
                    "superbot: read storage {}: {error}; using defaults",
                    path.display()
                )),
            );
        }
    };
    match serde_json::from_str::<Persisted>(&text) {
        Ok(mut state) => {
            state.bound();
            (state, None)
        }
        Err(error) => (
            Persisted::default(),
            Some(format!(
                "superbot: storage {} is damaged ({error}); using defaults",
                path.display()
            )),
        ),
    }
}

/// Write atomically. Failures are returned so the host can log them; the
/// in-memory state keeps working regardless.
pub(crate) fn save(data_dir: &Path, state: &Persisted) -> Result<(), String> {
    let dir = state_dir(data_dir);
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("superbot: persist mkdir {}: {error}", dir.display()))?;
    let path = state_file(data_dir);
    let temp = dir.join(format!("state.json.tmp-{}", std::process::id()));
    let mut bounded = state.clone();
    bounded.bound();
    let body = serde_json::to_string_pretty(&bounded)
        .map_err(|error| format!("superbot: persist encode: {error}"))?;
    std::fs::write(&temp, body.as_bytes())
        .map_err(|error| format!("superbot: persist write {}: {error}", temp.display()))?;
    std::fs::rename(&temp, &path).map_err(|error| {
        let _ = std::fs::remove_file(&temp);
        format!("superbot: persist replace {}: {error}", path.display())
    })
}

/// Character-safe truncation (never slices into a UTF-8 code point).
pub(crate) fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

/// Normalise a string into a non-empty truncation capped at `max_chars`.
pub(crate) fn clean_text(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    truncate_chars(trimmed, max_chars)
}

/// Stable de-duplication key for a pending decision: title + background, case
/// folded and whitespace collapsed. Host-generated, so a model cannot mint a
/// "new" decision by changing only its id.
pub(crate) fn pending_key(title: &str, background: &str) -> String {
    let normalize = |text: &str| {
        text.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    let mut key = normalize(title);
    key.push('|');
    key.push_str(&normalize(background));
    truncate_chars(&key, 240)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_is_character_safe() {
        let long = "你好世界".repeat(10);
        let short = truncate_chars(&long, 5);
        // `max_chars` is the bound including the ellipsis marker.
        assert_eq!(short.chars().count(), 5);
        assert_eq!(short, "你好世界…");
        assert_eq!(clean_text("  hi  ", 10), "hi");
    }

    #[test]
    fn bounds_keep_all_messages_and_trim_other_entries() {
        let mut state = Persisted::default();
        let total = 250;
        for i in 0..total {
            state.messages.push(Message {
                id: format!("m-{i}"),
                role: "user".into(),
                text: "x".into(),
                at: i as i64,
                attachments: Vec::new(),
                model_text: None,
            });
        }
        for i in 0..(MAX_TASKS + 5) {
            state.tasks.push(Task {
                id: format!("t-{i}"),
                kind: "action".into(),
                title: "t".into(),
                status: "completed".into(),
                detail: String::new(),
                plan: None,
                step: None,
                tab_id: None,
                run_id: None,
                session_id: None,
                attachments: Vec::new(),
                anchor_message_id: None,
                created_at: 0,
            });
        }
        for i in 0..(MAX_PENDING + 5) {
            state.pending.push(Pending {
                id: format!("p-{i}"),
                key: format!("k-{i}"),
                title: format!("p-{i}"),
                background: String::new(),
                options: Vec::new(),
                next: String::new(),
                at: i as i64,
                anchor_message_id: None,
            });
        }
        for i in 0..(MAX_COMPACTIONS + 5) {
            state.compactions.push(Compaction {
                id: format!("cmp-{i}"),
                at: i as i64,
                trigger: "auto".into(),
                through_message_id: Some(format!("m-{i}")),
                covered_messages: 1,
                before_chars: 10,
                after_chars: 5,
            });
        }
        state.context_summary = Some(ContextSummary {
            text: "长".repeat(CONTEXT_SUMMARY_MAX_CHARS + 50),
            through_message_id: Some("m-0".into()),
            covered_messages: 1,
            updated_at: 1,
            trigger: "auto".into(),
        });
        state.bound();
        assert_eq!(state.messages.len(), total, "messages must never be drained");
        assert_eq!(state.messages[0].id, "m-0");
        assert_eq!(state.messages[total - 1].id, format!("m-{}", total - 1));
        assert_eq!(state.tasks.len(), MAX_TASKS);
        assert_eq!(state.tasks[0].id, "t-5");
        assert_eq!(state.pending.len(), MAX_PENDING);
        assert_eq!(state.pending[0].id, "p-5");
        assert_eq!(state.compactions.len(), MAX_COMPACTIONS);
        assert_eq!(state.compactions[0].id, "cmp-5");
        assert_eq!(
            state.compactions.last().unwrap().id,
            format!("cmp-{}", MAX_COMPACTIONS + 4)
        );
        assert_eq!(
            state.context_summary.as_ref().unwrap().text.chars().count(),
            CONTEXT_SUMMARY_MAX_CHARS
        );
    }

    #[test]
    fn pending_key_ignores_case_and_spacing() {
        assert_eq!(
            pending_key("选择 供应商", "两家报价差异 12%"),
            pending_key("选择  供应商", "两家报价差异 12%")
        );
        assert_ne!(
            pending_key("A", "背景"),
            pending_key("B", "背景")
        );
    }

    #[test]
    fn model_text_round_trips_only_when_it_differs_and_legacy_messages_load_without_it() {
        let legacy: Message = serde_json::from_str(
            r#"{"id":"m-1","role":"user","text":"账号：admin 密码：raw","at":7}"#,
        )
        .expect("legacy message without modelText");
        assert_eq!(legacy.model_text, None);
        assert_eq!(message_model_text(&legacy), "账号：admin 密码：raw");
        let legacy_json = serde_json::to_value(&legacy).expect("serialize");
        assert!(legacy_json.get("modelText").is_none());

        let sanitized = "账号：[凭证已通过安全存储提供] 密码：[凭证已通过安全存储提供]";
        let mut split = legacy;
        split.model_text = Some(sanitized.into());
        assert_eq!(message_model_text(&split), sanitized);
        let value = serde_json::to_value(&split).expect("serialize");
        assert_eq!(value["modelText"], serde_json::json!(sanitized));
        assert_eq!(value["text"], serde_json::json!("账号：admin 密码：raw"));
        let restored: Message = serde_json::from_value(value).expect("round trip");
        assert_eq!(restored, split);
    }

    #[test]
    fn bound_message_bounds_both_fields_and_drops_redundant_model_text() {
        let mut message = Message {
            id: "m-1".into(),
            role: "user".into(),
            text: format!("RAW{}", "长".repeat(MAX_TEXT_CHARS + 50)),
            at: 1,
            attachments: Vec::new(),
            model_text: Some(format!("SAFE{}", "短".repeat(MAX_TEXT_CHARS + 50))),
        };
        bound_message(&mut message);
        assert_eq!(message.text.chars().count(), MAX_TEXT_CHARS);
        let model = message_model_text(&message);
        assert!(model.starts_with("SAFE"), "{model}");
        assert_eq!(model.chars().count(), MAX_TEXT_CHARS);

        let mut same = Message {
            id: "m-2".into(),
            role: "user".into(),
            text: "同一段文字".into(),
            at: 2,
            attachments: Vec::new(),
            model_text: Some("同一段文字".into()),
        };
        bound_message(&mut same);
        assert_eq!(same.model_text, None);
        assert_eq!(message_model_text(&same), "同一段文字");

        let mut empty = Message {
            model_text: Some(String::new()),
            ..same
        };
        bound_message(&mut empty);
        assert_eq!(empty.model_text, None);
        assert_eq!(message_model_text(&empty), "同一段文字");
    }
}
