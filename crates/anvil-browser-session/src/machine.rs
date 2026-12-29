//! Collaborative browser session state machine.
//!
//! The machine owns the session lifecycle, the bounded bidirectional message
//! queues, the authentication collaboration flow and the approval gate hook.
//! It is pure Rust: all host effects go through injected traits
//! ([`BrowserSessionStore`], [`BrowserBroker`], [`CredentialPolicy`],
//! [`ActionGate`]) and time comes from [`SessionClock`].
//!
//! Key invariants (covered by tests):
//!
//! * Operator `Done`/`Blocked`/`Failed` ends only the current activation. The
//!   browser session, tab binding, URL and page observation stay alive for the
//!   next activation on the same session.
//! * A saved (`Available`) or user-supplied (`UserSupplied`) credential is
//!   never answered with an automatic credential card: for
//!   `credentials_missing` the machine chooses
//!   [`SupervisorAction::InjectSavedCredential`]. Only `Missing` asks for user
//!   credentials, and `CredentialsRejected` always requires an explicit
//!   supervisor decision.
//! * A rejected credential is never automatically re-injected in a loop.
//! * `SensitiveWrite` actions always need explicit user/supervisor approval,
//!   even after untrusted page observations. Ordinary page-local interaction
//!   writes (click/fill/press) on the owned isolated page follow the host
//!   session grant/audit; `untrusted_context` is still recorded on the gate
//!   request and audit record and never downgrades `SensitiveWrite`.
//! * Credential values never enter this module: requests/outcomes carry field
//!   metadata/names only, and every free-text ingress is redacted and bounded.
//! * Queues and logs are bounded; waits expire to a fail-closed `Blocked`
//!   state while keeping the page/session.

use crate::broker::{
    BrokerError, BrokerStatus, BrowserAct, BrowserBroker, BrowserObservation, BrowserSessionRecord,
    BrowserSessionStore, CredentialFillRequest, FillOutcome, FillValue, StoreError,
};
use crate::protocol::{
    ActionId, ActivationId, AgentId, ApprovalId, AuthDecisionKind, AuthRequiredReason,
    BrowserSessionId, CredentialFieldMeta, CredentialState, HostCredentialNotice,
    MAX_INSTRUCTION_LEN, MAX_REASON_LEN, MAX_SCOPE_LEN, MAX_SITE_LEN, MAX_SUMMARY_LEN,
    MAX_TEXT_LEN, MAX_TITLE_LEN, MAX_URL_LEN, MessageId, OperatorEvent, OperatorEventEnvelope,
    RequestId, RiskClass, SupervisorCommand, TaskId, bound_text, is_valid_id, redact_and_bound,
    sanitize_host_credential_notice, sanitize_operator_event, sanitize_supervisor_command,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Maximum number of operator events retained per session.
pub const MAX_EVENTS: usize = 512;
/// Maximum number of supervisor→operator deliveries retained per session.
pub const MAX_DELIVERIES: usize = 128;
/// Maximum number of events returned by one `events_since` call.
pub const MAX_EVENT_PAGE: usize = 128;
/// Maximum number of deliveries returned by one `deliveries_for` call.
pub const MAX_DELIVERY_PAGE: usize = 128;
/// Maximum number of simultaneously open operator questions.
pub const MAX_PENDING_QUESTIONS: usize = 2;
/// Maximum number of simultaneously open auth requests.
pub const MAX_PENDING_AUTH: usize = 8;
/// Maximum number of simultaneously pending approvals.
pub const MAX_PENDING_APPROVALS: usize = 32;
/// Bounded question history retained per session.
pub const MAX_QUESTION_HISTORY: usize = 64;
/// Bounded auth request history retained per session.
pub const MAX_AUTH_HISTORY: usize = 64;
/// Bounded approval history retained per session.
pub const MAX_APPROVAL_HISTORY: usize = 64;
/// Bounded activation history retained per session.
pub const MAX_ACTIVATION_HISTORY: usize = 32;
/// Default wait timeout (questions/auth/approvals) in milliseconds.
pub const DEFAULT_WAIT_TIMEOUT_MS: u64 = 30_000;
/// Wait kind reported by [`SupervisorAction::WaitTimedOut`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum WaitKind {
    /// A question timed out.
    Question {
        /// Question message id.
        message_id: MessageId,
    },
    /// An auth request timed out.
    Auth {
        /// Auth request id.
        request_id: RequestId,
    },
    /// An approval timed out.
    Approval {
        /// Approval id.
        approval_id: ApprovalId,
    },
}

/// Time source. Production hosts may wrap `SystemTime`; tests use
/// [`ManualClock`] so there are no real sleeps.
pub trait SessionClock: Send + Sync {
    /// Current logical time in milliseconds.
    fn now_ms(&self) -> u64;
}

/// Deterministic manually-advanced clock with a shared handle.
#[derive(Clone, Debug, Default)]
pub struct ManualClock {
    now: Arc<AtomicU64>,
}

impl ManualClock {
    /// Creates a clock at `start_ms`.
    pub fn new(start_ms: u64) -> Self {
        Self {
            now: Arc::new(AtomicU64::new(start_ms)),
        }
    }

    /// Returns the current time.
    pub fn now_ms(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }

    /// Advances the clock and returns the new time.
    pub fn advance(&self, delta_ms: u64) -> u64 {
        self.now.fetch_add(delta_ms, Ordering::SeqCst) + delta_ms
    }

    /// Sets the clock to an absolute time.
    pub fn set(&self, now_ms: u64) {
        self.now.store(now_ms, Ordering::SeqCst);
    }
}

impl SessionClock for ManualClock {
    fn now_ms(&self) -> u64 {
        ManualClock::now_ms(self)
    }
}

/// Host credential availability policy. Injected so ARCH-03 can back it with
/// the real credential broker/catalog without this crate seeing values.
pub trait CredentialPolicy {
    /// Current credential state for an origin.
    fn credential_state(&mut self, origin: &str) -> CredentialState;
    /// Display name for a site (optional; defaults to the origin).
    fn display_site(&mut self, origin: &str) -> String {
        origin.to_string()
    }
    /// Hook called when a fill was rejected by the site.
    fn mark_rejected(&mut self, origin: &str) {
        let _ = origin;
    }
}

/// Description of an action checked by the [`ActionGate`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionDescriptor {
    /// Action identifier.
    pub action_id: ActionId,
    /// Human-readable summary (bounded/redacted).
    pub summary: String,
    /// Risk declared by the operator/action itself; the gate may only escalate.
    pub declared_risk: RiskClass,
    /// Scope key (origin/tool/destination).
    pub scope_key: String,
    /// Redacted/bounded argument summary.
    pub args_summary: String,
    /// `true` when the agent has read untrusted page/external content.
    pub untrusted_context: bool,
    /// Agent that requested the action.
    pub agent: AgentId,
}

impl fmt::Debug for ActionDescriptor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActionDescriptor")
            .field("action_id", &self.action_id)
            .field("summary", &"<redacted>")
            .field("declared_risk", &self.declared_risk)
            .field("scope_key", &"<redacted>")
            .field("args_summary", &"<redacted>")
            .field("untrusted_context", &self.untrusted_context)
            .field("agent", &self.agent)
            .finish()
    }
}

/// Policy check request passed to [`ActionGate::check`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GateRequest {
    /// Session id.
    pub session_id: BrowserSessionId,
    /// Active activation id, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation_id: Option<ActivationId>,
    /// Task id, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<TaskId>,
    /// Action description.
    pub action: ActionDescriptor,
    /// Effective risk after escalation (max of declared and classified).
    pub effective_risk: RiskClass,
}

impl fmt::Debug for GateRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GateRequest")
            .field("session_id", &self.session_id)
            .field("activation_id", &self.activation_id)
            .field("task_id", &self.task_id)
            .field("action", &self.action)
            .field("effective_risk", &self.effective_risk)
            .finish()
    }
}

/// Result of a policy check.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum GateDecision {
    /// Action may proceed (subject to the machine's SensitiveWrite escalation
    /// rule; ordinary interaction writes follow the host scope grant).
    Allow,
    /// Action needs explicit approval; `reason` explains what the UI shows.
    RequireApproval {
        /// Reason shown to the user/supervisor.
        reason: String,
    },
    /// Action is denied outright.
    Deny {
        /// Reason shown to the operator/supervisor.
        reason: String,
    },
}

impl fmt::Debug for GateDecision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GateDecision::Allow => f.write_str("Allow"),
            GateDecision::RequireApproval { reason } => f
                .debug_struct("RequireApproval")
                .field(
                    "reason",
                    &format_args!("<redacted {} chars>", reason.chars().count()),
                )
                .finish(),
            GateDecision::Deny { reason } => f
                .debug_struct("Deny")
                .field(
                    "reason",
                    &format_args!("<redacted {} chars>", reason.chars().count()),
                )
                .finish(),
        }
    }
}

/// Local policy/approval hook. ARCH-03 may bridge this to the ARCH-01
/// `PolicyEngine`.
pub trait ActionGate {
    /// Classifies an action. The machine takes `max(declared, classified)`.
    fn classify(&mut self, action: &ActionDescriptor) -> RiskClass;
    /// Checks the action and returns a decision.
    fn check(&mut self, request: &GateRequest) -> GateDecision;
}

/// Parameters for starting a new operator activation.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartActivation {
    /// Goal for the activation.
    pub goal: String,
    /// Optional extra instruction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction: Option<String>,
    /// Optional operator event cursor recorded on the activation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<u64>,
    /// Optional URL to navigate to on this activation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Optional task id; generated if omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<TaskId>,
}

impl StartActivation {
    /// Creates a start request with only a goal.
    pub fn new(goal: impl Into<String>) -> Self {
        Self {
            goal: goal.into(),
            instruction: None,
            cursor: None,
            url: None,
            task_id: None,
        }
    }

    /// Sets an extra instruction.
    pub fn with_instruction(mut self, instruction: impl Into<String>) -> Self {
        self.instruction = Some(instruction.into());
        self
    }

    /// Sets a resume/event cursor recorded on the activation.
    pub fn with_cursor(mut self, cursor: u64) -> Self {
        self.cursor = Some(cursor);
        self
    }

    /// Sets the URL to open/navigate to.
    pub fn with_url(mut self, url: impl Into<String>) -> Self {
        self.url = Some(url.into());
        self
    }

    /// Sets the task id.
    pub fn with_task_id(mut self, task_id: TaskId) -> Self {
        self.task_id = Some(task_id);
        self
    }
}

impl fmt::Debug for StartActivation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StartActivation")
            .field("goal", &"<redacted>")
            .field(
                "instruction",
                &self.instruction.as_ref().map(|_| "<redacted>"),
            )
            .field("cursor", &self.cursor)
            .field("url", &self.url.as_ref().map(|_| "<redacted>"))
            .field("task_id", &self.task_id)
            .finish()
    }
}

/// Activation lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivationStatus {
    /// Operator is actively working.
    Running,
    /// Waiting for a supervisor decision/message.
    WaitingSupervisor,
    /// Waiting for the user (credential card, verification take-over, ...).
    WaitingUser,
    /// Waiting for an explicit approval decision.
    WaitingApproval,
    /// Activation completed successfully.
    Done,
    /// Activation is blocked (timeout, tab loss, disconnect, ...).
    Blocked,
    /// Activation failed.
    Failed,
    /// Activation was explicitly stopped/cancelled.
    Stopped,
}

impl ActivationStatus {
    /// Returns `true` for terminal activation states.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            ActivationStatus::Done
                | ActivationStatus::Blocked
                | ActivationStatus::Failed
                | ActivationStatus::Stopped
        )
    }
}

/// Serializable summary of an activation.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivationSummary {
    /// Activation id.
    pub id: ActivationId,
    /// Session id.
    pub session_id: BrowserSessionId,
    /// Task id.
    pub task_id: TaskId,
    /// Goal text (bounded/redacted).
    pub goal: String,
    /// Optional instruction (bounded/redacted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction: Option<String>,
    /// Status.
    pub status: ActivationStatus,
    /// Start time.
    pub started_at: u64,
    /// Last update time.
    pub updated_at: u64,
    /// Recorded resume/event cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_cursor: Option<u64>,
    /// Whether untrusted external content was read during this activation.
    pub untrusted_context: bool,
}

impl fmt::Debug for ActivationSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActivationSummary")
            .field("id", &self.id)
            .field("session_id", &self.session_id)
            .field("task_id", &self.task_id)
            .field("goal", &"<redacted>")
            .field(
                "instruction",
                &self.instruction.as_ref().map(|_| "<redacted>"),
            )
            .field("status", &self.status)
            .field("started_at", &self.started_at)
            .field("updated_at", &self.updated_at)
            .field("resume_cursor", &self.resume_cursor)
            .field("untrusted_context", &self.untrusted_context)
            .finish()
    }
}

/// Payload delivered to the operator. Either a supervisor command or a host
/// credential notice (both internal to the operator; no credential values).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum OperatorInbound {
    /// A supervisor command.
    Command {
        /// Command payload.
        command: SupervisorCommand,
    },
    /// A host credential notification.
    HostNotice {
        /// Notice payload.
        notice: HostCredentialNotice,
    },
}

/// One queued supervisor/host delivery to the operator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorDelivery {
    /// Unique delivery id.
    pub id: MessageId,
    /// Monotonic per-session delivery sequence.
    pub seq: u64,
    /// Clock timestamp.
    pub at: u64,
    /// Session id.
    pub session_id: BrowserSessionId,
    /// Activation id, if the delivery belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation_id: Option<ActivationId>,
    /// Payload.
    pub payload: OperatorInbound,
}

impl OperatorDelivery {
    /// Returns the supervisor command if this delivery carries one.
    pub fn as_command(&self) -> Option<&SupervisorCommand> {
        match &self.payload {
            OperatorInbound::Command { command } => Some(command),
            OperatorInbound::HostNotice { .. } => None,
        }
    }

    /// Returns the host credential notice if this delivery carries one.
    pub fn as_notice(&self) -> Option<&HostCredentialNotice> {
        match &self.payload {
            OperatorInbound::HostNotice { notice } => Some(notice),
            OperatorInbound::Command { .. } => None,
        }
    }
}

/// Batch returned by [`BrowserSessionMachine::events_since`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventBatch {
    /// Events with `seq > cursor`.
    pub events: Vec<OperatorEventEnvelope>,
    /// Cursor to pass to the next call.
    pub next_cursor: u64,
}

/// Batch returned by [`BrowserSessionMachine::deliveries_for`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryBatch {
    /// Deliveries with `seq > cursor`.
    pub deliveries: Vec<OperatorDelivery>,
    /// Cursor to pass to the next call.
    pub next_cursor: u64,
}

/// Why the operator asked to continue/resume, used for `Continue` delivery
/// instructions.
fn compose_start_instruction(goal: &str, instruction: Option<&str>) -> String {
    let combined = match instruction {
        Some(extra) if !extra.is_empty() => format!("{goal}\n{extra}"),
        _ => goal.to_string(),
    };
    bound_text(&combined, MAX_INSTRUCTION_LEN)
}

