//! SUPERBOT-BROWSER-03 tests for the native browser-operator path: gate
//! decision/fallback, exact host dispatch binding, PI-04 owner isolation and
//! lifecycle, structured outcome mapping, forced-handoff promptness, control
//! placeholder handling, cleanup exactly once and restart/app-exit safety.
//!
//! All tests use injected fakes/fixtures and isolated temporary roots; no
//! Tauri window, real Pi, real browser, network or user data is touched.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anvil_catalog::Store as CatalogStore;
use anvil_catalog::model::ModelRecord;
use anvil_catalog::runtime::bundled::BundledPi;
use anvil_session::native_lifecycle::{
    DEFAULT_TERMINATION_GRACE_MS, HOST_DEADLINE_MAX_MS, NativeControlReceipt, NativeResultData,
    NativeRunMode, NativeRunOperation, NativeRunState, NativeSteerReceiptView,
    NativeStructuredOutput, ProcessRow, StructuredOutcome, TerminationOutcome, bind_runner_identity,
    create_binding, list_bindings, load_binding, now_unix_ms, reconcile_after_restart,
    runner_command_token, save_binding, shutdown_owned_runs_for,
};
use anvil_session::native_subagents::{SubagentRuntimeMode, prepare_native_state, roots, write_mode};
use anvil_session::subagents::ModelCatalogEntry;
use serde_json::{Value, json};

use crate::session::SessionState;
use crate::superbot::browser::operator::{
    BROWSER_OPERATOR_AGENT, BROWSER_OPERATOR_TIMEOUT_MS, OperatorHandoff, OperatorProgress,
};
use crate::superbot::subagent::{
    self, ALLOWED_DISPATCH_AGENTS, BROWSER_OWNER_SESSION, DispatchMode, DispatchRequest,
    DispatchScope, OWNER_SESSION,
};

use super::native::{
    BROWSER_LAUNCH_KEY, BROWSER_TASK_LABEL, BrowserDispatchSpec, BrowserObserverTick,
    BrowserRuntimeAction, BrowserRuntimeControl, BrowserTaskOutcome, HandoffSnapshot,
    NATIVE_BROWSER_LAUNCH_POLL_MS, NATIVE_BROWSER_MAX_TICK_ERRORS, NATIVE_BROWSER_POLL_MS,
    NativeBrowserConfig, NativeBrowserRuntime, OperatorSessionHandle, TerminalObservation,
    cleanup_stale_data, keep_owned_tab_open, map_terminal_outcome, parse_pi_default_settings,
    parse_pi_models_config, resolve_host_model_thinking, run_native_flow,
    run_native_flow_with_previous, PiModelsConfig,
};
use super::{BrowserBackend, BrowserTaskGuard, browser_backend};

fn scratch(label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(".tmp")
        .join("test")
        .join(format!(
            "superbot-browser-b3a-{label}-{}-{stamp}",
            std::process::id()
        ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch");
    dir
}

const DEFAULT_MODELS: &[(&str, &[&str])] = &[
    ("fixture/family/model-a", &["off", "low", "high"]),
    ("fixture/family/model-b", &["off", "low", "high"]),
    ("fixture/shared/model", &["low"]),
    ("beta/shared/model", &["low"]),
    ("fixture/no-off", &["low"]),
];

fn seed_catalog(catalog: &Path, models: &[(&str, &[&str])]) {
    let mut store = CatalogStore::open(catalog).expect("open catalog");
    let stamp = "2026-01-01T00:00:00Z";
    let rows: Vec<ModelRecord> = models
        .iter()
        .map(|(model_id, levels)| ModelRecord {
            runtime_id: "pi".to_string(),
            model_id: (*model_id).to_string(),
            display_name: format!("Model {model_id}"),
            origin: "discovered".to_string(),
            protocol: Some("openai".to_string()),
            endpoint: Some("http://127.0.0.1:1/v1".to_string()),
            verified: true,
            verified_at: Some(stamp.to_string()),
            is_default: false,
            enabled: true,
            updated_at: stamp.to_string(),
            has_credential: false,
            context_window: Some(128_000),
            max_tokens: Some(4096),
            thinking_levels: levels.iter().map(|level| (*level).to_string()).collect(),
        })
        .collect();
    store.replace_models("pi", &rows, stamp).expect("replace models");
}

fn fake_bundle(dir: &Path) -> Arc<BundledPi> {
    let root = dir.join("bundle");
    let package = root.join("pi/node_modules/@earendil-works/pi-coding-agent");
    let subagents = root.join("pi/node_modules/pi-subagents");
    std::fs::create_dir_all(subagents.join("bundle")).expect("subagents bundle dir");
    std::fs::create_dir_all(&package).expect("package dir");
    let node = root.join("node");
    let cli = root.join("cli.js");
    let entry = subagents.join("bundle/index.js");
    let ceiling = subagents.join("bundle/capability-ceiling.js");
    let license = subagents.join("LICENSE");
    for file in [&node, &cli, &entry, &ceiling, &license] {
        std::fs::write(file, b"// test fixture\n").expect("write fixture file");
    }
    Arc::new(BundledPi {
        root: root.clone(),
        node,
        cli,
        pi_ai: root.join("pi-ai.mjs"),
        subagent_source: root.join("subagent"),
        package_dir: package,
        subagents: subagents.clone(),
        subagents_entry: entry,
        subagents_license_file: license,
        pi_license: "MIT".to_string(),
        subagents_version: "0.91.0".to_string(),
        subagents_license: "MIT".to_string(),
        agent_dir: dir.join("pi-agent"),
        skill_root: dir.join("pi-agent").join("skill"),
        node_version: "24.16.0".to_string(),
        pi_version: "1.11.0".to_string(),
        target: "test".to_string(),
    })
}

fn model_state(dir: &Path) -> SessionState {
    let data = dir.join("data");
    std::fs::create_dir_all(&data).expect("data dir");
    let catalog = dir.join("catalog.sqlite");
    seed_catalog(&catalog, DEFAULT_MODELS);
    SessionState::new(data.join("sessions.sqlite"), data.join("state"), catalog)
}

fn write_settings(dir: &Path, value: Value) {
    let agent = dir.join("pi-agent");
    std::fs::create_dir_all(&agent).expect("pi agent dir");
    std::fs::write(
        agent.join("settings.json"),
        serde_json::to_vec_pretty(&value).expect("settings json"),
    )
    .expect("write settings");
}

fn write_models(dir: &Path, value: Value) {
    let agent = dir.join("pi-agent");
    std::fs::create_dir_all(&agent).expect("pi agent dir");
    std::fs::write(
        agent.join("models.json"),
        serde_json::to_vec_pretty(&value).expect("models json"),
    )
    .expect("write models");
}

fn native_gate_state(dir: &Path) -> (SessionState, PathBuf) {
    let data = dir.join("data");
    let state = model_state(dir);
    state.set_pi(&Ok(fake_bundle(dir)));
    write_mode(&data, SubagentRuntimeMode::Native).expect("native switch");
    (state, data)
}

// ---------------------------------------------------------------------------
// Fakes
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct FakeOperatorState {
    tab_id: String,
    forced: Option<String>,
    /// Sanitized credential metadata exposed as a host handoff card
    /// (`credential_request()`, suppressed by the real operator when saved).
    credential: Option<Value>,
    /// Latest sanitized credential metadata for a model-requested update
    /// handoff (`credential_update_request()`).
    credential_update: Option<Value>,
    /// Whether an exact-origin saved credential already exists.
    saved_credential_present: bool,
    progress: Option<OperatorProgress>,
    cleanup_calls: Vec<bool>,
}

#[derive(Clone)]
struct FakeOperator {
    state: Arc<Mutex<FakeOperatorState>>,
}

impl OperatorSessionHandle for FakeOperator {
    fn tab_id(&self) -> String {
        self.state.lock().unwrap().tab_id.clone()
    }

    fn forced_handoff(&self) -> Option<String> {
        self.state.lock().unwrap().forced.clone()
    }

    fn take_handoff(&self) -> Option<OperatorHandoff> {
        let state = self.state.lock().unwrap();
        state.forced.clone().map(|reason| OperatorHandoff {
            reason,
            credential_request: state.credential.clone(),
        })
    }

    fn credential_request(&self) -> Option<Value> {
        self.state.lock().unwrap().credential.clone()
    }

    fn credential_update_request(&self) -> Option<Value> {
        let state = self.state.lock().unwrap();
        state
            .credential_update
            .clone()
            .or_else(|| state.credential.clone())
    }

    fn saved_credential_present(&self) -> bool {
        self.state.lock().unwrap().saved_credential_present
    }

    fn last_progress(&self) -> Option<OperatorProgress> {
        self.state.lock().unwrap().progress.clone()
    }

    fn cleanup(&self, keep_open: bool) {
        self.state.lock().unwrap().cleanup_calls.push(keep_open);
    }
}

#[derive(Debug)]
enum LaunchScript {
    Immediate(Result<String, String>),
    BlockedUntilCancel,
    DelayedThenStarted { run_id: String, delay_ms: u64 },
}

#[derive(Debug)]
enum TickScript {
    Ok(BrowserObserverTick),
    Err(String),
    RunningAndForceHandoff {
        reason: String,
        credential: Option<Value>,
    },
}

#[derive(Debug)]
struct FakeRuntimeState {
    cleanup_stale_error: Option<String>,
    order: Vec<&'static str>,
    cleanup_stale_calls: usize,
    prepare_error: Option<String>,
    prepare_calls: usize,
    prepare_previous: Vec<Option<String>>,
    launch_scripts: VecDeque<LaunchScript>,
    launch_calls: Vec<BrowserDispatchSpec>,
    cancel_launch_calls: usize,
    tick_scripts: VecDeque<TickScript>,
    tick_calls: usize,
    stop_calls: Vec<String>,
    stop_error: Option<String>,
    control_scripts: VecDeque<Result<NativeControlReceipt, String>>,
    control_calls: Vec<BrowserRuntimeControl>,
    result_data: Option<Result<Option<NativeResultData>, String>>,
    operator: Arc<Mutex<FakeOperatorState>>,
}

struct FakeRuntime {
    state: Mutex<FakeRuntimeState>,
    launch_cancel: AtomicBool,
}

impl FakeRuntime {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(FakeRuntimeState {
                cleanup_stale_error: None,
                order: Vec::new(),
                cleanup_stale_calls: 0,
                prepare_error: None,
                prepare_calls: 0,
                prepare_previous: Vec::new(),
                launch_scripts: VecDeque::new(),
                launch_calls: Vec::new(),
                cancel_launch_calls: 0,
                tick_scripts: VecDeque::new(),
                tick_calls: 0,
                stop_calls: Vec::new(),
                stop_error: None,
                control_scripts: VecDeque::new(),
                control_calls: Vec::new(),
                result_data: None,
                operator: Arc::new(Mutex::new(FakeOperatorState {
                    tab_id: "tab-owned-1".to_string(),
                    ..FakeOperatorState::default()
                })),
            }),
            launch_cancel: AtomicBool::new(false),
        })
    }

    fn with<R>(&self, f: impl FnOnce(&mut FakeRuntimeState) -> R) -> R {
        f(&mut self.state.lock().unwrap())
    }

    fn operator(&self) -> Arc<Mutex<FakeOperatorState>> {
        self.state.lock().unwrap().operator.clone()
    }

    fn push_launch(&self, script: LaunchScript) {
        self.with(|state| state.launch_scripts.push_back(script));
    }

    fn push_tick(&self, script: TickScript) {
        self.with(|state| state.tick_scripts.push_back(script));
    }

    fn set_result_data(&self, result: Result<Option<NativeResultData>, String>) {
        self.with(|state| state.result_data = Some(result));
    }

    fn push_control(&self, result: Result<NativeControlReceipt, String>) {
        self.with(|state| state.control_scripts.push_back(result));
    }

    fn control_calls(&self) -> Vec<BrowserRuntimeControl> {
        self.with(|state| state.control_calls.clone())
    }

    fn cleanup_calls(&self) -> Vec<bool> {
        self.operator().lock().unwrap().cleanup_calls.clone()
    }

    fn stop_calls(&self) -> Vec<String> {
        self.with(|state| state.stop_calls.clone())
    }

    fn launch_calls(&self) -> Vec<BrowserDispatchSpec> {
        self.with(|state| state.launch_calls.clone())
    }

    fn tick_calls(&self) -> usize {
        self.with(|state| state.tick_calls)
    }

    fn cancel_launch_calls(&self) -> usize {
        self.with(|state| state.cancel_launch_calls)
    }

    fn prepare_calls(&self) -> usize {
        self.with(|state| state.prepare_calls)
    }

    fn prepare_previous(&self) -> Vec<Option<String>> {
        self.with(|state| state.prepare_previous.clone())
    }

    fn order(&self) -> Vec<&'static str> {
        self.with(|state| state.order.clone())
    }
}

impl NativeBrowserRuntime for FakeRuntime {
    fn cleanup_stale(&self) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        state.cleanup_stale_calls += 1;
        state.order.push("cleanup_stale");
        match state.cleanup_stale_error.clone() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn prepare_operator(
        &self,
        previous_tab: Option<&str>,
    ) -> Result<Box<dyn OperatorSessionHandle>, String> {
        let mut state = self.state.lock().unwrap();
        state.prepare_calls += 1;
        state.prepare_previous.push(previous_tab.map(str::to_string));
        state.order.push("prepare");
        if let Some(error) = state.prepare_error.clone() {
            return Err(error);
        }
        let operator = FakeOperator {
            state: Arc::clone(&state.operator),
        };
        Ok(Box::new(operator))
    }

