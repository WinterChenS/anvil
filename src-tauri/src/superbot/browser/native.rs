//! Native `browser-operator` browser-task path (ADR 0010, SUPERBOT-BROWSER-03).
//!
//! When the native execution gate is open, one Super Bot browser task runs a
//! host-controlled async `browser-operator` child instead of the legacy planner:
//!
//! * the host opens one dedicated isolated tab and a per-task loopback browser
//!   tool server (`BrowserOperatorHost`, B2), and closes only that tab on exit;
//! * dispatch uses the PI-08 RPC dispatcher/detached-runner path against the
//!   separate owner session `superbot:browser`, with explicit host-resolved
//!   model/thinking, `context: fresh`, the host brief as task, a non-sensitive
//!   label and `BROWSER_OPERATOR_TIMEOUT_MS` (10 min, below the PI-04 cap);
//! * the host observer polls PI-04 ticks (deadline enforcement + runner
//!   binding) every ~120 ms with a 3-error fail-closed breaker, maps the
//!   bounded structured outcome (`done|handoff|blocked`) and never trusts
//!   transcript text or upstream `complete` alone;
//! * a forced B2 host handoff (password/captcha/sensitive/hidden/lost/risk) is
//!   detected during observation and promptly stops the child, keeps the owned
//!   tab open and returns the handoff payload (with the host credential
//!   request when present);
//! * the existing Super Bot control channel drives the trusted-UI controls
//!   through the browser-only PI-07 host helper
//!   (`control_browser_session_run`): steer writes the upstream steer inbox
//!   and reports safe delivery progress, stop/handoff stop the child through
//!   the stop inbox/verified termination, and the mpsc sender map is
//!   unchanged so the main Bot commands route identically;
//! * every exit path stops/reaps the runner (verified identity), stops the tool
//!   server, removes generated files and closes only the owned tab unless the
//!   task completed or handed off (completed and handoff tabs stay open so a
//!   follow-up Super Bot browser task can reuse the exact owned isolated tab).
//!
//! Tests inject a fake runtime/operator through [`NativeBrowserRuntime`] and
//! [`OperatorSessionHandle`]; no Tauri, Pi or real browser is needed.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anvil_catalog::runtime::bundled::BundledPi;
use anvil_session::native_lifecycle::{
    ControlAction, DEFAULT_TERMINATION_GRACE_MS, NativeControlReceipt, NativeControlRequest,
    NativeResultData, NativeRunState, StructuredOutcome, control_browser_session_run,
    now_unix_ms, read_native_result_data,
};
use anvil_session::native_subagents::{
    ApprovalAction, ApprovalLedger, ApprovalRequest, ApprovalSource,
};
use anvil_session::subagents::ModelCatalogEntry;
use serde_json::{Value, json};
use tauri::{AppHandle, Manager};

use crate::session::SessionState;

use super::super::subagent::{self, DispatchMode, DispatchRequest};
use super::collab::{CollaborativeOperatorSession, OperatorCollaboration};
use super::control::{ControlEvent, decode};
use super::operator::{
    BROWSER_OPERATOR_AGENT, BROWSER_OPERATOR_TIMEOUT_MS, BrowserOperatorHost, OperatorHandoff,
    OperatorProgress,
};

/// Bounded non-sensitive label for one browser-operator run (never the goal).
pub(super) const BROWSER_TASK_LABEL: &str = "browser:task";
/// Active-dispatch key used to cancel a browser launch from the host thread.
pub(super) const BROWSER_LAUNCH_KEY: &str = "superbot:browser";
/// PI-04 observer poll interval while the browser child runs.
pub(super) const NATIVE_BROWSER_POLL_MS: u64 = 120;
/// Control/cancel poll interval while the RPC dispatcher is launching.
pub(super) const NATIVE_BROWSER_LAUNCH_POLL_MS: u64 = 20;
/// Consecutive PI-04 observer errors tolerated before failing closed.
pub(super) const NATIVE_BROWSER_MAX_TICK_ERRORS: u32 = 3;
const MAX_PROGRESS_DETAIL_CHARS: usize = 400;
const MAX_OUTCOME_TEXT_CHARS: usize = 2_000;
const MAX_TASK_CHARS: usize = super::MAX_GOAL_CHARS;
const MAX_SETTINGS_BYTES: u64 = 1 << 20;
const MAX_MODELS_BYTES: u64 = 8 << 20;
const MAX_PROVIDER_CHARS: usize = 120;
const MAX_MODEL_ID_CHARS: usize = 200;
/// Short one-shot 60s approval lifetime for each host-trusted browser control
/// (within the helper's `BROWSER_CONTROL_APPROVAL_MAX_TTL_MS` bound).
const BROWSER_CONTROL_APPROVAL_TTL_MS: u64 = 60_000;

/// Explicit bounds for one native browser-task flow. Production uses the
/// shared `BROWSER_OPERATOR_TIMEOUT_MS` (10 min); tests inject shorter polls
/// and deadlines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct NativeBrowserConfig {
    pub timeout_ms: u64,
    pub poll_ms: u64,
    pub launch_poll_ms: u64,
    pub max_tick_errors: u32,
}

impl NativeBrowserConfig {
    #[must_use]
    pub(super) const fn production() -> Self {
        Self {
            timeout_ms: BROWSER_OPERATOR_TIMEOUT_MS,
            poll_ms: NATIVE_BROWSER_POLL_MS,
            launch_poll_ms: NATIVE_BROWSER_LAUNCH_POLL_MS,
            max_tick_errors: NATIVE_BROWSER_MAX_TICK_ERRORS,
        }
    }
}

/// Exact host-prepared native dispatch request for one browser task. The
/// model/thinking pair is resolved host-side and validated against the native
/// catalog; the browser child never supplies either value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BrowserDispatchSpec {
    pub agent: String,
    pub brief: String,
    pub model: String,
    pub provider: String,
    pub model_id: String,
    pub thinking: String,
    pub label: String,
    pub timeout_ms: u64,
    pub gate_open: bool,
}

impl BrowserDispatchSpec {
    /// Build the PI-08 `DispatchRequest`; `dispatch_browser` revalidates every
    /// field and binds it into the exact-request policy extension.
    pub(super) fn dispatch_request(&self) -> DispatchRequest {
        DispatchRequest {
            mode: DispatchMode::Async,
            agent: self.agent.clone(),
            brief: self.brief.clone(),
            model: self.model.clone(),
            provider: self.provider.clone(),
            model_id: self.model_id.clone(),
            thinking: self.thinking.clone(),
            label: Some(self.label.clone()),
            timeout_ms: self.timeout_ms,
            gate_open: self.gate_open,
        }
    }
}

/// Host handle contract for one prepared browser-operator session (production:
/// B2 [`BrowserOperatorHost`]).
pub(super) trait OperatorSessionHandle {
    fn tab_id(&self) -> String;
    fn forced_handoff(&self) -> Option<String>;
    fn take_handoff(&self) -> Option<OperatorHandoff>;
    fn credential_request(&self) -> Option<Value>;
    /// Latest sanitized credential metadata (site + observed fields, never
    /// values) for a model-requested credential update handoff.
    fn credential_update_request(&self) -> Option<Value>;
    /// Whether an exact-origin saved credential already exists for this task.
    fn saved_credential_present(&self) -> bool;
    fn last_progress(&self) -> Option<OperatorProgress>;
    /// Idempotent terminal cleanup; `keep_open` is true only for a handoff.
    fn cleanup(&self, keep_open: bool);
    /// Reports the child's structured terminal outcome (`done|blocked|failed`)
    /// through the collaboration sink when one is attached. Legacy hosts keep
    /// the default `false`.
    fn report_outcome(&self, _outcome: &str, _text: &str) -> bool {
        false
    }
}

impl OperatorSessionHandle for CollaborativeOperatorSession {
    fn tab_id(&self) -> String {
        CollaborativeOperatorSession::tab_id(self).to_string()
    }

    fn forced_handoff(&self) -> Option<String> {
        CollaborativeOperatorSession::forced_handoff(self)
    }

    fn take_handoff(&self) -> Option<OperatorHandoff> {
        CollaborativeOperatorSession::take_handoff(self)
    }

    fn credential_request(&self) -> Option<Value> {
        CollaborativeOperatorSession::credential_request(self)
    }

