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
