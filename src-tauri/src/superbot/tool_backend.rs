//! Host seams between the Anvi main agent tool loop and the browser runtime /
//! trusted approval UI.
//!
//! ANVI-ARCH-04 defines these traits and ships a fail-closed `Unavailable`
//! default so the main loop never pretends a browser action or approval
//! happened. ARCH-03 registers the real browser adapter and ARCH-07 wires the
//! trusted UI approval gate by calling the setters on [`super::Superbot`].

use std::sync::{Condvar, Mutex};
#[cfg(test)]
use std::sync::Arc;
use std::time::{Duration, Instant};

use anvil_agent::policy::PolicyRequest;
use serde_json::Value;

/// Host-side browser runtime seam for the supervisor browser tools
/// (`browser.open`, `browser.observe`, `browser.act`, `browser.operator.*`).
///
/// Every method receives the validated tool arguments object from the
/// `anvil_agent` builtin schema and returns a bounded JSON value or a
/// human-readable error. Implementations own URL/action guards, persistent
/// session/page state, AX observation and credential injection; they must never
/// return credential values, raw DOM dumps or model thinking text.
pub(crate) trait BrowserToolBackend: Send + Sync {
    /// `browser.open`: navigate the workspace-owned persistent page.
    fn open(&self, args: &Value) -> Result<Value, String>;
    /// `browser.observe`: bounded accessibility/page summary for the owned page.
    fn observe(&self, args: &Value) -> Result<Value, String>;
    /// `browser.act`: one guarded action on the owned page (sensitive write).
    fn act(&self, args: &Value) -> Result<Value, String>;
    /// `browser.text`: bounded visible page text for the owned page.
    fn text(&self, _args: &Value) -> Result<Value, String> {
        Err(unavailable_error("browser.text"))
    }
    /// `browser.html`: bounded page HTML for the owned page.
    fn html(&self, _args: &Value) -> Result<Value, String> {
        Err(unavailable_error("browser.html"))
    }
    /// `browser.close`: explicitly close the owned tab/session binding.
    fn close(&self, _args: &Value) -> Result<Value, String> {
        Err(unavailable_error("browser.close"))
    }
    /// `browser.operator.start`: start/continue one operator activation.
    fn operator_start(&self, args: &Value) -> Result<Value, String>;
    /// `browser.operator.send`: send continue/steer/answer/stop to the operator.
    fn operator_send(&self, args: &Value) -> Result<Value, String>;
    /// `browser.operator.wait`: cursor-based poll for operator events.
    fn operator_wait(&self, args: &Value) -> Result<Value, String>;
    /// `browser.operator.stop`: stop the active operator run; page stays open.
    fn operator_stop(&self, args: &Value) -> Result<Value, String>;
    /// Stop operator activations started through this backend when the main
    /// tool loop ends early (loop cap, user stop, disable/shutdown or model
    /// error). Implementations keep their persistent browser pages open so a
    /// later turn can reuse the same tab. Returns the number of stopped runs.
    fn stop_active_operators(&self) -> usize {
        0
    }
}

/// Fail-closed default until ARCH-03 registers a real browser adapter.
#[derive(Debug, Default)]
pub(crate) struct UnavailableBrowserToolBackend;

impl BrowserToolBackend for UnavailableBrowserToolBackend {
    fn open(&self, _args: &Value) -> Result<Value, String> {
        Err(unavailable_error("browser.open"))
    }

    fn observe(&self, _args: &Value) -> Result<Value, String> {
        Err(unavailable_error("browser.observe"))
    }

    fn act(&self, _args: &Value) -> Result<Value, String> {
        Err(unavailable_error("browser.act"))
    }

    fn text(&self, _args: &Value) -> Result<Value, String> {
        Err(unavailable_error("browser.text"))
    }

    fn html(&self, _args: &Value) -> Result<Value, String> {
        Err(unavailable_error("browser.html"))
    }

    fn close(&self, _args: &Value) -> Result<Value, String> {
        Err(unavailable_error("browser.close"))
    }

    fn operator_start(&self, _args: &Value) -> Result<Value, String> {
        Err(unavailable_error("browser.operator.start"))
    }

    fn operator_send(&self, _args: &Value) -> Result<Value, String> {
        Err(unavailable_error("browser.operator.send"))
    }

    fn operator_wait(&self, _args: &Value) -> Result<Value, String> {
        Err(unavailable_error("browser.operator.wait"))
    }