    fn launch(&self, spec: &BrowserDispatchSpec) -> Result<String, String> {
        let script = {
            let mut state = self.state.lock().unwrap();
            state.launch_calls.push(spec.clone());
            state.order.push("launch");
            state.launch_scripts.pop_front()
        };
        match script {
            Some(LaunchScript::Immediate(result)) => result,
            Some(LaunchScript::BlockedUntilCancel) => {
                let deadline = Instant::now() + Duration::from_secs(5);
                while !self.launch_cancel.load(Ordering::SeqCst) {
                    if Instant::now() >= deadline {
                        return Err("test: blocked launch was never cancelled".to_string());
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err("browser-operator dispatch cancelled by host".to_string())
            }
            Some(LaunchScript::DelayedThenStarted { run_id, delay_ms }) => {
                std::thread::sleep(Duration::from_millis(delay_ms));
                Ok(run_id)
            }
            None => Ok("run-default".to_string()),
        }
    }

    fn cancel_launch(&self) {
        self.launch_cancel.store(true, Ordering::SeqCst);
        self.with(|state| state.cancel_launch_calls += 1);
    }

    fn tick(&self, _run_id: &str) -> Result<BrowserObserverTick, String> {
        let (script, operator) = {
            let mut state = self.state.lock().unwrap();
            state.tick_calls += 1;
            state.order.push("tick");
            (state.tick_scripts.pop_front(), Arc::clone(&state.operator))
        };
        match script {
            Some(TickScript::Ok(tick)) => Ok(tick),
            Some(TickScript::Err(error)) => Err(error),
            Some(TickScript::RunningAndForceHandoff {
                reason,
                credential,
            }) => {
                let mut operator = operator.lock().unwrap();
                operator.forced = Some(reason);
                operator.credential = credential;
                Ok(running())
            }
            None => Ok(running()),
        }
    }

    fn stop(&self, run_id: &str) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        state.stop_calls.push(run_id.to_string());
        state.order.push("stop");
        match state.stop_error.clone() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn result_data(&self, _run_id: &str) -> Result<Option<NativeResultData>, String> {
        let mut state = self.state.lock().unwrap();
        state.order.push("result_data");
        match state.result_data.take() {
            Some(result) => result,
            None => Ok(None),
        }
    }

    fn control(&self, control: &BrowserRuntimeControl) -> Result<NativeControlReceipt, String> {
        let script = {
            let mut state = self.state.lock().unwrap();
            state.control_calls.push(control.clone());
            state.order.push("control");
            state.control_scripts.pop_front()
        };
        match script {
            Some(result) => result,
            None => match control.action {
                BrowserRuntimeAction::Steer => {
                    Ok(steer_receipt(&control.run_id, "delivered"))
                }
                BrowserRuntimeAction::Stop => Ok(stop_receipt(&control.run_id, "cancelled")),
            },
        }
    }
}

fn stop_receipt(run_id: &str, state: &str) -> NativeControlReceipt {
    NativeControlReceipt {
        action: "stop".to_string(),
        run_id: run_id.to_string(),
        new_run_id: None,
        phase: "applied".to_string(),
        state: state.to_string(),
        started: true,
        termination: Some(TerminationOutcome {
            verified_before_signal: true,
            already_gone: false,
            signaled: true,
            gone: true,
            used_sigkill: false,
            detail: "fixture verified stop".to_string(),
        }),
        resume_plan: None,
        delivery_status: Some("stopped".to_string()),
        steer: None,
        upstream_control: Some("upstream-stop-inbox".to_string()),
        target_index: None,
        child_id: None,
        detail: "fixture stop applied".to_string(),
    }
}

fn steer_receipt(run_id: &str, delivery_status: &str) -> NativeControlReceipt {
    NativeControlReceipt {
        action: "steer".to_string(),
        run_id: run_id.to_string(),
        new_run_id: None,
        phase: "applied".to_string(),
        state: "running".to_string(),
        started: false,
        termination: None,
        resume_plan: None,
        delivery_status: Some(delivery_status.to_string()),
        steer: Some(NativeSteerReceiptView {
            request_id: "fixture-steer-request".to_string(),
            mode: "steer".to_string(),
            mode_source: "default".to_string(),
            requested_target_index: None,
            delivery_status: delivery_status.to_string(),
            target_states: Vec::new(),
            runtime_state: "running".to_string(),
            receipt_is_compliance: false,
            observed_at_ms: 1,
        }),
        upstream_control: Some("upstream-steer-inbox".to_string()),
        target_index: None,
        child_id: None,
        detail: "fixture steer applied".to_string(),
    }
}

fn running() -> BrowserObserverTick {
    BrowserObserverTick {
        terminal: false,
        state: NativeRunState::Running,
        state_reason: None,
    }
}

fn completed(reason: Option<&str>) -> BrowserObserverTick {
    BrowserObserverTick {
        terminal: true,
        state: NativeRunState::Completed,
        state_reason: reason.map(str::to_string),
    }
}

fn failed(reason: Option<&str>) -> BrowserObserverTick {
    BrowserObserverTick {
        terminal: true,
        state: NativeRunState::Failed,
        state_reason: reason.map(str::to_string),
    }
}

fn test_spec(goal: &str) -> BrowserDispatchSpec {
    BrowserDispatchSpec {
        agent: BROWSER_OPERATOR_AGENT.to_string(),
        brief: goal.to_string(),
        model: "fixture/family/model-a".to_string(),
        provider: "fixture".to_string(),
        model_id: "family/model-a".to_string(),
        thinking: "low".to_string(),
        label: BROWSER_TASK_LABEL.to_string(),
        timeout_ms: BROWSER_OPERATOR_TIMEOUT_MS,
        gate_open: true,
    }
}

fn test_config() -> NativeBrowserConfig {
    NativeBrowserConfig {
        timeout_ms: 150,
        poll_ms: 2,
        launch_poll_ms: 2,
        max_tick_errors: 3,
    }
}

fn done_data(summary: &str) -> NativeResultData {
    NativeResultData {
        success: Some(true),
        structured: Some(NativeStructuredOutput {
            outcome: StructuredOutcome::Done,
            summary: summary.to_string(),
            reason: None,
            request_credential: None,
        }),
    }
}

fn structured_data(outcome: StructuredOutcome, summary: &str, reason: Option<&str>) -> NativeResultData {
    structured_data_with_request(outcome, summary, reason, None)
}

fn structured_data_with_request(
    outcome: StructuredOutcome,
    summary: &str,
    reason: Option<&str>,
    request_credential: Option<bool>,
) -> NativeResultData {
    NativeResultData {
        success: Some(true),
        structured: Some(NativeStructuredOutput {
            outcome,
            summary: summary.to_string(),
            reason: reason.map(str::to_string),
            request_credential,
        }),
    }
}

fn credential_request() -> Value {
    json!({
        "kind": "credential_request",
        "requestId": "",
        "site": "https://accounts.example.test",
        "displaySite": "accounts.example.test",
        "fields": [{
            "key": "password",
            "type": "password",
            "label": "密码",
            "placeholder": "",
            "required": true,
            "secret": true
        }]
    })
}

fn run(
    runtime: &FakeRuntime,
    rx: &Receiver<Value>,
    progress: &mut dyn FnMut(Value),
    config: &NativeBrowserConfig,
    spec: &BrowserDispatchSpec,
) -> Result<Value, String> {
    run_native_flow(runtime, rx, progress, config, spec)
}

// ---------------------------------------------------------------------------
// Gate decision + timeout bounds
// ---------------------------------------------------------------------------

#[test]
fn native_backend_selection_requires_enabled_platform_and_native_mode() {
    use anvil_session::native_subagents::{
        default_runtime_mode, native_execution_enabled, native_platform_supported,
    };
    assert!(
        native_execution_enabled(),
        "production native execution gate must be enabled"
    );
    assert_eq!(browser_backend(false, true, SubagentRuntimeMode::Native), BrowserBackend::Legacy);
    assert_eq!(browser_backend(true, false, SubagentRuntimeMode::Native), BrowserBackend::Legacy);
    assert_eq!(browser_backend(false, false, SubagentRuntimeMode::Legacy), BrowserBackend::Legacy);
    assert_eq!(browser_backend(true, true, SubagentRuntimeMode::Legacy), BrowserBackend::Legacy);
    assert_eq!(browser_backend(true, true, SubagentRuntimeMode::Native), BrowserBackend::Native);
    // Fresh hosts follow the platform default; unsupported platforms and an
    // explicit persisted legacy switch stay on the legacy planner fallback.
    let fresh = browser_backend(native_execution_enabled(), native_platform_supported(), default_runtime_mode());
    assert_eq!(
        fresh,
        if native_platform_supported() {
            BrowserBackend::Native
        } else {
            BrowserBackend::Legacy
        }
    );

    // Explicit native browser timeout: 10 min, below the PI-04 30-min cap and
    // never the legacy 180s planner budget/120s main-Bot timeout.
    assert_eq!(BROWSER_OPERATOR_TIMEOUT_MS, 600_000);
    assert_ne!(BROWSER_OPERATOR_TIMEOUT_MS, 180_000);
    assert_ne!(BROWSER_OPERATOR_TIMEOUT_MS, 120_000);
    assert!(BROWSER_OPERATOR_TIMEOUT_MS <= HOST_DEADLINE_MAX_MS);
    let config = NativeBrowserConfig::production();
    assert_eq!(config.timeout_ms, BROWSER_OPERATOR_TIMEOUT_MS);
    assert_eq!(NATIVE_BROWSER_POLL_MS, 120);
    assert_eq!(NATIVE_BROWSER_LAUNCH_POLL_MS, 20);
    assert_eq!(NATIVE_BROWSER_MAX_TICK_ERRORS, 3);
    assert_eq!(config.poll_ms, NATIVE_BROWSER_POLL_MS);
    assert_eq!(config.max_tick_errors, NATIVE_BROWSER_MAX_TICK_ERRORS);
    assert_eq!(BROWSER_TASK_LABEL, "browser:task");
    assert_eq!(BROWSER_LAUNCH_KEY, "superbot:browser");
    assert_eq!(ALLOWED_DISPATCH_AGENTS, ["scout", "reviewer"]);
    assert!(
        !ALLOWED_DISPATCH_AGENTS.contains(&BROWSER_OPERATOR_AGENT),
        "browser-operator stays out of the generic dispatch allowlist"
    );
}

#[test]
fn single_flight_guard_is_released_after_a_native_flow_error() {
    let runtime = FakeRuntime::new();
    runtime.with(|state| state.prepare_error = Some("prepare refused".to_string()));
    let (_tx, rx) = mpsc::channel::<Value>();
    let spec = test_spec("goal");
    let guard = BrowserTaskGuard::acquire().expect("single flight");
    assert!(BrowserTaskGuard::acquire().is_err(), "second task refused");
    let mut progress = |_value: Value| {};
    let result = run_native_flow(runtime.as_ref(), &rx, &mut progress, &test_config(), &spec);
    assert!(result.is_err());
    drop(guard);
    assert!(
        BrowserTaskGuard::acquire().is_ok(),
        "guard must be released after the native flow exits"
    );
}

// ---------------------------------------------------------------------------
// Native flow + cleanup
// ---------------------------------------------------------------------------

#[test]
fn native_flow_dispatches_exact_host_request_and_cleans_up_on_done() {
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::Immediate(Ok("run-done".to_string())));
    runtime.push_tick(TickScript::Ok(running()));
    runtime.push_tick(TickScript::Ok(completed(None)));
    runtime.set_result_data(Ok(Some(done_data("完成摘要：价格已读取"))));
    let operator = runtime.operator();
    operator.lock().unwrap().progress = Some(OperatorProgress {
        method: "snapshot".to_string(),
        ok: true,
        title: "Checkout token=SECRET_TITLE_TOKEN".to_string(),
        url: "https://example.test/secret/path?token=SECRET_QUERY#SECRET_FRAGMENT".to_string(),
        steps: 2,
        notice: None,
    });

    let (_tx, rx) = mpsc::channel::<Value>();
    let progress_values = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&progress_values);
    let mut progress = |value: Value| captured.lock().unwrap().push(value);
    let spec = test_spec("比较两个站点的价格");
    let config = test_config();
    let result = run(&runtime, &rx, &mut progress, &config, &spec).expect("native done");

    assert_eq!(result["summary"], json!("完成摘要：价格已读取"));
    assert_eq!(result["tabId"], json!("tab-owned-1"));
    assert!(result.get("handoff").is_none());
    assert_eq!(
        runtime.cleanup_calls(),
        vec![true],
        "completed task keeps the owned tab open for follow-up reuse"
    );
    assert_eq!(runtime.prepare_previous(), vec![None]);
    assert!(runtime.stop_calls().is_empty(), "completed run needs no stop");
    assert_eq!(runtime.prepare_calls(), 1);
    assert_eq!(runtime.launch_calls(), vec![spec.clone()]);
    // Dispatch spec is the host-prepared exact request, never from the main Bot.
    let launched = &runtime.launch_calls()[0];
    assert_eq!(launched.agent, BROWSER_OPERATOR_AGENT);
    assert_eq!(launched.brief, "比较两个站点的价格");
    assert_eq!(launched.model, "fixture/family/model-a");
    assert_eq!(launched.thinking, "low");
    assert_eq!(launched.label, "browser:task");
    assert_eq!(launched.timeout_ms, BROWSER_OPERATOR_TIMEOUT_MS);
    assert!(launched.gate_open);
    assert_eq!(runtime.order()[0], "cleanup_stale");
    assert_eq!(runtime.order()[1], "prepare");
    assert_eq!(runtime.order()[2], "launch");

    let values = progress_values.lock().unwrap().clone();
    assert!(!values.is_empty());
    assert_eq!(values[0]["status"], json!("running"));
    assert_eq!(values[0]["tabId"], json!("tab-owned-1"));
    let serialized = serde_json::to_string(&values).unwrap();
    assert!(!serialized.contains("SECRET_QUERY"));
    assert!(!serialized.contains("SECRET_FRAGMENT"));
    assert!(!serialized.contains("SECRET_TITLE_TOKEN"));
    assert!(values.iter().any(|value| value["step"] == json!(2)));
    assert!(
        values.iter().any(|value| {
            value["detail"].as_str().is_some_and(|detail| {
                detail.contains("Checkout")
                    && detail.contains("https://example.test/secret/path")
                    && !detail.contains('?')
                    && !detail.contains('#')
            })
        }),
        "safe action + sanitized title/url path expected: {values:?}"
    );
    for value in &values {
        let detail = value["detail"].as_str().unwrap_or_default();
        assert!(detail.chars().count() <= 400, "{detail}");
    }
}

#[test]
fn native_flow_follow_up_forwards_previous_owned_tab_and_reports_the_same_tab_id() {
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::Immediate(Ok("run-reuse".to_string())));
    runtime.push_tick(TickScript::Ok(completed(None)));
    runtime.set_result_data(Ok(Some(done_data("继续在同一页面点击登录"))));
    let (_tx, rx) = mpsc::channel::<Value>();
    let spec = test_spec("原来的页面可以点击登录");
    let config = test_config();
    let mut progress = |_value: Value| {};
    let result = run_native_flow_with_previous(
        runtime.as_ref(),
        &rx,
        &mut progress,
        &config,
        &spec,
        Some("tab-owned-1"),
    )
    .expect("follow-up done");

    assert_eq!(result["tabId"], json!("tab-owned-1"));
    assert_eq!(result["summary"], json!("继续在同一页面点击登录"));
    assert_eq!(
        runtime.prepare_previous(),
        vec![Some("tab-owned-1".to_string())]
    );
    assert_eq!(runtime.cleanup_calls(), vec![true], "reused owned tab stays open");
    assert!(runtime.stop_calls().is_empty(), "completed run needs no stop");
}

#[test]
fn keep_owned_tab_open_only_for_completed_and_handoff_results() {
    // A completed task (Ok carrying a tabId) and a handoff both keep the exact
    // owned tab open for the next follow-up task.
    assert!(keep_owned_tab_open(&Ok(json!({
        "summary": "完成",
        "tabId": "t2",
    }))));
    assert!(keep_owned_tab_open(&Ok(json!({
        "handoff": true,
        "summary": "需要接管",
        "tabId": "t2",
    }))));
    // Errors (stop/timeout/blocked/failed/dispatch) still close the owned tab.
    assert!(!keep_owned_tab_open(&Err(
        "browser-operator 已停止".to_string()
    )));
    assert!(!keep_owned_tab_open(&Ok(json!({ "summary": "no owned tab" }))));
    assert!(!keep_owned_tab_open(&Ok(json!({ "tabId": "" }))));
}

#[test]
fn native_flow_launch_failure_and_prepare_failure_clean_up_once() {
    // Prepare failure happens before any handle exists; B2 rolls back its own tab.
    let prepare_runtime = FakeRuntime::new();
    prepare_runtime.with(|state| state.prepare_error = Some("panel attach failed".to_string()));
    let (_tx, rx) = mpsc::channel::<Value>();
    let mut progress = |_value: Value| {};
    let spec = test_spec("goal");
    let config = test_config();
    let error = run(&prepare_runtime, &rx, &mut progress, &config, &spec)
        .expect_err("prepare failure");
    assert!(error.contains("panel attach failed"), "{error}");
    assert_eq!(prepare_runtime.prepare_calls(), 1);
    assert!(prepare_runtime.launch_calls().is_empty());
    assert!(prepare_runtime.cleanup_calls().is_empty());
    assert!(prepare_runtime.stop_calls().is_empty());

    // Launch failure after prepare cleans the prepared handle exactly once.
    let launch_runtime = FakeRuntime::new();
    launch_runtime.push_launch(LaunchScript::Immediate(Err(
        "dispatch refused by native policy".to_string(),
    )));
    let (_tx, rx) = mpsc::channel::<Value>();
    let error = run(&launch_runtime, &rx, &mut progress, &config, &spec)
        .expect_err("launch failure");
    assert!(error.contains("启动失败") && error.contains("dispatch refused"), "{error}");
    assert_eq!(launch_runtime.cleanup_calls(), vec![false]);
    assert!(launch_runtime.stop_calls().is_empty());

    // Stale cleanup failure prevents prepare/launch entirely.
    let stale_runtime = FakeRuntime::new();
    stale_runtime.with(|state| state.cleanup_stale_error = Some("symlink refused".to_string()));
    let (_tx, rx) = mpsc::channel::<Value>();
    let error = run(&stale_runtime, &rx, &mut progress, &config, &spec)
        .expect_err("stale cleanup failure");
    assert!(error.contains("symlink refused"), "{error}");
    assert_eq!(stale_runtime.prepare_calls(), 0);
    assert!(stale_runtime.launch_calls().is_empty());
    assert!(stale_runtime.cleanup_calls().is_empty());
}

