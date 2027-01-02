//! Host adapters for the SUPERBOT-CORE coordinator.
//!
//! Production binds the coordinator's [`Backend`] to the real existing
//! services (actions catalogue/prepare/execute, the fail-closed browser agent,
//! session status reads and host logging) and its [`Reasoner`] to one isolated
//! bundled-Pi print-mode turn. The Tauri commands below are the only new IPC
//! entry points; the event is only an invalidation signal.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anvil_catalog::runtime::bundled::BundledPi;
use anvil_session::SessionQuery;
use anvil_session::model::SessionStatus;
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager};

use crate::session::SessionState;
use crate::state::HostState;

use super::{
    Backend, BusyOperation, ReasonRequest, Reasoner, SubagentTick, Superbot, actions, browser,
    host_bridge::HostBridgeHandle, inline_credentials, pi, pi_transport, subagent,
};

/// Invalidation event only: the UI must read a fresh snapshot, never treat the
/// payload as a business result.
pub const CHANGED_EVENT: &str = "anvil://superbot-changed";

/// Transient main-agent stream event: one local Tauri event carrying safe
/// user-visible reply deltas plus lifecycle clears. Never stored, logged or
/// treated as a business result.
pub const SUPERBOT_STREAM_EVENT: &str = "anvil://superbot-stream";

/// Transient busy-operation event: one local Tauri event carrying only the
/// current fixed operation name (`{"operation": "browser"}`) or `null` when
/// idle. Never stored, logged or treated as a business result.
pub const SUPERBOT_BUSY_EVENT: &str = "anvil://superbot-busy";

/// Background Anvi subagent observer cadence (ANVI-AGENT-WAKE-01). Each poll is
/// a cheap lock check when no active run exists; while a run is active it ticks
/// the native binding and invalidates the Anvi snapshot.
const AGENT_OBSERVER_INTERVAL: Duration = Duration::from_millis(750);

/// Value-only payload for the transient busy event. Unknown names (which the
/// typed coordinator never produces) degrade to `null` instead of being
/// forwarded, so the event can only ever carry the fixed operation family.
fn busy_event_payload(operation: Option<&str>) -> Value {
    let operation = operation
        .and_then(BusyOperation::from_name)
        .map(BusyOperation::as_str);
    json!({ "operation": operation })
}

/// Per-supervisor runtime memory of the last Super Bot-owned isolated browser
/// tab id. It is deliberately not persisted: an app restart or a closed tab
/// starts empty, and every reuse revalidates the exact tab/profile/view in the
/// browser runtime. A completed or handed-off task records its result `tabId`;
/// a failed task clears it.
#[derive(Default)]
struct LastBrowserTab {
    tab_id: Mutex<Option<String>>,
}

impl LastBrowserTab {
    fn previous(&self) -> Option<String> {
        self.tab_id.lock().ok().and_then(|slot| slot.clone())
    }

    fn record(&self, result: &Result<Value, String>) {
        let next = match result {
            Ok(value) => value
                .get("tabId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_string),
            Err(_) => None,
        };
        if let Ok(mut slot) = self.tab_id.lock() {
            *slot = next;
        }
    }
}

struct HostBackend {
    app: AppHandle,
    last_browser_tab: LastBrowserTab,
}

impl HostBackend {
    fn notify_output(&self, message_id: &str, text: &str, followup: bool) {
        let Some(host) = self.app.try_state::<HostState>() else {
            return;
        };
        let preferences = host.config.preferences.snapshot();
        if followup {
            crate::notifications::notify_followup_message(
                &self.app,
                message_id,
                text,
                &preferences.language,
                preferences.notify_on_completion,
                &host.config.log,
            );
        } else {
            crate::notifications::notify_assistant_message(
                &self.app,
                message_id,
                text,
                &preferences.language,
                preferences.notify_on_completion,
                &host.config.log,
            );
        }
    }
}

impl Backend for HostBackend {
    fn catalog(&self) -> Value {
        actions::catalog()
    }

    fn context(&self, query: &str) -> Value {
        actions::context(&self.app, query)
    }

    fn prepare(&self, name: &str, args: &Value) -> Result<Value, String> {
        actions::prepare(&self.app, name, args)
    }

