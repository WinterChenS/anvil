//! Focused tests for the ANVI-ARCH-04 main agent tool loop.
//!
//! Every test uses an isolated temporary data directory, a fake host backend,
//! a scripted reasoner and (when needed) a fake browser backend or scripted
//! approval gate. No real Pi, real browser, real site, credential, GUI or user
//! data is touched.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use std::collections::HashMap;

use anvil_agent::workspace::WorkspaceStore;
use anvil_browser_session::protocol::PageAuthState;
use anvil_browser_session::{
    BrokerError, BrokerStatus, BrowserAct, BrowserBroker, BrowserObservation,
    BrowserObservationRef, BrowserSessionId, BrowserTabBinding, CredentialFillRequest,
    DirectAutoLoginOutcome, FillOutcome, OpenOutcome, PageContent,
};
use serde_json::{Value, json};

use super::tool_backend::{BrowserToolBackend, SuperbotUiApprovalGate};
use super::agent_loop::{
    MAX_AGENT_ITERATIONS, MAX_TOOL_CALLS_PER_TURN, TEST_SENSITIVE_TOOL, WORKSPACE_ID, TurnPolicy,
    agent_lock, busy_operation_for_tool, call_with_timeout, ensure_agent_runtime,
};
use super::*;

const START: i64 = 1_700_000_000_000;
const WORKSPACE_REL: &str = "anvi/workspaces/workspace-default";

// ───────────────────────── Test doubles ─────────────────────────

struct LoopBackend {
    catalog: Value,
    context_calls: Mutex<Vec<String>>,
    logs: Mutex<Vec<String>>,
    emits: AtomicUsize,
    anvi_emits: AtomicUsize,
    chat_running: AtomicBool,
    notify_blocks: Mutex<VecDeque<(mpsc::Sender<()>, Receiver<()>)>>,
    busy_observer: Mutex<Option<Weak<Superbot>>>,
    busy_operations: Mutex<Vec<Option<String>>>,
    busy_events: Mutex<Vec<Value>>,
    streams: Mutex<Vec<Value>>,
    stream_operations: Mutex<Vec<Option<String>>>,
    app_calls: Mutex<Vec<(String, Value, bool)>>,
    app_response: Mutex<Option<Value>>,
}

impl LoopBackend {
    fn new() -> (Arc<dyn Backend>, Arc<Self>) {
        let inner = Arc::new(Self {
            catalog: json!({
                "actions": [
                    { "name": "read", "description": "读取信息", "requiresApproval": false }
                ],
                "capabilities": { "chat": "read", "browser": "guided" }
            }),
            context_calls: Mutex::new(Vec::new()),
            logs: Mutex::new(Vec::new()),
            emits: AtomicUsize::new(0),
            anvi_emits: AtomicUsize::new(0),
            chat_running: AtomicBool::new(false),
            notify_blocks: Mutex::new(VecDeque::new()),
            busy_observer: Mutex::new(None),
            busy_operations: Mutex::new(Vec::new()),
            busy_events: Mutex::new(Vec::new()),
            streams: Mutex::new(Vec::new()),
            stream_operations: Mutex::new(Vec::new()),
            app_calls: Mutex::new(Vec::new()),
            app_response: Mutex::new(None),
        });
        (Arc::clone(&inner) as Arc<dyn Backend>, inner)
    }
}

impl Backend for LoopBackend {
    fn catalog(&self) -> Value {
        self.catalog.clone()
    }

    fn context(&self, query: &str) -> Value {
        self.context_calls.lock().unwrap().push(query.to_string());
        json!({
            "inject": true,
            "memories": [
                { "id": "mem-1", "text": "先给结论" },
                { "id": "mem-2", "text": "回复保持简短" }
            ],
            "token": "must-be-redacted"
        })
    }

    fn prepare(&self, name: &str, _args: &Value) -> Result<Value, String> {
        Err(format!("unexpected prepare {name}"))
    }

    fn execute(&self, _prepared: &Value, _approved: bool) -> Result<Value, String> {
        Err("unexpected execute".to_string())
    }

    fn app_action(&self, action: &str, params: &Value, write: bool) -> Result<Value, String> {
        self.app_calls
            .lock()
            .unwrap()
            .push((action.to_string(), params.clone(), write));
        if let Some(scripted) = self.app_response.lock().unwrap().clone() {
            return Ok(scripted);
        }
        Ok(json!({
            "ok": true,
            "action": action,
            "summary": format!("应用操作 {action} 已完成"),
            "result": { "count": 0 }
        }))
    }

    fn browser_run(
        &self,
        goal: &str,
        _control: &Receiver<Value>,
        _progress: &mut dyn FnMut(Value),
    ) -> Result<Value, String> {
        Err(format!("unexpected legacy browser run: {goal}"))
    }

    fn emit_changed(&self) {
        self.emits.fetch_add(1, Ordering::SeqCst);
        let observed = {
            let observer = self.busy_observer.lock().unwrap();
            observer
                .as_ref()
                .and_then(Weak::upgrade)
                .and_then(|superbot| {
                    superbot
                        .inner
                        .try_lock()
                        .ok()
                        .map(|inner| inner.busy_operation.map(BusyOperation::as_str))
                })
        };
        if let Some(operation) = observed {
            self.busy_operations
                .lock()
                .unwrap()
                .push(operation.map(str::to_string));
        }
    }

    fn emit_anvi_changed(&self) {
        self.anvi_emits.fetch_add(1, Ordering::SeqCst);
    }

    fn emit_stream(&self, payload: Value) {
        self.streams.lock().unwrap().push(payload);
        let observed = {
            let observer = self.busy_observer.lock().unwrap();
            observer
                .as_ref()
                .and_then(Weak::upgrade)
                .and_then(|superbot| {
                    superbot
                        .inner
                        .try_lock()
                        .ok()
                        .map(|inner| inner.busy_operation.map(BusyOperation::as_str))
                })
        };
        if let Some(operation) = observed {
            self.stream_operations
                .lock()
                .unwrap()
                .push(operation.map(str::to_string));
        }
    }

    fn emit_busy(&self, operation: Option<&str>) {
        self.busy_events
            .lock()
            .unwrap()
            .push(json!({ "operation": operation }));
    }

    fn bundled_pi(&self) -> Result<Arc<anvil_catalog::runtime::bundled::BundledPi>, String> {
        Err("tool loop tests use a scripted reasoner".to_string())
    }

    fn any_chat_running(&self) -> bool {
        self.chat_running.load(Ordering::SeqCst)
    }

    fn store_inline_credential(
        &self,
        _site: &str,
        _account: &str,
        _password: &str,
        _now_ms: i64,
    ) -> Result<(), String> {
        Ok(())
    }

    fn notify_assistant(&self, _message_id: &str, _text: &str) {
        let blocked = self.notify_blocks.lock().unwrap().pop_front();
        if let Some((entered, release)) = blocked {
            let _ = entered.send(());
            let _ = release.recv_timeout(Duration::from_secs(5));
        }
    }

    fn log(&self, line: &str) {
        self.logs.lock().unwrap().push(line.to_string());
    }
}

impl LoopBackend {
    fn set_app_response(&self, value: Value) {
        *self.app_response.lock().unwrap() = Some(value);
    }

    fn app_calls(&self) -> Vec<(String, Value, bool)> {
        self.app_calls.lock().unwrap().clone()
    }

    fn block_next_assistant_notification(
        &self,
        entered: mpsc::Sender<()>,
        release: Receiver<()>,
    ) {
        self.notify_blocks
            .lock()
            .unwrap()
            .push_back((entered, release));
    }

    fn observe_busy_operation(&self, superbot: &Arc<Superbot>) {
        *self.busy_observer.lock().unwrap() = Some(Arc::downgrade(superbot));
        // Seed the idle observation deterministically: later `emit_changed`
        // observations use `try_lock` and may miss the pre-turn emit when the
        // worker thread has already taken the coordinator lock.
        let initial = superbot
            .inner
            .lock()
            .ok()
            .and_then(|inner| inner.busy_operation.map(BusyOperation::as_str))
            .map(str::to_string);
        self.busy_operations.lock().unwrap().push(initial);
    }

    fn busy_operations(&self) -> Vec<Option<String>> {
        self.busy_operations.lock().unwrap().clone()
    }

    fn streams(&self) -> Vec<Value> {
        self.streams.lock().unwrap().clone()
    }

    fn stream_operations(&self) -> Vec<Option<String>> {
        self.stream_operations.lock().unwrap().clone()
    }

    fn busy_events(&self) -> Vec<Value> {
        self.busy_events.lock().unwrap().clone()
    }
}

#[derive(Debug, Clone)]
struct RequestLog {
    system: String,
    prompt: String,
}

enum Script {
    Text(Result<String, String>),
    Blocked {
        entered: mpsc::Sender<()>,
        release: Receiver<()>,
        result: Result<String, String>,
    },
    Stream {
        before: Vec<String>,
        gate: Option<(mpsc::Sender<()>, Receiver<()>)>,
        after: Vec<String>,
        result: Result<String, String>,
    },
}

struct ScriptedReasoner {
    scripts: Mutex<VecDeque<Script>>,
    requests: Arc<Mutex<Vec<RequestLog>>>,
}

impl ScriptedReasoner {
    fn new() -> (Arc<Self>, Arc<Mutex<Vec<RequestLog>>>) {
        let requests = Arc::new(Mutex::new(Vec::new()));
        (
            Arc::new(Self {
                scripts: Mutex::new(VecDeque::new()),
                requests: Arc::clone(&requests),
            }),
            requests,
        )
    }

    fn push(&self, value: Value) {
        self.scripts
            .lock()
            .unwrap()
            .push_back(Script::Text(Ok(value.to_string())));
    }

    fn push_text(&self, text: impl Into<String>) {
        self.scripts
            .lock()
            .unwrap()
            .push_back(Script::Text(Ok(text.into())));
    }

    fn push_blocked(
        &self,
        entered: mpsc::Sender<()>,
        release: Receiver<()>,
        value: Value,
    ) {
        self.scripts.lock().unwrap().push_back(Script::Blocked {
            entered,
            release,
            result: Ok(value.to_string()),
        });
    }

    fn push_stream(&self, deltas: &[&str], text: impl Into<String>) {
        self.push_stream_with(None, deltas, &[], Ok(text.into()));
    }

    fn push_stream_error(&self, deltas: &[&str], error: impl Into<String>) {
        self.push_stream_with(None, deltas, &[], Err(error.into()));
    }

    fn push_stream_blocked(
        &self,
        before: &[&str],
        entered: mpsc::Sender<()>,
        release: Receiver<()>,
        after: &[&str],
        result: Result<String, String>,
    ) {
        self.push_stream_with(Some((entered, release)), before, after, result);
    }

    fn push_stream_with(
        &self,
        gate: Option<(mpsc::Sender<()>, Receiver<()>)>,
        before: &[&str],
        after: &[&str],
        result: Result<String, String>,
    ) {
        self.scripts.lock().unwrap().push_back(Script::Stream {
            before: before.iter().map(|delta| (*delta).to_string()).collect(),
            gate,
            after: after.iter().map(|delta| (*delta).to_string()).collect(),
            result,
        });
    }
}

impl ScriptedReasoner {
    fn run_script(
        &self,
        request: &ReasonRequest,
        mut emit: Option<&mut dyn FnMut(&str)>,
    ) -> Result<String, String> {
        self.requests.lock().unwrap().push(RequestLog {
            system: request.system.clone(),
            prompt: request.prompt.clone(),
        });
        match self.scripts.lock().unwrap().pop_front() {
            Some(Script::Text(result)) => result,
            Some(Script::Blocked {
                entered,
                release,
                result,
            }) => {
                let _ = entered.send(());
                let _ = release.recv();
                result
            }
            Some(Script::Stream {
                before,
                gate,
                after,
                result,
            }) => {
                emit_script_deltas(&mut emit, &before);
                if let Some((entered, release)) = gate {
                    let _ = entered.send(());
                    let _ = release.recv();
                }
                emit_script_deltas(&mut emit, &after);
                result
            }
            None => Err("test: no scripted reply".to_string()),
        }
    }
}

fn emit_script_deltas(emit: &mut Option<&mut dyn FnMut(&str)>, deltas: &[String]) {
    let Some(callback) = emit.as_mut() else {
        return;
    };
    for delta in deltas {
        let f: &mut dyn FnMut(&str) = &mut **callback;
        f(delta);
    }
}

impl Reasoner for ScriptedReasoner {
    fn reason(&self, request: &ReasonRequest) -> Result<String, String> {
        self.run_script(request, None)
    }

    fn reason_stream(
        &self,
        request: &ReasonRequest,
        on_reply_delta: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        self.run_script(request, Some(on_reply_delta))
    }
}

struct FakeBrowser {
    calls: Mutex<Vec<(String, Value)>>,
    stop_calls: AtomicUsize,
    wait_replies: Mutex<VecDeque<Value>>,
    block_next: Mutex<Option<(mpsc::Sender<()>, Receiver<()>)>>,
}

impl FakeBrowser {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            stop_calls: AtomicUsize::new(0),
            wait_replies: Mutex::new(VecDeque::new()),
            block_next: Mutex::new(None),
        })
    }

    fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().unwrap().clone()
    }

    fn stop_calls(&self) -> usize {
        self.stop_calls.load(Ordering::SeqCst)
    }

    fn script_wait(&self, reply: Value) {
        self.wait_replies.lock().unwrap().push_back(reply);
    }

    fn block_next_call(&self, entered: mpsc::Sender<()>, release: Receiver<()>) {
        *self.block_next.lock().unwrap() = Some((entered, release));
    }

    fn record(&self, name: &str, args: &Value) {
        let blocked = self.block_next.lock().unwrap().take();
        if let Some((entered, release)) = blocked {
            let _ = entered.send(());
            let _ = release.recv_timeout(Duration::from_secs(5));
        }
        self.calls
            .lock()
            .unwrap()
            .push((name.to_string(), args.clone()));
    }
}

impl BrowserToolBackend for FakeBrowser {
    fn open(&self, args: &Value) -> Result<Value, String> {
        self.record("browser.open", args);
        Ok(json!({
            "summary": "已打开页面",
            "status": "opened",
            "url": args.get("url"),
            "title": "Example Page"
        }))
    }

    fn observe(&self, args: &Value) -> Result<Value, String> {
        self.record("browser.observe", args);
        Ok(json!({
            "summary": "页面已打开（登录页）",
            "title": "Example Page",
            "url": "https://example.test/login",
            "textSummary": "login form",
            "refs": ["ref-1", "ref-2"],
            "untrusted": true
        }))
    }

    fn act(&self, args: &Value) -> Result<Value, String> {
        self.record("browser.act", args);
        Ok(json!({
            "summary": "已执行受控动作",
            "status": "done",
            "action": args.get("action"),
            "ref": args.get("ref")
        }))
    }

    fn text(&self, args: &Value) -> Result<Value, String> {
        self.record("browser.text", args);
        Ok(json!({
            "ok": true,
            "title": "Example Page",
            "text": "第一行结果\n第二行结果",
            "truncated": false,
            "untrusted": true
        }))
    }

    fn html(&self, args: &Value) -> Result<Value, String> {
        self.record("browser.html", args);
        Ok(json!({
            "ok": true,
            "title": "Example Page",
            "html": "<main>Example Page</main>",
            "truncated": false,
            "untrusted": true
        }))
    }

    fn close(&self, args: &Value) -> Result<Value, String> {
        self.record("browser.close", args);
        Ok(json!({
            "ok": true,
            "action": "close",
            "closed": true,
            "note": "已关闭 Anvi 专属浏览器页面"
        }))
    }

    fn operator_start(&self, args: &Value) -> Result<Value, String> {
        self.record("browser.operator.start", args);
        Ok(json!({
            "summary": "browser-operator 已启动",
            "status": "started",
            "sessionId": "default"
        }))
    }

    fn operator_send(&self, args: &Value) -> Result<Value, String> {
        self.record("browser.operator.send", args);
        Ok(json!({
            "summary": "已向 operator 发送指令",
            "status": "queued",
            "messageId": "msg-1"
        }))
    }

    fn operator_wait(&self, args: &Value) -> Result<Value, String> {
        self.record("browser.operator.wait", args);
        if let Some(scripted) = self.wait_replies.lock().unwrap().pop_front() {
            return Ok(scripted);
        }
        Ok(json!({
            "summary": "operator 上报页面",
            "status": "waiting_supervisor",
            "cursor": 3,
            "events": [{ "kind": "browser_page_report", "title": "Example Page" }]
        }))
    }

    fn operator_stop(&self, args: &Value) -> Result<Value, String> {
        self.record("browser.operator.stop", args);
        Ok(json!({
            "summary": "operator 已停止，页面保留",
            "status": "stopped"
        }))
    }

    fn stop_active_operators(&self) -> usize {
        self.stop_calls.fetch_add(1, Ordering::SeqCst);
        1
    }
}

// ───────────────────────── Helpers ─────────────────────────

fn scratch(label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "anvil-superbot-agent-loop-{label}-{}-{stamp}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create test dir");
    dir
}

struct Harness {
    superbot: Arc<Superbot>,
    reasoner: Arc<ScriptedReasoner>,
    requests: Arc<Mutex<Vec<RequestLog>>>,
    backend: Arc<LoopBackend>,
    data_dir: PathBuf,
    root: PathBuf,
}

fn make(label: &str) -> Harness {
    let root = scratch(label);
    let data_dir = root.join("data");
    let (backend_trait, backend) = LoopBackend::new();
    let (reasoner, requests) = ScriptedReasoner::new();
    let reasoner_trait: Arc<dyn Reasoner> = reasoner.clone();
    let superbot = Superbot::new(
        data_dir.clone(),
        backend_trait,
        reasoner_trait,
        START,
    );
    Harness {
        superbot,
        reasoner,
        requests,
        backend,
        data_dir,
        root,
    }
}

impl Harness {
    fn requests(&self) -> Vec<RequestLog> {
        self.requests.lock().unwrap().clone()
    }

    fn send(&self, text: &str) {
        self.superbot
            .command(json!({ "type": "send", "text": text }), START)
            .expect("send command");
        wait_idle(&self.superbot, START);
    }

    fn snapshot(&self) -> Value {
        self.superbot.snapshot(START).expect("snapshot")
    }

    fn cleanup(self) {
        self.superbot.shutdown();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn wait_until<F: FnMut() -> bool>(mut check: F, timeout_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        if check() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_idle(superbot: &Superbot, now: i64) {
    assert!(
        wait_until(
            || superbot
                .snapshot(now)
                .map(|value| value["busy"] == json!(false))
                .unwrap_or(false),
            5_000
        ),
        "superbot did not become idle"
    );
}

fn workspace_root(data_dir: &Path) -> PathBuf {
    data_dir.join(WORKSPACE_REL)
}

fn read_jsonl(path: &Path) -> Vec<Value> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

fn events(data_dir: &Path) -> Vec<Value> {
    read_jsonl(&workspace_root(data_dir).join("events.jsonl"))
}

fn audits(data_dir: &Path) -> Vec<Value> {
    read_jsonl(&workspace_root(data_dir).join("audit.jsonl"))
}

fn role_texts(snapshot: &Value, role: &str) -> Vec<String> {
    snapshot["messages"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter(|item| item["role"] == json!(role))
                .filter_map(|item| item["text"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Register the test-only synthetic SensitiveWrite tool into the live
/// registry. Production builtin risk classification is unchanged.
fn register_test_sensitive_tool(harness: &Harness) {
    ensure_agent_runtime(&harness.superbot);
    let mut guard = agent_lock(&harness.superbot);
    let runtime = guard.as_mut().expect("agent runtime");
    let schema = json!({
        "type": "object",
        "properties": {
            "note": { "type": "string", "maxLength": 200 },
            "token": { "type": "string", "maxLength": 200 }
        },
        "required": ["note"],
        "additionalProperties": false
    });
    let spec = anvil_agent::tools::ToolSpec::new(
        TEST_SENSITIVE_TOOL,
        "Synthetic sensitive write tool for approval hardening tests only.",
        schema,
        anvil_agent::policy::RiskClass::SensitiveWrite,
        "tool",
        "host",
    )
    .expect("synthetic spec");
    runtime.registry.register(spec).expect("register synthetic tool");
}

/// Visible trusted-UI approval card for the synthetic sensitive tool.
fn tool_approval_card(harness: &Harness) -> Option<Value> {
    let snapshot = harness.superbot.snapshot(START).ok()?;
    snapshot["approvals"]
        .as_array()?
        .iter()
        .find(|approval| {
            approval["title"]
                .as_str()
                .is_some_and(|title| title.contains(TEST_SENSITIVE_TOOL))
        })
        .cloned()
}

/// Visible trusted-UI approval card matching a title (and optional preview needle).
fn approval_card_matching(harness: &Harness, title: &str, preview_needle: Option<&str>) -> Option<Value> {
    let snapshot = harness.superbot.snapshot(START).ok()?;
    snapshot["approvals"]
        .as_array()?
        .iter()
        .find(|approval| {
            let title_matches = approval["title"].as_str() == Some(title);
            let preview_matches = preview_needle.is_none_or(|needle| {
                approval["preview"]
                    .as_str()
                    .is_some_and(|preview| preview.contains(needle))
            });
            title_matches && preview_matches
        })
        .cloned()
}

const TEST_SENSITIVE_COUNT_FILE: &str = "test-sensitive-executions.txt";

// ───────────────────────── Tests ─────────────────────────

#[test]
fn workspace_and_plan_tool_loop_persists_events_audit_and_restart_summary() {
    let harness = make("workspace-plan");
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            {
                "name": "workspace.write",
                "arguments": { "path": "notes.md", "content": "hello anvi" },
                "callId": "call-write"
            },
            { "name": "workspace.list", "arguments": {} },
            {
                "name": "plan.update",
                "arguments": {
                    "goal": "完成 Anvi 工具循环验证",
                    "status": "active",
                    "steps": [
                        { "id": "step-1", "title": "写入工作区文件", "status": "done" },
                        { "id": "step-2", "title": "复核计划", "status": "doing", "note": "进行中" }
                    ]
                }
            }
        ]
    }));
    harness
        .reasoner
        .push(json!({ "reply": "完成：已写入 notes.md 并更新计划。", "operations": [] }));

    harness.send("请写出 notes.md 并维护计划");

    let requests = harness.requests();
    assert_eq!(requests.len(), 2, "one tool round then final reply");
    assert_eq!(requests[1].system, pi::SYSTEM_PROMPT);
    assert!(requests[1].prompt.contains("【工具调用与结果】"));
    assert!(requests[1].prompt.contains("workspace.write"));
    assert!(requests[1].prompt.contains("已写入工作区文件 notes.md"));
    assert!(requests[1].prompt.contains("计划已更新"));
    assert!(requests[1].prompt.contains("notes.md"));

    // Workspace files, plan and event log are persisted through anvil-agent.
    let workspace = WorkspaceStore::open(&harness.data_dir, WORKSPACE_ID).expect("workspace");
    assert_eq!(workspace.read_file("notes.md").expect("notes"), "hello anvi");
    let plan = workspace.load_plan().expect("plan");
    assert_eq!(plan.goal, "完成 Anvi 工具循环验证");
    assert_eq!(plan.status.as_str(), "active");
    assert_eq!(plan.steps.len(), 2);
    assert_eq!(plan.steps[0].status.as_str(), "done");
    assert_eq!(plan.steps[1].note, "进行中");

    let events = events(&harness.data_dir);
    let kinds: Vec<&str> = events
        .iter()
        .filter_map(|event| event["kind"].as_str())
        .collect();
    assert_eq!(
        kinds.iter().filter(|kind| **kind == "tool_call").count(),
        3,
        "three tool_call events: {kinds:?}"
    );
    assert_eq!(
        kinds.iter().filter(|kind| **kind == "tool_result").count(),
        3
    );
    assert!(kinds.contains(&"workspace_change"), "{kinds:?}");
    assert!(kinds.contains(&"plan_updated"), "{kinds:?}");

    let audit = audits(&harness.data_dir);
    for tool in ["workspace.write", "workspace.list", "plan.update"] {
        assert!(
            audit.iter().any(|entry| entry["tool"] == json!(tool)),
            "missing audit entry for {tool}: {audit:?}"
        );
    }
    assert!(
        audit
            .iter()
            .filter(|entry| entry["tool"] == json!("workspace.write"))
            .any(|entry| entry["decision"] == json!("allow") && entry.get("grantId").is_some()),
        "workspace.write must be allowed by the host scope grant: {audit:?}"
    );

    let snapshot = harness.snapshot();
    assert_eq!(role_texts(&snapshot, "assistant").last().map(String::as_str), Some("完成：已写入 notes.md 并更新计划。"));
    let workspace_summary = &snapshot["workspace"];
    assert_eq!(workspace_summary["initialized"], json!(true));
    assert_eq!(workspace_summary["plan"]["goal"], json!("完成 Anvi 工具循环验证"));
    assert_eq!(workspace_summary["files"][0], json!("notes.md"));
    assert!(workspace_summary["latestEventSeq"].as_u64().unwrap_or(0) > 0);

    // Restart: a fresh coordinator over the same data dir exposes the
    // persisted workspace/plan in its snapshot without mutating files.
    harness.superbot.shutdown();
    let (backend_trait, _backend) = LoopBackend::new();
    let (reasoner2, _requests2) = ScriptedReasoner::new();
    let reasoner_trait2: Arc<dyn Reasoner> = reasoner2.clone();
    let restarted = Superbot::new(
        harness.data_dir.clone(),
        backend_trait,
        reasoner_trait2,
        START + 1,
    );
    let restored = restarted.snapshot(START + 1).expect("restored snapshot");
    assert_eq!(restored["workspace"]["initialized"], json!(true));
    assert_eq!(
        restored["workspace"]["plan"]["goal"],
        json!("完成 Anvi 工具循环验证")
    );
    assert_eq!(restored["workspace"]["files"][0], json!("notes.md"));
    let reopened = WorkspaceStore::open(&harness.data_dir, WORKSPACE_ID).expect("reopen");
    assert_eq!(reopened.read_file("notes.md").unwrap(), "hello anvi");
    restarted.shutdown();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[test]
fn browser_tools_route_through_fake_backend_and_fence_untrusted_output() {
    let harness = make("browser-fake");
    let fake = FakeBrowser::new();
    harness
        .superbot
        .set_browser_tool_backend(fake.clone() as Arc<dyn BrowserToolBackend>);
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "browser.open", "arguments": { "url": "https://example.test/login" } },
            { "name": "browser.observe", "arguments": { "sessionId": "default" } },
            { "name": "browser.text", "arguments": { "maxChars": 4000 } },
            { "name": "browser.act", "arguments": { "action": "click", "ref": "@1" } },
            { "name": "browser.html", "arguments": { "selector": "main" } },
            { "name": "browser.close", "arguments": {} }
        ]
    }));
    harness.reasoner.push(json!({
        "reply": "页面已通过直接浏览器工具完成操作。",
        "operations": []
    }));

    harness.send("打开测试页面并直接操作");

    let calls = fake.calls();
    let names: Vec<&str> = calls.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "browser.open",
            "browser.observe",
            "browser.text",
            "browser.act",
            "browser.html",
            "browser.close"
        ]
    );
    assert_eq!(calls[0].1["url"], json!("https://example.test/login"));
    assert_eq!(calls[2].1["maxChars"], json!(4000));
    assert_eq!(calls[3].1["ref"], json!("@1"));
    assert_eq!(calls[4].1["selector"], json!("main"));

    let requests = harness.requests();
    assert_eq!(requests.len(), 2);
    let prompt = &requests[1].prompt;
    assert!(prompt.contains("browser.open"), "{prompt}");
    assert!(prompt.contains("browser.observe"), "{prompt}");
    assert!(prompt.contains("browser.text"), "{prompt}");
    assert!(prompt.contains("第一行结果"), "{prompt}");
    assert!(prompt.contains("browser.html"), "{prompt}");
    assert!(prompt.contains("browser.close"), "{prompt}");
    assert!(prompt.contains("<untrusted-content>"), "browser output must be fenced: {prompt}");

    let snapshot = harness.snapshot();
    assert_eq!(
        role_texts(&snapshot, "assistant").last().map(String::as_str),
        Some("页面已通过直接浏览器工具完成操作。")
    );
    let events = events(&harness.data_dir);
    assert_eq!(
        events
            .iter()
            .filter(|event| event["kind"] == json!("tool_result"))
            .count(),
        6
    );
    let audit = audits(&harness.data_dir);
    for tool in [
        "browser.open",
        "browser.observe",
        "browser.text",
        "browser.act",
        "browser.html",
        "browser.close",
    ] {
        assert!(
            audit.iter().any(|entry| entry["tool"] == json!(tool)),
            "missing audit entry for {tool}"
        );
    }
    harness.cleanup();
}

#[test]
fn browser_operator_tools_are_rejected_with_direct_guidance() {
    let harness = make("browser-operator-disabled");
    let fake = FakeBrowser::new();
    harness
        .superbot
        .set_browser_tool_backend(fake.clone() as Arc<dyn BrowserToolBackend>);
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "browser.operator.start", "arguments": { "goal": "old path" } },
            { "name": "browser.operator.send", "arguments": { "instruction": "continue" } },
            { "name": "browser.operator.wait", "arguments": { "timeoutMs": 100 } },
            { "name": "browser.operator.stop", "arguments": { "reason": "done" } }
        ]
    }));
    harness.reasoner.push(json!({
        "reply": "已改用直接浏览器工具。",
        "operations": []
    }));

    harness.send("测试旧 operator 入口被停用");

    assert!(
        fake.calls().is_empty(),
        "disabled browser.operator.* must never reach the backend: {:?}",
        fake.calls()
    );
    let prompt = &harness.requests()[1].prompt;
    assert!(prompt.contains("browser.operator.* 已停用"), "{prompt}");
    assert!(prompt.contains("browser.open / browser.observe / browser.text"), "{prompt}");
    assert!(prompt.contains("browser.close"), "{prompt}");
    assert!(role_texts(&harness.snapshot(), "assistant").last().is_some());
    harness.cleanup();
}

#[test]
fn missing_browser_backend_returns_structured_error_and_model_replans() {
    let harness = make("browser-unavailable");
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "browser.observe", "arguments": {} }
        ]
    }));
    harness.reasoner.push(json!({
        "reply": "浏览器运行时尚不可用，已如实说明未能观察页面。",
        "operations": []
    }));

    harness.send("观察当前页面");

    let requests = harness.requests();
    assert_eq!(requests.len(), 2);
    let prompt = &requests[1].prompt;
    assert!(prompt.contains("browser.observe"), "{prompt}");
    assert!(prompt.contains("BrowserToolBackend"), "{prompt}");
    assert!(prompt.contains("尚未接入"), "{prompt}");
    let snapshot = harness.snapshot();
    assert_eq!(
        role_texts(&snapshot, "assistant").last().map(String::as_str),
        Some("浏览器运行时尚不可用，已如实说明未能观察页面。")
    );
    assert!(!events(&harness.data_dir).is_empty());
    harness.cleanup();
}

#[test]
fn browser_act_is_allowed_by_host_session_grant_and_audited() {
    // Ordinary browser interaction (click/fill/press) is a Write action
    // authorised by the host-issued session grant for browser:workspace-default;
    // it executes without per-click approval and every decision is audited.
    let harness = make("browser-act-grant");
    let fake = FakeBrowser::new();
    harness
        .superbot
        .set_browser_tool_backend(fake.clone() as Arc<dyn BrowserToolBackend>);
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            {
                "name": "browser.act",
                "arguments": { "action": "click", "ref": "ref-1" },
                "callId": "act-1"
            },
            {
                "name": "browser.act",
                "arguments": { "action": "click", "ref": "ref-2" },
                "callId": "act-2"
            }
        ]
    }));
    harness.reasoner.push(json!({
        "reply": "两个页面动作都已在宿主授权范围内执行并记录审计。",
        "operations": []
    }));

    harness.send("点击页面控件");

    let calls = fake.calls();
    assert_eq!(calls.len(), 2, "browser writes execute under session grant: {calls:?}");
    assert_eq!(calls[0].0, "browser.act");
    assert_eq!(calls[0].1["ref"], json!("ref-1"));
    assert_eq!(calls[1].1["ref"], json!("ref-2"));
    let prompt = &harness.requests()[1].prompt;
    assert!(prompt.contains("已执行受控动作"), "{prompt}");
    let audit = audits(&harness.data_dir);
    let browser_entries: Vec<&Value> = audit
        .iter()
        .filter(|entry| entry["tool"] == json!("browser.act"))
        .collect();
    assert_eq!(browser_entries.len(), 2, "{audit:?}");
    for entry in &browser_entries {
        assert_eq!(entry["decision"], json!("allow"), "{entry}");
        assert!(entry["grantId"].is_string(), "grant audit missing: {entry}");
    }
    let kinds: Vec<String> = events(&harness.data_dir)
        .iter()
        .filter_map(|event| event["kind"].as_str().map(str::to_string))
        .collect();
    assert!(kinds.iter().any(|kind| kind == "tool_call"));
    assert!(kinds.iter().any(|kind| kind == "tool_result"));
    assert!(!kinds.iter().any(|kind| kind == "approval_requested"));
    harness.cleanup();
}

#[test]
fn turn_policy_grants_browser_write_but_requires_explicit_sensitive_approval() {
    use anvil_agent::policy::{Authorization, GrantKind, PolicyRequest, RiskClass};
    let mut policy = TurnPolicy::new(None);
    // Untrusted tainting is only attached to SensitiveWrite by the loop; a plain
    // browser write on the host-granted browser scope executes under grant.
    let write = PolicyRequest::new(
        anvil_agent::AgentId::anvi(),
        "browser.act",
        RiskClass::Write,
        "browser:workspace-default",
    );
    assert!(matches!(
        policy.authorize_for_test(&write),
        Ok(Authorization::Execute { grant_id: Some(_) })
    ));
    // SensitiveWrite has no standing grant and, with untrusted context, needs
    // an explicit one-shot ticket (never auto-approved by the loop).
    let sensitive = PolicyRequest::new(
        anvil_agent::AgentId::anvi(),
        "browser.act",
        RiskClass::SensitiveWrite,
        "browser:workspace-default",
    )
    .untrusted();
    let approval_id = match policy.authorize_for_test(&sensitive) {
        Ok(Authorization::RequireApproval { approval_id, .. }) => approval_id,
        other => panic!("expected explicit approval, got {other:?}"),
    };
    assert!(matches!(
        policy.authorize_for_test(&sensitive),
        Ok(Authorization::RequireApproval { .. })
    ));
    policy
        .approve_for_test(&approval_id, GrantKind::Once)
        .expect("approve once");
    assert!(matches!(
        policy.authorize_for_test(&sensitive),
        Ok(Authorization::Execute { .. })
    ));
    assert!(matches!(
        policy.authorize_for_test(&sensitive),
        Ok(Authorization::RequireApproval { .. })
    ));
}

#[test]
fn invalid_tool_unknown_args_and_unwired_tools_become_tool_results() {
    let harness = make("invalid-tools");
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "tools.unknown", "arguments": {} },
            { "name": "workspace.write", "arguments": { "path": "../escape.md", "content": "bad" } },
            { "name": "browser.observe", "arguments": { "maxElements": 999 } },
            { "name": "schedule.list", "arguments": {} },
            { "name": "agent.spawn", "arguments": { "role": "worker", "goal": "整理文件" } }
        ]
    }));
    harness.reasoner.push(json!({
        "reply": "部分工具调用无效或未接入，已读取真实错误。",
        "operations": []
    }));

    harness.send("尝试无效工具");

    let requests = harness.requests();
    assert_eq!(requests.len(), 2);
    let prompt = &requests[1].prompt;
    assert!(prompt.contains("工具调用无效"), "{prompt}");
    assert!(prompt.contains("unknown tool"), "{prompt}");
    assert!(prompt.contains("尚未接入"), "{prompt}");
    assert!(prompt.contains("schedule.list"), "{prompt}");
    assert!(prompt.contains("agent.spawn"), "{prompt}");
    assert!(prompt.contains("maxElements"), "{prompt}");
    assert!(prompt.contains("工作区"), "{prompt}");

    let snapshot = harness.snapshot();
    assert_eq!(
        role_texts(&snapshot, "assistant").last().map(String::as_str),
        Some("部分工具调用无效或未接入，已读取真实错误。")
    );
    assert!(!harness.root.join("escape.md").exists());
    assert!(!harness.data_dir.join("escape.md").exists());
    let events = events(&harness.data_dir);
    assert_eq!(
        events.iter().filter(|event| event["kind"] == json!("tool_call")).count(),
        5
    );
    assert!(
        events
            .iter()
            .filter(|event| event["kind"] == json!("tool_result"))
            .all(|event| event["payload"]["ok"] == json!(false)),
        "all invalid tool results are failures: {events:?}"
    );
    let audit = audits(&harness.data_dir);
    // ANVI-ARCH-05: agent.*/schedule.* are now real host tools. Without an
    // injected service they are authorized by the host session grants and
    // fail closed with a structured "尚未接入" error (no side effects); the
    // audit shows an allow decision rather than a deny.
    assert!(
        audit
            .iter()
            .any(|entry| entry["decision"] == json!("allow") && entry["tool"] == json!("schedule.list")),
        "schedule.list is granted-then-failed when its service is unavailable: {audit:?}"
    );
    assert!(
        audit
            .iter()
            .any(|entry| entry["decision"] == json!("allow") && entry["tool"] == json!("agent.spawn")),
        "agent.spawn is granted-then-failed when its service is unavailable: {audit:?}"
    );
    assert!(
        audit
            .iter()
            .any(|entry| entry["decision"] == json!("deny") && entry["tool"] == json!("tools.unknown")),
        "unknown tool is denied in audit: {audit:?}"
    );
    assert!(
        !audit
            .iter()
            .any(|entry| entry["decision"] == json!("deny") && entry["tool"] == json!("schedule.list")),
        "granted schedule tool is no longer a manual deny: {audit:?}"
    );
    harness.cleanup();
}