// ---------------------------------------------------------------------------
// Forced handoff promptness
// ---------------------------------------------------------------------------

#[test]
fn native_flow_forced_handoff_before_tick_stops_child_promptly_and_keeps_tab() {
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::Immediate(Ok("run-forced".to_string())));
    runtime.operator().lock().unwrap().forced = Some("password field observed".to_string());
    runtime.operator().lock().unwrap().credential = Some(credential_request());

    let (_tx, rx) = mpsc::channel::<Value>();
    let mut progress = |_value: Value| {};
    let spec = test_spec("登录申领页面");
    let config = test_config();
    let result = run(&runtime, &rx, &mut progress, &config, &spec).expect("forced handoff");

    assert_eq!(result["handoff"], json!(true));
    assert_eq!(result["summary"], json!("password field observed"));
    assert_eq!(result["credentialRequest"], credential_request());
    assert_eq!(runtime.cleanup_calls(), vec![true], "keep owned tab open");
    assert_eq!(runtime.stop_calls(), vec!["run-forced".to_string()]);
    assert_eq!(runtime.tick_calls(), 0, "forced handoff stops before another tick");
}

#[test]
fn native_flow_forced_handoff_after_tick_stops_child_immediately() {
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::Immediate(Ok("run-forced2".to_string())));
    runtime.push_tick(TickScript::RunningAndForceHandoff {
        reason: "captcha detected".to_string(),
        credential: None,
    });
    runtime.push_tick(TickScript::Ok(completed(None)));
    runtime.set_result_data(Ok(Some(done_data("should not be used"))));

    let (_tx, rx) = mpsc::channel::<Value>();
    let mut progress = |_value: Value| {};
    let spec = test_spec("登录页面");
    let config = test_config();
    let result = run(&runtime, &rx, &mut progress, &config, &spec).expect("forced handoff");

    assert_eq!(result["handoff"], json!(true));
    assert_eq!(result["summary"], json!("captcha detected"));
    assert_eq!(runtime.stop_calls(), vec!["run-forced2".to_string()]);
    assert_eq!(runtime.cleanup_calls(), vec![true]);
    assert_eq!(runtime.tick_calls(), 1, "no further tick after forced handoff");
}

#[test]
fn native_flow_model_handoff_keeps_tab_and_carries_host_credential_request() {
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::Immediate(Ok("run-handoff".to_string())));
    runtime.push_tick(TickScript::Ok(completed(None)));
    runtime.set_result_data(Ok(Some(structured_data(
        StructuredOutcome::Handoff,
        "需要用户登录",
        Some("登录页要求密码"),
    ))));
    runtime.operator().lock().unwrap().credential = Some(credential_request());

    let (_tx, rx) = mpsc::channel::<Value>();
    let mut progress = |_value: Value| {};
    let spec = test_spec("打开账户页");
    let config = test_config();
    let result = run(&runtime, &rx, &mut progress, &config, &spec).expect("model handoff");

    assert_eq!(result["handoff"], json!(true));
    assert_eq!(result["summary"], json!("登录页要求密码"));
    assert_eq!(result["credentialRequest"], credential_request());
    assert_eq!(runtime.cleanup_calls(), vec![true]);
    assert!(runtime.stop_calls().is_empty(), "completed child needs no stop");
}

// ---------------------------------------------------------------------------
// Outcome mapping matrix
// ---------------------------------------------------------------------------

fn terminal_observation(
    state: NativeRunState,
    result: Result<Option<NativeResultData>, String>,
) -> TerminalObservation {
    TerminalObservation {
        forced_handoff: None,
        credential_request: None,
        saved_credential_present: false,
        state,
        state_reason: Some("fixture reason".to_string()),
        result,
    }
}

#[test]
fn terminal_mapping_matrix_never_trusts_upstream_complete_alone() {
    // done + completed/success => Done.
    let done = map_terminal_outcome(&terminal_observation(
        NativeRunState::Completed,
        Ok(Some(done_data("ok"))),
    ));
    assert_eq!(done, BrowserTaskOutcome::Done { summary: "ok".to_string() });

    // Upstream complete + handoff => Handoff (probe finding).
    let handoff = map_terminal_outcome(&terminal_observation(
        NativeRunState::Completed,
        Ok(Some(structured_data(
            StructuredOutcome::Handoff,
            "summary",
            Some("needs user"),
        ))),
    ));
    assert_eq!(
        handoff,
        BrowserTaskOutcome::Handoff {
            summary: "needs user".to_string(),
            credential_request: None,
        }
    );

    // Upstream complete + blocked => Blocked failure.
    let blocked = map_terminal_outcome(&terminal_observation(
        NativeRunState::Completed,
        Ok(Some(structured_data(
            StructuredOutcome::Blocked,
            "cannot continue",
            None,
        ))),
    ));
    assert_eq!(
        blocked,
        BrowserTaskOutcome::Blocked {
            reason: "cannot continue".to_string()
        }
    );

    // Missing / malformed structured output or success=false => Failed.
    for result in [
        Ok(None),
        Ok(Some(NativeResultData {
            success: Some(true),
            structured: None,
        })),
        Err("malformed structuredOutput".to_string()),
        Ok(Some(NativeResultData {
            success: Some(false),
            structured: Some(NativeStructuredOutput {
                outcome: StructuredOutcome::Done,
                summary: "x".to_string(),
                reason: None,
                request_credential: None,
            }),
        })),
    ] {
        let outcome = map_terminal_outcome(&terminal_observation(
            NativeRunState::Completed,
            result,
        ));
        assert!(
            matches!(outcome, BrowserTaskOutcome::Failed { .. }),
            "must fail closed: {outcome:?}"
        );
    }

    // Non-completed states fail even if a done-looking result exists.
    for state in [
        NativeRunState::Failed,
        NativeRunState::TimedOut,
        NativeRunState::Cancelled,
        NativeRunState::Interrupted,
        NativeRunState::Pending,
        NativeRunState::Running,
        NativeRunState::Unknown,
    ] {
        let outcome = map_terminal_outcome(&terminal_observation(
            state,
            Ok(Some(done_data("must not be trusted"))),
        ));
        match outcome {
            BrowserTaskOutcome::Failed { reason } => {
                assert!(reason.contains("不自动重试"), "{reason}");
            }
            other => panic!("state {state:?} must fail: {other:?}"),
        }
    }

    // Forced handoff overrides every state/outcome, including complete+done.
    for state in [
        NativeRunState::Running,
        NativeRunState::Completed,
        NativeRunState::Failed,
        NativeRunState::TimedOut,
        NativeRunState::Cancelled,
        NativeRunState::Interrupted,
    ] {
        let mut observation = terminal_observation(state, Ok(Some(done_data("ignored"))));
        observation.forced_handoff = Some(HandoffSnapshot {
            reason: "host risk handoff".to_string(),
            credential_request: Some(credential_request()),
        });
        let outcome = map_terminal_outcome(&observation);
        assert_eq!(
            outcome,
            BrowserTaskOutcome::Handoff {
                summary: "host risk handoff".to_string(),
                credential_request: Some(credential_request()),
            },
            "forced handoff must win for {state:?}"
        );
    }

    // First-time login (no saved credential): model handoff keeps the host
    // supplied credential card, with or without requestCredential.
    for request_credential in [None, Some(false), Some(true)] {
        let mut observation = terminal_observation(
            NativeRunState::Completed,
            Ok(Some(structured_data_with_request(
                StructuredOutcome::Handoff,
                "summary",
                None,
                request_credential,
            ))),
        );
        observation.credential_request = Some(credential_request());
        assert_eq!(
            map_terminal_outcome(&observation),
            BrowserTaskOutcome::Handoff {
                summary: "summary".to_string(),
                credential_request: Some(credential_request()),
            },
            "first-time login card for {request_credential:?}"
        );
    }

    // requestCredential is only meaningful for handoff: done/blocked ignore
    // it and never attach a card.
    let mut done_with_request = terminal_observation(
        NativeRunState::Completed,
        Ok(Some(structured_data_with_request(
            StructuredOutcome::Done,
            "ok",
            None,
            Some(true),
        ))),
    );
    done_with_request.credential_request = Some(credential_request());
    done_with_request.saved_credential_present = true;
    assert_eq!(
        map_terminal_outcome(&done_with_request),
        BrowserTaskOutcome::Done { summary: "ok".to_string() }
    );
    let mut blocked_with_request = terminal_observation(
        NativeRunState::Completed,
        Ok(Some(structured_data_with_request(
            StructuredOutcome::Blocked,
            "blocked",
            None,
            Some(true),
        ))),
    );
    blocked_with_request.credential_request = Some(credential_request());
    blocked_with_request.saved_credential_present = true;
    assert_eq!(
        map_terminal_outcome(&blocked_with_request),
        BrowserTaskOutcome::Blocked { reason: "blocked".to_string() }
    );

    // Saved credential already provided for the exact origin: a model handoff
    // never auto-attaches a card; only requestCredential:true attaches the
    // sanitized update metadata (never values).
    for (request_credential, expected) in [
        (None, None),
        (Some(false), None),
        (Some(true), Some(credential_request())),
    ] {
        let mut observation = terminal_observation(
            NativeRunState::Completed,
            Ok(Some(structured_data_with_request(
                StructuredOutcome::Handoff,
                "登录错误",
                Some("保存凭证登录未完成"),
                request_credential,
            ))),
        );
        observation.credential_request = Some(credential_request());
        observation.saved_credential_present = true;
        assert_eq!(
            map_terminal_outcome(&observation),
            BrowserTaskOutcome::Handoff {
                summary: "保存凭证登录未完成".to_string(),
                credential_request: expected,
            },
            "saved credential model handoff for {request_credential:?}"
        );
    }

    // Host forced handoff uses only the forced credential request: a
    // suppressed (None) forced request never falls back to observation
    // metadata (saved credential present), while a kept forced request stays.
    let mut observation = terminal_observation(
        NativeRunState::Completed,
        Ok(Some(structured_data(
            StructuredOutcome::Handoff,
            "ignored",
            None,
        ))),
    );
    observation.credential_request = Some(credential_request());
    observation.forced_handoff = Some(HandoffSnapshot {
        reason: "已保存凭证自动填写失败，未提交登录".to_string(),
        credential_request: None,
    });
    assert_eq!(
        map_terminal_outcome(&observation),
        BrowserTaskOutcome::Handoff {
            summary: "已保存凭证自动填写失败，未提交登录".to_string(),
            credential_request: None,
        }
    );
    observation.forced_handoff = Some(HandoffSnapshot {
        reason: "页面出现密码输入框，需要用户本人登录".to_string(),
        credential_request: Some(credential_request()),
    });
    assert_eq!(
        map_terminal_outcome(&observation),
        BrowserTaskOutcome::Handoff {
            summary: "页面出现密码输入框，需要用户本人登录".to_string(),
            credential_request: Some(credential_request()),
        },
        "first-time forced handoff keeps its card"
    );
}

#[test]
fn terminal_failures_clean_tab_and_report_bounded_errors() {
    // Blocked outcome => Err, close tab, no stop (state Completed).
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::Immediate(Ok("run-blocked".to_string())));
    runtime.push_tick(TickScript::Ok(completed(None)));
    runtime.set_result_data(Ok(Some(structured_data(
        StructuredOutcome::Blocked,
        "policy blocks this action",
        None,
    ))));
    let (_tx, rx) = mpsc::channel::<Value>();
    let mut progress = |_value: Value| {};
    let spec = test_spec("goal");
    let config = test_config();
    let error = run(&runtime, &rx, &mut progress, &config, &spec).expect_err("blocked");
    assert_eq!(error, "policy blocks this action");
    assert_eq!(runtime.cleanup_calls(), vec![false]);
    assert!(runtime.stop_calls().is_empty());

    // Missing structured output on complete => Err.
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::Immediate(Ok("run-missing".to_string())));
    runtime.push_tick(TickScript::Ok(completed(None)));
    runtime.set_result_data(Ok(Some(NativeResultData {
        success: Some(true),
        structured: None,
    })));
    let (_tx, rx) = mpsc::channel::<Value>();
    let error = run(&runtime, &rx, &mut progress, &config, &spec).expect_err("missing");
    assert!(error.contains("缺少 structuredOutput"), "{error}");
    assert_eq!(runtime.cleanup_calls(), vec![false]);

    // Failed terminal state reaps a residual runner and cleans closed.
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::Immediate(Ok("run-failed".to_string())));
    runtime.push_tick(TickScript::Ok(failed(Some("child crashed"))));
    runtime.set_result_data(Ok(None));
    let (_tx, rx) = mpsc::channel::<Value>();
    let error = run(&runtime, &rx, &mut progress, &config, &spec).expect_err("failed");
    assert!(error.contains("执行失败") && error.contains("child crashed"), "{error}");
    assert_eq!(runtime.stop_calls(), vec!["run-failed".to_string()]);
    assert_eq!(runtime.cleanup_calls(), vec![false]);
}

// ---------------------------------------------------------------------------
// Observer breaker, timeout, controls
// ---------------------------------------------------------------------------

#[test]
fn tick_error_breaker_fails_closed_after_three_errors_and_resets_on_ok() {
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::Immediate(Ok("run-err".to_string())));
    runtime.push_tick(TickScript::Err("transient 1".to_string()));
    runtime.push_tick(TickScript::Err("transient 2".to_string()));
    runtime.push_tick(TickScript::Err("transient 3".to_string()));
    let (_tx, rx) = mpsc::channel::<Value>();
    let mut progress = |_value: Value| {};
    let spec = test_spec("goal");
    let config = test_config();
    let error = run(&runtime, &rx, &mut progress, &config, &spec).expect_err("breaker");
    assert!(error.contains("observer failed") && error.contains("transient 3"), "{error}");
    assert_eq!(runtime.tick_calls(), 3);
    assert_eq!(runtime.stop_calls(), vec!["run-err".to_string()]);
    assert_eq!(runtime.cleanup_calls(), vec![false]);

    // Errors reset after a successful tick: 2 errors, ok, 2 errors, ok, done.
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::Immediate(Ok("run-reset".to_string())));
    runtime.push_tick(TickScript::Err("e1".to_string()));
    runtime.push_tick(TickScript::Err("e2".to_string()));
    runtime.push_tick(TickScript::Ok(running()));
    runtime.push_tick(TickScript::Err("e3".to_string()));
    runtime.push_tick(TickScript::Err("e4".to_string()));
    runtime.push_tick(TickScript::Ok(running()));
    runtime.push_tick(TickScript::Ok(completed(None)));
    runtime.set_result_data(Ok(Some(done_data("recovered"))));
    let (_tx, rx) = mpsc::channel::<Value>();
    let result = run(&runtime, &rx, &mut progress, &config, &spec).expect("reset succeeds");
    assert_eq!(result["summary"], json!("recovered"));
    assert_eq!(runtime.tick_calls(), 7);
    assert!(runtime.stop_calls().is_empty());
}

