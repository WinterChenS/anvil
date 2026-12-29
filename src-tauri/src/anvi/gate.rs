//! Anvi action gate backed by `anvil-agent`'s [`PolicyEngine`] and the
//! workspace audit log (ARCH-03).
//!
//! The collaborative state machine asks its [`ActionGate`] to classify and
//! check risky actions. This adapter forwards every check to the ARCH-01
//! policy engine with a workspace-backed `WorkspaceAuditLog`, so approvals,
//! grants and denials are persisted to `<workspace>/audit.jsonl` and no model
//! agent can approve its own request.
//!
//! Risk mapping (documented and deliberately structural, never site keyword
//! heuristics):
//!
//! * `observe`, `navigate`, `scroll`, `wait_for` (and other read-only actions)
//!   are `read` and auto-allowed (audited).
//! * `click`, `fill`, `press`, `hover` are `write`. A host-issued session
//!   `Write` grant for the exact `browser:<sessionId>` scope authorizes these
//!   ordinary interactions on the owned isolated page without a per-click
//!   approval; every decision is still audited with the grant id.
//! * Anything the operator/supervisor already declared `sensitive_write` stays
//!   `sensitive_write` (always explicit one-shot approval; the gate never
//!   downgrades a declared class and standing grants never cover it).
//! * Untrusted page content taints the request (`untrusted_context` is kept on
//!   the policy request for sensitive actions/audit), but on the owned isolated
//!   collaborative page it does **not** escalate ordinary click/fill/press
//!   `write` interactions into a per-click approval: browser interaction is
//!   page-local input, not an external sensitive write. `sensitive_write`
//!   (payment/delete/authorization/explicit risk) still requires an explicit
//!   one-shot approval even after untrusted observations. The operator's
//!   structural safety guard remains in force for web-side risk actions.
//!
//! Scope: every request binds to `browser:<sessionId>` so a grant given for
//! one collaborative browser session can never authorize another session.
//! Tool names: `browser.act` for the supervisor's direct broker actions and
//! `browser.operator` for operator-requested approvals. Turning an approved
//! policy ticket into a `GrantKind::Once` grant happens only through
//! [`AnviActionGate::resolve_policy_approval`], called from the trusted
//! supervisor/UI approval resolution path — operator events have no route to
//! it.

use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use anvil_agent::clock::Clock;
use anvil_agent::events::AgentId as AgentEventAgentId;
use anvil_agent::policy::{
    AuditEntry, Authorization, Grant, GrantKind, InMemoryPolicyEngine, PolicyEngine, PolicyRequest,
    RiskClass as AgentRiskClass, WorkspaceAuditLog,
};
use anvil_browser_session::machine::{ActionDescriptor, ActionGate, GateDecision, GateRequest};
use anvil_browser_session::{AgentId as AnviAgentId, BrowserSessionId, RiskClass as AnviRiskClass};

/// Bound for pending policy tickets mirrored for the machine's approval ids.
pub const MAX_PENDING_POLICY_APPROVALS: usize = 32;
/// Bound for the audited summary shown as approval reason.
const MAX_REASON_CHARS: usize = 1024;

/// Safe outcome of resolving one backing policy ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyApprovalResolution {
    /// Policy ticket id that was approved/denied.
    pub policy_approval_id: String,
    /// `true` when approved (a one-shot grant was recorded), `false` denied.
    pub approved: bool,
}

#[derive(Debug, Clone)]
struct PendingPolicyApproval {
    session_id: BrowserSessionId,
    policy_approval_id: String,
}

/// `ActionGate` implementation backed by the ARCH-01 policy engine + audit
/// log. `InMemoryPolicyEngine::with_audit` stores every decision in the
/// workspace `audit.jsonl` file via `WorkspaceAuditLog`.
pub struct AnviActionGate {
    clock: Arc<dyn Clock>,
    policy: InMemoryPolicyEngine,
    pending: VecDeque<PendingPolicyApproval>,
    granted_scopes: BTreeSet<String>,
}

impl std::fmt::Debug for AnviActionGate {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AnviActionGate")
            .field("pending", &self.pending.len())
            .field("granted_scopes", &self.granted_scopes.len())
            .finish()
    }
}

