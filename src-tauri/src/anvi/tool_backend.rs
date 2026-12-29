//! `BrowserToolBackend` adapter over the persistent collaborative Anvi browser
//! runtime (ANVI-INT-01).
//!
//! The main Anvi agent tool loop (`superbot::agent_loop`) calls this backend
//! for `browser.open/observe/act` and `browser.operator.start/send/wait/stop`.
//! Every operation is delegated to the managed [`AnviBrowserRuntime`] (owned
//! isolated persistent tab, credential broker, action gate/audit, session
//! state machine) and returns bounded, value-free JSON. A real collaborative
//! browser-operator run is launched on the existing session tab through the
//! existing native browser-operator lifecycle; legacy dedicated-tab flows keep
//! their own path unchanged.
//!
//! Security invariants:
//! * no credential values, raw DOM dumps or model thinking text are returned;
//! * credential-like `fill` actions fail closed in the state machine/broker
//!   (only the host credential broker may inject stored credentials);
//! * write actions are audited by `AnviActionGate`; declared `SensitiveWrite`
//!   still requires explicit approval;
//! * `operator_stop`/errors never close the persistent session page.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anvil_agent::events::EventKind;
use anvil_browser_session::protocol::{bound_text, redact_and_bound};
use anvil_browser_session::{
    ActivationStarted, ActivationStatus, ActivationSummary, AuthDecisionKind, BrowserAct,
    BrowserBroker, BrowserObservation, BrowserSessionId, BrowserSessionRecord, EventBatch,
    FillValue, MachineOutcome, MessageId, OpenOutcome, OperatorEvent, RequestId, ScrollDirection,
    SessionError, SupervisorAction, SupervisorCommand,
};
use serde_json::{Value, json};
use tauri::AppHandle;

use crate::superbot::browser::collab::OperatorCollaboration;
use crate::superbot::browser::native;
use crate::superbot::tool_backend::BrowserToolBackend;

/// Upper bound for one `browser.operator.wait` call (the caller's `timeoutMs`
/// is clamped to this hard bound).
pub(crate) const MAX_OPERATOR_WAIT_MS: u64 = 20_000;
/// Poll interval while waiting for machine/workspace events or terminal state.
pub(crate) const OPERATOR_WAIT_POLL_MS: u64 = 100;
/// Bounded number of raw operator events returned per wait call.
pub(crate) const MAX_WAIT_EVENTS: usize = 30;
/// Bounded number of mirrored workspace (supervisor action) events per wait.
pub(crate) const MAX_WAIT_WORKSPACE_EVENTS: usize = 12;
const MAX_ERROR_CHARS: usize = 300;
const MAX_DETAIL_CHARS: usize = 300;

/// Supervisor-facing runtime surface used by the generic tool backend. The
/// production implementation is `AnviBrowserRuntime<B>` for any broker `B`
/// (real Tauri broker or a fake broker in tests).
pub(crate) trait AnviSupervisorRuntime: Send + Sync + 'static {
    fn default_session(&self) -> BrowserSessionId;
    fn open(&self, session: &BrowserSessionId, url: &str) -> Result<OpenOutcome, SessionError>;
    fn observe_current(
        &self,
        session: &BrowserSessionId,
    ) -> Result<BrowserObservation, SessionError>;
    fn act(
        &self,
        session: &BrowserSessionId,
        act: BrowserAct,
    ) -> Result<BrowserObservation, SessionError>;
    fn start_operator(
        &self,
        session: &BrowserSessionId,
        goal: &str,
    ) -> Result<ActivationStarted, SessionError>;
    fn start_operator_at(
        &self,
        session: &BrowserSessionId,
        goal: &str,
        url: &str,
    ) -> Result<ActivationStarted, SessionError>;
    fn send_supervisor_command(
        &self,
        session: &BrowserSessionId,
        command: SupervisorCommand,
    ) -> Result<MachineOutcome, SessionError>;
    fn stop_operator(
        &self,
        session: &BrowserSessionId,
        reason: Option<&str>,
    ) -> Result<MachineOutcome, SessionError>;
    fn events_since(
        &self,
        session: &BrowserSessionId,
        cursor: u64,
        limit: usize,
    ) -> Result<EventBatch, SessionError>;
    fn activation_status(
        &self,
        session: &BrowserSessionId,
    ) -> Result<Option<ActivationSummary>, SessionError>;
    fn session_record(
        &self,
        session: &BrowserSessionId,
    ) -> Result<BrowserSessionRecord, SessionError>;
    fn workspace_events_since(
        &self,
        after_seq: u64,
        limit: usize,
    ) -> Result<Vec<anvil_agent::events::AgentEvent>, SessionError>;
    fn latest_workspace_event_seq(&self) -> u64;
    fn apply_operator_event(
        &self,
        session: &BrowserSessionId,
        event: OperatorEvent,
    ) -> Result<MachineOutcome, SessionError>;
    /// Host callback: trusted UI stored credentials for a pending auth
    /// request; verifies policy state and injects through the broker on the
    /// same owned page (no reopen/reload).
    fn user_supplied_credentials(
        &self,
        session: &BrowserSessionId,
        request_id: &RequestId,
    ) -> Result<MachineOutcome, SessionError>;
    /// Collaboration sink factory for a browser operator mounted on this
    /// session tab.
    fn collaboration_for(
        runtime: &Arc<Self>,
        session: &BrowserSessionId,
    ) -> Arc<dyn OperatorCollaboration>;
}