#[test]
fn explicit_native_timeout_stops_child_and_fails_closed() {
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::Immediate(Ok("run-timeout".to_string())));
    let (_tx, rx) = mpsc::channel::<Value>();
    let mut progress = |_value: Value| {};
    let spec = test_spec("goal");
    let config = NativeBrowserConfig {
        timeout_ms: 25,
        poll_ms: 2,
        launch_poll_ms: 2,
        max_tick_errors: 3,
    };
    let started = Instant::now();
    let error = run(&runtime, &rx, &mut progress, &config, &spec).expect_err("timeout");
    assert!(error.contains("超时"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(runtime.stop_calls(), vec!["run-timeout".to_string()]);
    assert_eq!(runtime.cleanup_calls(), vec![false]);
}

#[test]
fn stop_and_handoff_before_prepare_never_open_a_tab() {
    let spec = test_spec("goal");
    let config = test_config();
    let mut progress = |_value: Value| {};

    let (tx, rx) = mpsc::channel::<Value>();
    tx.send(json!({ "type": "stop" })).unwrap();
    let runtime = FakeRuntime::new();
    let error = run(&runtime, &rx, &mut progress, &config, &spec).expect_err("pre stop");
    assert!(error.contains("已停止"), "{error}");
    assert_eq!(runtime.order(), vec!["cleanup_stale"]);
    assert_eq!(runtime.prepare_calls(), 0);
    assert!(runtime.cleanup_calls().is_empty());

    let (tx, rx) = mpsc::channel::<Value>();
    tx.send(json!({ "type": "handoff", "reason": "用户接管" }))
        .unwrap();
    let runtime = FakeRuntime::new();
    let result = run(&runtime, &rx, &mut progress, &config, &spec).expect("pre handoff");
    assert_eq!(result["handoff"], json!(true));
    assert_eq!(result["summary"], json!("用户接管"));
    assert_eq!(runtime.prepare_calls(), 0);
    assert!(runtime.cleanup_calls().is_empty());
}

#[test]
fn stop_control_during_launch_cancels_launch_and_cleans_closed() {
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::BlockedUntilCancel);
    let (tx, rx) = mpsc::channel::<Value>();
    let sender = tx.clone();
    let mut sent = false;
    let mut progress = |_value: Value| {
        if !sent {
            sent = true;
            sender.send(json!({ "type": "stop" })).unwrap();
        }
    };
    let spec = test_spec("goal");
    let config = test_config();
    let error = run(&runtime, &rx, &mut progress, &config, &spec).expect_err("stop during launch");
    assert!(error.contains("已停止"), "{error}");
    assert!(runtime.cancel_launch_calls() >= 1, "launch must be cancelled");
    assert_eq!(runtime.launch_calls().len(), 1);
    assert!(runtime.stop_calls().is_empty(), "no run id was started");
    assert_eq!(runtime.cleanup_calls(), vec![false]);
}

#[test]
fn handoff_control_during_launch_cancels_launch_and_keeps_tab_open() {
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::BlockedUntilCancel);
    let (tx, rx) = mpsc::channel::<Value>();
    let sender = tx.clone();
    let mut sent = false;
    let mut progress = |_value: Value| {
        if !sent {
            sent = true;
            sender
                .send(json!({ "type": "handoff", "reason": "用户请求接管" }))
                .unwrap();
        }
    };
    let spec = test_spec("goal");
    let config = test_config();
    let result = run(&runtime, &rx, &mut progress, &config, &spec).expect("handoff during launch");
    assert_eq!(result["handoff"], json!(true));
    assert_eq!(result["summary"], json!("用户请求接管"));
    assert!(runtime.cancel_launch_calls() >= 1);
    assert!(runtime.stop_calls().is_empty());
    assert_eq!(runtime.cleanup_calls(), vec![true]);
}

#[test]
fn late_stop_after_launch_started_stops_the_bound_run() {
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::DelayedThenStarted {
        run_id: "run-late".to_string(),
        delay_ms: 30,
    });
    let (tx, rx) = mpsc::channel::<Value>();
    let sender = tx.clone();
    let mut sent = false;
    let mut progress = |_value: Value| {
        if !sent {
            sent = true;
            sender.send(json!({ "type": "stop" })).unwrap();
        }
    };
    let spec = test_spec("goal");
    let config = test_config();
    let error = run(&runtime, &rx, &mut progress, &config, &spec).expect_err("late stop");
    assert!(error.contains("已停止"), "{error}");
    assert!(runtime.cancel_launch_calls() >= 1);
    assert_eq!(
        runtime.control_calls(),
        vec![BrowserRuntimeControl {
            action: BrowserRuntimeAction::Stop,
            run_id: "run-late".to_string(),
            message: None,
        }]
    );
    assert!(runtime.stop_calls().is_empty(), "verified host helper receipt needs no fallback");
    assert_eq!(runtime.cleanup_calls(), vec![false]);
}

#[test]
fn stop_during_observation_stops_child_and_closes_tab() {
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::Immediate(Ok("run-stop".to_string())));
    runtime.push_tick(TickScript::Ok(running()));
    let operator = runtime.operator();
    operator.lock().unwrap().progress = Some(OperatorProgress {
        method: "click".to_string(),
        ok: true,
        title: String::new(),
        url: String::new(),
        steps: 1,
        notice: None,
    });
    let (tx, rx) = mpsc::channel::<Value>();
    let sender = tx.clone();
    let calls = Arc::new(Mutex::new(0usize));
    let counter = Arc::clone(&calls);
    let mut progress = |_value: Value| {
        let mut count = counter.lock().unwrap();
        *count += 1;
        if *count == 2 {
            // Second progress is the operator step update inside the observer loop.
            sender.send(json!({ "type": "stop" })).unwrap();
        }
    };
    let spec = test_spec("goal");
    let config = test_config();
    let error = run(&runtime, &rx, &mut progress, &config, &spec).expect_err("stop in loop");
    assert!(error.contains("已停止"), "{error}");
    assert_eq!(runtime.tick_calls(), 1);
    assert_eq!(
        runtime.control_calls(),
        vec![BrowserRuntimeControl {
            action: BrowserRuntimeAction::Stop,
            run_id: "run-stop".to_string(),
            message: None,
        }]
    );
    assert!(runtime.stop_calls().is_empty());
    assert_eq!(runtime.cleanup_calls(), vec![false]);
}

#[test]
fn steer_control_uses_host_control_helper_and_never_echoes_text() {
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::Immediate(Ok("run-steer".to_string())));
    runtime.push_tick(TickScript::Ok(completed(None)));
    runtime.set_result_data(Ok(Some(done_data("完成后摘要"))));
    let (tx, rx) = mpsc::channel::<Value>();
    let sender = tx.clone();
    let values = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&values);
    let mut sent = false;
    let mut progress = |value: Value| {
        captured.lock().unwrap().push(value);
        if !sent {
            sent = true;
            sender
                .send(json!({ "type": "steer", "text": "SECRET_STEER_TEXT 只查含税价" }))
                .unwrap();
        }
    };
    let spec = test_spec("goal");
    let config = test_config();
    let result = run(&runtime, &rx, &mut progress, &config, &spec).expect("steer continues");
    assert_eq!(result["summary"], json!("完成后摘要"));
    assert_eq!(runtime.cleanup_calls(), vec![true]);
    assert_eq!(
        runtime.control_calls(),
        vec![BrowserRuntimeControl {
            action: BrowserRuntimeAction::Steer,
            run_id: "run-steer".to_string(),
            message: Some("SECRET_STEER_TEXT 只查含税价".to_string()),
        }]
    );
    assert!(runtime.stop_calls().is_empty(), "steer must not stop a live run");
    let values = values.lock().unwrap().clone();
    assert!(
        values.iter().any(|value| {
            value["detail"]
                .as_str()
                .is_some_and(|detail| detail.contains("已送达补充要求"))
        }),
        "steer success progress expected: {values:?}"
    );
    let serialized = serde_json::to_string(&values).unwrap();
    assert!(
        !serialized.contains("SECRET_STEER_TEXT") && !serialized.contains("只查含税价"),
        "steer text must not be echoed in progress: {serialized}"
    );
}

#[test]
fn steer_control_failures_are_bounded_non_fatal_progress_updates() {
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::Immediate(Ok("run-steer-fail".to_string())));
    // delivered, failed, pending and helper error are processed in order while
    // the task continues to its terminal result.
    runtime.push_control(Ok(steer_receipt("run-steer-fail", "delivered")));
    runtime.push_control(Ok(steer_receipt("run-steer-fail", "failed")));
    runtime.push_control(Ok(steer_receipt("run-steer-fail", "pending")));
    runtime.push_control(Err(format!(
        "steer inbox unavailable: {}",
        "x".repeat(600)
    )));
    for _ in 0..5 {
        runtime.push_tick(TickScript::Ok(running()));
    }
    runtime.push_tick(TickScript::Ok(completed(None)));
    runtime.set_result_data(Ok(Some(done_data("仍然完成"))));
    let (tx, rx) = mpsc::channel::<Value>();
    let sender = tx.clone();
    let values = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&values);
    let mut sent = false;
    let mut progress = |value: Value| {
        captured.lock().unwrap().push(value);
        if !sent {
            sent = true;
            for text in ["FIRST_STEER_SECRET", "SECOND_STEER_SECRET", "THIRD_STEER_SECRET", "FOURTH_STEER_SECRET"] {
                sender.send(json!({ "type": "steer", "text": text })).unwrap();
            }
        }
    };
    let spec = test_spec("goal");
    let config = NativeBrowserConfig {
        timeout_ms: 2_000,
        poll_ms: 2,
        launch_poll_ms: 2,
        max_tick_errors: 3,
    };
    let result = run(&runtime, &rx, &mut progress, &config, &spec).expect("steers non-fatal");
    assert_eq!(result["summary"], json!("仍然完成"));
    assert_eq!(runtime.control_calls().len(), 4);
    assert!(runtime.control_calls().iter().all(|call| {
        call.action == BrowserRuntimeAction::Steer && call.run_id == "run-steer-fail"
    }));
    assert!(runtime.stop_calls().is_empty());
    assert_eq!(runtime.cleanup_calls(), vec![true]);
    let values = values.lock().unwrap().clone();
    let details: Vec<&str> = values
        .iter()
        .filter_map(|value| value["detail"].as_str())
        .collect();
    assert!(details.iter().any(|detail| detail.contains("已送达补充要求")), "{details:?}");
    assert!(details.iter().any(|detail| detail.contains("补充要求未送达")), "{details:?}");
    assert!(details.iter().any(|detail| detail.contains("补充要求已提交") && detail.contains("pending")), "{details:?}");
    assert!(details.iter().any(|detail| detail.contains("补充要求发送失败")), "{details:?}");
    let serialized = serde_json::to_string(&values).unwrap();
    assert!(
        !serialized.contains("STEER_SECRET"),
        "steer texts must never be echoed: {serialized}"
    );
    for detail in details {
        assert!(detail.chars().count() <= 400, "{detail}");
    }
}

#[test]
fn stop_and_handoff_fall_back_to_verified_termination_when_host_control_is_unverified() {
    // Stop helper failure falls back to the host verified stop and still cleans closed.
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::Immediate(Ok("run-fallback-stop".to_string())));
    runtime.push_tick(TickScript::Ok(running()));
    runtime.push_control(Err("stop inbox unavailable".to_string()));
    let (tx, rx) = mpsc::channel::<Value>();
    let sender = tx.clone();
    let mut sent = false;
    let mut progress = |_value: Value| {
        if !sent {
            sent = true;
            sender.send(json!({ "type": "stop" })).unwrap();
        }
    };
    let spec = test_spec("goal");
    let config = test_config();
    let error = run(&runtime, &rx, &mut progress, &config, &spec).expect_err("stop fallback");
    assert!(error.contains("已停止"), "{error}");
    assert_eq!(runtime.stop_calls(), vec!["run-fallback-stop".to_string()]);
    assert_eq!(runtime.cleanup_calls(), vec![false]);

    // A non-terminal helper receipt also falls back; handoff keeps the tab open.
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::Immediate(Ok("run-fallback-handoff".to_string())));
    runtime.push_tick(TickScript::Ok(running()));
    runtime.push_control(Ok(stop_receipt("run-fallback-handoff", "running")));
    let (tx, rx) = mpsc::channel::<Value>();
    let sender = tx.clone();
    let mut sent = false;
    let values = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&values);
    let mut progress = |value: Value| {
        captured.lock().unwrap().push(value);
        if !sent {
            sent = true;
            sender.send(json!({ "type": "handoff" })).unwrap();
        }
    };
    let result = run(&runtime, &rx, &mut progress, &config, &spec).expect("handoff fallback");
    assert_eq!(result["handoff"], json!(true));
    assert_eq!(result["summary"], json!("已交由用户接管"));
    assert_eq!(result["tabId"], json!("tab-owned-1"));
    assert_eq!(runtime.stop_calls(), vec!["run-fallback-handoff".to_string()]);
    assert_eq!(runtime.cleanup_calls(), vec![true]);
    let values = values.lock().unwrap().clone();
    assert!(
        values.iter().any(|value| {
            value["status"] == json!("handoff")
                && value["detail"]
                    .as_str()
                    .is_some_and(|detail| detail.contains("已交由用户接管"))
        }),
        "handoff progress expected: {values:?}"
    );
    assert!(runtime.tick_calls() == 0, "handoff control precedes observation ticks");
}

#[test]
fn hidden_control_and_handoff_with_reason_use_host_control_and_keep_tab_open() {
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::Immediate(Ok("run-hidden".to_string())));
    runtime.push_tick(TickScript::Ok(running()));
    let (tx, rx) = mpsc::channel::<Value>();
    let sender = tx.clone();
    let mut sent = false;
    let mut progress = |_value: Value| {
        if !sent {
            sent = true;
            sender
                .send(json!({ "type": "visible", "visible": false }))
                .unwrap();
        }
    };
    let spec = test_spec("goal");
    let config = test_config();
    let result = run(&runtime, &rx, &mut progress, &config, &spec).expect("hidden handoff");
    assert_eq!(result["handoff"], json!(true));
    assert!(
        result["summary"]
            .as_str()
            .is_some_and(|summary| summary.contains("应用窗口已隐藏")),
        "{result}"
    );
    assert_eq!(runtime.control_calls().len(), 1);
    assert_eq!(runtime.control_calls()[0].action, BrowserRuntimeAction::Stop);
    assert_eq!(runtime.cleanup_calls(), vec![true]);
    assert!(runtime.stop_calls().is_empty());

    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::Immediate(Ok("run-handoff-reason".to_string())));
    runtime.push_tick(TickScript::Ok(running()));
    let (tx, rx) = mpsc::channel::<Value>();
    let sender = tx.clone();
    let mut sent = false;
    let mut progress = |_value: Value| {
        if !sent {
            sent = true;
            sender
                .send(json!({ "type": "handoff", "reason": "用户要手动确认表单" }))
                .unwrap();
        }
    };
    let result = run(&runtime, &rx, &mut progress, &config, &spec).expect("reason handoff");
    assert_eq!(result["handoff"], json!(true));
    assert_eq!(result["summary"], json!("用户要手动确认表单"));
    assert_eq!(runtime.control_calls().len(), 1);
    assert_eq!(runtime.cleanup_calls(), vec![true]);
    assert!(runtime.stop_calls().is_empty());
}

