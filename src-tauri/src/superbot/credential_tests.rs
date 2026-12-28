//! Login credential request handoff, submission validation and encrypted
//! credential storage tests. Every value here is synthetic; the only storage
//! touched is an isolated catalog under `.tmp/test`.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::*;

#[derive(Clone, Debug)]
struct InlineStoreCall {
    site: String,
    account: String,
    password: String,
    now_ms: i64,
}

struct ScriptedBackend {
    browser_results: Mutex<VecDeque<Result<Value, String>>>,
    inline_result: Mutex<Option<Result<(), String>>>,
    inline_calls: Mutex<Vec<InlineStoreCall>>,
    logs: Mutex<Vec<String>>,
    queries: Mutex<Vec<String>>,
}

impl ScriptedBackend {
    fn new(browser_result: Result<Value, String>) -> Arc<Self> {
        let mut browser_results = VecDeque::new();
        browser_results.push_back(browser_result);
        Arc::new(Self {
            browser_results: Mutex::new(browser_results),
            inline_result: Mutex::new(None),
            inline_calls: Mutex::new(Vec::new()),
            logs: Mutex::new(Vec::new()),
            queries: Mutex::new(Vec::new()),
        })
    }

    fn push_browser_result(&self, result: Result<Value, String>) {
        self.browser_results.lock().unwrap().push_back(result);
    }

    fn set_inline_result(&self, result: Result<(), String>) {
        *self.inline_result.lock().unwrap() = Some(result);
    }

    fn inline_calls(&self) -> Vec<InlineStoreCall> {
        self.inline_calls.lock().unwrap().clone()
    }

    fn logs(&self) -> Vec<String> {
        self.logs.lock().unwrap().clone()
    }

    fn context_queries(&self) -> Vec<String> {
        self.queries.lock().unwrap().clone()
    }
}

impl Backend for ScriptedBackend {
    fn catalog(&self) -> Value {
        json!({ "actions": [], "capabilities": [] })
    }

    fn context(&self, query: &str) -> Value {
        self.queries.lock().unwrap().push(query.to_string());
        json!({ "inject": false, "memories": [] })
    }

    fn prepare(&self, _name: &str, _args: &Value) -> Result<Value, String> {
        Err("test: no actions".to_string())
    }

    fn execute(&self, _prepared: &Value, _approved: bool) -> Result<Value, String> {
        Err("test: no actions".to_string())
    }

    fn store_inline_credential(
        &self,
        site: &str,
        account: &str,
        password: &str,
        now_ms: i64,
    ) -> Result<(), String> {
        self.inline_calls.lock().unwrap().push(InlineStoreCall {
            site: site.to_string(),
            account: account.to_string(),
            password: password.to_string(),
            now_ms,
        });
        self.inline_result
            .lock()
            .unwrap()
            .take()
            .unwrap_or(Ok(()))
    }

    fn browser_run(
        &self,
        _goal: &str,
        _control: &std::sync::mpsc::Receiver<Value>,
        _progress: &mut dyn FnMut(Value),
    ) -> Result<Value, String> {
        self.browser_results
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Err("test: no browser script".to_string()))
    }

    fn emit_changed(&self) {}

    fn bundled_pi(&self) -> Result<Arc<anvil_catalog::runtime::bundled::BundledPi>, String> {
        Err("test: no bundled Pi".to_string())
    }

    fn any_chat_running(&self) -> bool {
        false
    }

    fn log(&self, line: &str) {
        self.logs.lock().unwrap().push(line.to_string());
    }
}

struct FakeReasoner {
    replies: Mutex<VecDeque<Value>>,
    requests: Mutex<Vec<ReasonRequest>>,
}

impl FakeReasoner {
    fn request_count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    fn last_prompt(&self) -> String {
        self.requests
            .lock()
            .unwrap()
            .last()
            .map(|request| request.prompt.clone())
            .unwrap_or_default()
    }

    fn push_reply(&self, reply: Value) {
        self.replies.lock().unwrap().push_back(reply);
    }
}