    fn credential_update_request(&self) -> Option<Value> {
        CollaborativeOperatorSession::credential_update_request(self)
    }

    fn saved_credential_present(&self) -> bool {
        CollaborativeOperatorSession::saved_credential_present(self)
    }

    fn last_progress(&self) -> Option<OperatorProgress> {
        CollaborativeOperatorSession::last_progress(self)
    }

    fn cleanup(&self, keep_open: bool) {
        CollaborativeOperatorSession::cleanup(self, keep_open);
    }

    fn report_outcome(&self, outcome: &str, text: &str) -> bool {
        CollaborativeOperatorSession::report_outcome(self, outcome, text)
    }
}

impl OperatorSessionHandle for BrowserOperatorHost {
    fn tab_id(&self) -> String {
        BrowserOperatorHost::tab_id(self).to_string()
    }

    fn forced_handoff(&self) -> Option<String> {
        BrowserOperatorHost::forced_handoff(self)
    }

    fn take_handoff(&self) -> Option<OperatorHandoff> {
        BrowserOperatorHost::take_handoff(self)
    }

    fn credential_request(&self) -> Option<Value> {
        BrowserOperatorHost::credential_request(self)
    }

    fn credential_update_request(&self) -> Option<Value> {
        BrowserOperatorHost::credential_update_request(self)
    }

    fn saved_credential_present(&self) -> bool {
        BrowserOperatorHost::saved_credential_present(self)
    }

    fn last_progress(&self) -> Option<OperatorProgress> {
        BrowserOperatorHost::last_progress(self)
    }

    fn cleanup(&self, keep_open: bool) {
        BrowserOperatorHost::cleanup(self, keep_open);
    }
}

/// One observer tick for the browser-operator run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BrowserObserverTick {
    pub terminal: bool,
    pub state: NativeRunState,
    pub state_reason: Option<String>,
}

/// Host-trusted browser control actions forwarded through the browser-only
/// PI-07 helper (ADR 0010 B3b). `Interrupt` is supported by the helper and its
/// tests; the native flow drives whole-run Stop for user stop/handoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BrowserRuntimeAction {
    Steer,
    Stop,
}

impl BrowserRuntimeAction {
    #[must_use]
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Steer => "steer",
            Self::Stop => "stop",
        }
    }
}

/// One host-trusted control request for the current `superbot:browser` run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BrowserRuntimeControl {
    pub action: BrowserRuntimeAction,
    pub run_id: String,
    pub message: Option<String>,
}

/// Host side effects the native browser flow drives. Production binds these to
/// B2/PI-04/PI-08; tests inject a deterministic fake.
pub(super) trait NativeBrowserRuntime: Sync {
    /// Remove stale generated browser-operator files under the isolated agent
    /// dir before preparing a new task (restart/startup cleanup).
    fn cleanup_stale(&self) -> Result<(), String>;
    /// Open the dedicated isolated tab + loopback tool server + generated
    /// files. `previous_tab` is the last Super Bot-owned isolated tab id when
    /// this is a follow-up task; implementations may reuse that exact tab when
    /// it is still usable and otherwise open a fresh dedicated tab. On failure
    /// no tab/server/file remains (B2 guarantees).
    fn prepare_operator(
        &self,
        previous_tab: Option<&str>,
    ) -> Result<Box<dyn OperatorSessionHandle>, String>;
    /// Launch the async `browser-operator` child and return its host run id.
    fn launch(&self, spec: &BrowserDispatchSpec) -> Result<String, String>;
    /// Cancel an in-progress launch (control terminal event during launch).
    fn cancel_launch(&self);
    /// One PI-04 observer tick for the browser owner session.
    fn tick(&self, run_id: &str) -> Result<BrowserObserverTick, String>;
    /// Verified stop/reap of the owned runner.
    fn stop(&self, run_id: &str) -> Result<(), String>;
    /// Read the bounded result metadata + structured output for the run.
    fn result_data(&self, run_id: &str) -> Result<Option<NativeResultData>, String>;
    /// Host-trusted steer/stop for the current browser run through the
    /// browser-only PI-07 helper (trusted-UI approval + one-shot ledger).
    fn control(&self, control: &BrowserRuntimeControl) -> Result<NativeControlReceipt, String>;
    /// Mount a prepared collaborative operator session on the **existing**
    /// persistent Anvi browser-session tab (no new tab is created). Runtime
    /// implementations that only support legacy dedicated tabs keep the
    /// fail-closed default.
    fn prepare_collaborative_operator(
        &self,
        _tab_id: &str,
        _collaboration: Arc<dyn OperatorCollaboration>,
    ) -> Result<Box<dyn OperatorSessionHandle>, String> {
        Err("browser operator collaborative mount is unavailable".to_string())
    }
}

/// Forced or observed host handoff state passed into terminal mapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HandoffSnapshot {
    pub reason: String,
    pub credential_request: Option<Value>,
}

/// Terminal observation fed to the pure outcome mapper. `credential_request`
/// is the latest sanitized credential metadata (site + observed fields, never
/// values) from login observations; `saved_credential_present` records whether
/// the user already supplied an exact-origin saved credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TerminalObservation {
    pub forced_handoff: Option<HandoffSnapshot>,
    pub credential_request: Option<Value>,
    pub saved_credential_present: bool,
    pub state: NativeRunState,
    pub state_reason: Option<String>,
    pub result: Result<Option<NativeResultData>, String>,
}

/// Pure mapped outcome for one terminal browser-operator run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum BrowserTaskOutcome {
    Done {
        summary: String,
    },
    Handoff {
        summary: String,
        credential_request: Option<Value>,
    },
    Blocked {
        reason: String,
    },
    Failed {
        reason: String,
    },
}

/// Sanitize + bound untrusted model/host text for task details/results.
fn bounded_outcome_text(raw: &str, max_chars: usize) -> String {
    let redacted = crate::superbot::actions::redact_output(raw, max_chars);
    let mut out = String::new();
    let mut count = 0usize;
    for ch in redacted.trim().chars() {
        if count >= max_chars {
            break;
        }
        if ch.is_control() {
            if !ch.is_whitespace() {
                continue;
            }
            if out.ends_with(' ') {
                continue;
            }
            out.push(' ');
        } else {
            out.push(ch);
            count += 1;
        }
    }
    out.trim().to_string()
}

fn bounded_progress_detail(raw: &str) -> String {
    let detail = bounded_outcome_text(raw, MAX_PROGRESS_DETAIL_CHARS);
    if detail.is_empty() {
        "（无详情）".to_string()
    } else {
        detail
    }
}

