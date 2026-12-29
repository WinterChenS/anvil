//! SUPERBOT-AGENT-EVENTS tests: trusted host lifecycle events wake the main
//! Bot for approval decisions and action/delegated session completion or
//! failure, and live delegated Bot sessions are steerable and stoppable.
//!
//! Every test runs in an isolated temporary data directory with a scripted
//! backend/reasoner and a controlled clock; no Pi, browser, external service
//! or user data is touched. Scripted model replies prove the host never
//! hardcodes user-facing text.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::*;
use super::store::{Persisted, Task};

const START: i64 = 1_700_000_000_000;

// {{{-------------------------------------
// Test doubles
// {{{-------------------------------------

enum PerformScript {
    Immediate(Result<Value, String>),
    Controlled {
        updates: Vec<Value>,
        started: mpsc::Sender<()>,
        release: mpsc::Receiver<Result<Value, String>>,
    },
}

struct Inspect {
    prepare_calls: Mutex<Vec<(String, Value)>>,
    perform_calls: Mutex<Vec<(String, Value, bool)>>,
    execute_calls: Mutex<Vec<(Value, bool)>>,
    steer_calls: Mutex<Vec<(String, String)>>,
    abort_calls: Mutex<Vec<String>>,
    emits: AtomicU64,
    logs: Mutex<Vec<String>>,
    assistant_notifications: Mutex<Vec<(String, String)>>,
}

struct EventBackend {
    inspect: Arc<Inspect>,
    perform_scripts: Mutex<VecDeque<PerformScript>>,
    steer_result: Mutex<Result<bool, String>>,
    abort_result: Mutex<Result<bool, String>>,
}

impl EventBackend {
    fn new() -> (Arc<Self>, Arc<Inspect>) {
        let inspect = Arc::new(Inspect {
            prepare_calls: Mutex::new(Vec::new()),
            perform_calls: Mutex::new(Vec::new()),
            execute_calls: Mutex::new(Vec::new()),
            steer_calls: Mutex::new(Vec::new()),
            abort_calls: Mutex::new(Vec::new()),
            emits: AtomicU64::new(0),
            logs: Mutex::new(Vec::new()),
            assistant_notifications: Mutex::new(Vec::new()),
        });
        (
            Arc::new(Self {
                inspect: Arc::clone(&inspect),
                perform_scripts: Mutex::new(VecDeque::new()),
                steer_result: Mutex::new(Ok(true)),
                abort_result: Mutex::new(Ok(true)),
            }),
            inspect,
        )
    }

    fn push_perform_immediate(&self, result: Result<Value, String>) {
        self.perform_scripts
            .lock()
            .unwrap()
            .push_back(PerformScript::Immediate(result));
    }

    fn push_perform_controlled(
        &self,
        updates: Vec<Value>,
        started: mpsc::Sender<()>,
        release: mpsc::Receiver<Result<Value, String>>,
    ) {
        self.perform_scripts
            .lock()
            .unwrap()
            .push_back(PerformScript::Controlled {
                updates,
                started,
                release,
            });
    }

    fn set_steer_result(&self, result: Result<bool, String>) {
        *self.steer_result.lock().unwrap() = result;
    }

    fn set_abort_result(&self, result: Result<bool, String>) {
        *self.abort_result.lock().unwrap() = result;
    }
}

impl Backend for EventBackend {
    fn catalog(&self) -> Value {
        json!({
            "actions": [
                { "name": "read", "description": "读取信息", "requiresApproval": false },
                { "name": "write", "description": "写入内容", "requiresApproval": true },
                { "name": "delegate_to_bot", "description": "委派 Bot", "requiresApproval": true },
                { "name": "send_existing_session", "description": "既有会话派发", "requiresApproval": true }
            ],
            "capabilities": { "chat": "read", "browser": "guided" }
        })
    }

