//! SUPERBOT-GATE integration tests for cross-module coordinator contracts.
//!
//! These cover fixes made during the gate review: an idle coordinator must not
//! create storage on shutdown, shutdown must still persist cancellation of
//! live work, and approval expiry must follow the host-issued `expiresAt` from
//! `actions::prepare`.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::*;

#[derive(Default)]
struct FakeInspect {
    prepare_calls: Mutex<Vec<(String, Value)>>,
    execute_calls: Mutex<Vec<(Value, bool)>>,
    browser_started: Mutex<Vec<String>>,
    emits: Mutex<u64>,
    prepared_expires_at: Mutex<Option<i64>>,
}

struct FakeBackend {
    inspect: Arc<FakeInspect>,
}

impl Backend for FakeBackend {
    fn catalog(&self) -> Value {
        json!({ "actions": [], "capabilities": [] })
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
        let mut prepared = json!({
            "name": name,
            "args": args,
            "requiresApproval": name == "write",
            "preview": if name == "write" { "写入预览" } else { "读取" },
        });
        if let Some(expires) = *self.inspect.prepared_expires_at.lock().unwrap() {
            prepared["expiresAt"] = json!(expires);
        }
        Ok(prepared)
    }

    fn execute(&self, prepared: &Value, approved: bool) -> Result<Value, String> {
        self.inspect
            .execute_calls
            .lock()
            .unwrap()
            .push((prepared.clone(), approved));
        Ok(json!({ "summary": "ok" }))
    }

    fn browser_run(
        &self,
        goal: &str,
        control: &mpsc::Receiver<Value>,
        _progress: &mut dyn FnMut(Value),
    ) -> Result<Value, String> {
        self.inspect
            .browser_started
            .lock()
            .unwrap()
            .push(goal.to_string());
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match control.recv_timeout(Duration::from_millis(20)) {
                Ok(value) if value.get("type").and_then(Value::as_str) == Some("stop") => {
                    return Ok(json!({ "summary": "stopped by host", "metrics": {} }));
                }
                Ok(_) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("control disconnected".to_string());
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if Instant::now() >= deadline {
                        return Err("test browser never received stop".to_string());
                    }
                }
            }
        }
    }

    fn emit_changed(&self) {
        *self.inspect.emits.lock().unwrap() += 1;
    }

    fn bundled_pi(&self) -> Result<Arc<anvil_catalog::runtime::bundled::BundledPi>, String> {
        Err("test: no bundled Pi".to_string())
    }

    fn any_chat_running(&self) -> bool {
        false
    }

    fn log(&self, _line: &str) {}
}

struct FakeReasoner {
    replies: Mutex<VecDeque<Value>>,
}