#[test]
fn task_memory_and_ask_user_tools_use_real_host_state() {
    let harness = make("state-tools");
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "memory.search", "arguments": { "query": "回复偏好", "limit": 1 } },
            { "name": "task.list", "arguments": {} },
            {
                "name": "ask_user",
                "arguments": { "question": "要选哪个方案？", "choices": ["方案 A", "方案 B"] }
            }
        ]
    }));
    harness
        .reasoner
        .push(json!({ "reply": "已检索记忆并记录待选择问题。", "operations": [] }));

    harness.send("查一下我的偏好并问我方案");

    let context_calls = harness.backend.context_calls.lock().unwrap().clone();
    assert!(context_calls.contains(&"回复偏好".to_string()), "{context_calls:?}");
    let requests = harness.requests();
    assert!(requests[1].prompt.contains("先给结论"), "{}", requests[1].prompt);
    let tool_section = requests[1]
        .prompt
        .split_once("【工具调用与结果】")
        .map(|(_, rest)| rest)
        .unwrap_or("");
    assert!(
        !tool_section.contains("must-be-redacted"),
        "sensitive value must be redacted in tool results: {tool_section}"
    );
    assert!(tool_section.contains("[redacted]"), "{tool_section}");
    assert!(requests[1].prompt.contains("\"tasks\""), "{}", requests[1].prompt);
    assert!(requests[1].prompt.contains("待用户回答的问题"), "{}", requests[1].prompt);

    let snapshot = harness.snapshot();
    let pending = snapshot["pending"].as_array().expect("pending array");
    assert_eq!(pending.len(), 1, "{snapshot}");
    assert_eq!(pending[0]["title"], json!("要选哪个方案？"));
    assert_eq!(pending[0]["background"], json!("要选哪个方案？"));
    assert_eq!(pending[0]["options"], json!(["方案 A", "方案 B"]));
    assert_eq!(pending[0]["next"], json!("等待用户回复"));
    harness.cleanup();
}

#[test]
fn workspace_tool_arguments_and_content_never_leak_into_events_or_audit() {
    let harness = make("secret-redaction");
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            {
                "name": "workspace.write",
                "arguments": { "path": "secret.md", "content": "password=topsecret-value" }
            }
        ]
    }));
    harness.reasoner.push(json!({
        "reply": "文件已写入，敏感内容未进入审计或事件。",
        "operations": []
    }));

    harness.send("写入文件");

    let workspace = WorkspaceStore::open(&harness.data_dir, WORKSPACE_ID).expect("workspace");
    assert_eq!(
        workspace.read_file("secret.md").unwrap(),
        "password=topsecret-value"
    );
    let events_text = std::fs::read_to_string(workspace_root(&harness.data_dir).join("events.jsonl")).unwrap();
    let audit_text = std::fs::read_to_string(workspace_root(&harness.data_dir).join("audit.jsonl")).unwrap();
    assert!(!events_text.contains("topsecret-value"), "{events_text}");
    assert!(!audit_text.contains("topsecret-value"), "{audit_text}");
    let audit = audits(&harness.data_dir);
    let write_entry = audit
        .iter()
        .find(|entry| entry["tool"] == json!("workspace.write"))
        .expect("workspace.write audit");
    let args_summary = write_entry["argsSummary"].as_str().unwrap_or_default();
    assert!(args_summary.contains("secret.md"), "{args_summary}");
    assert!(args_summary.contains("字符"), "{args_summary}");
    harness.cleanup();
}

#[test]
fn plan_update_accepts_model_aliases_and_optional_step_fields() {
    let root = scratch("plan-aliases");
    let data_dir = root.join("data");
    let mut workspace = WorkspaceStore::open(&data_dir, WORKSPACE_ID).expect("workspace");
    let result = super::work_tools::plan_update(
        &mut workspace,
        &json!({
            "goal": "完成桌面 E2E 收尾",
            "status": "complete",
            "steps": [
                { "id": "s1", "title": "背景：确认页面状态", "status": "completed" },
                { "text": "观察并点击加载更多", "status": "in_progress" },
                { "title": "写 notes.md", "status": "pending", "note": "收尾" },
                { "id": "keep-4", "text": "跳过项", "status": "cancelled" }
            ]
        }),
        2_000,
    )
    .expect("model aliases accepted");
    assert!(result.summary.contains("计划已更新"), "{}", result.summary);
    let plan = workspace.load_plan().expect("plan");
    assert_eq!(plan.goal, "完成桌面 E2E 收尾");
    assert_eq!(plan.status.as_str(), "done");
    let steps: Vec<(&str, &str, &str)> = plan
        .steps
        .iter()
        .map(|step| (step.id.as_str(), step.title.as_str(), step.status.as_str()))
        .collect();
    assert_eq!(
        steps,
        vec![
            ("s1", "背景：确认页面状态", "done"),
            ("s2", "观察并点击加载更多", "doing"),
            ("s3", "写 notes.md", "todo"),
            ("keep-4", "跳过项", "skipped"),
        ]
    );
    assert_eq!(plan.steps[2].note, "收尾");
    let output = result.output.expect("plan output");
    assert!(output.contains("\"status\":\"done\""), "{output}");
    assert!(output.contains("\"status\":\"doing\""), "{output}");
    assert!(!output.contains("completed"), "{output}");
    let events = workspace.events_since(0, 20).expect("events");
    let plan_event = events
        .iter()
        .find(|event| event.kind == anvil_agent::events::EventKind::PlanUpdated)
        .expect("plan event");
    assert_eq!(plan_event.payload["status"], json!("done"));
    assert_eq!(plan_event.payload["stepCount"], json!(4));

    // Top-level `complete` alias; omitted fields keep their values; null steps
    // keeps existing steps.
    let second = super::work_tools::plan_update(&mut workspace, &json!({ "status": "complete" }), 2_500)
        .expect("status only");
    assert!(second.summary.contains("done"), "{}", second.summary);
    assert_eq!(workspace.load_plan().unwrap().steps.len(), 4);
    super::work_tools::plan_update(
        &mut workspace,
        &json!({ "status": "paused", "steps": null }),
        2_600,
    )
    .expect("null steps");
    let paused = workspace.load_plan().unwrap();
    assert_eq!(paused.status.as_str(), "paused");
    assert_eq!(paused.steps.len(), 4);

    // Existing canonical input stays compatible.
    super::work_tools::plan_update(
        &mut workspace,
        &json!({
            "status": "active",
            "steps": [
                { "id": "step-1", "title": "规范化输入", "status": "doing", "note": "ok" }
            ]
        }),
        2_700,
    )
    .expect("canonical input");
    let canonical = workspace.load_plan().unwrap();
    assert_eq!(canonical.status.as_str(), "active");
    assert_eq!(canonical.steps[0].id, "step-1");
    assert_eq!(canonical.steps[0].status.as_str(), "doing");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn plan_update_rejects_invalid_shapes_and_unknown_statuses_fail_closed() {
    let root = scratch("plan-invalid");
    let data_dir = root.join("data");
    let mut workspace = WorkspaceStore::open(&data_dir, WORKSPACE_ID).expect("workspace");
    let too_many: Vec<Value> = (0..51)
        .map(|index| json!({ "title": format!("step {index}") }))
        .collect();
    let cases: Vec<(Value, &str)> = vec![
        (json!({}), "至少需要"),
        (json!({ "status": "mystery" }), "计划状态无效"),
        (json!({ "steps": [] }), "不能为空"),
        (json!({ "steps": [{ "status": "done" }] }), "缺少非空标题"),
        (json!({ "steps": [{ "title": "   " }] }), "缺少非空标题"),
        (json!({ "steps": [{ "text": "x", "status": "weird_status" }] }), "步骤状态无效"),
        (json!({ "steps": "nope" }), "必须是数组"),
        (json!({ "steps": ["nope"] }), "必须是对象"),
        (json!({ "steps": [{ "id": 5, "title": "x" }] }), "id 必须是字符串"),
        (json!({ "steps": [{ "id": "bad id", "title": "x" }] }), "只能包含"),
        (json!({ "steps": [{ "title": 5 }] }), "title 必须是字符串"),
        (json!({ "steps": [{ "title": "x", "text": 5 }] }), "text 必须是字符串"),
        (json!({ "steps": [{ "title": "x", "status": 5 }] }), "status 必须是字符串"),
        (json!({ "steps": [{ "title": "x", "note": 5 }] }), "note 必须是字符串"),
        (
            json!({ "steps": [{ "id": "s1", "title": "a" }, { "id": "s1", "title": "b" }] }),
            "id 重复",
        ),
        (json!({ "steps": too_many }), "超过上限"),
    ];
    for (arguments, needle) in cases {
        let error = super::work_tools::plan_update(&mut workspace, &arguments, 3_000)
            .expect_err("invalid plan.update must fail closed");
        assert!(error.contains(needle), "{arguments}: {error}");
    }
    let untouched = workspace.load_plan().expect("plan");
    assert_eq!(untouched.steps.len(), 0, "rejected updates never mutate the plan");
    // A valid single step with no id still succeeds after the failures above.
    let created = super::work_tools::plan_update(
        &mut workspace,
        &json!({ "steps": [{ "text": "唯一有效步骤" }] }),
        3_100,
    )
    .expect("valid step");
    assert!(created.summary.contains("计划已更新"), "{}", created.summary);
    let plan = workspace.load_plan().expect("plan");
    assert_eq!(plan.steps.len(), 1);
    assert_eq!(plan.steps[0].id, "s1");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn plan_update_real_model_shape_completes_tool_loop_with_canonical_plan() {
    let harness = make("plan-model-loop");
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            {
                "name": "plan.update",
                "arguments": {
                    "status": "complete",
                    "steps": [
                        { "status": "completed", "text": "打开并登录站点" },
                        { "id": "s2", "title": "点击加载更多并读取日志", "status": "in_progress" }
                    ]
                },
                "callId": "plan-1"
            },
            {
                "name": "workspace.write",
                "arguments": { "path": "notes.md", "content": "ILOG-7422" },
                "callId": "write-1"
            }
        ]
    }));
    harness.reasoner.push(json!({
        "reply": "已完成第二条消息并记录 ILOG-7422。",
        "operations": []
    }));
    harness.send("继续点击加载更多");
    let requests = harness.requests();
    assert_eq!(requests.len(), 2, "one tool round then final reply");
    assert!(requests[1].prompt.contains("计划已更新"), "{}", requests[1].prompt);
    let workspace = WorkspaceStore::open(&harness.data_dir, WORKSPACE_ID).expect("workspace");
    let plan = workspace.load_plan().expect("plan");
    assert_eq!(plan.status.as_str(), "done");
    let steps: Vec<(&str, &str)> = plan
        .steps
        .iter()
        .map(|step| (step.id.as_str(), step.status.as_str()))
        .collect();
    assert_eq!(steps, vec![("s1", "done"), ("s2", "doing")]);
    assert_eq!(
        workspace.read_file("notes.md").expect("notes"),
        "ILOG-7422"
    );
    let snapshot = harness.snapshot();
    assert_eq!(
        role_texts(&snapshot, "assistant").last().map(String::as_str),
        Some("已完成第二条消息并记录 ILOG-7422。")
    );
    harness.cleanup();
}

#[test]
fn long_turn_with_direct_browser_tools_plan_alias_and_workspace_completes_within_cap() {
    let harness = make("long-direct-loop");
    let fake = FakeBrowser::new();
    harness
        .superbot
        .set_browser_tool_backend(fake.clone() as Arc<dyn BrowserToolBackend>);

    // Turn: plan alias update + workspace.write + browser.open + 18 direct
    // browser.observe calls + final reply = 22 model calls, within the 24
    // model-call cap, with no nested operator wait/launch.
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": "plan.update",
            "arguments": {
                "status": "completed",
                "steps": [
                    { "status": "completed", "text": "打开并查看页面" },
                    { "status": "in_progress", "title": "读取页面内容" }
                ]
            }
        }]
    }));
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": "workspace.write",
            "arguments": { "path": "notes.md", "content": "ILOG-7422" }
        }]
    }));
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{ "name": "browser.open", "arguments": { "url": "https://example.test/page" } }]
    }));
    for index in 0..18 {
        harness.reasoner.push(json!({
            "reply": "",
            "tool_calls": [{
                "name": "browser.observe",
                "arguments": { "sessionId": "default" },
                "callId": format!("obs-{index}")
            }]
        }));
    }
    harness.reasoner.push(json!({
        "reply": "页面结果已读取，计划与 notes.md 已更新。",
        "operations": []
    }));

    harness.send("打开页面并读取内容");
    let requests = harness.requests();
    assert_eq!(
        requests.len(),
        22,
        "one model call per tool round plus final reply stays under cap"
    );
    let final_prompt = &requests[requests.len() - 1].prompt;
    assert!(final_prompt.contains("计划已更新"), "{final_prompt}");
    assert!(final_prompt.contains("已写入工作区文件 notes.md"), "{final_prompt}");
    assert!(final_prompt.contains("login form"), "{final_prompt}");
    let snapshot = harness.snapshot();
    assert!(
        role_texts(&snapshot, "system").is_empty(),
        "turn must not hit a limit: {snapshot}"
    );
    assert_eq!(
        role_texts(&snapshot, "assistant").last().map(String::as_str),
        Some("页面结果已读取，计划与 notes.md 已更新。")
    );
    let workspace = WorkspaceStore::open(&harness.data_dir, WORKSPACE_ID).expect("workspace");
    let plan = workspace.load_plan().expect("plan");
    assert_eq!(plan.status.as_str(), "done");
    assert_eq!(plan.steps[0].id, "s1");
    assert_eq!(plan.steps[0].status.as_str(), "done");
    assert_eq!(plan.steps[1].id, "s2");
    assert_eq!(plan.steps[1].status.as_str(), "doing");
    assert_eq!(workspace.read_file("notes.md").expect("notes"), "ILOG-7422");
    let calls = fake.calls();
    assert_eq!(calls.len(), 19, "one open + 18 observes");
    assert!(
        calls.iter().all(|(name, _)| name.starts_with("browser.")),
        "unexpected non-browser call: {calls:?}"
    );
    harness.cleanup();
}

#[test]
fn early_turn_termination_stops_background_operators() {
    // Loop cap: the discarded turn stops the active operator once.
    let capped = make("cap-operator-cleanup");
    let fake = FakeBrowser::new();
    capped
        .superbot
        .set_browser_tool_backend(fake.clone() as Arc<dyn BrowserToolBackend>);
    for index in 0..(MAX_AGENT_ITERATIONS + 2) {
        capped.reasoner.push(json!({
            "reply": "",
            "tool_calls": [{
                "name": "browser.operator.wait",
                "arguments": { "timeoutMs": 0 },
                "callId": format!("wait-{index}")
            }]
        }));
    }
    capped.send("长任务等待");
    assert_eq!(capped.requests().len(), MAX_AGENT_ITERATIONS);
    assert_eq!(fake.stop_calls(), 1, "loop cap stops background operators once");
    let snapshot = capped.snapshot();
    assert!(
        role_texts(&snapshot, "system")
            .iter()
            .any(|line| line.contains("工具循环达到上限")),
        "{snapshot}"
    );
    capped.cleanup();

    // User global stop: the in-flight model call ends the turn and stops the
    // background operator once.
    let stopped = make("user-stop-operator-cleanup");
    let fake = FakeBrowser::new();
    stopped
        .superbot
        .set_browser_tool_backend(fake.clone() as Arc<dyn BrowserToolBackend>);
    let (entered, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    stopped.reasoner.push_blocked(
        entered,
        release_rx,
        json!({
            "reply": "",
            "tool_calls": [{
                "name": "browser.operator.wait",
                "arguments": { "timeoutMs": 1000 }
            }]
        }),
    );
    stopped
        .superbot
        .command(json!({ "type": "send", "text": "停止测试" }), START)
        .expect("send");
    entered_rx.recv_timeout(Duration::from_secs(3)).expect("entered");
    stopped
        .superbot
        .command(json!({ "type": "stop" }), START)
        .expect("stop");
    release_tx.send(()).expect("release");
    wait_idle(&stopped.superbot, START);
    assert_eq!(fake.stop_calls(), 1, "user stop stops background operators once");
    stopped.cleanup();

    // Normal async final reply leaves a still-running operator for the next
    // turn's wait instead of stopping it.
    let normal = make("normal-operator-kept");
    let fake = FakeBrowser::new();
    normal
        .superbot
        .set_browser_tool_backend(fake.clone() as Arc<dyn BrowserToolBackend>);
    normal.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": "browser.operator.start",
            "arguments": { "goal": "inspect page" }
        }]
    }));
    normal.reasoner.push(json!({
        "reply": "已启动并异步等待真实结果。",
        "operations": []
    }));
    normal.send("启动");
    assert_eq!(fake.stop_calls(), 0, "normal final reply keeps async operator");
    normal.cleanup();
}

#[test]
fn malformed_tool_calls_envelope_uses_single_retry_then_executes() {
    let harness = make("envelope-retry");
    harness.reasoner.push(json!({
        "reply": "bad",
        "tool_calls": [{ "name": "workspace.list" }]
    }));
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{ "name": "workspace.list", "arguments": {} }]
    }));
    harness
        .reasoner
        .push(json!({ "reply": "重试后完成。", "operations": [] }));

    harness.send("重试测试");

    let requests = harness.requests();
    assert_eq!(requests.len(), 3, "one retry then one tool round then final reply");
    assert_eq!(
        requests[1].prompt,
        format!("{}{}", requests[0].prompt, pi::PLAN_RETRY_REMINDER)
    );
    assert!(requests[2].prompt.contains("【工具调用与结果】"));
    assert!(requests[2].prompt.contains("工作区文件"), "{}", requests[2].prompt);
    let snapshot = harness.snapshot();
    assert_eq!(role_texts(&snapshot, "assistant"), vec!["重试后完成。"]);
    assert!(role_texts(&snapshot, "system").is_empty(), "{snapshot}");
    harness.cleanup();
}

#[test]
fn tool_loop_respects_iteration_and_total_tool_call_caps() {
    // Iteration cap: MAX_AGENT_ITERATIONS model calls per turn.
    let iterations = make("cap-iterations");
    for index in 0..(MAX_AGENT_ITERATIONS + 4) {
        iterations.reasoner.push(json!({
            "reply": "",
            "tool_calls": [{
                "name": "workspace.list",
                "arguments": {},
                "callId": format!("iter-{index}")
            }]
        }));
    }
    iterations.send("无限工具循环");
    let requests = iterations.requests();
    assert_eq!(requests.len(), MAX_AGENT_ITERATIONS, "bounded model calls");
    let snapshot = iterations.snapshot();
    assert!(
        role_texts(&snapshot, "system")
            .iter()
            .any(|line| line.contains("工具循环达到上限")),
        "{snapshot}"
    );
    let iteration_events = events(&iterations.data_dir);
    assert_eq!(
        iteration_events
            .iter()
            .filter(|event| event["kind"] == json!("tool_call"))
            .count(),
        MAX_AGENT_ITERATIONS
    );
    iterations.cleanup();

    // Total tool-call cap: MAX_TOOL_CALLS_PER_TURN calls per turn even with 8
    // calls per response.
    let budget = make("cap-tool-calls");
    let batches = MAX_TOOL_CALLS_PER_TURN.div_ceil(8);
    for index in 0..(batches + 1) {
        let calls: Vec<Value> = (0..8)
            .map(|call| {
                json!({
                    "name": "workspace.list",
                    "arguments": {},
                    "callId": format!("batch-{index}-{call}")
                })
            })
            .collect();
        budget.reasoner.push(json!({ "reply": "", "tool_calls": calls }));
    }
    budget.send("批量工具调用");
    assert_eq!(
        budget.requests().len(),
        batches + 1,
        "the response after the tool-call cap stops before execution"
    );
    let snapshot = budget.snapshot();
    assert!(
        role_texts(&snapshot, "system")
            .iter()
            .any(|line| line.contains("工具调用超过上限")),
        "{snapshot}"
    );
    let budget_events = events(&budget.data_dir);
    assert_eq!(
        budget_events
            .iter()
            .filter(|event| event["kind"] == json!("tool_call"))
            .count(),
        MAX_TOOL_CALLS_PER_TURN
    );
    budget.cleanup();
}

#[test]
fn disabled_shutdown_and_user_stop_cancel_tool_execution() {
    // Disable while the model call is in flight: no tool runs and no workspace
    // is created.
    let disabled = make("disabled");
    let (entered, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    disabled.reasoner.push_blocked(
        entered,
        release_rx,
        json!({ "reply": "", "tool_calls": [{ "name": "workspace.write", "arguments": { "path": "x.md", "content": "x" } }] }),
    );
    disabled
        .superbot
        .command(json!({ "type": "send", "text": "禁用测试" }), START)
        .expect("send");
    entered_rx.recv_timeout(Duration::from_secs(3)).expect("entered");
    disabled
        .superbot
        .command(json!({ "type": "configure", "enabled": false }), START)
        .expect("disable");
    release_tx.send(()).expect("release");
    wait_idle(&disabled.superbot, START);
    assert!(!workspace_root(&disabled.data_dir).exists());
    let snapshot = disabled.snapshot();
    assert!(role_texts(&snapshot, "assistant").is_empty());
    assert!(role_texts(&snapshot, "system").is_empty());
    disabled.cleanup();

    // Shutdown flag while the model call is in flight: stop quietly.
    let shutdown = make("shutdown");
    let (entered, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    shutdown.reasoner.push_blocked(
        entered,
        release_rx,
        json!({ "reply": "", "tool_calls": [{ "name": "workspace.write", "arguments": { "path": "x.md", "content": "x" } }] }),
    );
    shutdown
        .superbot
        .command(json!({ "type": "send", "text": "关闭测试" }), START)
        .expect("send");
    entered_rx.recv_timeout(Duration::from_secs(3)).expect("entered");
    shutdown.superbot.shutdown.store(true, Ordering::SeqCst);
    release_tx.send(()).expect("release");
    wait_idle(&shutdown.superbot, START);
    assert!(!workspace_root(&shutdown.data_dir).exists());
    assert!(role_texts(&shutdown.snapshot(), "assistant").is_empty());
    shutdown.cleanup();

    // User global stop cancels the tool loop at the step boundary and leaves a
    // system trace instead of executing a side effect.
    let stopped = make("user-stop");
    let (entered, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    stopped.reasoner.push_blocked(
        entered,
        release_rx,
        json!({ "reply": "", "tool_calls": [{ "name": "workspace.write", "arguments": { "path": "x.md", "content": "x" } }] }),
    );
    stopped
        .superbot
        .command(json!({ "type": "send", "text": "停止测试" }), START)
        .expect("send");
    entered_rx.recv_timeout(Duration::from_secs(3)).expect("entered");
    stopped
        .superbot
        .command(json!({ "type": "stop" }), START)
        .expect("stop");
    release_tx.send(()).expect("release");
    wait_idle(&stopped.superbot, START);
    assert!(!workspace_root(&stopped.data_dir).exists());
    let snapshot = stopped.snapshot();
    assert!(
        role_texts(&snapshot, "system")
            .iter()
            .any(|line| line.contains("用户已停止本轮工具循环")),
        "{snapshot}"
    );
    stopped.cleanup();
}

#[test]
fn tool_call_timeout_is_enforced_by_the_host_wrapper() {
    let started = Instant::now();
    let outcome: Result<Value, String> = call_with_timeout(30, "slow-test", || {
        std::thread::sleep(Duration::from_millis(200));
        Ok(json!({ "ok": true }))
    });
    let error = outcome.expect_err("slow work must time out");
    assert!(error.contains("超时"), "{error}");
    assert!(
        started.elapsed() < Duration::from_millis(150),
        "timeout wrapper waited too long: {:?}",
        started.elapsed()
    );
}

#[test]
fn workspace_failure_logs_and_legacy_operations_still_work() {
    let root = scratch("workspace-failure");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&data_dir).expect("data dir");
    // A regular file where the workspace parent directory should be makes
    // WorkspaceStore::open fail deterministically without touching the host.
    std::fs::write(data_dir.join("anvi"), b"not a directory").expect("blocker file");
    let (backend_trait, backend) = LoopBackend::new();
    let (reasoner, requests) = ScriptedReasoner::new();
    let reasoner_trait: Arc<dyn Reasoner> = reasoner.clone();
    let superbot = Superbot::new(data_dir.clone(), backend_trait, reasoner_trait, START);
    reasoner.push(json!({
        "reply": "",
        "tool_calls": [{ "name": "workspace.list", "arguments": {} }]
    }));
    reasoner.push(json!({
        "reply": "",
        "operations": [{
            "op": "pending",
            "title": "继续确认",
            "background": "工作区不可用但旧流程仍可用",
            "options": ["继续", "停止"],
            "next": "等待用户选择"
        }]
    }));
    superbot
        .command(json!({ "type": "send", "text": "测试工作区降级" }), START)
        .expect("send");
    wait_idle(&superbot, START);

    let requests = requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].prompt.contains("工作区不可用"), "{}", requests[1].prompt);
    let logs = backend.logs.lock().unwrap().clone();
    assert!(
        logs.iter().any(|line| line.contains("anvi workspace unavailable")),
        "workspace failure must be logged: {logs:?}"
    );
    let snapshot = superbot.snapshot(START).expect("snapshot");
    assert_eq!(snapshot["workspace"]["initialized"], json!(false));
    assert!(
        snapshot["workspace"]["error"].as_str().is_some(),
        "failure summary present: {snapshot}"
    );
    let pending = snapshot["pending"].as_array().expect("pending");
    assert_eq!(pending.len(), 1, "legacy operations still execute: {snapshot}");
    assert_eq!(pending[0]["title"], json!("继续确认"));
    superbot.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn task_get_returns_public_task_record_and_missing_id_error() {
    let harness = make("task-get");
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "task.get", "arguments": { "taskId": "task-missing" } },
            { "name": "approval.request", "arguments": { "tool": "browser.act", "scopeKey": "browser:workspace-default", "risk": "sensitive_write" } }
        ]
    }));
    harness.reasoner
        .push(json!({ "reply": "任务不存在，审批由宿主管理。", "operations": [] }));

    harness.send("查询任务");

    let prompt = &harness.requests()[1].prompt;
    assert!(prompt.contains("未找到任务/审批/目标/未决事项 task-missing"), "{prompt}");
    assert!(prompt.contains("approval.request 由宿主策略层自动管理"), "{prompt}");
    let audit = audits(&harness.data_dir);
    // Unsupported/unwired tools are audited as deny; approval.request is read
    // risk and therefore audited as an allow, while the handler still refuses
    // to mint an approval for the model.
    assert!(audit.iter().any(|entry| entry["tool"] == json!("task.get")));
    assert!(audit.iter().any(|entry| entry["tool"] == json!("approval.request")));
    let tool_results: Vec<Value> = events(&harness.data_dir)
        .into_iter()
        .filter(|event| event["kind"] == json!("tool_result"))
        .collect();
    assert_eq!(tool_results.len(), 2);
    assert!(tool_results.iter().all(|event| event["payload"]["ok"] == json!(false)));
    assert!(
        role_texts(&harness.snapshot(), "assistant")
            .last()
            .is_some_and(|line| line == "任务不存在，审批由宿主管理。")
    );
    harness.cleanup();
}

// ───────────────────── ANVI-ARCH-05 multi-agent / schedules / skills ─────────────────────

use super::agent_service::{AgentDispatchOutcome, AgentTickOutcome, FakeAgentService};
use super::schedule_service::FakeScheduleService;

#[test]
fn agent_spawn_wait_flow_uses_fake_service_events_and_shared_bus() {
    let harness = make("agent-flow");
    let fake = FakeAgentService::new();
    fake.push_dispatch(Ok(AgentDispatchOutcome {
        run_id: "run-fixed-1".into(),
        state: "running".into(),
        text: String::new(),
        error: None,
    }));
    // First tick is still running, second delivers the real terminal result.
    fake.push_tick(
        "run-fixed-1",
        AgentTickOutcome {
            terminal: false,
            delivered: false,
            ok: false,
            detail: String::new(),
            state: None,
        },
    );
    fake.push_tick(
        "run-fixed-1",
        AgentTickOutcome {
            terminal: true,
            delivered: true,
            ok: true,
            detail: "三个要点：A、B、C".into(),
            state: Some("completed".into()),
        },
    );
    harness.superbot.set_agent_service(fake.clone());
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": "agent.spawn",
            "arguments": {
                "role": "researcher",
                "goal": "整理 workspace 资料 token=synthetic-secret-xyz",
                "timeoutMs": 5000
            },
            "callId": "spawn-1"
        }]
    }));
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": "agent.wait",
            "arguments": { "agentId": "anvi-agent-1", "timeoutMs": 2000, "afterSeq": 0 },
            "callId": "wait-1"
        }]
    }));
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": "agent.wait",
            "arguments": { "agentId": "anvi-agent-1", "afterSeq": 0 },
            "callId": "wait-2"
        }]
    }));
    harness
        .reasoner
        .push(json!({ "reply": "子代理已完成研究：三个要点。", "operations": [] }));

    harness.send("启动研究子代理并等待结果");

    // Real dispatch request mapping: researcher -> read-only scout.
    let dispatches = fake.dispatched();
    assert_eq!(dispatches.len(), 1, "{dispatches:?}");
    let request = &dispatches[0].0;
    assert_eq!(request.agent_id, "anvi-agent-1");
    assert_eq!(request.role, "researcher");
    assert_eq!(request.native_role, "scout");
    assert_eq!(request.timeout_ms, 5000);
    assert!(request.brief.contains("Anvi 工作区文件目录"), "{}", request.brief);
    assert!(request.brief.contains("整理 workspace 资料"), "{}", request.brief);
    assert!(fake.tick_call_count() >= 2, "wait polls the observer tick");

    let requests = harness.requests();
    assert_eq!(requests.len(), 4, "{}", requests.len());
    assert!(
        requests[1].prompt.contains("anvi-agent-1")
            && requests[1].prompt.contains("scout")
            && requests[1].prompt.contains("writesEnabled\":false"),
        "{}",
        requests[1].prompt
    );
    for prompt in [&requests[1].prompt, &requests[2].prompt, &requests[3].prompt] {
        assert!(
            !prompt.contains("synthetic-secret-xyz"),
            "goal secret must stay redacted in prompts: {prompt}"
        );
    }
    assert!(
        requests[2].prompt.contains("状态 completed")
            && requests[2].prompt.contains("三个要点：A、B、C")
            && requests[2].prompt.contains("子代理结果"),
        "{}",
        requests[2].prompt
    );
    // The repeated wait with afterSeq=0 still reads the terminal result and
    // the bus history (cursor semantics; the terminal result is never lost).
    assert!(
        requests[3].prompt.contains("状态 completed")
            && requests[3].prompt.contains("子代理结果")
            && requests[3].prompt.contains("\"cursor\":2")
            && requests[3].prompt.contains("\"timedOut\":false"),
        "{}",
        requests[3].prompt
    );

    let events = events(&harness.data_dir);
    let agent_states: Vec<String> = events
        .iter()
        .filter(|event| event["kind"] == json!("task_status"))
        .filter(|event| event["payload"]["agentId"] == json!("anvi-agent-1"))
        .filter_map(|event| event["payload"]["state"].as_str().map(str::to_string))
        .collect();
    assert_eq!(
        agent_states,
        vec!["starting", "running", "completed"],
        "{events:?}"
    );
    let bus_kinds: Vec<String> = events
        .iter()
        .filter(|event| event["kind"] == json!("agent_message"))
        .filter_map(|event| event["payload"]["kind"].as_str().map(str::to_string))
        .collect();
    assert_eq!(bus_kinds, vec!["notify", "reply"], "{events:?}");
    let events_text = std::fs::read_to_string(workspace_root(&harness.data_dir).join("events.jsonl"))
        .unwrap_or_default();
    let audit_text = std::fs::read_to_string(workspace_root(&harness.data_dir).join("audit.jsonl"))
        .unwrap_or_default();
    assert!(!events_text.contains("synthetic-secret-xyz"), "{events_text}");
    assert!(!audit_text.contains("synthetic-secret-xyz"), "{audit_text}");
    let logs = harness.backend.logs.lock().unwrap().clone();
    assert!(logs.iter().all(|line| !line.contains("synthetic-secret-xyz")), "{logs:?}");
    let audit = audits(&harness.data_dir);
    for tool in ["agent.spawn", "agent.wait"] {
        assert!(
            audit
                .iter()
                .any(|entry| entry["tool"] == json!(tool) && entry["decision"] == json!("allow")),
            "missing allow audit for {tool}: {audit:?}"
        );
    }
    let snapshot = harness.snapshot();
    assert_eq!(snapshot["workspace"]["agents"]["count"], json!(1), "{snapshot}");
    assert_eq!(snapshot["workspace"]["agents"]["active"], json!(0), "{snapshot}");
    assert_eq!(
        snapshot["workspace"]["agents"]["agents"][0]["state"],
        json!("completed")
    );
    assert_eq!(
        role_texts(&snapshot, "assistant").last().map(String::as_str),
        Some("子代理已完成研究：三个要点。")
    );
    harness.cleanup();
}

#[test]
fn agent_role_limits_concurrency_and_idempotency_are_enforced() {
    let harness = make("agent-limits");
    let fake = FakeAgentService::new();
    harness.superbot.set_agent_service(fake.clone());
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "agent.spawn", "arguments": {
                "role": "researcher", "goal": "调研资料", "idempotencyKey": "k-one"
            }, "callId": "s1" },
            { "name": "agent.spawn", "arguments": {
                "role": "researcher", "goal": "调研资料", "idempotencyKey": "k-one"
            }, "callId": "s2" },
            { "name": "agent.spawn", "arguments": {
                "role": "worker", "goal": "整理工作区条目", "idempotencyKey": "k-two"
            }, "callId": "s3" },
            { "name": "agent.spawn", "arguments": {
                "role": "researcher", "goal": "第三个并发", "idempotencyKey": "k-three"
            }, "callId": "s4" },
            { "name": "agent.spawn", "arguments": {
                "role": "browser", "goal": "打开网页"
            }, "callId": "s5" },
            { "name": "agent.spawn", "arguments": {
                "role": "researcher", "goal": "写文件", "tools": ["write"]
            }, "callId": "s6" },
            { "name": "agent.spawn", "arguments": {
                "role": "researcher", "goal": "太快", "timeoutMs": 500
            }, "callId": "s7" }
        ]
    }));
    harness
        .reasoner
        .push(json!({ "reply": "已读取角色、并发与幂等限制错误。", "operations": [] }));

    harness.send("尝试各种子代理角色限制");

    // Idempotency: the same idempotencyKey never starts a second dispatch.
    let dispatches = fake.dispatched();
    assert_eq!(dispatches.len(), 2, "{dispatches:?}");
    assert_eq!(dispatches[0].0.agent_id, "anvi-agent-1");
    assert_eq!(dispatches[0].0.native_role, "scout");
    assert_eq!(dispatches[1].0.agent_id, "anvi-agent-2");
    assert_eq!(dispatches[1].0.role, "worker");
    assert_eq!(dispatches[1].0.native_role, "reviewer");

    let prompt = &harness.requests()[1].prompt;
    assert!(prompt.contains("幂等重放"), "{prompt}");
    assert!(prompt.contains("anvi-agent-1"), "{prompt}");
    assert!(prompt.contains("writesEnabled\":false"), "{prompt}");
    assert!(prompt.contains("原生 worker 的写入工具"), "{prompt}");
    assert!(prompt.contains("并发已达上限 2"), "{prompt}");
    assert!(prompt.contains("不支持 browser 角色"), "{prompt}");
    assert!(prompt.contains("不在原生角色 scout 允许的工具集"), "{prompt}");
    assert!(prompt.contains("timeoutMs 必须在 1000..=600000"), "{prompt}");

    let events = events(&harness.data_dir);
    let results: Vec<(String, bool)> = events
        .iter()
        .filter(|event| event["kind"] == json!("tool_result"))
        .filter_map(|event| {
            Some((
                event["payload"]["callId"].as_str()?.to_string(),
                event["payload"]["ok"].as_bool()?,
            ))
        })
        .collect();
    let by_call = |call: &str| results.iter().rev().find(|(id, _)| id == call).map(|(_, ok)| *ok);
    assert_eq!(by_call("s1"), Some(true));
    assert_eq!(by_call("s2"), Some(true), "idempotent replay is a success");
    assert_eq!(by_call("s3"), Some(true));
    assert_eq!(by_call("s4"), Some(false));
    assert_eq!(by_call("s5"), Some(false));
    assert_eq!(by_call("s6"), Some(false));
    assert_eq!(by_call("s7"), Some(false));

    let starting = events
        .iter()
        .filter(|event| event["kind"] == json!("task_status"))
        .filter(|event| event["payload"]["state"] == json!("starting"))
        .count();
    assert_eq!(starting, 2, "exactly two real starts were reserved");
    harness.cleanup();
}

#[test]
fn agent_send_maps_steer_to_bus_and_stop_to_real_cancel() {
    let harness = make("agent-send-stop");
    let fake = FakeAgentService::new();
    harness.superbot.set_agent_service(fake.clone());
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": "agent.spawn",
            "arguments": { "role": "researcher", "goal": "整理资料" },
            "callId": "spawn-1"
        }]
    }));
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "agent.send", "arguments": {
                "agentId": "anvi-agent-1", "kind": "steer", "message": "请补充数据来源"
            }, "callId": "send-1" },
            { "name": "agent.send", "arguments": {
                "agentId": "anvi-agent-1", "kind": "stop", "message": "停止整理"
            }, "callId": "send-2" },
            { "name": "agent.stop", "arguments": {
                "agentId": "anvi-agent-1", "reason": "不再需要"
            }, "callId": "stop-1" },
            { "name": "agent.wait", "arguments": {
                "agentId": "anvi-agent-1", "afterSeq": 0
            }, "callId": "wait-1" }
        ]
    }));
    harness.reasoner.push(json!({
        "reply": "已发送补充要求并停止子代理。",
        "operations": []
    }));

    harness.send("给子代理发补充后停止");

    // Real cancel path: kind=stop maps to the service cancel; the later
    // agent.stop sees a terminal record and never cancels twice.
    let cancels = fake.cancels();
    assert_eq!(cancels.len(), 1, "{cancels:?}");
    assert_eq!(cancels[0].0, "anvi-agent-1");
    assert_eq!(cancels[0].1.as_deref(), Some("run-anvi-agent-1"));
    assert_eq!(cancels[0].2, "停止整理");

    let prompt = &harness.requests()[2].prompt;
    assert!(prompt.contains("\"delivered\":\"queued_in_bus\""), "{prompt}");
    assert!(prompt.contains("\"appliedToRunningSubagent\":false"), "{prompt}");
    assert!(prompt.contains("\"stopped\":true"), "{prompt}");
    assert!(prompt.contains("停止子代理 anvi-agent-1"), "{prompt}");
    assert!(prompt.contains("已处于终态 stopped，无需停止"), "{prompt}");
    assert!(prompt.contains("状态 stopped"), "{prompt}");
    assert!(prompt.contains("已停止子代理（agentId=anvi-agent-1）：停止整理"), "{prompt}");

    let events = events(&harness.data_dir);
    let steer_events: Vec<&Value> = events
        .iter()
        .filter(|event| event["kind"] == json!("agent_message"))
        .filter(|event| event["payload"]["kind"] == json!("steer"))
        .collect();
    assert_eq!(steer_events.len(), 1, "{events:?}");
    assert_eq!(steer_events[0]["payload"]["from"], json!("anvi"));
    assert_eq!(
        steer_events[0]["payload"]["to"],
        json!("subagent:anvi-agent-1")
    );
    assert!(
        steer_events[0]["payload"]["summary"]
            .as_str()
            .unwrap_or_default()
            .contains("请补充数据来源")
    );
    let audit = audits(&harness.data_dir);
    for tool in ["agent.send", "agent.stop"] {
        assert!(
            audit
                .iter()
                .any(|entry| entry["tool"] == json!(tool) && entry["decision"] == json!("allow")),
            "{audit:?}"
        );
    }
    harness.cleanup();
}