/// Map the authoritative terminal state + structured output to the task
/// outcome expected by `Superbot::finish_browser_task`. Host forced handoff
/// always wins; upstream `state:"complete"` alone is never success.
pub(super) fn map_terminal_outcome(observation: &TerminalObservation) -> BrowserTaskOutcome {
    if let Some(forced) = &observation.forced_handoff {
        let summary = bounded_outcome_text(&forced.reason, MAX_OUTCOME_TEXT_CHARS);
        let summary = if summary.is_empty() {
            "需要用户接管浏览器任务".to_string()
        } else {
            summary
        };
        // Host forced handoff attaches only the forced request: the operator
        // already suppresses it when an exact-origin saved credential exists.
        return BrowserTaskOutcome::Handoff {
            summary,
            credential_request: forced.credential_request.clone(),
        };
    }
    if observation.state != NativeRunState::Completed {
        let state_text = match observation.state {
            NativeRunState::Failed => "browser-operator 执行失败",
            NativeRunState::TimedOut => "browser-operator 超时",
            NativeRunState::Cancelled => "browser-operator 已停止",
            NativeRunState::Interrupted => "browser-operator 已中断",
            NativeRunState::Pending | NativeRunState::Running | NativeRunState::Unknown => {
                "browser-operator 未到达终态"
            }
            NativeRunState::Completed => unreachable!(),
        };
        let reason = match observation
            .state_reason
            .as_deref()
            .map(|reason| bounded_outcome_text(reason, MAX_OUTCOME_TEXT_CHARS))
            .filter(|reason| !reason.is_empty())
        {
            Some(detail) => format!("{state_text}：{detail}；不自动重试"),
            None => format!("{state_text}（{}）；不自动重试", observation.state.as_str()),
        };
        return BrowserTaskOutcome::Failed { reason };
    }
    let data = match &observation.result {
        Err(error) => {
            let error = bounded_outcome_text(error, MAX_PROGRESS_DETAIL_CHARS);
            return BrowserTaskOutcome::Failed {
                reason: format!("读取 browser-operator 结构化结果失败：{error}"),
            };
        }
        Ok(None) => {
            return BrowserTaskOutcome::Failed {
                reason: "browser-operator 未产生结果文件，按失败处理（不自动重试）".to_string(),
            };
        }
        Ok(Some(data)) => data,
    };
    if data.success == Some(false) {
        return BrowserTaskOutcome::Failed {
            reason: "browser-operator 结果标记为失败（success=false），不自动重试".to_string(),
        };
    }
    let Some(structured) = &data.structured else {
        return BrowserTaskOutcome::Failed {
            reason: "browser-operator 缺少 structuredOutput，按失败处理（不自动重试）".to_string(),
        };
    };
    let summary = bounded_outcome_text(&structured.summary, MAX_OUTCOME_TEXT_CHARS);
    let reason_text = structured
        .reason
        .as_deref()
        .map(|reason| bounded_outcome_text(reason, MAX_OUTCOME_TEXT_CHARS))
        .filter(|reason| !reason.is_empty());
    match structured.outcome {
        StructuredOutcome::Done => BrowserTaskOutcome::Done { summary },
        StructuredOutcome::Handoff => {
            let summary = reason_text.or_else(|| (!summary.is_empty()).then_some(summary))
                .unwrap_or_else(|| "需要用户接管浏览器任务".to_string());
            // First-time login (no saved credential): keep the host-supplied
            // card so the user can enter credentials. Once the user already
            // supplied an exact-origin saved credential, never auto-attach a
            // card: only the model's explicit `requestCredential:true`
            // judgement attaches the sanitized update metadata.
            let credential_request = if observation.saved_credential_present {
                if structured.request_credential == Some(true) {
                    observation.credential_request.clone()
                } else {
                    None
                }
            } else {
                observation.credential_request.clone()
            };
            BrowserTaskOutcome::Handoff {
                summary,
                credential_request,
            }
        }
        StructuredOutcome::Blocked => {
            let reason = reason_text
                .or_else(|| (!summary.is_empty()).then_some(summary))
                .unwrap_or_else(|| "browser-operator 无法安全完成任务".to_string());
            BrowserTaskOutcome::Blocked { reason }
        }
    }
}

fn handoff_value(summary: &str, credential_request: Option<Value>, tab_id: Option<&str>) -> Value {
    let mut value = json!({
        "handoff": true,
        "summary": summary,
    });
    if let Some(tab_id) = tab_id
        && !tab_id.is_empty()
    {
        value["tabId"] = json!(tab_id);
    }
    if let Some(request) = credential_request {
        value["credentialRequest"] = request;
    }
    value
}

fn outcome_to_result(outcome: BrowserTaskOutcome, tab_id: &str) -> Result<Value, String> {
    match outcome {
        BrowserTaskOutcome::Done { summary } => Ok(json!({
            "summary": summary,
            "tabId": tab_id,
        })),
        BrowserTaskOutcome::Handoff {
            summary,
            credential_request,
        } => Ok(handoff_value(&summary, credential_request, Some(tab_id))),
        BrowserTaskOutcome::Blocked { reason } => {
            Err(if reason.is_empty() {
                "browser-operator blocked".to_string()
            } else {
                reason
            })
        }
        BrowserTaskOutcome::Failed { reason } => Err(if reason.is_empty() {
            "browser-operator failed".to_string()
        } else {
            reason
        }),
    }
}

fn drain_control(control: &Receiver<Value>) -> Vec<ControlEvent> {
    use std::sync::mpsc::TryRecvError;
    let mut events = Vec::new();
    loop {
        match control.try_recv() {
            Ok(value) => events.push(decode(&value)),
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => {
                events.push(ControlEvent::Disconnect);
                break;
            }
        }
    }
    events
}

fn is_terminal_control(event: &ControlEvent) -> bool {
    matches!(
        event,
        ControlEvent::Stop | ControlEvent::Handoff(_) | ControlEvent::Hidden | ControlEvent::Disconnect
    )
}

fn terminal_control(events: &[ControlEvent]) -> Option<ControlEvent> {
    events.iter().find(|event| is_terminal_control(event)).cloned()
}