fn to_agent_risk(risk: AnviRiskClass) -> AgentRiskClass {
    match risk {
        AnviRiskClass::Read => AgentRiskClass::Read,
        AnviRiskClass::Write => AgentRiskClass::Write,
        AnviRiskClass::SensitiveWrite => AgentRiskClass::SensitiveWrite,
    }
}

/// Structural risk class of one action descriptor, derived from the broker's
/// action summary prefix (`click`, `fill`, `press`, `scroll`, `navigate`,
/// `wait_for`) and never downgrading the declared class.
pub fn classify_descriptor(action: &ActionDescriptor) -> AnviRiskClass {
    let args = action.args_summary.trim().to_ascii_lowercase();
    let kind = args
        .split_once(' ')
        .map(|(kind, _)| kind)
        .unwrap_or(args.as_str());
    let classified = match kind {
        "click" | "fill" | "press" | "hover" | "dblclick" => AnviRiskClass::Write,
        "scroll" | "navigate" | "wait_for" | "back" | "forward" | "reload" => {
            AnviRiskClass::Read
        }
        // Unknown/operator-provided shapes keep the declared class; no page
        // keyword heuristics are added here.
        _ => return action.declared_risk,
    };
    action.declared_risk.max(classified)
}

/// Boundary-safe scope key for the policy engine (`browser:<sessionId>`).
pub fn policy_scope_key(session: &BrowserSessionId) -> String {
    let id: String = session
        .as_str()
        .chars()
        .filter(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
        })
        .take(96)
        .collect();
    if id.is_empty() {
        String::from("browser:default")
    } else {
        format!("browser:{id}")
    }
}

fn policy_tool(agent: &AnviAgentId) -> &'static str {
    if agent.as_str() == "browser-operator" {
        "browser.operator"
    } else {
        "browser.act"
    }
}

fn bounded_reason(raw: &str) -> String {
    anvil_browser_session::bound_text(raw.trim(), MAX_REASON_CHARS)
}

impl AnviActionGate {
    /// Creates a gate whose audit log is `<audit_path>` (normally
    /// `workspace.audit_log_path()`, i.e. `<workspace>/audit.jsonl`).
    pub fn new(clock: Arc<dyn Clock>, audit_path: impl Into<std::path::PathBuf>) -> Self {
        let audit = WorkspaceAuditLog::new(audit_path);
        let policy = InMemoryPolicyEngine::with_audit(clock.clone(), Box::new(audit));
        Self {
            clock,
            policy,
            pending: VecDeque::new(),
            granted_scopes: BTreeSet::new(),
        }
    }

    /// Issues (once per session scope) the host-authorized session `Write`
    /// grant for `browser:<sessionId>`. Ordinary click/fill/press/hover
    /// interactions on the owned isolated page are allowed and audited under
    /// this grant; `SensitiveWrite` never matches a standing grant and still
    /// requires an explicit one-shot approval.
    fn ensure_session_write_grant(&mut self, scope_key: &str) {
        if self.granted_scopes.contains(scope_key) {
            return;
        }
        let now = self.clock.now_ms();
        let Ok(grant) = Grant::new(
            scope_key,
            AgentRiskClass::Write,
            GrantKind::Session,
            now,
            "host",
        ) else {
            return;
        };
        if self.policy.record_grant(grant).is_ok() {
            self.granted_scopes.insert(scope_key.to_string());
        }
    }

    /// Borrow the persisted audit entries (newest last), bounded by the policy
    /// page limit (≤ 500) and scanned from the tail of `audit.jsonl`.
    pub fn audit_entries(&self, limit: usize) -> Vec<AuditEntry> {
        self.policy.audit().list(limit).unwrap_or_default()
    }

