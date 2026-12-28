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
}

impl Backend for ScriptedBackend {
    fn catalog(&self) -> Value {
        json!({ "actions": [], "capabilities": [] })
    }

    fn context(&self, _query: &str) -> Value {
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
    let (sb, snapshot, _reasoner) = run_browser_handoff(&dir, now, credential_request_value());
    let task = &snapshot["tasks"][0];
    let task_id = task["id"].as_str().unwrap();
    assert_eq!(task["status"], json!("handoff"));
    let attachment = &task["attachments"][0];
    assert_eq!(attachment["kind"], json!("credential_request"));
    assert_eq!(attachment["requestId"], json!(format!("cred-{task_id}")));
    assert_eq!(attachment["site"], json!("https://accounts.example.test"));
    assert_eq!(attachment["displaySite"], json!("accounts.example.test"));
    assert_eq!(attachment["createdAt"], json!(now));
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
fn command_send_stores_inline_credential_and_only_sanitized_text_enters_state_prompt_and_logs() {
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
    reasoner.push_reply(json!({ "reply": "已收到登录请求", "operations": [] }));
    let snapshot = sb
        .command(json!({ "type": "send", "text": raw }), now)
        .expect("send");
    wait_for_requests(&sb, &reasoner, 1, now);

    let calls = backend.inline_calls();
    assert_eq!(calls.len(), 1, "inline credential must be stored exactly once");
    assert_eq!(calls[0].site, "https://example.com:8443");
    assert_eq!(calls[0].account, account);
    assert_eq!(calls[0].password, password);
    assert_eq!(calls[0].now_ms, now);

    let marker = super::inline_credentials::INLINE_CREDENTIAL_MARKER;
    let snapshot_text = snapshot.to_string();
    assert!(snapshot_text.contains(marker), "{snapshot_text}");
    assert!(snapshot_text.contains(url), "url must stay intact: {snapshot_text}");
    assert!(!snapshot_text.contains(account), "account leaked in snapshot");
    assert!(!snapshot_text.contains(password), "password leaked in snapshot");

    let prompt = reasoner.last_prompt();
    assert!(prompt.contains(marker), "{prompt}");
    assert!(prompt.contains(url), "{prompt}");
    assert!(!prompt.contains(account), "account leaked in prompt");
    assert!(!prompt.contains(password), "password leaked in prompt");

    let state_path = dir.join("data").join("superbot").join("state.json");
    let state_text = std::fs::read_to_string(&state_path).expect("state.json");
    assert!(state_text.contains(marker), "sanitized marker must be persisted");
    assert!(state_text.contains(url), "url must stay persisted");
    assert!(!state_text.contains(account), "account leaked in state");
    assert!(!state_text.contains(password), "password leaked in state");

    let logs = backend.logs().join("\n");
    assert!(!logs.contains(account) && !logs.contains(password), "logs leaked credential");
    let snapshot_json = snap(&sb, now);
    let stored_text = snapshot_json["messages"][0]["text"]
        .as_str()
        .expect("stored user message")
        .to_string();
    assert!(stored_text.contains(marker) && !stored_text.contains(account));
    assert!(!stored_text.contains(password));

    // Sending the host-sanitized text again must not store the marker as a
    // credential or call the store a second time.
    reasoner.push_reply(json!({ "reply": "继续处理", "operations": [] }));
    sb.command(json!({ "type": "send", "text": stored_text }), now + 1000)
        .expect("resend sanitized text");
    wait_for_requests(&sb, &reasoner, 2, now + 1000);
    assert_eq!(backend.inline_calls().len(), 1, "sanitized text must not be re-processed");
    assert!(!reasoner.last_prompt().contains(account));
    assert!(!reasoner.last_prompt().contains(password));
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
    if let Ok(state_text) = std::fs::read_to_string(&state_path) {
        assert!(!state_text.contains(account), "state leaked account");
        assert!(!state_text.contains(password), "state leaked password");
    }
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
    assert!(reasoner.last_prompt().contains(text));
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