fn steer_messages(events: &[ControlEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            ControlEvent::Steer(text) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn emit_running_progress(
    progress: &mut dyn FnMut(Value),
    detail: &str,
    step: Option<u64>,
    tab_id: &str,
) {
    let mut value = json!({
        "status": "running",
        "detail": bounded_progress_detail(detail),
        "tabId": tab_id,
    });
    if let Some(step) = step {
        value["step"] = json!(step);
    }
    progress(value);
}

fn emit_handoff_progress(progress: &mut dyn FnMut(Value), detail: &str, tab_id: &str) {
    progress(json!({
        "status": "handoff",
        "detail": bounded_progress_detail(detail),
        "tabId": tab_id,
    }));
}

fn emit_steer_unavailable_progress(progress: &mut dyn FnMut(Value), count: usize, tab_id: &str) {
    if count == 0 {
        return;
    }
    emit_running_progress(
        progress,
        &format!("补充要求未送达（{count} 条）：browser-operator 尚未启动；当前任务继续"),
        None,
        tab_id,
    );
}

fn progress_detail_from_operator(update: &OperatorProgress) -> String {
    let outcome = if update.ok { "成功" } else { "失败" };
    let mut detail = format!(
        "browser-operator 第 {} 步：{} {}",
        update.steps, update.method, outcome
    );
    let title = update.title.trim();
    if !title.is_empty() {
        detail.push_str(" · ");
        detail.push_str(title);
    }
    // B2 already supplies origin+path only; strip query/fragment again as
    // defense in depth so a token never reaches task detail/events.
    let url = update
        .url
        .trim()
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .trim();
    if !url.is_empty() {
        detail.push_str(" · ");
        detail.push_str(url);
    }
    if let Some(notice) = update.notice.as_deref() {
        let notice = notice.trim();
        if !notice.is_empty() {
            detail.push_str(" · ");
            detail.push_str(notice);
        }
    }
    detail
}

fn poll_operator_progress(
    handle: &dyn OperatorSessionHandle,
    progress: &mut dyn FnMut(Value),
    tab_id: &str,
    last_key: &mut Option<(String, bool, u64)>,
) {
    let Some(update) = handle.last_progress() else {
        return;
    };
    let key = (update.method.clone(), update.ok, update.steps);
    if last_key.as_ref() == Some(&key) {
        return;
    }
    *last_key = Some(key);
    let detail = progress_detail_from_operator(&update);
    emit_running_progress(progress, &detail, Some(update.steps), tab_id);
}

fn receipt_verified_terminal(receipt: &NativeControlReceipt) -> bool {
    matches!(
        receipt.state.as_str(),
        "completed" | "failed" | "cancelled" | "timed_out" | "interrupted"
    ) && receipt
        .termination
        .as_ref()
        .is_some_and(|outcome| outcome.gone)
}

/// Stop the current browser run through the host-trusted PI-07 Stop helper
/// (upstream stop inbox with verified-termination fallback). If the helper did
/// not return a verified terminal receipt, fall back to the host verified
/// termination so a user stop/handoff never leaves an orphan runner.
fn stop_run_with_host_control<R: NativeBrowserRuntime>(runtime: &R, run_id: &str) {
    let control = BrowserRuntimeControl {
        action: BrowserRuntimeAction::Stop,
        run_id: run_id.to_string(),
        message: None,
    };
    let verified = runtime
        .control(&control)
        .map(|receipt| receipt_verified_terminal(&receipt))
        .unwrap_or(false);
    if !verified {
        let _ = runtime.stop(run_id);
    }
}

/// Apply one user steer message through the host-trusted helper. Success and
/// failure are reported as bounded safe progress; the task keeps running and
/// the steer text/secret data is never echoed into task detail.
fn apply_steer_control<R: NativeBrowserRuntime>(
    runtime: &R,
    run_id: &str,
    text: &str,
    progress: &mut dyn FnMut(Value),
    tab_id: &str,
) {
    let control = BrowserRuntimeControl {
        action: BrowserRuntimeAction::Steer,
        run_id: run_id.to_string(),
        message: Some(text.to_string()),
    };
    let detail = match runtime.control(&control) {
        Ok(receipt) => {
            let delivery = receipt
                .steer
                .as_ref()
                .map(|steer| steer.delivery_status.as_str())
                .or(receipt.delivery_status.as_deref())
                .unwrap_or("pending");
            let delivery = bounded_outcome_text(delivery, 24);
            match delivery.as_str() {
                "delivered" => {
                    "已送达补充要求（browser-operator 已接收）；当前任务继续".to_string()
                }
                "failed" => {
                    "补充要求未送达（browser-operator 未接收）；当前任务继续".to_string()
                }
                other => format!("补充要求已提交（投递状态：{other}）；当前任务继续"),
            }
        }
        Err(error) => format!(
            "补充要求发送失败：{}；当前任务继续",
            bounded_outcome_text(&error, MAX_PROGRESS_DETAIL_CHARS)
        ),
    };
    emit_running_progress(progress, &detail, None, tab_id);
}

fn forced_handoff_snapshot(handle: &dyn OperatorSessionHandle) -> Option<HandoffSnapshot> {
    if let Some(handoff) = handle.take_handoff() {
        return Some(HandoffSnapshot {
            reason: handoff.reason,
            credential_request: handoff.credential_request,
        });
    }
    handle
        .forced_handoff()
        .map(|reason| HandoffSnapshot {
            reason,
            credential_request: handle.credential_request(),
        })
}

fn control_terminal_without_run(
    event: ControlEvent,
    handle: Option<&dyn OperatorSessionHandle>,
    tab_id: Option<&str>,
) -> Result<Value, String> {
    let credential = handle.and_then(|handle| handle.credential_request());
    match event {
        ControlEvent::Stop | ControlEvent::Disconnect => {
            Err("browser-operator 已停止（用户停止）".to_string())
        }
        ControlEvent::Handoff(reason) => {
            let summary = reason
                .map(|reason| bounded_outcome_text(&reason, MAX_OUTCOME_TEXT_CHARS))
                .filter(|reason| !reason.is_empty())
                .unwrap_or_else(|| "已交由用户接管".to_string());
            Ok(handoff_value(&summary, credential, tab_id))
        }
        ControlEvent::Hidden => Ok(handoff_value(
            "应用窗口已隐藏，浏览器操作已暂停并交由用户接管",
            credential,
            tab_id,
        )),
        ControlEvent::Steer(_) | ControlEvent::None => {
            Err("browser-operator 控制事件无效".to_string())
        }
    }
}

fn control_terminal_with_run<R: NativeBrowserRuntime>(
    runtime: &R,
    handle: &dyn OperatorSessionHandle,
    run_id: &str,
    event: ControlEvent,
    tab_id: &str,
    progress: &mut dyn FnMut(Value),
) -> Result<Value, String> {
    // Stop the child first so a stopped/handed-off task never keeps mutating
    // the page; cleanup (and keep_open for handoff) follows in the caller.
    // User stop/handoff/hidden controls go through the browser-only PI-07
    // host helper with verified-termination fallback; channel disconnect is a
    // host-initiated verified stop (not a trusted-UI approval request).
    match &event {
        ControlEvent::Stop | ControlEvent::Handoff(_) | ControlEvent::Hidden => {
            stop_run_with_host_control(runtime, run_id);
        }
        ControlEvent::Disconnect => {
            let _ = runtime.stop(run_id);
        }
        ControlEvent::Steer(_) | ControlEvent::None => {}
    }
    let result = control_terminal_without_run(event, Some(handle), Some(tab_id));
    if let Ok(value) = &result
        && value.get("handoff").and_then(Value::as_bool) == Some(true)
        && let Some(summary) = value.get("summary").and_then(Value::as_str)
    {
        emit_handoff_progress(progress, summary, tab_id);
    }
    result
}

/// Launch the dispatcher while still consuming the control channel. A terminal
/// control event during launch cancels the launch repeatedly until it returns
/// (the active flag may be registered slightly after the first poll).
fn launch_with_control<R: NativeBrowserRuntime>(
    runtime: &R,
    control: &Receiver<Value>,
    spec: &BrowserDispatchSpec,
    poll_ms: u64,
) -> (Result<String, String>, Vec<ControlEvent>) {
    std::thread::scope(|scope| {
        let task = scope.spawn(|| runtime.launch(spec));
        let mut events = Vec::new();
        let mut cancel_requested = false;
        loop {
            if task.is_finished() {
                break;
            }
            let new_events = drain_control(control);
            if new_events.iter().any(is_terminal_control) {
                cancel_requested = true;
            }
            events.extend(new_events);
            if cancel_requested {
                runtime.cancel_launch();
            }
            std::thread::sleep(Duration::from_millis(poll_ms.max(1)));
        }
        let joined = task
            .join()
            .unwrap_or_else(|_| Err("browser-operator launch thread panicked".to_string()));
        (joined, events)
    })
}

/// Map one terminal observer tick. Forced host handoff always wins; model
/// handoff emits a safe handoff progress update before returning.
fn terminal_from_tick<R: NativeBrowserRuntime>(
    runtime: &R,
    handle: &dyn OperatorSessionHandle,
    run_id: &str,
    tick: BrowserObserverTick,
    tab_id: &str,
    progress: &mut dyn FnMut(Value),
) -> Result<Value, String> {
    let forced = forced_handoff_snapshot(handle);
    let credential_request = handle.credential_update_request();
    let saved_credential_present = handle.saved_credential_present();
    let result = runtime.result_data(run_id);
    if tick.state != NativeRunState::Completed {
        let _ = runtime.stop(run_id);
    }
    let observation = TerminalObservation {
        forced_handoff: forced,
        credential_request,
        saved_credential_present,
        state: tick.state,
        state_reason: tick.state_reason,
        result,
    };
    let outcome = map_terminal_outcome(&observation);
    let result = outcome_to_result(outcome, tab_id);
    if let Ok(value) = &result
        && value.get("handoff").and_then(Value::as_bool) == Some(true)
        && let Some(summary) = value.get("summary").and_then(Value::as_str)
    {
        emit_handoff_progress(progress, summary, tab_id);
    }
    result
}

/// Host-forced handoff (password/captcha/sensitive/hidden/lost/risk): stop the
/// child through the host verified stop and return the handoff payload (the
/// owned tab stays open in the caller). Emits bounded handoff progress.
fn take_forced_handoff_result<R: NativeBrowserRuntime>(
    runtime: &R,
    handle: &dyn OperatorSessionHandle,
    run_id: &str,
    tab_id: &str,
    progress: &mut dyn FnMut(Value),
) -> Option<Result<Value, String>> {
    let handoff = forced_handoff_snapshot(handle)?;
    let _ = runtime.stop(run_id);
    let summary = bounded_outcome_text(&handoff.reason, MAX_OUTCOME_TEXT_CHARS);
    let summary = if summary.is_empty() {
        "需要用户接管浏览器任务".to_string()
    } else {
        summary
    };
    emit_handoff_progress(progress, &summary, tab_id);
    Some(Ok(handoff_value(
        &summary,
        handoff.credential_request,
        Some(tab_id),
    )))
}

fn observe_loop<R: NativeBrowserRuntime>(
    runtime: &R,
    handle: &dyn OperatorSessionHandle,
    run_id: &str,
    control: &Receiver<Value>,
    progress: &mut dyn FnMut(Value),
    config: &NativeBrowserConfig,
    tab_id: &str,
    mut pending_steers: Vec<String>,
) -> Result<Value, String> {
    let deadline = Instant::now() + Duration::from_millis(config.timeout_ms);
    let mut errors = 0u32;
    let mut last_progress_key: Option<(String, bool, u64)> = None;
    loop {
        let events = drain_control(control);
        if let Some(event) = terminal_control(&events) {
            return control_terminal_with_run(runtime, handle, run_id, event, tab_id, progress);
        }
        pending_steers.extend(steer_messages(&events));

        // Prompt forced-host-handoff check before doing any more work.
        if let Some(result) =
            take_forced_handoff_result(runtime, handle, run_id, tab_id, progress)
        {
            return result;
        }

        // Host-trusted steer through PI-07; success/failure is bounded
        // progress and never aborts a live run.
        if !pending_steers.is_empty() {
            let text = pending_steers.remove(0);
            apply_steer_control(runtime, run_id, &text, progress, tab_id);
            let events = drain_control(control);
            if let Some(event) = terminal_control(&events) {
                return control_terminal_with_run(runtime, handle, run_id, event, tab_id, progress);
            }
            pending_steers.extend(steer_messages(&events));
            if let Some(result) =
                take_forced_handoff_result(runtime, handle, run_id, tab_id, progress)
            {
                return result;
            }
        }

        poll_operator_progress(handle, progress, tab_id, &mut last_progress_key);

        match runtime.tick(run_id) {
            Ok(tick) => {
                errors = 0;
                // A password/risk page could be observed while the tick ran:
                // stop promptly before mapping any upstream terminal state.
                if let Some(result) =
                    take_forced_handoff_result(runtime, handle, run_id, tab_id, progress)
                {
                    return result;
                }
                if tick.terminal {
                    return terminal_from_tick(runtime, handle, run_id, tick, tab_id, progress);
                }
            }
            Err(error) => {
                errors = errors.saturating_add(1);
                if errors >= config.max_tick_errors.max(1) {
                    let detail = bounded_progress_detail(&format!("observer failed: {error}"));
                    let reason = match runtime.stop(run_id) {
                        Ok(()) => detail,
                        Err(stop_error) => format!(
                            "{detail}；停止子代理失败：{}",
                            bounded_progress_detail(&stop_error)
                        ),
                    };
                    return Err(reason);
                }
            }
        }

        poll_operator_progress(handle, progress, tab_id, &mut last_progress_key);

        if Instant::now() >= deadline {
            let reason = match runtime.stop(run_id) {
                Ok(()) => format!("browser-operator 超出 {}ms 超时上限；不自动重试", config.timeout_ms),
                Err(stop_error) => format!(
                    "browser-operator 超出 {}ms 超时上限；停止子代理失败：{}",
                    config.timeout_ms,
                    bounded_progress_detail(&stop_error)
                ),
            };
            return Err(reason);
        }
        std::thread::sleep(Duration::from_millis(config.poll_ms.max(1)));
    }
}

fn run_with_handle<R: NativeBrowserRuntime>(
    runtime: &R,
    handle: &dyn OperatorSessionHandle,
    control: &Receiver<Value>,
    progress: &mut dyn FnMut(Value),
    config: &NativeBrowserConfig,
    spec: &BrowserDispatchSpec,
    mut pending_steers: Vec<String>,
) -> Result<Value, String> {
    let tab_id = handle.tab_id();
    emit_running_progress(
        progress,
        "已打开专属隔离标签（browser-operator）",
        Some(0),
        &tab_id,
    );
    let (launch, launch_events) =
        launch_with_control(runtime, control, spec, config.launch_poll_ms);
    pending_steers.extend(steer_messages(&launch_events));
    let pending_terminal = terminal_control(&launch_events);
    match launch {
        Err(error) => {
            if let Some(event) = pending_terminal {
                return control_terminal_without_run(event, Some(handle), Some(&tab_id));
            }
            emit_steer_unavailable_progress(progress, pending_steers.len(), &tab_id);
            Err(format!(
                "browser-operator 启动失败：{}",
                bounded_progress_detail(&error)
            ))
        }
        Ok(run_id) => {
            if let Some(event) = pending_terminal {
                return control_terminal_with_run(
                    runtime,
                    handle,
                    &run_id,
                    event,
                    &tab_id,
                    progress,
                );
            }
            observe_loop(
                runtime,
                handle,
                &run_id,
                control,
                progress,
                config,
                &tab_id,
                pending_steers,
            )
        }
    }
}

/// Whether the owned dedicated tab stays open after one native task: a
/// completed task (Ok result carrying a tabId) and a handoff both keep it open
/// so the next Super Bot browser task in the same supervisor can reuse the
/// exact owned isolated tab; stop, blocked/failed and dispatch errors close it.
pub(super) fn keep_owned_tab_open(result: &Result<Value, String>) -> bool {
    match result {
        Ok(value) => {
            value.get("handoff").and_then(Value::as_bool) == Some(true)
                || value
                    .get("tabId")
                    .and_then(Value::as_str)
                    .is_some_and(|id| !id.is_empty())
        }
        Err(_) => false,
    }
}

/// Run one native browser task with an injected runtime. Cleanup happens
/// exactly once after a prepared operator handle exists: `keep_open` for a
/// completed task or handoff (see [`keep_owned_tab_open`]). Every earlier
/// failure happens before the handle exists (B2's prepare failure path rolls
/// back its own tab/server).
pub(super) fn run_native_flow<R: NativeBrowserRuntime>(
    runtime: &R,
    control: &Receiver<Value>,
    progress: &mut dyn FnMut(Value),
    config: &NativeBrowserConfig,
    spec: &BrowserDispatchSpec,
) -> Result<Value, String> {
    run_native_flow_with_previous(runtime, control, progress, config, spec, None)
}

/// Like [`run_native_flow`], but forwards the last Super Bot-owned isolated tab
/// id (`previous_tab`) to the runtime's prepare step for exact-tab reuse.
pub(super) fn run_native_flow_with_previous<R: NativeBrowserRuntime>(
    runtime: &R,
    control: &Receiver<Value>,
    progress: &mut dyn FnMut(Value),
    config: &NativeBrowserConfig,
    spec: &BrowserDispatchSpec,
    previous_tab: Option<&str>,
) -> Result<Value, String> {
    runtime.cleanup_stale()?;
    let pre_events = drain_control(control);
    if let Some(event) = terminal_control(&pre_events) {
        return control_terminal_without_run(event, None, None);
    }
    let pre_steers = steer_messages(&pre_events);

    let handle = runtime.prepare_operator(previous_tab)?;
    let result = run_with_handle(
        runtime,
        handle.as_ref(),
        control,
        progress,
        config,
        spec,
        pre_steers,
    );
    let keep_open = keep_owned_tab_open(&result);
    handle.cleanup(keep_open);
    result
}

/// Resolved local Pi default model/thinking input read from the host's own
/// `settings.json` (inside the bundled Pi agent dir; never the user's `~/.pi`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct PiDefaultSettings {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub thinking: Option<String>,
}

/// Provider/model declarations read from the host's own Pi `models.json`.
/// Only ids are kept: credentials, endpoints and other fields in that file are
/// never read into resolution, logged or returned in errors.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct PiModelsConfig {
    /// Declared providers in deterministic lexicographic id order; each
    /// provider's model ids keep their declaration order.
    pub providers: Vec<PiModelsProvider>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PiModelsProvider {
    pub id: String,
    pub models: Vec<String>,
}

fn bounded_setting(value: Option<&Value>, key: &str, max_chars: usize) -> Result<Option<String>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(raw)) => {
            if raw.trim() != raw || raw.chars().any(char::is_control) {
                return Err(format!("local Pi settings {key} is not printable text"));
            }
            if raw.is_empty() {
                return Ok(None);
            }
            if raw.chars().count() > max_chars {
                return Err(format!("local Pi settings {key} exceeds {max_chars} characters"));
            }
            Ok(Some(raw.clone()))
        }
        Some(_) => Err(format!("local Pi settings {key} must be a string")),
    }
}

