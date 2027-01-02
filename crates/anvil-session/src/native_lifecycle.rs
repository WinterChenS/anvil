//! Host-owned lifecycle for native `pi-subagents` runs (PI-SUBAGENT-04).
//!
//! The bundled `pi-subagents 0.91.0` extension owns child scheduling; the host
//! owns everything that must outlive a parent Pi process:
//!
//! * a durable per-run binding (run id, owner session, explicit sync/async mode,
//!   requested params/model/thinking, cwd, host deadline, runner identity);
//! * authoritative observation from the run's `status.json` snapshot, with
//!   completion-replay/result files as secondary authority and process-terminal
//!   / events strictly as hints (partial writes and conflicting late files are
//!   recorded, never upgraded into a wrong terminal state);
//! * a one-time delivery ledger keyed by run identity + owner session (never by
//!   text or a prefix). The parent Pi keeps native `subagent-notify` ownership
//!   while it is alive; the host only claims a host wake after the parent is
//!   gone and only when the owner session is still open;
//! * verified process ownership for detached runners (unique command token +
//!   start time + process table match; no raw PID kill, no unowned process is
//!   ever signalled), host deadlines, app-exit cleanup, and restart
//!   reconciliation that marks stale runs interrupted and never auto-resumes;
//! * trusted-UI control checks for stop/interrupt/resume; a model, child result
//!   or file artifact can never authorize a resume and resume always requires a
//!   new child/run id with fresh quota and deadline validation.
//!
//! Every file this module writes stays under `<data_dir>/pi-subagents/`. It
//! never launches Pi itself, never reads user `~/.pi` or external installs, and
//! only reads artifacts inside the isolated native temp root.

use std::collections::{BTreeSet, HashMap};
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anvil_catalog::runtime::bundled::BundledPi;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::native_subagents::{
    self, absolute, ensure_private_dir, load_config, path_is_isolated, preflight_native_policy,
    prepare_native_state, read_mode, sha256_hex, validate_native_role, validate_process_ownership,
    validate_run_id, write_new_or_same, write_private_file, ApprovalAction, ApprovalContext,
    ApprovalLedger, ApprovalRequest, ApprovalSource, NativePolicyState, ProcessIdentity,
    ProcessSnapshot, SubagentRuntimeMode,
};
use crate::worker::{WakeReport, WorkerStatus};

/// Directory under `<data_dir>/pi-subagents/` for lifecycle state.
pub const LIFECYCLE_DIR: &str = "lifecycle";
/// Durable per-run binding files, named `<runId>.json`.
pub const BINDINGS_DIR: &str = "bindings";
/// One-time delivery ledger files, named `<runId>.json`.
pub const DELIVERIES_DIR: &str = "deliveries";
pub const BINDING_SCHEMA: u32 = 1;
pub const DELIVERY_SCHEMA: u32 = 1;

/// Host hard deadline ceiling for any native run (30 minutes, matching the
/// legacy worker semantics). Upstream has no top-level deadline for composite
/// async runs; the host never lets a runner outlive this bound.
pub const HOST_DEADLINE_MAX_MS: u64 = 30 * 60 * 1000;
/// Grace between SIGTERM and SIGKILL for an identity-verified runner.
pub const DEFAULT_TERMINATION_GRACE_MS: u64 = 1_500;
/// Owner session for host-owned Super Bot `browser-operator` runs (ADR 0010).
/// Shared by the native browser dispatch/observer and the browser-only
/// trusted host control helper.
pub const BROWSER_OPERATOR_OWNER_SESSION: &str = "superbot:browser";
/// Short maximum approval lifetime accepted by the browser host control
/// helper (the production flow issues a fresh one-shot 60s approval per
/// steer/stop; the helper rejects longer-lived approvals).
pub const BROWSER_CONTROL_APPROVAL_MAX_TTL_MS: u64 = 120_000;
/// Bound for one artifact JSON read.
const MAX_ARTIFACT_BYTES: u64 = 1024 * 1024;
/// Tail of `events.jsonl` inspected as hints only.
const MAX_EVENT_TAIL_BYTES: u64 = 64 * 1024;
/// Bound for any transient report text taken from child output.
const MAX_REPORT_TEXT_CHARS: usize = 2_000;

const RUNNER_BOOTSTRAP_MARKER: &str = "subagent-runner-bootstrap";

/// Current Unix time in milliseconds.
#[must_use]
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// How the run was requested. Explicit; an omitted upstream `async` is not
/// coerced into either mode by the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NativeRunMode {
    Sync,
    Async,
}

impl NativeRunMode {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sync => "sync",
            Self::Async => "async",
        }
    }
}

/// What shape the run was requested in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NativeRunOperation {
    Single,
    Parallel,
    Chain,
}

impl NativeRunOperation {
    /// Map the upstream `details.mode` / receipt spelling.
    #[must_use]
    pub fn from_upstream(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "single" | "agent" => Some(Self::Single),
            "parallel" | "tasks" | "fanout" => Some(Self::Parallel),
            "chain" => Some(Self::Chain),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Parallel => "parallel",
            Self::Chain => "chain",
        }
    }
}

/// Lifecycle state of one host-bound run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeRunState {
    Pending,
    Running,
    Completed,
    Failed,
    Cancelled,
    TimedOut,
    Interrupted,
    Unknown,
}

impl NativeRunState {
    #[must_use]
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::TimedOut | Self::Interrupted
        )
    }

    /// States for which a host wake report may be produced. Interrupted and
    /// cancelled runs are surfaced for user action instead of waking a turn.
    #[must_use]
    pub fn is_deliverable_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::TimedOut)
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
            Self::Interrupted => "interrupted",
            Self::Unknown => "unknown",
        }
    }

    fn from_upstream(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "queued" | "starting" | "running" | "pending" | "active" | "in_progress" => Self::Running,
            "complete" | "completed" | "done" | "success" | "succeeded" => Self::Completed,
            "failed" | "error" | "errored" => Self::Failed,
            "cancelled" | "canceled" | "stopped" | "aborted" => Self::Cancelled,
            "timed_out" | "timedout" | "timeout" | "deadline_exceeded" => Self::TimedOut,
            "interrupted" | "paused" | "needs_attention" => Self::Interrupted,
            _ => Self::Unknown,
        }
    }
}

/// Requested (not resolved) parameters, recorded exactly as requested.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RequestedParams {
    pub model: Option<String>,
    pub thinking: Option<String>,
    pub timeout_ms: Option<u64>,
}

/// Durable record for one native run, independent of parent Pi lifetime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeRunBinding {
    pub schema: u32,
    pub policy_version: String,
    pub run_id: String,
    pub owner_session: String,
    pub mode: NativeRunMode,
    pub operation: NativeRunOperation,
    pub agents: Vec<String>,
    pub requested: RequestedParams,
    pub cwd: String,
    pub label: Option<String>,
    pub task_digest: Option<String>,
    pub async_dir: Option<String>,
    pub created_at_ms: u64,
    pub host_deadline_at_ms: u64,
    pub host_deadline_cap_ms: u64,
    pub deadline_source: String,
    pub parent: Option<ProcessIdentity>,
    pub runner: Option<ProcessIdentity>,
    /// Upstream parent Pi session id observed from the run's `status.json`;
    /// used only to re-open the same isolated parent session for explicit
    /// resume. Never inferred from task text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_session_id: Option<String>,
    /// Previous run id when this binding was created by an explicit trusted-UI
    /// resume (new child). Used for resume-attempt limiting and lineage only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumed_from: Option<String>,
    pub state: NativeRunState,
    pub state_reason: Option<String>,
    pub requires_user_action: bool,
    pub native_notify_observed_at_ms: Option<u64>,
    pub delivery_channel: Option<DeliveryChannel>,
    pub delivered_at_ms: Option<u64>,
    pub last_observed_at_ms: Option<u64>,
    pub updated_at_ms: u64,
}

/// Input for [`create_binding`]. The host builds this from the real tool
/// request/receipt after the native policy gate allowed the run.
#[derive(Debug, Clone)]
pub struct NativeRunDraft {
    pub run_id: String,
    pub owner_session: String,
    pub mode: NativeRunMode,
    pub operation: NativeRunOperation,
    pub agents: Vec<String>,
    pub requested_model: Option<String>,
    pub requested_thinking: Option<String>,
    pub requested_timeout_ms: Option<u64>,
    pub cwd: String,
    pub label: Option<String>,
    pub task_digest: Option<String>,
    pub async_dir: Option<String>,
    pub parent: Option<ProcessIdentity>,
    pub created_at_ms: u64,
    pub host_deadline_cap_ms: Option<u64>,
}

// ---------------------------------------------------------------------------
// Paths + binding store
// ---------------------------------------------------------------------------

/// `<data_dir>/pi-subagents/lifecycle`.
pub fn lifecycle_root(data_dir: &Path) -> Result<PathBuf, String> {
    let (_, root) = native_subagents::roots(data_dir)?;
    Ok(root.join(LIFECYCLE_DIR))
}

fn bindings_root(data_dir: &Path) -> Result<PathBuf, String> {
    Ok(lifecycle_root(data_dir)?.join(BINDINGS_DIR))
}

fn deliveries_root(data_dir: &Path) -> Result<PathBuf, String> {
    Ok(lifecycle_root(data_dir)?.join(DELIVERIES_DIR))
}

fn binding_path(data_dir: &Path, run_id: &str) -> Result<PathBuf, String> {
    validate_run_id(run_id)?;
    let root = bindings_root(data_dir)?;
    Ok(root.join(format!("{run_id}.json")))
}

fn delivery_path(data_dir: &Path, run_id: &str) -> Result<PathBuf, String> {
    validate_run_id(run_id)?;
    let root = deliveries_root(data_dir)?;
    Ok(root.join(format!("{run_id}.json")))
}

fn validate_owner_session(owner: &str) -> Result<(), String> {
    if owner.trim() != owner
        || owner.is_empty()
        || owner.len() > 256
        || owner.chars().any(char::is_control)
    {
        return Err(format!("invalid native run owner session {owner:?}"));
    }
    Ok(())
}

fn validate_upstream_session_id(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id.len() > 4096
        || id.chars().any(|c| c.is_control())
    {
        return Err("upstream session id is empty or invalid".to_string());
    }
    // Upstream's `resolveCurrentSessionId` returns the parent Pi session file
    // path when the parent persists a session, and the session id otherwise.
    // A path must be absolute with no traversal; confinement under the
    // isolated native root is checked where the reference is used.
    if id.contains('/') || id.contains('\\') {
        let path = Path::new(id);
        if !path.is_absolute()
            || id
                .split(['/', '\\'])
                .any(|segment| segment == ".." || segment == ".")
        {
            return Err(format!(
                "upstream session path {id:?} must be absolute without traversal"
            ));
        }
        return Ok(());
    }
    if id.len() > 128
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(format!(
            "upstream session id {id:?} must be a path-safe identifier"
        ));
    }
    Ok(())
}

fn upstream_session_is_path(value: &str) -> bool {
    value.contains('/') || value.contains('\\') || Path::new(value).is_absolute()
}

fn validate_optional_model(model: &Option<String>) -> Result<(), String> {
    if let Some(model) = model {
        if model.trim() != model || model.is_empty() || model.len() > 256 || model.chars().any(char::is_control)
        {
            return Err(format!("invalid requested model {model:?}"));
        }
    }
    Ok(())
}

const ALLOWED_THINKING: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

fn validate_optional_thinking(thinking: &Option<String>) -> Result<(), String> {
    if let Some(value) = thinking {
        if !ALLOWED_THINKING.contains(&value.as_str()) {
            return Err(format!(
                "requested thinking level {value:?} is not one of {ALLOWED_THINKING:?}"
            ));
        }
    }
    Ok(())
}

fn validate_parent_identity(parent: &ProcessIdentity) -> Result<(), String> {
    if parent.start_time.trim().is_empty() {
        return Err("parent process identity requires a start time".to_string());
    }
    // The parent identity is used for liveness checks only (never for
    // signalling). Pi 1.11.0 sets its process title to `pi`, so the observed
    // title is the only command token available; the start time is what makes
    // a reused PID distinguishable.
    if parent.command_token.trim() != parent.command_token
        || parent.command_token.is_empty()
        || parent.command_token.chars().any(char::is_control)
    {
        return Err("parent process identity requires a non-empty command token".to_string());
    }
    Ok(())
}

/// Validate an `asyncDir` received from upstream: absolute, ending in
/// `<runId>`, inside the isolated native temp root, under `async-subagent-runs`.
fn validate_async_dir(data_dir: &Path, run_id: &str, async_dir: &str) -> Result<(), String> {
    let (roots, _) = native_subagents::roots(data_dir)?;
    let temp_root = Path::new(&roots.temp_dir);
    if !path_is_isolated(temp_root, async_dir) {
        return Err(format!(
            "asyncDir {async_dir:?} escapes the isolated native temp root {}",
            temp_root.display()
        ));
    }
    let path = Path::new(async_dir);
    if path.file_name().and_then(|name| name.to_str()) != Some(run_id) {
        return Err(format!(
            "asyncDir {async_dir:?} does not belong to run {run_id}"
        ));
    }
    if path
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        != Some("async-subagent-runs")
    {
        return Err(format!(
            "asyncDir {async_dir:?} is not under the upstream async-subagent-runs root"
        ));
    }
    Ok(())
}

fn compute_deadline(
    created_at_ms: u64,
    requested_timeout_ms: Option<u64>,
    cap_ms: u64,
) -> Result<(u64, String), String> {
    if cap_ms == 0 || cap_ms > HOST_DEADLINE_MAX_MS {
        return Err(format!(
            "host deadline cap {cap_ms} ms is outside the allowed 1..={HOST_DEADLINE_MAX_MS} ms bound"
        ));
    }
    if let Some(requested) = requested_timeout_ms {
        if requested == 0 {
            return Err("requested timeoutMs must be at least 1".to_string());
        }
        let effective = requested.min(cap_ms);
        let source = if requested <= cap_ms { "requested" } else { "host-capped" };
        return Ok((created_at_ms.saturating_add(effective), source.to_string()));
    }
    Ok((created_at_ms.saturating_add(cap_ms), "host-default".to_string()))
}

fn binding_bytes(binding: &NativeRunBinding) -> Result<Vec<u8>, String> {
    let mut text = serde_json::to_string_pretty(binding).map_err(|error| error.to_string())?;
    text.push('\n');
    Ok(text.into_bytes())
}

fn validate_binding(binding: &NativeRunBinding) -> Result<(), String> {
    if binding.schema != BINDING_SCHEMA {
        return Err(format!(
            "native run binding schema {} is not supported (expected {BINDING_SCHEMA})",
            binding.schema
        ));
    }
    validate_run_id(&binding.run_id)?;
    validate_owner_session(&binding.owner_session)?;
    if binding.agents.is_empty() {
        return Err("native run binding requires at least one agent".to_string());
    }
    for agent in &binding.agents {
        validate_native_role(agent)?;
    }
    validate_optional_model(&binding.requested.model)?;
    validate_optional_thinking(&binding.requested.thinking)?;
    if binding.cwd.trim().is_empty() || binding.cwd.chars().any(char::is_control) {
        return Err("native run binding requires a non-empty cwd".to_string());
    }
    if binding.host_deadline_at_ms <= binding.created_at_ms {
        return Err("native run binding deadline must be after its creation time".to_string());
    }
    match binding.mode {
        NativeRunMode::Async => {
            if binding.async_dir.is_none() {
                return Err("async native run binding requires an asyncDir".to_string());
            }
        }
        NativeRunMode::Sync => {
            if binding.async_dir.is_some() {
                return Err("sync native run binding must not carry an asyncDir".to_string());
            }
        }
    }
    if let Some(parent) = &binding.parent {
        validate_parent_identity(parent)?;
    }
    if let Some(runner) = &binding.runner {
        if runner.start_time.trim().is_empty()
            || runner.command_token.len() < 8
            || runner.command_token.chars().any(char::is_control)
        {
            return Err("bound runner identity is invalid".to_string());
        }
    }
    if let Some(session_id) = &binding.upstream_session_id {
        validate_upstream_session_id(session_id)?;
    }
    if let Some(resumed_from) = &binding.resumed_from {
        validate_run_id(resumed_from)?;
    }
    Ok(())
}

/// Create and persist the durable binding for one native run. Requires the
/// native runtime switch (default on the verified platform; explicit legacy is
/// refused) and a valid native policy; refuses to overwrite an existing
/// binding for the same run id with different content.
pub fn create_binding(data_dir: &Path, draft: &NativeRunDraft) -> Result<NativeRunBinding, String> {
    if read_mode(data_dir) != SubagentRuntimeMode::Native {
        return Err(
            "native lifecycle bindings require the native runtime switch; the current runtime switch is legacy"
                .to_string(),
        );
    }
    let config = load_config(data_dir)?;
    crate::native_subagents::assert_auto_resume_disabled(&config, false)?;
    let capabilities = crate::native_capabilities::advanced_capabilities(data_dir)?;
    let fanout = crate::native_capabilities::effective_fanout_bounds(&capabilities, &config)?;
    validate_run_id(&draft.run_id)?;
    validate_owner_session(&draft.owner_session)?;
    if draft.agents.is_empty() {
        return Err("native run request requires at least one agent".to_string());
    }
    if draft.operation == NativeRunOperation::Single && draft.agents.len() != 1 {
        return Err("a single native run request requires exactly one agent".to_string());
    }
    if draft.mode == NativeRunMode::Async && draft.operation != NativeRunOperation::Single {
        return Err(
            "async composite/workflow native runs are blocked in PI-SUBAGENT-04/07: upstream launches a non-detached workflow-script child without a unique per-run runner token (and has unbounded composite async defaults), so host deadline/ownership cannot be enforced safely until a separate workflow ownership design is approved"
                .to_string(),
        );
    }
    if draft.operation != NativeRunOperation::Single {
        crate::native_capabilities::require_switch(
            "boundedFanout",
            capabilities.bounded_fanout,
            "multi-child parallel/chain fanout",
        )?;
        if fanout.max_depth == 0 {
            return Err(format!(
                "fanout depth 0 refuses multi-child operation {}; bounded fanout depth limit is 0",
                draft.operation.as_str()
            ));
        }
        if draft.agents.len() > fanout.max_spawns_per_run as usize {
            return Err(format!(
                "fanout refused: {} children requested, bounded maxSubagentSpawnsPerRun is {}",
                draft.agents.len(),
                fanout.max_spawns_per_run
            ));
        }
        if draft.operation == NativeRunOperation::Parallel
            && draft.agents.len() as u32 > fanout.max_concurrency
        {
            return Err(format!(
                "fanout refused: parallel group of {} exceeds bounded concurrency limit {}",
                draft.agents.len(),
                fanout.max_concurrency
            ));
        }
    }
    // Host-side spawn/concurrency quotas are part of the opt-in bounded
    // fanout capability (stricter host ceilings, never inherited from upstream
    // defaults). Idempotent re-create of the same run id is left to the store.
    let existing = list_bindings(data_dir).unwrap_or_default();
    if capabilities.bounded_fanout
        && !existing.iter().any(|binding| binding.run_id == draft.run_id)
    {
        let owned: Vec<&NativeRunBinding> = existing
            .iter()
            .filter(|binding| binding.owner_session == draft.owner_session)
            .collect();
        if owned.len() >= fanout.max_spawns_per_session as usize {
            return Err(format!(
                "spawn quota exhausted: session already has {} run(s), bounded maxSubagentSpawnsPerSession is {}",
                owned.len(),
                fanout.max_spawns_per_session
            ));
        }
        if draft.mode == NativeRunMode::Async {
            let active_async = owned
                .iter()
                .filter(|binding| {
                    binding.mode == NativeRunMode::Async
                        && matches!(
                            binding.state,
                            NativeRunState::Pending
                                | NativeRunState::Running
                                | NativeRunState::Unknown
                        )
                })
                .count();
            if active_async >= fanout.max_active_async_runs as usize {
                return Err(format!(
                    "async concurrency quota exhausted: session already has {} active async run(s), bounded maxActiveAsyncRunsPerSession is {}",
                    active_async, fanout.max_active_async_runs
                ));
            }
        }
    }
    for agent in &draft.agents {
        validate_native_role(agent)?;
    }
    validate_optional_model(&draft.requested_model)?;
    validate_optional_thinking(&draft.requested_thinking)?;
    if draft.cwd.trim().is_empty() || draft.cwd.chars().any(char::is_control) {
        return Err("native run request requires a non-empty cwd".to_string());
    }
    if let Some(label) = &draft.label {
        if label.trim().is_empty() || label.chars().count() > 80 || label.chars().any(char::is_control)
        {
            return Err("native run label must be 1..=80 printable characters".to_string());
        }
    }
    match draft.mode {
        NativeRunMode::Async => {
            let async_dir = draft
                .async_dir
                .as_deref()
                .ok_or_else(|| "async native run request requires the asyncDir receipt".to_string())?;
            validate_async_dir(data_dir, &draft.run_id, async_dir)?;
        }
        NativeRunMode::Sync => {
            if draft.async_dir.is_some() {
                return Err("sync native run request must not carry an asyncDir".to_string());
            }
        }
    }
    if let Some(parent) = &draft.parent {
        validate_parent_identity(parent)?;
    }
    let cap = draft.host_deadline_cap_ms.unwrap_or(HOST_DEADLINE_MAX_MS);
    let (host_deadline_at_ms, deadline_source) =
        compute_deadline(draft.created_at_ms, draft.requested_timeout_ms, cap)?;
    let binding = NativeRunBinding {
        schema: BINDING_SCHEMA,
        policy_version: native_subagents::POLICY_VERSION.to_string(),
        run_id: draft.run_id.clone(),
        owner_session: draft.owner_session.clone(),
        mode: draft.mode,
        operation: draft.operation,
        agents: draft.agents.clone(),
        requested: RequestedParams {
            model: draft.requested_model.clone(),
            thinking: draft.requested_thinking.clone(),
            timeout_ms: draft.requested_timeout_ms,
        },
        cwd: draft.cwd.clone(),
        label: draft.label.clone(),
        task_digest: draft.task_digest.clone(),
        async_dir: draft.async_dir.clone(),
        created_at_ms: draft.created_at_ms,
        host_deadline_at_ms,
        host_deadline_cap_ms: cap,
        deadline_source,
        parent: draft.parent.clone(),
        runner: None,
        upstream_session_id: None,
        resumed_from: None,
        state: NativeRunState::Pending,
        state_reason: None,
        requires_user_action: false,
        native_notify_observed_at_ms: None,
        delivery_channel: None,
        delivered_at_ms: None,
        last_observed_at_ms: None,
        updated_at_ms: draft.created_at_ms,
    };
    validate_binding(&binding)?;
    let path = binding_path(data_dir, &binding.run_id)?;
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    write_new_or_same(&path, &binding_bytes(&binding)?)?;
    load_binding(data_dir, &binding.run_id)
}

/// Load one persisted binding.
pub fn load_binding(data_dir: &Path, run_id: &str) -> Result<NativeRunBinding, String> {
    let path = binding_path(data_dir, run_id)?;
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("read native binding {}: {error}", path.display()))?;
    let binding: NativeRunBinding = serde_json::from_str(&text)
        .map_err(|error| format!("parse native binding {}: {error}", path.display()))?;
    validate_binding(&binding)?;
    if binding.run_id != run_id {
        return Err(format!(
            "native binding {} claims run id {}",
            path.display(),
            binding.run_id
        ));
    }
    Ok(binding)
}

/// Persist an updated binding atomically (tmp + rename).
pub fn save_binding(data_dir: &Path, binding: &NativeRunBinding) -> Result<(), String> {
    validate_binding(binding)?;
    let path = binding_path(data_dir, &binding.run_id)?;
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    let temporary = path.with_extension("json.tmp");
    write_private_file(&temporary, &binding_bytes(binding)?)?;
    std::fs::rename(&temporary, &path)
        .map_err(|error| format!("replace {}: {error}", path.display()))
}

/// All persisted bindings, sorted by creation time then run id.
pub fn list_bindings(data_dir: &Path) -> Result<Vec<NativeRunBinding>, String> {
    let dir = bindings_root(data_dir)?;
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("read {}: {error}", dir.display())),
    };
    let mut bindings = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| format!("read {}: {error}", dir.display()))?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let run_id = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| format!("bad binding filename {}", path.display()))?;
        bindings.push(load_binding(data_dir, run_id)?);
    }
    bindings.sort_by(|a, b| {
        a.created_at_ms
            .cmp(&b.created_at_ms)
            .then_with(|| a.run_id.cmp(&b.run_id))
    });
    Ok(bindings)
}

fn update_binding(
    data_dir: &Path,
    run_id: &str,
    now_ms: u64,
    mutate: impl FnOnce(&mut NativeRunBinding),
) -> Result<NativeRunBinding, String> {
    let mut binding = load_binding(data_dir, run_id)?;
    mutate(&mut binding);
    binding.updated_at_ms = now_ms;
    save_binding(data_dir, &binding)?;
    Ok(binding)
}

// ---------------------------------------------------------------------------
// Upstream request / receipt / notification parsing
// ---------------------------------------------------------------------------

/// Requested fields parsed from a `subagent` tool call. This is only a shape
/// hint; the adapter (PI-SUBAGENT-05) owns model normalization.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubagentRequestHint {
    pub agents: Vec<String>,
    pub operation: Option<NativeRunOperation>,
    pub mode: Option<NativeRunMode>,
    pub model: Option<String>,
    pub thinking: Option<String>,
    pub timeout_ms: Option<u64>,
    pub label: Option<String>,
    pub cwd: Option<String>,
    pub task_digest: Option<String>,
}

fn split_model_thinking(model: &str) -> (String, Option<String>) {
    if let Some((base, suffix)) = model.rsplit_once(':') {
        if ALLOWED_THINKING.contains(&suffix) && !base.is_empty() {
            return (model.to_string(), Some(suffix.to_string()));
        }
    }
    (model.to_string(), None)
}

/// Parse the `subagent` tool input into a request hint. Mode is only returned
/// when `async` was explicitly present. The detailed layered evidence lives in
/// [`crate::subagents::normalize_request`]; this hint stays the compact
/// lifecycle binding input.
#[must_use]
pub fn parse_subagent_tool_request(args: &Value) -> SubagentRequestHint {
    let request = crate::subagents::normalize_request(args);
    let mut hint = SubagentRequestHint {
        mode: match request.mode {
            crate::subagents::NormalizedMode::Sync => Some(NativeRunMode::Sync),
            crate::subagents::NormalizedMode::Async => Some(NativeRunMode::Async),
            crate::subagents::NormalizedMode::Unspecified => None,
        },
        operation: match request.operation {
            crate::subagents::NormalizedOperation::Single => Some(NativeRunOperation::Single),
            crate::subagents::NormalizedOperation::Parallel => Some(NativeRunOperation::Parallel),
            crate::subagents::NormalizedOperation::Chain => Some(NativeRunOperation::Chain),
            _ => None,
        },
        agents: request
            .children
            .iter()
            .filter_map(|child| child.agent.clone())
            .collect(),
        model: request
            .children
            .first()
            .and_then(|child| {
                child
                    .requested_model
                    .raw
                    .clone()
                    .or_else(|| child.requested_model.value.clone())
            })
            .or_else(|| {
                request
                    .requested_model
                    .raw
                    .clone()
                    .or_else(|| request.requested_model.value.clone())
            }),
        thinking: request.requested_thinking.value.clone(),
        timeout_ms: request.timeout_ms,
        label: request.label.clone(),
        cwd: request.cwd.clone(),
        task_digest: request.task_digest.clone(),
    };
    if let Some(model) = args.get("model").and_then(Value::as_str) {
        // Keep the raw request (including any thinking suffix) on the hint for
        // existing binding callers; the source-layered value lives in evidence.
        let (raw, suffix) = split_model_thinking(model);
        hint.model = Some(raw);
        if hint.thinking.is_none() {
            hint.thinking = suffix;
        }
    }
    hint
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolEventKind {
    Update,
    End,
}

/// Parsed upstream tool event (`tool_execution_update` / `tool_execution_end`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentToolEvent {
    pub kind: ToolEventKind,
    pub is_error: Option<bool>,
    pub run_id: Option<String>,
    pub tool_call_id: Option<String>,
    pub async_id: Option<String>,
    pub async_dir: Option<String>,
    pub deadline_at_ms: Option<u64>,
    pub timeout_ms: Option<u64>,
    pub operation: Option<NativeRunOperation>,
    pub agents: Vec<String>,
    pub exit_codes: Vec<i32>,
    pub results_success: Option<bool>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub workflow_receipt_run_id_equals_tool_call_id: bool,
}

/// Parse a real `tool_execution_update|end` record for the `subagent` tool
/// through the shared PI-SUBAGENT-05 normalization layer.
#[must_use]
pub fn parse_subagent_tool_event(record: &Value) -> Option<SubagentToolEvent> {
    let outcome = crate::subagents::normalize_tool_outcome(record)?;
    let kind = if outcome.kind == "update" {
        ToolEventKind::Update
    } else {
        ToolEventKind::End
    };
    let operation = match outcome.operation {
        Some(crate::subagents::NormalizedOperation::Single) => Some(NativeRunOperation::Single),
        Some(crate::subagents::NormalizedOperation::Parallel) => Some(NativeRunOperation::Parallel),
        Some(crate::subagents::NormalizedOperation::Chain) => Some(NativeRunOperation::Chain),
        _ => None,
    };
    let agents: Vec<String> = outcome
        .children
        .iter()
        .filter_map(|child| child.agent.clone())
        .collect();
    let exit_codes: Vec<i32> = outcome
        .children
        .iter()
        .filter_map(|child| child.exit_code.map(|code| code as i32))
        .collect();
    let results_success = if outcome.children.is_empty() {
        None
    } else {
        let all_ok = outcome
            .children
            .iter()
            .all(|child| child.status == "completed")
            && !outcome.timed_out
            && !outcome.cancelled
            && !outcome.is_error;
        Some(all_ok)
    };
    Some(SubagentToolEvent {
        kind,
        is_error: if outcome.is_error {
            Some(true)
        } else {
            record.get("isError").and_then(Value::as_bool)
        },
        run_id: outcome.identity.run_id.clone(),
        tool_call_id: outcome.identity.tool_call_id.clone(),
        async_id: outcome.identity.async_id.clone(),
        async_dir: outcome.identity.async_dir.clone(),
        deadline_at_ms: outcome.deadline_at_ms,
        timeout_ms: outcome.timeout_ms,
        operation,
        agents,
        exit_codes,
        results_success,
        timed_out: outcome.timed_out,
        cancelled: outcome.cancelled || outcome.stopped || outcome.interrupted,
        workflow_receipt_run_id_equals_tool_call_id: outcome
            .identity
            .workflow_receipt_run_id_equals_tool_call_id,
    })
}

fn truncate_chars(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    value.chars().take(max).collect()
}

/// One run entry from a `subagent-notify` custom message (`details.runs[]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyRunHint {
    pub run_id: String,
    pub agent: Option<String>,
    pub status: Option<String>,
    pub async_dir: Option<String>,
    pub duration_ms: Option<u64>,
}

/// Parse `subagent-notify` (`message_start`/`message_end` custom message) into
/// run hints. This is a hint only; authority still comes from the snapshot.
#[must_use]
pub fn parse_subagent_notify_event(record: &Value) -> Vec<NotifyRunHint> {
    let kind = record.get("type").and_then(Value::as_str);
    if !matches!(kind, Some("message_start") | Some("message_end")) {
        return Vec::new();
    }
    let Some(message) = record.get("message") else {
        return Vec::new();
    };
    if message.get("customType").and_then(Value::as_str) != Some("subagent-notify") {
        return Vec::new();
    }
    let mut hints = Vec::new();
    if let Some(runs) = message
        .pointer("/details/runs")
        .and_then(Value::as_array)
    {
        for run in runs {
            let Some(run_id) = run.get("runId").and_then(Value::as_str) else {
                continue;
            };
            if validate_run_id(run_id).is_err() {
                continue;
            }
            hints.push(NotifyRunHint {
                run_id: run_id.to_string(),
                agent: run.get("agent").and_then(Value::as_str).map(str::to_string),
                status: run.get("status").and_then(Value::as_str).map(str::to_string),
                async_dir: run.get("asyncDir").and_then(Value::as_str).map(str::to_string),
                duration_ms: run.get("durationMs").and_then(Value::as_u64),
            });
        }
    }
    if hints.is_empty() {
        if let Some(message_text) = message.get("content").and_then(Value::as_str) {
            let _ = message_text;
        }
    }
    hints
}

// ---------------------------------------------------------------------------
// Authoritative observation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct RunArtifacts {
    status: PathBuf,
    events: PathBuf,
    process_terminal: PathBuf,
    result: PathBuf,
    replay: PathBuf,
}

fn run_artifact_paths(
    data_dir: &Path,
    binding: &NativeRunBinding,
) -> Result<Option<RunArtifacts>, String> {
    let Some(async_dir) = binding.async_dir.as_deref() else {
        return Ok(None);
    };
    validate_async_dir(data_dir, &binding.run_id, async_dir)?;
    let async_path = Path::new(async_dir);
    let runs_root = async_path
        .parent()
        .ok_or_else(|| "asyncDir has no runs root".to_string())?;
    let base = runs_root
        .parent()
        .ok_or_else(|| "asyncDir has no base root".to_string())?;
    let (roots, _) = native_subagents::roots(data_dir)?;
    if !path_is_isolated(Path::new(&roots.temp_dir), &base.display().to_string()) {
        return Err("async artifact base escapes the isolated native temp root".to_string());
    }
    let results = base.join("async-subagent-results");
    Ok(Some(RunArtifacts {
        status: async_path.join("status.json"),
        events: async_path.join("events.jsonl"),
        process_terminal: async_path.join("process-terminal.json"),
        result: results.join(format!("{}.json", binding.run_id)),
        replay: results
            .join("completion-replay")
            .join(format!("{}.json", binding.run_id)),
    }))
}

fn read_bounded(path: &Path, max_bytes: u64) -> Result<Option<Vec<u8>>, String> {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() => {
            if meta.len() > max_bytes {
                return Err(format!(
                    "artifact {} exceeds the bounded read limit of {max_bytes} bytes",
                    path.display()
                ));
            }
            std::fs::read(path)
                .map(Some)
                .map_err(|error| format!("read {}: {error}", path.display()))
        }
        Ok(_) => Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("stat {}: {error}", path.display())),
    }
}

// ---------------------------------------------------------------------------
// Structured browser-operator result (ADR 0010 B3)
// ---------------------------------------------------------------------------

/// Bounded structured output produced by the host-generated `browser-operator`
/// child. The host maps these outcomes itself; upstream completion alone never
/// decides success, handoff or blocked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StructuredOutcome {
    Done,
    Handoff,
    Blocked,
}

impl StructuredOutcome {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Handoff => "handoff",
            Self::Blocked => "blocked",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "done" => Some(Self::Done),
            "handoff" => Some(Self::Handoff),
            "blocked" => Some(Self::Blocked),
            _ => None,
        }
    }
}

/// One validated structured output (`results[0].structuredOutput`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeStructuredOutput {
    pub outcome: StructuredOutcome,
    pub summary: String,
    pub reason: Option<String>,
    /// Optional model judgement that the page shows stored credentials are
    /// invalid/expired and the user must update them. Only meaningful for a
    /// `handoff` outcome; absent/false means no credential update request.
    pub request_credential: Option<bool>,
}

/// Bounded view of the host-read async result artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeResultData {
    pub success: Option<bool>,
    pub structured: Option<NativeStructuredOutput>,
}

/// Upper bound for `structuredOutput.summary` (fail closed when exceeded).
pub const MAX_STRUCTURED_SUMMARY_CHARS: usize = 2_000;
/// Upper bound for `structuredOutput.reason` (fail closed when exceeded).
pub const MAX_STRUCTURED_REASON_CHARS: usize = 1_000;

fn native_result_path(
    data_dir: &Path,
    binding: &NativeRunBinding,
) -> Result<Option<PathBuf>, String> {
    let Some(artifacts) = run_artifact_paths(data_dir, binding)? else {
        return Ok(None);
    };
    let result = artifacts.result;
    let Some(results_dir) = result.parent().map(Path::to_path_buf) else {
        return Ok(None);
    };
    let (roots, _) = native_subagents::roots(data_dir)?;
    let temp_root = PathBuf::from(&roots.temp_dir);
    match std::fs::symlink_metadata(&results_dir) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(format!(
                "refusing symlinked async result directory {}",
                results_dir.display()
            ));
        }
        Ok(meta) if !meta.is_dir() => {
            return Err(format!(
                "async result path {} is not a directory",
                results_dir.display()
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("stat {}: {error}", results_dir.display())),
    }
    let root_real = std::fs::canonicalize(&temp_root).unwrap_or(temp_root);
    let results_real = std::fs::canonicalize(&results_dir)
        .map_err(|error| format!("resolve {}: {error}", results_dir.display()))?;
    if !results_real.starts_with(&root_real) {
        return Err("async result directory escapes the isolated native temp root".to_string());
    }
    match std::fs::symlink_metadata(&result) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(format!("refusing symlinked async result file {}", result.display()));
        }
        Ok(meta) if !meta.is_file() => return Ok(None),
        Ok(meta) => {
            if meta.len() > MAX_ARTIFACT_BYTES {
                return Err(format!(
                    "async result {} exceeds the bounded read limit of {MAX_ARTIFACT_BYTES} bytes",
                    result.display()
                ));
            }
            let real = std::fs::canonicalize(&result)
                .map_err(|error| format!("resolve {}: {error}", result.display()))?;
            if !real.starts_with(&results_real) {
                return Err("async result file escapes its result directory".to_string());
            }
            Ok(Some(result))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("stat {}: {error}", result.display())),
    }
}

/// Read the bounded, run-matched async result JSON for `binding`. Returns
/// `Ok(None)` for foreground/sync runs or a not-yet-written result; refuses
/// mismatched run ids, symlinked paths, escaping paths and oversized files.
pub fn read_native_result(
    data_dir: &Path,
    binding: &NativeRunBinding,
) -> Result<Option<Value>, String> {
    if binding.mode != NativeRunMode::Async {
        return Ok(None);
    }
    let Some(path) = native_result_path(data_dir, binding)? else {
        return Ok(None);
    };
    let Some(bytes) = read_bounded(&path, MAX_ARTIFACT_BYTES)? else {
        return Ok(None);
    };
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("parse async result {}: {error}", path.display()))?;
    let run_id = run_id_of(&value);
    if run_id != Some(binding.run_id.as_str()) {
        return Err(format!(
            "async result run id {:?} does not match binding {}",
            run_id, binding.run_id
        ));
    }
    Ok(Some(value))
}

fn bounded_structured_text(raw: &str, name: &str, max_chars: usize) -> Result<String, String> {
    if raw.contains('\0') {
        return Err(format!("structuredOutput.{name} contains NUL"));
    }
    if raw.chars().count() > max_chars {
        return Err(format!(
            "structuredOutput.{name} exceeds {max_chars} characters"
        ));
    }
    Ok(raw.trim().to_string())
}

/// Extract and validate `results[0].structuredOutput`. `Ok(None)` means the
/// artifact had no structured output (fail closed for a browser task); any
/// malformed value is an error.
pub fn parse_structured_output(
    result: &Value,
) -> Result<Option<NativeStructuredOutput>, String> {
    let Some(items) = result.get("results").and_then(Value::as_array) else {
        return Ok(None);
    };
    let Some(first) = items.first() else {
        return Ok(None);
    };
    let Some(raw) = first.get("structuredOutput") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let object = raw
        .as_object()
        .ok_or_else(|| "structuredOutput must be an object".to_string())?;
    let outcome_raw = object
        .get("outcome")
        .and_then(Value::as_str)
        .ok_or_else(|| "structuredOutput.outcome must be a string".to_string())?;
    let outcome = StructuredOutcome::parse(outcome_raw).ok_or_else(|| {
        format!("structuredOutput.outcome {outcome_raw:?} must be done, handoff or blocked")
    })?;
    let summary_raw = object
        .get("summary")
        .and_then(Value::as_str)
        .ok_or_else(|| "structuredOutput.summary must be a string".to_string())?;
    let summary = bounded_structured_text(summary_raw, "summary", MAX_STRUCTURED_SUMMARY_CHARS)?;
    let reason = match object.get("reason") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) => {
            let cleaned = bounded_structured_text(raw, "reason", MAX_STRUCTURED_REASON_CHARS)?;
            if cleaned.is_empty() {
                None
            } else {
                Some(cleaned)
            }
        }
        Some(_) => return Err("structuredOutput.reason must be a string".to_string()),
    };
    let request_credential = match object.get("requestCredential") {
        None => None,
        Some(Value::Bool(value)) => Some(*value),
        Some(_) => {
            return Err("structuredOutput.requestCredential must be a boolean".to_owned());
        }
    };
    Ok(Some(NativeStructuredOutput {
        outcome,
        summary,
        reason,
        request_credential,
    }))
}

/// Read and validate the structured output from the bounded async result file.
pub fn read_structured_output(
    data_dir: &Path,
    binding: &NativeRunBinding,
) -> Result<Option<NativeStructuredOutput>, String> {
    match read_native_result(data_dir, binding)? {
        Some(value) => parse_structured_output(&value),
        None => Ok(None),
    }
}

/// Read the bounded result metadata a host observer needs (`success` flag and
/// validated structured output). Never returns transcript text.
pub fn read_native_result_data(
    data_dir: &Path,
    binding: &NativeRunBinding,
) -> Result<Option<NativeResultData>, String> {
    let Some(value) = read_native_result(data_dir, binding)? else {
        return Ok(None);
    };
    let success = value.get("success").and_then(Value::as_bool);
    let structured = parse_structured_output(&value)?;
    Ok(Some(NativeResultData {
        success,
        structured,
    }))
}

fn read_tail(path: &Path, max_bytes: u64) -> Result<Option<String>, String> {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("open {}: {error}", path.display())),
    };
    let len = file
        .metadata()
        .map(|meta| meta.len())
        .map_err(|error| format!("stat {}: {error}", path.display()))?;
    let start = len.saturating_sub(max_bytes);
    if start > 0 {
        file.seek(SeekFrom::Start(start))
            .map_err(|error| format!("seek {}: {error}", path.display()))?;
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    // Drop the first partial line when the tail started mid-file.
    if start > 0 {
        if let Some(newline) = text.find('\n') {
            return Ok(Some(text[newline + 1..].to_string()));
        }
    }
    Ok(Some(text))
}

fn inspect_items(
    items: &Value,
) -> (Vec<String>, Vec<i32>, Option<bool>, Vec<String>) {
    let mut agents = Vec::new();
    let mut exit_codes = Vec::new();
    let mut okay = true;
    let mut saw = false;
    let mut outputs = Vec::new();
    if let Some(list) = items.as_array() {
        for item in list {
            saw = true;
            if let Some(agent) = item.get("agent").and_then(Value::as_str) {
                if !agents.iter().any(|known| known == agent) {
                    agents.push(agent.to_string());
                }
            }
            if let Some(code) = item.get("exitCode").and_then(Value::as_i64) {
                exit_codes.push(code as i32);
                if code != 0 {
                    okay = false;
                }
            }
            if item.get("success") == Some(&Value::Bool(false)) {
                okay = false;
            }
            if let Some(output) = item.get("output").and_then(Value::as_str) {
                if output != "<omitted>" && !output.is_empty() {
                    outputs.push(truncate_chars(output, 400));
                }
            }
        }
    }
    let success = if saw { Some(okay) } else { None };
    (agents, exit_codes, success, outputs)
}

fn run_id_of(value: &Value) -> Option<&str> {
    value
        .get("runId")
        .and_then(Value::as_str)
        .or_else(|| value.get("id").and_then(Value::as_str))
}

/// Authoritative observation of one run from upstream artifacts.
#[derive(Debug, Clone, PartialEq)]
pub struct UpstreamObservation {
    pub run_id: String,
    pub authoritative_state: NativeRunState,
    pub authority_source: String,
    pub status_raw_state: Option<String>,
    pub status_artifact_version: Option<u64>,
    pub status_partial: bool,
    pub status_run_id: Option<String>,
    pub runner_pid: Option<u32>,
    pub process_terminal_state: Option<String>,
    pub process_terminal_reason: Option<String>,
    pub result_file_present: bool,
    pub replay_present: bool,
    pub success: Option<bool>,
    pub exit_codes: Vec<i32>,
    pub agents: Vec<String>,
    /// Transient child output for the wake report. Never persisted in bindings
    /// or the ledger; truncated.
    pub deliverable_text: Option<String>,
    /// Model/thinking metadata extracted from status/result/replay snapshots,
    /// normalized for the layered evidence store (PI-SUBAGENT-05).
    pub model_children: Vec<crate::subagents::NormalizedChildResult>,
    pub conflicts: Vec<String>,
    pub hints: Vec<String>,
    pub observed_at_ms: u64,
}

impl UpstreamObservation {
    fn empty(run_id: &str, now_ms: u64) -> Self {
        Self {
            run_id: run_id.to_string(),
            authoritative_state: NativeRunState::Unknown,
            authority_source: "none".to_string(),
            status_raw_state: None,
            status_artifact_version: None,
            status_partial: false,
            status_run_id: None,
            runner_pid: None,
            process_terminal_state: None,
            process_terminal_reason: None,
            result_file_present: false,
            replay_present: false,
            success: None,
            exit_codes: Vec::new(),
            agents: Vec::new(),
            deliverable_text: None,
            model_children: Vec::new(),
            conflicts: Vec::new(),
            hints: Vec::new(),
            observed_at_ms: now_ms,
        }
    }
}

/// Read the latest authoritative state of an async run.
///
/// Authority order: `status.json` snapshot first; `completion-replay` and the
/// result file only serve as authority when the snapshot is missing/unreadable,
/// and never upgrade a terminal snapshot. `process-terminal.json` and
/// `events.jsonl` never decide state; they contribute hints/conflicts only.
pub fn observe_run(
    data_dir: &Path,
    binding: &NativeRunBinding,
    now_ms: u64,
) -> Result<UpstreamObservation, String> {
    let mut observation = UpstreamObservation::empty(&binding.run_id, now_ms);
    let Some(artifacts) = run_artifact_paths(data_dir, binding)? else {
        // Foreground sync runs live inside the parent turn and have no detached
        // artifacts; their receipt carries the state.
        observation.authority_source = "foreground-receipt".to_string();
        return Ok(observation);
    };

    let mut snapshot_state: Option<NativeRunState> = None;
    let mut snapshot_success: Option<bool> = None;
    match read_bounded(&artifacts.status, MAX_ARTIFACT_BYTES) {
        Ok(Some(bytes)) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) => {
                let run_id = run_id_of(&value).map(str::to_string);
                observation.status_run_id = run_id.clone();
                if let Some(found) = &run_id {
                    if found != &binding.run_id {
                        observation.conflicts.push(format!(
                            "status.json belongs to run {found}, not {}; snapshot ignored",
                            binding.run_id
                        ));
                    } else {
                        extract_status_snapshot(&value, &mut observation, &mut snapshot_state, &mut snapshot_success);
                    }
                } else {
                    extract_status_snapshot(&value, &mut observation, &mut snapshot_state, &mut snapshot_success);
                }
            }
            Err(_) => {
                observation.status_partial = true;
                observation
                    .conflicts
                    .push("status.json is not valid JSON (partial write?); snapshot not authoritative yet".to_string());
            }
        },
        Ok(None) => {}
        Err(error) => {
            observation.status_partial = true;
            observation
                .conflicts
                .push(format!("status.json could not be read: {error}"));
        }
    }
    if let Some(state) = snapshot_state {
        observation.authoritative_state = state;
        observation.authority_source = "status-snapshot".to_string();
        observation.success = snapshot_success;
    }

    // process-terminal.json: hint only.
    match read_bounded(&artifacts.process_terminal, MAX_ARTIFACT_BYTES) {
        Ok(Some(bytes)) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) => {
                observation.process_terminal_state = value
                    .get("state")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                observation.process_terminal_reason = value
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if let Some(instances) = value.get("instances").and_then(Value::as_array) {
                    let nonzero = instances.iter().find_map(|instance| {
                        instance
                            .get("exitCode")
                            .and_then(Value::as_i64)
                            .filter(|code| *code != 0)
                    });
                    if let Some(code) = nonzero {
                        if observation.authority_source == "status-snapshot"
                            && observation.authoritative_state == NativeRunState::Completed
                            && observation.success == Some(true)
                        {
                            observation.conflicts.push(format!(
                                "process-terminal reports exit code {code} while the status snapshot reports completion"
                            ));
                        }
                    }
                }
            }
            Err(_) => observation
                .conflicts
                .push("process-terminal.json is unparseable; treated as a hint only".to_string()),
        },
        Ok(None) => {}
        Err(error) => observation
            .hints
            .push(format!("process-terminal unreadable: {error}")),
    }

    // Result file: secondary authority only when the snapshot is unavailable.
    let mut result_state: Option<NativeRunState> = None;
    let mut result_success: Option<bool> = None;
    match read_bounded(&artifacts.result, MAX_ARTIFACT_BYTES) {
        Ok(Some(bytes)) => {
            observation.result_file_present = true;
            match serde_json::from_slice::<Value>(&bytes) {
                Ok(value) => {
                    let run_id = run_id_of(&value).map(str::to_string);
                    if let Some(found) = &run_id {
                        if found != &binding.run_id {
                            observation.conflicts.push(format!(
                                "result file belongs to run {found}, not {}; treated as a hint only",
                                binding.run_id
                            ));
                        } else {
                            let raw_state = value
                                .get("state")
                                .and_then(Value::as_str)
                                .map(str::to_string);
                            let state = raw_state
                                .as_deref()
                                .map(NativeRunState::from_upstream)
                                .unwrap_or(NativeRunState::Unknown);
                            let (agents, exit_codes, success, outputs) = inspect_items(
                                value.get("results").unwrap_or(&Value::Null),
                            );
                            for (index, item) in value
                                .get("results")
                                .and_then(Value::as_array)
                                .map(Vec::as_slice)
                                .unwrap_or(&[])
                                .iter()
                                .enumerate()
                            {
                                observation.model_children.push(
                                    crate::subagents::normalize_snapshot_item(
                                        item,
                                        index,
                                        crate::subagents::SOURCE_UPSTREAM_RESULT,
                                    ),
                                );
                            }
                            merge_agents(&mut observation.agents, agents);
                            merge_exit_codes(&mut observation.exit_codes, exit_codes);
                            let success = value
                                .get("success")
                                .and_then(Value::as_bool)
                                .or(success);
                            let state = adjust_state(state, success);
                            if state.is_terminal() {
                                result_state = Some(state);
                                result_success = success;
                            }
                            if observation.deliverable_text.is_none() {
                                let mut text = outputs.join("\n");
                                if text.is_empty() {
                                    if let Some(summary) =
                                        value.get("summary").and_then(Value::as_str)
                                    {
                                        if summary != "<omitted>" {
                                            text = summary.to_string();
                                        }
                                    }
                                }
                                if !text.is_empty() {
                                    observation.deliverable_text =
                                        Some(truncate_chars(&text, MAX_REPORT_TEXT_CHARS));
                                }
                            }
                        }
                    }
                }
                Err(_) => observation.conflicts.push(
                    "result file is partial/unparseable; treated as a hint only".to_string(),
                ),
            }
        }
        Ok(None) => {}
        Err(error) => observation
            .hints
            .push(format!("result file unreadable: {error}")),
    }

    // Completion replay: secondary authority when the snapshot is unavailable.
    let mut replay_state: Option<NativeRunState> = None;
    let mut replay_success: Option<bool> = None;
    match read_bounded(&artifacts.replay, MAX_ARTIFACT_BYTES) {
        Ok(Some(bytes)) => {
            observation.replay_present = true;
            match serde_json::from_slice::<Value>(&bytes) {
                Ok(value) => {
                    let run_id = value
                        .get("runId")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    if run_id.as_deref() != Some(binding.run_id.as_str()) {
                        observation.conflicts.push(format!(
                            "completion-replay run id {:?} does not match {}; treated as a hint only",
                            run_id, binding.run_id
                        ));
                    } else {
                        let completion = value.get("completion").unwrap_or(&value);
                        let raw_state = completion
                            .get("state")
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        let state = raw_state
                            .as_deref()
                            .map(NativeRunState::from_upstream)
                            .unwrap_or(NativeRunState::Unknown);
                        let (agents, exit_codes, success, outputs) =
                            inspect_items(completion.get("results").unwrap_or(&Value::Null));
                        for (index, item) in completion
                            .get("results")
                            .and_then(Value::as_array)
                            .map(Vec::as_slice)
                            .unwrap_or(&[])
                            .iter()
                            .enumerate()
                        {
                            observation.model_children.push(
                                crate::subagents::normalize_snapshot_item(
                                    item,
                                    index,
                                    crate::subagents::SOURCE_UPSTREAM_RESULT,
                                ),
                            );
                        }
                        merge_agents(&mut observation.agents, agents);
                        merge_exit_codes(&mut observation.exit_codes, exit_codes);
                        let success = completion
                            .get("success")
                            .and_then(Value::as_bool)
                            .or(success);
                        let state = adjust_state(state, success);
                        if state.is_terminal() {
                            replay_state = Some(state);
                            replay_success = success;
                        }
                        if observation.deliverable_text.is_none() {
                            let text = outputs.join("\n");
                            if !text.is_empty() {
                                observation.deliverable_text =
                                    Some(truncate_chars(&text, MAX_REPORT_TEXT_CHARS));
                            }
                        }
                    }
                }
                Err(_) => observation.conflicts.push(
                    "completion-replay is partial/unparseable; treated as a hint only".to_string(),
                ),
            }
        }
        Ok(None) => {}
        Err(error) => observation
            .hints
            .push(format!("completion-replay unreadable: {error}")),
    }

    // Resolve authority and conflicts.
    match observation.authority_source.as_str() {
        "status-snapshot" => {
            if let Some(replay) = replay_state {
                if replay != observation.authoritative_state {
                    observation.conflicts.push(format!(
                        "completion-replay reports {} while the status snapshot ({}) is authoritative",
                        replay.as_str(),
                        observation.authoritative_state.as_str()
                    ));
                } else if let Some(success) = replay_success {
                    if observation.success.is_none() {
                        observation.success = Some(success);
                    } else if observation.success != Some(success) {
                        observation.conflicts.push(
                            "completion-replay success differs from the status snapshot; snapshot authoritative"
                                .to_string(),
                        );
                    }
                }
            }
            if let Some(result) = result_state {
                if result != observation.authoritative_state {
                    observation.conflicts.push(format!(
                        "result file reports {} while the status snapshot ({}) is authoritative",
                        result.as_str(),
                        observation.authoritative_state.as_str()
                    ));
                } else if let Some(success) = result_success {
                    if observation.success.is_none() {
                        observation.success = Some(success);
                    } else if observation.success != Some(success) {
                        observation.conflicts.push(
                            "result file success differs from the status snapshot; snapshot authoritative"
                                .to_string(),
                        );
                    }
                }
            }
        }
        "none" => {
            if let Some(replay) = replay_state {
                observation.authoritative_state = replay;
                observation.authority_source = "completion-replay".to_string();
                observation.success = replay_success;
                if let Some(result) = result_state {
                    if result != replay {
                        observation.conflicts.push(format!(
                            "result file reports {} while completion-replay reports {}; replay is authoritative",
                            result.as_str(),
                            replay.as_str()
                        ));
                    }
                }
            } else if let Some(result) = result_state {
                observation.authoritative_state = result;
                observation.authority_source = "result-file".to_string();
                observation.success = result_success;
            }
        }
        _ => {}
    }

    // Events: hints only, bounded tail read.
    if let Ok(Some(tail)) = read_tail(&artifacts.events, MAX_EVENT_TAIL_BYTES) {
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for line in tail.lines().filter(|line| !line.trim().is_empty()) {
            if let Ok(value) = serde_json::from_str::<Value>(line) {
                if let Some(kind) = value.get("type").and_then(Value::as_str) {
                    if matches!(
                        kind,
                        "subagent.run.started"
                            | "subagent.run.completed"
                            | "subagent.run.failed"
                            | "subagent.run.process_terminal"
                    ) {
                        seen.insert(kind.to_string());
                    }
                }
            }
        }
        for hint in seen {
            if (hint == "subagent.run.completed" || hint == "subagent.run.failed")
                && observation.authority_source == "status-snapshot"
                && matches!(
                    observation.authoritative_state,
                    NativeRunState::Running | NativeRunState::Pending
                )
            {
                observation.conflicts.push(format!(
                    "events hint {hint} while the status snapshot is still {}; snapshot authoritative",
                    observation.authoritative_state.as_str()
                ));
            }
            observation.hints.push(hint);
        }
    }

    Ok(observation)
}

fn merge_agents(target: &mut Vec<String>, incoming: Vec<String>) {
    for agent in incoming {
        if !target.iter().any(|known| known == &agent) {
            target.push(agent);
        }
    }
}

fn merge_exit_codes(target: &mut Vec<i32>, incoming: Vec<i32>) {
    for code in incoming {
        if !target.contains(&code) {
            target.push(code);
        }
    }
}

fn adjust_state(state: NativeRunState, success: Option<bool>) -> NativeRunState {
    if state == NativeRunState::Completed && success == Some(false) {
        return NativeRunState::Failed;
    }
    state
}

fn extract_status_snapshot(
    value: &Value,
    observation: &mut UpstreamObservation,
    snapshot_state: &mut Option<NativeRunState>,
    snapshot_success: &mut Option<bool>,
) {
    observation.status_artifact_version = value.get("lifecycleArtifactVersion").and_then(Value::as_u64);
    observation.runner_pid = value.get("pid").and_then(Value::as_u64).map(|pid| pid as u32);
    let raw_state = value.get("state").and_then(Value::as_str).map(str::to_string);
    observation.status_raw_state = raw_state.clone();
    let mut state = raw_state
        .as_deref()
        .map(NativeRunState::from_upstream)
        .unwrap_or(NativeRunState::Unknown);
    let (mut agents, mut exit_codes, items_success, _) =
        inspect_items(value.get("results").unwrap_or(&Value::Null));
    let mut success = value.get("success").and_then(Value::as_bool).or(items_success);
    if let Some(steps) = value.get("steps").and_then(Value::as_array) {
        for step in steps {
            if let Some(agent) = step.get("agent").and_then(Value::as_str) {
                if !agents.iter().any(|known| known == agent) {
                    agents.push(agent.to_string());
                }
            }
            if let Some(code) = step.get("exitCode").and_then(Value::as_i64) {
                exit_codes.push(code as i32);
                if code != 0 {
                    success = Some(false);
                } else if success.is_none() {
                    success = Some(true);
                }
            }
            if step.get("status").and_then(Value::as_str) == Some("failed") {
                success = Some(false);
            }
        }
        for (index, step) in steps.iter().enumerate() {
            observation.model_children.push(
                crate::subagents::normalize_snapshot_item(
                    step,
                    index,
                    crate::subagents::SOURCE_UPSTREAM_STATUS,
                ),
            );
        }
    }
    if let Some(results) = value.get("results").and_then(Value::as_array) {
        for (index, item) in results.iter().enumerate() {
            observation.model_children.push(
                crate::subagents::normalize_snapshot_item(
                    item,
                    index,
                    crate::subagents::SOURCE_UPSTREAM_STATUS,
                ),
            );
        }
    }
    state = adjust_state(state, success);
    merge_agents(&mut observation.agents, agents);
    merge_exit_codes(&mut observation.exit_codes, exit_codes);
    if state.is_terminal() {
        observation.success = success.or(if state == NativeRunState::Completed {
            Some(true)
        } else {
            Some(false)
        });
        *snapshot_state = Some(state);
        *snapshot_success = observation.success;
    } else {
        *snapshot_state = Some(state);
        *snapshot_success = None;
        if state == NativeRunState::Unknown {
            // Keep the raw state for diagnostics.
            observation.status_raw_state = raw_state;
        }
    }
}

fn effective_state(binding: &NativeRunBinding, observation: &UpstreamObservation) -> NativeRunState {
    match binding.state {
        NativeRunState::Interrupted => NativeRunState::Interrupted,
        NativeRunState::TimedOut => NativeRunState::TimedOut,
        NativeRunState::Cancelled => NativeRunState::Cancelled,
        NativeRunState::Completed | NativeRunState::Failed => binding.state,
        _ => {
            if observation.authoritative_state.is_terminal() {
                observation.authoritative_state
            } else if observation.authoritative_state == NativeRunState::Running {
                NativeRunState::Running
            } else {
                binding.state
            }
        }
    }
}

/// Observe a run and update its binding monotonically. A binding marked
/// interrupted/timed out/cancelled never upgrades itself back; a late terminal
/// observation after an interruption is recorded as a conflict but does not
/// flip state or trigger a wake.
pub fn observe_and_update(
    data_dir: &Path,
    run_id: &str,
    now_ms: u64,
) -> Result<(NativeRunBinding, UpstreamObservation), String> {
    let binding = load_binding(data_dir, run_id)?;
    let mut observation = observe_run(data_dir, &binding, now_ms)?;
    let mut updated = binding.clone();
    let terminal_obs = observation.authoritative_state.is_terminal();
    match updated.state {
        NativeRunState::Interrupted | NativeRunState::TimedOut | NativeRunState::Cancelled => {
            if terminal_obs
                && observation.authoritative_state != NativeRunState::Interrupted
                && updated.state == NativeRunState::Interrupted
            {
                observation.conflicts.push(format!(
                    "late terminal observation {} after the run was marked interrupted; requires explicit user action",
                    observation.authoritative_state.as_str()
                ));
            }
        }
        NativeRunState::Completed | NativeRunState::Failed => {
            // Already terminal from an earlier host observation; never downgrade.
        }
        _ => {
            if terminal_obs {
                updated.state = observation.authoritative_state;
                updated.state_reason = Some(format!(
                    "observed terminal state from {}",
                    observation.authority_source
                ));
                if updated.state == NativeRunState::Interrupted {
                    updated.requires_user_action = true;
                }
            } else if observation.authoritative_state == NativeRunState::Running {
                updated.state = NativeRunState::Running;
                updated.state_reason = Some(format!(
                    "observed running state from {}",
                    observation.authority_source
                ));
            }
        }
    }
    updated.last_observed_at_ms = Some(now_ms);
    updated.updated_at_ms = now_ms;
    if updated.upstream_session_id.is_none() && updated.mode == NativeRunMode::Async {
        if let Ok(Some(status)) = run_status_snapshot(data_dir, &updated) {
            if let Some(session_id) = status.get("sessionId").and_then(Value::as_str) {
                let allowed = if upstream_session_is_path(session_id) {
                    let (_, root) = native_subagents::roots(data_dir).map(|(_, root)| ((), root))?;
                    path_is_isolated(&root, session_id)
                } else {
                    true
                };
                if allowed && validate_upstream_session_id(session_id).is_ok() {
                    updated.upstream_session_id = Some(session_id.to_string());
                }
            }
        }
    }
    save_binding(data_dir, &updated)?;
    if crate::subagents::load_model_evidence(data_dir, &updated.run_id)?.is_some() {
        let session_files: Vec<(usize, Option<String>)> = observation
            .model_children
            .iter()
            .filter_map(|child| {
                child
                    .session_file
                    .clone()
                    .map(|path| (child.index, Some(path)))
            })
            .collect();
        refresh_model_evidence(data_dir, &updated, Some(&observation), &session_files, now_ms)?;
    }
    Ok((updated, observation))
}

/// Apply a real foreground (`async:false`) tool receipt to its sync binding.
/// Foreground runs never outlive their parent turn and never produce a host
/// wake; the receipt is the terminal evidence.
pub fn apply_foreground_receipt(
    data_dir: &Path,
    run_id: &str,
    receipt: &SubagentToolEvent,
    now_ms: u64,
) -> Result<NativeRunBinding, String> {
    if receipt.kind != ToolEventKind::End {
        return Err("foreground binding needs the terminal tool_execution_end receipt".to_string());
    }
    update_binding(data_dir, run_id, now_ms, |binding| {
        if binding.mode != NativeRunMode::Sync {
            binding.state = NativeRunState::Failed;
            binding.state_reason =
                Some("internal: foreground receipt applied to a non-sync binding".to_string());
            return;
        }
        let failed = receipt.is_error == Some(true)
            || receipt.timed_out
            || receipt.cancelled
            || receipt.results_success == Some(false)
            || receipt.exit_codes.iter().any(|code| *code != 0);
        binding.state = if receipt.timed_out {
            NativeRunState::TimedOut
        } else if receipt.cancelled {
            NativeRunState::Cancelled
        } else if failed {
            NativeRunState::Failed
        } else {
            NativeRunState::Completed
        };
        let mut reason = format!(
            "foreground receipt: isError={:?}, timedOut={}, cancelled={}, exitCodes={:?}",
            receipt.is_error, receipt.timed_out, receipt.cancelled, receipt.exit_codes
        );
        if binding.agents.is_empty() && !receipt.agents.is_empty() {
            binding.agents = receipt.agents.clone();
        }
        if !receipt.agents.is_empty() && binding.agents != receipt.agents {
            // Keep requested agents (validated roles); the receipt agents are a
            // second view for PI-SUBAGENT-05 normalization.
            reason.push_str(&format!(", receiptAgents={:?}", receipt.agents));
        }
        binding.state_reason = Some(reason);
        binding.last_observed_at_ms = Some(now_ms);
    })
}

// ---------------------------------------------------------------------------
// Adapter event ingestion -> lifecycle binding + layered model evidence
// (PI-SUBAGENT-05)
// ---------------------------------------------------------------------------

/// Refresh the persisted model/thinking evidence for one bound run from the
/// bounded observation snapshot, the incremental `events.jsonl` tail and any
/// child `session.jsonl` files inside the isolated native root. Reads are capped
/// at [`crate::subagents::MAX_EVIDENCE_SCAN_BYTES`] per file per tick and only
/// new bytes after the stored offsets; no prompt, child output or thinking text
/// is stored.
pub fn refresh_model_evidence(
    data_dir: &Path,
    binding: &NativeRunBinding,
    observation: Option<&UpstreamObservation>,
    extra_session_files: &[(usize, Option<String>)],
    now_ms: u64,
) -> Result<Option<crate::subagents::ModelEvidenceDocument>, String> {
    let Some(mut document) =
        crate::subagents::load_model_evidence(data_dir, &binding.run_id)?
    else {
        return Ok(None);
    };
    let late = matches!(
        binding.state,
        NativeRunState::Interrupted | NativeRunState::TimedOut | NativeRunState::Cancelled
    ) && observation.is_some_and(|obs| {
        obs.authoritative_state.is_terminal() && obs.authoritative_state != binding.state
    });
    fn push_doc_conflict(
        document: &mut crate::subagents::ModelEvidenceDocument,
        message: String,
    ) {
        if !document.conflicts.iter().any(|existing| existing == &message) {
            document.conflicts.push(message);
        }
    }
    if let Some(obs) = observation {
        if !obs.model_children.is_empty() || !obs.conflicts.is_empty() {
            let mode = match binding.mode {
                NativeRunMode::Sync => crate::subagents::NormalizedMode::Sync,
                NativeRunMode::Async => crate::subagents::NormalizedMode::Async,
            };
            let operation = match binding.operation {
                NativeRunOperation::Single => crate::subagents::NormalizedOperation::Single,
                NativeRunOperation::Parallel => crate::subagents::NormalizedOperation::Parallel,
                NativeRunOperation::Chain => crate::subagents::NormalizedOperation::Chain,
            };
            let capabilities = progress_capabilities(data_dir);
            let mut outcome = crate::subagents::NormalizedToolOutcome {
                kind: "snapshot".to_string(),
                mode: Some(mode),
                mode_source: Some("binding".to_string()),
                operation: Some(operation),
                identity: crate::subagents::RunIdentity {
                    run_id: Some(binding.run_id.clone()),
                    ..crate::subagents::RunIdentity::default()
                },
                children: obs.model_children.clone(),
                conflicts: obs.conflicts.clone(),
                ..crate::subagents::NormalizedToolOutcome::default()
            };
            let (enabled, max_children, max_recent) = if capabilities.streaming_progress {
                (
                    true,
                    capabilities.limits.streaming_max_children as usize,
                    capabilities.limits.streaming_max_recent_tools as usize,
                )
            } else {
                (false, 0, 0)
            };
            crate::subagents::apply_progress_capability_limits(
                &mut outcome,
                enabled,
                max_children,
                max_recent,
            );
            document.apply_outcome(&outcome, now_ms, late);
        }
    }
    // Incremental async events scan (child assistant metadata only).
    let mut async_events_present = false;
    if let Ok(Some(artifacts)) = run_artifact_paths(data_dir, binding) {
        async_events_present = binding.mode == NativeRunMode::Async && artifacts.events.is_file();
        let offset = document.offsets.events_bytes.unwrap_or(0);
        let (rows, new_offset, truncated) = crate::subagents::scan_events_for_child_assistant(
            &artifacts.events,
            &binding.run_id,
            offset,
        )?;
        document.offsets.events_bytes = Some(new_offset);
        if truncated {
            push_doc_conflict(
                &mut document,
                "events.jsonl evidence scan hit the bounded chunk limit; remaining bytes will be read incrementally"
                    .to_string(),
            );
        }
        for row in rows {
            let existing_count = document
                .children
                .iter()
                .find(|child| child.index == row.step_index)
                .map(|child| {
                    child
                        .observed_assistant
                        .iter()
                        .filter(|item| item.source == crate::subagents::SOURCE_CHILD_ASSISTANT)
                        .count()
                })
                .unwrap_or(0) as u64;
            let observation_row = crate::subagents::AssistantModelObservation {
                provider: row.provider,
                model: row.model,
                thinking: row.thinking,
                assistant_turn: existing_count + 1,
                source: crate::subagents::SOURCE_CHILD_ASSISTANT.to_string(),
                observed_at_ms: None,
                first_observed: false,
            };
            document.record_child_assistant_at(
                row.step_index,
                row.agent.as_deref(),
                observation_row,
                now_ms,
                late,
            );
        }
    }
    // Child session files: only inside the isolated native root, regular files,
    // scanned incrementally by digest-keyed offset.
    let (_, isolated_root) = native_subagents::roots(data_dir)?;
    let mut session_files: Vec<(usize, Option<String>, String)> = Vec::new();
    for child in observation
        .map(|obs| obs.model_children.as_slice())
        .unwrap_or(&[])
    {
        if let Some(path) = &child.session_file {
            session_files.push((child.index, child.agent.clone(), path.clone()));
        }
    }
    for (index, path) in extra_session_files {
        if let Some(path) = path {
            session_files.push((*index, None, path.clone()));
        }
    }
    if async_events_present {
        // Async `events.jsonl` is run-attributed and bounded; scanning the
        // child's raw session file as well would duplicate every assistant
        // observation, so only fall back to session files when no events file
        // exists (or for foreground sync receipts).
        session_files.clear();
    }
    let mut seen: BTreeSet<(usize, String)> = BTreeSet::new();
    for (index, agent, raw) in session_files {
        if !seen.insert((index, raw.clone())) {
            continue;
        }
        let path = Path::new(&raw);
        if !path.is_absolute() || !path.exists() {
            continue;
        }
        if !native_subagents::path_is_isolated(&isolated_root, &raw) {
            push_doc_conflict(
                &mut document,
                format!(
                    "child {index} session file is outside the isolated native root; evidence scan refused"
                ),
            );
            continue;
        }
        let metadata = match std::fs::metadata(path) {
            Ok(metadata) if metadata.is_file() => metadata,
            _ => continue,
        };
        if metadata.len() > 0 {
            // `path_is_isolated` already canonicalized the existing path; the
            // scan itself remains bounded by `MAX_EVIDENCE_SCAN_BYTES`.
        }
        let key = sha256_hex(raw.as_bytes());
        let offset = *document.offsets.session_files.get(&key).unwrap_or(&0);
        let existing_count = document
            .children
            .iter()
            .find(|child| child.index == index)
            .map(|child| {
                child
                    .observed_assistant
                    .iter()
                    .filter(|item| item.source == crate::subagents::SOURCE_CHILD_SESSION)
                    .count()
            })
            .unwrap_or(0) as u64;
        let (rows, new_offset, truncated) = crate::subagents::scan_session_for_child_assistant(
            path,
            offset,
            existing_count,
        )?;
        document.offsets.session_files.insert(key, new_offset);
        if truncated {
            push_doc_conflict(
                &mut document,
                format!(
                    "child {index} session evidence scan hit the bounded chunk limit; remaining bytes will be read incrementally"
                ),
            );
        }
        for (turn, row) in rows {
            let observation_row = crate::subagents::AssistantModelObservation {
                provider: row.provider,
                model: row.model,
                thinking: row.thinking,
                assistant_turn: turn,
                source: crate::subagents::SOURCE_CHILD_SESSION.to_string(),
                observed_at_ms: None,
                first_observed: false,
            };
            document.record_child_assistant_at(
                index,
                agent.as_deref().or(row.agent.as_deref()),
                observation_row,
                now_ms,
                late,
            );
        }
    }
    document.refresh_status();
    crate::subagents::save_model_evidence(data_dir, &document)?;
    Ok(Some(document))
}

/// Context the host supplies to the native event projector. The model catalog
/// is the host catalog; it is only used to validate explicit requests before
/// a binding/spawn and never supplies a reported model value.
#[derive(Debug, Clone, Default)]
pub struct NativeProjectionContext {
    pub cwd: String,
    pub parent_model: Option<(String, String)>,
    pub catalog: Vec<crate::subagents::ModelCatalogEntry>,
    pub parent: Option<ProcessIdentity>,
    pub host_deadline_cap_ms: Option<u64>,
}

impl NativeProjectionContext {
    #[must_use]
    pub fn new(cwd: &str) -> Self {
        Self {
            cwd: cwd.to_string(),
            ..Self::default()
        }
    }
}

/// One bounded streamed progress snapshot for one child (PI-SUBAGENT-07).
/// Kept separate from model/thinking evidence and never includes prompt, child
/// output, tool arguments or thinking text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeProgressView {
    pub index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    pub status: String,
    pub progress: crate::subagents::ChildProgress,
}

/// One outcome from projecting a normalized adapter record into the host
/// lifecycle/evidence layer.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeProjection {
    /// `request_recorded` | `observed` | `binding_created` | `binding_rejected`
    /// | `rejected` | `unbound` | `notify` | `late_notify` | `ignored`.
    pub kind: String,
    pub run_id: Option<String>,
    pub tool_call_id: Option<String>,
    pub binding: Option<NativeRunBinding>,
    pub evidence: Option<crate::subagents::ModelEvidenceDocument>,
    pub observation: Option<UpstreamObservation>,
    pub reason: Option<String>,
    pub late: bool,
    /// Bounded streamed progress views (only with the opt-in switch).
    pub progress: Option<Vec<NativeProgressView>>,
}

impl NativeProjection {
    fn simple(kind: &str, reason: Option<String>) -> Self {
        Self {
            kind: kind.to_string(),
            run_id: None,
            tool_call_id: None,
            binding: None,
            evidence: None,
            observation: None,
            reason,
            late: false,
            progress: None,
        }
    }
}

fn progress_capabilities(data_dir: &Path) -> crate::native_capabilities::AdvancedCapabilitiesConfig {
    crate::native_capabilities::advanced_capabilities(data_dir)
        .unwrap_or_default()
}

fn progress_views(
    outcome: &crate::subagents::NormalizedToolOutcome,
    capabilities: &crate::native_capabilities::AdvancedCapabilitiesConfig,
) -> Vec<NativeProgressView> {
    if !capabilities.streaming_progress {
        return Vec::new();
    }
    let max_children = capabilities.limits.streaming_max_children as usize;
    outcome
        .children
        .iter()
        .filter(|child| child.index < max_children)
        .filter_map(|child| {
            child.progress.as_ref().map(|progress| NativeProgressView {
                index: child.index,
                agent: child.agent.clone(),
                status: child.status.clone(),
                progress: progress.clone(),
            })
        })
        .collect()
}

fn prepare_outcome_for_progress(
    outcome: &crate::subagents::NormalizedToolOutcome,
    capabilities: &crate::native_capabilities::AdvancedCapabilitiesConfig,
) -> crate::subagents::NormalizedToolOutcome {
    let mut stored = outcome.clone();
    let (enabled, max_children, max_recent) = if capabilities.streaming_progress {
        (
            true,
            capabilities.limits.streaming_max_children as usize,
            capabilities.limits.streaming_max_recent_tools as usize,
        )
    } else {
        (false, 0, 0)
    };
    crate::subagents::apply_progress_capability_limits(
        &mut stored,
        enabled,
        max_children,
        max_recent,
    );
    stored
}

#[derive(Debug, Clone)]
struct PendingLaunch {
    owner_session: String,
    request: crate::subagents::NormalizedRequest,
    cwd: String,
    created_at_ms: u64,
    updates: Vec<(crate::subagents::NormalizedToolOutcome, u64)>,
}

/// Host-side projector that turns a stream of real RPC records (tool start,
/// progress, receipt/end, `subagent-notify`) into durable lifecycle bindings
/// and layered model/thinking evidence. It never launches Pi itself; native
/// chat execution stays fail-closed pending PI-SUBAGENT-06.
#[derive(Debug, Default)]
pub struct NativeEventProjector {
    pending: HashMap<String, PendingLaunch>,
}

impl NativeEventProjector {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of tool calls currently awaiting their terminal receipt.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    fn validate_request(
        request: &crate::subagents::NormalizedRequest,
        context: &NativeProjectionContext,
    ) -> Result<(), String> {
        let children: Vec<(Option<String>, crate::subagents::ModelValue, crate::subagents::ModelValue)> =
            if request.children.is_empty() {
                vec![(
                    None,
                    request.requested_model.clone(),
                    request.requested_thinking.clone(),
                )]
            } else {
                request
                    .children
                    .iter()
                    .map(|child| {
                        (
                            child.agent.clone(),
                            child.requested_model.clone(),
                            child.requested_thinking.clone(),
                        )
                    })
                    .collect()
            };
        for (agent, model, thinking) in children {
            crate::subagents::validate_requested_model(
                &model,
                &thinking,
                context.parent_model.as_ref(),
                &context.catalog,
            )
            .map_err(|error| {
                if let Some(agent) = agent {
                    format!("{agent}: {error}")
                } else {
                    error
                }
            })?;
        }
        Ok(())
    }

    /// Project one raw RPC record. Returns projections for every bound/observed
    /// run in the record (a notify message can carry several runs and always
    /// parses both `message_start` and `message_end`; the delivery ledger keeps
    /// duplicates and races idempotent).
    pub fn project(
        &mut self,
        data_dir: &Path,
        owner_session: &str,
        record: &Value,
        context: &NativeProjectionContext,
        now_ms: u64,
    ) -> Result<Vec<NativeProjection>, String> {
        match record.get("type").and_then(Value::as_str).unwrap_or("") {
            "tool_execution_start" => {
                let tool = record.get("toolName").and_then(Value::as_str).unwrap_or("");
                if !crate::subagents::is_subagent_tool_name(tool) {
                    return Ok(vec![NativeProjection::simple("ignored", None)]);
                }
                let args = record.get("args").cloned().unwrap_or(Value::Null);
                let request = crate::subagents::normalize_request(&args);
                if let Err(reason) = Self::validate_request(&request, context) {
                    return Ok(vec![NativeProjection::simple("rejected", Some(reason))]);
                }
                let tool_call_id = record
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .unwrap_or("subagent")
                    .to_string();
                let cwd = if request.cwd.as_deref().is_some_and(|cwd| !cwd.trim().is_empty()) {
                    request.cwd.clone().unwrap_or_default()
                } else {
                    context.cwd.clone()
                };
                self.pending.insert(
                    tool_call_id.clone(),
                    PendingLaunch {
                        owner_session: owner_session.to_string(),
                        request,
                        cwd,
                        created_at_ms: now_ms,
                        updates: Vec::new(),
                    },
                );
                Ok(vec![NativeProjection {
                    kind: "request_recorded".to_string(),
                    tool_call_id: Some(tool_call_id),
                    ..NativeProjection::simple("request_recorded", None)
                }])
            }
            "tool_execution_update" => {
                let Some(outcome) = crate::subagents::normalize_tool_outcome(record) else {
                    return Ok(vec![NativeProjection::simple("ignored", None)]);
                };
                let capabilities = progress_capabilities(data_dir);
                let stored = prepare_outcome_for_progress(&outcome, &capabilities);
                let views = progress_views(&stored, &capabilities);
                let tool_call_id = record
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| outcome.identity.tool_call_id.clone());
                if let Some(key) = tool_call_id.as_deref()
                    && let Some(pending) = self.pending.get_mut(key)
                {
                    pending.updates.push((stored, now_ms));
                    let recorded = NativeProjection {
                        kind: "request_recorded".to_string(),
                        tool_call_id: tool_call_id.clone(),
                        ..NativeProjection::simple("request_recorded", None)
                    };
                    if views.is_empty() {
                        return Ok(vec![recorded]);
                    }
                    return Ok(vec![
                        recorded,
                        NativeProjection {
                            kind: "progress".to_string(),
                            tool_call_id: tool_call_id.clone(),
                            progress: Some(views),
                            ..NativeProjection::simple("progress", None)
                        },
                    ]);
                }
                if let Some(run_id) = outcome.identity.run_id.clone() {
                    let late = load_binding(data_dir, &run_id).is_ok_and(|binding| {
                        matches!(
                            binding.state,
                            NativeRunState::Interrupted
                                | NativeRunState::TimedOut
                                | NativeRunState::Cancelled
                        )
                    });
                    let evidence = crate::subagents::record_evidence_outcome(
                        data_dir,
                        &run_id,
                        &stored,
                        now_ms,
                        late,
                    )?;
                    return Ok(vec![NativeProjection {
                        kind: "observed".to_string(),
                        run_id: Some(run_id),
                        tool_call_id,
                        evidence,
                        late,
                        progress: (!views.is_empty()).then_some(views),
                        ..NativeProjection::simple("observed", None)
                    }]);
                }
                Ok(vec![NativeProjection {
                    kind: "unbound".to_string(),
                    tool_call_id,
                    reason: Some("progress update for an unknown tool call".to_string()),
                    ..NativeProjection::simple("unbound", None)
                }])
            }
            "tool_execution_end" => {
                let Some(outcome) = crate::subagents::normalize_tool_outcome(record) else {
                    return Ok(vec![NativeProjection::simple("ignored", None)]);
                };
                let capabilities = progress_capabilities(data_dir);
                let stored = prepare_outcome_for_progress(&outcome, &capabilities);
                let views = progress_views(&stored, &capabilities);
                let mut projection = self.project_end(
                    data_dir,
                    owner_session,
                    record,
                    &stored,
                    context,
                    now_ms,
                )?;
                if !views.is_empty() {
                    projection.progress = Some(views);
                }
                Ok(vec![projection])
            }
            "message_start" | "message_end" => {
                let runs = crate::subagents::normalize_notify_record(record);
                if runs.is_empty() {
                    return Ok(Vec::new());
                }
                let mut projections = Vec::new();
                for run in runs {
                    projections.push(self.project_notify(
                        data_dir,
                        owner_session,
                        record,
                        &run,
                        now_ms,
                    )?);
                }
                Ok(projections)
            }
            _ => Ok(Vec::new()),
        }
    }

    fn project_notify(
        &self,
        data_dir: &Path,
        owner_session: &str,
        _record: &Value,
        run: &crate::subagents::NormalizedNotifyRun,
        now_ms: u64,
    ) -> Result<NativeProjection, String> {
        let binding = match load_binding(data_dir, &run.run_id) {
            Ok(binding) => binding,
            Err(_) => {
                return Ok(NativeProjection {
                    kind: "unbound".to_string(),
                    run_id: Some(run.run_id.clone()),
                    reason: Some(format!(
                        "subagent-notify for run {} has no host binding",
                        run.run_id
                    )),
                    ..NativeProjection::simple("unbound", None)
                });
            }
        };
        if binding.owner_session != owner_session {
            return Ok(NativeProjection {
                kind: "rejected".to_string(),
                run_id: Some(run.run_id.clone()),
                reason: Some("subagent-notify owner session does not match the host binding".to_string()),
                ..NativeProjection::simple("rejected", None)
            });
        }
        let mut late = matches!(
            binding.state,
            NativeRunState::Interrupted | NativeRunState::TimedOut | NativeRunState::Cancelled
        );
        if !late {
            let _ = observe_and_update(data_dir, &run.run_id, now_ms);
        }
        let binding = load_binding(data_dir, &run.run_id).unwrap_or(binding);
        if matches!(
            binding.state,
            NativeRunState::Interrupted | NativeRunState::TimedOut | NativeRunState::Cancelled
        ) {
            late = true;
        }
        if late {
            if let Some(mut document) = crate::subagents::load_model_evidence(data_dir, &run.run_id)? {
                let message = format!(
                    "late subagent-notify (status {}) for run {} which is {}; no delivery claim made",
                    run.status,
                    run.run_id,
                    binding.state.as_str()
                );
                if !document.late_observations.iter().any(|item| item == &message) {
                    document.late_observations.push(message.clone());
                }
                if !document.conflicts.iter().any(|item| item == &message) {
                    document.conflicts.push(message.clone());
                }
                document.refresh_status();
                crate::subagents::save_model_evidence(data_dir, &document)?;
            }
            return Ok(NativeProjection {
                kind: "late_notify".to_string(),
                run_id: Some(run.run_id.clone()),
                binding: Some(binding),
                evidence: crate::subagents::load_model_evidence(data_dir, &run.run_id)?,
                late: true,
                reason: Some("run is interrupted/timed out/cancelled; late completion hint recorded without delivery".to_string()),
                ..NativeProjection::simple("late_notify", None)
            });
        }
        let notify_outcome = record_native_notify(data_dir, &run.run_id, now_ms)?;
        // A completion hint that contradicts the bound/observed state is
        // visible as a conflict instead of flipping state or delivery.
        if let Some(mut document) = crate::subagents::load_model_evidence(data_dir, &run.run_id)? {
            let mismatch = match (run.status.as_str(), binding.state) {
                ("completed", state) if !matches!(state, NativeRunState::Completed | NativeRunState::Running | NativeRunState::Pending) => true,
                ("failed", state) if matches!(state, NativeRunState::Completed) => true,
                ("interrupted", state) if matches!(state, NativeRunState::Completed) => true,
                _ => false,
            };
            if mismatch {
                let message = format!(
                    "subagent-notify status {} differs from binding state {}",
                    run.status,
                    binding.state.as_str()
                );
                if !document.conflicts.iter().any(|item| item == &message) {
                    document.conflicts.push(message);
                }
                document.refresh_status();
                crate::subagents::save_model_evidence(data_dir, &document)?;
            }
        }
        let evidence = crate::subagents::load_model_evidence(data_dir, &run.run_id)?;
        let delivery_state = match &notify_outcome {
            NativeNotifyOutcome::Claimed(record) => record.state,
            NativeNotifyOutcome::AlreadyDelivered(Some(record)) => record.state,
            _ => binding.state,
        };
        let mut projection = NativeProjection {
            kind: "notify".to_string(),
            run_id: Some(run.run_id.clone()),
            tool_call_id: None,
            binding: Some(load_binding(data_dir, &run.run_id).unwrap_or(binding)),
            evidence,
            observation: None,
            late: false,
            progress: None,
            reason: Some(format!(
                "subagent-notify status={} delivery_state={}",
                run.status,
                delivery_state.as_str()
            )),
        };
        projection.reason = Some(format!("subagent-notify status={}", run.status));
        Ok(projection)
    }

    fn project_end(
        &mut self,
        data_dir: &Path,
        owner_session: &str,
        record: &Value,
        outcome: &crate::subagents::NormalizedToolOutcome,
        context: &NativeProjectionContext,
        now_ms: u64,
    ) -> Result<NativeProjection, String> {
        let tool_call_id = record
            .get("toolCallId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| outcome.identity.tool_call_id.clone());
        let pending = tool_call_id
            .as_deref()
            .and_then(|key| self.pending.remove(key));
        let run_id = outcome
            .identity
            .run_id
            .clone()
            .or_else(|| outcome.identity.async_id.clone())
            .or_else(|| {
                if outcome.legacy || outcome.mode == Some(crate::subagents::NormalizedMode::Sync) {
                    tool_call_id.clone()
                } else {
                    None
                }
            });
        let Some(run_id) = run_id else {
            return Ok(NativeProjection {
                kind: "unbound".to_string(),
                tool_call_id,
                reason: Some("receipt did not carry a path-safe run id".to_string()),
                ..NativeProjection::simple("unbound", None)
            });
        };
        let request = if let Some(pending) = &pending {
            pending.request.clone()
        } else {
            crate::subagents::NormalizedRequest {
                mode: outcome.mode.unwrap_or_default(),
                operation: outcome.operation.unwrap_or_default(),
                requested_model: outcome
                    .children
                    .first()
                    .and_then(|child| child.requested_model.clone())
                    .unwrap_or_default(),
                requested_thinking: outcome
                    .children
                    .first()
                    .and_then(|child| child.requested_thinking.clone())
                    .unwrap_or_default(),
                timeout_ms: outcome.timeout_ms,
                ..crate::subagents::NormalizedRequest::default()
            }
        };
        if let Err(reason) = Self::validate_request(&request, context) {
            return Ok(NativeProjection {
                kind: "rejected".to_string(),
                run_id: Some(run_id),
                tool_call_id,
                reason: Some(reason),
                ..NativeProjection::simple("rejected", None)
            });
        }
        if let Some(pending) = &pending
            && pending.owner_session != owner_session
        {
            return Ok(NativeProjection {
                kind: "rejected".to_string(),
                run_id: Some(run_id),
                tool_call_id,
                reason: Some("receipt owner session does not match the pending launch".to_string()),
                ..NativeProjection::simple("rejected", None)
            });
        }
        let chosen_mode = if request.mode != crate::subagents::NormalizedMode::Unspecified {
            Some(request.mode)
        } else {
            outcome.mode
        };
        if let (Some(requested), Some(receipt)) = (chosen_mode, outcome.mode)
            && request.mode != crate::subagents::NormalizedMode::Unspecified
            && requested != receipt
        {
            let mut evidence = crate::subagents::open_or_create_evidence(
                data_dir,
                &run_id,
                owner_session,
                &outcome.identity,
                &request,
                now_ms,
                false,
            )?;
            let message = format!(
                "mode conflict: requested {} but receipt reports {} ({:?})",
                requested.as_str(),
                receipt.as_str(),
                outcome.mode_source
            );
            if !evidence.conflicts.iter().any(|item| item == &message) {
                evidence.conflicts.push(message.clone());
            }
            evidence.refresh_status();
            crate::subagents::save_model_evidence(data_dir, &evidence)?;
            return Ok(NativeProjection {
                kind: "rejected".to_string(),
                run_id: Some(run_id),
                tool_call_id,
                evidence: Some(evidence),
                reason: Some(message),
                ..NativeProjection::simple("rejected", None)
            });
        }
        let Some(mode) = chosen_mode else {
            return Ok(NativeProjection {
                kind: "unbound".to_string(),
                run_id: Some(run_id),
                tool_call_id,
                reason: Some("explicit sync/async mode was missing from both request and receipt".to_string()),
                ..NativeProjection::simple("unbound", None)
            });
        };
        let native_mode = match mode {
            crate::subagents::NormalizedMode::Sync => NativeRunMode::Sync,
            crate::subagents::NormalizedMode::Async => NativeRunMode::Async,
            crate::subagents::NormalizedMode::Unspecified => unreachable!("mode checked above"),
        };
        let operation = match request.operation {
            crate::subagents::NormalizedOperation::Single => NativeRunOperation::Single,
            crate::subagents::NormalizedOperation::Parallel => NativeRunOperation::Parallel,
            crate::subagents::NormalizedOperation::Chain => NativeRunOperation::Chain,
            other => match outcome.operation {
                Some(crate::subagents::NormalizedOperation::Single) => NativeRunOperation::Single,
                Some(crate::subagents::NormalizedOperation::Parallel) => NativeRunOperation::Parallel,
                Some(crate::subagents::NormalizedOperation::Chain) => NativeRunOperation::Chain,
                _ => {
                    let mut evidence = crate::subagents::open_or_create_evidence(
                        data_dir,
                        &run_id,
                        owner_session,
                        &outcome.identity,
                        &request,
                        now_ms,
                        false,
                    )?;
                    let message = format!(
                        "execution shape {other:?} is not bound by the host lifecycle (workflow/composite async stays blocked)"
                    );
                    if !evidence.conflicts.iter().any(|item| item == &message) {
                        evidence.conflicts.push(message.clone());
                    }
                    evidence.refresh_status();
                    crate::subagents::save_model_evidence(data_dir, &evidence)?;
                    return Ok(NativeProjection {
                        kind: "binding_rejected".to_string(),
                        run_id: Some(run_id),
                        tool_call_id,
                        evidence: Some(evidence),
                        reason: Some(message),
                        ..NativeProjection::simple("binding_rejected", None)
                    });
                }
            },
        };
        let mut agents: Vec<String> = request
            .children
            .iter()
            .filter_map(|child| child.agent.clone())
            .filter(|agent| !agent.trim().is_empty())
            .collect();
        if agents.is_empty() {
            agents = outcome
                .children
                .iter()
                .filter_map(|child| child.agent.clone())
                .filter(|agent| !agent.trim().is_empty())
                .collect();
        }
        if agents.is_empty() {
            return Ok(NativeProjection {
                kind: "binding_rejected".to_string(),
                run_id: Some(run_id),
                tool_call_id,
                reason: Some("receipt did not identify an agent role".to_string()),
                ..NativeProjection::simple("binding_rejected", None)
            });
        }
        let existing_binding = load_binding(data_dir, &run_id).ok();
        let existing_late = existing_binding.as_ref().is_some_and(|binding| {
            matches!(
                binding.state,
                NativeRunState::Interrupted | NativeRunState::TimedOut | NativeRunState::Cancelled
            )
        });
        let mut identity = outcome.identity.clone();
        identity.run_id = Some(run_id.clone());
        let mut document = crate::subagents::open_or_create_evidence(
            data_dir,
            &run_id,
            owner_session,
            &identity,
            &request,
            now_ms,
            existing_late,
        )?;
        if let Some(pending) = &pending {
            for (update, update_ms) in &pending.updates {
                document.apply_outcome(update, *update_ms, false);
            }
        }
        document.apply_outcome(outcome, now_ms, existing_late);
        document.refresh_status();
        crate::subagents::save_model_evidence(data_dir, &document)?;

        let first_child = request.children.first();
        let requested_model = first_child
            .and_then(|child| child.requested_model.value.clone())
            .or_else(|| {
                outcome
                    .children
                    .first()
                    .and_then(|child| child.requested_model.as_ref())
                    .and_then(|model| model.value.clone())
            });
        let requested_thinking = first_child
            .and_then(|child| child.requested_thinking.value.clone())
            .or_else(|| {
                outcome
                    .children
                    .first()
                    .and_then(|child| child.requested_thinking.as_ref())
                    .and_then(|value| value.value.clone())
            });
        let cwd = if request.cwd.as_deref().is_some_and(|cwd| !cwd.trim().is_empty()) {
            request.cwd.clone().unwrap_or_default()
        } else if pending
            .as_ref()
            .is_some_and(|pending| !pending.cwd.trim().is_empty())
        {
            pending.as_ref().map(|pending| pending.cwd.clone()).unwrap_or_default()
        } else {
            context.cwd.clone()
        };
        if cwd.trim().is_empty() {
            return Ok(NativeProjection {
                kind: "binding_rejected".to_string(),
                run_id: Some(run_id),
                tool_call_id,
                evidence: Some(document),
                reason: Some("native run requires a non-empty cwd".to_string()),
                ..NativeProjection::simple("binding_rejected", None)
            });
        }
        let timeout_ms = request.timeout_ms.or(outcome.timeout_ms);
        let draft = NativeRunDraft {
            run_id: run_id.clone(),
            owner_session: owner_session.to_string(),
            mode: native_mode,
            operation,
            agents: agents.clone(),
            requested_model,
            requested_thinking,
            requested_timeout_ms: timeout_ms,
            cwd,
            label: request.label.clone(),
            task_digest: request.task_digest.clone(),
            async_dir: outcome.identity.async_dir.clone(),
            parent: context.parent.clone(),
            created_at_ms: pending
                .as_ref()
                .map_or(now_ms, |pending| pending.created_at_ms),
            host_deadline_cap_ms: context.host_deadline_cap_ms,
        };
        let created_binding = existing_binding.is_none();
        let mut binding = if let Some(existing) = existing_binding {
            if existing.owner_session != owner_session {
                return Ok(NativeProjection {
                    kind: "rejected".to_string(),
                    run_id: Some(run_id),
                    tool_call_id,
                    reason: Some("receipt owner session does not match the existing binding".to_string()),
                    ..NativeProjection::simple("rejected", None)
                });
            }
            existing
        } else {
            match create_binding(data_dir, &draft) {
                Ok(binding) => binding,
                Err(reason) => {
                    document.conflicts.push(format!("binding rejected: {reason}"));
                    document.refresh_status();
                    crate::subagents::save_model_evidence(data_dir, &document)?;
                    return Ok(NativeProjection {
                        kind: "binding_rejected".to_string(),
                        run_id: Some(run_id),
                        tool_call_id,
                        evidence: Some(document),
                        reason: Some(reason),
                        ..NativeProjection::simple("binding_rejected", None)
                    });
                }
            }
        };
        let mut observation = None;
        if native_mode == NativeRunMode::Sync {
            let receipt = parse_subagent_tool_event(record).or_else(|| {
                Some(SubagentToolEvent {
                    kind: ToolEventKind::End,
                    is_error: Some(outcome.is_error),
                    run_id: Some(run_id.clone()),
                    tool_call_id: tool_call_id.clone(),
                    async_id: outcome.identity.async_id.clone(),
                    async_dir: None,
                    deadline_at_ms: outcome.deadline_at_ms,
                    timeout_ms: outcome.timeout_ms,
                    operation: Some(operation),
                    agents: agents.clone(),
                    exit_codes: outcome
                        .children
                        .iter()
                        .filter_map(|child| child.exit_code.map(|code| code as i32))
                        .collect(),
                    results_success: if outcome.children.is_empty() {
                        None
                    } else {
                        Some(outcome.children.iter().all(|child| child.status == "completed"))
                    },
                    timed_out: outcome.timed_out,
                    cancelled: outcome.cancelled || outcome.stopped || outcome.interrupted,
                    workflow_receipt_run_id_equals_tool_call_id: false,
                })
            });
            if let Some(receipt) = receipt {
                let terminal_late = matches!(
                    binding.state,
                    NativeRunState::Interrupted | NativeRunState::TimedOut | NativeRunState::Cancelled
                ) && receipt.timed_out == false
                    && receipt.cancelled == false
                    && receipt.is_error != Some(true)
                    && receipt.results_success != Some(false)
                    && receipt.exit_codes.iter().all(|code| *code == 0);
                if !terminal_late {
                    binding = apply_foreground_receipt(data_dir, &run_id, &receipt, now_ms)?;
                }
            }
            let session_files: Vec<(usize, Option<String>)> = outcome
                .children
                .iter()
                .filter_map(|child| {
                    child
                        .session_file
                        .clone()
                        .map(|path| (child.index, Some(path)))
                })
                .collect();
            if let Some(updated) = refresh_model_evidence(
                data_dir,
                &binding,
                None,
                &session_files,
                now_ms,
            )? {
                document = updated;
            }
        } else {
            if outcome.is_receipt_only && binding.state == NativeRunState::Pending {
                update_binding(data_dir, &run_id, now_ms, |binding| {
                    binding.state = NativeRunState::Running;
                    binding.state_reason = Some("async receipt observed".to_string());
                })?;
            }
            let (observed_binding, obs) = observe_and_update(data_dir, &run_id, now_ms)?;
            binding = observed_binding;
            observation = Some(obs);
            let session_files: Vec<(usize, Option<String>)> = outcome
                .children
                .iter()
                .filter_map(|child| {
                    child
                        .session_file
                        .clone()
                        .map(|path| (child.index, Some(path)))
                })
                .collect();
            if let Some(updated) = refresh_model_evidence(
                data_dir,
                &binding,
                observation.as_ref(),
                &session_files,
                now_ms,
            )? {
                document = updated;
            }
        }
        let kind = if created_binding {
            "binding_created"
        } else {
            "observed"
        };
        Ok(NativeProjection {
            kind: kind.to_string(),
            run_id: Some(run_id),
            tool_call_id,
            binding: Some(binding),
            evidence: Some(document),
            observation,
            reason: None,
            late: existing_late,
            progress: None,
        })
    }
}

// ---------------------------------------------------------------------------
// One-time delivery ledger
// ---------------------------------------------------------------------------

/// Which path owns the one completion delivery for a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryChannel {
    /// The still-alive parent Pi received the upstream `subagent-notify`.
    ParentNativeNotify,
    /// The parent is gone; the host claims the completion as a wake turn.
    HostWake,
}

impl DeliveryChannel {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ParentNativeNotify => "parent_native_notify",
            Self::HostWake => "host_wake",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryRecord {
    pub schema: u32,
    pub run_id: String,
    pub owner_session: String,
    pub mode: NativeRunMode,
    pub channel: DeliveryChannel,
    pub state: NativeRunState,
    pub claimed_at_ms: u64,
}

/// Result of an atomic one-time delivery claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryClaim {
    Claimed(DeliveryRecord),
    /// `None` means a ledger file exists but is unreadable (fail closed: never
    /// redeliver on a corrupt ledger).
    AlreadyDelivered(Option<DeliveryRecord>),
}

/// Read the delivery ledger entry for a run.
pub fn read_delivery(data_dir: &Path, run_id: &str) -> Result<Option<DeliveryRecord>, String> {
    let path = delivery_path(data_dir, run_id)?;
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let record: DeliveryRecord = serde_json::from_str(&text)
                .map_err(|error| format!("delivery ledger {} is unreadable: {error}", path.display()))?;
            if record.schema != DELIVERY_SCHEMA || record.run_id != run_id {
                return Err(format!(
                    "delivery ledger {} is malformed or belongs to another run",
                    path.display()
                ));
            }
            Ok(Some(record))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("read {}: {error}", path.display())),
    }
}

/// Atomically claim the single delivery for a run identity. The record is
/// persisted (create_new + fsync) before the caller delivers/wakes; a second
/// claim, from either channel or another owner, never returns `Claimed`.
pub fn claim_delivery(
    data_dir: &Path,
    binding: &NativeRunBinding,
    channel: DeliveryChannel,
    state: NativeRunState,
    now_ms: u64,
) -> Result<DeliveryClaim, String> {
    let path = delivery_path(data_dir, &binding.run_id)?;
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    let record = DeliveryRecord {
        schema: DELIVERY_SCHEMA,
        run_id: binding.run_id.clone(),
        owner_session: binding.owner_session.clone(),
        mode: binding.mode,
        channel,
        state,
        claimed_at_ms: now_ms,
    };
    let mut body = serde_json::to_string_pretty(&record).map_err(|error| error.to_string())?;
    body.push('\n');
    match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(mut file) => {
            file.write_all(body.as_bytes())
                .map_err(|error| format!("write delivery ledger {}: {error}", path.display()))?;
            file.sync_all()
                .map_err(|error| format!("sync delivery ledger {}: {error}", path.display()))?;
            set_private(&path)?;
            Ok(DeliveryClaim::Claimed(record))
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let existing = read_delivery(data_dir, &binding.run_id).ok().flatten();
            if let Some(existing) = &existing {
                if existing.owner_session != binding.owner_session {
                    // A different owner's delivery record still blocks any new
                    // claim, and its contents are not returned to this owner.
                    return Ok(DeliveryClaim::AlreadyDelivered(None));
                }
            }
            Ok(DeliveryClaim::AlreadyDelivered(existing))
        }
        Err(error) => Err(format!(
            "create delivery ledger {}: {error}",
            path.display()
        )),
    }
}

fn set_private(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| format!("chmod 0600 {}: {error}", path.display()))?;
    }
    let _ = path;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeNotifyOutcome {
    Claimed(DeliveryRecord),
    AlreadyDelivered(Option<DeliveryRecord>),
    UnknownRun,
}

/// Record a real `subagent-notify` hint for one run. Only a bound run can be
/// recorded; the first claim (native notify or host wake) wins forever.
pub fn record_native_notify(
    data_dir: &Path,
    run_id: &str,
    now_ms: u64,
) -> Result<NativeNotifyOutcome, String> {
    let Ok(binding) = load_binding(data_dir, run_id) else {
        return Ok(NativeNotifyOutcome::UnknownRun);
    };
    let state = if binding.state.is_terminal() {
        binding.state
    } else {
        NativeRunState::Completed
    };
    match claim_delivery(
        data_dir,
        &binding,
        DeliveryChannel::ParentNativeNotify,
        state,
        now_ms,
    )? {
        DeliveryClaim::Claimed(record) => {
            let _ = update_binding(data_dir, run_id, now_ms, |binding| {
                binding.native_notify_observed_at_ms = Some(now_ms);
                binding.delivery_channel = Some(DeliveryChannel::ParentNativeNotify);
                binding.delivered_at_ms = Some(now_ms);
            });
            Ok(NativeNotifyOutcome::Claimed(record))
        }
        DeliveryClaim::AlreadyDelivered(existing) => {
            let _ = update_binding(data_dir, run_id, now_ms, |binding| {
                binding.native_notify_observed_at_ms = Some(now_ms);
            });
            Ok(NativeNotifyOutcome::AlreadyDelivered(existing))
        }
    }
}

/// Apply all `subagent-notify` hints in one real RPC record.
pub fn record_native_notify_event(
    data_dir: &Path,
    record: &Value,
    now_ms: u64,
) -> Result<Vec<(NotifyRunHint, NativeNotifyOutcome)>, String> {
    let mut outcomes = Vec::new();
    for hint in parse_subagent_notify_event(record) {
        let outcome = record_native_notify(data_dir, &hint.run_id, now_ms)?;
        outcomes.push((hint, outcome));
    }
    Ok(outcomes)
}

/// What the host should do after observing a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryAction {
    WaitNotTerminal,
    /// The parent Pi process is alive and owns native completion delivery.
    DeferToParent { reason: String },
    /// The host claimed the single delivery and may build a wake report.
    HostWake(DeliveryRecord),
    AlreadyDelivered(Option<DeliveryRecord>),
    Blocked(String),
}

#[derive(Debug, Clone)]
pub struct DeliveryDecision {
    pub action: DeliveryAction,
    pub binding: NativeRunBinding,
    pub effective_state: NativeRunState,
}

/// Decide whether the host may claim a wake for a run. Exactly one of the
/// parent-native path and the host wake can ever claim the ledger.
pub fn decide_delivery(
    data_dir: &Path,
    binding: &NativeRunBinding,
    observation: &UpstreamObservation,
    parent_alive: bool,
    session_open: bool,
    now_ms: u64,
) -> Result<DeliveryDecision, String> {
    let state = effective_state(binding, observation);
    let mut updated = binding.clone();
    if binding.mode == NativeRunMode::Sync {
        return Ok(DeliveryDecision {
            action: DeliveryAction::DeferToParent {
                reason: "foreground sync completion is returned inline by the parent turn; the host never wakes a sync run"
                    .to_string(),
            },
            binding: updated,
            effective_state: state,
        });
    }
    if binding.state == NativeRunState::Interrupted {
        return Ok(DeliveryDecision {
            action: DeliveryAction::Blocked(
                "run was marked interrupted; it requires explicit trusted user action and is never auto-delivered or resumed"
                    .to_string(),
            ),
            binding: updated,
            effective_state: state,
        });
    }
    if binding.state == NativeRunState::Cancelled {
        return Ok(DeliveryDecision {
            action: DeliveryAction::Blocked(
                "run was cancelled; no completion wake is delivered".to_string(),
            ),
            binding: updated,
            effective_state: state,
        });
    }
    if !state.is_deliverable_terminal() {
        return Ok(DeliveryDecision {
            action: DeliveryAction::WaitNotTerminal,
            binding: updated,
            effective_state: state,
        });
    }
    match read_delivery(data_dir, &binding.run_id) {
        Ok(Some(record)) => {
            return Ok(DeliveryDecision {
                action: DeliveryAction::AlreadyDelivered(Some(record)),
                binding: updated,
                effective_state: state,
            });
        }
        Err(_) => {
            return Ok(DeliveryDecision {
                action: DeliveryAction::AlreadyDelivered(None),
                binding: updated,
                effective_state: state,
            });
        }
        Ok(None) => {}
    }
    if parent_alive {
        return Ok(DeliveryDecision {
            action: DeliveryAction::DeferToParent {
                reason: "parent Pi process is still alive and owns native completion delivery (subagent-notify/triggerTurn); host wake suppressed"
                    .to_string(),
            },
            binding: updated,
            effective_state: state,
        });
    }
    if !session_open {
        return Ok(DeliveryDecision {
            action: DeliveryAction::Blocked(
                "owner session is closed, missing or busy; the final report is not delivered as a wake"
                    .to_string(),
            ),
            binding: updated,
            effective_state: state,
        });
    }
    match claim_delivery(data_dir, binding, DeliveryChannel::HostWake, state, now_ms)? {
        DeliveryClaim::Claimed(record) => {
            updated.delivery_channel = Some(DeliveryChannel::HostWake);
            updated.delivered_at_ms = Some(now_ms);
            updated.updated_at_ms = now_ms;
            save_binding(data_dir, &updated)?;
            Ok(DeliveryDecision {
                action: DeliveryAction::HostWake(record),
                binding: updated,
                effective_state: state,
            })
        }
        DeliveryClaim::AlreadyDelivered(existing) => Ok(DeliveryDecision {
            action: DeliveryAction::AlreadyDelivered(existing),
            binding: updated,
            effective_state: state,
        }),
    }
}

/// Build the non-user wake report for a terminal host-claimed run.
pub fn build_wake_report(
    binding: &NativeRunBinding,
    observation: &UpstreamObservation,
) -> Result<Option<WakeReport>, String> {
    let state = effective_state(binding, observation);
    if !state.is_deliverable_terminal() {
        return Ok(None);
    }
    let (status, error) = match state {
        NativeRunState::Completed => (WorkerStatus::Completed, None),
        NativeRunState::Failed => (
            WorkerStatus::Failed,
            Some(
                binding
                    .state_reason
                    .clone()
                    .unwrap_or_else(|| "native subagent run failed".to_string()),
            ),
        ),
        NativeRunState::TimedOut => (
            WorkerStatus::Failed,
            Some("host hard deadline exceeded; runner stopped without retry or mode switch".to_string()),
        ),
        _ => return Ok(None),
    };
    let mut text = format!(
        "native subagent run {}: {} (mode={}, operation={}, agents={:?}, source={}, success={:?}, exitCodes={:?})",
        binding.run_id,
        state.as_str(),
        binding.mode.as_str(),
        binding.operation.as_str(),
        binding.agents,
        observation.authority_source,
        observation.success,
        observation.exit_codes
    );
    if let Some(detail) = &observation.deliverable_text {
        if !detail.trim().is_empty() {
            text.push_str("\n");
            text.push_str(&truncate_chars(detail.trim(), MAX_REPORT_TEXT_CHARS));
        }
    }
    Ok(Some(WakeReport {
        id: binding.run_id.clone(),
        agent: binding.agents.join("+"),
        task: binding
            .label
            .clone()
            .unwrap_or_else(|| format!("native {} run", binding.operation.as_str())),
        status,
        text,
        error,
    }))
}

// ---------------------------------------------------------------------------
// Process supervisor / verified ownership
// ---------------------------------------------------------------------------

/// One row of the live process table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessRow {
    pub pid: u32,
    pub ppid: u32,
    pub pgid: u32,
    pub start_time: String,
    pub command: String,
}

fn take_token<'a>(input: &'a str) -> Option<(&'a str, &'a str)> {
    let input = input.trim_start();
    if input.is_empty() {
        return None;
    }
    match input.find(char::is_whitespace) {
        Some(index) => Some((&input[..index], input[index..].trim_start())),
        None => Some((input, "")),
    }
}

/// Parse `ps -axo pid=,ppid=,pgid=,lstart=,command=` output.
pub fn parse_ps_table(text: &str) -> Result<Vec<ProcessRow>, String> {
    let mut rows = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((pid, rest)) = take_token(line) else { continue };
        let Some((ppid, rest)) = take_token(rest) else { continue };
        let Some((pgid, rest)) = take_token(rest) else { continue };
        let (Ok(pid), Ok(ppid), Ok(pgid)) = (
            pid.parse::<u32>(),
            ppid.parse::<u32>(),
            pgid.parse::<u32>(),
        ) else {
            continue;
        };
        let mut rest = rest;
        let mut start_parts = Vec::new();
        for _ in 0..5 {
            let Some((part, next)) = take_token(rest) else {
                break;
            };
            start_parts.push(part);
            rest = next;
        }
        if start_parts.len() < 5 {
            continue;
        }
        rows.push(ProcessRow {
            pid,
            ppid,
            pgid,
            start_time: start_parts.join(" "),
            command: rest.trim_start().to_string(),
        });
    }
    Ok(rows)
}

#[cfg(unix)]
fn ps_list_processes() -> Result<Vec<ProcessRow>, String> {
    // LC_ALL=C keeps `lstart` in the fixed five-token English format parsed by
    // `parse_ps_table` regardless of the user's locale.
    let output = std::process::Command::new("ps")
        .args(["-axo", "pid=,ppid=,pgid=,lstart=,command="])
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .output()
        .map_err(|error| format!("run ps: {error}"))?;
    if !output.status.success() {
        return Err(format!("ps exited with {}", output.status));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    parse_ps_table(&text)
}

/// Parse one `/proc/<pid>/stat` record plus its `/proc/<pid>/cmdline` bytes.
///
/// The `comm` field in `stat` is parenthesised and may itself contain spaces
/// or parentheses, so it is delimited from the first `(` to the last `)`.
/// After that, fields are whitespace-separated: field 3 is `state`, 4 `ppid`,
/// 5 `pgrp`, and 22 `starttime` (clock ticks since boot). The start time is
/// returned as `linux-<ticks>`; together with pid it distinguishes PID reuse.
#[cfg(target_os = "linux")]
fn parse_linux_proc_row(pid: u32, stat: &str, cmdline: &[u8]) -> Option<ProcessRow> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    if close <= open {
        return None;
    }
    let comm = stat[open + 1..close].trim();
    let rest: Vec<&str> = stat[close + 1..].split_whitespace().collect();
    // rest[0] = state (field 3); ppid = field 4; pgrp = field 5; starttime = field 22.
    let ppid = rest.get(1)?.parse::<u32>().ok()?;
    let pgid = rest.get(2)?.parse::<u32>().ok()?;
    let starttime = rest.get(19)?.parse::<u64>().ok()?;
    let command = String::from_utf8_lossy(cmdline)
        .split('\0')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let command = command.trim();
    let command = if command.is_empty() { comm } else { command };
    if command.is_empty() {
        return None;
    }
    Some(ProcessRow {
        pid,
        ppid,
        pgid,
        start_time: format!("linux-{starttime}"),
        command: command.to_owned(),
    })
}

/// Linux live process table read directly from `/proc`, so supervision does
/// not depend on `ps` being installed or on its locale/column formatting.
#[cfg(target_os = "linux")]
fn linux_list_processes() -> Result<Vec<ProcessRow>, String> {
    let entries = std::fs::read_dir("/proc").map_err(|error| format!("read /proc: {error}"))?;
    let mut rows = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let stat_path = entry.path().join("stat");
        let Ok(stat) = std::fs::read_to_string(&stat_path) else {
            // The process exited between read_dir and stat; snapshots are
            // point-in-time and naturally omit already-dead entries.
            continue;
        };
        let cmdline = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
        let Some(row) = parse_linux_proc_row(pid, &stat, &cmdline) else {
            continue;
        };
        rows.push(row);
    }
    rows.sort_by_key(|row| row.pid);
    Ok(rows)
}

/// Live process table.
#[cfg(target_os = "linux")]
pub fn list_processes() -> Result<Vec<ProcessRow>, String> {
    match linux_list_processes() {
        Ok(rows) => Ok(rows),
        Err(proc_error) => ps_list_processes().map_err(|ps_error| {
            format!("/proc unavailable ({proc_error}) and ps fallback failed ({ps_error})")
        }),
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
pub fn list_processes() -> Result<Vec<ProcessRow>, String> {
    ps_list_processes()
}

#[cfg(windows)]
struct WinHandle(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl WinHandle {
    fn raw(&self) -> windows_sys::Win32::Foundation::HANDLE {
        self.0
    }

    fn from_raw(raw: windows_sys::Win32::Foundation::HANDLE) -> Option<Self> {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        if raw.is_null() || raw == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Self(raw))
        }
    }
}

#[cfg(windows)]
impl Drop for WinHandle {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(windows)]
fn win_process_start_time(
    handle: windows_sys::Win32::Foundation::HANDLE,
) -> Result<String, String> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetProcessTimes;
    let mut creation = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut exit = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut kernel = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut user = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let ok = unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) };
    if ok == 0 {
        return Err(format!(
            "GetProcessTimes failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(format!(
        "win-{:08x}{:08x}",
        creation.dwHighDateTime, creation.dwLowDateTime
    ))
}

/// Read another process's full command line through
/// `ProcessCommandLineInformation` (Win8.1+; verified on Windows 10 22H2).
#[cfg(windows)]
fn win_process_command_line(
    handle: windows_sys::Win32::Foundation::HANDLE,
) -> Option<String> {
    use windows_sys::Wdk::System::Threading::{
        NtQueryInformationProcess, ProcessCommandLineInformation,
    };
    use windows_sys::Win32::Foundation::UNICODE_STRING;
    let mut needed = 0u32;
    let _ = unsafe {
        NtQueryInformationProcess(
            handle,
            ProcessCommandLineInformation,
            std::ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    if needed == 0 || needed > 1024 * 1024 {
        return None;
    }
    let mut buffer = vec![0u8; needed as usize];
    let mut returned = 0u32;
    let status = unsafe {
        NtQueryInformationProcess(
            handle,
            ProcessCommandLineInformation,
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
            &mut returned,
        )
    };
    if status < 0 || std::mem::size_of::<UNICODE_STRING>() > buffer.len() {
        return None;
    }
    let unicode = unsafe { std::ptr::read_unaligned(buffer.as_ptr().cast::<UNICODE_STRING>()) };
    let length = unicode.Length as usize;
    if length == 0 || length % 2 != 0 || length > buffer.len() {
        return None;
    }
    let base = buffer.as_ptr() as usize;
    let end = base + buffer.len();
    let pointer = unicode.Buffer as usize;
    let bytes = if pointer >= base && pointer.saturating_add(length) <= end {
        &buffer[pointer - base..pointer - base + length]
    } else {
        let offset = std::mem::size_of::<UNICODE_STRING>();
        if offset + length <= buffer.len() {
            &buffer[offset..offset + length]
        } else {
            return None;
        }
    };
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    String::from_utf16(&units)
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty() && !text.contains('\0'))
}

#[cfg(windows)]
fn win_list_processes() -> Result<Vec<ProcessRow>, String> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    let Some(snapshot) = WinHandle::from_raw(raw) else {
        return Err(format!(
            "CreateToolhelp32Snapshot failed: {}",
            std::io::Error::last_os_error()
        ));
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut ok = unsafe { Process32FirstW(snapshot.raw(), &mut entry) };
    if ok == 0 {
        return Err(format!(
            "Process32FirstW failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    let mut rows = Vec::new();
    loop {
        let pid = entry.th32ProcessID;
        let ppid = entry.th32ParentProcessID;
        if pid != 0 {
            let exe_len = entry
                .szExeFile
                .iter()
                .position(|unit| *unit == 0)
                .unwrap_or(entry.szExeFile.len());
            let exe = String::from_utf16_lossy(&entry.szExeFile[..exe_len])
                .trim()
                .to_owned();
            // Every PID from the Toolhelp snapshot is retained even when the
            // process cannot be queried (protected/elevated/exiting). Dropping
            // such rows makes a live but unqueryable runner look like
            // `runner-not-found`, which the termination path treats as
            // already gone. For an incomplete row the start time stays empty,
            // so identity verification fails closed (start-time mismatch)
            // instead of matching a different process.
            let (start_time, command) = {
                let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
                match WinHandle::from_raw(raw) {
                    Some(process) => {
                        let start_time =
                            win_process_start_time(process.raw()).unwrap_or_default();
                        let command = win_process_command_line(process.raw())
                            .filter(|text| !text.is_empty())
                            .unwrap_or_else(|| exe.clone());
                        (start_time, command)
                    }
                    None => (String::new(), exe.clone()),
                }
            };
            rows.push(ProcessRow {
                pid,
                ppid,
                pgid: 0,
                start_time,
                command,
            });
        }
        ok = unsafe { Process32NextW(snapshot.raw(), &mut entry) };
        if ok == 0 {
            break;
        }
    }
    Ok(rows)
}

#[cfg(windows)]
pub fn list_processes() -> Result<Vec<ProcessRow>, String> {
    win_list_processes()
}

#[cfg(not(any(unix, windows)))]
pub fn list_processes() -> Result<Vec<ProcessRow>, String> {
    Err("native runner supervision requires a supported unix or Windows process table"
        .to_string())
}

/// The unique command token for a detached runner of `run_id`.
#[must_use]
pub fn runner_command_token(run_id: &str) -> String {
    format!("async-cfg-{run_id}.json")
}

/// Maximum byte length accepted for a parent liveness command token.
const PARENT_COMMAND_TOKEN_MAX_BYTES: usize = 512;

/// Extract a short, stable executable token from a parent command line.
///
/// Pi's command line carries `--system-prompt`/`--append-system-prompt`
/// payloads with newlines and other control characters (and possibly
/// secrets), so the full command line cannot be stored as the liveness token.
/// Only the first executable argument is kept. Capture from the child handle
/// and from the process table both run this extraction on the same command
/// line, so `process_is_alive` can match it with `row.command.contains(token)`.
fn parent_command_token(pid: u32, command: &str) -> Result<String, String> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return Err(format!("process {pid} has no inspectable command title"));
    }
    let token = if let Some(rest) = trimmed.strip_prefix('"') {
        let end = rest.find('"').ok_or_else(|| {
            format!("process {pid} has an unterminated quoted command title")
        })?;
        &rest[..end]
    } else {
        let end = trimmed
            .find(|c: char| c.is_whitespace() || c.is_control())
            .unwrap_or(trimmed.len());
        &trimmed[..end]
    };
    if token.is_empty() {
        return Err(format!("process {pid} has no inspectable command title"));
    }
    if token.chars().any(char::is_control) {
        return Err(format!(
            "process {pid} has an invalid control character in its command title"
        ));
    }
    if token.len() > PARENT_COMMAND_TOKEN_MAX_BYTES {
        return Err(format!(
            "process {pid} command title token exceeds {PARENT_COMMAND_TOKEN_MAX_BYTES} bytes"
        ));
    }
    Ok(String::from(token))
}

/// Capture the parent Pi RPC process identity while it is alive.
///
/// The first executable token of the observed command line is recorded as the
/// liveness token together with the start time. The parent identity is never
/// used to signal a process.
pub fn capture_parent_identity(pid: u32, rows: &[ProcessRow]) -> Result<ProcessIdentity, String> {
    let row = rows
        .iter()
        .find(|row| row.pid == pid)
        .ok_or_else(|| format!("parent process {pid} not found in the process table"))?;
    if row.start_time.trim().is_empty() {
        return Err(format!("process {pid} has no inspectable start time"));
    }
    let command_token = parent_command_token(pid, &row.command)?;
    Ok(ProcessIdentity {
        pid,
        parent_pid: None,
        start_time: row.start_time.clone(),
        command_token,
    })
}

/// Capture the parent identity directly from the spawned `Child` handle.
///
/// Windows: the handle returned by `CreateProcess` is queried with
/// `GetProcessTimes` + `ProcessCommandLineInformation`, so capture does not
/// depend on the process table snapshot seeing/opening the child in time.
/// Unix: uses the process table (`/proc` on Linux, `ps` on macOS).
#[cfg(windows)]
pub fn capture_parent_identity_from_child(
    child: &std::process::Child,
) -> Result<ProcessIdentity, String> {
    use std::os::windows::io::AsRawHandle;
    let raw = child.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE;
    let start_time = win_process_start_time(raw)?;
    let command = win_process_command_line(raw).ok_or_else(|| {
        format!(
            "process {} has no inspectable command line through its process handle",
            child.id()
        )
    })?;
    let command_token = parent_command_token(child.id(), &command)?;
    Ok(ProcessIdentity {
        pid: child.id(),
        parent_pid: None,
        start_time,
        command_token,
    })
}

#[cfg(unix)]
pub fn capture_parent_identity_from_child(
    child: &std::process::Child,
) -> Result<ProcessIdentity, String> {
    let rows = list_processes()?;
    capture_parent_identity(child.id(), &rows)
}

#[cfg(not(any(unix, windows)))]
pub fn capture_parent_identity_from_child(
    child: &std::process::Child,
) -> Result<ProcessIdentity, String> {
    Err(format!(
        "capturing parent identity for process {} requires a supported unix or Windows process supervisor",
        child.id()
    ))
}

/// Whether a Windows snapshot still contains the runner identity. A row with
/// the same PID but no observable start time is treated as still present
/// because absence of query access is not proof that the process exited.
#[cfg(windows)]
fn win_runner_still_present(identity: &ProcessIdentity, rows: &[ProcessRow]) -> bool {
    rows.iter().any(|row| {
        row.pid == identity.pid
            && (row.start_time.is_empty() || row.start_time == identity.start_time)
    })
}

/// Whether a captured process identity still matches a live process.
#[must_use]
pub fn process_is_alive(identity: &ProcessIdentity, rows: &[ProcessRow]) -> bool {
    rows.iter().any(|row| {
        row.pid == identity.pid
            && row.start_time == identity.start_time
            && row.command.contains(&identity.command_token)
    })
}

/// Find the detached runner row belonging to `run_id` (unique launch token +
/// bootstrap marker).
#[must_use]
pub fn find_runner_row<'a>(rows: &'a [ProcessRow], run_id: &str) -> Option<&'a ProcessRow> {
    let token = runner_command_token(run_id);
    rows.iter().find(|row| {
        row.command.contains(&token) && row.command.contains(RUNNER_BOOTSTRAP_MARKER)
    })
}

/// Verify a runner identity against a live process table snapshot.
pub fn verify_owned_runner(
    identity: &ProcessIdentity,
    rows: &[ProcessRow],
    parent_pid: Option<u32>,
) -> Result<ProcessRow, String> {
    let row = rows
        .iter()
        .find(|row| row.pid == identity.pid)
        .ok_or_else(|| "runner-not-found".to_string())?;
    if parent_pid == Some(row.pid) {
        return Err("refusing to signal the parent process".to_string());
    }
    if !row.command.contains(RUNNER_BOOTSTRAP_MARKER) {
        return Err("command-token-mismatch (not a subagent runner)".to_string());
    }
    validate_process_ownership(
        identity,
        &ProcessSnapshot {
            pid: row.pid,
            parent_pid: Some(row.ppid),
            start_time: row.start_time.clone(),
            command: row.command.clone(),
        },
    )?;
    Ok(row.clone())
}

/// Bind the live runner row to a binding (verified unique token), persist it and
/// register the runner for app-exit cleanup. Returns `None` while the runner
/// has not appeared yet.
pub fn bind_runner_identity(
    data_dir: &Path,
    binding: &mut NativeRunBinding,
    rows: &[ProcessRow],
    now_ms: u64,
) -> Result<Option<ProcessIdentity>, String> {
    if binding.mode != NativeRunMode::Async {
        return Ok(None);
    }
    if let Some(existing) = &binding.runner {
        return Ok(Some(existing.clone()));
    }
    let Some(row) = find_runner_row(rows, &binding.run_id) else {
        return Ok(None);
    };
    let parent_pid = binding.parent.as_ref().map(|parent| parent.pid);
    if parent_pid == Some(row.pid) {
        return Err("refusing to bind the parent process as the run runner".to_string());
    }
    let identity = ProcessIdentity {
        pid: row.pid,
        parent_pid: None,
        start_time: row.start_time.clone(),
        command_token: runner_command_token(&binding.run_id),
    };
    validate_process_ownership(
        &identity,
        &ProcessSnapshot {
            pid: row.pid,
            parent_pid: Some(row.ppid),
            start_time: row.start_time.clone(),
            command: row.command.clone(),
        },
    )?;
    binding.runner = Some(identity.clone());
    binding.updated_at_ms = now_ms;
    save_binding(data_dir, binding)?;
    register_owned_run(
        data_dir,
        &binding.run_id,
        &binding.owner_session,
        &identity,
        parent_pid,
    );
    Ok(Some(identity))
}

#[cfg(unix)]
fn send_signal(pid: u32, signal: &str) -> Result<(), String> {
    use std::process::Command;
    let status = Command::new("kill")
        .args([format!("-{signal}"), pid.to_string()])
        .status()
        .map_err(|error| format!("run kill -{signal} {pid}: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("kill -{signal} {pid} exited with {status}"))
    }
}

/// Raw-PID signalling is refused on Windows: every termination must go through
/// [`terminate_owned_runner`], which re-verifies the process identity on an
/// opened handle before using a Job Object or `TerminateProcess`.
#[cfg(windows)]
#[allow(dead_code)]
fn send_signal(_pid: u32, _signal: &str) -> Result<(), String> {
    Err("refusing raw-PID signalling on Windows: termination requires identity verification and a verified process handle/Job Object"
        .to_string())
}

#[cfg(not(any(unix, windows)))]
fn send_signal(_pid: u32, _signal: &str) -> Result<(), String> {
    Err("signalling owned runners requires a supported unix or Windows process supervisor"
        .to_string())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminationOutcome {
    pub verified_before_signal: bool,
    pub already_gone: bool,
    pub signaled: bool,
    pub gone: bool,
    pub used_sigkill: bool,
    pub detail: String,
}

/// Terminate one runner only after verifying its identity (start time +
/// unique command token + not the parent) against the live process table.
/// Unix sends SIGTERM first and escalates to SIGKILL only after re-verifying
/// identity following the grace period; Windows has no graceful signal in this
/// supervisor and uses identity-verified Job Object / TerminateProcess
/// immediately, waiting up to the grace for exit.
#[cfg(unix)]
pub fn terminate_owned_runner(
    identity: &ProcessIdentity,
    parent_pid: Option<u32>,
    grace: Duration,
) -> Result<TerminationOutcome, String> {
    let rows = list_processes()?;
    match verify_owned_runner(identity, &rows, parent_pid) {
        Ok(_) => {}
        Err(reason) if reason == "runner-not-found" => {
            return Ok(TerminationOutcome {
                verified_before_signal: false,
                already_gone: true,
                signaled: false,
                gone: true,
                used_sigkill: false,
                detail: "runner was already gone".to_string(),
            });
        }
        Err(reason) => return Err(format!("refused to signal: {reason}")),
    }
    send_signal(identity.pid, "TERM")?;
    let deadline = Instant::now() + grace;
    loop {
        std::thread::sleep(Duration::from_millis(25));
        let rows = list_processes()?;
        if !rows.iter().any(|row| row.pid == identity.pid) {
            return Ok(TerminationOutcome {
                verified_before_signal: true,
                already_gone: false,
                signaled: true,
                gone: true,
                used_sigkill: false,
                detail: "terminated with SIGTERM".to_string(),
            });
        }
        if Instant::now() >= deadline {
            break;
        }
    }
    // Re-verify identity before escalating; if the pid changed owner we do not
    // signal it.
    let rows = list_processes()?;
    match verify_owned_runner(identity, &rows, parent_pid) {
        Ok(_) => send_signal(identity.pid, "KILL")?,
        Err(reason) => {
            return Ok(TerminationOutcome {
                verified_before_signal: true,
                already_gone: false,
                signaled: false,
                gone: !rows.iter().any(|row| row.pid == identity.pid),
                used_sigkill: false,
                detail: format!("refused SIGKILL after re-verification: {reason}"),
            });
        }
    }
    let kill_deadline = Instant::now() + Duration::from_secs(2);
    loop {
        std::thread::sleep(Duration::from_millis(25));
        let rows = list_processes()?;
        if !rows.iter().any(|row| row.pid == identity.pid) {
            return Ok(TerminationOutcome {
                verified_before_signal: true,
                already_gone: false,
                signaled: true,
                gone: true,
                used_sigkill: true,
                detail: "terminated with SIGKILL after grace".to_string(),
            });
        }
        if Instant::now() >= kill_deadline {
            return Ok(TerminationOutcome {
                verified_before_signal: true,
                already_gone: false,
                signaled: true,
                gone: false,
                used_sigkill: true,
                detail: "runner still alive after SIGKILL".to_string(),
            });
        }
    }
}

#[cfg(windows)]
fn win_verify_runner_handle(
    handle: &WinHandle,
    identity: &ProcessIdentity,
    row: &ProcessRow,
    parent_pid: Option<u32>,
) -> Result<(), String> {
    if parent_pid == Some(identity.pid) {
        return Err("refusing to signal the parent process".to_string());
    }
    if row.pid != identity.pid {
        return Err("pid-mismatch".to_string());
    }
    let start_time = win_process_start_time(handle.raw())?;
    let command = win_process_command_line(handle.raw()).ok_or_else(|| {
        "could not read runner command line for identity verification".to_string()
    })?;
    if !command.contains(RUNNER_BOOTSTRAP_MARKER) {
        return Err("command-token-mismatch (not a subagent runner)".to_string());
    }
    validate_process_ownership(
        identity,
        &ProcessSnapshot {
            pid: identity.pid,
            parent_pid: Some(row.ppid),
            start_time,
            command,
        },
    )
}

#[cfg(windows)]
fn win_create_job() -> Option<WinHandle> {
    use windows_sys::Win32::System::JobObjects::{
        CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    let job = WinHandle::from_raw(raw)?;
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let ok = unsafe {
        SetInformationJobObject(
            job.raw(),
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if ok == 0 {
        return None;
    }
    Some(job)
}

/// Best-effort: put descendants already alive at termination time into the
/// same Job Object so the whole runner process tree is cleaned up, never the
/// host or the parent Pi.
#[cfg(windows)]
fn win_assign_descendants(job: &WinHandle, root_pid: u32, parent_pid: Option<u32>) {
    use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };
    let Ok(rows) = win_list_processes() else {
        return;
    };
    let self_pid = std::process::id();
    let mut frontier = vec![root_pid];
    let mut assigned = std::collections::HashSet::new();
    while let Some(parent) = frontier.pop() {
        for row in &rows {
            if row.ppid != parent || row.pid == self_pid || parent_pid == Some(row.pid) {
                continue;
            }
            if !assigned.insert(row.pid) {
                continue;
            }
            frontier.push(row.pid);
            let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA | PROCESS_TERMINATE;
            let raw = unsafe { OpenProcess(access, 0, row.pid) };
            if let Some(process) = WinHandle::from_raw(raw) {
                unsafe {
                    AssignProcessToJobObject(job.raw(), process.raw());
                }
            }
        }
    }
}

/// Windows termination: verify the identity against the process table, open a
/// handle and re-verify the same identity on that handle (closing the PID
/// reuse race), then terminate through a Job Object (kill-on-close, runner +
/// descendants) with identity-verified `TerminateProcess` as the fallback.
#[cfg(windows)]
pub fn terminate_owned_runner(
    identity: &ProcessIdentity,
    parent_pid: Option<u32>,
    grace: Duration,
) -> Result<TerminationOutcome, String> {
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, TerminateJobObject};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SET_QUOTA, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    };
    let rows = list_processes()?;
    let row = match verify_owned_runner(identity, &rows, parent_pid) {
        Ok(row) => row,
        Err(reason) if reason == "runner-not-found" => {
            return Ok(TerminationOutcome {
                verified_before_signal: false,
                already_gone: true,
                signaled: false,
                gone: true,
                used_sigkill: false,
                detail: "runner was already gone".to_string(),
            });
        }
        Err(reason) => return Err(format!("refused to signal: {reason}")),
    };
    let access = PROCESS_QUERY_LIMITED_INFORMATION
        | PROCESS_TERMINATE
        | PROCESS_SET_QUOTA
        | PROCESS_SYNCHRONIZE;
    let raw = unsafe { OpenProcess(access, 0, identity.pid) };
    let Some(process) = WinHandle::from_raw(raw) else {
        let after = list_processes().map_err(|error| {
            format!(
                "cannot confirm whether verified runner {} exited after OpenProcess failed: {error}",
                identity.pid
            )
        })?;
        if !win_runner_still_present(identity, &after) {
            return Ok(TerminationOutcome {
                verified_before_signal: false,
                already_gone: true,
                signaled: false,
                gone: true,
                used_sigkill: false,
                detail: "runner exited before it could be opened".to_string(),
            });
        }
        return Err(format!(
            "refused to signal: OpenProcess failed for verified runner {}: {}",
            identity.pid,
            std::io::Error::last_os_error()
        ));
    };
    win_verify_runner_handle(&process, identity, &row, parent_pid)
        .map_err(|reason| format!("refused to signal: {reason}"))?;
    let job = win_create_job();
    let mut terminated_via_job = false;
    if let Some(job) = &job {
        let assigned = unsafe { AssignProcessToJobObject(job.raw(), process.raw()) };
        if assigned != 0 {
            win_assign_descendants(job, identity.pid, parent_pid);
            let killed = unsafe { TerminateJobObject(job.raw(), 1) };
            if killed != 0 {
                terminated_via_job = true;
            }
        }
    }
    if !terminated_via_job {
        let killed = unsafe { TerminateProcess(process.raw(), 1) };
        if killed == 0 {
            return Err(format!(
                "TerminateProcess failed for verified runner {}: {}",
                identity.pid,
                std::io::Error::last_os_error()
            ));
        }
    }
    let wait_ms = u32::try_from(grace.as_millis())
        .unwrap_or(30_000)
        .clamp(1, 30_000);
    let wait = unsafe { WaitForSingleObject(process.raw(), wait_ms) };
    if wait == WAIT_OBJECT_0 {
        return Ok(TerminationOutcome {
            verified_before_signal: true,
            already_gone: false,
            signaled: true,
            gone: true,
            used_sigkill: true,
            detail: if terminated_via_job {
                "terminated with Windows Job Object (kill-on-job-close)"
            } else {
                "terminated with identity-verified TerminateProcess"
            }.to_string(),
        });
    }
    let after = list_processes()?;
    let gone = !win_runner_still_present(identity, &after);
    Ok(TerminationOutcome {
        verified_before_signal: true,
        already_gone: false,
        signaled: true,
        gone,
        used_sigkill: true,
        detail: if gone {
            "runner exited after Windows termination".to_string()
        } else {
            "runner still alive after Windows termination".to_string()
        },
    })
}

#[cfg(not(any(unix, windows)))]
pub fn terminate_owned_runner(
    _identity: &ProcessIdentity,
    _parent_pid: Option<u32>,
    _grace: Duration,
) -> Result<TerminationOutcome, String> {
    Err("terminating owned runners requires a supported unix or Windows process supervisor"
        .to_string())
}

// ---------------------------------------------------------------------------
// Process-global registry of owned runners (app-exit cleanup)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct OwnedRunEntry {
    data_dir: PathBuf,
    run_id: String,
    #[allow(dead_code)]
    owner_session: String,
    identity: ProcessIdentity,
    parent_pid: Option<u32>,
}

fn owned_registry() -> &'static Mutex<Vec<OwnedRunEntry>> {
    static REGISTRY: OnceLock<Mutex<Vec<OwnedRunEntry>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(Vec::new()))
}

fn register_owned_run(
    data_dir: &Path,
    run_id: &str,
    owner_session: &str,
    identity: &ProcessIdentity,
    parent_pid: Option<u32>,
) {
    let data_dir = absolute(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    if let Ok(mut registry) = owned_registry().lock() {
        registry.retain(|entry| {
            !(entry.data_dir == data_dir && entry.run_id == run_id)
        });
        registry.push(OwnedRunEntry {
            data_dir,
            run_id: run_id.to_string(),
            owner_session: owner_session.to_string(),
            identity: identity.clone(),
            parent_pid,
        });
    }
}

fn unregister_owned_run(data_dir: &Path, run_id: &str) {
    let data_dir = absolute(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    if let Ok(mut registry) = owned_registry().lock() {
        registry.retain(|entry| !(entry.data_dir == data_dir && entry.run_id == run_id));
    }
}

/// Number of runners currently registered for app-exit cleanup (test aid).
#[must_use]
pub fn registered_owned_run_count() -> usize {
    owned_registry()
        .lock()
        .map(|registry| registry.len())
        .unwrap_or(0)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShutdownReport {
    pub terminated: Vec<String>,
    pub already_gone: Vec<String>,
    pub failed: Vec<String>,
    pub residual_pids: Vec<u32>,
    pub marked_interrupted: Vec<String>,
}

/// App-exit cleanup (`RunEvent::Exit`): terminate every runner this host
/// process registered, verify it is gone, and mark its binding interrupted so
/// the next launch never auto-resumes or replays it.
pub fn shutdown_owned_runs(now_ms: u64, grace: Duration) -> ShutdownReport {
    shutdown_owned_runs_filtered(now_ms, grace, None)
}

/// Same as [`shutdown_owned_runs`] scoped to one data root (tests).
pub fn shutdown_owned_runs_for(data_dir: &Path, now_ms: u64, grace: Duration) -> ShutdownReport {
    let data_dir = absolute(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    shutdown_owned_runs_filtered(now_ms, grace, Some(data_dir))
}

fn shutdown_owned_runs_filtered(
    now_ms: u64,
    grace: Duration,
    only: Option<PathBuf>,
) -> ShutdownReport {
    let entries: Vec<OwnedRunEntry> = {
        let Ok(mut registry) = owned_registry().lock() else {
            return ShutdownReport::default();
        };
        let mut taken = Vec::new();
        registry.retain(|entry| {
            if only.as_ref().is_none_or(|target| entry.data_dir == *target) {
                taken.push(entry.clone());
                false
            } else {
                true
            }
        });
        taken
    };
    let mut report = ShutdownReport::default();
    for entry in entries {
        match terminate_owned_runner(&entry.identity, entry.parent_pid, grace) {
            Ok(outcome) if outcome.gone => {
                if outcome.already_gone {
                    report.already_gone.push(entry.run_id.clone());
                } else {
                    report.terminated.push(entry.run_id.clone());
                }
                if let Ok(Some(_)) = update_binding_if_exists(
                    &entry.data_dir,
                    &entry.run_id,
                    now_ms,
                    |binding| {
                        if !binding.state.is_terminal() {
                            binding.state = NativeRunState::Interrupted;
                            binding.requires_user_action = true;
                            binding.state_reason = Some(format!(
                                "host-exit cleanup: {}; marked interrupted and never auto-resumed or replayed",
                                outcome.detail
                            ));
                        }
                    },
                ) {
                    report.marked_interrupted.push(entry.run_id.clone());
                }
            }
            Ok(outcome) => {
                report.failed.push(format!("{}: {}", entry.run_id, outcome.detail));
                report.residual_pids.push(entry.identity.pid);
            }
            Err(error) => {
                report.failed.push(format!("{}: {error}", entry.run_id));
                report.residual_pids.push(entry.identity.pid);
            }
        }
    }
    report
}

fn update_binding_if_exists(
    data_dir: &Path,
    run_id: &str,
    now_ms: u64,
    mutate: impl FnOnce(&mut NativeRunBinding),
) -> Result<Option<NativeRunBinding>, String> {
    match load_binding(data_dir, run_id) {
        Ok(mut binding) => {
            mutate(&mut binding);
            binding.updated_at_ms = now_ms;
            save_binding(data_dir, &binding)?;
            Ok(Some(binding))
        }
        Err(error) if error.contains("No such file") || error.contains("os error 2") => Ok(None),
        Err(error) => Err(error),
    }
}

// ---------------------------------------------------------------------------
// Host deadlines
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeadlineOutcome {
    /// A foreground sync run exceeded the host deadline: the host must cancel
    /// the owning turn (the binding is marked timed out, never retried).
    SyncCancelTurn { run_id: String },
    AsyncTerminated { run_id: String, partial_preserved: bool },
    AsyncNoRunner { run_id: String, partial_preserved: bool },
    Residual { run_id: String, pid: Option<u32>, detail: String },
    Failed { run_id: String, error: String },
}

/// Enforce host hard deadlines for every running/pending binding. Timeout ends
/// the run via verified runner termination and preserves partial artifacts; it
/// never retries, switches mode or resumes.
pub fn enforce_deadlines(
    data_dir: &Path,
    now_ms: u64,
    grace: Duration,
) -> Result<Vec<DeadlineOutcome>, String> {
    enforce_deadlines_filtered(data_dir, None, now_ms, grace)
}

/// Enforce host deadlines for one owner session only. The automatic observer
/// tick calls this per session so a sync deadline outcome always reaches the
/// session whose turn must be cancelled.
pub fn enforce_deadlines_for_session(
    data_dir: &Path,
    owner_session: &str,
    now_ms: u64,
    grace: Duration,
) -> Result<Vec<DeadlineOutcome>, String> {
    validate_owner_session(owner_session)?;
    enforce_deadlines_filtered(data_dir, Some(owner_session), now_ms, grace)
}

fn enforce_deadlines_filtered(
    data_dir: &Path,
    only_owner: Option<&str>,
    now_ms: u64,
    grace: Duration,
) -> Result<Vec<DeadlineOutcome>, String> {
    let bindings = list_bindings(data_dir)?;
    let mut outcomes = Vec::new();
    for binding in bindings {
        if only_owner.is_some_and(|owner| binding.owner_session != owner) {
            continue;
        }
        if binding.state.is_terminal() || now_ms < binding.host_deadline_at_ms {
            continue;
        }
        if binding.mode == NativeRunMode::Sync {
            update_binding(data_dir, &binding.run_id, now_ms, |binding| {
                binding.state = NativeRunState::TimedOut;
                binding.state_reason = Some(
                    "host deadline exceeded (foreground sync run); cancel the owning turn; no retry or mode switch"
                        .to_string(),
                );
            })?;
            outcomes.push(DeadlineOutcome::SyncCancelTurn {
                run_id: binding.run_id,
            });
            continue;
        }
        let partial_preserved = binding
            .async_dir
            .as_deref()
            .map(|dir| Path::new(dir).exists())
            .unwrap_or(false);
        let mut current = binding.clone();
        let rows = match list_processes() {
            Ok(rows) => rows,
            Err(error) => {
                outcomes.push(DeadlineOutcome::Failed {
                    run_id: current.run_id,
                    error,
                });
                continue;
            }
        };
        if current.runner.is_none() {
            if let Err(error) = bind_runner_identity(data_dir, &mut current, &rows, now_ms) {
                outcomes.push(DeadlineOutcome::Failed {
                    run_id: current.run_id,
                    error,
                });
                continue;
            }
        }
        let Some(identity) = current.runner.clone() else {
            update_binding(data_dir, &current.run_id, now_ms, |binding| {
                binding.state = NativeRunState::TimedOut;
                binding.state_reason = Some(
                    "host deadline exceeded; no runner process was found; partial artifacts preserved; no retry"
                        .to_string(),
                );
            })?;
            outcomes.push(DeadlineOutcome::AsyncNoRunner {
                run_id: current.run_id,
                partial_preserved,
            });
            continue;
        };
        let parent_pid = current.parent.as_ref().map(|parent| parent.pid);
        match terminate_owned_runner(&identity, parent_pid, grace) {
            Ok(outcome) if outcome.gone => {
                unregister_owned_run(data_dir, &current.run_id);
                update_binding(data_dir, &current.run_id, now_ms, |binding| {
                    binding.state = NativeRunState::TimedOut;
                    binding.requires_user_action = false;
                    binding.state_reason = Some(format!(
                        "host deadline exceeded: {}; partial artifacts preserved; no retry or mode switch",
                        outcome.detail
                    ));
                })?;
                outcomes.push(DeadlineOutcome::AsyncTerminated {
                    run_id: current.run_id,
                    partial_preserved,
                });
            }
            Ok(outcome) => {
                update_binding(data_dir, &current.run_id, now_ms, |binding| {
                    binding.state_reason = Some(format!(
                        "host deadline exceeded but the owned runner did not exit: {}",
                        outcome.detail
                    ));
                })?;
                outcomes.push(DeadlineOutcome::Residual {
                    run_id: current.run_id,
                    pid: Some(identity.pid),
                    detail: outcome.detail,
                });
            }
            Err(error) => {
                outcomes.push(DeadlineOutcome::Failed {
                    run_id: current.run_id,
                    error,
                });
            }
        }
    }
    Ok(outcomes)
}

// ---------------------------------------------------------------------------
// Restart reconciliation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RestartReport {
    /// Bindings that were pending/running/unknown and are now interrupted.
    pub interrupted: Vec<String>,
    /// Bindings already terminal; untouched.
    pub left_terminal: Vec<String>,
    /// Binding files that could not be parsed; fail closed (never spawned).
    pub malformed: Vec<String>,
    /// Policy config was validated with `autoResume:false`.
    pub config_auto_resume_false: bool,
    /// Reconciliation never auto-continues anything.
    pub auto_resume_blocked: bool,
}

/// Apply restart reconciliation after a previous host process exited: every
/// non-terminal binding becomes `interrupted` with `requires_user_action`
/// and explicitly no auto-resume/replay/spawn. Never starts anything.
pub fn reconcile_after_restart(data_dir: &Path, now_ms: u64) -> Result<RestartReport, String> {
    let dir = bindings_root(data_dir)?;
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RestartReport {
                config_auto_resume_false: true,
                auto_resume_blocked: true,
                ..Default::default()
            });
        }
        Err(error) => return Err(format!("read {}: {error}", dir.display())),
    };
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| format!("read {}: {error}", dir.display()))?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("json") {
            files.push(path);
        }
    }
    if files.is_empty() {
        return Ok(RestartReport {
            config_auto_resume_false: true,
            auto_resume_blocked: true,
            ..Default::default()
        });
    }
    let config = load_config(data_dir)?;
    crate::native_subagents::assert_auto_resume_disabled(&config, false)?;
    files.sort();
    let mut report = RestartReport {
        config_auto_resume_false: true,
        auto_resume_blocked: true,
        ..Default::default()
    };
    for path in files {
        let Some(run_id) = path.file_stem().and_then(|stem| stem.to_str()) else {
            report.malformed.push(path.display().to_string());
            continue;
        };
        let binding = match load_binding(data_dir, run_id) {
            Ok(binding) => binding,
            Err(_) => {
                report.malformed.push(run_id.to_string());
                continue;
            }
        };
        match binding.state {
            NativeRunState::Pending | NativeRunState::Running | NativeRunState::Unknown => {
                let updated = update_binding(data_dir, run_id, now_ms, |binding| {
                    binding.state = NativeRunState::Interrupted;
                    binding.requires_user_action = true;
                    binding.state_reason = Some(
                        "host-restart: run state from the previous host process is not trusted; marked interrupted and requires explicit user action (never auto-resumed, replayed or woken)"
                            .to_string(),
                    );
                })?;
                if updated.state == NativeRunState::Interrupted {
                    report.interrupted.push(run_id.to_string());
                }
            }
            _ => report.left_terminal.push(run_id.to_string()),
        }
    }
    Ok(report)
}

// ---------------------------------------------------------------------------
// Trusted-UI control (stop / interrupt / resume)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlAction {
    Stop,
    Interrupt,
    Resume,
    /// Live steer is recognized so the host can refuse it explicitly instead
    /// of pretending the control exists. Upstream control is PI-SUBAGENT-07.
    Steer,
}

impl ControlAction {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Interrupt => "interrupt",
            Self::Resume => "resume",
            Self::Steer => "steer",
        }
    }

    fn approval_action(self) -> ApprovalAction {
        match self {
            Self::Stop | Self::Interrupt => ApprovalAction::StopRun,
            Self::Resume => ApprovalAction::ResumeRun,
            Self::Steer => ApprovalAction::SteerRun,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeControlRequest {
    /// Trusted-UI approval bound to the exact session/action/id.
    pub approval: ApprovalRequest,
    pub action: ControlAction,
    pub run_id: String,
    /// Resume must name a new run id (never reuses the old one).
    pub new_run_id: Option<String>,
    pub requested_agents: Option<Vec<String>>,
    pub requested_timeout_ms: Option<u64>,
    /// Steer mode (`steer` | `follow_up` | `auto`); omitted defaults to the
    /// upstream `steer` mode and is recorded with its source, never silently
    /// switched.
    pub mode: Option<String>,
    /// Steer message or explicit-resume follow-up message. Never persisted in
    /// bindings, receipts or evidence logs.
    pub message: Option<String>,
    /// Targeted child stop: exact child index or child id from authoritative
    /// status (requires the opt-in `targetedStop` switch).
    pub target_index: Option<u32>,
    pub child_id: Option<String>,
}

impl Default for NativeControlRequest {
    fn default() -> Self {
        Self {
            approval: ApprovalRequest {
                id: String::new(),
                session_id: String::new(),
                action: ApprovalAction::StopRun,
                target: String::new(),
                issued_at_ms: 0,
                expires_at_ms: 0,
                source: ApprovalSource::UserUi,
            },
            action: ControlAction::Stop,
            run_id: String::new(),
            new_run_id: None,
            requested_agents: None,
            requested_timeout_ms: None,
            mode: None,
            message: None,
            target_index: None,
            child_id: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct NativeControlContext<'a> {
    pub approval: ApprovalContext,
    pub binding: &'a NativeRunBinding,
    pub config: &'a Value,
    pub capabilities: &'a crate::native_capabilities::AdvancedCapabilitiesConfig,
    pub active_async_for_session: usize,
    pub spawns_for_session: usize,
}

/// Validated live-steer plan. The message itself is never stored in the plan
/// or receipt; only its length/digest and the exact requested mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteerPlan {
    pub run_id: String,
    pub request_id: String,
    pub mode: String,
    pub mode_source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_index: Option<u32>,
    pub message_bytes: usize,
    pub message_digest: String,
    pub approval_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumePlan {
    pub previous_run_id: String,
    pub new_run_id: String,
    pub owner_session: String,
    pub agents: Vec<String>,
    pub host_deadline_at_ms: u64,
    pub deadline_source: String,
    pub approval_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlDecision {
    Stop { run_id: String, terminate: bool },
    Interrupt { run_id: String, terminate: bool },
    Resume(ResumePlan),
    Steer(SteerPlan),
}

/// Evaluate a host-trusted control request. A model request, child result,
/// file artifact or autoResume source is rejected by [`evaluate_approval`] with
/// the same fail-closed rules as PI-SUBAGENT-03; the state, deadline and quota
/// checks below never expand permissions.
pub fn evaluate_control(
    request: &NativeControlRequest,
    context: &NativeControlContext<'_>,
) -> Result<ControlDecision, String> {
    let expected_action = request.action.approval_action();
    if request.approval.action != expected_action {
        return Err(format!(
            "control '{}' requires approval action '{}', got '{}'",
            request.action.as_str(),
            expected_action.as_str(),
            request.approval.action.as_str()
        ));
    }
    if request.approval.source != ApprovalSource::UserUi {
        return Err("only a trusted UI user action may control a native run; model, child result, file artifact and autoResume sources are rejected".to_string());
    }
    let context_session = context.approval.session_id.clone();
    crate::native_subagents::evaluate_approval(&request.approval, &context.approval)?;
    if request.approval.session_id != context.binding.owner_session {
        return Err("cross-session control rejected: the run belongs to another session".to_string());
    }
    let _ = context_session;
    if request.run_id != context.binding.run_id {
        return Err(format!(
            "control targets run {}, not the bound run {}",
            request.run_id, context.binding.run_id
        ));
    }
    match request.action {
        ControlAction::Stop | ControlAction::Interrupt => {
            if !matches!(
                context.binding.state,
                NativeRunState::Pending | NativeRunState::Running | NativeRunState::Unknown
            ) {
                return Err(format!(
                    "run {} is already terminal ({}); {} is refused",
                    context.binding.run_id,
                    context.binding.state.as_str(),
                    request.action.as_str()
                ));
            }
            let targeted = request.target_index.is_some() || request.child_id.is_some();
            if targeted {
                crate::native_capabilities::require_switch(
                    "targetedStop",
                    context.capabilities.targeted_stop,
                    "targeted child stop",
                )?;
                if request.action != ControlAction::Stop {
                    return Err("targeted child interrupt is not supported by the upstream control inbox; interrupt pauses the whole async run (targeted child stop is supported)".to_string());
                }
                if context.binding.mode != NativeRunMode::Async || context.binding.async_dir.is_none() {
                    return Err("targeted child stop requires a host-bound async run with a verified asyncDir; foreground/sync children cannot be addressed".to_string());
                }
                if let Some(index) = request.target_index {
                    if index > 1_000_000 {
                        return Err(format!("target child index {index} is outside the bounded range"));
                    }
                }
                if let Some(child_id) = &request.child_id {
                    if child_id.trim().is_empty()
                        || child_id.trim() != child_id
                        || child_id.len() > 256
                        || child_id.chars().any(char::is_control)
                    {
                        return Err("target child id must be a bounded printable identifier".to_string());
                    }
                }
            }
            let terminate = context.binding.runner.is_some();
            Ok(if request.action == ControlAction::Stop {
                ControlDecision::Stop {
                    run_id: context.binding.run_id.clone(),
                    terminate,
                }
            } else {
                ControlDecision::Interrupt {
                    run_id: context.binding.run_id.clone(),
                    terminate,
                }
            })
        }
        ControlAction::Resume => {
            if !matches!(
                context.binding.state,
                NativeRunState::Interrupted
                    | NativeRunState::Cancelled
                    | NativeRunState::TimedOut
                    | NativeRunState::Failed
            ) {
                return Err(format!(
                    "run {} in state {} cannot be resumed; only interrupted, stopped, timed out or failed runs require an explicit new child",
                    context.binding.run_id,
                    context.binding.state.as_str()
                ));
            }
            let new_run_id = request
                .new_run_id
                .as_deref()
                .ok_or_else(|| "resume must create a new child run id (never reuses the previous one)".to_string())?;
            validate_run_id(new_run_id)?;
            if new_run_id == context.binding.run_id {
                return Err("resume must create a new run id; reusing the old run id is rejected".to_string());
            }
            let agents = request
                .requested_agents
                .clone()
                .unwrap_or_else(|| context.binding.agents.clone());
            if agents.is_empty() {
                return Err("resume requires at least one validated role".to_string());
            }
            for agent in &agents {
                validate_native_role(agent)?;
            }
            validate_optional_thinking(&context.binding.requested.thinking)?;
            let max_active = context
                .config
                .get("maxActiveAsyncRunsPerSession")
                .and_then(Value::as_u64)
                .ok_or_else(|| "native config maxActiveAsyncRunsPerSession is missing".to_string())?;
            if context.active_async_for_session as u64 >= max_active {
                return Err(format!(
                    "resume rejected: session already has {} active async run(s), maxActiveAsyncRunsPerSession={max_active}",
                    context.active_async_for_session
                ));
            }
            let max_spawns = context
                .config
                .get("maxSubagentSpawnsPerSession")
                .and_then(Value::as_u64)
                .ok_or_else(|| "native config maxSubagentSpawnsPerSession is missing".to_string())?;
            if context.spawns_for_session as u64 >= max_spawns {
                return Err(format!(
                    "resume rejected: session spawn quota exhausted ({} of {max_spawns})",
                    context.spawns_for_session
                ));
            }
            let config_timeout = context
                .config
                .get("timeoutMs")
                .and_then(Value::as_u64)
                .unwrap_or(HOST_DEADLINE_MAX_MS);
            let cap = config_timeout.min(HOST_DEADLINE_MAX_MS);
            let (deadline, source) =
                compute_deadline(context.approval.now_ms, request.requested_timeout_ms, cap)?;
            if deadline <= context.approval.now_ms {
                return Err("resume rejected: computed deadline is not in the future".to_string());
            }
            Ok(ControlDecision::Resume(ResumePlan {
                previous_run_id: context.binding.run_id.clone(),
                new_run_id: new_run_id.to_string(),
                owner_session: context.binding.owner_session.clone(),
                agents,
                host_deadline_at_ms: deadline,
                deadline_source: source,
                approval_id: request.approval.id.clone(),
            }))
        }
        ControlAction::Steer => {
            crate::native_capabilities::require_switch(
                "steer",
                context.capabilities.steer,
                "live steer",
            )?;
            if context.binding.mode != NativeRunMode::Async || context.binding.async_dir.is_none() {
                return Err("live steer requires a host-bound async run with a verified asyncDir; foreground/sync runs are not addressable".to_string());
            }
            if !matches!(
                context.binding.state,
                NativeRunState::Pending | NativeRunState::Running | NativeRunState::Unknown
            ) {
                return Err(format!(
                    "run {} is terminal ({}); steer is refused for a terminal target",
                    context.binding.run_id,
                    context.binding.state.as_str()
                ));
            }
            if request.child_id.is_some() {
                return Err("steer accepts an optional child index only; child id selection is not part of the upstream steer request".to_string());
            }
            if let Some(index) = request.target_index {
                if index > 1_000_000 {
                    return Err(format!("steer target index {index} is outside the bounded range"));
                }
            }
            let (mode, mode_source) = match request.mode.as_deref() {
                Some(mode) => {
                    if !matches!(mode, "steer" | "follow_up" | "auto") {
                        return Err(format!(
                            "steer mode {mode:?} must be one of steer, follow_up or auto; no mode switch is applied"
                        ));
                    }
                    (mode.to_string(), "request".to_string())
                }
                None => ("steer".to_string(), "default".to_string()),
            };
            let message = request
                .message
                .as_deref()
                .map(str::trim)
                .filter(|message| !message.is_empty())
                .ok_or_else(|| "steer requires a non-empty message".to_string())?;
            if message.chars().any(|c| c == '\0') {
                return Err("steer message must not contain NUL".to_string());
            }
            let bytes = message.len();
            if bytes > context.capabilities.limits.steer_max_message_bytes as usize {
                return Err(format!(
                    "steer message is {bytes} bytes; the bounded steerMaxMessageBytes limit is {}",
                    context.capabilities.limits.steer_max_message_bytes
                ));
            }
            let request_id = steer_request_id(&context.binding.run_id, &request.approval.id);
            Ok(ControlDecision::Steer(SteerPlan {
                run_id: context.binding.run_id.clone(),
                request_id,
                mode,
                mode_source,
                target_index: request.target_index,
                message_bytes: bytes,
                message_digest: sha256_hex(message.as_bytes()),
                approval_id: request.approval.id.clone(),
            }))
        }
    }
}

fn steer_request_id(run_id: &str, approval_id: &str) -> String {
    let digest = sha256_hex(format!("anvil-steer:{run_id}:{approval_id}").as_bytes());
    format!("steer-{}-{}", &digest[..16], &digest[16..24])
}

/// Execute a host-approved stop/interrupt against the verified owned runner.
/// Callers must have consumed the approval with [`evaluate_control`] and an
/// `ApprovalLedger` first.
pub fn execute_stop_or_interrupt(
    data_dir: &Path,
    binding: &mut NativeRunBinding,
    action: ControlAction,
    now_ms: u64,
    grace: Duration,
) -> Result<TerminationOutcome, String> {
    if !matches!(action, ControlAction::Stop | ControlAction::Interrupt) {
        return Err("execute_stop_or_interrupt accepts only stop or interrupt".to_string());
    }
    let mut current = binding.clone();
    if current.runner.is_none() && current.mode == NativeRunMode::Async {
        let rows = list_processes()?;
        let _ = bind_runner_identity(data_dir, &mut current, &rows, now_ms)?;
    }
    let parent_pid = current.parent.as_ref().map(|parent| parent.pid);
    let outcome = match current.runner.clone() {
        Some(identity) => terminate_owned_runner(&identity, parent_pid, grace)?,
        None => TerminationOutcome {
            verified_before_signal: false,
            already_gone: true,
            signaled: false,
            gone: true,
            used_sigkill: false,
            detail: "no detached runner bound; state updated only".to_string(),
        },
    };
    if !outcome.gone {
        return Err(format!(
            "owned runner did not exit while {} was requested: {}",
            action.as_str(),
            outcome.detail
        ));
    }
    unregister_owned_run(data_dir, &current.run_id);
    let reason = match action {
        ControlAction::Stop => "stopped by trusted UI user action; no retry",
        ControlAction::Interrupt => {
            "interrupted by trusted UI user action; requires an explicit new child to resume"
        }
        ControlAction::Resume | ControlAction::Steer => unreachable!(),
    };
    let updated = update_binding(data_dir, &current.run_id, now_ms, |binding| {
        binding.state = match action {
            ControlAction::Stop => NativeRunState::Cancelled,
            ControlAction::Interrupt => NativeRunState::Interrupted,
            ControlAction::Resume | ControlAction::Steer => NativeRunState::Interrupted,
        };
        binding.requires_user_action = true;
        binding.state_reason = Some(reason.to_string());
    })?;
    *binding = updated;
    Ok(outcome)
}

// ---------------------------------------------------------------------------
// Guarded native enable path
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleGate {
    pub policy_version: String,
    pub pi_version: String,
    pub pi_subagents_version: String,
    pub host_deadline_max_ms: u64,
    pub allowed_agents: Vec<String>,
    pub allowed_tools: Vec<String>,
    pub args: Vec<String>,
}

/// The guarded native lifecycle gate: the native runtime switch must be active
/// (default on the verified platform; explicit legacy is refused), the bundled
/// policy (PI-SUBAGENT-02/03) must validate, and the generated state must
/// record the PI-SUBAGENT-04 host lifecycle gate. This is the only admission
/// path for host-supervised native sync/async runs and the browser-operator.
pub fn lifecycle_gate(bundle: &BundledPi, data_dir: &Path) -> Result<LifecycleGate, String> {
    if read_mode(data_dir) != SubagentRuntimeMode::Native {
        return Err(
            "native lifecycle requires the native runtime switch; the current runtime switch is legacy"
                .to_string(),
        );
    }
    native_subagents::ensure_native_platform_supported()?;
    let preflight = preflight_native_policy(bundle, data_dir)?;
    let state: NativePolicyState = prepare_native_state(data_dir)?;
    if state.policy.get("lifecycleEnabled") != Some(&Value::Bool(true))
        || state.policy.get("lifecycleVersion") != Some(&Value::from(1))
    {
        return Err("native policy does not record the PI-SUBAGENT-04 host lifecycle gate".to_string());
    }
    crate::native_subagents::assert_auto_resume_disabled(&state.config, false)?;
    Ok(LifecycleGate {
        policy_version: preflight.policy_version,
        pi_version: native_subagents::EXPECTED_PI_VERSION.to_string(),
        pi_subagents_version: native_subagents::EXPECTED_PI_SUBAGENTS_VERSION.to_string(),
        host_deadline_max_ms: HOST_DEADLINE_MAX_MS,
        allowed_agents: preflight.allowed_agents,
        allowed_tools: preflight.allowed_tools,
        args: preflight.args,
    })
}

/// Sanitized public summary of a binding for logs/evidence (no content,
/// model output or thinking text beyond requested ids).
#[must_use]
pub fn binding_summary(binding: &NativeRunBinding) -> Value {
    json!({
        "runId": binding.run_id,
        "ownerSessionPresent": !binding.owner_session.is_empty(),
        "mode": binding.mode.as_str(),
        "operation": binding.operation.as_str(),
        "agents": binding.agents,
        "requestedModel": binding.requested.model,
        "requestedThinking": binding.requested.thinking,
        "timeoutMs": binding.requested.timeout_ms,
        "createdAtMs": binding.created_at_ms,
        "hostDeadlineAtMs": binding.host_deadline_at_ms,
        "deadlineSource": binding.deadline_source,
        "state": binding.state.as_str(),
        "requiresUserAction": binding.requires_user_action,
        "hasParent": binding.parent.is_some(),
        "runnerPid": binding.runner.as_ref().map(|runner| runner.pid),
        "runnerPgidPresent": binding.runner.is_some(),
        "deliveryChannel": binding.delivery_channel.map(DeliveryChannel::as_str),
    })
}

// ---------------------------------------------------------------------------
// Host-owned status views and trusted-UI controls (PI-SUBAGENT-06)
// ---------------------------------------------------------------------------

const STATUS_TEXT_LIMIT: usize = 240;
const STATUS_LIST_LIMIT: usize = 20;

fn clip_status_text(text: &str) -> String {
    let mut trimmed: String = text.chars().take(STATUS_TEXT_LIMIT).collect();
    if text.chars().count() > STATUS_TEXT_LIMIT {
        trimmed.push_str("...");
    }
    trimmed
}

/// One child's layered model/thinking evidence in a host status view. No
/// prompt, child output or thinking text is ever included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeChildEvidenceView {
    pub index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    pub requested_model: crate::subagents::ModelValue,
    pub requested_thinking: crate::subagents::ModelValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_model: Option<crate::subagents::ReportedModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_thinking: Option<crate::subagents::ModelValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_model: Option<crate::subagents::ReportedModel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub observed_assistant: Vec<crate::subagents::AssistantModelObservation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    #[serde(default)]
    pub late: bool,
    pub requested_vs_reported: String,
    pub thinking_vs_requested: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<crate::subagents::ChildProgress>,
}

/// Sanitized evidence document carried by the host status view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeEvidenceView {
    pub status: String,
    pub requested_model: crate::subagents::ModelValue,
    pub requested_thinking: crate::subagents::ModelValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_model: Option<crate::subagents::ReportedModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_thinking: Option<crate::subagents::ModelValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_model: Option<crate::subagents::ReportedModel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub observed_assistant: Vec<crate::subagents::AssistantModelObservation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    #[serde(default)]
    pub late: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub late_observations: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<NativeChildEvidenceView>,
}

/// One native run as the chat panel reads it: durable binding state plus the
/// sanitized layered model/thinking evidence. Never includes task text, child
/// output or thinking text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeRunStatusView {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    pub mode: NativeRunMode,
    pub operation: NativeRunOperation,
    pub agents: Vec<String>,
    pub requested: RequestedParams,
    pub state: NativeRunState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_reason: Option<String>,
    pub requires_user_action: bool,
    pub created_at_ms: u64,
    pub host_deadline_at_ms: u64,
    pub deadline_source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_observed_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_notify_observed_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_channel: Option<DeliveryChannel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub has_parent: bool,
    pub has_runner: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_evidence: Option<NativeEvidenceView>,
    /// Stable source layer for the state shown: `host_binding`.
    pub status_source: String,
    /// Host-supported controls for this state (`interrupt`/`stop`/`resume`);
    /// steer is reported separately through `steerSupported`/`steerModes`.
    pub supported_controls: Vec<String>,
    pub steer_supported: bool,
    /// Exact steer modes exposed by the host when `steerSupported` is true;
    /// empty otherwise. Never inferred from the UI copy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steer_modes: Vec<String>,
    /// True only when the opt-in `explicitResume` switch is enabled; the UI
    /// then collects a follow-up message and the host starts a new upstream
    /// child after revalidation.
    #[serde(default)]
    pub explicit_resume_supported: bool,
}

/// One steer target's observed upstream delivery state. `delivered` means the
/// child consumed the input (a user message matched), not that the model
/// complied with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteerTargetView {
    pub index: u32,
    pub state: String,
}

/// Host-side steer receipt: `applied` is the host's committed request write;
/// `delivery` is observed from the upstream `status.json` steering record.
/// This is never model compliance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeSteerReceiptView {
    pub request_id: String,
    pub mode: String,
    pub mode_source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_target_index: Option<u32>,
    /// `delivered` | `queued` | `failed` | `pending` | `unknown`.
    pub delivery_status: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub target_states: Vec<SteerTargetView>,
    pub runtime_state: String,
    /// Always false: an acknowledgement or consumption is not compliance.
    pub receipt_is_compliance: bool,
    pub observed_at_ms: u64,
}

/// Receipt for one trusted-UI control action. `phase` distinguishes a host
/// receipt (`applied`) from a validated resume plan (`planned`); `started`
/// says whether the host actually applied/started something (resume is false
/// in plan mode and true after an explicit opt-in upstream resume).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeControlReceipt {
    pub action: String,
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_run_id: Option<String>,
    /// `applied` | `planned`.
    pub phase: String,
    pub state: String,
    pub started: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub termination: Option<TerminationOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_plan: Option<ResumePlan>,
    /// Host-observed delivery status for steer (`delivered`/`queued`/...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_status: Option<String>,
    /// Detailed steer receipt separating host application, upstream delivery
    /// and runtime state; explicitly not model compliance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steer: Option<NativeSteerReceiptView>,
    /// Which upstream control mechanism applied the action (`upstream-steer-inbox`,
    /// `upstream-stop-inbox`, `upstream-interrupt-inbox`, `upstream-resume-rpc`,
    /// `verified-termination`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_control: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_id: Option<String>,
    pub detail: String,
}

fn evidence_view(document: &crate::subagents::ModelEvidenceDocument) -> NativeEvidenceView {
    let children: Vec<NativeChildEvidenceView> = document
        .children
        .iter()
        .map(|child| NativeChildEvidenceView {
            index: child.index,
            agent: child.agent.clone(),
            requested_model: child.requested_model.clone(),
            requested_thinking: child.requested_thinking.clone(),
            effective_model: child.effective_model.clone(),
            effective_thinking: child.effective_thinking.clone(),
            launch_model: child.launch_model.clone(),
            launch_thinking: child.launch_thinking.clone(),
            resolved_model: child.resolved_model.clone(),
            observed_assistant: child.observed_assistant.iter().take(STATUS_LIST_LIMIT).cloned().collect(),
            conflicts: child
                .conflicts
                .iter()
                .take(STATUS_LIST_LIMIT)
                .map(|entry| clip_status_text(entry))
                .collect(),
            late: child.late,
            requested_vs_reported: child.requested_vs_reported.clone(),
            thinking_vs_requested: child.thinking_vs_requested.clone(),
            status: child.status.clone(),
            progress: child.progress.clone(),
        })
        .collect();
    let first = document.children.first();
    let late = !document.late_observations.is_empty()
        || document.children.iter().any(|child| child.late);
    NativeEvidenceView {
        status: document.status.clone(),
        requested_model: document.requested_model.clone(),
        requested_thinking: document.requested_thinking.clone(),
        effective_model: first.and_then(|child| child.effective_model.clone()),
        effective_thinking: first.and_then(|child| child.effective_thinking.clone()),
        launch_model: first.and_then(|child| child.launch_model.clone()),
        launch_thinking: first.and_then(|child| child.launch_thinking.clone()),
        resolved_model: first.and_then(|child| child.resolved_model.clone()),
        observed_assistant: first
            .map(|child| child.observed_assistant.iter().take(STATUS_LIST_LIMIT).cloned().collect())
            .unwrap_or_default(),
        conflicts: document
            .conflicts
            .iter()
            .take(STATUS_LIST_LIMIT)
            .map(|entry| clip_status_text(entry))
            .collect(),
        late,
        late_observations: document
            .late_observations
            .iter()
            .take(STATUS_LIST_LIMIT)
            .map(|entry| clip_status_text(entry))
            .collect(),
        children,
    }
}

fn supported_controls(state: NativeRunState) -> Vec<String> {
    match state {
        NativeRunState::Pending | NativeRunState::Running | NativeRunState::Unknown => {
            vec!["interrupt".to_string(), "stop".to_string()]
        }
        NativeRunState::Interrupted
        | NativeRunState::Cancelled
        | NativeRunState::TimedOut
        | NativeRunState::Failed => vec!["resume".to_string()],
        NativeRunState::Completed => Vec::new(),
    }
}

fn run_status_view(
    binding: &NativeRunBinding,
    evidence: Option<&crate::subagents::ModelEvidenceDocument>,
    capabilities: &crate::native_capabilities::AdvancedCapabilitiesConfig,
) -> NativeRunStatusView {
    let live = matches!(
        binding.state,
        NativeRunState::Pending | NativeRunState::Running | NativeRunState::Unknown
    );
    let steer_supported = capabilities.steer
        && binding.mode == NativeRunMode::Async
        && binding.async_dir.is_some()
        && live;
    let steer_modes = if steer_supported {
        vec![
            "steer".to_string(),
            "follow_up".to_string(),
            "auto".to_string(),
        ]
    } else {
        Vec::new()
    };
    NativeRunStatusView {
        run_id: binding.run_id.clone(),
        tool_call_id: evidence.and_then(|document| document.identity.tool_call_id.clone()),
        mode: binding.mode,
        operation: binding.operation,
        agents: binding.agents.clone(),
        requested: binding.requested.clone(),
        state: binding.state,
        state_reason: binding.state_reason.as_deref().map(clip_status_text),
        requires_user_action: binding.requires_user_action,
        created_at_ms: binding.created_at_ms,
        host_deadline_at_ms: binding.host_deadline_at_ms,
        deadline_source: binding.deadline_source.clone(),
        last_observed_at_ms: binding.last_observed_at_ms,
        native_notify_observed_at_ms: binding.native_notify_observed_at_ms,
        delivery_channel: binding.delivery_channel,
        delivered_at_ms: binding.delivered_at_ms,
        label: binding.label.clone(),
        has_parent: binding.parent.is_some(),
        has_runner: binding.runner.is_some(),
        model_evidence: evidence.map(evidence_view),
        status_source: "host_binding".to_string(),
        supported_controls: supported_controls(binding.state),
        steer_supported,
        steer_modes,
        explicit_resume_supported: capabilities.explicit_resume,
    }
}

fn ensure_native_mode_for_control(data_dir: &Path) -> Result<(), String> {
    if read_mode(data_dir) != SubagentRuntimeMode::Native {
        return Err(
            "native subagents are disabled because the runtime switch is legacy; this native control is refused"
                .to_string(),
        );
    }
    Ok(())
}

fn load_owned_binding(
    data_dir: &Path,
    owner_session: &str,
    run_id: &str,
) -> Result<NativeRunBinding, String> {
    validate_owner_session(owner_session)?;
    validate_run_id(run_id)?;
    let binding = load_binding(data_dir, run_id)?;
    if binding.owner_session != owner_session {
        return Err(format!(
            "cross-session refusal: native run {run_id} belongs to another session"
        ));
    }
    Ok(binding)
}

/// Read-only list of native runs owned by one session. In legacy mode this is
/// empty so the untouched legacy UI receives no noise; a corrupt native policy
/// in native mode fails closed with an explicit error.
pub fn session_run_statuses(
    data_dir: &Path,
    owner_session: &str,
) -> Result<Vec<NativeRunStatusView>, String> {
    validate_owner_session(owner_session)?;
    if read_mode(data_dir) != SubagentRuntimeMode::Native {
        return Ok(Vec::new());
    }
    let config = load_config(data_dir)?;
    crate::native_subagents::assert_auto_resume_disabled(&config, false)?;
    let capabilities = crate::native_capabilities::advanced_capabilities(data_dir)?;
    let mut out = Vec::new();
    for binding in list_bindings(data_dir)? {
        if binding.owner_session != owner_session {
            continue;
        }
        let evidence = crate::subagents::load_model_evidence(data_dir, &binding.run_id)?;
        out.push(run_status_view(&binding, evidence.as_ref(), &capabilities));
    }
    Ok(out)
}

/// Read-only status for one run owned by this session. Cross-session and
/// missing targets are explicit errors; legacy mode refuses the request.
pub fn session_run_status(
    data_dir: &Path,
    owner_session: &str,
    run_id: &str,
) -> Result<NativeRunStatusView, String> {
    ensure_native_mode_for_control(data_dir)?;
    let config = load_config(data_dir)?;
    crate::native_subagents::assert_auto_resume_disabled(&config, false)?;
    let capabilities = crate::native_capabilities::advanced_capabilities(data_dir)?;
    let binding = load_owned_binding(data_dir, owner_session, run_id)?;
    let evidence = crate::subagents::load_model_evidence(data_dir, &binding.run_id)?;
    Ok(run_status_view(&binding, evidence.as_ref(), &capabilities))
}

/// Reattach to a native run: validate ownership and, only for a live binding,
/// perform one bounded authoritative observation (`status.json` / incremental
/// evidence refresh, never a full-log scan). Terminal and interrupted runs are
/// returned as stored; nothing is replayed, resumed or spawned.
pub fn reattach_session_run(
    data_dir: &Path,
    owner_session: &str,
    run_id: &str,
    now_ms: u64,
) -> Result<NativeRunStatusView, String> {
    ensure_native_mode_for_control(data_dir)?;
    let config = load_config(data_dir)?;
    crate::native_subagents::assert_auto_resume_disabled(&config, false)?;
    let capabilities = crate::native_capabilities::advanced_capabilities(data_dir)?;
    let mut binding = load_owned_binding(data_dir, owner_session, run_id)?;
    if matches!(
        binding.state,
        NativeRunState::Pending | NativeRunState::Running | NativeRunState::Unknown
    ) {
        let (mut updated, _observation) = observe_and_update(data_dir, &binding.run_id, now_ms)?;
        if updated.mode == NativeRunMode::Async && updated.runner.is_none() {
            if let Ok(rows) = list_processes() {
                let _ = bind_runner_identity(data_dir, &mut updated, &rows, now_ms);
            }
        }
        binding = updated;
    }
    let evidence = crate::subagents::load_model_evidence(data_dir, &binding.run_id)?;
    Ok(run_status_view(&binding, evidence.as_ref(), &capabilities))
}

fn generate_resume_run_id(
    data_dir: &Path,
    previous_run_id: &str,
    approval_id: &str,
    now_ms: u64,
) -> Result<String, String> {
    let seed = format!("{previous_run_id}:{approval_id}:{now_ms}");
    let hash = sha256_hex(seed.as_bytes());
    let bindings_dir = lifecycle_root(data_dir)?.join(BINDINGS_DIR);
    for attempt in 0..16u32 {
        let mut candidate = format!("resume-{now_ms}-{}", &hash[..12]);
        if attempt > 0 {
            candidate.push_str(&format!("-{attempt}"));
        }
        validate_run_id(&candidate)?;
        if candidate == previous_run_id {
            continue;
        }
        if !bindings_dir.join(format!("{candidate}.json")).exists() {
            return Ok(candidate);
        }
    }
    Err("could not allocate a unique resume run id".to_string())
}


// ---------------------------------------------------------------------------
// PI-SUBAGENT-07 upstream control inbox + explicit resume bridge
// ---------------------------------------------------------------------------

/// Host context for explicit resume (bundled runtime + validated model data).
#[derive(Debug, Clone, Default)]
pub struct NativeControlHost<'a> {
    pub bundle: Option<&'a BundledPi>,
    pub parent_model: Option<String>,
    pub catalog: Vec<crate::subagents::ModelCatalogEntry>,
}

fn run_status_snapshot(
    data_dir: &Path,
    binding: &NativeRunBinding,
) -> Result<Option<Value>, String> {
    let Some(artifacts) = run_artifact_paths(data_dir, binding)? else {
        return Ok(None);
    };
    match read_bounded(&artifacts.status, MAX_ARTIFACT_BYTES)? {
        None => Ok(None),
        Some(bytes) => {
            let value: Value = serde_json::from_slice(&bytes)
                .map_err(|error| format!("status.json is not valid JSON: {error}"))?;
            if let Some(found) = run_id_of(&value) {
                if found != binding.run_id {
                    return Err(format!(
                        "status.json belongs to run {found}, not {}",
                        binding.run_id
                    ));
                }
            }
            Ok(Some(value))
        }
    }
}

fn raw_status_state(status: &Value) -> String {
    status
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string()
}

fn status_is_live_state(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "running" | "queued" | "pending" | "starting" | "active"
    )
}

fn status_is_terminal_state(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "complete" | "completed" | "done" | "success" | "succeeded" | "failed" | "error"
            | "errored" | "cancelled" | "canceled" | "stopped" | "aborted" | "timed_out"
            | "timedout" | "timeout" | "deadline_exceeded" | "paused" | "interrupted"
    )
}

fn control_inbox_dir(data_dir: &Path, binding: &NativeRunBinding) -> Result<PathBuf, String> {
    let async_dir = binding.async_dir.as_deref().ok_or_else(|| {
        "upstream control inbox requires a host-bound async run with a verified asyncDir".to_string()
    })?;
    validate_async_dir(data_dir, &binding.run_id, async_dir)?;
    let async_path = PathBuf::from(async_dir);
    if !async_path.is_dir() {
        return Err(format!(
            "async run directory {} is not live; upstream control inbox is unavailable",
            async_path.display()
        ));
    }
    let control = async_path.join("control");
    match std::fs::symlink_metadata(&control) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err("upstream control inbox path is not a regular directory".to_string());
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            ensure_private_dir(&control)?;
        }
        Err(error) => return Err(format!("stat control inbox: {error}")),
    }
    Ok(control)
}

fn ensure_control_subdir(control: &Path, name: &str) -> Result<PathBuf, String> {
    let dir = control.join(name);
    match std::fs::symlink_metadata(&dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(format!("control inbox subdirectory {name} is invalid"));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            ensure_private_dir(&dir)?;
        }
        Err(error) => return Err(format!("stat control inbox subdirectory {name}: {error}")),
    }
    Ok(dir)
}

fn write_control_json_atomic(path: &Path, value: &Value) -> Result<(), String> {
    if path.exists() {
        return Err(format!(
            "control request {} already exists (duplicate request id rejected)",
            path.display()
        ));
    }
    let bytes = serde_json::to_vec(value).map_err(|error| error.to_string())?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "control request path has no file name".to_string())?;
    let temporary = path.with_file_name(format!("{file_name}.tmp"));
    write_private_file(&temporary, &bytes)?;
    std::fs::rename(&temporary, path)
        .map_err(|error| format!("commit control request {}: {error}", path.display()))?;
    Ok(())
}

fn steering_observation_from_status(
    status: &Value,
    request_id: &str,
) -> Option<(String, Vec<SteerTargetView>)> {
    let recent = status.pointer("/steering/recent")?.as_array()?;
    let entry = recent
        .iter()
        .find(|item| item.get("id").and_then(Value::as_str) == Some(request_id))?;
    let mut targets = Vec::new();
    if let Some(list) = entry.get("targets").and_then(Value::as_array) {
        for target in list {
            targets.push(SteerTargetView {
                index: target.get("index").and_then(Value::as_u64).unwrap_or(0) as u32,
                state: target
                    .get("state")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string(),
            });
        }
    }
    let states: Vec<&str> = targets.iter().map(|target| target.state.as_str()).collect();
    let delivery_status = if !states.is_empty()
        && states
            .iter()
            .all(|state| matches!(*state, "delivered" | "recovered"))
    {
        "delivered"
    } else if !states.is_empty()
        && states
            .iter()
            .all(|state| matches!(*state, "failed" | "late"))
    {
        "failed"
    } else if states
        .iter()
        .any(|state| matches!(*state, "queued" | "routed" | "scheduled" | "pending"))
    {
        "queued"
    } else if states.is_empty() {
        "unknown"
    } else {
        "failed"
    };
    Some((delivery_status.to_string(), targets))
}

fn wait_steer_delivery(
    data_dir: &Path,
    binding: &NativeRunBinding,
    request_id: &str,
    timeout_ms: u64,
) -> Result<(Option<(String, Vec<SteerTargetView>)>, u64), String> {
    let started = Instant::now();
    let mut last = None;
    loop {
        if let Some(status) = run_status_snapshot(data_dir, binding)? {
            if let Some(observed) = steering_observation_from_status(&status, request_id) {
                if matches!(observed.0.as_str(), "delivered" | "failed") {
                    return Ok((Some(observed), started.elapsed().as_millis() as u64));
                }
                last = Some(observed);
            }
        }
        let elapsed = started.elapsed().as_millis() as u64;
        if elapsed >= timeout_ms {
            if last.is_none() {
                if let Some(status) = run_status_snapshot(data_dir, binding)? {
                    last = steering_observation_from_status(&status, request_id);
                }
            }
            return Ok((last, elapsed));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn child_target_from_status(
    status: &Value,
    target_index: Option<u32>,
    child_id: Option<&str>,
) -> Result<(u32, String, String), String> {
    let steps = status
        .get("steps")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if steps.is_empty() {
        return Err("authoritative status has no child steps to target".to_string());
    }
    if let Some(child_id) = child_id {
        let mut matches: Vec<(usize, String, String)> = Vec::new();
        for (index, step) in steps.iter().enumerate() {
            let mut candidates: Vec<String> = Vec::new();
            for key in ["childId", "workflowKey", "runId"] {
                if let Some(value) = step.get(key).and_then(Value::as_str) {
                    candidates.push(value.to_string());
                }
            }
            candidates.push(format!("step:{index}"));
            if candidates.iter().any(|candidate| candidate == child_id) {
                let canonical = candidates
                    .first()
                    .cloned()
                    .unwrap_or_else(|| format!("step:{index}"));
                let status = step
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string();
                matches.push((index, canonical, status));
            }
        }
        if matches.len() > 1 {
            return Err(format!(
                "child id {child_id:?} is ambiguous in the authoritative status"
            ));
        }
        let (index, canonical, step_status) = matches
            .pop()
            .ok_or_else(|| format!("child id {child_id:?} was not found in the run status"))?;
        if let Some(explicit) = target_index {
            if explicit as usize != index {
                return Err(format!(
                    "child id {child_id:?} resolves to index {index}, not requested index {explicit}"
                ));
            }
        }
        return Ok((index as u32, canonical, step_status));
    }
    let index = target_index.ok_or_else(|| "missing child target".to_string())? as usize;
    let step = steps
        .get(index)
        .ok_or_else(|| format!("child index {index} is out of range ({} children)", steps.len()))?;
    let canonical = step
        .get("childId")
        .or_else(|| step.get("workflowKey"))
        .or_else(|| step.get("runId"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("step:{index}"));
    let status = step
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    Ok((index as u32, canonical, status))
}

fn step_status_from_status(status: &Value, index: u32) -> Option<String> {
    status
        .get("steps")
        .and_then(Value::as_array)
        .and_then(|steps| steps.get(index as usize))
        .and_then(|step| step.get("status"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn runner_gone_for_binding(_data_dir: &Path, binding: &NativeRunBinding) -> Result<bool, String> {
    if let Some(runner) = &binding.runner {
        let rows = list_processes()?;
        return Ok(!process_is_alive(runner, &rows));
    }
    if binding.mode == NativeRunMode::Async {
        let rows = list_processes()?;
        return Ok(find_runner_row(&rows, &binding.run_id).is_none());
    }
    Ok(true)
}

fn wait_for_predicate(
    timeout: Duration,
    mut check: impl FnMut() -> Result<bool, String>,
) -> Result<bool, String> {
    let started = Instant::now();
    loop {
        if check()? {
            return Ok(true);
        }
        if started.elapsed() >= timeout {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn execute_steer_control(
    data_dir: &Path,
    binding: &mut NativeRunBinding,
    request: &NativeControlRequest,
    plan: &SteerPlan,
    capabilities: &crate::native_capabilities::AdvancedCapabilitiesConfig,
    now_ms: u64,
) -> Result<NativeControlReceipt, String> {
    let message = request
        .message
        .as_deref()
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .ok_or_else(|| "steer requires a non-empty message".to_string())?;
    let status = run_status_snapshot(data_dir, binding)?
        .ok_or_else(|| "steer requires a live authoritative status.json; no request was sent".to_string())?;
    let raw_state = raw_status_state(&status);
    if !status_is_live_state(&raw_state) {
        if status_is_terminal_state(&raw_state) {
            let (updated, _) = observe_and_update(data_dir, &binding.run_id, now_ms)?;
            let _ = updated.requires_user_action;
            return Err(format!(
                "upstream target is already terminal ({raw_state}); steer refused"
            ));
        }
        return Err(format!(
            "upstream run state {raw_state:?} is not steerable (running/queued required); no request was sent"
        ));
    }
    let control = control_inbox_dir(data_dir, binding)?;
    let steer_dir = ensure_control_subdir(&control, "steer-requests")?;
    if control.join("steer-inbox-closed.json").exists() {
        return Err("upstream steer inbox is closed; the run stopped accepting steering and no request was sent".to_string());
    }
    let pending = std::fs::read_dir(&steer_dir)
        .map_err(|error| format!("read steer inbox: {error}"))?
        .filter_map(std::result::Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".json"))
        .count();
    if pending >= capabilities.limits.steer_max_pending_per_run as usize {
        return Err(format!(
            "steer queue bound reached: {pending} pending request(s), bounded steerMaxPendingPerRun is {}",
            capabilities.limits.steer_max_pending_per_run
        ));
    }
    let file_name = format!("{:013}-{}.json", now_ms, plan.request_id);
    let request_path = steer_dir.join(file_name);
    let mut body = json!({
        "type": "steer",
        "id": plan.request_id,
        "ts": now_ms,
        "message": message,
        "mode": plan.mode,
        "source": "anvil-host-ui",
    });
    if let Some(index) = plan.target_index {
        body["targetIndex"] = json!(index);
    }
    write_control_json_atomic(&request_path, &body)?;
    let (observed, waited_ms) = wait_steer_delivery(
        data_dir,
        binding,
        &plan.request_id,
        capabilities.limits.steer_receipt_timeout_ms as u64,
    )?;
    let observed_at_ms = now_ms.saturating_add(waited_ms);
    let updated = observe_and_update(data_dir, &binding.run_id, observed_at_ms)
        .map(|(binding, _)| binding)
        .unwrap_or_else(|_| binding.clone());
    *binding = updated;
    let (delivery_status, target_states) =
        observed.unwrap_or_else(|| ("pending".to_string(), Vec::new()));
    let runtime_state = run_status_snapshot(data_dir, binding)
        .ok()
        .flatten()
        .map(|status| raw_status_state(&status))
        .unwrap_or_else(|| binding.state.as_str().to_string());
    let steer = NativeSteerReceiptView {
        request_id: plan.request_id.clone(),
        mode: plan.mode.clone(),
        mode_source: plan.mode_source.clone(),
        requested_target_index: plan.target_index,
        delivery_status: delivery_status.clone(),
        target_states,
        runtime_state: runtime_state.clone(),
        receipt_is_compliance: false,
        observed_at_ms,
    };
    Ok(NativeControlReceipt {
        action: "steer".to_string(),
        run_id: plan.run_id.clone(),
        new_run_id: None,
        phase: "applied".to_string(),
        state: binding.state.as_str().to_string(),
        started: false,
        termination: None,
        resume_plan: None,
        delivery_status: Some(delivery_status.clone()),
        steer: Some(steer),
        upstream_control: Some("upstream-steer-inbox".to_string()),
        target_index: plan.target_index,
        child_id: None,
        detail: format!(
            "host applied steer request {} (mode {} from {}); upstream delivery status is {delivery_status} for runtime state {runtime_state}; an acknowledgement/consumption is not model compliance",
            plan.request_id, plan.mode, plan.mode_source
        ),
    })
}

fn execute_upstream_stop_or_interrupt(
    data_dir: &Path,
    binding: &mut NativeRunBinding,
    action: ControlAction,
    request: &NativeControlRequest,
    capabilities: &crate::native_capabilities::AdvancedCapabilitiesConfig,
    now_ms: u64,
    grace: Duration,
) -> Result<(TerminationOutcome, String, Option<u32>, Option<String>), String> {
    let timeout = Duration::from_millis(capabilities.limits.control_grace_ms as u64);
    let status = run_status_snapshot(data_dir, binding)?;
    let Some(status) = status else {
        return Err("upstream control requires an authoritative status.json; no request was sent".to_string());
    };
    let raw_state = raw_status_state(&status);
    if status_is_terminal_state(&raw_state) {
        let (updated, _) = observe_and_update(data_dir, &binding.run_id, now_ms)?;
        let _ = updated;
        return Err(format!(
            "upstream target is already terminal ({raw_state}); {} refused",
            action.as_str()
        ));
    }
    if !status_is_live_state(&raw_state) {
        return Err(format!(
            "upstream run state {raw_state:?} is not stoppable/interruptible"
        ));
    }
    if binding.runner.is_none() && binding.mode == NativeRunMode::Async {
        let rows = list_processes()?;
        let _ = bind_runner_identity(data_dir, binding, &rows, now_ms);
    }
    let control = control_inbox_dir(data_dir, binding)?;
    match action {
        ControlAction::Stop => {
            if request.target_index.is_some() || request.child_id.is_some() {
                let (index, canonical, step_status) = child_target_from_status(
                    &status,
                    request.target_index,
                    request.child_id.as_deref(),
                )?;
                if !matches!(step_status.as_str(), "pending" | "running") {
                    return Err(format!(
                        "target child {} in state {step_status} is already terminal; targeted stop refused",
                        index
                    ));
                }
                let stop_dir = ensure_control_subdir(&control, "stop-requests")?;
                if control.join("stop-inbox-closed.json").exists() {
                    return Err("upstream stop inbox is closed; retry after the runner is observed to exit".to_string());
                }
                let file_name = format!("{:013}-{}.json", now_ms, sha256_hex(format!("stop:{}:{}", binding.run_id, request.approval.id).as_bytes()));
                let request_path = stop_dir.join(file_name);
                let body = json!({
                    "type": "stop",
                    "ts": now_ms,
                    "source": "anvil-host-ui-targeted-child",
                    "targetIndex": index,
                    "childId": canonical,
                });
                write_control_json_atomic(&request_path, &body)?;
                let stopped_child = wait_for_predicate(timeout, || {
                    let current = run_status_snapshot(data_dir, binding)?;
                    Ok(match current {
                        Some(current) => {
                            let state = raw_status_state(&current);
                            let step = step_status_from_status(&current, index);
                            let step_stopped = step.as_deref() == Some("stopped");
                            let other_active = current
                                .get("steps")
                                .and_then(Value::as_array)
                                .map(|steps| {
                                    steps.iter().enumerate().any(|(other_index, step)| {
                                        other_index != index as usize
                                            && matches!(
                                                step.get("status").and_then(Value::as_str),
                                                Some("pending" | "running" | "paused")
                                            )
                                    })
                                })
                                .unwrap_or(false);
                            if !step_stopped {
                                false
                            } else if other_active {
                                true
                            } else {
                                // The stopped child was the last active step: wait
                                // for the runner terminal state/process exit so the
                                // receipt does not race a half-published stop.
                                status_is_terminal_state(&state)
                                    && runner_gone_for_binding(data_dir, binding)?
                            }
                        }
                        None => true,
                    })
                })?;
                if stopped_child {
                    let (updated, _) = observe_and_update(data_dir, &binding.run_id, now_ms)?;
                    *binding = updated;
                    let gone = runner_gone_for_binding(data_dir, binding)?;
                    let other_active = run_status_snapshot(data_dir, binding)
                        .ok()
                        .flatten()
                        .map(|current| {
                            current
                                .get("steps")
                                .and_then(Value::as_array)
                                .map(|steps| {
                                    steps.iter().enumerate().any(|(other_index, step)| {
                                        other_index != index as usize
                                            && matches!(
                                                step.get("status").and_then(Value::as_str),
                                                Some("pending" | "running" | "paused")
                                            )
                                    })
                                })
                                .unwrap_or(false)
                        })
                        .unwrap_or(false);
                    // A single targeted stop that leaves no active child makes
                    // upstream publish `failed` (the child was aborted); the
                    // trusted user stop owns this terminal state, so classify it
                    // as cancelled without wake/retry instead of a failure.
                    if !other_active
                        && matches!(
                            binding.state,
                            NativeRunState::Failed | NativeRunState::Completed | NativeRunState::Cancelled
                        )
                    {
                        update_binding(data_dir, &binding.run_id, now_ms, |binding| {
                            binding.state = NativeRunState::Cancelled;
                            binding.requires_user_action = true;
                            binding.state_reason = Some(
                                "targeted child stopped by trusted UI user action (last active child); no retry or wake".to_string(),
                            );
                        })?;
                        *binding = load_binding(data_dir, &binding.run_id)?;
                    }
                    return Ok((
                        TerminationOutcome {
                            verified_before_signal: false,
                            already_gone: gone,
                            signaled: false,
                            gone,
                            used_sigkill: false,
                            detail: format!(
                                "upstream targeted child stop acknowledged for child {} (index {})",
                                canonical, index
                            ),
                        },
                        "upstream-stop-inbox-targeted".to_string(),
                        Some(index),
                        Some(canonical),
                    ));
                }
                // Targeted child stop was not observed within the grace bound:
                // fall back to the verified owned-runner termination so no
                // orphan remains, and record the wider fallback explicitly.
                let outcome = execute_stop_or_interrupt(data_dir, binding, ControlAction::Stop, now_ms, grace)?;
                return Ok((
                    outcome,
                    "verified-termination-fallback".to_string(),
                    Some(index),
                    Some(canonical),
                ));
            }
            let stop_dir = ensure_control_subdir(&control, "stop-requests")?;
            if control.join("stop-inbox-closed.json").exists() {
                return Err("upstream stop inbox is closed; retry after the runner is observed to exit".to_string());
            }
            let file_name = format!("{:013}-{}.json", now_ms, sha256_hex(format!("stop:{}:{}", binding.run_id, request.approval.id).as_bytes()));
            let request_path = stop_dir.join(file_name);
            write_control_json_atomic(
                &request_path,
                &json!({"type": "stop", "ts": now_ms, "source": "anvil-host-ui"}),
            )?;
            let finished = wait_for_predicate(timeout, || {
                let current = run_status_snapshot(data_dir, binding)?;
                let state = current.as_ref().map(raw_status_state).unwrap_or_else(|| "unknown".to_string());
                Ok(status_is_terminal_state(&state) && runner_gone_for_binding(data_dir, binding)?)
            })?;
            if finished {
                let (updated, _) = observe_and_update(data_dir, &binding.run_id, now_ms)?;
                *binding = updated;
                update_binding(data_dir, &binding.run_id, now_ms, |binding| {
                    if binding.state == NativeRunState::Cancelled
                        || binding.state == NativeRunState::Completed
                        || binding.state == NativeRunState::Failed
                    {
                        if binding.state == NativeRunState::Completed {
                            binding.state = NativeRunState::Cancelled;
                        }
                    } else {
                        binding.state = NativeRunState::Cancelled;
                    }
                    binding.requires_user_action = true;
                    binding.state_reason = Some("stopped by trusted UI user action (upstream stop inbox); no retry".to_string());
                })?;
                *binding = load_binding(data_dir, &binding.run_id)?;
                let gone = runner_gone_for_binding(data_dir, binding)?;
                return Ok((
                    TerminationOutcome {
                        verified_before_signal: false,
                        already_gone: gone,
                        signaled: false,
                        gone,
                        used_sigkill: false,
                        detail: "upstream stop request acknowledged and runner exited".to_string(),
                    },
                    "upstream-stop-inbox".to_string(),
                    None,
                    None,
                ));
            }
            let outcome = execute_stop_or_interrupt(data_dir, binding, ControlAction::Stop, now_ms, grace)?;
            Ok((outcome, "verified-termination-fallback".to_string(), None, None))
        }
        ControlAction::Interrupt => {
            if request.target_index.is_some() || request.child_id.is_some() {
                return Err("targeted child interrupt is not supported; interrupt pauses the whole async run".to_string());
            }
            if control.join("stop-inbox-closed.json").exists() {
                return Err("upstream interrupt inbox is closed; retry after the runner is observed to exit".to_string());
            }
            let request_path = control.join("interrupt.json");
            let temporary = control.join("interrupt.json.tmp");
            write_private_file(
                &temporary,
                &serde_json::to_vec(&json!({"type": "interrupt", "ts": now_ms, "source": "anvil-host-ui"}))
                    .map_err(|error| error.to_string())?,
            )?;
            std::fs::rename(&temporary, &request_path)
                .map_err(|error| format!("commit interrupt request: {error}"))?;
            let paused = wait_for_predicate(timeout, || {
                let current = run_status_snapshot(data_dir, binding)?;
                let state = current.as_ref().map(raw_status_state).unwrap_or_else(|| "unknown".to_string());
                Ok(state == "paused" && runner_gone_for_binding(data_dir, binding)?)
            })?;
            if paused {
                let (updated, _) = observe_and_update(data_dir, &binding.run_id, now_ms)?;
                *binding = updated;
                update_binding(data_dir, &binding.run_id, now_ms, |binding| {
                    binding.state = NativeRunState::Interrupted;
                    binding.requires_user_action = true;
                    binding.state_reason = Some(
                        "interrupted (paused) by trusted UI user action via upstream interrupt inbox; requires an explicit new child to resume"
                            .to_string(),
                    );
                })?;
                *binding = load_binding(data_dir, &binding.run_id)?;
                let gone = runner_gone_for_binding(data_dir, binding)?;
                return Ok((
                    TerminationOutcome {
                        verified_before_signal: false,
                        already_gone: gone,
                        signaled: false,
                        gone,
                        used_sigkill: false,
                        detail: "upstream interrupt paused the run and the runner exited".to_string(),
                    },
                    "upstream-interrupt-inbox".to_string(),
                    None,
                    None,
                ));
            }
            let outcome = execute_stop_or_interrupt(data_dir, binding, ControlAction::Interrupt, now_ms, grace)?;
            Ok((outcome, "verified-termination-fallback".to_string(), None, None))
        }
        _ => Err("execute_upstream_stop_or_interrupt accepts stop or interrupt".to_string()),
    }
}

fn validate_resume_model(
    binding: &NativeRunBinding,
    host: &NativeControlHost<'_>,
) -> Result<String, String> {
    let model = host
        .parent_model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_string)
        .or_else(|| binding.requested.model.clone())
        .ok_or_else(|| "explicit resume requires a validated parent or child model; none is configured".to_string())?;
    let parent_pair = crate::subagents::split_provider_id(&model);
    let parent_model = parent_pair
        .0
        .as_ref()
        .filter(|provider| !provider.is_empty())
        .map(|provider| (provider.clone(), parent_pair.1.clone()));
    if host.parent_model.is_some() && parent_model.is_none() {
        return Err(format!(
            "explicit resume parent model {model:?} has no provider/id; model revalidation fails closed"
        ));
    }
    let (requested_model, requested_thinking) = match binding.requested.model.as_deref() {
        Some(raw) => {
            let (value, suffix) = crate::subagents::model_value_from_raw(
                raw,
                crate::subagents::SOURCE_EXPLICIT_TOOL_ARG,
            );
            let thinking = match binding.requested.thinking.as_deref() {
                Some(level) => crate::subagents::ModelValue::known(
                    level,
                    crate::subagents::SOURCE_MODEL_SUFFIX,
                    Some(level.to_string()),
                ),
                None => match suffix {
                    Some(level) => crate::subagents::ModelValue::known(
                        &level,
                        crate::subagents::SOURCE_MODEL_SUFFIX,
                        Some(format!(":{level}")),
                    ),
                    None => crate::subagents::ModelValue::default(),
                },
            };
            (value, thinking)
        }
        None => (
            crate::subagents::ModelValue {
                value: None,
                source: crate::subagents::SOURCE_PARENT_INHERITANCE.to_string(),
                raw: Some("inherit".to_string()),
            },
            match binding.requested.thinking.as_deref() {
                Some(level) => crate::subagents::ModelValue::known(
                    level,
                    crate::subagents::SOURCE_MODEL_SUFFIX,
                    Some(level.to_string()),
                ),
                None => crate::subagents::ModelValue::default(),
            },
        ),
    };
    crate::subagents::validate_requested_model(
        &requested_model,
        &requested_thinking,
        parent_model.as_ref(),
        &host.catalog,
    )
    .map_err(|error| format!("explicit resume model/permission revalidation failed: {error}"))?;
    Ok(model)
}

fn read_bounded_text(path: &Path, max_bytes: u64) -> Result<Option<String>, String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(format!("{} must be a regular file", path.display()));
            }
            if meta.len() > max_bytes {
                return Err(format!("{} exceeds the bounded read limit", path.display()));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("stat {}: {error}", path.display())),
    }
    std::fs::read_to_string(path)
        .map(Some)
        .map_err(|error| format!("read {}: {error}", path.display()))
}

fn kill_direct_child(child: &mut std::process::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn execute_explicit_resume(
    data_dir: &Path,
    binding: &NativeRunBinding,
    request: &NativeControlRequest,
    plan: &ResumePlan,
    capabilities: &crate::native_capabilities::AdvancedCapabilitiesConfig,
    host: &NativeControlHost<'_>,
    now_ms: u64,
) -> Result<NativeControlReceipt, String> {
    if binding.mode != NativeRunMode::Async || binding.async_dir.is_none() {
        return Err("explicit resume is limited to host-bound async runs; sync/foreground runs cannot be resumed".to_string());
    }
    let message = request
        .message
        .as_deref()
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .ok_or_else(|| "explicit resume requires a non-empty trusted-UI follow-up message".to_string())?;
    if message.chars().any(|c| c == '\0') {
        return Err("resume follow-up message must not contain NUL".to_string());
    }
    if message.len() > capabilities.limits.resume_max_message_bytes as usize {
        return Err(format!(
            "resume follow-up message is {} bytes; bounded resumeMaxMessageBytes is {}",
            message.len(),
            capabilities.limits.resume_max_message_bytes
        ));
    }
    let bundle = host
        .bundle
        .ok_or_else(|| "explicit resume requires the bundled Pi runtime; host control bridge is unavailable".to_string())?;
    let model = validate_resume_model(binding, host)?;
    if let Some(parent) = &binding.parent {
        let rows = list_processes()?;
        if process_is_alive(parent, &rows) {
            return Err("explicit resume requires the original parent Pi session to be closed; a live parent keeps ownership and may hold the session".to_string());
        }
    }
    // Resume attempt bound and lineage.
    let existing = list_bindings(data_dir)?;
    let attempted = existing
        .iter()
        .filter(|entry| entry.resumed_from.as_deref() == Some(binding.run_id.as_str()))
        .count();
    if attempted >= capabilities.limits.resume_max_attempts_per_run as usize {
        return Err(format!(
            "explicit resume rejected: previous run already has {attempted} resumed child(ren), bounded resumeMaxAttemptsPerRun is {}",
            capabilities.limits.resume_max_attempts_per_run
        ));
    }
    // Authoritative state + upstream parent session identity.
    let status = run_status_snapshot(data_dir, binding)?
        .ok_or_else(|| "explicit resume requires an authoritative status.json".to_string())?;
    let raw_state = raw_status_state(&status);
    if raw_state == "stopped" || raw_state == "cancelled" || raw_state == "canceled" {
        return Err(format!(
            "upstream run state {raw_state} cannot be resumed (stopped runs require a new run, not a resume)"
        ));
    }
    if !matches!(raw_state.as_str(), "paused" | "failed" | "complete" | "completed" | "interrupted") {
        return Err(format!(
            "upstream run state {raw_state:?} cannot be resumed by the host; paused/failed/completed children only"
        ));
    }
    let upstream_session_id = match binding.upstream_session_id.clone() {
        Some(id) => {
            validate_upstream_session_id(&id)?;
            id
        }
        None => {
            let id = status
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| "status.json does not carry a parent sessionId; explicit resume cannot verify ownership".to_string())?;
            validate_upstream_session_id(&id)?;
            update_binding(data_dir, &binding.run_id, now_ms, |binding| {
                binding.upstream_session_id = Some(id.clone());
            })?;
            id
        }
    };
    // Host-controlled bridge request under the isolated lifecycle root.
    let control_root = lifecycle_root(data_dir)?.join("control");
    let request_dir = control_root.join("requests");
    ensure_private_dir(&control_root)?;
    ensure_private_dir(&request_dir)?;
    let request_id = format!(
        "resume-{}",
        &sha256_hex(format!("anvil-resume:{}:{}", binding.run_id, request.approval.id).as_bytes())[..16]
    );
    let request_path = request_dir.join(format!("request-{request_id}.json"));
    let reply_path = request_dir.join(format!("request-{request_id}.json.reply.json"));
    let request_body = json!({
        "version": 1,
        "requestId": request_id,
        "method": "resume",
        "params": { "id": binding.run_id, "message": message },
    });
    write_control_json_atomic(&request_path, &request_body)?;
    // Spawn the dedicated host control Pi with the same isolated agent/session
    // roots and an explicit host-only bridge env var. No model prompt is sent.
    let _mounted = crate::native_subagents::mount_native_provider_state(data_dir)?;
    let args = crate::native_subagents::native_extension_args(bundle, data_dir)?;
    let env = crate::native_subagents::native_child_environment(bundle, data_dir, &[], &[])?;
    let upstream_is_path = upstream_session_is_path(&upstream_session_id);
    if upstream_is_path {
        let (_, native_root) = native_subagents::roots(data_dir).map(|(_, root)| ((), root))?;
        let session_path = PathBuf::from(&upstream_session_id);
        if !path_is_isolated(&native_root, &upstream_session_id)
            || !session_path.is_file()
        {
            let _ = std::fs::remove_file(&request_path);
            return Err("explicit resume parent session file is outside the isolated native root or missing".to_string());
        }
    }
    let cwd = PathBuf::from(&binding.cwd);
    if !cwd.is_dir() {
        let _ = std::fs::remove_file(&request_path);
        return Err(format!("resume cwd {} no longer exists", cwd.display()));
    }
    let mut command = std::process::Command::new(&bundle.node);
    anvil_catalog::runtime::process::hide_console(&mut command);
    command
        .arg(&bundle.cli)
        .arg("--mode")
        .arg("rpc");
    if upstream_is_path {
        command.arg("--session").arg(&upstream_session_id);
    } else {
        // The original parent used an ephemeral session id; open a control
        // Pi with the exact same id and no session file so the upstream
        // ownership check matches without creating a second transcript.
        command
            .arg("--no-session")
            .arg("--session-id")
            .arg(&upstream_session_id);
    }
    command
        .arg("--model")
        .arg(&model)
        .current_dir(&cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .env_clear();
    for (key, value) in &env {
        command.env(key, value);
    }
    command.env("PI_SUBAGENTS_HOST_CONTROL_REQUEST", &request_path);
    for arg in &args {
        command.arg(arg);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("spawn host control Pi: {error}"))?;
    // Capture the host-owned control Pi identity (liveness only) before any
    // upstream work can start.
    let mut parent_identity = None;
    for _ in 0..20 {
        if let Ok(rows) = list_processes() {
            if let Ok(identity) = capture_parent_identity(child.id(), &rows) {
                parent_identity = Some(identity);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if parent_identity.is_none() {
        kill_direct_child(&mut child);
        let _ = std::fs::remove_file(&request_path);
        return Err("could not capture the host control Pi identity; explicit resume failed closed".to_string());
    }
    let timeout = Duration::from_millis(capabilities.limits.resume_bridge_timeout_ms as u64);
    let started = Instant::now();
    let reply_text = loop {
        if let Some(text) = read_bounded_text(&reply_path, 128 * 1024)? {
            break Some(text);
        }
        if let Ok(Some(_status)) = child.try_wait() {
            // One last read in case the reply landed just before exit.
            break read_bounded_text(&reply_path, 128 * 1024)?;
        }
        if started.elapsed() >= timeout {
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    // Always clean up the host-owned control process and bridge files.
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_file(&request_path);
    let _ = std::fs::remove_file(&reply_path);
    let Some(reply_text) = reply_text else {
        return Err("explicit resume failed closed: the host control bridge timed out without a reply".to_string());
    };
    let reply: Value = serde_json::from_str(&reply_text)
        .map_err(|error| format!("explicit resume reply was not valid JSON: {error}"))?;
    if reply.get("success").and_then(Value::as_bool) != Some(true) {
        let code = reply.pointer("/error/code").and_then(Value::as_str).unwrap_or("rpc_error");
        let message = reply.pointer("/error/message").and_then(Value::as_str).unwrap_or("upstream resume failed");
        let clipped: String = message.chars().take(300).collect();
        return Err(format!("upstream resume refused ({code}): {clipped}"));
    }
    let data = reply.get("data").cloned().unwrap_or(Value::Null);
    let actual_run_id = data
        .get("asyncId")
        .or_else(|| data.get("runId"))
        .and_then(Value::as_str)
        .ok_or_else(|| "upstream resume reply did not name a new run id".to_string())?
        .to_string();
    validate_run_id(&actual_run_id)?;
    if actual_run_id == binding.run_id {
        return Err("upstream resume reply reused the old run id; refused".to_string());
    }
    if load_binding(data_dir, &actual_run_id).is_ok() {
        return Err(format!("upstream resume produced run id {actual_run_id} that already has a host binding"));
    }
    let async_dir = data
        .get("asyncDir")
        .and_then(Value::as_str)
        .ok_or_else(|| "upstream resume reply did not include an isolated asyncDir".to_string())?
        .to_string();
    validate_async_dir(data_dir, &actual_run_id, &async_dir)?;
    let draft = NativeRunDraft {
        run_id: actual_run_id.clone(),
        owner_session: binding.owner_session.clone(),
        mode: NativeRunMode::Async,
        operation: NativeRunOperation::Single,
        agents: plan.agents.clone(),
        requested_model: binding.requested.model.clone(),
        requested_thinking: binding.requested.thinking.clone(),
        requested_timeout_ms: request.requested_timeout_ms,
        cwd: binding.cwd.clone(),
        label: binding.label.clone(),
        task_digest: binding.task_digest.clone(),
        async_dir: Some(async_dir.clone()),
        parent: parent_identity,
        created_at_ms: now_ms,
        host_deadline_cap_ms: None,
    };
    let new_binding = create_binding(data_dir, &draft)?;
    update_binding(data_dir, &actual_run_id, now_ms, |entry| {
        entry.upstream_session_id = Some(upstream_session_id.clone());
        entry.resumed_from = Some(binding.run_id.clone());
    })
    .map_err(|error| format!("record resume lineage: {error}"))?;
    let _ = new_binding;
    let mut actual_plan = plan.clone();
    actual_plan.new_run_id = actual_run_id.clone();
    Ok(NativeControlReceipt {
        action: "resume".to_string(),
        run_id: plan.previous_run_id.clone(),
        new_run_id: Some(actual_run_id.clone()),
        phase: "applied".to_string(),
        state: binding.state.as_str().to_string(),
        started: true,
        termination: None,
        resume_plan: Some(actual_plan),
        delivery_status: None,
        steer: None,
        upstream_control: Some("upstream-resume-rpc".to_string()),
        target_index: None,
        child_id: None,
        detail: format!(
            "explicit trusted-UI resume created a new upstream child run {} from {}; the previous run id is never reused and autoResume stays false",
            actual_run_id, binding.run_id
        ),
    })
}

fn execute_stop_control(
    data_dir: &Path,
    binding: &mut NativeRunBinding,
    run_id: &str,
    request: &NativeControlRequest,
    capabilities: &crate::native_capabilities::AdvancedCapabilitiesConfig,
    now_ms: u64,
    grace: Duration,
) -> Result<NativeControlReceipt, String> {
    let targeted_request = request.target_index.is_some() || request.child_id.is_some();
    let use_upstream = capabilities.targeted_stop
        && binding.mode == NativeRunMode::Async
        && binding.async_dir.is_some();
    let (outcome, upstream_control, target_index, child_id) = if use_upstream {
        execute_upstream_stop_or_interrupt(
            data_dir,
            binding,
            request.action,
            request,
            capabilities,
            now_ms,
            grace,
        )?
    } else {
        let outcome = execute_stop_or_interrupt(data_dir, binding, request.action, now_ms, grace)?;
        (
            outcome,
            "verified-termination".to_string(),
            request.target_index,
            request.child_id.clone(),
        )
    };
    let delivery_status = match (request.action, binding.state) {
        (ControlAction::Interrupt, _) => "interrupted",
        (ControlAction::Stop, NativeRunState::Cancelled) => "stopped",
        (ControlAction::Stop, _) if targeted_request => "child_stopping",
        (ControlAction::Stop, _) => "stopping",
        _ => "applied",
    };
    let detail = format!(
        "{}; host receipt recorded for run {}; state={}; upstream_control={}",
        outcome.detail,
        run_id,
        binding.state.as_str(),
        upstream_control
    );
    Ok(NativeControlReceipt {
        action: request.action.as_str().to_string(),
        run_id: run_id.to_string(),
        new_run_id: None,
        phase: "applied".to_string(),
        state: binding.state.as_str().to_string(),
        started: true,
        termination: Some(outcome),
        resume_plan: None,
        delivery_status: Some(delivery_status.to_string()),
        steer: None,
        upstream_control: Some(upstream_control),
        target_index,
        child_id,
        detail,
    })
}

/// Execute one trusted-UI control for a native run. The caller must supply the
/// explicit confirmation from the trusted UI; the approval ledger enforces a
/// one-shot id, same-session ownership, freshness and expiry. Model output,
/// child results, file artifacts and autoResume can never build this request.
///
/// `stop`/`interrupt` terminate only an identity-verified runner and update the
/// binding state; `resume` validates a new child plan and never starts one;
/// `steer` is refused explicitly because the host does not implement it.
pub fn control_session_run(
    data_dir: &Path,
    owner_session: &str,
    request: &NativeControlRequest,
    confirm: bool,
    now_ms: u64,
    grace: Duration,
    ledger: &mut ApprovalLedger,
) -> Result<NativeControlReceipt, String> {
    control_session_run_with(
        data_dir,
        owner_session,
        request,
        confirm,
        now_ms,
        grace,
        ledger,
        &NativeControlHost::default(),
    )
}

/// Same as [`control_session_run`], with an explicit host context for the
/// opt-in explicit resume bridge (bundled runtime and validated model catalog).
pub fn control_session_run_with(
    data_dir: &Path,
    owner_session: &str,
    request: &NativeControlRequest,
    confirm: bool,
    now_ms: u64,
    grace: Duration,
    ledger: &mut ApprovalLedger,
    host: &NativeControlHost<'_>,
) -> Result<NativeControlReceipt, String> {
    ensure_native_mode_for_control(data_dir)?;
    if !confirm {
        return Err(format!(
            "native control '{}' requires explicit trusted-UI confirmation",
            request.action.as_str()
        ));
    }
    let config = load_config(data_dir)?;
    crate::native_subagents::assert_auto_resume_disabled(&config, false)?;
    let capabilities = crate::native_capabilities::advanced_capabilities(data_dir)?;
    let mut binding = load_owned_binding(data_dir, owner_session, &request.run_id)?;
    if request.approval.session_id != owner_session {
        return Err("cross-session control rejected: the approval names another session".to_string());
    }
    if request.approval.target != request.run_id {
        return Err(format!(
            "approval target {:?} does not match the requested run {:?}",
            request.approval.target, request.run_id
        ));
    }
    let context = ApprovalContext {
        session_id: owner_session.to_string(),
        now_ms,
        has_trusted_ui: true,
    };
    ledger.consume(&request.approval, &context)?;
    let bindings = list_bindings(data_dir)?;
    let owned: Vec<&NativeRunBinding> = bindings
        .iter()
        .filter(|entry| entry.owner_session == owner_session)
        .collect();
    let active_async = owned
        .iter()
        .filter(|entry| {
            entry.mode == NativeRunMode::Async
                && matches!(
                    entry.state,
                    NativeRunState::Pending | NativeRunState::Running | NativeRunState::Unknown
                )
        })
        .count();
    let spawns = owned.len();
    let mut request = request.clone();
    if request.action == ControlAction::Resume
        && request.new_run_id.is_none()
        && !capabilities.explicit_resume
    {
        request.new_run_id = Some(generate_resume_run_id(
            data_dir,
            &binding.run_id,
            &request.approval.id,
            now_ms,
        )?);
    } else if request.action == ControlAction::Resume
        && request.new_run_id.is_none()
        && capabilities.explicit_resume
    {
        // Plan-mode validation still requires a non-reused prospective id even
        // when upstream will assign the authoritative new run id.
        request.new_run_id = Some(generate_resume_run_id(
            data_dir,
            &binding.run_id,
            &request.approval.id,
            now_ms,
        )?);
    }
    let decision = evaluate_control(
        &request,
        &NativeControlContext {
            approval: context,
            binding: &binding,
            config: &config,
            capabilities: &capabilities,
            active_async_for_session: active_async,
            spawns_for_session: spawns,
        },
    )?;
    match decision {
        ControlDecision::Stop { run_id, .. } | ControlDecision::Interrupt { run_id, .. } => {
            execute_stop_control(
                data_dir,
                &mut binding,
                &run_id,
                &request,
                &capabilities,
                now_ms,
                grace,
            )
        }
        ControlDecision::Resume(plan) => {
            if capabilities.explicit_resume {
                execute_explicit_resume(
                    data_dir,
                    &binding,
                    &request,
                    &plan,
                    &capabilities,
                    host,
                    now_ms,
                )
            } else {
                Ok(NativeControlReceipt {
                    action: request.action.as_str().to_string(),
                    run_id: plan.previous_run_id.clone(),
                    new_run_id: Some(plan.new_run_id.clone()),
                    phase: "planned".to_string(),
                    state: binding.state.as_str().to_string(),
                    started: false,
                    termination: None,
                    resume_plan: Some(plan),
                    delivery_status: None,
                    steer: None,
                    upstream_control: Some("host-plan-only".to_string()),
                    target_index: None,
                    child_id: None,
                    detail: "resume plan validated; no new child was started by this host and the previous run is unchanged"
                        .to_string(),
                })
            }
        }
        ControlDecision::Steer(plan) => execute_steer_control(
            data_dir,
            &mut binding,
            &request,
            &plan,
            &capabilities,
            now_ms,
        ),
    }
}

/// Host-trusted control for one Super Bot `browser-operator` run (ADR 0010
/// B3b). This is the narrow host-only path that lets the trusted Super Bot UI
/// steer/stop a host-owned `superbot:browser` async child through the PI-07
/// file inbox/verified-termination controls while the global advanced
/// capability defaults (`steer`, `targetedStop`, ...) stay off.
///
/// It accepts only the exact `superbot:browser` owner session and a
/// host-bound async browser binding with a verified `asyncDir`; the approval
/// must be a fresh, short-TTL trusted-UI request (`ApprovalSource::UserUi`)
/// naming the same session/target, `confirm` must be explicit, and the
/// one-shot ledger is consumed exactly as for `control_session_run_with`.
/// Inside this helper only, the effective capability view enables
/// `steer`/`targetedStop` and caps pending steer requests at one; the stored
/// capability switches, defaults and policy metadata are never modified and
/// the generic `control_session_run_with` path still requires explicit opt-in
/// switches. Model/child/file/autoResume sources are rejected, `resume` is not
/// part of the browser-operator flow, and no inbox file is written when any
/// check fails.
pub fn control_browser_session_run(
    data_dir: &Path,
    owner_session: &str,
    request: &NativeControlRequest,
    confirm: bool,
    now_ms: u64,
    grace: Duration,
    ledger: &mut ApprovalLedger,
) -> Result<NativeControlReceipt, String> {
    if owner_session != BROWSER_OPERATOR_OWNER_SESSION {
        return Err(format!(
            "browser host control is limited to the {BROWSER_OPERATOR_OWNER_SESSION} owner session; {owner_session:?} is refused"
        ));
    }
    validate_owner_session(owner_session)?;
    ensure_native_mode_for_control(data_dir)?;
    if !confirm {
        return Err(format!(
            "native control '{}' requires explicit trusted-UI confirmation",
            request.action.as_str()
        ));
    }
    if request.action == ControlAction::Resume {
        return Err(
            "browser host control supports steer/stop/interrupt only; resume is not part of the browser-operator flow"
                .to_string(),
        );
    }
    let config = load_config(data_dir)?;
    crate::native_subagents::assert_auto_resume_disabled(&config, false)?;
    let stored_capabilities = crate::native_capabilities::advanced_capabilities(data_dir)?;
    let mut binding = load_owned_binding(data_dir, owner_session, &request.run_id)?;
    if binding.mode != NativeRunMode::Async {
        return Err(format!(
            "browser host control requires a host-bound async browser run; run {} is {}",
            binding.run_id,
            binding.mode.as_str()
        ));
    }
    let async_dir = binding.async_dir.as_deref().ok_or_else(|| {
        "browser host control requires a verified asyncDir; this browser run has none".to_string()
    })?;
    validate_async_dir(data_dir, &binding.run_id, async_dir)?;
    if request.approval.session_id != owner_session {
        return Err("cross-session control rejected: the approval names another session".to_string());
    }
    if request.approval.target != request.run_id {
        return Err(format!(
            "approval target {:?} does not match the requested run {:?}",
            request.approval.target, request.run_id
        ));
    }
    if request.approval.expires_at_ms.saturating_sub(request.approval.issued_at_ms)
        > BROWSER_CONTROL_APPROVAL_MAX_TTL_MS
    {
        return Err(format!(
            "browser host control approval TTL exceeds the short {BROWSER_CONTROL_APPROVAL_MAX_TTL_MS}ms bound"
        ));
    }
    let context = ApprovalContext {
        session_id: owner_session.to_string(),
        now_ms,
        has_trusted_ui: true,
    };
    ledger.consume(&request.approval, &context)?;
    // Local capability view for this host-owned browser run only. The stored
    // switches/defaults/policy metadata above and below are untouched; the
    // pending steer bound is tightened to one request at a time.
    let mut capabilities = stored_capabilities;
    capabilities.steer = true;
    capabilities.targeted_stop = true;
    capabilities.limits.steer_max_pending_per_run = capabilities.limits.steer_max_pending_per_run.min(1);
    let bindings = list_bindings(data_dir)?;
    let owned: Vec<&NativeRunBinding> = bindings
        .iter()
        .filter(|entry| entry.owner_session == owner_session)
        .collect();
    let active_async = owned
        .iter()
        .filter(|entry| {
            entry.mode == NativeRunMode::Async
                && matches!(
                    entry.state,
                    NativeRunState::Pending | NativeRunState::Running | NativeRunState::Unknown
                )
        })
        .count();
    let spawns = owned.len();
    let decision = evaluate_control(
        request,
        &NativeControlContext {
            approval: context,
            binding: &binding,
            config: &config,
            capabilities: &capabilities,
            active_async_for_session: active_async,
            spawns_for_session: spawns,
        },
    )?;
    match decision {
        ControlDecision::Stop { run_id, .. } | ControlDecision::Interrupt { run_id, .. } => {
            execute_stop_control(
                data_dir,
                &mut binding,
                &run_id,
                request,
                &capabilities,
                now_ms,
                grace,
            )
        }
        ControlDecision::Steer(plan) => {
            execute_steer_control(data_dir, &mut binding, request, &plan, &capabilities, now_ms)
        }
        ControlDecision::Resume(_) => Err(
            "browser host control supports steer/stop/interrupt only; resume is not part of the browser-operator flow"
                .to_string(),
        ),
    }
}

// ---------------------------------------------------------------------------
// Automatic host bridge: projection + bounded observation + one-time wake
// ---------------------------------------------------------------------------

/// Per-turn automatic bridge for native Pi RPC records. It owns no execution:
/// the bundled extension schedules children; this projects records into the
/// PI-SUBAGENT-04/05 binding and evidence store so the host can observe and
/// wake once after the parent exits.
pub struct NativeSessionBridge {
    data_dir: PathBuf,
    owner_session: String,
    projector: Mutex<NativeEventProjector>,
}

impl NativeSessionBridge {
    pub fn new(data_dir: &Path, owner_session: &str) -> Result<Self, String> {
        validate_owner_session(owner_session)?;
        Ok(Self {
            data_dir: data_dir.to_path_buf(),
            owner_session: owner_session.to_string(),
            projector: Mutex::new(NativeEventProjector::new()),
        })
    }

    #[must_use]
    pub fn owner_session(&self) -> &str {
        &self.owner_session
    }

    /// Project one raw RPC record through the shared PI-SUBAGENT-05 normalizer.
    pub fn project_record(
        &self,
        record: &Value,
        context: &NativeProjectionContext,
        now_ms: u64,
    ) -> Result<Vec<NativeProjection>, String> {
        let mut projector = self
            .projector
            .lock()
            .map_err(|_| "native projection lock poisoned".to_string())?;
        projector.project(&self.data_dir, &self.owner_session, record, context, now_ms)
    }
}

/// Attach the verified parent Pi identity to native bindings created during one
/// turn when they do not have one yet. The identity is captured at settle so
/// the process title/token matches the live parent; it is never used to signal.
pub fn attach_parent_identity_if_missing(
    data_dir: &Path,
    run_ids: &[String],
    parent: &ProcessIdentity,
    now_ms: u64,
) -> Result<Vec<String>, String> {
    if parent.pid == 0 || parent.start_time.trim().is_empty() || parent.command_token.trim().is_empty() {
        return Err("invalid parent identity".to_string());
    }
    let mut updated = Vec::new();
    for run_id in run_ids {
        validate_run_id(run_id)?;
        let Ok(existing) = load_binding(data_dir, run_id) else {
            continue;
        };
        if existing.parent.is_some() {
            continue;
        }
        let binding = update_binding(data_dir, run_id, now_ms, |binding| {
            binding.parent = Some(parent.clone());
        })?;
        updated.push(binding.run_id);
    }
    Ok(updated)
}

#[derive(Debug, Clone)]
pub struct NativeWakeDelivery {
    pub run_id: String,
    pub owner_session: String,
    pub report: WakeReport,
}

#[derive(Debug, Clone, Default)]
pub struct NativeSessionTick {
    /// Runs refreshed from bounded authoritative observation this tick.
    pub observed_runs: Vec<String>,
    /// One-time host wake deliveries claimed by the ledger this tick.
    pub wakes: Vec<NativeWakeDelivery>,
    /// Deadline outcomes for this session's bindings.
    pub deadline_outcomes: Vec<DeadlineOutcome>,
    /// Non-fatal per-run observation errors (never swallowed silently by logs).
    pub errors: Vec<String>,
}

/// One automatic observer tick for a session's native runs: enforce host
/// deadlines, observe live async bindings from bounded authoritative artifacts,
/// bind the owned runner for app-exit cleanup, and claim at most one host wake
/// per terminal run through the one-time delivery ledger. The parent native
/// notify still owns delivery while the parent Pi is alive; sync runs defer to
/// the parent turn; interrupted/cancelled runs never auto-deliver or resume.
pub fn tick_session_lifecycle(
    data_dir: &Path,
    owner_session: &str,
    now_ms: u64,
    session_open: bool,
    grace: Duration,
) -> Result<NativeSessionTick, String> {
    validate_owner_session(owner_session)?;
    ensure_native_mode_for_control(data_dir)?;
    let config = load_config(data_dir)?;
    crate::native_subagents::assert_auto_resume_disabled(&config, false)?;
    let mut tick = NativeSessionTick::default();
    let initial = list_bindings(data_dir)?;
    let owned_ids: BTreeSet<String> = initial
        .iter()
        .filter(|binding| binding.owner_session == owner_session)
        .map(|binding| binding.run_id.clone())
        .collect();
    if !owned_ids.is_empty() {
        match enforce_deadlines_for_session(data_dir, owner_session, now_ms, grace) {
            Ok(outcomes) => tick.deadline_outcomes.extend(outcomes),
            Err(error) => tick.errors.push(format!("deadline sweep: {error}")),
        }
    }
    let bindings = list_bindings(data_dir)?;
    for binding in bindings
        .into_iter()
        .filter(|binding| binding.owner_session == owner_session)
    {
        if binding.mode != NativeRunMode::Async {
            continue;
        }
        let mut current = binding;
        if matches!(
            current.state,
            NativeRunState::Pending | NativeRunState::Running | NativeRunState::Unknown
        ) {
            match observe_and_update(data_dir, &current.run_id, now_ms) {
                Ok((updated, observation)) => {
                    current = updated;
                    tick.observed_runs.push(current.run_id.clone());
                    let rows = list_processes().unwrap_or_default();
                    if current.runner.is_none() {
                        if let Err(error) =
                            bind_runner_identity(data_dir, &mut current, &rows, now_ms)
                        {
                            tick.errors
                                .push(format!("{}: runner bind: {error}", current.run_id));
                        }
                    }
                    // A missing parent identity means the parent is unknown,
                    // not alive: only a verified live parent Pi suppresses the
                    // host wake (it owns native notify/triggerTurn delivery).
                    let parent_alive = current
                        .parent
                        .as_ref()
                        .is_some_and(|parent| process_is_alive(parent, &rows));
                    let decision = decide_delivery(
                        data_dir,
                        &current,
                        &observation,
                        parent_alive,
                        session_open,
                        now_ms,
                    )?;
                    if matches!(decision.action, DeliveryAction::HostWake(_)) {
                        match build_wake_report(&decision.binding, &observation) {
                            Ok(Some(report)) => tick.wakes.push(NativeWakeDelivery {
                                run_id: current.run_id.clone(),
                                owner_session: owner_session.to_string(),
                                report,
                            }),
                            Ok(None) => tick.errors.push(format!(
                                "{}: host wake claimed without a deliverable report",
                                current.run_id
                            )),
                            Err(error) => tick
                                .errors
                                .push(format!("{}: wake report: {error}", current.run_id)),
                        }
                    }
                }
                Err(error) => tick.errors.push(format!("{}: {error}", current.run_id)),
            }
            continue;
        }
        if matches!(current.state, NativeRunState::Completed | NativeRunState::Failed)
            && read_delivery(data_dir, &current.run_id)
                .ok()
                .flatten()
                .is_none()
        {
            match observe_run(data_dir, &current, now_ms) {
                Ok(observation) => {
                    let rows = list_processes().unwrap_or_default();
                    // A missing parent identity means the parent is unknown,
                    // not alive: only a verified live parent Pi suppresses the
                    // host wake (it owns native notify/triggerTurn delivery).
                    let parent_alive = current
                        .parent
                        .as_ref()
                        .is_some_and(|parent| process_is_alive(parent, &rows));
                    let decision = decide_delivery(
                        data_dir,
                        &current,
                        &observation,
                        parent_alive,
                        session_open,
                        now_ms,
                    )?;
                    if matches!(decision.action, DeliveryAction::HostWake(_)) {
                        match build_wake_report(&decision.binding, &observation) {
                            Ok(Some(report)) => tick.wakes.push(NativeWakeDelivery {
                                run_id: current.run_id.clone(),
                                owner_session: owner_session.to_string(),
                                report,
                            }),
                            Ok(None) => tick.errors.push(format!(
                                "{}: host wake claimed without a deliverable report",
                                current.run_id
                            )),
                            Err(error) => tick
                                .errors
                                .push(format!("{}: wake report: {error}", current.run_id)),
                        }
                    }
                }
                Err(error) => tick.errors.push(format!("{}: {error}", current.run_id)),
            }
        }
    }
    Ok(tick)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_subagents::write_mode;
    use crate::worker::WorkerStatus;
    use serde_json::json;
    use std::sync::Arc;

    fn scratch(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join(".tmp")
            .join("test")
            .join("pi-subagent-04-unit")
            .join(format!("{tag}-{}-{nanos}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create scratch");
        root
    }

    fn native_data(tag: &str) -> (PathBuf, PathBuf) {
        let root = scratch(tag);
        let data = root.join("data");
        std::fs::create_dir_all(&data).expect("data");
        write_mode(&data, SubagentRuntimeMode::Native).expect("native switch");
        prepare_native_state(&data).expect("prepare native state");
        let temp_root = root.join("tmp");
        std::fs::create_dir_all(&temp_root).expect("tmp");
        (root, data)
    }

    fn test_run_id(n: u8) -> String {
        format!("00000000-0000-4000-8000-{n:012}")
    }

    fn async_dir_for(data: &Path, run_id: &str) -> PathBuf {
        let (roots, _) = native_subagents::roots(data).expect("roots");
        PathBuf::from(roots.temp_dir)
            .join("pi-subagents-uid-501")
            .join("async-subagent-runs")
            .join(run_id)
    }

    fn draft(data: &Path, run_id: &str, mode: NativeRunMode) -> NativeRunDraft {
        let async_dir = if mode == NativeRunMode::Async {
            let dir = async_dir_for(data, run_id);
            std::fs::create_dir_all(&dir).expect("async dir");
            Some(dir.to_string_lossy().into_owned())
        } else {
            None
        };
        NativeRunDraft {
            run_id: run_id.to_string(),
            owner_session: "session-owner-1".to_string(),
            mode,
            operation: NativeRunOperation::Single,
            agents: vec!["scout".to_string()],
            requested_model: None,
            requested_thinking: Some("low".to_string()),
            requested_timeout_ms: Some(30_000),
            cwd: "/tmp/fixture-workspace".to_string(),
            label: Some("fixture-label".to_string()),
            task_digest: Some(sha256_hex(b"fixture task brief")),
            async_dir,
            parent: None,
            created_at_ms: 1_790_000_000_000,
            host_deadline_cap_ms: None,
        }
    }

    fn write_artifact(data: &Path, run_id: &str, name: &str, value: &Value) {
        let dir = async_dir_for(data, run_id);
        std::fs::create_dir_all(&dir).expect("async dir");
        std::fs::write(dir.join(name), serde_json::to_string(value).unwrap()).expect("write artifact");
    }

    fn write_result_artifact(data: &Path, run_id: &str, value: &Value, replay: bool) {
        let dir = async_dir_for(data, run_id);
        let base = dir.parent().and_then(Path::parent).expect("base");
        let results = if replay {
            base.join("async-subagent-results")
                .join("completion-replay")
        } else {
            base.join("async-subagent-results")
        };
        std::fs::create_dir_all(&results).expect("results dir");
        std::fs::write(
            results.join(format!("{run_id}.json")),
            serde_json::to_string(value).unwrap(),
        )
        .expect("write result");
    }

    fn status_complete(run_id: &str) -> Value {
        json!({
            "runId": run_id,
            "state": "complete",
            "lifecycleArtifactVersion": 3,
            "mode": "single",
            "pid": 42001,
            "turnCount": 1,
            "startedAt": 1_790_000_000_000u64,
            "endedAt": 1_790_000_003_106u64,
            "steps": [{
                "agent": "scout",
                "exitCode": 0,
                "model": "fixture/deterministic-1:low",
                "thinking": "low",
                "status": "completed"
            }],
            "processTerminal": { "version": 1, "runId": run_id, "state": "observed" }
        })
    }

    fn result_file(run_id: &str) -> Value {
        json!({
            "id": run_id,
            "state": "complete",
            "success": true,
            "mode": "single",
            "summary": "fixture summary",
            "results": [{
                "agent": "scout",
                "exitCode": 0,
                "success": true,
                "output": "FIXTURE_CHILD_OK",
                "thinking": "low",
                "model": "fixture/deterministic-1:low"
            }]
        })
    }

    fn replay_file(run_id: &str) -> Value {
        json!({
            "version": 1,
            "runId": run_id,
            "sessionId": "session-owner-1",
            "completedAt": 1_790_000_003_106u64,
            "expiresAt": 1_790_000_603_106u64,
            "completion": {
                "runId": run_id,
                "state": "complete",
                "success": true,
                "results": [{
                    "agent": "scout",
                    "success": true,
                    "output": "FIXTURE_CHILD_OK_REPLAY"
                }]
            }
        })
    }

    #[test]
    fn binding_requires_the_native_switch_valid_roles_and_a_bounded_deadline() {
        // Explicit legacy switch refuses any binding (fresh supported hosts
        // default to native via `read_mode`).
        let root = scratch("binding-legacy");
        let legacy = root.join("data");
        std::fs::create_dir_all(&legacy).expect("data");
        write_mode(&legacy, SubagentRuntimeMode::Legacy).expect("legacy switch");
        let error = create_binding(&legacy, &draft(&legacy, &test_run_id(1), NativeRunMode::Sync))
            .expect_err("legacy mode must refuse");
        assert!(error.contains("legacy"), "{error}");

        let (root, data) = native_data("binding");
        let run_id = test_run_id(2);
        let mut request = draft(&data, &run_id, NativeRunMode::Async);
        let binding = create_binding(&data, &request).expect("binding");
        assert_eq!(binding.schema, BINDING_SCHEMA);
        assert_eq!(binding.state, NativeRunState::Pending);
        assert_eq!(binding.mode, NativeRunMode::Async);
        assert_eq!(binding.requested.thinking.as_deref(), Some("low"));
        assert_eq!(binding.host_deadline_at_ms, 1_790_000_030_000);
        assert_eq!(binding.deadline_source, "requested");
        // Idempotent create with identical draft; differing draft is refused.
        create_binding(&data, &request).expect("idempotent binding");
        request.owner_session = "another-session".to_string();
        let error = create_binding(&data, &request).expect_err("rebinding");
        assert!(error.contains("refusing to overwrite") || error.contains("different"), "{error}");

        // Role escalation is rejected before persistence.
        let mut bad = draft(&data, &test_run_id(3), NativeRunMode::Sync);
        bad.agents = vec!["oracle".to_string()];
        let error = create_binding(&data, &bad).expect_err("out-of-policy role");
        assert!(error.contains("oracle") || error.contains("not allowed"), "{error}");

        // Async requires an isolated asyncDir belonging to the run inside temp.
        let mut bad = draft(&data, &test_run_id(4), NativeRunMode::Async);
        bad.async_dir = Some("/tmp/outside/async-subagent-runs/00000000-0000-4000-8000-000000000004".into());
        let error = create_binding(&data, &bad).expect_err("outside asyncDir");
        assert!(error.contains("escapes") || error.contains("temp"), "{error}");
        let mut bad = draft(&data, &test_run_id(5), NativeRunMode::Sync);
        bad.async_dir = Some(async_dir_for(&data, &test_run_id(5)).to_string_lossy().into_owned());
        let error = create_binding(&data, &bad).expect_err("sync asyncDir");
        assert!(error.contains("must not carry"), "{error}");

        // Host hard deadline is capped even when upstream requested more or
        // omitted the timeout (composite/workflow async has no upstream top-level
        // deadline).
        let mut capped = draft(&data, &test_run_id(6), NativeRunMode::Async);
        capped.requested_timeout_ms = Some(90_000_000);
        let binding = create_binding(&data, &capped).expect("capped");
        assert_eq!(binding.deadline_source, "host-capped");
        assert_eq!(binding.host_deadline_at_ms, capped.created_at_ms + HOST_DEADLINE_MAX_MS);
        // Async composite/workflow runs are refused by the binding gate: upstream
        // launches a non-detached workflow-script child with no unique per-run
        // token and no unbounded composite deadline, so host ownership cannot be
        // enforced safely until PI-SUBAGENT-07.
        let mut async_composite = draft(&data, &test_run_id(7), NativeRunMode::Async);
        async_composite.operation = NativeRunOperation::Parallel;
        async_composite.agents = vec!["scout".into(), "reviewer".into()];
        let error = create_binding(&data, &async_composite).expect_err("async composite blocked");
        assert!(error.contains("async composite"), "{error}");
        let mut async_chain = draft(&data, &test_run_id(9), NativeRunMode::Async);
        async_chain.operation = NativeRunOperation::Chain;
        async_chain.agents = vec!["scout".into(), "reviewer".into()];
        assert!(create_binding(&data, &async_chain).is_err());
        // Explicit sync composite is opt-in (boundedFanout=true): default off
        // refuses it, and enabling it still applies bounded fanout limits.
        let mut defaulted = draft(&data, &test_run_id(7), NativeRunMode::Sync);
        defaulted.requested_timeout_ms = None;
        defaulted.operation = NativeRunOperation::Parallel;
        defaulted.agents = vec!["scout".into(), "reviewer".into()];
        let error = create_binding(&data, &defaulted).expect_err("default fanout off");
        assert!(error.contains("boundedFanout"), "{error}");
        let mut async_defaulted = draft(&data, &test_run_id(15), NativeRunMode::Async);
        async_defaulted.requested_timeout_ms = None;
        async_defaulted.owner_session = "session-owner-2".to_string();
        let binding = create_binding(&data, &async_defaulted).expect("async defaulted");
        assert_eq!(binding.deadline_source, "host-default");
        assert_eq!(binding.host_deadline_at_ms, async_defaulted.created_at_ms + HOST_DEADLINE_MAX_MS);
        let mut capabilities = crate::native_capabilities::AdvancedCapabilitiesConfig::default();
        capabilities.bounded_fanout = true;
        crate::native_capabilities::write_advanced_capabilities(&data, &capabilities)
            .expect("enable bounded fanout");
        let binding = create_binding(&data, &defaulted).expect("defaulted sync parallel");
        assert_eq!(binding.deadline_source, "host-default");
        assert_eq!(binding.host_deadline_at_ms, defaulted.created_at_ms + HOST_DEADLINE_MAX_MS);
        // Fanout limits refuse beyond the bounded per-run spawn and parallel
        // concurrency ceilings before persistence.
        let mut too_many = draft(&data, &test_run_id(16), NativeRunMode::Sync);
        too_many.owner_session = "session-owner-3".to_string();
        too_many.operation = NativeRunOperation::Chain;
        too_many.agents = (0..17).map(|_| "scout".to_string()).collect();
        let error = create_binding(&data, &too_many).expect_err("spawn bound");
        assert!(error.contains("maxSubagentSpawnsPerRun"), "{error}");
        let mut too_parallel = draft(&data, &test_run_id(17), NativeRunMode::Sync);
        too_parallel.owner_session = "session-owner-3".to_string();
        too_parallel.operation = NativeRunOperation::Parallel;
        too_parallel.agents = (0..5).map(|_| "scout".to_string()).collect();
        let error = create_binding(&data, &too_parallel).expect_err("concurrency bound");
        assert!(error.contains("concurrency"), "{error}");
        // Session spawn quota and active async quota also enforce when the
        // bounded fanout capability is enabled.
        let root_quota = scratch("binding-quota");
        let quota_data = root_quota.join("data");
        std::fs::create_dir_all(&quota_data).expect("data");
        crate::native_subagents::write_mode(&quota_data, SubagentRuntimeMode::Native).expect("native");
        crate::native_subagents::prepare_native_state(&quota_data).expect("state");
        crate::native_capabilities::write_advanced_capabilities(&quota_data, &capabilities)
            .expect("enable fanout");
        let first_async = draft(&quota_data, &test_run_id(20), NativeRunMode::Async);
        create_binding(&quota_data, &first_async).expect("first async");
        let second_async = draft(&quota_data, &test_run_id(21), NativeRunMode::Async);
        create_binding(&quota_data, &second_async).expect("second async");
        let third_async = draft(&quota_data, &test_run_id(22), NativeRunMode::Async);
        let error = create_binding(&quota_data, &third_async).expect_err("async quota");
        assert!(error.contains("maxActiveAsyncRunsPerSession"), "{error}");
        let _ = std::fs::remove_dir_all(&root_quota);
        let mut zero = draft(&data, &test_run_id(8), NativeRunMode::Sync);
        zero.host_deadline_cap_ms = Some(0);
        assert!(create_binding(&data, &zero).is_err());

        let listed = list_bindings(&data).expect("list");
        assert!(listed.iter().any(|binding| binding.run_id == run_id));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn request_receipt_and_notify_parsers_match_real_0_91_shapes() {
        let single = json!({
            "agent": "scout",
            "task": "FIXTURE_CHILD_TASK: reply with OK",
            "async": true,
            "label": "fixture-async",
            "timeoutMs": 30000,
            "model": "fixture/deterministic-1:low"
        });
        let hint = parse_subagent_tool_request(&single);
        assert_eq!(hint.mode, Some(NativeRunMode::Async));
        assert_eq!(hint.operation, Some(NativeRunOperation::Single));
        assert_eq!(hint.agents, vec!["scout".to_string()]);
        assert_eq!(hint.thinking.as_deref(), Some("low"));
        assert_eq!(hint.model.as_deref(), Some("fixture/deterministic-1:low"));
        assert_eq!(hint.timeout_ms, Some(30_000));
        assert_eq!(hint.label.as_deref(), Some("fixture-async"));
        assert!(hint.task_digest.as_deref().is_some_and(|digest| digest.len() == 64));

        let omitted = json!({ "agent": "scout", "task": "x" });
        assert_eq!(parse_subagent_tool_request(&omitted).mode, None);

        let parallel = json!({
            "async": false,
            "tasks": [
                { "agent": "scout", "task": "FIXTURE_CHILD_TASK: a" },
                { "agent": "reviewer", "task": "FIXTURE_CHILD_TASK: b" }
            ]
        });
        let hint = parse_subagent_tool_request(&parallel);
        assert_eq!(hint.mode, Some(NativeRunMode::Sync));
        assert_eq!(hint.operation, Some(NativeRunOperation::Parallel));
        assert_eq!(hint.agents, vec!["scout".to_string(), "reviewer".to_string()]);

        let chain = json!({
            "async": false,
            "options": { "chain": [
                { "agent": "scout", "task": "FIXTURE_CHILD_TASK: step1" },
                { "agent": "reviewer", "task": "FIXTURE_CHILD_TASK: step2" }
            ]}
        });
        let hint = parse_subagent_tool_request(&chain);
        assert_eq!(hint.operation, Some(NativeRunOperation::Chain));
        assert_eq!(hint.agents.len(), 2);

        // Foreground tool_execution_end receipt shape (fixtures/foreground-tool-details.json).
        let foreground = json!({
            "type": "tool_execution_end",
            "toolName": "subagent",
            "isError": false,
            "result": { "details": {
                "mode": "single",
                "context": "fresh",
                "runId": "00000000-0000-4000-8000-000000000001",
                "timeoutMs": 90000,
                "results": [{
                    "agent": "scout",
                    "exitCode": 0,
                    "model": "fixture/deterministic-1:low",
                    "thinking": "low",
                    "success": true
                }]
            }}
        });
        let receipt = parse_subagent_tool_event(&foreground).expect("foreground receipt");
        assert_eq!(receipt.kind, ToolEventKind::End);
        assert_eq!(receipt.run_id.as_deref(), Some("00000000-0000-4000-8000-000000000001"));
        assert_eq!(receipt.async_dir, None);
        assert_eq!(receipt.operation, Some(NativeRunOperation::Single));
        assert_eq!(receipt.agents, vec!["scout".to_string()]);
        assert_eq!(receipt.exit_codes, vec![0]);
        assert_eq!(receipt.results_success, Some(true));
        assert!(!receipt.timed_out);

        // Async receipt shape (fixtures/async-tool-receipt.json).
        let async_receipt = json!({
            "type": "tool_execution_end",
            "toolName": "subagent",
            "isError": false,
            "result": { "details": {
                "asyncDir": "/tmp/pi-subagents-uid-501/async-subagent-runs/00000000-0000-4000-8000-000000000001",
                "asyncId": "00000000-0000-4000-8000-000000000001",
                "runId": "00000000-0000-4000-8000-000000000001",
                "context": "fresh",
                "deadlineAt": 1_790_000_090_000u64,
                "mode": "single",
                "results": [],
                "timeoutMs": 90000,
                "toolCallId": "call_fixture_1"
            }}
        });
        let receipt = parse_subagent_tool_event(&async_receipt).expect("async receipt");
        assert_eq!(receipt.run_id.as_deref(), Some("00000000-0000-4000-8000-000000000001"));
        assert_eq!(receipt.async_dir.as_deref(), Some("/tmp/pi-subagents-uid-501/async-subagent-runs/00000000-0000-4000-8000-000000000001"));
        assert_eq!(receipt.deadline_at_ms, Some(1_790_000_090_000));
        assert_eq!(receipt.timeout_ms, Some(90_000));
        assert!(receipt.results_success.is_none());

        // Timeout-shaped foreground receipt.
        let timed_out = json!({
            "type": "tool_execution_end",
            "toolName": "subagent",
            "isError": true,
            "result": { "details": {
                "mode": "single",
                "runId": "00000000-0000-4000-8000-000000000002",
                "results": [{ "agent": "scout", "exitCode": -1, "success": false, "status": "timed_out" }]
            }}
        });
        let receipt = parse_subagent_tool_event(&timed_out).expect("timeout receipt");
        assert!(receipt.timed_out);
        assert_eq!(receipt.is_error, Some(true));
        assert_eq!(receipt.results_success, Some(false));

        // Non-subagent tool records and non-terminal events are ignored.
        assert!(parse_subagent_tool_event(&json!({"type":"tool_execution_end","toolName":"bash"})).is_none());
        assert!(parse_subagent_tool_event(&json!({"type":"tool_execution_start","toolName":"subagent"})).is_none());

        // subagent-notify message (fixtures/subagent-notify-message.json).
        let notify = json!({
            "type": "message_end",
            "message": {
                "role": "custom",
                "customType": "subagent-notify",
                "content": "synthetic notification text",
                "details": { "runs": [{
                    "agent": "scout",
                    "asyncDir": "/tmp/pi-subagents-uid-501/async-subagent-runs/00000000-0000-4000-8000-000000000001",
                    "durationMs": 3106,
                    "runId": "00000000-0000-4000-8000-000000000001",
                    "status": "completed"
                }]}
            }
        });
        let hints = parse_subagent_notify_event(&notify);
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0].run_id, "00000000-0000-4000-8000-000000000001");
        assert_eq!(hints[0].status.as_deref(), Some("completed"));
        assert_eq!(hints[0].duration_ms, Some(3106));
        assert!(parse_subagent_notify_event(&json!({"type":"message_end","message":{"role":"assistant","content":"x"}})).is_empty());
        // Invalid run ids in notify hints are dropped.
        let invalid = json!({
            "type": "message_start",
            "message": { "customType": "subagent-notify", "details": { "runs": [{ "runId": "../escape" }] } }
        });
        assert!(parse_subagent_notify_event(&invalid).is_empty());
    }

    #[test]
    fn observation_uses_the_snapshot_as_authority_and_handles_partial_and_conflicting_files() {
        let (root, data) = native_data("observe");
        let run_id = test_run_id(10);
        let binding = create_binding(&data, &draft(&data, &run_id, NativeRunMode::Async)).expect("binding");

        // Nothing yet: unknown, not terminal.
        let obs = observe_run(&data, &binding, 1).expect("observe");
        assert_eq!(obs.authoritative_state, NativeRunState::Unknown);
        assert_eq!(obs.authority_source, "none");

        // Running snapshot + a stale/late result claiming completion: snapshot
        // is authoritative and the conflict is recorded.
        write_artifact(&data, &run_id, "status.json", &json!({
            "runId": run_id, "state": "running", "lifecycleArtifactVersion": 3, "pid": 42001,
            "steps": [{ "agent": "scout", "status": "pending" }]
        }));
        write_result_artifact(&data, &run_id, &result_file(&run_id), false);
        let obs = observe_run(&data, &binding, 2).expect("observe");
        assert_eq!(obs.authoritative_state, NativeRunState::Running);
        assert_eq!(obs.authority_source, "status-snapshot");
        assert!(obs.result_file_present);
        assert!(
            obs.conflicts.iter().any(|c| c.contains("result file reports completed")),
            "{:?}",
            obs.conflicts
        );

        // Partial status write (truncated JSON) never becomes a terminal state;
        // a valid completion replay is not trusted over a read error? It may
        // supply authority only when the snapshot is unavailable.
        std::fs::write(async_dir_for(&data, &run_id).join("status.json"), b"{\"runId\":\"123\"").expect("partial");
        let obs = observe_run(&data, &binding, 3).expect("observe");
        assert!(obs.status_partial);
        assert!(obs.conflicts.iter().any(|c| c.contains("partial write")));
        assert_eq!(obs.authority_source, "result-file");
        assert_eq!(obs.authoritative_state, NativeRunState::Completed);
        assert_eq!(obs.deliverable_text.as_deref(), Some("FIXTURE_CHILD_OK"));

        // Replay is authoritative only when the snapshot is missing/partial.
        std::fs::remove_file(async_dir_for(&data, &run_id).join("status.json")).expect("remove");
        write_result_artifact(&data, &run_id, &replay_file(&run_id), true);
        let obs = observe_run(&data, &binding, 4).expect("observe");
        assert_eq!(obs.authority_source, "completion-replay");
        assert_eq!(obs.authoritative_state, NativeRunState::Completed);
        assert!(obs.replay_present);

        // Snapshot complete vs conflicting replay failure: snapshot wins.
        write_artifact(&data, &run_id, "status.json", &status_complete(&run_id));
        let mut bad_replay = replay_file(&run_id);
        bad_replay["completion"]["state"] = json!("failed");
        bad_replay["completion"]["success"] = json!(false);
        write_result_artifact(&data, &run_id, &bad_replay, true);
        let obs = observe_run(&data, &binding, 5).expect("observe");
        assert_eq!(obs.authoritative_state, NativeRunState::Completed);
        assert_eq!(obs.authority_source, "status-snapshot");
        assert!(obs.conflicts.iter().any(|c| c.contains("completion-replay reports failed")), "{:?}", obs.conflicts);

        // A status file belonging to another run is ignored.
        let results_root = async_dir_for(&data, &run_id)
            .parent()
            .and_then(Path::parent)
            .expect("base")
            .join("async-subagent-results");
        std::fs::remove_file(results_root.join(format!("{run_id}.json"))).ok();
        std::fs::remove_file(results_root.join("completion-replay").join(format!("{run_id}.json"))).ok();
        write_artifact(&data, &run_id, "status.json", &status_complete(&test_run_id(11)));
        let obs = observe_run(&data, &binding, 6).expect("observe");
        assert_eq!(obs.authoritative_state, NativeRunState::Unknown);
        assert!(obs.conflicts.iter().any(|c| c.contains("belongs to run")), "{:?}", obs.conflicts);

        // process-terminal is a hint only: nonzero exit next to a complete
        // snapshot never flips state, only records a conflict.
        write_artifact(&data, &run_id, "status.json", &status_complete(&run_id));
        write_artifact(&data, &run_id, "process-terminal.json", &json!({
            "version": 1, "runId": run_id, "state": "observed",
            "instances": [{ "kind": "runner", "exitCode": 9, "signal": null }]
        }));
        let obs = observe_run(&data, &binding, 7).expect("observe");
        assert_eq!(obs.authoritative_state, NativeRunState::Completed);
        assert_eq!(obs.process_terminal_state.as_deref(), Some("observed"));
        assert!(obs.conflicts.iter().any(|c| c.contains("process-terminal reports exit code 9")), "{:?}", obs.conflicts);

        // events hints never decide state; a completion hint next to a running
        // snapshot is a recorded conflict.
        write_artifact(&data, &run_id, "status.json", &json!({
            "runId": run_id, "state": "running", "lifecycleArtifactVersion": 3,
            "steps": [{ "agent": "scout", "status": "pending" }]
        }));
        std::fs::write(
            async_dir_for(&data, &run_id).join("events.jsonl"),
            "{\"type\":\"subagent.run.started\"}\n{\"type\":\"subagent.run.completed\"}\n",
        )
        .expect("events");
        let obs = observe_run(&data, &binding, 8).expect("observe");
        assert_eq!(obs.authoritative_state, NativeRunState::Running);
        assert!(obs.hints.iter().any(|h| h == "subagent.run.completed"));
        assert!(obs.conflicts.iter().any(|c| c.contains("events hint")), "{:?}", obs.conflicts);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn observation_updates_are_monotonic_and_interrupted_never_upgrades() {
        let (root, data) = native_data("observe-update");
        let run_id = test_run_id(12);
        create_binding(&data, &draft(&data, &run_id, NativeRunMode::Async)).expect("binding");
        write_artifact(&data, &run_id, "status.json", &status_complete(&run_id));
        let (binding, obs) = observe_and_update(&data, &run_id, 10).expect("observe update");
        assert_eq!(binding.state, NativeRunState::Completed);
        assert_eq!(obs.authoritative_state, NativeRunState::Completed);

        // Running snapshot after a completed one never downgrades.
        write_artifact(&data, &run_id, "status.json", &json!({
            "runId": run_id, "state": "running", "steps": [{ "agent": "scout", "status": "pending" }]
        }));
        let (binding, _) = observe_and_update(&data, &run_id, 11).expect("observe update");
        assert_eq!(binding.state, NativeRunState::Completed);

        // A restarted host marks a running binding interrupted, and a late
        // completion after that stays interrupted (no auto wake/replay).
        let run2 = test_run_id(13);
        create_binding(&data, &draft(&data, &run2, NativeRunMode::Async)).expect("binding");
        write_artifact(&data, &run2, "status.json", &json!({
            "runId": run2, "state": "running", "steps": [{ "agent": "scout", "status": "pending" }]
        }));
        let (binding, _) = observe_and_update(&data, &run2, 12).expect("running");
        assert_eq!(binding.state, NativeRunState::Running);
        update_binding(&data, &run2, 13, |binding| {
            binding.state = NativeRunState::Interrupted;
            binding.requires_user_action = true;
        })
        .expect("interrupt");
        write_artifact(&data, &run2, "status.json", &status_complete(&run2));
        let (binding, obs) = observe_and_update(&data, &run2, 14).expect("late complete");
        assert_eq!(binding.state, NativeRunState::Interrupted);
        assert!(binding.requires_user_action);
        assert!(obs.conflicts.iter().any(|c| c.contains("late terminal observation")), "{:?}", obs.conflicts);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn delivery_ledger_is_one_time_keyed_by_run_and_owner_even_under_races() {
        let (root, data) = native_data("ledger");
        let run_id = test_run_id(20);
        let binding = create_binding(&data, &draft(&data, &run_id, NativeRunMode::Async)).expect("binding");
        write_artifact(&data, &run_id, "status.json", &status_complete(&run_id));
        let obs = observe_run(&data, &binding, 1).expect("observe");

        // Parent alive: host defers and writes NO ledger entry (native notify owns it).
        let decision = decide_delivery(&data, &binding, &obs, true, true, 2).expect("decide");
        assert!(matches!(decision.action, DeliveryAction::DeferToParent { .. }));
        assert!(read_delivery(&data, &run_id).expect("ledger").is_none());

        // Parent gone, session closed: blocked, still no ledger entry.
        let decision = decide_delivery(&data, &binding, &obs, false, false, 3).expect("decide");
        assert!(matches!(decision.action, DeliveryAction::Blocked(_)));
        assert!(read_delivery(&data, &run_id).expect("ledger").is_none());

        // Parent gone, session open: host claims host_wake and persists before delivery.
        let decision = decide_delivery(&data, &binding, &obs, false, true, 4).expect("decide");
        let record = match decision.action {
            DeliveryAction::HostWake(record) => record,
            other => panic!("expected HostWake, got {other:?}"),
        };
        assert_eq!(record.run_id, run_id);
        assert_eq!(record.owner_session, "session-owner-1");
        assert_eq!(record.channel, DeliveryChannel::HostWake);
        let persisted = read_delivery(&data, &run_id).expect("ledger").expect("persisted");
        assert_eq!(persisted, record);
        // Second decide is AlreadyDelivered; no second host wake.
        let again = decide_delivery(&data, &decision.binding, &obs, false, true, 5).expect("decide");
        assert!(matches!(again.action, DeliveryAction::AlreadyDelivered(Some(_))));
        // A late native notify hint cannot double-deliver either.
        let outcome = record_native_notify(&data, &run_id, 6).expect("notify");
        assert!(matches!(outcome, NativeNotifyOutcome::AlreadyDelivered(Some(_))));

        // Parent-native notify first: host watcher never double-wakes.
        let run2 = test_run_id(21);
        let binding2 = create_binding(&data, &draft(&data, &run2, NativeRunMode::Async)).expect("binding");
        write_artifact(&data, &run2, "status.json", &status_complete(&run2));
        let obs2 = observe_run(&data, &binding2, 1).expect("observe");
        let outcome = record_native_notify(&data, &run2, 2).expect("notify");
        let record = match outcome {
            NativeNotifyOutcome::Claimed(record) => record,
            other => panic!("expected native claim, got {other:?}"),
        };
        assert_eq!(record.channel, DeliveryChannel::ParentNativeNotify);
        // Even if the host misreads the parent as gone, the ledger blocks a wake.
        let decision = decide_delivery(&data, &binding2, &obs2, false, true, 3).expect("decide");
        assert!(matches!(decision.action, DeliveryAction::AlreadyDelivered(Some(_))));
        // Duplicate notify hints are idempotent.
        assert!(matches!(
            record_native_notify(&data, &run2, 4).expect("notify"),
            NativeNotifyOutcome::AlreadyDelivered(Some(_))
        ));
        assert!(matches!(
            record_native_notify(&data, &test_run_id(99), 5).expect("unknown"),
            NativeNotifyOutcome::UnknownRun
        ));

        // Sync runs always defer to the parent inline result; no host wake.
        let run3 = test_run_id(22);
        let sync_binding = create_binding(&data, &draft(&data, &run3, NativeRunMode::Sync)).expect("sync");
        let obs3 = observe_run(&data, &sync_binding, 1).expect("observe");
        let decision = decide_delivery(&data, &sync_binding, &obs3, false, true, 2).expect("decide");
        assert!(matches!(decision.action, DeliveryAction::DeferToParent { .. }));

        // Interrupted bindings are never auto-delivered.
        let run4 = test_run_id(23);
        create_binding(&data, &draft(&data, &run4, NativeRunMode::Async)).expect("binding");
        let interrupted = update_binding(&data, &run4, 2, |binding| {
            binding.state = NativeRunState::Interrupted;
            binding.requires_user_action = true;
        })
        .expect("interrupt");
        let obs4 = observe_run(&data, &interrupted, 3).expect("observe");
        let decision = decide_delivery(&data, &interrupted, &obs4, false, true, 4).expect("decide");
        assert!(matches!(decision.action, DeliveryAction::Blocked(_)));

        // Concurrent claims on one run: exactly one wins.
        let run5 = test_run_id(24);
        let binding5 = Arc::new(
            create_binding(&data, &draft(&data, &run5, NativeRunMode::Async)).expect("binding"),
        );
        let mut handles = Vec::new();
        for index in 0..8u64 {
            let data = data.clone();
            let binding = Arc::clone(&binding5);
            handles.push(std::thread::spawn(move || {
                let channel = if index % 2 == 0 {
                    DeliveryChannel::HostWake
                } else {
                    DeliveryChannel::ParentNativeNotify
                };
                claim_delivery(&data, &binding, channel, NativeRunState::Completed, 10 + index)
                    .expect("claim")
            }));
        }
        let mut claimed = 0;
        for handle in handles {
            if matches!(handle.join().expect("thread"), DeliveryClaim::Claimed(_)) {
                claimed += 1;
            }
        }
        assert_eq!(claimed, 1, "exactly one delivery claim may win");

        // A corrupt ledger fails closed and never redelivers.
        std::fs::write(
            lifecycle_root(&data).expect("root").join("deliveries").join(format!("{}.json", test_run_id(25))),
            b"{broken",
        )
        .expect("corrupt ledger");
        let run6 = test_run_id(25);
        create_binding(&data, &draft(&data, &run6, NativeRunMode::Async)).expect("binding");
        write_artifact(&data, &run6, "status.json", &status_complete(&run6));
        let decision = decide_delivery(
            &data,
            &load_binding(&data, &run6).expect("binding"),
            &observe_run(&data, &load_binding(&data, &run6).expect("binding"), 1).expect("observe"),
            false,
            true,
            2,
        )
        .expect("decide");
        assert!(matches!(decision.action, DeliveryAction::AlreadyDelivered(None)));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn wake_report_is_a_non_user_turn_through_the_session_service() {
        use crate::adapter::{AdapterEvent, RunOutcome, SessionAdapter};
        use crate::model::{EventKind, OpenedSession, SessionCapabilities, SessionContext, SessionSpec};
        use crate::service::SessionService;
        use crate::{Registry, Store};

        struct Echo {
            id: String,
        }
        impl SessionAdapter for Echo {
            fn id(&self) -> &str {
                &self.id
            }
            fn capabilities(&self) -> SessionCapabilities {
                SessionCapabilities::full()
            }
            fn open(&self, _context: &SessionContext, spec: &SessionSpec) -> crate::Result<OpenedSession> {
                Ok(OpenedSession {
                    runtime_id: spec.runtime_id.clone(),
                    native_id: "native-probe".into(),
                    model: spec.model.clone(),
                    cwd: spec.cwd.clone(),
                    ..Default::default()
                })
            }
            fn send(
                &self,
                _context: &SessionContext,
                _opened: &OpenedSession,
                prompt: &str,
                _cancel: &crate::adapter::Cancel,
                sink: &mut dyn FnMut(AdapterEvent),
            ) -> crate::Result<RunOutcome> {
                sink(AdapterEvent::text_delta("echo:"));
                sink(AdapterEvent::new(EventKind::Usage, serde_json::json!({"totalTokens": 3})));
                Ok(RunOutcome::completed(&format!("echo:{prompt}"), None))
            }
        }

        let (root, data) = native_data("wake");
        let run_id = test_run_id(30);
        create_binding(&data, &draft(&data, &run_id, NativeRunMode::Async)).expect("binding");
        write_artifact(&data, &run_id, "status.json", &status_complete(&run_id));
        let (binding, obs) = observe_and_update(&data, &run_id, 5).expect("observe");
        let decision = decide_delivery(&data, &binding, &obs, false, true, 6).expect("decide");
        assert!(matches!(decision.action, DeliveryAction::HostWake(_)));
        let report = build_wake_report(&binding, &obs)
            .expect("report")
            .expect("deliverable terminal");
        assert_eq!(report.id, run_id);
        assert_eq!(report.status, WorkerStatus::Completed);
        assert!(report.text.contains("completed"), "{}", report.text);

        let mut registry = Registry::new();
        registry.register(Arc::new(Echo { id: "pi".into() })).expect("register");
        let mut service = SessionService::new(
            Store::open_in_memory().expect("store"),
            registry,
            SessionContext {
                state_dir: root.join("svc"),
                run_timeout: Some(Duration::from_secs(5)),
            },
        );
        let session = service
            .open(&SessionSpec {
                runtime_id: "pi".into(),
                model: "auto/fixture".into(),
                cwd: "/tmp/fixture-workspace".into(),
                ..Default::default()
            })
            .expect("open");
        // The ledger is persisted before the wake; the wake path is the existing
        // non-user wake (`SessionService::send_wake`), never a user bubble.
        service.send_wake(&session.id, report).expect("wake");
        let messages = service.store().messages(&session.id).expect("messages");
        let wake = messages
            .iter()
            .find(|message| message.role == crate::model::Role::User)
            .expect("wake turn");
        let meta = wake.meta.as_ref().expect("meta");
        assert_eq!(meta["wake"]["id"], run_id);
        assert_eq!(meta["wake"]["status"], "completed");
        assert!(wake.text.contains("不是用户的新指令") || wake.text.contains("native"), "{}", wake.text);
        // The one-time ledger refuses a second delivery for the same run.
        let second = decide_delivery(
            &data,
            &load_binding(&data, &run_id).expect("binding"),
            &obs,
            false,
            true,
            7,
        )
        .expect("decide");
        assert!(matches!(second.action, DeliveryAction::AlreadyDelivered(_)));
        let wake_turns = messages
            .iter()
            .filter(|message| message.role == crate::model::Role::User)
            .count();
        assert_eq!(wake_turns, 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_table_parsing_and_runner_identity_checks_reject_unowned_pids() {
        let table = "\
  101     1     101 Sat Dec 26 00:00:05 2026 /usr/bin/something --flag value
42001 41999 42001 Sat Dec 26 00:00:05 2026 /isolated/node /isolated/pi-coding-agent/dist/bundle/cli.js --mode rpc
42002 42001 42002 Sat Dec 26 00:00:06 2026 /isolated/node --import file:///isolated/runner-preload.mjs /isolated/pi-subagents/src/runs/background/subagent-runner-bootstrap.js /isolated/tmp/pi-subagents-uid-501/async-cfg-00000000-0000-4000-8000-000000000040.json
";
        let rows = parse_ps_table(table).expect("parse ps");
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].pid, 42001);
        assert_eq!(rows[1].start_time, "Sat Dec 26 00:00:05 2026");
        assert!(rows[2].command.contains("subagent-runner-bootstrap.js"));

        let run_id = test_run_id(40);
        let runner = find_runner_row(&rows, &run_id).expect("runner row");
        assert_eq!(runner.pid, 42002);
        assert_eq!(runner.pgid, 42002);

        let parent = capture_parent_identity(42001, &rows).expect("parent identity");
        assert_eq!(parent.command_token, "/isolated/node");
        assert!(process_is_alive(&parent, &rows));
        // Wrong start time means a reused PID: not alive.
        let mut stale_parent = parent.clone();
        stale_parent.start_time = "Thu Jan  1 00:00:00 1970".into();
        assert!(!process_is_alive(&stale_parent, &rows));

        let identity = ProcessIdentity {
            pid: 42002,
            parent_pid: None,
            start_time: runner.start_time.clone(),
            command_token: runner_command_token(&run_id),
        };
        verify_owned_runner(&identity, &rows, Some(42001)).expect("valid runner");
        // Never signal the parent.
        let parent_as_runner = ProcessIdentity { pid: 42001, ..identity.clone() };
        assert!(verify_owned_runner(&parent_as_runner, &rows, Some(42001)).is_err());
        // PID reuse / wrong start time is refused.
        let reused = ProcessIdentity {
            start_time: "Thu Jan  1 00:00:00 1970".into(),
            ..identity.clone()
        };
        assert!(verify_owned_runner(&reused, &rows, Some(42001)).is_err());
        // Foreign process with the pid but not the runner command is refused.
        let foreign = ProcessIdentity {
            pid: 101,
            start_time: rows[0].start_time.clone(),
            command_token: runner_command_token(&run_id),
            parent_pid: None,
        };
        assert!(verify_owned_runner(&foreign, &rows, Some(42001)).is_err());
        // A weak command token is rejected by the shared ownership validator.
        let weak = ProcessIdentity { command_token: "short".into(), ..identity.clone() };
        assert!(verify_owned_runner(&weak, &rows, Some(42001)).is_err());
        // Missing processes are reported as already gone by validation.
        let gone = ProcessIdentity { pid: 55555, ..identity };
        assert_eq!(verify_owned_runner(&gone, &rows, Some(42001)).unwrap_err(), "runner-not-found");
    }

    #[cfg(windows)]
    #[test]
    fn windows_process_table_identity_and_job_termination_are_verified() {
        use std::process::{Command, Stdio};
        let root = scratch("windows-process");
        let (bind_root, data) = native_data("windows-process-bind");
        let run_id = test_run_id(41);
        let token = runner_command_token(&run_id);
        let script = format!(
            "echo subagent-runner-bootstrap {token} >nul & ping -n 60 127.0.0.1 >nul"
        );
        let mut child = Command::new("cmd")
            .args(["/C", &script])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn cmd child");
        let mut rows = Vec::new();
        let mut found = false;
        for _ in 0..60 {
            rows = list_processes().expect("windows process table");
            if rows.iter().any(|row| {
                row.pid == child.id()
                    && row.command.contains("subagent-runner-bootstrap")
                    && row.command.contains(&token)
            }) {
                found = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(found, "child command line not visible: {rows:?}");
        let self_row = rows
            .iter()
            .find(|row| row.pid == std::process::id())
            .expect("self row");
        assert!(!self_row.start_time.is_empty());
        assert!(!self_row.command.is_empty());
        let parent = capture_parent_identity(std::process::id(), &rows).expect("self identity");
        assert!(process_is_alive(&parent, &rows));
        let mut stale = parent.clone();
        stale.start_time = "win-0000000000000000".into();
        assert!(!process_is_alive(&stale, &rows));

        let mut draft = draft(&data, &run_id, NativeRunMode::Async);
        draft.cwd = root.display().to_string();
        let mut binding = create_binding(&data, &draft).expect("binding");
        let rows = list_processes().expect("rows");
        let runner = find_runner_row(&rows, &run_id).expect("runner row");
        assert_eq!(runner.pid, child.id());
        let identity = bind_runner_identity(&data, &mut binding, &rows, 1_790_000_000_000)
            .expect("bind")
            .expect("runner identity");
        assert_eq!(identity.pid, child.id());
        assert!(binding.runner.is_some());

        let mut wrong_start = identity.clone();
        wrong_start.start_time = "win-0000000000000000".into();
        let refused = terminate_owned_runner(
            &wrong_start,
            Some(std::process::id()),
            Duration::from_millis(200),
        )
        .expect_err("wrong start time must be refused");
        assert!(refused.contains("refused to signal"), "{refused}");
        let foreign = ProcessIdentity {
            pid: identity.pid,
            parent_pid: None,
            start_time: identity.start_time.clone(),
            command_token: "foreign-token-not-ours".into(),
        };
        let refused = terminate_owned_runner(
            &foreign,
            Some(std::process::id()),
            Duration::from_millis(200),
        )
        .expect_err("foreign token must be refused");
        assert!(refused.contains("refused to signal"), "{refused}");
        let parent_as_runner = ProcessIdentity {
            pid: std::process::id(),
            parent_pid: None,
            start_time: parent.start_time.clone(),
            command_token: runner_command_token(&run_id),
        };
        assert!(
            terminate_owned_runner(
                &parent_as_runner,
                Some(std::process::id()),
                Duration::from_millis(200),
            )
            .is_err()
        );
        assert!(
            child.try_wait().expect("try_wait").is_none(),
            "refused termination must leave the runner alive"
        );

        let outcome = terminate_owned_runner(
            &identity,
            Some(std::process::id()),
            Duration::from_millis(1_500),
        )
        .expect("terminate owned runner");
        assert!(outcome.verified_before_signal, "{outcome:?}");
        assert!(outcome.signaled, "{outcome:?}");
        assert!(outcome.gone, "{outcome:?}");
        let status = child.wait().expect("wait child");
        assert!(!status.success(), "killed runner must not exit cleanly: {status:?}");
        let rows = list_processes().expect("rows after");
        assert!(!rows.iter().any(|row| {
            row.pid == identity.pid && row.start_time == identity.start_time
        }));
        let _ = std::fs::remove_dir_all(&bind_root);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn incomplete_process_rows_fail_closed_instead_of_looking_gone() {
        // A Windows row whose start time could not be queried (protected or
        // exiting process) must still be reported as present so termination
        // refuses instead of returning already_gone.
        let rows = vec![ProcessRow {
            pid: 424242,
            ppid: 1,
            pgid: 0,
            start_time: String::new(),
            command: "node.exe".into(),
        }];
        let identity = ProcessIdentity {
            pid: 424242,
            parent_pid: None,
            start_time: "win-0000000000000001".into(),
            command_token: runner_command_token(&test_run_id(77)),
        };
        let error = capture_parent_identity(424242, &rows).expect_err("no start time");
        assert!(error.contains("start time"), "{error}");
        let runner_rows = vec![ProcessRow {
            pid: 424242,
            ppid: 1,
            pgid: 0,
            start_time: String::new(),
            command: format!(
                "node.exe {} {}",
                RUNNER_BOOTSTRAP_MARKER,
                runner_command_token(&test_run_id(77))
            ),
        }];
        let error = verify_owned_runner(&identity, &runner_rows, None)
            .expect_err("unqueryable live runner must not verify");
        assert!(error.contains("start-time-mismatch"), "{error}");
        assert_ne!(error, "runner-not-found");
        #[cfg(windows)]
        {
            assert!(win_runner_still_present(&identity, &rows));
            let reused = vec![ProcessRow {
                pid: 424242,
                ppid: 1,
                pgid: 0,
                start_time: "win-0000000000000002".into(),
                command: "node.exe".into(),
            }];
            assert!(!win_runner_still_present(&identity, &reused));
            assert!(!win_runner_still_present(&identity, &[]));
        }
        #[cfg(not(windows))]
        let _ = (identity, rows);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_proc_rows_keep_pid_ppid_pgid_starttime_and_command() {
        let stat = "42002 (sub agent) S 42001 42002 0 -1 4194560 100 0 0 0 1 2 0 0 20 0 2 0 0 123456 999 10";
        let cmdline = b"/isolated/node\0--import\0file:///runner-preload.mjs\0";
        let row = parse_linux_proc_row(42002, stat, cmdline).expect("proc row");
        assert_eq!(row.pid, 42002);
        assert_eq!(row.ppid, 42001);
        assert_eq!(row.pgid, 42002);
        assert_eq!(row.start_time, "linux-123456");
        assert!(row.command.contains("/isolated/node"));
        assert!(row.command.contains("runner-preload.mjs"));
        // Empty cmdline (kernel thread or zombie) falls back to the comm.
        let fallback = parse_linux_proc_row(42002, stat, b"").expect("fallback");
        assert_eq!(fallback.command, "sub agent");
        assert!(parse_linux_proc_row(1, "not-a-stat", b"").is_none());
    }

    #[test]
    fn parent_command_token_extracts_executable_and_ignores_prompt_payload() {
        let rows = vec![
            ProcessRow {
                pid: 42001,
                ppid: 1,
                pgid: 1,
                start_time: "win-0000000000000001".into(),
                command: "\"C:\\Program Files\\nodejs\\node.exe\" \"C:\\bundle\\pi\\cli.js\" --system-prompt \"line1\nline2\n\"".into(),
            },
            ProcessRow {
                pid: 42002,
                ppid: 1,
                pgid: 1,
                start_time: "win-0000000000000002".into(),
                command: "/isolated/node /isolated/pi/cli.js --append-system-prompt \"secret\npayload\"".into(),
            },
        ];
        let quoted = capture_parent_identity(42001, &rows).expect("quoted parent");
        assert_eq!(quoted.command_token, "C:\\Program Files\\nodejs\\node.exe");
        assert!(!quoted.command_token.chars().any(char::is_control));
        assert!(process_is_alive(&quoted, &rows));
        validate_parent_identity(&quoted).expect("valid quoted parent identity");

        let plain = capture_parent_identity(42002, &rows).expect("plain parent");
        assert_eq!(plain.command_token, "/isolated/node");
        assert!(!plain.command_token.contains("secret"));
        assert!(process_is_alive(&plain, &rows));

        let too_long = vec![ProcessRow {
            pid: 42003,
            ppid: 1,
            pgid: 1,
            start_time: "win-0000000000000003".into(),
            command: format!("\"{}\" --system-prompt x", "a".repeat(513)),
        }];
        let error = capture_parent_identity(42003, &too_long).expect_err("oversized token");
        assert!(error.contains("exceeds"), "{error}");

        let empty = vec![ProcessRow {
            pid: 42004,
            ppid: 1,
            pgid: 1,
            start_time: "win-0000000000000004".into(),
            command: "\"\" --system-prompt x".into(),
        }];
        let error = capture_parent_identity(42004, &empty).expect_err("empty token");
        assert!(error.contains("no inspectable command title"), "{error}");

        let unterminated = vec![ProcessRow {
            pid: 42005,
            ppid: 1,
            pgid: 1,
            start_time: "win-0000000000000005".into(),
            command: "\"C:\\Program Files\\node.exe --system-prompt x".into(),
        }];
        let error = capture_parent_identity(42005, &unterminated).expect_err("unterminated quote");
        assert!(error.contains("unterminated"), "{error}");

        // validate_parent_identity still rejects control characters in tokens.
        let control = ProcessIdentity {
            pid: 1,
            parent_pid: None,
            start_time: "win-1".into(),
            command_token: "bad\nline".into(),
        };
        assert!(validate_parent_identity(&control).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_child_handle_parent_identity_with_newline_prompt_is_live() {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        // Pi passes --system-prompt payloads containing newlines; capture must
        // still extract a safe token that matches the process table row.
        let mut child = Command::new("cmd")
            .raw_arg("/C ping -n 60 127.0.0.1 >nul & rem --system-prompt \"line1\nline2\"")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn cmd child with newline command line");
        let identity = capture_parent_identity_from_child(&child)
            .expect("capture from child handle with newline command line");
        assert!(
            identity.command_token.to_ascii_lowercase().contains("cmd"),
            "{:?}",
            identity.command_token
        );
        assert!(!identity.command_token.chars().any(char::is_control));
        validate_parent_identity(&identity).expect("valid parent identity");
        let mut alive = false;
        for _ in 0..40 {
            let rows = list_processes().expect("windows process table");
            if process_is_alive(&identity, &rows) {
                alive = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
        assert!(alive, "child handle token must match the process table row");
    }

    #[cfg(windows)]
    #[test]
    fn windows_child_handle_parent_identity_is_live_then_gone() {
        use std::process::{Command, Stdio};
        let mut child = Command::new("cmd")
            .args(["/C", "ping -n 60 127.0.0.1 >nul"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn cmd child");
        let identity =
            capture_parent_identity_from_child(&child).expect("capture from child handle");
        assert_eq!(identity.pid, child.id());
        assert!(!identity.start_time.is_empty());
        assert!(!identity.command_token.is_empty());
        validate_parent_identity(&identity).expect("valid parent identity");
        let mut alive = false;
        for _ in 0..40 {
            let rows = list_processes().expect("windows process table");
            if process_is_alive(&identity, &rows) {
                alive = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(alive, "child handle identity must match the live process table");
        let _ = child.kill();
        let _ = child.wait();
        let mut gone = false;
        for _ in 0..60 {
            let rows = list_processes().expect("windows process table");
            if !process_is_alive(&identity, &rows) {
                gone = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(gone, "killed child must not match the captured identity");
    }

    #[cfg(windows)]
    #[test]
    fn windows_terminate_nonexistent_runner_is_already_gone() {
        let identity = ProcessIdentity {
            pid: 0xFFFF_FF00,
            parent_pid: None,
            start_time: "win-0000000000000001".into(),
            command_token: runner_command_token(&test_run_id(78)),
        };
        let outcome = terminate_owned_runner(&identity, None, Duration::from_millis(50))
            .expect("missing runner is already gone");
        assert!(outcome.already_gone, "{outcome:?}");
        assert!(outcome.gone, "{outcome:?}");
        assert!(!outcome.signaled, "{outcome:?}");
    }

    #[test]
    fn deadlines_mark_sync_for_turn_cancel_and_async_without_runner_as_timed_out() {
        let (root, data) = native_data("deadline");
        let _unused = &root;
        let sync_run = test_run_id(50);
        let mut sync_draft = draft(&data, &sync_run, NativeRunMode::Sync);
        sync_draft.requested_timeout_ms = Some(1_000);
        create_binding(&data, &sync_draft).expect("sync binding");
        let async_run = test_run_id(51);
        let mut async_draft = draft(&data, &async_run, NativeRunMode::Async);
        async_draft.requested_timeout_ms = Some(1_000);
        create_binding(&data, &async_draft).expect("async binding");
        let live_run = test_run_id(52);
        let mut live_draft = draft(&data, &live_run, NativeRunMode::Async);
        live_draft.requested_timeout_ms = Some(60_000);
        create_binding(&data, &live_draft).expect("live binding");

        let outcomes = enforce_deadlines(&data, 1_790_000_010_000, Duration::from_millis(50))
            .expect("enforce");
        assert!(outcomes.iter().any(|outcome| matches!(outcome, DeadlineOutcome::SyncCancelTurn { run_id } if run_id == &sync_run)), "{outcomes:?}");
        assert!(outcomes.iter().any(|outcome| matches!(outcome, DeadlineOutcome::AsyncNoRunner { run_id, .. } if run_id == &async_run)), "{outcomes:?}");
        assert!(!outcomes.iter().any(|outcome| matches!(outcome, DeadlineOutcome::AsyncTerminated { run_id, .. } | DeadlineOutcome::SyncCancelTurn { run_id } | DeadlineOutcome::AsyncNoRunner { run_id, .. } if run_id == &live_run)), "{outcomes:?}");
        let sync_binding = load_binding(&data, &sync_run).expect("sync");
        assert_eq!(sync_binding.state, NativeRunState::TimedOut);
        assert!(sync_binding.state_reason.as_deref().unwrap_or("").contains("deadline"));
        let async_binding = load_binding(&data, &async_run).expect("async");
        assert_eq!(async_binding.state, NativeRunState::TimedOut);
        assert!(async_binding.requires_user_action == false);
        // No retry and no mode switch: only the state changed.
        let live_binding = load_binding(&data, &live_run).expect("live");
        assert_eq!(live_binding.state, NativeRunState::Pending);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn restart_reconcile_marks_running_interrupted_and_never_auto_resumes() {
        let (root, data) = native_data("restart");
        let running_run = test_run_id(60);
        let ready_draft = draft(&data, &running_run, NativeRunMode::Async);
        create_binding(&data, &ready_draft).expect("binding");
        let done_run = test_run_id(61);
        create_binding(&data, &draft(&data, &done_run, NativeRunMode::Async)).expect("binding");
        let done = update_binding(&data, &done_run, 2, |binding| {
            binding.state = NativeRunState::Completed;
        })
        .expect("complete");
        assert_eq!(done.state, NativeRunState::Completed);

        let report = reconcile_after_restart(&data, 1_790_000_100_000).expect("reconcile");
        assert!(report.config_auto_resume_false);
        assert!(report.auto_resume_blocked);
        assert_eq!(report.interrupted, vec![running_run.clone()]);
        assert_eq!(report.left_terminal, vec![done_run.clone()]);
        let binding = load_binding(&data, &running_run).expect("binding");
        assert_eq!(binding.state, NativeRunState::Interrupted);
        assert!(binding.requires_user_action);
        assert!(binding.state_reason.as_deref().unwrap_or("").contains("host-restart"));
        assert!(binding.delivery_channel.is_none());
        assert!(read_delivery(&data, &running_run).expect("ledger").is_none());
        // Re-running reconciliation is idempotent (now terminal -> untouched).
        let report = reconcile_after_restart(&data, 1_790_000_100_100).expect("reconcile");
        assert!(report.interrupted.is_empty());
        assert!(report.left_terminal.contains(&running_run));

        // Tampered autoResume fails closed when bindings exist.
        let config_path = lifecycle_root(&data)
            .expect("root")
            .parent()
            .expect("parent")
            .join("config.json");
        std::fs::write(&config_path, "{\"autoResume\":true}\n").expect("tamper");
        let error = reconcile_after_restart(&data, 1_790_000_100_200).expect_err("tampered config");
        assert!(error.contains("autoResume") || error.contains("missing required"), "{error}");

        // A fresh data root with no bindings reconciles as a no-op.
        let root2 = scratch("restart-empty");
        let data2 = root2.join("data");
        std::fs::create_dir_all(&data2).expect("data");
        let report = reconcile_after_restart(&data2, 5).expect("no bindings");
        assert!(report.interrupted.is_empty());
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&root2);
    }

    #[test]
    fn control_requires_trusted_user_and_revalidates_state_deadline_and_quota() {
        let (root, data) = native_data("control");
        let config = load_config(&data).expect("config");
        let run_id = test_run_id(70);
        create_binding(&data, &draft(&data, &run_id, NativeRunMode::Async)).expect("binding");
        let running = update_binding(&data, &run_id, 100, |binding| {
            binding.state = NativeRunState::Running;
            binding.runner = Some(ProcessIdentity {
                pid: 42_002,
                parent_pid: None,
                start_time: "Sat Dec 26 00:00:06 2026".into(),
                command_token: runner_command_token(&run_id),
            });
        })
        .expect("running");
        fn approval_ctx(now_ms: u64) -> ApprovalContext {
            ApprovalContext {
                session_id: "session-owner-1".into(),
                now_ms,
                has_trusted_ui: true,
            }
        }
        fn context<'a>(
            binding: &'a NativeRunBinding,
            config: &'a Value,
            now_ms: u64,
            active: usize,
            spawns: usize,
        ) -> NativeControlContext<'a> {
            NativeControlContext {
                approval: approval_ctx(now_ms),
                binding,
                config,
                capabilities: test_default_capabilities(),
                active_async_for_session: active,
                spawns_for_session: spawns,
            }
        }
        let request = |action: ControlAction, approval_action: ApprovalAction, source: ApprovalSource, id: &str, run: &str| {
            NativeControlRequest {
                approval: ApprovalRequest {
                    id: id.to_string(),
                    session_id: "session-owner-1".into(),
                    action: approval_action,
                    target: run.to_string(),
                    issued_at_ms: 9_000,
                    expires_at_ms: 9_000 + 60_000,
                    source,
                },
                action,
                run_id: run.to_string(),
                new_run_id: None,
                requested_agents: None,
                requested_timeout_ms: None,
                mode: None,
                message: None,
                target_index: None,
                child_id: None,
            }
        };
        // Trusted UI stop arrives while the run is live.
        let stop = request(ControlAction::Stop, ApprovalAction::StopRun, ApprovalSource::UserUi, "ui-stop-1", &run_id);
        let decision = evaluate_control(&stop, &context(&running, &config, 10_000, 0, 1)).expect("stop allowed");
        assert_eq!(decision, ControlDecision::Stop { run_id: run_id.clone(), terminate: true });
        // Model/child-result/file/autoResume cannot authorize even a stop.
        for source in [
            ApprovalSource::Model,
            ApprovalSource::ChildResult,
            ApprovalSource::FileArtifact,
            ApprovalSource::AutoResume,
        ] {
            let forged = request(ControlAction::Stop, ApprovalAction::StopRun, source, "ui-stop-2", &run_id);
            let error = evaluate_control(&forged, &context(&running, &config, 10_000, 0, 1))
                .expect_err("non-user control rejected");
            assert!(error.contains("trusted UI") || error.contains("user authorization"), "{error}");
        }
        // Headless UI fails closed for every control action.
        let mut headless = context(&running, &config, 10_000, 0, 1);
        headless.approval.has_trusted_ui = false;
        assert!(evaluate_control(&stop, &headless).is_err());
        // Cross-session approval is rejected.
        let mut cross = request(ControlAction::Stop, ApprovalAction::StopRun, ApprovalSource::UserUi, "ui-stop-3", &run_id);
        cross.approval.session_id = "other-session".into();
        assert!(evaluate_control(&cross, &context(&running, &config, 10_000, 0, 1)).is_err());
        // Expired approval is rejected.
        assert!(evaluate_control(&stop, &context(&running, &config, 9_000 + 60_001, 0, 1)).is_err());
        // Wrong approval action for the control action is rejected.
        let mismatched = request(ControlAction::Resume, ApprovalAction::StopRun, ApprovalSource::UserUi, "ui-4", &run_id);
        assert!(evaluate_control(&mismatched, &context(&running, &config, 10_000, 0, 1)).is_err());
        // Stop on a terminal run is refused.
        let completed = update_binding(&data, &run_id, 101, |binding| binding.state = NativeRunState::Completed)
            .expect("complete");
        assert!(evaluate_control(&stop, &context(&completed, &config, 10_000, 0, 1)).is_err());
        // One-shot approval replay is refused by the existing ledger.
        let mut ledger = crate::native_subagents::ApprovalLedger::default();
        ledger.consume(&stop.approval, &approval_ctx(10_000)).expect("consume");
        assert!(ledger.consume(&stop.approval, &approval_ctx(10_001)).is_err());

        // Resume on an interrupted binding requires a NEW run id, valid roles,
        // quota and an explicit trusted approval.
        let interrupted = update_binding(&data, &run_id, 102, |binding| {
            binding.state = NativeRunState::Interrupted;
            binding.requires_user_action = true;
        })
        .expect("interrupt");
        let mut resume = request(ControlAction::Resume, ApprovalAction::ResumeRun, ApprovalSource::UserUi, "ui-resume-1", &run_id);
        resume.new_run_id = None;
        let error = evaluate_control(&resume, &context(&interrupted, &config, 10_000, 0, 1)).expect_err("missing new run id");
        assert!(error.contains("new child run id"), "{error}");
        resume.new_run_id = Some(run_id.clone());
        let error = evaluate_control(&resume, &context(&interrupted, &config, 10_000, 0, 1)).expect_err("reusing old id");
        assert!(error.contains("reusing the old run id"), "{error}");
        resume.new_run_id = Some(test_run_id(71));
        let plan = evaluate_control(&resume, &context(&interrupted, &config, 10_000, 0, 1)).expect("valid resume plan");
        match plan {
            ControlDecision::Resume(plan) => {
                assert_eq!(plan.previous_run_id, run_id);
                assert_eq!(plan.new_run_id, test_run_id(71));
                assert!(plan.host_deadline_at_ms > 10_000);
                assert!(plan.host_deadline_at_ms <= 10_000 + HOST_DEADLINE_MAX_MS);
                assert_eq!(plan.approval_id, "ui-resume-1");
            }
            other => panic!("expected resume plan, got {other:?}"),
        }
        // Resume with an out-of-policy role fails closed.
        let mut escalated = resume.clone();
        escalated.requested_agents = Some(vec!["oracle".into()]);
        assert!(evaluate_control(&escalated, &context(&interrupted, &config, 10_000, 0, 1)).is_err());
        // Resume rejected when quota is full or async concurrency ceiling reached.
        let error = evaluate_control(&resume, &context(&interrupted, &config, 10_000, 2, 1)).expect_err("active quota");
        assert!(error.contains("maxActiveAsyncRunsPerSession"), "{error}");
        let error = evaluate_control(&resume, &context(&interrupted, &config, 10_000, 0, 32)).expect_err("spawn quota");
        assert!(error.contains("spawn quota"), "{error}");
        // Resume by model/child result/autoResume is never accepted.
        for source in [
            ApprovalSource::Model,
            ApprovalSource::ChildResult,
            ApprovalSource::FileArtifact,
            ApprovalSource::AutoResume,
        ] {
            let forged = request(ControlAction::Resume, ApprovalAction::ResumeRun, source, "ui-resume-forged", &run_id);
            assert!(evaluate_control(&forged, &context(&interrupted, &config, 10_000, 0, 1)).is_err());
        }
        // Running or completed runs cannot be resumed in this task.
        let still_running = update_binding(&data, &run_id, 103, |binding| binding.state = NativeRunState::Running).expect("running");
        let error = evaluate_control(&resume, &context(&still_running, &config, 10_000, 0, 1)).expect_err("running resume");
        assert!(error.contains("cannot be resumed"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn lifecycle_gate_requires_explicit_native_mode_and_validated_policy() {
        let root = scratch("gate");
        let data = root.join("data");
        std::fs::create_dir_all(&data).expect("data");
        // Fake bundle shaped like BundledPi::from_dir expects.
        let bundle_root = root.join("bundle");
        let package_dir = bundle_root.join("pi/node_modules/@earendil-works/pi-coding-agent");
        let subagents = bundle_root.join("pi/node_modules/pi-subagents");
        let entry = subagents.join("bundle/index.js");
        let capability = subagents.join("bundle/capability-ceiling.js");
        let license = subagents.join("LICENSE");
        std::fs::create_dir_all(entry.parent().expect("entry parent")).expect("mkdir");
        std::fs::write(&entry, "// extension\n").expect("entry");
        std::fs::write(&capability, "// capability ceiling\n").expect("capability");
        std::fs::write(&license, "MIT\n").expect("license");
        std::fs::create_dir_all(bundle_root.join("node/bin")).expect("node dir");
        std::fs::write(bundle_root.join("node/bin/node"), b"#!/bin/sh\n").expect("node");
        let bundle = BundledPi {
            root: bundle_root.clone(),
            node: bundle_root.join("node/bin/node"),
            cli: package_dir.join("dist/bundle/cli.js"),
            pi_ai: package_dir.join("node_modules/@earendil-works/pi-ai/dist/providers/all.js"),
            subagent_source: package_dir.join("examples/extensions/subagent"),
            package_dir,
            subagents,
            subagents_entry: entry,
            subagents_license_file: license,
            pi_license: "MIT".to_string(),
            pi_version: "1.11.0".to_string(),
            subagents_version: "0.91.0".to_string(),
            subagents_license: "MIT".to_string(),
            agent_dir: data.clone(),
            skill_root: data.join("skill"),
            node_version: "24.16.0".to_string(),
            target: "mac-arm64".to_string(),
        };
        // Absent switch follows the platform default: native on the verified
        // platform, legacy elsewhere. Explicit persisted legacy is refused
        // before doing anything.
        assert_eq!(read_mode(&data), native_subagents::default_runtime_mode());
        if native_subagents::native_platform_supported() {
            let fresh = lifecycle_gate(&bundle, &data).expect("fresh default native gate");
            assert_eq!(fresh.policy_version, native_subagents::POLICY_VERSION);
        }
        write_mode(&data, SubagentRuntimeMode::Legacy).expect("legacy switch");
        let error = lifecycle_gate(&bundle, &data).expect_err("explicit legacy refused");
        assert!(error.contains("legacy"), "{error}");
        write_mode(&data, SubagentRuntimeMode::Native).expect("switch");
        if !native_subagents::native_platform_supported() {
            let error = lifecycle_gate(&bundle, &data)
                .expect_err("unsupported platform must fail closed");
            assert!(error.contains("disabled on this platform"), "{error}");
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        let gate = lifecycle_gate(&bundle, &data).expect("gate");
        assert_eq!(gate.policy_version, native_subagents::POLICY_VERSION);
        assert_eq!(gate.pi_version, "1.11.0");
        assert_eq!(gate.pi_subagents_version, "0.91.0");
        assert_eq!(gate.host_deadline_max_ms, HOST_DEADLINE_MAX_MS);
        assert!(gate.allowed_agents.contains(&"scout".to_string()));
        assert!(gate.allowed_tools.contains(&"read".to_string()));
        assert!(gate.args.iter().any(|arg| arg == "--no-extensions"));
        assert!(gate.args.iter().any(|arg| arg == "--no-approve"));
        let _ = std::fs::remove_dir_all(&root);
    }

    fn projection_context(root: &Path, _data: &Path) -> NativeProjectionContext {
        let workspace = root.join("workspace");
        let _ = std::fs::create_dir_all(&workspace);
        NativeProjectionContext {
            cwd: workspace.to_string_lossy().into_owned(),
            parent_model: Some(("fixture".to_string(), "deterministic-1".to_string())),
            catalog: vec![
                crate::subagents::ModelCatalogEntry {
                    provider: "fixture".into(),
                    id: "deterministic-1".into(),
                    thinking_levels: vec![
                        "off".into(),
                        "minimal".into(),
                        "low".into(),
                        "medium".into(),
                        "high".into(),
                    ],
                },
                crate::subagents::ModelCatalogEntry {
                    provider: "fixture".into(),
                    id: "family/model-b".into(),
                    thinking_levels: vec!["off".into(), "high".into()],
                },
                crate::subagents::ModelCatalogEntry {
                    provider: "other".into(),
                    id: "family/model-b".into(),
                    thinking_levels: vec!["off".into(), "high".into()],
                },
            ],
            parent: None,
            host_deadline_cap_ms: None,
        }
    }

    fn start_record(tool_call_id: &str, args: Value) -> Value {
        json!({
            "type": "tool_execution_start",
            "toolCallId": tool_call_id,
            "toolName": "subagent",
            "args": args
        })
    }

    fn end_record(tool_call_id: &str, details: Value, is_error: bool) -> Value {
        json!({
            "type": "tool_execution_end",
            "toolCallId": tool_call_id,
            "toolName": "subagent",
            "isError": is_error,
            "result": { "content": [{ "type": "text", "text": "done" }], "details": details }
        })
    }

    #[test]
    fn projector_binds_foreground_receipt_and_layers_model_evidence() {
        let (root, data) = native_data("project-sync");
        let context = projection_context(&root, &data);
        let mut projector = NativeEventProjector::new();
        let session_file = PathBuf::from(native_subagents::roots(&data).expect("roots").0.temp_dir)
            .join("child-session-1.jsonl");
        let secret_prose = "SECRET_CHILD_PROSE_SHOULD_NOT_BE_IN_EVIDENCE";
        let session_text = format!(
            "{}\n{}\n",
            json!({"type":"message","message":{"role":"assistant","provider":"fixture","model":"deterministic-1","thinkingLevel":"low","content":[{"type":"text","text":secret_prose}]}}),
            json!({"type":"message","message":{"role":"assistant","provider":"fixture","model":"deterministic-1","thinkingLevel":"high","content":[{"type":"text","text":secret_prose}]}})
        );
        std::fs::write(&session_file, session_text).expect("session file");

        let start = projector
            .project(
                &data,
                "session-owner-fixture",
                &start_record(
                    "call_sync_1",
                    json!({"agent":"scout","task":"SECRET_TASK_TEXT","async":false,"timeoutMs":15000}),
                ),
                &context,
                1_790_000_000_000,
            )
            .expect("start");
        assert_eq!(start[0].kind, "request_recorded");
        assert_eq!(projector.pending_count(), 1);

        let update = projector
            .project(
                &data,
                "session-owner-fixture",
                &json!({
                    "type": "tool_execution_update",
                    "toolCallId": "call_sync_1",
                    "toolName": "subagent",
                    "partialResult": { "details": {
                        "mode": "single",
                        "results": [{
                            "agent": "scout", "model": "fixture/deterministic-1:low", "thinking": "low",
                            "progress": { "recentOutput": ["SECRET_PROGRESS_TEXT"], "progressSummary": {"toolCount": 1} }
                        }]
                    }}
                }),
                &context,
                1_790_000_001_000,
            )
            .expect("update");
        assert_eq!(update[0].kind, "request_recorded");
        assert_eq!(projector.pending_count(), 1);

        let run_id = test_run_id(40);
        let end = projector
            .project(
                &data,
                "session-owner-fixture",
                &end_record(
                    "call_sync_1",
                    json!({
                        "mode": "single",
                        "runId": run_id,
                        "timeoutMs": 15000,
                        "results": [{
                            "agent": "scout", "exitCode": 0, "success": true,
                            "model": "fixture/deterministic-1:low", "thinking": "low",
                            "resolvedModel": {"provider": "fixture", "model": "deterministic-1"},
                            "sessionFile": session_file.to_string_lossy(),
                            "finalOutput": "SECRET_FINAL_OUTPUT"
                        }]
                    }),
                    false,
                ),
                &context,
                1_790_000_002_000,
            )
            .expect("end");
        assert_eq!(end.len(), 1);
        let projection = &end[0];
        assert_eq!(projection.kind, "binding_created");
        assert_eq!(projection.run_id.as_deref(), Some(run_id.as_str()));
        assert_eq!(projector.pending_count(), 0);
        let binding = projection.binding.as_ref().expect("binding");
        assert_eq!(binding.mode, NativeRunMode::Sync);
        assert_eq!(binding.operation, NativeRunOperation::Single);
        assert_eq!(binding.state, NativeRunState::Completed);
        assert_eq!(binding.requested.model, None, "inherited request stays unknown until upstream reports a pin");
        let evidence = projection.evidence.as_ref().expect("evidence");
        assert_eq!(evidence.status, crate::subagents::EVIDENCE_STATUS_REPORTED);
        assert_eq!(evidence.requested_model.source, crate::subagents::SOURCE_PARENT_INHERITANCE);
        assert_eq!(evidence.requested_model.value, None);
        let child = &evidence.children[0];
        assert_eq!(child.agent.as_deref(), Some("scout"));
        assert_eq!(child.requested_model.source, crate::subagents::SOURCE_PARENT_INHERITANCE);
        assert_eq!(child.effective_model.as_ref().map(|m| m.full_id()), Some("fixture/deterministic-1".to_string()));
        assert_eq!(child.effective_model.as_ref().map(|m| m.source.as_str()), Some(crate::subagents::SOURCE_UPSTREAM_RESULT));
        assert_eq!(child.resolved_model.as_ref().map(|m| m.full_id()), Some("fixture/deterministic-1".to_string()));
        assert_eq!(child.effective_thinking.as_ref().and_then(|v| v.value.as_deref()), Some("low"));
        assert_eq!(child.observed_assistant.len(), 2);
        assert!(child.observed_assistant[0].first_observed);
        assert!(!child.observed_assistant[1].first_observed);
        assert_eq!(child.observed_assistant[0].provider, "fixture");
        assert_eq!(child.observed_assistant[0].model, "deterministic-1");
        assert_eq!(child.observed_assistant[0].source, crate::subagents::SOURCE_CHILD_SESSION);
        assert_eq!(child.observed_assistant[1].thinking.as_deref(), Some("high"));
        assert!(child.conflicts.is_empty(), "{:?}", child.conflicts);
        assert!(evidence.conflicts.is_empty(), "{:?}", evidence.conflicts);
        let raw = std::fs::read_to_string(
            crate::subagents::evidence_root(&data).expect("root").join(format!("{run_id}.json")),
        )
        .expect("evidence file");
        for secret in ["SECRET_TASK_TEXT", secret_prose, "SECRET_PROGRESS_TEXT", "SECRET_FINAL_OUTPUT"] {
            assert!(!raw.contains(secret), "evidence must not store text markers: {secret}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn projector_rejects_invalid_thinking_and_bad_models_before_binding_or_spawn() {
        let (root, data) = native_data("project-reject");
        let context = projection_context(&root, &data);
        let mut projector = NativeEventProjector::new();
        let invalid_thinking = projector
            .project(
                &data,
                "session-owner-fixture",
                &start_record(
                    "call_bad_1",
                    json!({"agent":"scout","task":"x","async":false,"thinking":"turbo"}),
                ),
                &context,
                1_000,
            )
            .expect("project");
        assert_eq!(invalid_thinking[0].kind, "rejected");
        assert!(invalid_thinking[0]
            .reason
            .as_deref()
            .unwrap_or("")
            .contains("invalid requested thinking"), "{:?}", invalid_thinking[0]);
        let ambiguous = projector
            .project(
                &data,
                "session-owner-fixture",
                &start_record(
                    "call_bad_2",
                    json!({"agent":"scout","task":"x","async":false,"model":"family/model-b"}),
                ),
                &context,
                2_000,
            )
            .expect("project");
        assert_eq!(ambiguous[0].kind, "rejected");
        assert!(ambiguous[0].reason.as_deref().unwrap_or("").contains("ambiguous"));
        let unavailable = projector
            .project(
                &data,
                "session-owner-fixture",
                &start_record(
                    "call_bad_3",
                    json!({"agent":"scout","task":"x","async":false,"model":"missing/provider"}),
                ),
                &context,
                3_000,
            )
            .expect("project");
        assert_eq!(unavailable[0].kind, "rejected");
        assert!(unavailable[0].reason.as_deref().unwrap_or("").contains("unavailable"));
        let unsupported = projector
            .project(
                &data,
                "session-owner-fixture",
                &start_record(
                    "call_bad_4",
                    json!({"agent":"worker","task":"x","async":false,"model":"fixture/family/model-b","thinking":"medium"}),
                ),
                &context,
                4_000,
            )
            .expect("project");
        assert_eq!(unsupported[0].kind, "rejected");
        assert!(unsupported[0].reason.as_deref().unwrap_or("").contains("not supported"));
        assert_eq!(projector.pending_count(), 0, "rejected requests must not be pending");
        let bindings = lifecycle_root(&data).expect("root").join("bindings");
        let evidence = crate::subagents::evidence_root(&data).expect("evidence root");
        assert!(list_bindings(&data).expect("bindings").is_empty());
        assert!(!bindings.exists() || std::fs::read_dir(&bindings).expect("dir").next().is_none());
        assert!(!evidence.exists() || std::fs::read_dir(&evidence).expect("dir").next().is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn projector_marks_failure_cancel_timeout_stop_not_completed_and_keeps_late_visible() {
        let (root, data) = native_data("project-failures");
        let context = projection_context(&root, &data);
        let mut projector = NativeEventProjector::new();
        for (index, label, item, expected) in [
            (1u8, "cancelled", json!({"agent":"scout","status":"cancelled","exitCode":0}), NativeRunState::Cancelled),
            (2u8, "stopped", json!({"agent":"scout","stopped":true,"exitCode":0}), NativeRunState::Cancelled),
            (3u8, "failed", json!({"agent":"scout","status":"failed","exitCode":1}), NativeRunState::Failed),
            (4u8, "timed_out", json!({"agent":"scout","status":"timed_out","exitCode":0}), NativeRunState::TimedOut),
            (5u8, "is_error", json!({"agent":"scout","exitCode":0}), NativeRunState::Failed),
        ] {
            let run_id = test_run_id(60 + index);
            let tool_call = format!("call_fail_{index}");
            let start = projector
                .project(
                    &data,
                    "session-owner-fixture",
                    &start_record(&tool_call, json!({"agent":"scout","task":"x","async":false})),
                    &context,
                    1_000,
                )
                .expect("start");
            assert_eq!(start[0].kind, "request_recorded", "{label}");
            let is_error = label == "is_error";
            let end = projector
                .project(
                    &data,
                    "session-owner-fixture",
                    &end_record(
                        &tool_call,
                        json!({"mode":"single","runId":run_id,"results":[item]}),
                        is_error,
                    ),
                    &context,
                    2_000,
                )
                .expect("end");
            assert_eq!(end[0].kind, "binding_created", "{label}");
            let binding = end[0].binding.as_ref().expect("binding");
            assert_eq!(binding.state, expected, "{label} must not read completed");
            assert_ne!(binding.state, NativeRunState::Completed, "{label}");
        }

        // Timeout with empty details and the run id only in the error text.
        let timeout_run = test_run_id(70);
        projector
            .project(
                &data,
                "session-owner-fixture",
                &start_record("call_timeout", json!({"agent":"scout","task":"x","async":false,"timeoutMs":800})),
                &context,
                1_000,
            )
            .expect("start");
        let timeout_end = projector
            .project(
                &data,
                "session-owner-fixture",
                &json!({
                    "type": "tool_execution_end", "toolCallId": "call_timeout", "toolName": "subagent", "isError": true,
                    "result": { "content": [{ "type": "text", "text": format!("Subagent timed out after 800ms (run {timeout_run})") }], "details": {} }
                }),
                &context,
                3_000,
            )
            .expect("timeout end");
        assert_eq!(timeout_end[0].kind, "binding_created");
        let timeout_binding = timeout_end[0].binding.as_ref().expect("timeout binding");
        assert_eq!(timeout_binding.state, NativeRunState::TimedOut);
        assert_ne!(timeout_binding.state, NativeRunState::Completed);
        let timeout_evidence = timeout_end[0].evidence.as_ref().expect("timeout evidence");
        assert!(!timeout_evidence.children.is_empty());
        assert_ne!(timeout_evidence.status, "completed");

        // Late completed receipt after a cancelled binding is visible, never
        // overwrites the terminal state.
        let late_run = test_run_id(71);
        projector
            .project(
                &data,
                "session-owner-fixture",
                &start_record("call_late", json!({"agent":"scout","task":"x","async":false})),
                &context,
                1_000,
            )
            .expect("start");
        let cancelled = projector
            .project(
                &data,
                "session-owner-fixture",
                &end_record(
                    "call_late",
                    json!({"mode":"single","runId":late_run,"results":[{"agent":"scout","status":"cancelled","exitCode":0,"model":"fixture/deterministic-1:low","thinking":"low"}]}),
                    false,
                ),
                &context,
                2_000,
            )
            .expect("cancel");
        assert_eq!(cancelled[0].binding.as_ref().expect("binding").state, NativeRunState::Cancelled);
        let late_complete = projector
            .project(
                &data,
                "session-owner-fixture",
                &end_record(
                    "call_late",
                    json!({"mode":"single","runId":late_run,"results":[{"agent":"scout","exitCode":0,"success":true,"model":"fixture/deterministic-1:low","thinking":"low"}]}),
                    false,
                ),
                &context,
                3_000,
            )
            .expect("late complete");
        assert!(late_complete[0].late, "late completion must be marked late");
        assert_eq!(
            late_complete[0].binding.as_ref().expect("binding").state,
            NativeRunState::Cancelled,
            "a late completed receipt must not overwrite a cancelled binding"
        );
        let late_evidence = late_complete[0].evidence.as_ref().expect("evidence");
        assert!(!late_evidence.late_observations.is_empty());
        assert!(!late_evidence.conflicts.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn projector_async_receipt_notify_duplicate_and_restart_preserve_evidence() {
        let (root, data) = native_data("project-async");
        let context = projection_context(&root, &data);
        let mut projector = NativeEventProjector::new();
        let run_id = test_run_id(80);
        let async_dir = async_dir_for(&data, &run_id);
        std::fs::create_dir_all(&async_dir).expect("async dir");
        let start = projector
            .project(
                &data,
                "session-owner-fixture",
                &start_record(
                    "call_async_1",
                    json!({"agent":"scout","task":"SECRET_ASYNC_TASK","async":true,"model":"fixture/deterministic-1:low","timeoutMs":15000,"label":"async-fixture"}),
                ),
                &context,
                1_790_000_000_000,
            )
            .expect("start");
        assert_eq!(start[0].kind, "request_recorded");
        let receipt = projector
            .project(
                &data,
                "session-owner-fixture",
                &end_record(
                    "call_async_1",
                    json!({
                        "mode":"single", "runId":run_id, "asyncId":run_id,
                        "asyncDir": async_dir.to_string_lossy(),
                        "toolCallId":"call_async_1", "results":[], "timeoutMs":15000,
                        "deadlineAt": 1_790_000_015_000u64
                    }),
                    false,
                ),
                &context,
                1_790_000_000_100,
            )
            .expect("receipt");
        assert_eq!(receipt[0].kind, "binding_created");
        let binding = receipt[0].binding.as_ref().expect("async binding");
        assert_eq!(binding.mode, NativeRunMode::Async);
        assert_eq!(binding.operation, NativeRunOperation::Single);
        assert_eq!(binding.state, NativeRunState::Running);
        assert_eq!(binding.requested.model.as_deref(), Some("fixture/deterministic-1"));
        assert_eq!(binding.requested.thinking.as_deref(), Some("low"));
        assert_eq!(binding.deadline_source, "requested");
        assert_eq!(binding.host_deadline_at_ms, 1_790_000_015_000);
        assert_eq!(binding.async_dir.as_deref(), Some(async_dir.to_string_lossy().as_ref()));
        let evidence = receipt[0].evidence.as_ref().expect("receipt evidence");
        assert_eq!(evidence.mode, crate::subagents::NormalizedMode::Async);
        assert_eq!(evidence.requested_model.value.as_deref(), Some("fixture/deterministic-1"));
        assert_eq!(evidence.requested_model.source, crate::subagents::SOURCE_EXPLICIT_TOOL_ARG);
        assert_eq!(evidence.requested_thinking.value.as_deref(), Some("low"));
        assert_eq!(evidence.requested_thinking.source, crate::subagents::SOURCE_MODEL_SUFFIX);
        assert_eq!(evidence.status, crate::subagents::EVIDENCE_STATUS_REQUESTED_ONLY);
        assert!(evidence.identity.async_dir.as_deref().is_some_and(|dir| dir.ends_with(&run_id)));
        assert_eq!(evidence.identity.identity_kind.as_deref(), Some("async_receipt"));

        // Real status snapshot + events child metadata lines arrive after receipt.
        write_artifact(
            &data,
            &run_id,
            "status.json",
            &json!({
                "runId": run_id,
                "state": "complete",
                "lifecycleArtifactVersion": 3,
                "mode": "single",
                "pid": 42001,
                "turnCount": 1,
                "startedAt": 1_790_000_000_000u64,
                "endedAt": 1_790_000_003_106u64,
                "steps": [{
                    "agent": "scout", "exitCode": 0, "status": "completed",
                    "model": "fixture/deterministic-1", "thinking": "low",
                    "launchModel": "fixture/deterministic-1:low", "launchThinking": "low",
                    "resolvedModel": {"provider": "fixture", "model": "deterministic-1"}
                }],
                "processTerminal": {"version": 1, "runId": run_id, "state": "observed"}
            }),
        );
        let events_path = async_dir.join("events.jsonl");
        let events_text = format!(
            "{}\n{}\n",
            json!({"type":"message_end","observedAt":1,"subagentSource":"child","subagentRunId":run_id,"subagentAgent":"scout","subagentStepIndex":0,"message":{"role":"assistant","provider":"fixture","model":"deterministic-1","thinkingLevel":"low","content":[{"type":"text","text":"SECRET_CHILD_PROSE"}]}}),
            json!({"type":"message_end","observedAt":2,"subagentSource":"child","subagentRunId":"other-run","subagentAgent":"scout","subagentStepIndex":0,"message":{"role":"assistant","provider":"wrong","model":"wrong","thinkingLevel":"low"}})
        );
        std::fs::write(&events_path, events_text).expect("events");
        let (observed_binding, observation) =
            observe_and_update(&data, &run_id, 1_790_000_003_200).expect("observe");
        assert_eq!(observed_binding.state, NativeRunState::Completed);
        assert_eq!(observation.authority_source, "status-snapshot");
        let evidence = crate::subagents::load_model_evidence(&data, &run_id)
            .expect("load")
            .expect("evidence");
        assert_eq!(evidence.status, crate::subagents::EVIDENCE_STATUS_REPORTED);
        assert!(evidence.offsets.events_bytes.is_some_and(|offset| offset > 0));
        let child = &evidence.children[0];
        assert_eq!(child.requested_vs_reported, "match");
        assert_eq!(child.thinking_vs_requested, "match");
        assert_eq!(child.effective_model.as_ref().map(|m| m.full_id()), Some("fixture/deterministic-1".to_string()));
        assert_eq!(child.effective_model.as_ref().map(|m| m.source.as_str()), Some(crate::subagents::SOURCE_UPSTREAM_STATUS));
        assert_eq!(child.resolved_model.as_ref().map(|m| m.full_id()), Some("fixture/deterministic-1".to_string()));
        assert_eq!(child.observed_assistant.len(), 1);
        assert_eq!(child.observed_assistant[0].provider, "fixture");
        assert_eq!(child.observed_assistant[0].model, "deterministic-1");
        assert!(child.observed_assistant[0].first_observed);
        assert_eq!(child.observed_assistant[0].source, crate::subagents::SOURCE_CHILD_ASSISTANT);
        assert!(child.conflicts.is_empty(), "{:?}", child.conflicts);
        let raw = std::fs::read_to_string(
            crate::subagents::evidence_root(&data).expect("root").join(format!("{run_id}.json")),
        )
        .expect("raw evidence");
        assert!(!raw.contains("SECRET_ASYNC_TASK"));
        assert!(!raw.contains("SECRET_CHILD_PROSE"));

        // Native notify claims the one delivery; duplicate message_start/message_end
        // and a re-scan are idempotent.
        let notify_message = json!({
            "role": "custom", "customType": "subagent-notify", "content": "notice",
            "details": {"runs": [{"agent":"scout","status":"completed","runId":run_id,"asyncDir":async_dir.to_string_lossy(),"durationMs":3106}]}
        });
        let notify_end = json!({"type":"message_end","message":notify_message});
        let notify_start = json!({"type":"message_start","message":notify_message});
        let notified = projector
            .project(&data, "session-owner-fixture", &notify_end, &context, 1_790_000_003_300)
            .expect("notify");
        assert_eq!(notified.len(), 1);
        assert_eq!(notified[0].kind, "notify");
        assert!(notified[0].reason.as_deref().unwrap_or("").contains("completed"));
        let ledger = read_delivery(&data, &run_id).expect("ledger").expect("claimed");
        assert_eq!(ledger.channel, DeliveryChannel::ParentNativeNotify);
        let ledger_dir = lifecycle_root(&data).expect("root").join("deliveries");
        assert_eq!(std::fs::read_dir(&ledger_dir).expect("deliveries").count(), 1);
        let duplicate_end = projector
            .project(&data, "session-owner-fixture", &notify_end, &context, 1_790_000_003_400)
            .expect("duplicate notify");
        assert_eq!(duplicate_end[0].kind, "notify");
        let duplicate_start = projector
            .project(&data, "session-owner-fixture", &notify_start, &context, 1_790_000_003_500)
            .expect("duplicate start notify");
        assert_eq!(duplicate_start[0].kind, "notify");
        assert_eq!(std::fs::read_dir(&ledger_dir).expect("deliveries").count(), 1);
        let evidence_after = crate::subagents::load_model_evidence(&data, &run_id)
            .expect("load")
            .expect("evidence");
        assert_eq!(evidence_after.children[0].observed_assistant.len(), 1);
        assert!(evidence_after.conflicts.is_empty(), "{:?}", evidence_after.conflicts);

        // Restart reconciliation never marks a completed run running and the
        // complete layered evidence (including offsets) is readable after a
        // fresh projector instance.
        let restarted = reconcile_after_restart(&data, 1_790_000_004_000).expect("reconcile");
        assert!(restarted.interrupted.is_empty(), "{:?}", restarted);
        let reloaded = crate::subagents::load_model_evidence(&data, &run_id)
            .expect("reload")
            .expect("evidence");
        assert_eq!(reloaded, evidence_after);
        let _fresh_projector = NativeEventProjector::new();
        assert_eq!(load_binding(&data, &run_id).expect("binding").state, NativeRunState::Completed);

        // A second run marked interrupted gets only a late hint and no claim.
        let second_run = test_run_id(81);
        let second_dir = async_dir_for(&data, &second_run);
        std::fs::create_dir_all(&second_dir).expect("second async dir");
        projector
            .project(
                &data,
                "session-owner-fixture",
                &start_record("call_async_2", json!({"agent":"scout","task":"x","async":true,"timeoutMs":15000})),
                &context,
                1_790_000_000_000,
            )
            .expect("start2");
        projector
            .project(
                &data,
                "session-owner-fixture",
                &end_record(
                    "call_async_2",
                    json!({"mode":"single","runId":second_run,"asyncId":second_run,"asyncDir":second_dir.to_string_lossy(),"toolCallId":"call_async_2","results":[],"timeoutMs":15000}),
                    false,
                ),
                &context,
                1_790_000_000_100,
            )
            .expect("receipt2");
        update_binding(&data, &second_run, 1_790_000_001_000, |binding| {
            binding.state = NativeRunState::Interrupted;
            binding.requires_user_action = true;
        })
        .expect("interrupt");
        let late_notify = projector
            .project(
                &data,
                "session-owner-fixture",
                &json!({
                    "type":"message_end",
                    "message":{"role":"custom","customType":"subagent-notify","details":{"runs":[{"agent":"scout","status":"completed","runId":second_run,"asyncDir":second_dir.to_string_lossy()}]}}
                }),
                &context,
                1_790_000_002_000,
            )
            .expect("late notify");
        assert_eq!(late_notify[0].kind, "late_notify");
        assert!(late_notify[0].late);
        assert!(read_delivery(&data, &second_run).expect("ledger").is_none(), "late notify must not claim delivery");
        assert_eq!(
            load_binding(&data, &second_run).expect("binding2").state,
            NativeRunState::Interrupted
        );
        let second_evidence = late_notify[0].evidence.as_ref().expect("evidence2");
        assert!(!second_evidence.late_observations.is_empty());
        assert!(second_evidence.conflicts.iter().any(|item| item.contains("late subagent-notify")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn projector_workflow_sync_receipt_and_async_composite_policy_are_distinct() {
        let (root, data) = native_data("project-workflow");
        let mut capabilities = crate::native_capabilities::AdvancedCapabilitiesConfig::default();
        capabilities.bounded_fanout = true;
        crate::native_capabilities::write_advanced_capabilities(&data, &capabilities)
            .expect("enable bounded fanout");
        let context = projection_context(&root, &data);
        let mut projector = NativeEventProjector::new();
        projector
            .project(
                &data,
                "session-owner-fixture",
                &start_record(
                    "call_fixture_1",
                    json!({"async":false,"model":"fixture/deterministic-1:low","tasks":[{"agent":"scout","task":"a"},{"agent":"reviewer","task":"b"}]}),
                ),
                &context,
                1_000,
            )
            .expect("start workflow");
        let workflow = projector
            .project(
                &data,
                "session-owner-fixture",
                &end_record(
                    "call_fixture_1",
                    json!({
                        "mode":"workflow", "runId":"call_fixture_1", "toolCallId":"call_fixture_1", "timeoutMs":20000,
                        "results":[
                            {"agent":"scout","exitCode":0,"status":"completed","model":"fixture/deterministic-1:low","thinking":"low"},
                            {"agent":"reviewer","exitCode":0,"status":"completed","model":"fixture/family/model-b:high","thinking":"high"}
                        ]
                    }),
                    false,
                ),
                &context,
                2_000,
            )
            .expect("workflow end");
        assert_eq!(workflow[0].kind, "binding_created");
        let binding = workflow[0].binding.as_ref().expect("binding");
        assert_eq!(binding.run_id, "call_fixture_1");
        assert_eq!(binding.mode, NativeRunMode::Sync);
        assert_eq!(binding.operation, NativeRunOperation::Parallel);
        assert_eq!(binding.state, NativeRunState::Completed);
        let evidence = workflow[0].evidence.as_ref().expect("evidence");
        assert_eq!(evidence.identity.identity_kind.as_deref(), Some("workflow_receipt"));
        assert!(evidence.identity.workflow_receipt_run_id_equals_tool_call_id);
        assert_eq!(evidence.identity.workflow_run_id.as_deref(), Some("call_fixture_1"));
        assert_eq!(evidence.children.len(), 2);
        assert_eq!(evidence.children[0].agent.as_deref(), Some("scout"));
        assert_eq!(evidence.children[1].agent.as_deref(), Some("reviewer"));
        assert_eq!(evidence.children[1].effective_model.as_ref().map(|m| m.full_id()), Some("fixture/family/model-b".to_string()));
        assert!(evidence.conflicts.is_empty(), "{:?}", evidence.conflicts);

        // Async composite is refused by the PI-SUBAGENT-04 binding policy; the
        // evidence still records the rejected attempt without a binding.
        let composite_run = test_run_id(90);
        let composite_dir = async_dir_for(&data, &composite_run);
        std::fs::create_dir_all(&composite_dir).expect("composite dir");
        projector
            .project(
                &data,
                "session-owner-fixture",
                &start_record(
                    "call_composite",
                    json!({"async":true,"timeoutMs":30000,"tasks":[{"agent":"scout","task":"a"},{"agent":"reviewer","task":"b"}]}),
                ),
                &context,
                1_000,
            )
            .expect("start composite");
        let rejected = projector
            .project(
                &data,
                "session-owner-fixture",
                &end_record(
                    "call_composite",
                    json!({
                        "mode":"workflow", "runId":composite_run, "asyncId":composite_run,
                        "asyncDir": composite_dir.to_string_lossy(), "toolCallId":"call_composite",
                        "results":[], "timeoutMs":30000, "deadlineAt": 1_790_000_030_000u64
                    }),
                    false,
                ),
                &context,
                2_000,
            )
            .expect("composite end");
        assert_eq!(rejected[0].kind, "binding_rejected");
        assert!(rejected[0].reason.as_deref().unwrap_or("").contains("async composite/workflow"), "{:?}", rejected[0].reason);
        assert!(rejected[0].binding.is_none());
        assert!(load_binding(&data, &composite_run).is_err());
        let rejected_evidence = rejected[0].evidence.as_ref().expect("rejected evidence");
        assert!(rejected_evidence.conflicts.iter().any(|item| item.contains("binding rejected")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn projector_accepts_legacy_1_8_foreground_shape_unchanged() {
        let (root, data) = native_data("project-legacy");
        let context = projection_context(&root, &data);
        let mut projector = NativeEventProjector::new();
        let start = projector
            .project(
                &data,
                "session-owner-fixture",
                &start_record("call_legacy_1", json!({"agent":"scout","task":"legacy task"})),
                &context,
                1_000,
            )
            .expect("legacy start");
        assert_eq!(start[0].kind, "request_recorded");
        let end = projector
            .project(
                &data,
                "session-owner-fixture",
                &json!({
                    "type":"tool_execution_end", "toolCallId":"call_legacy_1", "toolName":"subagent", "isError":false,
                    "result": {"content":[{"type":"text","text":"done"}],"details": {"results": [{"agent":"scout","exitCode":0,"messages":[{"role":"assistant","content":[{"type":"text","text":"legacy ok"}]}],"usage":{"turns":1}}]}}
                }),
                &context,
                2_000,
            )
            .expect("legacy end");
        assert_eq!(end[0].kind, "binding_created");
        let binding = end[0].binding.as_ref().expect("legacy binding");
        assert_eq!(binding.run_id, "call_legacy_1");
        assert_eq!(binding.mode, NativeRunMode::Sync);
        assert_eq!(binding.state, NativeRunState::Completed);
        let evidence = end[0].evidence.as_ref().expect("legacy evidence");
        assert_eq!(evidence.mode, crate::subagents::NormalizedMode::Sync);
        assert!(evidence.conflicts.is_empty(), "{:?}", evidence.conflicts);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn trusted_approval(
        id: &str,
        session: &str,
        action: ApprovalAction,
        target: &str,
        issued_at_ms: u64,
        expires_at_ms: u64,
    ) -> ApprovalRequest {
        ApprovalRequest {
            id: id.to_string(),
            session_id: session.to_string(),
            action,
            target: target.to_string(),
            issued_at_ms,
            expires_at_ms,
            source: ApprovalSource::UserUi,
        }
    }

    fn control_request(
        action: ControlAction,
        approval: ApprovalRequest,
        run_id: &str,
        new_run_id: Option<&str>,
        agents: Option<Vec<&str>>,
    ) -> NativeControlRequest {
        NativeControlRequest {
            approval,
            action,
            run_id: run_id.to_string(),
            new_run_id: new_run_id.map(str::to_string),
            requested_agents: agents.map(|list| list.into_iter().map(str::to_string).collect()),
            requested_timeout_ms: None,
            mode: None,
            message: None,
            target_index: None,
            child_id: None,
        }
    }

    fn test_default_capabilities() -> &'static crate::native_capabilities::AdvancedCapabilitiesConfig {
        static CAPS: OnceLock<crate::native_capabilities::AdvancedCapabilitiesConfig> = OnceLock::new();
        CAPS.get_or_init(crate::native_capabilities::AdvancedCapabilitiesConfig::default)
    }

    fn seed_evidence(data: &Path, run_id: &str, owner: &str) {
        use crate::subagents::{
            AssistantModelObservation, ChildModelEvidence, ModelValue, ReportedModel, RunIdentity,
            SOURCE_CHILD_SESSION, SOURCE_MODEL_SUFFIX, SOURCE_EXPLICIT_TOOL_ARG,
            SOURCE_UPSTREAM_RESOLVED, SOURCE_UPSTREAM_RESULT,
        };
        let request = crate::subagents::NormalizedRequest {
            mode: crate::subagents::NormalizedMode::Async,
            operation: crate::subagents::NormalizedOperation::Single,
            requested_model: ModelValue::known(
                "fixture/family/model-b",
                SOURCE_EXPLICIT_TOOL_ARG,
                Some("fixture/family/model-b".into()),
            ),
            requested_thinking: ModelValue::known("high", SOURCE_MODEL_SUFFIX, Some(":high".into())),
            ..crate::subagents::NormalizedRequest::default()
        };
        let identity = RunIdentity {
            run_id: Some(run_id.to_string()),
            tool_call_id: Some("call_1".to_string()),
            ..RunIdentity::default()
        };
        let mut document = crate::subagents::open_or_create_evidence(
            data,
            run_id,
            owner,
            &identity,
            &request,
            1_000,
            false,
        )
        .expect("evidence");
        document.children.clear();
        document.children.push(ChildModelEvidence {
            index: 0,
            agent: Some("scout".to_string()),
            session_digest: Some("digest".to_string()),
            session_name: Some("run-0".to_string()),
            requested_model: request.requested_model.clone(),
            requested_thinking: request.requested_thinking.clone(),
            effective_model: Some(ReportedModel {
                provider: "fixture".into(),
                model: "family/model-b".into(),
                source: SOURCE_UPSTREAM_RESULT.into(),
                observed_at_ms: Some(1_100),
            }),
            effective_history: Vec::new(),
            effective_thinking: Some(ModelValue::known("high", SOURCE_UPSTREAM_RESULT, Some("high".into()))),
            effective_thinking_history: Vec::new(),
            launch_model: Some("fixture/family/model-b".into()),
            launch_thinking: Some("high".into()),
            resolved_model: Some(ReportedModel {
                provider: "fixture".into(),
                model: "family/model-b".into(),
                source: SOURCE_UPSTREAM_RESOLVED.into(),
                observed_at_ms: Some(1_150),
            }),
            resolved_history: Vec::new(),
            observed_assistant: vec![AssistantModelObservation {
                provider: "fixture".into(),
                model: "family/model-b".into(),
                thinking: Some("high".into()),
                assistant_turn: 1,
                source: SOURCE_CHILD_SESSION.into(),
                observed_at_ms: Some(1_200),
                first_observed: true,
            }],
            conflicts: Vec::new(),
            late: false,
            requested_vs_reported: "match".into(),
            thinking_vs_requested: "match".into(),
            status: "reported".into(),
            progress: None,
        });
        document.refresh_status();
        crate::subagents::save_model_evidence(data, &document).expect("save evidence");
    }

    #[test]
    fn status_views_are_owner_scoped_sanitized_and_legacy_safe() {
        let (root, data) = native_data("status-view");
        let run_id = test_run_id(40);
        create_binding(&data, &draft(&data, &run_id, NativeRunMode::Async)).expect("binding");
        seed_evidence(&data, &run_id, "session-owner-1");
        let foreign = test_run_id(41);
        create_binding(
            &data,
            &NativeRunDraft {
                owner_session: "session-owner-2".to_string(),
                ..draft(&data, &foreign, NativeRunMode::Async)
            },
        )
        .expect("foreign binding");
        seed_evidence(&data, &foreign, "session-owner-2");

        let owned = session_run_statuses(&data, "session-owner-1").expect("statuses");
        assert_eq!(owned.len(), 1, "{owned:?}");
        let view = &owned[0];
        assert_eq!(view.run_id, run_id);
        assert_eq!(view.tool_call_id.as_deref(), Some("call_1"));
        assert_eq!(view.mode, NativeRunMode::Async);
        assert_eq!(view.operation, NativeRunOperation::Single);
        assert_eq!(view.state, NativeRunState::Pending);
        assert_eq!(view.status_source, "host_binding");
        assert_eq!(view.supported_controls, vec!["interrupt".to_string(), "stop".to_string()]);
        assert!(!view.steer_supported);
        let evidence = view.model_evidence.as_ref().expect("sanitized evidence");
        assert_eq!(evidence.requested_model.source, crate::subagents::SOURCE_EXPLICIT_TOOL_ARG);
        assert_eq!(evidence.effective_model.as_ref().map(|m| m.full_id()), Some("fixture/family/model-b".to_string()));
        assert_eq!(evidence.resolved_model.as_ref().map(|m| m.full_id()), Some("fixture/family/model-b".to_string()));
        assert_eq!(evidence.observed_assistant.len(), 1);
        assert_eq!(evidence.children.len(), 1);
        let raw = serde_json::to_string(view).expect("serialize view");
        assert!(!raw.contains("sessionFile"), "{raw}");
        assert!(!raw.contains("sessionDigest"), "{raw}");
        assert!(!raw.contains("taskDigest"), "{raw}");
        assert!(!raw.contains("FIXTURE"), "{raw}");

        // Another session sees only its own run; requesting the other run is an
        // explicit cross-session refusal, not an empty view or a leak.
        let other = session_run_statuses(&data, "session-owner-2").expect("other statuses");
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].run_id, foreign);
        let error = session_run_status(&data, "session-owner-2", &run_id).expect_err("cross-session");
        assert!(error.contains("cross-session") || error.contains("another session"), "{error}");
        assert!(session_run_status(&data, "session-owner-1", "missing-run").is_err());

        // Missing session id is refused outright.
        assert!(session_run_statuses(&data, "").is_err());

        // Legacy mode: listing is empty (untouched legacy UI), explicit status
        // and control fail closed with an explicit legacy error.
        let legacy_root = scratch("status-legacy");
        let legacy = legacy_root.join("data");
        std::fs::create_dir_all(&legacy).expect("legacy data");
        write_mode(&legacy, SubagentRuntimeMode::Legacy).expect("legacy switch");
        assert!(session_run_statuses(&legacy, "session-owner-1").expect("legacy list").is_empty());
        let error = session_run_status(&legacy, "session-owner-1", &run_id).expect_err("legacy status");
        assert!(error.contains("legacy"), "{error}");
        let mut ledger = ApprovalLedger::default();
        let approval = trusted_approval(
            "ui-legacy-1",
            "session-owner-1",
            ApprovalAction::StopRun,
            &run_id,
            1_000,
            61_000,
        );
        let error = control_session_run(
            &legacy,
            "session-owner-1",
            &control_request(ControlAction::Stop, approval, &run_id, None, None),
            true,
            2_000,
            Duration::from_millis(10),
            &mut ledger,
        )
        .expect_err("legacy control");
        assert!(error.contains("legacy"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&legacy_root);
    }

    #[test]
    fn reattach_observes_a_live_run_without_replaying_or_auto_resuming() {
        let (root, data) = native_data("reattach");
        let run_id = test_run_id(42);
        create_binding(&data, &draft(&data, &run_id, NativeRunMode::Async)).expect("binding");
        seed_evidence(&data, &run_id, "session-owner-1");
        write_artifact(&data, &run_id, "status.json", &status_complete(&run_id));
        let view = reattach_session_run(&data, "session-owner-1", &run_id, 1_790_000_001_000)
            .expect("reattach");
        assert_eq!(view.state, NativeRunState::Completed);
        assert_eq!(view.supported_controls, Vec::<String>::new());
        assert!(view.last_observed_at_ms.is_some());
        let binding = load_binding(&data, &run_id).expect("binding after reattach");
        assert_eq!(binding.state, NativeRunState::Completed);
        assert!(read_delivery(&data, &run_id).expect("ledger").is_none(), "reattach never delivers or wakes");
        assert_eq!(list_bindings(&data).expect("bindings").len(), 1, "reattach never spawns a new child");

        // Cross-session reattach is refused; interrupted runs are returned
        // without observing/replaying.
        let error = reattach_session_run(&data, "session-owner-2", &run_id, 1).expect_err("cross");
        assert!(error.contains("cross-session") || error.contains("another session"), "{error}");
        let interrupted_id = test_run_id(43);
        create_binding(&data, &draft(&data, &interrupted_id, NativeRunMode::Async)).expect("binding");
        update_binding(&data, &interrupted_id, 2, |binding| {
            binding.state = NativeRunState::Interrupted;
            binding.requires_user_action = true;
        })
        .expect("interrupt");
        let view = reattach_session_run(&data, "session-owner-1", &interrupted_id, 3).expect("interrupted view");
        assert_eq!(view.state, NativeRunState::Interrupted);
        assert!(view.requires_user_action);
        assert_eq!(view.supported_controls, vec!["resume".to_string()]);
        assert!(view.last_observed_at_ms.is_none(), "terminal/interrupted reattach must not observe or replay");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn trusted_control_refuses_unconfirmed_non_user_cross_session_expired_and_steer() {
        let (root, data) = native_data("control-refusal");
        let run_id = test_run_id(44);
        create_binding(&data, &draft(&data, &run_id, NativeRunMode::Sync)).expect("binding");
        let now = 1_790_000_001_000u64;
        let grace = Duration::from_millis(10);

        // No explicit trusted-UI confirmation -> refused before consuming.
        let mut ledger = ApprovalLedger::default();
        let approval = trusted_approval("ui-1", "session-owner-1", ApprovalAction::StopRun, &run_id, now, now + 60_000);
        let error = control_session_run(
            &data,
            "session-owner-1",
            &control_request(ControlAction::Stop, approval, &run_id, None, None),
            false,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("unconfirmed");
        assert!(error.contains("confirmation"), "{error}");
        assert_eq!(load_binding(&data, &run_id).expect("binding").state, NativeRunState::Pending);

        // Model / child result / file artifact / autoResume cannot authorize.
        for source in [
            ApprovalSource::Model,
            ApprovalSource::ChildResult,
            ApprovalSource::FileArtifact,
            ApprovalSource::AutoResume,
        ] {
            let mut forged = trusted_approval("ui-forged", "session-owner-1", ApprovalAction::StopRun, &run_id, now, now + 60_000);
            forged.source = source;
            let mut ledger = ApprovalLedger::default();
            let error = control_session_run(
                &data,
                "session-owner-1",
                &control_request(ControlAction::Stop, forged, &run_id, None, None),
                true,
                now,
                grace,
                &mut ledger,
            )
            .expect_err("non-user authorization");
            assert!(error.contains("not user authorization"), "{error}");
        }

        // Cross-session approval and cross-session owner are both refused.
        let mut ledger = ApprovalLedger::default();
        let cross = trusted_approval("ui-cross", "session-owner-2", ApprovalAction::StopRun, &run_id, now, now + 60_000);
        let error = control_session_run(
            &data,
            "session-owner-1",
            &control_request(ControlAction::Stop, cross, &run_id, None, None),
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("cross session");
        assert!(error.contains("cross-session"), "{error}");
        let mut ledger = ApprovalLedger::default();
        let cross_owner = trusted_approval("ui-cross-2", "session-owner-2", ApprovalAction::StopRun, &run_id, now, now + 60_000);
        let error = control_session_run(
            &data,
            "session-owner-2",
            &control_request(ControlAction::Stop, cross_owner, &run_id, None, None),
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("cross owner");
        assert!(error.contains("cross-session") || error.contains("another session"), "{error}");

        // Approval target mismatch and expired approvals are refused.
        let mut ledger = ApprovalLedger::default();
        let wrong_target = trusted_approval("ui-target", "session-owner-1", ApprovalAction::StopRun, "other-run", now, now + 60_000);
        let error = control_session_run(
            &data,
            "session-owner-1",
            &control_request(ControlAction::Stop, wrong_target, &run_id, None, None),
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("target mismatch");
        assert!(error.contains("does not match"), "{error}");
        let mut ledger = ApprovalLedger::default();
        let expired = trusted_approval("ui-expired", "session-owner-1", ApprovalAction::StopRun, &run_id, now - 5_000, now - 1_000);
        let error = control_session_run(
            &data,
            "session-owner-1",
            &control_request(ControlAction::Stop, expired, &run_id, None, None),
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("expired");
        assert!(error.contains("expired"), "{error}");

        // Steer is recognized and refused explicitly; no state change.
        let mut ledger = ApprovalLedger::default();
        let steer = trusted_approval("ui-steer", "session-owner-1", ApprovalAction::SteerRun, &run_id, now, now + 60_000);
        let error = control_session_run(
            &data,
            "session-owner-1",
            &control_request(ControlAction::Steer, steer, &run_id, None, None),
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("steer default off");
        assert!(error.contains("steer") && error.contains("disabled"), "{error}");
        assert_eq!(load_binding(&data, &run_id).expect("binding").state, NativeRunState::Pending);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn trusted_control_applies_stop_interrupt_and_only_validates_resume_without_auto_start() {
        let (root, data) = native_data("control-actions");
        let now = 1_790_000_001_000u64;
        let grace = Duration::from_millis(10);
        let stop_run = test_run_id(45);
        create_binding(&data, &draft(&data, &stop_run, NativeRunMode::Sync)).expect("sync binding");
        let mut ledger = ApprovalLedger::default();
        let approval = trusted_approval("ui-stop", "session-owner-1", ApprovalAction::StopRun, &stop_run, now, now + 60_000);
        let receipt = control_session_run(
            &data,
            "session-owner-1",
            &control_request(ControlAction::Stop, approval.clone(), &stop_run, None, None),
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect("stop receipt");
        assert_eq!(receipt.action, "stop");
        assert_eq!(receipt.phase, "applied");
        assert_eq!(receipt.state, "cancelled");
        assert!(receipt.started);
        assert!(receipt.termination.is_some());
        assert_eq!(load_binding(&data, &stop_run).expect("binding").state, NativeRunState::Cancelled);
        // Replaying the same approval id is refused.
        let error = control_session_run(
            &data,
            "session-owner-1",
            &control_request(ControlAction::Stop, approval, &stop_run, None, None),
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("replay");
        assert!(error.contains("already consumed") || error.contains("terminal"), "{error}");

        // Interrupt on a live run becomes interrupted + requires action.
        let interrupt_run = test_run_id(46);
        create_binding(&data, &draft(&data, &interrupt_run, NativeRunMode::Sync)).expect("sync binding");
        let mut ledger = ApprovalLedger::default();
        let approval = trusted_approval("ui-int", "session-owner-1", ApprovalAction::StopRun, &interrupt_run, now, now + 60_000);
        let receipt = control_session_run(
            &data,
            "session-owner-1",
            &control_request(ControlAction::Interrupt, approval, &interrupt_run, None, None),
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect("interrupt receipt");
        assert_eq!(receipt.action, "interrupt");
        assert_eq!(receipt.phase, "applied");
        let binding = load_binding(&data, &interrupt_run).expect("binding");
        assert_eq!(binding.state, NativeRunState::Interrupted);
        assert!(binding.requires_user_action);

        // Resume validates a new child plan but never starts one.
        let bindings_before = list_bindings(&data).expect("bindings").len();
        let mut ledger = ApprovalLedger::default();
        let approval = trusted_approval("ui-resume", "session-owner-1", ApprovalAction::ResumeRun, &interrupt_run, now, now + 60_000);
        let receipt = control_session_run(
            &data,
            "session-owner-1",
            &control_request(ControlAction::Resume, approval.clone(), &interrupt_run, None, Some(vec!["scout"])),
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect("resume plan");
        assert_eq!(receipt.action, "resume");
        assert_eq!(receipt.phase, "planned");
        assert!(!receipt.started);
        assert_eq!(receipt.state, "interrupted");
        let plan = receipt.resume_plan.as_ref().expect("plan");
        assert_eq!(plan.previous_run_id, interrupt_run);
        let new_run = receipt.new_run_id.clone().expect("new run id");
        assert_ne!(new_run, interrupt_run);
        assert_eq!(plan.new_run_id, new_run);
        assert!(plan.host_deadline_at_ms > now && plan.host_deadline_at_ms <= now + HOST_DEADLINE_MAX_MS);
        assert!(!bindings_dir_name(&data).join(format!("{new_run}.json")).exists(), "resume must not create a child binding");
        assert_eq!(list_bindings(&data).expect("bindings").len(), bindings_before);
        assert_eq!(load_binding(&data, &interrupt_run).expect("binding").state, NativeRunState::Interrupted);
        // Resume cannot reuse the old run id.
        let mut ledger = ApprovalLedger::default();
        let reuse = trusted_approval("ui-resume-reuse", "session-owner-1", ApprovalAction::ResumeRun, &interrupt_run, now, now + 60_000);
        let error = control_session_run(
            &data,
            "session-owner-1",
            &control_request(ControlAction::Resume, reuse, &interrupt_run, Some(&interrupt_run), None),
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("reuse");
        assert!(error.contains("reusing the old run id"), "{error}");
        // Resume cannot target a completed run.
        let completed = test_run_id(47);
        create_binding(&data, &draft(&data, &completed, NativeRunMode::Sync)).expect("binding");
        update_binding(&data, &completed, 2, |binding| binding.state = NativeRunState::Completed).expect("complete");
        let mut ledger = ApprovalLedger::default();
        let approval = trusted_approval("ui-resume-done", "session-owner-1", ApprovalAction::ResumeRun, &completed, now, now + 60_000);
        let error = control_session_run(
            &data,
            "session-owner-1",
            &control_request(ControlAction::Resume, approval, &completed, None, None),
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("completed resume");
        assert!(error.contains("cannot be resumed"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    fn bindings_dir_name(data: &Path) -> PathBuf {
        lifecycle_root(data).expect("root").join(BINDINGS_DIR)
    }

    #[test]
    fn automatic_bridge_projects_real_shape_and_attaches_parent_once() {
        let (root, data) = native_data("auto-bridge");
        let run_id = test_run_id(48);
        let async_dir = async_dir_for(&data, &run_id);
        std::fs::create_dir_all(&async_dir).expect("async dir");
        let context = projection_context(&root, &data);
        let bridge = NativeSessionBridge::new(&data, "session-owner-1").expect("bridge");
        let start = bridge
            .project_record(
                &start_record(
                    "call_auto",
                    json!({"agent":"scout","task":"FIXTURE_CHILD_TASK","async":true,"timeoutMs":30000,"model":"fixture/family/model-b:high"}),
                ),
                &context,
                1_000,
            )
            .expect("start projection");
        assert_eq!(start[0].kind, "request_recorded");
        assert_eq!(bridge.owner_session(), "session-owner-1");
        let end = bridge
            .project_record(
                &end_record(
                    "call_auto",
                    json!({
                        "mode":"single", "runId":run_id, "asyncId":run_id,
                        "asyncDir": async_dir.to_string_lossy(), "toolCallId":"call_auto",
                        "results":[], "timeoutMs":30000, "deadlineAt": 1_790_000_030_000u64
                    }),
                    false,
                ),
                &context,
                2_000,
            )
            .expect("end projection");
        assert_eq!(end[0].kind, "binding_created");
        let binding = load_binding(&data, &run_id).expect("binding auto-created");
        assert_eq!(binding.owner_session, "session-owner-1");
        assert_eq!(binding.mode, NativeRunMode::Async);
        assert_eq!(binding.state, NativeRunState::Running);
        assert!(binding.parent.is_none());
        let evidence = crate::subagents::load_model_evidence(&data, &run_id)
            .expect("load")
            .expect("auto evidence");
        assert_eq!(evidence.requested_model.source, crate::subagents::SOURCE_EXPLICIT_TOOL_ARG);
        assert_eq!(evidence.requested_thinking.source, crate::subagents::SOURCE_MODEL_SUFFIX);

        let parent = ProcessIdentity {
            pid: 999_999,
            parent_pid: None,
            start_time: "auto-parent-start".to_string(),
            command_token: "pi".to_string(),
        };
        let attached = attach_parent_identity_if_missing(&data, &[run_id.clone()], &parent, 3_000)
            .expect("attach parent");
        assert_eq!(attached, vec![run_id.clone()]);
        assert_eq!(
            load_binding(&data, &run_id).expect("binding").parent,
            Some(parent.clone())
        );
        let second = ProcessIdentity {
            pid: 123,
            parent_pid: None,
            start_time: "other".to_string(),
            command_token: "pi".to_string(),
        };
        assert!(attach_parent_identity_if_missing(&data, &[run_id.clone()], &second, 4_000)
            .expect("second attach")
            .is_empty(), "existing parent identity is never overwritten");
        assert_eq!(
            load_binding(&data, &run_id).expect("binding").parent,
            Some(parent)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn automatic_tick_observes_and_wakes_exactly_once_for_parent_gone_async_run() {
        let (root, data) = native_data("auto-tick");
        let run_id = test_run_id(49);
        let mut draft = draft(&data, &run_id, NativeRunMode::Async);
        draft.parent = Some(ProcessIdentity {
            pid: 999_999,
            parent_pid: None,
            start_time: "gone-parent-start".to_string(),
            command_token: "gone-pi-parent".to_string(),
        });
        create_binding(&data, &draft).expect("binding");
        seed_evidence(&data, &run_id, "session-owner-1");
        write_artifact(&data, &run_id, "status.json", &status_complete(&run_id));
        let now = 1_790_000_001_000u64;
        let grace = Duration::from_millis(10);

        // Closed session: observe but claim no ledger/wake.
        let closed = tick_session_lifecycle(&data, "session-owner-1", now, false, grace).expect("tick closed");
        assert!(closed.errors.is_empty(), "{:?}", closed.errors);
        assert!(closed.observed_runs.contains(&run_id), "{closed:?}");
        assert!(closed.wakes.is_empty());
        assert!(read_delivery(&data, &run_id).expect("ledger").is_none());
        assert_eq!(load_binding(&data, &run_id).expect("binding").state, NativeRunState::Completed);

        // Open session: one host wake claimed, once.
        let open = tick_session_lifecycle(&data, "session-owner-1", now + 1_000, true, grace).expect("tick open");
        assert!(open.errors.is_empty(), "{:?}", open.errors);
        assert_eq!(open.wakes.len(), 1, "{open:?}");
        assert_eq!(open.wakes[0].run_id, run_id);
        assert_eq!(open.wakes[0].owner_session, "session-owner-1");
        assert_eq!(open.wakes[0].report.id, run_id);
        assert_eq!(open.wakes[0].report.status, WorkerStatus::Completed);
        let ledger = read_delivery(&data, &run_id).expect("ledger").expect("claimed");
        assert_eq!(ledger.channel, DeliveryChannel::HostWake);
        assert_eq!(ledger.owner_session, "session-owner-1");

        let again = tick_session_lifecycle(&data, "session-owner-1", now + 2_000, true, grace).expect("tick again");
        assert!(again.wakes.is_empty(), "second tick must not wake again: {again:?}");
        assert_eq!(read_delivery(&data, &run_id).expect("ledger").expect("claimed").claimed_at_ms, ledger.claimed_at_ms);

        // A second session can never read or wake the first session's run.
        let foreign = tick_session_lifecycle(&data, "session-owner-2", now + 3_000, true, grace).expect("foreign tick");
        assert!(foreign.wakes.is_empty());
        assert!(foreign.observed_runs.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn automatic_tick_wakes_async_run_without_a_recorded_parent_identity() {
        // Regression: a completed async binding with `parent: null` (the early
        // parent capture in the Pi adapter failed) must not be treated as if a
        // live parent owned delivery; the host has to claim the wake instead
        // of deferring forever.
        let (root, data) = native_data("auto-tick-parent-none");
        let run_id = test_run_id(58);
        let mut draft = draft(&data, &run_id, NativeRunMode::Async);
        draft.parent = None;
        create_binding(&data, &draft).expect("binding");
        seed_evidence(&data, &run_id, "session-owner-1");
        write_artifact(&data, &run_id, "status.json", &status_complete(&run_id));
        let now = 1_790_000_001_000u64;
        let grace = Duration::from_millis(10);

        let open = tick_session_lifecycle(&data, "session-owner-1", now, true, grace)
            .expect("tick parent none");
        assert!(open.errors.is_empty(), "{:?}", open.errors);
        assert_eq!(open.wakes.len(), 1, "{open:?}");
        assert_eq!(open.wakes[0].run_id, run_id);
        assert_eq!(open.wakes[0].owner_session, "session-owner-1");
        let ledger = read_delivery(&data, &run_id).expect("ledger").expect("claimed");
        assert_eq!(ledger.channel, DeliveryChannel::HostWake);

        let again = tick_session_lifecycle(&data, "session-owner-1", now + 1_000, true, grace)
            .expect("tick again");
        assert!(again.wakes.is_empty(), "second tick must not wake again: {again:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn automatic_tick_defers_while_the_recorded_parent_identity_is_alive() {
        let (root, data) = native_data("auto-tick-live-parent");
        let run_id = test_run_id(59);
        let rows = list_processes().expect("process table");
        let parent = capture_parent_identity(std::process::id(), &rows)
            .expect("parent identity of the live test process");
        assert!(process_is_alive(&parent, &rows));
        let mut draft = draft(&data, &run_id, NativeRunMode::Async);
        draft.parent = Some(parent);
        create_binding(&data, &draft).expect("binding");
        seed_evidence(&data, &run_id, "session-owner-1");
        write_artifact(&data, &run_id, "status.json", &status_complete(&run_id));
        let now = 1_790_000_001_000u64;
        let grace = Duration::from_millis(10);

        let tick = tick_session_lifecycle(&data, "session-owner-1", now, true, grace)
            .expect("tick live parent");
        assert!(tick.errors.is_empty(), "{:?}", tick.errors);
        assert!(tick.wakes.is_empty(), "a live parent keeps delivery: {tick:?}");
        assert!(read_delivery(&data, &run_id).expect("ledger").is_none());
        assert_eq!(load_binding(&data, &run_id).expect("binding").state, NativeRunState::Completed);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn windows_live_child_parent_identity_is_captured_while_the_child_runs() {
        use std::process::{Command, Stdio};
        let mut child = Command::new("cmd")
            .args(["/C", "ping -n 60 127.0.0.1 >nul"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn cmd child");
        let mut captured = None;
        for _ in 0..40 {
            let rows = list_processes().expect("windows process table");
            if let Ok(identity) = capture_parent_identity(child.id(), &rows) {
                assert!(process_is_alive(&identity, &rows));
                captured = Some(identity);
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let identity = captured.expect("live child parent identity");
        assert_eq!(identity.pid, child.id());
        assert!(!identity.start_time.is_empty());
        assert!(!identity.command_token.is_empty());
        let _ = child.kill();
        let _ = child.wait();
        let mut gone = false;
        for _ in 0..60 {
            let rows = list_processes().expect("windows process table");
            if !process_is_alive(&identity, &rows) {
                gone = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(gone, "killed child must not match the captured identity");
    }

    fn write_status_value(data: &Path, run_id: &str, value: &Value) {
        let dir = async_dir_for(data, run_id);
        ensure_private_dir(&dir).expect("async dir");
        let path = dir.join("status.json");
        let tmp = path.with_extension("json.tmp");
        let bytes = serde_json::to_vec(value).expect("json");
        write_private_file(&tmp, &bytes).expect("tmp");
        std::fs::rename(&tmp, &path).expect("rename status");
    }

    fn live_async_status(run_id: &str, state: &str, steps: Value) -> Value {
        json!({
            "runId": run_id,
            "sessionId": "fixture-parent-session-1",
            "state": state,
            "mode": "single",
            "steps": steps,
        })
    }

    fn capability_config(
        configure: impl FnOnce(&mut crate::native_capabilities::AdvancedCapabilitiesConfig),
    ) -> crate::native_capabilities::AdvancedCapabilitiesConfig {
        let mut config = crate::native_capabilities::AdvancedCapabilitiesConfig::default();
        configure(&mut config);
        config
    }

    fn approved(
        id: &str,
        action: ApprovalAction,
        target: &str,
        now: u64,
    ) -> ApprovalRequest {
        trusted_approval(id, "session-owner-1", action, target, now - 1_000, now + 60_000)
    }

    #[test]
    fn pi_07_control_switches_default_off_and_explicit_controls_fail_closed() {
        let (root, data) = native_data("pi07-off");
        let now = 1_790_000_010_000u64;
        let run_id = test_run_id(80);
        create_binding(&data, &draft(&data, &run_id, NativeRunMode::Async)).expect("binding");
        write_status_value(
            &data,
            &run_id,
            &live_async_status(
                &run_id,
                "running",
                json!([{"agent": "scout", "status": "running", "childId": "child-0"}]),
            ),
        );
        // Default caps file is absent: steer and targetedStop are disabled.
        let statuses = session_run_statuses(&data, "session-owner-1").expect("statuses");
        let view = statuses.iter().find(|run| run.run_id == run_id).expect("run view");
        assert!(!view.steer_supported);
        assert!(view.steer_modes.is_empty());
        assert!(!view.explicit_resume_supported);
        let mut ledger = ApprovalLedger::default();
        let steer = NativeControlRequest {
            approval: approved("ui-off-steer", ApprovalAction::SteerRun, &run_id, now),
            action: ControlAction::Steer,
            run_id: run_id.clone(),
            message: Some("FIXTURE_STEER_SECRET_OFF".into()),
            mode: Some("follow_up".into()),
            ..NativeControlRequest::default()
        };
        let error = control_session_run(&data, "session-owner-1", &steer, true, now, Duration::from_millis(100), &mut ledger)
            .expect_err("steer default off");
        assert!(error.contains("steer") && error.contains("disabled"), "{error}");
        assert!(async_dir_for(&data, &run_id).join("control").exists() == false, "no inbox created when off");

        let mut ledger = ApprovalLedger::default();
        let targeted = NativeControlRequest {
            approval: approved("ui-off-target", ApprovalAction::StopRun, &run_id, now),
            action: ControlAction::Stop,
            run_id: run_id.clone(),
            target_index: Some(0),
            ..NativeControlRequest::default()
        };
        let error = control_session_run(&data, "session-owner-1", &targeted, true, now, Duration::from_millis(100), &mut ledger)
            .expect_err("targeted stop default off");
        assert!(error.contains("targetedStop") && error.contains("disabled"), "{error}");
        assert_eq!(load_binding(&data, &run_id).expect("binding").state, NativeRunState::Pending);
        // Whole-run baseline stop still works with the verified termination path.
        let mut ledger = ApprovalLedger::default();
        let stop = NativeControlRequest {
            approval: approved("ui-off-stop", ApprovalAction::StopRun, &run_id, now),
            action: ControlAction::Stop,
            run_id: run_id.clone(),
            ..NativeControlRequest::default()
        };
        let receipt = control_session_run(&data, "session-owner-1", &stop, true, now, Duration::from_millis(100), &mut ledger)
            .expect("baseline stop");
        assert_eq!(receipt.upstream_control.as_deref(), Some("verified-termination"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pi_07_steer_enabled_writes_bounded_request_receipt_distinguishes_delivery_and_is_not_compliance() {
        let (root, data) = native_data("pi07-steer");
        let now = 1_790_000_010_000u64;
        let caps = capability_config(|config| {
            config.steer = true;
            config.limits.steer_receipt_timeout_ms = 0;
        });
        crate::native_capabilities::write_advanced_capabilities(&data, &caps).expect("caps");
        let run_id = test_run_id(81);
        create_binding(&data, &draft(&data, &run_id, NativeRunMode::Async)).expect("binding");
        write_status_value(
            &data,
            &run_id,
            &live_async_status(
                &run_id,
                "running",
                json!([{"agent": "scout", "status": "running", "childId": "child-0"}]),
            ),
        );
        let statuses = session_run_statuses(&data, "session-owner-1").expect("statuses");
        let view = statuses.iter().find(|run| run.run_id == run_id).expect("run view");
        assert!(view.steer_supported, "steer switch must surface in host status");
        assert_eq!(view.steer_modes, vec!["steer".to_string(), "follow_up".to_string(), "auto".to_string()]);
        assert!(!view.explicit_resume_supported, "explicit resume stays default off");
        let approval = approved("ui-steer-1", ApprovalAction::SteerRun, &run_id, now);
        let request = NativeControlRequest {
            approval: approval.clone(),
            action: ControlAction::Steer,
            run_id: run_id.clone(),
            message: Some("FIXTURE_STEER_SECRET focus".into()),
            mode: Some("follow_up".into()),
            ..NativeControlRequest::default()
        };
        let mut ledger = ApprovalLedger::default();
        let receipt = control_session_run(&data, "session-owner-1", &request, true, now, Duration::from_millis(100), &mut ledger)
            .expect("steer applied");
        assert_eq!(receipt.action, "steer");
        assert_eq!(receipt.phase, "applied");
        assert!(!receipt.started);
        assert_eq!(receipt.upstream_control.as_deref(), Some("upstream-steer-inbox"));
        assert_eq!(receipt.delivery_status.as_deref(), Some("pending"));
        let steer = receipt.steer.as_ref().expect("steer receipt");
        assert_eq!(steer.mode, "follow_up");
        assert_eq!(steer.mode_source, "request");
        assert_eq!(steer.delivery_status, "pending");
        assert_eq!(steer.runtime_state, "running");
        assert!(!steer.receipt_is_compliance);
        assert_eq!(steer.request_id, steer_request_id(&run_id, &approval.id));
        assert!(receipt.detail.contains("not model compliance"), "{}", receipt.detail);
        let receipt_json = serde_json::to_string(&receipt).expect("json");
        assert!(!receipt_json.contains("FIXTURE_STEER_SECRET"), "receipt must not persist message text");
        let binding_json = serde_json::to_string(&load_binding(&data, &run_id).expect("binding")).expect("json");
        assert!(!binding_json.contains("FIXTURE_STEER_SECRET"));

        // The upstream-format request file was written into the isolated inbox.
        let steer_dir = async_dir_for(&data, &run_id).join("control").join("steer-requests");
        let entries: Vec<_> = std::fs::read_dir(&steer_dir).expect("steer dir").filter_map(|e| e.ok()).collect();
        assert_eq!(entries.len(), 1, "{entries:?}");
        let written: Value = serde_json::from_str(&std::fs::read_to_string(entries[0].path()).expect("read")).expect("json");
        assert_eq!(written["type"], "steer");
        assert_eq!(written["id"], steer.request_id.as_str());
        assert_eq!(written["mode"], "follow_up");
        assert_eq!(written["source"], "anvil-host-ui");
        assert_eq!(written["message"], "FIXTURE_STEER_SECRET focus");

        // Upstream delivery status is observed from the authoritative status.json.
        let run2 = test_run_id(82);
        create_binding(&data, &draft(&data, &run2, NativeRunMode::Async)).expect("binding2");
        let approval2 = approved("ui-steer-2", ApprovalAction::SteerRun, &run2, now);
        let request_id2 = steer_request_id(&run2, &approval2.id);
        write_status_value(
            &data,
            &run2,
            &json!({
                "runId": run2,
                "sessionId": "fixture-parent-session-1",
                "state": "running",
                "mode": "single",
                "steps": [{"agent": "scout", "status": "running"}],
                "steering": {"recent": [{
                    "id": request_id2,
                    "targets": [{"index": 0, "state": "delivered"}]
                }]},
            }),
        );
        let mut ledger = ApprovalLedger::default();
        let request2 = NativeControlRequest {
            approval: approval2,
            action: ControlAction::Steer,
            run_id: run2.clone(),
            message: Some("continue".into()),
            mode: Some("auto".into()),
            ..NativeControlRequest::default()
        };
        let receipt2 = control_session_run(&data, "session-owner-1", &request2, true, now, Duration::from_millis(100), &mut ledger)
            .expect("steer delivered");
        let steer2 = receipt2.steer.as_ref().expect("steer2");
        assert_eq!(steer2.delivery_status, "delivered");
        assert_eq!(steer2.mode, "auto");
        assert_eq!(steer2.target_states, vec![SteerTargetView { index: 0, state: "delivered".into() }]);
        assert!(!steer2.receipt_is_compliance);

        // Default mode is recorded explicitly with its source, never silently switched.
        let run3 = test_run_id(83);
        create_binding(&data, &draft(&data, &run3, NativeRunMode::Async)).expect("binding3");
        write_status_value(&data, &run3, &live_async_status(&run3, "running", json!([{"agent":"scout","status":"running"}])));
        let mut ledger = ApprovalLedger::default();
        let default_mode = NativeControlRequest {
            approval: approved("ui-steer-default", ApprovalAction::SteerRun, &run3, now),
            action: ControlAction::Steer,
            run_id: run3.clone(),
            message: Some("default mode".into()),
            ..NativeControlRequest::default()
        };
        let receipt3 = control_session_run(&data, "session-owner-1", &default_mode, true, now, Duration::from_millis(100), &mut ledger)
            .expect("default mode steer");
        let steer3 = receipt3.steer.as_ref().expect("steer3");
        assert_eq!(steer3.mode, "steer");
        assert_eq!(steer3.mode_source, "default");

        // Rejections: invalid mode, too long, queue bound, forged source, cross-session, terminal target.
        let fresh = |id: &str| NativeControlRequest {
            approval: approved(id, ApprovalAction::SteerRun, &run_id, now),
            action: ControlAction::Steer,
            run_id: run_id.clone(),
            message: Some("ok".into()),
            mode: Some("steer".into()),
            ..NativeControlRequest::default()
        };
        let mut ledger = ApprovalLedger::default();
        let mut invalid_mode = fresh("ui-steer-bad-mode");
        invalid_mode.mode = Some("switch_mode".into());
        let error = control_session_run(&data, "session-owner-1", &invalid_mode, true, now, Duration::from_millis(100), &mut ledger).expect_err("bad mode");
        assert!(error.contains("must be one of steer, follow_up or auto"), "{error}");
        let mut ledger = ApprovalLedger::default();
        let mut forged = fresh("ui-steer-forged");
        forged.approval.source = ApprovalSource::Model;
        let error = control_session_run(&data, "session-owner-1", &forged, true, now, Duration::from_millis(100), &mut ledger).expect_err("forged");
        assert!(error.contains("not user authorization"), "{error}");
        let mut ledger = ApprovalLedger::default();
        let mut cross = fresh("ui-steer-cross");
        cross.approval.session_id = "other-session".into();
        let error = control_session_run(&data, "session-owner-1", &cross, true, now, Duration::from_millis(100), &mut ledger).expect_err("cross");
        assert!(error.contains("cross-session"), "{error}");
        let mut ledger = ApprovalLedger::default();
        let mut empty = fresh("ui-steer-empty");
        empty.message = Some("   ".into());
        let error = control_session_run(&data, "session-owner-1", &empty, true, now, Duration::from_millis(100), &mut ledger).expect_err("empty");
        assert!(error.contains("non-empty message"), "{error}");

        let tight = capability_config(|config| {
            config.steer = true;
            config.limits.steer_receipt_timeout_ms = 0;
            config.limits.steer_max_message_bytes = 8;
            config.limits.steer_max_pending_per_run = 1;
        });
        crate::native_capabilities::write_advanced_capabilities(&data, &tight).expect("tight caps");
        let mut ledger = ApprovalLedger::default();
        let mut large = fresh("ui-steer-large");
        large.message = Some("more than eight bytes".into());
        let error = control_session_run(&data, "session-owner-1", &large, true, now, Duration::from_millis(100), &mut ledger).expect_err("too large");
        assert!(error.contains("steerMaxMessageBytes"), "{error}");
        // Run 81 already has one pending request file; the limit of 1 refuses a second before writing.
        let mut ledger = ApprovalLedger::default();
        let error = control_session_run(&data, "session-owner-1", &fresh("ui-steer-queue"), true, now, Duration::from_millis(100), &mut ledger).expect_err("queue bound");
        assert!(error.contains("steer queue bound"), "{error}");

        // Terminal target rejection (binding Completed).
        crate::native_capabilities::write_advanced_capabilities(&data, &caps).expect("caps");
        update_binding(&data, &run_id, now + 1, |binding| binding.state = NativeRunState::Completed).expect("complete");
        let mut ledger = ApprovalLedger::default();
        let error = control_session_run(&data, "session-owner-1", &fresh("ui-steer-terminal"), true, now + 2, Duration::from_millis(100), &mut ledger).expect_err("terminal");
        assert!(error.contains("terminal") || error.contains("resumed") || error.contains("cannot be"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pi_07_targeted_stop_and_interrupt_use_upstream_inbox_with_bounded_fallback() {
        let (root, data) = native_data("pi07-stop");
        let now = 1_790_000_010_000u64;
        let caps = capability_config(|config| {
            config.targeted_stop = true;
            config.limits.control_grace_ms = 100;
        });
        crate::native_capabilities::write_advanced_capabilities(&data, &caps).expect("caps");

        // Targeted child stop writes the upstream stop request; on timeout it
        // falls back to the identity-verified termination and says so.
        let target_run = test_run_id(84);
        create_binding(&data, &draft(&data, &target_run, NativeRunMode::Async)).expect("binding");
        write_status_value(
            &data,
            &target_run,
            &live_async_status(
                &target_run,
                "running",
                json!([{"agent": "scout", "status": "running", "childId": "child-0"}]),
            ),
        );
        let mut ledger = ApprovalLedger::default();
        let stop = NativeControlRequest {
            approval: approved("ui-target-stop", ApprovalAction::StopRun, &target_run, now),
            action: ControlAction::Stop,
            run_id: target_run.clone(),
            target_index: Some(0),
            ..NativeControlRequest::default()
        };
        let receipt = control_session_run(&data, "session-owner-1", &stop, true, now, Duration::from_millis(100), &mut ledger)
            .expect("targeted stop");
        assert_eq!(receipt.target_index, Some(0));
        assert_eq!(receipt.child_id.as_deref(), Some("child-0"));
        assert_eq!(receipt.upstream_control.as_deref(), Some("verified-termination-fallback"));
        assert!(receipt.detail.contains("upstream targeted child stop acknowledged") || receipt.detail.contains("verified"), "{}", receipt.detail);
        let binding = load_binding(&data, &target_run).expect("binding");
        assert_eq!(binding.state, NativeRunState::Cancelled);
        assert!(binding.requires_user_action);
        let stop_dir = async_dir_for(&data, &target_run).join("control").join("stop-requests");
        let entry = std::fs::read_dir(&stop_dir).expect("stop dir").next().expect("one stop request").expect("entry");
        let written: Value = serde_json::from_str(&std::fs::read_to_string(entry.path()).expect("read")).expect("json");
        assert_eq!(written["type"], "stop");
        assert_eq!(written["targetIndex"], 0);
        assert_eq!(written["childId"], "child-0");

        // Whole-run stop: a real runner change is observed in the fake status
        // and reported as the upstream stop inbox path.
        let graceful = capability_config(|config| {
            config.targeted_stop = true;
            config.limits.control_grace_ms = 1_000;
        });
        crate::native_capabilities::write_advanced_capabilities(&data, &graceful).expect("graceful");
        let stop_run = test_run_id(85);
        create_binding(&data, &draft(&data, &stop_run, NativeRunMode::Async)).expect("binding2");
        write_status_value(&data, &stop_run, &live_async_status(&stop_run, "running", json!([{"agent":"scout","status":"running"}])));
        let status_path = async_dir_for(&data, &stop_run).join("status.json");
        let stopped_status = live_async_status(&stop_run, "stopped", json!([{"agent":"scout","status":"stopped"}]));
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            let tmp = status_path.with_extension("json.tmp");
            write_private_file(&tmp, &serde_json::to_vec(&stopped_status).expect("json")).expect("write");
            std::fs::rename(&tmp, &status_path).expect("rename");
        });
        let mut ledger = ApprovalLedger::default();
        let stop = NativeControlRequest {
            approval: approved("ui-stop-graceful", ApprovalAction::StopRun, &stop_run, now),
            action: ControlAction::Stop,
            run_id: stop_run.clone(),
            ..NativeControlRequest::default()
        };
        let receipt = control_session_run(&data, "session-owner-1", &stop, true, now, Duration::from_millis(1000), &mut ledger)
            .expect("graceful stop");
        writer.join().expect("writer");
        assert_eq!(receipt.upstream_control.as_deref(), Some("upstream-stop-inbox"));
        assert_eq!(receipt.state, "cancelled");
        let binding = load_binding(&data, &stop_run).expect("binding");
        assert_eq!(binding.state, NativeRunState::Cancelled);
        assert!(binding.requires_user_action);
        assert!(binding.state_reason.as_deref().unwrap_or("").contains("upstream stop inbox"));

        // Interrupt pauses the upstream run through interrupt.json and marks
        // the binding interrupted + requires user action.
        let interrupt_run = test_run_id(86);
        create_binding(&data, &draft(&data, &interrupt_run, NativeRunMode::Async)).expect("binding3");
        write_status_value(&data, &interrupt_run, &live_async_status(&interrupt_run, "running", json!([{"agent":"scout","status":"running"}])));
        let status_path = async_dir_for(&data, &interrupt_run).join("status.json");
        let paused_status = live_async_status(&interrupt_run, "paused", json!([{"agent":"scout","status":"paused"}]));
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            let tmp = status_path.with_extension("json.tmp");
            write_private_file(&tmp, &serde_json::to_vec(&paused_status).expect("json")).expect("write");
            std::fs::rename(&tmp, &status_path).expect("rename");
        });
        let mut ledger = ApprovalLedger::default();
        let interrupt = NativeControlRequest {
            approval: approved("ui-interrupt-graceful", ApprovalAction::StopRun, &interrupt_run, now),
            action: ControlAction::Interrupt,
            run_id: interrupt_run.clone(),
            ..NativeControlRequest::default()
        };
        let receipt = control_session_run(&data, "session-owner-1", &interrupt, true, now, Duration::from_millis(1000), &mut ledger)
            .expect("graceful interrupt");
        writer.join().expect("writer");
        assert_eq!(receipt.upstream_control.as_deref(), Some("upstream-interrupt-inbox"));
        assert_eq!(receipt.delivery_status.as_deref(), Some("interrupted"));
        let binding = load_binding(&data, &interrupt_run).expect("binding");
        assert_eq!(binding.state, NativeRunState::Interrupted);
        assert!(binding.requires_user_action);
        assert!(async_dir_for(&data, &interrupt_run).join("control").join("interrupt.json").is_file());

        // Terminal targets are rejected before any control request is written.
        let terminal_run = test_run_id(87);
        create_binding(&data, &draft(&data, &terminal_run, NativeRunMode::Async)).expect("binding4");
        write_status_value(&data, &terminal_run, &live_async_status(&terminal_run, "stopped", json!([{"agent":"scout","status":"stopped"}])));
        let mut ledger = ApprovalLedger::default();
        let stop = NativeControlRequest {
            approval: approved("ui-stop-terminal", ApprovalAction::StopRun, &terminal_run, now),
            action: ControlAction::Stop,
            run_id: terminal_run.clone(),
            ..NativeControlRequest::default()
        };
        let error = control_session_run(&data, "session-owner-1", &stop, true, now, Duration::from_millis(100), &mut ledger)
            .expect_err("terminal stop");
        assert!(error.contains("already terminal"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pi_07_explicit_resume_fails_closed_without_bundle_or_message_and_enforces_limits() {
        let (root, data) = native_data("pi07-resume");
        let now = 1_790_000_010_000u64;
        let caps = capability_config(|config| {
            config.explicit_resume = true;
            config.limits.resume_max_attempts_per_run = 1;
            config.limits.resume_max_message_bytes = 8;
        });
        crate::native_capabilities::write_advanced_capabilities(&data, &caps).expect("caps");
        let run_id = test_run_id(88);
        create_binding(&data, &draft(&data, &run_id, NativeRunMode::Async)).expect("binding");
        update_binding(&data, &run_id, now, |binding| {
            binding.state = NativeRunState::Interrupted;
            binding.requires_user_action = true;
        })
        .expect("interrupt");
        write_status_value(&data, &run_id, &live_async_status(&run_id, "paused", json!([{"agent":"scout","status":"paused"}])));
        // Missing message fails closed before spawning.
        let mut ledger = ApprovalLedger::default();
        let request = NativeControlRequest {
            approval: approved("ui-resume-1", ApprovalAction::ResumeRun, &run_id, now),
            action: ControlAction::Resume,
            run_id: run_id.clone(),
            new_run_id: Some(test_run_id(89)),
            ..NativeControlRequest::default()
        };
        let error = control_session_run(&data, "session-owner-1", &request, true, now, Duration::from_millis(100), &mut ledger)
            .expect_err("missing message");
        assert!(error.contains("follow-up message") || error.contains("non-empty"), "{error}");
        // Missing bundle (default host context) fails closed.
        let mut ledger = ApprovalLedger::default();
        let request = NativeControlRequest {
            approval: approved("ui-resume-2", ApprovalAction::ResumeRun, &run_id, now),
            action: ControlAction::Resume,
            run_id: run_id.clone(),
            new_run_id: Some(test_run_id(89)),
            message: Some("continue".into()),
            ..NativeControlRequest::default()
        };
        let error = control_session_run(&data, "session-owner-1", &request, true, now, Duration::from_millis(100), &mut ledger)
            .expect_err("missing bundle");
        assert!(error.contains("bundled Pi runtime"), "{error}");
        // Too-large message fails closed.
        let mut ledger = ApprovalLedger::default();
        let mut large = request.clone();
        large.approval = approved("ui-resume-3", ApprovalAction::ResumeRun, &run_id, now);
        large.message = Some("more than eight bytes".into());
        let error = control_session_run(&data, "session-owner-1", &large, true, now, Duration::from_millis(100), &mut ledger)
            .expect_err("message bound");
        assert!(error.contains("resumeMaxMessageBytes"), "{error}");
        // Default off keeps the plan-only receipt with no new binding.
        crate::native_capabilities::write_advanced_capabilities(&data, &crate::native_capabilities::AdvancedCapabilitiesConfig::default()).expect("defaults");
        let mut ledger = ApprovalLedger::default();
        let plan_only = NativeControlRequest {
            approval: approved("ui-resume-4", ApprovalAction::ResumeRun, &run_id, now),
            action: ControlAction::Resume,
            run_id: run_id.clone(),
            new_run_id: Some(test_run_id(89)),
            ..NativeControlRequest::default()
        };
        let receipt = control_session_run(&data, "session-owner-1", &plan_only, true, now, Duration::from_millis(100), &mut ledger)
            .expect("plan only");
        assert_eq!(receipt.phase, "planned");
        assert!(!receipt.started);
        assert_eq!(receipt.upstream_control.as_deref(), Some("host-plan-only"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pi_07_streaming_progress_is_opt_in_bounded_and_preserves_multi_child_identity() {
        let (root, data) = native_data("pi07-progress");
        let context = projection_context(&root, &data);
        // Default off (boundedFanout only for sync parallel binding): no
        // progress projections or evidence progress fields are emitted.
        let mut fanout = capability_config(|config| config.bounded_fanout = true);
        crate::native_capabilities::write_advanced_capabilities(&data, &fanout).expect("fanout");
        let update_record = json!({
            "type": "tool_execution_update",
            "toolCallId": "call_progress_1",
            "toolName": "subagent",
            "partialResult": { "details": {
                "mode": "workflow",
                "results": [
                    {
                        "agent": "scout", "status": "running",
                        "progressSummary": {"toolCount": 2},
                        "progress": {
                            "status": "running", "toolCount": 2, "turnCount": 1, "tokens": 120,
                            "currentTool": "bash", "activityState": "active_long_running",
                            "recentTools": [
                                {"tool": "bash", "args": {"command": "SECRET_PROGRESS_TOOL_ARG"}},
                                {"tool": "read", "args": {"path": "SECRET_PROGRESS_PATH"}}
                            ],
                            "recentOutput": ["SECRET_PROGRESS_OUTPUT"],
                            "progressText": "SECRET_PROGRESS_TEXT"
                        }
                    },
                    {
                        "agent": "reviewer", "status": "running",
                        "progress": {
                            "status": "running", "toolCount": 1, "turnCount": 1,
                            "currentTool": "grep",
                            "recentTools": [{"tool": "grep", "args": {"pattern": "SECRET_PROGRESS_PATTERN"}}],
                            "recentOutput": ["SECRET_PROGRESS_OUTPUT_B"]
                        }
                    }
                ],
                "progress": [
                    {"status": "running", "toolCount": 2, "turnCount": 1, "currentTool": "bash", "activityState": "active_long_running", "recentTools": [{"tool": "bash", "args": {"command": "SECRET_PROGRESS_TOOL_ARG"}}], "recentOutput": ["SECRET_PROGRESS_OUTPUT"]},
                    {"status": "running", "toolCount": 1, "turnCount": 1, "currentTool": "grep", "recentTools": [{"tool": "grep", "args": {"pattern": "SECRET_PROGRESS_PATTERN"}}], "recentOutput": ["SECRET_PROGRESS_OUTPUT_B"]}
                ]
            }}
        });
        let start = json!({
            "type": "tool_execution_start",
            "toolCallId": "call_progress_1",
            "toolName": "subagent",
            "args": {"async": false, "tasks": [
                {"agent": "scout", "task": "FIXTURE_CHILD_TASK: a"},
                {"agent": "reviewer", "task": "FIXTURE_CHILD_TASK: b"}
            ]}
        });
        let end = json!({
            "type": "tool_execution_end",
            "toolCallId": "call_progress_1",
            "toolName": "subagent",
            "isError": false,
            "result": { "details": {
                "mode": "workflow", "runId": "call_progress_1", "toolCallId": "call_progress_1",
                "timeoutMs": 20000,
                "results": [
                    {"agent": "scout", "exitCode": 0, "status": "completed", "success": true, "progress": {"status": "completed", "toolCount": 2, "turnCount": 1, "currentTool": "bash", "recentTools": [{"tool": "bash", "args": {"command": "SECRET_PROGRESS_TOOL_ARG"}}]}},
                    {"agent": "reviewer", "exitCode": 0, "status": "completed", "success": true, "progress": {"status": "completed", "toolCount": 1, "turnCount": 1, "currentTool": "grep", "recentTools": [{"tool": "grep", "args": {"pattern": "SECRET_PROGRESS_PATTERN"}}]}}
                ],
                "progress": [
                    {"status": "completed", "toolCount": 2, "turnCount": 1, "currentTool": "bash"},
                    {"status": "completed", "toolCount": 1, "turnCount": 1, "currentTool": "grep"}
                ]
            }}
        });
        let mut projector = NativeEventProjector::new();
        projector.project(&data, "session-owner-fixture", &start, &context, 1_000).expect("start");
        let default_update = projector.project(&data, "session-owner-fixture", &update_record, &context, 1_500).expect("update off");
        assert_eq!(default_update.len(), 1);
        assert!(default_update[0].progress.is_none());
        let default_end = projector.project(&data, "session-owner-fixture", &end, &context, 2_000).expect("end off");
        let default_evidence = default_end[0].evidence.as_ref().expect("evidence");
        assert_eq!(default_evidence.children.len(), 2);
        assert!(default_evidence.children.iter().all(|child| child.progress.is_none()));
        let raw_evidence = serde_json::to_string(default_evidence).expect("json");
        for secret in ["SECRET_PROGRESS_TOOL_ARG", "SECRET_PROGRESS_OUTPUT", "SECRET_PROGRESS_TEXT"] {
            assert!(!raw_evidence.contains(secret), "{secret}");
        }

        // Enabled: bounded metadata per child index/agent, no text or args.
        fanout.streaming_progress = true;
        fanout.limits.streaming_max_recent_tools = 1;
        crate::native_capabilities::write_advanced_capabilities(&data, &fanout).expect("progress");
        let run_id = test_run_id(91);
        let enabled_start = json!({
            "type": "tool_execution_start",
            "toolCallId": "call_progress_2",
            "toolName": "subagent",
            "args": {"async": false, "tasks": [
                {"agent": "scout", "task": "FIXTURE_CHILD_TASK: a"},
                {"agent": "reviewer", "task": "FIXTURE_CHILD_TASK: b"}
            ]}
        });
        let enabled_end = json!({
            "type": "tool_execution_end",
            "toolCallId": "call_progress_2",
            "toolName": "subagent",
            "isError": false,
            "result": { "details": {
                "mode": "workflow", "runId": run_id, "toolCallId": "call_progress_2",
                "timeoutMs": 20000,
                "results": [
                    {"agent": "scout", "exitCode": 0, "status": "completed", "success": true, "progress": {"status": "completed", "toolCount": 2, "turnCount": 1, "currentTool": "bash", "activityState": "active_long_running", "recentTools": [{"tool": "bash", "args": {"command": "SECRET_PROGRESS_TOOL_ARG"}}, {"tool": "read", "args": {"path": "SECRET_PROGRESS_PATH"}}], "recentOutput": ["SECRET_PROGRESS_OUTPUT"]}},
                    {"agent": "reviewer", "exitCode": 0, "status": "completed", "success": true, "progress": {"status": "completed", "toolCount": 1, "turnCount": 1, "currentTool": "grep", "recentTools": [{"tool": "grep", "args": {"pattern": "SECRET_PROGRESS_PATTERN"}}]}}
                ]
            }}
        });
        let mut projector2 = NativeEventProjector::new();
        projector2.project(&data, "session-owner-fixture", &enabled_start, &context, 3_000).expect("start2");
        let mut enabled_update_record = update_record.clone();
        enabled_update_record["toolCallId"] = json!("call_progress_2");
        let enabled_update = projector2.project(&data, "session-owner-fixture", &enabled_update_record, &context, 3_500).expect("update on");
        assert_eq!(enabled_update.len(), 2, "{enabled_update:?}");
        assert_eq!(enabled_update[0].kind, "request_recorded");
        assert_eq!(enabled_update[1].kind, "progress");
        let views = enabled_update[1].progress.as_ref().expect("progress views");
        assert_eq!(views.len(), 2);
        assert_eq!(views[0].index, 0);
        assert_eq!(views[0].agent.as_deref(), Some("scout"));
        assert_eq!(views[0].status, "running");
        assert_eq!(views[0].progress.tool_count, Some(2));
        assert_eq!(views[0].progress.turn_count, Some(1));
        assert_eq!(views[0].progress.current_tool.as_deref(), Some("bash"));
        assert_eq!(views[0].progress.recent_tools, vec!["read".to_string()], "last recent tool only; no args");
        assert_eq!(views[1].index, 1);
        assert_eq!(views[1].agent.as_deref(), Some("reviewer"));
        assert_eq!(views[1].progress.recent_tools, vec!["grep".to_string()]);
        let projection_json = serde_json::to_string(views).expect("json");
        for secret in ["SECRET_PROGRESS_TOOL_ARG", "SECRET_PROGRESS_PATH", "SECRET_PROGRESS_OUTPUT", "SECRET_PROGRESS_TEXT", "SECRET_PROGRESS_PATTERN"] {
            assert!(!projection_json.contains(secret), "progress projection leaked {secret}");
        }
        let end_record = serde_json::from_value(enabled_end).expect("end2");
        let enabled_end = projector2.project(&data, "session-owner-fixture", &end_record, &context, 4_000).expect("end on");
        let evidence = enabled_end[0].evidence.as_ref().expect("evidence on");
        assert_eq!(evidence.children.len(), 2, "multi-child identity preserved");
        assert_eq!(evidence.children[0].agent.as_deref(), Some("scout"));
        assert_eq!(evidence.children[1].agent.as_deref(), Some("reviewer"));
        let progress0 = evidence.children[0].progress.as_ref().expect("progress0");
        assert_eq!(progress0.tool_count, Some(2));
        assert_eq!(progress0.recent_tools, vec!["read".to_string()]);
        assert!(evidence.children[1].progress.is_some());
        let evidence_json = serde_json::to_string(evidence).expect("json");
        for secret in ["SECRET_PROGRESS_TOOL_ARG", "SECRET_PROGRESS_PATH", "SECRET_PROGRESS_OUTPUT", "SECRET_PROGRESS_TEXT", "SECRET_PROGRESS_PATTERN"] {
            assert!(!evidence_json.contains(secret), "evidence leaked {secret}");
        }
        // Child cap: limit 1 keeps only the first child's progress, never drops identity/evidence.
        fanout.limits.streaming_max_children = 1;
        crate::native_capabilities::write_advanced_capabilities(&data, &fanout).expect("cap1");
        let run_id2 = test_run_id(92);
        let start3 = json!({
            "type": "tool_execution_start", "toolCallId": "call_progress_3", "toolName": "subagent",
            "args": {"async": false, "tasks": [{"agent":"scout","task":"a"},{"agent":"reviewer","task":"b"}]}
        });
        let end3 = json!({
            "type": "tool_execution_end", "toolCallId": "call_progress_3", "toolName": "subagent", "isError": false,
            "result": { "details": {
                "mode": "workflow", "runId": run_id2, "toolCallId": "call_progress_3", "timeoutMs": 20000,
                "results": [
                    {"agent":"scout","exitCode":0,"status":"completed","success":true,"progress":{"status":"completed","toolCount":1}},
                    {"agent":"reviewer","exitCode":0,"status":"completed","success":true,"progress":{"status":"completed","toolCount":1}}
                ]
            }}
        });
        let mut projector3 = NativeEventProjector::new();
        projector3.project(&data, "session-owner-fixture", &start3, &context, 5_000).expect("start3");
        let capped = projector3.project(&data, "session-owner-fixture", &end3, &context, 6_000).expect("end cap");
        let capped_evidence = capped[0].evidence.as_ref().expect("evidence cap");
        assert_eq!(capped_evidence.children.len(), 2);
        assert!(capped_evidence.children[0].progress.is_some());
        assert!(capped_evidence.children[1].progress.is_none());
        assert_eq!(capped_evidence.children[1].agent.as_deref(), Some("reviewer"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn structured_result_reader_parses_done_handoff_blocked_and_rejects_malformed() {
        let (root, data) = native_data("structured-reader");
        let run_id = test_run_id(101);
        let binding = create_binding(&data, &draft(&data, &run_id, NativeRunMode::Async))
            .expect("binding");

        // Missing result file: no data, never a synthetic failure value.
        assert_eq!(read_native_result_data(&data, &binding).expect("missing"), None);
        assert_eq!(read_structured_output(&data, &binding).expect("missing structured"), None);

        let base = json!({
            "id": run_id,
            "state": "complete",
            "success": true,
            "results": [{"structuredOutput": {"outcome": "done", "summary": "  已完成  "}}]
        });
        write_result_artifact(&data, &run_id, &base, false);
        let data_view = read_native_result_data(&data, &binding)
            .expect("valid result")
            .expect("present");
        assert_eq!(data_view.success, Some(true));
        let structured = data_view.structured.expect("structured");
        assert_eq!(structured.outcome, StructuredOutcome::Done);
        assert_eq!(structured.summary, "已完成");
        assert_eq!(structured.reason, None);
        assert_eq!(structured.request_credential, None, "absent defaults to none");

        for (outcome, expected) in [
            ("handoff", StructuredOutcome::Handoff),
            ("blocked", StructuredOutcome::Blocked),
        ] {
            let value = json!({
                "id": run_id,
                "state": "complete",
                "success": true,
                "results": [{"structuredOutput": {
                    "outcome": outcome,
                    "summary": "summary",
                    "reason": "reason"
                }}]
            });
            let parsed = parse_structured_output(&value).expect("parse").expect("some");
            assert_eq!(parsed.outcome, expected);
            assert_eq!(parsed.summary, "summary");
            assert_eq!(parsed.reason.as_deref(), Some("reason"));
            assert_eq!(parsed.request_credential, None);
        }

        // Optional model-judged credential update request (handoff only).
        for (raw, expected) in [(Some(true), Some(true)), (Some(false), Some(false)), (None, None)] {
            let mut structured = serde_json::Map::new();
            structured.insert("outcome".into(), json!("handoff"));
            structured.insert("summary".into(), json!("summary"));
            if let Some(value) = raw {
                structured.insert("requestCredential".into(), json!(value));
            }
            let parsed = parse_structured_output(&json!({
                "results": [{ "structuredOutput": Value::Object(structured) }]
            }))
            .expect("requestCredential parse")
            .expect("some");
            assert_eq!(parsed.outcome, StructuredOutcome::Handoff);
            assert_eq!(parsed.request_credential, expected);
        }

        // Missing structured output / results => Ok(None) (host maps to failed).
        assert_eq!(
            parse_structured_output(&json!({"results": [{"output": "text only"}]}))
                .expect("missing structured"),
            None
        );
        assert_eq!(
            parse_structured_output(&json!({"results": []})).expect("empty results"),
            None
        );
        assert_eq!(
            parse_structured_output(&json!({"results": [{"structuredOutput": null}]}))
                .expect("null structured"),
            None
        );

        // Malformed values fail closed.
        for bad in [
            json!({"results": [{"structuredOutput": "text"}]}),
            json!({"results": [{"structuredOutput": {"summary": "x"}}]}),
            json!({"results": [{"structuredOutput": {"outcome": "ok", "summary": "x"}}]}),
            json!({"results": [{"structuredOutput": {"outcome": "done"}}]}),
            json!({"results": [{"structuredOutput": {"outcome": "done", "summary": 7}}]}),
            json!({"results": [{"structuredOutput": {"outcome": "done", "summary": "x", "reason": 1}}]}),
            json!({"results": [{"structuredOutput": {"outcome": "handoff", "summary": "x", "requestCredential": "true"}}]}),
            json!({"results": [{"structuredOutput": {"outcome": "handoff", "summary": "x", "requestCredential": 1}}]}),
            json!({"results": [{"structuredOutput": {"outcome": "handoff", "summary": "x", "requestCredential": {}}}]}),
            json!({"results": [{"structuredOutput": {"outcome": "handoff", "summary": "x", "requestCredential": null}}]}),
            json!({"results": [{"structuredOutput": {"outcome": "done", "summary": "a\u{0}b"}}]}),
            json!({"results": [{"structuredOutput": {
                "outcome": "done",
                "summary": "x".repeat(MAX_STRUCTURED_SUMMARY_CHARS + 1)
            }}]}),
            json!({"results": [{"structuredOutput": {
                "outcome": "blocked",
                "summary": "x",
                "reason": "y".repeat(MAX_STRUCTURED_REASON_CHARS + 1)
            }}]}),
        ] {
            assert!(
                parse_structured_output(&bad).is_err(),
                "malformed structured output must fail: {bad}"
            );
        }

        // success=false must be surfaced; the host maps it to failed.
        let failed = json!({
            "id": run_id,
            "state": "complete",
            "success": false,
            "results": [{"structuredOutput": {"outcome": "done", "summary": "x"}}]
        });
        write_result_artifact(&data, &run_id, &failed, false);
        let view = read_native_result_data(&data, &binding).expect("view").expect("some");
        assert_eq!(view.success, Some(false));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn structured_result_reader_validates_paths_isolation_identity_and_size() {
        let (root, data) = native_data("structured-paths");
        let run_id = test_run_id(102);
        let mut binding = create_binding(&data, &draft(&data, &run_id, NativeRunMode::Async))
            .expect("binding");

        // Run-id mismatch is refused even if valid JSON.
        let wrong_run = test_run_id(103);
        write_result_artifact(
            &data,
            &run_id,
            &json!({"id": wrong_run, "success": true, "results": []}),
            false,
        );
        let error = read_native_result(&data, &binding).expect_err("run mismatch");
        assert!(error.contains("does not match"), "{error}");

        // Malformed JSON is refused.
        let dir = async_dir_for(&data, &run_id);
        let base = dir.parent().and_then(Path::parent).expect("base");
        let results = base.join("async-subagent-results");
        std::fs::write(results.join(format!("{run_id}.json")), b"{not json").expect("write bad");
        assert!(read_native_result(&data, &binding).is_err());

        // Oversized artifact is refused before parsing.
        std::fs::write(
            results.join(format!("{run_id}.json")),
            vec![b'x'; (MAX_ARTIFACT_BYTES + 1) as usize],
        )
        .expect("write oversize");
        let error = read_native_result(&data, &binding).expect_err("oversized");
        assert!(error.contains("bounded read limit"), "{error}");
        let _ = std::fs::remove_file(results.join(format!("{run_id}.json")));

        // An asyncDir outside the isolated temp root is refused.
        let mut outside = binding.clone();
        outside.async_dir = Some(format!(
            "/tmp/outside/async-subagent-runs/{run_id}"
        ));
        let error = read_native_result(&data, &outside).expect_err("outside asyncDir");
        assert!(error.contains("escapes") || error.contains("temp"), "{error}");

        // A sync binding has no detached result artifact.
        let sync_run = test_run_id(104);
        let sync_binding = create_binding(&data, &draft(&data, &sync_run, NativeRunMode::Sync))
            .expect("sync binding");
        assert_eq!(read_native_result(&data, &sync_binding).expect("sync"), None);

        // Symlinked result file is refused instead of followed.
        #[cfg(unix)]
        {
            let outside_file = root.join("outside-result.json");
            std::fs::write(
                &outside_file,
                serde_json::to_vec(&json!({"id": run_id, "success": true, "results": []}))
                    .expect("json"),
            )
            .expect("outside");
            std::os::unix::fs::symlink(
                &outside_file,
                results.join(format!("{run_id}.json")),
            )
            .expect("symlink");
            let error = read_native_result(&data, &binding).expect_err("symlink");
            assert!(error.contains("symlink"), "{error}");
        }

        // Missing results directory returns None, not an error or synthetic data.
        let _ = std::fs::remove_dir_all(&results);
        assert_eq!(read_native_result(&data, &binding).expect("absent"), None);
        binding.state = NativeRunState::Completed;
        let _ = std::fs::remove_dir_all(&root);
    }

    fn browser_draft(data: &Path, run_id: &str) -> NativeRunDraft {
        let mut entry = draft(data, run_id, NativeRunMode::Async);
        entry.owner_session = BROWSER_OPERATOR_OWNER_SESSION.to_string();
        entry
    }

    fn browser_approved(
        id: &str,
        action: ApprovalAction,
        target: &str,
        now: u64,
    ) -> ApprovalRequest {
        trusted_approval(
            id,
            BROWSER_OPERATOR_OWNER_SESSION,
            action,
            target,
            now.saturating_sub(1_000),
            now + 30_000,
        )
    }

    fn control_inbox_files(data: &Path, run_id: &str) -> Vec<PathBuf> {
        let dir = async_dir_for(data, run_id).join("control");
        let mut files = Vec::new();
        let mut stack = vec![dir];
        while let Some(path) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&path) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    files.push(path);
                }
            }
        }
        files
    }

    #[test]
    fn browser_host_control_steer_works_with_global_defaults_off_and_caps_pending() {
        let (root, data) = native_data("browser-control-steer");
        let now = 1_790_000_010_000u64;
        let defaults = crate::native_capabilities::AdvancedCapabilitiesConfig::default();
        assert!(!defaults.steer && !defaults.targeted_stop);
        assert_eq!(
            crate::native_capabilities::advanced_capabilities(&data).expect("caps"),
            defaults,
            "capabilities default off"
        );
        assert_eq!(
            crate::native_capabilities::advanced_capabilities_policy_metadata()["defaultsDisabled"],
            Value::Bool(true)
        );
        // Persist only bounded limits; the global switches stay off.
        let caps = capability_config(|config| {
            config.limits.steer_receipt_timeout_ms = 0;
        });
        crate::native_capabilities::write_advanced_capabilities(&data, &caps).expect("caps");

        let run_id = test_run_id(110);
        create_binding(&data, &browser_draft(&data, &run_id)).expect("binding");
        write_status_value(
            &data,
            &run_id,
            &live_async_status(
                &run_id,
                "running",
                json!([{"agent": "browser-operator", "status": "running"}]),
            ),
        );
        let approval = browser_approved(
            "superbot-browser-steer-1",
            ApprovalAction::SteerRun,
            &run_id,
            now,
        );
        let request = NativeControlRequest {
            approval: approval.clone(),
            action: ControlAction::Steer,
            run_id: run_id.clone(),
            message: Some("BROWSER_STEER_SECRET focus".into()),
            mode: Some("follow_up".into()),
            ..NativeControlRequest::default()
        };
        let grace = Duration::from_millis(100);
        let mut ledger = ApprovalLedger::default();
        let receipt = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &request,
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect("browser steer");
        let request_id = steer_request_id(&run_id, &approval.id);
        assert_eq!(receipt.action, "steer");
        assert_eq!(receipt.phase, "applied");
        assert!(!receipt.started);
        assert_eq!(receipt.upstream_control.as_deref(), Some("upstream-steer-inbox"));
        assert_eq!(receipt.delivery_status.as_deref(), Some("pending"));
        let steer = receipt.steer.as_ref().expect("steer receipt");
        assert_eq!(steer.request_id, request_id);
        assert_eq!(steer.mode, "follow_up");
        assert_eq!(steer.mode_source, "request");
        assert_eq!(steer.delivery_status, "pending");
        assert!(!steer.receipt_is_compliance);
        assert!(receipt.detail.contains("not model compliance"));
        let receipt_json = serde_json::to_string(&receipt).expect("json");
        assert!(!receipt_json.contains("BROWSER_STEER_SECRET"));
        let binding_json =
            serde_json::to_string(&load_binding(&data, &run_id).expect("binding")).expect("json");
        assert!(!binding_json.contains("BROWSER_STEER_SECRET"));

        let steer_dir = async_dir_for(&data, &run_id)
            .join("control")
            .join("steer-requests");
        let files: Vec<PathBuf> = std::fs::read_dir(&steer_dir)
            .expect("steer dir")
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .collect();
        assert_eq!(files.len(), 1, "{files:?}");
        let file_name = files[0].file_name().and_then(|name| name.to_str()).expect("name");
        assert_eq!(file_name, format!("{:013}-{}.json", now, request_id));
        let written: Value = serde_json::from_str(
            &std::fs::read_to_string(&files[0]).expect("read"),
        )
        .expect("json");
        assert_eq!(written["type"], "steer");
        assert_eq!(written["id"], request_id.as_str());
        assert_eq!(written["ts"], json!(now));
        assert_eq!(written["mode"], "follow_up");
        assert_eq!(written["source"], "anvil-host-ui");
        assert_eq!(written["message"], "BROWSER_STEER_SECRET focus");

        // Global switches/defaults/policy metadata stay off after the browser helper.
        let after = crate::native_capabilities::advanced_capabilities(&data).expect("caps after");
        assert!(!after.steer);
        assert!(!after.targeted_stop);
        assert!(!after.explicit_resume);
        assert_eq!(
            crate::native_capabilities::advanced_capabilities_policy_metadata()["defaultsDisabled"],
            Value::Bool(true)
        );

        // One pending request max: even though the configured default allows
        // more, the browser helper refuses a second pending steer before writing.
        let mut ledger2 = ApprovalLedger::default();
        let second = NativeControlRequest {
            approval: browser_approved(
                "superbot-browser-steer-2",
                ApprovalAction::SteerRun,
                &run_id,
                now,
            ),
            action: ControlAction::Steer,
            run_id: run_id.clone(),
            message: Some("second".into()),
            ..NativeControlRequest::default()
        };
        let error = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &second,
            true,
            now,
            grace,
            &mut ledger2,
        )
        .expect_err("one pending max");
        assert!(error.contains("steer queue bound"), "{error}");
        let count_after = std::fs::read_dir(&steer_dir)
            .expect("steer dir")
            .filter_map(|entry| entry.ok())
            .count();
        assert_eq!(count_after, 1, "rejected steer must not write a request file");

        // Bounded message uses the existing steerMaxMessageBytes limit.
        let tight = capability_config(|config| {
            config.limits.steer_receipt_timeout_ms = 0;
            config.limits.steer_max_message_bytes = 8;
        });
        crate::native_capabilities::write_advanced_capabilities(&data, &tight).expect("tight");
        let tight_run = test_run_id(111);
        create_binding(&data, &browser_draft(&data, &tight_run)).expect("binding");
        write_status_value(
            &data,
            &tight_run,
            &live_async_status(&tight_run, "running", json!([{"agent":"browser-operator","status":"running"}])),
        );
        let too_large = NativeControlRequest {
            approval: browser_approved(
                "superbot-browser-steer-large",
                ApprovalAction::SteerRun,
                &tight_run,
                now,
            ),
            action: ControlAction::Steer,
            run_id: tight_run.clone(),
            message: Some("more than eight bytes".into()),
            ..NativeControlRequest::default()
        };
        let mut ledger3 = ApprovalLedger::default();
        let error = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &too_large,
            true,
            now,
            grace,
            &mut ledger3,
        )
        .expect_err("too large");
        assert!(error.contains("steerMaxMessageBytes"), "{error}");
        assert!(control_inbox_files(&data, &tight_run).is_empty());

        // Delivered receipt observed from status.json /steering/recent.
        let delivered_run = test_run_id(112);
        create_binding(&data, &browser_draft(&data, &delivered_run)).expect("binding");
        let delivered_approval = browser_approved(
            "superbot-browser-steer-delivered",
            ApprovalAction::SteerRun,
            &delivered_run,
            now,
        );
        let delivered_id = steer_request_id(&delivered_run, &delivered_approval.id);
        write_status_value(
            &data,
            &delivered_run,
            &json!({
                "runId": delivered_run,
                "sessionId": "fixture-parent-session-1",
                "state": "running",
                "mode": "single",
                "steps": [{"agent": "browser-operator", "status": "running"}],
                "steering": {"recent": [{
                    "id": delivered_id,
                    "targets": [{"index": 0, "state": "delivered"}]
                }]},
            }),
        );
        let delivered = NativeControlRequest {
            approval: delivered_approval,
            action: ControlAction::Steer,
            run_id: delivered_run.clone(),
            message: Some("continue".into()),
            ..NativeControlRequest::default()
        };
        let mut ledger4 = ApprovalLedger::default();
        let receipt = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &delivered,
            true,
            now,
            grace,
            &mut ledger4,
        )
        .expect("delivered");
        let steer = receipt.steer.as_ref().expect("steer");
        assert_eq!(steer.delivery_status, "delivered");
        assert_eq!(
            steer.target_states,
            vec![SteerTargetView {
                index: 0,
                state: "delivered".into()
            }]
        );
        assert!(!steer.receipt_is_compliance);

        // Failed delivery status is reported as a bounded receipt, not compliance.
        let failed_run = test_run_id(113);
        create_binding(&data, &browser_draft(&data, &failed_run)).expect("binding");
        let failed_approval = browser_approved(
            "superbot-browser-steer-failed",
            ApprovalAction::SteerRun,
            &failed_run,
            now,
        );
        let failed_id = steer_request_id(&failed_run, &failed_approval.id);
        write_status_value(
            &data,
            &failed_run,
            &json!({
                "runId": failed_run,
                "sessionId": "fixture-parent-session-1",
                "state": "running",
                "mode": "single",
                "steps": [{"agent": "browser-operator", "status": "running"}],
                "steering": {"recent": [{
                    "id": failed_id,
                    "targets": [{"index": 0, "state": "failed"}]
                }]},
            }),
        );
        let failed = NativeControlRequest {
            approval: failed_approval,
            action: ControlAction::Steer,
            run_id: failed_run.clone(),
            message: Some("no".into()),
            ..NativeControlRequest::default()
        };
        let mut ledger5 = ApprovalLedger::default();
        let receipt = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &failed,
            true,
            now,
            grace,
            &mut ledger5,
        )
        .expect("failed receipt");
        assert_eq!(
            receipt.steer.as_ref().expect("steer").delivery_status,
            "failed"
        );
        assert!(!receipt.steer.as_ref().expect("steer").receipt_is_compliance);

        // Timeout path: no steering entry within the bounded wait returns pending.
        let slow = capability_config(|config| {
            config.limits.steer_receipt_timeout_ms = 150;
        });
        crate::native_capabilities::write_advanced_capabilities(&data, &slow).expect("slow");
        let timeout_run = test_run_id(114);
        create_binding(&data, &browser_draft(&data, &timeout_run)).expect("binding");
        write_status_value(
            &data,
            &timeout_run,
            &live_async_status(&timeout_run, "running", json!([{"agent":"browser-operator","status":"running"}])),
        );
        let timeout_request = NativeControlRequest {
            approval: browser_approved(
                "superbot-browser-steer-timeout",
                ApprovalAction::SteerRun,
                &timeout_run,
                now,
            ),
            action: ControlAction::Steer,
            run_id: timeout_run.clone(),
            message: Some("late".into()),
            ..NativeControlRequest::default()
        };
        let mut ledger6 = ApprovalLedger::default();
        let started = Instant::now();
        let receipt = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &timeout_request,
            true,
            now,
            grace,
            &mut ledger6,
        )
        .expect("timeout pending");
        let elapsed = started.elapsed();
        assert_eq!(
            receipt.steer.as_ref().expect("steer").delivery_status,
            "pending"
        );
        assert!(elapsed >= Duration::from_millis(100), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");

        // Generic control_session_run_with still refuses steer when the global
        // switch is off (the browser helper never relaxes the generic path).
        let generic_run = test_run_id(115);
        let mut generic_draft = draft(&data, &generic_run, NativeRunMode::Async);
        generic_draft.owner_session = "session-owner-1".to_string();
        create_binding(&data, &generic_draft).expect("generic binding");
        write_status_value(
            &data,
            &generic_run,
            &live_async_status(&generic_run, "running", json!([{"agent":"scout","status":"running"}])),
        );
        let generic_request = NativeControlRequest {
            approval: trusted_approval(
                "ui-generic-steer",
                "session-owner-1",
                ApprovalAction::SteerRun,
                &generic_run,
                now - 1_000,
                now + 60_000,
            ),
            action: ControlAction::Steer,
            run_id: generic_run.clone(),
            message: Some("generic".into()),
            ..NativeControlRequest::default()
        };
        let mut ledger7 = ApprovalLedger::default();
        let error = control_session_run(
            &data,
            "session-owner-1",
            &generic_request,
            true,
            now,
            grace,
            &mut ledger7,
        )
        .expect_err("generic steer off");
        assert!(error.contains("steer") && error.contains("disabled"), "{error}");
        assert!(control_inbox_files(&data, &generic_run).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn browser_host_control_rejects_bad_owner_binding_and_approval_without_inbox_writes() {
        let (root, data) = native_data("browser-control-reject");
        let now = 1_790_000_010_000u64;
        let caps = capability_config(|config| {
            config.limits.steer_receipt_timeout_ms = 0;
            config.limits.control_grace_ms = 100;
        });
        crate::native_capabilities::write_advanced_capabilities(&data, &caps).expect("caps");
        let grace = Duration::from_millis(100);
        let run_id = test_run_id(120);
        create_binding(&data, &browser_draft(&data, &run_id)).expect("binding");
        write_status_value(
            &data,
            &run_id,
            &live_async_status(&run_id, "running", json!([{"agent":"browser-operator","status":"running"}])),
        );
        let steer_request = |approval: ApprovalRequest| NativeControlRequest {
            approval,
            action: ControlAction::Steer,
            run_id: run_id.clone(),
            message: Some("bounded".into()),
            ..NativeControlRequest::default()
        };

        // Wrong owner session.
        let mut ledger = ApprovalLedger::default();
        let request = steer_request(
            browser_approved("browser-wrong-owner", ApprovalAction::SteerRun, &run_id, now),
        );
        let error = control_browser_session_run(
            &data,
            "superbot:main",
            &request,
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("wrong owner");
        assert!(
            error.contains("superbot:browser") && error.contains("owner session"),
            "{error}"
        );
        assert!(control_inbox_files(&data, &run_id).is_empty());

        // Explicit confirmation is required.
        let mut ledger = ApprovalLedger::default();
        let request = steer_request(
            browser_approved("browser-no-confirm", ApprovalAction::SteerRun, &run_id, now),
        );
        let error = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &request,
            false,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("no confirm");
        assert!(error.contains("explicit trusted-UI confirmation"), "{error}");
        assert!(control_inbox_files(&data, &run_id).is_empty());

        // Resume is not part of the browser-operator flow.
        let mut ledger = ApprovalLedger::default();
        let mut resume = steer_request(
            browser_approved("browser-resume", ApprovalAction::ResumeRun, &run_id, now),
        );
        resume.action = ControlAction::Resume;
        resume.new_run_id = Some(test_run_id(121));
        let error = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &resume,
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("resume");
        assert!(error.contains("resume is not part"), "{error}");
        assert!(control_inbox_files(&data, &run_id).is_empty());

        // Model/child/file/autoResume approval sources are rejected.
        for (index, source) in [
            ApprovalSource::Model,
            ApprovalSource::ChildResult,
            ApprovalSource::FileArtifact,
            ApprovalSource::AutoResume,
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("browser-source-{index}");
            let mut approval =
                browser_approved(&id, ApprovalAction::SteerRun, &run_id, now);
            approval.source = source;
            let mut ledger = ApprovalLedger::default();
            let request = steer_request(approval);
            let error = control_browser_session_run(
                &data,
                BROWSER_OPERATOR_OWNER_SESSION,
                &request,
                true,
                now,
                grace,
                &mut ledger,
            )
            .expect_err("non-ui source");
            assert!(error.contains("not user authorization"), "{error}");
            assert!(control_inbox_files(&data, &run_id).is_empty());
        }

        // Cross-session approval, wrong target, long TTL and expired approvals.
        let mut ledger = ApprovalLedger::default();
        let mut cross =
            browser_approved("browser-cross", ApprovalAction::SteerRun, &run_id, now);
        cross.session_id = "session-owner-1".to_string();
        let error = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &steer_request(cross),
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("cross session");
        assert!(error.contains("cross-session"), "{error}");

        let mut ledger = ApprovalLedger::default();
        let wrong_target = trusted_approval(
            "browser-wrong-target",
            BROWSER_OPERATOR_OWNER_SESSION,
            ApprovalAction::SteerRun,
            &test_run_id(122),
            now - 1_000,
            now + 30_000,
        );
        let error = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &steer_request(wrong_target),
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("wrong target");
        assert!(error.contains("does not match"), "{error}");

        let mut ledger = ApprovalLedger::default();
        let long_ttl = trusted_approval(
            "browser-long-ttl",
            BROWSER_OPERATOR_OWNER_SESSION,
            ApprovalAction::SteerRun,
            &run_id,
            now - 1_000,
            now + 120_000,
        );
        let error = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &steer_request(long_ttl),
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("long ttl");
        assert!(error.contains("TTL"), "{error}");

        let mut ledger = ApprovalLedger::default();
        let expired = trusted_approval(
            "browser-expired",
            BROWSER_OPERATOR_OWNER_SESSION,
            ApprovalAction::SteerRun,
            &run_id,
            now - 30_000,
            now - 1_000,
        );
        let error = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &steer_request(expired),
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("expired");
        assert!(
            error.contains("expired") || error.contains("stale"),
            "{error}"
        );
        assert!(control_inbox_files(&data, &run_id).is_empty());

        // Foreign generic binding is rejected even with a browser approval.
        let foreign_run = test_run_id(123);
        let mut foreign_draft = draft(&data, &foreign_run, NativeRunMode::Async);
        foreign_draft.owner_session = "session-owner-1".to_string();
        create_binding(&data, &foreign_draft).expect("foreign binding");
        write_status_value(
            &data,
            &foreign_run,
            &live_async_status(&foreign_run, "running", json!([{"agent":"scout","status":"running"}])),
        );
        let foreign_request = NativeControlRequest {
            approval: browser_approved(
                "browser-foreign",
                ApprovalAction::SteerRun,
                &foreign_run,
                now,
            ),
            action: ControlAction::Steer,
            run_id: foreign_run.clone(),
            message: Some("x".into()),
            ..NativeControlRequest::default()
        };
        let mut ledger = ApprovalLedger::default();
        let error = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &foreign_request,
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("foreign binding");
        assert!(error.contains("cross-session"), "{error}");
        assert!(control_inbox_files(&data, &foreign_run).is_empty());

        // Missing run id.
        let mut ledger = ApprovalLedger::default();
        let missing_run = test_run_id(124);
        let missing_request = NativeControlRequest {
            approval: browser_approved(
                "browser-missing",
                ApprovalAction::SteerRun,
                &missing_run,
                now,
            ),
            action: ControlAction::Steer,
            run_id: missing_run.clone(),
            message: Some("x".into()),
            ..NativeControlRequest::default()
        };
        let error = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &missing_request,
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("missing run");
        assert!(
            error.contains("read native binding") || error.contains("not found"),
            "{error}"
        );
        assert!(control_inbox_files(&data, &missing_run).is_empty());

        // Sync browser binding is refused.
        let sync_run = test_run_id(125);
        let mut sync_draft = draft(&data, &sync_run, NativeRunMode::Sync);
        sync_draft.owner_session = BROWSER_OPERATOR_OWNER_SESSION.to_string();
        create_binding(&data, &sync_draft).expect("sync binding");
        let sync_request = NativeControlRequest {
            approval: browser_approved(
                "browser-sync",
                ApprovalAction::StopRun,
                &sync_run,
                now,
            ),
            action: ControlAction::Stop,
            run_id: sync_run.clone(),
            ..NativeControlRequest::default()
        };
        let mut ledger = ApprovalLedger::default();
        let error = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &sync_request,
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("sync binding");
        assert!(error.contains("async"), "{error}");
        assert!(control_inbox_files(&data, &sync_run).is_empty());

        // Terminal binding is refused before any inbox write.
        let terminal_run = test_run_id(127);
        create_binding(&data, &browser_draft(&data, &terminal_run)).expect("binding");
        write_status_value(
            &data,
            &terminal_run,
            &live_async_status(&terminal_run, "running", json!([{"agent":"browser-operator","status":"running"}])),
        );
        update_binding(&data, &terminal_run, now, |binding| {
            binding.state = NativeRunState::Completed;
        })
        .expect("complete binding");
        let terminal_request = NativeControlRequest {
            approval: browser_approved(
                "browser-terminal",
                ApprovalAction::SteerRun,
                &terminal_run,
                now,
            ),
            action: ControlAction::Steer,
            run_id: terminal_run.clone(),
            message: Some("x".into()),
            ..NativeControlRequest::default()
        };
        let mut ledger = ApprovalLedger::default();
        let error = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &terminal_request,
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("terminal binding");
        assert!(error.contains("terminal"), "{error}");
        assert!(control_inbox_files(&data, &terminal_run).is_empty());

        // One-shot approval ledger rejects replay; the existing request file
        // is not duplicated.
        let replay_run = test_run_id(128);
        create_binding(&data, &browser_draft(&data, &replay_run)).expect("binding");
        write_status_value(
            &data,
            &replay_run,
            &live_async_status(&replay_run, "running", json!([{"agent":"browser-operator","status":"running"}])),
        );
        let replay_approval = browser_approved(
            "browser-replay",
            ApprovalAction::SteerRun,
            &replay_run,
            now,
        );
        let replay_request = NativeControlRequest {
            approval: replay_approval.clone(),
            action: ControlAction::Steer,
            run_id: replay_run.clone(),
            message: Some("once".into()),
            ..NativeControlRequest::default()
        };
        let mut ledger = ApprovalLedger::default();
        control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &replay_request,
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect("first one-shot steer");
        assert_eq!(control_inbox_files(&data, &replay_run).len(), 1);
        let error = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &replay_request,
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("replay");
        assert!(error.contains("already consumed"), "{error}");
        assert_eq!(
            control_inbox_files(&data, &replay_run).len(),
            1,
            "replay must not write another request"
        );

        // Async browser binding without asyncDir is refused. Written raw as
        // the binding store itself fail-closes an async binding without it.
        let no_dir_run = test_run_id(126);
        let mut no_dir_binding =
            create_binding(&data, &browser_draft(&data, &no_dir_run)).expect("no-dir binding");
        no_dir_binding.async_dir = None;
        let mut raw = serde_json::to_value(&no_dir_binding).expect("binding json");
        raw["asyncDir"] = Value::Null;
        let path = binding_path(&data, &no_dir_run).expect("binding path");
        std::fs::write(&path, serde_json::to_vec(&raw).expect("raw json")).expect("raw binding");
        let no_dir_request = NativeControlRequest {
            approval: browser_approved(
                "browser-no-dir",
                ApprovalAction::SteerRun,
                &no_dir_run,
                now,
            ),
            action: ControlAction::Steer,
            run_id: no_dir_run.clone(),
            message: Some("x".into()),
            ..NativeControlRequest::default()
        };
        let mut ledger = ApprovalLedger::default();
        let error = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &no_dir_request,
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("missing asyncDir");
        assert!(error.contains("asyncDir"), "{error}");
        assert!(control_inbox_files(&data, &no_dir_run).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn browser_host_control_stop_interrupt_use_inbox_and_verified_termination_fallback() {
        let (root, data) = native_data("browser-control-stop");
        let now = 1_790_000_010_000u64;
        let grace = Duration::from_millis(1000);
        // Global switches stay off; limits are bounded.
        let caps = capability_config(|config| {
            config.limits.control_grace_ms = 100;
        });
        crate::native_capabilities::write_advanced_capabilities(&data, &caps).expect("caps");

        // Targeted child stop writes stop-requests and falls back to the
        // verified termination when the child is not observed stopped in time.
        let targeted_run = test_run_id(130);
        create_binding(&data, &browser_draft(&data, &targeted_run)).expect("binding");
        write_status_value(
            &data,
            &targeted_run,
            &live_async_status(
                &targeted_run,
                "running",
                json!([{"agent": "browser-operator", "status": "running", "childId": "child-0"}]),
            ),
        );
        let targeted = NativeControlRequest {
            approval: browser_approved(
                "browser-targeted-stop",
                ApprovalAction::StopRun,
                &targeted_run,
                now,
            ),
            action: ControlAction::Stop,
            run_id: targeted_run.clone(),
            target_index: Some(0),
            ..NativeControlRequest::default()
        };
        let mut ledger = ApprovalLedger::default();
        let receipt = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &targeted,
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect("targeted fallback stop");
        assert_eq!(receipt.target_index, Some(0));
        assert_eq!(receipt.child_id.as_deref(), Some("child-0"));
        assert_eq!(
            receipt.upstream_control.as_deref(),
            Some("verified-termination-fallback")
        );
        let binding = load_binding(&data, &targeted_run).expect("binding");
        assert_eq!(binding.state, NativeRunState::Cancelled);
        assert!(binding.requires_user_action);
        let stop_dir = async_dir_for(&data, &targeted_run)
            .join("control")
            .join("stop-requests");
        let stop_file = std::fs::read_dir(&stop_dir)
            .expect("stop dir")
            .next()
            .expect("stop request")
            .expect("entry")
            .path();
        let written: Value =
            serde_json::from_str(&std::fs::read_to_string(stop_file).expect("read"))
                .expect("json");
        assert_eq!(written["type"], "stop");
        assert_eq!(written["targetIndex"], 0);
        assert_eq!(written["childId"], "child-0");

        // Whole-run stop acknowledges through the upstream stop inbox.
        let graceful = capability_config(|config| {
            config.limits.control_grace_ms = 1000;
        });
        crate::native_capabilities::write_advanced_capabilities(&data, &graceful).expect("graceful");
        let stop_run = test_run_id(131);
        create_binding(&data, &browser_draft(&data, &stop_run)).expect("binding");
        write_status_value(
            &data,
            &stop_run,
            &live_async_status(&stop_run, "running", json!([{"agent":"browser-operator","status":"running"}])),
        );
        let status_path = async_dir_for(&data, &stop_run).join("status.json");
        let stopped_status =
            live_async_status(&stop_run, "stopped", json!([{"agent":"browser-operator","status":"stopped"}]));
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            let tmp = status_path.with_extension("json.tmp");
            write_private_file(&tmp, &serde_json::to_vec(&stopped_status).expect("json"))
                .expect("write");
            std::fs::rename(&tmp, &status_path).expect("rename");
        });
        let stop = NativeControlRequest {
            approval: browser_approved(
                "browser-stop-graceful",
                ApprovalAction::StopRun,
                &stop_run,
                now,
            ),
            action: ControlAction::Stop,
            run_id: stop_run.clone(),
            ..NativeControlRequest::default()
        };
        let mut ledger = ApprovalLedger::default();
        let receipt = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &stop,
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect("graceful stop");
        writer.join().expect("writer");
        assert_eq!(receipt.state, "cancelled");
        let binding = load_binding(&data, &stop_run).expect("binding");
        assert_eq!(binding.state, NativeRunState::Cancelled);
        assert!(binding.requires_user_action);
        let stop_files = control_inbox_files(&data, &stop_run);
        assert!(
            stop_files.iter().any(|path| {
                path.parent()
                    .and_then(Path::file_name)
                    .and_then(|name| name.to_str())
                    == Some("stop-requests")
            }),
            "{stop_files:?}"
        );

        // Interrupt pauses the upstream run through interrupt.json.
        let interrupt_run = test_run_id(132);
        create_binding(&data, &browser_draft(&data, &interrupt_run)).expect("binding");
        write_status_value(
            &data,
            &interrupt_run,
            &live_async_status(&interrupt_run, "running", json!([{"agent":"browser-operator","status":"running"}])),
        );
        let status_path = async_dir_for(&data, &interrupt_run).join("status.json");
        let paused_status =
            live_async_status(&interrupt_run, "paused", json!([{"agent":"browser-operator","status":"paused"}]));
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            let tmp = status_path.with_extension("json.tmp");
            write_private_file(&tmp, &serde_json::to_vec(&paused_status).expect("json"))
                .expect("write");
            std::fs::rename(&tmp, &status_path).expect("rename");
        });
        let interrupt = NativeControlRequest {
            approval: browser_approved(
                "browser-interrupt-graceful",
                ApprovalAction::StopRun,
                &interrupt_run,
                now,
            ),
            action: ControlAction::Interrupt,
            run_id: interrupt_run.clone(),
            ..NativeControlRequest::default()
        };
        let mut ledger = ApprovalLedger::default();
        let receipt = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &interrupt,
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect("graceful interrupt");
        writer.join().expect("writer");
        assert_eq!(
            receipt.upstream_control.as_deref(),
            Some("upstream-interrupt-inbox")
        );
        assert_eq!(receipt.delivery_status.as_deref(), Some("interrupted"));
        let binding = load_binding(&data, &interrupt_run).expect("binding");
        assert_eq!(binding.state, NativeRunState::Interrupted);
        assert!(binding.requires_user_action);
        assert!(
            async_dir_for(&data, &interrupt_run)
                .join("control")
                .join("interrupt.json")
                .is_file()
        );

        // Missing authoritative status.json is rejected without inbox writes.
        let no_status_run = test_run_id(133);
        create_binding(&data, &browser_draft(&data, &no_status_run)).expect("binding");
        let no_status = NativeControlRequest {
            approval: browser_approved(
                "browser-stop-no-status",
                ApprovalAction::StopRun,
                &no_status_run,
                now,
            ),
            action: ControlAction::Stop,
            run_id: no_status_run.clone(),
            ..NativeControlRequest::default()
        };
        let mut ledger = ApprovalLedger::default();
        let error = control_browser_session_run(
            &data,
            BROWSER_OPERATOR_OWNER_SESSION,
            &no_status,
            true,
            now,
            grace,
            &mut ledger,
        )
        .expect_err("missing status");
        assert!(error.contains("authoritative status.json"), "{error}");
        assert!(control_inbox_files(&data, &no_status_run).is_empty());

        // Global switches remain off after browser stop/interrupt controls.
        let after = crate::native_capabilities::advanced_capabilities(&data).expect("caps after");
        assert!(!after.steer && !after.targeted_stop);
        let _ = std::fs::remove_dir_all(&root);
    }
}
