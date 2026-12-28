//! Core contracts for the collaborative, persistent Anvi agent runtime.
//!
//! This crate is the host-independent contract layer introduced by
//! ANVI-ARCH-01. It contains no Tauri or browser code; ARCH-03/04 adapters
//! implement host handlers and wire these stores to the desktop runtime.
//!
//! * [`workspace`] — persistent, path-confined workspace storage
//!   (`workspace.json`, `plan.json`, `tasks.json`, `events.jsonl`, `files/`);
//! * [`events`] — append-only event log, typed events, redaction and bounds;
//! * [`messages`] — bounded point-to-point/broadcast message bus with cursors;
//! * [`plan`] — persistent plan, steps, progress and task board;
//! * [`policy`] — independent policy/approval/grant/idempotency/audit engine
//!   with in-memory and workspace-file audit sinks;
//! * [`credentials`] — credential broker contract where values never
//!   serialize, log or cross into events/audit;
//! * [`tools`] — tool metadata catalog and JSON-schema-subset validation;
//! * [`protocol`] — small generic UI/loop envelopes shared by adapters;
//! * [`redact`] — bounded text, secret-key redaction and untrusted fencing;
//! * [`clock`] — injectable clocks and identifier allocation from `std`.
//!
//! All persisted structures are `camelCase` JSON with hard bounds, redacted
//! summaries and no panic paths on bad input.

pub mod clock;
pub mod credentials;
pub mod error;
pub mod events;
mod file_util;
pub mod messages;
pub mod plan;
pub mod policy;
pub mod protocol;
pub mod redact;
pub mod tools;
pub mod workspace;

#[cfg(test)]
pub(crate) mod test_support;

pub use clock::{Clock, ManualClock, SystemClock, next_id, unix_ms};
pub use credentials::{
    CredentialBroker, CredentialFieldMeta, CredentialSecrets, CredentialState, CredentialStatus,
    FillOutcome, InMemoryCredentialBroker, SecretString, display_site_from_origin,
    normalize_origin,
};
pub use error::{Error, Result};
pub use events::{AgentEvent, AgentId, EventDraft, EventKind, EventLog};
pub use messages::{AgentMessage, MessageBus, MessageDraft, MessageKind, WaitOutcome};
pub use plan::{
    Plan, PlanProgress, PlanStatus, PlanStep, StepStatus, TaskList, TaskRecord, TaskStatus,
    append_plan_updated, append_task_status, plan_updated_event, task_status_event,
};
pub use policy::{
    ApprovalTicket, AuditDecision, AuditEntry, AuditLog, Authorization, Grant, GrantKind,
    IdempotentRecord, InMemoryAuditLog, InMemoryPolicyEngine, PolicyDecision, PolicyEngine,
    PolicyRequest, RiskClass, WorkspaceAuditLog,
};
pub use protocol::{
    AgentMessage as ProtocolAgentMessage, ApprovalDecision, ToolCallRequest, UserQuestion,
    WakeReason,
};
pub use tools::{
    ToolCall, ToolRegistry, ToolResult, ToolRisk, ToolSpec, builtin_specs, validate_arguments,
};
pub use workspace::{
    WorkspaceBrowserBinding, WorkspaceId, WorkspaceSnapshot, WorkspaceStatus, WorkspaceStore,
    normalize_relative_path, validate_relative_path,
};