impl<B: BrowserBroker + Send + 'static> AnviSupervisorRuntime
    for super::AnviBrowserRuntime<B>
{
    fn default_session(&self) -> BrowserSessionId {
        super::AnviBrowserRuntime::default_session(self)
    }

    fn open(&self, session: &BrowserSessionId, url: &str) -> Result<OpenOutcome, SessionError> {
        super::AnviBrowserRuntime::open(self, session, url)
    }

    fn observe_current(
        &self,
        session: &BrowserSessionId,
    ) -> Result<BrowserObservation, SessionError> {
        super::AnviBrowserRuntime::observe_current(self, session)
    }

    fn act(
        &self,
        session: &BrowserSessionId,
        act: BrowserAct,
    ) -> Result<BrowserObservation, SessionError> {
        super::AnviBrowserRuntime::act(self, session, act)
    }

    fn start_operator(
        &self,
        session: &BrowserSessionId,
        goal: &str,
    ) -> Result<ActivationStarted, SessionError> {
        super::AnviBrowserRuntime::start_operator(self, session, goal)
    }

    fn start_operator_at(
        &self,
        session: &BrowserSessionId,
        goal: &str,
        url: &str,
    ) -> Result<ActivationStarted, SessionError> {
        super::AnviBrowserRuntime::start_operator_at(self, session, goal, url)
    }

    fn send_supervisor_command(
        &self,
        session: &BrowserSessionId,
        command: SupervisorCommand,
    ) -> Result<MachineOutcome, SessionError> {
        super::AnviBrowserRuntime::send_supervisor_command(self, session, command)
    }

    fn stop_operator(
        &self,
        session: &BrowserSessionId,
        reason: Option<&str>,
    ) -> Result<MachineOutcome, SessionError> {
        super::AnviBrowserRuntime::stop_operator(self, session, reason)
    }

    fn events_since(
        &self,
        session: &BrowserSessionId,
        cursor: u64,
        limit: usize,
    ) -> Result<EventBatch, SessionError> {
        super::AnviBrowserRuntime::events_since(self, session, cursor, limit)
    }

    fn activation_status(
        &self,
        session: &BrowserSessionId,
    ) -> Result<Option<ActivationSummary>, SessionError> {
        super::AnviBrowserRuntime::activation_status(self, session)
    }

    fn session_record(
        &self,
        session: &BrowserSessionId,
    ) -> Result<BrowserSessionRecord, SessionError> {
        super::AnviBrowserRuntime::session_record(self, session)
    }

    fn workspace_events_since(
        &self,
        after_seq: u64,
        limit: usize,
    ) -> Result<Vec<anvil_agent::events::AgentEvent>, SessionError> {
        super::AnviBrowserRuntime::workspace_events_since(self, after_seq, limit)
    }

    fn latest_workspace_event_seq(&self) -> u64 {
        super::AnviBrowserRuntime::latest_workspace_event_seq(self)
    }

    fn apply_operator_event(
        &self,
        session: &BrowserSessionId,
        event: OperatorEvent,
    ) -> Result<MachineOutcome, SessionError> {
        super::AnviBrowserRuntime::apply_operator_event(self, session, event)
    }

    fn user_supplied_credentials(
        &self,
        session: &BrowserSessionId,
        request_id: &RequestId,
    ) -> Result<MachineOutcome, SessionError> {
        super::AnviBrowserRuntime::user_supplied_credentials(self, session, request_id)
    }

    fn collaboration_for(
        runtime: &Arc<Self>,
        session: &BrowserSessionId,
    ) -> Arc<dyn OperatorCollaboration> {
        super::AnviBrowserRuntime::collaboration_for(runtime, session)
    }
}

/// Launches one collaborative browser-operator child on the existing session
/// tab. Production binds the native browser-operator dispatch; tests inject a
/// deterministic fake.
pub(crate) trait CollaborativeOperatorLauncher: Send + Sync + 'static {
    fn launch(
        &self,
        goal: &str,
        control: &Receiver<Value>,
        progress: &mut dyn FnMut(Value),
        gate_open: bool,
        tab_id: &str,
        collaboration: Arc<dyn OperatorCollaboration>,
    ) -> Result<Value, String>;
}