    fn operator_stop(&self, _args: &Value) -> Result<Value, String> {
        Err(unavailable_error("browser.operator.stop"))
    }
}

fn unavailable_error(tool: &str) -> String {
    format!(
        "浏览器工具后端尚未接入：{tool} 没有可用的 BrowserToolBackend 实现（ARCH-03/07 负责注册）"
    )
}

/// Host seam that resumes one pending collaborative auth request after the
/// trusted credential card stored user-supplied credentials. Implemented by
/// the runtime browser tool backend; failures and non-pending/expired requests
/// return `false` without leaking internal errors.
pub(crate) trait CollaborativeCredentialContinuation: Send + Sync {
    /// Notify the collaborative runtime that credentials were saved for the
    /// card's auth request on the recorded (or default) browser session.
    /// Returns `true` only when the host delivered `CredentialFilled` for the
    /// still-pending request on the same owned page.
    fn resume_pending_auth(&self, session_id: Option<&str>, request_id: &str) -> bool;
}

/// Fail-closed default when no collaborative runtime is wired.
#[derive(Debug, Default)]
pub(crate) struct UnavailableCollaborativeCredentialContinuation;

impl CollaborativeCredentialContinuation for UnavailableCollaborativeCredentialContinuation {
    fn resume_pending_auth(&self, _session_id: Option<&str>, _request_id: &str) -> bool {
        false
    }
}

/// Result of asking the trusted host approval seam about a pending capability
/// ticket. `Pending` leaves the tool result as `approval_required`; `AllowOnce`
/// approves exactly one execution; `Deny` rejects it; `Expired` fails closed
/// after the host ticket TTL elapsed without a decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ApprovalOutcome {
    Pending,
    AllowOnce,
    Deny(String),
    Expired,
}

/// Host approval seam. The default defers to the trusted UI (never
/// self-approves), so a policy `RequireApproval` returns an honest
/// `approval_required` tool result. Production/ARCH-07 binds this to the real
/// approval cards; tests inject a fake gate.
pub(crate) trait HostApprovalGate: Send + Sync {
    fn decide(&self, request: &PolicyRequest, approval_id: &str) -> ApprovalOutcome;
}

/// Default gate: never approves or denies on its own; the tool result stays
/// pending until the trusted UI decision arrives in a later phase. Kept as a
/// fail-closed fallback and test seam; production `Superbot` installs
/// [`SuperbotUiApprovalGate`] on construction.
#[derive(Debug, Default)]
pub(crate) struct PendingHostApprovalGate;

impl HostApprovalGate for PendingHostApprovalGate {
    fn decide(&self, _request: &PolicyRequest, _approval_id: &str) -> ApprovalOutcome {
        ApprovalOutcome::Pending
    }
}

/// Resolution of one pending tool-loop approval card. The state is shared
/// between the waiting tool-loop worker (`SuperbotUiApprovalGate`) and the
/// trusted host decision path (`Superbot::command_decide`, expiry, stop,
/// disable and shutdown) without holding the coordinator `Inner` mutex while
/// waiting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ToolApprovalStatus {
    Pending,
    Approved,
    Denied(String),
    Expired,
    Cancelled,
}

/// Condvar-backed decision cell for one tool-loop approval ticket. The
/// credential/approval payload itself is never stored here: only the host
/// decision status.
#[derive(Debug)]
pub(crate) struct ToolApprovalState {
    status: Mutex<ToolApprovalStatus>,
    changed: Condvar,
}

impl ToolApprovalState {
    pub(crate) fn new() -> Self {
        Self {
            status: Mutex::new(ToolApprovalStatus::Pending),
            changed: Condvar::new(),
        }
    }

    /// Record the first terminal decision. Returns false when a decision was
    /// already recorded so callers never overwrite a real user decision.
    pub(crate) fn resolve(&self, next: ToolApprovalStatus) -> bool {
        let mut guard = self
            .status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !matches!(*guard, ToolApprovalStatus::Pending) {
            return false;
        }
        *guard = next;
        self.changed.notify_all();
        true
    }

