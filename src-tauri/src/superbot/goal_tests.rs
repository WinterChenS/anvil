//! Focused tests for persistent Superbot goals and plan steps.
//!
//! All state lives in isolated temporary directories with scripted reasoners
//! and recording backends; no real Pi, model service, browser or user data is
//! touched.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::pi::{self, Operation};
use super::store::{ContextSummary, Goal, GoalStep, Message, Pending, Persisted, Task};
use super::*;

const START: i64 = 1_700_000_000_000;

struct FakeInspect {
    context_calls: Mutex<Vec<String>>,
    emits: AtomicU64,
    logs: Mutex<Vec<String>>,
    prepare_calls: Mutex<Vec<(String, Value)>>,
    execute_calls: Mutex<Vec<(Value, bool)>>,
}

struct FakeBackend {
    inspect: Arc<FakeInspect>,
}

impl FakeBackend {
    fn new() -> (Arc<Self>, Arc<FakeInspect>) {
        let inspect = Arc::new(FakeInspect {
            context_calls: Mutex::new(Vec::new()),
            emits: AtomicU64::new(0),
            logs: Mutex::new(Vec::new()),
            prepare_calls: Mutex::new(Vec::new()),
            execute_calls: Mutex::new(Vec::new()),
        });
        (
            Arc::new(Self {
                inspect: Arc::clone(&inspect),
            }),
            inspect,
        )
    }
}

impl Backend for FakeBackend {
    fn catalog(&self) -> Value {
        json!({ "actions": [], "capabilities": [] })
    }

    fn context(&self, query: &str) -> Value {
        self.inspect
            .context_calls
            .lock()
            .unwrap()
            .push(query.to_string());
        json!({
            "inject": true,
            "memories": [{ "id": "mem-1", "text": "记忆标记：用户偏好含税价" }]
        })
    }

    fn prepare(&self, name: &str, args: &Value) -> Result<Value, String> {
        self.inspect
            .prepare_calls
            .lock()
            .unwrap()
            .push((name.to_string(), args.clone()));
        Err("goal tests must not prepare actions".to_string())
    }

    fn execute(&self, prepared: &Value, approved: bool) -> Result<Value, String> {
        self.inspect
            .execute_calls
            .lock()
            .unwrap()
            .push((prepared.clone(), approved));
        Err("goal tests must not execute actions".to_string())
    }

    fn browser_run(
        &self,
        _goal: &str,
        _control: &mpsc::Receiver<Value>,
        _progress: &mut dyn FnMut(Value),
    ) -> Result<Value, String> {
        Err("goal tests must not launch browser work".to_string())
    }

    fn emit_changed(&self) {
        self.inspect.emits.fetch_add(1, Ordering::SeqCst);
    }

    fn bundled_pi(&self) -> Result<Arc<anvil_catalog::runtime::bundled::BundledPi>, String> {
        Err("goal tests use a scripted reasoner".to_string())
    }

    fn any_chat_running(&self) -> bool {
        false
    }

    fn log(&self, line: &str) {
        self.inspect.logs.lock().unwrap().push(line.to_string());
    }
}

struct FakeReasoner {
    replies: Mutex<VecDeque<Result<String, String>>>,
    requests: Arc<Mutex<Vec<(String, String)>>>,
}

impl FakeReasoner {
    fn new() -> (Arc<Self>, Arc<Mutex<Vec<(String, String)>>>) {
        let requests = Arc::new(Mutex::new(Vec::new()));
        (
            Arc::new(Self {
                replies: Mutex::new(VecDeque::new()),
                requests: Arc::clone(&requests),
            }),
            requests,
        )
    }

    fn push(&self, value: Value) {
        self.replies
            .lock()
            .unwrap()
            .push_back(Ok(value.to_string()));
    }
}

impl Reasoner for FakeReasoner {
    fn reason(&self, request: &ReasonRequest) -> Result<String, String> {
        self.requests
            .lock()
            .unwrap()
            .push((request.system.clone(), request.prompt.clone()));
        self.replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Err("test: no scripted reply".to_string()))
    }
}

fn scratch(label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "anvil-superbot-goals-{label}-{}-{stamp}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create test dir");
    dir
}

fn utc_ms(year: i64, month: i64, day: i64, hour: i64, minute: i64) -> i64 {
    let days = anvil_session::clock::days_from_civil(year, month, day);
    (days * 86_400 + hour * 3_600 + minute * 60) * 1_000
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

fn configure(superbot: &Superbot, now: i64, patch: Value) -> Value {
    let mut request = json!({ "type": "configure" });
    for (key, value) in patch.as_object().unwrap() {
        request[key] = value.clone();
    }
    superbot.command(request, now).expect("configure")
}

fn state_path(dir: &PathBuf) -> PathBuf {
    dir.join("data").join("superbot").join("state.json")
}

fn role_texts(snapshot: &Value, role: &str) -> Vec<String> {
    snapshot["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"].as_str() == Some(role))
        .map(|message| message["text"].as_str().unwrap_or("").to_string())
        .collect()
}

fn make(
    dir: &PathBuf,
    now: i64,
) -> (
    Arc<Superbot>,
    Arc<FakeInspect>,
    Arc<FakeReasoner>,
    Arc<Mutex<Vec<(String, String)>>>,
) {
    let (backend, inspect) = FakeBackend::new();
    let (reasoner, requests) = FakeReasoner::new();
    let backend_trait: Arc<dyn Backend> = backend;
    let reasoner_trait: Arc<dyn Reasoner> = reasoner.clone();
    let superbot = Superbot::new(dir.join("data"), backend_trait, reasoner_trait, now);
    (superbot, inspect, reasoner, requests)
}

fn send_turn(
    superbot: &Superbot,
    reasoner: &FakeReasoner,
    now: i64,
    text: &str,
    reply: Value,
) {
    reasoner.push(reply);
    superbot
        .command(json!({ "type": "send", "text": text }), now)
        .expect("send main turn");
    wait_idle(superbot, now);
}

fn goal_fixture(
    id: &str,
    status: &str,
    created_at: i64,
    updated_at: i64,
    steps: Vec<(&str, &str)>,
) -> Goal {
    Goal {
        id: id.to_string(),
        title: format!("目标 {id}"),
        description: String::new(),
        status: status.to_string(),
        steps: steps
            .into_iter()
            .map(|(text, status)| GoalStep {
                text: text.to_string(),
                status: status.to_string(),
            })
            .collect(),
        created_at,
        updated_at,
        anchor_message_id: None,
    }
}

// ---------------------------------------------------------------------------
// Parser and prompt contract
// ---------------------------------------------------------------------------

#[test]
fn system_prompt_lists_goal_operations_rules_and_parser_errors() {
    let prompt = pi::SYSTEM_PROMPT;
    for expected in [
        "\"op\":\"goal\"",
        "\"op\":\"goal_update\"",
        "多步",
        "持续推进",
        "普通闲聊",
        "真实 id",
        "【长期目标】",
        "不得编造进度或谎报已完成",
        "已完成或取消的目标保持可追溯",
        "任务和用户当前输入优先",
        "active/paused/completed/cancelled",
        "pending/active/completed/skipped",
    ] {
        assert!(prompt.contains(expected), "missing prompt phrase: {expected}");
    }
    let error = pi::parse_operation(&json!({ "op": "delete_goal", "id": "goal-1" }))
        .expect_err("unknown op must be rejected");
    assert!(
        error.contains("goal") && error.contains("goal_update"),
        "unknown-op error must list goal operations: {error}"
    );
}