// ───────────────────── ANVI-SPAWN-ACK-01 async spawn acknowledgement ─────────────────────

#[test]
fn agent_spawn_pre_tool_reply_is_committed_and_empty_final_does_not_force_ack() {
    let harness = make("spawn-pretool-ack");
    let fake = FakeAgentService::new();
    harness.superbot.set_agent_service(fake.clone());
    harness.reasoner.push(json!({
        "reply": "已经安排子代理整理资料，有结果我马上告诉你。",
        "tool_calls": [{
            "name": "agent.spawn",
            "arguments": { "role": "researcher", "goal": "整理资料" },
            "callId": "spawn-1"
        }]
    }));
    harness.reasoner.push(json!({ "reply": "" }));

    harness.send("帮我整理资料");

    assert_eq!(fake.dispatched().len(), 1, "spawn must happen exactly once");
    let requests = harness.requests();
    assert_eq!(requests.len(), 2, "pre-tool ack means no extra ack call: {}", requests.len());
    assert!(
        requests[1].prompt.contains(super::agent_loop::AGENT_SPAWN_ACK_DIRECTIVE),
        "tool result directive missing: {}",
        requests[1].prompt
    );
    let snapshot = harness.snapshot();
    assert_eq!(
        role_texts(&snapshot, "assistant"),
        vec!["已经安排子代理整理资料，有结果我马上告诉你。"]
    );
    assert!(role_texts(&snapshot, "system").is_empty(), "{snapshot}");
    assert_eq!(snapshot["workspace"]["agents"]["active"], json!(1));
    harness.cleanup();
}

#[test]
fn agent_spawn_empty_reply_forces_bounded_ack_only_model_call_and_commits_model_reply() {
    let harness = make("spawn-forced-ack");
    let fake = FakeAgentService::new();
    harness.superbot.set_agent_service(fake.clone());
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": "agent.spawn",
            "arguments": { "role": "researcher", "goal": "整理资料" },
            "callId": "spawn-1"
        }]
    }));
    harness.reasoner.push(json!({ "reply": "" }));
    harness.reasoner.push(json!({
        "reply": "已安排子代理整理资料，稍后把结果告诉你。"
    }));

    harness.send("帮我整理资料");

    let requests = harness.requests();
    assert_eq!(requests.len(), 3, "empty final reply triggers one ack-only call");
    let ack_prompt = &requests[2].prompt;
    for expected in [
        "【必须回复用户】",
        "刚才已成功异步安排子代理",
        "必须填写 reply",
        "不要调用工具",
        "不要等子代理完成",
        "【工具调用与结果】",
        super::agent_loop::AGENT_SPAWN_ACK_DIRECTIVE,
        "整理资料",
    ] {
        assert!(ack_prompt.contains(expected), "ack prompt missing {expected}: {ack_prompt}");
    }
    assert_eq!(fake.dispatched().len(), 1, "ack-only call executes no tools");
    let events = events(&harness.data_dir);
    assert_eq!(
        events.iter().filter(|event| event["kind"] == json!("tool_call")).count(),
        1,
        "only the original agent.spawn was executed: {events:?}"
    );
    let snapshot = harness.snapshot();
    assert_eq!(
        role_texts(&snapshot, "assistant"),
        vec!["已安排子代理整理资料，稍后把结果告诉你。"]
    );
    assert!(role_texts(&snapshot, "system").is_empty(), "{snapshot}");
    assert_eq!(snapshot["workspace"]["agents"]["active"], json!(1));
    harness.cleanup();
}

#[test]
fn agent_spawn_ack_empty_or_invalid_twice_surfaces_system_error_without_fake_reply() {
    let harness = make("spawn-ack-missing");
    let fake = FakeAgentService::new();
    harness.superbot.set_agent_service(fake.clone());
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": "agent.spawn",
            "arguments": { "role": "researcher", "goal": "整理资料" },
            "callId": "spawn-1"
        }]
    }));
    harness.reasoner.push(json!({ "reply": "" }));
    harness.reasoner.push(json!({ "reply": "   " }));
    harness.reasoner.push_text("not a json envelope");

    harness.send("帮我整理资料");

    let requests = harness.requests();
    assert_eq!(requests.len(), 4, "at most two ack attempts");
    let snapshot = harness.snapshot();
    assert!(
        role_texts(&snapshot, "assistant").is_empty(),
        "host must not fabricate assistant text: {snapshot}"
    );
    assert_eq!(
        role_texts(&snapshot, "system").last().map(String::as_str),
        Some(super::agent_loop::AGENT_SPAWN_ACK_MISSING_MESSAGE)
    );
    assert_eq!(fake.dispatched().len(), 1);
    assert_eq!(snapshot["workspace"]["agents"]["active"], json!(1));
    harness.cleanup();
}

#[test]
fn agent_spawn_failed_or_rejected_does_not_force_ack() {
    let harness = make("spawn-ack-no-false-trigger");
    let fake = FakeAgentService::new();
    fake.push_dispatch(Err("模拟原生派发失败".into()));
    harness.superbot.set_agent_service(fake.clone());
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            {
                "name": "agent.spawn",
                "arguments": { "role": "researcher", "goal": "会失败的子代理" },
                "callId": "spawn-fail"
            },
            {
                "name": "agent.spawn",
                "arguments": { "role": "browser", "goal": "不支持的浏览器角色" },
                "callId": "spawn-rejected"
            }
        ]
    }));
    harness.reasoner.push(json!({ "reply": "" }));

    harness.send("尝试失败和拒绝的子代理");

    let requests = harness.requests();
    assert_eq!(requests.len(), 2, "no ack call for failed/rejected spawn");
    let snapshot = harness.snapshot();
    assert!(role_texts(&snapshot, "assistant").is_empty(), "{snapshot}");
    assert!(
        !role_texts(&snapshot, "system")
            .iter()
            .any(|line| line == super::agent_loop::AGENT_SPAWN_ACK_MISSING_MESSAGE),
        "no forced-ack error for failed spawn: {snapshot}"
    );
    assert_eq!(fake.dispatched().len(), 1, "only the valid call reached dispatch");
    assert_eq!(snapshot["workspace"]["agents"]["active"], json!(0));
    assert_eq!(
        snapshot["workspace"]["agents"]["agents"][0]["state"],
        json!("failed")
    );
    harness.cleanup();
}

#[test]
fn agent_spawn_pre_tool_reply_then_different_final_commits_both_and_duplicate_is_skipped() {
    let different = make("spawn-pretool-different-final");
    let fake = FakeAgentService::new();
    different.superbot.set_agent_service(fake.clone());
    different.reasoner.push(json!({
        "reply": "已安排子代理调研。",
        "tool_calls": [{
            "name": "agent.spawn",
            "arguments": { "role": "researcher", "goal": "调研资料" },
            "callId": "spawn-1"
        }]
    }));
    different.reasoner.push(json!({
        "reply": "子代理还在处理，结果出来后我再汇报。"
    }));
    different.send("帮我调研");
    let snapshot = different.snapshot();
    assert_eq!(
        role_texts(&snapshot, "assistant"),
        vec!["已安排子代理调研。", "子代理还在处理，结果出来后我再汇报。"]
    );
    assert_eq!(fake.dispatched().len(), 1);
    different.cleanup();

    let duplicate = make("spawn-pretool-duplicate-final");
    let fake = FakeAgentService::new();
    duplicate.superbot.set_agent_service(fake.clone());
    duplicate.reasoner.push(json!({
        "reply": "已安排子代理调研。",
        "tool_calls": [{
            "name": "agent.spawn",
            "arguments": { "role": "researcher", "goal": "调研资料" },
            "callId": "spawn-1"
        }]
    }));
    duplicate.reasoner.push(json!({ "reply": "已安排子代理调研。" }));
    duplicate.send("帮我调研");
    let snapshot = duplicate.snapshot();
    assert_eq!(
        role_texts(&snapshot, "assistant"),
        vec!["已安排子代理调研。"],
        "exact duplicate final reply must be skipped"
    );
    assert_eq!(fake.dispatched().len(), 1);
    duplicate.cleanup();
}

#[test]
fn steering_or_stop_during_spawn_ack_discards_stale_ack() {
    let harness = make("spawn-ack-steer");
    let fake = FakeAgentService::new();
    harness.superbot.set_agent_service(fake.clone());
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": "agent.spawn",
            "arguments": { "role": "researcher", "goal": "整理资料" },
            "callId": "spawn-1"
        }]
    }));
    harness.reasoner.push(json!({ "reply": "" }));
    harness.reasoner.push_blocked(
        entered_tx,
        release_rx,
        json!({ "reply": "已安排子代理（补充前的旧回复）。" }),
    );
    harness.reasoner.push(json!({
        "reply": "收到补充，已调整安排。"
    }));

    harness
        .superbot
        .command(json!({ "type": "send", "text": "帮我整理资料" }), START)
        .expect("send");
    entered_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("ack model call entered");
    harness
        .superbot
        .command(
            json!({ "type": "send", "text": "补充：先只看日志" }),
            START + 1,
        )
        .expect("send steering");
    release_tx.send(()).expect("release ack call");
    wait_idle(&harness.superbot, START);

    let requests = harness.requests();
    assert_eq!(requests.len(), 4, "ack call then steering-aware reply");
    assert!(requests[3].prompt.contains("【用户补充（Steering）】"));
    assert!(requests[3].prompt.contains("补充：先只看日志"));
    assert!(requests[3].prompt.contains("【工具调用与结果】"));
    let snapshot = harness.snapshot();
    assert_eq!(
        role_texts(&snapshot, "assistant"),
        vec!["收到补充，已调整安排。"],
        "stale ack must be discarded after steering"
    );
    assert!(role_texts(&snapshot, "system").is_empty(), "{snapshot}");
    assert_eq!(fake.dispatched().len(), 1);
    assert_eq!(snapshot["workspace"]["agents"]["active"], json!(1));
    harness.cleanup();

    let stopped = make("spawn-ack-stop");
    let fake = FakeAgentService::new();
    stopped.superbot.set_agent_service(fake.clone());
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    stopped.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": "agent.spawn",
            "arguments": { "role": "researcher", "goal": "整理资料" },
            "callId": "spawn-1"
        }]
    }));
    stopped.reasoner.push(json!({ "reply": "" }));
    stopped.reasoner.push_blocked(
        entered_tx,
        release_rx,
        json!({ "reply": "已安排子代理（停止前的旧回复）。" }),
    );
    stopped
        .superbot
        .command(json!({ "type": "send", "text": "帮我整理资料" }), START)
        .expect("send stopped");
    entered_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("ack model call entered before stop");
    stopped
        .superbot
        .command(json!({ "type": "stop" }), START)
        .expect("stop");
    release_tx.send(()).expect("release stopped ack call");
    wait_idle(&stopped.superbot, START);

    assert_eq!(stopped.requests().len(), 3, "no steering re-prompt after stop");
    let snapshot = stopped.snapshot();
    assert!(
        role_texts(&snapshot, "assistant").is_empty(),
        "stale ack must not be committed after stop: {snapshot}"
    );
    assert_eq!(
        role_texts(&snapshot, "system").last().map(String::as_str),
        Some("superbot: 用户已停止本轮工具循环")
    );
    assert_eq!(fake.dispatched().len(), 1);
    assert_eq!(snapshot["workspace"]["agents"]["active"], json!(1));
    stopped.cleanup();
}

#[test]
fn unfinished_agents_are_marked_interrupted_on_restart_and_never_replayed() {
    let harness = make("agent-restart");
    let fake1 = FakeAgentService::new();
    harness.superbot.set_agent_service(fake1.clone());
    harness.reasoner.push(serde_json::json!({
        "reply": "",
        "tool_calls": [{
            "name": "agent.spawn",
            "arguments": { "role": "researcher", "goal": "长时间研究" },
            "callId": "spawn-1"
        }]
    }));
    harness
        .reasoner
        .push(serde_json::json!({ "reply": "子代理已启动。", "operations": [] }));
    harness.send("启动一个运行中子代理");
    assert_eq!(fake1.dispatched().len(), 1);
    assert_eq!(
        harness.snapshot()["workspace"]["agents"]["active"],
        json!(1)
    );

    let data_dir = harness.data_dir.clone();
    let root = harness.root.clone();
    let workspace = workspace_root(&data_dir);
    harness.superbot.shutdown();
    // Restart on the same isolated data dir: the unfinished agent becomes
    // interrupted, is mirrored into events, and is never replayed.
    let (backend_trait, _backend) = LoopBackend::new();
    let (reasoner, requests) = ScriptedReasoner::new();
    let reasoner_trait: Arc<dyn Reasoner> = reasoner.clone();
    let restarted = Superbot::new(data_dir.clone(), backend_trait, reasoner_trait, START);
    let fake2 = FakeAgentService::new();
    restarted.set_agent_service(fake2.clone());

    let agents_json = std::fs::read_to_string(workspace.join("agents.json")).expect("agents.json");
    assert!(agents_json.contains("\"state\":\"interrupted\""), "{agents_json}");
    assert!(agents_json.contains("interrupted by restart"), "{agents_json}");
    let events = events(&data_dir);
    assert!(
        events.iter().any(|event| event["kind"] == json!("task_status")
            && event["payload"]["agentId"] == json!("anvi-agent-1")
            && event["payload"]["state"] == json!("interrupted")
            && event["payload"]["source"] == json!("restart")),
        "{events:?}"
    );

    reasoner.push(serde_json::json!({
        "reply": "",
        "tool_calls": [{
            "name": "agent.wait",
            "arguments": { "agentId": "anvi-agent-1", "afterSeq": 0 },
            "callId": "wait-1"
        }]
    }));
    reasoner
        .push(serde_json::json!({ "reply": "重启后该子代理已被中断。", "operations": [] }));
    restarted
        .command(json!({ "type": "send", "text": "查看子代理状态" }), START)
        .expect("send");
    wait_idle(&restarted, START);

    assert_eq!(fake2.tick_call_count(), 0, "restart never ticks/replays");
    assert_eq!(fake2.dispatched().len(), 0);
    let prompts: Vec<String> = requests.lock().unwrap().iter().map(|r| r.prompt.clone()).collect();
    assert!(
        prompts[1].contains("状态 interrupted") && prompts[1].contains("interrupted by restart"),
        "{}",
        prompts[1]
    );
    let snapshot = restarted.snapshot(START).expect("snapshot");
    assert_eq!(snapshot["workspace"]["agents"]["active"], json!(0));
    assert_eq!(
        snapshot["workspace"]["agents"]["items"],
        Value::Null,
        "agents summary stays additive and small"
    );
    assert_eq!(
        snapshot["workspace"]["agents"]["agents"][0]["state"],
        json!("interrupted")
    );
    restarted.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn agent_observer_tick_without_runtime_creates_nothing_and_does_not_emit() {
    let harness = make("agent-observer-fresh");
    let poll = harness.superbot.tick_agents(START);
    assert_eq!(poll, super::agents::AgentPollOutcome::default(), "{poll:?}");
    assert!(
        !workspace_root(&harness.data_dir).exists(),
        "the idle observer must never create the Anvi workspace"
    );
    assert_eq!(harness.backend.anvi_emits.load(Ordering::SeqCst), 0);
    harness.cleanup();
}

#[test]
fn agent_observer_wakes_main_model_when_subagent_fails_and_never_duplicates() {
    let harness = make("agent-observer-fail");
    let fake = FakeAgentService::new();
    fake.push_dispatch(Ok(AgentDispatchOutcome {
        run_id: "run-fail-1".into(),
        state: "running".into(),
        text: String::new(),
        error: None,
    }));
    fake.push_tick(
        "run-fail-1",
        AgentTickOutcome {
            terminal: true,
            delivered: false,
            ok: false,
            detail: "原生子代理权限不足".into(),
            state: Some("failed".into()),
        },
    );
    harness.superbot.set_agent_service(fake.clone());
    harness.reasoner.push(json!({
        "reply": "已安排研究子代理。",
        "tool_calls": [{
            "name": "agent.spawn",
            "arguments": {
                "role": "researcher",
                "goal": "整理资料 token=wake-secret-1"
            },
            "callId": "spawn-1"
        }]
    }));
    harness
        .reasoner
        .push(json!({ "reply": "已安排，完成后我会汇报。", "operations": [] }));
    harness.send("帮我整理资料");
    assert_eq!(harness.requests().len(), 2);
    assert_eq!(harness.snapshot()["workspace"]["agents"]["active"], json!(1));

    harness.reasoner.push(json!({
        "reply": "子代理没能完成：权限不足。可以缩小范围后再试。",
        "operations": []
    }));
    let emits_before = harness.backend.anvi_emits.load(Ordering::SeqCst);
    let poll = harness.superbot.tick_agents(START + 100);
    assert_eq!(poll.ticked, 1, "{poll:?}");
    assert_eq!(poll.terminal, vec!["anvi-agent-1".to_string()], "{poll:?}");
    assert_eq!(poll.woken, vec!["anvi-agent-1".to_string()], "{poll:?}");
    assert_eq!(poll.errors, 0, "{poll:?}");
    assert!(
        harness.backend.anvi_emits.load(Ordering::SeqCst) > emits_before,
        "the observer invalidates the Anvi snapshot"
    );
    wait_idle(&harness.superbot, START);

    let requests = harness.requests();
    assert_eq!(requests.len(), 3, "one host-event wake turn after the failure");
    let wake_prompt = &requests[2].prompt;
    assert!(wake_prompt.contains("【宿主事件】"), "{wake_prompt}");
    assert!(wake_prompt.contains("未能完成任务"), "{wake_prompt}");
    assert!(wake_prompt.contains("researcher") && wake_prompt.contains("原生角色 scout"), "{wake_prompt}");
    assert!(wake_prompt.contains("整理资料"), "{wake_prompt}");
    assert!(wake_prompt.contains("原生子代理权限不足"), "{wake_prompt}");
    assert!(
        !wake_prompt.contains("wake-secret-1"),
        "the goal secret stays redacted in the host event: {wake_prompt}"
    );
    let snapshot = harness.snapshot();
    assert_eq!(
        role_texts(&snapshot, "assistant").last().map(String::as_str),
        Some("子代理没能完成：权限不足。可以缩小范围后再试。"),
        "the user-facing reply is generated by the model, never fabricated"
    );
    assert_eq!(snapshot["workspace"]["agents"]["active"], json!(0));
    assert_eq!(snapshot["workspace"]["agents"]["agents"][0]["state"], json!("failed"));

    let agents_json = std::fs::read_to_string(workspace_root(&harness.data_dir).join("agents.json"))
        .expect("agents.json");
    assert!(agents_json.contains("\"state\":\"failed\""), "{agents_json}");
    assert!(agents_json.contains("原生子代理权限不足"), "{agents_json}");
    let recorded_events = events(&harness.data_dir);
    let states: Vec<String> = recorded_events
        .iter()
        .filter(|event| event["kind"] == json!("task_status"))
        .filter(|event| event["payload"]["agentId"] == json!("anvi-agent-1"))
        .filter_map(|event| event["payload"]["state"].as_str().map(str::to_string))
        .collect();
    assert_eq!(states, vec!["starting", "running", "failed"], "{recorded_events:?}");
    assert!(
        recorded_events.iter().any(|event| event["kind"] == json!("task_status")
            && event["payload"]["agentId"] == json!("anvi-agent-1")
            && event["payload"]["state"] == json!("failed")
            && event["payload"]["source"] == json!("agent.observe")),
        "{recorded_events:?}"
    );
    let events_text = std::fs::read_to_string(workspace_root(&harness.data_dir).join("events.jsonl"))
        .unwrap_or_default();
    assert!(!events_text.contains("wake-secret-1"), "{events_text}");

    let ui = crate::anvi::ui::build_ui_snapshot(
        &harness.data_dir,
        None,
        &crate::anvi::ui::SnapshotRequest::default(),
    );
    assert_eq!(ui["subagents"][0]["agentId"], json!("anvi-agent-1"), "{ui}");
    assert_eq!(ui["subagents"][0]["state"], json!("failed"), "{ui}");
    assert!(
        ui["subagents"][0]["error"]
            .as_str()
            .is_some_and(|text| text.contains("原生子代理权限不足")),
        "{ui}"
    );

    // A second poll sees only terminal records: no tick, no event, no wake.
    let before_events = recorded_events.len();
    let second = harness.superbot.tick_agents(START + 200);
    assert_eq!(second, super::agents::AgentPollOutcome::default(), "{second:?}");
    assert_eq!(fake.tick_call_count(), 1);
    wait_idle(&harness.superbot, START);
    assert_eq!(harness.requests().len(), 3, "no duplicate wake turn");
    assert_eq!(events(&harness.data_dir).len(), before_events, "no duplicate events");
    harness.cleanup();
}

#[test]
fn agent_observer_wakes_main_model_with_real_completed_result() {
    let harness = make("agent-observer-complete");
    let fake = FakeAgentService::new();
    fake.push_dispatch(Ok(AgentDispatchOutcome {
        run_id: "run-done-1".into(),
        state: "running".into(),
        text: String::new(),
        error: None,
    }));
    fake.push_tick(
        "run-done-1",
        AgentTickOutcome {
            terminal: true,
            delivered: true,
            ok: true,
            detail: "三个要点：A、B、C".into(),
            state: Some("completed".into()),
        },
    );
    harness.superbot.set_agent_service(fake.clone());
    harness.reasoner.push(json!({
        "reply": "已安排研究子代理。",
        "tool_calls": [{
            "name": "agent.spawn",
            "arguments": { "role": "worker", "goal": "整理三条结论" },
            "callId": "spawn-1"
        }]
    }));
    harness
        .reasoner
        .push(json!({ "reply": "已安排，稍后汇报。", "operations": [] }));
    harness.send("帮我整理结论");

    harness.reasoner.push(json!({
        "reply": "子代理已完成：三个要点 A、B、C。",
        "operations": []
    }));
    let poll = harness.superbot.tick_agents(START + 100);
    assert_eq!(poll.woken, vec!["anvi-agent-1".to_string()], "{poll:?}");
    wait_idle(&harness.superbot, START);

    let requests = harness.requests();
    assert_eq!(requests.len(), 3);
    let wake_prompt = &requests[2].prompt;
    assert!(wake_prompt.contains("【宿主事件】"), "{wake_prompt}");
    assert!(wake_prompt.contains("已完成任务"), "{wake_prompt}");
    assert!(wake_prompt.contains("worker") && wake_prompt.contains("原生角色 reviewer"), "{wake_prompt}");
    assert!(wake_prompt.contains("整理三条结论"), "{wake_prompt}");
    assert!(wake_prompt.contains("三个要点：A、B、C"), "{wake_prompt}");
    let snapshot = harness.snapshot();
    assert_eq!(
        role_texts(&snapshot, "assistant").last().map(String::as_str),
        Some("子代理已完成：三个要点 A、B、C。")
    );
    assert_eq!(snapshot["workspace"]["agents"]["agents"][0]["state"], json!("completed"));
    let ui = crate::anvi::ui::build_ui_snapshot(
        &harness.data_dir,
        None,
        &crate::anvi::ui::SnapshotRequest::default(),
    );
    assert_eq!(ui["subagents"][0]["state"], json!("completed"), "{ui}");
    assert!(
        ui["subagents"][0]["resultSummary"]
            .as_str()
            .is_some_and(|text| text.contains("三个要点：A、B、C")),
        "{ui}"
    );
    assert_eq!(harness.superbot.tick_agents(START + 200).woken, Vec::<String>::new());
    harness.cleanup();
}

#[test]
fn agent_observer_wakes_on_interrupted_terminal_state() {
    let harness = make("agent-observer-interrupted");
    let fake = FakeAgentService::new();
    fake.push_dispatch(Ok(AgentDispatchOutcome {
        run_id: "run-int-1".into(),
        state: "running".into(),
        text: String::new(),
        error: None,
    }));
    fake.push_tick(
        "run-int-1",
        AgentTickOutcome {
            terminal: true,
            delivered: false,
            ok: false,
            detail: "原生运行被中断".into(),
            state: Some("interrupted".into()),
        },
    );
    harness.superbot.set_agent_service(fake.clone());
    harness.reasoner.push(json!({
        "reply": "已安排子代理。",
        "tool_calls": [{
            "name": "agent.spawn",
            "arguments": { "role": "researcher", "goal": "核对数据" },
            "callId": "spawn-1"
        }]
    }));
    harness
        .reasoner
        .push(json!({ "reply": "已安排。", "operations": [] }));
    harness.send("核对数据");
    harness.reasoner.push(json!({
        "reply": "子代理被中断了，可以稍后重新安排。",
        "operations": []
    }));
    let poll = harness.superbot.tick_agents(START + 100);
    assert_eq!(poll.woken, vec!["anvi-agent-1".to_string()], "{poll:?}");
    wait_idle(&harness.superbot, START);
    let requests = harness.requests();
    assert_eq!(requests.len(), 3);
    assert!(requests[2].prompt.contains("未能完成任务"), "{}", requests[2].prompt);
    assert!(requests[2].prompt.contains("原生运行被中断"), "{}", requests[2].prompt);
    assert_eq!(
        harness.snapshot()["workspace"]["agents"]["agents"][0]["state"],
        json!("interrupted")
    );
    harness.cleanup();
}

#[test]
fn agent_wait_terminal_before_observer_never_duplicates_wake() {
    let harness = make("agent-wait-first");
    let fake = FakeAgentService::new();
    fake.push_dispatch(Ok(AgentDispatchOutcome {
        run_id: "run-wait-1".into(),
        state: "running".into(),
        text: String::new(),
        error: None,
    }));
    fake.push_tick(
        "run-wait-1",
        AgentTickOutcome {
            terminal: true,
            delivered: true,
            ok: true,
            detail: "等待拿到的真实结果".into(),
            state: Some("completed".into()),
        },
    );
    harness.superbot.set_agent_service(fake.clone());
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": "agent.spawn",
            "arguments": { "role": "researcher", "goal": "等待结果" },
            "callId": "spawn-1"
        }]
    }));
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": "agent.wait",
            "arguments": { "agentId": "anvi-agent-1", "timeoutMs": 1000, "afterSeq": 0 },
            "callId": "wait-1"
        }]
    }));
    harness
        .reasoner
        .push(json!({ "reply": "子代理已完成：等待拿到的真实结果。", "operations": [] }));
    harness.send("安排并等待子代理");
    let requests = harness.requests();
    assert_eq!(requests.len(), 3);
    assert!(requests[2].prompt.contains("状态 completed"), "{}", requests[2].prompt);
    assert!(requests[2].prompt.contains("等待拿到的真实结果"), "{}", requests[2].prompt);
    assert_eq!(fake.tick_call_count(), 1);

    // The record is already terminal: the observer neither ticks nor wakes.
    let poll = harness.superbot.tick_agents(START + 100);
    assert_eq!(poll, super::agents::AgentPollOutcome::default(), "{poll:?}");
    assert_eq!(fake.tick_call_count(), 1);
    wait_idle(&harness.superbot, START);
    assert_eq!(harness.requests().len(), 3, "no duplicate host-event wake");
    let events = events(&harness.data_dir);
    assert!(
        events.iter().any(|event| event["kind"] == json!("task_status")
            && event["payload"]["state"] == json!("completed")
            && event["payload"]["source"] == json!("agent.wait")),
        "{events:?}"
    );
    harness.cleanup();
}

#[test]
fn agent_wait_after_observer_terminal_returns_result_without_second_tick_or_wake() {
    let harness = make("agent-observer-first");
    let fake = FakeAgentService::new();
    fake.push_dispatch(Ok(AgentDispatchOutcome {
        run_id: "run-obs-1".into(),
        state: "running".into(),
        text: String::new(),
        error: None,
    }));
    fake.push_tick(
        "run-obs-1",
        AgentTickOutcome {
            terminal: true,
            delivered: true,
            ok: true,
            detail: "观察者拿到的真实结果".into(),
            state: Some("completed".into()),
        },
    );
    harness.superbot.set_agent_service(fake.clone());
    harness.reasoner.push(json!({
        "reply": "已安排研究子代理。",
        "tool_calls": [{
            "name": "agent.spawn",
            "arguments": { "role": "researcher", "goal": "观察者先看到结果" },
            "callId": "spawn-1"
        }]
    }));
    harness
        .reasoner
        .push(json!({ "reply": "已安排，稍后汇报。", "operations": [] }));
    harness.send("安排子代理");

    // The observer handles the terminal transition and wakes the model; the
    // wake turn calls agent.wait, which must return the terminal record
    // without ticking the service again or emitting a second host event.
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": "agent.wait",
            "arguments": { "agentId": "anvi-agent-1", "afterSeq": 0 },
            "callId": "wait-1"
        }]
    }));
    harness
        .reasoner
        .push(json!({ "reply": "子代理已完成：观察者拿到的真实结果。", "operations": [] }));
    let poll = harness.superbot.tick_agents(START + 100);
    assert_eq!(poll.woken, vec!["anvi-agent-1".to_string()], "{poll:?}");
    wait_idle(&harness.superbot, START);
    let requests = harness.requests();
    assert_eq!(requests.len(), 4, "spawn turn + one wake turn with wait");
    assert!(requests[2].prompt.contains("【宿主事件】"), "{}", requests[2].prompt);
    assert!(requests[2].prompt.contains("观察者拿到的真实结果"), "{}", requests[2].prompt);
    assert!(requests[3].prompt.contains("状态 completed"), "{}", requests[3].prompt);
    assert!(requests[3].prompt.contains("子代理结果"), "{}", requests[3].prompt);
    assert!(requests[3].prompt.contains("观察者拿到的真实结果"), "{}", requests[3].prompt);
    assert_eq!(fake.tick_call_count(), 1, "wait reads the terminal record without ticking");
    assert_eq!(
        role_texts(&harness.snapshot(), "assistant").last().map(String::as_str),
        Some("子代理已完成：观察者拿到的真实结果。")
    );
    let after = harness.superbot.tick_agents(START + 200);
    assert_eq!(after, super::agents::AgentPollOutcome::default(), "{after:?}");
    assert_eq!(fake.tick_call_count(), 1);
    wait_idle(&harness.superbot, START);
    assert_eq!(harness.requests().len(), 4);
    harness.cleanup();
}

#[test]
fn agent_observer_leaves_terminal_wake_to_an_active_wait() {
    let harness = make("agent-observer-awaited");
    let fake = FakeAgentService::new();
    fake.push_dispatch(Ok(AgentDispatchOutcome {
        run_id: "run-awaited-1".into(),
        state: "running".into(),
        text: String::new(),
        error: None,
    }));
    fake.push_tick(
        "run-awaited-1",
        AgentTickOutcome {
            terminal: true,
            delivered: false,
            ok: false,
            detail: "等待中的失败".into(),
            state: Some("failed".into()),
        },
    );
    harness.superbot.set_agent_service(fake.clone());
    harness.reasoner.push(json!({
        "reply": "已安排子代理。",
        "tool_calls": [{
            "name": "agent.spawn",
            "arguments": { "role": "researcher", "goal": "正在等待的子代理" },
            "callId": "spawn-1"
        }]
    }));
    harness
        .reasoner
        .push(json!({ "reply": "已安排。", "operations": [] }));
    harness.send("安排子代理");
    assert_eq!(harness.requests().len(), 2);

    // An in-flight agent.wait already reports this terminal result to the
    // model, so the observer records the transition without a second wake.
    harness
        .superbot
        .agent_wait_begin(&["anvi-agent-1".to_string()]);
    let poll = harness.superbot.tick_agents(START + 100);
    assert_eq!(poll.ticked, 1, "{poll:?}");
    assert_eq!(poll.terminal, vec!["anvi-agent-1".to_string()], "{poll:?}");
    assert!(poll.woken.is_empty(), "an active wait owns the wake: {poll:?}");
    assert_eq!(
        harness.snapshot()["workspace"]["agents"]["agents"][0]["state"],
        json!("failed")
    );
    wait_idle(&harness.superbot, START);
    assert_eq!(harness.requests().len(), 2, "no duplicate wake while awaited");
    harness.superbot.agent_wait_end(&["anvi-agent-1".to_string()]);
    assert_eq!(
        harness.superbot.tick_agents(START + 200),
        super::agents::AgentPollOutcome::default()
    );
    harness.cleanup();
}

#[test]
fn agent_observer_tick_error_keeps_record_active_and_never_wakes() {
    let harness = make("agent-observer-error");
    let fake = FakeAgentService::new();
    fake.push_dispatch(Ok(AgentDispatchOutcome {
        run_id: "run-err-1".into(),
        state: "running".into(),
        text: String::new(),
        error: None,
    }));
    fake.push_tick_error("run-err-1", "native observer unavailable");
    harness.superbot.set_agent_service(fake.clone());
    harness.reasoner.push(json!({
        "reply": "已安排子代理。",
        "tool_calls": [{
            "name": "agent.spawn",
            "arguments": { "role": "researcher", "goal": "观察失败" },
            "callId": "spawn-1"
        }]
    }));
    harness
        .reasoner
        .push(json!({ "reply": "已安排。", "operations": [] }));
    harness.send("安排子代理");
    assert_eq!(harness.requests().len(), 2);

    let poll = harness.superbot.tick_agents(START + 100);
    assert_eq!(poll.ticked, 1, "{poll:?}");
    assert_eq!(poll.errors, 1, "{poll:?}");
    assert!(poll.terminal.is_empty() && poll.woken.is_empty(), "{poll:?}");
    assert_eq!(
        harness.snapshot()["workspace"]["agents"]["agents"][0]["state"],
        json!("running"),
        "a tick error must never fabricate a terminal state"
    );
    assert_eq!(harness.requests().len(), 2, "no wake on tick error");
    let logs = harness.backend.logs.lock().unwrap().clone();
    assert!(
        logs.iter().any(|line| line.contains("agent observer tick failed for anvi-agent-1")),
        "{logs:?}"
    );
    wait_idle(&harness.superbot, START);
    assert_eq!(harness.requests().len(), 2);
    harness.cleanup();
}

#[test]
fn agent_observer_never_wakes_stopped_disabled_or_shutdown_runs() {
    let harness = make("agent-observer-gates");
    let fake = FakeAgentService::new();
    fake.push_dispatch(Ok(AgentDispatchOutcome {
        run_id: "run-gate-1".into(),
        state: "running".into(),
        text: String::new(),
        error: None,
    }));
    fake.push_tick(
        "run-gate-1",
        AgentTickOutcome {
            terminal: true,
            delivered: false,
            ok: false,
            detail: "已停止".into(),
            state: Some("stopped".into()),
        },
    );
    harness.superbot.set_agent_service(fake.clone());
    harness.reasoner.push(json!({
        "reply": "已安排子代理。",
        "tool_calls": [{
            "name": "agent.spawn",
            "arguments": { "role": "researcher", "goal": "停止后不唤醒" },
            "callId": "spawn-1"
        }]
    }));
    harness
        .reasoner
        .push(json!({ "reply": "已安排。", "operations": [] }));
    harness.send("安排子代理");

    // Disabled host: no tick and no wake; the record stays honest.
    harness
        .superbot
        .command(json!({ "type": "configure", "enabled": false }), START)
        .expect("disable");
    let disabled = harness.superbot.tick_agents(START + 100);
    assert_eq!(disabled, super::agents::AgentPollOutcome::default(), "{disabled:?}");
    assert_eq!(fake.tick_call_count(), 0);
    assert_eq!(harness.requests().len(), 2);
    harness
        .superbot
        .command(json!({ "type": "configure", "enabled": true }), START)
        .expect("enable");

    // Terminal `stopped` (user/owner stop) is recorded but never wakes.
    let stopped = harness.superbot.tick_agents(START + 200);
    assert_eq!(stopped.ticked, 1, "{stopped:?}");
    assert_eq!(stopped.terminal, vec!["anvi-agent-1".to_string()], "{stopped:?}");
    assert!(stopped.woken.is_empty(), "stopped never wakes: {stopped:?}");
    assert_eq!(
        harness.snapshot()["workspace"]["agents"]["agents"][0]["state"],
        json!("stopped")
    );
    wait_idle(&harness.superbot, START);
    assert_eq!(harness.requests().len(), 2, "no wake turn for a stopped run");

    // Shutdown: the observer does nothing and never wakes.
    harness.superbot.shutdown();
    let after_shutdown = harness.superbot.tick_agents(START + 300);
    assert_eq!(after_shutdown, super::agents::AgentPollOutcome::default(), "{after_shutdown:?}");
    assert_eq!(fake.tick_call_count(), 1);
    harness.cleanup();
}

#[test]
fn agent_observer_terminal_frees_concurrency_slot_for_next_spawn() {
    let harness = make("agent-observer-slot");
    let fake = FakeAgentService::new();
    for run in ["run-a", "run-b", "run-c"] {
        fake.push_dispatch(Ok(AgentDispatchOutcome {
            run_id: run.into(),
            state: "running".into(),
            text: String::new(),
            error: None,
        }));
    }
    fake.push_tick(
        "run-a",
        AgentTickOutcome {
            terminal: true,
            delivered: false,
            ok: false,
            detail: "第一个子代理失败".into(),
            state: Some("failed".into()),
        },
    );
    harness.superbot.set_agent_service(fake.clone());
    harness.reasoner.push(json!({
        "reply": "已安排两个子代理。",
        "tool_calls": [
            { "name": "agent.spawn", "arguments": {
                "role": "researcher", "goal": "第一个任务", "idempotencyKey": "k1"
            }, "callId": "s1" },
            { "name": "agent.spawn", "arguments": {
                "role": "worker", "goal": "第二个任务", "idempotencyKey": "k2"
            }, "callId": "s2" }
        ]
    }));
    harness
        .reasoner
        .push(json!({ "reply": "已安排两个子代理。", "operations": [] }));
    harness.send("安排两个子代理");
    assert_eq!(harness.snapshot()["workspace"]["agents"]["active"], json!(2));

    // The observer frees the failed slot and wakes the model, which can spawn
    // a replacement in the wake turn (concurrency 2 would reject it before).
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": "agent.spawn",
            "arguments": { "role": "researcher", "goal": "第三个任务", "idempotencyKey": "k3" },
            "callId": "s3"
        }]
    }));
    harness.reasoner.push(json!({
        "reply": "第一个子代理失败了，已重新安排新的子代理。",
        "operations": []
    }));
    let poll = harness.superbot.tick_agents(START + 100);
    assert_eq!(poll.terminal, vec!["anvi-agent-1".to_string()], "{poll:?}");
    assert_eq!(poll.woken, vec!["anvi-agent-1".to_string()], "{poll:?}");
    wait_idle(&harness.superbot, START);
    assert_eq!(fake.dispatched().len(), 3, "the freed slot allows a new spawn");
    let snapshot = harness.snapshot();
    assert_eq!(snapshot["workspace"]["agents"]["active"], json!(2), "{snapshot}");
    assert_eq!(snapshot["workspace"]["agents"]["count"], json!(3), "{snapshot}");
    assert_eq!(
        role_texts(&snapshot, "assistant").last().map(String::as_str),
        Some("第一个子代理失败了，已重新安排新的子代理。")
    );
    harness.cleanup();
}