    /// Audits a read-only broker action (`observe`/`open`/`scroll`/`navigate`/
    /// `wait_for`): the policy engine auto-allows `read` and appends a bounded
    /// `allow` audit entry. Never creates an approval ticket and never denies.
    pub fn record_read_action(
        &mut self,
        session: &BrowserSessionId,
        tool: &str,
        args_summary: &str,
    ) -> bool {
        let scope_key = policy_scope_key(session);
        self.ensure_session_write_grant(&scope_key);
        let request = PolicyRequest::new(
            AgentEventAgentId::anvi(),
            tool,
            AgentRiskClass::Read,
            &scope_key,
        )
        .with_args_summary(args_summary);
        matches!(
            self.policy.authorize(&request),
            Ok(Authorization::Execute { .. }) | Ok(Authorization::Replay { .. })
        )
    }

    /// Number of pending backing policy tickets (oldest first internally).
    pub fn pending_policy_approval_count(&self) -> usize {
        self.pending.len()
    }

    /// Approves or denies the oldest pending backing policy ticket for
    /// `session`. Called only from the trusted supervisor/UI approval path
    /// (`AnviBrowserRuntime::resolve_approval`). The approver identity is
    /// `"user"`; the policy engine itself rejects anvi/model/subagent
    /// approvers, so a model can never self-approve.
    pub fn resolve_policy_approval(
        &mut self,
        session: &BrowserSessionId,
        approved: bool,
    ) -> Option<PolicyApprovalResolution> {
        let position = self
            .pending
            .iter()
            .position(|ticket| &ticket.session_id == session)?;
        let ticket = self.pending.remove(position)?;
        let result: Result<(), _> = if approved {
            self.policy
                .approve(&ticket.policy_approval_id, GrantKind::Once, "user")
                .map(|_| ())
        } else {
            self.policy.deny(
                &ticket.policy_approval_id,
                "user",
                "denied by user/supervisor",
            )
        };
        // A failed approval/denial (expired ticket, queue changed) still
        // consumed the local mirror; the machine decision below stays
        // authoritative and the policy engine audited its own outcome.
        let _ = result;
        Some(PolicyApprovalResolution {
            policy_approval_id: ticket.policy_approval_id,
            approved,
        })
    }
}

impl ActionGate for AnviActionGate {
    fn classify(&mut self, action: &ActionDescriptor) -> AnviRiskClass {
        classify_descriptor(action)
    }

    fn check(&mut self, request: &GateRequest) -> GateDecision {
        let risk = to_agent_risk(request.effective_risk);
        let agent = AgentEventAgentId::new(request.action.agent.as_str())
            .unwrap_or_else(|_| AgentEventAgentId::host());
        let scope_key = policy_scope_key(&request.session_id);
        self.ensure_session_write_grant(&scope_key);
        let tool = policy_tool(&request.action.agent);
        // Untrusted page content is retained on the policy request for
        // sensitive actions/audit, but ordinary page-local browser writes
        // (click/fill/press) are not escalated into per-click approvals: they
        // are authorized by the host session grant above. SensitiveWrite still
        // always requires an explicit one-shot approval.
        let untrusted = request.action.untrusted_context && risk == AgentRiskClass::SensitiveWrite;
        let mut policy_request = PolicyRequest::new(agent, tool, risk, &scope_key)
            .with_args_summary(&request.action.args_summary)
            .with_untrusted(untrusted);
        if let Some(task_id) = &request.task_id {
            policy_request = policy_request.with_task_id(task_id.as_str());
        }
        match self.policy.authorize(&policy_request) {
            Ok(Authorization::Execute { .. }) | Ok(Authorization::Replay { .. }) => {
                GateDecision::Allow
            }
            Ok(Authorization::RequireApproval {
                approval_id,
                summary,
                ..
            }) => {
                if self.pending.len() >= MAX_PENDING_POLICY_APPROVALS {
                    return GateDecision::Deny {
                        reason: "approval queue limit reached".into(),
                    };
                }
                self.pending.push_back(PendingPolicyApproval {
                    session_id: request.session_id.clone(),
                    policy_approval_id: approval_id,
                });
                GateDecision::RequireApproval {
                    reason: bounded_reason(&summary),
                }
            }
            Ok(Authorization::Denied { reason }) => GateDecision::Deny {
                reason: bounded_reason(&reason),
            },
            Err(error) => GateDecision::Deny {
                reason: bounded_reason(&format!("policy error ({})", error.code())),
            },
        }
    }
}

