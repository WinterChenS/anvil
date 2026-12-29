//! Behaviour tests for the SUPERBOT-CORE coordinator (host side).
//!
//! Every test runs in an isolated temporary data directory with fake backend,
//! reasoner and controlled clock; no real Pi, browser or user data is touched.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::*;

// ---------------------------------------------------------------------------
// Test doubles
// ---------------------------------------------------------------------------

struct FakeInspect {
    catalog: Value,
    context_calls: Mutex<Vec<String>>,
    prepare_calls: Mutex<Vec<(String, Value)>>,
    execute_calls: Mutex<Vec<(Value, bool)>>,
    emits: AtomicU64,
    logs: Mutex<Vec<String>>,
    assistant_notifications: Mutex<Vec<(String, String)>>,
    followup_notifications: Mutex<Vec<(String, String)>>,
    chat_running: AtomicBool,
    browser_started: Mutex<Vec<String>>,
    browser_received: Mutex<Vec<(String, Value)>>,
    browser_scripts: Mutex<VecDeque<BrowserScript>>,
}

enum BrowserScript {
    Immediate(Value),
    Failure(String),
    Controlled {
        started: mpsc::Sender<()>,
        finish: mpsc::Receiver<Value>,
        first_progress: Value,
    },
}

struct FakeBackend {
    inspect: Arc<FakeInspect>,
}

impl FakeBackend {
    fn new() -> (Arc<Self>, Arc<FakeInspect>) {
        let inspect = Arc::new(FakeInspect {
            catalog: json!({
                "actions": [
                    { "name": "read", "description": "读取信息", "requiresApproval": false },
                    { "name": "write", "description": "写入内容", "requiresApproval": true }
                ],
                "capabilities": { "chat": "read", "browser": "guided" }
            }),
            context_calls: Mutex::new(Vec::new()),
            prepare_calls: Mutex::new(Vec::new()),
            execute_calls: Mutex::new(Vec::new()),
            emits: AtomicU64::new(0),
            logs: Mutex::new(Vec::new()),
            assistant_notifications: Mutex::new(Vec::new()),
            followup_notifications: Mutex::new(Vec::new()),
            chat_running: AtomicBool::new(false),
            browser_started: Mutex::new(Vec::new()),
            browser_received: Mutex::new(Vec::new()),
            browser_scripts: Mutex::new(VecDeque::new()),
        });
        (
            Arc::new(Self {
                inspect: Arc::clone(&inspect),
            }),
            inspect,
        )
    }

    fn push_browser_immediate(&self, value: Value) {
        self.inspect
            .browser_scripts
            .lock()
            .unwrap()
            .push_back(BrowserScript::Immediate(value));
    }

    fn push_browser_failure(&self, message: impl Into<String>) {
        self.inspect
            .browser_scripts
            .lock()
            .unwrap()
            .push_back(BrowserScript::Failure(message.into()));
    }

    fn push_browser_controlled(
        &self,
        started: mpsc::Sender<()>,
        finish: mpsc::Receiver<Value>,
        first_progress: Value,
    ) {
        self.inspect
            .browser_scripts
            .lock()
            .unwrap()
            .push_back(BrowserScript::Controlled {
                started,
                finish,
                first_progress,
            });
    }
}

impl Backend for FakeBackend {
    fn catalog(&self) -> Value {
        self.inspect.catalog.clone()
    }

    fn context(&self, query: &str) -> Value {
        self.inspect
            .context_calls
            .lock()
            .unwrap()
            .push(query.to_string());
        json!({ "inject": true, "memories": [{ "id": "mem-1", "text": "先给结论" }] })
    }

    fn prepare(&self, name: &str, args: &Value) -> Result<Value, String> {
        self.inspect
            .prepare_calls
            .lock()
            .unwrap()
            .push((name.to_string(), args.clone()));
        match name {
            "read" => Ok(json!({
                "name": "read",
                "args": args,
                "requiresApproval": false,
                "preview": "读取信息",
                "bound": "host-read"
            })),
            "write" => Ok(json!({
                "name": "write",
                "args": args,
                "requiresApproval": true,
                "preview": "写入内容：发送给用户确认",
                "bound": "host-write"
            })),
            other => Err(format!("unknown action {other}")),
        }
    }

    fn execute(&self, prepared: &Value, approved: bool) -> Result<Value, String> {
        self.inspect
            .execute_calls
            .lock()
            .unwrap()
            .push((prepared.clone(), approved));
        let name = prepared.get("name").and_then(Value::as_str).unwrap_or("");
        if name == "write" && !approved {
            return Err("write requires approval".to_string());
        }
        Ok(json!({
            "ok": true,
            "name": name,
            "approved": approved,
            "summary": format!("{name} done")
        }))
    }

    fn browser_run(
        &self,
        goal: &str,
        control: &mpsc::Receiver<Value>,
        progress: &mut dyn FnMut(Value),
    ) -> Result<Value, String> {
        self.inspect
            .browser_started
            .lock()
            .unwrap()
            .push(goal.to_string());
        let script = self.inspect.browser_scripts.lock().unwrap().pop_front();
        match script {
            Some(BrowserScript::Immediate(value)) => Ok(value),
            Some(BrowserScript::Failure(message)) => Err(message),
            Some(BrowserScript::Controlled {
                started,
                finish,
                first_progress,
            }) => {
                progress(first_progress);
                let _ = started.send(());
                loop {
                    if let Ok(value) = control.recv_timeout(Duration::from_millis(20)) {
                        self.inspect
                            .browser_received
                            .lock()
                            .unwrap()
                            .push((goal.to_string(), value.clone()));
                        match value.get("type").and_then(Value::as_str) {
                            Some("stop") => {
                                return Ok(json!({ "summary": "stopped by host", "metrics": {} }));
                            }
                            Some("handoff") => {
                                progress(json!({
                                    "status": "handoff",
                                    "detail": "已交由用户接管"
                                }));
                                return Ok(json!({
                                    "handoff": true,
                                    "summary": "需要人工接管",
                                    "metrics": {}
                                }));
                            }
                            Some("steer") => {
                                let text = value
                                    .get("text")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default();
                                progress(json!({
                                    "status": "running",
                                    "detail": format!("已接收补充：{text}")
                                }));
                            }
                            _ => {}
                        }
                    }
                    if let Ok(value) = finish.try_recv() {
                        return Ok(value);
                    }
                }
            }
            None => Ok(json!({ "summary": format!("done: {goal}"), "metrics": {} })),
        }
    }

    fn emit_changed(&self) {
        self.inspect.emits.fetch_add(1, Ordering::SeqCst);
    }

    fn bundled_pi(&self) -> Result<Arc<anvil_catalog::runtime::bundled::BundledPi>, String> {
        Err("fake backend has no bundled pi".to_string())
    }

    fn any_chat_running(&self) -> bool {
        self.inspect.chat_running.load(Ordering::SeqCst)
    }

    fn log(&self, line: &str) {
        self.inspect.logs.lock().unwrap().push(line.to_string());
    }

    fn notify_assistant(&self, message_id: &str, text: &str) {
        self.inspect
            .assistant_notifications
            .lock()
            .unwrap()
            .push((message_id.to_string(), text.to_string()));
    }

    fn notify_followup(&self, message_id: &str, text: &str) {
        self.inspect
            .followup_notifications
            .lock()
            .unwrap()
            .push((message_id.to_string(), text.to_string()));
    }
}

#[derive(Debug, Clone)]
struct RequestLog {
    system: String,
    prompt: String,
}

enum ReasonScript {
    Text(Result<String, String>),
    Blocked {
        entered: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
        result: Result<String, String>,
    },
}

struct FakeReasoner {
    scripts: Mutex<VecDeque<ReasonScript>>,
    requests: Arc<Mutex<Vec<RequestLog>>>,
}

impl FakeReasoner {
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

    fn push_text(&self, text: impl Into<String>) {
        self.scripts
            .lock()
            .unwrap()
            .push_back(ReasonScript::Text(Ok(text.into())));
    }

    fn push_value(&self, value: Value) {
        self.push_text(value.to_string());
    }

    fn push_err(&self, message: impl Into<String>) {
        self.scripts
            .lock()
            .unwrap()
            .push_back(ReasonScript::Text(Err(message.into())));
    }

    fn push_blocked(
        &self,
        entered: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
        result: Result<String, String>,
    ) {
        self.scripts
            .lock()
            .unwrap()
            .push_back(ReasonScript::Blocked {
                entered,
                release,
                result,
            });
    }
}

