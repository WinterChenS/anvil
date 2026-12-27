//! Focused tests for the Super Bot memory loop: only non-empty assistant
//! replies become session conclusions; follow-ups, system lines and empty
//! replies never do.
//!
//! All state is isolated in a temporary directory with a fake backend and
//! scripted reasoner; no real Pi, browser, model or user data is touched.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::store::Pending;
use super::*;

const START: i64 = 1_700_000_000_000;

struct RecordingBackend {
    conclusions: Arc<Mutex<Vec<String>>>,
    logs: Arc<Mutex<Vec<String>>>,
}

impl Backend for RecordingBackend {
    fn catalog(&self) -> Value {
        json!({ "actions": [], "capabilities": {} })
    }

    fn context(&self, _query: &str) -> Value {
        json!({ "inject": true, "memories": [] })
    }

    fn prepare(&self, _name: &str, _args: &Value) -> Result<Value, String> {
        Err("not used in memory tests".to_string())
    }

    fn execute(&self, _prepared: &Value, _approved: bool) -> Result<Value, String> {
        Err("not used in memory tests".to_string())
    }

    fn browser_run(
        &self,
        _goal: &str,
        _control: &mpsc::Receiver<Value>,
        _progress: &mut dyn FnMut(Value),
    ) -> Result<Value, String> {
        Ok(json!({ "summary": "done", "metrics": {} }))
    }

    fn emit_changed(&self) {}

    fn bundled_pi(&self) -> Result<Arc<anvil_catalog::runtime::bundled::BundledPi>, String> {
        Err("memory tests use a scripted reasoner".to_string())
    }

    fn any_chat_running(&self) -> bool {
        false
    }

    fn log(&self, line: &str) {
        self.logs.lock().unwrap().push(line.to_string());
    }

    fn record_conclusion(&self, text: &str) {
        self.conclusions.lock().unwrap().push(text.to_string());
    }
}

struct ScriptedReasoner {
    replies: Mutex<VecDeque<Result<String, String>>>,
}

impl ScriptedReasoner {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(VecDeque::new()),
        })
    }

    fn push_value(&self, value: Value) {
        self.replies
            .lock()
            .unwrap()
            .push_back(Ok(value.to_string()));
    }

    fn push_text(&self, text: &str) {
        self.replies
            .lock()
            .unwrap()
            .push_back(Ok(text.to_string()));
    }

    fn push_err(&self, message: &str) {
        self.replies
            .lock()
            .unwrap()
            .push_back(Err(message.to_string()));
    }
}

impl Reasoner for ScriptedReasoner {
    fn reason(&self, _request: &ReasonRequest) -> Result<String, String> {
        self.replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Ok(json!({ "reply": "ok", "operations": [] }).to_string()))
    }
}

fn scratch(label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "anvil-superbot-memory-{label}-{}-{stamp}",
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

fn utc_ms(year: i64, month: i64, day: i64, hour: i64, minute: i64) -> i64 {
    let days = anvil_session::clock::days_from_civil(year, month, day);
    (days * 86_400 + hour * 3_600 + minute * 60) * 1_000
}

#[test]
fn only_non_empty_assistant_replies_are_recorded_as_session_conclusions() {
    let dir = scratch("conclusions");
    let conclusions = Arc::new(Mutex::new(Vec::new()));
    let logs = Arc::new(Mutex::new(Vec::new()));
    let backend: Arc<dyn Backend> = Arc::new(RecordingBackend {
        conclusions: Arc::clone(&conclusions),
        logs: Arc::clone(&logs),
    });
    let reasoner = ScriptedReasoner::new();
    let reasoner_trait: Arc<dyn Reasoner> = reasoner.clone();
    let superbot = Superbot::new(dir.join("data"), backend, reasoner_trait, START);
    // 2026-01-05 02:00 UTC = local 10:00 (UTC+8), inside the proactive window.
    let start = utc_ms(2026, 1, 5, 2, 0);
    superbot
        .command(
            json!({ "type": "configure", "enabled": true, "proactive": true, "idleMinutes": 60 }),
            start,
        )
        .expect("configure");

    reasoner.push_value(json!({ "reply": "第一轮结论：三个文件都在。", "operations": [] }));
    superbot
        .command(json!({ "type": "send", "text": "帮我看看仓库" }), start)
        .expect("send reply");
    wait_idle(&superbot, start);
    assert_eq!(
        conclusions.lock().unwrap().as_slice(),
        ["第一轮结论：三个文件都在。"]
    );

    // Empty and whitespace-only replies are not conclusions.
    reasoner.push_value(json!({ "reply": "   ", "operations": [] }));
    superbot
        .command(json!({ "type": "send", "text": "什么都不用说" }), start)
        .expect("send empty");
    wait_idle(&superbot, start);
    assert_eq!(conclusions.lock().unwrap().len(), 1);

    // Invalid model output is retried once; a still-invalid second output
    // becomes a system line, never a conclusion.
    reasoner.push_text("not json");
    reasoner.push_text("still not json");
    superbot
        .command(json!({ "type": "send", "text": "坏输出" }), start)
        .expect("send invalid");
    wait_idle(&superbot, start);
    assert_eq!(conclusions.lock().unwrap().len(), 1);
    let snapshot = superbot.snapshot(start).expect("snapshot");
    assert!(
        snapshot["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["role"] == json!("system")
                && message["text"].as_str().unwrap_or("").contains("模型输出无效")),
        "{snapshot}"
    );

    // A model failure is a system line too.
    reasoner.push_err("模型不可用");
    superbot
        .command(json!({ "type": "send", "text": "模型失败" }), start)
        .expect("send failure");
    wait_idle(&superbot, start);
    assert_eq!(conclusions.lock().unwrap().len(), 1);
    let snapshot = superbot.snapshot(start).expect("snapshot");
    assert!(
        snapshot["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["role"] == json!("system")
                && message["text"].as_str().unwrap_or("").contains("模型推理失败")),
        "{snapshot}"
    );

    // A proactive follow-up is not an assistant reply and is not recorded.
    {
        let mut inner = superbot.lock();
        inner.pending.push(Pending {
            id: "pending-memory".to_string(),
            key: "选择范围|小范围还是大范围".to_string(),
            title: "选择范围".to_string(),
            background: "小范围还是大范围".to_string(),
            options: vec!["小".to_string(), "大".to_string()],
            next: "请告诉我".to_string(),
            at: start,
            anchor_message_id: None,
        });
    }
    let followup = superbot
        .tick(start + 60 * 60_000, 480)
        .expect("tick")
        .expect("concrete pending fires once");
    assert_eq!(followup["role"], json!("followup"));
    assert_eq!(conclusions.lock().unwrap().len(), 1);

    superbot.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}