    fn execute(&self, prepared: &Value, approved: bool) -> Result<Value, String> {
        actions::execute(&self.app, prepared, approved)
    }

    fn app_action(
        &self,
        action: &str,
        params: &Value,
        write: bool,
    ) -> Result<Value, String> {
        let mode = if write {
            crate::app_actions::AppActionMode::Write
        } else {
            crate::app_actions::AppActionMode::Read
        };
        Ok(crate::app_actions::dispatch(&self.app, action, params, mode))
    }

    fn app_action_risk(&self, action: &str, params: &Value) -> Option<anvil_agent::policy::RiskClass> {
        let catalog = self.app.try_state::<crate::catalog::CatalogState>();
        crate::app_actions::resolve_risk_for(catalog.as_deref(), action, params)
    }

    fn perform(&self, task_id: &str, prepared: &Value, approved: bool) -> Result<Value, String> {
        actions::execute_task(&self.app, Some(task_id), prepared, approved)
    }

    fn perform_with_progress(
        &self,
        task_id: &str,
        prepared: &Value,
        approved: bool,
        progress: &mut dyn FnMut(Value),
    ) -> Result<Value, String> {
        actions::execute_task_with_progress(&self.app, Some(task_id), prepared, approved, progress)
    }

    fn steer_session(&self, session_id: &str, text: &str) -> Result<bool, String> {
        let Some(state) = self.app.try_state::<SessionState>() else {
            return Err("superbot: session service is not ready".to_string());
        };
        state.steer(session_id, text, &[])
    }

    fn abort_session(&self, session_id: &str) -> Result<bool, String> {
        let Some(state) = self.app.try_state::<SessionState>() else {
            return Err("superbot: session service is not ready".to_string());
        };
        state.abort(session_id)
    }

    fn notify_assistant(&self, message_id: &str, text: &str) {
        self.notify_output(message_id, text, false);
    }

    fn notify_followup(&self, message_id: &str, text: &str) {
        self.notify_output(message_id, text, true);
    }

    fn record_conclusion(&self, text: &str) {
        let Some(state) = self.app.try_state::<SessionState>() else {
            return;
        };
        let body = actions::redact_text(text, 600);
        if body.trim().is_empty() {
            return;
        }
        let at = anvil_session::clock::now_rfc3339();
        let outcome = state.with_writer(|service| {
            service
                .store_mut()
                .record_session_conclusion("superbot", "superbot", &body, &at)
                .map(|_| ())
                .map_err(|error| error.to_wire().to_string())
        });
        if let Err(error) = outcome {
            // Failure only reaches the host log; never the reply or a timeline
            // message, and the log carries the error code, not the answer text.
            self.log(&format!("superbot: record session conclusion failed: {error}"));
        }
    }

    fn tick_subagent(&self, _task_id: &str, run_id: &str) -> Result<SubagentTick, String> {
        let Some(state) = self.app.try_state::<SessionState>() else {
            return Err("superbot: session service is not ready".to_string());
        };
        let outcome = subagent::tick(&state, run_id)?;
        Ok(SubagentTick {
            terminal: outcome.terminal,
            delivered: outcome.delivered,
            ok: outcome.ok,
            detail: outcome.detail,
        })
    }

    fn cancel_subagent(&self, task_id: &str, run_id: Option<&str>) -> Result<(), String> {
        let Some(state) = self.app.try_state::<SessionState>() else {
            return Ok(());
        };
        subagent::cancel(&state, Some(task_id), run_id)
    }

    fn browser_run(
        &self,
        goal: &str,
        control: &std::sync::mpsc::Receiver<Value>,
        progress: &mut dyn FnMut(Value),
    ) -> Result<Value, String> {
        let previous = self.last_browser_tab.previous();
        let result = browser::run_with_previous(
            &self.app,
            goal,
            control,
            progress,
            previous.as_deref(),
        );
        self.last_browser_tab.record(&result);
        result
    }

    fn emit_changed(&self) {
        let _ = self.app.emit(CHANGED_EVENT, json!({ "changed": true }));
    }