/// Shared handle so the state machine and the runtime approval-resolution
/// surface use the same gate/policy/audit instance.
#[derive(Clone)]
pub struct SharedActionGate(Arc<Mutex<AnviActionGate>>);

impl std::fmt::Debug for SharedActionGate {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_tuple("SharedActionGate").finish()
    }
}

impl SharedActionGate {
    /// Wraps one gate instance.
    pub fn new(gate: AnviActionGate) -> Self {
        Self(Arc::new(Mutex::new(gate)))
    }

    /// Direct handle for the runtime adapter.
    pub fn lock(&self) -> MutexGuard<'_, AnviActionGate> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl ActionGate for SharedActionGate {
    fn classify(&mut self, action: &ActionDescriptor) -> AnviRiskClass {
        self.lock().classify(action)
    }

    fn check(&mut self, request: &GateRequest) -> GateDecision {
        self.lock().check(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anvil_agent::clock::ManualClock;
    use anvil_browser_session::machine::ActionDescriptor;
    use anvil_browser_session::protocol::{ActionId, AgentId as SessionAgentId};

    fn scratch(tag: &str) -> std::path::PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "anvil-arch03-gate-{}-{tag}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn descriptor(summary: &str, args: &str, declared: AnviRiskClass) -> ActionDescriptor {
        ActionDescriptor {
            action_id: ActionId::new("act-1"),
            summary: summary.into(),
            declared_risk: declared,
            scope_key: "https://example.test/page".into(),
            args_summary: args.into(),
            untrusted_context: false,
            agent: SessionAgentId::anvi(),
        }
    }

    #[test]
    fn classify_is_structural_and_never_downgrades_declared_risk() {
        let mut gate = AnviActionGate::new(
            Arc::new(ManualClock::new(0)),
            scratch("classify").join("audit.jsonl"),
        );
        assert_eq!(
            gate.classify(&descriptor(
                "browser act click",
                "click ref=@1",
                AnviRiskClass::Read
            )),
            AnviRiskClass::Write
        );
        assert_eq!(
            gate.classify(&descriptor(
                "browser act fill",
                "fill ref=@2 text=<redacted>",
                AnviRiskClass::Write
            )),
            AnviRiskClass::Write
        );
        assert_eq!(
            gate.classify(&descriptor(
                "browser act press",
                "press key=Enter",
                AnviRiskClass::Read
            )),
            AnviRiskClass::Write
        );
        assert_eq!(
            gate.classify(&descriptor(
                "browser act scroll",
                "scroll Down amount=Some(600)",
                AnviRiskClass::Read
            )),
            AnviRiskClass::Read
        );
        assert_eq!(
            gate.classify(&descriptor(
                "browser act navigate",
                "navigate url=https://example.test",
                AnviRiskClass::Read
            )),
            AnviRiskClass::Read
        );
        assert_eq!(
            gate.classify(&descriptor(
                "browser act wait_for",
                "wait_for condition=Done",
                AnviRiskClass::Read
            )),
            AnviRiskClass::Read
        );
        // Declared sensitive is never downgraded by a read-looking summary.
        assert_eq!(
            gate.classify(&descriptor(
                "operator action",
                "scroll",
                AnviRiskClass::SensitiveWrite
            )),
            AnviRiskClass::SensitiveWrite
        );
        // Unknown (operator-provided) shapes keep the declared class.
        assert_eq!(
            gate.classify(&descriptor(
                "click the submit button",
                "some summary",
                AnviRiskClass::Read
            )),
            AnviRiskClass::Read
        );
        assert_eq!(
            gate.classify(&descriptor(
                "pay the invoice",
                "pay",
                AnviRiskClass::SensitiveWrite
            )),
            AnviRiskClass::SensitiveWrite
        );
    }

    #[test]
    fn read_actions_auto_allow_and_audit_persists() {
        let dir = scratch("read");
        let audit_path = dir.join("audit.jsonl");
        let clock = Arc::new(ManualClock::new(1_000));
        let mut gate = AnviActionGate::new(clock, audit_path.clone());
        let request = GateRequest {
            session_id: BrowserSessionId::from("default"),
            activation_id: None,
            task_id: None,
            action: descriptor(
                "browser act scroll",
                "scroll Down amount=Some(600)",
                AnviRiskClass::Read,
            ),
            effective_risk: AnviRiskClass::Read,
        };
        assert_eq!(gate.check(&request), GateDecision::Allow);
        assert!(gate.pending_policy_approval_count() == 0);
        let entries = gate.audit_entries(50);
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].decision,
            anvil_agent::policy::AuditDecision::Allow
        );
        assert_eq!(entries[0].risk, AgentRiskClass::Read);
        assert_eq!(entries[0].tool, "browser.act");
        assert_eq!(entries[0].args_summary, "scroll Down amount=Some(600)");
        let persisted = std::fs::read_to_string(&audit_path).expect("audit file");
        assert!(persisted.contains("read allowed"), "{persisted}");
        assert!(persisted.contains("\"browser.act\""), "{persisted}");
        // Explicit read-only observe/open audit entries are persisted as allow.
        assert!(gate.record_read_action(
            &BrowserSessionId::from("default"),
            "browser.observe",
            "observe url=https://example.test/"
        ));
        let entries = gate.audit_entries(50);
        assert!(
            entries
                .iter()
                .any(|entry| entry.tool == "browser.observe" && entry.decision.as_str() == "allow")
        );
        assert_eq!(gate.pending_policy_approval_count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_actions_allowed_under_host_session_grant_and_audited() {
        let dir = scratch("write");
        let audit_path = dir.join("audit.jsonl");
        let clock = Arc::new(ManualClock::new(1_000));
        let mut gate = AnviActionGate::new(clock.clone(), audit_path.clone());
        let request = GateRequest {
            session_id: BrowserSessionId::from("default"),
            activation_id: None,
            task_id: None,
            action: descriptor("browser act click", "click ref=@1", AnviRiskClass::Write),
            effective_risk: AnviRiskClass::Write,
        };
        // Ordinary click/fill/press writes on the owned page are allowed by
        // the host-issued session grant, without per-click approval.
        assert_eq!(gate.check(&request), GateDecision::Allow);
        assert_eq!(gate.pending_policy_approval_count(), 0);
        // The same is true for untrusted page context: page-local interaction
        // writes are not escalated into per-click approvals.
        let mut untrusted_fill = GateRequest {
            session_id: BrowserSessionId::from("default"),
            activation_id: None,
            task_id: None,
            action: descriptor(
                "browser act fill",
                "fill ref=@2 text=<redacted>",
                AnviRiskClass::Write,
            ),
            effective_risk: AnviRiskClass::Write,
        };
        untrusted_fill.action.untrusted_context = true;
        assert_eq!(gate.check(&untrusted_fill), GateDecision::Allow);
        assert_eq!(gate.pending_policy_approval_count(), 0);
        let entries = gate.audit_entries(50);
        assert_eq!(entries.len(), 2, "{entries:?}");
        assert!(
            entries
                .iter()
                .all(|entry| entry.decision == anvil_agent::policy::AuditDecision::Allow)
        );
        assert!(entries.iter().all(|entry| entry.grant_id.is_some()));
        assert_eq!(entries[0].risk, AgentRiskClass::Write);
        assert_eq!(entries[0].tool, "browser.act");
        assert_eq!(entries[0].args_summary, "click ref=@1");
        let persisted = std::fs::read_to_string(&audit_path).expect("audit file");
        assert!(persisted.contains("allowed by grant"), "{persisted}");
        assert!(persisted.contains("\"browser.act\""), "{persisted}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sensitive_write_needs_explicit_one_shot_approval_even_untrusted() {
        let dir = scratch("sensitive");
        let audit_path = dir.join("audit.jsonl");
        let clock = Arc::new(ManualClock::new(1_000));
        let mut gate = AnviActionGate::new(clock, audit_path.clone());
        let mut sensitive = GateRequest {
            session_id: BrowserSessionId::from("default"),
            activation_id: None,
            task_id: None,
            action: descriptor(
                "operator action pay invoice",
                "pay amount=100",
                AnviRiskClass::SensitiveWrite,
            ),
            effective_risk: AnviRiskClass::SensitiveWrite,
        };
        sensitive.action.untrusted_context = true;
        // Declared SensitiveWrite always requires an explicit one-shot ticket,
        // even while untrusted context is active.
        assert!(matches!(
            gate.check(&sensitive),
            GateDecision::RequireApproval { .. }
        ));
        assert_eq!(gate.pending_policy_approval_count(), 1);
        let resolved = gate
            .resolve_policy_approval(&BrowserSessionId::from("default"), true)
            .expect("resolved");
        assert!(resolved.approved);
        assert_eq!(gate.pending_policy_approval_count(), 0);
        // One-shot grant authorizes exactly once.
        assert_eq!(gate.check(&sensitive), GateDecision::Allow);
        assert!(matches!(
            gate.check(&sensitive),
            GateDecision::RequireApproval { .. }
        ));
        // Denial is audited and grants nothing.
        let denied = gate
            .resolve_policy_approval(&BrowserSessionId::from("default"), false)
            .expect("resolved deny");
        assert!(!denied.approved);
        assert!(matches!(
            gate.check(&sensitive),
            GateDecision::RequireApproval { .. }
        ));
        assert!(
            gate.resolve_policy_approval(&BrowserSessionId::from("unknown"), true)
                .is_none()
        );
        let entries = gate.audit_entries(100);
        assert!(entries.iter().any(|entry| {
            entry.decision == anvil_agent::policy::AuditDecision::RequireApproval
                && entry.risk == AgentRiskClass::SensitiveWrite
                && entry.untrusted_context
        }));
        assert!(entries.iter().any(|entry| {
            entry.decision == anvil_agent::policy::AuditDecision::Deny
                && entry.risk == AgentRiskClass::SensitiveWrite
        }));
        let persisted = std::fs::read_to_string(&audit_path).expect("audit file");
        assert!(persisted.contains("\"require_approval\""), "{persisted}");
        assert!(persisted.contains("\"deny\""), "{persisted}");
        assert!(persisted.contains("untrusted"), "{persisted}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scope_keys_are_bounded_and_session_local() {
        assert_eq!(
            policy_scope_key(&BrowserSessionId::from("default")),
            "browser:default"
        );
        assert_eq!(
            policy_scope_key(&BrowserSessionId::from("s/1:x")),
            "browser:s1x"
        );
        assert_eq!(
            policy_scope_key(&BrowserSessionId::from("")),
            "browser:default"
        );
        let long = "a".repeat(200);
        assert_eq!(
            policy_scope_key(&BrowserSessionId::new(long)).len(),
            "browser:".len() + 96
        );
        // An operator agent maps to the operator tool, anvi to browser.act.
        assert_eq!(
            policy_tool(&SessionAgentId::browser_operator()),
            "browser.operator"
        );
        assert_eq!(policy_tool(&SessionAgentId::anvi()), "browser.act");
    }

    #[test]
    fn shared_gate_shares_pending_policy_state() {
        let dir = scratch("shared");
        let gate = SharedActionGate::new(AnviActionGate::new(
            Arc::new(ManualClock::new(0)),
            dir.join("audit.jsonl"),
        ));
        let mut a = gate.clone();
        let b = gate.clone();
        let request = GateRequest {
            session_id: BrowserSessionId::from("default"),
            activation_id: None,
            task_id: None,
            action: descriptor(
                "operator action pay invoice",
                "pay amount=100",
                AnviRiskClass::SensitiveWrite,
            ),
            effective_risk: AnviRiskClass::SensitiveWrite,
        };
        assert!(matches!(
            a.check(&request),
            GateDecision::RequireApproval { .. }
        ));
        assert_eq!(b.lock().pending_policy_approval_count(), 1);
        assert!(
            b.lock()
                .resolve_policy_approval(&BrowserSessionId::from("default"), true)
                .is_some()
        );
        assert_eq!(a.check(&request), GateDecision::Allow);
        assert!(matches!(
            a.check(&request),
            GateDecision::RequireApproval { .. }
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