#[test]
fn goal_parser_accepts_valid_shapes_closed_statuses_and_bounds() {
    let plan = pi::parse_plan(
        &json!({
            "operations": [
                {
                    "op": "goal",
                    "title": "发布新版本",
                    "description": "完成审查并发布",
                    "steps": [
                        "准备清单",
                        { "text": "执行发布", "status": "active" },
                        { "text": "归档", "status": "completed" },
                        { "text": "可选复盘", "status": "skipped" },
                        { "text": "默认步骤" }
                    ]
                },
                { "op": "goal", "title": "仅标题" },
                { "op": "goal", "title": "空步骤", "steps": [] },
                { "op": "goal_update", "id": "goal-1", "status": "paused" },
                { "op": "goal_update", "id": "goal-2", "title": "新标题" },
                { "op": "goal_update", "id": "goal-3", "description": "新说明" },
                { "op": "goal_update", "id": "goal-4", "steps": ["步骤 A", { "text": "步骤 B" }] },
                { "op": "goal_update", "id": "goal-5", "status": "active" }
            ]
        })
        .to_string(),
    )
    .expect("valid goal plan");

    let Operation::GoalCreate {
        title,
        description,
        steps,
    } = &plan.operations[0]
    else {
        panic!("expected goal create");
    };
    assert_eq!(title, "发布新版本");
    assert_eq!(description, "完成审查并发布");
    assert_eq!(steps.len(), 5);
    assert_eq!(steps[0].text, "准备清单");
    assert_eq!(steps[0].status, "pending");
    assert_eq!(steps[1].status, "active");
    assert_eq!(steps[2].status, "completed");
    assert_eq!(steps[3].status, "skipped");
    assert_eq!(steps[4].status, "pending");

    let Operation::GoalCreate {
        title,
        description,
        steps,
    } = &plan.operations[1]
    else {
        panic!("expected goal create with defaults");
    };
    assert_eq!(title, "仅标题");
    assert_eq!(description, "");
    assert!(steps.is_empty());

    let Operation::GoalCreate { steps, .. } = &plan.operations[2] else {
        panic!("expected empty goal create");
    };
    assert!(steps.is_empty());

    let Operation::GoalUpdate {
        id, status, title, ..
    } = &plan.operations[3]
    else {
        panic!("expected goal status update");
    };
    assert_eq!(id, "goal-1");
    assert_eq!(status.as_deref(), Some("paused"));
    assert!(title.is_none());

    let Operation::GoalUpdate { title, .. } = &plan.operations[4] else {
        panic!("expected goal title update");
    };
    assert_eq!(title.as_deref(), Some("新标题"));

    let Operation::GoalUpdate { description, .. } = &plan.operations[5] else {
        panic!("expected goal description update");
    };
    assert_eq!(description.as_deref(), Some("新说明"));

    let Operation::GoalUpdate { steps, .. } = &plan.operations[6] else {
        panic!("expected goal steps update");
    };
    let steps = steps.as_ref().expect("steps present");
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0].status, "pending");
    assert_eq!(steps[1].status, "pending");

    let Operation::GoalUpdate { status, .. } = &plan.operations[7] else {
        panic!("expected active status update");
    };
    assert_eq!(status.as_deref(), Some("active"));

    for expected in ["completed", "cancelled"] {
        let operation = pi::parse_operation(&json!({
            "op": "goal_update",
            "id": "goal-6",
            "status": expected
        }))
        .expect("closed goal status");
        let Operation::GoalUpdate { status, .. } = operation else {
            panic!("expected status update");
        };
        assert_eq!(status.as_deref(), Some(expected));
    }

    let operation = pi::parse_operation(&json!({
        "op": "goal_update",
        "id": "goal-8",
        "status": "paused",
        "description": "",
        "steps": []
    }))
    .expect("clearing update");
    let Operation::GoalUpdate {
        status,
        description,
        steps,
        ..
    } = operation
    else {
        panic!("expected clearing update");
    };
    assert_eq!(status.as_deref(), Some("paused"));
    assert_eq!(description.as_deref(), Some(""));
    assert!(steps.as_ref().is_some_and(Vec::is_empty));

    let operation = pi::parse_operation(&json!({
        "op": "goal_update",
        "id": "goal-9",
        "title": null,
        "status": "active"
    }))
    .expect("null optional title ignored");
    let Operation::GoalUpdate { status, title, .. } = operation else {
        panic!("expected null title ignored");
    };
    assert_eq!(status.as_deref(), Some("active"));
    assert!(title.is_none());

    // Text fields are cleaned and truncated to their stored bounds.
    let long_title = "题".repeat(store::MAX_GOAL_TITLE_CHARS + 30);
    let long_description = "述".repeat(store::MAX_GOAL_DESCRIPTION_CHARS + 30);
    let long_step = "步".repeat(store::MAX_GOAL_STEP_CHARS + 30);
    let operation = pi::parse_operation(&json!({
        "op": "goal",
        "title": long_title,
        "description": long_description,
        "steps": [long_step]
    }))
    .expect("bounded goal");
    let Operation::GoalCreate {
        title,
        description,
        steps,
    } = operation
    else {
        panic!("expected goal create");
    };
    assert_eq!(title.chars().count(), store::MAX_GOAL_TITLE_CHARS);
    assert!(title.ends_with('…'));
    assert_eq!(
        description.chars().count(),
        store::MAX_GOAL_DESCRIPTION_CHARS
    );
    assert!(description.ends_with('…'));
    assert_eq!(steps[0].text.chars().count(), store::MAX_GOAL_STEP_CHARS);
    assert!(steps[0].text.ends_with('…'));

    // Exactly MAX_GOAL_STEPS steps is allowed.
    let max_steps: Vec<String> = (0..store::MAX_GOAL_STEPS)
        .map(|index| format!("步骤 {index}"))
        .collect();
    let operation = pi::parse_operation(&json!({
        "op": "goal",
        "title": "多步目标",
        "steps": max_steps
    }))
    .expect("max steps allowed");
    let Operation::GoalCreate { steps, .. } = operation else {
        panic!("expected goal create");
    };
    assert_eq!(steps.len(), store::MAX_GOAL_STEPS);
}

#[test]
fn goal_parser_rejects_malformed_operations_and_statuses() {
    let too_many_steps: Vec<String> = (0..=store::MAX_GOAL_STEPS)
        .map(|index| format!("s{index}"))
        .collect();
    let bad_operations = [
        json!({ "op": "goal" }),
        json!({ "op": "goal", "title": "   " }),
        json!({ "op": "goal", "title": 1 }),
        json!({ "op": "goal", "title": "t", "description": 3 }),
        json!({ "op": "goal", "title": "t", "steps": "x" }),
        json!({ "op": "goal", "title": "t", "steps": [1] }),
        json!({ "op": "goal", "title": "t", "steps": ["   "] }),
        json!({ "op": "goal", "title": "t", "steps": [{ "status": "pending" }] }),
        json!({ "op": "goal", "title": "t", "steps": [{ "text": "  " }] }),
        json!({ "op": "goal", "title": "t", "steps": [{ "text": "x", "status": 1 }] }),
        json!({ "op": "goal", "title": "t", "steps": [{ "text": "x", "status": "done" }] }),
        json!({ "op": "goal", "title": "t", "steps": [{ "text": "x", "secret": true }] }),
        json!({ "op": "goal", "title": "t", "steps": too_many_steps }),
        json!({ "op": "goal_update" }),
        json!({ "op": "goal_update", "id": "goal-1" }),
        json!({
            "op": "goal_update",
            "id": "goal-1",
            "title": null,
            "description": null,
            "status": null,
            "steps": null
        }),
        json!({ "op": "goal_update", "id": "goal-1", "status": "done" }),
        json!({ "op": "goal_update", "id": "goal-1", "title": "  " }),
        json!({ "op": "goal_update", "id": "goal-1", "title": 1 }),
        json!({ "op": "goal_update", "id": "goal-1", "description": 1 }),
        json!({ "op": "goal_update", "id": "goal-1", "status": 1 }),
        json!({ "op": "goal_update", "id": "goal-1", "steps": "x" }),
        json!({ "op": "goal_update", "id": "goal-1", "steps": [{ "text": "x", "status": "blocked" }] }),
    ];
    for bad in bad_operations {
        assert!(
            pi::parse_operation(&bad).is_err(),
            "operation must be rejected: {bad}"
        );
        let plan = json!({ "operations": [bad.clone()] });
        assert!(
            pi::parse_plan(&plan.to_string()).is_err(),
            "plan with invalid goal operation must be rejected: {bad}"
        );
    }
}

