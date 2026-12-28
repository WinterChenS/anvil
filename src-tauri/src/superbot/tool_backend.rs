//! Host seams between the Anvi main agent tool loop and the browser runtime /
//! trusted approval UI.
//!
//! ANVI-ARCH-04 defines these traits and ships a fail-closed `Unavailable`
//! default so the main loop never pretends a browser action or approval
//! happened. ARCH-03 registers the real browser adapter and ARCH-07 wires the
//! trusted UI approval gate by calling the setters on [`super::Superbot`].

use anvil_agent::policy::PolicyRequest;

#[cfg(test)]
use std::sync::Arc;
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
    /// `browser.operator.start`: start/continue one operator activation.
    fn operator_start(&self, args: &Value) -> Result<Value, String>;
    /// `browser.operator.send`: send continue/steer/answer/stop to the operator.
    fn operator_send(&self, args: &Value) -> Result<Value, String>;
    /// `browser.operator.wait`: cursor-based poll for operator events.
    fn operator_wait(&self, args: &Value) -> Result<Value, String>;
    /// `browser.operator.stop`: stop the active operator run; page stays open.
    fn operator_stop(&self, args: &Value) -> Result<Value, String>;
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

/// Result of asking the trusted host approval seam about a pending capability
/// ticket. `Pending` leaves the tool result as `approval_required`; `AllowOnce`
/// approves exactly one execution; `Deny` rejects it.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ApprovalOutcome {
    Pending,
    AllowOnce,
    Deny(String),
}

/// Host approval seam. The default defers to the trusted UI (never
/// self-approves), so a policy `RequireApproval` returns an honest
/// `approval_required` tool result. Production/ARCH-07 binds this to the real
/// approval cards; tests inject a fake gate.
pub(crate) trait HostApprovalGate: Send + Sync {
    fn decide(&self, request: &PolicyRequest, approval_id: &str) -> ApprovalOutcome;
}

/// Default gate: never approves or denies on its own; the tool result stays
/// pending until the trusted UI decision arrives in a later phase.
#[derive(Debug, Default)]
pub(crate) struct PendingHostApprovalGate;

impl HostApprovalGate for PendingHostApprovalGate {
    fn decide(&self, _request: &PolicyRequest, _approval_id: &str) -> ApprovalOutcome {
        ApprovalOutcome::Pending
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