    fn emit_anvi_changed(&self) {
        let _ = self.app.emit(
            crate::anvi::ANVI_CHANGED_EVENT,
            json!({ "sessionId": "default", "kind": "agents" }),
        );
    }

    fn emit_stream(&self, payload: Value) {
        let _ = self.app.emit(SUPERBOT_STREAM_EVENT, payload);
    }

    fn emit_busy(&self, operation: Option<&str>) {
        let _ = self
            .app
            .emit(SUPERBOT_BUSY_EVENT, busy_event_payload(operation));
    }

    fn bundled_pi(&self) -> Result<Arc<BundledPi>, String> {
        let Some(state) = self.app.try_state::<SessionState>() else {
            return Err("superbot: session service is not ready".to_string());
        };
        if let Some(bundle) = state.bundled_pi() {
            return Ok(bundle);
        }
        if let Some(reason) = state.pi_failure() {
            return Err(format!("superbot: bundled Pi is unavailable: {reason}"));
        }
        Err("superbot: bundled Pi is not ready".to_string())
    }

    fn any_chat_running(&self) -> bool {
        let Some(state) = self.app.try_state::<SessionState>() else {
            return false;
        };
        state
            .with_reader(|store| {
                let page = store
                    .sessions(&SessionQuery {
                        limit: Some(200),
                        ..Default::default()
                    })
                    .map_err(|error| error.to_wire().to_string())?;
                Ok(page
                    .sessions
                    .iter()
                    .any(|session| session.status == SessionStatus::Running))
            })
            .unwrap_or(false)
    }

    fn log(&self, line: &str) {
        if let Some(host) = self.app.try_state::<HostState>() {
            host.config.log.info(line);
        }
    }

    fn context_window_tokens(&self) -> Option<u32> {
        let state = self.app.try_state::<SessionState>()?;
        catalog_context_window(state.catalog_database())
    }

    fn store_inline_credential(
        &self,
        site: &str,
        account: &str,
        password: &str,
        now_ms: i64,
    ) -> Result<(), String> {
        let Some(state) = self.app.try_state::<SessionState>() else {
            return Err("superbot: session service is not ready".to_string());
        };
        let catalog_database = state.catalog_database().to_path_buf();
        store_inline_credential_payload(&catalog_database, site, account, password, now_ms)
    }
}

/// Context window of the catalog's default enabled model, if one is recorded.
/// A missing or unreadable database yields `None` and this probe never creates
/// or mutates a catalog file.
pub(super) fn catalog_context_window(catalog_database: &Path) -> Option<u32> {
    if catalog_database.as_os_str().is_empty() || !catalog_database.exists() {
        return None;
    }
    let store = anvil_catalog::Store::open(catalog_database).ok()?;
    default_model_context_window(&store)
}

fn default_model_context_window(store: &anvil_catalog::Store) -> Option<u32> {
    let models = store.models().ok()?;
    let model = models
        .into_iter()
        .find(|model| model.is_default && model.enabled)?;
    let window = model.context_window?;
    u32::try_from(window).ok().filter(|window| *window > 0)
}

struct BundledPiReasoner {
    backend: Arc<dyn Backend>,
    cancel: Arc<AtomicBool>,
}

impl Reasoner for BundledPiReasoner {
    fn reason(&self, request: &ReasonRequest) -> Result<String, String> {
        let bundle = self.backend.bundled_pi()?;
        let stream = pi::run_with_attachments_with_cancel(
            &bundle,
            &request.system,
            &request.prompt,
            &request.attachments,
            Duration::from_millis(pi::PI_TIMEOUT_MS),
            &self.cancel,
        )?;
        let text = pi::extract_final_text(&stream);
        if text.trim().is_empty() {
            return Err("superbot: bundled Pi returned no structured output".to_string());
        }
        Ok(text)
    }

