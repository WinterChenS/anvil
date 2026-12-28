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
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anvil_agent::workspace::WorkspaceStore;
use serde_json::{Value, json};

use super::tool_backend::BrowserToolBackend;
use super::agent_loop::{
    MAX_AGENT_ITERATIONS, MAX_TOOL_CALLS_PER_TURN, WORKSPACE_ID, TurnPolicy, call_with_timeout,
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
    chat_running: AtomicBool,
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
            chat_running: AtomicBool::new(false),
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
    }

    fn bundled_pi(&self) -> Result<Arc<anvil_catalog::runtime::bundled::BundledPi>, String> {
        Err("tool loop tests use a scripted reasoner".to_string())
    }

    fn any_chat_running(&self) -> bool {
        self.chat_running.load(Ordering::SeqCst)
    }

    fn log(&self, line: &str) {
        self.logs.lock().unwrap().push(line.to_string());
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
}

impl Reasoner for ScriptedReasoner {
    fn reason(&self, request: &ReasonRequest) -> Result<String, String> {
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
            None => Err("test: no scripted reply".to_string()),
        }
    }
}

struct FakeBrowser {
    calls: Mutex<Vec<(String, Value)>>,
}

impl FakeBrowser {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().unwrap().clone()
    }

    fn record(&self, name: &str, args: &Value) {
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
            { "name": "browser.observe", "arguments": { "sessionId": "default" } },
            {
                "name": "browser.operator.start",
                "arguments": { "goal": "打开并查看页面", "url": "https://example.test/login" }
            },
            { "name": "browser.operator.send", "arguments": { "instruction": "continue" } },
            { "name": "browser.operator.wait", "arguments": { "timeoutMs": 1000 } },
            { "name": "browser.operator.stop", "arguments": { "reason": "done" } }
        ]
    }));
    harness.reasoner.push(json!({
        "reply": "页面已观察，operator 已启动并继续，等待真实结果。",
        "operations": []
    }));

    harness.send("打开测试页面并让 operator 继续");

    let calls = fake.calls();
    let names: Vec<&str> = calls.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "browser.observe",
            "browser.operator.start",
            "browser.operator.send",
            "browser.operator.wait",
            "browser.operator.stop"
        ]
    );
    assert_eq!(calls[1].1["url"], json!("https://example.test/login"));
    assert_eq!(calls[2].1["instruction"], json!("continue"));

    let requests = harness.requests();
    assert_eq!(requests.len(), 2);
    let prompt = &requests[1].prompt;
    assert!(prompt.contains("browser.operator.start"), "{prompt}");
    assert!(prompt.contains("browser-operator 已启动"), "{prompt}");
    assert!(prompt.contains("已向 operator 发送指令"), "{prompt}");
    assert!(prompt.contains("operator 上报页面"), "{prompt}");
    assert!(prompt.contains("operator 已停止，页面保留"), "{prompt}");
    assert!(prompt.contains("<untrusted-content>"), "browser output must be fenced: {prompt}");

    let snapshot = harness.snapshot();
    assert_eq!(
        role_texts(&snapshot, "assistant").last().map(String::as_str),
        Some("页面已观察，operator 已启动并继续，等待真实结果。")
    );
    let events = events(&harness.data_dir);
    assert_eq!(
        events
            .iter()
            .filter(|event| event["kind"] == json!("tool_result"))
            .count(),
        5
    );
    let audit = audits(&harness.data_dir);
    for tool in [
        "browser.observe",
        "browser.operator.start",
        "browser.operator.send",
        "browser.operator.wait",
        "browser.operator.stop",
    ] {
        assert!(
            audit.iter().any(|entry| entry["tool"] == json!(tool)),
            "missing audit entry for {tool}"
        );
    }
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
    assert!(
        audit
            .iter()
            .any(|entry| entry["decision"] == json!("deny") && entry["tool"] == json!("schedule.list")),
        "unwired tool is denied in audit: {audit:?}"
    );
    assert!(
        audit
            .iter()
            .any(|entry| entry["decision"] == json!("deny") && entry["tool"] == json!("tools.unknown")),
        "unknown tool is denied in audit: {audit:?}"
    );
    assert!(
        audit
            .iter()
            .any(|entry| entry["decision"] == json!("deny") && entry["tool"] == json!("agent.spawn")),
        "unwired agent tool is denied in audit: {audit:?}"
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
    // Iteration cap: 16 model calls per turn.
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

    // Total tool-call cap: 32 calls per turn even with 8 calls per response.
    let budget = make("cap-tool-calls");
    for index in 0..5 {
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
    assert_eq!(budget.requests().len(), 5, "fifth response stops before execution");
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