impl Reasoner for FakeReasoner {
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
            "superbot-credential-{label}-{}-{stamp}",
            std::process::id()
        ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn make(
    dir: &Path,
    backend: Arc<ScriptedBackend>,
    now: i64,
) -> (Arc<Superbot>, Arc<FakeReasoner>) {
    let backend: Arc<dyn Backend> = backend;
    let reasoner = Arc::new(FakeReasoner {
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

fn wait_for_requests(
    sb: &Superbot,
    reasoner: &FakeReasoner,
    expected: usize,
    now: i64,
) {
    assert!(
        wait_until(
            || reasoner.request_count() >= expected
                && sb
                    .snapshot(now)
                    .ok()
                    .and_then(|snap| snap["busy"].as_bool())
                    == Some(false),
            5000
        ),
        "superbot did not process the expected model request"
    );
}

fn snap(sb: &Superbot, now: i64) -> Value {
    sb.snapshot(now).expect("snapshot")
}

/// Snapshot messages with one role, in timeline order.
fn role_messages<'a>(snapshot: &'a Value, role: &str) -> Vec<&'a Value> {
    snapshot["messages"]
        .as_array()
        .expect("snapshot messages")
        .iter()
        .filter(|message| message["role"].as_str() == Some(role))
        .collect()
}

fn credential_request_value() -> Value {
    json!({
        "kind": "credential_request",
        "requestId": "browser-chosen-id",
        "site": "https://accounts.example.test",
        "displaySite": "untrusted display",
        "createdAt": 1,
        "resolvedAt": 999,
        "extra": "drop me",
        "fields": [
            {
                "key": "email",
                "type": "email",
                "label": " 邮箱 ",
                "placeholder": "name@example.com",
                "required": true,
                "secret": false,
                "value": "synthetic-leak@example.test"
            },
            {
                "key": "password",
                "type": "password",
                "label": "密码",
                "placeholder": "",
                "required": true,
                "secret": false,
                "value": "synthetic-pass-123"
            }
        ]
    })
}

fn run_browser_handoff(
    dir: &Path,
    now: i64,
    credential_request: Value,
) -> (Arc<Superbot>, Value, Arc<FakeReasoner>) {
    let backend = ScriptedBackend::new(Ok(json!({
        "handoff": true,
        "summary": "页面出现密码输入框，需要用户本人登录",
        "credentialRequest": credential_request,
    })));
    let (sb, reasoner) = make(dir, backend, now);
    sb.command(json!({ "type": "configure", "enabled": true }), now)
        .expect("enable");
    reasoner.push_reply(json!({
        "reply": "这个页面需要你登录",
        "operations": [{
            "op": "browser",
            "title": "登录账号",
            "goal": "打开账号登录页"
        }]
    }));
    sb.command(json!({ "type": "send", "text": "帮我登录后继续" }), now)
        .expect("send");
    wait_idle(&sb, now);
    let snapshot = snap(&sb, now);
    (sb, snapshot, reasoner)
}

fn pending_request(dir: &Path, now: i64) -> (Arc<Superbot>, Value, Arc<FakeReasoner>) {
    let (sb, snapshot, reasoner) = run_browser_handoff(dir, now, credential_request_value());
    let task = &snapshot["tasks"][0];
    assert_eq!(task["status"], json!("handoff"), "{task}");
    assert_eq!(
        task["attachments"].as_array().map(Vec::len),
        Some(1),
        "{task}"
    );
    (sb, snapshot, reasoner)
}

#[test]
fn browser_handoff_credential_request_is_sanitized_persisted_and_restored() {
    let dir = scratch("handoff");
    let now = 1_767_578_400_000;
    let before = anvil_session::clock::unix_millis();
    let (sb, snapshot, _reasoner) = run_browser_handoff(&dir, now, credential_request_value());
    let after = anvil_session::clock::unix_millis();
    let task = &snapshot["tasks"][0];
    let task_id = task["id"].as_str().unwrap();
    assert_eq!(task["status"], json!("handoff"));
    let attachment = &task["attachments"][0];
    assert_eq!(attachment["kind"], json!("credential_request"));
    assert_eq!(attachment["requestId"], json!(format!("cred-{task_id}")));
    assert_eq!(attachment["site"], json!("https://accounts.example.test"));
    assert_eq!(attachment["displaySite"], json!("accounts.example.test"));
    let created_at = attachment["createdAt"].as_i64().expect("createdAt");
    assert!(
        (before..=after).contains(&created_at),
        "credential card createdAt must be the real finish time: {created_at} not in {before}..={after}"
    );
    assert!(created_at > now, "stale last_observed_ms must not be reused: {created_at}");
    assert_eq!(attachment["resolvedAt"], Value::Null);
    assert!(attachment.get("extra").is_none());
    assert!(attachment.get("savedAt").is_none());
    assert!(attachment.get("savedFields").is_none());
    let fields = attachment["fields"].as_array().expect("fields");
    assert_eq!(fields.len(), 2);
    assert_eq!(fields[0]["key"], json!("email"));
    assert_eq!(fields[0]["type"], json!("email"));
    assert_eq!(fields[0]["label"], json!("邮箱"));
    assert_eq!(fields[0]["value"], Value::Null);
    assert_eq!(fields[1]["key"], json!("password"));
    assert_eq!(fields[1]["type"], json!("password"));
    // The password field is secret even if the incoming request said otherwise.
    assert_eq!(fields[1]["secret"], json!(true));

    let snapshot_text = snapshot.to_string();
    assert!(!snapshot_text.contains("synthetic-leak@example.test"));
    assert!(!snapshot_text.contains("synthetic-pass-123"));
    let state_path = dir.join("data").join("superbot").join("state.json");
    let state_text = std::fs::read_to_string(&state_path).expect("state.json");
    assert!(!state_text.contains("synthetic-leak@example.test"));
    assert!(!state_text.contains("synthetic-pass-123"));
    assert!(state_text.contains("credential_request"));
    assert!(state_text.contains(&format!("cred-{task_id}")));

    sb.shutdown();
    let (restarted, _) =
        make(&dir, ScriptedBackend::new(Err("unused".to_string())), now + 5000);
    let restored = snap(&restarted, now + 5000);
    let restored_task = &restored["tasks"][0];
    let restored_attachment = &restored_task["attachments"][0];
    assert_eq!(restored_attachment["kind"], json!("credential_request"));
    assert_eq!(
        restored_attachment["requestId"],
        json!(format!("cred-{task_id}"))
    );
    assert_eq!(restored_attachment["site"], json!("https://accounts.example.test"));
    assert_eq!(restored_attachment["resolvedAt"], Value::Null);
    restarted.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn malformed_credential_requests_are_dropped_fail_closed() {
    let now = 1_767_578_400_000;
    let base = credential_request_value();
    let with = |patch: &dyn Fn(&mut Value)| {
        let mut value = base.clone();
        patch(&mut value);
        value
    };
    let cases = [
        with(&|value| value["kind"] = json!("credential")),
        with(&|value| value["site"] = json!("file:///etc/passwd")),
        with(&|value| value["site"] = json!("javascript:alert(1)")),
        with(&|value| value["site"] = json!("https://accounts.example.test/path")),
        with(&|value| value["site"] = json!("not a url")),
        with(&|value| value["fields"] = json!([])),
        with(&|value| value["fields"][1]["key"] = json!("email")),
        with(&|value| value["fields"][0]["type"] = json!("unknown_kind")),
        with(&|value| value["fields"][0]["key"] = json!("bad key!")),
        with(&|value| value["fields"][0]["label"] = json!(123)),
        with(&|value| {
            let mut extra = value["fields"].as_array().unwrap().clone();
            for index in 0..6 {
                extra.push(json!({
                    "key": format!("extra-{index}"),
                    "type": "text",
                    "label": "额外",
                    "placeholder": "",
                    "required": false,
                    "secret": false
                }));
            }
            value["fields"] = Value::Array(extra);
        }),
    ];
    for (index, case) in cases.iter().enumerate() {
        assert!(
            credential::sanitize_runner_request(case, "task-1", now).is_none(),
            "case {index} must fail closed: {case}"
        );
    }

    // A valid request still sanitizes, and a persisted attachment must belong
    // to its owning task and keeps no value fields.
    let valid = credential::sanitize_runner_request(&base, "task-1", now).expect("valid");
    assert!(credential::sanitize_persisted_attachment(&valid, "task-2").is_none());
    let mutated = json!({
        "kind": "credential_request",
        "requestId": "cred-task-1",
        "site": "https://accounts.example.test",
        "fields": [{
            "key": "password",
            "type": "password",
            "label": "密码",
            "placeholder": "",
            "required": true,
            "secret": true,
            "value": "synthetic-pass-123"
        }],
        "createdAt": now,
        "resolvedAt": null,
        "values": { "password": "synthetic-pass-123" }
    });
    let persisted =
        credential::sanitize_persisted_attachment(&mutated, "task-1").expect("persisted");
    assert!(persisted.get("values").is_none());
    assert_eq!(persisted["fields"][0].get("value"), None);

    // The coordinator ignores a malformed request coming from a browser result.
    let dir = scratch("malformed-flow");
    let (sb, snapshot, _reasoner) = run_browser_handoff(
        &dir,
        now,
        json!({ "kind": "credential_request", "site": "file:///etc/passwd" }),
    );
    assert_eq!(snapshot["tasks"][0]["status"], json!("handoff"));
    assert!(snapshot["tasks"][0].get("attachments").is_none());
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn submit_credential_validates_encrypts_and_never_persists_plaintext() {
    let dir = scratch("submit");
    let now = 1_767_578_400_000;
    let (sb, snapshot, reasoner) = pending_request(&dir, now);
    let task_id = snapshot["tasks"][0]["id"].as_str().unwrap().to_string();
    let request_id = format!("cred-{task_id}");
    let catalog = dir.join("data").join("catalog.sqlite");
    let email = "synthetic-user@example.test";
    let password = "synthetic-pass-456";
    let submission = json!({
        "requestId": request_id,
        "site": "https://accounts.example.test",
        "values": { "email": email, "password": password },
        "save": true,
    });
    let requests_before = reasoner.request_count();
    let event_reply = "已保存凭证，将按原目标重新派发浏览器任务继续";
    reasoner.push_reply(json!({ "reply": event_reply, "operations": [] }));
    let mut stored: Option<(String, String)> = None;
    let result = sb
        .submit_credential(&submission, now + 1000, |name, payload| {
            stored = Some((name.to_string(), payload.to_string()));
            host::store_credential_payload(
                &catalog,
                name,
                payload,
                "2026-01-01T00:00:01Z",
            )
        })
        .expect("valid submission");
    wait_for_requests(&sb, &reasoner, requests_before + 1, now + 1000);
    let event_prompt = reasoner.last_prompt();
    assert!(
        event_prompt.contains(
            "【当前输入】\n【宿主事件】用户已通过凭证卡保存了站点 accounts.example.test 的登录凭证（已加密存储）"
        ),
        "{event_prompt}"
    );
    assert!(event_prompt.contains("无需再向用户索要或复述密码"));
    assert!(event_prompt.contains("等待真实任务结果"));
    assert!(!event_prompt.contains(email), "event prompt leaked email: {event_prompt}");
    assert!(!event_prompt.contains(password), "event prompt leaked password: {event_prompt}");
    assert_eq!(
        result,
        json!({
            "ok": true,
            "requestId": request_id,
            "site": "https://accounts.example.test",
            "savedFields": ["email", "password"],
            "savedAt": now + 1000,
        })
    );
    let (stored_name, stored_payload) = stored.expect("store called");
    assert_eq!(stored_name, "superbot-login:https://accounts.example.test");
    let payload_json: Value = serde_json::from_str(&stored_payload).expect("payload json");
    assert_eq!(payload_json["site"], json!("https://accounts.example.test"));
    assert_eq!(payload_json["requestId"], json!(request_id));
    assert_eq!(payload_json["fields"]["email"], json!(email));
    assert_eq!(payload_json["fields"]["password"], json!(password));

    // Snapshot and persisted state only carry resolution metadata, no values.
    let after = snap(&sb, now + 1000);
    let attachment = &after["tasks"][0]["attachments"][0];
    assert_eq!(attachment["resolvedAt"], json!(now + 1000));
    assert_eq!(attachment["savedAt"], json!(now + 1000));
    assert_eq!(attachment["savedFields"], json!(["email", "password"]));
    assert!(attachment.get("values").is_none());
    for text in [after.to_string()] {
        assert!(!text.contains(email), "{text}");
        assert!(!text.contains(password), "{text}");
    }
    assert!(
        after.to_string().contains(event_reply),
        "user-facing response must be model-generated"
    );
    assert!(
        !after.to_string().contains("【宿主事件】用户已通过凭证卡保存了站点"),
        "host event must not be hardcoded as assistant text"
    );
    let state_path = dir.join("data").join("superbot").join("state.json");
    let state_text = std::fs::read_to_string(&state_path).expect("state.json");
    assert!(!state_text.contains(email), "{state_text}");
    assert!(!state_text.contains(password), "{state_text}");
    assert!(state_text.contains("\"resolvedAt\""));

    // The catalog database never holds the plaintext; the stored ciphertext
    // decrypts back to the exact payload through the catalog key.
    let db_bytes = std::fs::read(&catalog).expect("catalog bytes");
    assert!(!db_bytes.windows(email.len()).any(|window| window == email.as_bytes()));
    assert!(!db_bytes.windows(password.len()).any(|window| window == password.as_bytes()));
    let catalog_store = anvil_catalog::Store::open(&catalog).expect("open catalog");
    let ciphertext = catalog_store
        .load_credential(&stored_name)
        .expect("load credential")
        .expect("credential row");
    assert!(!ciphertext.windows(password.len()).any(|window| window == password.as_bytes()));
    let decrypted =
        anvil_catalog::secrets::unprotect(catalog_store.dir(), &ciphertext).expect("unprotect");
    assert_eq!(decrypted, stored_payload);

    // Replay after success is rejected with no second store call, no queued
    // event, no model wake and no state change.
    let before = snap(&sb, now + 2000);
    let requests_before_replay = reasoner.request_count();
    let replay = sb.submit_credential(&submission, now + 2000, |_, _| {
        panic!("replay must not call the credential store");
    });
    let error = replay.expect_err("replay rejected");
    assert!(error.contains("已保存") || error.contains("已失效"), "{error}");
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(reasoner.request_count(), requests_before_replay, "replay must not wake the model");
    assert_eq!(snap(&sb, now + 2000), before);

    // Restart keeps the resolved attachment and still refuses replay without
    // waking the model.
    sb.shutdown();
    let (restarted, restarted_reasoner) =
        make(&dir, ScriptedBackend::new(Err("unused".to_string())), now + 5000);
    let restored = snap(&restarted, now + 5000);
    let restored_attachment = &restored["tasks"][0]["attachments"][0];
    assert_eq!(restored_attachment["resolvedAt"], json!(now + 1000));
    assert_eq!(restored_attachment["savedFields"], json!(["email", "password"]));
    let replay_error = restarted
        .submit_credential(&submission, now + 5000, |_, _| {
            panic!("replay after restart must not call the store");
        })
        .expect_err("replay after restart rejected");
    assert!(
        replay_error.contains("已保存") || replay_error.contains("已失效"),
        "{replay_error}"
    );
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(restarted_reasoner.request_count(), 0, "replay after restart must not wake the model");
    restarted.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn submit_credential_rejects_invalid_submissions_without_side_effects() {
    let dir = scratch("invalid");
    let now = 1_767_578_400_000;
    let (sb, snapshot, reasoner) = pending_request(&dir, now);
    let task_id = snapshot["tasks"][0]["id"].as_str().unwrap().to_string();
    let request_id = format!("cred-{task_id}");
    let catalog = dir.join("data").join("catalog.sqlite");
    let before = snap(&sb, now);
    let state_path = dir.join("data").join("superbot").join("state.json");
    let state_before = std::fs::read_to_string(&state_path).expect("state before");
    let secret_probe = "synthetic-secret-probe-value";
    let requests_before = reasoner.request_count();

    let valid_values = json!({ "email": "synthetic@example.test", "password": secret_probe });
    let cases: Vec<(Value, &str)> = vec![
        (
            json!({ "requestId": request_id, "site": "https://accounts.example.test", "values": valid_values, "save": false }),
            "未勾选",
        ),
        (
            json!({ "requestId": request_id, "site": "https://evil.example.test", "values": valid_values, "save": true }),
            "不匹配",
        ),
        (
            json!({ "requestId": "cred-missing", "site": "https://accounts.example.test", "values": valid_values, "save": true }),
            "不存在",
        ),
        (
            json!({ "requestId": request_id, "site": "https://accounts.example.test", "values": { "email": "synthetic@example.test", "password": "" }, "save": true }),
            "缺少必填字段",
        ),
        (
            json!({ "requestId": request_id, "site": "https://accounts.example.test", "values": { "email": "synthetic@example.test", "password": secret_probe, "extra": "x" }, "save": true }),
            "请求之外",
        ),
        (
            json!({ "requestId": request_id, "site": "https://accounts.example.test", "values": { "email": 5, "password": secret_probe }, "save": true }),
            "必须是字符串",
        ),
        (
            json!({ "requestId": request_id, "site": "https://accounts.example.test", "values": { "email": "synthetic@example.test", "password": "x".repeat(5000) }, "save": true }),
            "长度上限",
        ),
        (
            json!({ "requestId": request_id, "site": "https://accounts.example.test", "values": { "email": "synthetic@example.test", "password": "a\0b" }, "save": true }),
            "无效字符",
        ),
        (
            json!({ "requestId": request_id, "site": "https://accounts.example.test", "values": { "email": "synthetic@example.test", "password": "ok" }, "save": true, "extra": "x" }),
            "未知字段",
        ),
        (
            json!({ "requestId": 1, "site": "https://accounts.example.test", "values": valid_values, "save": true }),
            "无效",
        ),
        (json!("not an object"), "JSON 对象"),
    ];
    for (case, expected) in cases {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = Arc::clone(&calls);
        let error = sb
            .submit_credential(&case, now + 1000, move |_, _| {
                calls_ref.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .expect_err(&format!("case must fail: {case}"));
        assert!(error.contains(expected), "expected {expected:?} in {error:?}");
        assert!(!error.contains(secret_probe), "error leaked value: {error}");
        assert_eq!(calls.load(Ordering::SeqCst), 0, "store must not be called: {case}");
    }
    assert_eq!(snap(&sb, now), before);
    assert_eq!(
        std::fs::read_to_string(&state_path).expect("state after"),
        state_before
    );
    assert!(!catalog.exists());
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(reasoner.request_count(), requests_before, "failed submissions must not wake the model");
    assert!(!before.to_string().contains(secret_probe));

    // A store failure also leaves the request unresolved and returns no value.
    let error = sb
        .submit_credential(
            &json!({
                "requestId": request_id,
                "site": "https://accounts.example.test",
                "values": valid_values,
                "save": true,
            }),
            now + 1000,
            |_, _| Err("superbot: 写入凭证失败（store）".to_string()),
        )
        .expect_err("store failure");
    assert_eq!(error, "superbot: 写入凭证失败（store）");
    assert!(!error.contains(secret_probe));
    assert_eq!(snap(&sb, now), before);
    assert_eq!(
        std::fs::read_to_string(&state_path).expect("state after store failure"),
        state_before
    );
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(reasoner.request_count(), requests_before, "store failure must not wake the model");
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn optional_fields_can_be_empty_and_store_errors_never_echo_values() {
    let dir = scratch("optional");
    let now = 1_767_578_400_000;
    let (sb, snapshot, reasoner) = run_browser_handoff(
        &dir,
        now,
        json!({
            "kind": "credential_request",
            "site": "https://accounts.example.test",
            "fields": [
                {
                    "key": "email",
                    "type": "email",
                    "label": "邮箱",
                    "placeholder": "",
                    "required": true,
                    "secret": false
                },
                {
                    "key": "password",
                    "type": "password",
                    "label": "密码",
                    "placeholder": "",
                    "required": true,
                    "secret": true
                },
                {
                    "key": "note",
                    "type": "text",
                    "label": "备注（可选）",
                    "placeholder": "",
                    "required": false,
                    "secret": false
                }
            ]
        }),
    );
    let task_id = snapshot["tasks"][0]["id"].as_str().unwrap().to_string();
    let catalog = dir.join("data").join("catalog.sqlite");
    let requests_before = reasoner.request_count();
    reasoner.push_reply(json!({ "reply": "已保存可选字段凭证", "operations": [] }));
    let result = sb
        .submit_credential(
            &json!({
                "requestId": format!("cred-{task_id}"),
                "site": "https://accounts.example.test",
                "values": {
                    "email": "synthetic@example.test",
                    "password": "synthetic-pass-789",
                    "note": ""
                },
                "save": true,
            }),
            now + 1000,
            |name, payload| {
                host::store_credential_payload(&catalog, name, payload, "2026-01-01T00:00:01Z")
            },
        )
        .expect("optional field empty is allowed");
    wait_for_requests(&sb, &reasoner, requests_before + 1, now + 1000);
    assert_eq!(result["savedFields"], json!(["email", "password"]));
    let store = anvil_catalog::Store::open(&catalog).expect("catalog");
    let ciphertext = store
        .load_credential("superbot-login:https://accounts.example.test")
        .expect("load")
        .expect("row");
    let payload = anvil_catalog::secrets::unprotect(store.dir(), &ciphertext).expect("unprotect");
    let payload_json: Value = serde_json::from_str(&payload).expect("json");
    assert_eq!(payload_json["fields"]["email"], json!("synthetic@example.test"));
    assert!(payload_json["fields"].get("note").is_none());

    assert!(
        host::store_credential_payload(
            &dir.join("not-a-catalog-dir").join("missing"),
            "superbot-login:https://accounts.example.test",
            &payload,
            "2026-01-01T00:00:01Z",
        )
        .is_ok(),
        "opening a fresh nested catalog path creates it"
    );
    let error = host::store_credential_payload(
        &dir,
        "superbot-login:https://accounts.example.test",
        "synthetic-payload-never-echoed",
        "2026-01-01T00:00:01Z",
    )
    .expect_err("a directory path is not a catalog database");
    assert!(!error.contains("synthetic-payload-never-echoed"), "{error}");
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn command_send_keeps_user_typed_text_visible_and_redacts_only_model_context() {
    let dir = scratch("inline-send");
    let now = 1_767_578_400_000;
    let backend = ScriptedBackend::new(Err("unused".to_string()));
    let (sb, reasoner) = make(&dir, Arc::clone(&backend), now);
    sb.command(json!({ "type": "configure", "enabled": true }), now)
        .expect("enable");
    let account = "synthetic-inline-account";
    let password = "SYNTHETIC-INLINE-SECRET-GHPC6MOX";
    let url = "https://Example.COM:8443/#/logManagement";
    let raw = format!("打开{url} 账号：{account} 密码：{password}");
    let marker = super::inline_credentials::INLINE_CREDENTIAL_MARKER;
    let sanitized = super::inline_credentials::extract_inline_credential(&raw)
        .expect("inline credential")
        .sanitized_text;
    let clean_sanitized = super::store::clean_text(&sanitized, super::store::MAX_TEXT_CHARS);
    reasoner.push_reply(json!({ "reply": "已收到登录请求", "operations": [] }));
    sb.command(json!({ "type": "send", "text": raw.clone() }), now)
        .expect("send");
    wait_for_requests(&sb, &reasoner, 1, now);

    // The encrypted store receives the canonical site and real values once.
    let calls = backend.inline_calls();
    assert_eq!(calls.len(), 1, "inline credential must be stored exactly once");
    assert_eq!(calls[0].site, "https://example.com:8443");
    assert_eq!(calls[0].account, account);
    assert_eq!(calls[0].password, password);
    assert_eq!(calls[0].now_ms, now);

    // The trusted UI snapshot keeps the user's own typed message unchanged,
    // never carries the marker and never carries the model-only field.
    let settled = snap(&sb, now);
    let users = role_messages(&settled, "user");
    assert_eq!(users.len(), 1, "{settled}");
    let user_message = users[0];
    assert_eq!(user_message["text"].as_str(), Some(raw.as_str()), "{settled}");
    assert!(
        user_message.get("modelText").is_none(),
        "modelText must never enter the UI snapshot: {user_message}"
    );
    let mut keys: Vec<&str> = user_message
        .as_object()
        .expect("message object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec!["at", "id", "role", "text"],
        "snapshot message shape must stay unchanged: {user_message}"
    );
    let snapshot_text = settled.to_string();
    assert!(
        !snapshot_text.contains(marker),
        "no marker may appear in the snapshot: {snapshot_text}"
    );
    assert!(
        snapshot_text.contains(account),
        "typed account stays visible: {snapshot_text}"
    );
    assert!(
        snapshot_text.contains(password),
        "typed password stays visible: {snapshot_text}"
    );

    // Model context is the sanitized copy: marker present, typed values absent.
    let prompt = reasoner.last_prompt();
    assert!(prompt.contains(marker), "{prompt}");
    assert!(prompt.contains(url), "{prompt}");
    assert!(!prompt.contains(account), "account leaked in prompt");
    assert!(!prompt.contains(password), "password leaked in prompt");

    // state.json persists both the visible text and the model-only copy; the
    // model-only copy never holds the typed values.
    let state_path = dir.join("data").join("superbot").join("state.json");
    let state_json: Value =
        serde_json::from_str(&std::fs::read_to_string(&state_path).expect("state.json"))
            .expect("state json");
    let stored = &state_json["messages"][0];
    assert_eq!(
        stored["text"].as_str(),
        Some(raw.as_str()),
        "display text must stay as typed"
    );
    let model_text = stored["modelText"].as_str().expect("persisted modelText");
    assert_eq!(model_text, clean_sanitized.as_str());
    assert!(model_text.contains(marker));
    assert!(!model_text.contains(account), "modelText leaked account");
    assert!(!model_text.contains(password), "modelText leaked password");

    let logs = backend.logs().join("\n");
    assert!(
        !logs.contains(account) && !logs.contains(password),
        "logs leaked credential"
    );

    // Sending the host-sanitized marker text again must not re-process it as a
    // new credential or call the store again.
    reasoner.push_reply(json!({ "reply": "继续处理", "operations": [] }));
    sb.command(json!({ "type": "send", "text": model_text }), now + 1000)
        .expect("resend sanitized text");
    wait_for_requests(&sb, &reasoner, 2, now + 1000);
    assert_eq!(
        backend.inline_calls().len(),
        1,
        "sanitized text must not be re-processed"
    );
    assert!(!reasoner.last_prompt().contains(account));
    assert!(!reasoner.last_prompt().contains(password));
    let after_marker_send = snap(&sb, now + 1000);
    let users = role_messages(&after_marker_send, "user");
    assert_eq!(users.len(), 2, "{after_marker_send}");
    assert_eq!(users[1]["text"].as_str(), Some(model_text));
    assert!(users[1].get("modelText").is_none());

    // Sending the typed original text again stores the same credential once
    // more and still keeps the visible bubble and model context separated.
    reasoner.push_reply(json!({ "reply": "再次处理", "operations": [] }));
    sb.command(json!({ "type": "send", "text": raw.clone() }), now + 2000)
        .expect("resend original typed text");
    wait_for_requests(&sb, &reasoner, 3, now + 2000);
    let calls = backend.inline_calls();
    assert_eq!(calls.len(), 2, "typed text re-extracts the same credential");
    assert_eq!(calls[1].site, "https://example.com:8443");
    assert_eq!(calls[1].account, account);
    assert_eq!(calls[1].password, password);
    let prompt = reasoner.last_prompt();
    assert!(prompt.contains(marker), "{prompt}");
    assert!(!prompt.contains(account), "account leaked in prompt");
    assert!(!prompt.contains(password), "password leaked in prompt");
    let final_snapshot = snap(&sb, now + 2000);
    let users = role_messages(&final_snapshot, "user");
    assert_eq!(users.len(), 3, "{final_snapshot}");
    assert_eq!(users[2]["text"].as_str(), Some(raw.as_str()));
    assert!(users[2].get("modelText").is_none());
    let state_json: Value =
        serde_json::from_str(&std::fs::read_to_string(&state_path).expect("state.json"))
            .expect("state json");
    let stored: Vec<&Value> = state_json["messages"]
        .as_array()
        .expect("state messages")
        .iter()
        .filter(|message| message["role"] == json!("user"))
        .collect();
    assert_eq!(stored.len(), 3, "{state_json}");
    assert_eq!(stored[2]["text"].as_str(), Some(raw.as_str()));
    assert_eq!(stored[2]["modelText"].as_str(), Some(clean_sanitized.as_str()));
    let logs = backend.logs().join("\n");
    assert!(
        !logs.contains(account) && !logs.contains(password),
        "logs leaked credential"
    );
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn command_send_inline_credential_store_failure_rejects_without_queueing_or_leaking() {
    let dir = scratch("inline-fail");
    let now = 1_767_578_400_000;
    let backend = ScriptedBackend::new(Err("unused".to_string()));
    backend.set_inline_result(Err("superbot: 写入凭证失败（store）".to_string()));
    let (sb, reasoner) = make(&dir, Arc::clone(&backend), now);
    sb.command(json!({ "type": "configure", "enabled": true }), now)
        .expect("enable");
    let before = snap(&sb, now);
    let account = "synthetic-inline-fail-client";
    let password = "SYNTHETIC-INLINE-SECRET-G7S6OQNH";
    let raw = format!(
        "打开 https://login.example.test/path#frag 账号：{account} 密码：{password}"
    );
    let error = sb
        .command(json!({ "type": "send", "text": raw }), now)
        .expect_err("store failure must reject the send");
    assert!(error.contains("登录凭证"), "{error}");
    assert!(!error.contains(account), "error leaked account");
    assert!(!error.contains(password), "error leaked password");
    assert_eq!(backend.inline_calls().len(), 1);
    let after = snap(&sb, now);
    assert_eq!(after, before, "failed send must not queue or mutate state");
    let after_text = after.to_string();
    assert!(!after_text.contains(account) && !after_text.contains(password));
    let state_path = dir.join("data").join("superbot").join("state.json");
    let state_json: Value =
        serde_json::from_str(&std::fs::read_to_string(&state_path).expect("state.json"))
            .expect("state json");
    assert_eq!(
        state_json["messages"].as_array().map(Vec::len),
        Some(0),
        "failed send must not persist a message: {state_json}"
    );
    let state_text = std::fs::read_to_string(&state_path).expect("state.json");
    assert!(!state_text.contains(account), "state leaked account");
    assert!(!state_text.contains(password), "state leaked password");
    assert!(
        !state_text.contains(super::inline_credentials::INLINE_CREDENTIAL_MARKER),
        "failed send must not persist a marker either"
    );
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(reasoner.request_count(), 0, "failed send must not wake the model");
    let logs = backend.logs().join("\n");
    assert!(!logs.contains(account) && !logs.contains(password));
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn command_send_without_inline_pattern_is_unchanged_and_does_not_call_store() {
    let dir = scratch("inline-absent");
    let now = 1_767_578_400_000;
    let backend = ScriptedBackend::new(Err("unused".to_string()));
    let (sb, reasoner) = make(&dir, Arc::clone(&backend), now);
    sb.command(json!({ "type": "configure", "enabled": true }), now)
        .expect("enable");
    reasoner.push_reply(json!({ "reply": "好的", "operations": [] }));
    let text = "打开 https://example.com 看看账号密码提示";
    let snapshot = sb
        .command(json!({ "type": "send", "text": text }), now)
        .expect("send without inline pattern");
    wait_for_requests(&sb, &reasoner, 1, now);
    assert!(backend.inline_calls().is_empty(), "no inline pattern must not call the store");
    assert_eq!(snapshot["messages"][0]["text"], json!(text));
    assert!(!snapshot.to_string().contains(super::inline_credentials::INLINE_CREDENTIAL_MARKER));
    assert!(snapshot["messages"][0].get("modelText").is_none());
    assert!(reasoner.last_prompt().contains(text));
    let state_json: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("data").join("superbot").join("state.json"))
            .expect("state.json"),
    )
    .expect("state json");
    assert_eq!(state_json["messages"][0]["text"], json!(text));
    assert!(
        state_json["messages"][0].get("modelText").is_none(),
        "a message without inline credential carries no modelText: {state_json}"
    );
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn submit_credential_event_lets_model_generate_ack_and_redispatch_browser_task() {
    let dir = scratch("credential-event");
    let now = 1_767_578_400_000;
    let backend = ScriptedBackend::new(Ok(json!({
        "handoff": true,
        "summary": "页面出现密码输入框，需要用户本人登录",
        "credentialRequest": credential_request_value(),
    })));
    backend.push_browser_result(Ok(json!({
        "handoff": false,
        "summary": "已使用已保存凭证登录并继续完成原任务",
    })));
    let (sb, reasoner) = make(&dir, Arc::clone(&backend), now);
    sb.command(json!({ "type": "configure", "enabled": true }), now)
        .expect("enable");
    reasoner.push_reply(json!({
        "reply": "这个页面需要你登录",
        "operations": [{
            "op": "browser",
            "title": "登录账号",
            "goal": "打开账号登录页"
        }]
    }));
    reasoner.push_reply(json!({
        "reply": "请在凭证卡填写并保存一次，保存后会自动继续",
        "operations": []
    }));
    sb.command(json!({ "type": "send", "text": "帮我登录后继续" }), now)
        .expect("send");
    wait_for_requests(&sb, &reasoner, 2, now);
    let handoff = snap(&sb, now);
    let task_id = handoff["tasks"][0]["id"].as_str().unwrap().to_string();
    let request_id = format!("cred-{task_id}");
    assert_eq!(handoff["tasks"][0]["status"], json!("handoff"));

    let email = "synthetic-event-user@example.test";
    let password = "SYNTHETIC-INLINE-SECRET-YXWKE5NH";
    let event_reply = "已收到凭证，正在重新派发浏览器任务继续原目标";
    let final_reply = "已使用已保存凭证完成登录并继续原任务";
    reasoner.push_reply(json!({
        "reply": event_reply,
        "operations": [{
            "op": "browser",
            "title": "重新登录继续任务",
            "goal": "打开原站点登录页自动使用已保存凭证并继续原目标"
        }]
    }));
    reasoner.push_reply(json!({ "reply": final_reply, "operations": [] }));

    let requests_before = reasoner.request_count();
    let result = sb
        .submit_credential(
            &json!({
                "requestId": request_id,
                "site": "https://accounts.example.test",
                "values": { "email": email, "password": password },
                "save": true,
            }),
            now + 1000,
            |name, payload| {
                host::store_credential_payload(
                    &dir.join("data").join("catalog.sqlite"),
                    name,
                    payload,
                    "2026-01-01T00:00:01Z",
                )
            },
        )
        .expect("valid credential submission");
    assert_eq!(result["ok"], json!(true));
    wait_for_requests(&sb, &reasoner, requests_before + 2, now + 1000);

    let requests = reasoner.requests.lock().unwrap().clone();
    let event_prompt = &requests[requests_before].prompt;
    assert!(
        event_prompt.contains(
            "【当前输入】\n【宿主事件】用户已通过凭证卡保存了站点 accounts.example.test 的登录凭证（已加密存储）"
        ),
        "{event_prompt}"
    );
    assert!(event_prompt.contains("直接重新派发浏览器任务继续完成"));
    assert!(event_prompt.contains("无需再向用户索要或复述密码"));
    assert!(!event_prompt.contains(email), "event prompt leaked email");
    assert!(!event_prompt.contains(password), "event prompt leaked password");
    let continuation_prompt = &requests[requests_before + 1].prompt;
    assert!(continuation_prompt.contains("已使用已保存凭证登录并继续完成原任务"));
    assert!(!continuation_prompt.contains(email) && !continuation_prompt.contains(password));

    let after = snap(&sb, now + 1000);
    let after_text = after.to_string();
    assert!(after_text.contains(event_reply), "event acknowledgement must be model-generated");
    assert!(after_text.contains(final_reply), "final continuation reply must be model-generated");
    assert!(!after_text.contains(email) && !after_text.contains(password));
    let tasks = after["tasks"].as_array().expect("tasks");
    assert_eq!(tasks.len(), 2, "host event must trigger a re-dispatched browser task");
    assert_eq!(tasks[1]["status"], json!("completed"));
    assert_eq!(
        tasks[1]["detail"],
        json!("已使用已保存凭证登录并继续完成原任务")
    );
    let state_text = std::fs::read_to_string(dir.join("data").join("superbot").join("state.json"))
        .expect("state.json");
    assert!(!state_text.contains(email) && !state_text.contains(password));
    let logs = backend.logs().join("\n");
    assert!(!logs.contains(email) && !logs.contains(password));
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn inline_credential_model_context_stays_sanitized_in_history_context_chars_and_after_restart() {
    let dir = scratch("inline-history");
    let now = 1_767_578_400_000;
    let backend = ScriptedBackend::new(Err("unused".to_string()));
    let (sb, reasoner) = make(&dir, Arc::clone(&backend), now);
    sb.command(json!({ "type": "configure", "enabled": true }), now)
        .expect("enable");
    let account = "synthetic-history-account";
    let password = "SYNTHETIC-HISTORY-INLINE-SECRET-A1C4X9";
    let raw = format!(
        "打开 https://history.example.test/#/login 账号：{account} 密码：{password}"
    );
    let marker = super::inline_credentials::INLINE_CREDENTIAL_MARKER;
    let clean_sanitized = super::store::clean_text(
        &super::inline_credentials::extract_inline_credential(&raw)
            .expect("inline credential")
            .sanitized_text,
        super::store::MAX_TEXT_CHARS,
    );
    let first_reply = "已收到登录请求";
    reasoner.push_reply(json!({ "reply": first_reply, "operations": [] }));
    sb.command(json!({ "type": "send", "text": raw.clone() }), now)
        .expect("send inline credential");
    wait_for_requests(&sb, &reasoner, 1, now);

    // A later ordinary turn carries the earlier user message into the model
    // timeline through its model-only sanitized copy, never the typed values.
    let second_text = "继续处理登录";
    let second_reply = "已按原目标继续";
    reasoner.push_reply(json!({ "reply": second_reply, "operations": [] }));
    sb.command(json!({ "type": "send", "text": second_text }), now + 1000)
        .expect("second turn");
    wait_for_requests(&sb, &reasoner, 2, now + 1000);
    let second_prompt = reasoner.last_prompt();
    assert!(second_prompt.contains("【最近时间线】"), "{second_prompt}");
    assert!(
        second_prompt.contains(&format!("用户：{clean_sanitized}")),
        "{second_prompt}"
    );
    assert!(second_prompt.contains(second_text), "{second_prompt}");
    assert!(second_prompt.contains(marker), "{second_prompt}");
    assert!(!second_prompt.contains(account), "account leaked into timeline");
    assert!(
        !second_prompt.contains(password),
        "password leaked into timeline"
    );

    // Snapshot context accounting counts the model-visible (sanitized) chars,
    // while the visible user message stays the typed original.
    let settled = snap(&sb, now + 1000);
    let expected_chars = clean_sanitized.chars().count()
        + first_reply.chars().count()
        + second_text.chars().count()
        + second_reply.chars().count();
    assert_eq!(
        settled["context"]["contextChars"],
        json!(expected_chars),
        "{settled}"
    );
    assert_eq!(settled["context"]["uncompactedMessages"], json!(4));
    let users = role_messages(&settled, "user");
    assert_eq!(users.len(), 2, "{settled}");
    assert_eq!(users[0]["text"].as_str(), Some(raw.as_str()));
    assert!(users[0].get("modelText").is_none());
    assert_eq!(users[1]["text"].as_str(), Some(second_text));

    // A restart restores the visible text and the sanitized model copy.
    sb.shutdown();
    let (restarted, restarted_reasoner) = make(&dir, Arc::clone(&backend), now + 5000);
    let restarted_snapshot = snap(&restarted, now + 5000);
    let restored_users = role_messages(&restarted_snapshot, "user");
    assert_eq!(restored_users.len(), 2, "{restarted_snapshot}");
    assert_eq!(restored_users[0]["text"].as_str(), Some(raw.as_str()));
    assert!(restored_users[0].get("modelText").is_none());
    restarted_reasoner.push_reply(json!({ "reply": "重启后的回复", "operations": [] }));
    restarted
        .command(json!({ "type": "send", "text": "重启后继续" }), now + 5000)
        .expect("send after restart");
    wait_for_requests(&restarted, &restarted_reasoner, 1, now + 5000);
    let restarted_prompt = restarted_reasoner.last_prompt();
    assert!(
        restarted_prompt.contains(&format!("用户：{clean_sanitized}")),
        "{restarted_prompt}"
    );
    assert!(restarted_prompt.contains(marker), "{restarted_prompt}");
    assert!(!restarted_prompt.contains(account), "account leaked after restart");
    assert!(
        !restarted_prompt.contains(password),
        "password leaked after restart"
    );
    let restarted_logs = backend.logs().join("\n");
    assert!(
        !restarted_logs.contains(account) && !restarted_logs.contains(password),
        "logs leaked credential"
    );
    restarted.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn inline_credential_model_context_drives_compaction_prompt_and_before_chars() {
    let dir = scratch("inline-compact");
    let now = 1_767_578_400_000;
    let backend = ScriptedBackend::new(Err("unused".to_string()));
    let (sb, reasoner) = make(&dir, Arc::clone(&backend), now);
    sb.command(json!({ "type": "configure", "enabled": true }), now)
        .expect("enable");
    let account = "synthetic-compact-account";
    let password = "SYNTHETIC-COMPACT-INLINE-SECRET-B2D7K3";
    let raw = format!(
        "打开 https://compact.example.test/login 账号：{account} 密码：{password}"
    );
    let marker = super::inline_credentials::INLINE_CREDENTIAL_MARKER;
    let clean_sanitized = super::store::clean_text(
        &super::inline_credentials::extract_inline_credential(&raw)
            .expect("inline credential")
            .sanitized_text,
        super::store::MAX_TEXT_CHARS,
    );
    let first_reply = "已收到登录请求";
    reasoner.push_reply(json!({ "reply": first_reply, "operations": [] }));
    sb.command(json!({ "type": "send", "text": raw.clone() }), now)
        .expect("send inline credential");
    wait_for_requests(&sb, &reasoner, 1, now);

    let seeded: Vec<String> = (0..8)
        .map(|index| format!("填充消息 {index} {}", "文".repeat(1_500)))
        .collect();
    {
        let mut inner = sb.lock();
        for (index, text) in seeded.iter().enumerate() {
            let id = inner.next_id("msg");
            inner.messages.push(super::store::Message {
                id,
                role: if index % 2 == 0 { "user" } else { "assistant" }.into(),
                text: text.clone(),
                at: now + 10 + index as i64,
                attachments: Vec::new(),
                model_text: None,
            });
        }
    }
    reasoner.push_reply(json!({ "summary": "压缩后的摘要" }));
    reasoner.push_reply(json!({ "reply": "主轮完成", "operations": [] }));
    sb.command(json!({ "type": "send", "text": "触发压缩" }), now + 100)
        .expect("send that triggers compaction");
    wait_for_requests(&sb, &reasoner, 3, now + 100);

    let requests = reasoner.requests.lock().unwrap().clone();
    let compaction = requests
        .iter()
        .find(|request| request.system == super::pi::COMPACTION_SYSTEM_PROMPT)
        .expect("auto compaction model request");
    assert!(compaction.prompt.contains("【待压缩消息】"));
    assert!(
        compaction.prompt.contains(&format!("用户：{clean_sanitized}")),
        "{}",
        compaction.prompt
    );
    assert!(compaction.prompt.contains(marker), "{}", compaction.prompt);
    assert!(
        !compaction.prompt.contains(account),
        "account leaked into compaction prompt"
    );
    assert!(
        !compaction.prompt.contains(password),
        "password leaked into compaction prompt"
    );
    assert!(compaction.prompt.contains("填充消息 0"), "{}", compaction.prompt);
    assert!(
        !compaction.prompt.contains("填充消息 5"),
        "kept recent messages stay out: {}",
        compaction.prompt
    );
    assert!(
        !compaction.prompt.contains("触发压缩"),
        "{}",
        compaction.prompt
    );

    let expected_before = clean_sanitized.chars().count()
        + first_reply.chars().count()
        + seeded[..5]
            .iter()
            .map(|text| text.chars().count())
            .sum::<usize>();
    let finished = snap(&sb, now + 100);
    let compactions = finished["context"]["compactions"]
        .as_array()
        .expect("compactions");
    assert_eq!(compactions.len(), 1, "{finished}");
    assert_eq!(compactions[0]["coveredMessages"], json!(7), "{finished}");
    assert_eq!(
        compactions[0]["beforeChars"],
        json!(expected_before),
        "{finished}"
    );
    assert_eq!(
        finished["context"]["summary"]["text"],
        json!("压缩后的摘要")
    );
    let users = role_messages(&finished, "user");
    assert_eq!(users[0]["text"].as_str(), Some(raw.as_str()));
    assert!(users[0].get("modelText").is_none());
    let logs = backend.logs().join("\n");
    assert!(
        !logs.contains(account) && !logs.contains(password),
        "logs leaked credential"
    );
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn inline_credential_model_context_drives_proactive_prompt_and_memory_query() {
    let dir = scratch("inline-proactive");
    let now = 1_767_578_400_000;
    let backend = ScriptedBackend::new(Err("unused".to_string()));
    let (sb, reasoner) = make(&dir, Arc::clone(&backend), now);
    sb.command(
        json!({
            "type": "configure",
            "enabled": true,
            "proactive": true,
            "proactiveAutoReply": true,
            "idleMinutes": 60
        }),
        now,
    )
    .expect("enable proactive");
    let account = "synthetic-proactive-account";
    let password = "SYNTHETIC-PROACTIVE-INLINE-SECRET-C8M5R1";
    let raw = format!(
        "打开 https://proactive.example.test/#/x 账号：{account} 密码：{password}"
    );
    let marker = super::inline_credentials::INLINE_CREDENTIAL_MARKER;
    let clean_sanitized = super::store::clean_text(
        &super::inline_credentials::extract_inline_credential(&raw)
            .expect("inline credential")
            .sanitized_text,
        super::store::MAX_TEXT_CHARS,
    );
    reasoner.push_reply(json!({ "reply": "已收到登录请求", "operations": [] }));
    sb.command(json!({ "type": "send", "text": raw.clone() }), now)
        .expect("send inline credential");
    wait_for_requests(&sb, &reasoner, 1, now);
    assert_eq!(
        backend.context_queries().last().map(String::as_str),
        Some(clean_sanitized.as_str()),
        "current input memory query must use the sanitized copy"
    );

    reasoner.push_reply(json!({ "reply": "主动跟进：继续处理登录" }));
    let follow = sb
        .tick(now + 60 * 60_000, 480)
        .expect("tick")
        .expect("content proactive follow-up");
    assert_eq!(follow["role"], json!("followup"));
    assert_eq!(follow["text"], json!("主动跟进：继续处理登录"));

    let requests = reasoner.requests.lock().unwrap().clone();
    let proactive = requests
        .iter()
        .find(|request| request.system == super::pi::PROACTIVE_SYSTEM_PROMPT)
        .expect("proactive model request");
    assert!(proactive.prompt.contains("【最近时间线】"), "{}", proactive.prompt);
    assert!(
        proactive.prompt.contains(&format!("用户：{clean_sanitized}")),
        "{}",
        proactive.prompt
    );
    assert!(proactive.prompt.contains(marker), "{}", proactive.prompt);
    assert!(
        !proactive.prompt.contains(account),
        "account leaked into proactive prompt"
    );
    assert!(
        !proactive.prompt.contains(password),
        "password leaked into proactive prompt"
    );
    let query = backend
        .context_queries()
        .last()
        .cloned()
        .expect("proactive memory query");
    assert_eq!(query, clean_sanitized, "proactive memory query must use the sanitized copy");
    assert!(!query.contains(account) && !query.contains(password));

    let settled = snap(&sb, now + 60 * 60_000);
    let users = role_messages(&settled, "user");
    assert_eq!(users.len(), 1, "{settled}");
    assert_eq!(users[0]["text"].as_str(), Some(raw.as_str()));
    assert!(users[0].get("modelText").is_none());
    let logs = backend.logs().join("\n");
    assert!(
        !logs.contains(account) && !logs.contains(password),
        "logs leaked credential"
    );
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn legacy_state_without_model_text_loads_unchanged_and_stays_without_it() {
    let dir = scratch("inline-legacy");
    let now = 1_767_578_400_000;
    let backend = ScriptedBackend::new(Err("unused".to_string()));
    let legacy_text = "旧版本消息：打开 https://legacy.example.test 账号：旧账号 密码：旧密码";
    let mut state = super::store::Persisted::default();
    state.config.enabled = true;
    state.seq = 1;
    state.messages.push(super::store::Message {
        id: "msg-1".into(),
        role: "user".into(),
        text: legacy_text.into(),
        at: now - 1000,
        attachments: Vec::new(),
        model_text: None,
    });
    super::store::save(&dir.join("data"), &state).expect("seed legacy state");
    let (sb, reasoner) = make(&dir, Arc::clone(&backend), now);
    let loaded = snap(&sb, now);
    let users = role_messages(&loaded, "user");
    assert_eq!(users.len(), 1, "{loaded}");
    assert_eq!(users[0]["text"].as_str(), Some(legacy_text));
    assert!(users[0].get("modelText").is_none());

    reasoner.push_reply(json!({ "reply": "继续处理", "operations": [] }));
    sb.command(json!({ "type": "send", "text": "旧状态后继续" }), now)
        .expect("send after legacy load");
    wait_for_requests(&sb, &reasoner, 1, now);
    let prompt = reasoner.last_prompt();
    assert!(prompt.contains(legacy_text), "{prompt}");
    assert!(!prompt.contains(super::inline_credentials::INLINE_CREDENTIAL_MARKER));

    let state_json: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("data").join("superbot").join("state.json"))
            .expect("state.json"),
    )
    .expect("state json");
    assert!(
        state_json["messages"][0].get("modelText").is_none(),
        "a legacy message without separation stays without modelText: {state_json}"
    );
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn browser_completion_after_host_event_uses_real_finish_time_and_keeps_host_order() {
    let dir = scratch("completion-order");
    let backend = ScriptedBackend::new(Ok(json!({
        "handoff": true,
        "summary": "页面出现密码输入框，需要用户本人登录",
        "credentialRequest": credential_request_value(),
    })));
    backend.push_browser_result(Ok(json!({
        "handoff": false,
        "summary": "已使用已保存凭证登录并继续完成原任务",
    })));
    let send_at = anvil_session::clock::unix_millis();
    let (sb, reasoner) = make(&dir, Arc::clone(&backend), send_at);
    sb.command(json!({ "type": "configure", "enabled": true }), send_at)
        .expect("enable");
    reasoner.push_reply(json!({
        "reply": "这个页面需要你登录",
        "operations": [{
            "op": "browser",
            "title": "登录账号",
            "goal": "打开账号登录页"
        }]
    }));
    reasoner.push_reply(json!({
        "reply": "请在凭证卡填写并保存一次，保存后会自动继续",
        "operations": []
    }));
    sb.command(json!({ "type": "send", "text": "帮我登录后继续" }), send_at)
        .expect("send");
    wait_for_requests(&sb, &reasoner, 2, send_at);
    let handoff = snap(&sb, send_at);
    let first_task = handoff["tasks"][0]["id"].as_str().expect("task id").to_string();
    let request_id = format!("cred-{first_task}");
    let handoff_messages = handoff["messages"].as_array().expect("messages");
    assert_eq!(handoff_messages.len(), 3, "{handoff}");
    assert_eq!(handoff_messages[0]["at"], json!(send_at));
    assert_eq!(handoff_messages[1]["at"], json!(send_at));
    let handoff_reply_at = handoff_messages[2]["at"].as_i64().expect("handoff reply at");
    assert!(handoff_reply_at >= send_at, "{handoff}");

    // A later host-event command must be strictly after the handoff reply.
    std::thread::sleep(Duration::from_millis(5));
    let ack_at = anvil_session::clock::unix_millis();
    assert!(
        ack_at > handoff_reply_at,
        "clock did not advance: {ack_at} <= {handoff_reply_at}"
    );
    let ack_reply = "已收到凭证，正在重新派发浏览器任务继续原目标";
    let final_reply = "已使用已保存凭证完成登录并继续原任务";
    reasoner.push_reply(json!({
        "reply": ack_reply,
        "operations": [{
            "op": "browser",
            "title": "重新登录继续任务",
            "goal": "打开原站点登录页自动使用已保存凭证并继续原目标"
        }]
    }));
    reasoner.push_reply(json!({ "reply": final_reply, "operations": [] }));

    let email = "synthetic-order-user@example.test";
    let password = "SYNTHETIC-ORDER-SECRET";
    let before_completion = anvil_session::clock::unix_millis();
    sb.submit_credential(
        &json!({
            "requestId": request_id,
            "site": "https://accounts.example.test",
            "values": { "email": email, "password": password },
            "save": true,
        }),
        ack_at,
        |name, payload| {
            host::store_credential_payload(
                &dir.join("data").join("catalog.sqlite"),
                name,
                payload,
                "2026-01-01T00:00:01Z",
            )
        },
    )
    .expect("valid credential submission");
    wait_for_requests(&sb, &reasoner, 4, ack_at);
    let after_completion = anvil_session::clock::unix_millis();
    let after = snap(&sb, ack_at);
    let messages = after["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 5, "{after}");
    let texts: Vec<&str> = messages
        .iter()
        .map(|message| message["text"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        texts,
        vec![
            "帮我登录后继续",
            "这个页面需要你登录",
            "请在凭证卡填写并保存一次，保存后会自动继续",
            ack_reply,
            final_reply
        ],
        "host message array order must stay user, handoff, credential prompt, ack, completion"
    );
    let ats: Vec<i64> = messages
        .iter()
        .map(|message| message["at"].as_i64().expect("message at"))
        .collect();
    assert!(
        ats.windows(2).all(|pair| pair[0] <= pair[1]),
        "completion must not sort before the earlier host-event message: {ats:?}"
    );
    assert_eq!(ats[0], send_at);
    assert_eq!(ats[1], send_at);
    assert_eq!(ats[2], handoff_reply_at);
    assert_eq!(ats[3], ack_at);
    let completion_at = ats[4];
    assert!(
        (before_completion..=after_completion).contains(&completion_at),
        "completion report must use the actual finish time: {completion_at} not in {before_completion}..={after_completion}"
    );
    assert!(
        completion_at >= ack_at,
        "stale last_observed_ms reused for completion: {completion_at} < {ack_at}"
    );
    let tasks = after["tasks"].as_array().expect("tasks");
    assert_eq!(tasks.len(), 2, "{after}");
    assert_eq!(tasks[1]["status"], json!("completed"));
    assert_eq!(tasks[1]["anchorMessageId"], messages[3]["id"]);
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}
