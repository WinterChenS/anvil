//! Small generic protocol envelopes shared between modules and UI adapters.
//!
//! Browser operator and credential-fill wire messages are owned by
//! `anvil-browser-session` (ARCH-02); this module only carries the
//! browser-agnostic user question, approval decision and wake reason shapes so
//! ARCH-03/04 adapters can share them without duplicating the browser
//! protocol.

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::events::{AgentId, EventKind};
use crate::policy::GrantKind;
use crate::redact::{self, MAX_ID_BYTES, MAX_SUMMARY_BYTES, has_control_chars};

pub use crate::messages::{AgentMessage, MessageKind};
pub use crate::tools::ToolCall;

/// Alias used by adapters for a model-requested tool invocation.
pub type ToolCallRequest = ToolCall;

/// Maximum choices on one user question.
pub const MAX_QUESTION_CHOICES: usize = 12;
/// Maximum bytes for one choice label.
pub const MAX_CHOICE_BYTES: usize = 256;
/// Maximum bytes for question text.
pub const MAX_QUESTION_BYTES: usize = MAX_SUMMARY_BYTES;

fn normalize_protocol_id(label: &str, raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_ID_BYTES || has_control_chars(trimmed) {
        return Err(Error::Invalid(format!(
            "{label} must be 1..={MAX_ID_BYTES} bytes without control characters"
        )));
    }
    Ok(trimmed.to_string())
}

/// A question posed to the user through the trusted UI. Choices are optional
/// labels; answers travel separately (for example in a `Reply` message).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserQuestion {
    pub id: String,
    pub question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<String>>,
    pub created_at: u64,
}

impl UserQuestion {
    /// Build a bounded question; empty question text is rejected.
    pub fn new(id: &str, question: &str, created_at: u64) -> Result<Self> {
        let id = normalize_protocol_id("question id", id)?;
        let question = redact::sanitize_text(question.trim(), MAX_QUESTION_BYTES);
        if question.is_empty() {
            return Err(Error::Invalid(
                "question text must not be empty".to_string(),
            ));
        }
        Ok(Self {
            id,
            question,
            choices: None,
            created_at,
        })
    }

    /// Attach bounded choice labels.
    pub fn with_choices(mut self, choices: &[&str]) -> Result<Self> {
        if choices.is_empty() || choices.len() > MAX_QUESTION_CHOICES {
            return Err(Error::Bounded(format!(
                "choices must contain 1..={MAX_QUESTION_CHOICES} entries"
            )));
        }
        let mut cleaned = Vec::with_capacity(choices.len());
        for choice in choices {
            let label = redact::sanitize_inline(choice.trim(), MAX_CHOICE_BYTES);
            if label.is_empty() {
                return Err(Error::Invalid(
                    "choice labels must not be empty".to_string(),
                ));
            }
            cleaned.push(label);
        }
        self.choices = Some(cleaned);
        Ok(self)
    }
}

/// User/trusted-UI decision for a pending approval ticket. The host applies it
/// through [`crate::policy::PolicyEngine::approve`] or `deny`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalDecision {
    pub approval_id: String,
    pub approved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_kind: Option<GrantKind>,
}

impl ApprovalDecision {
    /// Approve with a chosen grant kind (`None` lets the host default to
    /// one-shot). Sensitive writes still only accept `once` in the policy
    /// engine.
    pub fn approve(approval_id: &str, scope_kind: Option<GrantKind>) -> Result<Self> {
        let approval_id = normalize_protocol_id("approval id", approval_id)?;
        Ok(Self {
            approval_id,
            approved: true,
            scope_kind,
        })
    }

    /// Deny a pending ticket.
    pub fn deny(approval_id: &str) -> Result<Self> {
        let approval_id = normalize_protocol_id("approval id", approval_id)?;
        Ok(Self {
            approval_id,
            approved: false,
            scope_kind: None,
        })
    }
}

