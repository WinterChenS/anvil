//! Independent, bounded persistence for the SUPERBOT-CORE timeline.
//!
//! Storage is one JSON file under `<dataDir>/superbot/state.json`, never the
//! chat ledger or catalog. It is created only on the first enabled mutation,
//! written atomically (temp + rename) and read tolerantly: a missing, damaged or
//! unwritable file must never stop the app or leak into ordinary chat.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(crate) const MAX_MESSAGES: usize = 200;
pub(crate) const MAX_TASKS: usize = 100;
pub(crate) const MAX_PENDING: usize = 50;
pub(crate) const MAX_FOLLOWED: usize = 200;
pub(crate) const MAX_RESOLVED_APPROVALS: usize = 200;
pub(crate) const MAX_APPROVAL_HISTORY: usize = 100;
pub(crate) const MAX_PENDING_HISTORY: usize = 100;
pub(crate) const MAX_TASK_ATTACHMENTS: usize = 8;
pub(crate) const MAX_TEXT_CHARS: usize = 16_000;

/// Persisted switches. Defaults: enabled off, proactive off, idle 60 minutes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Config {
    pub enabled: bool,
    pub proactive: bool,
    pub idle_minutes: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            proactive: false,
            idle_minutes: 60,
        }
    }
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
    pub seq: u64,
}

impl Persisted {
    /// Enforce the bounds on load and before every write.
    pub(crate) fn bound(&mut self) {
        if self.messages.len() > MAX_MESSAGES {
            let drain = self.messages.len() - MAX_MESSAGES;
            self.messages.drain(0..drain);
        }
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
        for message in &mut self.messages {
            message.text = truncate_chars(&message.text, MAX_TEXT_CHARS);
        }
        for task in &mut self.tasks {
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
    fn bounds_trim_oldest_entries() {
        let mut state = Persisted::default();
        for i in 0..(MAX_MESSAGES + 5) {
            state.messages.push(Message {
                id: format!("m-{i}"),
                role: "user".into(),
                text: "x".into(),
                at: i as i64,
            });
        }
        state.bound();
        assert_eq!(state.messages.len(), MAX_MESSAGES);
        assert_eq!(state.messages[0].id, "m-5");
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
}
