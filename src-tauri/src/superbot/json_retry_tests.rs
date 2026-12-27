//! One bounded retry when the coordinator model violates the top-level JSON
//! envelope: same turn, same system prompt and attachments plus one explicit
//! format reminder. Every test uses an isolated data directory and a scripted
//! reasoner; no real Pi, network or user data is touched.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::*;

struct SilentBackend {
    emits: Arc<AtomicUsize>,
    logs: Arc<Mutex<Vec<String>>>,
}

impl SilentBackend {
    fn new() -> (Arc<Self>, Arc<AtomicUsize>, Arc<Mutex<Vec<String>>>) {
        let emits = Arc::new(AtomicUsize::new(0));
        let logs = Arc::new(Mutex::new(Vec::new()));
        (
            Arc::new(Self {
                emits: Arc::clone(&emits),
                logs: Arc::clone(&logs),
            }),
            emits,
            logs,
        )
    }
}

impl Backend for SilentBackend {
    fn catalog(&self) -> Value {
        json!({ "actions": [], "capabilities": { "chat": "read", "browser": "guided" } })
    }

    fn context(&self, _query: &str) -> Value {
        json!({ "inject": false, "memories": [] })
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
        Err(format!("unexpected browser run: {goal}"))
    }

    fn emit_changed(&self) {
        self.emits.fetch_add(1, Ordering::SeqCst);
    }

    fn bundled_pi(&self) -> Result<Arc<anvil_catalog::runtime::bundled::BundledPi>, String> {
        Err("json retry tests use a scripted reasoner".to_string())
    }

    fn any_chat_running(&self) -> bool {
        false
    }

    fn log(&self, line: &str) {
        self.logs.lock().unwrap().push(line.to_string());
    }
}

#[derive(Debug, Clone)]
struct RequestLog {
    system: String,
    prompt: String,
    attachments: Vec<PathBuf>,
}

