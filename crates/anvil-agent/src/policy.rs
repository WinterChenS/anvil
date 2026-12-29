//! Sentinel-style policy, approval, grant, idempotency and audit contracts.
//!
//! The policy engine is the host's independent authority: models and web pages
//! never grant permissions. Rules:
//!
//! * `read` requests are allowed automatically (and audited);
//! * `write` requests require an exact-scope grant; without one the engine
//!   creates a one-shot [`ApprovalTicket`];
//! * `sensitive_write` requests always require explicit approval and grants for
//!   them can only be one-shot (`once`); `session`/`task`/`time` grants are
//!   rejected;
//! * requests carrying `untrusted_context` (tainted by external page/tool text)
//!   escalate `write` and `sensitive_write` to explicit one-shot approval,
//!   ignoring session/task/time grants;
//! * a repeated `(agent, tool, idempotencyKey)` returns the cached result
//!   instead of executing the side effect twice;
//! * every decision, approval, denial, cached replay and execution result is
//!   written to an [`AuditLog`] with redacted, bounded summaries.
//!
//! The default [`InMemoryPolicyEngine`] keeps grants/approvals/cache in memory
//! and writes audit entries to either [`InMemoryAuditLog`] or the workspace's
//! append-only `audit.jsonl` via [`WorkspaceAuditLog`].

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::clock::{Clock, SystemClock, next_id};
use crate::error::{Error, Result};
use crate::events::AgentId;
use crate::file_util;
use crate::redact::{
    self, MAX_ID_BYTES, MAX_SUMMARY_BYTES, has_control_chars, sanitize_inline, sanitize_summary,
};
use crate::workspace::WorkspaceStore;

/// How long an approval ticket stays valid before it expires.
pub const APPROVAL_TTL_MS: u64 = 10 * 60 * 1000;
/// Maximum concurrent pending approval tickets.
pub const MAX_PENDING_APPROVALS: usize = 128;
/// Maximum stored grants.
pub const MAX_GRANTS: usize = 512;
/// Maximum cached idempotency results.
pub const MAX_IDEMPOTENCY_RECORDS: usize = 500;
/// Maximum audit entries retained by [`InMemoryAuditLog`].
pub const MAX_AUDIT_MEMORY: usize = 1_000;
/// Maximum audit entries returned by one `list` call.
pub const MAX_AUDIT_PAGE: usize = 500;
/// Maximum bytes read from an `audit.jsonl` file.
pub const MAX_AUDIT_LOG_BYTES: usize = 4 * 1024 * 1024;
/// Maximum bytes for one serialized audit line.
pub const MAX_AUDIT_LINE_BYTES: usize = 16 * 1024;
/// Maximum bytes for a scope key.
pub const MAX_SCOPE_KEY_BYTES: usize = 4 * 1024 + 64;

/// Tool/action risk classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskClass {
    Read,
    Write,
    SensitiveWrite,
}

impl RiskClass {
    /// Wire label (`read`, `write`, `sensitive_write`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::SensitiveWrite => "sensitive_write",
        }
    }

    /// True for write and sensitive write.
    #[must_use]
    pub fn requires_approval(self) -> bool {
        !matches!(self, Self::Read)
    }

    /// True for sensitive writes, which can never use a standing grant.
    #[must_use]
    pub fn is_sensitive(self) -> bool {
        matches!(self, Self::SensitiveWrite)
    }
}

/// Request passed to [`PolicyEngine::authorize`] / [`PolicyEngine::decide`].
/// `args_summary_redacted` must already be a redacted summary (use
/// [`PolicyRequest::with_args_value`] to build one safely); all fields are
/// defensively bounded and re-redacted before audit or ticket creation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyRequest {
    pub agent: AgentId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub tool: String,
    pub risk: RiskClass,
    pub scope_key: String,
    #[serde(default)]
    pub args_summary_redacted: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    #[serde(default)]
    pub untrusted_context: bool,
}

impl PolicyRequest {
    /// Build a request with an empty argument summary.
    #[must_use]
    pub fn new(agent: AgentId, tool: &str, risk: RiskClass, scope_key: &str) -> Self {
        Self {
            agent,
            task_id: None,
            tool: tool.trim().to_string(),
            risk,
            scope_key: scope_key.trim().to_string(),
            args_summary_redacted: "{}".to_string(),
            idempotency_key: None,
            untrusted_context: false,
        }
    }

    /// Attach a task id.
    #[must_use]
    pub fn with_task_id(mut self, task_id: &str) -> Self {
        self.task_id = Some(sanitize_inline(task_id.trim(), MAX_ID_BYTES));
        self
    }

    /// Redact and serialize tool arguments into the bounded summary.
    #[must_use]
    pub fn with_args_value(mut self, args: &Value) -> Self {
        self.args_summary_redacted = redact::redact_serialized(args, MAX_SUMMARY_BYTES);
        self
    }

    /// Set an already-redacted argument summary (bounded defensively).
    #[must_use]
    pub fn with_args_summary(mut self, summary: &str) -> Self {
        self.args_summary_redacted = sanitize_summary(summary, MAX_SUMMARY_BYTES);
        self
    }

    /// Attach the idempotency key.
    #[must_use]
    pub fn with_idempotency_key(mut self, key: &str) -> Self {
        self.idempotency_key = Some(sanitize_inline(key.trim(), MAX_ID_BYTES));
        self
    }

    /// Mark the request as tainted by external/untrusted content.
    #[must_use]
    pub fn untrusted(mut self) -> Self {
        self.untrusted_context = true;
        self
    }

    /// Set the untrusted flag explicitly.
    #[must_use]
    pub fn with_untrusted(mut self, untrusted: bool) -> Self {
        self.untrusted_context = untrusted;
        self
    }
}

/// Classification returned by [`PolicyEngine::decide`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "outcome",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum PolicyDecision {
    Allow,
    RequireApproval {
        approval_id: String,
        summary: String,
        scope_key: String,
        risk: RiskClass,
    },
    Deny {
        reason: String,
    },
}

/// Full authorization result returned by [`PolicyEngine::authorize`]. Use this
/// before executing a tool call: it distinguishes a fresh execution, a cached
/// idempotent replay, a pending approval and a denial.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "outcome",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Authorization {
    Execute {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant_id: Option<String>,
    },
    Replay {
        ok: bool,
        result_summary: String,
    },
    RequireApproval {
        approval_id: String,
        summary: String,
        scope_key: String,
        risk: RiskClass,
    },
    Denied {
        reason: String,
    },
}

/// Scope/lifetime of a grant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum GrantKind {
    /// One execution; consumed by the first matching `authorize`.
    Once,
    /// Standing until the session ends (host-managed lifetime).
    Session,
    /// Standing for one task; the caller encodes the task id in `scope_key`.
    Task,
    /// Expires after `ttlMs` milliseconds from approval.
    Time { ttl_ms: u64 },
}

/// Pending capability approval created by a `require_approval` decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalTicket {
    pub id: String,
    pub agent: AgentId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub tool: String,
    pub scope_key: String,
    pub risk: RiskClass,
    pub summary: String,
    pub created_at: u64,
    pub expires_at: u64,
}

impl ApprovalTicket {
    /// True once the clock reaches `expires_at`.
    #[must_use]
    pub fn is_expired_at(&self, now_ms: u64) -> bool {
        now_ms >= self.expires_at
    }
}

/// A granted capability. `scope_key` and `risk` are matched exactly; `expires_at
/// == None` means non-expiring (session/task grants).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Grant {
    pub id: String,
    pub scope_key: String,
    pub risk: RiskClass,
    pub kind: GrantKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    pub created_at: u64,
    pub granted_by: String,
}

impl Grant {
    /// Build a validated grant with an allocated id and computed expiry.
    pub fn new(
        scope_key: &str,
        risk: RiskClass,
        kind: GrantKind,
        created_at: u64,
        granted_by: &str,
    ) -> Result<Self> {
        let expires_at = match &kind {
            GrantKind::Once => None,
            GrantKind::Time { ttl_ms } => Some(created_at.saturating_add(*ttl_ms)),
            GrantKind::Session | GrantKind::Task => None,
        };
        let grant = Self {
            id: next_id("grant"),
            scope_key: scope_key.trim().to_string(),
            risk,
            kind,
            expires_at,
            created_at,
            granted_by: granted_by.trim().to_string(),
        };
        normalize_grant(grant)
    }