pub(super) fn parse_pi_default_settings(value: &Value) -> Result<PiDefaultSettings, String> {
    if value.is_null() {
        return Ok(PiDefaultSettings::default());
    }
    let object = value
        .as_object()
        .ok_or_else(|| "local Pi settings.json must be a JSON object".to_string())?;
    Ok(PiDefaultSettings {
        provider: bounded_setting(object.get("defaultProvider"), "defaultProvider", MAX_PROVIDER_CHARS)?,
        model: bounded_setting(object.get("defaultModel"), "defaultModel", MAX_MODEL_ID_CHARS)?,
        thinking: bounded_setting(object.get("defaultThinkingLevel"), "defaultThinkingLevel", 32)?,
    })
}

fn validate_pi_models_field(raw: &str, field: &str, max_chars: usize) -> Result<String, String> {
    if raw.is_empty() {
        return Err(format!("local Pi models.json {field} must not be empty"));
    }
    if raw.trim() != raw || raw.chars().any(char::is_control) {
        return Err(format!("local Pi models.json {field} is not printable text"));
    }
    if raw.chars().count() > max_chars {
        return Err(format!("local Pi models.json {field} exceeds {max_chars} characters"));
    }
    Ok(raw.to_string())
}

pub(super) fn parse_pi_models_config(value: &Value) -> Result<PiModelsConfig, String> {
    if value.is_null() {
        return Ok(PiModelsConfig::default());
    }
    let object = value
        .as_object()
        .ok_or_else(|| "local Pi models.json must be a JSON object".to_string())?;
    let Some(providers_value) = object.get("providers") else {
        return Ok(PiModelsConfig::default());
    };
    if providers_value.is_null() {
        return Ok(PiModelsConfig::default());
    }
    let providers = providers_value
        .as_object()
        .ok_or_else(|| "local Pi models.json providers must be an object".to_string())?;
    let mut config = PiModelsConfig::default();
    for (raw_provider, provider_value) in providers {
        let provider = validate_pi_models_field(raw_provider, "provider id", MAX_PROVIDER_CHARS)?;
        let provider_object = provider_value.as_object().ok_or_else(|| {
            format!("local Pi models.json provider {provider:?} must be an object")
        })?;
        let mut models = Vec::new();
        match provider_object.get("models") {
            None | Some(Value::Null) => {}
            Some(Value::Array(items)) => {
                for item in items {
                    let item_object = item.as_object().ok_or_else(|| {
                        format!(
                            "local Pi models.json provider {provider:?} model entry must be an object"
                        )
                    })?;
                    let raw_id = item_object.get("id").and_then(Value::as_str).ok_or_else(|| {
                        format!(
                            "local Pi models.json provider {provider:?} model entry requires a string id"
                        )
                    })?;
                    models.push(validate_pi_models_field(
                        raw_id,
                        "model id",
                        MAX_MODEL_ID_CHARS,
                    )?);
                }
            }
            Some(_) => {
                return Err(format!(
                    "local Pi models.json provider {provider:?} models must be an array"
                ));
            }
        }
        config.providers.push(PiModelsProvider { id: provider, models });
    }
    config.providers.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(config)
}