/// Production collaborative launcher: reuses the existing bundled
/// browser-operator dispatch (PI-08/PI-04/PI-07 lifecycle) attached to
/// `tab_id` through `native::run_collaborative`, holding the existing global
/// browser single-flight guard for the duration of the run.
pub(crate) struct NativeCollaborativeLauncher {
    app: AppHandle,
    data_dir: PathBuf,
    catalog_database: Option<PathBuf>,
}

impl NativeCollaborativeLauncher {
    pub(crate) fn new(
        app: AppHandle,
        data_dir: impl Into<PathBuf>,
        catalog_database: Option<PathBuf>,
    ) -> Self {
        Self {
            app,
            data_dir: data_dir.into(),
            catalog_database,
        }
    }
}

impl CollaborativeOperatorLauncher for NativeCollaborativeLauncher {
    fn launch(
        &self,
        goal: &str,
        control: &Receiver<Value>,
        progress: &mut dyn FnMut(Value),
        gate_open: bool,
        tab_id: &str,
        collaboration: Arc<dyn OperatorCollaboration>,
    ) -> Result<Value, String> {
        let _guard = crate::superbot::browser::BrowserTaskGuard::acquire()?;
        let native_enabled = anvil_session::native_subagents::native_execution_enabled();
        let platform_supported = anvil_session::native_subagents::native_platform_supported();
        let mode = anvil_session::native_subagents::read_mode(&self.data_dir);
        if !(native_enabled
            && platform_supported
            && mode == anvil_session::native_subagents::SubagentRuntimeMode::Native)
        {
            return Err(
                "浏览器操作员协作启动不可用：需启用原生执行、受支持平台与 native 运行时模式；未启动子代理"
                    .to_string(),
            );
        }
        let _ = (&self.catalog_database, gate_open);
        native::run_collaborative(
            &self.app,
            goal,
            control,
            progress,
            native_enabled,
            tab_id,
            collaboration,
        )
    }
}

/// Value-free resume hook for collaborative credential cards: after the
/// trusted `superbot_submit_credential` command encrypted and stored the
/// values, the coordinator calls this to finish the pending auth on the same
/// owned session/page. Only a delivered `CredentialFilled` counts as resumed;
/// unknown/expired/cancelled requests fail closed to `false`.
impl<R: AnviSupervisorRuntime, L: CollaborativeOperatorLauncher>
    crate::superbot::tool_backend::CollaborativeCredentialContinuation
    for AnviRuntimeBrowserToolBackend<R, L>
{
    fn resume_pending_auth(&self, session_id: Option<&str>, request_id: &str) -> bool {
        let request_id = RequestId::new(request_id);
        if !request_id.is_valid() {
            return false;
        }
        let session = session_id
            .map(BrowserSessionId::from)
            .filter(BrowserSessionId::is_valid)
            .unwrap_or_else(|| self.runtime.default_session());
        match self.runtime.user_supplied_credentials(&session, &request_id) {
            Ok(outcome) => matches!(
                super::fill_outcome_from_machine_outcome(&outcome),
                anvil_browser_session::FillOutcome::Filled { .. }
            ),
            Err(_) => false,
        }
    }
}

struct OperatorHandle {
    generation: u64,
    sender: Sender<Value>,
}

/// Main agent `BrowserToolBackend` over the persistent collaborative Anvi
/// browser runtime.
pub(crate) struct AnviRuntimeBrowserToolBackend<R: AnviSupervisorRuntime, L: CollaborativeOperatorLauncher>
{
    runtime: Arc<R>,
    launcher: Arc<L>,
    operators: Arc<Mutex<HashMap<String, OperatorHandle>>>,
    workspace_cursors: Mutex<HashMap<String, u64>>,
    next_generation: AtomicU64,
}