/// Generic reason an idle/time-driven host loop woke up to run the main agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "reason",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum WakeReason {
    UserMessage,
    AgentMessage { from: AgentId, seq: u64 },
    ApprovalDecided { approval_id: String, approved: bool },
    ToolResult { call_id: String, ok: bool },
    Event { seq: u64, kind: EventKind },
    ScheduleFired { schedule_id: String },
    Timeout,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_question_bounds_and_serde() {
        let question = UserQuestion::new("q-1", "Which login should I use?", 1_700_000_000_000)
            .expect("question")
            .with_choices(&["stored", "ask me"])
            .expect("choices");
        let wire = serde_json::to_value(&question).expect("wire");
        assert_eq!(wire["id"], "q-1");
        assert_eq!(wire["question"], "Which login should I use?");
        assert_eq!(wire["createdAt"], 1_700_000_000_000_u64);
        assert_eq!(wire["choices"][0], "stored");
        assert!(UserQuestion::new("", "q", 0).is_err());
        assert!(UserQuestion::new("q", "   ", 0).is_err());
        assert!(
            UserQuestion::new("q", "text", 0)
                .expect("q")
                .with_choices(&[])
                .is_err()
        );
        let too_many: Vec<&str> = vec!["a"; MAX_QUESTION_CHOICES + 1];
        assert_eq!(
            UserQuestion::new("q", "text", 0)
                .expect("q")
                .with_choices(&too_many)
                .err()
                .expect("bounded")
                .code(),
            "bounded"
        );
        let long = "x".repeat(MAX_QUESTION_BYTES + 50);
        let bounded = UserQuestion::new("q", &long, 0).expect("q");
        assert_eq!(bounded.question.len(), MAX_QUESTION_BYTES);
    }

    #[test]
    fn approval_decision_round_trips_camel_case() {
        let decision =
            ApprovalDecision::approve("approval-1", Some(GrantKind::Time { ttl_ms: 5_000 }))
                .expect("approve");
        let wire = serde_json::to_value(&decision).expect("wire");
        assert_eq!(wire["approvalId"], "approval-1");
        assert_eq!(wire["approved"], true);
        assert_eq!(wire["scopeKind"]["kind"], "time");
        assert_eq!(wire["scopeKind"]["ttlMs"], 5_000);
        let parsed: ApprovalDecision = serde_json::from_value(wire).expect("parse");
        assert_eq!(parsed, decision);
        let denied = ApprovalDecision::deny("approval-2").expect("deny");
        let wire = serde_json::to_value(&denied).expect("wire");
        assert_eq!(wire["approved"], false);
        assert!(wire.get("scopeKind").is_none());
        assert!(ApprovalDecision::deny("").is_err());
        assert!(ApprovalDecision::approve("bad\nid", None).is_err());
    }

    #[test]
    fn wake_reason_serializes_tagged_reason() {
        let reason = WakeReason::ApprovalDecided {
            approval_id: "approval-1".to_string(),
            approved: true,
        };
        let wire = serde_json::to_value(&reason).expect("wire");
        assert_eq!(wire["reason"], "approval_decided");
        assert_eq!(wire["approvalId"], "approval-1");
        assert_eq!(wire["approved"], true);
        let parsed: WakeReason = serde_json::from_value(wire).expect("parse");
        assert_eq!(parsed, reason);
        let message = WakeReason::AgentMessage {
            from: AgentId::browser_operator(),
            seq: 7,
        };
        let wire = serde_json::to_value(&message).expect("wire");
        assert_eq!(wire["reason"], "agent_message");
        assert_eq!(wire["from"], "browser-operator");
        assert_eq!(wire["seq"], 7);
    }

    #[test]
    fn shared_aliases_point_at_canonical_types() {
        let call: ToolCallRequest =
            ToolCall::new("call-1", "workspace.list", serde_json::json!({}));
        assert_eq!(call.call_id, "call-1");
        let message = AgentMessage {
            seq: 1,
            id: "msg-1".into(),
            from: AgentId::user(),
            to: AgentId::anvi(),
            at: 0,
            kind: MessageKind::Notify,
            task_id: None,
            body: "hi".to_string(),
            correlation_id: None,
        };
        assert_eq!(message.kind.as_str(), "notify");
    }
}