fn read_bounded_json_file(
    path: &std::path::Path,
    max_bytes: u64,
    label: &str,
) -> Result<Option<Value>, String> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("stat {}: {error}", path.display())),
    };
    if meta.file_type().is_symlink() {
        return Err(format!(
            "refusing symlinked local Pi {label} {}",
            path.display()
        ));
    }
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    if meta.len() > max_bytes {
        return Err(format!(
            "local Pi {label} {} exceeds the {max_bytes} byte bound",
            path.display()
        ));
    }
    let bytes =
        std::fs::read(path).map_err(|error| format!("read {}: {error}", path.display()))?;
    let value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("parse {}: {error}", path.display()))?;
    Ok(Some(value))
}

fn read_pi_default_settings(bundle: &BundledPi) -> Result<PiDefaultSettings, String> {
    let path = bundle.agent_dir.join("settings.json");
    match read_bounded_json_file(&path, MAX_SETTINGS_BYTES, "settings.json")? {
        None => Ok(PiDefaultSettings::default()),
        Some(value) => parse_pi_default_settings(&value),
    }
}

pub(super) fn read_pi_models_config(bundle: &BundledPi) -> Result<PiModelsConfig, String> {
    let path = bundle.agent_dir.join("models.json");
    match read_bounded_json_file(&path, MAX_MODELS_BYTES, "models.json")? {
        None => Ok(PiModelsConfig::default()),
        Some(value) => parse_pi_models_config(&value),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HostModelIdentity {
    provider: String,
    model: String,
    full_id: String,
}

impl HostModelIdentity {
    fn new(provider: &str, model: &str) -> Self {
        Self {
            provider: provider.to_string(),
            model: model.to_string(),
            full_id: format!("{provider}/{model}"),
        }
    }
}

fn declared_model_identities(models: &PiModelsConfig) -> Vec<HostModelIdentity> {
    let mut identities: Vec<HostModelIdentity> = Vec::new();
    for provider in &models.providers {
        for id in &provider.models {
            if identities
                .iter()
                .any(|existing| existing.provider == provider.id && existing.model == *id)
            {
                continue;
            }
            identities.push(HostModelIdentity::new(&provider.id, id));
        }
    }
    identities
}

fn catalog_model_identities(
    catalog: &[ModelCatalogEntry],
    fallback_provider: Option<&str>,
) -> Vec<HostModelIdentity> {
    let mut identities: Vec<HostModelIdentity> = Vec::new();
    for entry in catalog {
        let entry_provider = entry.provider.trim();
        let provider = if entry_provider.is_empty() {
            fallback_provider.unwrap_or_default().trim()
        } else {
            entry_provider
        };
        let model = entry.id.trim();
        if provider.is_empty() || model.is_empty() {
            continue;
        }
        if identities
            .iter()
            .any(|existing| existing.provider == provider && existing.model == model)
        {
            continue;
        }
        identities.push(HostModelIdentity::new(provider, model));
    }
    identities
}

fn matching_catalog_entry<'a>(
    catalog: &'a [ModelCatalogEntry],
    full_id: &str,
) -> Option<&'a ModelCatalogEntry> {
    let (provider, model) = full_id.split_once('/')?;
    catalog
        .iter()
        .find(|entry| entry.provider.trim() == provider && entry.id.trim() == model)
        .or_else(|| {
            catalog
                .iter()
                .find(|entry| entry.provider.trim().is_empty() && entry.id.trim() == full_id)
        })
}

fn unique_model_match<'a>(
    matches: Vec<&'a HostModelIdentity>,
    model_text: &str,
    source: &str,
) -> Result<Option<&'a HostModelIdentity>, String> {
    match matches.len() {
        0 => Ok(None),
        1 => Ok(Some(matches[0])),
        count => {
            let providers: Vec<&str> = matches
                .iter()
                .map(|identity| identity.provider.as_str())
                .collect();
            Err(format!(
                "local Pi default model {model_text:?} is ambiguous across {count} {source} providers: {}; set defaultProvider or provider/model",
                providers.join(", ")
            ))
        }
    }
}

fn resolve_explicit_provider_model(provider: &str, model: &str) -> Result<HostModelIdentity, String> {
    let prefix = format!("{provider}/");
    let model_id = model.strip_prefix(&prefix).unwrap_or(model);
    if model_id.is_empty() {
        return Err(format!(
            "local Pi defaultModel {model:?} does not name a model id for provider {provider:?}"
        ));
    }
    Ok(HostModelIdentity::new(provider, model_id))
}

fn resolve_named_model(
    model_text: &str,
    declared: &[HostModelIdentity],
    catalog: &[ModelCatalogEntry],
) -> Result<HostModelIdentity, String> {
    let exact_declared: Vec<&HostModelIdentity> = declared
        .iter()
        .filter(|identity| identity.full_id == model_text)
        .collect();
    if let Some(identity) = unique_model_match(exact_declared, model_text, "Pi models.json")? {
        return Ok(identity.clone());
    }
    let bare_declared: Vec<&HostModelIdentity> = declared
        .iter()
        .filter(|identity| identity.model == model_text)
        .collect();
    if let Some(identity) = unique_model_match(bare_declared, model_text, "Pi models.json")? {
        return Ok(identity.clone());
    }
    let catalog_identities = catalog_model_identities(catalog, None);
    let exact_catalog: Vec<&HostModelIdentity> = catalog_identities
        .iter()
        .filter(|identity| identity.full_id == model_text)
        .collect();
    if let Some(identity) = unique_model_match(exact_catalog, model_text, "host catalog")? {
        return Ok(identity.clone());
    }
    let bare_catalog: Vec<&HostModelIdentity> = catalog_identities
        .iter()
        .filter(|identity| identity.model == model_text)
        .collect();
    if let Some(identity) = unique_model_match(bare_catalog, model_text, "host catalog")? {
        return Ok(identity.clone());
    }
    Err(format!(
        "local Pi default model {model_text:?} could not be resolved to a provider; set defaultProvider in local Pi settings or declare it in Pi models.json"
    ))
}

fn catalog_default_identity<'a>(
    identities: &'a [HostModelIdentity],
    catalog_default: Option<&str>,
) -> Option<&'a HostModelIdentity> {
    let default_full_id = catalog_default?.trim();
    if default_full_id.is_empty() {
        return None;
    }
    identities
        .iter()
        .find(|identity| identity.full_id == default_full_id)
        .or_else(|| {
            identities
                .iter()
                .find(|identity| identity.model == default_full_id)
        })
}