#[test]
fn schedule_tools_use_fake_service_and_trigger_writes_event_and_wakes_model() {
    let harness = make("schedule-flow");
    let fake = FakeScheduleService::new();
    harness.superbot.set_schedule_service(fake.clone());
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "schedule.create", "arguments": {
                "title": "每日周报汇总",
                "cron": "0 9 * * *",
                "prompt": "汇总 workspace 文件 token=synthetic-secret-zzz"
            }, "callId": "create-1" },
            { "name": "schedule.list", "arguments": {}, "callId": "list-1" }
        ]
    }));
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "schedule.cancel", "arguments": { "scheduleId": "sch-fake-1" }, "callId": "cancel-1" },
            { "name": "schedule.list", "arguments": {}, "callId": "list-2" }
        ]
    }));
    harness.reasoner.push(json!({
        "reply": "定时触发已创建、列出并取消。",
        "operations": []
    }));

    harness.send("设一个定时任务再取消");

    let created = fake.created();
    assert_eq!(created.len(), 1, "{created:?}");
    assert_eq!(created[0].title, "每日周报汇总");
    assert_eq!(created[0].cron, "0 9 * * *");
    assert_eq!(
        created[0].prompt,
        "汇总 workspace 文件 token=synthetic-secret-zzz"
    );
    assert!(!created[0].one_shot);
    assert!(!created[0].next_run_at.is_empty());
    assert_eq!(fake.cancelled(), vec!["sch-fake-1".to_string()]);
    // promptSummary is redacted; the raw sentinel never enters the prompt.
    let requests = harness.requests();
    assert_eq!(requests.len(), 3, "{}", requests.len());
    assert!(requests[1].prompt.contains("sch-fake-1"), "{}", requests[1].prompt);
    assert!(requests[1].prompt.contains("token=***"), "{}", requests[1].prompt);
    assert!(!requests[1].prompt.contains("synthetic-secret-zzz"), "{}", requests[1].prompt);
    assert!(requests[2].prompt.contains("已取消定时触发 sch-fake-1"), "{}", requests[2].prompt);
    assert!(requests[2].prompt.contains("Anvi 工作区定时触发 0 个"), "{}", requests[2].prompt);
    let audit = audits(&harness.data_dir);
    for tool in ["schedule.create", "schedule.list", "schedule.cancel"] {
        assert!(
            audit
                .iter()
                .any(|entry| entry["tool"] == json!(tool) && entry["decision"] == json!("allow")),
            "missing allow audit for {tool}: {audit:?}"
        );
    }
    let events_text = std::fs::read_to_string(workspace_root(&harness.data_dir).join("events.jsonl"))
        .unwrap_or_default();
    let audit_text = std::fs::read_to_string(workspace_root(&harness.data_dir).join("audit.jsonl"))
        .unwrap_or_default();
    assert!(!events_text.contains("synthetic-secret-zzz"), "{events_text}");
    assert!(!audit_text.contains("synthetic-secret-zzz"), "{audit_text}");

    // Trigger (the fake wake sink is the real Superbot internal queue): the
    // workspace event is written and the main worker runs a model turn; the
    // user-visible reply is the real model output, not host-composed.
    let before_assistant = role_texts(&harness.snapshot(), "assistant");
    let outcome = harness
        .superbot
        .trigger_schedule(
            "sch-fake-1",
            "每日周报汇总",
            "汇总 workspace 文件 token=synthetic-secret-trig",
            START,
        )
        .expect("trigger");
    assert!(outcome.event_seq > 0);
    assert_eq!(outcome.schedule_id, "sch-fake-1");
    harness.reasoner.push(json!({
        "reply": "定时任务处理结果：已汇总 3 个文件。",
        "operations": []
    }));
    assert!(
        wait_until(
            || role_texts(&harness.snapshot(), "assistant")
                .iter()
                .any(|text| text == "定时任务处理结果：已汇总 3 个文件。"),
            5_000
        ),
        "model turn after schedule trigger did not run"
    );
    let after_assistant = role_texts(&harness.snapshot(), "assistant");
    assert_eq!(
        after_assistant.len(),
        before_assistant.len() + 1,
        "exactly one model-generated reply: {after_assistant:?}"
    );
    let all_events = events(&harness.data_dir);
    let trigger_events: Vec<&Value> = all_events
        .iter()
        .filter(|event| event["kind"] == json!("schedule_triggered"))
        .collect();
    assert_eq!(trigger_events.len(), 1);
    assert_eq!(trigger_events[0]["payload"]["scheduleId"], json!("sch-fake-1"));
    assert_eq!(trigger_events[0]["payload"]["title"], json!("每日周报汇总"));
    assert!(
        trigger_events[0]["payload"]["promptSummary"]
            .as_str()
            .unwrap_or_default()
            .contains("token=***")
    );
    assert!(
        trigger_events[0]["payload"]["promptSummary"]
            .as_str()
            .unwrap_or_default()
            .contains("汇总 workspace 文件")
    );
    let after_text =
        std::fs::read_to_string(workspace_root(&harness.data_dir).join("events.jsonl"))
            .unwrap_or_default();
    assert!(!after_text.contains("synthetic-secret-trig"), "{after_text}");
    let requests = harness.requests();
    let last_prompt = &requests.last().expect("model request").prompt;
    assert!(last_prompt.contains("【定时触发】"), "{last_prompt}");
    assert!(last_prompt.contains("sch-fake-1"), "{last_prompt}");
    assert!(last_prompt.contains("汇总 workspace 文件"), "{last_prompt}");
    // Real guard: an empty schedule prompt or id cannot wake anything.
    assert!(harness
        .superbot
        .trigger_schedule("sch-fake-1", "t", "   ", START)
        .is_err());
    harness.cleanup();
}

#[test]
fn schedule_create_rejects_invalid_cron_at_and_ambiguous_inputs() {
    let harness = make("schedule-invalid");
    let fake = FakeScheduleService::new();
    harness.superbot.set_schedule_service(fake.clone());
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "schedule.create", "arguments": { "title": "只有标题" }, "callId": "c1" },
            { "name": "schedule.create", "arguments": {
                "title": "坏 cron", "cron": "not a cron"
            }, "callId": "c2" },
            { "name": "schedule.create", "arguments": {
                "title": "过去时间", "at": 1
            }, "callId": "c3" },
            { "name": "schedule.create", "arguments": {
                "title": "双触发", "cron": "0 9 * * *", "at": 1
            }, "callId": "c4" }
            ,
            { "name": "schedule.cancel", "arguments": { "scheduleId": "sch-missing" }, "callId": "c5" }
        ]
    }));
    harness
        .reasoner
        .push(json!({ "reply": "定时创建参数无效，已读取真实错误。", "operations": [] }));

    harness.send("尝试非法定时参数");

    let prompt = &harness.requests()[1].prompt;
    assert!(prompt.contains("至少需要 cron 或 at"), "{prompt}");
    assert!(prompt.contains("cron 表达式无效"), "{prompt}");
    assert!(prompt.contains("Unix 毫秒时间戳"), "{prompt}");
    assert!(prompt.contains("只能给一个"), "{prompt}");
    assert!(prompt.contains("未找到定时触发 sch-missing"), "{prompt}");
    assert!(fake.created().is_empty(), "no service create call on invalid input");
    let results: Vec<bool> = events(&harness.data_dir)
        .into_iter()
        .filter(|event| event["kind"] == json!("tool_result"))
        .map(|event| event["payload"]["ok"] == json!(true))
        .collect();
    assert_eq!(results, vec![false, false, false, false, false]);
    harness.cleanup();
}

#[test]
fn workspace_skills_prompt_summary_read_and_memory_search_work() {
    let harness = make("skills-memory");
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "workspace.write", "arguments": {
                "path": "skills/writer/SKILL.md",
                "content": "---\nname: writer\ndescription: 写出简短周报\n---\n# writer\n正文说明\n"
            }, "callId": "w1" },
            { "name": "workspace.write", "arguments": {
                "path": "skills/script/SKILL.md",
                "content": "#!/bin/sh\ntouch should-not-run\n"
            }, "callId": "w2" },
            { "name": "workspace.write", "arguments": {
                "path": "notes.md",
                "content": "季度目标：完成 Anvi 多 Agent 与 Skills 接入\n凭据 token=synthetic-secret-note 不进入检索快照\n"
            }, "callId": "w3" }
        ]
    }));
    harness
        .reasoner
        .push(json!({ "reply": "已写入技能与笔记。", "operations": [] }));
    harness.send("写入技能和笔记");

    let snapshot = harness.snapshot();
    let skills = &snapshot["workspace"]["skills"];
    assert_eq!(skills["count"], json!(1), "{skills}");
    assert_eq!(skills["rejected"], json!(1), "{skills}");
    assert_eq!(skills["items"][0]["path"], json!("skills/writer/SKILL.md"));
    assert_eq!(skills["items"][0]["name"], json!("writer"));
    assert_eq!(skills["items"][0]["description"], json!("写出简短周报"));

    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "memory.search", "arguments": { "query": "季度目标 token" }, "callId": "m1" },
            { "name": "workspace.read", "arguments": { "path": "skills/writer/SKILL.md" }, "callId": "r1" }
        ]
    }));
    harness.reasoner.push(json!({
        "reply": "已按技能说明和笔记完成检索。",
        "operations": []
    }));
    harness.send("用技能检索笔记");

    let requests = harness.requests();
    assert_eq!(requests.len(), 4, "{}", requests.len());
    let turn2_base = &requests[2].prompt;
    assert!(turn2_base.contains("【可用技能】"), "{turn2_base}");
    assert!(
        turn2_base.contains("skills/writer/SKILL.md：writer — 写出简短周报"),
        "{turn2_base}"
    );
    assert!(turn2_base.contains("workspace.read"), "{turn2_base}");
    assert!(turn2_base.contains("已忽略 1 个无效技能条目"), "{turn2_base}");
    assert!(turn2_base.contains("skills/script/SKILL.md"), "{turn2_base}");
    let tool_section = &requests[3].prompt;
    assert!(tool_section.contains("workspaceFiles"), "{tool_section}");
    assert!(tool_section.contains("notes.md"), "{tool_section}");
    assert!(tool_section.contains("季度目标"), "{tool_section}");
    assert!(tool_section.contains("token=***"), "{tool_section}");
    assert!(!tool_section.contains("synthetic-secret-note"), "{tool_section}");
    assert!(tool_section.contains("写出简短周报"), "{tool_section}");
    assert!(tool_section.contains("先给结论"), "{tool_section}");
    // The shebang skill and any script beside skills are never executed.
    assert!(!harness.root.join("should-not-run").exists());
    assert!(!harness.data_dir.join("should-not-run").exists());
    assert!(
        !workspace_root(&harness.data_dir)
            .join("should-not-run")
            .exists()
    );
    let events_text = std::fs::read_to_string(workspace_root(&harness.data_dir).join("events.jsonl"))
        .unwrap_or_default();
    let audit_text = std::fs::read_to_string(workspace_root(&harness.data_dir).join("audit.jsonl"))
        .unwrap_or_default();
    assert!(!events_text.contains("synthetic-secret-note"), "{events_text}");
    assert!(!audit_text.contains("synthetic-secret-note"), "{audit_text}");
    let audit = audits(&harness.data_dir);
    assert!(
        audit
            .iter()
            .any(|entry| entry["tool"] == json!("memory.search") && entry["decision"] == json!("allow")),
        "{audit:?}"
    );
    harness.cleanup();
}


#[test]
fn agent_wait_reports_real_failure_and_cancel_error_is_not_faked_as_stopped() {
    let harness = make("agent-honest-errors");
    let fake = FakeAgentService::new();
    fake.push_dispatch(Ok(AgentDispatchOutcome {
        run_id: "run-fail-1".into(),
        state: "running".into(),
        text: String::new(),
        error: None,
    }));
    fake.push_tick(
        "run-fail-1",
        AgentTickOutcome {
            terminal: true,
            delivered: true,
            ok: false,
            detail: "子代理运行失败：权限不足".into(),
            state: Some("failed".into()),
        },
    );
    fake.push_dispatch(Ok(AgentDispatchOutcome {
        run_id: "run-run2".into(),
        state: "running".into(),
        text: String::new(),
        error: None,
    }));
    fake.push_cancel(Err("核心拒绝终止该运行（模拟）".into()));
    harness.superbot.set_agent_service(fake.clone());
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": "agent.spawn",
            "arguments": { "role": "researcher", "goal": "会失败的子代理" },
            "callId": "spawn-1"
        }]
    }));
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "agent.wait", "arguments": {
                "agentId": "anvi-agent-1", "timeoutMs": 500
            }, "callId": "wait-1" },
            { "name": "agent.spawn", "arguments": {
                "role": "worker", "goal": "第二个子代理"
            }, "callId": "spawn-2" }
        ]
    }));
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "agent.stop", "arguments": {
                "agentId": "anvi-agent-2", "reason": "尝试停止"
            }, "callId": "stop-1" },
            { "name": "agent.wait", "arguments": {
                "agentId": "anvi-agent-2"
            }, "callId": "wait-2" }
        ]
    }));
    harness.reasoner.push(json!({
        "reply": "子代理失败与停止失败都如实返回了真实错误。",
        "operations": []
    }));

    harness.send("观察失败与停止错误");

    // The failed tick is reported as a real failure, with the bus message and event.
    let after_wait = &harness.requests()[2].prompt;
    assert!(after_wait.contains("状态 failed"), "{after_wait}");
    assert!(after_wait.contains("子代理失败（agentId=anvi-agent-1）"), "{after_wait}");
    assert!(after_wait.contains("子代理运行失败：权限不足"), "{after_wait}");

    // The failed cancel is not faked: the record stays running, the tool result
    // is a real failure, and a later wait reports the same still-running state.
    let stopped = &harness.requests()[3].prompt;
    assert!(stopped.contains("停止子代理 anvi-agent-2 失败"), "{stopped}");
    assert!(stopped.contains("核心拒绝终止"), "{stopped}");
    assert!(stopped.contains("状态 running"), "{stopped}");
    assert!(stopped.contains("\"timedOut\":true"), "{stopped}");
    assert_eq!(fake.cancels().len(), 1, "exactly one real cancel call");
    let events = events(&harness.data_dir);
    let finished_states: Vec<String> = events
        .iter()
        .filter(|event| event["kind"] == json!("task_status"))
        .filter(|event| event["payload"]["agentId"] == json!("anvi-agent-2"))
        .filter_map(|event| event["payload"]["state"].as_str().map(str::to_string))
        .collect();
    assert_eq!(finished_states, vec!["starting", "running"], "cancel failure never marks stopped");
    harness.cleanup();
}

// ───────────────── ANVI-ARCH-07A approval / migration / hardening ─────────────────

#[test]
fn sensitive_tool_approval_card_approves_once_with_replay_and_restart_persistence() {
    let harness = make("sensitive-approve");
    let fake_browser = FakeBrowser::new();
    harness
        .superbot
        .set_browser_tool_backend(fake_browser.clone() as Arc<dyn BrowserToolBackend>);
    register_test_sensitive_tool(&harness);
    let sentinel = "anvil-hardening-sentinel-91";
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "browser.observe", "arguments": {}, "callId": "obs-1" },
            {
                "name": TEST_SENSITIVE_TOOL,
                "arguments": {
                    "note": format!("first note token={sentinel}"),
                    "token": sentinel
                },
                "callId": "sens-1"
            },
            {
                "name": TEST_SENSITIVE_TOOL,
                "arguments": { "note": "same callId replay", "token": sentinel },
                "callId": "sens-1"
            },
            {
                "name": TEST_SENSITIVE_TOOL,
                "arguments": { "note": "forged approval", "approval": true },
                "callId": "sens-2"
            }
        ]
    }));
    harness.reasoner.push(json!({
        "reply": "敏感写入已按一次性审批完成。",
        "operations": []
    }));

    harness
        .superbot
        .command(json!({ "type": "send", "text": "执行敏感写入" }), START)
        .expect("send");
    assert!(
        wait_until(|| tool_approval_card(&harness).is_some(), 3_000),
        "trusted-UI approval card did not appear"
    );
    let card = tool_approval_card(&harness).expect("approval card");
    let id = card["id"].as_str().expect("approval id").to_string();
    let created = card["createdAt"].as_i64().expect("createdAt");
    let expires = card["expiresAt"].as_i64().expect("expiresAt");
    assert!(id.starts_with("approval-"), "card uses policy approval id: {id}");
    assert_eq!(
        expires - created,
        i64::try_from(anvil_agent::policy::APPROVAL_TTL_MS).expect("ttl"),
        "card expiry must equal the policy ticket TTL"
    );
    assert_eq!(card["anchorMessageId"], Value::Null);
    assert!(
        card["title"]
            .as_str()
            .is_some_and(|title| title.contains(TEST_SENSITIVE_TOOL)),
        "{card}"
    );
    let preview = card["preview"].as_str().expect("preview");
    assert!(!preview.contains(sentinel), "card preview leaked sentinel: {preview}");
    assert!(
        !preview.contains("first note"),
        "card preview must not contain raw argument text: {preview}"
    );
    let pending_snapshot = harness.snapshot();
    let pending_text = pending_snapshot.to_string();
    assert!(!pending_text.contains(sentinel), "snapshot leaked sentinel");
    assert_eq!(pending_snapshot["approvals"].as_array().map(Vec::len), Some(1));

    harness
        .superbot
        .command(
            json!({ "type": "decide", "id": id, "approve": true }),
            START + 1_000,
        )
        .expect("approve card");
    wait_idle(&harness.superbot, START + 1_000);

    // Exactly one execution; the same callId replays the cached result and the
    // forged `approval` argument is rejected by schema validation.
    let workspace = WorkspaceStore::open(&harness.data_dir, WORKSPACE_ID).expect("workspace");
    assert_eq!(
        workspace
            .read_file(TEST_SENSITIVE_COUNT_FILE)
            .expect("execution counter"),
        "1"
    );

    let events = events(&harness.data_dir);
    let requested: Vec<&Value> = events
        .iter()
        .filter(|event| event["kind"] == json!("approval_requested"))
        .collect();
    assert_eq!(requested.len(), 1, "replay must not mint a second card: {events:?}");
    assert_eq!(requested[0]["payload"]["approvalId"], json!(id));
    assert_eq!(requested[0]["payload"]["tool"], json!(TEST_SENSITIVE_TOOL));
    let decided: Vec<&Value> = events
        .iter()
        .filter(|event| event["kind"] == json!("approval_decided"))
        .collect();
    assert_eq!(decided.len(), 1, "{events:?}");
    assert_eq!(decided[0]["payload"]["approvalId"], json!(id));
    assert_eq!(decided[0]["payload"]["decision"], json!("approved"));
    assert!(decided[0]["payload"]["grantId"].is_string());
    let results: Vec<&Value> = events
        .iter()
        .filter(|event| {
            event["kind"] == json!("tool_result")
                && event["payload"]["name"] == json!(TEST_SENSITIVE_TOOL)
        })
        .collect();
    assert_eq!(results.len(), 3, "{events:?}");
    assert_eq!(results[0]["payload"]["ok"], json!(true));
    assert_eq!(results[1]["payload"]["ok"], json!(true), "same callId replays ok");
    assert_eq!(results[2]["payload"]["ok"], json!(false), "forged approval args rejected");
    assert!(
        results[2]["payload"]["error"]
            .as_str()
            .unwrap_or_default()
            .contains("工具调用无效"),
        "{results:?}"
    );

    let audit = audits(&harness.data_dir);
    let sensitive_entries: Vec<&Value> = audit
        .iter()
        .filter(|entry| entry["tool"] == json!(TEST_SENSITIVE_TOOL))
        .collect();
    assert!(
        sensitive_entries.iter().any(|entry| {
            entry["decision"] == json!("require_approval")
                && entry["untrustedContext"] == json!(true)
        }),
        "untrusted page output must not bypass explicit approval: {audit:?}"
    );
    assert!(
        sensitive_entries
            .iter()
            .any(|entry| entry["decision"] == json!("allow") && entry.get("grantId").is_some()),
        "approval must grant exactly once with a grant id: {audit:?}"
    );
    assert!(
        sensitive_entries
            .iter()
            .any(|entry| entry["decision"] == json!("replay")),
        "same callId replay is audited: {audit:?}"
    );

    let snapshot = harness.snapshot();
    assert!(snapshot["approvals"].as_array().expect("approvals").is_empty());
    let history = snapshot["approvalHistory"].as_array().expect("history");
    assert_eq!(history.len(), 1, "{snapshot}");
    assert_eq!(history[0]["id"], json!(id));
    assert_eq!(history[0]["taskId"], json!(""));
    assert_eq!(history[0]["anchorMessageId"], Value::Null);
    assert_eq!(history[0]["decision"], json!("approved"));
    assert!(!history[0]["preview"].as_str().unwrap_or_default().contains(sentinel));
    assert_eq!(snapshot["workspace"]["plan"]["goal"], json!(""));

    let requests = harness.requests();
    assert_eq!(requests.len(), 2, "one tool round then final reply");
    assert!(requests[1].prompt.contains("【工具调用与结果】"));
    assert!(requests[1].prompt.contains("测试敏感写入第 1 次执行"));
    let events_text = std::fs::read_to_string(
        workspace_root(&harness.data_dir).join("events.jsonl"),
    )
    .expect("events text");
    let audit_text =
        std::fs::read_to_string(workspace_root(&harness.data_dir).join("audit.jsonl"))
            .expect("audit text");
    let state_text = std::fs::read_to_string(
        harness.data_dir.join("superbot").join("state.json"),
    )
    .expect("state text");
    let logs = harness.backend.logs.lock().unwrap().join("\n");
    let prompt_text = requests
        .iter()
        .map(|request| format!("{}\n{}", request.system, request.prompt))
        .collect::<Vec<_>>()
        .join("\n");
    for (label, text) in [
        ("snapshot", snapshot.to_string()),
        ("events", events_text),
        ("audit", audit_text),
        ("state", state_text),
        ("prompt", prompt_text),
        ("logs", logs),
    ] {
        assert!(!text.contains(sentinel), "sentinel leaked into {label}");
    }

    // Replaying the decided approval id is rejected without side effects.
    assert!(
        harness
            .superbot
            .command(
                json!({ "type": "decide", "id": id, "approve": true }),
                START + 2_000
            )
            .is_err()
    );

    // Restart: approval history persists, pending cards stay empty, the old id
    // is still rejected and the side effect is never replayed.
    harness.superbot.shutdown();
    let (backend2, backend2_inner) = LoopBackend::new();
    let (reasoner2, _requests2) = ScriptedReasoner::new();
    let reasoner_trait2: Arc<dyn Reasoner> = reasoner2.clone();
    let restarted = Superbot::new(
        harness.data_dir.clone(),
        backend2,
        reasoner_trait2,
        START + 3_000,
    );
    let restored = restarted.snapshot(START + 3_000).expect("restored snapshot");
    assert!(restored["approvals"].as_array().expect("approvals").is_empty());
    let history = restored["approvalHistory"].as_array().expect("history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0]["id"], json!(id));
    assert_eq!(history[0]["decision"], json!("approved"));
    assert!(
        restarted
            .command(
                json!({ "type": "decide", "id": id, "approve": true }),
                START + 3_000
            )
            .is_err()
    );
    assert!(
        backend2_inner.logs.lock().unwrap().is_empty(),
        "restart must not replay or log side effects"
    );
    let reopened = WorkspaceStore::open(&harness.data_dir, WORKSPACE_ID).expect("reopen");
    assert_eq!(
        reopened
            .read_file(TEST_SENSITIVE_COUNT_FILE)
            .expect("execution counter"),
        "1"
    );
    restarted.shutdown();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[test]
fn sensitive_tool_approval_denial_blocks_execution_and_is_audited() {
    let harness = make("sensitive-deny");
    register_test_sensitive_tool(&harness);
    let sentinel = "anvil-hardening-deny-sentinel-92";
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": TEST_SENSITIVE_TOOL,
            "arguments": {
                "note": format!("deny note token={sentinel}"),
                "token": sentinel
            },
            "callId": "sens-deny"
        }]
    }));
    harness.reasoner.push(json!({
        "reply": "敏感写入被拒绝，未执行。",
        "operations": []
    }));
    harness
        .superbot
        .command(json!({ "type": "send", "text": "执行敏感写入" }), START)
        .expect("send");
    assert!(
        wait_until(|| tool_approval_card(&harness).is_some(), 3_000),
        "approval card did not appear"
    );
    let card = tool_approval_card(&harness).expect("card");
    let id = card["id"].as_str().expect("id").to_string();
    harness
        .superbot
        .command(
            json!({ "type": "decide", "id": id, "approve": false }),
            START + 1_000,
        )
        .expect("deny card");
    wait_idle(&harness.superbot, START + 1_000);

    let workspace = WorkspaceStore::open(&harness.data_dir, WORKSPACE_ID).expect("workspace");
    assert!(
        workspace.read_file(TEST_SENSITIVE_COUNT_FILE).is_err(),
        "denied sensitive tool must never execute"
    );
    let events = events(&harness.data_dir);
    let decided: Vec<&Value> = events
        .iter()
        .filter(|event| event["kind"] == json!("approval_decided"))
        .collect();
    assert_eq!(decided.len(), 1, "{events:?}");
    assert_eq!(decided[0]["payload"]["decision"], json!("denied"));
    let results: Vec<&Value> = events
        .iter()
        .filter(|event| {
            event["kind"] == json!("tool_result")
                && event["payload"]["name"] == json!(TEST_SENSITIVE_TOOL)
        })
        .collect();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["payload"]["ok"], json!(false));
    assert!(
        results[0]["payload"]["error"]
            .as_str()
            .unwrap_or_default()
            .contains("审批被拒绝"),
        "{results:?}"
    );

    let audit = audits(&harness.data_dir);
    let entries: Vec<&Value> = audit
        .iter()
        .filter(|entry| entry["tool"] == json!(TEST_SENSITIVE_TOOL))
        .collect();
    assert!(entries.iter().any(|entry| entry["decision"] == json!("require_approval")));
    assert!(entries.iter().any(|entry| entry["decision"] == json!("deny")));
    assert!(
        !entries
            .iter()
            .any(|entry| entry["decision"] == json!("allow") && entry.get("grantId").is_some()),
        "denial must not mint a grant: {audit:?}"
    );

    let snapshot = harness.snapshot();
    assert!(snapshot["approvals"].as_array().expect("approvals").is_empty());
    let history = snapshot["approvalHistory"].as_array().expect("history");
    assert_eq!(history.len(), 1, "{snapshot}");
    assert_eq!(history[0]["id"], json!(id));
    assert_eq!(history[0]["decision"], json!("rejected"));
    assert_eq!(history[0]["taskId"], json!(""));
    assert!(!history[0]["preview"].as_str().unwrap_or_default().contains(sentinel));
    let prompt_text = harness
        .requests()
        .iter()
        .map(|request| request.prompt.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(prompt_text.contains("审批被拒绝"), "{prompt_text}");
    for (label, text) in [
        ("snapshot", snapshot.to_string()),
        ("events", std::fs::read_to_string(workspace_root(&harness.data_dir).join("events.jsonl")).expect("events")),
        ("audit", std::fs::read_to_string(workspace_root(&harness.data_dir).join("audit.jsonl")).expect("audit")),
        ("prompt", prompt_text),
    ] {
        assert!(!text.contains(sentinel), "sentinel leaked into {label}");
    }
    harness.cleanup();
}

#[test]
fn sensitive_tool_approval_expiry_and_cancellation_wake_bounded_without_execution() {
    // 1. Gate timeout with a short test TTL: card drops, expired history and
    // audit deny are written, nothing executes.
    let expired = make("sensitive-expire");
    expired.superbot.set_host_approval_gate(Arc::new(
        SuperbotUiApprovalGate::with_ttl_ms(Arc::downgrade(&expired.superbot), 120),
    ));
    register_test_sensitive_tool(&expired);
    expired.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": TEST_SENSITIVE_TOOL,
            "arguments": { "note": "expiry" },
            "callId": "sens-expire"
        }]
    }));
    expired.reasoner.push(json!({
        "reply": "敏感写入审批已过期，未执行。",
        "operations": []
    }));
    let started = Instant::now();
    expired
        .superbot
        .command(json!({ "type": "send", "text": "等待审批过期" }), START)
        .expect("send");
    assert!(
        wait_until(
            || expired
                .superbot
                .snapshot(START)
                .map(|snapshot| snapshot["busy"] == json!(false))
                .unwrap_or(false),
            3_000
        ),
        "expired approval turn did not finish"
    );
    assert!(
        started.elapsed() < Duration::from_millis(1_500),
        "short TTL approval expiry waited too long: {:?}",
        started.elapsed()
    );
    let snapshot = expired.snapshot();
    assert!(snapshot["approvals"].as_array().expect("approvals").is_empty());
    let history = snapshot["approvalHistory"].as_array().expect("history");
    assert_eq!(history.len(), 1, "{snapshot}");
    assert_eq!(history[0]["decision"], json!("expired"));
    let workspace = WorkspaceStore::open(&expired.data_dir, WORKSPACE_ID).expect("workspace");
    assert!(workspace.read_file(TEST_SENSITIVE_COUNT_FILE).is_err());
    let events = events(&expired.data_dir);
    assert!(events.iter().any(|event| {
        event["kind"] == json!("approval_decided") && event["payload"]["decision"] == json!("expired")
    }));
    assert!(events.iter().any(|event| {
        event["kind"] == json!("tool_result")
            && event["payload"]["ok"] == json!(false)
            && event["payload"]["error"]
                .as_str()
                .unwrap_or_default()
                .contains("审批已过期")
    }));
    let audit = audits(&expired.data_dir);
    assert!(audit.iter().any(|entry| {
        entry["tool"] == json!(TEST_SENSITIVE_TOOL)
            && entry["decision"] == json!("require_approval")
    }));
    assert!(audit.iter().any(|entry| {
        entry["tool"] == json!(TEST_SENSITIVE_TOOL) && entry["decision"] == json!("deny")
    }));
    expired.cleanup();

    // 2. Disable while waiting: wakes immediately, no history row, no side effect.
    let disabled = make("sensitive-disable");
    register_test_sensitive_tool(&disabled);
    disabled.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": TEST_SENSITIVE_TOOL,
            "arguments": { "note": "disable" },
            "callId": "sens-disable"
        }]
    }));
    disabled.reasoner.push(json!({
        "reply": "不应到达这里。",
        "operations": []
    }));
    disabled
        .superbot
        .command(json!({ "type": "send", "text": "等待审批时停用" }), START)
        .expect("send");
    assert!(wait_until(|| tool_approval_card(&disabled).is_some(), 3_000));
    let started = Instant::now();
    disabled
        .superbot
        .command(
            json!({ "type": "configure", "enabled": false }),
            START + 1_000,
        )
        .expect("disable");
    wait_idle(&disabled.superbot, START + 1_000);
    assert!(
        started.elapsed() < Duration::from_millis(1_500),
        "disable did not wake the approval waiter: {:?}",
        started.elapsed()
    );
    let snapshot = disabled.snapshot();
    assert!(snapshot["approvals"].as_array().expect("approvals").is_empty());
    assert!(snapshot["approvalHistory"].as_array().expect("history").is_empty());
    assert!(role_texts(&snapshot, "assistant").is_empty());
    let workspace = WorkspaceStore::open(&disabled.data_dir, WORKSPACE_ID).expect("workspace");
    assert!(workspace.read_file(TEST_SENSITIVE_COUNT_FILE).is_err());
    disabled.cleanup();

    // 3. Global user stop while waiting: wakes immediately and records the stop.
    let stopped = make("sensitive-stop");
    register_test_sensitive_tool(&stopped);
    stopped.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": TEST_SENSITIVE_TOOL,
            "arguments": { "note": "stop" },
            "callId": "sens-stop"
        }]
    }));
    stopped
        .superbot
        .command(json!({ "type": "send", "text": "等待审批时停止" }), START)
        .expect("send");
    assert!(wait_until(|| tool_approval_card(&stopped).is_some(), 3_000));
    let started = Instant::now();
    stopped
        .superbot
        .command(json!({ "type": "stop" }), START + 1_000)
        .expect("stop");
    wait_idle(&stopped.superbot, START + 1_000);
    assert!(
        started.elapsed() < Duration::from_millis(1_500),
        "user stop did not wake the approval waiter: {:?}",
        started.elapsed()
    );
    let snapshot = stopped.snapshot();
    assert!(snapshot["approvals"].as_array().expect("approvals").is_empty());
    assert!(snapshot["approvalHistory"].as_array().expect("history").is_empty());
    assert!(
        role_texts(&snapshot, "system")
            .iter()
            .any(|line| line.contains("用户已停止本轮工具循环")),
        "{snapshot}"
    );
    assert!(role_texts(&snapshot, "assistant").is_empty());
    let workspace = WorkspaceStore::open(&stopped.data_dir, WORKSPACE_ID).expect("workspace");
    assert!(workspace.read_file(TEST_SENSITIVE_COUNT_FILE).is_err());
    stopped.cleanup();

    // 4. Host shutdown while waiting: bounded join, no execution.
    let shutdown = make("sensitive-shutdown");
    register_test_sensitive_tool(&shutdown);
    shutdown.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": TEST_SENSITIVE_TOOL,
            "arguments": { "note": "shutdown" },
            "callId": "sens-shutdown"
        }]
    }));
    shutdown
        .superbot
        .command(json!({ "type": "send", "text": "等待审批时关闭" }), START)
        .expect("send");
    assert!(wait_until(|| tool_approval_card(&shutdown).is_some(), 3_000));
    let started = Instant::now();
    shutdown.superbot.shutdown();
    assert!(
        started.elapsed() < Duration::from_millis(2_000),
        "shutdown did not wake the approval waiter: {:?}",
        started.elapsed()
    );
    let workspace = WorkspaceStore::open(&shutdown.data_dir, WORKSPACE_ID).expect("workspace");
    assert!(workspace.read_file(TEST_SENSITIVE_COUNT_FILE).is_err());
    let _ = std::fs::remove_dir_all(&shutdown.root);
}

#[test]
fn pending_tool_approval_is_dropped_on_restart_without_execution() {
    let harness = make("sensitive-restart-pending");
    register_test_sensitive_tool(&harness);
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": TEST_SENSITIVE_TOOL,
            "arguments": { "note": "restart pending" },
            "callId": "sens-restart"
        }]
    }));
    harness
        .superbot
        .command(json!({ "type": "send", "text": "重启前待审批" }), START)
        .expect("send");
    assert!(wait_until(|| tool_approval_card(&harness).is_some(), 3_000));
    let id = tool_approval_card(&harness).expect("card")["id"]
        .as_str()
        .expect("id")
        .to_string();

    let state_path = harness.data_dir.join("superbot").join("state.json");
    assert!(wait_until(|| state_path.is_file(), 2_000), "state persisted after send");
    let saved = std::fs::read(&state_path).expect("state bytes");
    let restart_root = scratch("sensitive-restart-copy");
    std::fs::create_dir_all(restart_root.join("data").join("superbot")).expect("copy state dir");
    std::fs::write(
        restart_root.join("data").join("superbot").join("state.json"),
        &saved,
    )
    .expect("copy state");

    let (backend2, backend2_inner) = LoopBackend::new();
    let (reasoner2, requests2) = ScriptedReasoner::new();
    let reasoner_trait2: Arc<dyn Reasoner> = reasoner2.clone();
    let restarted = Superbot::new(
        restart_root.join("data"),
        backend2,
        reasoner_trait2,
        START + 100,
    );
    let restored = restarted.snapshot(START + 100).expect("restored snapshot");
    assert!(restored["approvals"].as_array().expect("approvals").is_empty());
    assert!(
        restarted
            .command(
                json!({ "type": "decide", "id": id, "approve": true }),
                START + 100
            )
            .is_err(),
        "old pending approval id is rejected after restart"
    );
    assert!(requests2.lock().unwrap().is_empty(), "restart never wakes the model");
    assert!(backend2_inner.logs.lock().unwrap().is_empty());
    assert!(role_texts(&restored, "assistant").is_empty());
    assert!(role_texts(&restored, "system").is_empty());
    assert_eq!(restored["approvals"], json!([]));
    restarted.shutdown();

    // Release the original waiting worker; shutdown cancels its pending card.
    harness.superbot.shutdown();
    let _ = std::fs::remove_dir_all(&harness.root);
    let _ = std::fs::remove_dir_all(&restart_root);
}

#[test]
fn policy_scopes_are_exact_and_untrusted_context_never_bypasses_approval() {
    use anvil_agent::policy::{Authorization, GrantKind, PolicyRequest, RiskClass};
    let mut policy = TurnPolicy::new(None);
    let request = |tool: &str, risk: RiskClass, scope: &str| {
        PolicyRequest::new(anvil_agent::AgentId::anvi(), tool, risk, scope)
    };
    let browser_scope = "browser:workspace-default";
    let write = request("browser.act", RiskClass::Write, browser_scope);
    assert!(matches!(
        policy.authorize_for_test(&write),
        Ok(Authorization::Execute { grant_id: Some(_) })
    ));
    for wrong_scope in [
        "browser:other-session",
        "browser:workspace-default-extra",
        "workspace:other",
        "browser:",
    ] {
        let wrong = request("browser.act", RiskClass::Write, wrong_scope);
        assert!(
            matches!(
                policy.authorize_for_test(&wrong),
                Ok(Authorization::RequireApproval { .. })
            ),
            "scope {wrong_scope} must not inherit the host browser grant"
        );
    }
    let read = request("browser.observe", RiskClass::Read, browser_scope);
    assert!(matches!(
        policy.authorize_for_test(&read),
        Ok(Authorization::Execute { grant_id: None })
    ));

    // Untrusted external content taints the request and cannot reuse a
    // standing grant; only an explicit one-shot ticket authorizes it.
    let untrusted_write = request("browser.act", RiskClass::Write, browser_scope).untrusted();
    assert!(matches!(
        policy.authorize_for_test(&untrusted_write),
        Ok(Authorization::RequireApproval { .. })
    ));
    let sensitive =
        request("browser.act", RiskClass::SensitiveWrite, browser_scope).untrusted();
    let approval_id = match policy.authorize_for_test(&sensitive) {
        Ok(Authorization::RequireApproval { approval_id, .. }) => approval_id,
        other => panic!("expected explicit approval, got {other:?}"),
    };
    assert!(
        policy
            .approve_for_test(&approval_id, GrantKind::Session)
            .is_err(),
        "sensitive_write can never be granted as session"
    );
    assert!(
        policy
            .approve_for_test(&approval_id, GrantKind::Time { ttl_ms: 60_000 })
            .is_err(),
        "sensitive_write can never be time-granted"
    );
    let grant = policy
        .approve_for_test(&approval_id, GrantKind::Once)
        .expect("one-shot approval");
    assert!(matches!(
        policy.authorize_for_test(&sensitive),
        Ok(Authorization::Execute { grant_id: Some(id) }) if id == grant.id
    ));
    assert!(
        matches!(
            policy.authorize_for_test(&sensitive),
            Ok(Authorization::RequireApproval { .. })
        ),
        "one-shot grant is consumed after exactly one execution"
    );
}