/// Action surfaced to the host supervisor / trusted UI.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum SupervisorAction {
    /// Ask the user for first-time credentials (secure credential card).
    AskUserForCredentials {
        /// Auth request id.
        request_id: RequestId,
        /// Origin.
        origin: String,
        /// Display site name.
        display_site: String,
        /// Observed fields metadata.
        fields: Vec<CredentialFieldMeta>,
        /// Optional operator message.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// Ask the user/supervisor to update rejected/stale credentials.
    RequestCredentialUpdate {
        /// Auth request id.
        request_id: RequestId,
        /// Origin.
        origin: String,
        /// Display site name.
        display_site: String,
        /// Why an update is needed.
        reason: AuthRequiredReason,
        /// Observed fields metadata.
        fields: Vec<CredentialFieldMeta>,
    },
    /// Ask the user to take over verification/manual login on the same page.
    RequestUserTakeOver {
        /// Auth request id.
        request_id: RequestId,
        /// Origin.
        origin: String,
        /// Display site name.
        display_site: String,
        /// Why take-over is needed.
        reason: AuthRequiredReason,
        /// Optional observed verification fields metadata.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fields: Option<Vec<CredentialFieldMeta>>,
    },
    /// Host should inject the saved credential (no user card, no re-prompt).
    InjectSavedCredential {
        /// Auth request id.
        request_id: RequestId,
        /// Origin.
        origin: String,
        /// Fields metadata.
        fields: Vec<CredentialFieldMeta>,
    },
    /// The supervisor must choose an auth decision explicitly (e.g. rejected
    /// credentials that still appear available must not be auto-reused).
    SupervisorDecisionRequired {
        /// Auth request id.
        request_id: RequestId,
        /// Origin.
        origin: String,
        /// Why the supervisor must decide.
        reason: AuthRequiredReason,
    },
    /// Activation is waiting for user input for this auth request.
    WaitingForUser {
        /// Auth request id.
        request_id: RequestId,
        /// Why the activation is waiting.
        reason: AuthRequiredReason,
    },
    /// A question is pending; supervisor should reply with `Answer`.
    QuestionPending {
        /// Question message id.
        message_id: MessageId,
    },
    /// A risky action needs an explicit user/supervisor approval.
    ApprovalRequested {
        /// Approval ticket id.
        approval_id: ApprovalId,
        /// Action id.
        action_id: ActionId,
        /// Action summary.
        summary: String,
        /// Effective (escalated) risk.
        risk: RiskClass,
        /// Scope key.
        scope_key: String,
        /// Whether untrusted context was active.
        untrusted_context: bool,
    },
    /// Approval decision result.
    ApprovalDecided {
        /// Approval ticket id; `None` for policy auto-allow/deny without a
        /// pending ticket.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval_id: Option<ApprovalId>,
        /// Action id.
        action_id: ActionId,
        /// Whether the action is approved.
        approved: bool,
        /// Short reason/decider note.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// `true` when the policy gate allowed the action without a ticket.
        auto: bool,
    },
    /// A wait timed out.
    WaitTimedOut {
        /// Which wait expired.
        wait: WaitKind,
    },
    /// Activation ended (terminal state); session/tab stay open.
    ActivationEnded {
        /// Activation id.
        activation_id: ActivationId,
        /// Terminal status.
        status: ActivationStatus,
        /// Reason summary.
        reason: String,
    },
}

impl fmt::Debug for SupervisorAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SupervisorAction::AskUserForCredentials {
                request_id,
                fields,
                message,
                ..
            } => f
                .debug_struct("AskUserForCredentials")
                .field("request_id", request_id)
                .field("origin", &"<redacted>")
                .field("display_site", &"<redacted>")
                .field("fields", fields)
                .field("message", &message.as_ref().map(|_| "<redacted>"))
                .finish(),
            SupervisorAction::RequestCredentialUpdate {
                request_id,
                reason,
                fields,
                ..
            } => f
                .debug_struct("RequestCredentialUpdate")
                .field("request_id", request_id)
                .field("origin", &"<redacted>")
                .field("display_site", &"<redacted>")
                .field("reason", reason)
                .field("fields", fields)
                .finish(),
            SupervisorAction::RequestUserTakeOver {
                request_id,
                reason,
                fields,
                ..
            } => f
                .debug_struct("RequestUserTakeOver")
                .field("request_id", request_id)
                .field("origin", &"<redacted>")
                .field("display_site", &"<redacted>")
                .field("reason", reason)
                .field("fields", fields)
                .finish(),
            SupervisorAction::InjectSavedCredential {
                request_id, fields, ..
            } => f
                .debug_struct("InjectSavedCredential")
                .field("request_id", request_id)
                .field("origin", &"<redacted>")
                .field("fields", fields)
                .finish(),
            SupervisorAction::SupervisorDecisionRequired {
                request_id, reason, ..
            } => f
                .debug_struct("SupervisorDecisionRequired")
                .field("request_id", request_id)
                .field("origin", &"<redacted>")
                .field("reason", reason)
                .finish(),
            SupervisorAction::WaitingForUser {
                request_id, reason, ..
            } => f
                .debug_struct("WaitingForUser")
                .field("request_id", request_id)
                .field("reason", reason)
                .finish(),
            SupervisorAction::QuestionPending { message_id } => f
                .debug_struct("QuestionPending")
                .field("message_id", message_id)
                .finish(),
            SupervisorAction::ApprovalRequested {
                approval_id,
                action_id,
                risk,
                untrusted_context,
                ..
            } => f
                .debug_struct("ApprovalRequested")
                .field("approval_id", approval_id)
                .field("action_id", action_id)
                .field("summary", &"<redacted>")
                .field("risk", risk)
                .field("scope_key", &"<redacted>")
                .field("untrusted_context", untrusted_context)
                .finish(),
            SupervisorAction::ApprovalDecided {
                approval_id,
                action_id,
                approved,
                auto,
                ..
            } => f
                .debug_struct("ApprovalDecided")
                .field("approval_id", approval_id)
                .field("action_id", action_id)
                .field("approved", approved)
                .field("reason", &"<redacted>")
                .field("auto", auto)
                .finish(),
            SupervisorAction::WaitTimedOut { wait } => {
                f.debug_struct("WaitTimedOut").field("wait", wait).finish()
            }
            SupervisorAction::ActivationEnded {
                activation_id,
                status,
                ..
            } => f
                .debug_struct("ActivationEnded")
                .field("activation_id", activation_id)
                .field("status", status)
                .field("reason", &"<redacted>")
                .finish(),
        }
    }
}

/// Result of a state-machine operation: stored event (if an operator event
/// was ingested), newly queued operator deliveries and supervisor actions.
#[derive(Debug, Clone, PartialEq)]
pub struct MachineOutcome {
    /// Stored operator event envelope, when the call ingested an event.
    pub event: Option<OperatorEventEnvelope>,
    /// Deliveries queued for the operator during this call.
    pub deliveries: Vec<OperatorDelivery>,
    /// Actions surfaced to the supervisor/trusted UI.
    pub actions: Vec<SupervisorAction>,
}

impl MachineOutcome {
    fn empty() -> Self {
        Self {
            event: None,
            deliveries: Vec::new(),
            actions: Vec::new(),
        }
    }

    fn event(event: OperatorEventEnvelope) -> Self {
        Self {
            event: Some(event),
            deliveries: Vec::new(),
            actions: Vec::new(),
        }
    }
}

/// Authentication recommendation derived purely from the request reason and
/// the host credential state.
///
/// This is the single source of the "no credential re-prompt" invariant:
/// `CredentialsMissing` with `Available`/`UserSupplied` always injects the
/// saved credential and never requests a credential card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthRecommendation {
    /// Host should inject the saved/user-supplied credential.
    InjectSavedCredential,
    /// User must enter credentials (only when nothing is stored).
    AskUserForCredentials,
    /// Supervisor must explicitly choose update/take-over/cancel (rejected
    /// credentials never auto-reuse).
    RequireSupervisorDecision,
    /// User should take over on the same page (captcha/second factor).
    RequestUserVerification,
    /// User should take over manual login on the same page.
    ManualTakeOver,
}

impl AuthRecommendation {
    /// Returns `true` when this recommendation asks for a credential card.
    pub fn asks_user_for_credentials(self) -> bool {
        matches!(self, AuthRecommendation::AskUserForCredentials)
    }

    /// Returns `true` when this recommendation injects a saved credential.
    pub fn injects_saved_credential(self) -> bool {
        matches!(self, AuthRecommendation::InjectSavedCredential)
    }
}

/// Computes the auth recommendation.
pub fn decide_auth_required(
    reason: AuthRequiredReason,
    status: CredentialState,
) -> AuthRecommendation {
    match reason {
        AuthRequiredReason::CredentialsMissing => match status {
            CredentialState::Available | CredentialState::UserSupplied => {
                AuthRecommendation::InjectSavedCredential
            }
            CredentialState::Missing => AuthRecommendation::AskUserForCredentials,
            CredentialState::Rejected => AuthRecommendation::RequireSupervisorDecision,
        },
        AuthRequiredReason::CredentialsRejected => AuthRecommendation::RequireSupervisorDecision,
        AuthRequiredReason::VerificationRequired => AuthRecommendation::RequestUserVerification,
        AuthRequiredReason::ManualTakeover => AuthRecommendation::ManualTakeOver,
    }
}

/// State-machine error. Messages are static/bounded (no raw payload text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionError {
    /// An identifier failed [`is_valid_id`].
    InvalidId(String),
    /// The session does not exist and was not created.
    UnknownSession(BrowserSessionId),
    /// The session was explicitly closed.
    SessionClosed(BrowserSessionId),
    /// No live activation exists.
    NoActiveActivation,
    /// A non-terminal activation is already running.
    ActivationActive(ActivationId),
    /// No previous activation exists for `continue_activation`.
    NoPreviousActivation,
    /// A URL is required to open the first/replacement page.
    MissingUrl,
    /// A payload failed structural validation (static message only).
    InvalidPayload(String),
    /// Too many open questions.
    TooManyPendingQuestions,
    /// A question message id is already in use.
    DuplicateMessageId(MessageId),
    /// Unknown question message id.
    UnknownMessage(MessageId),
    /// Too many open auth requests.
    TooManyPendingAuth,
    /// An auth request id is already in use.
    DuplicateRequestId(RequestId),
    /// Unknown auth request id.
    UnknownRequest(RequestId),
    /// The auth request is not waiting for this operation.
    RequestNotPending(RequestId),
    /// The activation is not in a state that allows this command.
    InvalidActivationState(ActivationStatus),
    /// Too many pending approvals.
    TooManyPendingApprovals,
    /// Unknown approval id.
    UnknownApproval(ApprovalId),
    /// The approval is not pending/approved for this operation.
    ApprovalNotPending(ApprovalId),
    /// The action requires explicit approval; resolve the ticket first.
    ApprovalRequired(ApprovalId),
    /// The gate denied the action.
    PolicyDenied(String),
    /// The host policy does not have usable credentials for the origin.
    CredentialsMissing(String),
    /// Broker failure.
    Broker(BrokerError),
    /// Session store failure.
    Store(StoreError),
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SessionError::InvalidId(what) => write!(f, "invalid {what} identifier"),
            SessionError::UnknownSession(id) => write!(f, "unknown session {id}"),
            SessionError::SessionClosed(id) => write!(f, "session {id} is closed"),
            SessionError::NoActiveActivation => f.write_str("no active activation"),
            SessionError::ActivationActive(id) => write!(f, "activation {id} is still active"),
            SessionError::NoPreviousActivation => f.write_str("no previous activation to continue"),
            SessionError::MissingUrl => f.write_str("a URL is required to open the page"),
            SessionError::InvalidPayload(detail) => write!(f, "invalid payload: {detail}"),
            SessionError::TooManyPendingQuestions => f.write_str("too many pending questions"),
            SessionError::DuplicateMessageId(id) => write!(f, "duplicate question message id {id}"),
            SessionError::UnknownMessage(id) => write!(f, "unknown question message id {id}"),
            SessionError::TooManyPendingAuth => f.write_str("too many pending auth requests"),
            SessionError::DuplicateRequestId(id) => write!(f, "duplicate auth request id {id}"),
            SessionError::UnknownRequest(id) => write!(f, "unknown auth request id {id}"),
            SessionError::RequestNotPending(id) => write!(f, "auth request {id} is not pending"),
            SessionError::InvalidActivationState(status) => {
                write!(f, "invalid activation state {status:?}")
            }
            SessionError::TooManyPendingApprovals => f.write_str("too many pending approvals"),
            SessionError::UnknownApproval(id) => write!(f, "unknown approval id {id}"),
            SessionError::ApprovalNotPending(id) => write!(f, "approval {id} is not pending"),
            SessionError::ApprovalRequired(id) => write!(f, "approval required: {id}"),
            SessionError::PolicyDenied(reason) => write!(f, "policy denied: {reason}"),
            SessionError::CredentialsMissing(origin) => {
                write!(f, "no usable credentials for {origin}")
            }
            SessionError::Broker(err) => write!(f, "broker error: {err}"),
            SessionError::Store(err) => write!(f, "store error: {err}"),
        }
    }
}

impl std::error::Error for SessionError {}

/// Result returned by `start_activation`/`continue_activation`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivationStarted {
    /// Activation id.
    pub activation_id: ActivationId,
    /// Session id.
    pub session_id: BrowserSessionId,
    /// Task id.
    pub task_id: TaskId,
    /// Goal text.
    pub goal: String,
    /// Whether the existing persistent tab was reused.
    pub reused_tab: bool,
    /// Current tab binding, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<crate::broker::BrowserTabBinding>,
    /// Current page observation, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation: Option<BrowserObservation>,
    /// Initial deliveries queued for the operator.
    pub deliveries: Vec<OperatorDelivery>,
    /// Latest event sequence at activation start.
    pub next_event_cursor: u64,
}

impl fmt::Debug for ActivationStarted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActivationStarted")
            .field("activation_id", &self.activation_id)
            .field("session_id", &self.session_id)
            .field("task_id", &self.task_id)
            .field("goal", &"<redacted>")
            .field("reused_tab", &self.reused_tab)
            .field("tab", &self.tab)
            .field("observation", &self.observation)
            .field("deliveries", &self.deliveries)
            .field("next_event_cursor", &self.next_event_cursor)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuestionStatus {
    Open,
    Answered,
    TimedOut,
    Closed,
}

struct PendingQuestion {
    message_id: MessageId,
    activation_id: ActivationId,
    #[allow(dead_code)]
    question: String,
    #[allow(dead_code)]
    choices: Option<Vec<String>>,
    #[allow(dead_code)]
    context: Option<String>,
    status: QuestionStatus,
    #[allow(dead_code)]
    answer: Option<String>,
    #[allow(dead_code)]
    created_at: u64,
    expires_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthRequestStatus {
    AwaitingDecision,
    AwaitingUser,
    AwaitingInjection,
    AwaitingUserTakeOver,
    Filled,
    Rejected,
    Unavailable,
    Cancelled,
    TimedOut,
    UserCompleted,
}

impl AuthRequestStatus {
    /// Request still needs something from supervisor/user/host.
    fn is_active(self) -> bool {
        matches!(
            self,
            AuthRequestStatus::AwaitingDecision
                | AuthRequestStatus::AwaitingUser
                | AuthRequestStatus::AwaitingInjection
                | AuthRequestStatus::AwaitingUserTakeOver
                | AuthRequestStatus::Rejected
                | AuthRequestStatus::Unavailable
        )
    }