fn resolve_catalog_fallback(
    catalog: &[ModelCatalogEntry],
    catalog_default: Option<&str>,
    fallback_provider: Option<&str>,
) -> Result<HostModelIdentity, String> {
    let identities = catalog_model_identities(catalog, fallback_provider);
    if let Some(identity) = catalog_default_identity(&identities, catalog_default) {
        return Ok(identity.clone());
    }
    if identities.len() == 1 {
        return Ok(identities[0].clone());
    }
    if identities.is_empty() {
        return Err(match fallback_provider {
            Some(provider) => format!(
                "local Pi defaultModel is not configured for provider {provider:?} and the host catalog has no enabled Pi models; set defaultModel in local Pi settings or enable a Pi model"
            ),
            None => "local Pi default model is not configured and the host catalog has no enabled Pi models; set defaultModel in local Pi settings or enable a Pi model".to_string(),
        });
    }
    Err(format!(
        "local Pi defaultModel is not configured and the host catalog has {} enabled models; set defaultModel in local Pi settings or enable one default Pi model",
        identities.len()
    ))
}

fn resolve_named_provider(
    provider: &str,
    declared: &[HostModelIdentity],
    catalog: &[ModelCatalogEntry],
    catalog_default: Option<&str>,
) -> Result<HostModelIdentity, String> {
    if let Some(first) = declared
        .iter()
        .find(|identity| identity.provider == provider)
    {
        return Ok(first.clone());
    }
    let catalog_identities = catalog_model_identities(catalog, Some(provider));
    let provider_catalog: Vec<&HostModelIdentity> = catalog_identities
        .iter()
        .filter(|identity| identity.provider == provider)
        .collect();
    if !provider_catalog.is_empty() {
        if let Some(default_identity) = catalog_default_identity(&catalog_identities, catalog_default)
            && default_identity.provider == provider
        {
            return Ok(default_identity.clone());
        }
        if provider_catalog.len() == 1 {
            return Ok(provider_catalog[0].clone());
        }
        return Err(format!(
            "local Pi defaultModel is not configured and provider {provider:?} has {} enabled host catalog models; set defaultModel in local Pi settings",
            provider_catalog.len()
        ));
    }
    resolve_catalog_fallback(catalog, catalog_default, Some(provider))
}

/// Resolve the explicit host model/thinking for `browser-operator` the same
/// way the Super Bot main coordinator's bundled Pi resolves its effective
/// default: explicit `settings.json` first, then `models.json` provider/model
/// declarations in Pi's start-up spirit, then the enabled host catalog default
/// or single enabled model. Host-selected models do not need an enabled
/// catalog row; unresolvable/ambiguous/unsupported choices fail closed and
/// nothing from the main Bot model output or the browser child chooses either.
pub(super) fn resolve_host_model_thinking(
    settings: &PiDefaultSettings,
    models: &PiModelsConfig,
    catalog: &[ModelCatalogEntry],
    catalog_default: Option<&str>,
) -> Result<(String, String), String> {
    let declared = declared_model_identities(models);
    let identity = match (settings.provider.as_deref(), settings.model.as_deref()) {
        (Some(provider), Some(model)) => resolve_explicit_provider_model(provider, model)?,
        (None, Some(model)) => resolve_named_model(model, &declared, catalog)?,
        (Some(provider), None) => {
            resolve_named_provider(provider, &declared, catalog, catalog_default)?
        }
        (None, None) => {
            if let Some(first) = declared.first() {
                first.clone()
            } else {
                resolve_catalog_fallback(catalog, catalog_default, None)?
            }
        }
    };
    let thinking = settings
        .thinking
        .clone()
        .unwrap_or_else(|| "off".to_string());
    if !anvil_session::model::THINKING_LEVELS.contains(&thinking.as_str()) {
        return Err(format!(
            "local Pi defaultThinkingLevel {thinking:?} is not a supported thinking level"
        ));
    }
    if let Some(entry) = matching_catalog_entry(catalog, &identity.full_id)
        && !entry.thinking_levels.is_empty()
        && !entry.thinking_levels.iter().any(|level| level == &thinking)
    {
        return Err(format!(
            "local Pi defaultThinkingLevel {thinking:?} is not supported by {}/{} (supported: {:?})",
            entry.provider, entry.id, entry.thinking_levels
        ));
    }
    Ok((identity.full_id, thinking))
}

/// Resolve the host-selected model/thinking for an Anvi workspace subagent
/// (`agent.spawn`, ANVI-ARCH-05) exactly like the main coordinator / browser
/// operator: explicit local Pi `settings.json`, then `models.json`, then the
/// enabled host catalog default. No model output chooses it; unresolvable,
/// ambiguous or unsupported defaults fail closed before any dispatch.
pub(crate) fn resolve_anvi_agent_model(session: &SessionState) -> Result<(String, String), String> {
    let bundle = subagent::ensure_gate(session, false)?;
    let settings = read_pi_default_settings(&bundle)?;
    let models = read_pi_models_config(&bundle)?;
    let catalog = session.native_model_catalog();
    let catalog_default = session.native_model_catalog_default();
    let (model, thinking) = resolve_host_model_thinking(
        &settings,
        &models,
        &catalog,
        catalog_default.as_deref(),
    )?;
    let validated = subagent::validate_host_browser_model(session, &model, &thinking)?;
    Ok((validated.full_id, validated.thinking))
}

/// Gate + policy lifecycle + explicit model resolution preflight for one
/// native browser task. Fails closed before opening a tab when the gate,
/// platform, switch, policy, bundle or model/thinking is unavailable.
pub(super) fn preflight_native_browser(
    session: &SessionState,
    gate_open: bool,
    goal: &str,
) -> Result<BrowserDispatchSpec, String> {
    if goal.trim().is_empty() || goal.chars().count() > MAX_TASK_CHARS {
        return Err(format!(
            "browser-operator brief must be 1..={MAX_TASK_CHARS} characters"
        ));
    }
    let bundle = subagent::ensure_gate(session, gate_open)?;
    let settings = read_pi_default_settings(&bundle)?;
    let models = read_pi_models_config(&bundle)?;
    let catalog = session.native_model_catalog();
    let catalog_default = session.native_model_catalog_default();
    let (model, thinking) =
        resolve_host_model_thinking(&settings, &models, &catalog, catalog_default.as_deref())?;
    let validated = subagent::validate_host_browser_model(session, &model, &thinking)?;
    Ok(BrowserDispatchSpec {
        agent: BROWSER_OPERATOR_AGENT.to_string(),
        brief: goal.to_string(),
        model: validated.full_id,
        provider: validated.provider,
        model_id: validated.model,
        thinking: validated.thinking,
        label: BROWSER_TASK_LABEL.to_string(),
        timeout_ms: BROWSER_OPERATOR_TIMEOUT_MS,
        gate_open,
    })
}

/// Callback hook kept explicit for tests of the production cleanup order.
pub(super) fn cleanup_stale_data(data_dir: &std::path::Path) -> Result<(), String> {
    BrowserOperatorHost::cleanup_stale(data_dir)
}

struct AppRuntime<'a> {
    app: &'a AppHandle,
    session: &'a SessionState,
    data_dir: PathBuf,
    ledger: Mutex<ApprovalLedger>,
}

fn next_browser_control_approval_id(action: BrowserRuntimeAction) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let sequence = COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    format!(
        "superbot-browser-{}-{}-{nanos}-{sequence}",
        action.as_str(),
        std::process::id()
    )
}