impl Reasoner for FakeReasoner {
    fn reason(&self, _request: &ReasonRequest) -> Result<String, String> {
        self.replies
            .lock()
            .unwrap()
            .pop_front()
            .map(|value| value.to_string())
            .ok_or_else(|| "test: no scripted reply".to_string())
    }
}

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
            "superbot-gate-{label}-{}-{stamp}",
            std::process::id()
        ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn make(
    dir: &PathBuf,
    prepared_expires_at: Option<i64>,
) -> (Arc<Superbot>, Arc<FakeInspect>, Arc<FakeReasoner>) {
    let inspect = Arc::new(FakeInspect::default());
    *inspect.prepared_expires_at.lock().unwrap() = prepared_expires_at;
    let backend: Arc<dyn Backend> = Arc::new(FakeBackend {
        inspect: Arc::clone(&inspect),
    });
    let reasoner = Arc::new(FakeReasoner {
        replies: Mutex::new(VecDeque::new()),
    });
    let reasoner_trait: Arc<dyn Reasoner> = reasoner.clone();
    let superbot = Superbot::new(dir.join("data"), backend, reasoner_trait, 1_000_000);
    (superbot, inspect, reasoner)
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

fn utc_ms(year: i64, month: i64, day: i64, hour: i64, minute: i64) -> i64 {
    let days = anvil_session::clock::days_from_civil(year, month, day);
    (days * 86_400 + hour * 3_600 + minute * 60) * 1_000
}

fn wait_idle(superbot: &Superbot, now: i64) {
    assert!(
        wait_until(
            || superbot
                .snapshot(now)
                .map(|snap| snap["busy"] == json!(false))
                .unwrap_or(false),
            3000
        ),
        "superbot did not become idle"
    );
}

#[test]
fn shutdown_of_idle_default_coordinator_creates_no_storage() {
    let dir = scratch("shutdown-idle");
    let (superbot, inspect, _) = make(&dir, None);
    let snap = superbot.snapshot(1_000_000).expect("snapshot");
    assert_eq!(snap["enabled"], json!(true));
    assert_eq!(snap["proactive"], json!(false));
    assert!(
        !dir.join("data").join("superbot").exists(),
        "idle default snapshot must not create storage"
    );
    superbot.shutdown();
    assert!(
        !dir.join("data").join("superbot").exists(),
        "shutdown of an idle coordinator must not create storage"
    );
    assert_eq!(*inspect.emits.lock().unwrap(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn shutdown_still_persists_cancelled_live_work() {
    let dir = scratch("shutdown-live");
    let (superbot, inspect, reasoner) = make(&dir, None);
    superbot
        .command(json!({ "type": "configure", "enabled": true }), 1_000_000)
        .expect("enable");
    reasoner.replies.lock().unwrap().push_back(json!({
        "reply": "开始网页任务",
        "operations": [{ "op": "browser", "title": "页面任务", "goal": "打开示例页面" }]
    }));
    superbot
        .command(json!({ "type": "send", "text": "开始" }), 1_000_000)
        .expect("send");
    assert!(
        wait_until(
            || !inspect.browser_started.lock().unwrap().is_empty(),
            3000
        ),
        "browser task must start before shutdown"
    );
    superbot.shutdown();
    let state = std::fs::read_to_string(dir.join("data").join("superbot").join("state.json"))
        .expect("live work cancellation must be persisted");
    let persisted: Value = serde_json::from_str(&state).expect("json state");
    let task = &persisted["tasks"][0];
    assert_eq!(task["kind"], json!("browser"));
    assert_eq!(task["status"], json!("stopped"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn approval_expiry_prefers_host_issued_prepared_expiry() {
    let dir = scratch("approval-expiry");
    let host_expiry = 2_000_000;
    let (superbot, inspect, reasoner) = make(&dir, Some(host_expiry));
    superbot
        .command(json!({ "type": "configure", "enabled": true }), 1_000_000)
        .expect("enable");

    // First round: expires exactly when the host-issued expiry passes, not at
    // input-time + the local default TTL.
    reasoner.replies.lock().unwrap().push_back(json!({
        "operations": [{ "op": "action", "name": "write", "args": { "target": "a" } }]
    }));
    superbot
        .command(json!({ "type": "send", "text": "执行写入" }), 1_000_000)
        .expect("send");
    assert!(wait_until(
        || superbot
            .snapshot(1_000_001)
            .map(|snap| !snap["approvals"].as_array().unwrap().is_empty())
            .unwrap_or(false),
        3000
    ));
    let snap = superbot.snapshot(1_000_001).expect("snapshot");
    let approval = &snap["approvals"][0];
    assert_eq!(approval["expiresAt"], json!(host_expiry));
    let id = approval["id"].as_str().expect("approval id").to_string();
    let error = superbot
        .command(
            json!({ "type": "decide", "id": id, "approve": true }),
            host_expiry,
        )
        .expect_err("decision at the host expiry must be refused");
    assert!(error.contains("过期"), "{error}");
    assert!(inspect.execute_calls.lock().unwrap().is_empty());

    // Second round: just before the host expiry the one-time approval runs.
    reasoner.replies.lock().unwrap().push_back(json!({
        "operations": [{ "op": "action", "name": "write", "args": { "target": "b" } }]
    }));
    superbot
        .command(
            json!({ "type": "send", "text": "再执行一次写入" }),
            1_000_010,
        )
        .expect("send second");
    assert!(wait_until(
        || superbot
            .snapshot(1_000_011)
            .map(|snap| !snap["approvals"].as_array().unwrap().is_empty())
            .unwrap_or(false),
        3000
    ));
    let snap = superbot.snapshot(1_000_011).expect("snapshot");
    let id = snap["approvals"][0]["id"]
        .as_str()
        .expect("approval id")
        .to_string();
    superbot
        .command(
            json!({ "type": "decide", "id": id, "approve": true }),
            host_expiry - 1,
        )
        .expect("approval before host expiry must succeed");
    assert!(wait_until(
        || superbot
            .snapshot(1_000_012)
            .map(|snap| snap["busy"] == json!(false))
            .unwrap_or(false),
        3000
    ));
    let calls = inspect.execute_calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].1, "approved action must execute with approved=true");
    superbot.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cleared_pending_is_not_followed_even_after_restart() {
    let dir = scratch("idle-clear");
    let (superbot, _inspect, reasoner) = make(&dir, None);
    let start = utc_ms(2026, 1, 5, 2, 0); // local 10:00 (UTC+8)
    superbot
        .command(
            json!({ "type": "configure", "enabled": true, "proactive": true, "idleMinutes": 60 }),
            start,
        )
        .expect("configure");
    reasoner.replies.lock().unwrap().push_back(json!({
        "operations": [{
            "op": "pending",
            "title": "选择范围",
            "background": "小范围或大范围",
            "options": ["小", "大"],
            "next": "请选择"
        }]
    }));
    superbot
        .command(json!({ "type": "send", "text": "先记录待决" }), start)
        .expect("send");
    wait_idle(&superbot, start);
    // Before the idle threshold nothing fires.
    assert!(superbot.tick(start + 30 * 60_000, 480).unwrap().is_none());

    // The main Bot clears the pending item (user no longer needs a reminder).
    let cleared_at = start + 1_000;
    reasoner.replies.lock().unwrap().push_back(json!({
        "operations": [{ "op": "clear_pending", "id": "pending-2" }]
    }));
    superbot
        .command(json!({ "type": "send", "text": "已经决定，不用提醒" }), cleared_at)
        .expect("send clear");
    wait_idle(&superbot, cleared_at);
    assert!(
        superbot
            .tick(cleared_at + 60 * 60_000, 480)
            .unwrap()
            .is_none(),
        "a cleared pending item must not be followed"
    );

    superbot.shutdown();
    let (restarted, _inspect2, _reasoner2) = make(&dir, None);
    let next_day = utc_ms(2026, 1, 6, 2, 0);
    assert!(
        restarted.tick(next_day, 480).unwrap().is_none(),
        "restart must not resurrect a cleared pending item"
    );
    let snap = restarted.snapshot(next_day).expect("snapshot");
    assert!(
        !snap["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["role"] == json!("followup")),
        "{snap}"
    );
    restarted.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}