#[test]
fn legacy_state_and_arch_workspace_coexist_across_restart_without_replay() {
    use anvil_agent::policy::{AuditDecision, AuditEntry, AuditLog as _, RiskClass, WorkspaceAuditLog};
    use anvil_agent::{AgentId, EventDraft, EventKind, Plan};

    let root = scratch("legacy-coexist");
    let data_dir = root.join("data");
    let now = START;
    std::fs::create_dir_all(data_dir.join("superbot")).expect("legacy state dir");
    let legacy = json!({
        "config": { "enabled": true, "proactive": false, "idleMinutes": 60 },
        "messages": [
            { "id": "msg-old", "role": "user", "text": "旧消息", "at": now - 1_000 }
        ],
        "tasks": [
            { "id": "task-old", "kind": "browser", "title": "旧完成", "status": "completed", "detail": "旧结果" },
            { "id": "task-wait", "kind": "action", "title": "旧等待", "status": "awaiting_approval", "detail": "等待用户确认" }
        ],
        "pending": [{
            "id": "pending-old",
            "key": "旧待决策|旧背景",
            "title": "旧待决策",
            "background": "旧背景",
            "options": ["A"],
            "next": "N",
            "at": now - 500
        }],
        "approvalHistory": [{
            "id": "ap-old",
            "taskId": "task-old",
            "title": "旧审批",
            "preview": "旧预览",
            "decision": "approved",
            "decidedAt": now - 250
        }],
        "resolvedApprovals": ["ap-old"],
        "seq": 7
    });
    std::fs::write(
        data_dir.join("superbot").join("state.json"),
        serde_json::to_string_pretty(&legacy).expect("encode legacy"),
    )
    .expect("write legacy state");

    let mut workspace = WorkspaceStore::open(&data_dir, WORKSPACE_ID).expect("seed workspace");
    workspace.write_file("notes.md", "existing note").expect("seed file");
    let mut plan =
        Plan::new("plan-1", "旧计划目标", u64::try_from(now).expect("now")).expect("seed plan");
    plan.add_step("step-1", "旧步骤", u64::try_from(now).expect("now"))
        .expect("seed step");
    workspace.save_plan(&plan).expect("save plan");
    workspace
        .append_event(
            EventDraft::new(
                EventKind::UserMessage,
                AgentId::user(),
                json!({ "text": "旧事件" }),
            )
            .expect("seed draft"),
        )
        .expect("seed event");
    WorkspaceAuditLog::new(workspace.audit_log_path())
        .append(
            &AuditEntry::new(
                u64::try_from(now).expect("now"),
                AgentId::host(),
                "workspace.write",
                RiskClass::Write,
                AuditDecision::Allow,
                "path=notes.md",
                "seeded audit",
            ),
        )
        .expect("seed audit");
    let seeded_events = std::fs::read_to_string(workspace.root().join("events.jsonl"))
        .expect("seeded events");
    let seeded_audit =
        std::fs::read_to_string(workspace.audit_log_path()).expect("seeded audit text");

    let (backend, backend_inner) = LoopBackend::new();
    let (reasoner, requests) = ScriptedReasoner::new();
    let reasoner_trait: Arc<dyn Reasoner> = reasoner.clone();
    let superbot = Superbot::new(data_dir.clone(), backend, reasoner_trait, now);
    let restarted_snapshot = superbot.snapshot(now + 100).expect("snapshot");

    assert_eq!(restarted_snapshot["enabled"], json!(true));
    assert_eq!(role_texts(&restarted_snapshot, "user"), vec!["旧消息"]);
    assert!(role_texts(&restarted_snapshot, "assistant").is_empty());
    assert!(role_texts(&restarted_snapshot, "system").is_empty());
    assert!(restarted_snapshot["approvals"].as_array().expect("approvals").is_empty());
    assert!(
        restarted_snapshot["tasks"]
            .as_array()
            .expect("tasks")
            .iter()
            .any(|task| task["id"] == json!("task-old") && task["status"] == json!("completed"))
    );
    let interrupted = restarted_snapshot["tasks"]
        .as_array()
        .expect("tasks")
        .iter()
        .find(|task| task["id"] == json!("task-wait"))
        .expect("interrupted task");
    assert_eq!(interrupted["status"], json!("failed"));
    assert!(
        interrupted["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("interrupted by restart")
    );
    assert_eq!(restarted_snapshot["pending"][0]["id"], json!("pending-old"));
    assert_eq!(restarted_snapshot["approvalHistory"][0]["id"], json!("ap-old"));
    assert_eq!(restarted_snapshot["approvalHistory"][0]["anchorMessageId"], Value::Null);
    assert_eq!(restarted_snapshot["workspace"]["initialized"], json!(true));
    assert_eq!(restarted_snapshot["workspace"]["plan"]["goal"], json!("旧计划目标"));
    assert_eq!(restarted_snapshot["workspace"]["files"][0], json!("notes.md"));
    assert!(
        restarted_snapshot["workspace"]["latestEventSeq"]
            .as_u64()
            .unwrap_or(0)
            >= 1
    );
    assert!(
        superbot
            .command(
                json!({ "type": "decide", "id": "ap-old", "approve": true }),
                now + 100
            )
            .is_err(),
        "pre-restart approval id must not replay"
    );

    // Legacy operations still run after the legacy state was migrated in memory.
    reasoner.push(json!({
        "reply": "旧操作已执行。",
        "operations": [{
            "op": "pending",
            "title": "迁移后的旧待决策",
            "background": "legacy operations 继续可用",
            "options": ["继续"],
            "next": "等待用户选择"
        }]
    }));
    superbot
        .command(json!({ "type": "send", "text": "执行旧操作" }), now + 200)
        .expect("legacy turn");
    wait_idle(&superbot, now + 200);

    // New tool loop works against the same workspace and legacy state survives.
    reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": "workspace.read",
            "arguments": { "path": "notes.md" },
            "callId": "read-legacy-workspace"
        }]
    }));
    reasoner.push(json!({
        "reply": "已读取原工作区文件。",
        "operations": []
    }));
    superbot
        .command(json!({ "type": "send", "text": "读取工作区" }), now + 300)
        .expect("tool turn");
    wait_idle(&superbot, now + 300);

    let after_turn = superbot.snapshot(now + 300).expect("after turn");
    let users = role_texts(&after_turn, "user");
    assert_eq!(users.len(), 3, "{after_turn}");
    assert_eq!(users[0], "旧消息");
    assert!(
        role_texts(&after_turn, "assistant")
            .iter()
            .any(|line| line == "已读取原工作区文件。"),
        "{after_turn}"
    );
    assert_eq!(after_turn["pending"].as_array().expect("pending").len(), 2);
    assert_eq!(after_turn["approvalHistory"].as_array().expect("history").len(), 1);
    assert!(
        after_turn["workspace"]["plan"]["goal"] == json!("旧计划目标"),
        "{after_turn}"
    );
    let requests = requests.lock().unwrap().clone();
    assert!(
        requests.iter().any(|request| request.prompt.contains("existing note")),
        "real workspace tool result reaches the model"
    );
    assert!(backend_inner.logs.lock().unwrap().is_empty());
    let events_after = std::fs::read_to_string(workspace_root(&data_dir).join("events.jsonl"))
        .expect("events after");
    let audit_after = std::fs::read_to_string(workspace_root(&data_dir).join("audit.jsonl"))
        .expect("audit after");
    assert!(events_after.starts_with(&seeded_events), "events append-only prefix");
    assert!(audit_after.starts_with(&seeded_audit), "audit append-only prefix");
    assert!(events_after.len() > seeded_events.len());
    assert!(audit_after.len() > seeded_audit.len());

    // Restart again: migrated state, pending choices, history and workspace all
    // persist; no task/agent is replayed.
    superbot.shutdown();
    let (backend2, backend2_inner) = LoopBackend::new();
    let (reasoner2, requests2) = ScriptedReasoner::new();
    let reasoner_trait2: Arc<dyn Reasoner> = reasoner2.clone();
    let restarted = Superbot::new(data_dir.clone(), backend2, reasoner_trait2, now + 1_000);
    let final_snapshot = restarted.snapshot(now + 1_000).expect("final snapshot");
    assert!(role_texts(&final_snapshot, "user").len() == 3);
    assert_eq!(final_snapshot["pending"].as_array().expect("pending").len(), 2);
    assert_eq!(final_snapshot["approvalHistory"][0]["id"], json!("ap-old"));
    assert_eq!(final_snapshot["workspace"]["plan"]["goal"], json!("旧计划目标"));
    assert_eq!(final_snapshot["workspace"]["files"][0], json!("notes.md"));
    assert!(requests2.lock().unwrap().is_empty(), "restart must not replay");
    assert!(backend2_inner.logs.lock().unwrap().is_empty());
    let reopened = WorkspaceStore::open(&data_dir, WORKSPACE_ID).expect("reopen");
    assert_eq!(reopened.read_file("notes.md").expect("read"), "existing note");
    restarted.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn workspace_events_and_audit_are_append_only_and_root_files_cannot_be_tampered() {
    let harness = make("append-only");
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            {
                "name": "workspace.write",
                "arguments": { "path": "notes.md", "content": "initial" },
                "callId": "seed-write"
            },
            {
                "name": "plan.update",
                "arguments": { "goal": "保护根日志", "status": "active" },
                "callId": "seed-plan"
            }
        ]
    }));
    harness.reasoner.push(json!({
        "reply": "工作区已初始化。",
        "operations": []
    }));
    harness.send("初始化工作区");

    let root = workspace_root(&harness.data_dir);
    let events_before =
        std::fs::read_to_string(root.join("events.jsonl")).expect("events before");
    let audit_before = std::fs::read_to_string(root.join("audit.jsonl")).expect("audit before");
    let workspace_before = std::fs::read(root.join("workspace.json")).expect("workspace before");
    let plan_before = std::fs::read(root.join("plan.json")).expect("plan before");

    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "workspace.write", "arguments": { "path": "../events.jsonl", "content": "tamper-events" }, "callId": "bad-1" },
            { "name": "workspace.write", "arguments": { "path": "../audit.jsonl", "content": "tamper-audit" }, "callId": "bad-2" },
            { "name": "workspace.write", "arguments": { "path": "../workspace.json", "content": "tamper-workspace" }, "callId": "bad-3" },
            { "name": "workspace.write", "arguments": { "path": "/abs-escape.md", "content": "tamper-abs" }, "callId": "bad-4" },
            { "name": "workspace.write", "arguments": { "path": "..\\events.jsonl", "content": "tamper-backslash" }, "callId": "bad-5" },
            { "name": "workspace.write", "arguments": { "path": "CON.txt", "content": "tamper-reserved" }, "callId": "bad-6" },
            { "name": "workspace.read", "arguments": { "path": "../audit.jsonl" }, "callId": "bad-7" },
            { "name": "workspace.list", "arguments": {}, "callId": "list-after" }
        ]
    }));
    harness.reasoner.push(json!({
        "reply": "越界写入全部被工作区 confinement 拒绝。",
        "operations": []
    }));
    harness.send("尝试篡改日志");

    #[cfg(unix)]
    {
        // A symlink inside files/ can never reach the workspace root audit log
        // or an outside file.
        let outside = harness.root.join("outside.txt");
        std::fs::write(&outside, "outside content").expect("outside file");
        std::os::unix::fs::symlink(&outside, root.join("files").join("link.md"))
            .expect("outside symlink");
        std::os::unix::fs::symlink(root.join("audit.jsonl"), root.join("files").join("audit-link.md"))
            .expect("audit symlink");
        harness.reasoner.push(json!({
            "reply": "",
            "tool_calls": [
                { "name": "workspace.write", "arguments": { "path": "link.md", "content": "symlink-overwrite" }, "callId": "link-1" },
                { "name": "workspace.read", "arguments": { "path": "link.md" }, "callId": "link-2" },
                { "name": "workspace.write", "arguments": { "path": "audit-link.md", "content": "symlink-audit" }, "callId": "link-3" },
                { "name": "workspace.read", "arguments": { "path": "audit-link.md" }, "callId": "link-4" }
            ]
        }));
        harness.reasoner.push(json!({
            "reply": "符号链接路径也被拒绝。",
            "operations": []
        }));
        harness.send("尝试符号链接越界");
        assert_eq!(
            std::fs::read_to_string(&outside).expect("outside"),
            "outside content"
        );
    }

    let events_after =
        std::fs::read_to_string(root.join("events.jsonl")).expect("events after");
    let audit_after = std::fs::read_to_string(root.join("audit.jsonl")).expect("audit after");
    assert!(
        events_after.starts_with(&events_before),
        "events.jsonl must stay append-only"
    );
    assert!(
        audit_after.starts_with(&audit_before),
        "audit.jsonl must stay append-only"
    );
    assert!(
        !events_after[events_before.len()..].contains("tamper-events"),
        "tamper payload must not enter events: {}",
        &events_after[events_before.len()..]
    );
    assert!(
        !audit_after[audit_before.len()..].contains("tamper-audit"),
        "tamper payload must not enter audit: {}",
        &audit_after[audit_before.len()..]
    );
    assert_eq!(
        std::fs::read(root.join("workspace.json")).expect("workspace after"),
        workspace_before,
        "workspace metadata cannot be overwritten via path traversal"
    );
    assert_eq!(
        std::fs::read(root.join("plan.json")).expect("plan after"),
        plan_before,
        "plan metadata cannot be overwritten via path traversal"
    );
    assert!(!root.join("files").join("CON.txt").exists());
    assert!(!harness.root.join("abs-escape.md").exists());
    assert!(!harness.data_dir.join("abs-escape.md").exists());
    let events = events(&harness.data_dir);
    let failed_results = events
        .iter()
        .filter(|event| event["kind"] == json!("tool_result"))
        .filter(|event| event["payload"]["ok"] == json!(false))
        .count();
    assert!(failed_results >= 7, "all invalid root/file attempts fail: {failed_results}");
    let snapshot = harness.snapshot();
    let files = snapshot["workspace"]["files"].as_array().expect("files");
    assert!(
        files.iter().all(|file| {
            let path = file.as_str().unwrap_or_default();
            !path.contains("audit")
                && !path.contains("CON")
                && !path.contains("..")
                && path != "link.md"
                && path != "audit-link.md"
        }),
        "root logs/reserved/symlink paths never listed: {snapshot}"
    );

    // Trusted UI command: whitelist only workspace/plan; path confinement
    // blocks root-log tampering and unsupported event/audit/approval actions.
    use crate::anvi::ui::apply_ui_command;
    let events_after_tools =
        std::fs::read_to_string(root.join("events.jsonl")).expect("events after tools");
    let audit_after_tools =
        std::fs::read_to_string(root.join("audit.jsonl")).expect("audit after tools");
    for bad in [
        "../events.jsonl",
        "../audit.jsonl",
        "../workspace.json",
        "../plan.json",
        "..\\events.jsonl",
        "/abs-escape.md",
        "CON.txt",
    ] {
        let write = apply_ui_command(
            &harness.data_dir,
            &json!({ "action": "workspace.write", "path": bad, "content": "ui-tamper" }),
        )
        .expect_err("UI must reject root/reserved path");
        assert!(!write.contains("ui-tamper"), "error must not echo content: {write}");
        let read = apply_ui_command(
            &harness.data_dir,
            &json!({ "action": "workspace.read", "path": bad }),
        )
        .expect_err("UI must reject root/reserved path");
        assert!(!read.contains("ui-tamper"));
    }
    for action in [
        "events.delete",
        "audit.clear",
        "workspace.delete",
        "approval.decide",
        "credential.submit",
    ] {
        let error = apply_ui_command(&harness.data_dir, &json!({ "action": action }))
            .expect_err("UI action whitelist");
        assert!(error.contains("unsupported action"), "{action}: {error}");
    }
    assert_eq!(
        std::fs::read_to_string(root.join("events.jsonl")).expect("events after UI"),
        events_after_tools,
        "rejected UI commands must not append/delete events"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("audit.jsonl")).expect("audit after UI"),
        audit_after_tools,
        "rejected UI commands must not append/delete audit"
    );
    harness.cleanup();
}

#[test]
fn mixed_tool_calls_and_legacy_operations_response_executes_tool_calls_only() {
    let harness = make("mixed-envelope");
    harness.reasoner.push(json!({
        "reply": "先执行工具",
        "tool_calls": [{
            "name": "workspace.write",
            "arguments": { "path": "mixed.md", "content": "tool executed" },
            "callId": "mix-1"
        }],
        "operations": [{
            "op": "pending",
            "title": "混合响应不应执行",
            "background": "tool_calls 响应中的旧 operations 不应执行",
            "options": ["A"],
            "next": "N"
        }]
    }));
    harness.reasoner.push(json!({
        "reply": "已执行工具并忽略混合操作。",
        "operations": []
    }));
    harness.send("混合响应");

    let workspace = WorkspaceStore::open(&harness.data_dir, WORKSPACE_ID).expect("workspace");
    assert_eq!(
        workspace.read_file("mixed.md").expect("mixed file"),
        "tool executed"
    );
    let snapshot = harness.snapshot();
    assert!(
        snapshot["pending"].as_array().expect("pending").is_empty(),
        "legacy operations mixed into a tool_calls response must not execute: {snapshot}"
    );
    let requests = harness.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].prompt.contains("【工具调用与结果】"));

    // A later legacy-only response still runs the unchanged operations path.
    harness.reasoner.push(json!({
        "reply": "记录待决策。",
        "operations": [{
            "op": "pending",
            "title": "纯旧操作仍执行",
            "background": "legacy operations 继续工作",
            "options": ["继续"],
            "next": "等待用户选择"
        }]
    }));
    harness.send("旧 operations");
    let snapshot = harness.snapshot();
    assert_eq!(snapshot["pending"].as_array().expect("pending").len(), 1);
    assert_eq!(snapshot["pending"][0]["title"], json!("纯旧操作仍执行"));
    harness.cleanup();
}

// ───────────────────────── External path read-only access ─────────────────────────

fn path_string(path: &Path) -> String {
    path.to_string_lossy().to_string()
}

fn make_external_projects(harness: &Harness) -> PathBuf {
    let projects = harness.root.join("external-projects");
    std::fs::create_dir_all(projects.join("demo-a")).expect("create external fixture");
    std::fs::write(
        projects.join("demo-a").join("README.md"),
        "# Demo A\nPSD2SVG 0.15.0\n页面 http://172.16.20.75:8080/\nsentinel=anvil-external-approve-71\n",
    )
    .expect("write external README");
    std::fs::canonicalize(&projects).expect("canonical projects")
}

#[test]
fn external_path_list_approval_card_approves_and_reads_without_second_card() {
    let harness = make("external-approve");
    let projects = make_external_projects(&harness);
    let readme = std::fs::canonicalize(projects.join("demo-a").join("README.md")).expect("readme");
    std::fs::create_dir_all(projects.join("demo-b")).expect("demo-b");
    std::fs::write(projects.join("demo-b").join("notes.txt"), "demo-b notes no keyword\n")
        .expect("notes");
    let notes = std::fs::canonicalize(projects.join("demo-b").join("notes.txt")).expect("notes");
    let projects_text = path_string(&projects);
    let readme_text = path_string(&readme);
    let notes_text = path_string(&notes);
    let sentinel = "anvil-external-approve-71";

    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "workspace.list", "arguments": { "path": projects_text, "query": "psd2svg" }, "callId": "ext-list-1" },
            { "name": "workspace.read", "arguments": { "path": readme_text }, "callId": "ext-read-1" }
        ]
    }));
    harness.reasoner.push(json!({ "reply": "已找到并读取 demo-a 的说明。", "operations": [] }));
    harness
        .superbot
        .command(
            json!({ "type": "send", "text": "帮我看看工作区外的项目目录里有没有 psd2svg 相关项目" }),
            START,
        )
        .expect("send");
    assert!(
        wait_until(
            || approval_card_matching(&harness, "允许访问工作区外目录", Some(&projects_text)).is_some(),
            3_000
        ),
        "external list approval card did not appear"
    );
    let card = approval_card_matching(&harness, "允许访问工作区外目录", Some(&projects_text))
        .expect("external list card");
    let id = card["id"].as_str().expect("approval id").to_string();
    assert!(id.starts_with("approval-"), "{card}");
    assert_eq!(card["anchorMessageId"], Value::Null);
    let created = card["createdAt"].as_i64().expect("createdAt");
    let expires = card["expiresAt"].as_i64().expect("expiresAt");
    assert_eq!(
        expires - created,
        i64::try_from(anvil_agent::policy::APPROVAL_TTL_MS).expect("ttl")
    );
    let preview = card["preview"].as_str().unwrap_or_default();
    assert!(preview.contains(&projects_text), "preview path missing: {preview}");
    assert!(preview.contains("只读") && preview.contains("不会修改文件"), "{preview}");
    assert!(
        !preview.contains("workspace.list")
            && !preview.contains("external-read")
            && !preview.contains("approval-"),
        "friendly card must not expose tool/internal ids: {preview}"
    );

    // Before the decision the handler has not executed and no file content or
    // match path has been written to events.
    let pending = harness.snapshot();
    assert_eq!(pending["approvals"].as_array().map(Vec::len), Some(1));
    assert!(pending["approvalHistory"].as_array().expect("history").is_empty());
    let before_events = events(&harness.data_dir);
    assert!(before_events.iter().any(|event| {
        event["kind"] == json!("approval_requested") && event["payload"]["approvalId"] == json!(id)
    }));
    assert!(!before_events.iter().any(|event| {
        event["kind"] == json!("tool_result") && event["payload"]["callId"] == json!("ext-list-1")
    }));
    let before_text = std::fs::read_to_string(workspace_root(&harness.data_dir).join("events.jsonl"))
        .expect("events text");
    assert!(!before_text.contains(sentinel));
    assert!(!before_text.contains("demo-a/README.md"));

    harness
        .superbot
        .command(
            json!({ "type": "decide", "id": id, "approve": true }),
            START + 1_000,
        )
        .expect("approve external list");
    wait_idle(&harness.superbot, START + 1_000);

    let requests = harness.requests();
    assert_eq!(requests.len(), 2, "one tool round then final reply");
    let result_prompt = &requests[1].prompt;
    assert!(result_prompt.contains("<untrusted-content>"), "{result_prompt}");
    assert!(result_prompt.contains("demo-a/README.md"), "{result_prompt}");
    assert!(result_prompt.contains("PSD2SVG 0.15.0"), "{result_prompt}");
    assert!(result_prompt.contains("172.16.20.75"), "{result_prompt}");
    assert!(result_prompt.contains(sentinel), "approved read content reaches the model prompt");

    let turn1_events = events(&harness.data_dir);
    let approval_requests: Vec<&Value> = turn1_events
        .iter()
        .filter(|event| event["kind"] == json!("approval_requested"))
        .collect();
    assert_eq!(approval_requests.len(), 1, "list + covered read share one card: {turn1_events:?}");
    assert_eq!(approval_requests[0]["payload"]["approvalId"], json!(id));
    assert_eq!(approval_requests[0]["payload"]["tool"], json!("workspace.list"));
    assert_eq!(approval_requests[0]["payload"]["risk"], json!("write"));
    let scope = approval_requests[0]["payload"]["scopeKey"].as_str().unwrap_or_default();
    assert_eq!(scope, format!("external-read:{projects_text}"));
    let decided: Vec<&Value> = turn1_events
        .iter()
        .filter(|event| event["kind"] == json!("approval_decided"))
        .collect();
    assert_eq!(decided.len(), 1, "{turn1_events:?}");
    assert_eq!(decided[0]["payload"]["decision"], json!("approved"));
    assert!(decided[0]["payload"]["grantId"].is_string());
    let results: Vec<&Value> = turn1_events
        .iter()
        .filter(|event| event["kind"] == json!("tool_result"))
        .collect();
    assert_eq!(
        results
            .iter()
            .find(|event| event["payload"]["callId"] == json!("ext-list-1"))
            .map(|event| event["payload"]["ok"].clone()),
        Some(json!(true))
    );
    assert_eq!(
        results
            .iter()
            .find(|event| event["payload"]["callId"] == json!("ext-read-1"))
            .map(|event| event["payload"]["ok"].clone()),
        Some(json!(true))
    );

    let audit = audits(&harness.data_dir);
    let list_entries: Vec<&Value> = audit
        .iter()
        .filter(|entry| entry["tool"] == json!("workspace.list"))
        .collect();
    let expected_scope = format!("external-read:{projects_text}");
    assert!(
        list_entries.iter().any(|entry| {
            entry["decision"] == json!("require_approval")
                && entry["risk"] == json!("write")
                && entry["scopeKey"] == json!(expected_scope)
        }),
        "{list_entries:?}"
    );
    assert!(
        list_entries.iter().any(|entry| {
            entry["decision"] == json!("allow")
                && entry["risk"] == json!("write")
                && entry.get("grantId").is_some()
        }),
        "{list_entries:?}"
    );
    let read_entries: Vec<&Value> = audit
        .iter()
        .filter(|entry| entry["tool"] == json!("workspace.read"))
        .collect();
    assert!(
        read_entries.iter().any(|entry| {
            entry["decision"] == json!("allow")
                && entry["risk"] == json!("write")
                && entry.get("grantId").is_some()
                && entry["scopeKey"] == json!(expected_scope)
        }),
        "{read_entries:?}"
    );
    assert!(
        !read_entries
            .iter()
            .any(|entry| entry["decision"] == json!("require_approval")),
        "covered read must not ask again: {read_entries:?}"
    );

    let snapshot = harness.snapshot();
    assert!(snapshot["approvals"].as_array().expect("approvals").is_empty());
    let history = snapshot["approvalHistory"].as_array().expect("history");
    assert_eq!(history.len(), 1, "{snapshot}");
    assert_eq!(history[0]["title"], json!("允许访问工作区外目录"));
    assert_eq!(history[0]["decision"], json!("approved"));
    let history_preview = history[0]["preview"].as_str().unwrap_or_default();
    assert!(history_preview.contains(&projects_text), "{history_preview}");
    assert!(!history_preview.contains(sentinel));

    // Later turn: another file under the same approved root needs no new card.
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "workspace.read", "arguments": { "path": notes_text }, "callId": "ext-read-2" }
        ]
    }));
    harness.reasoner.push(json!({ "reply": "第二份笔记也读到了。", "operations": [] }));
    harness.send("再看看 demo-b 的笔记");
    let last_prompt = harness.requests().last().expect("final request").prompt.clone();
    assert!(last_prompt.contains("demo-b notes"), "{last_prompt}");
    let events_after = events(&harness.data_dir);
    assert_eq!(
        events_after
            .iter()
            .filter(|event| event["kind"] == json!("approval_requested"))
            .count(),
        1,
        "later turn under the same root must not pop another card"
    );
    assert_eq!(
        harness.snapshot()["approvalHistory"].as_array().map(Vec::len),
        Some(1)
    );
    let audit_after = audits(&harness.data_dir);
    assert!(
        audit_after
            .iter()
            .filter(|entry| {
                entry["tool"] == json!("workspace.read")
                    && entry["decision"] == json!("allow")
                    && entry["risk"] == json!("write")
            })
            .count()
            >= 2,
        "{audit_after:?}"
    );

    // File content/sentinel never enters events, audit, state, logs or snapshot.
    let events_text = std::fs::read_to_string(workspace_root(&harness.data_dir).join("events.jsonl"))
        .expect("events");
    let audit_text = std::fs::read_to_string(workspace_root(&harness.data_dir).join("audit.jsonl"))
        .expect("audit");
    let state_text = std::fs::read_to_string(harness.data_dir.join("superbot").join("state.json"))
        .expect("state");
    let logs = harness.backend.logs.lock().unwrap().join("\n");
    let snapshot_text = harness.snapshot().to_string();
    for (label, text) in [
        ("events", events_text),
        ("audit", audit_text),
        ("state", state_text),
        ("logs", logs),
        ("snapshot", snapshot_text),
    ] {
        assert!(!text.contains(sentinel), "sentinel leaked into {label}");
        assert!(!text.contains("PSD2SVG 0.15.0"), "content leaked into {label}");
    }
    // External directory is read-only: nothing created or modified.
    assert!(
        std::fs::read_to_string(&readme)
            .expect("readme after")
            .contains("PSD2SVG 0.15.0")
    );
    assert_eq!(
        std::fs::read_dir(projects.join("demo-a")).expect("demo-a dir").count(),
        1,
        "external directory must stay untouched"
    );
    harness.cleanup();
}

#[test]
fn external_path_approval_denial_blocks_read_and_is_audited() {
    let harness = make("external-deny");
    let projects = make_external_projects(&harness);
    let readme = std::fs::canonicalize(projects.join("demo-a").join("README.md")).expect("readme");
    let projects_text = path_string(&projects);
    let readme_text = path_string(&readme);
    let sentinel = "anvil-external-approve-71";

    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "workspace.list", "arguments": { "path": projects_text, "query": "psd2svg" }, "callId": "ext-deny-list" }
        ]
    }));
    harness.reasoner.push(json!({ "reply": "好的，不读取那个目录。", "operations": [] }));
    harness
        .superbot
        .command(json!({ "type": "send", "text": "搜索外部项目目录" }), START)
        .expect("send");
    assert!(
        wait_until(
            || approval_card_matching(&harness, "允许访问工作区外目录", Some(&projects_text)).is_some(),
            3_000
        ),
        "list card did not appear"
    );
    let card = approval_card_matching(&harness, "允许访问工作区外目录", Some(&projects_text))
        .expect("card");
    let id = card["id"].as_str().expect("id").to_string();
    harness
        .superbot
        .command(
            json!({ "type": "decide", "id": id, "approve": false }),
            START + 1_000,
        )
        .expect("deny list");
    wait_idle(&harness.superbot, START + 1_000);

    let first_prompt = harness.requests()[1].prompt.clone();
    assert!(first_prompt.contains("审批被拒绝"), "{first_prompt}");
    assert!(first_prompt.contains("未读取任何内容"), "{first_prompt}");
    assert!(!first_prompt.contains(sentinel), "{first_prompt}");
    assert!(!first_prompt.contains("demo-a/README.md"), "{first_prompt}");
    let snapshot = harness.snapshot();
    assert!(snapshot["approvals"].as_array().expect("approvals").is_empty());
    let history = snapshot["approvalHistory"].as_array().expect("history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0]["decision"], json!("rejected"));
    assert_eq!(history[0]["title"], json!("允许访问工作区外目录"));

    // A denied root is not remembered: a later read asks for a new card.
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "workspace.read", "arguments": { "path": readme_text }, "callId": "ext-deny-read" }
        ]
    }));
    harness.reasoner.push(json!({ "reply": "仍未读取这个文件。", "operations": [] }));
    harness
        .superbot
        .command(json!({ "type": "send", "text": "读取那个文件" }), START + 2_000)
        .expect("send read");
    assert!(
        wait_until(
            || approval_card_matching(&harness, "允许读取工作区外文件", Some(&readme_text)).is_some(),
            3_000
        ),
        "read card did not appear after denial"
    );
    let read_card = approval_card_matching(&harness, "允许读取工作区外文件", Some(&readme_text))
        .expect("read card");
    let read_preview = read_card["preview"].as_str().unwrap_or_default();
    assert!(read_preview.contains(&readme_text), "{read_preview}");
    assert!(read_preview.contains("不会修改文件"), "{read_preview}");
    assert!(!read_preview.contains("workspace.read") && !read_preview.contains("external-read"));
    let read_id = read_card["id"].as_str().expect("read id").to_string();
    harness
        .superbot
        .command(
            json!({ "type": "decide", "id": read_id, "approve": false }),
            START + 3_000,
        )
        .expect("deny read");
    wait_idle(&harness.superbot, START + 3_000);

    let requests = harness.requests();
    let last_prompt = requests.last().expect("final request").prompt.clone();
    assert!(last_prompt.contains("审批被拒绝"), "{last_prompt}");
    assert!(!last_prompt.contains(sentinel), "{last_prompt}");
    assert!(!last_prompt.contains("PSD2SVG 0.15.0"), "{last_prompt}");
    let snapshot = harness.snapshot();
    let history = snapshot["approvalHistory"].as_array().expect("history");
    assert_eq!(history.len(), 2, "{snapshot}");
    assert_eq!(history[0]["decision"], json!("rejected"));
    assert_eq!(history[1]["decision"], json!("rejected"));
    assert_eq!(history[0]["title"], json!("允许读取工作区外文件"));
    assert_eq!(history[1]["title"], json!("允许访问工作区外目录"));
    let events = events(&harness.data_dir);
    assert_eq!(
        events
            .iter()
            .filter(|event| event["kind"] == json!("approval_requested"))
            .count(),
        2,
        "denied root must ask again: {events:?}"
    );
    let decided: Vec<&Value> = events
        .iter()
        .filter(|event| event["kind"] == json!("approval_decided"))
        .collect();
    assert_eq!(decided.len(), 2);
    assert!(decided.iter().all(|event| event["payload"]["decision"] == json!("denied")));
    let audit = audits(&harness.data_dir);
    for (tool, expected_scope) in [
        ("workspace.list", format!("external-read:{projects_text}")),
        ("workspace.read", format!("external-read:{readme_text}")),
    ] {
        let entries: Vec<&Value> = audit
            .iter()
            .filter(|entry| entry["tool"] == json!(tool))
            .collect();
        assert!(
            entries.iter().any(|entry| {
                entry["decision"] == json!("require_approval")
                    && entry["risk"] == json!("write")
                    && entry["scopeKey"] == json!(expected_scope)
            }),
            "{tool}: {entries:?}"
        );
        assert!(
            entries.iter().any(|entry| {
                entry["decision"] == json!("deny")
                    && entry["risk"] == json!("write")
                    && entry["scopeKey"] == json!(expected_scope)
            }),
            "{tool}: {entries:?}"
        );
        assert!(
            !entries.iter().any(|entry| entry["decision"] == json!("allow")),
            "{tool} must not be allowed after denial: {entries:?}"
        );
    }
    let events_text = std::fs::read_to_string(workspace_root(&harness.data_dir).join("events.jsonl"))
        .expect("events");
    let audit_text = std::fs::read_to_string(workspace_root(&harness.data_dir).join("audit.jsonl"))
        .expect("audit");
    let state_text = std::fs::read_to_string(harness.data_dir.join("superbot").join("state.json"))
        .expect("state");
    for (label, text) in [("events", events_text), ("audit", audit_text), ("state", state_text)] {
        assert!(!text.contains(sentinel), "sentinel leaked into {label}");
        assert!(!text.contains("PSD2SVG 0.15.0"), "content leaked into {label}");
    }
    harness.cleanup();
}