    /// Borrow the current decision status.
    pub(crate) fn current(&self) -> ToolApprovalStatus {
        self.status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Wait up to `timeout` for a terminal decision; returns immediately when
    /// already resolved. Never blocks the coordinator `Inner` lock.
    pub(crate) fn wait_for_change(&self, timeout: Duration) -> ToolApprovalStatus {
        let guard = self
            .status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !matches!(*guard, ToolApprovalStatus::Pending) {
            return guard.clone();
        }
        let (guard, _) = self
            .changed
            .wait_timeout(guard, timeout)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.clone()
    }
}

/// Production tool-loop approval gate backed by real trusted-UI approval
/// cards on [`super::Superbot`]. The model can never reach or resolve this
/// state; a `RequireApproval` ticket becomes a visible `approvals` card and the
/// waiting tool-loop worker is released only by `superbot_command
/// {type:'decide', id, approve}` (or bounded expiry/cancellation).
pub(crate) struct SuperbotUiApprovalGate {
    superbot: std::sync::Weak<super::Superbot>,
    ttl_ms: i64,
}

impl SuperbotUiApprovalGate {
    /// Card lifetime equals the policy engine ticket TTL so the UI countdown
    /// and the policy ticket expire at the same host timestamp.
    pub(crate) fn new(superbot: std::sync::Weak<super::Superbot>) -> Self {
        Self {
            superbot,
            ttl_ms: i64::try_from(anvil_agent::policy::APPROVAL_TTL_MS).unwrap_or(i64::MAX),
        }
    }

    /// Test seam only: shorten the card/waiter TTL so expiry tests finish
    /// quickly; production always uses [`Self::new`] and the policy TTL.
    #[cfg(test)]
    pub(crate) fn with_ttl_ms(
        superbot: std::sync::Weak<super::Superbot>,
        ttl_ms: i64,
    ) -> Self {
        Self {
            superbot,
            ttl_ms: ttl_ms.max(1),
        }
    }

    fn outcome_for(status: ToolApprovalStatus) -> ApprovalOutcome {
        match status {
            ToolApprovalStatus::Pending => ApprovalOutcome::Pending,
            ToolApprovalStatus::Approved => ApprovalOutcome::AllowOnce,
            ToolApprovalStatus::Denied(reason) => ApprovalOutcome::Deny(reason),
            ToolApprovalStatus::Expired => ApprovalOutcome::Expired,
            ToolApprovalStatus::Cancelled => ApprovalOutcome::Pending,
        }
    }
}

impl HostApprovalGate for SuperbotUiApprovalGate {
    fn decide(&self, request: &PolicyRequest, approval_id: &str) -> ApprovalOutcome {
        let Some(superbot) = self.superbot.upgrade() else {
            return ApprovalOutcome::Pending;
        };
        if superbot.approval_cancelled() {
            return ApprovalOutcome::Pending;
        }
        let Some(state) = superbot.open_tool_approval(request, approval_id, self.ttl_ms) else {
            return ApprovalOutcome::Pending;
        };
        let deadline = Instant::now() + Duration::from_millis(self.ttl_ms.max(1) as u64);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let _ = superbot.expire_tool_approval(approval_id);
                return Self::outcome_for(state.current());
            }
            // Short bounded waits let a concurrent shutdown/disable/stop flag
            // wake the loop even if a cancel path missed the state signal.
            let wait = remaining.min(Duration::from_millis(50));
            let status = state.wait_for_change(wait);
            if !matches!(status, ToolApprovalStatus::Pending) {
                return Self::outcome_for(status);
            }
            if superbot.approval_cancelled() {
                let _ = superbot.cancel_tool_approval(approval_id);
                return Self::outcome_for(state.current());
            }
        }
    }
}

/// Helper for tests and future adapters: a ticketed one-shot approval gate
/// backed by a scripted decision queue. Only the host constructs it; the model
/// never controls it.
#[cfg(test)]
#[allow(dead_code)]
pub(crate) struct ScriptedApprovalGate {
    decisions: std::sync::Mutex<std::collections::VecDeque<ApprovalOutcome>>,
}

#[cfg(test)]
#[allow(dead_code)]
impl ScriptedApprovalGate {
    pub(crate) fn new(decisions: impl IntoIterator<Item = ApprovalOutcome>) -> Arc<Self> {
        Arc::new(Self {
            decisions: std::sync::Mutex::new(decisions.into_iter().collect()),
        })
    }
}

#[cfg(test)]
impl HostApprovalGate for ScriptedApprovalGate {
    fn decide(&self, _request: &PolicyRequest, _approval_id: &str) -> ApprovalOutcome {
        self.decisions
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(ApprovalOutcome::Pending)
    }
}