    /// Whether a credential injection attempt is allowed from this status.
    fn is_injectable(self) -> bool {
        matches!(
            self,
            AuthRequestStatus::AwaitingDecision
                | AuthRequestStatus::AwaitingUser
                | AuthRequestStatus::AwaitingInjection
                | AuthRequestStatus::Rejected
                | AuthRequestStatus::Unavailable
        )
    }
}

struct PendingAuthRequest {
    request_id: RequestId,
    origin: String,
    display_site: String,
    reason: AuthRequiredReason,
    fields: Vec<CredentialFieldMeta>,
    #[allow(dead_code)]
    message: Option<String>,
    activation_id: ActivationId,
    status: AuthRequestStatus,
    decision: Option<AuthDecisionKind>,
    updated_at: u64,
    expires_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ApprovalStatus {
    Pending,
    Approved,
    Denied,
    Consumed,
    TimedOut,
    Cancelled,
}

struct PendingApproval {
    id: ApprovalId,
    action_id: ActionId,
    #[allow(dead_code)]
    summary: String,
    #[allow(dead_code)]
    risk: RiskClass,
    #[allow(dead_code)]
    scope_key: String,
    #[allow(dead_code)]
    args_summary: String,
    #[allow(dead_code)]
    untrusted_context: bool,
    activation_id: Option<ActivationId>,
    status: ApprovalStatus,
    from_operator_event: bool,
    act_signature: Option<String>,
    expires_at: u64,
}

struct ActiveMeta {
    activation_id: ActivationId,
    task_id: TaskId,
    untrusted_context: bool,
}

struct Runtime {
    record: BrowserSessionRecord,
    events: VecDeque<OperatorEventEnvelope>,
    last_event_seq: u64,
    deliveries: VecDeque<OperatorDelivery>,
    last_delivery_seq: u64,
    activations: HashMap<ActivationId, ActivationSummary>,
    activation_order: Vec<ActivationId>,
    active: Option<ActivationId>,
    questions: HashMap<MessageId, PendingQuestion>,
    question_order: Vec<MessageId>,
    auth: HashMap<RequestId, PendingAuthRequest>,
    auth_order: Vec<RequestId>,
    approvals: HashMap<ApprovalId, PendingApproval>,
    approval_order: Vec<ApprovalId>,
    next_id: u64,
}

impl Runtime {
    fn new(record: BrowserSessionRecord) -> Self {
        Self {
            record,
            events: VecDeque::new(),
            last_event_seq: 0,
            deliveries: VecDeque::new(),
            last_delivery_seq: 0,
            activations: HashMap::new(),
            activation_order: Vec::new(),
            active: None,
            questions: HashMap::new(),
            question_order: Vec::new(),
            auth: HashMap::new(),
            auth_order: Vec::new(),
            approvals: HashMap::new(),
            approval_order: Vec::new(),
            next_id: 0,
        }
    }

    fn alloc_id(&mut self, prefix: &str) -> String {
        self.next_id += 1;
        format!("{prefix}-{}-{}", self.record.id.as_str(), self.next_id)
    }

    fn active_summary(&self) -> Option<&ActivationSummary> {
        self.active.as_ref().and_then(|id| self.activations.get(id))
    }

    fn active_summary_clone(&self) -> Option<ActivationSummary> {
        self.active_summary().cloned()
    }

    fn prune_activations(&mut self) {
        while self.activation_order.len() > MAX_ACTIVATION_HISTORY {
            let Some(pos) = self.activation_order.iter().position(|id| {
                Some(id) != self.active.as_ref()
                    && self
                        .activations
                        .get(id)
                        .is_some_and(|summary| summary.status.is_terminal())
            }) else {
                break;
            };
            let id = self.activation_order.remove(pos);
            self.activations.remove(&id);
        }
    }

    fn prune_questions(&mut self) {
        while self.questions.len() >= MAX_QUESTION_HISTORY {
            let Some(pos) = self.question_order.iter().position(|id| {
                self.questions
                    .get(id)
                    .is_some_and(|q| q.status != QuestionStatus::Open)
            }) else {
                break;
            };
            let id = self.question_order.remove(pos);
            self.questions.remove(&id);
        }
    }

    fn prune_auth(&mut self) {
        while self.auth.len() >= MAX_AUTH_HISTORY {
            let Some(pos) = self.auth_order.iter().position(|id| {
                self.auth
                    .get(id)
                    .is_some_and(|request| !request.status.is_active())
            }) else {
                break;
            };
            let id = self.auth_order.remove(pos);
            self.auth.remove(&id);
        }
    }