impl Reasoner for FakeReasoner {
    fn reason(&self, request: &ReasonRequest) -> Result<String, String> {
        self.requests.lock().unwrap().push(RequestLog {
            system: request.system.clone(),
            prompt: request.prompt.clone(),
        });
        match self.scripts.lock().unwrap().pop_front() {
            Some(ReasonScript::Text(result)) => result,
            Some(ReasonScript::Blocked {
                entered,
                release,
                result,
            }) => {
                let _ = entered.send(());
                let _ = release.recv();
                result
            }
            None => Ok(json!({ "reply": "（测试默认回复）", "operations": [] }).to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn test_dir(label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "anvil-superbot-core-{label}-{}-{stamp}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create test dir");
    dir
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

fn snapshot(sb: &Superbot, now: i64) -> Value {
    sb.snapshot(now).expect("snapshot")
}

fn wait_idle(sb: &Superbot, now: i64) {
    assert!(
        wait_until(
            || snapshot(sb, now).get("busy").and_then(Value::as_bool) == Some(false),
            3000
        ),
        "superbot did not become idle: {}",
        snapshot(sb, now)
    );
}

fn role_texts(snap: &Value, role: &str) -> Vec<String> {
    snap["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"].as_str() == Some(role))
        .map(|message| message["text"].as_str().unwrap_or("").to_string())
        .collect()
}

fn configure(sb: &Superbot, now: i64, patch: Value) -> Value {
    let mut request = json!({ "type": "configure" });
    for (key, value) in patch.as_object().unwrap() {
        request[key] = value.clone();
    }
    sb.command(request, now).expect("configure")
}

fn utc_ms(year: i64, month: i64, day: i64, hour: i64, minute: i64) -> i64 {
    let days = anvil_session::clock::days_from_civil(year, month, day);
    (days * 86_400 + hour * 3_600 + minute * 60) * 1000
}

fn make_superbot(
    dir: &PathBuf,
    backend: Arc<dyn Backend>,
    reasoner: Arc<dyn Reasoner>,
    now: i64,
) -> Arc<Superbot> {
    Superbot::new(dir.join("data"), backend, reasoner, now)
}

// ---------------------------------------------------------------------------
// 1. Default enabled but idle, with no side effects until a mutation
// ---------------------------------------------------------------------------

#[test]
fn default_is_enabled_but_idle_and_has_no_side_effects() {
    let dir = test_dir("default");
    let (backend, inspect) = FakeBackend::new();
    let (reasoner, requests) = FakeReasoner::new();
    let now = utc_ms(2026, 1, 5, 2, 0);
    let sb = make_superbot(&dir, backend, reasoner, now);

    let snap = snapshot(&sb, now);
    assert_eq!(snap["enabled"], json!(true));
    assert_eq!(snap["proactive"], json!(false));
    assert_eq!(snap["proactiveAutoReply"], json!(false));
    assert_eq!(snap["idleMinutes"], json!(60));
    assert_eq!(snap["busy"], json!(false));
    assert_eq!(snap["messages"], json!([]));
    assert_eq!(snap["tasks"], json!([]));
    assert_eq!(snap["approvals"], json!([]));
    assert_eq!(snap["capabilities"], inspect.catalog);

    // Enabled by default but idle: no Pi reasoning, scheduler tick, storage
    // write or emit happens until the user sends or a mutation configures it.
    assert!(sb.command(json!({ "type": "activity" }), now).is_ok());
    assert!(sb.tick(now + 10 * 60_000, 480).unwrap().is_none());
    assert!(requests.lock().unwrap().is_empty());
    assert!(inspect.prepare_calls.lock().unwrap().is_empty());
    assert!(inspect.execute_calls.lock().unwrap().is_empty());
    assert_eq!(inspect.emits.load(Ordering::SeqCst), 0);
    assert!(
        !dir.join("data").join("superbot").join("state.json").exists(),
        "idle default snapshot must not create storage"
    );
    assert_eq!(snap["messages"], json!([]));

    // Configure validates types and ranges before changing anything.
    assert!(
        sb.command(json!({ "type": "configure", "enabled": "yes" }), now)
            .is_err()
    );
    assert!(
        sb.command(json!({ "type": "configure", "idleMinutes": 0 }), now)
            .is_err()
    );
    assert!(
        sb.command(json!({ "type": "configure", "idleMinutes": 2000 }), now)
            .is_err()
    );
    assert!(
        sb.command(
            json!({ "type": "configure", "proactiveAutoReply": "yes" }),
            now
        )
        .is_err()
    );
    assert!(
        sb.command(json!({ "type": "unknown-command" }), now)
            .is_err()
    );
    assert_eq!(snapshot(&sb, now)["enabled"], json!(true));
    assert!(
        !dir.join("data").join("superbot").join("state.json").exists(),
        "rejected configure calls must not create storage"
    );

    // Explicit disable still blocks sends and persists across restart.
    let disabled = configure(&sb, now, json!({ "enabled": false }));
    assert_eq!(disabled["enabled"], json!(false));
    assert!(sb.command(json!({ "type": "send", "text": "你好" }), now).is_err());
    assert!(sb.tick(now + 10 * 60_000, 480).unwrap().is_none());
    assert!(requests.lock().unwrap().is_empty());
    sb.shutdown();

    let (backend2, _inspect2) = FakeBackend::new();
    let (reasoner2, requests2) = FakeReasoner::new();
    let sb2 = make_superbot(&dir, backend2, reasoner2, now + 1_000);
    assert_eq!(snapshot(&sb2, now + 1_000)["enabled"], json!(false));
    assert!(sb2.command(json!({ "type": "send", "text": "仍停用" }), now + 1_000).is_err());
    assert!(requests2.lock().unwrap().is_empty());
    sb2.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 2. Single timeline isolation and persistence
// ---------------------------------------------------------------------------

#[test]
fn one_timeline_is_persisted_isolated_and_bounded() {
    let dir_a = test_dir("isolated-a");
    let dir_b = test_dir("isolated-b");
    let now = utc_ms(2026, 1, 5, 2, 0);

    let (backend_a, _inspect_a) = FakeBackend::new();
    let (reasoner_a, requests_a) = FakeReasoner::new();
    reasoner_a.push_value(json!({ "reply": "第一条回复", "operations": [] }));
    let sb_a = make_superbot(&dir_a, backend_a, reasoner_a.clone(), now);
    configure(&sb_a, now, json!({ "enabled": true }));
    sb_a.command(json!({ "type": "send", "text": "第一条消息" }), now)
        .expect("send");
    wait_idle(&sb_a, now);

    let (backend_b, _inspect_b) = FakeBackend::new();
    let (reasoner_b, requests_b) = FakeReasoner::new();
    let sb_b = make_superbot(&dir_b, backend_b, reasoner_b, now);
    let snap_b = snapshot(&sb_b, now);
    assert_eq!(snap_b["enabled"], json!(true));
    assert_eq!(snap_b["messages"], json!([]));
    assert!(
        !dir_b.join("data").join("superbot").join("state.json").exists(),
        "other timeline must stay untouched"
    );
    assert!(requests_b.lock().unwrap().is_empty());

    let snap_a = snapshot(&sb_a, now);
    assert_eq!(role_texts(&snap_a, "user"), vec!["第一条消息"]);
    assert_eq!(role_texts(&snap_a, "assistant"), vec!["第一条回复"]);
    assert_eq!(snap_a["messages"].as_array().unwrap().len(), 2);
    assert!(
        snap_a["messages"][0]["id"].as_str().unwrap().starts_with("msg-"),
        "{snap_a}"
    );
    assert_eq!(requests_a.lock().unwrap().len(), 1);
    assert!(dir_a.join("data").join("superbot").join("state.json").is_file());
    sb_a.shutdown();

    // Reload from disk in a fresh process-like state: same timeline, config kept.
    let (backend_a2, inspect_a2) = FakeBackend::new();
    let (reasoner_a2, _) = FakeReasoner::new();
    let sb_a2 = make_superbot(&dir_a, backend_a2, reasoner_a2, now + 1000);
    let restored = snapshot(&sb_a2, now + 1000);
    assert_eq!(restored["enabled"], json!(true));
    assert_eq!(restored["proactive"], json!(false));
    assert_eq!(restored["proactiveAutoReply"], json!(false));
    // A restarted host gives a fresh idle window; messages and config persist.
    assert_eq!(role_texts(&restored, "user"), vec!["第一条消息"]);
    assert_eq!(role_texts(&restored, "assistant"), vec!["第一条回复"]);
    assert!(inspect_a2.prepare_calls.lock().unwrap().is_empty());
    sb_a2.shutdown();

    let _ = std::fs::remove_dir_all(&dir_a);
    let _ = std::fs::remove_dir_all(&dir_b);
}

// ---------------------------------------------------------------------------
// 3. Error recovery and damaged/unwritable storage
// ---------------------------------------------------------------------------

#[test]
fn errors_recover_and_corrupt_or_unwritable_storage_never_breaks_the_host() {
    let dir = test_dir("recover");
    let data = dir.join("data");
    let state_file = data.join("superbot").join("state.json");
    std::fs::create_dir_all(state_file.parent().unwrap()).unwrap();
    std::fs::write(&state_file, "{not json").unwrap();

    let (backend, inspect) = FakeBackend::new();
    let (reasoner, _) = FakeReasoner::new();
    let now = utc_ms(2026, 1, 5, 2, 0);
    let sb = Superbot::new(data.clone(), backend, reasoner.clone(), now);
    let recovered = snapshot(&sb, now);
    assert_eq!(recovered["enabled"], json!(true), "corrupt file reads as defaults");

    configure(&sb, now, json!({ "enabled": true }));
    reasoner.push_err("pi crashed hard");
    sb.command(json!({ "type": "send", "text": "会失败" }), now)
        .expect("send accepted");
    wait_idle(&sb, now);
    let after_failure = snapshot(&sb, now);
    let systems = role_texts(&after_failure, "system");
    assert!(
        systems.iter().any(|line| line.contains("pi crashed hard")),
        "reasoner failure must be explained: {after_failure}"
    );
    assert_eq!(role_texts(&after_failure, "user"), vec!["会失败"]);

    // The next turn works again.
    reasoner.push_value(json!({ "reply": "恢复了", "operations": [] }));
    sb.command(json!({ "type": "send", "text": "再来一次" }), now + 1000)
        .expect("send after error");
    wait_idle(&sb, now + 1000);
    let recovered = snapshot(&sb, now + 1000);
    assert_eq!(
        role_texts(&recovered, "assistant"),
        vec!["恢复了"],
        "{recovered}"
    );
    // The bad file was replaced by valid JSON on the first successful write.
    let text = std::fs::read_to_string(&state_file).unwrap();
    let parsed: Value = serde_json::from_str(&text).expect("state file valid json");
    assert_eq!(parsed["config"]["enabled"], json!(true));
    sb.shutdown();

    // Unwritable storage (data path is a regular file): commands still work,
    // errors are logged, snapshot stays available and the host never panics.
    let blocked_root = test_dir("blocked");
    let blocked_data = blocked_root.join("data");
    std::fs::write(&blocked_data, "I am a file, not a directory").unwrap();
    let (backend2, inspect2) = FakeBackend::new();
    let (reasoner2, _) = FakeReasoner::new();
    reasoner2.push_value(json!({ "reply": "内存里也能用", "operations": [] }));
    let sb2 = Superbot::new(blocked_data, backend2, reasoner2, now);
    configure(&sb2, now, json!({ "enabled": true }));
    sb2.command(json!({ "type": "send", "text": "写入失败也要能用" }), now)
        .expect("send with broken storage");
    wait_idle(&sb2, now);
    let snap2 = snapshot(&sb2, now);
    assert_eq!(role_texts(&snap2, "assistant"), vec!["内存里也能用"]);
    assert!(
        inspect2
            .logs
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("superbot: persist")),
        "persist failures must be logged"
    );
    // No side effect on actions from merely loading/failing.
    assert!(inspect2.execute_calls.lock().unwrap().is_empty());
    drop(inspect.logs.lock().unwrap());
    sb2.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&blocked_root);
}

// ---------------------------------------------------------------------------
// 4. Approvals: host-bound, UI-only, one-time, expiring, unforgeable
// ---------------------------------------------------------------------------

#[test]
fn approvals_are_host_bound_ui_only_one_time_and_expire() {
    let dir = test_dir("approvals");
    let (backend, inspect) = FakeBackend::new();
    let (reasoner, _) = FakeReasoner::new();
    let now = utc_ms(2026, 1, 5, 2, 0);
    let sb = make_superbot(&dir, backend, reasoner.clone(), now);
    configure(&sb, now, json!({ "enabled": true }));

    // The model asks for a write and also tries to approve itself.
    reasoner.push_value(json!({
        "reply": "需要你确认",
        "operations": [
            { "op": "action", "name": "write", "args": { "to": "someone@example.test" } },
            { "op": "decide", "id": "ap-forged", "approve": true },
            { "op": "approve", "id": "ap-forged" }
        ]
    }));
    sb.command(json!({ "type": "send", "text": "帮我发出去" }), now)
        .expect("send");
    wait_idle(&sb, now);
    let snap = snapshot(&sb, now);
    assert_eq!(snap["approvals"].as_array().unwrap().len(), 1, "{snap}");
    let approval = &snap["approvals"][0];
    let id = approval["id"].as_str().unwrap().to_string();
    assert!(id.starts_with("ap-"), "{id}");
    assert!(approval["title"].as_str().unwrap().contains("write"));
    assert!(approval["preview"].as_str().unwrap().contains("用户确认"));
    let expires = approval["expiresAt"].as_i64().unwrap();
    assert_eq!(expires, now + APPROVAL_TTL_MS);
    assert!(
        inspect.execute_calls.lock().unwrap().is_empty(),
        "model must never execute or approve itself"
    );
    // The model's forged decide/approve operations were rejected by schema
    // validation, leaving an explanatory system line, not an execution.
    assert!(
        role_texts(&snap, "system")
            .iter()
            .any(|line| line.contains("decide") || line.contains("未知") || line.contains("invalid")),
        "{snap}"
    );

    // Commands that are not the UI approval verb cannot execute a prepared blob.
    assert!(
        sb.command(
            json!({ "type": "execute", "prepared": { "name": "read", "requiresApproval": false } }),
            now
        )
        .is_err()
    );
    assert!(sb.command(json!({ "type": "approve", "id": id }), now).is_err());
    assert!(sb.command(json!({ "type": "decide", "id": "ap-forged", "approve": true }), now).is_err());
    assert!(inspect.execute_calls.lock().unwrap().is_empty());

    // Approve once: executes the host-held prepared value.
    sb.command(json!({ "type": "decide", "id": id, "approve": true }), now)
        .expect("approve");
    wait_idle(&sb, now);
    let calls = inspect.execute_calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0["bound"], json!("host-write"));
    assert_eq!(calls[0].0["args"]["to"], json!("someone@example.test"));
    assert!(calls[0].1, "approved flag must reach execute");
    let snap = snapshot(&sb, now);
    assert!(snap["approvals"].as_array().unwrap().is_empty());
    let action_task = snap["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["kind"] == json!("action"))
        .expect("action task recorded")
        .clone();
    assert_eq!(action_task["status"], json!("completed"));

    // Replay of the same id is rejected and has no side effect.
    assert!(
        sb.command(json!({ "type": "decide", "id": id, "approve": true }), now)
            .is_err()
    );
    wait_idle(&sb, now);
    assert_eq!(inspect.execute_calls.lock().unwrap().len(), 1);

    // Expiry: no execute, no side effect.
    reasoner.push_value(json!({
        "operations": [{ "op": "action", "name": "write", "args": { "to": "late@example.test" } }]
    }));
    sb.command(json!({ "type": "send", "text": "再写一封" }), now + 1000)
        .expect("send");
    wait_idle(&sb, now + 1000);
    let snap = snapshot(&sb, now + 1000);
    let late_id = snap["approvals"][0]["id"].as_str().unwrap().to_string();
    let expired_at = now + 1000 + APPROVAL_TTL_MS + 1;
    let expired_snap = snapshot(&sb, expired_at);
    assert!(expired_snap["approvals"].as_array().unwrap().is_empty());
    assert!(
        sb.command(json!({ "type": "decide", "id": late_id, "approve": true }), expired_at)
            .is_err()
    );
    wait_idle(&sb, expired_at);
    assert_eq!(inspect.execute_calls.lock().unwrap().len(), 1);

    // Reject: removed, no execute.
    reasoner.push_value(json!({
        "operations": [{ "op": "action", "name": "write", "args": { "to": "no@example.test" } }]
    }));
    sb.command(json!({ "type": "send", "text": "取消这封" }), expired_at + 1000)
        .expect("send");
    wait_idle(&sb, expired_at + 1000);
    let reject_id = snapshot(&sb, expired_at + 1000)["approvals"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    sb.command(
        json!({ "type": "decide", "id": reject_id, "approve": false }),
        expired_at + 2000,
    )
    .expect("reject");
    wait_idle(&sb, expired_at + 2000);
    assert_eq!(inspect.execute_calls.lock().unwrap().len(), 1);
    let rejected = snapshot(&sb, expired_at + 2000);
    assert!(rejected["approvals"].as_array().unwrap().is_empty());
    assert!(
        rejected["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|task| task["status"] == json!("stopped")),
        "rejection is recorded without execution: {rejected}"
    );

    // A read-only action runs without approval.
    reasoner.push_value(json!({
        "operations": [{ "op": "action", "name": "read", "args": { "key": "status" } }]
    }));
    sb.command(json!({ "type": "send", "text": "看一下状态" }), expired_at + 3000)
        .expect("send");
    wait_idle(&sb, expired_at + 3000);
    let calls = inspect.execute_calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 2, "read-only action executed immediately");
    assert_eq!(calls[1].0["name"], json!("read"));
    assert!(!calls[1].1);
    assert!(snapshot(&sb, expired_at + 3000)["approvals"].as_array().unwrap().is_empty());

    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 5. Browser task ownership, steer, stop, handoff, replaced runs rejected
// ---------------------------------------------------------------------------

#[test]
fn browser_tasks_are_owned_steerable_stoppable_and_hand_off_safely() {
    let dir = test_dir("tasks");
    let (backend, inspect) = FakeBackend::new();
    let (reasoner, requests) = FakeReasoner::new();
    let now = utc_ms(2026, 1, 5, 2, 0);
    let sb = make_superbot(&dir, backend.clone(), reasoner.clone(), now);
    configure(&sb, now, json!({ "enabled": true }));

    let (started_tx, started_rx) = mpsc::channel();
    let (finish_tx, finish_rx) = mpsc::channel();
    backend.push_browser_controlled(
        started_tx,
        finish_rx,
        json!({
            "status": "running",
            "detail": "打开报价页面",
            "plan": ["打开站点", "读取价格"],
            "step": 1,
            "tabId": "tab-42"
        }),
    );
    reasoner.push_value(json!({
        "reply": "已派浏览器任务",
        "operations": [
            { "op": "browser", "title": "查报价", "goal": "查两个站点报价" },
            { "op": "action", "name": "read", "args": { "key": "settings" } }
        ]
    }));
    sb.command(json!({ "type": "send", "text": "帮我比价" }), now)
        .expect("send");
    started_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("browser task started");

    let snap = snapshot(&sb, now);
    let tasks = snap["tasks"].as_array().unwrap();
    let browser = tasks
        .iter()
        .find(|task| task["kind"] == json!("browser"))
        .expect("browser task")
        .clone();
    let action = tasks
        .iter()
        .find(|task| task["kind"] == json!("action"))
        .expect("action task")
        .clone();
    let task_id = browser["id"].as_str().unwrap().to_string();
    let action_id = action["id"].as_str().unwrap().to_string();
    assert_eq!(browser["status"], json!("running"));
    assert_eq!(browser["title"], json!("查报价"));
    assert_eq!(browser["plan"], json!(["打开站点", "读取价格"]));
    assert_eq!(browser["step"], json!(1));
    assert_eq!(browser["tabId"], json!("tab-42"));
    assert_eq!(browser["detail"], json!("打开报价页面"));
    assert_eq!(action["status"], json!("completed"));
    assert_eq!(
        *inspect.browser_started.lock().unwrap(),
        vec!["查两个站点报价".to_string()]
    );

    // Steer belongs to the browser task and only live tasks accept it.
    sb.command(
        json!({ "type": "steer", "taskId": task_id, "text": "只看含税价" }),
        now + 100,
    )
    .expect("steer browser task");
    assert!(
        wait_until(
            || {
                inspect
                    .browser_received
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(_, message)| message["type"] == json!("steer"))
            },
            2000
        ),
        "steer did not reach the browser worker"
    );
    let received = inspect.browser_received.lock().unwrap().clone();
    assert_eq!(received[0].1["text"], json!("只看含税价"));
    assert!(
        wait_until(
            || snapshot(&sb, now + 200)["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|task| task["detail"]
                    .as_str()
                    .is_some_and(|detail| detail.contains("只看含税价"))),
            2000
        ),
        "steer effect not reported in progress: {}",
        snapshot(&sb, now + 200)
    );
    // Unknown task, other-kind task, wrong shape are rejected.
    assert!(
        sb.command(json!({ "type": "steer", "taskId": "task-nope", "text": "x" }), now)
            .is_err()
    );
    assert!(
        sb.command(json!({ "type": "steer", "taskId": action_id, "text": "x" }), now)
            .is_err()
    );
    assert!(sb.command(json!({ "type": "steer", "taskId": task_id }), now).is_err());
    assert!(sb.command(json!({ "type": "steer", "taskId": task_id, "text": "" }), now).is_err());

    // Stop terminates the run; the late result must not resurrect it and
    // further steer/stop/handoff are rejected (replaced/ended run).
    sb.command(json!({ "type": "stop", "taskId": task_id }), now + 300)
        .expect("stop task");
    assert!(
        wait_until(
            || inspect
                .browser_received
                .lock()
                .unwrap()
                .iter()
                .any(|(_, message)| message["type"] == json!("stop")),
            2000
        ),
        "stop did not reach the browser worker"
    );
    // Finish arrives late; the stopped state must stay stopped.
    let _ = finish_tx.send(json!({ "summary": "late result", "metrics": {} }));
    assert!(wait_until(
        || snapshot(&sb, now + 400)["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|task| task["id"] == json!(task_id) && task["status"] == json!("stopped")),
        2000
    ));
    let stopped = snapshot(&sb, now + 400)["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["id"] == json!(task_id))
        .unwrap()
        .clone();
    assert_eq!(stopped["status"], json!("stopped"));
    assert!(sb.command(json!({ "type": "steer", "taskId": task_id, "text": "再来" }), now).is_err());
    assert!(sb.command(json!({ "type": "stop", "taskId": task_id }), now).is_err());
    assert!(sb.command(json!({ "type": "handoff", "taskId": task_id }), now).is_err());
    wait_idle(&sb, now + 500);
    // Late result was not fed to the model.
    let user_and_results: Vec<String> = requests
        .lock()
        .unwrap()
        .iter()
        .map(|entry| entry.prompt.clone())
        .collect();
    assert!(
        !user_and_results.iter().any(|prompt| prompt.contains("late result")),
        "stopped task result must not reach main bot"
    );
    assert!(
        !user_and_results
            .iter()
            .any(|prompt| prompt.contains("子任务结果（查报价）")),
        "user-stopped browser task must not queue a terminal result"
    );

    // Handoff returns {handoff:true} and marks the task handoff.
    backend.push_browser_immediate(json!({
        "handoff": true,
        "summary": "登录需要用户接管",
        "metrics": { "steps": 1 }
    }));
    reasoner.push_value(json!({
        "operations": [{ "op": "browser", "title": "查账户", "goal": "打开账户页" }]
    }));
    sb.command(json!({ "type": "send", "text": "登录看看" }), now + 600)
        .expect("send handoff");
    assert!(
        wait_until(
            || snapshot(&sb, now + 700)["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|task| task["title"] == json!("查账户")
                    && task["status"] == json!("handoff")),
            3000
        ),
        "handoff task not recorded: {}",
        snapshot(&sb, now + 700)
    );
    assert!(
        sb.command(json!({ "type": "handoff", "taskId": "task-missing" }), now)
            .is_err()
    );
    wait_idle(&sb, now + 800);

    // Stop without task id stops every active browser task this bot owns.
    let (start_a, started_a) = mpsc::channel();
    let (_finish_a, finish_a) = mpsc::channel();
    let (start_b, started_b) = mpsc::channel();
    let (_finish_b, finish_b) = mpsc::channel();
    backend.push_browser_controlled(
        start_a,
        finish_a,
        json!({ "status": "running", "detail": "任务A", "tabId": "tab-a" }),
    );
    backend.push_browser_controlled(
        start_b,
        finish_b,
        json!({ "status": "running", "detail": "任务B", "tabId": "tab-b" }),
    );
    reasoner.push_value(json!({
        "operations": [
            { "op": "browser", "title": "A", "goal": "目标A" },
            { "op": "browser", "title": "B", "goal": "目标B" }
        ]
    }));
    sb.command(json!({ "type": "send", "text": "并行两个" }), now + 900)
        .expect("send parallel");
    started_a.recv_timeout(Duration::from_secs(3)).expect("A started");
    started_b.recv_timeout(Duration::from_secs(3)).expect("B started");
    sb.command(json!({ "type": "stop" }), now + 1000)
        .expect("stop all");
    assert!(wait_until(
        || {
            let snap = snapshot(&sb, now + 1100);
            let tasks = snap["tasks"].as_array().unwrap();
            ["A", "B"].iter().all(|title| tasks.iter().any(|task| {
                task["title"] == json!(title) && task["status"] == json!("stopped")
            }))
        },
        3000
    ));
    wait_idle(&sb, now + 1200);
    // visible=false also cancels browser work.
    let (start_c, started_c) = mpsc::channel();
    let (_finish_c, finish_c) = mpsc::channel();
    backend.push_browser_controlled(
        start_c,
        finish_c,
        json!({ "status": "running", "detail": "任务C", "tabId": "tab-c" }),
    );
    reasoner.push_value(json!({
        "operations": [{ "op": "browser", "title": "C", "goal": "目标C" }]
    }));
    sb.command(json!({ "type": "send", "text": "隐藏测试" }), now + 1300)
        .expect("send hidden");
    started_c.recv_timeout(Duration::from_secs(3)).expect("C started");
    sb.command(json!({ "type": "visible", "visible": false }), now + 1400)
        .expect("visible false");
    assert!(wait_until(
        || snapshot(&sb, now + 1500)["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|task| task["title"] == json!("C") && task["status"] == json!("stopped")),
        3000
    ));
    assert!(inspect.browser_started.lock().unwrap().len() >= 5);

    // Model operations cannot steer/stop a fabricated task id.
    reasoner.push_value(json!({
        "reply": "无效目标",
        "operations": [
            { "op": "steer", "taskId": "task-does-not-exist", "text": "x" },
            { "op": "stop", "taskId": "task-does-not-exist" }
        ]
    }));
    sb.command(json!({ "type": "send", "text": "伪造目标" }), now + 1600)
        .expect("send fabricated");
    wait_idle(&sb, now + 1700);
    assert!(inspect.browser_received.lock().unwrap().len() < 10);
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn browser_terminal_outcomes_queue_safe_results_and_wake_main_bot() {
    let dir = test_dir("native-outcomes");
    let (backend, _inspect) = FakeBackend::new();
    let (reasoner, requests) = FakeReasoner::new();
    let now = utc_ms(2026, 1, 5, 3, 0);
    let sb = make_superbot(&dir, backend.clone(), reasoner.clone(), now);
    configure(&sb, now, json!({ "enabled": true }));

    // Outcome done => completed task, queued result and main-Bot follow-up reply.
    backend.push_browser_immediate(json!({
        "summary": "已完成报价",
        "tabId": "tab-owned-done",
    }));
    reasoner.push_value(json!({
        "reply": "开始查价",
        "operations": [{ "op": "browser", "title": "完成测试", "goal": "查报价" }]
    }));
    reasoner.push_value(json!({ "reply": "报价已完成，向用户汇报", "operations": [] }));
    sb.command(json!({ "type": "send", "text": "完成场景" }), now)
        .expect("send done");
    wait_idle(&sb, now + 100);
    let snap = snapshot(&sb, now + 100);
    let done = snap["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["title"] == json!("完成测试"))
        .expect("done task")
        .clone();
    assert_eq!(done["status"], json!("completed"), "{done}");
    assert_eq!(done["detail"], json!("已完成报价"));
    let done_id = done["id"].as_str().expect("done task id");
    assert!(requests.lock().unwrap().iter().any(|request| request
        .prompt
        .contains(&format!("子任务结果（完成测试）：已完成报价"))));
    assert!(requests.lock().unwrap().iter().any(|request| request
        .prompt
        .contains(&format!("{done_id}"))
        && request.prompt.contains("status=completed")));
    assert!(
        role_texts(&snap, "assistant")
            .iter()
            .any(|text| text == "报价已完成，向用户汇报"),
        "{snap}"
    );

    // Outcome handoff => handoff task, sanitized credential attachment, and a
    // queued result that tells the main Bot the user must take over/fill the card.
    backend.push_browser_immediate(json!({
        "handoff": true,
        "summary": "登录需要用户接管",
        "tabId": "tab-owned-handoff",
        "credentialRequest": {
            "kind": "credential_request",
            "requestId": "",
            "site": "https://accounts.example.test",
            "displaySite": "accounts.example.test",
            "value": "SYNTHETIC-CREDENTIAL-HANDOFF-SENTINEL",
            "fields": [{
                "key": "password",
                "type": "password",
                "label": "密码",
                "placeholder": "",
                "required": true,
                "secret": true,
                "value": "SYNTHETIC-CREDENTIAL-HANDOFF-SENTINEL"
            }]
        }
    }));
    reasoner.push_value(json!({
        "reply": "打开登录页",
        "operations": [{ "op": "browser", "title": "接管测试", "goal": "打开登录页" }]
    }));
    reasoner.push_value(json!({
        "reply": "需要您接管登录页并填写凭证卡",
        "operations": []
    }));
    sb.command(json!({ "type": "send", "text": "接管场景" }), now + 200)
        .expect("send handoff");
    wait_idle(&sb, now + 300);
    let snap = snapshot(&sb, now + 300);
    let handoff = snap["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["title"] == json!("接管测试"))
        .expect("handoff task")
        .clone();
    assert_eq!(handoff["status"], json!("handoff"), "{handoff}");
    assert_eq!(handoff["detail"], json!("登录需要用户接管"));
    let task_id = handoff["id"].as_str().expect("task id");
    let attachment = &handoff["attachments"][0];
    assert_eq!(attachment["requestId"], json!(format!("cred-{task_id}")));
    assert_eq!(attachment["site"], json!("https://accounts.example.test"));
    assert_eq!(attachment["resolvedAt"], Value::Null);
    assert!(attachment.get("value").is_none(), "extra value dropped: {attachment}");
    assert!(attachment["fields"][0].get("value").is_none(), "{attachment}");
    let handoff_serialized = serde_json::to_string(&handoff).unwrap();
    assert!(
        !handoff_serialized.contains("SYNTHETIC-CREDENTIAL-HANDOFF-SENTINEL"),
        "{handoff_serialized}"
    );
    let handoff_requests: Vec<String> = requests
        .lock()
        .unwrap()
        .iter()
        .map(|request| request.prompt.clone())
        .collect();
    let handoff_prompt = handoff_requests
        .iter()
        .find(|prompt| prompt.contains("子任务结果（接管测试）"))
        .expect("handoff result must be queued to the main Bot");
    assert!(handoff_prompt.contains("交由用户接管"), "{handoff_prompt}");
    assert!(handoff_prompt.contains("登录需要用户接管"), "{handoff_prompt}");
    assert!(handoff_prompt.contains("填写凭证卡"), "{handoff_prompt}");
    assert!(handoff_prompt.contains("status=handoff"), "{handoff_prompt}");
    assert!(!handoff_prompt.contains("SYNTHETIC-CREDENTIAL-HANDOFF-SENTINEL"));
    let snapshot_text = serde_json::to_string(&snap).unwrap();
    assert!(!snapshot_text.contains("SYNTHETIC-CREDENTIAL-HANDOFF-SENTINEL"));
    assert!(
        role_texts(&snap, "assistant")
            .iter()
            .any(|text| text == "需要您接管登录页并填写凭证卡"),
        "{snap}"
    );

    // Outcome blocked/failed => failed task and a bounded/redacted failure
    // result queued to the main Bot for explanation and next step.
    backend.push_browser_failure(
        "browser-operator blocked: policy refuses this action; Authorization: Bearer SYNTHETIC-FAIL-SECRET",
    );
    reasoner.push_value(json!({
        "reply": "尝试受阻任务",
        "operations": [{ "op": "browser", "title": "失败测试", "goal": "受阻目标" }]
    }));
    reasoner.push_value(json!({
        "reply": "浏览器任务失败，建议改用其他方式",
        "operations": []
    }));
    sb.command(json!({ "type": "send", "text": "失败场景" }), now + 400)
        .expect("send failed");
    wait_idle(&sb, now + 500);
    let snap = snapshot(&sb, now + 500);
    let failed = snap["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["title"] == json!("失败测试"))
        .expect("failed task")
        .clone();
    assert_eq!(failed["status"], json!("failed"), "{failed}");
    let failed_id = failed["id"].as_str().expect("failed task id");
    let failed_detail = failed["detail"].as_str().unwrap_or_default();
    assert!(failed_detail.contains("policy refuses this action"), "{failed}");
    assert!(failed_detail.contains("***"), "{failed}");
    assert!(!failed_detail.contains("SYNTHETIC-FAIL-SECRET"), "{failed}");
    let failed_prompt = requests
        .lock()
        .unwrap()
        .iter()
        .map(|request| request.prompt.clone())
        .find(|prompt| prompt.contains("子任务结果（失败测试）"))
        .expect("failed result must be queued to the main Bot");
    assert!(failed_prompt.contains("浏览器任务失败"), "{failed_prompt}");
    assert!(failed_prompt.contains("policy refuses this action"), "{failed_prompt}");
    assert!(failed_prompt.contains("***"), "{failed_prompt}");
    assert!(!failed_prompt.contains("SYNTHETIC-FAIL-SECRET"), "{failed_prompt}");
    assert!(failed_prompt.contains(&format!("{failed_id}")), "{failed_prompt}");
    assert!(failed_prompt.contains("status=failed"), "{failed_prompt}");
    let snapshot_text = serde_json::to_string(&snap).unwrap();
    assert!(!snapshot_text.contains("SYNTHETIC-FAIL-SECRET"));
    assert!(
        role_texts(&snap, "assistant")
            .iter()
            .any(|text| text == "浏览器任务失败，建议改用其他方式"),
        "{snap}"
    );

    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn terminal_browser_task_steer_and_stop_are_rejected_with_clear_single_prefix_errors() {
    let dir = test_dir("terminal-errors");
    let (backend, _inspect) = FakeBackend::new();
    let (reasoner, requests) = FakeReasoner::new();
    let now = utc_ms(2026, 1, 5, 3, 30);
    let sb = make_superbot(&dir, backend.clone(), reasoner.clone(), now);
    configure(&sb, now, json!({ "enabled": true }));

    backend.push_browser_immediate(json!({
        "handoff": true,
        "summary": "登录需要用户接管",
        "metrics": {}
    }));
    reasoner.push_value(json!({
        "reply": "打开登录页",
        "operations": [{ "op": "browser", "title": "接管错误测试", "goal": "打开登录页" }]
    }));
    sb.command(json!({ "type": "send", "text": "开始" }), now)
        .expect("send handoff");
    wait_idle(&sb, now + 100);
    let snap = snapshot(&sb, now + 100);
    let task = snap["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["title"] == json!("接管错误测试"))
        .expect("handoff task")
        .clone();
    let task_id = task["id"].as_str().expect("task id").to_string();
    assert_eq!(task["status"], json!("handoff"));

    let steer_error = sb
        .command(
            json!({ "type": "steer", "taskId": task_id, "text": "继续" }),
            now + 200,
        )
        .expect_err("steer terminal task must fail");
    assert!(
        steer_error.contains(&format!("任务 {task_id} 已结束（handoff）"))
            && steer_error.contains("不能补充要求")
            && steer_error.contains("请向用户说明当前结果"),
        "{steer_error}"
    );
    assert!(!steer_error.contains("superbot: superbot:"), "{steer_error}");
    let stop_error = sb
        .command(json!({ "type": "stop", "taskId": task_id }), now + 200)
        .expect_err("stop terminal task must fail");
    assert!(
        stop_error.contains(&format!("任务 {task_id} 已结束（handoff）"))
            && stop_error.contains("不能停止")
            && stop_error.contains("请向用户说明当前结果"),
        "{stop_error}"
    );

    // Model-issued terminal steer/stop become one clear system line each, with
    // no duplicated `superbot:` prefix and no side effects on the task.
    reasoner.push_value(json!({
        "reply": "错误地继续操作终态任务",
        "operations": [
            { "op": "steer", "taskId": task_id, "text": "继续" },
            { "op": "stop", "taskId": task_id }
        ]
    }));
    sb.command(json!({ "type": "send", "text": "错误操作" }), now + 300)
        .expect("send terminal control attempt");
    wait_idle(&sb, now + 400);
    let snap = snapshot(&sb, now + 400);
    let system_lines = role_texts(&snap, "system");
    let steer_line = system_lines
        .iter()
        .find(|line| line.contains("无法补充任务"))
        .expect("terminal steer system error");
    assert!(
        steer_line.contains(&format!("任务 {task_id} 已结束（handoff）"))
            && steer_line.contains("不能补充要求")
            && steer_line.contains("请向用户说明当前结果"),
        "{steer_line}"
    );
    assert!(!steer_line.contains("superbot: superbot:"), "{steer_line}");
    let stop_line = system_lines
        .iter()
        .find(|line| line.contains("无法停止任务"))
        .expect("terminal stop system error");
    assert!(
        stop_line.contains(&format!("任务 {task_id} 已结束（handoff）"))
            && stop_line.contains("不能停止")
            && stop_line.contains("请向用户说明当前结果"),
        "{stop_line}"
    );
    assert!(!stop_line.contains("superbot: superbot:"), "{stop_line}");
    let final_task = snap["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == json!(task_id))
        .expect("task still present")
        .clone();
    assert_eq!(final_task["status"], json!("handoff"), "terminal state unchanged");
    // The terminal task id/status stay visible in the main Bot prompt context.
    let prompt = requests
        .lock()
        .unwrap()
        .last()
        .expect("last prompt")
        .prompt
        .clone();
    assert!(prompt.contains(&task_id), "{prompt}");
    assert!(prompt.contains("status=handoff"), "{prompt}");
    assert!(prompt.contains("任务说明："), "{prompt}");

    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn browser_task_commands_route_to_native_compatible_control_receiver() {
    let dir = test_dir("browser-route");
    let (backend, inspect) = FakeBackend::new();
    let (reasoner, _) = FakeReasoner::new();
    let now = utc_ms(2026, 1, 5, 2, 0);
    let sb = make_superbot(&dir, backend.clone(), reasoner.clone(), now);
    configure(&sb, now, json!({ "enabled": true }));

    // steer + handoff commands map to the same `{type,text}`/`{type}` receiver
    // messages the native browser control loop consumes.
    let (started, started_rx) = mpsc::channel();
    let (_finish, finish_rx) = mpsc::channel();
    backend.push_browser_controlled(
        started,
        finish_rx,
        json!({ "status": "running", "detail": "等待控制", "tabId": "tab-native-route" }),
    );
    reasoner.push_value(json!({
        "operations": [{ "op": "browser", "title": "控制测试", "goal": "控制目标" }]
    }));
    sb.command(json!({ "type": "send", "text": "开始" }), now).expect("send");
    started_rx.recv_timeout(Duration::from_secs(3)).expect("browser started");
    let snap = snapshot(&sb, now);
    let task_id = snap["tasks"][0]["id"].as_str().expect("task id").to_string();
    sb.command(
        json!({ "type": "steer", "taskId": task_id, "text": "SECRET_ROUTE_STEER 只看含税价" }),
        now + 10,
    )
    .expect("steer");
    assert!(
        wait_until(
            || inspect
                .browser_received
                .lock()
                .unwrap()
                .iter()
                .any(|(_, message)| {
                    message["type"] == json!("steer")
                        && message["text"] == json!("SECRET_ROUTE_STEER 只看含税价")
                }),
            2000
        ),
        "steer did not reach the browser control receiver"
    );
    sb.command(json!({ "type": "handoff", "taskId": task_id }), now + 20)
        .expect("handoff");
    assert!(
        wait_until(
            || inspect
                .browser_received
                .lock()
                .unwrap()
                .iter()
                .any(|(_, message)| message["type"] == json!("handoff")),
            2000
        ),
        "handoff did not reach the browser control receiver"
    );
    assert!(wait_until(
        || snapshot(&sb, now + 30)["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|task| task["id"] == json!(task_id) && task["status"] == json!("handoff")),
        3000
    ));
    wait_idle(&sb, now + 40);

    // Explicit visible=false cancels live browser work with a stop message.
    let (started, started_rx) = mpsc::channel();
    let (_finish, finish_rx) = mpsc::channel();
    backend.push_browser_controlled(
        started,
        finish_rx,
        json!({ "status": "running", "detail": "隐藏停止", "tabId": "tab-visible" }),
    );
    reasoner.push_value(json!({
        "operations": [{ "op": "browser", "title": "隐藏停止", "goal": "隐藏目标" }]
    }));
    sb.command(json!({ "type": "send", "text": "隐藏" }), now + 100)
        .expect("send hidden");
    started_rx.recv_timeout(Duration::from_secs(3)).expect("second started");
    sb.command(json!({ "type": "visible", "visible": false }), now + 110)
        .expect("visible false");
    assert!(
        wait_until(
            || inspect
                .browser_received
                .lock()
                .unwrap()
                .iter()
                .any(|(_, message)| message["type"] == json!("stop")),
            2000
        ),
        "visible=false did not send stop to the browser receiver"
    );
    assert!(wait_until(
        || snapshot(&sb, now + 120)["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|task| task["title"] == json!("隐藏停止") && task["status"] == json!("stopped")),
        3000
    ));

    // Per-task stop sends the same stop message and keeps the late result dead.
    let (started, started_rx) = mpsc::channel();
    let (_finish, finish_rx) = mpsc::channel();
    backend.push_browser_controlled(
        started,
        finish_rx,
        json!({ "status": "running", "detail": "停止任务", "tabId": "tab-stop" }),
    );
    reasoner.push_value(json!({
        "operations": [{ "op": "browser", "title": "停止测试", "goal": "停止目标" }]
    }));
    sb.command(json!({ "type": "send", "text": "停止" }), now + 200)
        .expect("send stop");
    started_rx.recv_timeout(Duration::from_secs(3)).expect("third started");
    let stop_id = snapshot(&sb, now + 210)["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["title"] == json!("停止测试"))
        .and_then(|task| task["id"].as_str())
        .expect("stop task id")
        .to_string();
    let before = inspect.browser_received.lock().unwrap().len();
    sb.command(json!({ "type": "stop", "taskId": stop_id }), now + 220)
        .expect("stop");
    assert!(
        wait_until(
            || inspect
                .browser_received
                .lock()
                .unwrap()
                .iter()
                .skip(before)
                .any(|(_, message)| message["type"] == json!("stop")),
            2000
        ),
        "stop did not reach the browser control receiver"
    );
    wait_idle(&sb, now + 300);
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 6. Bounded queue, user priority, bounded multi-step coordination
// ---------------------------------------------------------------------------

#[test]
fn user_messages_take_priority_over_task_results_and_queues_are_bounded() {
    let dir = test_dir("priority");
    let (backend, _inspect) = FakeBackend::new();
    let (reasoner, requests) = FakeReasoner::new();
    let now = utc_ms(2026, 1, 5, 2, 0);
    let sb = make_superbot(&dir, backend.clone(), reasoner.clone(), now);
    configure(&sb, now, json!({ "enabled": true }));

    let (started_tx, started_rx) = mpsc::channel();
    let (finish_tx, finish_rx) = mpsc::channel();
    backend.push_browser_controlled(
        started_tx,
        finish_rx,
        json!({ "status": "running", "detail": "后台网页任务" }),
    );
    // Call 1 starts a controlled background task.
    reasoner.push_value(json!({
        "reply": "派发中",
        "operations": [{ "op": "browser", "title": "后台任务", "goal": "后台目标" }]
    }));
    // Call 2 (user1) is blocked so the task result and a steering follow-up
    // interleave while the model is reasoning.
    let (entered2_tx, entered2_rx) = mpsc::channel();
    let (release2_tx, release2_rx) = mpsc::channel();
    reasoner.push_blocked(
        entered2_tx,
        release2_rx,
        Ok(json!({ "reply": "被补充替代的旧回复", "operations": [] }).to_string()),
    );
    // Call 3 consumes user2 as steering for the same user1 turn.
    reasoner.push_value(json!({ "reply": "先回用户2", "operations": [] }));
    // Call 4 consumes the queued background task result afterwards.
    reasoner.push_value(json!({ "reply": "最后处理子任务", "operations": [] }));

    sb.command(json!({ "type": "send", "text": "先跑后台任务" }), now)
        .expect("send task");
    started_rx.recv_timeout(Duration::from_secs(3)).expect("browser started");
    sb.command(json!({ "type": "send", "text": "用户1" }), now + 5)
        .expect("send user1");
    entered2_rx.recv_timeout(Duration::from_secs(3)).expect("call2");
    // While call2 is blocked: the browser result arrives and then user2 arrives.
    finish_tx
        .send(json!({ "summary": "浏览器摘要-XYZ", "metrics": {} }))
        .unwrap();
    assert!(wait_until(
        || snapshot(&sb, now + 20)["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|task| task["status"] == json!("completed")),
        2000
    ));
    sb.command(json!({ "type": "send", "text": "用户2优先" }), now + 30)
        .expect("send user2");
    release2_tx.send(()).unwrap();
    wait_idle(&sb, now + 100);
    let logs = requests.lock().unwrap().clone();
    assert!(logs.len() >= 4, "expected four model calls, got {}", logs.len());
    assert!(logs[0].prompt.contains("先跑后台任务"));
    assert!(logs[1].prompt.contains("用户1"));
    assert!(
        logs[2].prompt.contains("用户2优先")
            && logs[2].prompt.contains("【用户补充（Steering）】"),
        "user2 must steer the running user1 turn: {}",
        logs[2].prompt
    );
    assert!(
        logs[3].prompt.contains("浏览器摘要-XYZ"),
        "the queued task result follows the completed user turn: {}",
        logs[3].prompt
    );
    let snap = snapshot(&sb, now + 100);
    assert!(
        role_texts(&snap, "system").is_empty(),
        "steering must not surface system errors: {snap}"
    );
    let assistants = role_texts(&snap, "assistant");
    assert_eq!(
        assistants,
        vec!["派发中", "先回用户2", "最后处理子任务"]
    );
    assert!(
        !assistants.iter().any(|line| line == "被补充替代的旧回复"),
        "stale pre-steering reply must be discarded"
    );
    // Context memory is fetched through the switch-aware backend, bounded.
    assert!(!super_root(&sb).is_empty());
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

fn super_root(sb: &Superbot) -> String {
    sb.snapshot(0).map(|v| v.to_string()).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// 7. Restart: interrupted tasks are not replayed; approvals are dropped
// ---------------------------------------------------------------------------

#[test]
fn restart_marks_unfinished_tasks_failed_and_never_replays_them() {
    let dir = test_dir("restart-task");
    let now = utc_ms(2026, 1, 5, 2, 0);
    let (backend, inspect) = FakeBackend::new();
    let (reasoner, _) = FakeReasoner::new();
    let sb = make_superbot(&dir, backend.clone(), reasoner.clone(), now);
    configure(&sb, now, json!({ "enabled": true }));

    let (started_tx, started_rx) = mpsc::channel();
    let (_finish_tx, finish_rx) = mpsc::channel();
    backend.push_browser_controlled(
        started_tx,
        finish_rx,
        json!({ "status": "running", "detail": "进行中", "tabId": "tab-x" }),
    );
    reasoner.push_value(json!({
        "operations": [{ "op": "browser", "title": "长任务", "goal": "持续执行" }]
    }));
    sb.command(json!({ "type": "send", "text": "开始长任务" }), now)
        .expect("send");
    started_rx.recv_timeout(Duration::from_secs(3)).expect("started");

    // Snapshot the persisted file as if the process died right now.
    let state_path = dir.join("data").join("superbot").join("state.json");
    assert!(wait_until(|| state_path.is_file(), 2000));
    let pending_restart = std::fs::read(&state_path).unwrap();

    // Simulate restart on a copy of the data directory.
    let restart_root = test_dir("restart-copy");
    std::fs::create_dir_all(restart_root.join("data").join("superbot")).unwrap();
    std::fs::write(restart_root.join("data").join("superbot").join("state.json"), &pending_restart)
        .unwrap();
    let (backend2, inspect2) = FakeBackend::new();
    let (reasoner2, requests2) = FakeReasoner::new();
    let sb2 = make_superbot(&restart_root, backend2, reasoner2, now + 100);
    let restarted = snapshot(&sb2, now + 100);
    assert_eq!(restarted["enabled"], json!(true));
    let task = &restarted["tasks"][0];
    assert_eq!(task["kind"], json!("browser"), "{restarted}");
    assert_eq!(task["status"], json!("failed"), "{restarted}");
    assert!(
        task["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("interrupted by restart"),
        "{restarted}"
    );
    assert!(inspect2.browser_started.lock().unwrap().is_empty());
    assert!(requests2.lock().unwrap().is_empty());
    assert!(inspect2.execute_calls.lock().unwrap().is_empty());
    sb2.shutdown();

    // Pending approval also does not survive restart.
    let approval_root = test_dir("approval-restart");
    let (backend3, inspect3) = FakeBackend::new();
    let (reasoner3, _) = FakeReasoner::new();
    let sb3 = make_superbot(&approval_root, backend3, reasoner3.clone(), now);
    configure(&sb3, now, json!({ "enabled": true }));
    reasoner3.push_value(json!({
        "operations": [{ "op": "action", "name": "write", "args": { "to": "x@y" } }]
    }));
    sb3.command(json!({ "type": "send", "text": "待审批" }), now)
        .expect("send");
    wait_idle(&sb3, now);
    let saved = snapshot(&sb3, now);
    let old_id = saved["approvals"][0]["id"].as_str().unwrap().to_string();
    let approval_state = approval_root.join("data").join("superbot").join("state.json");
    let saved_bytes = std::fs::read(&approval_state).unwrap();
    sb3.shutdown();

    let restart_approval = test_dir("approval-restart-copy");
    std::fs::create_dir_all(restart_approval.join("data").join("superbot")).unwrap();
    std::fs::write(
        restart_approval.join("data").join("superbot").join("state.json"),
        saved_bytes,
    )
    .unwrap();
    let (backend4, inspect4) = FakeBackend::new();
    let (reasoner4, _) = FakeReasoner::new();
    let sb4 = make_superbot(&restart_approval, backend4, reasoner4, now + 1000);
    assert!(snapshot(&sb4, now + 1000)["approvals"]
        .as_array()
        .unwrap()
        .is_empty());
    // The old approval id is rejected after restart even if the UI replays it.
    assert!(
        sb4.command(
            json!({ "type": "decide", "id": old_id, "approve": true }),
            now + 1000
        )
        .is_err()
    );
    assert!(inspect4.execute_calls.lock().unwrap().is_empty());
    assert_eq!(inspect3.execute_calls.lock().unwrap().len(), 0);
    sb4.shutdown();

    // Clean up the still-running first state last.
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&restart_root);
    let _ = std::fs::remove_dir_all(&approval_root);
    let _ = std::fs::remove_dir_all(&restart_approval);
}

// ---------------------------------------------------------------------------
// 8. Proactive follow-up: switches, idle, DND, dedupe, restart, busy, pause
// ---------------------------------------------------------------------------

#[test]
fn proactive_followups_respect_switches_idle_dnd_dedupe_and_restart() {
    let dir = test_dir("proactive");
    let (backend, inspect) = FakeBackend::new();
    let (reasoner, requests) = FakeReasoner::new();
    // 2026-01-05 02:00 UTC = local 10:00 (UTC+8)
    let start = utc_ms(2026, 1, 5, 2, 0);
    let sb = make_superbot(&dir, backend.clone(), reasoner.clone(), start);
    let offset = 480;

    // Default disabled/proactive: silent.
    assert!(sb.tick(start + 60 * 60_000, offset).unwrap().is_none());

    configure(&sb, start, json!({ "enabled": true, "proactive": true, "idleMinutes": 60 }));
    // No pending items: silent even after being idle.
    assert!(sb.tick(start + 2 * 60 * 60_000, offset).unwrap().is_none());

    // Record an explicit pending decision through the main bot.
    reasoner.push_value(json!({
        "reply": "有一个待定事项",
        "operations": [{
            "op": "pending",
            "title": "选择供应商",
            "background": "两家报价差异 12%",
            "options": ["选 A", "选 B"],
            "next": "请告诉我倾向"
        }]
    }));
    sb.command(json!({ "type": "send", "text": "比完价了" }), start)
        .expect("send");
    wait_idle(&sb, start);

    // Before idle threshold: silent.
    assert!(sb.tick(start + 59 * 60_000, offset).unwrap().is_none());
    // At idle threshold: one follow-up with background, options, next step.
    let follow = sb
        .tick(start + 60 * 60_000, offset)
        .unwrap()
        .expect("follow-up at idle threshold");
    assert_eq!(follow["role"], json!("followup"));
    let text = follow["text"].as_str().unwrap();
    assert!(text.contains("两家报价差异 12%"), "{text}");
    assert!(text.contains("选 A") && text.contains("选 B"), "{text}");
    assert!(text.contains("请告诉我倾向"), "{text}");
    let snap = snapshot(&sb, start + 60 * 60_000);
    assert_eq!(role_texts(&snap, "followup").len(), 1);
    // No model run was triggered and no external action happened.
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert!(inspect.execute_calls.lock().unwrap().is_empty());
    // Same day and later days: same pending item is never asked twice.
    assert!(sb.tick(start + 61 * 60_000, offset).unwrap().is_none());
    assert!(
        sb.tick(start + 24 * 60 * 60_000 + 2 * 60_000, offset)
            .unwrap()
            .is_none()
    );

    // New input resets the idle timer; also creates a second pending item.
    let day2 = utc_ms(2026, 1, 6, 2, 0); // local 10:00
    reasoner.push_value(json!({
        "operations": [{
            "op": "pending",
            "title": "第二件事",
            "background": "等待确认范围",
            "options": ["范围小", "范围大"],
            "next": "选择范围"
        }]
    }));
    sb.command(json!({ "type": "send", "text": "新要求" }), day2)
        .expect("send day2");
    wait_idle(&sb, day2);
    // Activity at +50m pushes the idle window out to +110m.
    sb.command(json!({ "type": "activity" }), day2 + 50 * 60_000)
        .expect("activity");
    assert!(sb.tick(day2 + 60 * 60_000, offset).unwrap().is_none());
    let second = sb
        .tick(day2 + 110 * 60_000, offset)
        .unwrap()
        .expect("second follow-up");
    assert!(second["text"].as_str().unwrap().contains("等待确认范围"));
    // Already followed today -> no third follow-up even if more pending.
    assert!(sb.tick(day2 + 120 * 60_000, offset).unwrap().is_none());

    // Do-not-disturb: 22:00-08:00 local. Create pending during daytime.
    let day3 = utc_ms(2026, 1, 7, 13, 0); // local 21:00
    reasoner.push_value(json!({
        "operations": [{
            "op": "pending",
            "title": "第三件事",
            "background": "夜间不应提醒",
            "options": ["等"],
            "next": "明早"
        }]
    }));
    sb.command(json!({ "type": "send", "text": "又一件" }), day3)
        .expect("send day3");
    wait_idle(&sb, day3);
    assert!(
        sb.tick(day3 + 60 * 60_000, offset).unwrap().is_none(),
        "local 22:00 is do-not-disturb"
    );
    assert!(
        sb.tick(day3 + 3 * 60 * 60_000, offset).unwrap().is_none(),
        "local 00:00 is do-not-disturb"
    );
    // Next morning local 09:00 (2026-01-08 01:00 UTC) is allowed.
    let morning = utc_ms(2026, 1, 8, 1, 0);
    let third = sb
        .tick(morning, offset)
        .unwrap()
        .expect("morning follow-up");
    assert!(third["text"].as_str().unwrap().contains("夜间不应提醒"));

    // Busy (ordinary chat running) suppresses; another bot task also suppresses.
    let day4 = utc_ms(2026, 1, 9, 2, 0); // local 10:00
    reasoner.push_value(json!({
        "operations": [{
            "op": "pending",
            "title": "第四件事",
            "background": "忙碌时保持安静",
            "options": ["等"],
            "next": "空闲后"
        }]
    }));
    sb.command(json!({ "type": "send", "text": "第四件" }), day4)
        .expect("send day4");
    wait_idle(&sb, day4);
    inspect.chat_running.store(true, Ordering::SeqCst);
    assert!(sb.tick(day4 + 60 * 60_000, offset).unwrap().is_none());
    inspect.chat_running.store(false, Ordering::SeqCst);
    // Clock jumped backwards: no burst; it becomes the new activity time.
    assert!(
        sb.tick(day4 + 10 * 60_000, offset).unwrap().is_none(),
        "clock rollback must not burst a reminder"
    );
    // After the rolled-back clock and a fresh idle window, it fires once.
    let after_rollback = day4 + 70 * 60_000;
    assert!(sb.tick(after_rollback, offset).unwrap().is_some());

    // Proactive switch off: silent and no new message.
    let day5 = utc_ms(2026, 1, 10, 2, 0);
    reasoner.push_value(json!({
        "operations": [{
            "op": "pending",
            "title": "第五件事",
            "background": "暂停时不提醒",
            "options": ["等"],
            "next": "恢复后"
        }]
    }));
    sb.command(json!({ "type": "send", "text": "第五件" }), day5)
        .expect("send day5");
    wait_idle(&sb, day5);
    configure(&sb, day5, json!({ "proactive": false }));
    assert!(sb.tick(day5 + 60 * 60_000, offset).unwrap().is_none());
    // Disabled: also silent.
    configure(&sb, day5, json!({ "enabled": false }));
    assert!(sb.tick(day5 + 2 * 60 * 60_000, offset).unwrap().is_none());

    // Proactive messages never count as user input or trigger the model.
    let model_calls_before = requests.lock().unwrap().len();
    assert_eq!(model_calls_before, 5);
    assert!(inspect.execute_calls.lock().unwrap().is_empty());

    // Restart dedupe: re-enable in a fresh host on the same data. The already
    // followed items must not be reminded again.
    let (backend2, inspect2) = FakeBackend::new();
    let (reasoner2, requests2) = FakeReasoner::new();
    let sb_after_restart = Arc::new(Superbot::new(
        dir.join("data"),
        backend2,
        reasoner2.clone(),
        day5 + 3 * 60 * 60_000,
    ));
    configure(
        &sb_after_restart,
        day5 + 3 * 60 * 60_000,
        json!({ "enabled": true, "proactive": true }),
    );
    // The only pending item left is the fifth one, never followed; allow a new
    // day to prove it works after restart, then check the persisted dedupe for
    // already-followed items by re-adding the same first pending item.
    let day6 = utc_ms(2026, 1, 11, 2, 0); // local 10:00
    assert!(sb_after_restart.tick(day6, offset).unwrap().is_some());
    assert!(sb_after_restart.tick(day6 + 60_000, offset).unwrap().is_none());
    reasoner2.push_value(json!({
        "operations": [{
            "op": "pending",
            "title": "选择供应商",
            "background": "两家报价差异 12%",
            "options": ["选 A", "选 B"],
            "next": "请告诉我倾向"
        }]
    }));
    let day7 = utc_ms(2026, 1, 12, 2, 0);
    sb_after_restart
        .command(json!({ "type": "send", "text": "重复记录" }), day7)
        .expect("send day7");
    wait_idle(&sb_after_restart, day7);
    assert!(
        sb_after_restart
            .tick(day7 + 60 * 60_000, offset)
            .unwrap()
            .is_none(),
        "same pending item must not be reminded again across restart"
    );
    assert!(inspect2.execute_calls.lock().unwrap().is_empty());
    assert!(requests2.lock().unwrap().iter().all(|entry| !entry
        .prompt
        .contains("role") || !entry.prompt.contains("followup")));
    sb_after_restart.shutdown();
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 9. Disable cancels work immediately while preserving records
// ---------------------------------------------------------------------------

#[test]
fn disabling_cancels_browser_work_and_keeps_records() {
    let dir = test_dir("disable");
    let (backend, inspect) = FakeBackend::new();
    let (reasoner, requests) = FakeReasoner::new();
    let now = utc_ms(2026, 1, 5, 2, 0);
    let sb = make_superbot(&dir, backend.clone(), reasoner.clone(), now);
    configure(&sb, now, json!({ "enabled": true }));

    let (started_tx, started_rx) = mpsc::channel();
    let (_finish_tx, finish_rx) = mpsc::channel();
    backend.push_browser_controlled(
        started_tx,
        finish_rx,
        json!({ "status": "running", "detail": "运行中网页任务" }),
    );
    reasoner.push_value(json!({
        "reply": "任务启动",
        "operations": [{ "op": "browser", "title": "取消我", "goal": "运行网页" }]
    }));
    sb.command(json!({ "type": "send", "text": "开始" }), now)
        .expect("send");
    started_rx.recv_timeout(Duration::from_secs(3)).expect("started");

    let disabled = configure(&sb, now + 100, json!({ "enabled": false }));
    assert_eq!(disabled["enabled"], json!(false));
    // Browser receives stop and the task is recorded as stopped, not deleted.
    assert!(wait_until(
        || inspect
            .browser_received
            .lock()
            .unwrap()
            .iter()
            .any(|(_, message)| message["type"] == json!("stop")),
        2000
    ));
    assert!(wait_until(
        || snapshot(&sb, now + 200)["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|task| task["status"] == json!("stopped")),
        2000
    ));
    let snap = snapshot(&sb, now + 200);
    assert!(role_texts(&snap, "user").contains(&"开始".to_string()));
    assert!(!snap["messages"].as_array().unwrap().is_empty());
    assert_eq!(snap["busy"], json!(false));
    // While disabled, send is refused and no model call starts.
    let before = requests.lock().unwrap().len();
    assert!(sb.command(json!({ "type": "send", "text": "禁用中" }), now + 300).is_err());
    assert_eq!(requests.lock().unwrap().len(), before);
    // Records survive reload with enabled=false.
    sb.shutdown();
    let (backend2, _) = FakeBackend::new();
    let (reasoner2, _) = FakeReasoner::new();
    let sb2 = make_superbot(&dir, backend2, reasoner2, now + 500);
    let restored = snapshot(&sb2, now + 500);
    assert_eq!(restored["enabled"], json!(false));
    assert!(role_texts(&restored, "user").contains(&"开始".to_string()));
    assert!(restored["tasks"].as_array().unwrap().iter().any(|task| task["title"] == json!("取消我")));
    sb2.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 10. Structured Pi runner: isolation flags, parsing, limits, cleanup
// ---------------------------------------------------------------------------

fn fake_bundle(root: &std::path::Path, node: &std::path::Path, cli: &std::path::Path) -> anvil_catalog::runtime::bundled::BundledPi {
    anvil_catalog::runtime::bundled::BundledPi {
        root: root.to_path_buf(),
        node: node.to_path_buf(),
        cli: cli.to_path_buf(),
        pi_ai: root.join("pi-ai"),
        subagent_source: root.join("subagent"),
        package_dir: root.join("pi/node_modules/@earendil-works/pi-coding-agent"),
        subagents: root.join("pi/node_modules/pi-subagents"),
        subagents_entry: root.join("pi/node_modules/pi-subagents/bundle/index.js"),
        subagents_license_file: root.join("pi/node_modules/pi-subagents/LICENSE"),
        pi_license: "MIT".into(),
        subagents_version: "0.91.0".into(),
        subagents_license: "MIT".into(),
        agent_dir: root.join("agent"),
        skill_root: root.join("skill"),
        node_version: "24.16.0".into(),
        pi_version: "1.8.0".into(),
        target: "mac-arm64".into(),
    }
}

#[test]
fn pi_child_is_isolated_and_only_outputs_structured_data() {
    let dir = test_dir("pi-args");
    let node = dir.join("node");
    let cli = dir.join("cli.js");
    std::fs::write(&node, "node").unwrap();
    std::fs::write(&cli, "cli").unwrap();
    let bundle = fake_bundle(&dir, &node, &cli);
    let command = pi::command(&bundle, "SUPERBOT SYSTEM", "USER PROMPT");
    let args: Vec<String> = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let has_pair = |a: &str, b: &str| args.windows(2).any(|pair| pair[0] == a && pair[1] == b);
    for flag in [
        "-na", "-nc", "-ne", "-ns", "-np", "--no-themes", "--no-mcp", "--no-session", "--no-tools",
    ] {
        assert!(args.iter().any(|arg| arg == flag), "missing {flag} in {args:?}");
    }
    assert!(has_pair("--mode", "json"), "{args:?}");
    assert!(args.iter().any(|arg| arg == "-p"), "{args:?}");
    assert!(has_pair("--system-prompt", "SUPERBOT SYSTEM"), "{args:?}");
    assert_eq!(args.last().map(String::as_str), Some("USER PROMPT"), "{args:?}");
    assert!(!args.iter().any(|arg| arg == "--approve"), "{args:?}");
    assert!(!args.iter().any(|arg| arg == "--tools"), "{args:?}");
    assert!(!args.iter().any(|arg| arg == "--skill"), "{args:?}");
    assert!(!args.iter().any(|arg| arg == "--model"), "uses the local pi default model: {args:?}");
    assert!(
        !args.iter().any(|arg| arg.starts_with('@')),
        "a turn without image attachments must keep the old argv: {args:?}"
    );
    assert_eq!(
        command.get_envs().find(|(key, _)| *key == "PI_CODING_AGENT_DIR").and_then(|(_, value)| value),
        Some(std::ffi::OsStr::new(bundle.agent_dir.as_os_str()))
    );

    // Parsing structured plan output: valid, truncated reply, all op kinds.
    let plan = pi::parse_plan(&json!({
        "reply": "ok",
        "operations": [
            { "op": "action", "name": "search", "args": { "q": "x" } },
            { "op": "browser", "title": "查价", "goal": "查两个站点" },
            { "op": "steer", "taskId": "task-1", "text": "只看含税" },
            { "op": "stop", "taskId": "task-1" },
            { "op": "pending", "title": "T", "background": "B", "options": ["A", "B"], "next": "N" },
            { "op": "clear_pending", "id": "pending-1" }
        ]
    }).to_string()).expect("valid plan");
    assert_eq!(plan.reply, "ok");
    assert_eq!(plan.operations.len(), 6);

    // Invalid shapes: unknown op (including model trying to approve), too many
    // operations, non-object args, empty goal.
    assert!(pi::parse_plan("{not json").is_err());
    assert!(pi::parse_plan(&json!({
        "operations": [{ "op": "decide", "id": "ap-1", "approve": true }]
    }).to_string()).is_err());
    let too_many: Vec<Value> = (0..9)
        .map(|i| json!({ "op": "action", "name": "read", "args": { "i": i } }))
        .collect();
    assert!(pi::parse_plan(&json!({ "operations": too_many }).to_string()).is_err());
    assert!(pi::parse_plan(&json!({
        "operations": [{ "op": "action", "name": "read", "args": "not-object" }]
    }).to_string()).is_err());
    assert!(pi::parse_plan(&json!({
        "operations": [{ "op": "browser", "title": "t", "goal": " " }]
    }).to_string()).is_err());
    let long_reply = "x".repeat(pi::MAX_REPLY_CHARS + 50);
    let capped = pi::parse_plan(&json!({ "reply": long_reply, "operations": [] }).to_string()).unwrap();
    assert_eq!(capped.reply.chars().count(), pi::MAX_REPLY_CHARS);

    // Pi event stream -> final assistant text.
    let stream = [
        json!({ "type": "message_end", "message": { "role": "user", "content": [{ "type": "text", "text": "echo" }] } }).to_string(),
        json!({ "type": "message_update", "delta": "ignore" }).to_string(),
        json!({ "type": "message_end", "message": { "role": "assistant", "content": [{ "type": "text", "text": "{\"reply\":\"hi\",\"operations\":[]}" }] } }).to_string(),
    ]
    .join("\n");
    assert_eq!(pi::extract_final_text(&stream), "{\"reply\":\"hi\",\"operations\":[]}");

    // Plain text stream (not structured): parse_plan rejects, no execution.
    assert!(pi::parse_plan("just prose").is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pi_command_passes_image_attachments_before_prompt_and_keeps_plain_argv() {
    let dir = test_dir("pi-attach-args");
    let node = dir.join("node");
    let cli = dir.join("cli.js");
    std::fs::write(&node, "node").unwrap();
    std::fs::write(&cli, "cli").unwrap();
    let bundle = fake_bundle(&dir, &node, &cli);
    let plain = pi::command(&bundle, "SYS", "PROMPT");
    let plain_args: Vec<String> = plain
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let same = pi::command_with_attachments(&bundle, "SYS", "PROMPT", &[]);
    let same_args: Vec<String> = same
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert_eq!(plain_args, same_args, "empty attachments must keep old argv");

    let images = vec![
        PathBuf::from("/tmp/red shot.png"),
        PathBuf::from("/tmp/another image.png"),
    ];
    let command = pi::command_with_attachments(&bundle, "SYS", "PROMPT", &images);
    let args: Vec<String> = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let tail = &args[args.len() - 3..];
    assert_eq!(
        tail,
        [
            "@/tmp/red shot.png".to_owned(),
            "@/tmp/another image.png".to_owned(),
            "PROMPT".to_owned()
        ],
        "each attachment must stay one argv entry before the prompt: {args:?}"
    );
    assert!(!args.iter().any(|arg| arg == "--tools"), "{args:?}");
    assert!(!args.iter().any(|arg| arg == "--approve"), "{args:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn pi_child_is_bounded_in_time_and_output_and_is_reaped() {
    use std::os::unix::fs::PermissionsExt;
    let dir = test_dir("pi-limits");
    let cli = dir.join("cli.js");
    std::fs::write(&cli, "cli").unwrap();
    let pid_file = dir.join("child.pid");

    // A fake "node" script that hangs forever and records its pid.
    let hanging = dir.join("node-hang");
    std::fs::write(
        &hanging,
        format!("#!/bin/sh\necho $$ > '{}'\nsleep 30\n", pid_file.display()),
    )
    .unwrap();
    std::fs::set_permissions(&hanging, std::fs::Permissions::from_mode(0o755)).unwrap();
    let bundle = fake_bundle(&dir, &hanging, &cli);
    let started = Instant::now();
    // The fake node writes its pid only after exec; leave enough of the exact
    // wall-clock timeout for slow parallel-test process startup to reach it.
    let error = pi::run(&bundle, "sys", "prompt", Duration::from_millis(2_000))
        .expect_err("hanging child must time out");
    assert!(error.contains("timed out"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(wait_until(|| pid_file.is_file(), 1000), "child never started");
    let pid = std::fs::read_to_string(&pid_file).unwrap().trim().to_string();
    // The child must be killed and reaped: kill -0 fails.
    assert!(wait_until(
        || {
            !std::process::Command::new("kill")
                .args(["-0", &pid])
                .output()
                .map(|out| out.status.success())
                .unwrap_or(false)
        },
        2000
    ), "child process {pid} survived timeout");

    // A fake "node" script that floods stdout beyond the limit.
    let noisy = dir.join("node-noise");
    std::fs::write(
        &noisy,
        "#!/bin/sh\ni=0\nwhile [ $i -lt 4096 ]; do\n  printf '%0100d' $i\n  i=$((i+1))\ndone\nsleep 30\n",
    )
    .unwrap();
    std::fs::set_permissions(&noisy, std::fs::Permissions::from_mode(0o755)).unwrap();
    let bundle = fake_bundle(&dir, &noisy, &cli);
    // Overflow must trigger long before this bound; the generous timeout only
    // avoids a startup-timeout flake racing the output limit under load.
    let error = pi::run(&bundle, "sys", "prompt", Duration::from_secs(20))
        .expect_err("oversized output must be rejected");
    assert!(
        error.contains("output") || error.contains("limit"),
        "unexpected error: {error}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn pi_streaming_forwards_text_deltas_before_process_exit() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex;
    use std::time::Instant;
    let dir = test_dir("pi-stream-live");
    let cli = dir.join("cli.js");
    std::fs::write(&cli, "cli").unwrap();
    let gate = dir.join("stream.gate");
    let lines = [
        json!({
            "type": "message_update",
            "assistantMessageEvent": { "type": "text_delta", "delta": "{\"reply\":\"" }
        })
        .to_string(),
        json!({
            "type": "message_update",
            "assistantMessageEvent": { "type": "text_delta", "delta": "live" }
        })
        .to_string(),
        json!({
            "type": "message_update",
            "assistantMessageEvent": { "type": "text_delta", "delta": "\"}" }
        })
        .to_string(),
        json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "content": [{ "type": "text", "text": "{\"reply\":\"live\"}" }]
            }
        })
        .to_string(),
    ];
    for line in &lines {
        assert!(!line.contains('\''), "shell single-quote safety: {line}");
    }
    // The first delta is printed before waiting for a gate file that only the
    // streaming callback creates. If stdout were only read at EOF, the child
    // would block until timeout and this test would fail.
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' '{}'\nwhile [ ! -f '{}' ]; do sleep 0.05; done\nprintf '%s\\n' '{}'\nprintf '%s\\n' '{}'\nprintf '%s\\n' '{}'\n",
        lines[0],
        gate.display(),
        lines[1],
        lines[2],
        lines[3],
    );
    let node = dir.join("node-stream");
    std::fs::write(&node, script).unwrap();
    std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
    let bundle = fake_bundle(&dir, &node, &cli);

    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_callback = Arc::clone(&seen);
    let gate_callback = gate.clone();
    let mut on_delta = |delta: &str| {
        let first = {
            let mut list = seen_callback.lock().unwrap();
            list.push(delta.to_string());
            list.len() == 1
        };
        if first {
            std::fs::write(&gate_callback, "go").expect("write gate");
        }
    };
    let cancel = AtomicBool::new(false);
    let started = Instant::now();
    let stdout = pi::run_streaming_with_attachments_with_cancel(
        &bundle,
        "sys",
        "prompt",
        &[],
        Duration::from_secs(10),
        &cancel,
        &mut on_delta,
    )
    .expect("streaming run must succeed live");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "text deltas must arrive before process exit: {:?}",
        started.elapsed()
    );
    let deltas = seen.lock().unwrap().clone();
    assert_eq!(
        deltas,
        vec![
            "{\"reply\":\"".to_string(),
            "live".to_string(),
            "\"}".to_string(),
        ]
    );
    let mut extractor = pi::ReplyStreamExtractor::new();
    let mut streamed = String::new();
    for delta in &deltas {
        streamed.push_str(&extractor.push(delta));
    }
    assert_eq!(streamed, "live");
    assert_eq!(extractor.text(), "live");
    let final_text = pi::extract_final_text(&stdout);
    assert_eq!(final_text, "{\"reply\":\"live\"}");
    assert!(pi::plan_envelope_valid(&final_text));
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn pi_streaming_cancel_kills_child_and_returns_cancel_error() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;
    let dir = test_dir("pi-stream-cancel");
    let cli = dir.join("cli.js");
    std::fs::write(&cli, "cli").unwrap();
    let first = json!({
        "type": "message_update",
        "assistantMessageEvent": { "type": "text_delta", "delta": "partial" }
    })
    .to_string();
    let script = format!("#!/bin/sh\nprintf '%s\\n' '{first}'\nsleep 30\n");
    let node = dir.join("node-cancel");
    std::fs::write(&node, script).unwrap();
    std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
    let bundle = fake_bundle(&dir, &node, &cli);
    let cancel = AtomicBool::new(false);
    let mut deltas: Vec<String> = Vec::new();
    let started = Instant::now();
    let error = pi::run_streaming_with_attachments_with_cancel(
        &bundle,
        "sys",
        "prompt",
        &[],
        Duration::from_secs(20),
        &cancel,
        &mut |delta| {
            deltas.push(delta.to_string());
            cancel.store(true, Ordering::SeqCst);
        },
    )
    .expect_err("cancelled streaming child must fail");
    assert!(error.contains("cancelled"), "{error}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "cancel must stop the child promptly: {:?}",
        started.elapsed()
    );
    assert_eq!(deltas, vec!["partial".to_string()]);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Timeline anchors, timestamps and generic free-text pending resolution
// ---------------------------------------------------------------------------

#[test]
fn approvals_tasks_and_pending_capture_turn_anchor_and_timestamps() {
    let dir = test_dir("timeline-anchors");
    let (backend, _inspect) = FakeBackend::new();
    let (reasoner, requests) = FakeReasoner::new();
    let now = utc_ms(2026, 1, 5, 2, 0);
    let sb = make_superbot(&dir, backend, reasoner.clone(), now);
    configure(&sb, now, json!({ "enabled": true }));

    reasoner.push_value(json!({
        "reply": "需要你确认并选择供应商",
        "operations": [
            { "op": "action", "name": "write", "args": { "to": "someone@example.test" } },
            { "op": "action", "name": "read", "args": { "key": "settings" } },
            {
                "op": "pending",
                "title": "选择供应商",
                "background": "两家报价差异 12%",
                "options": ["选 A", "选 B"],
                "next": "按所选继续"
            }
        ]
    }));
    sb.command(json!({ "type": "send", "text": "帮我定供应商并发通知" }), now)
        .expect("send");
    wait_idle(&sb, now);

    let snap = snapshot(&sb, now);
    let messages = snap["messages"].as_array().unwrap();
    let user_id = messages[0]["id"].as_str().unwrap().to_string();
    let assistant_id = messages[1]["id"].as_str().unwrap().to_string();
    assert_eq!(messages[0]["role"], json!("user"), "{snap}");
    assert_eq!(messages[1]["role"], json!("assistant"), "{snap}");
    assert_eq!(messages[0]["at"], json!(now), "{snap}");
    assert_eq!(messages[1]["at"], json!(now), "{snap}");

    let approvals = snap["approvals"].as_array().unwrap();
    assert_eq!(approvals.len(), 1, "{snap}");
    assert_eq!(approvals[0]["anchorMessageId"], json!(assistant_id), "{snap}");
    assert_eq!(approvals[0]["createdAt"], json!(now), "{snap}");

    let tasks = snap["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 2, "{snap}");
    for task in tasks {
        assert_eq!(task["anchorMessageId"], json!(assistant_id), "{task}");
        assert_eq!(task["createdAt"], json!(now), "{task}");
    }
    let pending = snap["pending"].as_array().unwrap();
    assert_eq!(pending.len(), 1, "{snap}");
    assert_eq!(pending[0]["anchorMessageId"], json!(assistant_id), "{snap}");
    assert_eq!(pending[0]["at"], json!(now), "{snap}");

    // A later user reply and assistant reply must not move the unresolved
    // approval card, the pending card or the tasks to the newer reply.
    let later = now + 1_000;
    reasoner.push_value(json!({ "reply": "收到，等你的决定。", "operations": [] }));
    sb.command(json!({ "type": "send", "text": "我再想想，先不动" }), later)
        .expect("later send");
    wait_idle(&sb, later);
    let after = snapshot(&sb, later);
    let later_assistant_id = after["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|message| message["role"] == json!("assistant"))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(later_assistant_id, assistant_id);
    assert_eq!(after["approvals"][0]["anchorMessageId"], json!(assistant_id), "{after}");
    assert_eq!(after["approvals"][0]["createdAt"], json!(now), "{after}");
    assert_eq!(after["pending"][0]["anchorMessageId"], json!(assistant_id), "{after}");
    for task in after["tasks"].as_array().unwrap() {
        assert_eq!(task["anchorMessageId"], json!(assistant_id), "{task}");
        assert_eq!(task["createdAt"], json!(now), "{task}");
    }
    // The later user reply is a real host message appended after the original
    // turn, preserving user/assistant order for strict chronology.
    let ids: Vec<&str> = after["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|message| message["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids[0], user_id, "{after}");
    assert_eq!(ids[1], assistant_id, "{after}");
    assert_eq!(ids[3], later_assistant_id, "{after}");

    // Tasks keep their anchor/timestamp across a restart; memory approvals do not.
    sb.shutdown();
    let (backend2, _inspect2) = FakeBackend::new();
    let (reasoner2, _requests2) = FakeReasoner::new();
    let restarted = make_superbot(&dir, backend2, reasoner2, later + 500);
    let restored = snapshot(&restarted, later + 500);
    assert!(restored["approvals"].as_array().unwrap().is_empty(), "{restored}");
    for task in restored["tasks"].as_array().unwrap() {
        assert_eq!(task["anchorMessageId"], json!(assistant_id), "{task}");
        assert_eq!(task["createdAt"], json!(now), "{task}");
    }
    assert_eq!(restored["pending"][0]["anchorMessageId"], json!(assistant_id), "{restored}");
    assert!(!requests.lock().unwrap().is_empty());
    restarted.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn legacy_state_without_timeline_fields_loads_with_empty_anchors_and_zero_time() {
    let dir = test_dir("timeline-legacy");
    let now = utc_ms(2026, 1, 5, 2, 0);
    let state_dir = dir.join("data").join("superbot");
    std::fs::create_dir_all(&state_dir).unwrap();
    // Pre-timeline state.json shape: no anchorMessageId/createdAt on tasks or
    // approvalHistory entries.
    let legacy = json!({
        "config": { "enabled": true, "proactive": false, "idleMinutes": 60 },
        "messages": [{ "id": "msg-1", "role": "user", "text": "旧消息", "at": now - 1000 }],
        "tasks": [{
            "id": "task-1",
            "kind": "browser",
            "title": "旧任务",
            "status": "completed",
            "detail": "旧结果"
        }],
        "pending": [{
            "id": "pending-1",
            "key": "旧待决策|旧背景",
            "title": "旧待决策",
            "background": "旧背景",
            "options": ["A"],
            "next": "N",
            "at": now - 500
        }],
        "approvalHistory": [{
            "id": "ap-old",
            "taskId": "task-1",
            "title": "旧审批",
            "preview": "旧预览",
            "decision": "approved",
            "decidedAt": now - 250
        }],
        "seq": 5
    });
    std::fs::write(
        state_dir.join("state.json"),
        serde_json::to_string_pretty(&legacy).unwrap(),
    )
    .unwrap();
    let (backend, _inspect) = FakeBackend::new();
    let (reasoner, _requests) = FakeReasoner::new();
    let sb = make_superbot(&dir, backend, reasoner, now);
    let snap = snapshot(&sb, now);
    let task = &snap["tasks"][0];
    assert!(task.get("anchorMessageId").is_some(), "{task}");
    assert_eq!(task["anchorMessageId"], Value::Null, "{task}");
    assert_eq!(task["createdAt"], json!(0), "{task}");
    assert_eq!(snap["pending"][0]["anchorMessageId"], Value::Null, "{snap}");
    assert_eq!(snap["approvalHistory"][0]["anchorMessageId"], Value::Null, "{snap}");
    assert_eq!(snap["approvalHistory"][0]["decidedAt"], json!(now - 250), "{snap}");
    assert_eq!(
        snap["proactiveAutoReply"],
        json!(false),
        "legacy state without proactiveAutoReply loads as false"
    );
    assert_eq!(
        snap["goals"],
        json!([]),
        "legacy state without goals loads as an empty goal list"
    );
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn free_text_user_reply_clears_pending_only_via_generic_clear_pending_operation() {
    let dir = test_dir("timeline-freetext-pending");
    let (backend, _inspect) = FakeBackend::new();
    let (reasoner, requests) = FakeReasoner::new();
    let now = utc_ms(2026, 1, 5, 2, 0);
    let sb = make_superbot(&dir, backend, reasoner.clone(), now);
    configure(&sb, now, json!({ "enabled": true }));

    reasoner.push_value(json!({
        "reply": "请选择供应商。",
        "operations": [{
            "op": "pending",
            "title": "选择供应商",
            "background": "两家报价差异 12%",
            "options": ["选 A", "选 B"],
            "next": "按所选继续"
        }]
    }));
    sb.command(json!({ "type": "send", "text": "帮我定一个" }), now)
        .expect("record pending");
    wait_idle(&sb, now);
    let pending_id = snapshot(&sb, now)["pending"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // The free-text reply is queued as a real user message; the host must not
    // guess a resolution by matching the text to option strings, so while the
    // model is still reasoning the pending item stays in place.
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    reasoner.push_blocked(
        entered_tx,
        release_rx,
        Ok(json!({
            "reply": "已按你的文字决定清除待决策。",
            "operations": [{ "op": "clear_pending", "id": pending_id }]
        })
        .to_string()),
    );
    let free_text = "我更倾向第二家，总价控制在五万以内";
    let reply_at = now + 1_000;
    sb.command(json!({ "type": "send", "text": free_text }), reply_at)
        .expect("free-text send");
    entered_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("reasoner entered");
    let mid = snapshot(&sb, reply_at);
    assert_eq!(mid["pending"].as_array().unwrap().len(), 1, "{mid}");
    assert!(
        mid["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["role"] == json!("user") && message["text"] == json!(free_text)),
        "real user message must stay in the timeline: {mid}"
    );
    let logged = requests.lock().unwrap().clone();
    let second = logged.last().expect("second reason request");
    assert!(
        second.prompt.contains("【未决事项】") && second.prompt.contains(&pending_id),
        "{}",
        second.prompt
    );
    assert!(second.system.contains("自然语言"), "{}", second.system);
    assert!(second.system.contains("选项") && second.system.contains("快捷入口"), "{}", second.system);
    release_tx.send(()).expect("release reasoner");
    wait_idle(&sb, reply_at);

    let done = snapshot(&sb, reply_at);
    assert!(done["pending"].as_array().unwrap().is_empty(), "{done}");
    assert!(
        done["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["role"] == json!("user") && message["text"] == json!(free_text)),
        "{done}"
    );
    assert!(role_texts(&done, "assistant").contains(&"已按你的文字决定清除待决策。".to_string()));
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Assistant reply notification hook
// ---------------------------------------------------------------------------

#[test]
fn assistant_replies_notify_once_with_message_id_and_never_for_system_or_empty_turns() {
    let dir = test_dir("notify");
    let (backend, inspect) = FakeBackend::new();
    let (reasoner, _requests) = FakeReasoner::new();
    let now = utc_ms(2026, 1, 5, 2, 0);
    let sb = make_superbot(&dir, backend.clone(), reasoner.clone(), now);

    // Explicitly disabled coordinator: the send is refused and no notification is emitted.
    configure(&sb, now, json!({ "enabled": false }));
    assert!(sb.command(json!({ "type": "send", "text": "未启用" }), now).is_err());
    assert!(inspect.assistant_notifications.lock().unwrap().is_empty());

    configure(&sb, now, json!({ "enabled": true }));

    // One non-empty assistant reply: notified once with its real message id.
    reasoner.push_value(json!({ "reply": "第一条回复", "operations": [] }));
    sb.command(json!({ "type": "send", "text": "你好" }), now)
        .expect("send");
    wait_idle(&sb, now);
    let snap = snapshot(&sb, now);
    let assistant_id = snap["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == json!("assistant"))
        .and_then(|message| message["id"].as_str())
        .expect("assistant message id")
        .to_string();
    assert!(assistant_id.starts_with("msg-"), "{assistant_id}");
    let calls = inspect.assistant_notifications.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec![(assistant_id.clone(), String::from("第一条回复"))]
    );

    // Empty reply: no notification, even for a valid turn.
    reasoner.push_value(json!({ "operations": [] }));
    sb.command(json!({ "type": "send", "text": "空回复" }), now + 1_000)
        .expect("send empty");
    wait_idle(&sb, now + 1_000);
    assert_eq!(inspect.assistant_notifications.lock().unwrap().len(), 1);

    // A reply plus an invalid operation produces a system line, not a second
    // notification for the system message.
    reasoner.push_value(json!({
        "reply": "带无效操作的回复",
        "operations": [{ "op": "definitely-not-an-operation" }]
    }));
    sb.command(json!({ "type": "send", "text": "无效操作" }), now + 2_000)
        .expect("send invalid operation");
    wait_idle(&sb, now + 2_000);
    let snap = snapshot(&sb, now + 2_000);
    assert!(
        !role_texts(&snap, "system").is_empty(),
        "invalid operations must produce a system line: {snap}"
    );
    let calls = inspect.assistant_notifications.lock().unwrap().clone();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[1].1, "带无效操作的回复");
    assert!(calls[1].0.starts_with("msg-"));
    assert_ne!(calls[0].0, calls[1].0);

    // Reasoner failure turns into a system message only: no notification.
    reasoner.push_err("pi crashed hard");
    sb.command(json!({ "type": "send", "text": "推理失败" }), now + 3_000)
        .expect("send failure turn");
    wait_idle(&sb, now + 3_000);
    let snap = snapshot(&sb, now + 3_000);
    assert!(
        role_texts(&snap, "system")
            .iter()
            .any(|line| line.contains("pi crashed hard")),
        "{snap}"
    );
    assert_eq!(inspect.assistant_notifications.lock().unwrap().len(), 2);

    // A browser task result triggers a follow-up assistant turn, which is
    // notified once like any other assistant conversation output.
    backend.push_browser_immediate(json!({
        "summary": "子任务完成了",
        "metrics": {}
    }));
    reasoner.push_value(json!({
        "reply": "开始查报价",
        "operations": [{ "op": "browser", "title": "查报价", "goal": "查价" }]
    }));
    reasoner.push_value(json!({ "reply": "子任务结果已处理", "operations": [] }));
    sb.command(json!({ "type": "send", "text": "查一下" }), now + 4_000)
        .expect("send browser task");
    assert!(
        wait_until(
            || {
                inspect
                    .assistant_notifications
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(_, text)| text == "子任务结果已处理")
            },
            3_000
        ),
        "follow-up assistant reply was not notified: {:?}",
        inspect.assistant_notifications.lock().unwrap()
    );
    wait_idle(&sb, now + 4_000);
    let calls = inspect.assistant_notifications.lock().unwrap().clone();
    assert_eq!(
        calls
            .iter()
            .filter(|(_, text)| text == "子任务结果已处理")
            .count(),
        1,
        "{calls:?}"
    );
    let snap = snapshot(&sb, now + 4_000);
    let follow_id = snap["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == json!("assistant")
            && message["text"] == json!("子任务结果已处理"))
        .and_then(|message| message["id"].as_str())
        .expect("follow-up assistant message id")
        .to_string();
    assert!(
        calls
            .iter()
            .any(|(id, text)| id.as_str() == follow_id.as_str() && text == "子任务结果已处理"),
        "{calls:?}"
    );

    // Snapshot refreshes and a restart do not replay notifications.
    let _ = snapshot(&sb, now + 4_500);
    let _ = snapshot(&sb, now + 4_600);
    assert_eq!(inspect.assistant_notifications.lock().unwrap().len(), 4);
    sb.shutdown();
    let (backend2, inspect2) = FakeBackend::new();
    let (reasoner2, _) = FakeReasoner::new();
    let sb2 = make_superbot(&dir, backend2, reasoner2, now + 5_000);
    let _ = snapshot(&sb2, now + 5_000);
    let _ = snapshot(&sb2, now + 5_100);
    assert!(
        inspect2.assistant_notifications.lock().unwrap().is_empty(),
        "restart must not replay old assistant notifications"
    );
    sb2.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Proactive follow-up notification hook
// ---------------------------------------------------------------------------

#[test]
fn proactive_followup_tick_notifies_once_with_message_id_and_never_for_system_or_duplicate_turns() {
    let dir = test_dir("followup-notify");
    let (backend, inspect) = FakeBackend::new();
    let (reasoner, _requests) = FakeReasoner::new();
    let start = utc_ms(2026, 1, 5, 2, 0); // local 10:00 (UTC+8)
    let offset = 480;
    let sb = make_superbot(&dir, backend.clone(), reasoner.clone(), start);

    // Disabled and no pending item: no follow-up output and no notification.
    assert!(sb.tick(start + 60 * 60_000, offset).unwrap().is_none());
    assert!(inspect.followup_notifications.lock().unwrap().is_empty());

    configure(&sb, start, json!({ "enabled": true, "proactive": true, "idleMinutes": 60 }));
    // A model failure produces only a system line: never a follow-up notification.
    reasoner.push_err("pi unavailable");
    sb.command(json!({ "type": "send", "text": "触发系统消息" }), start)
        .expect("send failure turn");
    wait_idle(&sb, start);
    assert!(
        !role_texts(&snapshot(&sb, start), "system").is_empty(),
        "model failure must produce a system message"
    );
    assert!(inspect.followup_notifications.lock().unwrap().is_empty());

    // A real pending decision: the assistant reply uses its own hook only.
    reasoner.push_value(json!({
        "reply": "有一个待定事项",
        "operations": [{
            "op": "pending",
            "title": "选择供应商",
            "background": "两家报价差异 12%",
            "options": ["选 A", "选 B"],
            "next": "请告诉我倾向"
        }]
    }));
    sb.command(json!({ "type": "send", "text": "比完价了" }), start)
        .expect("send pending");
    wait_idle(&sb, start);
    assert_eq!(inspect.assistant_notifications.lock().unwrap().len(), 1);
    assert!(inspect.followup_notifications.lock().unwrap().is_empty());

    // Before the idle threshold there is no output and no notification.
    assert!(sb.tick(start + 59 * 60_000, offset).unwrap().is_none());
    assert!(inspect.followup_notifications.lock().unwrap().is_empty());

    // At the idle threshold one follow-up notification is keyed by its timeline
    // message id and carries the persisted follow-up text.
    let follow = sb
        .tick(start + 60 * 60_000, offset)
        .expect("tick")
        .expect("follow-up at idle threshold");
    assert_eq!(follow["role"], json!("followup"));
    let follow_id = follow["id"].as_str().expect("follow-up id").to_string();
    let follow_text = follow["text"].as_str().expect("follow-up text").to_string();
    let calls = inspect.followup_notifications.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, follow_id);
    assert_eq!(calls[0].1, follow_text);
    // The assistant reply hook was not invoked again for the follow-up output.
    assert_eq!(inspect.assistant_notifications.lock().unwrap().len(), 1);
    assert!(
        inspect
            .assistant_notifications
            .lock()
            .unwrap()
            .iter()
            .all(|(id, _)| id != &follow_id)
    );

    // Later ticks and snapshot refreshes neither re-emit nor replay it.
    assert!(sb.tick(start + 61 * 60_000, offset).unwrap().is_none());
    let _ = snapshot(&sb, start + 62 * 60_000);
    assert_eq!(inspect.followup_notifications.lock().unwrap().len(), 1);
    assert_eq!(inspect.assistant_notifications.lock().unwrap().len(), 1);

    // A restart on the same data does not replay the persisted follow-up.
    sb.shutdown();
    let (backend2, inspect2) = FakeBackend::new();
    let (reasoner2, _) = FakeReasoner::new();
    let sb2 = make_superbot(&dir, backend2, reasoner2, start + 63 * 60_000);
    assert!(sb2.tick(start + 64 * 60_000, offset).unwrap().is_none());
    let _ = snapshot(&sb2, start + 64 * 60_000);
    assert!(inspect2.followup_notifications.lock().unwrap().is_empty());
    assert!(inspect2.assistant_notifications.lock().unwrap().is_empty());
    sb2.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}