enum Script {
    Text(Result<String, String>),
    Blocked {
        entered: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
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

    fn push_text(&self, text: impl Into<String>) {
        self.scripts
            .lock()
            .unwrap()
            .push_back(Script::Text(Ok(text.into())));
    }

    fn push_value(&self, value: Value) {
        self.push_text(value.to_string());
    }

    fn push_blocked(
        &self,
        entered: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
        result: Result<String, String>,
    ) {
        self.scripts.lock().unwrap().push_back(Script::Blocked {
            entered,
            release,
            result,
        });
    }
}

impl Reasoner for ScriptedReasoner {
    fn reason(&self, request: &ReasonRequest) -> Result<String, String> {
        self.requests.lock().unwrap().push(RequestLog {
            system: request.system.clone(),
            prompt: request.prompt.clone(),
            attachments: request.attachments.clone(),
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

fn scratch(label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "anvil-superbot-json-retry-{label}-{}-{stamp}",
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

fn snapshot(sb: &Superbot, now: i64) -> Value {
    sb.snapshot(now).expect("snapshot")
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

fn enable(sb: &Superbot, now: i64) {
    sb.command(json!({ "type": "configure", "enabled": true }), now)
        .expect("enable");
}

fn make(
    label: &str,
) -> (
    Arc<Superbot>,
    Arc<ScriptedReasoner>,
    Arc<Mutex<Vec<RequestLog>>>,
    PathBuf,
) {
    let dir = scratch(label);
    let (backend, _emits, _logs) = SilentBackend::new();
    let (reasoner, requests) = ScriptedReasoner::new();
    let reasoner_trait: Arc<dyn Reasoner> = reasoner.clone();
    let sb = Superbot::new(dir.join("data"), backend, reasoner_trait, 1_000);
    (sb, reasoner, requests, dir)
}

fn png_header() -> Vec<u8> {
    let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    bytes.extend_from_slice(&13u32.to_be_bytes());
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&1u32.to_be_bytes());
    bytes.extend_from_slice(&1u32.to_be_bytes());
    bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
    bytes
}

#[test]
fn non_json_output_retries_once_and_applies_the_second_plan() {
    let (sb, reasoner, requests, dir) = make("retry-valid");
    let now = 1_000;
    enable(&sb, now);
    reasoner.push_text("这不是 JSON");
    reasoner.push_value(json!({
        "reply": "网页任务已完成，结论见下。",
        "operations": [{
            "op": "pending",
            "title": "是否继续",
            "background": "任务已完成",
            "options": ["继续", "停止"],
            "next": "等待用户选择"
        }]
    }));
    sb.command(json!({ "type": "send", "text": "汇报网页结果" }), now)
        .expect("send");
    wait_idle(&sb, now);

    let log = requests.lock().unwrap().clone();
    assert_eq!(log.len(), 2, "exactly one retry: {log:?}");
    assert_eq!(log[0].system, log[1].system);
    assert_eq!(
        log[1].prompt,
        format!("{}{}", log[0].prompt, pi::PLAN_RETRY_REMINDER)
    );
    assert!(log[1].prompt.contains("【格式提醒】"));
    assert!(log[0].prompt.contains("汇报网页结果"));

    let snap = snapshot(&sb, now);
    assert_eq!(
        role_texts(&snap, "assistant"),
        vec!["网页任务已完成，结论见下。"]
    );
    assert!(role_texts(&snap, "system").is_empty(), "{snap}");
    let pending = snap["pending"].as_array().unwrap();
    assert_eq!(pending.len(), 1, "operation applied once: {snap}");
    assert_eq!(pending[0]["title"], json!("是否继续"));
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn second_invalid_output_reports_one_system_error_without_side_effects() {
    let (sb, reasoner, requests, dir) = make("retry-invalid");
    let now = 1_000;
    enable(&sb, now);
    reasoner.push_value(json!({ "reply": 5, "operations": [] }));
    reasoner.push_text("仍然不是 JSON");
    sb.command(json!({ "type": "send", "text": "汇报" }), now)
        .expect("send");
    wait_idle(&sb, now);

    assert_eq!(requests.lock().unwrap().len(), 2, "bounded to one retry");
    let snap = snapshot(&sb, now);
    assert!(role_texts(&snap, "assistant").is_empty(), "{snap}");
    let systems = role_texts(&snap, "system");
    assert_eq!(systems.len(), 1, "one final error only: {systems:?}");
    assert!(systems[0].contains("模型输出无效"), "{systems:?}");
    assert!(snap["pending"].as_array().unwrap().is_empty(), "{snap}");
    assert!(snap["tasks"].as_array().unwrap().is_empty(), "{snap}");
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn valid_first_plan_is_applied_without_retry() {
    let (sb, reasoner, requests, dir) = make("valid-first");
    let now = 1_000;
    enable(&sb, now);
    reasoner.push_value(json!({ "reply": "直接完成。", "operations": [] }));
    sb.command(json!({ "type": "send", "text": "你好" }), now)
        .expect("send");
    wait_idle(&sb, now);

    assert_eq!(requests.lock().unwrap().len(), 1);
    let snap = snapshot(&sb, now);
    assert_eq!(role_texts(&snap, "assistant"), vec!["直接完成。"]);
    assert!(role_texts(&snap, "system").is_empty(), "{snap}");
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn invalid_operation_entries_stay_lenient_and_do_not_retry() {
    let (sb, reasoner, requests, dir) = make("invalid-ops");
    let now = 1_000;
    enable(&sb, now);
    reasoner.push_value(json!({
        "reply": "继续推进。",
        "operations": [
            { "op": "decide", "id": "ap-1", "approve": true },
            { "op": "pending", "title": "缺少选项", "background": "b", "options": [], "next": "n" }
        ]
    }));
    sb.command(json!({ "type": "send", "text": "继续" }), now)
        .expect("send");
    wait_idle(&sb, now);

    assert_eq!(
        requests.lock().unwrap().len(),
        1,
        "valid envelope never retries"
    );
    let snap = snapshot(&sb, now);
    assert_eq!(role_texts(&snap, "assistant"), vec!["继续推进。"]);
    let systems = role_texts(&snap, "system");
    assert_eq!(systems.len(), 2, "each invalid entry ignored: {systems:?}");
    assert!(systems.iter().all(|line| line.contains("已忽略无效操作")));
    assert!(snap["pending"].as_array().unwrap().is_empty(), "{snap}");
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn valid_empty_reply_applies_without_retry_or_message() {
    let (sb, reasoner, requests, dir) = make("empty-reply");
    let now = 1_000;
    enable(&sb, now);
    reasoner.push_value(json!({ "reply": "", "operations": [] }));
    sb.command(json!({ "type": "send", "text": "什么都不用说" }), now)
        .expect("send");
    wait_idle(&sb, now);

    assert_eq!(requests.lock().unwrap().len(), 1);
    let snap = snapshot(&sb, now);
    assert!(role_texts(&snap, "assistant").is_empty(), "{snap}");
    assert!(role_texts(&snap, "system").is_empty(), "{snap}");
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn retry_preserves_attachments_and_original_prompt() {
    let (sb, reasoner, requests, dir) = make("attachments");
    let image_path = dir.join("shot.png");
    std::fs::write(&image_path, png_header()).expect("write image");
    let canonical = std::fs::canonicalize(&image_path).expect("canonical image");
    let now = 1_000;
    enable(&sb, now);
    reasoner.push_text("第一次违规");
    reasoner.push_value(json!({ "reply": "看到了图片。", "operations": [] }));
    sb.command(
        json!({
            "type": "send",
            "text": "查看这张图片",
            "attachments": [{ "kind": "file", "path": canonical.to_string_lossy() }]
        }),
        now,
    )
    .expect("send with image");
    wait_idle(&sb, now);

    let log = requests.lock().unwrap().clone();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].attachments, vec![canonical.clone()]);
    assert_eq!(log[1].attachments, log[0].attachments);
    assert_eq!(
        log[1].prompt,
        format!("{}{}", log[0].prompt, pi::PLAN_RETRY_REMINDER)
    );
    assert!(log[1].prompt.contains("【用户附件】"));
    let snap = snapshot(&sb, now);
    assert_eq!(role_texts(&snap, "assistant"), vec!["看到了图片。"]);
    assert!(role_texts(&snap, "system").is_empty(), "{snap}");
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn disabling_between_attempts_stops_without_retry_or_message() {
    let (sb, reasoner, requests, dir) = make("disabled-between");
    let now = 1_000;
    enable(&sb, now);
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    reasoner.push_blocked(entered_tx, release_rx, Ok("第一次违规".to_string()));
    sb.command(json!({ "type": "send", "text": "继续" }), now)
        .expect("send");
    entered_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("first attempt started");
    sb.command(json!({ "type": "configure", "enabled": false }), now)
        .expect("disable");
    release_tx.send(()).expect("release first attempt");
    wait_idle(&sb, now);

    assert_eq!(
        requests.lock().unwrap().len(),
        1,
        "disabled host must not retry"
    );
    let snap = snapshot(&sb, now);
    assert!(role_texts(&snap, "assistant").is_empty(), "{snap}");
    assert!(role_texts(&snap, "system").is_empty(), "{snap}");
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn shutdown_between_attempts_stops_without_retry_or_message() {
    let (sb, reasoner, requests, dir) = make("shutdown-between");
    let now = 1_000;
    enable(&sb, now);
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    reasoner.push_blocked(entered_tx, release_rx, Ok("第一次违规".to_string()));
    sb.command(json!({ "type": "send", "text": "继续" }), now)
        .expect("send");
    entered_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("first attempt started");

    let shutting_down = Arc::clone(&sb);
    let join = std::thread::spawn(move || shutting_down.shutdown());
    assert!(
        wait_until(|| sb.shutdown.load(Ordering::SeqCst), 3_000),
        "shutdown flag was not set"
    );
    release_tx.send(()).expect("release first attempt");
    join.join().expect("shutdown thread");

    assert_eq!(
        requests.lock().unwrap().len(),
        1,
        "shutdown host must not retry"
    );
    let snap = snapshot(&sb, now);
    assert!(role_texts(&snap, "assistant").is_empty(), "{snap}");
    assert!(role_texts(&snap, "system").is_empty(), "{snap}");
    let _ = std::fs::remove_dir_all(&dir);
}
