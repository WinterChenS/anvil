//! Approval decision history: host-persisted, bounded, de-duplicated and
//! anchored to the assistant reply that carried the decision card.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::*;

#[derive(Default)]
struct Inspect {
    execute_calls: Mutex<Vec<(Value, bool)>>,
}

struct FakeBackend {
    inspect: Arc<Inspect>,
    host_expiry: Option<i64>,
}

impl Backend for FakeBackend {
    fn catalog(&self) -> Value {
        json!({ "actions": [], "capabilities": [] })
    }

    fn context(&self, _query: &str) -> Value {
        json!({ "inject": false, "memories": [] })
    }

    fn prepare(&self, name: &str, args: &Value) -> Result<Value, String> {
        let mut prepared = json!({
            "name": name,
            "args": args,
            "requiresApproval": true,
            "preview": "发送通知 Authorization: Bearer sk-secret-approval-preview",
        });
        if let Some(expires) = self.host_expiry {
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
        Ok(json!({ "summary": "done" }))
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
            "superbot-history-{label}-{}-{stamp}",
            std::process::id()
        ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn make(
    dir: &PathBuf,
    host_expiry: Option<i64>,
    now: i64,
) -> (Arc<Superbot>, Arc<Inspect>, Arc<FakeReasoner>) {
    let inspect = Arc::new(Inspect::default());
    let backend: Arc<dyn Backend> = Arc::new(FakeBackend {
        inspect: Arc::clone(&inspect),
        host_expiry,
    });
    let reasoner = Arc::new(FakeReasoner {
        replies: Mutex::new(VecDeque::new()),
    });
    (
        Superbot::new(dir.join("data"), backend, reasoner.clone(), now),
        inspect,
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

fn save_action(reasoner: &FakeReasoner) {
    reasoner.replies.lock().unwrap().push_back(json!({
        "reply": "需要你确认这次发送",
        "operations": [{ "op": "action", "name": "send_channel", "args": { "text": "hi" } }]
    }));
}

#[test]
fn approve_is_persisted_anchored_redacted_bounded_and_survives_restart() {
    let dir = scratch("approve");
    let now = 1_700_000_000_000;
    let (sb, inspect, reasoner) = make(&dir, None, now);
    sb.command(json!({ "type": "configure", "enabled": true }), now)
        .expect("enable");
    save_action(&reasoner);
    sb.command(json!({ "type": "send", "text": "发送通知" }), now)
        .expect("send");
    wait_idle(&sb, now);
    let before = snap(&sb, now);
    assert_eq!(before["approvalHistory"], json!([]));
    let approval_id = before["approvals"][0]["id"]
        .as_str()
        .expect("approval id")
        .to_string();
    let task_id = before["tasks"][0]["id"]
        .as_str()
        .expect("task id")
        .to_string();
    let assistant_id = before["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == json!("assistant"))
        .and_then(|message| message["id"].as_str())
        .expect("assistant message")
        .to_string();

    sb.command(
        json!({ "type": "decide", "id": approval_id, "approve": true }),
        now + 1000,
    )
    .expect("approve");
    wait_idle(&sb, now + 1000);
    assert_eq!(inspect.execute_calls.lock().unwrap().len(), 1);
    let after = snap(&sb, now + 1000);
    let history = after["approvalHistory"].as_array().unwrap();
    assert_eq!(history.len(), 1, "{after}");
    let entry = &history[0];
    assert_eq!(entry["id"], json!(approval_id));
    assert_eq!(entry["taskId"], json!(task_id));
    assert_eq!(entry["anchorMessageId"], json!(assistant_id));
    assert_eq!(entry["title"], json!("确认动作：send_channel"));
    assert_eq!(entry["decision"], json!("approved"));
    assert_eq!(entry["decidedAt"], json!(now + 1000));
    let preview = entry["preview"].as_str().unwrap();
    assert!(preview.contains("发送通知"), "{preview}");
    assert!(!preview.contains("sk-secret-approval-preview"), "{preview}");
    assert!(preview.contains("***"), "{preview}");
    assert!(entry.get("prepared").is_none());

    // Replay is refused and never adds a duplicate history row or executes.
    assert!(
        sb.command(
            json!({ "type": "decide", "id": approval_id, "approve": true }),
            now + 2000
        )
        .is_err()
    );
    assert_eq!(
        snap(&sb, now + 2000)["approvalHistory"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(inspect.execute_calls.lock().unwrap().len(), 1);

    // Persisted in state.json and restored after restart; pending approvals stay empty.
    sb.shutdown();
    let raw = std::fs::read_to_string(dir.join("data").join("superbot").join("state.json"))
        .expect("state file");
    let saved: Value = serde_json::from_str(&raw).expect("state json");
    assert_eq!(saved["approvalHistory"][0]["decision"], json!("approved"));
    assert_eq!(saved["approvalHistory"][0]["anchorMessageId"], json!(assistant_id));
    assert_eq!(saved["approvals"], json!(null));

    let (restarted, inspect2, _) = make(&dir, None, now + 5000);
    let restored = snap(&restarted, now + 5000);
    assert_eq!(restored["approvals"], json!([]));
    let history = restored["approvalHistory"].as_array().unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0]["id"], json!(approval_id));
    assert_eq!(history[0]["decision"], json!("approved"));
    assert_eq!(history[0]["anchorMessageId"], json!(assistant_id));
    assert!(
        restarted
            .command(
                json!({ "type": "decide", "id": approval_id, "approve": true }),
                now + 6000
            )
            .is_err()
    );
    assert!(inspect2.execute_calls.lock().unwrap().is_empty());
    restarted.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reject_records_nothing_executed_and_expiry_is_audited_on_prune_or_decision() {
    let dir = scratch("reject-expiry");
    let now = 1_700_000_000_000;
    let (sb, inspect, reasoner) = make(&dir, None, now);
    sb.command(json!({ "type": "configure", "enabled": true }), now)
        .expect("enable");

    // Reject: stopped task, zero executions, one rejected history row.
    save_action(&reasoner);
    sb.command(json!({ "type": "send", "text": "拒绝这次" }), now)
        .expect("send");
    wait_idle(&sb, now);
    let id = snap(&sb, now)["approvals"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    sb.command(
        json!({ "type": "decide", "id": id, "approve": false }),
        now + 10,
    )
    .expect("reject");
    wait_idle(&sb, now + 10);
    assert!(inspect.execute_calls.lock().unwrap().is_empty());
    let rejected = snap(&sb, now + 10);
    let history = rejected["approvalHistory"].as_array().unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0]["decision"], json!("rejected"));
    assert_eq!(history[0]["decidedAt"], json!(now + 10));
    assert!(
        rejected["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|task| task["status"] == json!("stopped"))
    );

    // Expiry via snapshot prune: approval removed, task stopped, expired row added.
    save_action(&reasoner);
    sb.command(json!({ "type": "send", "text": "过期这次" }), now + 20)
        .expect("send");
    wait_idle(&sb, now + 20);
    let late_id = snap(&sb, now + 20)["approvals"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let expired_at = now + 20 + APPROVAL_TTL_MS;
    let pruned = snap(&sb, expired_at);
    assert!(pruned["approvals"].as_array().unwrap().is_empty());
    let history = pruned["approvalHistory"].as_array().unwrap();
    assert_eq!(history.len(), 2, "{pruned}");
    // Newest first.
    assert_eq!(history[0]["id"], json!(late_id));
    assert_eq!(history[0]["decision"], json!("expired"));
    assert_eq!(history[0]["decidedAt"], json!(expired_at));
    let waiting = pruned["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["status"] == json!("stopped") && task["detail"] == json!("审批已过期"));
    assert!(waiting.is_some(), "{pruned}");
    assert!(sb.command(json!({ "type": "decide", "id": late_id, "approve": true }), expired_at).is_err());
    assert_eq!(
        snap(&sb, expired_at)["approvalHistory"]
            .as_array()
            .unwrap()
            .len(),
        2,
        "late decide must not duplicate the expiry row"
    );

    // Expiry via decide at the deadline also records expired without executing.
    save_action(&reasoner);
    sb.command(json!({ "type": "send", "text": "到期决定" }), now + 1000)
        .expect("send");
    wait_idle(&sb, now + 1000);
    let deadline_id = snap(&sb, now + 1000)["approvals"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let deadline = now + 1000 + APPROVAL_TTL_MS;
    assert!(
        sb.command(
            json!({ "type": "decide", "id": deadline_id, "approve": true }),
            deadline
        )
        .is_err()
    );
    let decided_expired = snap(&sb, deadline);
    let history = decided_expired["approvalHistory"].as_array().unwrap();
    assert_eq!(history.len(), 3);
    assert_eq!(history[0]["id"], json!(deadline_id));
    assert_eq!(history[0]["decision"], json!("expired"));
    assert_eq!(history[0]["decidedAt"], json!(deadline));
    assert!(inspect.execute_calls.lock().unwrap().is_empty());
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn history_is_deduplicated_by_id_and_bounded_to_100_oldest_trimmed() {
    let mut inner = Inner::from_persisted(Persisted::default(), 0);
    let record = |id: &str| ApprovalRecord {
        id: id.to_string(),
        task_id: format!("task-{id}"),
        anchor_message_id: Some("msg-1".to_string()),
        created_at: 0,
        title: "确认动作：write".to_string(),
        preview: "写入预览".to_string(),
        expires_at: 100,
        prepared: json!({ "token": "never-persisted" }),
    };
    record_approval_history(&mut inner, &record("ap-0"), "approved", 1);
    record_approval_history(&mut inner, &record("ap-0"), "rejected", 2);
    assert_eq!(inner.approval_history.len(), 1);
    assert_eq!(inner.approval_history[0].decision, "approved");
    for index in 1..(store::MAX_APPROVAL_HISTORY + 5) {
        let id = format!("ap-{index}");
        record_approval_history(&mut inner, &record(&id), "rejected", index as i64);
    }
    assert_eq!(inner.approval_history.len(), store::MAX_APPROVAL_HISTORY);
    assert_eq!(inner.approval_history[0].id, "ap-5");
    assert_eq!(
        inner.approval_history.last().unwrap().id,
        format!("ap-{}", store::MAX_APPROVAL_HISTORY + 4)
    );
    let persisted = inner.to_persisted();
    let encoded = serde_json::to_string(&persisted).unwrap();
    assert!(!encoded.contains("never-persisted"));
    assert!(!encoded.contains("token"));
    let mut reloaded: Persisted = serde_json::from_str(&encoded).unwrap();
    reloaded.bound();
    assert_eq!(reloaded.approval_history.len(), store::MAX_APPROVAL_HISTORY);
}