#[test]
fn disconnect_control_stops_child_and_closes_tab() {
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::Immediate(Ok("run-disc".to_string())));
    runtime.push_tick(TickScript::Ok(running()));
    let (tx, rx) = mpsc::channel::<Value>();
    let sender = Arc::new(Mutex::new(Some(tx)));
    let mut progress = |_value: Value| {
        if let Some(sender) = sender.lock().unwrap().take() {
            drop(sender);
        }
    };
    let spec = test_spec("goal");
    let config = test_config();
    let error = run(&runtime, &rx, &mut progress, &config, &spec).expect_err("disconnect");
    assert!(error.contains("已停止"), "{error}");
    assert_eq!(runtime.stop_calls(), vec!["run-disc".to_string()]);
    assert_eq!(runtime.cleanup_calls(), vec![false]);
}

// ---------------------------------------------------------------------------
// Dispatch policy / role / owner binding
// ---------------------------------------------------------------------------

fn browser_request(goal: &str) -> DispatchRequest {
    test_spec(goal).dispatch_request()
}

#[test]
fn browser_dispatch_policy_binds_exact_host_request_and_rejects_other_shapes() {
    let goal = "SECRET_GOAL_TEXT_MUST_NOT_APPEAR_IN_POLICY 比较报价";
    let request = browser_request(goal);
    assert_eq!(request.mode, DispatchMode::Async);
    assert_eq!(request.agent, BROWSER_OPERATOR_AGENT);
    assert_eq!(request.label.as_deref(), Some("browser:task"));
    assert_eq!(request.timeout_ms, BROWSER_OPERATOR_TIMEOUT_MS);
    let source = subagent::policy_extension_source(&request).expect("policy source");
    assert!(source.contains(BROWSER_OPERATOR_AGENT), "{source}");
    assert!(source.contains("fixture/family/model-a:low"), "{source}");
    assert!(source.contains(&format!("\"timeoutMs\":{BROWSER_OPERATOR_TIMEOUT_MS}")), "{source}");
    assert!(source.contains("\"async\":true"), "{source}");
    assert!(source.contains("\"context\":\"fresh\""), "{source}");
    assert!(source.contains("browser:task"), "{source}");
    assert!(source.contains(&subagent::sha256_hex(goal.as_bytes())), "{source}");
    assert!(
        !source.contains("SECRET_GOAL_TEXT_MUST_NOT_APPEAR_IN_POLICY"),
        "policy must carry only the brief digest, never the goal text"
    );
    assert!(!source.contains("extensionBindings"), "{source}");
    assert!(
        source.contains("name !== \"subagent\"") && source.contains("return block("),
        "the dispatcher policy must allow only the single subagent tool call: {source}"
    );

    let expected = subagent::expected_tool_args(&request).expect("expected args");
    let object = expected.as_object().expect("object");
    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        ["agent", "async", "context", "label", "model", "task", "timeoutMs"]
    );
    assert_eq!(expected["agent"], json!(BROWSER_OPERATOR_AGENT));
    assert_eq!(expected["task"], json!(goal));
    assert_eq!(expected["async"], json!(true));
    assert_eq!(expected["context"], json!("fresh"));
    assert_eq!(expected["model"], json!("fixture/family/model-a:low"));
    assert_eq!(expected["label"], json!("browser:task"));
    assert_eq!(expected["timeoutMs"], json!(BROWSER_OPERATOR_TIMEOUT_MS));
    subagent::validate_tool_args_against_request(&expected, &request).expect("exact request");

    // Wrong agent, extra args, model, thinking, timeout, label, mode, digest, cwd.
    let mut cases = Vec::new();
    let mut wrong_agent = expected.clone();
    wrong_agent["agent"] = json!("scout");
    cases.push(wrong_agent);
    let mut extra = expected.clone();
    extra["cwd"] = json!("/tmp/forged");
    cases.push(extra);
    let mut script = expected.clone();
    script["script"] = json!("console.log(1)");
    cases.push(script);
    let mut wrong_model = expected.clone();
    wrong_model["model"] = json!("fixture/family/model-a:high");
    cases.push(wrong_model);
    let mut wrong_timeout = expected.clone();
    wrong_timeout["timeoutMs"] = json!(120_000);
    cases.push(wrong_timeout);
    let mut wrong_label = expected.clone();
    wrong_label["label"] = json!("other");
    cases.push(wrong_label);
    let mut sync_mode = expected.clone();
    sync_mode["async"] = json!(false);
    cases.push(sync_mode);
    let mut wrong_task = expected.clone();
    wrong_task["task"] = json!("different goal");
    cases.push(wrong_task);
    let mut wrong_context = expected.clone();
    wrong_context["context"] = json!("inherit");
    cases.push(wrong_context);
    let mut tools = expected.clone();
    tools["tools"] = json!(["browser", "bash"]);
    cases.push(tools);
    for bad in cases {
        assert!(
            subagent::validate_tool_args_against_request(&bad, &request).is_err(),
            "invalid call must be rejected: {bad}"
        );
    }
}

#[test]
fn dispatch_scope_keeps_browser_operator_out_of_generic_and_separates_owner_sessions() {
    assert_eq!(OWNER_SESSION, "superbot:main");
    assert_eq!(BROWSER_OWNER_SESSION, "superbot:browser");
    assert_ne!(DispatchScope::Generic.owner_session(), DispatchScope::Browser.owner_session());
    assert_eq!(
        DispatchScope::Generic.owner_session(),
        OWNER_SESSION
    );
    assert_eq!(
        DispatchScope::Browser.owner_session(),
        BROWSER_OWNER_SESSION
    );
    assert!(DispatchScope::Browser.allows_agent(BROWSER_OPERATOR_AGENT));
    assert!(!DispatchScope::Browser.allows_agent("scout"));
    assert!(!DispatchScope::Browser.allows_agent("reviewer"));
    assert!(!DispatchScope::Browser.allows_agent("worker"));
    assert!(!DispatchScope::Generic.allows_agent(BROWSER_OPERATOR_AGENT));
    assert!(DispatchScope::Generic.allows_agent("scout"));
    assert!(DispatchScope::Generic.allows_agent("reviewer"));
    assert!(!ALLOWED_DISPATCH_AGENTS.contains(&BROWSER_OPERATOR_AGENT));
}