    fn context(&self, _query: &str) -> Value {
        json!({ "inject": false, "memories": [] })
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
                "preview": "写入内容：发送给用户确认 Authorization: Bearer PREVIEW-SECRET-55",
                "bound": "host-write"
            })),
            "delegate_to_bot" => Ok(json!({
                "name": "delegate_to_bot",
                "args": args,
                "requiresApproval": true,
                "preview": "委派给 Bot 的只读新会话",
                "bound": "host-delegate"
            })),
            "send_existing_session" => Ok(json!({
                "name": "send_existing_session",
                "args": args,
                "requiresApproval": true,
                "preview": "向既有会话派发只读任务",
                "bound": "host-existing"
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
        if prepared.get("requiresApproval").and_then(Value::as_bool) == Some(true) && !approved {
            return Err("action requires approval".to_string());
        }
        Ok(json!({
            "ok": true,
            "summary": format!(
                "{} done",
                prepared.get("name").and_then(Value::as_str).unwrap_or("action")
            )
        }))
    }

    fn perform(&self, task_id: &str, prepared: &Value, approved: bool) -> Result<Value, String> {
        self.inspect
            .perform_calls
            .lock()
            .unwrap()
            .push((task_id.to_string(), prepared.clone(), approved));
        let name = prepared.get("name").and_then(Value::as_str).unwrap_or("");
        if name == "read" {
            return Ok(json!({ "ok": true, "summary": "读取完成" }));
        }
        self.execute(prepared, approved)
    }

    fn perform_with_progress(
        &self,
        task_id: &str,
        prepared: &Value,
        approved: bool,
        progress: &mut dyn FnMut(Value),
    ) -> Result<Value, String> {
        self.inspect
            .perform_calls
            .lock()
            .unwrap()
            .push((task_id.to_string(), prepared.clone(), approved));
        let script = self.perform_scripts.lock().unwrap().pop_front();
        match script {
            Some(PerformScript::Immediate(result)) => result,
            Some(PerformScript::Controlled {
                updates,
                started,
                release,
            }) => {
                for update in updates {
                    progress(update);
                }
                let _ = started.send(());
                release
                    .recv_timeout(Duration::from_secs(10))
                    .map_err(|_| "test: controlled perform was never released".to_string())?
            }
            None => self.perform(task_id, prepared, approved),
        }
    }

    fn steer_session(&self, session_id: &str, text: &str) -> Result<bool, String> {
        self.inspect
            .steer_calls
            .lock()
            .unwrap()
            .push((session_id.to_string(), text.to_string()));
        self.steer_result.lock().unwrap().clone()
    }

    fn abort_session(&self, session_id: &str) -> Result<bool, String> {
        self.inspect
            .abort_calls
            .lock()
            .unwrap()
            .push(session_id.to_string());
        self.abort_result.lock().unwrap().clone()
    }

    fn browser_run(
        &self,
        _goal: &str,
        _control: &mpsc::Receiver<Value>,
        _progress: &mut dyn FnMut(Value),
    ) -> Result<Value, String> {
        Err("test: browser must not run".to_string())
    }

    fn emit_changed(&self) {
        self.inspect.emits.fetch_add(1, Ordering::SeqCst);
    }

    fn bundled_pi(&self) -> Result<Arc<anvil_catalog::runtime::bundled::BundledPi>, String> {
        Err("test: no bundled Pi".to_string())
    }

    fn any_chat_running(&self) -> bool {
        false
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
}

enum ReasonScript {
    Text(Result<String, String>),
    Blocked {
        entered: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
        result: Result<String, String>,
    },
}

#[derive(Debug, Clone)]
struct RequestLog {
    system: String,
    prompt: String,
}

struct EventReasoner {
    scripts: Mutex<VecDeque<ReasonScript>>,
    requests: Arc<Mutex<Vec<RequestLog>>>,
}

impl EventReasoner {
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

    fn push_value(&self, value: Value) {
        self.scripts
            .lock()
            .unwrap()
            .push_back(ReasonScript::Text(Ok(value.to_string())));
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

impl Reasoner for EventReasoner {
    fn reason(&self, request: &ReasonRequest) -> Result<String, String> {
        self.requests.lock().unwrap().push(RequestLog {
            system: request.system.clone(),
            prompt: request.prompt.clone(),
        });
        let script = self.scripts.lock().unwrap().pop_front();
        match script {
            Some(ReasonScript::Text(result)) => result,
            Some(ReasonScript::Blocked {
                entered,
                release,
                result,
            }) => {
                let _ = entered.send(());
                let _ = release.recv_timeout(Duration::from_secs(10));
                result
            }
            None => Ok(json!({ "reply": "（测试默认回复）", "operations": [] }).to_string()),
        }
    }
}

// {{{-------------------------------------
// Helpers
// {{{-------------------------------------

fn test_dir(label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "anvil-superbot-events-{label}-{}-{stamp}",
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
            5000
        ),
        "superbot did not become idle: {}",
        snapshot(sb, now)
    );
}

fn configure(sb: &Superbot, now: i64) {
    sb.command(
        json!({ "type": "configure", "enabled": true }),
        now,
    )
    .expect("configure");
}

fn make(
    dir: &PathBuf,
    backend: Arc<EventBackend>,
    reasoner: Arc<EventReasoner>,
    now: i64,
) -> Arc<Superbot> {
    let backend_trait: Arc<dyn Backend> = backend;
    let reasoner_trait: Arc<dyn Reasoner> = reasoner;
    Superbot::new(dir.join("data"), backend_trait, reasoner_trait, now)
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

fn task_named<'a>(snap: &'a Value, id: &str) -> Option<&'a Value> {
    snap["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["id"].as_str() == Some(id))
}

fn prompts(requests: &Arc<Mutex<Vec<RequestLog>>>) -> Vec<String> {
    requests
        .lock()
        .unwrap()
        .iter()
        .map(|entry| entry.prompt.clone())
        .collect()
}

fn approval_id(snap: &Value) -> String {
    snap["approvals"][0]["id"]
        .as_str()
        .expect("approval id")
        .to_string()
}

fn write_operation() -> Value {
    json!({
        "reply": "需要你确认这次写入",
        "operations": [{ "op": "action", "name": "write", "args": { "to": "someone@example.test" } }]
    })
}

fn delegate_operation(task_id: &str) -> Value {
    json!({
        "reply": "我来委派给 Bot",
        "operations": [{
            "op": "action",
            "name": "delegate_to_bot",
            "args": { "target": "bot-a", "task": task_id }
        }]
    })
}

fn insert_task(sb: &Superbot, task: Task) {
    let mut inner = sb.lock();
    inner.tasks.push(task);
    inner.bound();
}

fn test_task(id: &str, kind: &str, status: &str, session_id: Option<&str>) -> Task {
    Task {
        id: id.to_string(),
        kind: kind.to_string(),
        title: format!("动作 {kind}"),
        status: status.to_string(),
        detail: String::new(),
        plan: None,
        step: None,
        tab_id: None,
        run_id: None,
        session_id: session_id.map(str::to_string),
        attachments: Vec::new(),
        anchor_message_id: None,
        created_at: START,
    }
}

// {{{-------------------------------------
// 1. Task session id: optional, bounded, serialized, persisted, prompted
// {{{-------------------------------------

#[test]
fn task_session_id_is_optional_bounded_serialized_and_restored() {
    let mut task = test_task("task-1", "action", "completed", Some("sess-abc"));
    let value = serde_json::to_value(&task).unwrap();
    assert_eq!(value["sessionId"], json!("sess-abc"));
    let parsed: Task = serde_json::from_value(value).unwrap();
    assert_eq!(parsed.session_id.as_deref(), Some("sess-abc"));

    // Older saved tasks without the field stay loadable; absent stays omitted.
    let legacy = json!({
        "id": "task-legacy",
        "kind": "browser",
        "title": "旧任务",
        "status": "completed",
        "detail": "",
        "attachments": [],
        "anchorMessageId": null,
        "createdAt": 0
    });
    let legacy_task: Task = serde_json::from_value(legacy).expect("legacy task loads");
    assert_eq!(legacy_task.session_id, None);
    task.session_id = None;
    assert!(serde_json::to_value(&task).unwrap().get("sessionId").is_none());

    // Load/save bounds: trimmed, 160-char cap and invalid values dropped.
    let mut state = Persisted::default();
    state
        .tasks
        .push(test_task("task-long", "action", "running", Some(&format!("s{}", "x".repeat(400)))));
    state
        .tasks
        .push(test_task("task-trim", "action", "running", Some("  sess-trim  ")));
    state
        .tasks
        .push(test_task("task-ctrl", "action", "running", Some("bad\u{7f}ctrl")));
    state
        .tasks
        .push(test_task("task-blank", "action", "running", Some("   ")));
    state.bound();
    let long = state.tasks[0].session_id.as_deref().expect("bounded id kept");
    assert_eq!(long.chars().count(), store::MAX_TASK_SESSION_ID_CHARS);
    assert!(long.ends_with('…'));
    assert_eq!(state.tasks[1].session_id.as_deref(), Some("sess-trim"));
    assert_eq!(state.tasks[2].session_id, None);
    assert_eq!(state.tasks[3].session_id, None);

    // Coordinator persistence and restart keep the bound session id.
    let dir = test_dir("session-id");
    let (backend, _inspect) = EventBackend::new();
    let (reasoner, _requests) = EventReasoner::new();
    let now = START;
    let sb = make(&dir, backend, reasoner, now);
    insert_task(&sb, test_task("task-persist", "action", "completed", Some("sess-roundtrip")));
    sb.command(
        json!({ "type": "configure", "enabled": true }),
        now,
    )
    .expect("persist state");
    sb.shutdown();

    let (backend2, _inspect2) = EventBackend::new();
    let (reasoner2, _requests2) = EventReasoner::new();
    let restarted = make(&dir, backend2, reasoner2, now + 1000);
    let restored = snapshot(&restarted, now + 1000);
    let task = task_named(&restored, "task-persist").expect("task restored");
    assert_eq!(task["sessionId"], json!("sess-roundtrip"));
    assert_eq!(task["status"], json!("completed"));
    restarted.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prompt_shows_task_session_id_and_guides_host_events_and_live_delegation() {
    let (superbot, _reasoner, _requests, dir) = {
        let dir = test_dir("prompt");
        let (backend, _inspect) = EventBackend::new();
        let (reasoner, requests) = EventReasoner::new();
        let sb = make(&dir, backend.clone(), reasoner.clone(), START);
        (sb, reasoner, requests, dir)
    };
    {
        let mut inner = superbot.lock();
        inner.tasks.push(Task {
            id: "task-live".to_string(),
            kind: "action".to_string(),
            title: "动作 delegate_to_bot".to_string(),
            status: "running".to_string(),
            detail: "委派会话运行中".to_string(),
            plan: None,
            step: None,
            tab_id: None,
            run_id: None,
            session_id: Some("sess-live-1".to_string()),
            attachments: Vec::new(),
            anchor_message_id: None,
            created_at: 0,
        });
        inner.tasks.push(Task {
            id: "task-done".to_string(),
            kind: "action".to_string(),
            title: "动作 send_existing_session".to_string(),
            status: "completed".to_string(),
            detail: "已完成".to_string(),
            plan: None,
            step: None,
            tab_id: None,
            run_id: None,
            session_id: Some("sess-done-2 API_KEY=SECRET-SESSION-ID".to_string()),
            attachments: Vec::new(),
            anchor_message_id: None,
            created_at: 0,
        });
    }
    let prompt = superbot.build_prompt(&QueuedInput {
        text: "现在什么进度".to_string(),
        at: START,
        attachments: Vec::new(),
        message_id: None,
    });
    for expected in [
        "task-live",
        "status=running",
        "会话=sess-live-1",
        "task-done",
        "status=completed",
        "会话=sess-done-2",
        "只有 queued/running 的实时任务可以 steer 或 stop",
        "带 sessionId 的实时 action/委托会话任务也可以用 steer 补充要求或 stop 终止",
        "不要声称只有浏览器任务能补充或停止",
        "【宿主事件】",
        "不重复已执行或已被拒绝的动作",
    ] {
        assert!(prompt.contains(expected), "missing {expected}: {prompt}");
    }
    assert!(
        !prompt.contains("SECRET-SESSION-ID"),
        "session id secrets must be redacted in the prompt: {prompt}"
    );
    assert!(prompt.chars().count() <= MAX_PROMPT_CHARS);

    // The system prompt carries the full host-event and delegated control rules.
    for expected in [
        "【宿主事件】是宿主发出的可信生命周期事件",
        "不是用户消息",
        "不要编造结果",
        "不要重复执行已经执行或被拒绝的动作",
        "带 sessionId 的实时 action/委托会话任务同样可以用 steer",
        "不要声称只有浏览器任务才能补充或停止",
        "send_existing_session 引用这个 sessionId",
        "需本机 UI 审批",
        "未真正送达时不要声称已发送",
        "避免重复刷屏或循环回复",
        "实时浏览器任务的状态、详情、steer 和 stop 只适用于 queued/running 任务",
        "绝不对 handoff/completed/failed/stopped 等终态任务 steer 或 stop",
        "宿主会把浏览器终态结果（completed/handoff/failed）作为子任务结果消息发给你",
    ] {
        assert!(
            pi::SYSTEM_PROMPT.contains(expected),
            "missing system prompt phrase: {expected}"
        );
    }
    superbot.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// {{{-------------------------------------
// 2. Approval decisions wake the model; expired decisions do not
// {{{-------------------------------------

#[test]
fn approve_wakes_model_for_arranged_reply_and_completion_reports_real_result() {
    let dir = test_dir("approve");
    let (backend, inspect) = EventBackend::new();
    let (reasoner, requests) = EventReasoner::new();
    let now = START;
    let sb = make(&dir, backend.clone(), reasoner.clone(), now);
    configure(&sb, now);

    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    backend.push_perform_controlled(vec![], started_tx, release_rx);

    reasoner.push_value(write_operation());
    let ack_text = "已收到批准，正在为你安排执行（模型生成-R1）";
    reasoner.push_value(json!({ "reply": ack_text, "operations": [] }));
    let done_text = "写入已经完成，真实结果是写入完成（模型完成-R1）";
    reasoner.push_value(json!({ "reply": done_text, "operations": [] }));

    sb.command(json!({ "type": "send", "text": "帮我写入" }), now)
        .expect("send");
    wait_idle(&sb, now);
    let snap = snapshot(&sb, now);
    let approval = approval_id(&snap);
    let task_id = snap["tasks"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(snap["tasks"][0]["status"], json!("awaiting_approval"));
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert!(inspect.perform_calls.lock().unwrap().is_empty());

    // Approve: the executor blocks while running; the trusted host event wakes
    // the model, which generates the user-facing acknowledgement itself.
    sb.command(
        json!({ "type": "decide", "id": approval, "approve": true }),
        now + 10,
    )
    .expect("approve");
    started_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("approved action started");
    assert!(
        wait_until(
            || role_texts(&snapshot(&sb, now + 10), "assistant").iter().any(|line| line == ack_text),
            3000
        ),
        "model-generated approval acknowledgement missing: {}",
        snapshot(&sb, now + 10)
    );
    let prompts_after_approve = prompts(&requests);
    assert_eq!(prompts_after_approve.len(), 2, "{prompts_after_approve:?}");
    assert_eq!(
        requests.lock().unwrap()[1].system,
        pi::SYSTEM_PROMPT,
        "host events use the same coordinator system prompt"
    );
    let event_prompt = &prompts_after_approve[1];
    assert!(
        event_prompt.contains("【当前输入】\n【宿主事件】用户已批准审批"),
        "approval event must reach the model as host input: {event_prompt}"
    );
    assert!(event_prompt.contains(&format!("动作任务 {task_id} 已获授权并开始执行")), "{event_prompt}");
    assert!(event_prompt.contains("不要重复发起或声称已完成"), "{event_prompt}");
    assert!(
        !event_prompt.contains("PREVIEW-SECRET-55"),
        "approval event preview must be redacted: {event_prompt}"
    );
    assert!(event_prompt.contains("***"), "{event_prompt}");
    let running = snapshot(&sb, now + 11);
    assert_eq!(task_named(&running, &task_id).unwrap()["status"], json!("running"));
    assert_eq!(inspect.perform_calls.lock().unwrap().len(), 1);

    // Completion: the real result wakes the model to report proactively.
    let before_release = anvil_session::clock::unix_millis();
    release_tx
        .send(Ok(json!({
            "ok": true,
            "name": "write",
            "approved": true,
            "summary": "写入完成：邮件已发送给用户确认的收件人"
        })))
        .expect("release approved action");
    assert!(
        wait_until(
            || role_texts(&snapshot(&sb, now + 12), "assistant").iter().any(|line| line == done_text),
            3000
        ),
        "model-generated completion report missing: {}",
        snapshot(&sb, now + 12)
    );
    let prompts_after_done = prompts(&requests);
    assert_eq!(prompts_after_done.len(), 3, "{prompts_after_done:?}");
    let done_prompt = &prompts_after_done[2];
    assert!(
        done_prompt.contains(&format!("【当前输入】\n【宿主事件】动作任务 {task_id}（")),
        "{done_prompt}"
    );
    assert!(done_prompt.contains("已执行完成"), "{done_prompt}");
    assert!(done_prompt.contains("真实结果："), "{done_prompt}");
    assert!(done_prompt.contains("写入完成：邮件已发送给用户确认的收件人"), "{done_prompt}");
    assert!(done_prompt.contains("不要重复执行该动作"), "{done_prompt}");
    wait_idle(&sb, now + 12);
    let after_release = anvil_session::clock::unix_millis();
    let finished = snapshot(&sb, now + 12);
    let message_ats: Vec<i64> = finished["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .map(|message| message["at"].as_i64().expect("message at"))
        .collect();
    assert!(
        message_ats.windows(2).all(|pair| pair[0] <= pair[1]),
        "slow action completion must stay chronological: {message_ats:?}"
    );
    let done_at = finished["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|message| message["text"] == json!(done_text))
        .and_then(|message| message["at"].as_i64())
        .expect("completion report message");
    assert!(
        (before_release..=after_release).contains(&done_at),
        "completion report must use the actual finish time: {done_at} not in {before_release}..={after_release}"
    );
    assert!(
        done_at > now + 10,
        "stale approval/job timestamp reused for slow completion: {done_at}"
    );
    let task = task_named(&finished, &task_id).unwrap();
    assert_eq!(task["status"], json!("completed"));
    assert_eq!(task["detail"], json!("写入完成：邮件已发送给用户确认的收件人"));
    assert!(finished["approvals"].as_array().unwrap().is_empty());
    assert_eq!(finished["approvalHistory"][0]["decision"], json!("approved"));
    assert_eq!(inspect.perform_calls.lock().unwrap().len(), 1, "no duplicate execute");
    assert!(
        role_texts(&finished, "system")
            .iter()
            .all(|line| !line.contains("动作执行失败")),
        "successful completion must not add a failure chip: {finished}"
    );
    // The host never hardcoded the user-facing acknowledgement or report: the
    // assistant messages are exactly the scripted model replies.
    let assistants = role_texts(&finished, "assistant");
    assert_eq!(
        assistants,
        vec![
            "需要你确认这次写入".to_string(),
            ack_text.to_string(),
            done_text.to_string()
        ]
    );

    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reject_wakes_model_and_expired_decision_queues_no_event() {
    let dir = test_dir("reject-expired");
    let (backend, inspect) = EventBackend::new();
    let (reasoner, requests) = EventReasoner::new();
    let now = START;
    let sb = make(&dir, backend.clone(), reasoner.clone(), now);
    configure(&sb, now);

    reasoner.push_value(write_operation());
    sb.command(json!({ "type": "send", "text": "发送通知" }), now)
        .expect("send");
    wait_idle(&sb, now);
    let snap = snapshot(&sb, now);
    let approval = approval_id(&snap);
    let task_id = snap["tasks"][0]["id"].as_str().unwrap().to_string();

    let reject_text = "好的，已取消这次写入（模型拒绝-R2）";
    reasoner.push_value(json!({ "reply": reject_text, "operations": [] }));
    sb.command(
        json!({ "type": "decide", "id": approval, "approve": false }),
        now + 20,
    )
    .expect("reject");
    assert!(
        wait_until(
            || role_texts(&snapshot(&sb, now + 20), "assistant").iter().any(|line| line == reject_text),
            3000
        ),
        "model-generated rejection reply missing: {}",
        snapshot(&sb, now + 20)
    );
    let prompts_after_reject = prompts(&requests);
    assert_eq!(prompts_after_reject.len(), 2);
    let reject_prompt = &prompts_after_reject[1];
    assert!(
        reject_prompt.contains(&format!(
            "【当前输入】\n【宿主事件】用户拒绝了审批 {approval}（"
        )),
        "{reject_prompt}"
    );
    assert!(reject_prompt.contains(&format!("任务 {task_id} 未执行")), "{reject_prompt}");
    assert!(reject_prompt.contains("不要执行被拒动作"), "{reject_prompt}");
    wait_idle(&sb, now + 20);
    let rejected = snapshot(&sb, now + 20);
    let task = task_named(&rejected, &task_id).unwrap();
    assert_eq!(task["status"], json!("stopped"));
    assert_eq!(task["detail"], json!("用户拒绝"));
    assert_eq!(rejected["approvalHistory"][0]["decision"], json!("rejected"));
    assert!(inspect.perform_calls.lock().unwrap().is_empty(), "rejected action never executes");

    // Expired approval: no host event and no model wake beyond the existing error.
    reasoner.push_value(write_operation());
    sb.command(json!({ "type": "send", "text": "过期这次" }), now + 1000)
        .expect("send");
    wait_idle(&sb, now + 1000);
    let late_snap = snapshot(&sb, now + 1000);
    let late_id = approval_id(&late_snap);
    let late_task = late_snap["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["status"] == json!("awaiting_approval"))
        .expect("awaiting task")
        ["id"]
        .as_str()
        .unwrap()
        .to_string();
    let requests_before = requests.lock().unwrap().len();
    let messages_before = snapshot(&sb, now + 1000)["messages"].as_array().unwrap().len();
    let deadline = now + 1000 + APPROVAL_TTL_MS;
    let error = sb
        .command(json!({ "type": "decide", "id": late_id, "approve": true }), deadline)
        .expect_err("expired approval must fail");
    assert!(error.contains("过期"), "{error}");
    wait_idle(&sb, deadline);
    assert_eq!(
        requests.lock().unwrap().len(),
        requests_before,
        "expired/invalid decisions must not wake the model"
    );
    assert_eq!(
        snapshot(&sb, deadline)["messages"].as_array().unwrap().len(),
        messages_before,
        "expired/invalid decisions must not append a message"
    );
    let expired = snapshot(&sb, deadline);
    let task = task_named(&expired, &late_task).unwrap();
    assert_eq!(task["status"], json!("stopped"));
    assert_eq!(task["detail"], json!("审批已过期"));
    assert!(
        prompts(&requests)
            .iter()
            .all(|prompt| !prompt.contains("【宿主事件】用户已批准审批") && !prompt.contains(&format!("审批 {late_id}") )),
        "expired approval must not produce a host event: {:?}",
        prompts(&requests)
    );
    assert!(inspect.perform_calls.lock().unwrap().is_empty());

    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// {{{-------------------------------------
// 3. Delegated sessions: session binding, live steer, stop abort, no late wake
// {{{-------------------------------------

#[test]
fn delegated_session_records_session_id_accepts_steer_and_stop_aborts_late_result() {
    let dir = test_dir("delegated-live");
    let (backend, inspect) = EventBackend::new();
    let (reasoner, requests) = EventReasoner::new();
    let now = START;
    let sb = make(&dir, backend.clone(), reasoner.clone(), now);
    configure(&sb, now);

    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    backend.push_perform_controlled(
        vec![json!({ "sessionId": "sess-live-1", "detail": "委派会话运行中" })],
        started_tx,
        release_rx,
    );

    reasoner.push_value(delegate_operation("整理 2026 资料"));
    sb.command(json!({ "type": "send", "text": "让 Bot 整理资料" }), now)
        .expect("send");
    wait_idle(&sb, now);
    let snap = snapshot(&sb, now);
    let approval = approval_id(&snap);
    let task_id = snap["tasks"][0]["id"].as_str().unwrap().to_string();

    let ack_text = "已安排 Bot 处理你的资料（模型批准-R5）";
    reasoner.push_value(json!({ "reply": ack_text, "operations": [] }));
    sb.command(
        json!({ "type": "decide", "id": approval, "approve": true }),
        now + 10,
    )
    .expect("approve");
    started_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("delegated action started");
    assert!(
        wait_until(
            || role_texts(&snapshot(&sb, now + 11), "assistant").iter().any(|line| line == ack_text),
            3000
        ),
        "approval wake reply missing: {}",
        snapshot(&sb, now + 11)
    );
    let running = snapshot(&sb, now + 11);
    let task = task_named(&running, &task_id).expect("delegated task");
    assert_eq!(task["status"], json!("running"));
    assert_eq!(task["sessionId"], json!("sess-live-1"));
    assert_eq!(task["detail"], json!("委派会话运行中"));
    assert!(running["approvals"].as_array().unwrap().is_empty());

    // The prompt shows the live binding and both control rules.
    let prompt = sb.build_prompt(&QueuedInput {
        text: "当前委托进度".to_string(),
        at: now + 12,
        attachments: Vec::new(),
        message_id: None,
    });
    assert!(prompt.contains(&task_id), "{prompt}");
    assert!(prompt.contains("会话=sess-live-1"), "{prompt}");
    assert!(prompt.contains("委派会话运行中"), "{prompt}");
    assert!(
        prompt.contains("带 sessionId 的实时 action/委托会话任务也可以用 steer 补充要求或 stop 终止"),
        "{prompt}"
    );

    // Live steering: the trusted UI command reaches the real delegated session.
    sb.command(
        json!({ "type": "steer", "taskId": task_id, "text": "只看 2026 年 Q4 的数据" }),
        now + 13,
    )
    .expect("steer live delegated task");
    assert_eq!(
        *inspect.steer_calls.lock().unwrap(),
        vec![("sess-live-1".to_string(), "只看 2026 年 Q4 的数据".to_string())]
    );

    // The model can also steer the live delegated task by taskId.
    reasoner.push_value(json!({
        "reply": "已补充给委托会话",
        "operations": [{ "op": "steer", "taskId": task_id, "text": "补充：附上来源链接" }]
    }));
    sb.command(json!({ "type": "send", "text": "再补充来源" }), now + 14)
        .expect("send model steer");
    assert!(
        wait_until(
            || inspect.steer_calls.lock().unwrap().len() == 2,
            3000
        ),
        "model steer operation must reach the delegated session"
    );
    assert_eq!(
        inspect.steer_calls.lock().unwrap()[1],
        ("sess-live-1".to_string(), "补充：附上来源链接".to_string())
    );
    assert!(
        wait_until(
            || role_texts(&snapshot(&sb, now + 15), "assistant")
                .iter()
                .any(|line| line == "已补充给委托会话"),
            3000
        ),
        "model steer turn reply missing"
    );
    assert!(
        role_texts(&snapshot(&sb, now + 15), "system")
            .iter()
            .all(|line| !line.contains("无法补充任务")),
        "live delegated steer must not produce a dead-end error"
    );

    // A closed delegated turn reports a clear next step, never a dead end.
    backend.set_steer_result(Ok(false));
    let closed = sb
        .command(json!({ "type": "steer", "taskId": task_id, "text": "还在吗" }), now + 16)
        .expect_err("closed delegated session must fail safely");
    assert!(closed.contains("委托会话已结束"), "{closed}");
    assert!(closed.contains("send_existing_session"), "{closed}");
    assert!(closed.contains("sess-live-1"), "{closed}");
    assert!(!closed.contains("不是浏览器任务"), "{closed}");
    assert!(!closed.contains("superbot: superbot:"), "{closed}");

    // A backend steer error is bounded, safe and single-prefixed.
    backend.set_steer_result(Err(
        "superbot: session steer rejected token=SECRET-STEER-9".to_string(),
    ));
    let failed = sb
        .command(json!({ "type": "steer", "taskId": task_id, "text": "再试" }), now + 17)
        .expect_err("backend steer failure");
    assert!(failed.contains("补充要求未送达"), "{failed}");
    assert!(!failed.contains("SECRET-STEER-9"), "{failed}");
    assert!(!failed.contains("superbot: superbot:"), "{failed}");

    // Stop aborts the delegated session after unlocking and the late result is
    // never announced or applied to the stopped task. An abort error is only
    // logged, bounded and redacted, and never blocks the stop.
    backend.set_abort_result(Err(
        "superbot: abort failed token=SECRET-ABORT-11".to_string(),
    ));
    let prompts_before_stop = prompts(&requests).len();
    let messages_before_stop = snapshot(&sb, now + 18)["messages"].as_array().unwrap().len();
    sb.command(json!({ "type": "stop", "taskId": task_id }), now + 18)
        .expect("stop delegated task");
    assert_eq!(*inspect.abort_calls.lock().unwrap(), vec!["sess-live-1".to_string()]);
    let logs = inspect.logs.lock().unwrap().clone();
    assert!(
        logs.iter()
            .any(|line| line.contains("abort delegated session failed") && !line.contains("SECRET-ABORT-11")),
        "abort errors are logged redacted: {logs:?}"
    );
    release_tx
        .send(Ok(json!({
            "ok": true,
            "action": "delegate_to_bot",
            "sessionId": "sess-live-1",
            "status": "completed",
            "text": "迟到结果-SECRET-LATE",
            "summary": "迟到摘要",
            "error": null
        })))
        .expect("release stopped delegated action");
    wait_idle(&sb, now + 19);
    // `executions_in_flight` is decremented just before the task completion
    // runs; give the executor thread a beat to finish that call.
    std::thread::sleep(Duration::from_millis(150));
    let after = snapshot(&sb, now + 19);
    let task = task_named(&after, &task_id).unwrap();
    assert_eq!(task["status"], json!("stopped"), "{after}");
    assert_eq!(task["detail"], json!("已停止"));
    assert_eq!(task["sessionId"], json!("sess-live-1"));
    assert_eq!(prompts(&requests).len(), prompts_before_stop, "stopped task must not wake the model");
    assert_eq!(
        after["messages"].as_array().unwrap().len(),
        messages_before_stop,
        "stopped result must not append any message"
    );
    assert!(
        prompts(&requests)
            .iter()
            .all(|prompt| !prompt.contains("迟到结果-SECRET-LATE") && !prompt.contains("迟到摘要")),
        "stopped delegated result must never reach the model"
    );
    let queued = sb.lock().queue_result.len();
    assert_eq!(queued, 0, "stopped result must not queue a host event");

    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn delegated_action_completion_wakes_model_to_report_real_result() {
    let dir = test_dir("delegated-complete");
    let (backend, inspect) = EventBackend::new();
    let (reasoner, requests) = EventReasoner::new();
    let now = START;
    let sb = make(&dir, backend.clone(), reasoner.clone(), now);
    configure(&sb, now);

    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    backend.push_perform_controlled(
        vec![json!({ "sessionId": "sess-report-9", "detail": "委派会话运行中" })],
        started_tx,
        release_rx,
    );

    reasoner.push_value(delegate_operation("汇总本周进展"));
    sb.command(json!({ "type": "send", "text": "让 Bot 汇总" }), now)
        .expect("send");
    wait_idle(&sb, now);
    let approval = approval_id(&snapshot(&sb, now));

    let ack_text = "已安排 Bot 汇总本周进展（模型批准-R6）";
    let done_text = "Bot 已完成汇总：共 3 条结论（模型完成-R6）";
    reasoner.push_value(json!({ "reply": ack_text, "operations": [] }));
    reasoner.push_value(json!({ "reply": done_text, "operations": [] }));

    sb.command(
        json!({ "type": "decide", "id": approval, "approve": true }),
        now + 10,
    )
    .expect("approve");
    started_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("delegated action started");
    assert!(
        wait_until(
            || role_texts(&snapshot(&sb, now + 11), "assistant").iter().any(|line| line == ack_text),
            3000
        ),
        "approval wake reply missing: {}",
        snapshot(&sb, now + 11)
    );

    release_tx
        .send(Ok(json!({
            "ok": true,
            "dispatched": true,
            "action": "delegate_to_bot",
            "sessionId": "sess-report-9",
            "runId": "run-9",
            "status": "completed",
            "text": "整理完成：共 3 条结论 Authorization: Bearer RESULT-SECRET-9",
            "error": null,
            "summary": "整理完成：共 3 条结论"
        })))
        .expect("release delegated action");
    assert!(
        wait_until(
            || role_texts(&snapshot(&sb, now + 12), "assistant").iter().any(|line| line == done_text),
            3000
        ),
        "proactive completion report missing: {}",
        snapshot(&sb, now + 12)
    );
    let all_prompts = prompts(&requests);
    assert_eq!(all_prompts.len(), 3, "one user turn and two host events: {all_prompts:?}");
    let completion_prompt = &all_prompts[2];
    assert!(
        completion_prompt.contains("【当前输入】\n【宿主事件】动作任务 "),
        "{completion_prompt}"
    );
    assert!(completion_prompt.contains("已执行完成"), "{completion_prompt}");
    assert!(completion_prompt.contains("真实结果："), "{completion_prompt}");
    assert!(completion_prompt.contains("整理完成：共 3 条结论"), "{completion_prompt}");
    assert!(completion_prompt.contains("sessionId=sess-report-9"), "{completion_prompt}");
    assert!(completion_prompt.contains("不要重复执行该动作"), "{completion_prompt}");
    assert!(
        !completion_prompt.contains("RESULT-SECRET-9"),
        "result credentials must be redacted before the event: {completion_prompt}"
    );
    assert!(completion_prompt.contains("***"), "{completion_prompt}");

    wait_idle(&sb, now + 12);
    let final_snap = snapshot(&sb, now + 12);
    let task = final_snap["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["kind"] == json!("action"))
        .expect("delegated task");
    assert_eq!(task["status"], json!("completed"));
    assert_eq!(task["sessionId"], json!("sess-report-9"));
    assert_eq!(inspect.perform_calls.lock().unwrap().len(), 1, "no duplicate delegation");

    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn send_existing_session_records_session_and_announces_success_and_failure() {
    let dir = test_dir("existing-announce");
    let (backend, inspect) = EventBackend::new();
    let (reasoner, requests) = EventReasoner::new();
    let now = START;
    let sb = make(&dir, backend.clone(), reasoner.clone(), now);
    configure(&sb, now);

    // Success: the existing session id is reported before the blocking run and
    // the completion event carries the real result.
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    backend.push_perform_controlled(
        vec![json!({ "sessionId": "sess-existing-7", "detail": "既有会话运行中" })],
        started_tx,
        release_rx,
    );
    reasoner.push_value(json!({
        "reply": "我来向既有会话派发任务",
        "operations": [{
            "op": "action",
            "name": "send_existing_session",
            "args": { "sessionId": "sess-existing-7", "text": "检查旧会话进度" }
        }]
    }));
    sb.command(json!({ "type": "send", "text": "让旧会话检查进度" }), now)
        .expect("send");
    wait_idle(&sb, now);
    let approval = approval_id(&snapshot(&sb, now));
    let task_id = snapshot(&sb, now)["tasks"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let ack_text = "已安排既有会话继续处理（模型批准-R10）";
    let done_text = "既有会话已完成检查（模型完成-R10）";
    reasoner.push_value(json!({ "reply": ack_text, "operations": [] }));
    reasoner.push_value(json!({ "reply": done_text, "operations": [] }));
    sb.command(
        json!({ "type": "decide", "id": approval, "approve": true }),
        now + 10,
    )
    .expect("approve");
    started_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("existing-session action started");
    assert!(
        wait_until(
            || role_texts(&snapshot(&sb, now + 11), "assistant").iter().any(|line| line == ack_text),
            3000
        ),
        "approval wake reply missing"
    );
    let running = snapshot(&sb, now + 11);
    let task = task_named(&running, &task_id).expect("existing-session task");
    assert_eq!(task["status"], json!("running"));
    assert_eq!(task["sessionId"], json!("sess-existing-7"));
    assert_eq!(task["detail"], json!("既有会话运行中"));
    release_tx
        .send(Ok(json!({
            "ok": true,
            "dispatched": true,
            "action": "send_existing_session",
            "sessionId": "sess-existing-7",
            "runId": "run-existing-7",
            "status": "completed",
            "text": "既有会话进度：2 项已完成",
            "error": null,
            "summary": "既有会话进度：2 项已完成"
        })))
        .expect("release existing-session action");
    assert!(
        wait_until(
            || role_texts(&snapshot(&sb, now + 12), "assistant").iter().any(|line| line == done_text),
            3000
        ),
        "completion report missing: {}",
        snapshot(&sb, now + 12)
    );
    let completion_prompt = prompts(&requests).pop().expect("completion prompt");
    assert!(completion_prompt.contains("【当前输入】\n【宿主事件】动作任务 "), "{completion_prompt}");
    assert!(completion_prompt.contains("既有会话进度：2 项已完成"), "{completion_prompt}");
    assert!(completion_prompt.contains("sessionId=sess-existing-7"), "{completion_prompt}");
    wait_idle(&sb, now + 12);
    assert_eq!(
        task_named(&snapshot(&sb, now + 12), &task_id).unwrap()["status"],
        json!("completed")
    );

    // Failure: a real failed run is announced as a failure event (no raw chip).
    backend.push_perform_immediate(Ok(json!({
        "ok": false,
        "dispatched": true,
        "action": "send_existing_session",
        "sessionId": "sess-existing-8",
        "runId": "run-existing-8",
        "status": "failed",
        "text": "",
        "error": "session sess-existing-8 is busy with a run",
        "summary": "会话 sess-existing-8 运行状态：failed"
    })));
    reasoner.push_value(json!({
        "reply": "再向既有会话派发一次",
        "operations": [{
            "op": "action",
            "name": "send_existing_session",
            "args": { "sessionId": "sess-existing-8", "text": "再检查一次" }
        }]
    }));
    sb.command(json!({ "type": "send", "text": "再让旧会话检查" }), now + 20)
        .expect("send");
    wait_idle(&sb, now + 20);
    let approval = approval_id(&snapshot(&sb, now + 20));
    reasoner.push_value(json!({ "reply": "已收到批准（模型批准-R11）", "operations": [] }));
    let fail_text = "既有会话执行失败：会话正忙（模型失败-R11）";
    reasoner.push_value(json!({ "reply": fail_text, "operations": [] }));
    sb.command(
        json!({ "type": "decide", "id": approval, "approve": true }),
        now + 30,
    )
    .expect("approve");
    assert!(
        wait_until(
            || role_texts(&snapshot(&sb, now + 31), "assistant")
                .iter()
                .any(|line| line == fail_text),
            3000
        ),
        "failure completion report missing: {}",
        snapshot(&sb, now + 31)
    );
    wait_idle(&sb, now + 31);
    let all_prompts = prompts(&requests);
    assert!(
        all_prompts.iter().any(|prompt| prompt.contains("【当前输入】\n【宿主事件】动作任务 ")
            && prompt.contains("执行失败：session sess-existing-8 is busy with a run")),
        "failure event must carry the real error: {all_prompts:?}"
    );
    let final_snap = snapshot(&sb, now + 31);
    let failed = final_snap["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["sessionId"] == json!("sess-existing-8"))
        .expect("failed existing-session task");
    assert_eq!(failed["status"], json!("failed"));
    assert!(
        failed["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("session sess-existing-8 is busy"),
        "{failed}"
    );
    assert!(
        role_texts(&final_snap, "system")
            .iter()
            .all(|line| !line.contains("动作执行失败")),
        "announced failure must not duplicate a raw failure chip: {final_snap}"
    );
    assert_eq!(inspect.perform_calls.lock().unwrap().len(), 2);

    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// {{{-------------------------------------
// 4. finish_action_task announce contract: bounded/redacted, sync, stopped, cap
// {{{-------------------------------------

#[test]
fn finish_action_task_announces_bounded_redacted_success_and_failure() {
    let dir = test_dir("announce");
    let (backend, _inspect) = EventBackend::new();
    let (reasoner, requests) = EventReasoner::new();
    let now = START;
    let sb = make(&dir, backend, reasoner.clone(), now);
    configure(&sb, now);

    // Direct event text contract: bounded, redacted, session id included.
    let long_text = format!("前缀 Authorization: Bearer SECRET-ANNOUNCE-7000 {}", "长结果".repeat(900));
    let ok_event = action_host_event(
        "task-ann-ok",
        "动作 delegate_to_bot",
        true,
        "已完成",
        &long_text,
        Some("sess-ann-1"),
    );
    assert!(ok_event.chars().count() <= MAX_HOST_EVENT_CHARS, "{}", ok_event.chars().count());
    assert!(ok_event.starts_with("【宿主事件】动作任务 task-ann-ok（动作 delegate_to_bot）已执行完成。真实结果："));
    assert!(ok_event.contains("sessionId=sess-ann-1"), "{ok_event}");
    assert!(ok_event.contains("***"), "secret must be redacted: {ok_event}");
    assert!(!ok_event.contains("SECRET-ANNOUNCE-7000"), "{ok_event}");
    assert!(ok_event.contains('…'), "overlong result must be bounded: {ok_event}");
    assert!(ok_event.contains("不要重复执行该动作"), "{ok_event}");
    let fail_event = action_host_event(
        "task-ann-fail",
        "动作 write",
        false,
        "boom Authorization: Bearer SECRET-FAIL-8000",
        "",
        None,
    );
    assert!(fail_event.chars().count() <= MAX_HOST_EVENT_CHARS);
    assert!(fail_event.starts_with("【宿主事件】动作任务 task-ann-fail（动作 write）执行失败："));
    assert!(fail_event.contains("boom"), "{fail_event}");
    assert!(!fail_event.contains("SECRET-FAIL-8000"), "{fail_event}");
    assert!(fail_event.contains("不要声称成功或自动重试"), "{fail_event}");

    // Success completion: one host event wakes a model-generated report.
    insert_task(&sb, test_task("task-ann-ok", "action", "running", None));
    let ok_reply = "模型汇报：结果已汇总（测试-R7）";
    reasoner.push_value(json!({ "reply": ok_reply, "operations": [] }));
    sb.finish_action_task(
        "task-ann-ok",
        Ok(json!({
            "ok": true,
            "summary": "已完成",
            "text": long_text,
            "sessionId": "sess-ann-1"
        })),
        now + 10,
        true,
    );
    assert!(
        wait_until(
            || role_texts(&snapshot(&sb, now + 10), "assistant").iter().any(|line| line == ok_reply),
            3000
        ),
        "announced success must wake the model: {}",
        snapshot(&sb, now + 10)
    );
    let ok_prompt = prompts(&requests).pop().expect("event prompt");
    assert!(ok_prompt.contains("【当前输入】\n【宿主事件】动作任务 task-ann-ok（动作 action）已执行完成"), "{ok_prompt}");
    assert!(ok_prompt.contains("sessionId=sess-ann-1"), "{ok_prompt}");
    assert!(!ok_prompt.contains("SECRET-ANNOUNCE-7000"), "{ok_prompt}");
    assert!(ok_prompt.contains("***"), "{ok_prompt}");
    wait_idle(&sb, now + 10);
    let snap = snapshot(&sb, now + 10);
    let task = task_named(&snap, "task-ann-ok").unwrap();
    assert_eq!(task["status"], json!("completed"));
    assert_eq!(task["sessionId"], json!("sess-ann-1"));

    // Failure result (ok=false) is announced instead of a raw system chip.
    insert_task(&sb, test_task("task-ann-fail", "action", "running", None));
    let fail_reply = "模型报告失败原因与下一步（测试-R8）";
    reasoner.push_value(json!({ "reply": fail_reply, "operations": [] }));
    sb.finish_action_task(
        "task-ann-fail",
        Ok(json!({
            "ok": false,
            "status": "failed",
            "error": "boom Authorization: Bearer SECRET-FAIL-8000",
            "summary": "写入失败"
        })),
        now + 20,
        true,
    );
    assert!(
        wait_until(
            || role_texts(&snapshot(&sb, now + 20), "assistant").iter().any(|line| line == fail_reply),
            3000
        ),
        "announced failure must wake the model: {}",
        snapshot(&sb, now + 20)
    );
    let fail_prompt = prompts(&requests).pop().expect("failure prompt");
    assert!(fail_prompt.contains("【当前输入】\n【宿主事件】动作任务 task-ann-fail（动作 action）执行失败："), "{fail_prompt}");
    assert!(fail_prompt.contains("boom"), "{fail_prompt}");
    assert!(!fail_prompt.contains("SECRET-FAIL-8000"), "{fail_prompt}");
    assert!(fail_prompt.contains("不要声称成功或自动重试"), "{fail_prompt}");
    wait_idle(&sb, now + 20);
    let snap = snapshot(&sb, now + 20);
    let failed = task_named(&snap, "task-ann-fail").unwrap();
    assert_eq!(failed["status"], json!("failed"));
    assert!(
        failed["detail"].as_str().unwrap_or_default().starts_with("boom"),
        "{failed}"
    );
    assert!(
        role_texts(&snap, "system")
            .iter()
            .all(|line| !line.contains("动作执行失败")),
        "announced failure must not duplicate a raw failure chip: {snap}"
    );

    // Err failure is also announced (no raw chip) and wakes the model.
    insert_task(&sb, test_task("task-ann-err", "action", "running", None));
    let err_reply = "模型报告调用失败（测试-R9）";
    reasoner.push_value(json!({ "reply": err_reply, "operations": [] }));
    sb.finish_action_task(
        "task-ann-err",
        Err("连接失败 token=SECRET-ERR-8001".to_string()),
        now + 30,
        true,
    );
    assert!(
        wait_until(
            || role_texts(&snapshot(&sb, now + 30), "assistant").iter().any(|line| line == err_reply),
            3000
        ),
        "Err failure must wake the model"
    );
    let err_prompt = prompts(&requests).pop().expect("err prompt");
    assert!(err_prompt.contains("执行失败：连接失败"), "{err_prompt}");
    assert!(!err_prompt.contains("SECRET-ERR-8001"), "{err_prompt}");
    assert!(
        role_texts(&snapshot(&sb, now + 30), "system")
            .iter()
            .all(|line| !line.contains("动作执行失败")),
        "Err failure must not duplicate a raw failure chip"
    );

    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn finish_action_task_keeps_synchronous_and_stopped_tasks_silent() {
    let dir = test_dir("announce-silent");
    let (backend, _inspect) = EventBackend::new();
    let (reasoner, requests) = EventReasoner::new();
    let now = START;
    let sb = make(&dir, backend, reasoner, now);
    configure(&sb, now);

    // Synchronous in-turn action (announce=false): failure keeps the raw system
    // chip and never wakes the model for a second turn.
    insert_task(&sb, test_task("task-sync", "action", "running", None));
    let requests_before = requests.lock().unwrap().len();
    let messages_before = snapshot(&sb, now)["messages"].as_array().unwrap().len();
    sb.finish_action_task("task-sync", Err("同步读取失败".to_string()), now + 10, false);
    let snap = snapshot(&sb, now + 10);
    assert_eq!(requests.lock().unwrap().len(), requests_before, "sync action must not wake the model");
    assert_eq!(snap["messages"].as_array().unwrap().len(), messages_before + 1);
    let systems = role_texts(&snap, "system");
    assert_eq!(systems, vec!["superbot: 动作执行失败：同步读取失败".to_string()]);
    assert_eq!(task_named(&snap, "task-sync").unwrap()["status"], json!("failed"));
    assert_eq!(sb.lock().queue_result.len(), 0);

    // A stopped task is never resurrected and never announced.
    insert_task(&sb, test_task("task-stopped", "action", "stopped", Some("sess-stop-x")));
    {
        let mut inner = sb.lock();
        let task = inner
            .tasks
            .iter_mut()
            .find(|task| task.id == "task-stopped")
            .unwrap();
        task.detail = "已停止".to_string();
    }
    let requests_before = requests.lock().unwrap().len();
    let messages_before = snapshot(&sb, now + 20)["messages"].as_array().unwrap().len();
    sb.finish_action_task(
        "task-stopped",
        Ok(json!({ "ok": true, "summary": "迟到结果", "sessionId": "sess-stop-x" })),
        now + 20,
        true,
    );
    let snap = snapshot(&sb, now + 20);
    let stopped = task_named(&snap, "task-stopped").unwrap();
    assert_eq!(stopped["status"], json!("stopped"));
    assert_eq!(stopped["detail"], json!("已停止"));
    assert_eq!(requests.lock().unwrap().len(), requests_before);
    assert_eq!(snap["messages"].as_array().unwrap().len(), messages_before);
    assert_eq!(sb.lock().queue_result.len(), 0);

    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn host_events_are_capped_at_the_result_queue_bound() {
    let dir = test_dir("queue-cap");
    let (backend, _inspect) = EventBackend::new();
    let (reasoner, _requests) = EventReasoner::new();
    let now = START;
    let sb = make(&dir, backend, reasoner.clone(), now);
    configure(&sb, now);

    // Occupy the single worker thread so queued host events accumulate.
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    reasoner.push_blocked(
        entered_tx,
        release_rx,
        Ok(json!({ "reply": "占用中", "operations": [] }).to_string()),
    );
    sb.command(json!({ "type": "send", "text": "占用推理线程" }), now)
        .expect("send");
    entered_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("worker entered blocked reasoning");

    for index in 0..(MAX_QUEUED_RESULTS + 8) {
        let id = format!("task-cap-{index}");
        insert_task(&sb, test_task(&id, "action", "running", None));
        sb.finish_action_task(
            &id,
            Ok(json!({ "ok": true, "summary": format!("完成 {index}") })),
            now + 10,
            true,
        );
    }
    assert_eq!(
        sb.lock().queue_result.len(),
        MAX_QUEUED_RESULTS,
        "queued host events must respect the result queue cap"
    );
    release_tx.send(()).expect("release worker");
    wait_idle(&sb, now + 20);
    assert_eq!(sb.lock().queue_result.len(), 0, "woken model drained the bounded queue");

    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}