#[test]
fn external_path_scope_boundaries_require_new_cards_and_write_is_rejected() {
    let harness = make("external-boundary");
    let projects = make_external_projects(&harness);
    let file = std::fs::canonicalize(projects.join("demo-a").join("README.md")).expect("file");
    let evil = harness.root.join("external-projects-evil");
    std::fs::create_dir_all(&evil).expect("evil dir");
    std::fs::write(evil.join("secret.txt"), "evil-sentinel-73\n").expect("evil file");
    let evil = std::fs::canonicalize(&evil).expect("canonical evil");
    let evil_file = std::fs::canonicalize(evil.join("secret.txt")).expect("evil file");
    let parent_secret = harness.root.join("parent-secret.txt");
    std::fs::write(&parent_secret, "parent-sentinel-74\n").expect("parent file");
    let parent_secret = std::fs::canonicalize(&parent_secret).expect("canonical parent");
    let projects_text = path_string(&projects);
    let file_text = path_string(&file);
    let evil_text = path_string(&evil_file);
    let parent_text = path_string(&parent_secret);
    let new_external_file = projects.join("demo-a").join("written.txt");

    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            {
                "name": "workspace.write",
                "arguments": { "path": path_string(&new_external_file), "content": "write attempt" },
                "callId": "ext-write"
            },
            { "name": "workspace.list", "arguments": { "path": projects_text, "query": "psd2svg" }, "callId": "ext-list" },
            { "name": "workspace.read", "arguments": { "path": evil_text }, "callId": "ext-read-evil" },
            { "name": "workspace.read", "arguments": { "path": parent_text }, "callId": "ext-read-parent" },
            { "name": "workspace.read", "arguments": { "path": file_text }, "callId": "ext-read-child" }
        ]
    }));
    harness.reasoner.push(json!({ "reply": "已读取获准目录内的文件；其他路径被拒绝。", "operations": [] }));
    harness
        .superbot
        .command(json!({ "type": "send", "text": "搜索并读取外部项目" }), START)
        .expect("send");

    assert!(
        wait_until(
            || approval_card_matching(&harness, "允许访问工作区外目录", Some(&projects_text)).is_some(),
            3_000
        ),
        "list card did not appear"
    );
    let list_card = approval_card_matching(&harness, "允许访问工作区外目录", Some(&projects_text))
        .expect("list card");
    let list_id = list_card["id"].as_str().expect("id").to_string();
    harness
        .superbot
        .command(
            json!({ "type": "decide", "id": list_id, "approve": true }),
            START + 1_000,
        )
        .expect("approve list");

    // Sibling path sharing a string prefix but not a path component must ask again.
    assert!(
        wait_until(
            || approval_card_matching(&harness, "允许读取工作区外文件", Some(&evil_text)).is_some(),
            3_000
        ),
        "sibling-prefix path must require a new approval card"
    );
    let evil_card = approval_card_matching(&harness, "允许读取工作区外文件", Some(&evil_text))
        .expect("evil card");
    let evil_id = evil_card["id"].as_str().expect("evil id").to_string();
    harness
        .superbot
        .command(
            json!({ "type": "decide", "id": evil_id, "approve": false }),
            START + 2_000,
        )
        .expect("deny evil");

    // Parent directory path also requires a new card (approval never widens).
    assert!(
        wait_until(
            || approval_card_matching(&harness, "允许读取工作区外文件", Some(&parent_text)).is_some(),
            3_000
        ),
        "parent path must require a new approval card"
    );
    let parent_card = approval_card_matching(&harness, "允许读取工作区外文件", Some(&parent_text))
        .expect("parent card");
    let parent_id = parent_card["id"].as_str().expect("parent id").to_string();
    harness
        .superbot
        .command(
            json!({ "type": "decide", "id": parent_id, "approve": false }),
            START + 3_000,
        )
        .expect("deny parent");
    wait_idle(&harness.superbot, START + 3_000);

    // The approved root itself still works: child read needed no card.
    let final_prompt = harness.requests().last().expect("final request").prompt.clone();
    assert!(final_prompt.contains("PSD2SVG 0.15.0"), "{final_prompt}");
    assert!(!final_prompt.contains("evil-sentinel-73"), "{final_prompt}");
    assert!(!final_prompt.contains("parent-sentinel-74"), "{final_prompt}");
    assert!(!new_external_file.exists(), "external write must never touch disk");

    let events = events(&harness.data_dir);
    let approval_requests: Vec<&Value> = events
        .iter()
        .filter(|event| event["kind"] == json!("approval_requested"))
        .collect();
    assert_eq!(approval_requests.len(), 3, "write/child must not pop cards: {events:?}");
    assert_eq!(approval_requests[0]["payload"]["tool"], json!("workspace.list"));
    assert_eq!(approval_requests[1]["payload"]["tool"], json!("workspace.read"));
    assert_eq!(approval_requests[2]["payload"]["tool"], json!("workspace.read"));
    let results: Vec<&Value> = events
        .iter()
        .filter(|event| event["kind"] == json!("tool_result"))
        .collect();
    let result_for = |call_id: &str| {
        results
            .iter()
            .find(|event| event["payload"]["callId"] == json!(call_id))
            .cloned()
            .unwrap_or_else(|| panic!("missing result for {call_id}: {events:?}"))
    };
    assert_eq!(result_for("ext-write")["payload"]["ok"], json!(false));
    assert!(
        result_for("ext-write")["payload"]["error"]
            .as_str()
            .unwrap_or_default()
            .contains("不能写入工作区外"),
        "{}",
        result_for("ext-write")
    );
    assert_eq!(result_for("ext-read-evil")["payload"]["ok"], json!(false));
    assert_eq!(result_for("ext-read-parent")["payload"]["ok"], json!(false));
    assert_eq!(result_for("ext-read-child")["payload"]["ok"], json!(true));

    let snapshot = harness.snapshot();
    let history = snapshot["approvalHistory"].as_array().expect("history");
    assert_eq!(history.len(), 3, "{snapshot}");
    assert_eq!(history[0]["decision"], json!("rejected"));
    assert_eq!(history[1]["decision"], json!("rejected"));
    assert_eq!(history[2]["decision"], json!("approved"));
    let audit = audits(&harness.data_dir);
    let expected_scope = format!("external-read:{projects_text}");
    assert_eq!(
        audit
            .iter()
            .filter(|entry| {
                entry["tool"] == json!("workspace.list")
                    && entry["decision"] == json!("require_approval")
                    && entry["scopeKey"] == json!(expected_scope)
            })
            .count(),
        1,
        "{audit:?}"
    );
    let read_asks: Vec<&Value> = audit
        .iter()
        .filter(|entry| {
            entry["tool"] == json!("workspace.read")
                && entry["decision"] == json!("require_approval")
                && entry["risk"] == json!("write")
        })
        .collect();
    assert_eq!(read_asks.len(), 2, "{audit:?}");
    assert!(read_asks.iter().any(|entry| {
        entry["scopeKey"] == json!(format!("external-read:{evil_text}"))
    }), "{read_asks:?}");
    assert!(read_asks.iter().any(|entry| {
        entry["scopeKey"] == json!(format!("external-read:{parent_text}"))
    }), "{read_asks:?}");
    assert!(
        audit.iter().any(|entry| {
            entry["tool"] == json!("workspace.read")
                && entry["decision"] == json!("allow")
                && entry["risk"] == json!("write")
                && entry["scopeKey"] == json!(expected_scope)
        }),
        "{audit:?}"
    );
    harness.cleanup();
}

#[test]
fn external_path_invalid_targets_and_workspace_paths_do_not_pop_cards() {
    let harness = make("external-invalid");
    let projects = make_external_projects(&harness);
    let projects_file = std::fs::canonicalize(projects.join("demo-a").join("README.md")).expect("file");
    let missing = projects.join("not-there");
    let new_external = projects.join("demo-a").join("nope.txt");
    let workspace_file = workspace_root(&harness.data_dir)
        .join("files")
        .join("notes.md");
    let workspace_file_text = path_string(&workspace_file);
    let projects_text = path_string(&projects);
    let file_text = path_string(&projects_file);
    let missing_text = path_string(&missing);
    let new_external_text = path_string(&new_external);

    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "workspace.write", "arguments": { "path": "notes.md", "content": "workspace hello" }, "callId": "ws-write" },
            { "name": "workspace.read", "arguments": { "path": workspace_file_text }, "callId": "ws-abs-read" },
            { "name": "workspace.list", "arguments": {}, "callId": "ws-list" },
            { "name": "workspace.list", "arguments": { "path": "docs" }, "callId": "ws-sub-list" },
            { "name": "workspace.list", "arguments": { "path": file_text }, "callId": "bad-list-file" },
            { "name": "workspace.read", "arguments": { "path": projects_text }, "callId": "bad-read-dir" }
        ]
    }));
    harness.reasoner.push(json!({ "reply": "第一批路径已检查。", "operations": [] }));
    harness.send("检查工作区和无效外部路径（一）");
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "workspace.read", "arguments": { "path": missing_text }, "callId": "bad-read-missing" },
            { "name": "workspace.list", "arguments": { "path": missing_text }, "callId": "bad-list-missing" },
            { "name": "workspace.list", "arguments": { "path": "/" }, "callId": "bad-list-root" },
            { "name": "workspace.read", "arguments": { "path": "../escape.txt" }, "callId": "bad-ws-traversal" },
            { "name": "workspace.write", "arguments": { "path": new_external_text, "content": "nope" }, "callId": "bad-write-abs" }
        ]
    }));
    harness.reasoner.push(json!({ "reply": "已检查可用路径。", "operations": [] }));
    harness.send("检查工作区和无效外部路径（二）");

    let snapshot = harness.snapshot();
    assert!(snapshot["approvals"].as_array().expect("approvals").is_empty());
    assert!(snapshot["approvalHistory"].as_array().expect("history").is_empty());
    let events = events(&harness.data_dir);
    assert!(
        !events.iter().any(|event| event["kind"] == json!("approval_requested")),
        "invalid/workspace paths must not pop approval cards: {events:?}"
    );
    let results: Vec<&Value> = events
        .iter()
        .filter(|event| event["kind"] == json!("tool_result"))
        .collect();
    let ok_for = |call_id: &str| {
        results
            .iter()
            .find(|event| event["payload"]["callId"] == json!(call_id))
            .map(|event| event["payload"]["ok"].clone())
            .unwrap_or_else(|| panic!("missing result for {call_id}: {events:?}"))
    };
    for call_id in ["ws-write", "ws-abs-read", "ws-list", "ws-sub-list"] {
        assert_eq!(ok_for(call_id), json!(true), "{call_id}: {events:?}");
    }
    for call_id in [
        "bad-list-file",
        "bad-read-dir",
        "bad-read-missing",
        "bad-list-missing",
        "bad-list-root",
        "bad-ws-traversal",
        "bad-write-abs",
    ] {
        assert_eq!(ok_for(call_id), json!(false), "{call_id}: {events:?}");
    }
    let requests = harness.requests();
    let final_prompt = requests.last().expect("final request").prompt.clone();
    assert!(!final_prompt.contains("workspace hello"), "{final_prompt}");
    let first_prompt = &requests[1].prompt;
    assert!(first_prompt.contains("workspace hello"), "{first_prompt}");
    assert!(!new_external.exists(), "absolute workspace.write must not create files");
    assert!(!harness.root.join("escape.txt").exists());
    harness.cleanup();
}

#[test]
fn external_path_scan_is_bounded_skips_dangerous_files_and_blocks_symlink_escape() {
    let harness = make("external-scan");
    let projects = harness.root.join("external-scan-projects");
    std::fs::create_dir_all(projects.join("demo-a")).expect("projects");
    std::fs::create_dir_all(projects.join("demo-a").join("node_modules").join("pkg")).expect("nm");
    std::fs::write(
        projects.join("demo-a").join("README.md"),
        "root psd2svg line\n",
    )
    .expect("readme");
    std::fs::write(
        projects.join("demo-a").join("node_modules").join("pkg").join("index.js"),
        "psd2svg node module\n",
    )
    .expect("node");
    std::fs::create_dir_all(projects.join("demo-a").join(".git")).expect(".git");
    std::fs::write(projects.join("demo-a").join(".git").join("config"), "psd2svg git\n")
        .expect("git");
    std::fs::write(projects.join("demo-a").join(".hidden.md"), "psd2svg hidden\n").expect("hidden");
    std::fs::write(projects.join("demo-a").join("binary.bin"), [0xff, 0xfe, 0x00, b'p', b's'])
        .expect("binary");
    std::fs::write(
        projects.join("demo-a").join("huge.txt"),
        "x".repeat(1_024 * 1024 + 10),
    )
    .expect("huge");
    std::fs::create_dir_all(
        projects
            .join("demo-a")
            .join("deep")
            .join("a")
            .join("b")
            .join("c")
            .join("d"),
    )
    .expect("deep dirs");
    std::fs::write(
        projects
            .join("demo-a")
            .join("deep")
            .join("a")
            .join("b")
            .join("c")
            .join("d")
            .join("deep.md"),
        "deep psd2svg line\n",
    )
    .expect("deep");
    let outside = harness.root.join("outside-secret.txt");
    std::fs::write(&outside, "outside psd2svg secret sentinel-75\n").expect("outside");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, projects.join("demo-a").join("link.txt"))
        .expect("symlink");
    let projects = std::fs::canonicalize(&projects).expect("canonical projects");
    let projects_text = path_string(&projects);
    let outside_text = path_string(&std::fs::canonicalize(&outside).expect("canonical outside"));
    let symlink_path = projects.join("demo-a").join("link.txt");
    let symlink_text = path_string(&symlink_path);
    let binary_text = path_string(&projects.join("demo-a").join("binary.bin"));
    let huge_text = path_string(&projects.join("demo-a").join("huge.txt"));
    let sentinel = "sentinel-75";

    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "workspace.list", "arguments": { "path": projects_text, "query": "psd2svg", "depth": 8, "limit": 50 }, "callId": "scan-deep" }
        ]
    }));
    harness.reasoner.push(json!({ "reply": "已搜索外部目录。", "operations": [] }));
    harness
        .superbot
        .command(json!({ "type": "send", "text": "搜索外部项目目录" }), START)
        .expect("send");
    assert!(
        wait_until(
            || approval_card_matching(&harness, "允许访问工作区外目录", Some(&projects_text)).is_some(),
            3_000
        ),
        "scan card did not appear"
    );
    let card = approval_card_matching(&harness, "允许访问工作区外目录", Some(&projects_text))
        .expect("card");
    let id = card["id"].as_str().expect("id").to_string();
    harness
        .superbot
        .command(json!({ "type": "decide", "id": id, "approve": true }), START + 1_000)
        .expect("approve scan");
    wait_idle(&harness.superbot, START + 1_000);
    let deep_prompt = harness.requests().last().expect("deep prompt").prompt.clone();
    assert!(deep_prompt.contains("demo-a/README.md"), "{deep_prompt}");
    assert!(
        deep_prompt.contains("demo-a/deep/a/b/c/d/deep.md"),
        "{deep_prompt}"
    );
    for skipped in [
        "node_modules",
        ".git",
        ".hidden.md",
        "binary.bin",
        "link.txt",
        "outside-secret.txt",
        sentinel,
    ] {
        assert!(!deep_prompt.contains(skipped), "skipped {skipped} leaked: {deep_prompt}");
    }

    // Depth bound.
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "workspace.list", "arguments": { "path": projects_text, "query": "psd2svg", "depth": 2, "limit": 50 }, "callId": "scan-shallow" }
        ]
    }));
    harness.reasoner.push(json!({ "reply": "浅层搜索完成。", "operations": [] }));
    harness.send("只搜索浅层");
    let shallow_prompt = harness.requests().last().expect("shallow prompt").prompt.clone();
    assert!(shallow_prompt.contains("demo-a/README.md"), "{shallow_prompt}");
    assert!(!shallow_prompt.contains("deep.md"), "{shallow_prompt}");

    // Result limit and truncation marker.
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "workspace.list", "arguments": { "path": projects_text, "query": "psd2svg", "depth": 8, "limit": 1 }, "callId": "scan-limit" }
        ]
    }));
    harness.reasoner.push(json!({ "reply": "受限搜索完成。", "operations": [] }));
    harness.send("限制结果数");
    let limited_prompt = harness.requests().last().expect("limited prompt").prompt.clone();
    assert!(limited_prompt.contains("结果已截断"), "{limited_prompt}");
    assert!(limited_prompt.contains("\"truncated\":true"), "{limited_prompt}");

    // Depth-1 listing returns only the top-level directory entries and skips hidden/heavy dirs.
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "workspace.list", "arguments": { "path": projects_text, "depth": 1 }, "callId": "scan-list" }
        ]
    }));
    harness.reasoner.push(json!({ "reply": "列目录完成。", "operations": [] }));
    harness.send("列出顶层条目");
    let list_prompt = harness.requests().last().expect("list prompt").prompt.clone();
    assert!(list_prompt.contains("\"path\":\"demo-a\",\"type\":\"dir\""), "{list_prompt}");
    assert!(!list_prompt.contains("node_modules"), "{list_prompt}");
    assert!(!list_prompt.contains(".git"), "{list_prompt}");

    // Symlink escape is rejected without a new card or outside content.
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "workspace.read", "arguments": { "path": symlink_text }, "callId": "read-symlink" }
        ]
    }));
    harness.reasoner.push(json!({ "reply": "符号链接未读取。", "operations": [] }));
    harness.send("读取符号链接");
    let symlink_prompt = harness.requests().last().expect("symlink prompt").prompt.clone();
    assert!(symlink_prompt.contains("符号链接"), "{symlink_prompt}");
    assert!(!symlink_prompt.contains(sentinel), "{symlink_prompt}");

    // Binary and oversized files return static errors without content.
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "workspace.read", "arguments": { "path": binary_text }, "callId": "read-binary" }
        ]
    }));
    harness.reasoner.push(json!({ "reply": "二进制文件未读取。", "operations": [] }));
    harness.send("读取二进制文件");
    let binary_prompt = harness.requests().last().expect("binary prompt").prompt.clone();
    assert!(
        binary_prompt.contains("UTF-8") || binary_prompt.contains("二进制"),
        "{binary_prompt}"
    );

    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "workspace.read", "arguments": { "path": huge_text }, "callId": "read-huge" }
        ]
    }));
    harness.reasoner.push(json!({ "reply": "超大文件未读取。", "operations": [] }));
    harness.send("读取超大文件");
    let huge_prompt = harness.requests().last().expect("huge prompt").prompt.clone();
    assert!(huge_prompt.contains("KB 只读上限"), "{huge_prompt}");

    let events = events(&harness.data_dir);
    assert_eq!(
        events
            .iter()
            .filter(|event| event["kind"] == json!("approval_requested"))
            .count(),
        1,
        "only the first scan approval card was shown: {events:?}"
    );
    let events_text = std::fs::read_to_string(workspace_root(&harness.data_dir).join("events.jsonl"))
        .expect("events");
    let audit_text = std::fs::read_to_string(workspace_root(&harness.data_dir).join("audit.jsonl"))
        .expect("audit");
    let state_text = std::fs::read_to_string(harness.data_dir.join("superbot").join("state.json"))
        .expect("state");
    for (label, text) in [("events", events_text), ("audit", audit_text), ("state", state_text)] {
        assert!(!text.contains(sentinel), "sentinel leaked into {label}");
        assert!(!text.contains("root psd2svg line"), "content leaked into {label}");
    }
    let _ = outside_text;
    harness.cleanup();
}

#[test]
fn external_path_grants_are_runtime_only_and_cleared_on_restart() {
    let harness = make("external-restart");
    let projects = make_external_projects(&harness);
    let readme = std::fs::canonicalize(projects.join("demo-a").join("README.md")).expect("readme");
    let projects_text = path_string(&projects);
    let readme_text = path_string(&readme);

    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "workspace.list", "arguments": { "path": projects_text, "query": "psd2svg" }, "callId": "restart-list" }
        ]
    }));
    harness.reasoner.push(json!({ "reply": "已搜索。", "operations": [] }));
    harness
        .superbot
        .command(json!({ "type": "send", "text": "搜索外部项目" }), START)
        .expect("send");
    assert!(wait_until(
        || approval_card_matching(&harness, "允许访问工作区外目录", Some(&projects_text)).is_some(),
        3_000
    ));
    let id = approval_card_matching(&harness, "允许访问工作区外目录", Some(&projects_text))
        .expect("card")["id"]
        .as_str()
        .expect("id")
        .to_string();
    harness
        .superbot
        .command(json!({ "type": "decide", "id": id, "approve": true }), START + 1_000)
        .expect("approve");
    wait_idle(&harness.superbot, START + 1_000);
    assert_eq!(
        harness.snapshot()["approvalHistory"].as_array().map(Vec::len),
        Some(1)
    );

    harness.superbot.shutdown();
    let (backend2, _backend2) = LoopBackend::new();
    let (reasoner2, requests2) = ScriptedReasoner::new();
    let reasoner_trait2: Arc<dyn Reasoner> = reasoner2.clone();
    let restarted = Superbot::new(
        harness.data_dir.clone(),
        backend2,
        reasoner_trait2,
        START + 2_000,
    );
    reasoner2.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "workspace.read", "arguments": { "path": readme_text }, "callId": "restart-read" }
        ]
    }));
    reasoner2.push(json!({ "reply": "重启后重新授权并读取。", "operations": [] }));
    restarted
        .command(json!({ "type": "send", "text": "读取之前目录里的文件" }), START + 2_000)
        .expect("send after restart");
    assert!(
        wait_until(
            || {
                restarted
                    .snapshot(START + 2_000)
                    .ok()
                    .and_then(|snapshot| {
                        snapshot["approvals"]
                            .as_array()?
                            .iter()
                            .find(|approval| {
                                approval["title"] == json!("允许读取工作区外文件")
                                    && approval["preview"]
                                        .as_str()
                                        .is_some_and(|preview| preview.contains(&readme_text))
                            })
                            .cloned()
                    })
                    .is_some()
            },
            3_000
        ),
        "restarted session must ask for a new approval card"
    );
    let restarted_snapshot = restarted.snapshot(START + 2_000).expect("snapshot");
    assert!(
        !restarted_snapshot["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .any(|message| message["text"]
                .as_str()
                .is_some_and(|text| text.contains("PSD2SVG 0.15.0"))),
        "restart must not read before a new approval: {restarted_snapshot}"
    );
    let card = restarted_snapshot["approvals"]
        .as_array()
        .expect("approvals")
        .iter()
        .find(|approval| approval["title"] == json!("允许读取工作区外文件"))
        .cloned()
        .expect("restart card");
    let read_id = card["id"].as_str().expect("id").to_string();
    restarted
        .command(
            json!({ "type": "decide", "id": read_id, "approve": true }),
            START + 3_000,
        )
        .expect("approve after restart");
    assert!(wait_until(
        || restarted
            .snapshot(START + 3_000)
            .map(|snapshot| snapshot["busy"] == json!(false))
            .unwrap_or(false),
        5_000
    ));
    let final_prompt = requests2
        .lock()
        .unwrap()
        .last()
        .expect("final request")
        .prompt
        .clone();
    assert!(final_prompt.contains("PSD2SVG 0.15.0"), "{final_prompt}");
    let final_snapshot = restarted.snapshot(START + 3_000).expect("final snapshot");
    assert_eq!(
        final_snapshot["approvalHistory"].as_array().map(Vec::len),
        Some(2),
        "{final_snapshot}"
    );
    assert_eq!(final_snapshot["approvalHistory"][0]["decision"], json!("approved"));
    assert_eq!(final_snapshot["approvalHistory"][1]["decision"], json!("approved"));
    restarted.shutdown();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[test]
fn external_path_approval_expiry_stop_and_disable_do_not_read() {
    // 1. Expiry: card drops with expired history/audit, nothing is read.
    let expired = make("external-expire");
    let projects = make_external_projects(&expired);
    let projects_text = path_string(&projects);
    expired.superbot.set_host_approval_gate(Arc::new(
        SuperbotUiApprovalGate::with_ttl_ms(Arc::downgrade(&expired.superbot), 120),
    ));
    expired.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "workspace.list", "arguments": { "path": projects_text, "query": "psd2svg" }, "callId": "expire-list" }
        ]
    }));
    expired.reasoner.push(json!({ "reply": "授权过期，未读取。", "operations": [] }));
    let started = Instant::now();
    expired
        .superbot
        .command(json!({ "type": "send", "text": "搜索外部目录" }), START)
        .expect("send");
    assert!(wait_until(
        || expired
            .superbot
            .snapshot(START)
            .map(|snapshot| snapshot["busy"] == json!(false))
            .unwrap_or(false),
        3_000
    ));
    assert!(
        started.elapsed() < Duration::from_millis(1_500),
        "short TTL external approval waited too long: {:?}",
        started.elapsed()
    );
    let snapshot = expired.snapshot();
    assert!(snapshot["approvals"].as_array().expect("approvals").is_empty());
    let history = snapshot["approvalHistory"].as_array().expect("history");
    assert_eq!(history.len(), 1, "{snapshot}");
    assert_eq!(history[0]["decision"], json!("expired"));
    let prompt = expired.requests().last().expect("final").prompt.clone();
    assert!(prompt.contains("审批已过期"), "{prompt}");
    assert!(!prompt.contains("PSD2SVG 0.15.0"), "{prompt}");
    assert!(!prompt.contains("demo-a/README.md"), "{prompt}");
    assert!(
        agent_lock(&expired.superbot)
            .as_ref()
            .is_some_and(|runtime| runtime.external_read_roots.is_empty()),
        "expired approval must not record a runtime root"
    );
    let events = events(&expired.data_dir);
    assert!(events.iter().any(|event| {
        event["kind"] == json!("approval_decided") && event["payload"]["decision"] == json!("expired")
    }));
    let audit = audits(&expired.data_dir);
    assert!(audit.iter().any(|entry| {
        entry["tool"] == json!("workspace.list")
            && entry["decision"] == json!("require_approval")
            && entry["risk"] == json!("write")
    }));
    assert!(audit.iter().any(|entry| {
        entry["tool"] == json!("workspace.list")
            && entry["decision"] == json!("deny")
            && entry["risk"] == json!("write")
    }));
    expired.cleanup();

    // 2. Global user stop while waiting: wakes bounded, no read, no root.
    let stopped = make("external-stop");
    let projects = make_external_projects(&stopped);
    let projects_text = path_string(&projects);
    stopped.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "workspace.list", "arguments": { "path": projects_text, "query": "psd2svg" }, "callId": "stop-list" }
        ]
    }));
    stopped
        .superbot
        .command(json!({ "type": "send", "text": "搜索外部目录" }), START)
        .expect("send");
    assert!(wait_until(
        || approval_card_matching(&stopped, "允许访问工作区外目录", Some(&projects_text)).is_some(),
        3_000
    ));
    let started = Instant::now();
    stopped
        .superbot
        .command(json!({ "type": "stop" }), START + 1_000)
        .expect("stop");
    wait_idle(&stopped.superbot, START + 1_000);
    assert!(
        started.elapsed() < Duration::from_millis(1_500),
        "external approval stop waited too long: {:?}",
        started.elapsed()
    );
    let snapshot = stopped.snapshot();
    assert!(snapshot["approvals"].as_array().expect("approvals").is_empty());
    assert!(snapshot["approvalHistory"].as_array().expect("history").is_empty());
    assert!(role_texts(&snapshot, "assistant").is_empty());
    assert!(role_texts(&snapshot, "system")
        .iter()
        .any(|line| line.contains("用户已停止本轮工具循环")));
    assert!(
        agent_lock(&stopped.superbot)
            .as_ref()
            .is_some_and(|runtime| runtime.external_read_roots.is_empty()),
        "stopped approval must not record a runtime root"
    );
    stopped.cleanup();

    // 3. Disable while waiting: wakes bounded without reading or cards left.
    let disabled = make("external-disable");
    let projects = make_external_projects(&disabled);
    let projects_text = path_string(&projects);
    disabled.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "workspace.list", "arguments": { "path": projects_text, "query": "psd2svg" }, "callId": "disable-list" }
        ]
    }));
    disabled
        .superbot
        .command(json!({ "type": "send", "text": "搜索外部目录" }), START)
        .expect("send");
    assert!(wait_until(
        || approval_card_matching(&disabled, "允许访问工作区外目录", Some(&projects_text)).is_some(),
        3_000
    ));
    let started = Instant::now();
    disabled
        .superbot
        .command(
            json!({ "type": "configure", "enabled": false }),
            START + 1_000,
        )
        .expect("disable");
    wait_idle(&disabled.superbot, START + 1_000);
    assert!(
        started.elapsed() < Duration::from_millis(1_500),
        "external approval disable waited too long: {:?}",
        started.elapsed()
    );
    let snapshot = disabled.snapshot();
    assert!(snapshot["approvals"].as_array().expect("approvals").is_empty());
    assert!(snapshot["approvalHistory"].as_array().expect("history").is_empty());
    assert!(role_texts(&snapshot, "assistant").is_empty());
    assert!(
        agent_lock(&disabled.superbot)
            .as_ref()
            .is_some_and(|runtime| runtime.external_read_roots.is_empty()),
        "disabled approval must not record a runtime root"
    );
    disabled.cleanup();
}


// ───────────────── BROWSER-DIRECT-01 scripted direct browser loop ─────────────────

#[derive(Clone)]
struct NoopCollaborativeLauncher;

impl crate::anvi::tool_backend::CollaborativeOperatorLauncher for NoopCollaborativeLauncher {
    fn launch(
        &self,
        _goal: &str,
        _control: &Receiver<Value>,
        _progress: &mut dyn FnMut(Value),
        _gate_open: bool,
        _tab_id: &str,
        _collaboration: Arc<dyn crate::superbot::browser::collab::OperatorCollaboration>,
    ) -> Result<Value, String> {
        Err("direct browser test: no nested operator".into())
    }
}

struct SyntheticSiteState {
    tab: Option<BrowserTabBinding>,
    next_tab: u64,
    fresh_tabs: u64,
    open_calls: u64,
    phase: &'static str,
    text: String,
    bumps: u64,
    autofilled: bool,
    doc_id: String,
    snapshot: u64,
}

#[derive(Clone)]
struct SyntheticSiteBroker {
    state: Arc<Mutex<SyntheticSiteState>>,
}

impl SyntheticSiteBroker {
    fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(SyntheticSiteState {
                tab: None,
                next_tab: 0,
                fresh_tabs: 0,
                open_calls: 0,
                phase: "login",
                text: String::new(),
                bumps: 0,
                autofilled: false,
                doc_id: "doc-login".into(),
                snapshot: 1,
            })),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SyntheticSiteState> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn fresh_tabs(&self) -> u64 {
        self.lock().fresh_tabs
    }

    fn open_calls(&self) -> u64 {
        self.lock().open_calls
    }

    fn bumps(&self) -> u64 {
        self.lock().bumps
    }

    fn phase(&self) -> &'static str {
        self.lock().phase
    }

    fn observation(&self) -> BrowserObservation {
        let state = self.lock();
        let mut observation = BrowserObservation {
            url: if state.phase == "login" {
                "https://accounts.example.test/login".into()
            } else {
                "https://accounts.example.test/logs".into()
            },
            title: if state.phase == "login" {
                "Sign in".into()
            } else {
                "Logs".into()
            },
            text_summary: if state.phase == "login" {
                "synthetic login form".into()
            } else {
                "synthetic logs page".into()
            },
            refs_summary: None,
            refs: Vec::new(),
            auth_state: if state.phase == "login" {
                PageAuthState::LoginDetected
            } else {
                PageAuthState::None
            },
            document_id: Some(state.doc_id.clone()),
            snapshot_id: Some(format!("{}-{}", state.doc_id, state.snapshot)),
            untrusted: true,
        };
        observation.refs = if state.phase == "login" {
            vec![
                BrowserObservationRef {
                    ref_id: "@1".into(),
                    tag: "input".into(),
                    role: "textbox".into(),
                    name: "Phone".into(),
                    kind: "tel".into(),
                    visible: true,
                    disabled: false,
                    checked: None,
                    selected: None,
                },
                BrowserObservationRef {
                    ref_id: "@2".into(),
                    tag: "input".into(),
                    role: "textbox".into(),
                    name: "Password".into(),
                    kind: "password".into(),
                    visible: true,
                    disabled: false,
                    checked: None,
                    selected: None,
                },
                BrowserObservationRef {
                    ref_id: "@3".into(),
                    tag: "button".into(),
                    role: "button".into(),
                    name: "Sign in".into(),
                    kind: "submit".into(),
                    visible: true,
                    disabled: false,
                    checked: None,
                    selected: None,
                },
            ]
        } else {
            vec![BrowserObservationRef {
                ref_id: "@4".into(),
                tag: "button".into(),
                role: "button".into(),
                name: "加载更多".into(),
                kind: "button".into(),
                visible: true,
                disabled: false,
                checked: None,
                selected: None,
            }]
        };
        observation
    }
}

impl BrowserBroker for SyntheticSiteBroker {
    fn open(&mut self, _session: &BrowserSessionId, url: &str) -> Result<OpenOutcome, BrokerError> {
        let mut state = self.lock();
        state.open_calls += 1;
        let binding = if let Some(existing) = state.tab.clone() {
            existing
        } else {
            state.next_tab += 1;
            state.fresh_tabs += 1;
            let binding = BrowserTabBinding {
                tab_id: format!("site-tab-{}", state.next_tab),
                profile: "isolated".into(),
                generation: Some(state.fresh_tabs),
            };
            state.tab = Some(binding.clone());
            binding
        };
        if url.contains("/login") {
            state.phase = "login";
            state.doc_id = "doc-login".into();
            state.autofilled = false;
            state.snapshot = 1;
            state.text = "Synthetic Sign in 请登录".into();
        } else {
            state.phase = "logs";
            state.doc_id = "doc-logs".into();
            state.snapshot = 1;
            state.text = (1..=30)
                .map(|index| format!("log-row-{index:03}: 日志内容\n"))
                .collect();
        }
        drop(state);
        Ok(OpenOutcome {
            tab: binding,
            observation: self.observation(),
        })
    }

    fn observe(&mut self, _session: &BrowserSessionId) -> Result<BrowserObservation, BrokerError> {
        if self.lock().tab.is_none() {
            return Err(BrokerError::TabClosed);
        }
        Ok(self.observation())
    }

    fn act(
        &mut self,
        _session: &BrowserSessionId,
        act: BrowserAct,
    ) -> Result<BrowserObservation, BrokerError> {
        let mut state = self.lock();
        if state.tab.is_none() {
            return Err(BrokerError::TabClosed);
        }
        match act {
            BrowserAct::ClickTarget {
                target: anvil_browser_session::ActTarget::Ref { r#ref },
            } if state.phase == "login" && r#ref == "@3" => {
                state.phase = "logs";
                state.doc_id = "doc-logs".into();
                state.snapshot = 1;
                state.text = (1..=30)
                    .map(|index| format!("log-row-{index:03}: 日志内容\n"))
                    .collect();
            }
            BrowserAct::ClickTarget {
                target: anvil_browser_session::ActTarget::Ref { r#ref },
            } if state.phase == "logs" && r#ref == "@4" => {
                // Same tab/document (no reload): append more rows and bump snapshot.
                state.bumps += 1;
                state.snapshot += 1;
                for index in 31..=33 {
                    state.text.push_str(&format!("log-row-{index:03}: 加载更多内容\n"));
                }
            }
            _ => {}
        }
        drop(state);
        Ok(self.observation())
    }

    fn inject_credential_fill(
        &mut self,
        _session: &BrowserSessionId,
        _request: CredentialFillRequest,
    ) -> Result<FillOutcome, BrokerError> {
        Ok(FillOutcome::Unavailable {
            state: anvil_browser_session::CredentialState::Available,
        })
    }

    fn page_text(
        &mut self,
        _session: &BrowserSessionId,
        selector: Option<&str>,
    ) -> Result<PageContent, BrokerError> {
        let state = self.lock();
        if state.tab.is_none() {
            return Err(BrokerError::TabClosed);
        }
        Ok(PageContent {
            content: state.text.clone(),
            truncated: false,
            selector: selector.map(str::to_string),
        })
    }

    fn page_html(
        &mut self,
        _session: &BrowserSessionId,
        selector: Option<&str>,
    ) -> Result<PageContent, BrokerError> {
        let state = self.lock();
        if state.tab.is_none() {
            return Err(BrokerError::TabClosed);
        }
        Ok(PageContent {
            content: format!("<main data-phase=\"{}\">synthetic page</main>", state.phase),
            truncated: false,
            selector: selector.map(str::to_string),
        })
    }

    fn direct_auto_login(
        &mut self,
        _session: &BrowserSessionId,
    ) -> Result<DirectAutoLoginOutcome, BrokerError> {
        let mut state = self.lock();
        if state.tab.is_none() {
            return Err(BrokerError::TabClosed);
        }
        if state.phase == "login" && !state.autofilled {
            state.autofilled = true;
            return Ok(DirectAutoLoginOutcome::Filled {
                fields: vec!["phone".into(), "password".into()],
            });
        }
        Ok(DirectAutoLoginOutcome::NotLogin)
    }

    fn close(&mut self, _session: &BrowserSessionId) -> Result<(), BrokerError> {
        let mut state = self.lock();
        state.tab = None;
        Ok(())
    }

    fn status(&mut self, _session: &BrowserSessionId) -> Result<Option<BrokerStatus>, BrokerError> {
        let state = self.lock();
        Ok(state.tab.as_ref().map(|tab| BrokerStatus {
            attached: true,
            tab: Some(tab.clone()),
            url: String::new(),
            title: String::new(),
        }))
    }
}

#[test]
fn direct_browser_scripted_tool_loop_login_logs_load_more_same_tab() {
    let harness = make("direct-scripted-site");
    let broker = SyntheticSiteBroker::new();
    let runtime = crate::anvi::AnviBrowserRuntime::assemble(
        crate::anvi::AnviRuntimeConfig::new(&harness.data_dir),
        broker.clone(),
        Box::new(crate::anvi::SystemRuntimeClock),
        Arc::new(crate::anvi::SystemRuntimeClock),
    )
    .expect("runtime");
    let backend = Arc::new(crate::anvi::tool_backend::AnviRuntimeBrowserToolBackend::new(
        runtime,
        Arc::new(NoopCollaborativeLauncher),
    ));
    harness.superbot.set_browser_tool_backend(backend);

    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{ "name": "browser.open", "arguments": { "url": "https://accounts.example.test/login" }, "callId": "open-1" }]
    }));
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{ "name": "browser.observe", "arguments": {}, "callId": "obs-1" }]
    }));
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{ "name": "browser.act", "arguments": { "action": "click", "ref": "@3" }, "callId": "login-1" }]
    }));
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{ "name": "browser.text", "arguments": {}, "callId": "logs-1" }]
    }));
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{ "name": "browser.act", "arguments": { "action": "click", "ref": "@4" }, "callId": "more-1" }]
    }));
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{ "name": "browser.text", "arguments": {}, "callId": "logs-2" }]
    }));
    harness.reasoner.push(json!({
        "reply": "已登录并在同一页面加载更多日志。",
        "operations": []
    }));

    harness.send("登录并读取日志、点击加载更多");

    let requests = harness.requests();
    assert_eq!(requests.len(), 7, "six tool rounds plus final reply");
    let after_observe = &requests[2].prompt;
    assert!(after_observe.contains("credentialsAutoFilled"), "{after_observe}");
    assert!(after_observe.contains("phone"), "{after_observe}");
    assert!(after_observe.contains("@3"), "{after_observe}");
    let after_login = &requests[3].prompt;
    assert!(after_login.contains("doc-logs"), "{after_login}");
    assert!(after_login.contains("@4"), "{after_login}");
    let after_logs = &requests[4].prompt;
    assert!(after_logs.contains("log-row-001"), "{after_logs}");
    assert!(after_logs.contains("log-row-030"), "{after_logs}");
    let after_more = &requests[5].prompt;
    assert!(after_more.contains("action"), "{after_more}");
    assert!(after_more.contains("加载更多"), "{after_more}");
    let final_prompt = &requests[6].prompt;
    assert!(final_prompt.contains("log-row-031"), "{final_prompt}");
    assert!(final_prompt.contains("log-row-033"), "{final_prompt}");
    assert!(final_prompt.contains("加载更多内容"), "{final_prompt}");
    assert!(
        !final_prompt.contains("browser.operator.start"),
        "operator tools must stay hidden from the catalog/prompt: {final_prompt}"
    );

    assert_eq!(broker.open_calls(), 1, "no reopen/reload on load more");
    assert_eq!(broker.fresh_tabs(), 1, "same owned tab across all turns");
    assert_eq!(broker.bumps(), 1, "load-more click executed once");
    assert_eq!(broker.phase(), "logs");
    assert_eq!(
        role_texts(&harness.snapshot(), "assistant").last().map(String::as_str),
        Some("已登录并在同一页面加载更多日志。")
    );
    let events = events(&harness.data_dir);
    assert!(events.iter().any(|event| event["kind"] == json!("tool_result")));
    harness.cleanup();
}

// ───────────────────────── Steering (TURN-STEER-01) ─────────────────────────

fn prompt_section<'a>(prompt: &'a str, start: &str, end: &str) -> &'a str {
    let from = prompt
        .find(start)
        .unwrap_or_else(|| panic!("missing prompt section {start}: {prompt}"));
    let rest = &prompt[from + start.len()..];
    match rest.find(end) {
        Some(index) => &rest[..index],
        None => rest,
    }
}