    /// Whether the grant is still valid at `now_ms`.
    #[must_use]
    pub fn is_valid_at(&self, now_ms: u64) -> bool {
        self.expires_at.is_none_or(|expires| now_ms < expires)
    }

    /// Whether this grant is one-shot.
    #[must_use]
    pub fn is_one_shot(&self) -> bool {
        matches!(self.kind, GrantKind::Once)
    }
}

/// Cached result of an idempotent tool execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdempotentRecord {
    pub ok: bool,
    pub result_summary: String,
    pub recorded_at: u64,
}

/// Audit decision class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditDecision {
    Allow,
    RequireApproval,
    Deny,
    Replay,
}

impl AuditDecision {
    /// Wire label.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::RequireApproval => "require_approval",
            Self::Deny => "deny",
            Self::Replay => "replay",
        }
    }
}

/// One append-only audit entry. Summaries are redacted and bounded; no field
/// may carry a credential value or model thinking text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEntry {
    pub id: String,
    pub at: u64,
    pub agent: AgentId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub tool: String,
    pub risk: RiskClass,
    pub decision: AuditDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_key: Option<String>,
    #[serde(default)]
    pub args_summary: String,
    #[serde(default)]
    pub result_summary: String,
    #[serde(default)]
    pub untrusted_context: bool,
}

impl AuditEntry {
    /// Build a normalized audit entry (bounded, control-free summaries).
    #[must_use]
    pub fn new(
        at: u64,
        agent: AgentId,
        tool: &str,
        risk: RiskClass,
        decision: AuditDecision,
        args_summary: &str,
        result_summary: &str,
    ) -> Self {
        Self {
            id: next_id("audit"),
            at,
            agent,
            task_id: None,
            tool: sanitize_inline(tool.trim(), MAX_ID_BYTES),
            risk,
            decision,
            grant_id: None,
            scope_key: None,
            args_summary: sanitize_summary(args_summary, MAX_SUMMARY_BYTES),
            result_summary: sanitize_summary(result_summary, MAX_SUMMARY_BYTES),
            untrusted_context: false,
        }
    }

    /// Attach a task id.
    #[must_use]
    pub fn with_task_id(mut self, task_id: &str) -> Self {
        self.task_id = Some(sanitize_inline(task_id.trim(), MAX_ID_BYTES));
        self
    }

    /// Attach a grant id.
    #[must_use]
    pub fn with_grant_id(mut self, grant_id: &str) -> Self {
        self.grant_id = Some(sanitize_inline(grant_id.trim(), MAX_ID_BYTES));
        self
    }

    /// Attach the policy scope key the decision was evaluated against.
    #[must_use]
    pub fn with_scope_key(mut self, scope_key: &str) -> Self {
        let clean = sanitize_inline(scope_key.trim(), MAX_SCOPE_KEY_BYTES);
        self.scope_key = if clean.is_empty() { None } else { Some(clean) };
        self
    }

    /// Mark the entry as associated with untrusted context.
    #[must_use]
    pub fn with_untrusted(mut self, untrusted: bool) -> Self {
        self.untrusted_context = untrusted;
        self
    }
}

/// Append-only audit sink. Implementations bound their retained history and
/// intentionally expose no delete/clear method so agents cannot tamper with
/// the audit trail.
pub trait AuditLog: Send + Sync {
    /// Append one entry.
    fn append(&self, entry: &AuditEntry) -> Result<()>;
    /// Return up to `limit` newest entries in chronological order, capped at
    /// [`MAX_AUDIT_PAGE`].
    fn list(&self, limit: usize) -> Result<Vec<AuditEntry>>;
}

/// Bounded in-memory audit sink for tests and ephemeral hosts.
#[derive(Debug, Default)]
pub struct InMemoryAuditLog {
    entries: Mutex<VecDeque<AuditEntry>>,
}

impl InMemoryAuditLog {
    /// Empty audit log.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of retained entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.lock().map_or(0, |guard| guard.len())
    }

    /// True when no entries are retained.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl AuditLog for InMemoryAuditLog {
    fn append(&self, entry: &AuditEntry) -> Result<()> {
        let mut guard = self
            .entries
            .lock()
            .map_err(|_| Error::Io("audit log lock poisoned".to_string()))?;
        guard.push_back(entry.clone());
        while guard.len() > MAX_AUDIT_MEMORY {
            guard.pop_front();
        }
        Ok(())
    }

    fn list(&self, limit: usize) -> Result<Vec<AuditEntry>> {
        let capped = limit.min(MAX_AUDIT_PAGE);
        if capped == 0 {
            return Ok(Vec::new());
        }
        let guard = self
            .entries
            .lock()
            .map_err(|_| Error::Io("audit log lock poisoned".to_string()))?;
        let skip = guard.len().saturating_sub(capped);
        Ok(guard.iter().skip(skip).cloned().collect())
    }
}

/// Append-only file-backed audit log (`audit.jsonl` in a workspace root).
/// Reads tolerate a corrupt line or truncated tail and only inspect the newest
/// [`MAX_AUDIT_LOG_BYTES`].
#[derive(Debug)]
pub struct WorkspaceAuditLog {
    path: PathBuf,
    lock: Mutex<()>,
}

impl WorkspaceAuditLog {
    /// Back an audit log by an explicit JSONL path.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            lock: Mutex::new(()),
        }
    }

    /// Back an audit log by `<workspace>/audit.jsonl`.
    #[must_use]
    pub fn for_workspace(workspace: &WorkspaceStore) -> Self {
        Self::new(workspace.audit_log_path())
    }

    /// Path of the JSONL file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl AuditLog for WorkspaceAuditLog {
    fn append(&self, entry: &AuditEntry) -> Result<()> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| Error::Io("audit file lock poisoned".to_string()))?;
        let line = serde_json::to_string(entry)?;
        if line.len() > MAX_AUDIT_LINE_BYTES {
            return Err(Error::Bounded(format!(
                "audit entry exceeds {MAX_AUDIT_LINE_BYTES} bytes"
            )));
        }
        let mut bytes = line.into_bytes();
        bytes.push(b'\n');
        file_util::append_bytes(&self.path, &bytes)
    }

    fn list(&self, limit: usize) -> Result<Vec<AuditEntry>> {
        let capped = limit.min(MAX_AUDIT_PAGE);
        if capped == 0 {
            return Ok(Vec::new());
        }
        let _guard = self
            .lock
            .lock()
            .map_err(|_| Error::Io("audit file lock poisoned".to_string()))?;
        let bytes = match file_util::read_tail(&self.path, MAX_AUDIT_LOG_BYTES) {
            Ok(bytes) => bytes,
            Err(Error::NotFound(_)) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let text = String::from_utf8_lossy(&bytes);
        let mut entries: Vec<AuditEntry> = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(entry) = serde_json::from_str::<AuditEntry>(trimmed) {
                entries.push(entry);
            }
        }
        let skip = entries.len().saturating_sub(capped);
        Ok(entries.into_iter().skip(skip).collect())
    }
}