    fn reason_stream(
        &self,
        request: &ReasonRequest,
        on_reply_delta: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        let bundle = self.backend.bundled_pi()?;
        let mut extractor = pi::ReplyStreamExtractor::new();
        let mut forward = |raw: &str| {
            let delta = extractor.push(raw);
            if !delta.is_empty() {
                on_reply_delta(&delta);
            }
        };
        let stream = pi::run_streaming_with_attachments_with_cancel(
            &bundle,
            &request.system,
            &request.prompt,
            &request.attachments,
            Duration::from_millis(pi::PI_TIMEOUT_MS),
            &self.cancel,
            &mut forward,
        )?;
        let text = pi::extract_final_text(&stream);
        if text.trim().is_empty() {
            return Err("superbot: bundled Pi returned no structured output".to_string());
        }
        Ok(text)
    }
}

/// Tauri-managed coordinator plus the dormant proactive tick scheduler.
pub struct SuperbotState {
    superbot: Arc<Superbot>,
    cancel_reasoning: Arc<AtomicBool>,
    scheduler_stop: Arc<(Mutex<bool>, Condvar)>,
    scheduler: Mutex<Option<JoinHandle<()>>>,
    agent_observer_stop: Arc<(Mutex<bool>, Condvar)>,
    agent_observer: Mutex<Option<JoinHandle<()>>>,
    host_bridge: Mutex<Option<HostBridgeHandle>>,
}

impl SuperbotState {
    /// The coordinator handle used by the IPC commands.
    pub fn coordinator(&self) -> Arc<Superbot> {
        Arc::clone(&self.superbot)
    }