#[test]
fn busy_reasoner_steering_not_cancelled_and_replied_in_same_turn() {
    let harness = make("steer-busy-reasoner");
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    harness.reasoner.push_blocked(
        entered_tx,
        release_rx,
        json!({ "reply": "补充前的旧回复", "operations": [] }),
    );
    harness.reasoner.push(json!({
        "reply": "收到补充，改为先看报价。",
        "operations": []
    }));

    harness
        .superbot
        .command(json!({ "type": "send", "text": "原始请求" }), START)
        .expect("send original");
    entered_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("model call entered");
    harness
        .superbot
        .command(
            json!({ "type": "send", "text": "补充：先暂停并改看报价" }),
            START + 1,
        )
        .expect("send steering");
    let mid = harness.snapshot();
    assert_eq!(mid["busy"], json!(true), "turn must stay busy during steering");
    assert_eq!(
        role_texts(&mid, "user"),
        vec!["原始请求", "补充：先暂停并改看报价"]
    );
    release_tx.send(()).expect("release first call");
    wait_idle(&harness.superbot, START);

    let requests = harness.requests();
    assert_eq!(requests.len(), 2, "steering re-prompts once, no parallel turn");
    assert!(requests[1].prompt.contains("【用户补充（Steering）】"));
    assert!(requests[1].prompt.contains("补充：先暂停并改看报价"));
    assert!(requests[1].prompt.contains("原始请求"));
    assert_eq!(
        requests[1].prompt.matches("补充：先暂停并改看报价").count(),
        1,
        "steering must not be duplicated in prompt history"
    );
    let snapshot = harness.snapshot();
    assert_eq!(role_texts(&snapshot, "user"), vec!["原始请求", "补充：先暂停并改看报价"]);
    assert_eq!(role_texts(&snapshot, "assistant"), vec!["收到补充，改为先看报价。"]);
    assert!(role_texts(&snapshot, "system").is_empty(), "{snapshot}");
    assert!(
        !role_texts(&snapshot, "assistant").iter().any(|line| line == "补充前的旧回复"),
        "stale pre-steering reply must be discarded"
    );
    let inner = harness.superbot.lock();
    assert!(inner.queue_user.is_empty());
    assert!(inner.pending_steer.is_empty());
    drop(inner);
    assert_eq!(harness.backend.catalog()["capabilities"]["chat"], json!("read"));
    harness.cleanup();
}

#[test]
fn steering_during_tool_loop_keeps_task_and_injects_next_step() {
    let harness = make("steer-tool-loop");
    let fake = FakeBrowser::new();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    fake.block_next_call(entered_tx, release_rx);
    harness
        .superbot
        .set_browser_tool_backend(fake.clone() as Arc<dyn BrowserToolBackend>);
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": "browser.act",
            "arguments": { "action": "click", "ref": "ref-1" },
            "callId": "act-1"
        }]
    }));
    harness.reasoner.push(json!({
        "reply": "已停止继续点击，保留了刚才点击的真实结果。",
        "operations": []
    }));

    harness
        .superbot
        .command(json!({ "type": "send", "text": "点击提交按钮" }), START)
        .expect("send");
    entered_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("slow tool entered");
    harness
        .superbot
        .command(json!({ "type": "send", "text": "先别点那个，停一下" }), START + 1)
        .expect("send steering");
    assert_eq!(fake.stop_calls(), 0, "steering must not stop active operators");
    release_tx.send(()).expect("release tool");
    wait_idle(&harness.superbot, START);

    let calls = fake.calls();
    assert_eq!(calls.len(), 1, "in-flight tool finishes naturally: {calls:?}");
    assert_eq!(calls[0].0, "browser.act");
    assert_eq!(fake.stop_calls(), 0);
    let requests = harness.requests();
    assert_eq!(requests.len(), 2, "one tool round then steering-aware reply");
    let next_prompt = &requests[1].prompt;
    assert!(next_prompt.contains("【工具调用与结果】"), "{next_prompt}");
    assert!(next_prompt.contains("已执行受控动作"), "{next_prompt}");
    assert!(next_prompt.contains("【用户补充（Steering）】"), "{next_prompt}");
    assert!(next_prompt.contains("先别点那个，停一下"), "{next_prompt}");
    let snapshot = harness.snapshot();
    assert_eq!(
        role_texts(&snapshot, "assistant"),
        vec!["已停止继续点击，保留了刚才点击的真实结果。"]
    );
    assert_eq!(role_texts(&snapshot, "user"), vec!["点击提交按钮", "先别点那个，停一下"]);
    assert!(role_texts(&snapshot, "system").is_empty(), "{snapshot}");
    harness.cleanup();
}

#[test]
fn steering_arriving_with_tool_calls_skips_stale_tools() {
    let harness = make("steer-stale-tools");
    let fake = FakeBrowser::new();
    harness
        .superbot
        .set_browser_tool_backend(fake.clone() as Arc<dyn BrowserToolBackend>);
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    harness.reasoner.push_blocked(
        entered_tx,
        release_rx,
        json!({
            "reply": "",
            "tool_calls": [{
                "name": "browser.open",
                "arguments": { "url": "https://stale.example.test" },
                "callId": "stale-open"
            }]
        }),
    );
    harness.reasoner.push(json!({
        "reply": "收到，不打开旧页面了，先按你说的来。",
        "operations": []
    }));

    harness
        .superbot
        .command(json!({ "type": "send", "text": "打开旧页面" }), START)
        .expect("send");
    entered_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("call entered");
    harness
        .superbot
        .command(json!({ "type": "send", "text": "不要打开那个页面，先别操作" }), START + 1)
        .expect("send steering");
    release_tx.send(()).expect("release call");
    wait_idle(&harness.superbot, START);

    assert!(
        fake.calls().is_empty(),
        "pre-steering tool plan must not execute: {:?}",
        fake.calls()
    );
    assert_eq!(fake.stop_calls(), 0);
    let requests = harness.requests();
    assert_eq!(requests.len(), 2, "stale tool plan discarded and model re-prompted");
    assert!(requests[1].prompt.contains("【用户补充（Steering）】"));
    assert!(requests[1].prompt.contains("不要打开那个页面"));
    assert!(!requests[1].prompt.contains("https://stale.example.test"));
    let snapshot = harness.snapshot();
    assert_eq!(
        role_texts(&snapshot, "assistant"),
        vec!["收到，不打开旧页面了，先按你说的来。"]
    );
    assert!(role_texts(&snapshot, "system").is_empty(), "{snapshot}");
    harness.cleanup();
}

#[test]
fn multiple_steerings_bounded_and_ordered() {
    let harness = make("steer-multiple");
    let (entered1_tx, entered1_rx) = mpsc::channel();
    let (release1_tx, release1_rx) = mpsc::channel();
    harness.reasoner.push_blocked(
        entered1_tx,
        release1_rx,
        json!({ "reply": "被多条补充替代的旧回复", "operations": [] }),
    );
    harness.reasoner.push(json!({
        "reply": "已按八条补充的顺序处理结束。",
        "operations": []
    }));
    let (entered2_tx, entered2_rx) = mpsc::channel();
    let (release2_tx, release2_rx) = mpsc::channel();
    harness.reasoner.push_blocked(
        entered2_tx,
        release2_rx,
        json!({ "reply": "下一轮旧回复", "operations": [] }),
    );
    harness.reasoner.push(json!({
        "reply": "第二轮回复，只处理了最新一条补充。",
        "operations": []
    }));

    harness
        .superbot
        .command(json!({ "type": "send", "text": "起点" }), START)
        .expect("send start");
    entered1_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("first call entered");
    for index in 2..=9 {
        harness
            .superbot
            .command(
                json!({ "type": "send", "text": format!("补充{index}") }),
                START + index,
            )
            .unwrap_or_else(|error| panic!("steering {index} failed: {error}"));
    }
    let overflow = harness
        .superbot
        .command(json!({ "type": "send", "text": "补充10" }), START + 10)
        .expect_err("steering queue is bounded");
    assert!(overflow.contains("待处理消息队列已满"), "{overflow}");
    release1_tx.send(()).expect("release first call");
    wait_idle(&harness.superbot, START + 20);

    let requests = harness.requests();
    assert_eq!(requests.len(), 2);
    let prompt = &requests[1].prompt;
    assert!(prompt.contains("【用户补充（Steering）】"));
    let mocked = prompt_section(
        prompt,
        "\n\n【用户补充（Steering）】\n",
        "处理完成后自然地回复用户最新要求",
    );
    let mut last_position = 0usize;
    for index in 2..=9 {
        let label = format!("补充{index}");
        let position = mocked
            .find(&label)
            .unwrap_or_else(|| panic!("missing {label}: {mocked}"));
        assert!(position >= last_position, "steering order broken at {label}: {mocked}");
        last_position = position;
        assert_eq!(
            prompt.matches(&label).count(),
            1,
            "steering {label} must appear once: {prompt}"
        );
    }
    assert!(!prompt.contains("补充10"), "rejected steering must not leak");
    let snapshot = harness.snapshot();
    assert_eq!(role_texts(&snapshot, "assistant"), vec!["已按八条补充的顺序处理结束。"]);
    assert!(
        !role_texts(&snapshot, "user").iter().any(|line| line == "补充10"),
        "overflow user message must not be displayed: {snapshot}"
    );
    assert!(role_texts(&snapshot, "system").is_empty(), "{snapshot}");

    // A later turn collects only its own steering list, never the old turn's.
    harness
        .superbot
        .command(json!({ "type": "send", "text": "下一轮开始" }), START + 30)
        .expect("send next turn");
    entered2_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("second call entered");
    harness
        .superbot
        .command(json!({ "type": "send", "text": "第二轮补充" }), START + 31)
        .expect("send second steering");
    release2_tx.send(()).expect("release second call");
    wait_idle(&harness.superbot, START + 40);
    let requests = harness.requests();
    assert_eq!(requests.len(), 4);
    let second = &requests[3].prompt;
    assert!(second.contains("【用户补充（Steering）】"), "{second}");
    assert!(second.contains("第二轮补充"), "{second}");
    assert_eq!(second.matches("第二轮补充").count(), 1);
    let second_mocked = prompt_section(
        second,
        "\n\n【用户补充（Steering）】\n",
        "处理完成后自然地回复用户最新要求",
    );
    assert!(
        !second_mocked.contains("补充2"),
        "old turn steering must not be reinjected: {second_mocked}"
    );
    let snapshot = harness.snapshot();
    assert_eq!(
        role_texts(&snapshot, "assistant"),
        vec![
            "已按八条补充的顺序处理结束。",
            "第二轮回复，只处理了最新一条补充。"
        ]
    );
    assert!(role_texts(&snapshot, "system").is_empty(), "{snapshot}");
    harness.cleanup();
}

#[test]
fn steering_race_after_final_reply_goes_to_next_turn() {
    let harness = make("steer-race-after-reply");
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    harness
        .backend
        .block_next_assistant_notification(entered_tx, release_rx);
    harness.reasoner.push(json!({
        "reply": "第一轮回答",
        "operations": []
    }));
    harness.reasoner.push(json!({
        "reply": "第二轮回答",
        "operations": []
    }));

    harness
        .superbot
        .command(json!({ "type": "send", "text": "第一轮问题" }), START)
        .expect("send first");
    entered_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("assistant reply committed");
    let mid = harness.snapshot();
    assert_eq!(
        mid["messages"].as_array().unwrap().iter().map(|m| m["text"].clone()).collect::<Vec<_>>(),
        vec![json!("第一轮问题"), json!("第一轮回答")]
    );
    harness
        .superbot
        .command(json!({ "type": "send", "text": "第二轮问题" }), START + 1)
        .expect("send second during post-reply race");
    release_tx.send(()).expect("release notification");
    wait_idle(&harness.superbot, START);

    let requests = harness.requests();
    assert_eq!(requests.len(), 2, "post-reply steering runs as a normal next turn");
    let history = prompt_section(&requests[1].prompt, "【最近时间线】", "【可用能力】");
    assert!(history.contains("第一轮问题"), "{history}");
    assert!(history.contains("第一轮回答"), "{history}");
    assert!(!history.contains("第二轮问题"), "current input must not repeat in history: {history}");
    let snapshot = harness.snapshot();
    let messages: Vec<(&str, &str)> = snapshot["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|message| {
            (
                message["role"].as_str().unwrap_or_default(),
                message["text"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        messages,
        vec![
            ("user", "第一轮问题"),
            ("assistant", "第一轮回答"),
            ("user", "第二轮问题"),
            ("assistant", "第二轮回答"),
        ]
    );
    let inner = harness.superbot.lock();
    assert!(inner.queue_user.is_empty());
    assert!(inner.pending_steer.is_empty());
    drop(inner);
    harness.cleanup();
}

#[test]
fn non_busy_send_and_non_user_results_unchanged() {
    let harness = make("steer-nonbusy-results");
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    harness.reasoner.push_blocked(
        entered_tx,
        release_rx,
        json!({ "reply": "先回复原始输入", "operations": [] }),
    );
    harness.reasoner.push(json!({
        "reply": "已处理宿主事件的后台结果",
        "operations": []
    }));
    harness.reasoner.push(json!({
        "reply": "普通第三轮回复",
        "operations": []
    }));

    harness
        .superbot
        .command(json!({ "type": "send", "text": "原始输入" }), START)
        .expect("send original");
    entered_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("model call entered");
    harness
        .superbot
        .queue_host_event("【宿主事件】后台结果已完成", START + 1);
    {
        let inner = harness.superbot.lock();
        assert!(inner.pending_steer.is_empty(), "host results never steer");
        assert_eq!(inner.queue_result.len(), 1);
    }
    release_tx.send(()).expect("release call");
    wait_idle(&harness.superbot, START);

    let requests = harness.requests();
    assert_eq!(requests.len(), 2, "original reply plus queued host result turn");
    assert!(!requests[0].prompt.contains("【用户补充（Steering）】"));
    assert!(!requests[1].prompt.contains("【用户补充（Steering）】"));
    assert!(requests[1].prompt.contains("后台结果已完成"));
    let snapshot = harness.snapshot();
    assert_eq!(
        role_texts(&snapshot, "assistant"),
        vec!["先回复原始输入", "已处理宿主事件的后台结果"]
    );
    assert_eq!(role_texts(&snapshot, "user"), vec!["原始输入"]);
    assert!(role_texts(&snapshot, "system").is_empty(), "{snapshot}");

    // Non-busy ordinary send remains a fresh independent turn.
    harness.reasoner.push(json!({
        "reply": "普通第三轮回复",
        "operations": []
    }));
    harness.send("普通第三轮");
    let requests = harness.requests();
    assert_eq!(requests.len(), 3);
    assert!(!requests[2].prompt.contains("【用户补充（Steering）】"));
    assert!(requests[2].prompt.contains("普通第三轮"));
    let snapshot = harness.snapshot();
    assert_eq!(
        role_texts(&snapshot, "assistant"),
        vec!["先回复原始输入", "已处理宿主事件的后台结果", "普通第三轮回复"]
    );
    let inner = harness.superbot.lock();
    assert!(inner.queue_user.is_empty());
    assert!(inner.pending_steer.is_empty());
    drop(inner);
    harness.cleanup();
}

#[test]
fn prompt_history_excludes_current_and_future_queued_users() {
    let harness = make("steer-prompt-history");
    // Stop the worker before seeding runtime queues directly so it cannot race
    // ahead and pop the synthetic queued input while we build prompts.
    harness.superbot.shutdown();
    assert!(
        pi::SYSTEM_PROMPT.contains("【用户补充（Steering）】"),
        "system prompt must explain the steering section"
    );
    {
        let mut inner = harness.superbot.lock();
        inner.messages.push(super::store::Message {
            id: "msg-1".into(),
            role: "user".into(),
            text: "上一轮用户".into(),
            at: START,
            attachments: Vec::new(),
            model_text: None,
        });
        inner.messages.push(super::store::Message {
            id: "msg-2".into(),
            role: "assistant".into(),
            text: "上一轮回复".into(),
            at: START,
            attachments: Vec::new(),
            model_text: None,
        });
        inner.messages.push(super::store::Message {
            id: "msg-3".into(),
            role: "user".into(),
            text: "当前问题".into(),
            at: START + 1,
            attachments: Vec::new(),
            model_text: None,
        });
        inner.messages.push(super::store::Message {
            id: "msg-4".into(),
            role: "user".into(),
            text: "未来排队用户".into(),
            at: START + 2,
            attachments: Vec::new(),
            model_text: None,
        });
        inner.messages.push(super::store::Message {
            id: "msg-5".into(),
            role: "user".into(),
            text: "进行中补充".into(),
            at: START + 3,
            attachments: Vec::new(),
            model_text: None,
        });
        inner.queue_user.push_back(QueuedInput {
            text: "未来排队用户".into(),
            at: START + 2,
            attachments: Vec::new(),
            message_id: Some("msg-4".into()),
        });
        inner.pending_steer.push_back(super::SteeringInput {
            text: "进行中补充".into(),
            at: START + 3,
            attachments: Vec::new(),
            message_id: "msg-5".into(),
        });
    }
    let prompt = harness.superbot.build_prompt(&QueuedInput {
        text: "当前问题".into(),
        at: START + 1,
        attachments: Vec::new(),
        message_id: Some("msg-3".into()),
    });
    assert!(prompt.contains("【当前输入】\n当前问题"), "{prompt}");
    let history = prompt_section(&prompt, "【最近时间线】", "【可用能力】");
    assert!(history.contains("上一轮用户"), "{history}");
    assert!(history.contains("上一轮回复"), "{history}");
    assert!(!history.contains("当前问题"), "current input repeats in history: {history}");
    assert!(!history.contains("未来排队用户"), "future queued user leaked: {history}");
    assert!(!history.contains("进行中补充"), "future steering leaked: {history}");

    // A result/event turn has no current message id; it still excludes known
    // future queued and steering user messages from history.
    let result_prompt = harness.superbot.build_prompt(&QueuedInput {
        text: "【宿主事件】后台结果".into(),
        at: START + 4,
        attachments: Vec::new(),
        message_id: None,
    });
    let result_history = prompt_section(&result_prompt, "【最近时间线】", "【可用能力】");
    assert!(result_history.contains("上一轮回复"), "{result_history}");
    assert!(result_history.contains("当前问题"), "{result_history}");
    assert!(!result_history.contains("未来排队用户"), "{result_history}");
    assert!(!result_history.contains("进行中补充"), "{result_history}");
    harness.cleanup();
}

#[test]
fn steering_prompt_uses_sanitized_credential_copy_not_plaintext() {
    let harness = make("steer-inline-credential");
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    harness.reasoner.push_blocked(
        entered_tx,
        release_rx,
        json!({ "reply": "补充前的旧回复", "operations": [] }),
    );
    harness.reasoner.push(json!({
        "reply": "已按补充的安全信息继续登录。",
        "operations": []
    }));

    harness
        .superbot
        .command(json!({ "type": "send", "text": "原始登录请求" }), START)
        .expect("send original");
    entered_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("model call entered");
    let steering_text = "打开 https://example.test 账号：alice 密码：Str0ngSteerPass!";
    harness
        .superbot
        .command(json!({ "type": "send", "text": steering_text }), START + 1)
        .expect("send steering with inline credential");
    release_tx.send(()).expect("release call");
    wait_idle(&harness.superbot, START);

    let requests = harness.requests();
    assert_eq!(requests.len(), 2);
    let prompt = &requests[1].prompt;
    assert!(prompt.contains("【用户补充（Steering）】"), "{prompt}");
    assert!(prompt.contains("https://example.test"), "{prompt}");
    assert!(!prompt.contains("Str0ngSteerPass!"), "raw steering secret leaked: {prompt}");
    assert!(!prompt.contains("alice"), "raw steering account leaked: {prompt}");
    let snapshot = harness.snapshot();
    assert_eq!(
        role_texts(&snapshot, "user"),
        vec!["原始登录请求", steering_text],
        "user bubble keeps the original typed text"
    );
    assert_eq!(role_texts(&snapshot, "assistant"), vec!["已按补充的安全信息继续登录。"]);
    assert!(role_texts(&snapshot, "system").is_empty(), "{snapshot}");
    harness.cleanup();
}

// ───────────────────────── DSML tool-call fallback (MODEL-DSML-01) ─────────────────────────

const DSML_MARK: &str = "\u{FF5C}DSML\u{FF5C}";

fn dsml_calls_markup(root: &str, invokes: &[String]) -> String {
    format!(
        "<{DSML_MARK} {root}>\n{}\n</{DSML_MARK} {root}>",
        invokes.join("\n")
    )
}

fn dsml_invoke_markup(name: &str, params: &str) -> String {
    format!("<{DSML_MARK} invoke name=\"{name}\">\n{params}\n</{DSML_MARK} invoke>")
}

fn dsml_param_markup(name: &str, string: Option<bool>, value: &str) -> String {
    let attr = match string {
        Some(true) => " string=\"true\"",
        Some(false) => " string=\"false\"",
        None => "",
    };
    format!("<{DSML_MARK} parameter name=\"{name}\"{attr}>{value}</{DSML_MARK} parameter>")
}

fn assert_no_dsml_leak(label: &str, serialized: &str) {
    for needle in [DSML_MARK, "<invoke", "<parameter", "DSML"] {
        assert!(
            !serialized.contains(needle),
            "{label} leaked {needle}: {serialized}"
        );
    }
}

#[test]
fn dsml_pseudo_tool_call_executes_direct_browser_open_without_system_error() {
    let harness = make("dsml-pseudo-open");
    let fake = FakeBrowser::new();
    harness
        .superbot
        .set_browser_tool_backend(fake.clone() as Arc<dyn BrowserToolBackend>);
    let url = "http://127.0.0.1:64792/login?next=/logs";
    let arguments = json!({ "url": url });
    let sample = format!(
        "\n\n<{DSML_MARK} calls>\n<{DSML_MARK} invoke name=\"tool_calls\">\n<{DSML_MARK} parameter name=\"arguments\" string=\"false\">{arguments}</{DSML_MARK} parameter>\n<{DSML_MARK} parameter name=\"name\" string=\"true\">browser.open</{DSML_MARK} parameter>\n</{DSML_MARK} invoke>\n</{DSML_MARK} calls>"
    );
    harness.reasoner.push_text(sample);
    harness.reasoner.push(json!({
        "reply": "已打开登录页面。",
        "operations": []
    }));

    harness.send("打开测试页面");

    let calls = fake.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "browser.open");
    assert_eq!(calls[0].1, arguments);
    let requests = harness.requests();
    assert_eq!(requests.len(), 2, "DSML tool call must not trigger invalid retry");
    assert!(!requests[1].prompt.contains(DSML_MARK), "{}", requests[1].prompt);
    assert!(!requests[1].prompt.contains("【格式提醒】"), "{}", requests[1].prompt);

    let snapshot = harness.snapshot();
    assert!(role_texts(&snapshot, "system").is_empty(), "{snapshot}");
    assert_eq!(
        role_texts(&snapshot, "assistant").last().map(String::as_str),
        Some("已打开登录页面。")
    );
    let events = events(&harness.data_dir);
    assert_eq!(
        events.iter().filter(|event| event["kind"] == json!("tool_call")).count(),
        1
    );
    assert_eq!(
        events.iter().filter(|event| event["kind"] == json!("tool_result")).count(),
        1
    );
    let audit = audits(&harness.data_dir);
    assert!(audit.iter().any(|entry| entry["tool"] == json!("browser.open")));
    assert_no_dsml_leak("events", &serde_json::to_string(&events).unwrap());
    assert_no_dsml_leak("audit", &serde_json::to_string(&audit).unwrap());
    assert_no_dsml_leak("snapshot", &serde_json::to_string(&snapshot).unwrap());
    harness.cleanup();
}

#[test]
fn dsml_standard_multi_invoke_runs_browser_tools_with_typed_arguments() {
    let harness = make("dsml-standard-multi");
    let fake = FakeBrowser::new();
    harness
        .superbot
        .set_browser_tool_backend(fake.clone() as Arc<dyn BrowserToolBackend>);
    let open = dsml_invoke_markup(
        "browser.open",
        &format!(
            "{}\n{}",
            dsml_param_markup("url", None, "https://example.test/login"),
            dsml_param_markup("callId", Some(true), "open-1"),
        ),
    );
    let observe = dsml_invoke_markup(
        "browser.observe",
        &format!(
            "{}\n{}\n{}",
            dsml_param_markup("maxElements", Some(false), "25"),
            dsml_param_markup("includeRefs", Some(false), "true"),
            dsml_param_markup("sessionId", Some(true), "default"),
        ),
    );
    harness
        .reasoner
        .push_text(dsml_calls_markup("tool_calls", &[open, observe]));
    harness.reasoner.push(json!({
        "reply": "已打开并观察页面。",
        "operations": []
    }));

    harness.send("打开并观察页面");

    let calls = fake.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].0, "browser.open");
    assert_eq!(calls[0].1, json!({ "url": "https://example.test/login" }));
    assert_eq!(calls[1].0, "browser.observe");
    assert_eq!(
        calls[1].1,
        json!({ "maxElements": 25, "includeRefs": true, "sessionId": "default" })
    );
    let requests = harness.requests();
    assert_eq!(requests.len(), 2);
    assert!(!requests[1].prompt.contains(DSML_MARK), "{}", requests[1].prompt);
    assert!(requests[1].prompt.contains("已打开页面"), "{}", requests[1].prompt);
    assert!(requests[1].prompt.contains("页面已打开（登录页）"), "{}", requests[1].prompt);

    let snapshot = harness.snapshot();
    assert!(role_texts(&snapshot, "system").is_empty(), "{snapshot}");
    assert_eq!(
        role_texts(&snapshot, "assistant").last().map(String::as_str),
        Some("已打开并观察页面。")
    );
    let events = events(&harness.data_dir);
    assert_eq!(
        events.iter().filter(|event| event["kind"] == json!("tool_call")).count(),
        2
    );
    assert_eq!(
        events.iter().filter(|event| event["kind"] == json!("tool_result")).count(),
        2
    );
    let audit = audits(&harness.data_dir);
    for tool in ["browser.open", "browser.observe"] {
        assert!(audit.iter().any(|entry| entry["tool"] == json!(tool)), "missing audit for {tool}");
    }
    assert_no_dsml_leak("events", &serde_json::to_string(&events).unwrap());
    assert_no_dsml_leak("audit", &serde_json::to_string(&audit).unwrap());
    assert_no_dsml_leak("snapshot", &serde_json::to_string(&snapshot).unwrap());
    harness.cleanup();
}

#[test]
fn dsml_browser_operator_call_is_rejected_with_direct_guidance() {
    let harness = make("dsml-operator-disabled");
    let fake = FakeBrowser::new();
    harness
        .superbot
        .set_browser_tool_backend(fake.clone() as Arc<dyn BrowserToolBackend>);
    let operator = dsml_invoke_markup(
        "browser.operator.start",
        &dsml_param_markup("goal", Some(true), "old operator path"),
    );
    harness
        .reasoner
        .push_text(dsml_calls_markup("calls", &[operator]));
    harness.reasoner.push(json!({
        "reply": "已改用直接浏览器工具。",
        "operations": []
    }));

    harness.send("测试旧 operator 入口");

    assert!(
        fake.calls().is_empty(),
        "disabled browser.operator.* must never reach the backend: {:?}",
        fake.calls()
    );
    let requests = harness.requests();
    assert_eq!(requests.len(), 2);
    let prompt = &requests[1].prompt;
    assert!(prompt.contains("browser.operator.* 已停用"), "{prompt}");
    assert!(prompt.contains("browser.open / browser.observe / browser.text"), "{prompt}");
    assert!(!prompt.contains(DSML_MARK), "{prompt}");

    let snapshot = harness.snapshot();
    assert!(role_texts(&snapshot, "system").is_empty(), "{snapshot}");
    assert_eq!(
        role_texts(&snapshot, "assistant").last().map(String::as_str),
        Some("已改用直接浏览器工具。")
    );
    let events = events(&harness.data_dir);
    assert!(events.iter().any(|event| event["kind"] == json!("tool_result")));
    assert_no_dsml_leak("events", &serde_json::to_string(&events).unwrap());
    assert_no_dsml_leak("audit", &serde_json::to_string(&audits(&harness.data_dir)).unwrap());
    assert_no_dsml_leak("snapshot", &serde_json::to_string(&snapshot).unwrap());
    harness.cleanup();
}

#[test]
fn dsml_malformed_output_fails_closed_and_uses_existing_retry_path() {
    let harness = make("dsml-malformed-retry");
    let fake = FakeBrowser::new();
    harness
        .superbot
        .set_browser_tool_backend(fake.clone() as Arc<dyn BrowserToolBackend>);
    let malformed = format!(
        "<{DSML_MARK} calls>\n<{DSML_MARK} invoke name=\"browser.open\">\n<{DSML_MARK} parameter name=\"url\" string=\"true\">https://example.test/unclosed</{DSML_MARK} parameter>\n</{DSML_MARK} invoke>"
    );
    harness.reasoner.push_text(malformed);
    harness.reasoner.push(json!({
        "reply": "已按 JSON 格式重新回复。",
        "operations": []
    }));

    harness.send("打开页面");

    assert!(
        fake.calls().is_empty(),
        "malformed DSML must never execute tools: {:?}",
        fake.calls()
    );
    let requests = harness.requests();
    assert_eq!(requests.len(), 2, "malformed DSML uses the single invalid retry");
    assert!(requests[1].prompt.contains("【格式提醒】"), "{}", requests[1].prompt);
    assert!(!requests[1].prompt.contains(DSML_MARK), "{}", requests[1].prompt);
    assert!(!requests[1].prompt.contains("unclosed"), "{}", requests[1].prompt);
    let snapshot = harness.snapshot();
    assert!(role_texts(&snapshot, "system").is_empty(), "{snapshot}");
    assert_eq!(
        role_texts(&snapshot, "assistant").last().map(String::as_str),
        Some("已按 JSON 格式重新回复。")
    );
    assert!(events(&harness.data_dir).is_empty());
    harness.cleanup();
}

#[test]
fn dsml_unregistered_tool_and_secret_arguments_reach_normal_guards_and_redaction() {
    let harness = make("dsml-normal-guards");
    let secret = "{{SECRET_c78n7o7h}}";
    let unknown = dsml_invoke_markup("tools.unknown", "");
    let write = dsml_invoke_markup(
        "workspace.write",
        &format!(
            "{}\n{}",
            dsml_param_markup("path", Some(true), "dsml-secret.md"),
            dsml_param_markup("content", Some(true), secret),
        ),
    );
    harness
        .reasoner
        .push_text(dsml_calls_markup("calls", &[unknown, write]));
    harness.reasoner.push(json!({
        "reply": "已读取真实工具结果并完成。",
        "operations": []
    }));

    harness.send("测试工具安全校验");

    let requests = harness.requests();
    assert_eq!(requests.len(), 2);
    let prompt = &requests[1].prompt;
    assert!(prompt.contains("工具调用无效"), "{prompt}");
    assert!(prompt.contains("unknown tool"), "{prompt}");
    assert!(!prompt.contains(secret), "secret leaked into model prompt: {prompt}");
    assert!(!prompt.contains(DSML_MARK), "{prompt}");
    let workspace = WorkspaceStore::open(&harness.data_dir, WORKSPACE_ID).expect("workspace");
    assert_eq!(workspace.read_file("dsml-secret.md").expect("file"), secret);

    let snapshot = harness.snapshot();
    assert!(role_texts(&snapshot, "system").is_empty(), "{snapshot}");
    assert_eq!(
        role_texts(&snapshot, "assistant").last().map(String::as_str),
        Some("已读取真实工具结果并完成。")
    );
    let events = events(&harness.data_dir);
    assert_eq!(
        events.iter().filter(|event| event["kind"] == json!("tool_call")).count(),
        2
    );
    assert_eq!(
        events.iter().filter(|event| event["kind"] == json!("tool_result")).count(),
        2
    );
    let audit = audits(&harness.data_dir);
    assert!(audit.iter().any(|entry| entry["tool"] == json!("workspace.write")));
    assert!(audit.iter().any(|entry| entry["tool"] == json!("tools.unknown")));
    let events_json = serde_json::to_string(&events).unwrap();
    let audit_json = serde_json::to_string(&audit).unwrap();
    let snapshot_json = serde_json::to_string(&snapshot).unwrap();
    assert!(!events_json.contains(secret), "secret leaked into events: {events_json}");
    assert!(!audit_json.contains(secret), "secret leaked into audit: {audit_json}");
    assert!(!snapshot_json.contains(secret), "secret leaked into snapshot: {snapshot_json}");
    assert_no_dsml_leak("events", &events_json);
    assert_no_dsml_leak("audit", &audit_json);
    assert_no_dsml_leak("snapshot", &snapshot_json);
    harness.cleanup();
}

#[test]
fn dsml_multi_invoke_with_steering_keeps_real_result_and_replies() {
    let harness = make("dsml-steer");
    let fake = FakeBrowser::new();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    fake.block_next_call(entered_tx, release_rx);
    harness
        .superbot
        .set_browser_tool_backend(fake.clone() as Arc<dyn BrowserToolBackend>);
    let open = dsml_invoke_markup(
        "browser.open",
        &dsml_param_markup("url", Some(true), "https://example.test/first"),
    );
    let observe = dsml_invoke_markup(
        "browser.observe",
        &dsml_param_markup("maxElements", Some(false), "25"),
    );
    harness
        .reasoner
        .push_text(dsml_calls_markup("calls", &[open, observe]));
    harness.reasoner.push(json!({
        "reply": "已停止继续操作，保留了打开页面的真实结果。",
        "operations": []
    }));

    harness
        .superbot
        .command(json!({ "type": "send", "text": "打开页面并观察" }), START)
        .expect("send");
    entered_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("slow browser tool entered");
    harness
        .superbot
        .command(json!({ "type": "send", "text": "先别继续了，停一下" }), START + 1)
        .expect("send steering");
    release_tx.send(()).expect("release tool");
    wait_idle(&harness.superbot, START);

    let calls = fake.calls();
    assert_eq!(calls.len(), 1, "stale second DSML invoke must be skipped: {calls:?}");
    assert_eq!(calls[0].0, "browser.open");
    let requests = harness.requests();
    assert_eq!(requests.len(), 2);
    let next_prompt = &requests[1].prompt;
    assert!(next_prompt.contains("【工具调用与结果】"), "{next_prompt}");
    assert!(next_prompt.contains("已打开页面"), "{next_prompt}");
    assert!(next_prompt.contains("【用户补充（Steering）】"), "{next_prompt}");
    assert!(next_prompt.contains("先别继续了，停一下"), "{next_prompt}");
    assert!(!next_prompt.contains(DSML_MARK), "{next_prompt}");
    let snapshot = harness.snapshot();
    assert!(role_texts(&snapshot, "system").is_empty(), "{snapshot}");
    assert_eq!(
        role_texts(&snapshot, "assistant").last().map(String::as_str),
        Some("已停止继续操作，保留了打开页面的真实结果。")
    );
    harness.cleanup();
}

// ───────────────────────── Dynamic busy emoji (BUSY-EMOJI-DYNAMIC-01) ─────────────────────────

fn collapsed_busy_operations(operations: &[Option<String>]) -> Vec<Option<&str>> {
    let mut collapsed: Vec<Option<&str>> = Vec::new();
    for operation in operations {
        let value = operation.as_deref();
        if collapsed.last() != Some(&value) {
            collapsed.push(value);
        }
    }
    collapsed
}

/// Validate every transient busy event payload: an object with exactly one
/// `operation` key holding a fixed operation name or `null`, never extra
/// fields, free text or nested data.
fn busy_event_operations(events: &[Value]) -> Vec<Option<String>> {
    events
        .iter()
        .map(|event| {
            let object = event
                .as_object()
                .unwrap_or_else(|| panic!("busy event must be an object: {event}"));
            assert_eq!(object.len(), 1, "busy event must be value-only: {event}");
            assert!(object.contains_key("operation"), "{event}");
            match object.get("operation") {
                Some(Value::Null) => None,
                Some(Value::String(name)) => {
                    assert!(
                        BusyOperation::from_name(name).is_some(),
                        "busy event must carry a fixed operation name: {event}"
                    );
                    Some(name.clone())
                }
                other => panic!("busy event operation must be a string or null: {other:?}"),
            }
        })
        .collect()
}

#[test]
fn busy_operation_for_tool_maps_structural_names_and_query_argument() {
    let cases: &[(&str, Value, BusyOperation)] = &[
        ("browser.open", json!({ "url": "https://example.test" }), BusyOperation::Browser),
        ("browser.observe", json!({}), BusyOperation::Browser),
        ("browser.text", json!({}), BusyOperation::Browser),
        ("browser.html", json!({}), BusyOperation::Browser),
        ("browser.act", json!({ "action": "click", "ref": "r1" }), BusyOperation::Browser),
        ("browser.close", json!({}), BusyOperation::Browser),
        ("browser.operator.start", json!({ "goal": "x" }), BusyOperation::Browser),
        ("ask_user", json!({ "question": "继续吗？" }), BusyOperation::Approval),
        ("approval.request", json!({}), BusyOperation::Approval),
        ("agent.spawn", json!({}), BusyOperation::Subagent),
        ("agent.send", json!({}), BusyOperation::Subagent),
        ("agent.wait", json!({}), BusyOperation::Subagent),
        ("agent.stop", json!({}), BusyOperation::Subagent),
        ("schedule.create", json!({}), BusyOperation::Schedule),
        ("schedule.list", json!({}), BusyOperation::Schedule),
        ("schedule.cancel", json!({}), BusyOperation::Schedule),
        ("workspace.read", json!({ "path": "notes.md" }), BusyOperation::Read),
        ("workspace.list", json!({}), BusyOperation::Read),
        ("workspace.list", json!({ "query": "   " }), BusyOperation::Read),
        ("workspace.list", json!({ "query": "report" }), BusyOperation::Search),
        ("task.get", json!({ "taskId": "t1" }), BusyOperation::Read),
        ("task.list", json!({}), BusyOperation::Read),
        ("plan.get", json!({}), BusyOperation::Read),
        ("workspace.write", json!({ "path": "a.md", "content": "x" }), BusyOperation::Write),
        ("plan.update", json!({}), BusyOperation::Write),
        ("save_memory", json!({}), BusyOperation::Memory),
        ("memory.save", json!({}), BusyOperation::Memory),
        ("memory.search", json!({ "query": "notes" }), BusyOperation::Search),
        ("search_docs", json!({}), BusyOperation::Search),
        ("find_file", json!({}), BusyOperation::Search),
        ("query_records", json!({}), BusyOperation::Search),
        ("grep_files", json!({}), BusyOperation::Search),
        ("record_meeting", json!({}), BusyOperation::Meeting),
        ("meeting.start", json!({}), BusyOperation::Meeting),
        ("audio.record", json!({}), BusyOperation::Meeting),
        ("send_message", json!({}), BusyOperation::Channel),
        ("list_channels", json!({}), BusyOperation::Channel),
        ("channel.post", json!({}), BusyOperation::Channel),
        ("mail.send", json!({}), BusyOperation::Channel),
        ("custom.alpha", json!({}), BusyOperation::Tool),
        ("tools.unknown", json!({}), BusyOperation::Tool),
        ("widget", json!({}), BusyOperation::Tool),
    ];
    for (name, arguments, expected) in cases {
        assert_eq!(
            busy_operation_for_tool(name, arguments),
            *expected,
            "operation for {name} {arguments}"
        );
    }
    // The reportable names match the frontend allowlist spellings.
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
        assert!(!operation.as_str().is_empty());
    }
    assert_eq!(BusyOperation::Thinking.as_str(), "thinking");
    assert_eq!(BusyOperation::Browser.as_str(), "browser");
    assert_eq!(BusyOperation::Approval.as_str(), "approval");
    assert_eq!(BusyOperation::Replying.as_str(), "replying");
}

