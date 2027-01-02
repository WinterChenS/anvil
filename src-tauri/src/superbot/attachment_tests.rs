//! Task attachment cards: host-derived from real action results, bounded,
//! sanitized, persisted and restored after restart.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::*;

struct ScriptedBackend {
    execute_calls: Mutex<Vec<(String, bool)>>,
    execute_result: Mutex<Result<Value, String>>,
    requires_approval: bool,
}

impl ScriptedBackend {
    fn new(result: Value, requires_approval: bool) -> Arc<Self> {
        Arc::new(Self {
            execute_calls: Mutex::new(Vec::new()),
            execute_result: Mutex::new(Ok(result)),
            requires_approval,
        })
    }

    fn failing(error: &str) -> Arc<Self> {
        Arc::new(Self {
            execute_calls: Mutex::new(Vec::new()),
            execute_result: Mutex::new(Err(error.to_string())),
            requires_approval: false,
        })
    }

    fn execute_calls(&self) -> Vec<(String, bool)> {
        self.execute_calls.lock().unwrap().clone()
    }
}

impl Backend for ScriptedBackend {
    fn catalog(&self) -> Value {
        json!({ "actions": [], "capabilities": [] })
    }

    fn context(&self, _query: &str) -> Value {
        json!({ "inject": false, "memories": [] })
    }

    fn prepare(&self, name: &str, args: &Value) -> Result<Value, String> {
        Ok(json!({
            "name": name,
            "args": args,
            "requiresApproval": self.requires_approval,
            "preview": format!("动作 {name}"),
        }))
    }

    fn execute(&self, prepared: &Value, approved: bool) -> Result<Value, String> {
        let name = prepared["name"].as_str().unwrap_or_default().to_string();
        self.execute_calls.lock().unwrap().push((name, approved));
        self.execute_result.lock().unwrap().clone()
    }

    fn browser_run(
        &self,
        _goal: &str,
        _control: &std::sync::mpsc::Receiver<Value>,
        _progress: &mut dyn FnMut(Value),
    ) -> Result<Value, String> {
        Err("test: no browser".to_string())
    }

    fn emit_changed(&self) {}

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
            "superbot-attach-cards-{label}-{}-{stamp}",
            std::process::id()
        ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn make(
    dir: &PathBuf,
    backend: Arc<ScriptedBackend>,
    now: i64,
) -> (Arc<Superbot>, Arc<FakeReasoner>) {
    let backend: Arc<dyn Backend> = backend;
    let reasoner = Arc::new(FakeReasoner {
        replies: Mutex::new(VecDeque::new()),
    });
    (
        Superbot::new(dir.join("data"), backend, reasoner.clone(), now),
        reasoner,
    )
}

fn wait_until(mut check: impl FnMut() -> bool, ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(ms);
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
            || sb
                .snapshot(now)
                .ok()
                .and_then(|snap| snap["busy"].as_bool())
                == Some(false),
            3000
        ),
        "superbot never became idle"
    );
}

fn snap(sb: &Superbot, now: i64) -> Value {
    sb.snapshot(now).expect("snapshot")
}

fn file_attachment(kind: &str, name: &str, path: &str, ext: &str, label: &str) -> Value {
    json!({
        "kind": kind,
        "name": name,
        "path": path,
        "relative": format!("out/{name}"),
        "ext": ext,
        "typeLabel": label,
        "bytes": 1234,
    })
}