    /// Stop the scheduler and every coordinator thread. Safe to call twice.
    pub fn shutdown(&self) {
        self.cancel_reasoning.store(true, Ordering::SeqCst);
        {
            let (lock, wake) = &*self.scheduler_stop;
            if let Ok(mut stop) = lock.lock() {
                *stop = true;
                wake.notify_all();
            }
        }
        let scheduler = self
            .scheduler
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(scheduler) = scheduler
            && !crate::main_thread::join_bounded(scheduler, Duration::from_millis(2_000))
        {
            eprintln!("anvil: superbot shutdown: scheduler thread did not stop within the bound");
        }
        {
            let (lock, wake) = &*self.agent_observer_stop;
            if let Ok(mut stop) = lock.lock() {
                *stop = true;
                wake.notify_all();
            }
        }
        let agent_observer = self
            .agent_observer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(agent_observer) = agent_observer
            && !crate::main_thread::join_bounded(agent_observer, Duration::from_millis(2_000))
        {
            eprintln!(
                "anvil: superbot shutdown: agent observer thread did not stop within the bound"
            );
        }
        let host_bridge = self
            .host_bridge
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(host_bridge) = host_bridge {
            host_bridge.shutdown();
        }
        self.superbot.shutdown();
    }
}

/// Start the loopback host bridge and install the native Pi launch config.
/// Readiness/errors are logged without the bridge token; on failure the
/// launch config stays unset so sends fail with an honest system error.
pub(super) fn start_native_host_bridge(
    superbot: &Arc<Superbot>,
    backend: &Arc<dyn Backend>,
    data_dir: &Path,
) -> Option<HostBridgeHandle> {
    match HostBridgeHandle::start(Arc::downgrade(superbot)) {
        Ok(bridge) => {
            match backend.bundled_pi() {
                Ok(bundle) => {
                    superbot.set_pi_launch_config(pi_transport::PiLaunchConfig {
                        bundle,
                        data_dir: data_dir.to_path_buf(),
                        bridge_url: bridge.url.clone(),
                        bridge_token: bridge.token.clone(),
                    });
                    backend.log("superbot: pi-native host bridge ready");
                }
                Err(error) => {
                    let limited = actions::redact_text(&error, 200)
                        .replace(&bridge.token, "[redacted]");
                    backend.log(&format!(
                        "superbot: pi-native host bridge bundle unavailable: {limited}"
                    ));
                }
            }
            Some(bridge)
        }
        Err(error) => {
            let limited = actions::redact_text(&error, 200);
            backend.log(&format!("superbot: pi-native host bridge failed: {limited}"));
            None
        }
    }
}

/// Minutes east of UTC. `ANVIL_UTC_OFFSET` mirrors the existing connector
/// helper; the fallback (UTC+8) matches that helper's documented default.
fn local_offset_minutes() -> i32 {
    if let Ok(raw) = std::env::var("ANVIL_UTC_OFFSET") {
        if let Ok(value) = raw.parse::<i32>() {
            return value.clamp(-840, 840);
        }
    }
    480
}

/// Build the coordinator and its scheduler thread. The scheduler stays dormant
/// (no tick, no session-ledger read, no Pi) until `enabled && proactive`.
pub fn start(app: AppHandle) -> SuperbotState {
    let backend: Arc<dyn Backend> = Arc::new(HostBackend {
        app: app.clone(),
        last_browser_tab: LastBrowserTab::default(),
    });
    let cancel_reasoning = Arc::new(AtomicBool::new(false));
    let reasoner: Arc<dyn Reasoner> = Arc::new(BundledPiReasoner {
        backend: Arc::clone(&backend),
        cancel: Arc::clone(&cancel_reasoning),
    });
    let data_dir = app
        .try_state::<HostState>()
        .map(|state| state.config.data_dir.clone())
        .unwrap_or_default();
    let now = anvil_session::clock::unix_millis();
    let superbot = Superbot::new_native(data_dir.clone(), Arc::clone(&backend), reasoner, now);

    // Wire the persistent collaborative Anvi browser runtime (ARCH-03) as the
    // main agent's browser tool backend before any turn can run. Managed
    // runtime availability is authoritative; its absence keeps the fail-closed
    // `UnavailableBrowserToolBackend` default.
    if let Some(anvi) = app.try_state::<crate::anvi::AnviRuntimeHandle>() {
        let anvi_data_dir = app
            .try_state::<HostState>()
            .map(|state| state.config.data_dir.clone())
            .unwrap_or_else(|| data_dir.clone());
        let anvi_catalog = app
            .try_state::<SessionState>()
            .map(|state| state.catalog_database().to_path_buf());
        let launcher = crate::anvi::tool_backend::NativeCollaborativeLauncher::new(
            app.clone(),
            anvi_data_dir,
            anvi_catalog,
        );
        let backend = Arc::new(
            crate::anvi::tool_backend::AnviRuntimeBrowserToolBackend::new(
                anvi.runtime().clone(),
                Arc::new(launcher),
            ),
        );
        superbot.set_browser_tool_backend(backend.clone());
        // ARCH-07B: a saved collaborative credential card resumes the waiting
        // operator on the same owned session/page, and missing-credential
        // supervisor actions surface as real trusted credential cards (the
        // sink holds a weak coordinator handle to avoid a reference cycle).
        superbot.set_collaborative_credential_continuation(backend);
        anvi.runtime()
            .set_collaborative_credential_card_sink(Arc::new(
                crate::superbot::SuperbotCredentialCardSink::new(Arc::downgrade(&superbot)),
            ));
    }

    // ANVI-ARCH-05: inject the host-native multi-agent service, the schedule
    // service over the existing session ledger, and the local catalog path
    // used only for installed-skill hints. Nothing here changes browser
    // backend wiring or legacy operations.
    superbot.set_agent_service(Arc::new(
        super::agent_service::NativeAgentService::new(app.clone()),
    ));
    superbot.set_schedule_service(Arc::new(
        super::schedule_service::SessionScheduleService::new(app.clone()),
    ));
    if let Some(state) = app.try_state::<SessionState>() {
        superbot.set_installed_skill_catalog(Some(state.catalog_database().to_path_buf()));
    }

    let host_bridge = start_native_host_bridge(&superbot, &backend, &data_dir);

    let stop = Arc::new((Mutex::new(false), Condvar::new()));
    let scheduler = {
        let superbot = Arc::clone(&superbot);
        let stop = Arc::clone(&stop);
        thread::Builder::new()
            .name("anvil-superbot-scheduler".to_string())
            .spawn(move || loop {
                let (lock, wake) = &*stop;
                let guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if *guard {
                    break;
                }
                let (guard, _) = wake
                    .wait_timeout(guard, Duration::from_secs(30))
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if *guard {
                    break;
                }
                drop(guard);
                if superbot.enabled_and_proactive() {
                    let now = anvil_session::clock::unix_millis();
                    if let Err(error) = superbot.tick(now, local_offset_minutes()) {
                        eprintln!("anvil: superbot tick: {error}");
                    }
                }
            })
            .ok()
    };
    // ANVI-AGENT-WAKE-01: background observer ticks active Anvi workspace
    // subagents so a finished/failed run updates agents.json + events and wakes
    // the main model with one bounded host event. It never creates the
    // workspace and stops cleanly through its own stop flag.
    let agent_observer_stop = Arc::new((Mutex::new(false), Condvar::new()));
    let agent_observer = {
        let superbot = Arc::clone(&superbot);
        let stop = Arc::clone(&agent_observer_stop);
        thread::Builder::new()
            .name("anvil-superbot-agent-observer".to_string())
            .spawn(move || loop {
                let (lock, wake) = &*stop;
                let guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if *guard {
                    break;
                }
                let (guard, _) = wake
                    .wait_timeout(guard, AGENT_OBSERVER_INTERVAL)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if *guard {
                    break;
                }
                drop(guard);
                let now = anvil_session::clock::unix_millis();
                let _ = superbot.tick_agents(now);
            })
            .ok()
    };
    SuperbotState {
        superbot,
        cancel_reasoning,
        scheduler_stop: stop,
        scheduler: Mutex::new(scheduler),
        agent_observer_stop,
        agent_observer: Mutex::new(agent_observer),
        host_bridge: Mutex::new(host_bridge),
    }
}

/// Read the snapshot. An ordinary command, no side effects.
#[tauri::command]
pub async fn superbot_snapshot(app: AppHandle) -> Result<Value, String> {
    let state = app
        .try_state::<SuperbotState>()
        .ok_or_else(|| "superbot: coordinator is not available".to_string())?;
    let superbot = state.coordinator();
    superbot.snapshot(anvil_session::clock::unix_millis())
}

/// A UI `{type:"visible",visible:false}` command is real only when the main
/// window actually left the foreground. Moving focus into the embedded browser
/// pane inside the same window fires the page's `blur` while the OS window stays
/// focused and visible; treating that as leaving cancelled every live browser
/// task (the native flow closed its own tab right after the first page load).
fn visibility_false_is_spurious(
    request: &Value,
    window_focused: bool,
    window_visible: bool,
    window_minimized: bool,
) -> bool {
    request.get("type").and_then(Value::as_str) == Some("visible")
        && request.get("visible").and_then(Value::as_bool) == Some(false)
        && window_focused
        && window_visible
        && !window_minimized
}

/// Send one UI command. Only this trusted window can call it; approval
/// execution still uses the host-held prepared token from `prepare`.
#[tauri::command]
pub async fn superbot_command(app: AppHandle, request: Value) -> Result<Value, String> {
    let state = app
        .try_state::<SuperbotState>()
        .ok_or_else(|| "superbot: coordinator is not available".to_string())?;
    let superbot = state.coordinator();
    let now = anvil_session::clock::unix_millis();
    if request.get("type").and_then(Value::as_str) == Some("visible")
        && request.get("visible").and_then(Value::as_bool) == Some(false)
    {
        // The command runs on a runtime worker; the window state getters block
        // on the main thread, so bound the hop and treat a busy/exiting main
        // loop as "still visible" (do not cancel live browser work because the
        // main thread happened not to answer).
        let measured = app.get_window("main").and_then(|window| {
            crate::main_thread::run_on_main(
                &app,
                std::time::Duration::from_millis(500),
                move || {
                    (
                        window.is_focused().unwrap_or(false),
                        window.is_visible().unwrap_or(false),
                        window.is_minimized().unwrap_or(false),
                    )
                },
            )
        });
        let (focused, visible, minimized) = measured.unwrap_or((true, true, false));
        if visibility_false_is_spurious(&request, focused, visible, minimized) {
            return superbot.snapshot(now);
        }
    }
    superbot.command(request, now)
}

/// Encrypt one credential payload with the catalog's existing secret store
/// (`secrets::protect` + `Store::store_credential`). Errors only carry the
/// catalog error code: the plaintext and ciphertext never reach a message.
pub(super) fn store_credential_payload(
    catalog_database: &Path,
    name: &str,
    payload: &str,
    at: &str,
) -> Result<(), String> {
    let mut store = anvil_catalog::Store::open(catalog_database)
        .map_err(|error| format!("superbot: 打开凭证存储失败（{}）", error.code()))?;
    let dir = store.dir().to_path_buf();
    let ciphertext = anvil_catalog::secrets::protect(&dir, payload)
        .map_err(|error| format!("superbot: 加密凭证失败（{}）", error.code()))?;
    store
        .store_credential(name, &ciphertext, at)
        .map_err(|error| format!("superbot: 写入凭证失败（{}）", error.code()))?;
    Ok(())
}

/// Encrypt and store one inline login credential from the initial message.
/// Payload shape and row name match the credential card store so the browser
/// operator reuses it unchanged; the plaintext never reaches a log or error.
pub(crate) fn store_inline_credential_payload(
    catalog_database: &Path,
    site: &str,
    account: &str,
    password: &str,
    now_ms: i64,
) -> Result<(), String> {
    let payload = inline_credentials::inline_credential_payload(site, account, password, now_ms)?;
    let name = format!("superbot-login:{site}");
    let at = anvil_catalog::clock::rfc3339(now_ms / 1000);
    store_credential_payload(catalog_database, &name, &payload, &at)
}

/// Submit one login credential request from the trusted local UI. Values only
/// travel from the modal to this command and into encrypted host storage;
/// nothing is returned or logged in plaintext.
#[tauri::command]
pub async fn superbot_submit_credential(app: AppHandle, request: Value) -> Result<Value, String> {
    let state = app
        .try_state::<SuperbotState>()
        .ok_or_else(|| "superbot: coordinator is not available".to_string())?;
    let session = app
        .try_state::<SessionState>()
        .ok_or_else(|| "superbot: session service is not ready".to_string())?;
    let catalog_database = session.catalog_database().to_path_buf();
    let superbot = state.coordinator();
    let now = anvil_session::clock::unix_millis();
    let at = anvil_catalog::clock::rfc3339(now / 1000);
    superbot.submit_credential(&request, now, |name, payload| {
        store_credential_payload(&catalog_database, name, payload, &at)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_owned_browser_tab_tracks_done_and_handoff_and_clears_on_error() {
        let memory = LastBrowserTab::default();
        assert_eq!(memory.previous(), None);
        memory.record(&Ok(json!({ "summary": "done", "tabId": "t2" })));
        assert_eq!(memory.previous().as_deref(), Some("t2"));
        memory.record(&Ok(json!({
            "handoff": true,
            "summary": "login",
            "tabId": "t3",
        })));
        assert_eq!(memory.previous().as_deref(), Some("t3"));
        // A failed task closed its owned tab (or could not confirm one).
        memory.record(&Err("browser task failed".to_string()));
        assert_eq!(memory.previous(), None);
        // Results without a usable tab id never become a reuse target.
        memory.record(&Ok(json!({ "summary": "no tab id" })));
        assert_eq!(memory.previous(), None);
        memory.record(&Ok(json!({ "tabId": "  " })));
        assert_eq!(memory.previous(), None);
        // The memory is per supervisor instance, never shared across hosts.
        memory.record(&Ok(json!({ "tabId": "t4" })));
        let other = LastBrowserTab::default();
        assert_eq!(memory.previous().as_deref(), Some("t4"));
        assert_eq!(other.previous(), None);
    }

    #[test]
    fn event_and_offset_helpers_are_stable() {
        assert_eq!(CHANGED_EVENT, "anvil://superbot-changed");
        assert_eq!(SUPERBOT_STREAM_EVENT, "anvil://superbot-stream");
        assert_eq!(SUPERBOT_BUSY_EVENT, "anvil://superbot-busy");
        let offset = local_offset_minutes();
        assert!((-840..=840).contains(&offset));
    }

    #[test]
    fn busy_event_payload_is_value_only_and_rejects_unknown_names() {
        assert_eq!(busy_event_payload(None), json!({ "operation": null }));
        assert_eq!(
            busy_event_payload(Some("browser")),
            json!({ "operation": "browser" })
        );
        assert_eq!(
            busy_event_payload(Some("replying")),
            json!({ "operation": "replying" })
        );
        // Every fixed name round-trips through the typed parser unchanged.
        for operation in [
            BusyOperation::Thinking,
            BusyOperation::Search,
            BusyOperation::Browser,
            BusyOperation::Subagent,
            BusyOperation::Read,
            BusyOperation::Write,
            BusyOperation::Tool,
            BusyOperation::Schedule,
            BusyOperation::Memory,
            BusyOperation::Channel,
            BusyOperation::Approval,
            BusyOperation::Meeting,
            BusyOperation::Replying,
        ] {
            let name = operation.as_str();
            assert_eq!(BusyOperation::from_name(name), Some(operation));
            assert_eq!(
                busy_event_payload(Some(name)),
                json!({ "operation": name })
            );
        }
        // A name outside the fixed family never travels; it degrades to null.
        assert_eq!(
            busy_event_payload(Some("browser.open:https://secret.test")),
            json!({ "operation": null })
        );
        for payload in [
            busy_event_payload(None),
            busy_event_payload(Some("browser")),
            busy_event_payload(Some("nope")),
        ] {
            let object = payload.as_object().expect("object payload");
            assert_eq!(object.len(), 1, "value-only payload: {payload}");
            assert!(object.contains_key("operation"), "{payload}");
        }
    }

    #[test]
    fn catalog_context_window_reads_default_enabled_model_without_side_effects() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "anvil-superbot-host-context-{}-{stamp}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("catalog.sqlite");
        // Missing catalog: unknown window and no file created by the probe.
        assert_eq!(catalog_context_window(&path), None);
        assert!(!path.exists(), "probing a missing catalog must not create it");
        let at = "2026-01-01T00:00:00Z";
        let row = |model_id: &str, window: Option<i64>| anvil_catalog::model::ModelRecord {
            runtime_id: "pi".into(),
            model_id: model_id.into(),
            display_name: model_id.into(),
            origin: "discovered".into(),
            protocol: Some("openai".into()),
            endpoint: None,
            verified: false,
            verified_at: None,
            is_default: false,
            enabled: true,
            updated_at: at.into(),
            has_credential: false,
            context_window: window,
            max_tokens: None,
            thinking_levels: Vec::new(),
        };
        {
            let mut store = anvil_catalog::Store::open(&path).expect("open catalog");
            store
                .replace_models(
                    "pi",
                    &[row("auto/default", Some(200_000)), row("auto/other", Some(500_000))],
                    at,
                )
                .expect("replace models");
            store
                .set_default_model("pi", "auto/default")
                .expect("set default model");
            store
                .set_model_enabled("pi", "auto/default", true)
                .expect("enable model");
        }
        assert_eq!(catalog_context_window(&path), Some(200_000));
        {
            let store = anvil_catalog::Store::open(&path).expect("reopen catalog");
            store
                .set_model_enabled("pi", "auto/default", false)
                .expect("disable default model");
            assert_eq!(
                default_model_context_window(&store),
                None,
                "a disabled default model must not report a window"
            );
        }
        {
            let mut store = anvil_catalog::Store::open(&path).expect("reopen catalog");
            store
                .set_model_enabled("pi", "auto/default", true)
                .expect("enable default model");
            store
                .replace_models("pi", &[row("auto/default", None)], at)
                .expect("clear context window");
        }
        assert_eq!(
            catalog_context_window(&path),
            None,
            "a model with no declared window must stay unknown"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn in_app_blur_is_ignored_while_main_window_stays_active() {
        let hide = json!({ "type": "visible", "visible": false });
        // Focus moved into the embedded browser pane: OS window still active.
        assert!(visibility_false_is_spurious(&hide, true, true, false));
        // Real app switch / minimize / hide must still reach the coordinator.
        assert!(!visibility_false_is_spurious(&hide, false, true, false));
        assert!(!visibility_false_is_spurious(&hide, true, false, false));
        assert!(!visibility_false_is_spurious(&hide, true, true, true));
        // Only visible=false is filtered; everything else passes through.
        assert!(!visibility_false_is_spurious(
            &json!({ "type": "visible", "visible": true }),
            true,
            true,
            false
        ));
        assert!(!visibility_false_is_spurious(
            &json!({ "type": "stop" }),
            true,
            true,
            false
        ));
    }
}