impl NativeBrowserRuntime for AppRuntime<'_> {
    fn cleanup_stale(&self) -> Result<(), String> {
        cleanup_stale_data(&self.data_dir)
    }

    fn prepare_operator(
        &self,
        previous_tab: Option<&str>,
    ) -> Result<Box<dyn OperatorSessionHandle>, String> {
        let host = BrowserOperatorHost::prepare_with_previous(
            self.app,
            &self.data_dir,
            Some(self.session.catalog_database()),
            previous_tab,
        )?;
        Ok(Box::new(host))
    }

    fn prepare_collaborative_operator(
        &self,
        tab_id: &str,
        collaboration: Arc<dyn OperatorCollaboration>,
    ) -> Result<Box<dyn OperatorSessionHandle>, String> {
        let session = CollaborativeOperatorSession::prepare_on_session_tab(
            self.app,
            &self.data_dir,
            Some(self.session.catalog_database()),
            tab_id,
            collaboration,
        )?;
        Ok(Box::new(session))
    }

    fn launch(&self, spec: &BrowserDispatchSpec) -> Result<String, String> {
        let request = spec.dispatch_request();
        let outcome = subagent::dispatch_browser(self.session, &request, Some(BROWSER_LAUNCH_KEY))?;
        if outcome.mode != DispatchMode::Async
            || outcome.state != "started"
            || outcome.run_id.trim().is_empty()
        {
            return Err("browser-operator dispatch did not start an async run".to_string());
        }
        Ok(outcome.run_id)
    }

    fn cancel_launch(&self) {
        let _ = subagent::cancel(self.session, Some(BROWSER_LAUNCH_KEY), None);
    }

    fn tick(&self, run_id: &str) -> Result<BrowserObserverTick, String> {
        let tick = subagent::tick_browser(self.session, run_id)?;
        Ok(BrowserObserverTick {
            terminal: tick.terminal,
            state: tick.state,
            state_reason: tick.state_reason,
        })
    }

    fn stop(&self, run_id: &str) -> Result<(), String> {
        subagent::stop_browser(self.session, run_id)
    }

    fn result_data(&self, run_id: &str) -> Result<Option<NativeResultData>, String> {
        let binding = anvil_session::native_lifecycle::load_binding(&self.data_dir, run_id)?;
        if binding.owner_session != subagent::BROWSER_OWNER_SESSION {
            return Err("browser-operator binding owner mismatch".to_string());
        }
        read_native_result_data(&self.data_dir, &binding)
    }

    fn control(&self, control: &BrowserRuntimeControl) -> Result<NativeControlReceipt, String> {
        let now = now_unix_ms();
        let (action, approval_action) = match control.action {
            BrowserRuntimeAction::Steer => (ControlAction::Steer, ApprovalAction::SteerRun),
            BrowserRuntimeAction::Stop => (ControlAction::Stop, ApprovalAction::StopRun),
        };
        let request = NativeControlRequest {
            approval: ApprovalRequest {
                id: next_browser_control_approval_id(control.action),
                session_id: subagent::BROWSER_OWNER_SESSION.to_string(),
                action: approval_action,
                target: control.run_id.clone(),
                issued_at_ms: now,
                expires_at_ms: now.saturating_add(BROWSER_CONTROL_APPROVAL_TTL_MS),
                source: ApprovalSource::UserUi,
            },
            action,
            run_id: control.run_id.clone(),
            message: control.message.clone(),
            ..NativeControlRequest::default()
        };
        let mut ledger = self
            .ledger
            .lock()
            .map_err(|_| "browser control approval ledger lock poisoned".to_string())?;
        control_browser_session_run(
            &self.data_dir,
            subagent::BROWSER_OWNER_SESSION,
            &request,
            true,
            now,
            Duration::from_millis(DEFAULT_TERMINATION_GRACE_MS),
            &mut ledger,
        )
    }
}

/// Maps one collaborative native result to the collaboration terminal event
/// kind (`done|blocked|failed`) and bounded summary text.
fn collaborative_terminal(result: &Result<Value, String>) -> (&'static str, String) {
    match result {
        Ok(value) => {
            let summary = value
                .get("summary")
                .and_then(Value::as_str)
                .map(|text| bounded_outcome_text(text, MAX_OUTCOME_TEXT_CHARS))
                .unwrap_or_default();
            let handoff = value.get("handoff").and_then(Value::as_bool) == Some(true);
            if handoff {
                (
                    "blocked",
                    if summary.is_empty() {
                        "browser-operator 已交由用户接管".to_string()
                    } else {
                        summary
                    },
                )
            } else {
                (
                    "done",
                    if summary.is_empty() {
                        "browser-operator 已完成".to_string()
                    } else {
                        summary
                    },
                )
            }
        }
        Err(error) => (
            "failed",
            bounded_outcome_text(error, MAX_OUTCOME_TEXT_CHARS),
        ),
    }
}

/// Runs the existing native browser-operator lifecycle over an injected
/// runtime, but mounts its operator session on the existing persistent Anvi
/// session tab through [`NativeBrowserRuntime::prepare_collaborative_operator`]
/// (never a new tab). Whatever the outcome, the page is kept open
/// (`cleanup(true)`), and the terminal `done|blocked|failed` event is reported
/// through the collaboration sink.
pub(super) fn run_collaborative_flow_with<R: NativeBrowserRuntime>(
    runtime: &R,
    control: &Receiver<Value>,
    progress: &mut dyn FnMut(Value),
    config: &NativeBrowserConfig,
    spec: &BrowserDispatchSpec,
    tab_id: &str,
    collaboration: Arc<dyn OperatorCollaboration>,
) -> Result<Value, String> {
    if tab_id.trim().is_empty() {
        return Err("browser operator: existing session tab id is empty".to_string());
    }
    runtime.cleanup_stale()?;
    let pre_events = drain_control(control);
    if let Some(event) = terminal_control(&pre_events) {
        return control_terminal_without_run(event, None, Some(tab_id));
    }
    let pre_steers = steer_messages(&pre_events);

    let handle = runtime.prepare_collaborative_operator(tab_id, collaboration)?;
    let result = run_with_handle(
        runtime,
        handle.as_ref(),
        control,
        progress,
        config,
        spec,
        pre_steers,
    );
    let (outcome_kind, outcome_text) = collaborative_terminal(&result);
    let _ = handle.report_outcome(outcome_kind, &outcome_text);
    // The collaborative page is persistent: never close the existing session
    // tab, even on failure or stop.
    handle.cleanup(true);
    result
}

/// Production collaborative browser-operator entry: reuses the existing
/// Anvi session tab (`tab_id`), never creates a dedicated tab and keeps the
/// page open on every exit path. Gate/platform/policy/bundle/catalog/model are
/// validated by [`preflight_native_browser`] before the operator mounts.
pub(crate) fn run_collaborative(
    app: &AppHandle,
    goal: &str,
    control: &Receiver<Value>,
    progress: &mut dyn FnMut(Value),
    gate_open: bool,
    tab_id: &str,
    collaboration: Arc<dyn OperatorCollaboration>,
) -> Result<Value, String> {
    let Some(state) = app.try_state::<SessionState>() else {
        return Err("superbot browser: native session state is unavailable".to_string());
    };
    let session: &SessionState = &state;
    let spec = preflight_native_browser(session, gate_open, goal)?;
    let runtime = AppRuntime {
        app,
        session,
        data_dir: session.data_dir(),
        ledger: Mutex::new(ApprovalLedger::default()),
    };
    run_collaborative_flow_with(
        &runtime,
        control,
        progress,
        &NativeBrowserConfig::production(),
        &spec,
        tab_id,
        collaboration,
    )
}

/// Production native browser entry. `gate_open` is the explicit seam standing
/// in for `native_execution_enabled()`; platform, native switch, policy,
/// bundle, catalog and model validation are always revalidated.
#[allow(dead_code)]
pub(super) fn run_native(
    app: &AppHandle,
    goal: &str,
    control: &Receiver<Value>,
    progress: &mut dyn FnMut(Value),
    gate_open: bool,
) -> Result<Value, String> {
    run_native_with_previous(app, goal, control, progress, gate_open, None)
}

/// Production native browser entry with an optional last Super Bot-owned
/// isolated tab id. The host validates and reuses that exact tab when usable
/// and otherwise opens a fresh dedicated tab; it never falls back to the
/// active or a shared tab.
pub(super) fn run_native_with_previous(
    app: &AppHandle,
    goal: &str,
    control: &Receiver<Value>,
    progress: &mut dyn FnMut(Value),
    gate_open: bool,
    previous_tab: Option<&str>,
) -> Result<Value, String> {
    let Some(state) = app.try_state::<SessionState>() else {
        return Err("superbot browser: native session state is unavailable".to_string());
    };
    let session: &SessionState = &state;
    let spec = preflight_native_browser(session, gate_open, goal)?;
    let runtime = AppRuntime {
        app,
        session,
        data_dir: session.data_dir(),
        ledger: Mutex::new(ApprovalLedger::default()),
    };
    run_native_flow_with_previous(
        &runtime,
        control,
        progress,
        &NativeBrowserConfig::production(),
        &spec,
        previous_tab,
    )
}
