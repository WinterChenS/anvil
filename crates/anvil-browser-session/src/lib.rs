//! Collaborative browser session protocol and state machine for Anvi.
//!
//! This crate is the pure, host-independent core of ARCH-02 (see
//! `docs/superpowers/specs/2026-12-28-anvi-collaborative-agent-architecture.md`
//! and `docs/superpowers/plans/2026-12-28-anvi-collaborative-agent-plan.md`).
//!
//! Modules:
//!
//! * [`protocol`] — serde `camelCase` wire types for operator events,
//!   supervisor commands, host credential notices, bounded/redacted text and
//!   envelopes.
//! * [`broker`] — host-side [`broker::BrowserBroker`] /
//!   [`broker::BrowserSessionStore`] contracts, persistent session records,
//!   public browser actions and credential-fill metadata (never values).
//! * [`machine`] — [`machine::BrowserSessionMachine`] lifecycle,
//!   bidirectional queues/cursors, auth collaboration state machine, approval
//!   gate hook and bounded wait/timeout handling.
//!
//! ARCH-03 implements [`broker::BrowserBroker`],
//! [`broker::BrowserSessionStore`], [`machine::CredentialPolicy`] and
//! [`machine::ActionGate`] against the Tauri/WebView/credential stack. No
//! GUI, real site, credential or Tauri dependency lives in this crate.

#![warn(missing_docs)]

pub mod broker;
pub mod machine;
pub mod protocol;

pub use broker::{
    ActTarget, BrokerError, BrokerStatus, BrowserAct, BrowserBroker, BrowserObservation,
    BrowserObservationRef, BrowserSessionRecord, BrowserSessionStore, BrowserTabBinding,
    CredentialFillRequest, DirectAutoLoginOutcome, DirectLoginPage, FillOutcome, FillValue,
    InMemoryBrowserSessionStore, OpenOutcome, PageContent, ScrollDirection, SessionState,
    StoreError,
};
pub use machine::{
    ActionDescriptor, ActionGate, ActivationStarted, ActivationStatus, ActivationSummary,
    AuthRecommendation, BrowserSessionMachine, CredentialPolicy, DEFAULT_WAIT_TIMEOUT_MS,
    DeliveryBatch, EventBatch, GateDecision, GateRequest, MAX_ACTIVATION_HISTORY,
    MAX_APPROVAL_HISTORY, MAX_AUTH_HISTORY, MAX_DELIVERIES, MAX_DELIVERY_PAGE, MAX_EVENT_PAGE,
    MAX_EVENTS, MAX_PENDING_APPROVALS, MAX_PENDING_AUTH, MAX_PENDING_QUESTIONS,
    MAX_QUESTION_HISTORY, MachineOutcome, ManualClock, OperatorDelivery, OperatorInbound,
    SessionClock, SessionError, StartActivation, SupervisorAction, WaitKind, decide_auth_required,
};
pub use protocol::{
    ActionId, ActivationId, AgentId, ApprovalId, AuthDecisionKind, AuthRequiredReason,
    BrowserSessionId, CredentialFieldMeta, CredentialState, HostCredentialNotice,
    HostCredentialNoticeEnvelope, MAX_CHOICE_LEN, MAX_CHOICES, MAX_DETAIL_LEN, MAX_FIELD_TEXT_LEN,
    MAX_FIELDS, MAX_ID_LEN, MAX_INSTRUCTION_LEN, MAX_QUESTION_LEN, MAX_REASON_LEN, MAX_SCOPE_LEN,
    MAX_SITE_LEN, MAX_SUMMARY_LEN, MAX_TEXT_LEN, MAX_TITLE_LEN, MAX_URL_LEN, MessageId,
    OperatorEvent, OperatorEventEnvelope, PageAuthState, RequestId, RiskClass, SECRET_MASK,
    SessionEnvelope, SupervisorCommand, SupervisorCommandEnvelope, TaskId, bound_text,
    contains_secret_marker, is_valid_id, redact_and_bound, redact_secrets,
    sanitize_credential_field_meta, sanitize_host_credential_notice, sanitize_operator_event,
    sanitize_supervisor_command,
};
