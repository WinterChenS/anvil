//! Structured pending decisions: host-exposed choices, `choose_pending`,
//! real user echo/queueing, persisted choice history and proactive de-dupe.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::*;

struct RecordingReasoner {
    replies: Mutex<VecDeque<Value>>,
    requests: Mutex<Vec<ReasonRequest>>,
}

impl Reasoner for RecordingReasoner {
    fn reason(&self, request: &ReasonRequest) -> Result<String, String> {
        self.requests.lock().unwrap().push(request.clone());
        self.replies
            .lock()
            .unwrap()
            .pop_front()
            .map(|value| value.to_string())
            .ok_or_else(|| "test: no scripted reply".to_string())
    }
}

struct SilentBackend;

impl Backend for SilentBackend {
    fn catalog(&self) -> Value {
        json!({ "actions": [], "capabilities": [] })
    }

    fn context(&self, _query: &str) -> Value {
        json!({ "inject": false, "memories": [] })
    }

    fn prepare(&self, name: &str, args: &Value) -> Result<Value, String> {
        Ok(json!({ "name": name, "args": args, "requiresApproval": false, "preview": "" }))
    }

    fn execute(&self, _prepared: &Value, _approved: bool) -> Result<Value, String> {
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
            "superbot-pending-{label}-{}-{stamp}",
            std::process::id()
        ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn make(dir: &PathBuf, now: i64) -> (Arc<Superbot>, Arc<RecordingReasoner>) {
    let backend: Arc<dyn Backend> = Arc::new(SilentBackend);
    let reasoner = Arc::new(RecordingReasoner {
        replies: Mutex::new(VecDeque::new()),
        requests: Mutex::new(Vec::new()),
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

fn push_pending(reasoner: &RecordingReasoner, title: &str, options: &[&str]) {
    reasoner.replies.lock().unwrap().push_back(json!({
        "reply": format!("请决定：{title}"),
        "operations": [{
            "op": "pending",
            "title": title,
            "background": format!("{title} 的背景差异 12% API_KEY=sk-secret-pending"),
            "options": options,
            "next": "决定后继续执行",
        }]
    }));
}

fn user_texts(snapshot: &Value) -> Vec<String> {
    snapshot["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == json!("user"))
        .filter_map(|message| message["text"].as_str().map(str::to_string))
        .collect()
}

#[test]
fn snapshot_exposes_structured_pending_anchored_bounded_and_redacted() {
    let dir = scratch("snapshot");
    let now = 1_700_000_000_000;
    let (sb, reasoner) = make(&dir, now);
    sb.command(json!({ "type": "configure", "enabled": true }), now)
        .expect("enable");
    push_pending(&reasoner, "选择供应商", &["选 A", "选 B"]);
    sb.command(json!({ "type": "send", "text": "比完价了" }), now)
        .expect("send");
    wait_idle(&sb, now);

    let snapshot = snap(&sb, now);
    let pending = snapshot["pending"].as_array().unwrap();
    assert_eq!(pending.len(), 1, "{snapshot}");
    let item = &pending[0];
    let assistant_id = snapshot["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == json!("assistant"))
        .and_then(|message| message["id"].as_str())
        .expect("assistant id");
    assert_eq!(item["title"], json!("选择供应商"));
    assert_eq!(item["options"], json!(["选 A", "选 B"]));
    assert_eq!(item["next"], json!("决定后继续执行"));
    assert_eq!(item["at"], json!(now));
    assert_eq!(item["anchorMessageId"], json!(assistant_id));
    let background = item["background"].as_str().unwrap();
    assert!(background.contains("背景差异 12%"), "{background}");
    assert!(!background.contains("sk-secret-pending"), "{background}");
    assert!(item.get("key").is_none(), "internal content key must stay hidden");
    assert_eq!(snapshot["pendingHistory"], json!([]));

    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn choose_pending_is_atomic_echoes_user_message_queues_a_turn_and_skips_proactive() {
    let dir = scratch("choose");
    // 2026-01-05 02:00 UTC = local 10:00 (UTC+8), inside the daytime window.
    let now = 1_767_578_400_000;
    let (sb, reasoner) = make(&dir, now);
    sb.command(
        json!({ "type": "configure", "enabled": true, "proactive": true, "idleMinutes": 1 }),
        now,
    )
    .expect("enable");
    push_pending(&reasoner, "选择供应商", &["选 A", "选 B"]);
    sb.command(json!({ "type": "send", "text": "比完价了" }), now)
        .expect("send");
    wait_idle(&sb, now);
    let before = snap(&sb, now);
    let id = before["pending"][0]["id"].as_str().unwrap().to_string();
    let anchor = before["pending"][0]["anchorMessageId"].as_str().unwrap().to_string();
    let user_count = user_texts(&before).len();
    let request_count = reasoner.requests.lock().unwrap().len();

    // Invalid requests are rejected before any side effect.
    for invalid in [
        json!({ "type": "choose_pending", "id": "pending-missing", "optionIndex": 0 }),
        json!({ "type": "choose_pending", "id": id, "optionIndex": 2 }),
        json!({ "type": "choose_pending", "id": id, "optionIndex": -1 }),
        json!({ "type": "choose_pending", "id": id, "optionIndex": "1" }),
        json!({ "type": "choose_pending", "id": id, "optionIndex": 1.5 }),
        json!({ "type": "choose_pending", "id": id }),
    ] {
        assert!(sb.command(invalid.clone(), now + 1000).is_err(), "{invalid}");
    }
    let unchanged = snap(&sb, now + 1000);
    assert_eq!(unchanged["pending"].as_array().unwrap().len(), 1);
    assert_eq!(unchanged["pendingHistory"], json!([]));
    assert_eq!(user_texts(&unchanged).len(), user_count);
    assert_eq!(reasoner.requests.lock().unwrap().len(), request_count);

    // The real command appends a user message and queues one real model turn.
    reasoner
        .replies
        .lock()
        .unwrap()
        .push_back(json!({ "reply": "收到，按选 B 继续", "operations": [] }));
    let after = sb
        .command(
            json!({ "type": "choose_pending", "id": id, "optionIndex": 1 }),
            now + 1000,
        )
        .expect("choose");
    assert!(after["pending"].as_array().unwrap().is_empty(), "{after}");
    let history = after["pendingHistory"].as_array().unwrap();
    assert_eq!(history.len(), 1, "{after}");
    assert_eq!(history[0]["id"], json!(id));
    assert_eq!(history[0]["title"], json!("选择供应商"));
    assert_eq!(history[0]["options"], json!(["选 A", "选 B"]));
    assert_eq!(history[0]["selectedIndex"], json!(1));
    assert_eq!(history[0]["selectedText"], json!("选 B"));
    assert_eq!(history[0]["anchorMessageId"], json!(anchor));
    assert_eq!(history[0]["at"], json!(now + 1000));
    assert!(!history[0]["background"].as_str().unwrap().contains("sk-secret-pending"));
    let texts = user_texts(&after);
    assert_eq!(texts.len(), user_count + 1);
    assert_eq!(texts.last().unwrap(), "选 B");

    wait_idle(&sb, now + 1000);
    let settled = snap(&sb, now + 1000);
    assert!(
        settled["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["role"] == json!("assistant")
                && message["text"] == json!("收到，按选 B 继续")),
        "{settled}"
    );
    let requests = reasoner.requests.lock().unwrap();
    assert_eq!(requests.len(), request_count + 1);
    assert!(
        requests.last().unwrap().prompt.contains("【当前输入】\n选 B"),
        "{}",
        requests.last().unwrap().prompt
    );
    drop(requests);

    // Replay is refused with no side effects.
    assert!(
        sb.command(
            json!({ "type": "choose_pending", "id": id, "optionIndex": 0 }),
            now + 2000
        )
        .is_err()
    );
    let replayed = snap(&sb, now + 2000);
    assert_eq!(replayed["pendingHistory"].as_array().unwrap().len(), 1);
    assert_eq!(user_texts(&replayed).len(), user_count + 1);
    assert_eq!(reasoner.requests.lock().unwrap().len(), request_count + 1);

    // Proactive follow-up is skipped for the chosen item; re-adding the same
    // content key still does not trigger a reminder because choosing marks it
    // followed.
    assert!(sb.tick(now + 10 * 60_000, 480).unwrap().is_none());
    push_pending(&reasoner, "选择供应商", &["选 A", "选 B"]);
    sb.command(json!({ "type": "send", "text": "重新记录" }), now + 3 * 60_000)
        .expect("send again");
    wait_idle(&sb, now + 3 * 60_000);
    assert!(sb.tick(now + 20 * 60_000, 480).unwrap().is_none());

    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn choose_pending_rejects_disabled_and_full_queue_without_touching_pending() {
    let dir = scratch("guards");
    let now = 1_700_000_000_000;
    let (sb, reasoner) = make(&dir, now);
    sb.command(json!({ "type": "configure", "enabled": false }), now)
        .expect("disable explicitly");
    // Let the freshly spawned worker thread reach its parked wait before the
    // synthetic queue is filled; under a parallel full test run the worker can
    // otherwise start late and pop an item before the full-queue guard runs.
    std::thread::sleep(Duration::from_millis(50));
    {
        let mut inner = sb.lock();
        inner.pending.push(Pending {
            id: "pending-1".to_string(),
            key: "选择|背景".to_string(),
            title: "选择".to_string(),
            background: "背景".to_string(),
            options: vec!["A".to_string(), "B".to_string()],
            next: "继续".to_string(),
            at: now,
            anchor_message_id: None,
        });
        inner.bound();
    }
    // Disabled: rejected before any mutation.
    assert!(
        sb.command(
            json!({ "type": "choose_pending", "id": "pending-1", "optionIndex": 0 }),
            now + 1
        )
        .is_err()
    );
    // Enable and fill the queue under one lock without waking the worker, so
    // the full-queue guard is deterministic.
    {
        let mut inner = sb.lock();
        inner.config.enabled = true;
        for index in 0..MAX_QUEUED_USER {
            inner.queue_user.push_back(QueuedInput {
                text: format!("queued-{index}"),
                at: now,
                attachments: Vec::new(),
                message_id: None,
            });
        }
    }
    assert!(
        sb.command(
            json!({ "type": "choose_pending", "id": "pending-1", "optionIndex": 0 }),
            now + 3
        )
        .is_err()
    );
    let snapshot = snap(&sb, now + 3);
    assert_eq!(snapshot["pending"].as_array().unwrap().len(), 1);
    assert_eq!(snapshot["pendingHistory"], json!([]));
    assert!(user_texts(&snapshot).is_empty());
    assert!(reasoner.requests.lock().unwrap().is_empty());

    // Drain the synthetic queue before shutdown so no worker turn runs.
    sb.lock().queue_user.clear();
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn choice_history_survives_restart_and_is_redacted_bounded_and_deduplicated() {
    let dir = scratch("restart");
    let now = 1_700_000_000_000;
    let (sb, reasoner) = make(&dir, now);
    sb.command(json!({ "type": "configure", "enabled": true }), now)
        .expect("enable");
    push_pending(&reasoner, "选择供应商", &["选 A", "选 B"]);
    sb.command(json!({ "type": "send", "text": "比完价了" }), now)
        .expect("send");
    wait_idle(&sb, now);
    let id = snap(&sb, now)["pending"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let anchor = snap(&sb, now)["pending"][0]["anchorMessageId"]
        .as_str()
        .unwrap()
        .to_string();
    sb.command(
        json!({ "type": "choose_pending", "id": id, "optionIndex": 0 }),
        now + 500,
    )
    .expect("choose");
    wait_idle(&sb, now + 500);
    sb.shutdown();

    let raw = std::fs::read_to_string(dir.join("data").join("superbot").join("state.json"))
        .expect("state file");
    assert!(!raw.contains("sk-secret-pending"), "{raw}");
    let saved: Value = serde_json::from_str(&raw).expect("state json");
    assert_eq!(saved["pending"].as_array().unwrap().len(), 0);
    assert_eq!(saved["pendingHistory"][0]["id"], json!(id));
    assert_eq!(saved["pendingHistory"][0]["anchorMessageId"], json!(anchor));
    assert_eq!(saved["pendingHistory"][0]["selectedIndex"], json!(0));
    assert_eq!(saved["pendingHistory"][0]["selectedText"], json!("选 A"));
    assert!(saved["pendingHistory"][0]["background"]
        .as_str()
        .unwrap()
        .contains("***"));

    let (restarted, reasoner2) = make(&dir, now + 5000);
    let restored = snap(&restarted, now + 5000);
    assert!(restored["pending"].as_array().unwrap().is_empty());
    assert_eq!(restored["pendingHistory"].as_array().unwrap().len(), 1);
    assert_eq!(restored["pendingHistory"][0]["id"], json!(id));
    assert_eq!(restored["pendingHistory"][0]["anchorMessageId"], json!(anchor));
    assert_eq!(restored["pendingHistory"][0]["selectedText"], json!("选 A"));
    assert!(
        user_texts(&restored).iter().any(|text| text == "选 A"),
        "the real user echo message must survive restart: {restored}"
    );
    assert!(
        restarted
            .command(
                json!({ "type": "choose_pending", "id": id, "optionIndex": 0 }),
                now + 6000
            )
            .is_err()
    );
    assert!(reasoner2.requests.lock().unwrap().is_empty());
    restarted.shutdown();
    let _ = std::fs::remove_dir_all(&dir);

    // Direct history bounds + de-duplication.
    let mut inner = Inner::from_persisted(Persisted::default(), 0);
    let item = Pending {
        id: "pending-0".to_string(),
        key: "选择|背景".to_string(),
        title: "选择".to_string(),
        background: "背景".to_string(),
        options: vec!["A".to_string()],
        next: "继续".to_string(),
        at: 1,
        anchor_message_id: Some("msg-1".to_string()),
    };
    record_pending_choice(&mut inner, &item, 0, "A", 1);
    record_pending_choice(&mut inner, &item, 0, "A", 2);
    assert_eq!(inner.pending_history.len(), 1);
    for index in 1..(store::MAX_PENDING_HISTORY + 5) {
        let mut next = item.clone();
        next.id = format!("pending-{index}");
        record_pending_choice(&mut inner, &next, 0, "A", index as i64);
    }
    assert_eq!(inner.pending_history.len(), store::MAX_PENDING_HISTORY);
    assert_eq!(inner.pending_history[0].id, "pending-5");
    assert_eq!(
        inner.pending_history.last().unwrap().id,
        format!("pending-{}", store::MAX_PENDING_HISTORY + 4)
    );
    let mut reloaded: Persisted = serde_json::from_str(
        &serde_json::to_string(&inner.to_persisted()).unwrap(),
    )
    .unwrap();
    reloaded.bound();
    assert_eq!(reloaded.pending_history.len(), store::MAX_PENDING_HISTORY);
}