/// Independent policy authority contract.
pub trait PolicyEngine {
    /// Full authorization before executing a tool call: accounts for cached
    /// idempotency results, grants, untrusted escalation and approvals.
    fn authorize(&mut self, request: &PolicyRequest) -> Result<Authorization>;
    /// Classification view of [`Self::authorize`] (same side effects on tickets,
    /// grants and audit). Callers that will execute a tool call should use
    /// `authorize` once instead of calling both.
    fn decide(&mut self, request: &PolicyRequest) -> Result<PolicyDecision>;
    /// Record an externally obtained grant (e.g. migrated settings). Sensitive
    /// writes may only be recorded as one-shot grants.
    fn record_grant(&mut self, grant: Grant) -> Result<()>;
    /// Approve a pending ticket. Agents cannot approve their own request;
    /// sensitive writes only accept [`GrantKind::Once`].
    fn approve(&mut self, approval_id: &str, kind: GrantKind, approver: &str) -> Result<Grant>;
    /// Deny a pending ticket and audit the denial.
    fn deny(&mut self, approval_id: &str, approver: &str, reason: &str) -> Result<()>;
    /// Non-mutating lookup of a currently valid grant matching scope and risk.
    fn check_grant(&self, scope_key: &str, risk: RiskClass) -> Option<Grant>;
    /// Non-mutating predicate: true when the request would be allowed without a
    /// new approval (read, cached replay, or matching valid grant under the
    /// untrusted/sensitive escalation rules).
    fn is_approved(&self, request: &PolicyRequest) -> bool;
    /// Cache the outcome of an idempotent execution.
    fn record_result(
        &mut self,
        request: &PolicyRequest,
        ok: bool,
        result_summary: &str,
    ) -> Result<()>;
    /// Look up a cached idempotent result without recording an audit entry.
    fn cached_result(&self, request: &PolicyRequest) -> Option<IdempotentRecord>;
    /// Currently pending, unexpired approval tickets.
    fn pending_approvals(&self) -> Vec<ApprovalTicket>;
}

fn normalize_optional_id(
    raw: Option<&str>,
    label: &str,
    invalid_reason: &'static str,
) -> std::result::Result<Option<String>, &'static str> {
    let Some(value) = raw else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > MAX_ID_BYTES || has_control_chars(trimmed) {
        return Err(invalid_reason);
    }
    let _ = label;
    Ok(Some(trimmed.to_string()))
}

struct NormalizedRequest {
    tool: String,
    task_id: Option<String>,
    scope_key: String,
    args_summary: String,
    idempotency_key: Option<String>,
}

fn normalize_request(
    request: &PolicyRequest,
) -> std::result::Result<NormalizedRequest, &'static str> {
    let tool = request.tool.trim();
    if tool.is_empty()
        || tool.len() > MAX_ID_BYTES
        || !tool.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.' | ':')
        })
    {
        return Err("invalid_tool");
    }
    let task_id = normalize_optional_id(request.task_id.as_deref(), "taskId", "invalid_task_id")?;
    let scope_key = request.scope_key.trim();
    if scope_key.is_empty() || scope_key.len() > MAX_SCOPE_KEY_BYTES || has_control_chars(scope_key)
    {
        return Err("invalid_scope_key");
    }
    let idempotency_key = normalize_optional_id(
        request.idempotency_key.as_deref(),
        "idempotencyKey",
        "invalid_idempotency_key",
    )?;
    Ok(NormalizedRequest {
        tool: tool.to_string(),
        task_id,
        scope_key: scope_key.to_string(),
        args_summary: sanitize_summary(&request.args_summary_redacted, MAX_SUMMARY_BYTES),
        idempotency_key,
    })
}

fn cache_key(agent: &AgentId, tool: &str, key: &str) -> String {
    format!("{}\u{1f}{tool}\u{1f}{key}", agent.as_str())
}

fn normalize_grant(mut grant: Grant) -> Result<Grant> {
    let id = grant.id.trim();
    if id.is_empty() || id.len() > MAX_ID_BYTES || has_control_chars(id) {
        return Err(Error::Invalid(
            "grant id must be 1..=MAX_ID_BYTES without control characters".to_string(),
        ));
    }
    let scope = grant.scope_key.trim();
    if scope.is_empty() || scope.len() > MAX_SCOPE_KEY_BYTES || has_control_chars(scope) {
        return Err(Error::Invalid(
            "grant scopeKey must be 1..=MAX_SCOPE_KEY_BYTES without control characters".to_string(),
        ));
    }
    let granted_by = grant.granted_by.trim();
    if granted_by.is_empty() || granted_by.len() > MAX_ID_BYTES || has_control_chars(granted_by) {
        return Err(Error::Invalid(
            "grant grantedBy must be 1..=MAX_ID_BYTES without control characters".to_string(),
        ));
    }
    if grant.risk == RiskClass::SensitiveWrite && !matches!(grant.kind, GrantKind::Once) {
        return Err(Error::Rejected(
            "sensitive_write grants must be one-shot".to_string(),
        ));
    }
    if let GrantKind::Time { ttl_ms } = grant.kind {
        if ttl_ms == 0 {
            return Err(Error::Invalid(
                "time grant ttlMs must be greater than zero".to_string(),
            ));
        }
        if grant.expires_at.is_none() {
            return Err(Error::Invalid("time grants require expiresAt".to_string()));
        }
    }
    if let Some(expires_at) = grant.expires_at
        && expires_at <= grant.created_at
    {
        return Err(Error::Rejected(
            "grant is already expired at creation time".to_string(),
        ));
    }
    grant.id = id.to_string();
    grant.scope_key = scope.to_string();
    grant.granted_by = granted_by.to_string();
    Ok(grant)
}