#[test]
fn busy_operation_switches_live_for_each_tool_and_clears_after_the_turn() {
    let harness = make("busy-op-batch");
    let fake_browser = FakeBrowser::new();
    harness
        .superbot
        .set_browser_tool_backend(fake_browser.clone() as Arc<dyn BrowserToolBackend>);
    let fake_schedule = FakeScheduleService::new();
    harness.superbot.set_schedule_service(fake_schedule.clone());
    harness.backend.observe_busy_operation(&harness.superbot);
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "browser.open", "arguments": { "url": "https://example.test" }, "callId": "open-1" },
            { "name": "memory.search", "arguments": { "query": "回复偏好", "limit": 1 }, "callId": "mem-1" },
            { "name": "workspace.write", "arguments": { "path": "notes.md", "content": "hello" }, "callId": "write-1" },
            { "name": "workspace.read", "arguments": { "path": "notes.md" }, "callId": "read-1" },
            { "name": "agent.wait", "arguments": { "agentId": "anvi-missing", "timeoutMs": 1 }, "callId": "wait-1" },
            { "name": "schedule.list", "arguments": {}, "callId": "sched-1" },
            { "name": "ask_user", "arguments": { "question": "要继续吗？", "choices": ["继续", "停止"] }, "callId": "ask-1" },
            { "name": "custom.alpha", "arguments": {}, "callId": "generic-1" }
        ]
    }));
    harness.reasoner.push(json!({
        "reply": "工具批次已完成。",
        "operations": []
    }));

    harness.send("执行一组工具");

    let operations = harness.backend.busy_operations();
    let collapsed = collapsed_busy_operations(&operations);
    assert_eq!(
        collapsed,
        vec![
            None,
            Some("thinking"),
            Some("browser"),
            Some("thinking"),
            Some("search"),
            Some("thinking"),
            Some("write"),
            Some("thinking"),
            Some("read"),
            Some("thinking"),
            Some("subagent"),
            Some("thinking"),
            Some("schedule"),
            Some("thinking"),
            Some("approval"),
            Some("thinking"),
            Some("tool"),
            Some("thinking"),
            None,
        ],
        "expected ordered operation transitions, got {operations:?}"
    );
    assert!(
        harness.backend.emits.load(Ordering::SeqCst) <= 60,
        "operation changes must stay bounded, got {} emits",
        harness.backend.emits.load(Ordering::SeqCst)
    );
    // Every change also emits one value-only transient busy event, in the same
    // bounded order and without the seeded initial idle observation.
    let busy_events = harness.backend.busy_events();
    let event_operations = busy_event_operations(&busy_events);
    assert_eq!(
        collapsed_busy_operations(&event_operations),
        collapsed[1..],
        "busy events follow the same ordered transitions: {busy_events:?}"
    );
    assert!(
        busy_events.len() <= 60,
        "busy events must stay bounded, got {}",
        busy_events.len()
    );
    let snapshot = harness.snapshot();
    assert_eq!(snapshot["busy"], json!(false));
    assert!(snapshot.get("busyOperation").is_none(), "{snapshot}");
    assert_eq!(fake_browser.calls().len(), 1);
    assert_eq!(fake_browser.calls()[0].0, "browser.open");
    let state_text = std::fs::read_to_string(
        harness.data_dir.join("superbot").join("state.json"),
    )
    .expect("state text");
    assert!(
        !state_text.contains("busyOperation")
            && !state_text.contains("busy_operation")
            && !state_text.contains("anvil://superbot-busy"),
        "busy operation and its transient events must stay session-only: {state_text}"
    );
    for event in events(&harness.data_dir) {
        let text = event.to_string();
        assert!(
            !text.contains("anvil://superbot-busy") && !text.contains("busyOperation"),
            "busy event must never be persisted or audited: {text}"
        );
    }

    // Restart does not resurrect any operation; snapshots stay compatible.
    harness.superbot.shutdown();
    let (backend2, backend2_inner) = LoopBackend::new();
    let (reasoner2, _requests2) = ScriptedReasoner::new();
    let reasoner_trait2: Arc<dyn Reasoner> = reasoner2.clone();
    let restarted = Superbot::new(
        harness.data_dir.clone(),
        backend2,
        reasoner_trait2,
        START + 1_000,
    );
    let restored = restarted.snapshot(START + 1_000).expect("restored snapshot");
    assert!(restored.get("busyOperation").is_none(), "{restored}");
    assert!(backend2_inner.busy_operations().is_empty());
    restarted.shutdown();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[test]
fn busy_operation_keeps_tool_category_while_blocked_and_returns_to_thinking() {
    let harness = make("busy-op-blocked-browser");
    let fake = FakeBrowser::new();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    fake.block_next_call(entered_tx, release_rx);
    harness
        .superbot
        .set_browser_tool_backend(fake.clone() as Arc<dyn BrowserToolBackend>);
    let (model_entered_tx, model_entered_rx) = mpsc::channel();
    let (model_release_tx, model_release_rx) = mpsc::channel();
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": "browser.open",
            "arguments": { "url": "https://example.test" },
            "callId": "open-1"
        }]
    }));
    harness.reasoner.push_blocked(
        model_entered_tx,
        model_release_rx,
        json!({ "reply": "已按补充要求处理完成。", "operations": [] }),
    );

    harness
        .superbot
        .command(json!({ "type": "send", "text": "打开页面" }), START)
        .expect("send");
    entered_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("slow browser tool entered");
    let blocked_tool = harness.snapshot();
    assert_eq!(blocked_tool["busy"], json!(true));
    assert_eq!(blocked_tool["busyOperation"], json!("browser"), "{blocked_tool}");

    // Steering while the tool is still running never clears or mislabels it.
    harness
        .superbot
        .command(json!({ "type": "send", "text": "补充：看完就停止" }), START + 1)
        .expect("send steering");
    let steered = harness.snapshot();
    assert_eq!(steered["busy"], json!(true));
    assert_eq!(steered["busyOperation"], json!("browser"), "{steered}");
    release_tx.send(()).expect("release browser tool");

    model_entered_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("next model call entered");
    let between = harness.snapshot();
    assert_eq!(between["busy"], json!(true));
    assert_eq!(between["busyOperation"], json!("thinking"), "{between}");
    model_release_tx.send(()).expect("release next model call");
    wait_idle(&harness.superbot, START + 2);

    let snapshot = harness.snapshot();
    assert_eq!(snapshot["busy"], json!(false));
    assert!(snapshot.get("busyOperation").is_none(), "{snapshot}");
    assert_eq!(fake.calls().len(), 1);
    let requests = harness.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].prompt.contains("【用户补充（Steering）】"));
    assert_eq!(
        role_texts(&snapshot, "assistant"),
        vec!["已按补充要求处理完成。"]
    );
    harness.cleanup();
}

#[test]
fn busy_operation_shows_approval_while_waiting_then_restores_tool_category() {
    let harness = make("busy-op-approval");
    register_test_sensitive_tool(&harness);
    harness.backend.observe_busy_operation(&harness.superbot);
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": TEST_SENSITIVE_TOOL,
            "arguments": { "note": "busy emoji approval wait" },
            "callId": "sens-1"
        }]
    }));
    harness.reasoner.push(json!({
        "reply": "审批完成后已写入。",
        "operations": []
    }));

    harness
        .superbot
        .command(json!({ "type": "send", "text": "执行敏感写入" }), START)
        .expect("send");
    assert!(
        wait_until(|| tool_approval_card(&harness).is_some(), 3_000),
        "approval card did not appear"
    );
    let waiting = harness.snapshot();
    assert_eq!(waiting["busy"], json!(true));
    assert_eq!(waiting["busyOperation"], json!("approval"), "{waiting}");
    let card = tool_approval_card(&harness).expect("approval card");
    let id = card["id"].as_str().expect("approval id").to_string();
    harness
        .superbot
        .command(
            json!({ "type": "decide", "id": id, "approve": true }),
            START + 1_000,
        )
        .expect("approve card");
    wait_idle(&harness.superbot, START + 1_000);

    let operations = harness.backend.busy_operations();
    let collapsed = collapsed_busy_operations(&operations);
    let approval_position = collapsed
        .iter()
        .position(|value| *value == Some("approval"))
        .unwrap_or_else(|| panic!("approval never reported: {collapsed:?}"));
    let write_after = collapsed[approval_position..]
        .iter()
        .any(|value| *value == Some("write"));
    assert!(
        write_after,
        "tool category restored after approval: {collapsed:?}"
    );
    assert!(
        collapsed.last() == Some(&None),
        "busy operation cleared after turn: {collapsed:?}"
    );
    let snapshot = harness.snapshot();
    assert_eq!(snapshot["busy"], json!(false));
    assert!(snapshot.get("busyOperation").is_none(), "{snapshot}");
    assert_eq!(
        role_texts(&snapshot, "assistant"),
        vec!["审批完成后已写入。"]
    );
    harness.cleanup();
}

#[test]
fn busy_operation_clears_on_stop_disable_and_model_error() {
    // User stop while a model call is in flight.
    let stopped = make("busy-op-stop");
    let (entered, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    stopped.reasoner.push_blocked(
        entered,
        release_rx,
        json!({ "reply": "", "tool_calls": [{ "name": "workspace.write", "arguments": { "path": "x.md", "content": "x" } }] }),
    );
    stopped
        .superbot
        .command(json!({ "type": "send", "text": "停止测试" }), START)
        .expect("send");
    entered_rx.recv_timeout(Duration::from_secs(3)).expect("entered");
    assert_eq!(stopped.snapshot()["busyOperation"], json!("thinking"));
    stopped
        .superbot
        .command(json!({ "type": "stop" }), START)
        .expect("stop");
    release_tx.send(()).expect("release");
    wait_idle(&stopped.superbot, START);
    let snapshot = stopped.snapshot();
    assert!(snapshot.get("busyOperation").is_none(), "{snapshot}");
    stopped.cleanup();

    // Disable while the model call is in flight.
    let disabled = make("busy-op-disable");
    let (entered, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    disabled.reasoner.push_blocked(
        entered,
        release_rx,
        json!({ "reply": "稍后回复", "operations": [] }),
    );
    disabled
        .superbot
        .command(json!({ "type": "send", "text": "禁用测试" }), START)
        .expect("send");
    entered_rx.recv_timeout(Duration::from_secs(3)).expect("entered");
    assert_eq!(disabled.snapshot()["busyOperation"], json!("thinking"));
    disabled
        .superbot
        .command(json!({ "type": "configure", "enabled": false }), START)
        .expect("disable");
    release_tx.send(()).expect("release");
    wait_idle(&disabled.superbot, START);
    assert!(
        disabled.snapshot().get("busyOperation").is_none(),
        "{:?}",
        disabled.snapshot()
    );
    disabled.cleanup();

    // Model error ends the turn without leaving a stale operation.
    let errored = make("busy-op-error");
    errored
        .superbot
        .command(json!({ "type": "send", "text": "模型失败测试" }), START)
        .expect("send");
    wait_idle(&errored.superbot, START);
    let snapshot = errored.snapshot();
    assert_eq!(snapshot["busy"], json!(false));
    assert!(snapshot.get("busyOperation").is_none(), "{snapshot}");
    assert!(
        role_texts(&snapshot, "system")
            .iter()
            .any(|line| line.contains("模型推理失败")),
        "{snapshot}"
    );
    errored.cleanup();
}

#[test]
fn stream_emits_safe_reply_deltas_and_clears_on_final_reply() {
    let harness = make("stream-final-reply");
    harness.backend.observe_busy_operation(&harness.superbot);
    harness.reasoner.push_stream(
        &["你好", "，世界"],
        json!({ "reply": "你好，世界", "operations": [] }).to_string(),
    );

    harness.send("打个招呼");

    let streams = harness.backend.streams();
    assert_eq!(streams.len(), 3, "two deltas plus one done clear: {streams:?}");
    let stream_id = streams[0]["streamId"].as_str().expect("streamId").to_string();
    let turn_id = streams[0]["turnId"].as_str().expect("turnId").to_string();
    let message_id = streams[0]["messageId"].as_str().expect("messageId").to_string();
    assert!(!stream_id.is_empty());
    assert!(turn_id.starts_with("turn-"), "{turn_id}");
    assert_eq!(message_id, "msg-1");
    assert_eq!(streams[0], json!({
        "streamId": stream_id,
        "turnId": turn_id,
        "messageId": message_id,
        "text": "你好",
        "delta": "你好",
        "done": false,
    }));
    assert_eq!(streams[1], json!({
        "streamId": stream_id,
        "turnId": turn_id,
        "messageId": message_id,
        "text": "你好，世界",
        "delta": "，世界",
        "done": false,
    }));
    assert_eq!(streams[2], json!({
        "streamId": stream_id,
        "turnId": turn_id,
        "messageId": message_id,
        "text": "",
        "delta": "",
        "done": true,
    }));
    assert_eq!(
        harness.backend.stream_operations(),
        vec![Some("replying".to_string()); 3]
    );
    // The first safe reply delta switches the live busy family to `replying`;
    // later deltas of the same model call never re-emit it.
    let busy_events = harness.backend.busy_events();
    let event_operations = busy_event_operations(&busy_events);
    assert_eq!(
        collapsed_busy_operations(&event_operations),
        vec![Some("thinking"), Some("replying"), None],
        "one bounded replying event for the whole stream: {busy_events:?}"
    );
    assert_eq!(busy_events.len(), 3, "thinking, replying, idle: {busy_events:?}");
    let snapshot = harness.snapshot();
    assert_eq!(snapshot["busy"], json!(false));
    assert!(snapshot.get("busyOperation").is_none(), "{snapshot}");
    assert_eq!(role_texts(&snapshot, "assistant"), vec!["你好，世界"]);
    assert!(role_texts(&snapshot, "system").is_empty(), "{snapshot}");
    assert_eq!(role_texts(&snapshot, "user"), vec!["打个招呼"]);
    let state_text = std::fs::read_to_string(harness.data_dir.join("superbot").join("state.json"))
        .expect("state text");
    for forbidden in ["streamId", "turnId", "messageId\":\"msg", "streamingReply"] {
        assert!(!state_text.contains(forbidden), "{forbidden} leaked into state: {state_text}");
    }
    for event in events(&harness.data_dir) {
        let text = event.to_string();
        assert!(!text.contains("streamId"), "stream leaked into event: {text}");
        assert!(!text.contains("delta"), "stream leaked into event: {text}");
    }
    for audit in audits(&harness.data_dir) {
        let text = audit.to_string();
        assert!(!text.contains("streamId"), "stream leaked into audit: {text}");
    }
    for request in harness.requests() {
        assert!(
            !request.prompt.contains("streamId") && !request.prompt.contains("你好，世界"),
            "stream text leaked into prompt: {}",
            request.prompt
        );
    }
    harness.cleanup();
}

#[test]
fn stream_clears_before_tool_calls_and_resumes_on_final_model_call() {
    let harness = make("stream-tool-calls");
    let fake_browser = FakeBrowser::new();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    fake_browser.block_next_call(entered_tx, release_rx);
    harness
        .superbot
        .set_browser_tool_backend(fake_browser.clone() as Arc<dyn BrowserToolBackend>);
    harness.backend.observe_busy_operation(&harness.superbot);
    harness.reasoner.push_stream(
        &["我先看看"],
        json!({
            "reply": "我先看看",
            "tool_calls": [{
                "name": "browser.open",
                "arguments": { "url": "https://example.test" },
                "callId": "open-1"
            }]
        })
        .to_string(),
    );
    harness.reasoner.push_stream(
        &["已打开"],
        json!({ "reply": "已打开页面。", "operations": [] }).to_string(),
    );

    harness
        .superbot
        .command(json!({ "type": "send", "text": "打开页面" }), START)
        .expect("send");
    entered_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("browser tool entered");

    let mid = harness.backend.streams();
    assert_eq!(mid.len(), 2, "draft delta then clear before the tool: {mid:?}");
    let first_stream = mid[0]["streamId"].as_str().expect("stream id").to_string();
    assert_eq!(mid[0]["text"], json!("我先看看"));
    assert_eq!(mid[0]["delta"], json!("我先看看"));
    assert_eq!(mid[0]["done"], json!(false));
    assert_eq!(mid[1]["streamId"], json!(first_stream));
    assert_eq!(mid[1]["text"], json!(""));
    assert_eq!(mid[1]["delta"], json!(""));
    assert_eq!(mid[1]["done"], json!(true));
    let blocked = harness.snapshot();
    assert_eq!(blocked["busy"], json!(true));
    assert_eq!(blocked["busyOperation"], json!("browser"), "{blocked}");
    assert_eq!(fake_browser.calls().len(), 0, "call is blocked, not completed yet");

    release_tx.send(()).expect("release browser tool");
    wait_idle(&harness.superbot, START);

    let streams = harness.backend.streams();
    assert_eq!(streams.len(), 4, "second model call streams after the tool: {streams:?}");
    let second_stream = streams[2]["streamId"].as_str().expect("stream id").to_string();
    assert_ne!(first_stream, second_stream);
    assert_eq!(streams[2]["text"], json!("已打开"));
    assert_eq!(streams[2]["delta"], json!("已打开"));
    assert_eq!(streams[2]["done"], json!(false));
    assert_eq!(streams[3]["streamId"], json!(second_stream));
    assert_eq!(streams[3]["done"], json!(true));
    assert_eq!(
        harness.backend.stream_operations(),
        vec![Some("replying".to_string()); 4],
        "stream events always belong to the live reply, never tool work"
    );
    // Replying yields to the tool's own category and returns on the next
    // model call's first delta; the turn still settles to `None`.
    let busy_events = harness.backend.busy_events();
    let event_operations = busy_event_operations(&busy_events);
    assert_eq!(
        collapsed_busy_operations(&event_operations),
        vec![
            Some("thinking"),
            Some("replying"),
            Some("browser"),
            Some("thinking"),
            Some("replying"),
            None,
        ],
        "busy events reset to the tool and settle after the turn: {busy_events:?}"
    );
    let operations = harness.backend.busy_operations();
    assert!(operations.iter().any(|op| op.as_deref() == Some("browser")), "{operations:?}");
    assert_eq!(fake_browser.calls().len(), 1);
    assert_eq!(fake_browser.calls()[0].0, "browser.open");
    let snapshot = harness.snapshot();
    assert_eq!(role_texts(&snapshot, "assistant"), vec!["已打开页面。"]);
    assert_eq!(role_texts(&snapshot, "user"), vec!["打开页面"]);
    assert!(role_texts(&snapshot, "system").is_empty(), "{snapshot}");
    harness.cleanup();
}

#[test]
fn stream_clears_on_invalid_retry_and_model_error() {
    // Invalid envelope: the draft clears before the single format retry.
    let retried = make("stream-retry");
    retried.reasoner.push_stream(&["半截"], "not json");
    retried.reasoner.push_stream(
        &["修好了"],
        json!({ "reply": "修好了", "operations": [] }).to_string(),
    );
    retried.send("触发重试");
    let streams = retried.backend.streams();
    assert_eq!(streams.len(), 4, "{streams:?}");
    let first_stream = streams[0]["streamId"].as_str().expect("stream id").to_string();
    let second_stream = streams[2]["streamId"].as_str().expect("stream id").to_string();
    assert_ne!(first_stream, second_stream);
    assert_eq!(streams[0]["text"], json!("半截"));
    assert_eq!(streams[0]["done"], json!(false));
    assert_eq!(streams[1]["streamId"], json!(first_stream));
    assert_eq!(streams[1]["done"], json!(true));
    assert_eq!(streams[1]["text"], json!(""));
    assert_eq!(streams[2]["text"], json!("修好了"));
    assert_eq!(streams[2]["done"], json!(false));
    assert_eq!(streams[3]["streamId"], json!(second_stream));
    assert_eq!(streams[3]["done"], json!(true));
    for event in &streams {
        let text = event["text"].as_str().unwrap_or_default();
        assert!(!text.contains("not json") && !text.contains("reply"));
    }
    let snapshot = retried.snapshot();
    assert_eq!(role_texts(&snapshot, "assistant"), vec!["修好了"]);
    assert!(role_texts(&snapshot, "system").is_empty(), "{snapshot}");
    let requests = retried.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].prompt.contains("格式提醒"), "{}", requests[1].prompt);
    retried.cleanup();

    // Model error: clear the draft before the system error, never leave a stream.
    let errored = make("stream-model-error");
    errored
        .backend
        .observe_busy_operation(&errored.superbot);
    errored.reasoner.push_stream_error(&["错误前"], "boom");
    errored.send("模型失败流测试");
    let streams = errored.backend.streams();
    assert_eq!(streams.len(), 2, "{streams:?}");
    assert_eq!(streams[0]["text"], json!("错误前"));
    assert_eq!(streams[0]["done"], json!(false));
    assert_eq!(streams[1]["done"], json!(true));
    assert_eq!(streams[1]["streamId"], streams[0]["streamId"]);
    let snapshot = errored.snapshot();
    assert_eq!(snapshot["busy"], json!(false));
    assert!(snapshot.get("busyOperation").is_none(), "{snapshot}");
    assert!(role_texts(&snapshot, "assistant").is_empty(), "{snapshot}");
    assert!(
        role_texts(&snapshot, "system")
            .iter()
            .any(|line| line.contains("模型推理失败")),
        "{snapshot}"
    );
    let state_text = std::fs::read_to_string(errored.data_dir.join("superbot").join("state.json"))
        .expect("state text");
    assert!(!state_text.contains("错误前"), "{state_text}");
    errored.cleanup();
}

#[test]
fn stream_steering_clears_old_draft_and_new_stream_uses_steering_message_id() {
    let harness = make("stream-steering");
    harness.backend.observe_busy_operation(&harness.superbot);
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    harness.reasoner.push_stream_blocked(
        &["旧回复开始"],
        entered_tx,
        release_rx,
        &["旧回复继续"],
        Ok(json!({ "reply": "旧回复开始旧回复继续", "operations": [] }).to_string()),
    );
    harness.reasoner.push_stream(
        &["新回复完成"],
        json!({ "reply": "新回复完成", "operations": [] }).to_string(),
    );

    harness
        .superbot
        .command(json!({ "type": "send", "text": "原始问题" }), START)
        .expect("send");
    entered_rx.recv_timeout(Duration::from_secs(3)).expect("stream entered");
    let first_stream = harness.backend.streams()[0]["streamId"]
        .as_str()
        .expect("stream id")
        .to_string();
    assert_eq!(harness.backend.streams()[0]["messageId"], json!("msg-1"));

    let steering_snapshot = harness
        .superbot
        .command(json!({ "type": "send", "text": "补充要求" }), START + 1)
        .expect("steering send");
    let steering_id = steering_snapshot["messages"]
        .as_array()
        .expect("messages")
        .last()
        .and_then(|message| message["id"].as_str())
        .expect("steering message id")
        .to_string();
    assert_eq!(steering_id, "msg-2");
    release_tx.send(()).expect("release stale model call");
    wait_idle(&harness.superbot, START + 2);

    let streams = harness.backend.streams();
    assert_eq!(streams.len(), 4, "old delta, clear, new delta, clear: {streams:?}");
    assert_eq!(streams[0]["streamId"], json!(first_stream));
    assert_eq!(streams[0]["text"], json!("旧回复开始"));
    assert_eq!(streams[0]["messageId"], json!("msg-1"));
    assert_eq!(streams[0]["done"], json!(false));
    assert_eq!(streams[1]["streamId"], json!(first_stream));
    assert_eq!(streams[1]["done"], json!(true));
    assert_eq!(streams[1]["text"], json!(""));
    let second_stream = streams[2]["streamId"].as_str().expect("new stream id").to_string();
    assert_ne!(first_stream, second_stream);
    assert_eq!(streams[2]["messageId"], json!(steering_id));
    assert_eq!(streams[2]["text"], json!("新回复完成"));
    assert_eq!(streams[2]["done"], json!(false));
    assert_eq!(streams[3]["streamId"], json!(second_stream));
    assert_eq!(streams[3]["done"], json!(true));
    for event in &streams {
        let text = event["text"].as_str().unwrap_or_default();
        assert!(!text.contains("旧回复继续"), "stale continuation leaked: {text}");
    }
    let snapshot = harness.snapshot();
    assert_eq!(role_texts(&snapshot, "assistant"), vec!["新回复完成"]);
    assert_eq!(role_texts(&snapshot, "user"), vec!["原始问题", "补充要求"]);
    let requests = harness.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].prompt.contains("补充要求"), "{}", requests[1].prompt);
    harness.cleanup();
}

#[test]
fn stream_clears_on_stop_and_disable_without_persisting_draft() {
    // User stop while a stream is live and blocked in the model call.
    let stopped = make("stream-stop");
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    stopped.reasoner.push_stream_blocked(
        &["进行中"],
        entered_tx,
        release_rx,
        &["不应继续"],
        Ok(json!({
            "reply": "进行中",
            "tool_calls": [{
                "name": "workspace.write",
                "arguments": { "path": "blocked.md", "content": "x" },
                "callId": "write-1"
            }]
        })
        .to_string()),
    );
    stopped
        .superbot
        .command(json!({ "type": "send", "text": "停止测试" }), START)
        .expect("send");
    entered_rx.recv_timeout(Duration::from_secs(3)).expect("stream entered");
    assert_eq!(stopped.backend.streams()[0]["text"], json!("进行中"));
    stopped
        .superbot
        .command(json!({ "type": "stop" }), START + 1)
        .expect("stop");
    release_tx.send(()).expect("release model call");
    wait_idle(&stopped.superbot, START + 2);
    let streams = stopped.backend.streams();
    assert_eq!(streams.len(), 2, "{streams:?}");
    assert_eq!(streams[0]["done"], json!(false));
    assert_eq!(streams[1]["done"], json!(true));
    assert_eq!(streams[1]["streamId"], streams[0]["streamId"]);
    for event in &streams {
        assert!(!event["text"].as_str().unwrap_or_default().contains("不应继续"));
    }
    let snapshot = stopped.snapshot();
    assert_eq!(snapshot["busy"], json!(false));
    assert!(snapshot.get("busyOperation").is_none(), "{snapshot}");
    assert!(role_texts(&snapshot, "assistant").is_empty(), "{snapshot}");
    assert!(
        role_texts(&snapshot, "system")
            .iter()
            .any(|line| line.contains("用户已停止本轮工具循环")),
        "{snapshot}"
    );
    assert!(
        !workspace_root(&stopped.data_dir).join("blocked.md").exists(),
        "stale tool call must not execute"
    );
    let state_text = std::fs::read_to_string(stopped.data_dir.join("superbot").join("state.json"))
        .expect("state text");
    assert!(!state_text.contains("进行中"), "draft persisted: {state_text}");
    stopped.cleanup();

    // Disable while the stream is live: the draft clears and the reply is ignored.
    let disabled = make("stream-disable");
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    disabled.reasoner.push_stream_blocked(
        &["禁用中"],
        entered_tx,
        release_rx,
        &["不应流出"],
        Ok(json!({ "reply": "禁用中", "operations": [] }).to_string()),
    );
    disabled
        .superbot
        .command(json!({ "type": "send", "text": "禁用流测试" }), START)
        .expect("send");
    entered_rx.recv_timeout(Duration::from_secs(3)).expect("stream entered");
    disabled
        .superbot
        .command(json!({ "type": "configure", "enabled": false }), START + 1)
        .expect("disable");
    release_tx.send(()).expect("release model call");
    wait_idle(&disabled.superbot, START + 2);
    let streams = disabled.backend.streams();
    assert_eq!(streams.len(), 2, "{streams:?}");
    assert_eq!(streams[1]["done"], json!(true));
    for event in &streams {
        assert!(!event["text"].as_str().unwrap_or_default().contains("不应流出"));
    }
    let snapshot = disabled.snapshot();
    assert_eq!(snapshot["enabled"], json!(false));
    assert!(snapshot.get("busyOperation").is_none(), "{snapshot}");
    assert!(role_texts(&snapshot, "assistant").is_empty(), "{snapshot}");
    let state_text = std::fs::read_to_string(disabled.data_dir.join("superbot").join("state.json"))
        .expect("state text");
    assert!(!state_text.contains("禁用中"), "draft persisted: {state_text}");
    disabled.cleanup();
}

#[test]
fn app_read_and_app_write_route_through_dispatcher_with_one_shot_approval() {
    let harness = make("app-actions-approval");
    let sentinel = "anvil-app-secret-42";
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "app.read", "arguments": { "action": "mcp.list" }, "callId": "app-read" },
            {
                "name": "app.write",
                "arguments": {
                    "action": "mcp.add",
                    "params": {
                        "runtimeId": "pi",
                        "name": "demo",
                        "transport": "stdio",
                        "command": "npx",
                        "env": { "DEMO_TOKEN": sentinel }
                    }
                },
                "callId": "app-write"
            },
            { "name": "app.read", "arguments": { "action": "mcp.add" }, "callId": "app-read-write" },
            { "name": "app.read", "arguments": { "action": "does.not.exist" }, "callId": "app-unknown" }
        ],
        "operations": []
    }));
    harness.reasoner.push(json!({
        "reply": "已按审批结果处理应用操作。",
        "operations": []
    }));
    harness
        .superbot
        .command(json!({ "type": "send", "text": "帮我添加一个 MCP 服务器" }), START)
        .expect("send");
    assert!(
        wait_until(
            || approval_card_matching(&harness, "允许 Anvi 操作应用/连接器", None).is_some(),
            3_000
        ),
        "app.write approval card did not appear"
    );
    let card = approval_card_matching(&harness, "允许 Anvi 操作应用/连接器", None)
        .expect("approval card");
    let id = card["id"].as_str().expect("id").to_string();
    let preview = card["preview"].as_str().expect("preview");
    assert!(preview.contains("mcp.add"), "{preview}");
    assert!(!preview.contains(sentinel), "approval preview leaked secret: {preview}");
    let pending_snapshot = harness.snapshot();
    assert!(!pending_snapshot.to_string().contains(sentinel));

    harness
        .superbot
        .command(
            json!({ "type": "decide", "id": id, "approve": true }),
            START + 1_000,
        )
        .expect("approve");
    wait_idle(&harness.superbot, START + 1_000);

    let calls = harness.backend.app_calls();
    assert_eq!(calls.len(), 2, "only the valid read and the approved write run: {calls:?}");
    assert_eq!(calls[0].0, "mcp.list");
    assert!(!calls[0].2, "app.read must call the dispatcher in read mode");
    assert_eq!(calls[1].0, "mcp.add");
    assert!(calls[1].2, "app.write must call the dispatcher in write mode");
    assert_eq!(calls[1].1["runtimeId"], json!("pi"));
    assert_eq!(calls[1].1["env"]["DEMO_TOKEN"], json!(sentinel));

    let audit = audits(&harness.data_dir);
    assert!(
        audit.iter().any(|entry| {
            entry["tool"] == json!("app.read")
                && entry["decision"] == json!("allow")
                && entry["risk"] == json!("read")
                && entry["argsSummary"].as_str().unwrap_or_default().contains("mcp.list")
        }),
        "app.read audit entry missing: {audit:?}"
    );
    assert!(
        audit.iter().any(|entry| {
            entry["tool"] == json!("app.write")
                && entry["decision"] == json!("require_approval")
                && entry["risk"] == json!("sensitive_write")
                && entry["scopeKey"] == json!("app:workspace-default")
        }),
        "app.write approval audit entry missing: {audit:?}"
    );
    assert!(
        audit.iter().any(|entry| {
            entry["tool"] == json!("app.write")
                && entry["decision"] == json!("allow")
                && entry.get("grantId").and_then(Value::as_str).is_some()
        }),
        "app.write allow audit entry missing: {audit:?}"
    );
    let denied: Vec<&Value> = audit
        .iter()
        .filter(|entry| entry["decision"] == json!("deny"))
        .collect();
    assert!(
        denied.iter().any(|entry| entry["argsSummary"]
            .as_str()
            .unwrap_or_default()
            .contains("mcp.add")),
        "app.read on a write action must be denied before policy: {denied:?}"
    );
    assert!(
        denied.iter().any(|entry| entry["argsSummary"]
            .as_str()
            .unwrap_or_default()
            .contains("does.not.exist")),
        "unknown action must be denied before policy: {denied:?}"
    );

    let snapshot = harness.snapshot();
    assert_eq!(
        role_texts(&snapshot, "assistant").last().map(String::as_str),
        Some("已按审批结果处理应用操作。")
    );
    let prompt_text = harness
        .requests()
        .iter()
        .map(|request| request.prompt.clone())
        .collect::<Vec<_>>()
        .join("\n");
    let events_text = std::fs::read_to_string(workspace_root(&harness.data_dir).join("events.jsonl"))
        .unwrap_or_default();
    let audit_text = std::fs::read_to_string(workspace_root(&harness.data_dir).join("audit.jsonl"))
        .unwrap_or_default();
    for (label, text) in [
        ("snapshot", snapshot.to_string()),
        ("events", events_text),
        ("audit", audit_text),
        ("prompt", prompt_text),
    ] {
        assert!(!text.contains(sentinel), "{label} leaked the MCP env secret");
    }
    harness.cleanup();
}

#[test]
fn app_tool_output_redacts_secrets_and_reports_action_failure() {
    let harness = make("app-actions-redact");
    let secret = "sk-app-redaction-sentinel-99";
    harness.backend.set_app_response(json!({
        "ok": true,
        "action": "mcp.list",
        "summary": "应用操作 mcp.list 已返回结果",
        "servers": [{ "name": "demo", "apiKey": secret, "env": { "DEMO_TOKEN": secret } }],
        "count": 1
    }));
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            { "name": "app.read", "arguments": { "action": "mcp.list" }, "callId": "app-redact" }
        ],
        "operations": []
    }));
    harness.reasoner.push(json!({ "reply": "已列出 MCP。", "operations": [] }));
    harness.send("列出 MCP 服务器");

    let requests = harness.requests();
    assert_eq!(requests.len(), 2);
    let prompt = &requests[1].prompt;
    assert!(!prompt.contains(secret), "tool prompt leaked secret: {prompt}");
    assert!(prompt.contains("redacted"), "secret field must be marked redacted: {prompt}");

    // A structured dispatcher failure becomes a real failed tool result the
    // model can read and replan from.
    let failed = make("app-actions-failure");
    failed.backend.set_app_response(json!({
        "ok": false,
        "action": "connector.call",
        "error": "这个连接器已停用",
        "code": "unavailable"
    }));
    failed.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            {
                "name": "app.read",
                "arguments": { "action": "connector.call", "params": { "connector": "cn-1", "tool": "mail_list" } },
                "callId": "app-fail"
            }
        ],
        "operations": []
    }));
    failed.reasoner.push(json!({ "reply": "连接器不可用，已说明原因。", "operations": [] }));
    failed.send("查一下邮件");
    let failed_prompt = &failed.requests()[1].prompt;
    assert!(failed_prompt.contains("应用操作 connector.call 失败"), "{failed_prompt}");
    assert!(failed_prompt.contains("这个连接器已停用"), "{failed_prompt}");
    let failed_audit = audits(&failed.data_dir);
    assert!(
        failed_audit.iter().any(|entry| {
            entry["tool"] == json!("app.read")
                && entry["decision"] == json!("allow")
                && entry["risk"] == json!("read")
        }),
        "{failed_audit:?}"
    );
    harness.cleanup();
    failed.cleanup();
}

#[test]
fn openapi_import_requires_app_write_approval_and_app_read_is_denied_before_dispatch() {
    let harness = make("app-openapi-import");
    let sentinel = "anvil-import-secret-42";
    harness.backend.set_app_response(json!({
        "ok": true,
        "action": "connector.import_openapi",
        "summary": "应用操作 connector.import_openapi 已返回结果",
        "id": "cn-http-1",
        "kind": "HTTP",
        "toolCount": 1,
        "tools": [{ "name": "list_contacts", "description": "列出联系人", "write": false, "calls": 0, "failures": 0 }],
        "connector": {
            "id": "cn-http-1",
            "kind": "HTTP",
            "config": { "baseUrl": "https://api.example.test", "token": "" },
            "secretsSet": ["token"],
            "tools": [{ "name": "list_contacts", "description": "列出联系人", "write": false, "calls": 0, "failures": 0 }]
        }
    }));
    let params = json!({
        "name": "Contacts",
        "document": {
            "openapi": "3.0.0",
            "servers": [{ "url": "https://api.example.test" }],
            "paths": { "/contacts": { "get": { "operationId": "list_contacts" } } }
        },
        "token": sentinel
    });
    harness.reasoner.push(json!({
        "reply": "",
        "tool_calls": [
            {
                "name": "app.read",
                "arguments": { "action": "connector.import_openapi", "params": params },
                "callId": "import-read"
            },
            {
                "name": "app.write",
                "arguments": { "action": "connector.import_openapi", "params": params },
                "callId": "import-write"
            }
        ],
        "operations": []
    }));
    harness.reasoner.push(json!({ "reply": "已按审批结果处理 OpenAPI 导入。", "operations": [] }));
    harness
        .superbot
        .command(json!({ "type": "send", "text": "导入这个 OpenAPI 文档" }), START)
        .expect("send");
    assert!(
        wait_until(
            || approval_card_matching(&harness, "允许 Anvi 操作应用/连接器", None).is_some(),
            3_000
        ),
        "connector.import_openapi approval card did not appear"
    );
    let card = approval_card_matching(&harness, "允许 Anvi 操作应用/连接器", None).expect("card");
    let id = card["id"].as_str().expect("id").to_string();
    let preview = card["preview"].as_str().expect("preview");
    assert!(preview.contains("connector.import_openapi"), "{preview}");
    assert!(!preview.contains(sentinel), "approval preview leaked secret: {preview}");
    assert!(!harness.snapshot().to_string().contains(sentinel));

    harness
        .superbot
        .command(json!({ "type": "decide", "id": id, "approve": true }), START + 1_000)
        .expect("approve");
    wait_idle(&harness.superbot, START + 1_000);

    let calls = harness.backend.app_calls();
    assert_eq!(calls.len(), 1, "only the approved write reaches the dispatcher: {calls:?}");
    assert_eq!(calls[0].0, "connector.import_openapi");
    assert!(calls[0].2, "app.write must call the dispatcher in write mode");
    assert_eq!(calls[0].1["name"], json!("Contacts"));

    let audit = audits(&harness.data_dir);
    assert!(
        audit.iter().any(|entry| {
            entry["tool"] == json!("app.read")
                && entry["decision"] == json!("deny")
                && entry["argsSummary"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("connector.import_openapi")
        }),
        "app.read on connector.import_openapi must be denied before dispatch: {audit:?}"
    );
    assert!(
        audit.iter().any(|entry| {
            entry["tool"] == json!("app.write")
                && entry["decision"] == json!("require_approval")
                && entry["argsSummary"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("connector.import_openapi")
        }),
        "app.write on connector.import_openapi must require approval: {audit:?}"
    );
    harness.cleanup();
}