#[test]
fn read_session_attachments_are_sanitized_bounded_persisted_and_restored() {
    let dir = scratch("read");
    let now = 1_767_578_400_000;
    // Build real absolute paths under the OS temp dir so the host path-shape
    // checks accept valid cards on Windows as well as Unix.
    let project = std::env::temp_dir().join(format!(
        "anvil-project-{}-{now}",
        std::process::id()
    ));
    let out = project.join("out");
    let path_text = |path: &Path| path.to_string_lossy().into_owned();
    let report_path = path_text(&out.join("report.html"));
    let chart_path = path_text(&out.join("chart.png"));
    let bundle_path = path_text(&out.join("bundle.zip"));
    let parent_escape_path = path_text(&project.join("..").join("escape.txt"));
    let key_path = path_text(&project.join("key"));
    let mut attachments = vec![
        file_attachment("html", "report.html", &report_path, "html", "HTML"),
        file_attachment("image", "chart.png", &chart_path, "png", "PNG"),
        file_attachment("file", "bundle.zip", &bundle_path, "zip", "ZIP"),
        // Model-forged or malformed attachments are never trusted.
        file_attachment("file", "relative.txt", "relative/evil.txt", "txt", "TXT"),
        file_attachment("file", "parent.txt", &parent_escape_path, "txt", "TXT"),
        json!({ "kind": "credential", "path": key_path }),
    ];
    for index in 0..10 {
        attachments.push(file_attachment(
            "file",
            &format!("doc-{index}.pdf"),
            &path_text(&out.join(format!("doc-{index}.pdf"))),
            "pdf",
            "PDF",
        ));
    }
    let backend = ScriptedBackend::new(
        json!({
            "ok": true,
            "action": "read_session",
            "summary": "读取会话报告",
            "attachments": attachments,
        }),
        false,
    );
    let (sb, reasoner) = make(&dir, backend.clone(), now);
    sb.command(json!({ "type": "configure", "enabled": true }), now)
        .expect("enable");
    reasoner.replies.lock().unwrap().push_back(json!({
        "reply": "我读到了会话产物",
        "operations": [{
            "op": "action",
            "name": "read_session",
            "args": { "sessionId": "s-1", "limit": 5 }
        }]
    }));
    sb.command(json!({ "type": "send", "text": "看下报告" }), now)
        .expect("send");
    wait_idle(&sb, now);
    assert_eq!(backend.execute_calls(), vec![("read_session".to_string(), false)]);

    let snapshot = snap(&sb, now);
    let task = &snapshot["tasks"][0];
    assert_eq!(task["status"], json!("completed"));
    assert_eq!(task["detail"], json!("读取会话报告"));
    let cards = task["attachments"].as_array().expect("task attachments");
    assert_eq!(cards.len(), store::MAX_TASK_ATTACHMENTS, "{task}");
    assert_eq!(cards[0]["kind"], json!("html"));
    assert_eq!(cards[0]["name"], json!("report.html"));
    assert_eq!(cards[0]["path"], json!(report_path));
    assert_eq!(cards[0]["typeLabel"], json!("HTML"));
    assert_eq!(cards[0]["relative"], json!("out/report.html"));
    assert_eq!(cards[0]["bytes"], json!(1234));
    assert_eq!(cards[1]["kind"], json!("image"));
    assert_eq!(cards[2]["kind"], json!("file"));
    assert_eq!(cards[2]["typeLabel"], json!("ZIP"));
    for card in cards {
        assert!(card["kind"] != json!("credential"), "{card}");
        let path = card["path"].as_str().unwrap();
        assert!(Path::new(path).starts_with(&out), "{card}");
        assert!(!path.contains(".."), "{card}");
    }

    // Persisted in state.json and restored after restart.
    sb.shutdown();
    let raw = std::fs::read_to_string(dir.join("data").join("superbot").join("state.json"))
        .expect("state file");
    let saved: Value = serde_json::from_str(&raw).expect("state json");
    assert_eq!(
        saved["tasks"][0]["attachments"].as_array().unwrap().len(),
        store::MAX_TASK_ATTACHMENTS
    );
    let (restarted, _) = make(&dir, ScriptedBackend::new(json!({}), false), now + 5000);
    let restored = snap(&restarted, now + 5000);
    let restored_cards = restored["tasks"][0]["attachments"]
        .as_array()
        .expect("restored attachments");
    assert_eq!(restored_cards.len(), store::MAX_TASK_ATTACHMENTS);
    assert_eq!(restored_cards[0]["name"], json!("report.html"));
    assert_eq!(restored["tasks"][0]["status"], json!("completed"));
    restarted.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn create_schedule_result_becomes_a_schedule_attachment_after_approval() {
    let dir = scratch("schedule");
    let now = 1_767_578_400_000;
    let backend = ScriptedBackend::new(
        json!({
            "ok": true,
            "action": "create_schedule",
            "summary": "已创建定时任务",
            "schedule": {
                "id": "sc-1",
                "name": "每日站会提醒",
                "cron": "0 9 * * 1-5",
                "timeZone": "Asia/Shanghai",
                "utcOffsetMinutes": 480,
                "enabled": true,
                "permission": "readonly",
                "agentId": "default",
                "nextRunAt": "2026-01-06T01:00:00Z",
            }
        }),
        true,
    );
    let (sb, reasoner) = make(&dir, backend.clone(), now);
    sb.command(json!({ "type": "configure", "enabled": true }), now)
        .expect("enable");
    reasoner.replies.lock().unwrap().push_back(json!({
        "reply": "创建定时任务需要确认",
        "operations": [{
            "op": "action",
            "name": "create_schedule",
            "args": { "name": "每日站会提醒", "cron": "0 9 * * 1-5", "prompt": "汇总站会" }
        }]
    }));
    sb.command(json!({ "type": "send", "text": "加个每天早上的提醒" }), now)
        .expect("send");
    wait_idle(&sb, now);
    let waiting = snap(&sb, now);
    assert_eq!(waiting["tasks"][0]["status"], json!("awaiting_approval"));
    assert!(waiting["tasks"][0].get("attachments").is_none());
    let approval_id = waiting["approvals"][0]["id"].as_str().unwrap().to_string();

    sb.command(
        json!({ "type": "decide", "id": approval_id, "approve": true }),
        now + 1000,
    )
    .expect("approve");
    wait_idle(&sb, now + 1000);
    assert_eq!(
        backend.execute_calls(),
        vec![("create_schedule".to_string(), true)]
    );
    let completed = snap(&sb, now + 1000);
    let task = &completed["tasks"][0];
    assert_eq!(task["status"], json!("completed"));
    let cards = task["attachments"].as_array().expect("schedule attachment");
    assert_eq!(cards.len(), 1, "{task}");
    assert_eq!(cards[0]["kind"], json!("schedule"));
    assert_eq!(cards[0]["scheduleId"], json!("sc-1"));
    assert_eq!(cards[0]["name"], json!("每日站会提醒"));
    assert_eq!(cards[0]["cron"], json!("0 9 * * 1-5"));
    assert_eq!(cards[0]["nextRunAt"], json!("2026-01-06T01:00:00Z"));
    assert_eq!(cards[0]["detail"], json!("Asia/Shanghai"));
    assert!(cards[0].get("path").is_none());

    sb.shutdown();
    let (restarted, _) = make(&dir, ScriptedBackend::new(json!({}), false), now + 5000);
    let restored = snap(&restarted, now + 5000);
    assert_eq!(
        restored["tasks"][0]["attachments"][0]["scheduleId"],
        json!("sc-1")
    );
    restarted.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn failed_actions_never_carry_attachments_and_unknown_results_are_ignored() {
    let dir = scratch("failure");
    let now = 1_767_578_400_000;
    let backend = ScriptedBackend::failing("action failed: no artifacts");
    let (sb, reasoner) = make(&dir, backend.clone(), now);
    sb.command(json!({ "type": "configure", "enabled": true }), now)
        .expect("enable");
    reasoner.replies.lock().unwrap().push_back(json!({
        "reply": "读取失败",
        "operations": [{
            "op": "action",
            "name": "read_session",
            "args": { "sessionId": "s-missing", "limit": 5 }
        }]
    }));
    sb.command(json!({ "type": "send", "text": "读一下" }), now)
        .expect("send");
    wait_idle(&sb, now);
    let snapshot = snap(&sb, now);
    let task = &snapshot["tasks"][0];
    assert_eq!(task["status"], json!("failed"));
    assert!(task.get("attachments").is_none(), "{task}");
    assert!(
        snapshot["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["role"] == json!("system")
                && message["text"]
                    .as_str()
                    .unwrap()
                    .contains("action failed")),
        "{snapshot}"
    );

    // Unknown result payloads produce no attachments either.
    assert!(action_result_attachments(&json!({ "summary": "done" })).is_empty());
    assert!(
        action_result_attachments(&json!({
            "attachments": [{ "kind": "credential", "path": "/tmp/key" }]
        }))
        .is_empty()
    );
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}