impl<R: AnviSupervisorRuntime, L: CollaborativeOperatorLauncher>
    AnviRuntimeBrowserToolBackend<R, L>
{
    pub(crate) fn new(runtime: Arc<R>, launcher: Arc<L>) -> Self {
        Self {
            runtime,
            launcher,
            operators: Arc::new(Mutex::new(HashMap::new())),
            workspace_cursors: Mutex::new(HashMap::new()),
            next_generation: AtomicU64::new(1),
        }
    }

    fn session_from_args(&self, args: &Value) -> Result<BrowserSessionId, String> {
        match args.get("sessionId") {
            None | Some(Value::Null) => Ok(self.runtime.default_session()),
            Some(Value::String(raw)) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err("sessionId 不能为空".into());
                }
                let id = BrowserSessionId::from(trimmed);
                if !id.is_valid() {
                    return Err("sessionId 格式无效".into());
                }
                Ok(id)
            }
            Some(_) => Err("sessionId 必须是字符串".into()),
        }
    }

    fn optional_text(args: &Value, key: &str) -> Result<Option<String>, String> {
        match args.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.clone())),
            Some(_) => Err(format!("参数 {key} 必须是字符串")),
        }
    }

    fn required_text(args: &Value, key: &str) -> Result<String, String> {
        Self::optional_text(args, key)?
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty())
            .ok_or_else(|| format!("缺少非空字符串参数 {key}"))
    }

    fn tab_id_for(&self, session: &BrowserSessionId) -> Option<String> {
        self.runtime
            .session_record(session)
            .ok()
            .and_then(|record| record.tab.map(|tab| tab.tab_id))
            .filter(|id| !id.trim().is_empty())
    }

    fn drain_workspace_events(
        &self,
        session: &BrowserSessionId,
        limit: usize,
    ) -> Result<(Vec<anvil_agent::events::AgentEvent>, u64), SessionError> {
        let cursor = *self
            .workspace_cursors
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(session.as_str())
            .unwrap_or(&0);
        let events = self.runtime.workspace_events_since(cursor, limit)?;
        let next = events
            .iter()
            .map(|event| event.seq)
            .max()
            .unwrap_or(cursor);
        if next != cursor {
            self.workspace_cursors
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(session.as_str().to_string(), next);
        }
        Ok((events, next))
    }

    fn observation_result(
        &self,
        session: &BrowserSessionId,
        tab_id: Option<String>,
        observation: &BrowserObservation,
    ) -> Value {
        let mut value = json!({
            "ok": true,
            "sessionId": session.as_str(),
            "tabId": tab_id,
            "url": redact_and_bound(&observation.url, 512),
            "title": redact_and_bound(&observation.title, 160),
            "textSummary": redact_and_bound(&observation.text_summary, 1_200),
            "authState": observation.auth_state,
            "untrusted": true,
        });
        if let Some(refs) = &observation.refs_summary {
            value["refsSummary"] = json!(redact_and_bound(refs, 600));
        }
        value
    }

    fn parse_act(args: &Value) -> Result<BrowserAct, String> {
        let action = Self::required_text(args, "action")?;
        let timeout_ms = args
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .map(|value| u32::try_from(value.min(u64::from(u32::MAX))).unwrap_or(u32::MAX));
        match action.as_str() {
            "click" => Ok(BrowserAct::Click {
                r#ref: Self::required_text(args, "ref")?,
            }),
            "fill" => {
                let r#ref = Self::required_text(args, "ref")?;
                let text = Self::optional_text(args, "text")?.ok_or_else(|| {
                    "browser.act fill 需要 text 参数（凭证字段只能由宿主凭证代理填写）"
                        .to_string()
                })?;
                // Credential-like refs or secret markers fail closed in
                // `BrowserAct::validate_public` inside the state machine before
                // reaching any broker; only plain non-secret text is accepted.
                Ok(BrowserAct::Fill {
                    r#ref,
                    value: FillValue::Text { value: text },
                })
            }
            "press" => Ok(BrowserAct::Press {
                key: Self::required_text(args, "text")?,
            }),
            "scroll" => {
                let direction = match args
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("down")
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "up" => ScrollDirection::Up,
                    "down" | "" => ScrollDirection::Down,
                    "left" => ScrollDirection::Left,
                    "right" => ScrollDirection::Right,
                    other => {
                        return Err(format!(
                            "browser.act scroll 不支持的方向：{}",
                            bound_text(other, 32)
                        ));
                    }
                };
                Ok(BrowserAct::Scroll {
                    direction,
                    amount: timeout_ms,
                })
            }
            "navigate" => Ok(BrowserAct::Navigate {
                url: Self::required_text(args, "url")?,
            }),
            "waitFor" | "wait_for" => Ok(BrowserAct::WaitFor {
                condition: Self::required_text(args, "text")?,
                timeout_ms,
            }),
            other => Err(format!(
                "不支持的浏览器动作：{}",
                bound_text(other, 40)
            )),
        }
    }

    fn launch_operator_thread(
        &self,
        session: BrowserSessionId,
        goal: String,
        tab_id: String,
        generation: u64,
        receiver: Receiver<Value>,
        collaboration: Arc<dyn OperatorCollaboration>,
    ) -> std::io::Result<()> {
        let runtime = Arc::clone(&self.runtime);
        let launcher = Arc::clone(&self.launcher);
        let operators = Arc::clone(&self.operators);
        let session_id = session.as_str().to_string();
        thread::Builder::new()
            .name(format!("anvil-anvi-operator-{session_id}"))
            .spawn(move || {
                let gate_open = anvil_session::native_subagents::native_execution_enabled();
                let mut progress = |value: Value| {
                    let detail = value
                        .get("detail")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|text| !text.is_empty())
                        .unwrap_or("browser-operator progress");
                    let status = value
                        .get("status")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|text| !text.is_empty());
                    let detail = match status {
                        Some(status) => format!("[{status}] {detail}"),
                        None => detail.to_string(),
                    };
                    let _ = runtime.apply_operator_event(
                        &session,
                        OperatorEvent::Progress {
                            detail: bound_text(&detail, MAX_DETAIL_CHARS),
                            step: None,
                            url: None,
                            title: None,
                            task_id: None,
                        },
                    );
                };
                let result = launcher.launch(
                    &goal,
                    &receiver,
                    &mut progress,
                    gate_open,
                    &tab_id,
                    collaboration,
                );
                // The native collaborative flow reports its terminal event via
                // the collaboration sink; if it failed before mounting (or the
                // sink did not consume it), apply a bounded terminal event so
                // the machine never stays stuck in a running activation.
                let terminal = terminal_event_for_result(&result);
                let still_active = runtime
                    .activation_status(&session)
                    .ok()
                    .flatten()
                    .is_some_and(|summary| !summary.status.is_terminal());
                if still_active {
                    let _ = runtime.apply_operator_event(&session, terminal);
                }
                let mut map = operators
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if map
                    .get(session.as_str())
                    .is_some_and(|handle| handle.generation == generation)
                {
                    map.remove(session.as_str());
                }
            })
            .map(|_| ())
    }

    fn outcome_summary(
        &self,
        session: &BrowserSessionId,
        command: &str,
        outcome: &MachineOutcome,
    ) -> Value {
        let activation = self
            .runtime
            .activation_status(session)
            .ok()
            .flatten()
            .map(|summary| super::activation_status_label(summary.status));
        json!({
            "ok": true,
            "sessionId": session.as_str(),
            "command": bound_text(command, 32),
            "deliveryCount": outcome.deliveries.len(),
            "deliveries": outcome
                .deliveries
                .iter()
                .take(8)
                .map(super::mirror_payload_for_delivery)
                .collect::<Vec<_>>(),
            "actions": outcome
                .actions
                .iter()
                .take(8)
                .map(action_summary)
                .collect::<Vec<_>>(),
            "activationStatus": activation,
        })
    }
}