// ---------------------------------------------------------------------------
// Model operations and persistence
// ---------------------------------------------------------------------------

#[test]
fn model_goal_operations_create_update_anchor_and_safe_error() {
    let dir = scratch("model-ops");
    let at = START;
    let (superbot, _inspect, reasoner, _requests) = make(&dir, at);
    configure(&superbot, at, json!({ "enabled": true }));

    send_turn(
        &superbot,
        &reasoner,
        at,
        "帮我建立一个长期目标",
        json!({
            "reply": "已建立长期目标",
            "operations": [{
                "op": "goal",
                "title": "发布新版本",
                "description": "完成审查并发布",
                "steps": [
                    "准备清单",
                    { "text": "执行发布", "status": "active" }
                ]
            }]
        }),
    );

    let snap = superbot.snapshot(at).expect("snapshot");
    let goals = snap["goals"].as_array().expect("goals array");
    assert_eq!(goals.len(), 1, "{snap}");
    let goal = &goals[0];
    let id = goal["id"].as_str().expect("goal id").to_string();
    assert!(id.starts_with("goal-"), "unexpected goal id: {id}");
    assert_eq!(goal["title"], json!("发布新版本"));
    assert_eq!(goal["description"], json!("完成审查并发布"));
    assert_eq!(goal["status"], json!("active"));
    assert_eq!(
        goal["steps"],
        json!([
            { "text": "准备清单", "status": "pending" },
            { "text": "执行发布", "status": "active" }
        ])
    );
    assert_eq!(goal["createdAt"], json!(at));
    assert_eq!(goal["updatedAt"], json!(at));
    assert_eq!(
        goal["progress"],
        json!({ "completed": 0, "total": 2, "percent": 0 })
    );
    let assistant_id = snap["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == json!("assistant"))
        .and_then(|message| message["id"].as_str())
        .expect("assistant message id")
        .to_string();
    assert_eq!(goal["anchorMessageId"], json!(assistant_id));
    assert!(
        role_texts(&snap, "system").is_empty(),
        "successful goal create must not add system messages: {snap}"
    );
    assert_eq!(snap["messages"].as_array().unwrap().len(), 2);

    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(state_path(&dir)).unwrap())
            .expect("state json");
    assert_eq!(saved["goals"][0]["id"], json!(id));
    assert_eq!(saved["goals"][0]["createdAt"], json!(at));
    assert_eq!(saved["goals"][0]["anchorMessageId"], json!(assistant_id));
    assert!(
        saved["goals"][0].get("progress").is_none(),
        "computed progress must never be persisted"
    );

    // Update using the real goal id from the snapshot.
    let updated_at = at + 5_000;
    send_turn(
        &superbot,
        &reasoner,
        updated_at,
        "目标先暂停并更新步骤",
        json!({
            "reply": "已更新目标",
            "operations": [{
                "op": "goal_update",
                "id": id,
                "title": "发布版本 v2",
                "description": "更新说明",
                "status": "paused",
                "steps": [
                    { "text": "准备清单", "status": "completed" },
                    { "text": "执行发布", "status": "active" }
                ]
            }]
        }),
    );
    let snap = superbot.snapshot(updated_at).expect("snapshot");
    let goal = &snap["goals"][0];
    assert_eq!(goal["title"], json!("发布版本 v2"));
    assert_eq!(goal["description"], json!("更新说明"));
    assert_eq!(goal["status"], json!("paused"));
    assert_eq!(goal["createdAt"], json!(at));
    assert_eq!(goal["updatedAt"], json!(updated_at));
    assert_eq!(goal["anchorMessageId"], json!(assistant_id));
    assert_eq!(
        goal["progress"],
        json!({ "completed": 1, "total": 2, "percent": 50 })
    );
    assert!(role_texts(&snap, "system").is_empty(), "{snap}");

    // Unknown id from the model becomes one safe system error, never a goal.
    let error_at = updated_at + 5_000;
    send_turn(
        &superbot,
        &reasoner,
        error_at,
        "更新一个不存在的目标",
        json!({
            "reply": "尝试更新",
            "operations": [{ "op": "goal_update", "id": "goal-missing", "status": "completed" }]
        }),
    );
    let snap = superbot.snapshot(error_at).expect("snapshot");
    let system = role_texts(&snap, "system");
    assert_eq!(system.len(), 1, "{snap}");
    assert!(system[0].contains("无法更新目标"), "{}", system[0]);
    assert!(system[0].contains("goal-missing"), "{}", system[0]);
    assert_eq!(snap["goals"].as_array().unwrap().len(), 1);
    assert_eq!(snap["goals"][0]["status"], json!("paused"));
    let saved_goal = snap["goals"][0].clone();

    superbot.shutdown();
    let (restarted, _inspect2, _reasoner2, requests2) = make(&dir, error_at + 1_000);
    let restarted_snap = restarted.snapshot(error_at + 1_000).expect("snapshot");
    assert_eq!(restarted_snap["goals"][0], saved_goal);
    assert!(
        requests2.lock().unwrap().is_empty(),
        "restart must not replay goal operations"
    );
    restarted.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn restart_preserves_goals_and_fails_interrupted_tasks() {
    let dir = scratch("restart");
    let now = START;
    let state_dir = dir.join("data").join("superbot");
    std::fs::create_dir_all(&state_dir).unwrap();
    let persisted = json!({
        "config": { "enabled": true, "proactive": false, "idleMinutes": 60 },
        "messages": [{ "id": "msg-1", "role": "user", "text": "旧消息", "at": now - 1000 }],
        "tasks": [{
            "id": "task-running",
            "kind": "action",
            "title": "中断的动作",
            "status": "running",
            "detail": "运行中",
            "createdAt": now - 500
        }],
        "goals": [{
            "id": "goal-7",
            "title": "跨重启目标",
            "description": "重启后仍在",
            "status": "paused",
            "steps": [
                { "text": "已完成步骤", "status": "completed" },
                { "text": "待办步骤", "status": "pending" }
            ],
            "createdAt": now - 2000,
            "updatedAt": now - 1000,
            "anchorMessageId": "msg-1"
        }],
        "seq": 7
    });
    std::fs::write(
        state_dir.join("state.json"),
        serde_json::to_string_pretty(&persisted).unwrap(),
    )
    .unwrap();

    let (superbot, _inspect, _reasoner, requests) = make(&dir, now);
    let snap = superbot.snapshot(now).expect("snapshot");
    let goal = &snap["goals"][0];
    assert_eq!(goal["id"], json!("goal-7"));
    assert_eq!(goal["title"], json!("跨重启目标"));
    assert_eq!(goal["description"], json!("重启后仍在"));
    assert_eq!(goal["status"], json!("paused"));
    assert_eq!(
        goal["steps"],
        json!([
            { "text": "已完成步骤", "status": "completed" },
            { "text": "待办步骤", "status": "pending" }
        ])
    );
    assert_eq!(goal["createdAt"], json!(now - 2000));
    assert_eq!(goal["updatedAt"], json!(now - 1000));
    assert_eq!(goal["anchorMessageId"], json!("msg-1"));
    assert_eq!(
        goal["progress"],
        json!({ "completed": 1, "total": 2, "percent": 50 })
    );
    let task = &snap["tasks"][0];
    assert_eq!(task["status"], json!("failed"), "{snap}");
    assert!(
        task["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("interrupted by restart"),
        "{snap}"
    );
    assert!(requests.lock().unwrap().is_empty());
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(state_path(&dir)).unwrap())
            .expect("state json");
    assert_eq!(saved["tasks"][0]["status"], json!("failed"));
    assert_eq!(saved["goals"][0]["id"], json!("goal-7"));
    let saved_goal = snap["goals"][0].clone();
    superbot.shutdown();

    let (restarted, _inspect2, _reasoner2, requests2) = make(&dir, now + 1000);
    let snap2 = restarted.snapshot(now + 1000).expect("snapshot");
    assert_eq!(snap2["goals"][0], saved_goal);
    assert_eq!(snap2["tasks"][0]["status"], json!("failed"));
    assert!(requests2.lock().unwrap().is_empty());
    restarted.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Trusted UI commands, progress and legacy state
// ---------------------------------------------------------------------------

#[test]
fn ui_goal_commands_update_toggle_status_delete_validate_and_busy() {
    let dir = scratch("commands");
    let at = START;
    let (superbot, inspect, reasoner, _requests) = make(&dir, at);
    configure(&superbot, at, json!({ "enabled": true }));
    send_turn(
        &superbot,
        &reasoner,
        at,
        "建立目标",
        json!({
            "reply": "已建立",
            "operations": [{
                "op": "goal",
                "title": "发布新版本",
                "description": "完成审查并发布",
                "steps": ["准备清单", "执行发布"]
            }]
        }),
    );
    let id = superbot.snapshot(at).unwrap()["goals"][0]["id"]
        .as_str()
        .expect("goal id")
        .to_string();

    let emits_before = inspect.emits.load(Ordering::SeqCst);
    for bad in [
        json!({ "type": "goal_update" }),
        json!({ "type": "goal_update", "id": "  " }),
        json!({ "type": "goal_update", "id": id }),
        json!({ "type": "goal_update", "id": id, "status": "done" }),
        json!({ "type": "goal_update", "id": id, "steps": "x" }),
        json!({ "type": "goal_update", "id": id, "steps": [{ "text": "x", "status": "blocked" }] }),
        json!({ "type": "goal_update", "id": id, "title": "   " }),
        json!({ "type": "goal_update", "id": id, "description": 1 }),
        json!({ "type": "goal_update", "id": id, "status": 1 }),
        json!({ "type": "goal_update", "id": "goal-missing", "status": "completed" }),
        json!({ "type": "goal_delete" }),
        json!({ "type": "goal_delete", "id": "goal-missing" }),
    ] {
        assert!(
            superbot.command(bad.clone(), at + 100).is_err(),
            "command must be rejected: {bad}"
        );
    }
    assert_eq!(
        inspect.emits.load(Ordering::SeqCst),
        emits_before,
        "rejected commands must not emit"
    );
    let snap = superbot.snapshot(at + 100).expect("snapshot");
    assert_eq!(snap["goals"].as_array().unwrap().len(), 1);
    assert_eq!(snap["goals"][0]["status"], json!("active"));

    let emits_before = inspect.emits.load(Ordering::SeqCst);
    let snap = superbot
        .command(
            json!({ "type": "goal_update", "id": id, "status": "paused" }),
            at + 200,
        )
        .expect("pause goal");
    assert_eq!(snap["goals"][0]["status"], json!("paused"));
    assert_eq!(snap["goals"][0]["updatedAt"], json!(at + 200));
    assert!(inspect.emits.load(Ordering::SeqCst) > emits_before);

    // Full steps array toggles both steps and recomputes progress.
    let snap = superbot
        .command(
            json!({
                "type": "goal_update",
                "id": id,
                "steps": [
                    { "text": "准备清单", "status": "completed" },
                    { "text": "执行发布", "status": "completed" }
                ]
            }),
            at + 300,
        )
        .expect("complete steps");
    assert_eq!(snap["goals"][0]["status"], json!("paused"));
    assert_eq!(
        snap["goals"][0]["progress"],
        json!({ "completed": 2, "total": 2, "percent": 100 })
    );
    let snap = superbot
        .command(
            json!({
                "type": "goal_update",
                "id": id,
                "steps": [
                    { "text": "准备清单", "status": "completed" },
                    { "text": "执行发布", "status": "pending" }
                ]
            }),
            at + 400,
        )
        .expect("toggle step");
    assert_eq!(
        snap["goals"][0]["progress"],
        json!({ "completed": 1, "total": 2, "percent": 50 })
    );
    let snap = superbot
        .command(
            json!({ "type": "goal_update", "id": id, "title": "新标题", "description": "新说明" }),
            at + 500,
        )
        .expect("edit title and description");
    assert_eq!(snap["goals"][0]["title"], json!("新标题"));
    assert_eq!(snap["goals"][0]["description"], json!("新说明"));
    let snap = superbot
        .command(
            json!({ "type": "goal_update", "id": id, "steps": [] }),
            at + 550,
        )
        .expect("clear steps");
    assert_eq!(
        snap["goals"][0]["progress"],
        json!({ "completed": 0, "total": 0, "percent": 0 })
    );

    for (index, status) in ["active", "paused", "completed", "cancelled"]
        .into_iter()
        .enumerate()
    {
        let snap = superbot
            .command(
                json!({ "type": "goal_update", "id": id, "status": status }),
                at + 600 + index as i64,
            )
            .expect("closed status transition");
        assert_eq!(snap["goals"][0]["status"], json!(status));
    }
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(state_path(&dir)).unwrap())
            .expect("state json");
    assert_eq!(saved["goals"][0]["status"], json!("cancelled"));
    assert_eq!(saved["goals"][0]["title"], json!("新标题"));

    // Goal commands are local state edits and do not require an idle coordinator.
    {
        let mut inner = superbot.lock();
        inner.tasks.push(Task {
            id: "task-running".to_string(),
            kind: "action".to_string(),
            title: "正在运行".to_string(),
            status: "running".to_string(),
            detail: String::new(),
            plan: None,
            step: None,
            tab_id: None,
            run_id: None,
            session_id: None,
            attachments: Vec::new(),
            anchor_message_id: None,
            created_at: at,
        });
    }
    assert_eq!(superbot.snapshot(at + 690).unwrap()["busy"], json!(true));
    let snap = superbot
        .command(
            json!({ "type": "goal_update", "id": id, "status": "active" }),
            at + 700,
        )
        .expect("goal command must not require idle");
    assert_eq!(snap["goals"][0]["status"], json!("active"));
    superbot.lock().tasks.clear();

    let emits_before = inspect.emits.load(Ordering::SeqCst);
    let snap = superbot
        .command(json!({ "type": "goal_delete", "id": id }), at + 800)
        .expect("delete goal");
    assert!(snap["goals"].as_array().unwrap().is_empty(), "{snap}");
    assert!(inspect.emits.load(Ordering::SeqCst) > emits_before);
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(state_path(&dir)).unwrap())
            .expect("state json");
    assert_eq!(saved["goals"], json!([]));
    assert!(
        superbot
            .command(json!({ "type": "goal_delete", "id": id }), at + 900)
            .is_err()
    );

    superbot.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn snapshot_progress_calculation_and_read_only_snapshot() {
    let dir = scratch("progress");
    let (superbot, inspect, _reasoner, _requests) = make(&dir, START);
    {
        let mut inner = superbot.lock();
        inner
            .goals
            .push(goal_fixture("goal-empty", "active", START, START, vec![]));
        inner.goals.push(goal_fixture(
            "goal-partial",
            "active",
            START,
            START,
            vec![("a", "completed"), ("b", "active"), ("c", "pending")],
        ));
        inner.goals.push(goal_fixture(
            "goal-skipped",
            "paused",
            START,
            START,
            vec![("a", "completed"), ("b", "skipped"), ("c", "pending")],
        ));
        inner.goals.push(goal_fixture(
            "goal-two",
            "active",
            START,
            START,
            vec![("a", "completed"), ("b", "completed"), ("c", "pending")],
        ));
        inner.goals.push(goal_fixture(
            "goal-done",
            "completed",
            START,
            START,
            vec![("a", "completed"), ("b", "completed")],
        ));
    }
    let emits_before = inspect.emits.load(Ordering::SeqCst);
    let snap = superbot.snapshot(START).expect("snapshot");
    let goals = snap["goals"].as_array().expect("goals array");
    assert_eq!(
        goals[0]["progress"],
        json!({ "completed": 0, "total": 0, "percent": 0 })
    );
    assert_eq!(
        goals[1]["progress"],
        json!({ "completed": 1, "total": 3, "percent": 33 })
    );
    assert_eq!(
        goals[2]["progress"],
        json!({ "completed": 1, "total": 3, "percent": 33 })
    );
    assert_eq!(
        goals[3]["progress"],
        json!({ "completed": 2, "total": 3, "percent": 66 })
    );
    assert_eq!(
        goals[4]["progress"],
        json!({ "completed": 2, "total": 2, "percent": 100 })
    );
    assert_eq!(goals[0]["createdAt"], json!(START));
    assert_eq!(goals[0]["anchorMessageId"], Value::Null);
    assert_eq!(inspect.emits.load(Ordering::SeqCst), emits_before);
    assert!(
        !state_path(&dir).exists(),
        "read-only snapshot must not create state storage"
    );
    let again = superbot.snapshot(START).expect("second snapshot");
    assert_eq!(again["goals"], snap["goals"]);
    superbot.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn legacy_state_without_goals_and_damaged_state_default_to_empty() {
    let dir = scratch("legacy");
    let now = START;
    let state_dir = dir.join("data").join("superbot");
    std::fs::create_dir_all(&state_dir).unwrap();
    let legacy = json!({
        "config": { "enabled": true, "proactive": false, "idleMinutes": 60 },
        "messages": [{ "id": "msg-1", "role": "user", "text": "旧消息", "at": now - 1000 }],
        "seq": 5
    });
    std::fs::write(
        state_dir.join("state.json"),
        serde_json::to_string_pretty(&legacy).unwrap(),
    )
    .unwrap();
    let (superbot, _inspect, _reasoner, _requests) = make(&dir, now);
    let snap = superbot.snapshot(now).expect("snapshot");
    assert_eq!(snap["goals"], json!([]), "{snap}");
    assert_eq!(snap["messages"].as_array().unwrap().len(), 1);
    superbot.shutdown();
    let _ = std::fs::remove_dir_all(&dir);

    let damaged = scratch("damaged");
    let damaged_dir = damaged.join("data").join("superbot");
    std::fs::create_dir_all(&damaged_dir).unwrap();
    std::fs::write(damaged_dir.join("state.json"), "{not json").unwrap();
    let (superbot, inspect, _reasoner, _requests) = make(&damaged, now);
    let snap = superbot.snapshot(now).expect("snapshot");
    assert_eq!(snap["goals"], json!([]), "{snap}");
    assert!(
        inspect
            .logs
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("damaged")),
        "damaged state must be logged, not fatal"
    );
    superbot.shutdown();
    let _ = std::fs::remove_dir_all(&damaged);

    let empty: Persisted = serde_json::from_str("{}").expect("empty persisted state");
    assert!(empty.goals.is_empty());
}

#[test]
fn goal_and_step_serialize_camel_case_with_optional_anchor() {
    let goal = Goal {
        id: "goal-1".to_string(),
        title: "标题".to_string(),
        description: "说明".to_string(),
        status: "active".to_string(),
        steps: vec![GoalStep {
            text: "步骤".to_string(),
            status: "pending".to_string(),
        }],
        created_at: 1,
        updated_at: 2,
        anchor_message_id: None,
    };
    let value = serde_json::to_value(&goal).expect("serialize goal");
    assert_eq!(value["createdAt"], json!(1));
    assert_eq!(value["updatedAt"], json!(2));
    assert_eq!(value["steps"][0]["text"], json!("步骤"));
    assert!(
        value.get("anchorMessageId").is_none(),
        "absent anchor must be omitted: {value}"
    );
    let mut anchored = goal.clone();
    anchored.anchor_message_id = Some("msg-1".to_string());
    let anchored_value = serde_json::to_value(&anchored).expect("serialize anchored goal");
    assert_eq!(anchored_value["anchorMessageId"], json!("msg-1"));
    let parsed: Goal = serde_json::from_value(anchored_value).expect("roundtrip goal");
    assert_eq!(parsed, anchored);
    let legacy: Goal = serde_json::from_value(json!({
        "id": "goal-1",
        "title": "标题",
        "description": "说明",
        "status": "active",
        "steps": [],
        "createdAt": 1,
        "updatedAt": 2
    }))
    .expect("goal without anchor loads");
    assert_eq!(legacy.anchor_message_id, None);
}

#[test]
fn goal_bounds_keep_open_goals_and_remove_oldest_terminal_deterministically() {
    // 80 open goals plus 25 terminal goals: the oldest 5 terminal goals go.
    let mut goals: Vec<Goal> = Vec::new();
    for index in 0..80 {
        let status = if index % 2 == 0 { "active" } else { "paused" };
        goals.push(goal_fixture(
            &format!("goal-open-{index:02}"),
            status,
            100 + index,
            1_000 + index,
            vec![],
        ));
    }
    for index in 0..25 {
        let status = if index % 2 == 0 { "completed" } else { "cancelled" };
        goals.push(goal_fixture(
            &format!("goal-term-{index:02}"),
            status,
            500 + index,
            index,
            vec![],
        ));
    }
    assert_eq!(goals.len(), 105);
    let mut bounded = goals.clone();
    store::bound_goals(&mut bounded);
    assert_eq!(bounded.len(), store::MAX_GOALS);
    for index in 0..80 {
        assert!(
            bounded
                .iter()
                .any(|goal| goal.id == format!("goal-open-{index:02}")),
            "open goal {index} must be kept"
        );
    }
    for index in 0..5 {
        assert!(
            !bounded
                .iter()
                .any(|goal| goal.id == format!("goal-term-{index:02}")),
            "oldest terminal goal {index} must be removed"
        );
    }
    for index in 5..25 {
        assert!(
            bounded
                .iter()
                .any(|goal| goal.id == format!("goal-term-{index:02}")),
            "newer terminal goal {index} must be kept"
        );
    }
    let mut again = goals.clone();
    store::bound_goals(&mut again);
    assert_eq!(again, bounded, "bounding must be deterministic");

    // 100 open goals plus 5 terminal goals: terminal goals are removed first
    // even when they are newer than open goals.
    let mut preference: Vec<Goal> = (0..100)
        .map(|index| {
            goal_fixture(
                &format!("goal-open-{index:03}"),
                "active",
                index,
                index,
                vec![],
            )
        })
        .collect();
    for index in 0..5 {
        preference.push(goal_fixture(
            &format!("goal-term-{index}"),
            "completed",
            10_000 + index,
            10_000 + index,
            vec![],
        ));
    }
    store::bound_goals(&mut preference);
    assert_eq!(preference.len(), store::MAX_GOALS);
    assert!(preference.iter().all(|goal| goal.status == "active"));
    assert_eq!(preference[0].id, "goal-open-000");

    // Every goal open: the oldest created goals are removed deterministically.
    let mut all_open: Vec<Goal> = (0..105)
        .map(|index| {
            goal_fixture(
                &format!("goal-{index:03}"),
                if index % 2 == 0 { "active" } else { "paused" },
                index,
                index,
                vec![],
            )
        })
        .collect();
    store::bound_goals(&mut all_open);
    assert_eq!(all_open.len(), store::MAX_GOALS);
    assert_eq!(all_open[0].id, "goal-005");
    assert_eq!(all_open[99].id, "goal-104");

    // Equal timestamps tie-break on id, independent of input order.
    let mut forward: Vec<Goal> = (0..105)
        .map(|index| {
            goal_fixture(
                &format!("goal-{index:03}"),
                "completed",
                5,
                5,
                vec![],
            )
        })
        .collect();
    let mut reversed = forward.clone();
    reversed.reverse();
    store::bound_goals(&mut forward);
    store::bound_goals(&mut reversed);
    let mut forward_ids: Vec<String> = forward.iter().map(|goal| goal.id.clone()).collect();
    let mut reversed_ids: Vec<String> = reversed.iter().map(|goal| goal.id.clone()).collect();
    forward_ids.sort();
    reversed_ids.sort();
    assert_eq!(forward_ids, reversed_ids);
    assert!(!forward_ids.contains(&"goal-000".to_string()));
    assert!(forward_ids.contains(&"goal-104".to_string()));

    // Field, step-count and step-text bounds are enforced as well.
    let mut long = vec![goal_fixture("goal-long", "active", 0, 0, vec![])];
    long[0].title = "标".repeat(store::MAX_GOAL_TITLE_CHARS + 10);
    long[0].description = "述".repeat(store::MAX_GOAL_DESCRIPTION_CHARS + 10);
    long[0].steps = (0..store::MAX_GOAL_STEPS + 5)
        .map(|_| GoalStep {
            text: "步".repeat(store::MAX_GOAL_STEP_CHARS + 10),
            status: "pending".to_string(),
        })
        .collect();
    store::bound_goals(&mut long);
    assert_eq!(long[0].title.chars().count(), store::MAX_GOAL_TITLE_CHARS);
    assert_eq!(
        long[0].description.chars().count(),
        store::MAX_GOAL_DESCRIPTION_CHARS
    );
    assert_eq!(long[0].steps.len(), store::MAX_GOAL_STEPS);
    assert!(
        long[0]
            .steps
            .iter()
            .all(|step| step.text.chars().count() == store::MAX_GOAL_STEP_CHARS)
    );

    // Both the persisted and in-memory bounds apply the same cap.
    let mut persisted = Persisted {
        goals: goals.clone(),
        ..Default::default()
    };
    persisted.bound();
    assert_eq!(persisted.goals.len(), store::MAX_GOALS);
    let mut inner = Inner::from_persisted(
        Persisted {
            goals,
            ..Default::default()
        },
        0,
    );
    inner.bound();
    assert_eq!(inner.goals.len(), store::MAX_GOALS);
}

// ---------------------------------------------------------------------------
// Redaction, truncation and prompts
// ---------------------------------------------------------------------------

#[test]
fn goal_text_redaction_and_truncation_across_state_snapshot_and_prompt() {
    let dir = scratch("redaction");
    let at = START;
    let (superbot, _inspect, reasoner, _requests) = make(&dir, at);
    configure(&superbot, at, json!({ "enabled": true }));
    let title_secret = "{{SECRET_abcd1234}}";
    let create_secret = "create-step-secret-123";
    send_turn(
        &superbot,
        &reasoner,
        at,
        "建立带敏感内容的目标",
        json!({
            "reply": "已建立",
            "operations": [{
                "op": "goal",
                "title": format!("发布 API_KEY={title_secret} {}", "长标题".repeat(50)),
                "description": format!("说明 API_KEY={title_secret} {}", "很长的描述".repeat(200)),
                "steps": [format!(
                    "准备 Authorization: Bearer {create_secret} {}",
                    "步".repeat(240)
                )]
            }]
        }),
    );
    let snap = superbot.snapshot(at).expect("snapshot");
    let goal = &snap["goals"][0];
    let id = goal["id"].as_str().expect("goal id").to_string();
    let snapshot_text = goal.to_string();
    assert!(!snapshot_text.contains(title_secret), "secret leaked: {snapshot_text}");
    assert!(!snapshot_text.contains(create_secret), "secret leaked: {snapshot_text}");
    assert!(snapshot_text.contains("***"), "redaction marker missing");
    let title = goal["title"].as_str().unwrap();
    let description = goal["description"].as_str().unwrap();
    let step_text = goal["steps"][0]["text"].as_str().unwrap();
    assert!(title.chars().count() <= store::MAX_GOAL_TITLE_CHARS);
    assert!(title.ends_with('…'));
    assert!(description.chars().count() <= store::MAX_GOAL_DESCRIPTION_CHARS);
    assert!(description.ends_with('…'));
    assert!(step_text.chars().count() <= store::MAX_GOAL_STEP_CHARS);
    assert!(step_text.ends_with('…'));
    let raw_state = std::fs::read_to_string(state_path(&dir)).expect("state.json");
    assert!(!raw_state.contains(title_secret));
    assert!(!raw_state.contains(create_secret));

    // Trusted UI updates go through the same redaction and bounds.
    let update_at = at + 5_000;
    let ui_secret = "secret-value";
    let bearer_secret = "goal-bearer-value-456";
    let step_secret = "step-secret-789";
    let snap = superbot
        .command(
            json!({
                "type": "goal_update",
                "id": id,
                "title": format!("更新 Authorization: Bearer {bearer_secret}"),
                "description": format!("说明 API_KEY={ui_secret} {}", "很长的描述".repeat(300)),
                "steps": [format!(
                    "步骤 Authorization: Bearer {step_secret} {}",
                    "长".repeat(240)
                )]
            }),
            update_at,
        )
        .expect("update with secrets");
    let goal = &snap["goals"][0];
    let snapshot_text = goal.to_string();
    for secret in [ui_secret, bearer_secret, step_secret] {
        assert!(!snapshot_text.contains(secret), "secret leaked: {secret}");
    }
    assert!(goal["title"].as_str().unwrap().contains("***"));
    assert!(goal["title"].as_str().unwrap().chars().count() <= store::MAX_GOAL_TITLE_CHARS);
    assert!(
        goal["description"].as_str().unwrap().chars().count()
            <= store::MAX_GOAL_DESCRIPTION_CHARS
    );
    assert!(goal["description"].as_str().unwrap().ends_with('…'));
    assert!(
        goal["steps"][0]["text"].as_str().unwrap().chars().count()
            <= store::MAX_GOAL_STEP_CHARS
    );
    assert!(goal["steps"][0]["text"].as_str().unwrap().ends_with('…'));
    let raw_state = std::fs::read_to_string(state_path(&dir)).expect("state.json");
    for secret in [ui_secret, bearer_secret, step_secret] {
        assert!(!raw_state.contains(secret), "secret persisted: {secret}");
    }

    let prompt = superbot.build_prompt(&QueuedInput {
        text: "现在进度如何".to_string(),
        at: update_at + 1,
        attachments: Vec::new(),
        message_id: None,
    });
    assert!(prompt.contains("【长期目标】"), "{prompt}");
    assert!(prompt.contains("***"), "redaction marker missing in prompt");
    assert!(prompt.contains('…'), "truncation marker missing in prompt");
    for secret in [ui_secret, bearer_secret, step_secret] {
        assert!(!prompt.contains(secret), "secret leaked into prompt: {secret}");
    }
    superbot.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn build_prompt_includes_bounded_redacted_open_goals_in_order() {
    let dir = scratch("prompt");
    let (superbot, _inspect, _reasoner, _requests) = make(&dir, START);
    let empty_prompt = superbot.build_prompt(&QueuedInput {
        text: "你好".to_string(),
        at: START,
        attachments: Vec::new(),
        message_id: None,
    });
    assert!(
        empty_prompt.contains("【长期目标】\n（无）"),
        "empty goals section must say （无）: {empty_prompt}"
    );

    let secret = "{{SECRET_goalkey123}}";
    {
        let mut inner = superbot.lock();
        inner.goals.push(Goal {
            id: "goal-active".to_string(),
            title: "发布新版本".to_string(),
            description: format!(
                "完成审查 API_KEY={secret} {}",
                "很长描述".repeat(100)
            ),
            status: "active".to_string(),
            steps: vec![
                GoalStep {
                    text: "准备".to_string(),
                    status: "pending".to_string(),
                },
                GoalStep {
                    text: "执行".to_string(),
                    status: "active".to_string(),
                },
                GoalStep {
                    text: "发布".to_string(),
                    status: "completed".to_string(),
                },
                GoalStep {
                    text: "可选".to_string(),
                    status: "skipped".to_string(),
                },
            ],
            created_at: START,
            updated_at: START,
            anchor_message_id: None,
        });
        inner.goals.push(Goal {
            id: "goal-paused".to_string(),
            title: "整理资料".to_string(),
            description: String::new(),
            status: "paused".to_string(),
            steps: vec![
                GoalStep {
                    text: "收集".to_string(),
                    status: "completed".to_string(),
                },
                GoalStep {
                    text: "归档".to_string(),
                    status: "pending".to_string(),
                },
            ],
            created_at: START + 1,
            updated_at: START + 1,
            anchor_message_id: None,
        });
        inner.goals.push(goal_fixture(
            "goal-done",
            "completed",
            START + 2,
            START + 2,
            vec![("完成", "completed")],
        ));
        inner.goals.push(goal_fixture(
            "goal-cancelled",
            "cancelled",
            START + 3,
            START + 3,
            vec![],
        ));
    }
    let prompt = superbot.build_prompt(&QueuedInput {
        text: "看下长期目标".to_string(),
        at: START + 10,
        attachments: Vec::new(),
        message_id: None,
    });
    let pending_pos = prompt.find("【未决事项】").expect("pending section");
    let goals_pos = prompt.find("【长期目标】").expect("goals section");
    let summary_pos = prompt.find("【早期上下文摘要】").expect("summary section");
    let timeline_pos = prompt.find("【最近时间线】").expect("timeline section");
    assert!(
        pending_pos < goals_pos && goals_pos < summary_pos && summary_pos < timeline_pos,
        "goal section must follow pending and precede summary/timeline: {prompt}"
    );
    assert!(prompt.contains("goal-active"), "{prompt}");
    assert!(prompt.contains("状态=active"), "{prompt}");
    assert!(prompt.contains("标题=发布新版本"), "{prompt}");
    assert!(prompt.contains("描述="), "{prompt}");
    assert!(prompt.contains("进度=1/4（25%）"), "{prompt}");
    assert!(
        prompt.contains("[pending] 准备")
            && prompt.contains("[active] 执行")
            && prompt.contains("[completed] 发布")
            && prompt.contains("[skipped] 可选"),
        "all step statuses must be rendered: {prompt}"
    );
    assert!(prompt.contains("goal-paused"), "{prompt}");
    assert!(prompt.contains("状态=paused"), "{prompt}");
    assert!(prompt.contains("进度=1/2（50%）"), "{prompt}");
    assert!(
        !prompt.contains("goal-done") && !prompt.contains("目标 goal-done"),
        "completed goals must not be rendered: {prompt}"
    );
    assert!(
        !prompt.contains("goal-cancelled") && !prompt.contains("目标 goal-cancelled"),
        "cancelled goals must not be rendered: {prompt}"
    );
    assert!(!prompt.contains(secret), "secret leaked: {prompt}");
    assert!(prompt.contains("***"), "redaction marker missing");
    assert!(prompt.contains('…'), "truncation marker missing");
    assert!(prompt.chars().count() <= MAX_PROMPT_CHARS);

    // More than 10 open goals: only the newest 10 are rendered.
    {
        let mut inner = superbot.lock();
        inner.goals.clear();
        for index in 0..14 {
            inner.goals.push(Goal {
                id: format!("goal-{index:02}"),
                title: format!("目标 {index}"),
                description: String::new(),
                status: if index % 2 == 0 { "active" } else { "paused" }.to_string(),
                steps: vec![],
                created_at: START + index as i64,
                updated_at: START + index as i64,
                anchor_message_id: None,
            });
        }
    }
    let prompt = superbot.build_prompt(&QueuedInput {
        text: "目标列表".to_string(),
        at: START + 100,
        attachments: Vec::new(),
        message_id: None,
    });
    let goal_section = prompt
        .split("【长期目标】")
        .nth(1)
        .expect("goals section")
        .split("【早期上下文摘要】")
        .next()
        .expect("bounded goal section");
    assert_eq!(
        goal_section.matches("- goal-").count(),
        MAX_PROMPT_GOALS,
        "goal section must be bounded to 10: {goal_section}"
    );
    for index in 0..4 {
        assert!(
            !goal_section.contains(&format!("goal-{index:02}")),
            "oldest open goal {index} must be dropped: {goal_section}"
        );
    }
    for index in 4..14 {
        assert!(
            goal_section.contains(&format!("goal-{index:02}")),
            "newest open goal {index} must be rendered: {goal_section}"
        );
    }
    superbot.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn proactive_prompt_includes_open_goals_redacted_and_uses_goal_title_query() {
    let dir = scratch("proactive-goals");
    let now = utc_ms(2026, 1, 5, 2, 0);
    let (superbot, inspect, _reasoner, _requests) = make(&dir, now);
    {
        let mut inner = superbot.lock();
        inner.messages.push(Message {
            id: "msg-user".to_string(),
            role: "user".to_string(),
            text: "请帮我跟进发布".to_string(),
            at: now,
            attachments: Vec::new(),
            model_text: None,
        });
        inner.goals.push(Goal {
            id: "goal-active".to_string(),
            title: "发布新版本".to_string(),
            description: format!(
                "完成审查 Authorization: Bearer goal-secret-123 {}",
                "长".repeat(500)
            ),
            status: "active".to_string(),
            steps: vec![
                GoalStep {
                    text: "准备".to_string(),
                    status: "completed".to_string(),
                },
                GoalStep {
                    text: "发布".to_string(),
                    status: "pending".to_string(),
                },
            ],
            created_at: now,
            updated_at: now,
            anchor_message_id: None,
        });
        inner.goals.push(Goal {
            id: "goal-paused".to_string(),
            title: "整理资料".to_string(),
            description: "说明".to_string(),
            status: "paused".to_string(),
            steps: vec![],
            created_at: now,
            updated_at: now,
            anchor_message_id: None,
        });
        inner.goals.push(Goal {
            id: "goal-done".to_string(),
            title: "旧目标不应出现".to_string(),
            description: String::new(),
            status: "completed".to_string(),
            steps: vec![],
            created_at: now,
            updated_at: now,
            anchor_message_id: None,
        });
        inner.goals.push(Goal {
            id: "goal-cancelled".to_string(),
            title: "取消目标不应出现".to_string(),
            description: String::new(),
            status: "cancelled".to_string(),
            steps: vec![],
            created_at: now,
            updated_at: now,
            anchor_message_id: None,
        });
    }
    let prompt = superbot.build_proactive_prompt(now, 480);
    assert!(
        prompt.chars().count() <= MAX_PROACTIVE_PROMPT_CHARS,
        "proactive prompt exceeded bound: {}",
        prompt.chars().count()
    );
    for section in [
        "【早期上下文摘要】",
        "【最近时间线】",
        "【未决事项】",
        "【活动任务】",
        "【待审批】",
        "【长期目标】",
        "【相关记忆】",
    ] {
        assert!(prompt.contains(section), "missing {section}: {prompt}");
    }
    assert!(prompt.contains("goal-active"), "{prompt}");
    assert!(prompt.contains("状态=active"), "{prompt}");
    assert!(prompt.contains("进度=1/2（50%）"), "{prompt}");
    assert!(
        prompt.contains("[completed] 准备") && prompt.contains("[pending] 发布"),
        "{prompt}"
    );
    assert!(prompt.contains("goal-paused"), "{prompt}");
    assert!(prompt.contains("状态=paused"), "{prompt}");
    assert!(
        !prompt.contains("goal-done") && !prompt.contains("旧目标不应出现"),
        "completed goal leaked into proactive prompt: {prompt}"
    );
    assert!(
        !prompt.contains("goal-cancelled") && !prompt.contains("取消目标不应出现"),
        "cancelled goal leaked into proactive prompt: {prompt}"
    );
    assert!(!prompt.contains("goal-secret-123"), "secret leaked: {prompt}");
    assert!(prompt.contains("***"), "redaction marker missing");
    assert!(prompt.contains('…'), "truncation marker missing");
    assert!(prompt.contains("记忆标记：用户偏好含税价"));
    let calls = inspect.context_calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert!(
        calls[0].contains("发布新版本"),
        "goal title missing from memory query: {}",
        calls[0]
    );
    assert!(calls[0].contains("整理资料"), "{}", calls[0]);
    assert!(calls[0].chars().count() <= MAX_PROACTIVE_MEMORY_QUERY_CHARS);
    superbot.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn proactive_prompt_with_max_content_and_many_goals_stays_within_budget() {
    let dir = scratch("proactive-budget");
    let now = START;
    let (superbot, _inspect, _reasoner, _requests) = make(&dir, now);
    {
        let mut inner = superbot.lock();
        inner.context_summary = Some(ContextSummary {
            text: format!(
                "摘要标记 {}",
                "摘".repeat(store::CONTEXT_SUMMARY_MAX_CHARS + 200)
            ),
            through_message_id: Some("m-0".to_string()),
            covered_messages: 1,
            updated_at: 1,
            trigger: "auto".to_string(),
        });
        inner.messages.push(Message {
            id: "m-0".to_string(),
            role: "user".to_string(),
            text: "被摘要覆盖".to_string(),
            at: 0,
            attachments: Vec::new(),
            model_text: None,
        });
        for index in 1..=20 {
            inner.messages.push(Message {
                id: format!("m-{index}"),
                role: if index % 2 == 0 { "assistant" } else { "user" }.to_string(),
                text: format!("消息 {index} {}", "内容".repeat(400)),
                at: index as i64,
                attachments: Vec::new(),
                model_text: None,
            });
        }
        inner.pending.push(Pending {
            id: "pending-1".to_string(),
            key: "k".to_string(),
            title: "待决".to_string(),
            background: "背".repeat(2_000),
            options: vec!["A".repeat(500), "B".repeat(500)],
            next: "N".repeat(500),
            at: now,
            anchor_message_id: None,
        });
        for index in 0..11 {
            inner.tasks.push(Task {
                id: format!("task-{index}"),
                kind: "action".to_string(),
                title: format!("任务 {index}"),
                status: if index == 10 { "running" } else { "completed" }.to_string(),
                detail: "细".repeat(500),
                plan: Some(vec!["步".repeat(200)]),
                step: Some(1),
                tab_id: Some("tab".to_string()),
                run_id: None,
                session_id: None,
                attachments: Vec::new(),
                anchor_message_id: None,
                created_at: 0,
            });
        }
        inner.approvals.push(ApprovalRecord {
            id: "ap-1".to_string(),
            task_id: "task-10".to_string(),
            anchor_message_id: None,
            created_at: now,
            title: "审批".to_string(),
            preview: "预".repeat(1_000),
            expires_at: now + 300_000,
            prepared: json!({}),
            tool_approval: None,
        });
        for index in 0..12 {
            inner.goals.push(Goal {
                id: format!("goal-{index:02}"),
                title: format!("目标 {index} {}", "题".repeat(200)),
                description: "述".repeat(1_500),
                status: if index % 2 == 0 { "active" } else { "paused" }.to_string(),
                steps: (0..store::MAX_GOAL_STEPS)
                    .map(|step| GoalStep {
                        text: format!("步骤 {step} {}", "步".repeat(300)),
                        status: "pending".to_string(),
                    })
                    .collect(),
                created_at: now + index as i64,
                updated_at: now + index as i64,
                anchor_message_id: None,
            });
        }
    }
    let prompt = superbot.build_proactive_prompt(now, 480);
    assert!(
        prompt.chars().count() <= MAX_PROACTIVE_PROMPT_CHARS,
        "proactive prompt exceeded 12k budget: {}",
        prompt.chars().count()
    );
    assert!(prompt.chars().count() <= 12_000);
    for section in [
        "【早期上下文摘要】",
        "【最近时间线】",
        "【未决事项】",
        "【活动任务】",
        "【待审批】",
        "【长期目标】",
        "【相关记忆】",
    ] {
        assert!(prompt.contains(section), "missing {section}");
    }
    assert!(prompt.contains("摘要标记"), "summary marker missing");
    assert!(prompt.contains("- goal-"), "goals missing from proactive prompt");
    assert!(
        prompt.contains("记忆标记：用户偏好含税价"),
        "memory section must survive the budget: {}",
        prompt.chars().count()
    );
    superbot.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn content_mode_treats_open_goals_as_meaningful_content() {
    let dir = scratch("goal-content");
    let now = utc_ms(2026, 1, 5, 2, 0); // local 10:00 (UTC+8)
    let (superbot, _inspect, reasoner, requests) = make(&dir, now);
    configure(
        &superbot,
        now,
        json!({
            "enabled": true,
            "proactive": true,
            "proactiveAutoReply": true,
            "idleMinutes": 60
        }),
    );
    {
        let mut inner = superbot.lock();
        inner.goals.push(Goal {
            id: "goal-1".to_string(),
            title: "推进发布".to_string(),
            description: "说明".to_string(),
            status: "active".to_string(),
            steps: vec![GoalStep {
                text: "准备".to_string(),
                status: "pending".to_string(),
            }],
            created_at: now,
            updated_at: now,
            anchor_message_id: None,
        });
    }
    reasoner.push(json!({ "reply": "发布目标还在第一步，下一步可以先完成准备。" }));
    let follow = superbot
        .tick(now + 60 * 60_000, 480)
        .expect("tick")
        .expect("an open goal is meaningful content for a proactive follow-up");
    assert_eq!(follow["role"], json!("followup"));
    assert_eq!(follow["text"], json!("发布目标还在第一步，下一步可以先完成准备。"));
    let captured = requests.lock().unwrap().clone();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].0, pi::PROACTIVE_SYSTEM_PROMPT);
    assert!(
        captured[0].1.contains("goal-1") && captured[0].1.contains("推进发布"),
        "{}",
        captured[0].1
    );
    superbot.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}