    fn prune_approvals(&mut self) {
        while self.approvals.len() >= MAX_APPROVAL_HISTORY {
            let Some(pos) = self.approval_order.iter().position(|id| {
                self.approvals
                    .get(id)
                    .is_some_and(|approval| approval.status != ApprovalStatus::Pending)
            }) else {
                break;
            };
            let id = self.approval_order.remove(pos);
            self.approvals.remove(&id);
        }
    }
}

fn push_event(
    rt: &mut Runtime,
    now: u64,
    agent: AgentId,
    activation: Option<&ActivationSummary>,
    untrusted: bool,
    payload: OperatorEvent,
) -> OperatorEventEnvelope {
    let id = MessageId::new(rt.alloc_id("msg"));
    rt.last_event_seq += 1;
    let envelope = OperatorEventEnvelope {
        id,
        seq: rt.last_event_seq,
        at: now,
        agent,
        task_id: activation.map(|a| a.task_id.clone()),
        session_id: rt.record.id.clone(),
        activation_id: activation.map(|a| a.id.clone()),
        untrusted,
        payload,
    };
    rt.events.push_back(envelope.clone());
    while rt.events.len() > MAX_EVENTS {
        rt.events.pop_front();
    }
    rt.record.updated_at = now;
    envelope
}

fn push_delivery(
    rt: &mut Runtime,
    now: u64,
    activation_id: Option<ActivationId>,
    payload: OperatorInbound,
) -> OperatorDelivery {
    let id = MessageId::new(rt.alloc_id("delivery"));
    rt.last_delivery_seq += 1;
    let delivery = OperatorDelivery {
        id,
        seq: rt.last_delivery_seq,
        at: now,
        session_id: rt.record.id.clone(),
        activation_id,
        payload,
    };
    rt.deliveries.push_back(delivery.clone());
    while rt.deliveries.len() > MAX_DELIVERIES {
        rt.deliveries.pop_front();
    }
    rt.record.updated_at = now;
    delivery
}

fn push_command(
    rt: &mut Runtime,
    now: u64,
    activation_id: &ActivationId,
    command: SupervisorCommand,
) -> OperatorDelivery {
    push_delivery(
        rt,
        now,
        Some(activation_id.clone()),
        OperatorInbound::Command { command },
    )
}

fn push_host_notice(
    rt: &mut Runtime,
    now: u64,
    activation_id: &ActivationId,
    mut notice: HostCredentialNotice,
) -> OperatorDelivery {
    sanitize_host_credential_notice(&mut notice);
    push_delivery(
        rt,
        now,
        Some(activation_id.clone()),
        OperatorInbound::HostNotice { notice },
    )
}

#[derive(Clone, Copy)]
enum WaitDisposition {
    Cancelled,
    TimedOut,
}

fn close_waits(
    rt: &mut Runtime,
    activation_id: &ActivationId,
    disposition: WaitDisposition,
    now: u64,
) {
    for question in rt.questions.values_mut() {
        if question.activation_id.as_str() == activation_id.as_str()
            && question.status == QuestionStatus::Open
        {
            question.status = match disposition {
                WaitDisposition::TimedOut => QuestionStatus::TimedOut,
                WaitDisposition::Cancelled => QuestionStatus::Closed,
            };
        }
    }
    for request in rt.auth.values_mut() {
        if request.activation_id.as_str() == activation_id.as_str() && request.status.is_active() {
            request.status = match disposition {
                WaitDisposition::TimedOut => AuthRequestStatus::TimedOut,
                WaitDisposition::Cancelled => AuthRequestStatus::Cancelled,
            };
            request.updated_at = now;
        }
    }
    for approval in rt.approvals.values_mut() {
        if approval.activation_id.as_ref() == Some(activation_id)
            && approval.status == ApprovalStatus::Pending
        {
            approval.status = match disposition {
                WaitDisposition::TimedOut => ApprovalStatus::TimedOut,
                WaitDisposition::Cancelled => ApprovalStatus::Cancelled,
            };
        }
    }
}

fn finish_activation(
    rt: &mut Runtime,
    activation_id: &ActivationId,
    status: ActivationStatus,
    now: u64,
    disposition: WaitDisposition,
) -> Option<ActivationSummary> {
    close_waits(rt, activation_id, disposition, now);
    let summary = {
        let activation = rt.activations.get_mut(activation_id)?;
        activation.status = status;
        activation.updated_at = now;
        activation.clone()
    };
    if rt.active.as_ref() == Some(activation_id) {
        rt.active = None;
    }
    rt.record.updated_at = now;
    rt.prune_activations();
    Some(summary)
}

fn recompute_activation_status(rt: &mut Runtime, activation_id: &ActivationId, now: u64) {
    let Some(activation) = rt.activations.get(activation_id) else {
        return;
    };
    if activation.status.is_terminal() {
        return;
    }
    let open_question = rt
        .questions
        .values()
        .any(|q| &q.activation_id == activation_id && q.status == QuestionStatus::Open);
    let active_auth: Vec<&PendingAuthRequest> = rt
        .auth
        .values()
        .filter(|request| &request.activation_id == activation_id && request.status.is_active())
        .collect();
    let pending_approval = rt.approvals.values().any(|approval| {
        approval.activation_id.as_ref() == Some(activation_id)
            && approval.status == ApprovalStatus::Pending
    });
    let status = if open_question {
        ActivationStatus::WaitingSupervisor
    } else if let Some(request) = active_auth.first() {
        match request.status {
            AuthRequestStatus::AwaitingUser | AuthRequestStatus::AwaitingUserTakeOver => {
                ActivationStatus::WaitingUser
            }
            _ => ActivationStatus::WaitingSupervisor,
        }
    } else if pending_approval {
        ActivationStatus::WaitingApproval
    } else {
        ActivationStatus::Running
    };
    if let Some(activation) = rt.activations.get_mut(activation_id) {
        activation.status = status;
        activation.updated_at = now;
    }
}

fn validate_id(value: &str, what: &str) -> Result<(), SessionError> {
    if is_valid_id(value) {
        Ok(())
    } else {
        Err(SessionError::InvalidId(what.to_string()))
    }
}

fn validate_url(url: &str) -> Result<String, SessionError> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(SessionError::InvalidPayload("url must not be empty".into()));
    }
    if trimmed.chars().count() > MAX_URL_LEN {
        return Err(SessionError::InvalidPayload(format!(
            "url exceeds {MAX_URL_LEN} characters"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(SessionError::InvalidPayload(
            "url must not contain control characters".into(),
        ));
    }
    if crate::protocol::contains_secret_marker(trimmed) {
        return Err(SessionError::InvalidPayload(
            "url must not contain credentials".into(),
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_operator_event_ids(event: &OperatorEvent) -> Result<(), SessionError> {
    match event {
        OperatorEvent::Progress { task_id, .. } => {
            if let Some(task_id) = task_id {
                validate_id(task_id.as_str(), "taskId")?;
            }
        }
        OperatorEvent::Question { message_id, .. } => {
            validate_id(message_id.as_str(), "messageId")?;
        }
        OperatorEvent::AuthRequired {
            request_id,
            origin,
            fields,
            ..
        } => {
            validate_id(request_id.as_str(), "requestId")?;
            if origin.trim().is_empty() {
                return Err(SessionError::InvalidPayload(
                    "origin must not be empty".into(),
                ));
            }
            if fields.iter().any(|field| field.key.trim().is_empty()) {
                return Err(SessionError::InvalidPayload(
                    "credential field key must not be empty".into(),
                ));
            }
        }
        OperatorEvent::ApprovalNeeded { action_id, .. } => {
            validate_id(action_id.as_str(), "actionId")?;
        }
        OperatorEvent::PageReport { .. }
        | OperatorEvent::Done { .. }
        | OperatorEvent::Blocked { .. }
        | OperatorEvent::Failed { .. } => {}
    }
    Ok(())
}

fn validate_supervisor_command_ids(command: &SupervisorCommand) -> Result<(), SessionError> {
    match command {
        SupervisorCommand::Answer { message_id, .. } => {
            validate_id(message_id.as_str(), "messageId")?;
        }
        SupervisorCommand::AuthDecision { request_id, .. } => {
            validate_id(request_id.as_str(), "requestId")?;
        }
        SupervisorCommand::Continue { .. }
        | SupervisorCommand::Steer { .. }
        | SupervisorCommand::Stop { .. } => {}
    }
    Ok(())
}

use std::hash::{Hash, Hasher};

fn hash_act_target<H: Hasher>(target: &crate::broker::ActTarget, hasher: &mut H) {
    match target {
        crate::broker::ActTarget::Ref { r#ref } => {
            0u8.hash(hasher);
            r#ref.hash(hasher);
        }
        crate::broker::ActTarget::Selector { selector } => {
            1u8.hash(hasher);
            selector.hash(hasher);
        }
        crate::broker::ActTarget::Text { text } => {
            2u8.hash(hasher);
            text.hash(hasher);
        }
        crate::broker::ActTarget::Point { x, y } => {
            3u8.hash(hasher);
            x.hash(hasher);
            y.hash(hasher);
        }
    }
}

fn hash_fill_value<H: Hasher>(value: &FillValue, hasher: &mut H) {
    match value {
        FillValue::Text { value } => {
            0u8.hash(hasher);
            value.hash(hasher);
        }
        FillValue::Toggle { checked } => {
            1u8.hash(hasher);
            checked.hash(hasher);
        }
        FillValue::Select { option } => {
            2u8.hash(hasher);
            option.hash(hasher);
        }
    }
}

fn act_signature(act: &BrowserAct) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut hasher = DefaultHasher::new();
    act.kind_name().hash(&mut hasher);
    match act {
        BrowserAct::Click { r#ref } => r#ref.hash(&mut hasher),
        BrowserAct::ClickTarget { target } => hash_act_target(target, &mut hasher),
        BrowserAct::Fill { r#ref, value } => {
            r#ref.hash(&mut hasher);
            hash_fill_value(value, &mut hasher);
        }
        BrowserAct::FillTarget { target, value } => {
            hash_act_target(target, &mut hasher);
            hash_fill_value(value, &mut hasher);
        }
        BrowserAct::Hover { target } | BrowserAct::DblClick { target } => {
            hash_act_target(target, &mut hasher);
        }
        BrowserAct::Press { key } => key.hash(&mut hasher),
        BrowserAct::Scroll { direction, amount } => {
            format!("{direction:?}").hash(&mut hasher);
            amount.hash(&mut hasher);
        }
        BrowserAct::Navigate { url } => url.hash(&mut hasher),
        BrowserAct::WaitFor {
            condition,
            timeout_ms,
        } => {
            condition.hash(&mut hasher);
            timeout_ms.hash(&mut hasher);
        }
        BrowserAct::WaitForTarget {
            selector,
            text,
            url,
            timeout_ms,
        } => {
            selector.hash(&mut hasher);
            text.hash(&mut hasher);
            url.hash(&mut hasher);
            timeout_ms.hash(&mut hasher);
        }
        BrowserAct::Back | BrowserAct::Forward | BrowserAct::Reload => {}
    }
    format!("{}:{:016x}", act.kind_name(), hasher.finish())
}

fn map_act_error(error: BrokerError) -> SessionError {
    match error {
        BrokerError::InvalidAct(detail) => SessionError::InvalidPayload(detail),
        other => SessionError::Broker(other),
    }
}

/// Collaborative browser session state machine.
///
/// Generic over the host store, broker, credential policy and action gate so
/// ARCH-03 can plug the real implementations without this crate depending on
/// Tauri/WebView/credential internals.
pub struct BrowserSessionMachine<S, B, C, G>
where
    S: BrowserSessionStore,
    B: BrowserBroker,
    C: CredentialPolicy,
    G: ActionGate,
{
    store: S,
    broker: B,
    policy: C,
    gate: G,
    clock: Box<dyn SessionClock>,
    sessions: HashMap<BrowserSessionId, Runtime>,
    wait_timeout_ms: u64,
}

impl<S, B, C, G> BrowserSessionMachine<S, B, C, G>
where
    S: BrowserSessionStore,
    B: BrowserBroker,
    C: CredentialPolicy,
    G: ActionGate,
{
    /// Creates a machine from injected host seams.
    pub fn new(
        store: S,
        broker: B,
        credential_policy: C,
        gate: G,
        clock: Box<dyn SessionClock>,
    ) -> Self {
        Self {
            store,
            broker,
            policy: credential_policy,
            gate,
            clock,
            sessions: HashMap::new(),
            wait_timeout_ms: DEFAULT_WAIT_TIMEOUT_MS,
        }
    }

    /// Overrides the wait timeout used for questions, auth and approvals.
    pub fn set_wait_timeout_ms(&mut self, timeout_ms: u64) {
        self.wait_timeout_ms = timeout_ms.max(1);
    }

    /// Returns the configured wait timeout.
    pub fn wait_timeout_ms(&self) -> u64 {
        self.wait_timeout_ms
    }

    fn runtime_any(&mut self, session: &BrowserSessionId) -> Result<&mut Runtime, SessionError> {
        validate_id(session.as_str(), "session")?;
        if !self.sessions.contains_key(session) {
            let loaded = self.store.load(session).map_err(SessionError::Store)?;
            match loaded {
                Some(record) => {
                    self.sessions.insert(session.clone(), Runtime::new(record));
                }
                None => return Err(SessionError::UnknownSession(session.clone())),
            }
        }
        self.sessions
            .get_mut(session)
            .ok_or_else(|| SessionError::UnknownSession(session.clone()))
    }

    fn runtime_mut(&mut self, session: &BrowserSessionId) -> Result<&mut Runtime, SessionError> {
        let rt = self.runtime_any(session)?;
        if rt.record.state == crate::broker::SessionState::Closed {
            return Err(SessionError::SessionClosed(session.clone()));
        }
        Ok(rt)
    }

    fn persist(&mut self, session: &BrowserSessionId) -> Result<(), SessionError> {
        let Some(rt) = self.sessions.get(session) else {
            return Ok(());
        };
        let mut record = rt.record.clone();
        record.sanitize();
        self.store.save(&record).map_err(SessionError::Store)
    }

    fn active_meta(&mut self, session: &BrowserSessionId) -> Result<ActiveMeta, SessionError> {
        let rt = self.runtime_mut(session)?;
        let Some(id) = rt.active.clone() else {
            return Err(SessionError::NoActiveActivation);
        };
        let Some(activation) = rt.activations.get(&id) else {
            return Err(SessionError::NoActiveActivation);
        };
        if activation.status.is_terminal() {
            return Err(SessionError::NoActiveActivation);
        }
        Ok(ActiveMeta {
            activation_id: id,
            task_id: activation.task_id.clone(),
            untrusted_context: activation.untrusted_context,
        })
    }

    /// Ensures a session record exists (creating a fresh active session when
    /// absent). A closed session id stays closed and is rejected.
    pub fn ensure_session(
        &mut self,
        session: &BrowserSessionId,
    ) -> Result<BrowserSessionRecord, SessionError> {
        validate_id(session.as_str(), "session")?;
        if let Some(rt) = self.sessions.get(session) {
            if rt.record.state == crate::broker::SessionState::Closed {
                return Err(SessionError::SessionClosed(session.clone()));
            }
            return Ok(rt.record.clone());
        }
        if let Some(record) = self.store.load(session).map_err(SessionError::Store)? {
            let closed = record.state == crate::broker::SessionState::Closed;
            let clone = record.clone();
            self.sessions.insert(session.clone(), Runtime::new(record));
            if closed {
                return Err(SessionError::SessionClosed(session.clone()));
            }
            return Ok(clone);
        }
        let now = self.clock.now_ms();
        let record = BrowserSessionRecord::new(session.clone(), now);
        self.store.save(&record).map_err(SessionError::Store)?;
        self.sessions
            .insert(session.clone(), Runtime::new(record.clone()));
        Ok(record)
    }

    /// Returns the current persisted record (also readable after close).
    pub fn session_record(
        &mut self,
        session: &BrowserSessionId,
    ) -> Result<BrowserSessionRecord, SessionError> {
        let rt = self.runtime_any(session)?;
        Ok(rt.record.clone())
    }

    /// Returns the active activation summary, if any.
    pub fn activation_status(
        &mut self,
        session: &BrowserSessionId,
    ) -> Result<Option<ActivationSummary>, SessionError> {
        let rt = self.runtime_any(session)?;
        Ok(rt.active_summary_clone())
    }

    /// Opens/navigates the persistent page through the broker (supervisor
    /// direct browser tool path).
    pub fn open_page(
        &mut self,
        session: &BrowserSessionId,
        url: &str,
    ) -> Result<BrowserObservation, SessionError> {
        self.ensure_session(session)?;
        let url = validate_url(url)?;
        let mut outcome = self
            .broker
            .open(session, &url)
            .map_err(SessionError::Broker)?;
        outcome.sanitize();
        let observation = outcome.observation.clone();
        let now = self.clock.now_ms();
        {
            let rt = self.runtime_mut(session)?;
            rt.record.tab = Some(outcome.tab);
            if !observation.url.is_empty() {
                rt.record.last_url = observation.url.clone();
            }
            if !observation.title.is_empty() {
                rt.record.last_title = observation.title.clone();
            }
            rt.record.last_observation = Some(observation.clone());
            rt.record.updated_at = now;
            if observation.untrusted
                && let Some(id) = rt.active.clone()
                && let Some(activation) = rt.activations.get_mut(&id)
            {
                activation.untrusted_context = true;
                activation.updated_at = now;
            }
        }
        self.persist(session)?;
        Ok(observation)
    }

    /// Supervisor direct page observation. Shares the real page state with the
    /// operator and marks an active activation tainted when the observation is
    /// untrusted.
    pub fn observe_current(
        &mut self,
        session: &BrowserSessionId,
    ) -> Result<BrowserObservation, SessionError> {
        self.runtime_mut(session)?;
        let mut observation = self.broker.observe(session).map_err(SessionError::Broker)?;
        observation.sanitize();
        let now = self.clock.now_ms();
        self.store_observation(session, &observation, now)?;
        Ok(observation)
    }

    /// Reads bounded visible page text through the broker for direct main-agent
    /// tools. Does not mutate the session record beyond validating the session.
    pub fn page_text(
        &mut self,
        session: &BrowserSessionId,
        selector: Option<&str>,
    ) -> Result<crate::broker::PageContent, SessionError> {
        self.runtime_mut(session)?;
        self.broker
            .page_text(session, selector)
            .map_err(SessionError::Broker)
    }

    /// Reads bounded page HTML through the broker for direct main-agent tools.
    pub fn page_html(
        &mut self,
        session: &BrowserSessionId,
        selector: Option<&str>,
    ) -> Result<crate::broker::PageContent, SessionError> {
        self.runtime_mut(session)?;
        self.broker
            .page_html(session, selector)
            .map_err(SessionError::Broker)
    }

    /// Host-only saved-login auto-fill attempt for the direct main-agent path.
    pub fn direct_auto_login(
        &mut self,
        session: &BrowserSessionId,
    ) -> Result<crate::broker::DirectAutoLoginOutcome, SessionError> {
        self.runtime_mut(session)?;
        self.broker
            .direct_auto_login(session)
            .map_err(SessionError::Broker)
    }

    /// Closes the owned page binding while keeping the session active so a
    /// later `open_page` creates a fresh owned tab for the same session id.
    /// Returns `true` when an owned tab/observation was cleared.
    pub fn close_page(&mut self, session: &BrowserSessionId) -> Result<bool, SessionError> {
        validate_id(session.as_str(), "session")?;
        let now = self.clock.now_ms();
        let had_page = match self.runtime_any(session) {
            Ok(rt) => {
                if rt.record.state == crate::broker::SessionState::Closed {
                    return Ok(false);
                }
                let had = rt.record.tab.is_some() || rt.record.last_observation.is_some();
                rt.record.tab = None;
                rt.record.last_observation = None;
                rt.record.last_url.clear();
                rt.record.last_title.clear();
                rt.record.updated_at = now;
                if let Some(activation_id) = rt.active.clone() {
                    finish_activation(
                        rt,
                        &activation_id,
                        ActivationStatus::Stopped,
                        now,
                        WaitDisposition::Cancelled,
                    );
                }
                had
            }
            Err(SessionError::UnknownSession(_)) => return Ok(false),
            Err(error) => return Err(error),
        };
        self.persist(session)?;
        match self.broker.close(session) {
            Ok(()) | Err(BrokerError::TabClosed) | Err(BrokerError::NotFound) => Ok(had_page),
            Err(error) => Err(SessionError::Broker(error)),
        }
    }

    fn store_observation(
        &mut self,
        session: &BrowserSessionId,
        observation: &BrowserObservation,
        now: u64,
    ) -> Result<(), SessionError> {
        {
            let rt = self.runtime_mut(session)?;
            if !observation.url.is_empty() {
                rt.record.last_url = observation.url.clone();
            }
            if !observation.title.is_empty() {
                rt.record.last_title = observation.title.clone();
            }
            rt.record.last_observation = Some(observation.clone());
            rt.record.updated_at = now;
            if observation.untrusted
                && let Some(id) = rt.active.clone()
                && let Some(activation) = rt.activations.get_mut(&id)
            {
                activation.untrusted_context = true;
                activation.updated_at = now;
            }
        }
        self.persist(session)
    }

    fn acquire_page_for_activation(
        &mut self,
        session: &BrowserSessionId,
        requested_url: Option<&str>,
    ) -> Result<
        (
            Option<crate::broker::BrowserTabBinding>,
            Option<BrowserObservation>,
            bool,
        ),
        SessionError,
    > {
        let (existing_tab, last_url) = {
            let rt = self.runtime_mut(session)?;
            (rt.record.tab.clone(), rt.record.last_url.clone())
        };
        let mut lost_tab = false;
        if let Some(tab_before) = existing_tab.clone() {
            if let Some(url) = requested_url
                && url != last_url
            {
                let url = validate_url(url)?;
                match self.broker.open(session, &url) {
                    Ok(mut outcome) => {
                        outcome.sanitize();
                        let reused = outcome.tab.tab_id == tab_before.tab_id;
                        return Ok((Some(outcome.tab), Some(outcome.observation), reused));
                    }
                    Err(BrokerError::TabClosed) => {
                        lost_tab = true;
                    }
                    Err(error) => return Err(SessionError::Broker(error)),
                }
            }
            if !lost_tab {
                match self.broker.observe(session) {
                    Ok(mut observation) => {
                        observation.sanitize();
                        return Ok((Some(tab_before), Some(observation), true));
                    }
                    Err(BrokerError::TabClosed) => {}
                    Err(error) => return Err(SessionError::Broker(error)),
                }
            }
        }
        let url = requested_url
            .map(str::to_string)
            .or_else(|| (!last_url.is_empty()).then_some(last_url))
            .ok_or(SessionError::MissingUrl)?;
        let url = validate_url(&url)?;
        let mut outcome = self
            .broker
            .open(session, &url)
            .map_err(SessionError::Broker)?;
        outcome.sanitize();
        Ok((Some(outcome.tab), Some(outcome.observation), false))
    }

    /// Starts a new operator activation on the session, reusing the persistent
    /// tab when it exists and opening/navigating only when needed.
    pub fn start_activation(
        &mut self,
        session: &BrowserSessionId,
        request: StartActivation,
    ) -> Result<ActivationStarted, SessionError> {
        validate_id(session.as_str(), "session")?;
        self.ensure_session(session)?;
        let goal = redact_and_bound(request.goal.trim(), MAX_TEXT_LEN);
        if goal.is_empty() {
            return Err(SessionError::InvalidPayload(
                "goal must not be empty".into(),
            ));
        }
        let instruction = request
            .instruction
            .as_ref()
            .map(|text| redact_and_bound(text.trim(), MAX_INSTRUCTION_LEN))
            .filter(|text| !text.is_empty());
        if let Some(url) = &request.url {
            validate_url(url)?;
        }
        {
            let rt = self.runtime_mut(session)?;
            if let Some(id) = &rt.active
                && rt
                    .activations
                    .get(id)
                    .is_some_and(|activation| !activation.status.is_terminal())
            {
                return Err(SessionError::ActivationActive(id.clone()));
            }
        }
        let (tab, observation, reused_tab) =
            self.acquire_page_for_activation(session, request.url.as_deref())?;
        let now = self.clock.now_ms();
        let started = {
            let rt = self.runtime_mut(session)?;
            let activation_id = ActivationId::new(rt.alloc_id("activation"));
            let task_id = request
                .task_id
                .clone()
                .unwrap_or_else(|| TaskId::new(rt.alloc_id("task")));
            let untrusted_context = observation.as_ref().is_some_and(|obs| obs.untrusted);
            let summary = ActivationSummary {
                id: activation_id.clone(),
                session_id: session.clone(),
                task_id: task_id.clone(),
                goal: goal.clone(),
                instruction: instruction.clone(),
                status: ActivationStatus::Running,
                started_at: now,
                updated_at: now,
                resume_cursor: request.cursor,
                untrusted_context,
            };
            rt.activations.insert(activation_id.clone(), summary);
            rt.activation_order.push(activation_id.clone());
            rt.active = Some(activation_id.clone());
            rt.record.last_goal = goal.clone();
            if let Some(tab) = &tab {
                rt.record.tab = Some(tab.clone());
            }
            if let Some(observation) = &observation {
                if !observation.url.is_empty() {
                    rt.record.last_url = observation.url.clone();
                }
                if !observation.title.is_empty() {
                    rt.record.last_title = observation.title.clone();
                }
                rt.record.last_observation = Some(observation.clone());
            }
            rt.record.updated_at = now;
            rt.prune_activations();
            let delivery = push_command(
                rt,
                now,
                &activation_id,
                SupervisorCommand::Continue {
                    instruction: Some(compose_start_instruction(&goal, instruction.as_deref())),
                },
            );
            let next_event_cursor = rt.last_event_seq;
            ActivationStarted {
                activation_id,
                session_id: session.clone(),
                task_id,
                goal,
                reused_tab,
                tab,
                observation,
                deliveries: vec![delivery],
                next_event_cursor,
            }
        };
        self.persist(session)?;
        Ok(started)
    }

    /// Continues an active non-blocked activation (queues `Continue`), or
    /// starts a follow-up activation on the same persistent session/tab when
    /// no activation is active.
    pub fn continue_activation(
        &mut self,
        session: &BrowserSessionId,
        instruction: Option<String>,
    ) -> Result<ActivationStarted, SessionError> {
        validate_id(session.as_str(), "session")?;
        let instruction = instruction
            .map(|text| redact_and_bound(text.trim(), MAX_INSTRUCTION_LEN))
            .filter(|text| !text.is_empty());
        let now = self.clock.now_ms();
        let active_info = {
            let rt = self.runtime_mut(session)?;
            rt.active.clone().map(|id| {
                let status = rt.activations.get(&id).map(|summary| summary.status);
                (id, status)
            })
        };
        if let Some((activation_id, status)) = active_info {
            let status = status.ok_or(SessionError::NoActiveActivation)?;
            match status {
                ActivationStatus::WaitingUser | ActivationStatus::WaitingApproval => {
                    return Err(SessionError::InvalidActivationState(status));
                }
                ActivationStatus::Done
                | ActivationStatus::Blocked
                | ActivationStatus::Failed
                | ActivationStatus::Stopped => {
                    return Err(SessionError::NoActiveActivation);
                }
                ActivationStatus::Running | ActivationStatus::WaitingSupervisor => {}
            }
            let started = {
                let rt = self.runtime_mut(session)?;
                if let Some(activation) = rt.activations.get_mut(&activation_id) {
                    if activation.status == ActivationStatus::WaitingSupervisor {
                        activation.status = ActivationStatus::Running;
                    }
                    activation.updated_at = now;
                }
                let delivery = push_command(
                    rt,
                    now,
                    &activation_id,
                    SupervisorCommand::Continue { instruction },
                );
                let summary = rt
                    .activations
                    .get(&activation_id)
                    .cloned()
                    .ok_or(SessionError::NoActiveActivation)?;
                ActivationStarted {
                    activation_id,
                    session_id: session.clone(),
                    task_id: summary.task_id,
                    goal: summary.goal,
                    reused_tab: true,
                    tab: rt.record.tab.clone(),
                    observation: rt.record.last_observation.clone(),
                    deliveries: vec![delivery],
                    next_event_cursor: rt.last_event_seq,
                }
            };
            self.persist(session)?;
            return Ok(started);
        }
        let last_goal = {
            let rt = self.runtime_mut(session)?;
            let mut goal = rt.record.last_goal.clone();
            if goal.is_empty()
                && let Some(activation_id) = rt.activation_order.last()
                && let Some(summary) = rt.activations.get(activation_id)
            {
                goal = summary.goal.clone();
            }
            goal
        };
        if last_goal.is_empty() {
            return Err(SessionError::NoPreviousActivation);
        }
        self.start_activation(
            session,
            StartActivation {
                goal: last_goal,
                instruction,
                cursor: None,
                url: None,
                task_id: None,
            },
        )
    }

    /// Applies an operator event, storing a sanitized bounded envelope and
    /// driving activation/auth/approval transitions.
    pub fn apply_operator_event(
        &mut self,
        session: &BrowserSessionId,
        event: OperatorEvent,
    ) -> Result<MachineOutcome, SessionError> {
        validate_id(session.as_str(), "session")?;
        validate_operator_event_ids(&event)?;
        let mut event = event;
        sanitize_operator_event(&mut event);
        if let OperatorEvent::AuthRequired {
            origin,
            display_site,
            ..
        } = &mut event
        {
            if origin.is_empty() {
                return Err(SessionError::InvalidPayload(
                    "origin must not be empty".into(),
                ));
            }
            if display_site.is_empty() {
                *display_site = crate::protocol::bound_text(origin, MAX_SITE_LEN);
            }
        }
        let meta = self.active_meta(session)?;
        let now = self.clock.now_ms();
        let expires_at = now.saturating_add(self.wait_timeout_ms);

        match event {
            OperatorEvent::AuthRequired {
                request_id,
                origin,
                display_site,
                reason,
                fields,
                message,
            } => {
                let state = self.policy.credential_state(&origin);
                let recommendation = decide_auth_required(reason, state);
                let policy_display = self.policy.display_site(&origin);
                let display_site = if !policy_display.trim().is_empty() && display_site == origin {
                    redact_and_bound(policy_display.trim(), MAX_SITE_LEN)
                } else {
                    display_site
                };
                self.handle_auth_required(
                    session,
                    &meta,
                    request_id,
                    origin,
                    display_site,
                    reason,
                    fields,
                    message,
                    state,
                    recommendation,
                    now,
                    expires_at,
                )
            }
            OperatorEvent::ApprovalNeeded {
                action_id,
                summary,
                risk,
                scope_key,
                args_summary,
            } => {
                let descriptor = ActionDescriptor {
                    action_id: action_id.clone(),
                    summary: summary.clone(),
                    declared_risk: risk,
                    scope_key: scope_key.clone(),
                    args_summary: args_summary.clone(),
                    untrusted_context: meta.untrusted_context,
                    agent: AgentId::browser_operator(),
                };
                let classified = self.gate.classify(&descriptor);
                let effective_risk = risk.max(classified);
                let decision = self.gate.check(&GateRequest {
                    session_id: session.clone(),
                    activation_id: Some(meta.activation_id.clone()),
                    task_id: Some(meta.task_id.clone()),
                    action: descriptor.clone(),
                    effective_risk,
                });
                self.handle_approval_needed(
                    session,
                    &meta,
                    OperatorEvent::ApprovalNeeded {
                        action_id,
                        summary,
                        risk,
                        scope_key,
                        args_summary,
                    },
                    descriptor,
                    effective_risk,
                    decision,
                    now,
                    expires_at,
                )
            }
            other => self.handle_regular_event(session, &meta, other, now, expires_at),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_auth_required(
        &mut self,
        session: &BrowserSessionId,
        meta: &ActiveMeta,
        request_id: RequestId,
        origin: String,
        display_site: String,
        reason: AuthRequiredReason,
        fields: Vec<CredentialFieldMeta>,
        message: Option<String>,
        state: CredentialState,
        recommendation: AuthRecommendation,
        now: u64,
        expires_at: u64,
    ) -> Result<MachineOutcome, SessionError> {
        let stored_event = OperatorEvent::AuthRequired {
            request_id: request_id.clone(),
            origin: origin.clone(),
            display_site: display_site.clone(),
            reason,
            fields: fields.clone(),
            message: message.clone(),
        };
        let mut deliveries = Vec::new();
        let (status, activation_status, action) = match recommendation {
            AuthRecommendation::InjectSavedCredential => (
                AuthRequestStatus::AwaitingInjection,
                ActivationStatus::WaitingSupervisor,
                SupervisorAction::InjectSavedCredential {
                    request_id: request_id.clone(),
                    origin: origin.clone(),
                    fields: fields.clone(),
                },
            ),
            AuthRecommendation::AskUserForCredentials => (
                AuthRequestStatus::AwaitingUser,
                ActivationStatus::WaitingUser,
                SupervisorAction::AskUserForCredentials {
                    request_id: request_id.clone(),
                    origin: origin.clone(),
                    display_site: display_site.clone(),
                    fields: fields.clone(),
                    message: message.clone(),
                },
            ),
            AuthRecommendation::RequireSupervisorDecision => {
                let action = if reason == AuthRequiredReason::CredentialsRejected {
                    if matches!(state, CredentialState::Rejected | CredentialState::Missing) {
                        SupervisorAction::RequestCredentialUpdate {
                            request_id: request_id.clone(),
                            origin: origin.clone(),
                            display_site: display_site.clone(),
                            reason: AuthRequiredReason::CredentialsRejected,
                            fields: fields.clone(),
                        }
                    } else {
                        SupervisorAction::SupervisorDecisionRequired {
                            request_id: request_id.clone(),
                            origin: origin.clone(),
                            reason: AuthRequiredReason::CredentialsRejected,
                        }
                    }
                } else {
                    SupervisorAction::RequestCredentialUpdate {
                        request_id: request_id.clone(),
                        origin: origin.clone(),
                        display_site: display_site.clone(),
                        reason: AuthRequiredReason::CredentialsRejected,
                        fields: fields.clone(),
                    }
                };
                (
                    AuthRequestStatus::AwaitingDecision,
                    ActivationStatus::WaitingSupervisor,
                    action,
                )
            }
            AuthRecommendation::RequestUserVerification | AuthRecommendation::ManualTakeOver => (
                AuthRequestStatus::AwaitingUserTakeOver,
                ActivationStatus::WaitingUser,
                SupervisorAction::RequestUserTakeOver {
                    request_id: request_id.clone(),
                    origin: origin.clone(),
                    display_site: display_site.clone(),
                    reason,
                    fields: if fields.is_empty() {
                        None
                    } else {
                        Some(fields.clone())
                    },
                },
            ),
        };
        let outcome = {
            let rt = self.runtime_mut(session)?;
            let open_auth = rt
                .auth
                .values()
                .filter(|request| request.status.is_active())
                .count();
            if open_auth >= MAX_PENDING_AUTH {
                return Err(SessionError::TooManyPendingAuth);
            }
            if rt.auth.contains_key(&request_id) {
                return Err(SessionError::DuplicateRequestId(request_id));
            }
            rt.prune_auth();
            rt.questions.len();
            let activation_snapshot = rt.activations.get(&meta.activation_id).cloned();
            let event = push_event(
                rt,
                now,
                AgentId::browser_operator(),
                activation_snapshot.as_ref(),
                false,
                stored_event,
            );
            if let Some(activation) = rt.activations.get_mut(&meta.activation_id) {
                activation.status = activation_status;
                activation.updated_at = now;
            }
            rt.auth.insert(
                request_id.clone(),
                PendingAuthRequest {
                    request_id: request_id.clone(),
                    origin: origin.clone(),
                    display_site: display_site.clone(),
                    reason,
                    fields: fields.clone(),
                    message: message.clone(),
                    activation_id: meta.activation_id.clone(),
                    status,
                    decision: None,
                    updated_at: now,
                    expires_at,
                },
            );
            rt.auth_order.push(request_id.clone());
            if matches!(
                reason,
                AuthRequiredReason::VerificationRequired | AuthRequiredReason::ManualTakeover
            ) {
                deliveries.push(push_command(
                    rt,
                    now,
                    &meta.activation_id,
                    SupervisorCommand::AuthDecision {
                        request_id: request_id.clone(),
                        decision: AuthDecisionKind::TakeOver,
                        note: Some("user take-over requested on the same persistent page".into()),
                    },
                ));
            }
            let mut outcome = MachineOutcome::event(event);
            outcome.deliveries = deliveries;
            outcome.actions = vec![action];
            outcome
        };
        self.persist(session)?;
        Ok(outcome)
    }

    fn handle_regular_event(
        &mut self,
        session: &BrowserSessionId,
        meta: &ActiveMeta,
        event: OperatorEvent,
        now: u64,
        expires_at: u64,
    ) -> Result<MachineOutcome, SessionError> {
        match event {
            OperatorEvent::Question {
                message_id,
                question,
                choices,
                context,
            } => {
                let outcome = {
                    let rt = self.runtime_mut(session)?;
                    let open_count = rt
                        .questions
                        .values()
                        .filter(|q| q.status == QuestionStatus::Open)
                        .count();
                    if open_count >= MAX_PENDING_QUESTIONS {
                        return Err(SessionError::TooManyPendingQuestions);
                    }
                    if rt.questions.contains_key(&message_id) {
                        return Err(SessionError::DuplicateMessageId(message_id));
                    }
                    rt.prune_questions();
                    let activation_snapshot = rt.activations.get(&meta.activation_id).cloned();
                    let stored = OperatorEvent::Question {
                        message_id: message_id.clone(),
                        question,
                        choices,
                        context,
                    };
                    let event = push_event(
                        rt,
                        now,
                        AgentId::browser_operator(),
                        activation_snapshot.as_ref(),
                        false,
                        stored,
                    );
                    if let Some(activation) = rt.activations.get_mut(&meta.activation_id) {
                        activation.status = ActivationStatus::WaitingSupervisor;
                        activation.updated_at = now;
                    }
                    rt.questions.insert(
                        message_id.clone(),
                        PendingQuestion {
                            message_id: message_id.clone(),
                            activation_id: meta.activation_id.clone(),
                            question: String::new(),
                            choices: None,
                            context: None,
                            status: QuestionStatus::Open,
                            answer: None,
                            created_at: now,
                            expires_at,
                        },
                    );
                    rt.question_order.push(message_id.clone());
                    MachineOutcome {
                        event: Some(event),
                        deliveries: Vec::new(),
                        actions: vec![SupervisorAction::QuestionPending {
                            message_id: message_id.clone(),
                        }],
                    }
                };
                self.persist(session)?;
                Ok(outcome)
            }
            OperatorEvent::PageReport {
                url,
                title,
                text_summary,
                refs_summary,
                auth,
                untrusted,
            } => {
                let outcome = {
                    let rt = self.runtime_mut(session)?;
                    let activation_snapshot = rt.activations.get(&meta.activation_id).cloned();
                    let observation = BrowserObservation {
                        url: url.clone(),
                        title: title.clone(),
                        text_summary: text_summary.clone(),
                        refs_summary: refs_summary.clone(),
                        refs: Vec::new(),
                        auth_state: auth,
                        document_id: None,
                        snapshot_id: None,
                        untrusted: true,
                    };
                    let stored = OperatorEvent::PageReport {
                        url: url.clone(),
                        title,
                        text_summary,
                        refs_summary,
                        auth,
                        untrusted: true,
                    };
                    let event = push_event(
                        rt,
                        now,
                        AgentId::browser_operator(),
                        activation_snapshot.as_ref(),
                        true,
                        stored,
                    );
                    if let Some(activation) = rt.activations.get_mut(&meta.activation_id) {
                        activation.untrusted_context = true;
                        activation.updated_at = now;
                    }
                    if !observation.url.is_empty() {
                        rt.record.last_url = observation.url.clone();
                    }
                    if !observation.title.is_empty() {
                        rt.record.last_title = observation.title.clone();
                    }
                    rt.record.last_observation = Some(observation);
                    rt.record.updated_at = now;
                    let _ = untrusted;
                    MachineOutcome::event(event)
                };
                self.persist(session)?;
                Ok(outcome)
            }
            OperatorEvent::Progress {
                detail,
                step,
                url,
                title,
                task_id,
            } => {
                let outcome = {
                    let rt = self.runtime_mut(session)?;
                    let activation_snapshot = rt.activations.get(&meta.activation_id).cloned();
                    let stored = OperatorEvent::Progress {
                        detail,
                        step,
                        url: url.clone(),
                        title: title.clone(),
                        task_id,
                    };
                    let event = push_event(
                        rt,
                        now,
                        AgentId::browser_operator(),
                        activation_snapshot.as_ref(),
                        false,
                        stored,
                    );
                    if let Some(url) = &url
                        && !url.is_empty()
                    {
                        rt.record.last_url = url.clone();
                    }
                    if let Some(title) = &title
                        && !title.is_empty()
                    {
                        rt.record.last_title = title.clone();
                    }
                    rt.record.updated_at = now;
                    MachineOutcome::event(event)
                };
                self.persist(session)?;
                Ok(outcome)
            }
            OperatorEvent::Done { .. }
            | OperatorEvent::Blocked { .. }
            | OperatorEvent::Failed { .. } => {
                let (status, summary) = match &event {
                    OperatorEvent::Done { summary } => (ActivationStatus::Done, summary.clone()),
                    OperatorEvent::Blocked { reason } => {
                        (ActivationStatus::Blocked, reason.clone())
                    }
                    OperatorEvent::Failed { reason } => (ActivationStatus::Failed, reason.clone()),
                    _ => unreachable!(),
                };
                let stored = event;
                let outcome = {
                    let rt = self.runtime_mut(session)?;
                    let activation_snapshot = rt.activations.get(&meta.activation_id).cloned();
                    let event = push_event(
                        rt,
                        now,
                        AgentId::browser_operator(),
                        activation_snapshot.as_ref(),
                        false,
                        stored,
                    );
                    finish_activation(
                        rt,
                        &meta.activation_id,
                        status,
                        now,
                        WaitDisposition::Cancelled,
                    );
                    MachineOutcome {
                        event: Some(event),
                        deliveries: Vec::new(),
                        actions: vec![SupervisorAction::ActivationEnded {
                            activation_id: meta.activation_id.clone(),
                            status,
                            reason: summary,
                        }],
                    }
                };
                self.persist(session)?;
                Ok(outcome)
            }
            OperatorEvent::AuthRequired { .. } | OperatorEvent::ApprovalNeeded { .. } => {
                unreachable!("handled before handle_regular_event")
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_approval_needed(
        &mut self,
        session: &BrowserSessionId,
        meta: &ActiveMeta,
        event: OperatorEvent,
        descriptor: ActionDescriptor,
        effective_risk: RiskClass,
        decision: GateDecision,
        now: u64,
        expires_at: u64,
    ) -> Result<MachineOutcome, SessionError> {
        let action_id = match &event {
            OperatorEvent::ApprovalNeeded { action_id, .. } => action_id.clone(),
            _ => unreachable!(),
        };
        let outcome = {
            let rt = self.runtime_mut(session)?;
            let activation_snapshot = rt.activations.get(&meta.activation_id).cloned();
            let stored = event;
            let env = push_event(
                rt,
                now,
                AgentId::browser_operator(),
                activation_snapshot.as_ref(),
                false,
                stored,
            );
            // Ordinary page-local interaction writes (click/fill/press) are
            // authorized by the host session grant even after untrusted page
            // observations; only declared SensitiveWrite always requires an
            // explicit one-shot approval.
            let requires_explicit = effective_risk == RiskClass::SensitiveWrite;
            let mut outcome = MachineOutcome::event(env);
            match decision {
                GateDecision::Deny { reason } => {
                    let reason = redact_and_bound(&reason, MAX_REASON_LEN);
                    let instruction = bound_text(
                        &format!("action {action_id} denied: {reason}"),
                        MAX_INSTRUCTION_LEN,
                    );
                    let delivery = push_command(
                        rt,
                        now,
                        &meta.activation_id,
                        SupervisorCommand::Continue {
                            instruction: Some(instruction),
                        },
                    );
                    if let Some(activation) = rt.activations.get_mut(&meta.activation_id) {
                        activation.status = ActivationStatus::Running;
                        activation.updated_at = now;
                    }
                    outcome.deliveries.push(delivery);
                    outcome.actions.push(SupervisorAction::ApprovalDecided {
                        approval_id: None,
                        action_id,
                        approved: false,
                        reason: Some(reason),
                        auto: false,
                    });
                }
                GateDecision::Allow if !requires_explicit => {
                    let instruction = bound_text(
                        &format!("action {action_id} allowed by policy"),
                        MAX_INSTRUCTION_LEN,
                    );
                    let delivery = push_command(
                        rt,
                        now,
                        &meta.activation_id,
                        SupervisorCommand::Continue {
                            instruction: Some(instruction),
                        },
                    );
                    if let Some(activation) = rt.activations.get_mut(&meta.activation_id) {
                        activation.status = ActivationStatus::Running;
                        activation.updated_at = now;
                    }
                    outcome.deliveries.push(delivery);
                    outcome.actions.push(SupervisorAction::ApprovalDecided {
                        approval_id: None,
                        action_id,
                        approved: true,
                        reason: Some("allowed by policy".into()),
                        auto: true,
                    });
                }
                other => {
                    let pending_count = rt
                        .approvals
                        .values()
                        .filter(|approval| approval.status == ApprovalStatus::Pending)
                        .count();
                    if pending_count >= MAX_PENDING_APPROVALS {
                        return Err(SessionError::TooManyPendingApprovals);
                    }
                    rt.prune_approvals();
                    let approval_id = ApprovalId::new(rt.alloc_id("approval"));
                    rt.approvals.insert(
                        approval_id.clone(),
                        PendingApproval {
                            id: approval_id.clone(),
                            action_id: action_id.clone(),
                            summary: descriptor.summary.clone(),
                            risk: effective_risk,
                            scope_key: descriptor.scope_key.clone(),
                            args_summary: descriptor.args_summary.clone(),
                            untrusted_context: meta.untrusted_context,
                            activation_id: Some(meta.activation_id.clone()),
                            status: ApprovalStatus::Pending,
                            from_operator_event: true,
                            act_signature: None,
                            expires_at,
                        },
                    );
                    rt.approval_order.push(approval_id.clone());
                    if let Some(activation) = rt.activations.get_mut(&meta.activation_id) {
                        activation.status = ActivationStatus::WaitingApproval;
                        activation.updated_at = now;
                    }
                    let _ = other;
                    outcome.actions.push(SupervisorAction::ApprovalRequested {
                        approval_id,
                        action_id,
                        summary: descriptor.summary,
                        risk: effective_risk,
                        scope_key: descriptor.scope_key,
                        untrusted_context: meta.untrusted_context,
                    });
                }
            }
            outcome
        };
        self.persist(session)?;
        Ok(outcome)
    }

    /// Applies a supervisor command, routing it to the operator inbox and
    /// driving auth/approval/stop transitions.
    pub fn apply_supervisor_command(
        &mut self,
        session: &BrowserSessionId,
        command: SupervisorCommand,
    ) -> Result<MachineOutcome, SessionError> {
        validate_id(session.as_str(), "session")?;
        validate_supervisor_command_ids(&command)?;
        let mut command = command;
        sanitize_supervisor_command(&mut command);
        self.runtime_mut(session)?;
        match command {
            SupervisorCommand::Continue { instruction } => {
                let meta = self.active_meta(session)?;
                let now = self.clock.now_ms();
                let outcome = {
                    let rt = self.runtime_mut(session)?;
                    let status = rt
                        .activations
                        .get(&meta.activation_id)
                        .map(|activation| activation.status)
                        .ok_or(SessionError::NoActiveActivation)?;
                    match status {
                        ActivationStatus::Running | ActivationStatus::WaitingSupervisor => {}
                        other => return Err(SessionError::InvalidActivationState(other)),
                    }
                    if let Some(activation) = rt.activations.get_mut(&meta.activation_id) {
                        activation.status = ActivationStatus::Running;
                        activation.updated_at = now;
                    }
                    let delivery = push_command(
                        rt,
                        now,
                        &meta.activation_id,
                        SupervisorCommand::Continue { instruction },
                    );
                    MachineOutcome {
                        event: None,
                        deliveries: vec![delivery],
                        actions: Vec::new(),
                    }
                };
                self.persist(session)?;
                Ok(outcome)
            }
            SupervisorCommand::Steer { instruction } => {
                if instruction.is_empty() {
                    return Err(SessionError::InvalidPayload(
                        "steer instruction must not be empty".into(),
                    ));
                }
                let meta = self.active_meta(session)?;
                let now = self.clock.now_ms();
                let outcome = {
                    let rt = self.runtime_mut(session)?;
                    let status = rt
                        .activations
                        .get(&meta.activation_id)
                        .map(|activation| activation.status)
                        .ok_or(SessionError::NoActiveActivation)?;
                    match status {
                        ActivationStatus::Running | ActivationStatus::WaitingSupervisor => {}
                        other => return Err(SessionError::InvalidActivationState(other)),
                    }
                    if let Some(activation) = rt.activations.get_mut(&meta.activation_id) {
                        activation.status = ActivationStatus::Running;
                        activation.updated_at = now;
                    }
                    let delivery = push_command(
                        rt,
                        now,
                        &meta.activation_id,
                        SupervisorCommand::Steer { instruction },
                    );
                    MachineOutcome {
                        event: None,
                        deliveries: vec![delivery],
                        actions: Vec::new(),
                    }
                };
                self.persist(session)?;
                Ok(outcome)
            }
            SupervisorCommand::Answer { message_id, text } => {
                self.handle_answer(session, message_id, text)
            }
            SupervisorCommand::AuthDecision {
                request_id,
                decision,
                note,
            } => self.handle_auth_decision(session, request_id, decision, note),
            SupervisorCommand::Stop { reason } => self.handle_stop_command(session, reason),
        }
    }

    fn handle_answer(
        &mut self,
        session: &BrowserSessionId,
        message_id: MessageId,
        text: String,
    ) -> Result<MachineOutcome, SessionError> {
        let now = self.clock.now_ms();
        let outcome = {
            let rt = self.runtime_mut(session)?;
            let Some(question) = rt.questions.get(&message_id) else {
                return Err(SessionError::UnknownMessage(message_id));
            };
            if question.status != QuestionStatus::Open {
                // Late or duplicate answer: ignored without side effects.
                return Ok(MachineOutcome::empty());
            }
            let activation_id = question.activation_id.clone();
            if let Some(question) = rt.questions.get_mut(&message_id) {
                question.status = QuestionStatus::Answered;
                question.answer = Some(text.clone());
            }
            recompute_activation_status(rt, &activation_id, now);
            let delivery = push_command(
                rt,
                now,
                &activation_id,
                SupervisorCommand::Answer { message_id, text },
            );
            MachineOutcome {
                event: None,
                deliveries: vec![delivery],
                actions: Vec::new(),
            }
        };
        self.persist(session)?;
        Ok(outcome)
    }

    fn handle_auth_decision(
        &mut self,
        session: &BrowserSessionId,
        request_id: RequestId,
        decision: AuthDecisionKind,
        note: Option<String>,
    ) -> Result<MachineOutcome, SessionError> {
        let now = self.clock.now_ms();
        let expires_at = now.saturating_add(self.wait_timeout_ms);
        let info = {
            let rt = self.runtime_mut(session)?;
            let Some(request) = rt.auth.get(&request_id) else {
                return Err(SessionError::UnknownRequest(request_id));
            };
            if !request.status.is_active() {
                return Err(SessionError::RequestNotPending(request_id));
            }
            if decision == AuthDecisionKind::UseVault && !request.status.is_injectable() {
                return Err(SessionError::RequestNotPending(request_id));
            }
            (
                request.origin.clone(),
                request.display_site.clone(),
                request.reason,
                request.fields.clone(),
                request.activation_id.clone(),
            )
        };
        let (origin, display_site, reason, fields, activation_id) = info;
        match decision {
            AuthDecisionKind::UseVault => {
                let pre_delivery = {
                    let rt = self.runtime_mut(session)?;
                    if let Some(request) = rt.auth.get_mut(&request_id) {
                        request.decision = Some(decision);
                        request.status = AuthRequestStatus::AwaitingInjection;
                        request.updated_at = now;
                        request.expires_at = expires_at;
                    }
                    recompute_activation_status(rt, &activation_id, now);
                    push_command(
                        rt,
                        now,
                        &activation_id,
                        SupervisorCommand::AuthDecision {
                            request_id: request_id.clone(),
                            decision,
                            note,
                        },
                    )
                };
                let mut outcome = self.inject_pending_credential(session, &request_id)?;
                outcome.deliveries.insert(0, pre_delivery);
                Ok(outcome)
            }
            AuthDecisionKind::AskUser => {
                let outcome = {
                    let rt = self.runtime_mut(session)?;
                    if let Some(request) = rt.auth.get_mut(&request_id) {
                        request.decision = Some(decision);
                        request.status = AuthRequestStatus::AwaitingUser;
                        request.updated_at = now;
                        request.expires_at = expires_at;
                    }
                    recompute_activation_status(rt, &activation_id, now);
                    let delivery = push_command(
                        rt,
                        now,
                        &activation_id,
                        SupervisorCommand::AuthDecision {
                            request_id: request_id.clone(),
                            decision,
                            note,
                        },
                    );
                    MachineOutcome {
                        event: None,
                        deliveries: vec![delivery],
                        actions: vec![SupervisorAction::WaitingForUser {
                            request_id: request_id.clone(),
                            reason,
                        }],
                    }
                };
                self.persist(session)?;
                Ok(outcome)
            }
            AuthDecisionKind::TakeOver => {
                let outcome = {
                    let rt = self.runtime_mut(session)?;
                    if let Some(request) = rt.auth.get_mut(&request_id) {
                        request.decision = Some(decision);
                        request.status = AuthRequestStatus::AwaitingUserTakeOver;
                        request.updated_at = now;
                        request.expires_at = expires_at;
                    }
                    recompute_activation_status(rt, &activation_id, now);
                    let delivery = push_command(
                        rt,
                        now,
                        &activation_id,
                        SupervisorCommand::AuthDecision {
                            request_id: request_id.clone(),
                            decision,
                            note,
                        },
                    );
                    MachineOutcome {
                        event: None,
                        deliveries: vec![delivery],
                        actions: vec![SupervisorAction::RequestUserTakeOver {
                            request_id: request_id.clone(),
                            origin: origin.clone(),
                            display_site: display_site.clone(),
                            reason,
                            fields: if fields.is_empty() {
                                None
                            } else {
                                Some(fields.clone())
                            },
                        }],
                    }
                };
                self.persist(session)?;
                Ok(outcome)
            }
            AuthDecisionKind::Cancel => {
                let outcome = {
                    let rt = self.runtime_mut(session)?;
                    if let Some(request) = rt.auth.get_mut(&request_id) {
                        request.decision = Some(decision);
                        request.status = AuthRequestStatus::Cancelled;
                        request.updated_at = now;
                    }
                    let activation_snapshot = rt.activations.get(&activation_id).cloned();
                    let host_event = push_event(
                        rt,
                        now,
                        AgentId::host(),
                        activation_snapshot.as_ref(),
                        false,
                        OperatorEvent::Blocked {
                            reason: "auth cancelled by supervisor".into(),
                        },
                    );
                    let _ = host_event;
                    finish_activation(
                        rt,
                        &activation_id,
                        ActivationStatus::Stopped,
                        now,
                        WaitDisposition::Cancelled,
                    );
                    let decision_delivery = push_command(
                        rt,
                        now,
                        &activation_id,
                        SupervisorCommand::AuthDecision {
                            request_id: request_id.clone(),
                            decision,
                            note,
                        },
                    );
                    let stop_delivery = push_command(
                        rt,
                        now,
                        &activation_id,
                        SupervisorCommand::Stop {
                            reason: Some("auth cancelled".into()),
                        },
                    );
                    MachineOutcome {
                        event: None,
                        deliveries: vec![decision_delivery, stop_delivery],
                        actions: vec![SupervisorAction::ActivationEnded {
                            activation_id: activation_id.clone(),
                            status: ActivationStatus::Stopped,
                            reason: "auth cancelled".into(),
                        }],
                    }
                };
                self.persist(session)?;
                Ok(outcome)
            }
        }
    }

    /// Host callback: injects the saved/user-supplied credential for a pending
    /// auth request through the broker. Idempotent per request status: once a
    /// request is `Filled`/`Rejected` this returns
    /// [`SessionError::RequestNotPending`] (no duplicate injection).
    pub fn perform_credential_injection(
        &mut self,
        session: &BrowserSessionId,
        request_id: &RequestId,
    ) -> Result<MachineOutcome, SessionError> {
        validate_id(session.as_str(), "session")?;
        validate_id(request_id.as_str(), "requestId")?;
        self.inject_pending_credential(session, request_id)
    }

    fn inject_pending_credential(
        &mut self,
        session: &BrowserSessionId,
        request_id: &RequestId,
    ) -> Result<MachineOutcome, SessionError> {
        let now = self.clock.now_ms();
        let expires_at = now.saturating_add(self.wait_timeout_ms);
        let (origin, display_site, fields, activation_id) = {
            let rt = self.runtime_mut(session)?;
            let Some(request) = rt.auth.get(request_id) else {
                return Err(SessionError::UnknownRequest(request_id.clone()));
            };
            if !request.status.is_injectable() {
                return Err(SessionError::RequestNotPending(request_id.clone()));
            }
            (
                request.origin.clone(),
                request.display_site.clone(),
                request.fields.clone(),
                request.activation_id.clone(),
            )
        };
        let credential_state = self.policy.credential_state(&origin);
        if credential_state == CredentialState::Missing {
            return self.apply_fill_outcome(
                session,
                request_id,
                &activation_id,
                &origin,
                &display_site,
                &fields,
                FillOutcome::Unavailable {
                    state: CredentialState::Missing,
                },
                now,
                expires_at,
            );
        }
        let request = CredentialFillRequest {
            request_id: request_id.clone(),
            origin: origin.clone(),
            fields: fields.clone(),
        };
        let mut fill_outcome = match self.broker.inject_credential_fill(session, request) {
            Ok(outcome) => outcome,
            Err(error) => {
                // Fail closed: keep the page/session, block the activation and
                // surface the failure instead of retrying blindly.
                let reason = bound_text(
                    &format!("credential injection failed: {error}"),
                    MAX_REASON_LEN,
                );
                let outcome = {
                    let rt = self.runtime_mut(session)?;
                    if let Some(request) = rt.auth.get_mut(request_id) {
                        request.status = AuthRequestStatus::Unavailable;
                        request.updated_at = now;
                    }
                    let activation_snapshot = rt.activations.get(&activation_id).cloned();
                    let _ = push_event(
                        rt,
                        now,
                        AgentId::host(),
                        activation_snapshot.as_ref(),
                        false,
                        OperatorEvent::Blocked {
                            reason: reason.clone(),
                        },
                    );
                    let notice = push_host_notice(
                        rt,
                        now,
                        &activation_id,
                        HostCredentialNotice::CredentialUnavailable {
                            request_id: request_id.clone(),
                            origin: origin.clone(),
                            state: credential_state,
                        },
                    );
                    finish_activation(
                        rt,
                        &activation_id,
                        ActivationStatus::Blocked,
                        now,
                        WaitDisposition::Cancelled,
                    );
                    MachineOutcome {
                        event: None,
                        deliveries: vec![notice],
                        actions: vec![SupervisorAction::ActivationEnded {
                            activation_id: activation_id.clone(),
                            status: ActivationStatus::Blocked,
                            reason,
                        }],
                    }
                };
                self.persist(session)?;
                return Ok(outcome);
            }
        };
        fill_outcome.sanitize();
        self.apply_fill_outcome(
            session,
            request_id,
            &activation_id,
            &origin,
            &display_site,
            &fields,
            fill_outcome,
            now,
            expires_at,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_fill_outcome(
        &mut self,
        session: &BrowserSessionId,
        request_id: &RequestId,
        activation_id: &ActivationId,
        origin: &str,
        display_site: &str,
        fields: &[CredentialFieldMeta],
        fill_outcome: FillOutcome,
        now: u64,
        expires_at: u64,
    ) -> Result<MachineOutcome, SessionError> {
        if matches!(fill_outcome, FillOutcome::Rejected) {
            self.policy.mark_rejected(origin);
        }
        let outcome = {
            let rt = self.runtime_mut(session)?;
            let mut outcome = MachineOutcome::empty();
            let delivery = match fill_outcome {
                FillOutcome::Filled {
                    fields: filled_fields,
                } => {
                    if let Some(request) = rt.auth.get_mut(request_id) {
                        request.status = AuthRequestStatus::Filled;
                        request.updated_at = now;
                    }
                    recompute_activation_status(rt, activation_id, now);
                    push_host_notice(
                        rt,
                        now,
                        activation_id,
                        HostCredentialNotice::CredentialFilled {
                            request_id: request_id.clone(),
                            origin: origin.to_string(),
                            fields_filled: filled_fields,
                        },
                    )
                }
                FillOutcome::VerificationRequired {
                    fields: verify_fields,
                } => {
                    if let Some(request) = rt.auth.get_mut(request_id) {
                        request.status = AuthRequestStatus::AwaitingUserTakeOver;
                        request.updated_at = now;
                        request.expires_at = expires_at;
                    }
                    recompute_activation_status(rt, activation_id, now);
                    outcome.actions.push(SupervisorAction::RequestUserTakeOver {
                        request_id: request_id.clone(),
                        origin: origin.to_string(),
                        display_site: display_site.to_string(),
                        reason: AuthRequiredReason::VerificationRequired,
                        fields: verify_fields.clone(),
                    });
                    push_host_notice(
                        rt,
                        now,
                        activation_id,
                        HostCredentialNotice::VerificationRequired {
                            request_id: request_id.clone(),
                            origin: origin.to_string(),
                            fields: verify_fields,
                        },
                    )
                }
                FillOutcome::Rejected => {
                    if let Some(request) = rt.auth.get_mut(request_id) {
                        request.status = AuthRequestStatus::Rejected;
                        request.updated_at = now;
                    }
                    recompute_activation_status(rt, activation_id, now);
                    outcome
                        .actions
                        .push(SupervisorAction::RequestCredentialUpdate {
                            request_id: request_id.clone(),
                            origin: origin.to_string(),
                            display_site: display_site.to_string(),
                            reason: AuthRequiredReason::CredentialsRejected,
                            fields: fields.to_vec(),
                        });
                    push_host_notice(
                        rt,
                        now,
                        activation_id,
                        HostCredentialNotice::CredentialRejected {
                            request_id: request_id.clone(),
                            origin: origin.to_string(),
                        },
                    )
                }
                FillOutcome::Unavailable { state } => {
                    if let Some(request) = rt.auth.get_mut(request_id) {
                        request.status = AuthRequestStatus::Unavailable;
                        request.updated_at = now;
                        request.expires_at = expires_at;
                    }
                    recompute_activation_status(rt, activation_id, now);
                    if state == CredentialState::Missing {
                        if let Some(request) = rt.auth.get_mut(request_id) {
                            request.status = AuthRequestStatus::AwaitingUser;
                        }
                        if let Some(activation) = rt.activations.get_mut(activation_id) {
                            activation.status = ActivationStatus::WaitingUser;
                            activation.updated_at = now;
                        }
                    }
                    outcome.actions.push(match state {
                        CredentialState::Missing => SupervisorAction::AskUserForCredentials {
                            request_id: request_id.clone(),
                            origin: origin.to_string(),
                            display_site: display_site.to_string(),
                            fields: fields.to_vec(),
                            message: None,
                        },
                        CredentialState::Rejected => SupervisorAction::RequestCredentialUpdate {
                            request_id: request_id.clone(),
                            origin: origin.to_string(),
                            display_site: display_site.to_string(),
                            reason: AuthRequiredReason::CredentialsRejected,
                            fields: fields.to_vec(),
                        },
                        CredentialState::Available | CredentialState::UserSupplied => {
                            SupervisorAction::SupervisorDecisionRequired {
                                request_id: request_id.clone(),
                                origin: origin.to_string(),
                                reason: AuthRequiredReason::CredentialsMissing,
                            }
                        }
                    });
                    push_host_notice(
                        rt,
                        now,
                        activation_id,
                        HostCredentialNotice::CredentialUnavailable {
                            request_id: request_id.clone(),
                            origin: origin.to_string(),
                            state,
                        },
                    )
                }
            };
            outcome.deliveries.push(delivery);
            outcome
        };
        self.persist(session)?;
        Ok(outcome)
    }

    /// Host callback: the trusted UI stored user-supplied credentials for this
    /// pending auth request. Verifies the host policy now reports
    /// `UserSupplied`/`Available`, then injects through the broker.
    pub fn user_supplied_credentials(
        &mut self,
        session: &BrowserSessionId,
        request_id: &RequestId,
    ) -> Result<MachineOutcome, SessionError> {
        validate_id(session.as_str(), "session")?;
        validate_id(request_id.as_str(), "requestId")?;
        let origin = {
            let rt = self.runtime_mut(session)?;
            let Some(request) = rt.auth.get(request_id) else {
                return Err(SessionError::UnknownRequest(request_id.clone()));
            };
            if !matches!(
                request.status,
                AuthRequestStatus::AwaitingUser
                    | AuthRequestStatus::AwaitingDecision
                    | AuthRequestStatus::Rejected
                    | AuthRequestStatus::Unavailable
            ) {
                return Err(SessionError::RequestNotPending(request_id.clone()));
            }
            request.origin.clone()
        };
        let state = self.policy.credential_state(&origin);
        if !matches!(
            state,
            CredentialState::Available | CredentialState::UserSupplied
        ) {
            return Err(SessionError::CredentialsMissing(redact_and_bound(
                &origin,
                MAX_SITE_LEN,
            )));
        }
        self.inject_pending_credential(session, request_id)
    }

    /// Host callback: the user confirmed/submitted verification (captcha/MFA)
    /// on the same persistent page. Resumes the same activation/tab by
    /// delivering `Continue` to the operator.
    pub fn user_completed_verification(
        &mut self,
        session: &BrowserSessionId,
        request_id: &RequestId,
    ) -> Result<MachineOutcome, SessionError> {
        validate_id(session.as_str(), "session")?;
        validate_id(request_id.as_str(), "requestId")?;
        let now = self.clock.now_ms();
        let outcome = {
            let rt = self.runtime_mut(session)?;
            let Some(request) = rt.auth.get(request_id) else {
                return Err(SessionError::UnknownRequest(request_id.clone()));
            };
            if request.status != AuthRequestStatus::AwaitingUserTakeOver {
                return Err(SessionError::RequestNotPending(request_id.clone()));
            }
            let activation_id = request.activation_id.clone();
            if let Some(request) = rt.auth.get_mut(request_id) {
                request.status = AuthRequestStatus::UserCompleted;
                request.updated_at = now;
            }
            recompute_activation_status(rt, &activation_id, now);
            let delivery = push_command(
                rt,
                now,
                &activation_id,
                SupervisorCommand::Continue {
                    instruction: Some(
                        "user completed verification on the current page; continue".into(),
                    ),
                },
            );
            MachineOutcome {
                event: None,
                deliveries: vec![delivery],
                actions: Vec::new(),
            }
        };
        self.persist(session)?;
        Ok(outcome)
    }

    /// Resolves a pending approval ticket. Returns
    /// [`SupervisorAction::ApprovalDecided`] and routes approved/denied
    /// instructions to the operator for operator-requested approvals.
    pub fn resolve_approval(
        &mut self,
        session: &BrowserSessionId,
        approval_id: &ApprovalId,
        approved: bool,
    ) -> Result<MachineOutcome, SessionError> {
        validate_id(session.as_str(), "session")?;
        validate_id(approval_id.as_str(), "approvalId")?;
        let now = self.clock.now_ms();
        let outcome = {
            let rt = self.runtime_mut(session)?;
            let Some(approval) = rt.approvals.get_mut(approval_id) else {
                return Err(SessionError::UnknownApproval(approval_id.clone()));
            };
            if approval.status != ApprovalStatus::Pending {
                return Err(SessionError::ApprovalNotPending(approval_id.clone()));
            }
            approval.status = if approved {
                ApprovalStatus::Approved
            } else {
                ApprovalStatus::Denied
            };
            let action_id = approval.action_id.clone();
            let activation_id = approval.activation_id.clone();
            let from_operator_event = approval.from_operator_event;
            let mut outcome = MachineOutcome {
                event: None,
                deliveries: Vec::new(),
                actions: vec![SupervisorAction::ApprovalDecided {
                    approval_id: Some(approval_id.clone()),
                    action_id: action_id.clone(),
                    approved,
                    reason: Some(if approved {
                        "approved by user/supervisor".to_string()
                    } else {
                        "denied by user/supervisor".to_string()
                    }),
                    auto: false,
                }],
            };
            if let Some(activation_id) = activation_id
                && from_operator_event
            {
                let verb = if approved { "granted" } else { "denied" };
                recompute_activation_status(rt, &activation_id, now);
                let delivery = push_command(
                    rt,
                    now,
                    &activation_id,
                    SupervisorCommand::Continue {
                        instruction: Some(format!(
                            "approval {approval_id} {verb} for action {action_id}"
                        )),
                    },
                );
                outcome.deliveries.push(delivery);
            }
            outcome
        };
        self.persist(session)?;
        Ok(outcome)
    }

    /// Supervisor direct browser action. Read-only / plain writes allowed by
    /// the gate execute immediately; any gated action returns
    /// [`SessionError::ApprovalRequired`] after creating a pending ticket.
    /// `SensitiveWrite` always requires explicit approval even if the gate
    /// returns `Allow`; ordinary write interactions on the owned isolated page
    /// follow the host session grant/audit while `untrusted_context` is retained
    /// on the gate request/audit record.
    pub fn act(
        &mut self,
        session: &BrowserSessionId,
        act: BrowserAct,
    ) -> Result<BrowserObservation, SessionError> {
        validate_id(session.as_str(), "session")?;
        act.validate_public().map_err(map_act_error)?;
        if let Some(ref_id) = match &act {
            BrowserAct::Fill { r#ref, .. } => Some(r#ref.as_str()),
            BrowserAct::FillTarget {
                target: crate::broker::ActTarget::Ref { r#ref },
                ..
            } => Some(r#ref.as_str()),
            _ => None,
        } {
            let rt = self.runtime_any(session)?;
            if rt
                .record
                .last_observation
                .as_ref()
                .is_some_and(|observation| observation.ref_is_credential_input(ref_id))
            {
                return Err(SessionError::InvalidPayload(
                    "credential fields must be filled by the host credential broker".into(),
                ));
            }
        }
        let now = self.clock.now_ms();
        let expires_at = now.saturating_add(self.wait_timeout_ms);
        let (activation_id, task_id, untrusted, scope_key) = {
            let rt = self.runtime_mut(session)?;
            let active = rt.active_summary_clone();
            let untrusted = active
                .as_ref()
                .map(|summary| summary.untrusted_context)
                .unwrap_or_else(|| {
                    rt.record
                        .last_observation
                        .as_ref()
                        .is_some_and(|obs| obs.untrusted)
                });
            let mut scope = rt.record.last_url.clone();
            if scope.is_empty() {
                scope = "browser".to_string();
            }
            (
                active.as_ref().map(|summary| summary.id.clone()),
                active.as_ref().map(|summary| summary.task_id.clone()),
                untrusted,
                redact_and_bound(&scope, MAX_SCOPE_LEN),
            )
        };
        let action_id = {
            let rt = self.runtime_mut(session)?;
            ActionId::new(rt.alloc_id("act"))
        };
        let descriptor = ActionDescriptor {
            action_id: action_id.clone(),
            summary: redact_and_bound(&format!("browser act {}", act.kind_name()), MAX_SUMMARY_LEN),
            declared_risk: act.declared_risk(),
            scope_key,
            args_summary: redact_and_bound(&act.args_summary(), MAX_SUMMARY_LEN),
            untrusted_context: untrusted,
            agent: AgentId::anvi(),
        };
        let classified = self.gate.classify(&descriptor);
        let effective_risk = descriptor.declared_risk.max(classified);
        let decision = self.gate.check(&GateRequest {
            session_id: session.clone(),
            activation_id: activation_id.clone(),
            task_id,
            action: descriptor.clone(),
            effective_risk,
        });
        // Untrusted page content does not escalate basic browser interaction
        // writes on the owned isolated page into per-click approvals; declared
        // SensitiveWrite always requires an explicit one-shot approval.
        let requires_explicit = effective_risk == RiskClass::SensitiveWrite;
        match decision {
            GateDecision::Deny { reason } => {
                return Err(SessionError::PolicyDenied(redact_and_bound(
                    &reason,
                    MAX_REASON_LEN,
                )));
            }
            GateDecision::Allow if !requires_explicit => {}
            _ => {
                let approval_id = {
                    let rt = self.runtime_mut(session)?;
                    let pending_count = rt
                        .approvals
                        .values()
                        .filter(|approval| approval.status == ApprovalStatus::Pending)
                        .count();
                    if pending_count >= MAX_PENDING_APPROVALS {
                        return Err(SessionError::TooManyPendingApprovals);
                    }
                    rt.prune_approvals();
                    let approval_id = ApprovalId::new(rt.alloc_id("approval"));
                    rt.approvals.insert(
                        approval_id.clone(),
                        PendingApproval {
                            id: approval_id.clone(),
                            action_id: action_id.clone(),
                            summary: descriptor.summary.clone(),
                            risk: effective_risk,
                            scope_key: descriptor.scope_key.clone(),
                            args_summary: descriptor.args_summary.clone(),
                            untrusted_context: untrusted,
                            activation_id: activation_id.clone(),
                            status: ApprovalStatus::Pending,
                            from_operator_event: false,
                            act_signature: Some(act_signature(&act)),
                            expires_at,
                        },
                    );
                    rt.approval_order.push(approval_id.clone());
                    if let Some(activation_id) = &activation_id
                        && let Some(activation) = rt.activations.get_mut(activation_id)
                    {
                        activation.status = ActivationStatus::WaitingApproval;
                        activation.updated_at = now;
                    }
                    approval_id
                };
                self.persist(session)?;
                return Err(SessionError::ApprovalRequired(approval_id));
            }
        }
        let mut observation = self
            .broker
            .act(session, act)
            .map_err(SessionError::Broker)?;
        observation.sanitize();
        self.store_observation(session, &observation, now)?;
        Ok(observation)
    }

    /// Executes a previously approved host `act`. The approval is one-shot and
    /// bound to the same action signature.
    pub fn act_approved(
        &mut self,
        session: &BrowserSessionId,
        approval_id: &ApprovalId,
        act: BrowserAct,
    ) -> Result<BrowserObservation, SessionError> {
        validate_id(session.as_str(), "session")?;
        validate_id(approval_id.as_str(), "approvalId")?;
        act.validate_public().map_err(map_act_error)?;
        let now = self.clock.now_ms();
        let signature = act_signature(&act);
        {
            let rt = self.runtime_mut(session)?;
            let Some(approval) = rt.approvals.get(approval_id) else {
                return Err(SessionError::UnknownApproval(approval_id.clone()));
            };
            if approval.status != ApprovalStatus::Approved {
                return Err(SessionError::ApprovalNotPending(approval_id.clone()));
            }
            if approval.act_signature.as_deref() != Some(signature.as_str()) {
                return Err(SessionError::PolicyDenied(
                    "approved action does not match the requested act".into(),
                ));
            }
            let activation_id = approval.activation_id.clone();
            if let Some(approval) = rt.approvals.get_mut(approval_id) {
                approval.status = ApprovalStatus::Consumed;
            }
            if let Some(activation_id) = activation_id {
                recompute_activation_status(rt, &activation_id, now);
            }
        }
        let mut observation = self
            .broker
            .act(session, act)
            .map_err(SessionError::Broker)?;
        observation.sanitize();
        self.store_observation(session, &observation, now)?;
        Ok(observation)
    }

    fn expire_waits(
        &mut self,
        session: &BrowserSessionId,
        only_expired: bool,
    ) -> Result<MachineOutcome, SessionError> {
        let now = self.clock.now_ms();
        let outcome = {
            let rt = self.runtime_mut(session)?;
            let Some(activation_id) = rt.active.clone() else {
                return Ok(MachineOutcome::empty());
            };
            let mut timed_out = Vec::new();
            for question in rt.questions.values_mut() {
                if question.activation_id == activation_id
                    && question.status == QuestionStatus::Open
                    && (!only_expired || question.expires_at <= now)
                {
                    question.status = QuestionStatus::TimedOut;
                    timed_out.push(WaitKind::Question {
                        message_id: question.message_id.clone(),
                    });
                }
            }
            for request in rt.auth.values_mut() {
                if request.activation_id == activation_id
                    && request.status.is_active()
                    && (!only_expired || request.expires_at <= now)
                {
                    request.status = AuthRequestStatus::TimedOut;
                    request.updated_at = now;
                    timed_out.push(WaitKind::Auth {
                        request_id: request.request_id.clone(),
                    });
                }
            }
            for approval in rt.approvals.values_mut() {
                if approval.activation_id.as_ref() == Some(&activation_id)
                    && approval.status == ApprovalStatus::Pending
                    && (!only_expired || approval.expires_at <= now)
                {
                    approval.status = ApprovalStatus::TimedOut;
                    timed_out.push(WaitKind::Approval {
                        approval_id: approval.id.clone(),
                    });
                }
            }
            if timed_out.is_empty() {
                return Ok(MachineOutcome::empty());
            }
            let activation_snapshot = rt.activations.get(&activation_id).cloned();
            let reason = "waiting timed out".to_string();
            let _ = push_event(
                rt,
                now,
                AgentId::host(),
                activation_snapshot.as_ref(),
                false,
                OperatorEvent::Blocked {
                    reason: reason.clone(),
                },
            );
            finish_activation(
                rt,
                &activation_id,
                ActivationStatus::Blocked,
                now,
                WaitDisposition::TimedOut,
            );
            let stop = push_command(
                rt,
                now,
                &activation_id,
                SupervisorCommand::Stop {
                    reason: Some(reason.clone()),
                },
            );
            let mut actions: Vec<SupervisorAction> = timed_out
                .into_iter()
                .map(|wait| SupervisorAction::WaitTimedOut { wait })
                .collect();
            actions.push(SupervisorAction::ActivationEnded {
                activation_id: activation_id.clone(),
                status: ActivationStatus::Blocked,
                reason: reason.clone(),
            });
            MachineOutcome {
                event: None,
                deliveries: vec![stop],
                actions,
            }
        };
        self.persist(session)?;
        Ok(outcome)
    }

    /// Explicitly expires the current pending wait(s), fail-closed, keeping
    /// the session/tab/page open.
    pub fn timeout_waiting(
        &mut self,
        session: &BrowserSessionId,
    ) -> Result<MachineOutcome, SessionError> {
        validate_id(session.as_str(), "session")?;
        self.expire_waits(session, false)
    }

    /// Advances time-based deadlines. Expires waits whose deadline passed.
    pub fn tick(&mut self, session: &BrowserSessionId) -> Result<MachineOutcome, SessionError> {
        validate_id(session.as_str(), "session")?;
        self.expire_waits(session, true)
    }

    fn finish_current(
        &mut self,
        session: &BrowserSessionId,
        status: ActivationStatus,
        reason: String,
        delivery_stop: bool,
    ) -> Result<MachineOutcome, SessionError> {
        let now = self.clock.now_ms();
        let outcome = {
            let rt = self.runtime_mut(session)?;
            let Some(activation_id) = rt.active.clone() else {
                return Ok(MachineOutcome::empty());
            };
            let activation_snapshot = rt.activations.get(&activation_id).cloned();
            let _ = push_event(
                rt,
                now,
                AgentId::host(),
                activation_snapshot.as_ref(),
                false,
                OperatorEvent::Blocked {
                    reason: reason.clone(),
                },
            );
            finish_activation(rt, &activation_id, status, now, WaitDisposition::Cancelled);
            let mut deliveries = Vec::new();
            if delivery_stop {
                deliveries.push(push_command(
                    rt,
                    now,
                    &activation_id,
                    SupervisorCommand::Stop {
                        reason: Some(reason.clone()),
                    },
                ));
            }
            MachineOutcome {
                event: None,
                deliveries,
                actions: vec![SupervisorAction::ActivationEnded {
                    activation_id,
                    status,
                    reason,
                }],
            }
        };
        self.persist(session)?;
        Ok(outcome)
    }

    /// Stops the active activation, delivers `Stop`, emits a host `Blocked`
    /// event and keeps the session/tab/page open.
    pub fn stop_activation(
        &mut self,
        session: &BrowserSessionId,
        reason: Option<&str>,
    ) -> Result<MachineOutcome, SessionError> {
        validate_id(session.as_str(), "session")?;
        let reason = reason
            .map(|text| redact_and_bound(text, MAX_REASON_LEN))
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| "stopped by supervisor".to_string());
        self.finish_current(session, ActivationStatus::Stopped, reason, true)
    }

    fn handle_stop_command(
        &mut self,
        session: &BrowserSessionId,
        reason: Option<String>,
    ) -> Result<MachineOutcome, SessionError> {
        let reason = reason
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| "stopped by supervisor".to_string());
        self.finish_current(session, ActivationStatus::Stopped, reason, true)
    }

    /// Operator disconnected: fail closed, keep the page/session for a later
    /// reconnection/activation.
    pub fn disconnect_operator(
        &mut self,
        session: &BrowserSessionId,
    ) -> Result<MachineOutcome, SessionError> {
        validate_id(session.as_str(), "session")?;
        self.finish_current(
            session,
            ActivationStatus::Blocked,
            "operator disconnected".to_string(),
            false,
        )
    }

    /// Host notification that the bound isolated tab disappeared (user closed
    /// it or WebView crashed). Clears the binding while keeping the session
    /// record/last URL; the next activation is allowed to create a new binding.
    pub fn on_tab_closed(
        &mut self,
        session: &BrowserSessionId,
    ) -> Result<MachineOutcome, SessionError> {
        validate_id(session.as_str(), "session")?;
        let now = self.clock.now_ms();
        let had_active = {
            let rt = self.runtime_mut(session)?;
            rt.record.tab = None;
            rt.record.updated_at = now;
            rt.active.is_some()
        };
        if had_active {
            self.finish_current(
                session,
                ActivationStatus::Blocked,
                "browser tab closed".to_string(),
                true,
            )
        } else {
            self.persist(session)?;
            Ok(MachineOutcome::empty())
        }
    }

    /// Explicitly closes the session and its owned tab. This is the only path
    /// that ends the persistent page; operator terminal events never call it.
    pub fn close_session(&mut self, session: &BrowserSessionId) -> Result<(), SessionError> {
        validate_id(session.as_str(), "session")?;
        let now = self.clock.now_ms();
        let already_closed = {
            let rt = self.runtime_any(session)?;
            if rt.record.state == crate::broker::SessionState::Closed {
                true
            } else {
                if let Some(activation_id) = rt.active.clone() {
                    let activation_snapshot = rt.activations.get(&activation_id).cloned();
                    let _ = push_event(
                        rt,
                        now,
                        AgentId::host(),
                        activation_snapshot.as_ref(),
                        false,
                        OperatorEvent::Blocked {
                            reason: "session closed".into(),
                        },
                    );
                    finish_activation(
                        rt,
                        &activation_id,
                        ActivationStatus::Stopped,
                        now,
                        WaitDisposition::Cancelled,
                    );
                }
                rt.record.state = crate::broker::SessionState::Closed;
                rt.record.tab = None;
                rt.record.updated_at = now;
                false
            }
        };
        if already_closed {
            return Ok(());
        }
        self.persist(session)?;
        match self.broker.close(session) {
            Ok(()) | Err(BrokerError::TabClosed) | Err(BrokerError::NotFound) => Ok(()),
            Err(error) => Err(SessionError::Broker(error)),
        }
    }

    /// Returns operator events with `seq > cursor` (bounded page size).
    pub fn events_since(
        &mut self,
        session: &BrowserSessionId,
        cursor: u64,
        limit: usize,
    ) -> Result<EventBatch, SessionError> {
        let rt = self.runtime_any(session)?;
        let limit = limit.min(MAX_EVENT_PAGE);
        let events: Vec<OperatorEventEnvelope> = rt
            .events
            .iter()
            .filter(|event| event.seq > cursor)
            .take(limit)
            .cloned()
            .collect();
        let next_cursor = events.last().map(|event| event.seq).unwrap_or(cursor);
        Ok(EventBatch {
            events,
            next_cursor,
        })
    }

    /// Returns supervisor/host deliveries with `seq > cursor` (bounded).
    pub fn deliveries_for(
        &mut self,
        session: &BrowserSessionId,
        cursor: u64,
        limit: usize,
    ) -> Result<DeliveryBatch, SessionError> {
        let rt = self.runtime_any(session)?;
        let limit = limit.min(MAX_DELIVERY_PAGE);
        let deliveries: Vec<OperatorDelivery> = rt
            .deliveries
            .iter()
            .filter(|delivery| delivery.seq > cursor)
            .take(limit)
            .cloned()
            .collect();
        let next_cursor = deliveries
            .last()
            .map(|delivery| delivery.seq)
            .unwrap_or(cursor);
        Ok(DeliveryBatch {
            deliveries,
            next_cursor,
        })
    }

    /// Optional broker status query with sanitized output.
    pub fn broker_status(
        &mut self,
        session: &BrowserSessionId,
    ) -> Result<Option<BrokerStatus>, SessionError> {
        self.runtime_mut(session)?;
        let status = self.broker.status(session).map_err(SessionError::Broker)?;
        Ok(status.map(|mut status| {
            if let Some(tab) = &mut status.tab {
                tab.sanitize();
            }
            status.url = redact_and_bound(&status.url, MAX_URL_LEN);
            status.title = redact_and_bound(&status.title, MAX_TITLE_LEN);
            status
        }))
    }
}