#[test]
fn browser_dispatch_rejections_fail_before_any_process_or_gate_bypass() {
    let dir = scratch("dispatch-rejections");
    let (state, data) = native_gate_state(&dir);

    // Browser scope rejects every agent except browser-operator, sync mode and
    // missing labels before touching the gate/process.
    let mut request = browser_request("goal");
    request.agent = "scout".to_string();
    let error = subagent::dispatch_browser(&state, &request, None).expect_err("wrong agent");
    assert!(error.contains("browser-operator"), "{error}");

    let mut request = browser_request("goal");
    request.mode = DispatchMode::Sync;
    request.gate_open = true;
    let error = subagent::dispatch_browser(&state, &request, None).expect_err("sync refused");
    assert!(error.contains("async"), "{error}");

    let mut request = browser_request("goal");
    request.label = None;
    request.gate_open = true;
    let error = subagent::dispatch_browser(&state, &request, None).expect_err("missing label");
    assert!(error.contains("label"), "{error}");

    // Generic dispatch rejects browser-operator; generic allowlist stays readonly.
    let mut request = browser_request("goal");
    request.agent = BROWSER_OPERATOR_AGENT.to_string();
    request.mode = DispatchMode::Sync;
    let error = subagent::dispatch(&state, &request, None).expect_err("generic browser-role");
    assert!(error.contains("generic Anvi dispatch"), "{error}");

    // Model/thinking, brief, label and timeout validation all fail before gate.
    for bad_model in [
        "fixture/",
        "missing-model",
        "inherit",
        "fixture/family/model-a:low",
        "fixture/bad\nmodel",
    ] {
        let mut request = browser_request("goal");
        request.model = bad_model.to_string();
        let error = subagent::dispatch_browser(&state, &request, None)
            .expect_err("malformed browser model");
        assert!(
            error.contains("provider/id") || error.contains("inherit") || error.contains("thinking suffix"),
            "{bad_model:?}: {error}"
        );
    }

    let mut request = browser_request("goal");
    request.thinking = "medium".to_string();
    let error = subagent::dispatch_browser(&state, &request, None).expect_err("unsupported thinking");
    assert!(error.contains("thinking"), "{error}");
    let mut request = browser_request("goal");
    request.thinking = "turbo".to_string();
    let error = subagent::dispatch_browser(&state, &request, None).expect_err("invalid thinking");
    assert!(error.contains("thinking"), "{error}");

    let request = browser_request(&"x".repeat(subagent::MAX_BRIEF_CHARS + 1));
    let error = subagent::dispatch_browser(&state, &request, None).expect_err("oversize brief");
    assert!(error.contains("brief"), "{error}");

    let mut request = browser_request("goal");
    request.label = Some("bad\nlabel".to_string());
    let error = subagent::dispatch_browser(&state, &request, None).expect_err("control label");
    assert!(error.contains("label"), "{error}");

    let mut request = browser_request("goal");
    request.timeout_ms = 999;
    let error = subagent::dispatch_browser(&state, &request, None).expect_err("small timeout");
    assert!(error.contains("timeoutMs"), "{error}");

    // A host-selected browser model without an enabled catalog row passes
    // browser-scope validation and still fails closed on an explicit persisted
    // legacy switch before any process can start.
    write_mode(&data, SubagentRuntimeMode::Legacy).expect("legacy switch");
    let mut request = browser_request("goal");
    request.model = "magpie/auto/deepseek-v4.1-flash".to_string();
    request.provider = "magpie".to_string();
    request.model_id = "auto/deepseek-v4.1-flash".to_string();
    request.gate_open = false;
    let error = subagent::dispatch_browser(&state, &request, None).expect_err("legacy switch");
    assert!(
        error.contains("native") && error.contains("legacy"),
        "host-selected browser model must reach the gate and legacy-refuse: {error}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn browser_and_generic_dispatch_scope_keep_host_model_validation_separate() {
    let dir = scratch("scope-host-model");
    let (state, data) = native_gate_state(&dir);
    let host_model = "magpie/auto/deepseek-v4.1-flash";

    let validated = subagent::validate_host_browser_model(&state, host_model, "off")
        .expect("browser accepts host-selected model");
    assert_eq!(validated.full_id, host_model);
    assert_eq!(validated.provider, "magpie");
    assert_eq!(validated.model, "auto/deepseek-v4.1-flash");
    assert_eq!(validated.thinking, "off");

    let generic_error = subagent::validate_model_thinking(&state, host_model, "off")
        .expect_err("generic still requires enabled catalog row");
    assert!(
        generic_error.contains("unavailable") || generic_error.contains("catalog"),
        "{generic_error}"
    );

    // Generic dispatch rejects the same host-selected model before the gate.
    let mut generic = browser_request("goal");
    generic.mode = DispatchMode::Sync;
    generic.agent = "scout".to_string();
    generic.model = host_model.to_string();
    generic.provider = "magpie".to_string();
    generic.model_id = "auto/deepseek-v4.1-flash".to_string();
    generic.label = None;
    generic.gate_open = false;
    write_mode(&data, SubagentRuntimeMode::Legacy).expect("legacy switch");
    let error = subagent::dispatch(&state, &generic, None)
        .expect_err("generic host-selected model rejected");
    assert!(
        error.contains("unavailable") || error.contains("catalog"),
        "generic validation must reject before gate: {error}"
    );
    assert!(!error.contains("legacy"), "{error}");

    // Browser dispatch accepts the host-selected model up to the same legacy gate.
    let mut browser = browser_request("goal");
    browser.model = host_model.to_string();
    browser.provider = "magpie".to_string();
    browser.model_id = "auto/deepseek-v4.1-flash".to_string();
    browser.gate_open = false;
    let error = subagent::dispatch_browser(&state, &browser, None)
        .expect_err("browser host-selected model reaches legacy gate");
    assert!(error.contains("legacy"), "{error}");

    // Browser validation still enforces a matching enabled catalog row's ladder.
    let error = subagent::validate_host_browser_model(&state, "fixture/no-off", "off")
        .expect_err("catalog thinking ladder");
    assert!(error.contains("thinking"), "{error}");
    let error = subagent::validate_host_browser_model(&state, "fixture/family/model-a", "medium")
        .expect_err("catalog thinking ladder");
    assert!(error.contains("thinking"), "{error}");
    assert!(subagent::validate_host_browser_model(&state, "fixture/family/model-a", "low").is_ok());

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Host model resolution + preflight
// ---------------------------------------------------------------------------

fn catalog_entries(models: &[(&str, &[&str])]) -> Vec<ModelCatalogEntry> {
    models
        .iter()
        .map(|(full, levels)| {
            let (provider, id) = full
                .split_once('/')
                .map(|(provider, id)| (provider.to_string(), id.to_string()))
                .unwrap_or((String::new(), (*full).to_string()));
            ModelCatalogEntry {
                provider,
                id,
                thinking_levels: levels.iter().map(|level| (*level).to_string()).collect(),
            }
        })
        .collect()
}

fn empty_models() -> PiModelsConfig {
    PiModelsConfig::default()
}

#[test]
fn parse_pi_models_config_keeps_only_declared_ids_and_rejects_malformed_input() {
    let config = parse_pi_models_config(&json!({
        "providers": {
            "zeta": {
                "api": "openai-completions",
                "baseUrl": "http://127.0.0.1:1/v1",
                "apiKey": "sk-fixture-secret-never-log",
                "models": [
                    { "id": "m1", "name": "One", "input": ["text"] },
                    { "id": "m2" }
                ]
            },
            "alpha": {
                "models": [{ "id": "auto/deepseek-v4.1-flash", "name": "DeepSeek" }]
            }
        }
    }))
    .expect("parse models");
    assert_eq!(config.providers.len(), 2);
    assert_eq!(config.providers[0].id, "alpha");
    assert_eq!(config.providers[0].models, vec!["auto/deepseek-v4.1-flash"]);
    assert_eq!(config.providers[1].id, "zeta");
    assert_eq!(config.providers[1].models, vec!["m1", "m2"]);
    assert!(
        !format!("{config:?}").contains("sk-fixture-secret-never-log"),
        "credentials must never enter the parsed model config"
    );
    for empty in [json!({}), json!({"providers": {}}), json!({"providers": null}), Value::Null] {
        assert!(parse_pi_models_config(&empty).expect("empty models").providers.is_empty());
    }
    for bad in [
        json!("not object"),
        json!({"providers": []}),
        json!({"providers": {"bad": []}}),
        json!({"providers": {"bad": {"models": {}}}}),
        json!({"providers": {"bad": {"models": ["not object"]}}}),
        json!({"providers": {"bad": {"models": [{"name": "no id"}]}}}),
        json!({"providers": {"bad": {"models": [{"id": 7}]}}}),
        json!({"providers": {"bad\nprovider": {"models": []}}}),
        json!({"providers": {"bad": {"models": [{"id": "bad\nid"}]}}}),
        json!({"providers": {"bad": {"models": [{"id": ""}]}}}),
        json!({"providers": {"bad": {"models": [{"id": "x".repeat(201)}]}}}),
        json!({"providers": {"p".repeat(121): {"models": []}}}),
    ] {
        let error = parse_pi_models_config(&bad).expect_err("malformed models");
        assert!(!error.is_empty(), "{bad}");
        assert!(!error.contains("sk-fixture-secret-never-log"), "{error}");
    }
}

#[test]
fn host_model_resolution_matches_explicit_settings_and_catalog_rules() {
    let catalog = catalog_entries(DEFAULT_MODELS);
    let models = empty_models();
    let settings = parse_pi_default_settings(&json!({
        "defaultProvider": "fixture",
        "defaultModel": "family/model-a",
        "defaultThinkingLevel": "low"
    }))
    .expect("parse settings");
    assert_eq!(
        resolve_host_model_thinking(&settings, &models, &catalog, None).expect("resolve"),
        ("fixture/family/model-a".to_string(), "low".to_string())
    );

    // Explicit host-selected model is accepted even without an enabled catalog row.
    let settings = parse_pi_default_settings(&json!({
        "defaultProvider": "fixture",
        "defaultModel": "missing/model",
        "defaultThinkingLevel": "low"
    }))
    .expect("parse");
    assert_eq!(
        resolve_host_model_thinking(&settings, &models, &catalog, None)
            .expect("host-selected model"),
        ("fixture/missing/model".to_string(), "low".to_string())
    );

    // Already provider-prefixed defaultModel is normalized once, not doubled.
    let settings = parse_pi_default_settings(&json!({
        "defaultProvider": "fixture",
        "defaultModel": "fixture/family/model-b"
    }))
    .expect("parse");
    assert_eq!(
        resolve_host_model_thinking(&settings, &models, &catalog, None).expect("prefixed"),
        ("fixture/family/model-b".to_string(), "off".to_string())
    );

    // No defaultProvider, provider-qualified model.
    let settings = parse_pi_default_settings(&json!({
        "defaultModel": "fixture/family/model-b"
    }))
    .expect("parse");
    assert_eq!(
        resolve_host_model_thinking(&settings, &models, &catalog, None).expect("resolve full id"),
        ("fixture/family/model-b".to_string(), "off".to_string()),
        "missing defaultThinkingLevel matches Pi's default off"
    );

    // Unique model by bare id under provider.
    let settings = parse_pi_default_settings(&json!({
        "defaultProvider": "fixture",
        "defaultModel": "family/model-b",
        "defaultThinkingLevel": "high"
    }))
    .expect("parse");
    assert_eq!(
        resolve_host_model_thinking(&settings, &models, &catalog, None)
            .expect("resolve provider/id"),
        ("fixture/family/model-b".to_string(), "high".to_string())
    );

    // No defaultModel with one enabled catalog entry is unambiguous.
    let settings = parse_pi_default_settings(&json!({"defaultThinkingLevel": "low"})).expect("parse");
    let single = catalog_entries(&[("fixture/family/model-a", &["off", "low"])]);
    assert_eq!(
        resolve_host_model_thinking(&settings, &models, &single, None).expect("single catalog"),
        ("fixture/family/model-a".to_string(), "low".to_string())
    );
    // No defaultModel with multiple entries is ambiguous without a catalog default.
    assert!(resolve_host_model_thinking(&settings, &models, &catalog, None).is_err());
    // The enabled catalog default resolves the same ambiguous list.
    assert_eq!(
        resolve_host_model_thinking(&settings, &models, &catalog, Some("fixture/family/model-b"))
            .expect("catalog default"),
        ("fixture/family/model-b".to_string(), "low".to_string())
    );

    // Empty / unsupported thinking / ambiguous id / unsupported catalog level fail closed.
    let empty = parse_pi_default_settings(&json!({})).expect("empty");
    assert!(resolve_host_model_thinking(&empty, &models, &[], None).is_err());

    let settings = parse_pi_default_settings(&json!({
        "defaultProvider": "fixture",
        "defaultModel": "family/model-a",
        "defaultThinkingLevel": "medium"
    }))
    .expect("parse");
    let error = resolve_host_model_thinking(&settings, &models, &catalog, None)
        .expect_err("unsupported");
    assert!(error.contains("ThinkingLevel") || error.contains("thinking"), "{error}");

    let settings = parse_pi_default_settings(&json!({
        "defaultProvider": "fixture",
        "defaultModel": "no-off",
        "defaultThinkingLevel": "off"
    }))
    .expect("parse");
    assert!(resolve_host_model_thinking(&settings, &models, &catalog, None).is_err());

    let settings = parse_pi_default_settings(&json!({
        "defaultProvider": "fixture",
        "defaultModel": "family/model-a",
        "defaultThinkingLevel": "turbo"
    }))
    .expect("parse");
    assert!(resolve_host_model_thinking(&settings, &models, &catalog, None).is_err());

    // Same bare id across two providers is ambiguous without a provider.
    let settings = parse_pi_default_settings(&json!({
        "defaultModel": "shared/model",
        "defaultThinkingLevel": "low"
    }))
    .expect("parse");
    let error = resolve_host_model_thinking(&settings, &models, &catalog, None)
        .expect_err("ambiguous id");
    assert!(error.contains("ambiguous"), "{error}");

    // Settings parser rejects non-objects, wrong types, control chars and oversize.
    for bad in [
        json!("not object"),
        json!({"defaultModel": 7}),
        json!({"defaultProvider": []}),
        json!({"defaultModel": "bad\nmodel"}),
        json!({"defaultModel": "x".repeat(201)}),
    ] {
        assert!(parse_pi_default_settings(&bad).is_err(), "bad settings: {bad}");
    }
}

#[test]
fn host_model_resolution_uses_pi_models_json_like_superbot_default() {
    let catalog = catalog_entries(DEFAULT_MODELS);
    let magpie_models = parse_pi_models_config(&json!({
        "providers": {
            "magpie": {
                "apiKey": "sk-fixture-secret-never-log",
                "models": [
                    { "id": "auto/deepseek-v4.1-flash", "name": "DeepSeek" },
                    { "id": "auto/other" }
                ]
            }
        }
    }))
    .expect("models");

    // User regression: only defaultProvider in settings plus custom provider in
    // models.json resolves the same effective model Pi starts for the main Bot,
    // with empty or multiple-unrelated catalog rows and no extra model config.
    let settings = parse_pi_default_settings(&json!({"defaultProvider": "magpie"})).expect("parse");
    assert_eq!(
        resolve_host_model_thinking(&settings, &magpie_models, &[], None)
            .expect("empty catalog"),
        ("magpie/auto/deepseek-v4.1-flash".to_string(), "off".to_string())
    );
    assert_eq!(
        resolve_host_model_thinking(&settings, &magpie_models, &catalog, None)
            .expect("unrelated catalog"),
        ("magpie/auto/deepseek-v4.1-flash".to_string(), "off".to_string())
    );

    // No explicit settings at all: models.json still supplies Pi's first model.
    let settings = parse_pi_default_settings(&json!({})).expect("parse");
    assert_eq!(
        resolve_host_model_thinking(&settings, &magpie_models, &catalog, None)
            .expect("models first"),
        ("magpie/auto/deepseek-v4.1-flash".to_string(), "off".to_string())
    );

    // Multiple declared providers without defaults choose deterministically:
    // first provider id lexicographically, then its first declared model.
    let multi = parse_pi_models_config(&json!({
        "providers": {
            "zeta": { "models": [{ "id": "z/2" }, { "id": "z/1" }] },
            "alpha": { "models": [{ "id": "a/2" }, { "id": "a/1" }] }
        }
    }))
    .expect("multi");
    assert_eq!(
        resolve_host_model_thinking(&settings, &multi, &catalog, None).expect("multi"),
        ("alpha/a/2".to_string(), "off".to_string())
    );
    let settings = parse_pi_default_settings(&json!({"defaultProvider": "zeta"})).expect("parse");
    assert_eq!(
        resolve_host_model_thinking(&settings, &multi, &catalog, None).expect("named provider"),
        ("zeta/z/2".to_string(), "off".to_string())
    );

    // Explicit defaultProvider+defaultModel wins over models.json/catalog.
    let settings = parse_pi_default_settings(&json!({
        "defaultProvider": "fixture",
        "defaultModel": "family/model-b",
        "defaultThinkingLevel": "high"
    }))
    .expect("parse");
    assert_eq!(
        resolve_host_model_thinking(&settings, &magpie_models, &catalog, None)
            .expect("explicit wins"),
        ("fixture/family/model-b".to_string(), "high".to_string())
    );

    // defaultModel without provider resolves uniquely from models.json, bare or prefixed.
    for model in ["auto/deepseek-v4.1-flash", "magpie/auto/deepseek-v4.1-flash"] {
        let settings = parse_pi_default_settings(&json!({"defaultModel": model})).expect("parse");
        assert_eq!(
            resolve_host_model_thinking(&settings, &magpie_models, &[], None)
                .expect("named model"),
            ("magpie/auto/deepseek-v4.1-flash".to_string(), "off".to_string())
        );
    }
    let ambiguous_models = parse_pi_models_config(&json!({
        "providers": {
            "alpha": { "models": [{ "id": "shared/model" }] },
            "beta": { "models": [{ "id": "shared/model" }] }
        }
    }))
    .expect("ambiguous models");
    let settings = parse_pi_default_settings(&json!({"defaultModel": "shared/model"})).expect("parse");
    let error = resolve_host_model_thinking(&settings, &ambiguous_models, &[], None)
        .expect_err("ambiguous models id");
    assert!(error.contains("ambiguous"), "{error}");
    // A provider-qualified reference picks its exact provider without ambiguity.
    let settings = parse_pi_default_settings(&json!({"defaultModel": "beta/shared/model"}))
        .expect("parse");
    assert_eq!(
        resolve_host_model_thinking(&settings, &ambiguous_models, &[], None)
            .expect("qualified"),
        ("beta/shared/model".to_string(), "off".to_string())
    );

    // Thinking defaults off, accepts a valid explicit host level without a catalog
    // row, and an unresolvable model/provider fails with an actionable message.
    let settings = parse_pi_default_settings(&json!({"defaultThinkingLevel": "medium"})).expect("parse");
    assert_eq!(
        resolve_host_model_thinking(&settings, &magpie_models, &[], None).expect("host thinking"),
        ("magpie/auto/deepseek-v4.1-flash".to_string(), "medium".to_string())
    );
    let settings = parse_pi_default_settings(&json!({"defaultModel": "unknown/model"})).expect("parse");
    let error = resolve_host_model_thinking(&settings, &magpie_models, &[], None)
        .expect_err("unresolvable model");
    assert!(error.contains("default model") && error.contains("provider"), "{error}");
    let settings = parse_pi_default_settings(&json!({"defaultProvider": "unknown"})).expect("parse");
    let error = resolve_host_model_thinking(&settings, &magpie_models, &[], None)
        .expect_err("unresolvable provider");
    assert!(error.contains("unknown") || error.contains("defaultModel"), "{error}");
}

#[test]
fn host_model_resolution_chooses_provider_qualified_catalog_match_on_duplicates() {
    let catalog = vec![
        ModelCatalogEntry {
            provider: String::new(),
            id: "fixture/family/model-a".to_string(),
            thinking_levels: vec!["off".to_string(), "low".to_string()],
        },
        ModelCatalogEntry {
            provider: "fixture".to_string(),
            id: "family/model-a".to_string(),
            thinking_levels: vec!["off".to_string(), "low".to_string()],
        },
        ModelCatalogEntry {
            provider: "fixture".to_string(),
            id: "family/model-a".to_string(),
            thinking_levels: vec!["off".to_string(), "low".to_string()],
        },
    ];
    let models = empty_models();
    let settings = parse_pi_default_settings(&json!({
        "defaultModel": "fixture/family/model-a",
        "defaultThinkingLevel": "low"
    }))
    .expect("parse");
    assert_eq!(
        resolve_host_model_thinking(&settings, &models, &catalog, None).expect("qualified"),
        ("fixture/family/model-a".to_string(), "low".to_string())
    );
    let settings = parse_pi_default_settings(&json!({
        "defaultProvider": "fixture",
        "defaultModel": "family/model-a"
    }))
    .expect("parse");
    assert_eq!(
        resolve_host_model_thinking(&settings, &models, &catalog, None).expect("provider/id"),
        ("fixture/family/model-a".to_string(), "off".to_string())
    );
}

#[test]
fn preflight_native_browser_requires_gate_policy_bundle_and_settings() {
    let dir = scratch("preflight");
    let (state, data) = native_gate_state(&dir);
    let goal = "查报价";

    // The gate-open seam never bypasses platform/switch/policy validation:
    // an explicit legacy switch still fails closed.
    write_mode(&data, SubagentRuntimeMode::Legacy).expect("legacy");
    let error = super::native::preflight_native_browser(&state, false, goal)
        .expect_err("legacy switch must fail closed even through seam");
    assert!(error.contains("legacy"), "{error}");
    write_mode(&data, SubagentRuntimeMode::Native).expect("native");

    // Missing settings with multiple catalog models fails closed (ambiguous).
    let error = super::native::preflight_native_browser(&state, true, goal)
        .expect_err("missing default model");
    assert!(
        error.contains("defaultModel") || error.contains("ambiguous") || error.contains("settings"),
        "{error}"
    );

    // Configured local Pi default model/thinking resolves to an exact bound spec.
    write_settings(
        &dir,
        json!({
            "defaultProvider": "fixture",
            "defaultModel": "family/model-a",
            "defaultThinkingLevel": "low"
        }),
    );
    let spec = super::native::preflight_native_browser(&state, true, goal).expect("preflight");
    assert_eq!(spec.agent, BROWSER_OPERATOR_AGENT);
    assert_eq!(spec.brief, goal);
    assert_eq!(spec.model, "fixture/family/model-a");
    assert_eq!(spec.provider, "fixture");
    assert_eq!(spec.model_id, "family/model-a");
    assert_eq!(spec.thinking, "low");
    assert_eq!(spec.label, BROWSER_TASK_LABEL);
    assert_eq!(spec.timeout_ms, BROWSER_OPERATOR_TIMEOUT_MS);
    assert!(spec.gate_open);

    // Legacy native switch fails closed even with gate_open seam.
    write_mode(&data, SubagentRuntimeMode::Legacy).expect("legacy");
    let error = super::native::preflight_native_browser(&state, true, goal)
        .expect_err("legacy switch");
    assert!(error.contains("native") || error.contains("legacy"), "{error}");
    write_mode(&data, SubagentRuntimeMode::Native).expect("native");

    // Unsupported default thinking fails closed.
    write_settings(
        &dir,
        json!({
            "defaultProvider": "fixture",
            "defaultModel": "family/model-a",
            "defaultThinkingLevel": "medium"
        }),
    );
    let error = super::native::preflight_native_browser(&state, true, goal)
        .expect_err("unsupported thinking");
    assert!(error.contains("ThinkingLevel") || error.contains("thinking"), "{error}");

    // Brief must stay bounded.
    let error = super::native::preflight_native_browser(&state, true, &"x".repeat(4001))
        .expect_err("oversize goal");
    assert!(error.contains("brief"), "{error}");

    // Symlinked local settings are refused, not followed.
    #[cfg(unix)]
    {
        let agent = dir.join("pi-agent");
        let outside = dir.join("outside-settings.json");
        std::fs::write(
            &outside,
            br#"{"defaultProvider":"fixture","defaultModel":"family/model-a","defaultThinkingLevel":"low"}"#,
        )
        .expect("outside");
        let _ = std::fs::remove_file(agent.join("settings.json"));
        std::os::unix::fs::symlink(&outside, agent.join("settings.json")).expect("symlink");
        let error = super::native::preflight_native_browser(&state, true, goal)
            .expect_err("symlink settings");
        assert!(error.contains("symlink"), "{error}");
    }

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn preflight_native_browser_reuses_superbot_default_model_without_extra_config() {
    let dir = scratch("preflight-host-model");
    let data = dir.join("data");
    std::fs::create_dir_all(&data).expect("data");
    let catalog = dir.join("catalog.sqlite");
    seed_catalog(&catalog, &[]);
    let state = SessionState::new(
        data.join("sessions.sqlite"),
        data.join("state"),
        catalog.clone(),
    );
    state.set_pi(&Ok(fake_bundle(&dir)));
    write_mode(&data, SubagentRuntimeMode::Native).expect("native");
    let goal = "比较报价";

    write_settings(&dir, json!({"defaultProvider": "magpie"}));
    write_models(
        &dir,
        json!({
            "providers": {
                "magpie": {
                    "api": "openai-completions",
                    "baseUrl": "http://127.0.0.1:3425/v1",
                    "apiKey": "sk-fixture-secret-never-log",
                    "models": [
                        { "id": "auto/deepseek-v4.1-flash", "name": "DeepSeek", "input": ["text"] },
                        { "id": "auto/other" }
                    ]
                }
            }
        }),
    );

    let spec = super::native::preflight_native_browser(&state, true, goal)
        .expect("models.json default resolves with empty catalog");
    assert_eq!(spec.model, "magpie/auto/deepseek-v4.1-flash");
    assert_eq!(spec.provider, "magpie");
    assert_eq!(spec.model_id, "auto/deepseek-v4.1-flash");
    assert_eq!(spec.thinking, "off");
    assert_eq!(spec.agent, BROWSER_OPERATOR_AGENT);
    assert_eq!(spec.label, BROWSER_TASK_LABEL);

    // Multiple unrelated enabled catalog rows still resolve the same Pi default.
    seed_catalog(&catalog, DEFAULT_MODELS);
    let spec = super::native::preflight_native_browser(&state, true, goal)
        .expect("models.json default wins over unrelated catalog");
    assert_eq!(spec.model, "magpie/auto/deepseek-v4.1-flash");
    assert_eq!(spec.thinking, "off");

    // No settings defaults still resolves the first Pi models.json model.
    write_settings(&dir, json!({}));
    let spec = super::native::preflight_native_browser(&state, true, goal)
        .expect("models.json first model");
    assert_eq!(spec.model, "magpie/auto/deepseek-v4.1-flash");

    // Browser-scope validation accepts the host-selected model without a catalog row;
    // generic scope keeps the strict enabled-catalog requirement.
    let validated = subagent::validate_host_browser_model(
        &state,
        "magpie/auto/deepseek-v4.1-flash",
        "off",
    )
    .expect("browser accepts host-selected model");
    assert_eq!(validated.full_id, "magpie/auto/deepseek-v4.1-flash");
    assert_eq!(validated.provider, "magpie");
    assert_eq!(validated.model, "auto/deepseek-v4.1-flash");
    assert_eq!(validated.thinking, "off");
    let strict_error = subagent::validate_model_thinking(
        &state,
        "magpie/auto/deepseek-v4.1-flash",
        "off",
    )
    .expect_err("generic scope keeps strict catalog validation");
    assert!(
        strict_error.contains("unavailable") || strict_error.contains("catalog"),
        "{strict_error}"
    );

    // With Pi models.json and settings absent, the enabled catalog default is the
    // same fallback the main Bot's runtime would resolve from the host catalog.
    let _ = std::fs::remove_file(dir.join("pi-agent/models.json"));
    let mut store = CatalogStore::open(&catalog).expect("open catalog");
    store
        .set_default_model("pi", "fixture/family/model-b")
        .expect("set default");
    let spec = super::native::preflight_native_browser(&state, true, goal)
        .expect("catalog default fallback");
    assert_eq!(spec.model, "fixture/family/model-b");
    assert_eq!(spec.provider, "fixture");
    assert_eq!(spec.model_id, "family/model-b");
    assert_eq!(spec.thinking, "off");

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn preflight_native_browser_rejects_invalid_or_unsafe_pi_models() {
    let dir = scratch("preflight-models-invalid");
    let (state, _data) = native_gate_state(&dir);
    let goal = "查报价";
    write_settings(&dir, json!({}));

    write_models(&dir, json!("not object"));
    let error = super::native::preflight_native_browser(&state, true, goal)
        .expect_err("malformed models root");
    assert!(error.contains("models.json"), "{error}");

    write_models(
        &dir,
        json!({
            "providers": {
                "magpie": {
                    "apiKey": "sk-fixture-secret-never-log",
                    "models": [{ "id": "bad\nmodel" }]
                }
            }
        }),
    );
    let error = super::native::preflight_native_browser(&state, true, goal)
        .expect_err("control model id");
    assert!(error.contains("printable"), "{error}");
    assert!(!error.contains("sk-fixture-secret-never-log"), "{error}");

    write_models(&dir, json!({"providers": {"magpie": {"models": {}}}}));
    let error = super::native::preflight_native_browser(&state, true, goal)
        .expect_err("malformed models entry");
    assert!(error.contains("models must be an array"), "{error}");

    let models_path = dir.join("pi-agent/models.json");
    #[cfg(unix)]
    {
        let outside = dir.join("outside-models.json");
        std::fs::write(
            &outside,
            br#"{"providers":{"magpie":{"models":[{"id":"auto/deepseek-v4.1-flash"}]}}}"#,
        )
        .expect("outside");
        let _ = std::fs::remove_file(&models_path);
        std::os::unix::fs::symlink(&outside, &models_path).expect("symlink");
        let error = super::native::preflight_native_browser(&state, true, goal)
            .expect_err("symlink models");
        assert!(error.contains("symlink"), "{error}");
        let _ = std::fs::remove_file(&models_path);
    }
    let file = std::fs::File::create(&models_path).expect("oversize models");
    file.set_len((8 << 20) + 1).expect("sparse oversize");
    let error = super::native::preflight_native_browser(&state, true, goal)
        .expect_err("oversize models");
    assert!(error.contains("byte bound"), "{error}");

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// PI-04 owner isolation, restart, app exit, stale cleanup
// ---------------------------------------------------------------------------

fn async_dir_for(data: &Path, run_id: &str) -> PathBuf {
    let (roots, _) = roots(data).expect("roots");
    PathBuf::from(roots.temp_dir)
        .join("pi-subagents-uid-501")
        .join("async-subagent-runs")
        .join(run_id)
}

fn browser_draft(data: &Path, run_id: &str) -> anvil_session::native_lifecycle::NativeRunDraft {
    let async_dir = async_dir_for(data, run_id);
    std::fs::create_dir_all(&async_dir).expect("async dir");
    anvil_session::native_lifecycle::NativeRunDraft {
        run_id: run_id.to_string(),
        owner_session: BROWSER_OWNER_SESSION.to_string(),
        mode: NativeRunMode::Async,
        operation: NativeRunOperation::Single,
        agents: vec![BROWSER_OPERATOR_AGENT.to_string()],
        requested_model: Some("fixture/family/model-a".to_string()),
        requested_thinking: Some("low".to_string()),
        requested_timeout_ms: Some(BROWSER_OPERATOR_TIMEOUT_MS),
        cwd: "/tmp/browser-fixture".to_string(),
        label: Some(BROWSER_TASK_LABEL.to_string()),
        task_digest: Some(subagent::sha256_hex(b"fixture goal")),
        async_dir: Some(async_dir.to_string_lossy().into_owned()),
        parent: None,
        created_at_ms: now_unix_ms(),
        host_deadline_cap_ms: None,
    }
}

fn write_status(data: &Path, run_id: &str, state: &str) {
    let dir = async_dir_for(data, run_id);
    std::fs::create_dir_all(&dir).expect("async dir");
    std::fs::write(
        dir.join("status.json"),
        serde_json::to_vec(&json!({
            "runId": run_id,
            "state": state,
            "lifecycleArtifactVersion": 3,
            "mode": "single",
            "pid": 43001,
            "startedAt": 1_790_000_000_000u64,
            "endedAt": 1_790_000_003_000u64,
            "steps": [{
                "agent": BROWSER_OPERATOR_AGENT,
                "exitCode": if state == "complete" { 0 } else { 1 },
                "status": if state == "complete" { "complete" } else { "failed" }
            }],
            "processTerminal": { "version": 1, "runId": run_id, "state": "observed" }
        }))
        .unwrap(),
    )
    .expect("status");
}

fn write_result(data: &Path, run_id: &str, structured: Value) {
    let async_dir = async_dir_for(data, run_id);
    let base = async_dir.parent().and_then(Path::parent).expect("base");
    let results = base.join("async-subagent-results");
    std::fs::create_dir_all(&results).expect("results dir");
    std::fs::write(
        results.join(format!("{run_id}.json")),
        serde_json::to_vec(&json!({
            "id": run_id,
            "state": "complete",
            "success": true,
            "mode": "single",
            "results": [{
                "agent": BROWSER_OPERATOR_AGENT,
                "exitCode": 0,
                "success": true,
                "structuredOutput": structured
            }]
        }))
        .unwrap(),
    )
    .expect("result");
}

fn policy_data(dir: &Path) -> (SessionState, PathBuf) {
    let data = dir.join("data");
    std::fs::create_dir_all(&data).expect("data");
    let catalog = dir.join("catalog.sqlite");
    seed_catalog(&catalog, DEFAULT_MODELS);
    write_mode(&data, SubagentRuntimeMode::Native).expect("native switch");
    prepare_native_state(&data).expect("native state");
    let state = SessionState::new(data.join("sessions.sqlite"), data.join("state"), catalog);
    (state, data)
}

#[test]
fn browser_owner_binding_is_isolated_from_generic_tick_and_observes_terminal() {
    let dir = scratch("owner-isolation");
    let (state, data) = policy_data(&dir);
    let run_id = "00000000-0000-4000-8000-000000000301";
    let binding = create_binding(&data, &browser_draft(&data, run_id)).expect("browser binding");
    write_status(&data, run_id, "complete");
    write_result(
        &data,
        run_id,
        json!({"outcome": "handoff", "summary": "needs user"}),
    );

    // Generic observer tick for the same run id must not claim or deliver a
    // browser-owner wake/terminal outcome.
    let generic = subagent::tick(&state, run_id).expect("generic tick");
    assert!(!generic.terminal, "generic tick must ignore browser binding");
    assert!(!generic.delivered);
    assert!(
        binding.owner_session == BROWSER_OWNER_SESSION,
        "browser dispatch owns its own binding session"
    );

    // Browser observer tick sees the authoritative terminal state and result.
    let tick = subagent::tick_browser(&state, run_id).expect("browser tick");
    assert!(tick.terminal);
    assert_eq!(tick.state, NativeRunState::Completed);
    let binding = load_binding(&data, run_id).expect("load binding");
    assert_eq!(binding.owner_session, BROWSER_OWNER_SESSION);
    assert_eq!(binding.state, NativeRunState::Completed);
    let result = anvil_session::native_lifecycle::read_native_result_data(&data, &binding)
        .expect("result data")
        .expect("present");
    assert_eq!(result.success, Some(true));
    assert_eq!(
        result.structured.expect("structured").outcome,
        StructuredOutcome::Handoff
    );

    // A second generic tick still cannot turn the browser binding into a
    // generic delivery/terminal outcome.
    let generic_again = subagent::tick(&state, run_id).expect("generic tick again");
    assert!(!generic_again.terminal);
    assert!(!generic_again.delivered);

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn restart_reconciles_browser_binding_as_interrupted_without_replay() {
    let dir = scratch("restart-browser");
    let (state, data) = policy_data(&dir);
    let run_id = "00000000-0000-4000-8000-000000000302";
    let mut binding = create_binding(&data, &browser_draft(&data, run_id)).expect("binding");
    binding.state = NativeRunState::Running;
    save_binding(&data, &binding).expect("running binding");
    // A status artifact from the crashed process must not cause replay/resume.
    write_status(&data, run_id, "running");

    let report = reconcile_after_restart(&data, now_unix_ms()).expect("reconcile");
    assert!(report.interrupted.contains(&run_id.to_string()), "{report:?}");
    assert!(report.config_auto_resume_false);
    assert!(report.auto_resume_blocked);
    let binding = load_binding(&data, run_id).expect("load");
    assert_eq!(binding.state, NativeRunState::Interrupted);
    assert!(binding.requires_user_action);
    assert!(
        binding
            .state_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("host-restart") && reason.contains("never auto")),
        "{:?}",
        binding.state_reason
    );

    // Second reconcile is idempotent: interrupted binding stays terminal.
    let second = reconcile_after_restart(&data, now_unix_ms()).expect("reconcile twice");
    assert!(second.interrupted.is_empty(), "{second:?}");
    assert!(second.left_terminal.contains(&run_id.to_string()), "{second:?}");

    // Browser tick reports interrupted terminal, generic tick never claims it,
    // and the PI-04 tick produces no auto-delivery wake for the interrupted run.
    let tick = subagent::tick_browser(&state, run_id).expect("tick after restart");
    assert!(tick.terminal);
    assert_eq!(tick.state, NativeRunState::Interrupted);
    let generic = subagent::tick(&state, run_id).expect("generic tick");
    assert!(!generic.terminal);
    assert!(!generic.delivered);
    let pi_tick = anvil_session::native_lifecycle::tick_session_lifecycle(
        &data,
        BROWSER_OWNER_SESSION,
        now_unix_ms(),
        true,
        Duration::from_millis(DEFAULT_TERMINATION_GRACE_MS),
    )
    .expect("lifecycle tick");
    assert!(pi_tick.wakes.is_empty(), "interrupted run must not auto-wake");
    assert!(pi_tick.errors.is_empty(), "{:?}", pi_tick.errors);

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn app_exit_shutdown_reaps_browser_owner_runner_and_marks_interrupted() {
    let dir = scratch("app-exit");
    let (_state, data) = policy_data(&dir);
    let run_id = "00000000-0000-4000-8000-000000000303";
    let mut binding = create_binding(&data, &browser_draft(&data, run_id)).expect("binding");
    let row = ProcessRow {
        pid: 4_000_000,
        ppid: 1,
        pgid: 1,
        start_time: "Thu Jan  1 00:00:00 1970".to_string(),
        command: format!(
            "node subagent-runner-bootstrap {} --run {run_id}",
            runner_command_token(run_id)
        ),
    };
    bind_runner_identity(&data, &mut binding, &[row], now_unix_ms()).expect("bind runner");
    assert!(binding.runner.is_some(), "runner identity bound");

    // The shared app-exit shutdown (called by Tauri RunEvent::Exit) covers the
    // browser owner binding through the same owned-run registry. The synthetic
    // runner is not a live process, so it is reported already_gone and the
    // binding is marked interrupted (never auto-resumed).
    let report = shutdown_owned_runs_for(
        &data,
        now_unix_ms(),
        Duration::from_millis(DEFAULT_TERMINATION_GRACE_MS),
    );
    assert!(
        report.already_gone.contains(&run_id.to_string()),
        "{report:?}"
    );
    assert!(report.failed.is_empty(), "{report:?}");
    assert!(report.residual_pids.is_empty(), "{report:?}");
    let binding = load_binding(&data, run_id).expect("load");
    assert_eq!(binding.state, NativeRunState::Interrupted);
    assert!(binding.requires_user_action);
    assert!(
        binding
            .state_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("host-exit cleanup")),
        "{:?}",
        binding.state_reason
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stale_generated_browser_operator_files_are_cleaned_before_prepare() {
    let dir = scratch("stale-cleanup");
    let data = dir.join("data");
    let agent_root = data.join("pi-subagents").join("agent");
    let stale = [
        agent_root.join("agents/browser-operator.md"),
        agent_root.join("extensions/superbot-browser/extension.mjs"),
        agent_root.join("extensions/superbot-browser/binding.json"),
    ];
    for path in &stale {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"stale fixture").unwrap();
    }
    let foreign_agent = agent_root.join("agents/scout.md");
    let foreign_extension = agent_root.join("extensions/other/extension.mjs");
    std::fs::write(&foreign_agent, b"foreign agent").unwrap();
    std::fs::create_dir_all(foreign_extension.parent().unwrap()).unwrap();
    std::fs::write(&foreign_extension, b"foreign extension").unwrap();

    cleanup_stale_data(&data).expect("cleanup stale");
    for path in &stale {
        assert!(!path.exists(), "stale owned file must be removed: {}", path.display());
    }
    assert_eq!(std::fs::read(&foreign_agent).unwrap(), b"foreign agent");
    assert_eq!(std::fs::read(&foreign_extension).unwrap(), b"foreign extension");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn native_browser_startup_reconciles_restart_and_cleans_stale_files_without_auto_reopen() {
    let dir = scratch("startup-reconcile-cleanup");
    let (state, data) = policy_data(&dir);
    let agent_root = data.join("pi-subagents").join("agent");
    let stale = [
        agent_root.join("agents/browser-operator.md"),
        agent_root.join("extensions/superbot-browser/extension.mjs"),
        agent_root.join("extensions/superbot-browser/binding.json"),
    ];
    for path in &stale {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"stale fixture").unwrap();
    }
    let foreign = agent_root.join("agents/scout.md");
    std::fs::write(&foreign, b"foreign agent").unwrap();

    let run_id = "00000000-0000-4000-8000-000000000304";
    let mut binding = create_binding(&data, &browser_draft(&data, run_id)).expect("binding");
    binding.state = NativeRunState::Running;
    save_binding(&data, &binding).expect("running binding");
    write_status(&data, run_id, "running");

    // Next native browser startup order: reconcile stale binding, clean owned
    // generated files only. Foreign files are preserved and nothing reopens a
    // tab/profile, resumes or replays the old run.
    let report = reconcile_after_restart(&data, now_unix_ms()).expect("reconcile");
    assert!(report.interrupted.contains(&run_id.to_string()), "{report:?}");
    assert!(report.auto_resume_blocked);
    cleanup_stale_data(&data).expect("cleanup stale");
    for path in &stale {
        assert!(!path.exists(), "stale owned file must be removed: {}", path.display());
    }
    assert_eq!(std::fs::read(&foreign).unwrap(), b"foreign agent");

    let binding = load_binding(&data, run_id).expect("binding");
    assert_eq!(binding.state, NativeRunState::Interrupted);
    assert!(binding.requires_user_action);
    assert_eq!(list_bindings(&data).expect("bindings").len(), 1, "no new binding/tab opened");
    let tick = subagent::tick_browser(&state, run_id).expect("tick");
    assert!(tick.terminal);
    assert_eq!(tick.state, NativeRunState::Interrupted);
    let generic = subagent::tick(&state, run_id).expect("generic tick");
    assert!(!generic.terminal);
    assert!(!generic.delivered);
    let lifecycle = anvil_session::native_lifecycle::tick_session_lifecycle(
        &data,
        BROWSER_OWNER_SESSION,
        now_unix_ms(),
        true,
        Duration::from_millis(DEFAULT_TERMINATION_GRACE_MS),
    )
    .expect("lifecycle tick");
    assert!(lifecycle.wakes.is_empty(), "interrupted run must not wake");
    assert!(
        !async_dir_for(&data, run_id).join("control").exists(),
        "no control/resume files may be written without an explicit user action"
    );

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn native_flow_saved_credential_login_success_completes_without_credential_card() {
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::Immediate(Ok("run-saved-ok".to_string())));
    runtime.push_tick(TickScript::Ok(running()));
    runtime.push_tick(TickScript::Ok(completed(None)));
    runtime.set_result_data(Ok(Some(done_data("已使用已保存凭证登录并读取页面"))));
    let operator = runtime.operator();
    operator.lock().unwrap().progress = Some(OperatorProgress {
        method: "snapshot".to_string(),
        ok: true,
        title: "控制台".to_string(),
        url: "https://accounts.example.test/home".to_string(),
        steps: 1,
        notice: Some("已使用已保存凭证登录".to_string()),
    });

    let (_tx, rx) = mpsc::channel::<Value>();
    let progress_values = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&progress_values);
    let mut progress = |value: Value| captured.lock().unwrap().push(value);
    let spec = test_spec("登录后读取控制台");
    let config = test_config();
    let result = run(&runtime, &rx, &mut progress, &config, &spec).expect("saved login done");

    assert_eq!(result["summary"], json!("已使用已保存凭证登录并读取页面"));
    assert!(result.get("handoff").is_none(), "{result}");
    assert!(result.get("credentialRequest").is_none(), "no credential card on success");
    assert_eq!(result["tabId"], json!("tab-owned-1"));
    assert_eq!(
        runtime.cleanup_calls(),
        vec![true],
        "completed task keeps owned tab open"
    );
    assert!(runtime.stop_calls().is_empty(), "completed run needs no stop");
    assert_eq!(runtime.tick_calls(), 2);
    let values = progress_values.lock().unwrap().clone();
    let serialized = serde_json::to_string(&values).unwrap();
    assert!(
        values.iter().any(|value| value["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("已使用已保存凭证登录"))),
        "safe saved-login progress notice expected: {values:?}"
    );
    assert!(!serialized.contains("credentialRequest"), "{serialized}");
    assert!(!serialized.contains("SYNTHETIC-PASSWORD"), "{serialized}");
}

#[test]
fn native_flow_failed_saved_credential_reuse_hands_off_keeps_tab_without_card() {
    let reason = "已保存凭证自动填写失败，未提交登录；已保存凭证仍安全保存，页面已保留供接管，无需重新输入同一账号密码";
    let runtime = FakeRuntime::new();
    runtime.push_launch(LaunchScript::Immediate(Ok("run-saved-fail".to_string())));
    runtime.push_tick(TickScript::RunningAndForceHandoff {
        reason: reason.to_string(),
        credential: None,
    });
    runtime.push_tick(TickScript::Ok(completed(None)));
    runtime.set_result_data(Ok(Some(done_data("should not be used"))));
    {
        let operator = runtime.operator();
        let mut state = operator.lock().unwrap();
        state.saved_credential_present = true;
        state.credential_update = Some(credential_request());
    }

    let (_tx, rx) = mpsc::channel::<Value>();
    let mut progress = |_value: Value| {};
    let spec = test_spec("登录后读取控制台");
    let config = test_config();
    let result = run(&runtime, &rx, &mut progress, &config, &spec).expect("saved login handoff");

    assert_eq!(result["handoff"], json!(true));
    assert_eq!(result["summary"], json!(reason));
    assert!(
        result.get("credentialRequest").is_none(),
        "saved credential handoff must not attach a card: {result}"
    );
    assert_eq!(runtime.cleanup_calls(), vec![true], "keep owned tab open");
    assert_eq!(runtime.stop_calls(), vec!["run-saved-fail".to_string()]);
    assert_eq!(runtime.tick_calls(), 1, "forced handoff stops before another tick");
    let serialized = serde_json::to_string(&result).unwrap();
    assert!(!serialized.contains("SYNTHETIC"), "{serialized}");
}

#[test]
fn native_flow_saved_credential_model_handoff_card_requires_request_credential_true() {
    for (request_credential, expects_card) in [(None, false), (Some(false), false), (Some(true), true)] {
        let runtime = FakeRuntime::new();
        runtime.push_launch(LaunchScript::Immediate(Ok("run-saved-handoff".to_string())));
        runtime.push_tick(TickScript::Ok(completed(None)));
        runtime.set_result_data(Ok(Some(structured_data_with_request(
            StructuredOutcome::Handoff,
            "登录错误",
            Some("保存凭证登录未完成，请接管页面"),
            request_credential,
        ))));
        {
            let operator = runtime.operator();
            let mut state = operator.lock().unwrap();
            state.saved_credential_present = true;
            state.credential = None;
            state.credential_update = Some(credential_request());
        }

        let (_tx, rx) = mpsc::channel::<Value>();
        let mut progress = |_value: Value| {};
        let spec = test_spec("登录后读取控制台");
        let config = test_config();
        let result = run(&runtime, &rx, &mut progress, &config, &spec).expect("saved login handoff");

        assert_eq!(result["handoff"], json!(true));
        assert_eq!(result["summary"], json!("保存凭证登录未完成，请接管页面"));
        if expects_card {
            assert_eq!(result["credentialRequest"], credential_request());
            for field in result["credentialRequest"]["fields"].as_array().unwrap() {
                assert!(field.get("value").is_none(), "{field}");
            }
        } else {
            assert!(
                result.get("credentialRequest").is_none(),
                "requestCredential {request_credential:?} must not attach a card: {result}"
            );
        }
        assert_eq!(runtime.cleanup_calls(), vec![true]);
        let serialized = serde_json::to_string(&result).unwrap();
        assert!(!serialized.contains("SYNTHETIC"), "{serialized}");
    }
}

// ───────────────────── Collaborative session-tab flow ─────────────────────

#[derive(Default)]
struct RecordingCollab {
    events: Mutex<Vec<anvil_browser_session::OperatorEvent>>,
}

impl super::collab::OperatorCollaboration for RecordingCollab {
    fn emit_operator_event(&self, event: anvil_browser_session::OperatorEvent) {
        self.events.lock().unwrap().push(event);
    }

    fn wait_for_delivery(
        &self,
        _timeout: Duration,
    ) -> Option<anvil_browser_session::OperatorDelivery> {
        None
    }

    fn take_ready_deliveries(
        &self,
        _limit: usize,
    ) -> Vec<anvil_browser_session::OperatorDelivery> {
        Vec::new()
    }
}

#[derive(Default)]
struct CollabFakeState {
    prepare_operator_calls: usize,
    collaborative_prepare: Vec<String>,
    cleanup_calls: Vec<bool>,
    outcomes: Vec<(String, String)>,
    result: Option<Result<Option<NativeResultData>, String>>,
}

struct CollabFakeOperator {
    tab_id: String,
    collaboration: Arc<dyn super::collab::OperatorCollaboration>,
    state: Arc<Mutex<CollabFakeState>>,
}

impl OperatorSessionHandle for CollabFakeOperator {
    fn tab_id(&self) -> String {
        self.tab_id.clone()
    }

    fn forced_handoff(&self) -> Option<String> {
        None
    }

    fn take_handoff(&self) -> Option<OperatorHandoff> {
        None
    }

    fn credential_request(&self) -> Option<Value> {
        None
    }

    fn credential_update_request(&self) -> Option<Value> {
        None
    }

    fn saved_credential_present(&self) -> bool {
        false
    }

    fn last_progress(&self) -> Option<OperatorProgress> {
        None
    }

    fn cleanup(&self, keep_open: bool) {
        self.state.lock().unwrap().cleanup_calls.push(keep_open);
    }

    fn report_outcome(&self, outcome: &str, text: &str) -> bool {
        self.state
            .lock()
            .unwrap()
            .outcomes
            .push((outcome.to_string(), text.to_string()));
        self.collaboration
            .emit_operator_event(super::collab::terminal_event(outcome, text));
        true
    }
}

struct CollabFakeRuntime {
    state: Arc<Mutex<CollabFakeState>>,
}

impl CollabFakeRuntime {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Arc::new(Mutex::new(CollabFakeState::default())),
        })
    }
}

impl NativeBrowserRuntime for CollabFakeRuntime {
    fn cleanup_stale(&self) -> Result<(), String> {
        Ok(())
    }

    fn prepare_operator(
        &self,
        _previous_tab: Option<&str>,
    ) -> Result<Box<dyn OperatorSessionHandle>, String> {
        self.state.lock().unwrap().prepare_operator_calls += 1;
        Err("legacy dedicated-tab prepare must not be called".into())
    }

    fn prepare_collaborative_operator(
        &self,
        tab_id: &str,
        collaboration: Arc<dyn super::collab::OperatorCollaboration>,
    ) -> Result<Box<dyn OperatorSessionHandle>, String> {
        self.state
            .lock()
            .unwrap()
            .collaborative_prepare
            .push(tab_id.to_string());
        Ok(Box::new(CollabFakeOperator {
            tab_id: tab_id.to_string(),
            collaboration,
            state: Arc::clone(&self.state),
        }))
    }

    fn launch(&self, _spec: &BrowserDispatchSpec) -> Result<String, String> {
        Ok("run-collab-1".into())
    }

    fn cancel_launch(&self) {}

    fn tick(&self, _run_id: &str) -> Result<BrowserObserverTick, String> {
        Ok(BrowserObserverTick {
            terminal: true,
            state: NativeRunState::Completed,
            state_reason: None,
        })
    }

    fn stop(&self, _run_id: &str) -> Result<(), String> {
        Ok(())
    }

    fn result_data(&self, _run_id: &str) -> Result<Option<NativeResultData>, String> {
        self.state
            .lock()
            .unwrap()
            .result
            .clone()
            .unwrap_or_else(|| Ok(Some(done_data("collaboration finished"))))
    }

    fn control(
        &self,
        _control: &BrowserRuntimeControl,
    ) -> Result<NativeControlReceipt, String> {
        Err("control unavailable in fake".into())
    }
}

#[test]
fn collaborative_flow_mounts_existing_tab_reports_done_and_keeps_page_open() {
    let runtime = CollabFakeRuntime::new();
    let collab = Arc::new(RecordingCollab::default());
    let collaboration: Arc<dyn super::collab::OperatorCollaboration> = collab.clone();
    let (_tx, rx) = mpsc::channel::<Value>();
    let mut progress = |_value: Value| {};
    let spec = test_spec("协作任务");
    let result = super::native::run_collaborative_flow_with(
        runtime.as_ref(),
        &rx,
        &mut progress,
        &test_config(),
        &spec,
        "shared-session-tab-7",
        collaboration,
    )
    .expect("collaborative flow");
    assert_eq!(result["summary"], json!("collaboration finished"));
    assert_eq!(result["tabId"], json!("shared-session-tab-7"));
    let state = runtime.state.lock().unwrap();
    assert_eq!(state.prepare_operator_calls, 0, "no new dedicated tab");
    assert_eq!(state.collaborative_prepare, vec!["shared-session-tab-7"]);
    assert_eq!(state.cleanup_calls, vec![true], "page must stay open");
    assert_eq!(state.outcomes.len(), 1);
    assert_eq!(state.outcomes[0].0, "done");
    let events = collab.events.lock().unwrap();
    assert!(
        events.iter().any(|event| matches!(
            event,
            anvil_browser_session::OperatorEvent::Done { summary }
                if summary == "collaboration finished"
        )),
        "{events:?}"
    );
}

#[test]
fn collaborative_flow_handoff_reports_blocked_and_keeps_page_open() {
    let runtime = CollabFakeRuntime::new();
    runtime.state.lock().unwrap().result = Some(Ok(Some(structured_data(
        StructuredOutcome::Handoff,
        "需要用户登录",
        Some("需要用户登录"),
    ))));
    let collab = Arc::new(RecordingCollab::default());
    let collaboration: Arc<dyn super::collab::OperatorCollaboration> = collab.clone();
    let (_tx, rx) = mpsc::channel::<Value>();
    let mut progress = |_value: Value| {};
    let spec = test_spec("协作登录");
    let result = super::native::run_collaborative_flow_with(
        runtime.as_ref(),
        &rx,
        &mut progress,
        &test_config(),
        &spec,
        "shared-session-tab-8",
        collaboration,
    )
    .expect("collaborative handoff");
    assert_eq!(result["handoff"], json!(true));
    let state = runtime.state.lock().unwrap();
    assert_eq!(state.prepare_operator_calls, 0);
    assert_eq!(state.collaborative_prepare, vec!["shared-session-tab-8"]);
    assert_eq!(state.cleanup_calls, vec![true]);
    assert_eq!(state.outcomes[0].0, "blocked");
    let events = collab.events.lock().unwrap();
    assert!(events.iter().any(|event| matches!(
        event,
        anvil_browser_session::OperatorEvent::Blocked { .. }
    )));
}