fn normalize_approver(approver: &str, ticket: &ApprovalTicket) -> Result<String> {
    let trimmed = approver.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_ID_BYTES || has_control_chars(trimmed) {
        return Err(Error::Invalid(
            "approver must be 1..=MAX_ID_BYTES without control characters".to_string(),
        ));
    }
    let lowered = trimmed.to_ascii_lowercase();
    if lowered == ticket.agent.as_str()
        || lowered.starts_with("subagent:")
        || matches!(
            lowered.as_str(),
            "anvi" | "browser-operator" | "model" | "assistant"
        )
    {
        return Err(Error::Rejected(
            "agents cannot approve or deny their own requests".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

/// Reference [`PolicyEngine`] implementation.
pub struct InMemoryPolicyEngine {
    clock: Arc<dyn Clock>,
    audit: Box<dyn AuditLog>,
    approvals: Vec<ApprovalTicket>,
    grants: Vec<Grant>,
    idempotency: VecDeque<(String, IdempotentRecord)>,
}

impl InMemoryPolicyEngine {
    /// Engine on `clock` with an [`InMemoryAuditLog`].
    #[must_use]
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self::with_audit(clock, Box::new(InMemoryAuditLog::new()))
    }

    /// Engine on `clock` with a caller-supplied audit sink (for example
    /// [`WorkspaceAuditLog`]).
    #[must_use]
    pub fn with_audit(clock: Arc<dyn Clock>, audit: Box<dyn AuditLog>) -> Self {
        Self {
            clock,
            audit,
            approvals: Vec::new(),
            grants: Vec::new(),
            idempotency: VecDeque::new(),
        }
    }

    /// Engine on the system clock.
    #[must_use]
    pub fn system() -> Self {
        Self::new(Arc::new(SystemClock))
    }

    /// Borrow the audit sink.
    #[must_use]
    pub fn audit(&self) -> &dyn AuditLog {
        self.audit.as_ref()
    }

    fn prune(&mut self, now_ms: u64) {
        self.grants.retain(|grant| grant.is_valid_at(now_ms));
        self.approvals
            .retain(|ticket| !ticket.is_expired_at(now_ms));
    }

    fn lookup_idempotent(
        &self,
        agent: &AgentId,
        tool: &str,
        key: &str,
    ) -> Option<IdempotentRecord> {
        let wanted = cache_key(agent, tool, key);
        self.idempotency
            .iter()
            .find(|(existing, _)| existing == &wanted)
            .map(|(_, record)| record.clone())
    }

    fn find_grant_index(
        &self,
        scope_key: &str,
        risk: RiskClass,
        now_ms: u64,
        one_shot_only: bool,
    ) -> Option<usize> {
        let mut best: Option<usize> = None;
        for (index, grant) in self.grants.iter().enumerate() {
            if grant.scope_key != scope_key || grant.risk != risk || !grant.is_valid_at(now_ms) {
                continue;
            }
            let is_once = grant.is_one_shot();
            if one_shot_only && !is_once {
                continue;
            }
            match best {
                None => best = Some(index),
                Some(current) => {
                    let current_is_once = self.grants[current].is_one_shot();
                    if is_once && !current_is_once {
                        best = Some(index);
                    }
                }
            }
        }
        best
    }

    fn record_audit(&self, mut entry: AuditEntry) -> Result<()> {
        if entry.id.trim().is_empty() {
            entry.id = next_id("audit");
        } else {
            entry.id = sanitize_inline(entry.id.trim(), MAX_ID_BYTES);
        }
        entry.tool = sanitize_inline(entry.tool.trim(), MAX_ID_BYTES);
        entry.task_id = entry.task_id.and_then(|task_id| {
            let clean = sanitize_inline(task_id.trim(), MAX_ID_BYTES);
            if clean.is_empty() { None } else { Some(clean) }
        });
        entry.grant_id = entry.grant_id.and_then(|grant_id| {
            let clean = sanitize_inline(grant_id.trim(), MAX_ID_BYTES);
            if clean.is_empty() { None } else { Some(clean) }
        });
        entry.scope_key = entry.scope_key.and_then(|scope_key| {
            let clean = sanitize_inline(scope_key.trim(), MAX_SCOPE_KEY_BYTES);
            if clean.is_empty() { None } else { Some(clean) }
        });
        entry.args_summary = sanitize_summary(&entry.args_summary, MAX_SUMMARY_BYTES);
        entry.result_summary = sanitize_summary(&entry.result_summary, MAX_SUMMARY_BYTES);
        self.audit.append(&entry)
    }

    fn deny_invalid(
        &self,
        request: &PolicyRequest,
        normalized: Option<&NormalizedRequest>,
        now_ms: u64,
        reason: &'static str,
    ) -> Result<Authorization> {
        let entry = AuditEntry {
            id: next_id("audit"),
            at: now_ms,
            agent: request.agent.clone(),
            task_id: normalized.and_then(|value| value.task_id.clone()),
            tool: normalized
                .map(|value| value.tool.clone())
                .unwrap_or_else(|| sanitize_inline(request.tool.trim(), MAX_ID_BYTES)),
            risk: request.risk,
            decision: AuditDecision::Deny,
            grant_id: None,
            args_summary: normalized.map_or_else(
                || sanitize_summary(&request.args_summary_redacted, MAX_SUMMARY_BYTES),
                |value| value.args_summary.clone(),
            ),
            result_summary: reason.to_string(),
            untrusted_context: request.untrusted_context,
            scope_key: normalized.map(|value| value.scope_key.clone()),
        };
        self.record_audit(entry)?;
        Ok(Authorization::Denied {
            reason: reason.to_string(),
        })
    }
}

impl PolicyEngine for InMemoryPolicyEngine {
    fn authorize(&mut self, request: &PolicyRequest) -> Result<Authorization> {
        let now = self.clock.now_ms();
        self.prune(now);
        let normalized = match normalize_request(request) {
            Ok(normalized) => normalized,
            Err(reason) => return self.deny_invalid(request, None, now, reason),
        };

        if let Some(key) = &normalized.idempotency_key
            && let Some(record) = self.lookup_idempotent(&request.agent, &normalized.tool, key)
        {
            let entry = AuditEntry {
                id: next_id("audit"),
                at: now,
                agent: request.agent.clone(),
                task_id: normalized.task_id.clone(),
                tool: normalized.tool.clone(),
                risk: request.risk,
                decision: AuditDecision::Replay,
                grant_id: None,
                args_summary: normalized.args_summary.clone(),
                result_summary: record.result_summary.clone(),
                untrusted_context: request.untrusted_context,
                scope_key: Some(normalized.scope_key.clone()),
            };
            self.record_audit(entry)?;
            return Ok(Authorization::Replay {
                ok: record.ok,
                result_summary: record.result_summary,
            });
        }

        if request.risk == RiskClass::Read {
            let entry = AuditEntry {
                id: next_id("audit"),
                at: now,
                agent: request.agent.clone(),
                task_id: normalized.task_id.clone(),
                tool: normalized.tool.clone(),
                risk: request.risk,
                decision: AuditDecision::Allow,
                grant_id: None,
                args_summary: normalized.args_summary.clone(),
                result_summary: "read allowed".to_string(),
                untrusted_context: request.untrusted_context,
                scope_key: Some(normalized.scope_key.clone()),
            };
            self.record_audit(entry)?;
            return Ok(Authorization::Execute { grant_id: None });
        }

        let one_shot_only = request.risk == RiskClass::SensitiveWrite || request.untrusted_context;
        if let Some(index) =
            self.find_grant_index(&normalized.scope_key, request.risk, now, one_shot_only)
        {
            let grant = self.grants[index].clone();
            let one_shot = grant.is_one_shot();
            let grant_id = grant.id;
            if one_shot {
                self.grants.remove(index);
            }
            let result_summary =
                if request.untrusted_context && request.risk != RiskClass::SensitiveWrite {
                    "allowed by explicit one-shot approval; untrusted context escalated"
                } else if request.risk == RiskClass::SensitiveWrite {
                    "allowed by explicit one-shot approval; sensitive write"
                } else {
                    "allowed by grant"
                };
            let entry = AuditEntry {
                id: next_id("audit"),
                at: now,
                agent: request.agent.clone(),
                task_id: normalized.task_id.clone(),
                tool: normalized.tool.clone(),
                risk: request.risk,
                decision: AuditDecision::Allow,
                grant_id: Some(grant_id.clone()),
                args_summary: normalized.args_summary.clone(),
                result_summary: result_summary.to_string(),
                untrusted_context: request.untrusted_context,
                scope_key: Some(normalized.scope_key.clone()),
            };
            self.record_audit(entry)?;
            return Ok(Authorization::Execute {
                grant_id: Some(grant_id),
            });
        }

        if self.approvals.len() >= MAX_PENDING_APPROVALS {
            return self.deny_invalid(request, Some(&normalized), now, "approval_queue_full");
        }

        let mut summary = format!(
            "Approve {} action '{}' on '{}'",
            request.risk.as_str(),
            normalized.tool,
            normalized.scope_key
        );
        if request.risk == RiskClass::SensitiveWrite {
            summary.push_str(" (sensitive write: explicit one-shot approval required)");
        } else if request.untrusted_context {
            summary.push_str(" (requested while handling untrusted content)");
        }
        let summary = redact::truncate_with_ellipsis(&summary, MAX_SUMMARY_BYTES);
        let approval_id = next_id("approval");
        let ticket = ApprovalTicket {
            id: approval_id.clone(),
            agent: request.agent.clone(),
            task_id: normalized.task_id.clone(),
            tool: normalized.tool.clone(),
            scope_key: normalized.scope_key.clone(),
            risk: request.risk,
            summary: summary.clone(),
            created_at: now,
            expires_at: now.saturating_add(APPROVAL_TTL_MS),
        };
        self.approvals.push(ticket);
        let entry = AuditEntry {
            id: next_id("audit"),
            at: now,
            agent: request.agent.clone(),
            task_id: normalized.task_id.clone(),
            tool: normalized.tool.clone(),
            risk: request.risk,
            decision: AuditDecision::RequireApproval,
            grant_id: None,
            args_summary: normalized.args_summary,
            result_summary: format!("approval requested: {summary}"),
            untrusted_context: request.untrusted_context,
            scope_key: Some(normalized.scope_key.clone()),
        };
        self.record_audit(entry)?;
        Ok(Authorization::RequireApproval {
            approval_id,
            summary,
            scope_key: normalized.scope_key,
            risk: request.risk,
        })
    }

    fn decide(&mut self, request: &PolicyRequest) -> Result<PolicyDecision> {
        match self.authorize(request)? {
            Authorization::Execute { .. } | Authorization::Replay { .. } => {
                Ok(PolicyDecision::Allow)
            }
            Authorization::RequireApproval {
                approval_id,
                summary,
                scope_key,
                risk,
            } => Ok(PolicyDecision::RequireApproval {
                approval_id,
                summary,
                scope_key,
                risk,
            }),
            Authorization::Denied { reason } => Ok(PolicyDecision::Deny { reason }),
        }
    }

    fn record_grant(&mut self, grant: Grant) -> Result<()> {
        let grant = normalize_grant(grant)?;
        let now = self.clock.now_ms();
        self.prune(now);
        if !grant.is_valid_at(now) {
            return Err(Error::Rejected(
                "cannot record an already expired grant".to_string(),
            ));
        }
        if self.grants.iter().any(|existing| existing.id == grant.id) {
            return Err(Error::Rejected(format!(
                "duplicate grant id '{}'",
                grant.id
            )));
        }
        if self.grants.len() >= MAX_GRANTS {
            return Err(Error::Bounded(format!(
                "policy engine already stores {MAX_GRANTS} grants"
            )));
        }
        self.grants.push(grant);
        Ok(())
    }

    fn approve(&mut self, approval_id: &str, kind: GrantKind, approver: &str) -> Result<Grant> {
        let now = self.clock.now_ms();
        let id = approval_id.trim();
        if id.is_empty() {
            return Err(Error::Invalid("approval id must not be empty".to_string()));
        }
        let Some(index) = self.approvals.iter().position(|ticket| ticket.id == id) else {
            return Err(Error::NotFound(format!("approval '{id}' not found")));
        };
        let ticket = self.approvals[index].clone();
        let approver = normalize_approver(approver, &ticket)?;
        if ticket.is_expired_at(now) {
            self.approvals.remove(index);
            let entry = AuditEntry {
                id: next_id("audit"),
                at: now,
                agent: ticket.agent.clone(),
                task_id: ticket.task_id.clone(),
                tool: ticket.tool.clone(),
                risk: ticket.risk,
                decision: AuditDecision::Deny,
                grant_id: None,
                args_summary: "approval".to_string(),
                result_summary: format!("approval expired: {}", ticket.summary),
                untrusted_context: false,
                scope_key: Some(ticket.scope_key.clone()),
            };
            self.record_audit(entry)?;
            return Err(Error::Rejected("approval ticket has expired".to_string()));
        }
        if ticket.risk == RiskClass::SensitiveWrite && kind != GrantKind::Once {
            return Err(Error::Rejected(
                "sensitive_write approvals must be one-shot (once)".to_string(),
            ));
        }
        if let GrantKind::Time { ttl_ms } = kind
            && ttl_ms == 0
        {
            return Err(Error::Rejected(
                "time grant ttlMs must be greater than zero".to_string(),
            ));
        }
        self.approvals.remove(index);
        let expires_at = match &kind {
            GrantKind::Once => Some(ticket.expires_at),
            GrantKind::Time { ttl_ms } => Some(now.saturating_add(*ttl_ms)),
            GrantKind::Session | GrantKind::Task => None,
        };
        let grant = Grant {
            id: next_id("grant"),
            scope_key: ticket.scope_key.clone(),
            risk: ticket.risk,
            kind,
            expires_at,
            created_at: now,
            granted_by: approver.clone(),
        };
        self.grants.retain(|existing| existing.is_valid_at(now));
        if self.grants.len() >= MAX_GRANTS {
            self.grants.remove(0);
        }
        self.grants.push(grant.clone());
        let entry = AuditEntry {
            id: next_id("audit"),
            at: now,
            agent: ticket.agent.clone(),
            task_id: ticket.task_id.clone(),
            tool: ticket.tool.clone(),
            risk: ticket.risk,
            decision: AuditDecision::Allow,
            grant_id: Some(grant.id.clone()),
            args_summary: "approval".to_string(),
            result_summary: format!("approved by {approver}: {}", ticket.summary),
            untrusted_context: false,
            scope_key: Some(ticket.scope_key.clone()),
        };
        self.record_audit(entry)?;
        Ok(grant)
    }

    fn deny(&mut self, approval_id: &str, approver: &str, reason: &str) -> Result<()> {
        let now = self.clock.now_ms();
        let id = approval_id.trim();
        if id.is_empty() {
            return Err(Error::Invalid("approval id must not be empty".to_string()));
        }
        let Some(index) = self.approvals.iter().position(|ticket| ticket.id == id) else {
            return Err(Error::NotFound(format!("approval '{id}' not found")));
        };
        let ticket = self.approvals[index].clone();
        let approver = normalize_approver(approver, &ticket)?;
        self.approvals.remove(index);
        let reason = sanitize_summary(reason.trim(), MAX_SUMMARY_BYTES);
        let entry = AuditEntry {
            id: next_id("audit"),
            at: now,
            agent: ticket.agent.clone(),
            task_id: ticket.task_id.clone(),
            tool: ticket.tool.clone(),
            risk: ticket.risk,
            decision: AuditDecision::Deny,
            grant_id: None,
            args_summary: "approval".to_string(),
            result_summary: format!("denied by {approver}: {reason}"),
            untrusted_context: false,
            scope_key: Some(ticket.scope_key.clone()),
        };
        self.record_audit(entry)?;
        Ok(())
    }

    fn check_grant(&self, scope_key: &str, risk: RiskClass) -> Option<Grant> {
        let now = self.clock.now_ms();
        let one_shot_only = risk == RiskClass::SensitiveWrite;
        self.find_grant_index(scope_key, risk, now, one_shot_only)
            .and_then(|index| self.grants.get(index).cloned())
    }

    fn is_approved(&self, request: &PolicyRequest) -> bool {
        let Ok(normalized) = normalize_request(request) else {
            return false;
        };
        if request.risk == RiskClass::Read {
            return true;
        }
        if let Some(key) = &normalized.idempotency_key
            && self
                .lookup_idempotent(&request.agent, &normalized.tool, key)
                .is_some()
        {
            return true;
        }
        let now = self.clock.now_ms();
        let one_shot_only = request.risk == RiskClass::SensitiveWrite || request.untrusted_context;
        self.find_grant_index(&normalized.scope_key, request.risk, now, one_shot_only)
            .is_some()
    }

    fn record_result(
        &mut self,
        request: &PolicyRequest,
        ok: bool,
        result_summary: &str,
    ) -> Result<()> {
        let normalized =
            normalize_request(request).map_err(|reason| Error::Invalid(reason.to_string()))?;
        let Some(key) = normalized.idempotency_key else {
            return Ok(());
        };
        let cache = cache_key(&request.agent, &normalized.tool, &key);
        if self
            .idempotency
            .iter()
            .any(|(existing, _)| existing == &cache)
        {
            // Never overwrite the first recorded outcome for a key.
            return Ok(());
        }
        let record = IdempotentRecord {
            ok,
            result_summary: sanitize_summary(result_summary, MAX_SUMMARY_BYTES),
            recorded_at: self.clock.now_ms(),
        };
        while self.idempotency.len() >= MAX_IDEMPOTENCY_RECORDS {
            self.idempotency.pop_front();
        }
        self.idempotency.push_back((cache, record));
        Ok(())
    }

    fn cached_result(&self, request: &PolicyRequest) -> Option<IdempotentRecord> {
        let normalized = normalize_request(request).ok()?;
        let key = normalized.idempotency_key?;
        self.lookup_idempotent(&request.agent, &normalized.tool, &key)
    }

    fn pending_approvals(&self) -> Vec<ApprovalTicket> {
        let now = self.clock.now_ms();
        self.approvals
            .iter()
            .filter(|ticket| !ticket.is_expired_at(now))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;
    use crate::test_support::TempDir;
    use serde_json::json;

    const NOW: u64 = 1_700_000_000_000;

    fn clock() -> Arc<ManualClock> {
        Arc::new(ManualClock::new(NOW))
    }

    fn engine(clock: Arc<ManualClock>) -> InMemoryPolicyEngine {
        InMemoryPolicyEngine::new(clock)
    }

    fn write_request(scope: &str) -> PolicyRequest {
        PolicyRequest::new(AgentId::anvi(), "workspace.write", RiskClass::Write, scope)
    }

    fn sensitive_request(scope: &str) -> PolicyRequest {
        PolicyRequest::new(
            AgentId::anvi(),
            "browser.act",
            RiskClass::SensitiveWrite,
            scope,
        )
    }

    #[test]
    fn read_requests_are_auto_allowed_and_audited() {
        let mut engine = engine(clock());
        let request = PolicyRequest::new(
            AgentId::anvi(),
            "workspace.read",
            RiskClass::Read,
            "workspace:workspace-default",
        );
        assert!(engine.is_approved(&request));
        let authorization = engine.authorize(&request).expect("authorize");
        assert_eq!(authorization, Authorization::Execute { grant_id: None });
        assert_eq!(
            engine.decide(&request).expect("decide"),
            PolicyDecision::Allow
        );
        let entries = engine.audit().list(10).expect("audit");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].decision, AuditDecision::Allow);
        assert_eq!(entries[0].tool, "workspace.read");
        assert!(entries[0].grant_id.is_none());
        assert!(engine.is_empty_approvals_for_test());
    }

    impl InMemoryPolicyEngine {
        fn is_empty_approvals_for_test(&self) -> bool {
            self.approvals.is_empty()
        }
    }

    #[test]
    fn write_requires_approval_and_agents_cannot_self_approve() {
        let mut engine = engine(clock());
        let request = write_request("workspace:workspace-default");
        let decision = engine.decide(&request).expect("decide");
        let PolicyDecision::RequireApproval {
            approval_id,
            summary,
            scope_key,
            risk,
        } = decision
        else {
            panic!("expected require_approval");
        };
        assert_eq!(scope_key, "workspace:workspace-default");
        assert_eq!(risk, RiskClass::Write);
        assert!(summary.contains("workspace.write"));
        assert!(summary.contains("workspace:workspace-default"));
        assert_eq!(engine.pending_approvals().len(), 1);
        assert!(engine.pending_approvals()[0].expires_at == NOW + APPROVAL_TTL_MS);

        assert_eq!(
            engine
                .approve(&approval_id, GrantKind::Once, "anvi")
                .err()
                .expect("self approve")
                .code(),
            "rejected"
        );
        assert_eq!(
            engine
                .approve(&approval_id, GrantKind::Once, "subagent:scout")
                .err()
                .expect("subagent")
                .code(),
            "rejected"
        );
        assert!(engine.approve(&approval_id, GrantKind::Once, " ").is_err());
        // A rejected approver attempt does not consume the ticket.
        assert_eq!(engine.pending_approvals().len(), 1);
        let grant = engine
            .approve(&approval_id, GrantKind::Once, "user")
            .expect("approve");
        assert!(grant.is_one_shot());
        assert_eq!(grant.granted_by, "user");
        assert_eq!(engine.pending_approvals().len(), 0);
        assert_eq!(
            engine
                .approve(&approval_id, GrantKind::Once, "user")
                .err()
                .expect("consumed")
                .code(),
            "not_found"
        );
    }

    #[test]
    fn one_shot_grant_authorizes_once_then_requires_approval_again() {
        let mut engine = engine(clock());
        let request = write_request("workspace:workspace-default");
        let PolicyDecision::RequireApproval { approval_id, .. } =
            engine.decide(&request).expect("decide")
        else {
            panic!("expected approval");
        };
        let grant = engine
            .approve(&approval_id, GrantKind::Once, "user")
            .expect("approve");
        let first = engine.authorize(&request).expect("authorize");
        assert_eq!(
            first,
            Authorization::Execute {
                grant_id: Some(grant.id.clone())
            }
        );
        let second = engine.authorize(&request).expect("authorize");
        assert!(matches!(second, Authorization::RequireApproval { .. }));
        assert!(engine.pending_approvals().len() == 1);
        let entries = engine.audit().list(10).expect("audit");
        let decisions: Vec<AuditDecision> = entries.iter().map(|entry| entry.decision).collect();
        assert_eq!(
            decisions,
            vec![
                AuditDecision::RequireApproval,
                AuditDecision::Allow,
                AuditDecision::Allow,
                AuditDecision::RequireApproval
            ]
        );
        assert_eq!(entries[1].grant_id.as_deref(), Some(grant.id.as_str()));
    }

    #[test]
    fn grants_match_scope_and_risk_exactly_and_respect_expiry() {
        let clock = clock();
        let mut engine = engine(clock.clone());
        let request = write_request("workspace:workspace-default");
        let PolicyDecision::RequireApproval { approval_id, .. } =
            engine.decide(&request).expect("decide")
        else {
            panic!("expected approval");
        };
        let _grant = engine
            .approve(&approval_id, GrantKind::Session, "user")
            .expect("approve session");
        assert!(
            engine
                .check_grant("workspace:workspace-default", RiskClass::Write)
                .is_some()
        );
        assert!(
            engine
                .check_grant("workspace:other", RiskClass::Write)
                .is_none()
        );
        assert!(
            engine
                .check_grant("workspace:workspace-default", RiskClass::SensitiveWrite)
                .is_none()
        );
        assert!(matches!(
            engine.authorize(&request).expect("authorize"),
            Authorization::Execute { grant_id: Some(_) }
        ));
        assert!(matches!(
            engine.authorize(&request).expect("authorize"),
            Authorization::Execute { grant_id: Some(_) }
        ));
        let other_scope = write_request("workspace:other");
        assert!(matches!(
            engine.authorize(&other_scope).expect("authorize"),
            Authorization::RequireApproval { .. }
        ));

        // Time-limited grant expiry.
        let timed_request = write_request("schedule:default");
        let PolicyDecision::RequireApproval { approval_id, .. } =
            engine.decide(&timed_request).expect("decide")
        else {
            panic!("expected approval");
        };
        let timed = engine
            .approve(&approval_id, GrantKind::Time { ttl_ms: 500 }, "user")
            .expect("approve timed");
        assert_eq!(timed.expires_at, Some(NOW + 500));
        assert!(matches!(
            engine.authorize(&timed_request).expect("authorize"),
            Authorization::Execute { .. }
        ));
        clock.advance(500);
        assert!(
            engine
                .check_grant("schedule:default", RiskClass::Write)
                .is_none()
        );
        assert!(matches!(
            engine.authorize(&timed_request).expect("authorize"),
            Authorization::RequireApproval { .. }
        ));
    }

    #[test]
    fn sensitive_write_is_always_explicit_and_one_shot() {
        let mut engine = engine(clock());
        let request = sensitive_request("browser:default");
        assert!(!engine.is_approved(&request));
        let PolicyDecision::RequireApproval {
            approval_id,
            summary,
            risk,
            ..
        } = engine.decide(&request).expect("decide")
        else {
            panic!("expected approval");
        };
        assert_eq!(risk, RiskClass::SensitiveWrite);
        assert!(summary.contains("sensitive write"));
        for kind in [
            GrantKind::Session,
            GrantKind::Task,
            GrantKind::Time { ttl_ms: 60_000 },
        ] {
            let error = engine
                .approve(&approval_id, kind, "user")
                .err()
                .expect("standing grant rejected");
            assert_eq!(error.code(), "rejected");
        }
        let grant = engine
            .approve(&approval_id, GrantKind::Once, "user")
            .expect("one-shot approve");
        let first = engine.authorize(&request).expect("authorize");
        assert_eq!(
            first,
            Authorization::Execute {
                grant_id: Some(grant.id)
            }
        );
        assert!(matches!(
            engine.authorize(&request).expect("authorize"),
            Authorization::RequireApproval { .. }
        ));
        // Recording a standing sensitive grant is rejected too.
        let standing = Grant {
            id: "grant-bad".into(),
            scope_key: "browser:default".into(),
            risk: RiskClass::SensitiveWrite,
            kind: GrantKind::Session,
            expires_at: None,
            created_at: NOW,
            granted_by: "user".into(),
        };
        assert_eq!(
            engine
                .record_grant(standing)
                .err()
                .expect("rejected")
                .code(),
            "rejected"
        );
    }

    #[test]
    fn untrusted_context_escalates_write_to_explicit_one_shot() {
        let mut engine = engine(clock());
        let request = write_request("workspace:workspace-default");
        let PolicyDecision::RequireApproval { approval_id, .. } =
            engine.decide(&request).expect("decide")
        else {
            panic!("expected approval");
        };
        engine
            .approve(&approval_id, GrantKind::Session, "user")
            .expect("session grant");
        assert!(matches!(
            engine.authorize(&request).expect("authorize"),
            Authorization::Execute { .. }
        ));

        let tainted = request.clone().untrusted();
        assert!(!engine.is_approved(&tainted));
        let PolicyDecision::RequireApproval {
            approval_id,
            summary,
            ..
        } = engine.decide(&tainted).expect("decide")
        else {
            panic!("expected escalated approval");
        };
        assert!(summary.contains("untrusted"));
        let grant = engine
            .approve(&approval_id, GrantKind::Once, "user")
            .expect("approve once");
        assert_eq!(
            engine.authorize(&tainted).expect("authorize"),
            Authorization::Execute {
                grant_id: Some(grant.id)
            }
        );
        // Reads remain allowed while handling untrusted content.
        let read = PolicyRequest::new(
            AgentId::anvi(),
            "workspace.read",
            RiskClass::Read,
            "workspace:workspace-default",
        )
        .untrusted();
        assert!(matches!(
            engine.authorize(&read).expect("authorize"),
            Authorization::Execute { .. }
        ));
    }

    #[test]
    fn deny_consumes_ticket_and_audits() {
        let mut engine = engine(clock());
        let request = write_request("workspace:workspace-default");
        let PolicyDecision::RequireApproval { approval_id, .. } =
            engine.decide(&request).expect("decide")
        else {
            panic!("expected approval");
        };
        assert!(engine.deny(&approval_id, "anvi", "no").is_err());
        engine
            .deny(&approval_id, "user", "not needed")
            .expect("deny");
        assert!(engine.pending_approvals().is_empty());
        assert_eq!(
            engine
                .approve(&approval_id, GrantKind::Once, "user")
                .err()
                .expect("gone")
                .code(),
            "not_found"
        );
        assert_eq!(
            engine
                .deny(&approval_id, "user", "again")
                .err()
                .expect("gone")
                .code(),
            "not_found"
        );
        let entries = engine.audit().list(10).expect("audit");
        let last = entries.last().expect("entry");
        assert_eq!(last.decision, AuditDecision::Deny);
        assert!(last.result_summary.contains("denied by user"));
        assert!(last.result_summary.contains("not needed"));
        assert!(last.grant_id.is_none());
    }

    #[test]
    fn idempotency_cache_prevents_duplicate_execution() {
        let mut engine = engine(clock());
        let request = PolicyRequest::new(
            AgentId::anvi(),
            "browser.open",
            RiskClass::Read,
            "browser:default",
        )
        .with_idempotency_key("idem-1");
        assert_eq!(
            engine.authorize(&request).expect("authorize"),
            Authorization::Execute { grant_id: None }
        );
        assert!(engine.cached_result(&request).is_none());
        engine
            .record_result(&request, true, "opened https://example.test")
            .expect("record");
        let replay = engine.authorize(&request).expect("authorize");
        assert_eq!(
            replay,
            Authorization::Replay {
                ok: true,
                result_summary: "opened https://example.test".to_string()
            }
        );
        assert!(engine.is_approved(&request));
        assert_eq!(
            engine.cached_result(&request).map(|record| record.ok),
            Some(true)
        );
        // First recorded outcome wins; a second record for the same key is ignored.
        engine
            .record_result(&request, false, "different")
            .expect("record again");
        assert_eq!(
            engine
                .cached_result(&request)
                .map(|record| record.result_summary),
            Some("opened https://example.test".to_string())
        );
        // A different key or a different tool/agent does not replay.
        let other_key = request.clone().with_idempotency_key("idem-2");
        assert!(matches!(
            engine.authorize(&other_key).expect("authorize"),
            Authorization::Execute { .. }
        ));
        let other_tool = PolicyRequest::new(
            AgentId::anvi(),
            "workspace.list",
            RiskClass::Read,
            "browser:default",
        )
        .with_idempotency_key("idem-1");
        assert!(matches!(
            engine.authorize(&other_tool).expect("authorize"),
            Authorization::Execute { .. }
        ));
        let other_agent = PolicyRequest::new(
            AgentId::browser_operator(),
            "browser.open",
            RiskClass::Read,
            "browser:default",
        )
        .with_idempotency_key("idem-1");
        assert!(matches!(
            engine.authorize(&other_agent).expect("authorize"),
            Authorization::Execute { .. }
        ));
    }

    #[test]
    fn approval_and_grant_expiry_are_enforced() {
        let clock = clock();
        let mut engine = engine(clock.clone());
        let request = write_request("workspace:workspace-default");
        let PolicyDecision::RequireApproval { approval_id, .. } =
            engine.decide(&request).expect("decide")
        else {
            panic!("expected approval");
        };
        clock.advance(APPROVAL_TTL_MS);
        assert!(engine.pending_approvals().is_empty());
        assert_eq!(
            engine
                .approve(&approval_id, GrantKind::Once, "user")
                .err()
                .expect("expired")
                .code(),
            "rejected"
        );
        assert!(engine.pending_approvals().is_empty());

        // A one-shot grant also expires with its originating ticket.
        let Authorization::RequireApproval { approval_id, .. } =
            engine.authorize(&request).expect("authorize")
        else {
            panic!("expected approval");
        };
        engine
            .approve(&approval_id, GrantKind::Once, "user")
            .expect("approve");
        clock.advance(APPROVAL_TTL_MS);
        assert!(
            engine
                .check_grant("workspace:workspace-default", RiskClass::Write)
                .is_none()
        );
        assert!(matches!(
            engine.authorize(&request).expect("authorize"),
            Authorization::RequireApproval { .. }
        ));
    }

    #[test]
    fn invalid_requests_are_denied_and_audited() {
        let mut engine = engine(clock());
        let cases = [
            PolicyRequest::new(AgentId::anvi(), "", RiskClass::Read, "scope"),
            PolicyRequest::new(AgentId::anvi(), "tool", RiskClass::Write, " "),
            PolicyRequest::new(AgentId::anvi(), "bad tool", RiskClass::Write, "scope"),
            PolicyRequest::new(AgentId::anvi(), "tool", RiskClass::Write, "bad\nscope"),
        ];
        for request in cases {
            let authorization = engine.authorize(&request).expect("authorize");
            let Authorization::Denied { reason } = authorization else {
                panic!("expected denial");
            };
            assert!(reason.starts_with("invalid_"));
            assert!(!engine.is_approved(&request));
        }
        let entries = engine.audit().list(10).expect("audit");
        assert_eq!(entries.len(), 4);
        assert!(
            entries
                .iter()
                .all(|entry| entry.decision == AuditDecision::Deny)
        );
    }

    #[test]
    fn pending_approval_queue_is_bounded() {
        let mut engine = engine(clock());
        for index in 0..MAX_PENDING_APPROVALS {
            let request = write_request(&format!("scope-{index}"));
            let decision = engine.decide(&request).expect("decide");
            assert!(matches!(decision, PolicyDecision::RequireApproval { .. }));
        }
        assert_eq!(engine.pending_approvals().len(), MAX_PENDING_APPROVALS);
        let overflow = engine
            .decide(&write_request("scope-overflow"))
            .expect("decide");
        assert_eq!(
            overflow,
            PolicyDecision::Deny {
                reason: "approval_queue_full".to_string()
            }
        );
    }

    #[test]
    fn audit_redacts_bounds_and_in_memory_retention() {
        let mut engine = engine(clock());
        let args = json!({
            "path": "notes.md",
            "password": "hunter2",
            "thinking": "private chain",
        });
        let request = PolicyRequest::new(
            AgentId::anvi(),
            "workspace.write",
            RiskClass::Write,
            "workspace:default",
        )
        .with_args_value(&args);
        assert!(!request.args_summary_redacted.contains("hunter2"));
        engine.authorize(&request).expect("authorize");
        let long_result = "r".repeat(MAX_SUMMARY_BYTES + 500);
        engine
            .record_result(
                &request.clone().with_idempotency_key("k"),
                true,
                &long_result,
            )
            .expect("record");
        let entries = engine.audit().list(10).expect("audit");
        for entry in &entries {
            let encoded = serde_json::to_string(entry).expect("wire");
            assert!(!encoded.contains("hunter2"));
            assert!(!encoded.contains("private chain"));
            assert!(entry.args_summary.len() <= MAX_SUMMARY_BYTES);
            assert!(entry.result_summary.len() <= MAX_SUMMARY_BYTES);
        }

        // In-memory audit log retains the newest MAX_AUDIT_MEMORY entries.
        let memory = InMemoryAuditLog::new();
        for index in 0..(MAX_AUDIT_MEMORY + 20) {
            let entry = AuditEntry::new(
                NOW + index as u64,
                AgentId::host(),
                "test",
                RiskClass::Read,
                AuditDecision::Allow,
                "{}",
                &format!("entry {index}"),
            );
            memory.append(&entry).expect("append");
        }
        assert_eq!(memory.len(), MAX_AUDIT_MEMORY);
        let listed = memory.list(MAX_AUDIT_PAGE).expect("list");
        assert_eq!(listed.len(), MAX_AUDIT_PAGE);
        assert!(
            listed
                .last()
                .expect("last")
                .result_summary
                .contains(&format!("entry {}", MAX_AUDIT_MEMORY + 19))
        );
        assert!(memory.list(0).expect("zero").is_empty());
    }

    #[test]
    fn workspace_audit_log_persists_and_tolerates_corrupt_lines() {
        let dir = TempDir::new("policy-audit");
        let clock = Arc::new(ManualClock::new(NOW));
        let workspace =
            WorkspaceStore::open_with_clock(dir.path(), "workspace-default", clock.clone())
                .expect("workspace");
        let audit_path = workspace.audit_log_path();
        assert_eq!(audit_path, workspace.root().join("audit.jsonl"));
        let mut engine = InMemoryPolicyEngine::with_audit(
            clock,
            Box::new(WorkspaceAuditLog::for_workspace(&workspace)),
        );
        let request = write_request("workspace:workspace-default");
        let PolicyDecision::RequireApproval { approval_id, .. } =
            engine.decide(&request).expect("decide")
        else {
            panic!("expected approval");
        };
        engine
            .approve(&approval_id, GrantKind::Once, "user")
            .expect("approve");
        engine.authorize(&request).expect("authorize");
        // Simulate a torn/corrupt line appended by a crash.
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&audit_path)
            .expect("open audit");
        std::io::Write::write_all(&mut file, b"{torn\n").expect("corrupt");
        drop(file);

        let reopened = WorkspaceAuditLog::new(&audit_path);
        let entries = reopened.list(100).expect("list");
        assert!(entries.len() >= 3);
        let decisions: Vec<AuditDecision> = entries.iter().map(|entry| entry.decision).collect();
        assert_eq!(
            decisions,
            vec![
                AuditDecision::RequireApproval,
                AuditDecision::Allow,
                AuditDecision::Allow
            ]
        );
        assert!(entries.iter().all(|entry| entry.tool == "workspace.write"));
        assert!(
            WorkspaceAuditLog::new(dir.join("missing.jsonl"))
                .list(10)
                .expect("missing")
                .is_empty()
        );
        // Agent cannot clear or delete the audit trail through the trait.
        assert!(entries.iter().all(|entry| !entry.id.is_empty()));
    }

    #[test]
    fn record_grant_validates_and_check_grant_prefers_one_shot() {
        let mut engine = engine(clock());
        let session = Grant::new(
            "workspace:default",
            RiskClass::Write,
            GrantKind::Session,
            NOW,
            "user",
        )
        .expect("grant");
        engine.record_grant(session.clone()).expect("record");
        assert!(
            engine
                .check_grant("workspace:default", RiskClass::Write)
                .is_some()
        );
        assert_eq!(
            engine
                .record_grant(session)
                .err()
                .expect("duplicate")
                .code(),
            "rejected"
        );

        let once = Grant::new(
            "workspace:default",
            RiskClass::Write,
            GrantKind::Once,
            NOW,
            "user",
        )
        .expect("grant");
        engine.record_grant(once.clone()).expect("record");
        let found = engine
            .check_grant("workspace:default", RiskClass::Write)
            .expect("grant");
        assert!(found.is_one_shot());
        assert_eq!(found.id, once.id);
        assert!(
            Grant::new(
                "scope",
                RiskClass::SensitiveWrite,
                GrantKind::Session,
                NOW,
                "user"
            )
            .is_err()
        );
        assert!(
            Grant::new(
                "scope",
                RiskClass::Write,
                GrantKind::Time { ttl_ms: 0 },
                NOW,
                "user"
            )
            .is_err()
        );
        assert!(Grant::new("", RiskClass::Write, GrantKind::Once, NOW, "user").is_err());
        assert!(Grant::new("scope", RiskClass::Write, GrantKind::Once, NOW, " ").is_err());

        let expired = Grant {
            id: "grant-old".into(),
            scope_key: "scope-old".into(),
            risk: RiskClass::Write,
            kind: GrantKind::Session,
            expires_at: None,
            created_at: NOW - 10,
            granted_by: "user".into(),
        };
        engine.record_grant(expired).expect("record");
        let _ = engine.check_grant("scope-old", RiskClass::Write);
    }

    #[test]
    fn external_read_scope_key_and_audit_scope_are_preserved() {
        let mut engine = engine(clock());
        let long_root = format!("/Volumes/work/projects/{}", "a".repeat(300));
        let scope = format!("external-read:{long_root}");
        assert!(scope.len() > 256);
        assert!(scope.len() <= MAX_SCOPE_KEY_BYTES);
        let request =
            PolicyRequest::new(AgentId::anvi(), "workspace.list", RiskClass::Write, &scope)
                .with_args_summary("{\"path\":\"external\"}");
        let PolicyDecision::RequireApproval {
            approval_id,
            scope_key,
            risk,
            ..
        } = engine.decide(&request).expect("decide")
        else {
            panic!("external-read scope must require approval without a grant");
        };
        assert_eq!(scope_key, scope);
        assert_eq!(risk, RiskClass::Write);
        let entries = engine.audit().list(10).expect("audit");
        assert_eq!(
            entries
                .last()
                .and_then(|entry| entry.scope_key.as_deref()),
            Some(scope.as_str())
        );
        let grant = engine
            .approve(&approval_id, GrantKind::Once, "user")
            .expect("approve");
        assert_eq!(grant.scope_key, scope);
        assert!(matches!(
            engine.authorize(&request).expect("authorize"),
            Authorization::Execute { grant_id: Some(id) } if id == grant.id
        ));
        let entries = engine.audit().list(10).expect("audit");
        assert!(entries.iter().all(|entry| {
            entry.scope_key.as_deref() == Some(scope.as_str())
        }));

        let manual = AuditEntry::new(
            NOW,
            AgentId::anvi(),
            "workspace.read",
            RiskClass::Write,
            AuditDecision::Deny,
            "approval",
            "denied",
        )
        .with_scope_key(&scope);
        assert_eq!(manual.scope_key.as_deref(), Some(scope.as_str()));
    }

    #[test]
    fn policy_request_serde_camel_case_and_redaction() {
        let request = PolicyRequest::new(
            AgentId::anvi(),
            "workspace.write",
            RiskClass::Write,
            "workspace:default",
        )
        .with_task_id("task-1")
        .with_args_value(&json!({ "path": "a.txt", "password": "secret-value" }))
        .with_idempotency_key("idem-9")
        .untrusted();
        let wire = serde_json::to_value(&request).expect("wire");
        assert_eq!(wire["taskId"], "task-1");
        assert_eq!(wire["scopeKey"], "workspace:default");
        assert_eq!(wire["argsSummaryRedacted"], request.args_summary_redacted);
        assert_eq!(wire["idempotencyKey"], "idem-9");
        assert_eq!(wire["untrustedContext"], true);
        assert_eq!(wire["risk"], "write");
        assert!(!wire.to_string().contains("secret-value"));

        let decision = PolicyDecision::RequireApproval {
            approval_id: "approval-1".to_string(),
            summary: "s".into(),
            scope_key: "scope".into(),
            risk: RiskClass::Write,
        };
        let wire = serde_json::to_value(&decision).expect("wire");
        assert_eq!(wire["outcome"], "require_approval");
        assert_eq!(wire["approvalId"], "approval-1");
        assert_eq!(wire["scopeKey"], "scope");
    }
}