fn terminal_event_for_result(result: &Result<Value, String>) -> OperatorEvent {
    match result {
        Ok(value) => {
            let summary = value
                .get("summary")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            let handoff = value.get("handoff").and_then(Value::as_bool) == Some(true);
            if handoff {
                OperatorEvent::Blocked {
                    reason: bound_text(
                        if summary.is_empty() {
                            "browser-operator 已交由用户接管"
                        } else {
                            summary
                        },
                        400,
                    ),
                }
            } else {
                OperatorEvent::Done {
                    summary: bound_text(
                        if summary.is_empty() {
                            "browser-operator 已完成"
                        } else {
                            summary
                        },
                        1_024,
                    ),
                }
            }
        }
        Err(error) => OperatorEvent::Failed {
            reason: bound_text(error, 400),
        },
    }
}

fn action_summary(action: &SupervisorAction) -> Value {
    match action {
        SupervisorAction::AskUserForCredentials {
            request_id, origin, ..
        } => json!({
            "kind": "ask_user_for_credentials",
            "requestId": request_id.as_str(),
            "origin": redact_and_bound(origin, 200),
        }),
        SupervisorAction::RequestCredentialUpdate {
            request_id, origin, ..
        } => json!({
            "kind": "request_credential_update",
            "requestId": request_id.as_str(),
            "origin": redact_and_bound(origin, 200),
        }),
        SupervisorAction::RequestUserTakeOver {
            request_id, origin, ..
        } => json!({
            "kind": "request_user_take_over",
            "requestId": request_id.as_str(),
            "origin": redact_and_bound(origin, 200),
        }),
        SupervisorAction::InjectSavedCredential {
            request_id, origin, ..
        } => json!({
            "kind": "inject_saved_credential",
            "requestId": request_id.as_str(),
            "origin": redact_and_bound(origin, 200),
        }),
        SupervisorAction::SupervisorDecisionRequired {
            request_id, origin, ..
        } => json!({
            "kind": "supervisor_decision_required",
            "requestId": request_id.as_str(),
            "origin": redact_and_bound(origin, 200),
        }),
        SupervisorAction::WaitingForUser { request_id, .. } => json!({
            "kind": "waiting_for_user",
            "requestId": request_id.as_str(),
        }),
        SupervisorAction::QuestionPending { message_id } => json!({
            "kind": "question_pending",
            "messageId": message_id.as_str(),
        }),
        SupervisorAction::ApprovalRequested {
            approval_id,
            action_id,
            risk,
            ..
        } => json!({
            "kind": "approval_requested",
            "approvalId": approval_id.as_str(),
            "actionId": action_id.as_str(),
            "risk": risk,
        }),
        SupervisorAction::ApprovalDecided {
            approval_id,
            action_id,
            approved,
            auto,
            ..
        } => json!({
            "kind": "approval_decided",
            "approvalId": approval_id.as_ref().map(|id| id.as_str()),
            "actionId": action_id.as_str(),
            "approved": approved,
            "auto": auto,
        }),
        SupervisorAction::WaitTimedOut { .. } => json!({ "kind": "wait_timed_out" }),
        SupervisorAction::ActivationEnded {
            activation_id,
            status,
            ..
        } => json!({
            "kind": "activation_ended",
            "activationId": activation_id.as_str(),
            "status": super::activation_status_label(*status),
        }),
    }
}

fn session_error(action: &str, error: SessionError) -> String {
    format!(
        "浏览器{action}失败：{}",
        bound_text(&error.to_string(), MAX_ERROR_CHARS)
    )
}

/// Workspace events that should wake a waiting supervisor: operator page
/// reports/questions/auth/terminal events, supervisor actions and approvals.
/// Progress mirroring (`browser_observation`), the main agent's own
/// tool/plan/workspace events and delivery audits are drained (cursor moves
/// past them) but never return early from `operator_wait`.
fn is_meaningful_workspace_event(event: &anvil_agent::events::AgentEvent) -> bool {
    match event.kind {
        EventKind::BrowserPageReport
        | EventKind::BrowserQuestion
        | EventKind::BrowserAuthRequired
        | EventKind::BrowserApprovalNeeded
        | EventKind::BrowserDone
        | EventKind::BrowserBlocked
        | EventKind::BrowserFailed
        | EventKind::ApprovalRequested
        | EventKind::ApprovalDecided => true,
        EventKind::TaskStatus | EventKind::Audit => {
            event.payload.get("source").and_then(Value::as_str) == Some("supervisor_action")
        }
        _ => false,
    }
}

impl<R: AnviSupervisorRuntime, L: CollaborativeOperatorLauncher> BrowserToolBackend
    for AnviRuntimeBrowserToolBackend<R, L>
{
    fn open(&self, args: &Value) -> Result<Value, String> {
        let session = self.session_from_args(args)?;
        let url = Self::required_text(args, "url")?;
        let outcome = self
            .runtime
            .open(&session, &url)
            .map_err(|error| session_error("打开页面", error))?;
        let tab_id = Some(outcome.tab.tab_id.clone()).filter(|id| !id.trim().is_empty());
        Ok(self.observation_result(&session, tab_id, &outcome.observation))
    }

    fn observe(&self, args: &Value) -> Result<Value, String> {
        let session = self.session_from_args(args)?;
        let observation = self
            .runtime
            .observe_current(&session)
            .map_err(|error| session_error("观察页面", error))?;
        let tab_id = self.tab_id_for(&session);
        Ok(self.observation_result(&session, tab_id, &observation))
    }

    fn act(&self, args: &Value) -> Result<Value, String> {
        let session = self.session_from_args(args)?;
        let act = Self::parse_act(args)?;
        let kind = act.kind_name();
        match self.runtime.act(&session, act) {
            Ok(observation) => {
                let tab_id = self.tab_id_for(&session);
                let mut value = self.observation_result(&session, tab_id, &observation);
                value["action"] = json!(kind);
                Ok(value)
            }
            Err(SessionError::ApprovalRequired(approval_id)) => Ok(json!({
                "ok": false,
                "approvalRequired": true,
                "approvalId": approval_id.as_str(),
                "sessionId": session.as_str(),
                "action": kind,
                "message": "该浏览器动作需要显式审批，尚未执行",
            })),
            Err(error) => Err(session_error("动作", error)),
        }
    }

    fn operator_start(&self, args: &Value) -> Result<Value, String> {
        let session = self.session_from_args(args)?;
        let goal = Self::required_text(args, "goal")?;
        let url = Self::optional_text(args, "url")?
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty());

        let mut operators = self
            .operators
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if operators.contains_key(session.as_str()) {
            return Err(
                "该会话已有浏览器操作员在运行，请先等待其完成或 browser.operator.stop"
                    .to_string(),
            );
        }
        let started = match &url {
            Some(url) => self.runtime.start_operator_at(&session, &goal, url),
            None => self.runtime.start_operator(&session, &goal),
        }
        .map_err(|error| session_error("启动操作员", error))?;
        let initial_workspace_cursor = self.runtime.latest_workspace_event_seq();
        let tab_id = started
            .tab
            .as_ref()
            .map(|tab| tab.tab_id.clone())
            .or_else(|| self.tab_id_for(&session))
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| {
                "会话没有可用的持久页面：请先 browser.open 或为 browser.operator.start 提供 url"
                    .to_string()
            })?;
        let collaboration = R::collaboration_for(&self.runtime, &session);
        let (sender, receiver) = mpsc::channel();
        let generation = self.next_generation.fetch_add(1, Ordering::SeqCst);
        operators.insert(
            session.as_str().to_string(),
            OperatorHandle {
                generation,
                sender,
            },
        );
        self.workspace_cursors
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(session.as_str().to_string(), initial_workspace_cursor);
        let spawned = self.launch_operator_thread(
            session.clone(),
            goal,
            tab_id.clone(),
            generation,
            receiver,
            collaboration,
        );
        if let Err(error) = spawned {
            operators.remove(session.as_str());
            drop(operators);
            let _ = self
                .runtime
                .stop_operator(&session, Some("operator worker failed to start"));
            return Err(format!(
                "无法启动浏览器操作员线程：{}",
                bound_text(&error.to_string(), MAX_ERROR_CHARS)
            ));
        }
        drop(operators);
        Ok(json!({
            "ok": true,
            "activationId": started.activation_id.as_str(),
            "sessionId": session.as_str(),
            "tabId": tab_id,
            "cursor": started.next_event_cursor,
            "reusedTab": started.reused_tab,
        }))
    }

    fn operator_send(&self, args: &Value) -> Result<Value, String> {
        let session = self.session_from_args(args)?;
        let instruction = Self::optional_text(args, "instruction")?
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty());
        let message_id = Self::optional_text(args, "messageId")?
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty());
        let request_id = Self::optional_text(args, "requestId")?
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty());
        let auth_decision = Self::optional_text(args, "authDecision")?
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty());
        let sender = self
            .operators
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(session.as_str())
            .map(|handle| handle.sender.clone());

        let (label, command, steer_text) = if let Some(decision) = auth_decision {
            let request_id = request_id.ok_or_else(|| {
                "browser.operator.send 的 authDecision 需要 requestId 参数".to_string()
            })?;
            let decision = match decision.as_str() {
                "use_vault" => AuthDecisionKind::UseVault,
                "ask_user" => AuthDecisionKind::AskUser,
                "take_over" => AuthDecisionKind::TakeOver,
                "cancel" => AuthDecisionKind::Cancel,
                other => {
                    return Err(format!(
                        "不支持的 authDecision：{}",
                        bound_text(other, 32)
                    ));
                }
            };
            (
                "auth_decision",
                SupervisorCommand::AuthDecision {
                    request_id: RequestId::new(request_id),
                    decision,
                    note: instruction,
                },
                None,
            )
        } else if let Some(message_id) = message_id {
            let text = instruction.ok_or_else(|| {
                "browser.operator.send 的 messageId 应答需要 instruction 文本".to_string()
            })?;
            (
                "answer",
                SupervisorCommand::Answer {
                    message_id: MessageId::new(message_id),
                    text,
                },
                None,
            )
        } else {
            let text = instruction.ok_or_else(|| {
                "browser.operator.send 需要 instruction 或 authDecision 参数".to_string()
            })?;
            let running = self
                .runtime
                .activation_status(&session)
                .ok()
                .flatten()
                .is_some_and(|summary| summary.status == ActivationStatus::Running);
            if running {
                (
                    "steer",
                    SupervisorCommand::Steer {
                        instruction: text.clone(),
                    },
                    Some(text),
                )
            } else {
                (
                    "continue",
                    SupervisorCommand::Continue {
                        instruction: Some(text),
                    },
                    None,
                )
            }
        };
        if let Some(text) = steer_text
            && let Some(sender) = &sender
        {
            // Also deliver the steering text through the native control
            // channel so a live child observes it without waiting for the
            // next tool poll.
            let _ = sender.send(json!({ "type": "steer", "text": bound_text(&text, 1_000) }));
        }
        let outcome = self
            .runtime
            .send_supervisor_command(&session, command)
            .map_err(|error| session_error("发送指令", error))?;
        Ok(self.outcome_summary(&session, label, &outcome))
    }

    fn operator_wait(&self, args: &Value) -> Result<Value, String> {
        let session = self.session_from_args(args)?;
        // Local cursor advances across drained events (including progress-only
        // batches) so repeated waits never re-read the same flood.
        let mut after = args.get("afterSeq").and_then(Value::as_u64).unwrap_or(0);
        let requested = args.get("timeoutMs").and_then(Value::as_u64).unwrap_or(0);
        let timeout_ms = requested.min(MAX_OPERATOR_WAIT_MS);
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut progress_count = 0usize;
        let mut progress_latest: Option<Value> = None;
        let mut meaningful_events: Vec<Value> = Vec::new();
        let mut meaningful_workspace: Vec<Value> = Vec::new();
        let mut workspace_cursor = 0u64;
        loop {
            let batch = self
                .runtime
                .events_since(&session, after, MAX_WAIT_EVENTS)
                .map_err(|error| session_error("读取事件", error))?;
            let activation = self
                .runtime
                .activation_status(&session)
                .map_err(|error| session_error("读取激活状态", error))?;
            let (workspace_events, next_workspace_cursor) =
                self.drain_workspace_events(&session, MAX_WAIT_WORKSPACE_EVENTS)
                    .map_err(|error| session_error("读取工作区事件", error))?;
            workspace_cursor = next_workspace_cursor;
            for envelope in &batch.events {
                if matches!(envelope.payload, OperatorEvent::Progress { .. }) {
                    progress_count = progress_count.saturating_add(1);
                    progress_latest = Some(super::mirror_payload_for_event(envelope));
                } else if meaningful_events.len() < MAX_WAIT_EVENTS {
                    meaningful_events.push(super::mirror_payload_for_event(envelope));
                }
            }
            for event in &workspace_events {
                if is_meaningful_workspace_event(event)
                    && meaningful_workspace.len() < MAX_WAIT_WORKSPACE_EVENTS
                {
                    meaningful_workspace.push(json!({
                        "seq": event.seq,
                        "at": event.at,
                        "kind": event.kind.as_str(),
                        "agent": event.agent.as_str(),
                        "untrusted": event.untrusted,
                        "payload": event.payload,
                    }));
                }
            }
            if batch.next_cursor > after {
                after = batch.next_cursor;
            }
            let terminal = activation
                .as_ref()
                .is_none_or(|summary| summary.status.is_terminal());
            let now = Instant::now();
            let has_meaningful =
                !meaningful_events.is_empty() || !meaningful_workspace.is_empty();
            if has_meaningful || terminal || timeout_ms == 0 || now >= deadline {
                let mut result = json!({
                    "ok": true,
                    "sessionId": session.as_str(),
                    "cursor": after,
                    "events": meaningful_events,
                    "workspaceCursor": workspace_cursor,
                    "workspaceEvents": meaningful_workspace,
                    "activationId": activation.as_ref().map(|summary| summary.id.as_str()),
                    "activationStatus": activation
                        .as_ref()
                        .map(|summary| super::activation_status_label(summary.status)),
                });
                if progress_count > 0 {
                    result["progress"] = json!({
                        "count": progress_count,
                        "latest": progress_latest,
                    });
                }
                return Ok(result);
            }
            let remaining = deadline.saturating_duration_since(now);
            let sleep = remaining.min(Duration::from_millis(OPERATOR_WAIT_POLL_MS));
            if sleep > Duration::from_millis(0) {
                thread::sleep(sleep);
            }
        }
    }

    fn operator_stop(&self, args: &Value) -> Result<Value, String> {
        let session = self.session_from_args(args)?;
        let reason = Self::optional_text(args, "reason")?
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty());
        let handle = self
            .operators
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(session.as_str());
        if let Some(handle) = &handle {
            let _ = handle.sender.send(json!({ "type": "stop" }));
        }
        let outcome = self
            .runtime
            .stop_operator(&session, reason.as_deref())
            .map_err(|error| session_error("停止操作员", error))?;
        let mut value = self.outcome_summary(&session, "stop", &outcome);
        value["stopped"] = json!(true);
        value["reason"] = json!(reason.map(|text| bound_text(&text, 300)));
        Ok(value)
    }

    fn stop_active_operators(&self) -> usize {
        let handles: Vec<(String, OperatorHandle)> = {
            let mut map = self
                .operators
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            map.drain().collect()
        };
        let mut stopped = 0usize;
        for (session_id, handle) in handles {
            let _ = handle.sender.send(json!({ "type": "stop" }));
            let session = BrowserSessionId::from(session_id.as_str());
            if !session.is_valid() {
                continue;
            }
            let active = self
                .runtime
                .activation_status(&session)
                .ok()
                .flatten()
                .is_some_and(|summary| !summary.status.is_terminal());
            if !active {
                continue;
            }
            if self
                .runtime
                .stop_operator(&session, Some("主 Agent 回合已结束，操作员已停止并保留页面"))
                .is_ok()
            {
                stopped = stopped.saturating_add(1);
            }
        }
        stopped
    }
}
