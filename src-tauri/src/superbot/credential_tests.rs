//! Login credential request handoff, submission validation and encrypted
//! credential storage tests. Every value here is synthetic; the only storage
//! touched is an isolated catalog under `.tmp/test`.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anvil_browser_session::protocol::{
    AuthRequiredReason, CredentialFieldMeta, OperatorEvent, RequestId,
};
use anvil_browser_session::{
    BrokerError, BrokerStatus, BrowserAct, BrowserBroker, BrowserObservation, BrowserSessionId,
    BrowserTabBinding, CredentialFillRequest, DirectAutoLoginOutcome, DirectLoginPage, FillOutcome,
    OpenOutcome, PageAuthState,
};
use serde_json::{Value, json};

use crate::anvi::tool_backend::AnviRuntimeBrowserToolBackend;
use crate::anvi::{
    AnviBrowserRuntime, AnviRuntimeConfig, CollaborativeCredentialCardRequest, SystemRuntimeClock,
};
use crate::superbot::tool_backend::BrowserToolBackend;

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

// ---------------------------------------------------------------------------
// ANVI-ARCH-07B: collaborative missing-credential -> trusted credential card
// bridge + auto-resume on the same owned page (all values synthetic, isolated
// temp data/catalog directories, no GUI/network/real credentials).
// ---------------------------------------------------------------------------

const BRIDGE_ORIGIN: &str = "https://accounts.example.test";
const BRIDGE_DISPLAY: &str = "accounts.example.test";
const BRIDGE_SECRET_SENTINEL: &str = "bridge-card-sentinel-7f19";

#[derive(Default)]
struct BridgeBrokerState {
    pages: HashMap<String, BrowserTabBinding>,
    next_tab: u64,
    fresh_tabs: u64,
    open_calls: u64,
    credential_requests: Vec<CredentialFillRequest>,
    direct_login_outcomes: VecDeque<DirectAutoLoginOutcome>,
}

#[derive(Clone)]
struct BridgeBroker {
    state: Arc<Mutex<BridgeBrokerState>>,
}

impl BridgeBroker {
    fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(BridgeBrokerState::default())),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BridgeBrokerState> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn fresh_tabs(&self) -> u64 {
        self.lock().fresh_tabs
    }

    fn open_calls(&self) -> u64 {
        self.lock().open_calls
    }

    fn credential_requests(&self) -> Vec<CredentialFillRequest> {
        self.lock().credential_requests.clone()
    }

    fn push_direct_login_outcome(&self, outcome: DirectAutoLoginOutcome) {
        self.lock().direct_login_outcomes.push_back(outcome);
    }
}

fn bridge_observation(url: &str) -> BrowserObservation {
    BrowserObservation {
        url: url.into(),
        title: "Sign in".into(),
        text_summary: "synthetic login page".into(),
        refs_summary: Some("@1 textbox \"邮箱或账号\"".into()),
        refs: Vec::new(),
        auth_state: PageAuthState::LoginDetected,
        document_id: Some("bridge-doc-1".into()),
        snapshot_id: Some("bridge-snap-1".into()),
        untrusted: true,
    }
}

impl BrowserBroker for BridgeBroker {
    fn open(&mut self, session: &BrowserSessionId, url: &str) -> Result<OpenOutcome, BrokerError> {
        let mut state = self.lock();
        state.open_calls += 1;
        let binding = if let Some(existing) = state.pages.get(session.as_str()).cloned() {
            existing
        } else {
            state.next_tab += 1;
            state.fresh_tabs += 1;
            let binding = BrowserTabBinding {
                tab_id: format!("t{}", state.next_tab),
                profile: "isolated".into(),
                generation: Some(state.fresh_tabs),
            };
            state
                .pages
                .insert(session.as_str().to_string(), binding.clone());
            binding
        };
        Ok(OpenOutcome {
            tab: binding,
            observation: bridge_observation(url),
        })
    }

    fn observe(&mut self, session: &BrowserSessionId) -> Result<BrowserObservation, BrokerError> {
        let state = self.lock();
        if state.pages.contains_key(session.as_str()) {
            Ok(bridge_observation("https://accounts.example.test/signin"))
        } else {
            Err(BrokerError::TabClosed)
        }
    }

    fn act(
        &mut self,
        session: &BrowserSessionId,
        _act: BrowserAct,
    ) -> Result<BrowserObservation, BrokerError> {
        let state = self.lock();
        if state.pages.contains_key(session.as_str()) {
            Ok(bridge_observation("https://accounts.example.test/signin"))
        } else {
            Err(BrokerError::TabClosed)
        }
    }

    fn inject_credential_fill(
        &mut self,
        session: &BrowserSessionId,
        request: CredentialFillRequest,
    ) -> Result<FillOutcome, BrokerError> {
        let mut state = self.lock();
        if !state.pages.contains_key(session.as_str()) {
            return Err(BrokerError::TabClosed);
        }
        let fields = request
            .fields
            .iter()
            .map(|field| field.key.clone())
            .collect::<Vec<_>>();
        state.credential_requests.push(request);
        Ok(FillOutcome::Filled { fields })
    }

    fn close(&mut self, session: &BrowserSessionId) -> Result<(), BrokerError> {
        self.lock().pages.remove(session.as_str());
        Ok(())
    }

    fn direct_auto_login(
        &mut self,
        session: &BrowserSessionId,
    ) -> Result<DirectAutoLoginOutcome, BrokerError> {
        let mut state = self.lock();
        if !state.pages.contains_key(session.as_str()) {
            return Err(BrokerError::TabClosed);
        }
        Ok(state
            .direct_login_outcomes
            .pop_front()
            .unwrap_or(DirectAutoLoginOutcome::NotLogin))
    }

    fn status(&mut self, session: &BrowserSessionId) -> Result<Option<BrokerStatus>, BrokerError> {
        let state = self.lock();
        Ok(state
            .pages
            .get(session.as_str())
            .map(|binding| BrokerStatus {
                attached: true,
                tab: Some(binding.clone()),
                url: "https://accounts.example.test/signin".into(),
                title: "Sign in".into(),
            }))
    }
}

struct UnusedBridgeLauncher;

impl crate::anvi::tool_backend::CollaborativeOperatorLauncher for UnusedBridgeLauncher {
    fn launch(
        &self,
        _goal: &str,
        _control: &std::sync::mpsc::Receiver<Value>,
        _progress: &mut dyn FnMut(Value),
        _gate_open: bool,
        _tab_id: &str,
        _collaboration: Arc<dyn crate::superbot::browser::collab::OperatorCollaboration>,
    ) -> Result<Value, String> {
        Err("test: collaborative launcher is not used in bridge tests".to_string())
    }
}

fn bridge_fields() -> Vec<CredentialFieldMeta> {
    vec![
        CredentialFieldMeta {
            key: "account".into(),
            field_type: "email".into(),
            label: "邮箱或账号".into(),
            hint: Some("请输入邮箱".into()),
            required: true,
            secret: false,
        },
        CredentialFieldMeta {
            key: "password".into(),
            field_type: "password".into(),
            label: "密码".into(),
            hint: Some("输入密码".into()),
            required: true,
            secret: true,
        },
    ]
}

fn bridge_auth_event(request_id: &str, reason: AuthRequiredReason) -> OperatorEvent {
    OperatorEvent::AuthRequired {
        request_id: RequestId::new(request_id),
        origin: BRIDGE_ORIGIN.into(),
        display_site: BRIDGE_DISPLAY.into(),
        reason,
        fields: bridge_fields(),
        message: None,
    }
}

struct BridgeEnv {
    dir: PathBuf,
    catalog: PathBuf,
    runtime: Arc<AnviBrowserRuntime<BridgeBroker>>,
    broker: BridgeBroker,
    backend: Arc<AnviRuntimeBrowserToolBackend<AnviBrowserRuntime<BridgeBroker>, UnusedBridgeLauncher>>,
    sb: Arc<Superbot>,
    reasoner: Arc<FakeReasoner>,
}

impl BridgeEnv {
    fn new(label: &str, now: i64) -> Self {
        let dir = scratch(label);
        let data_dir = dir.join("data");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        let catalog = data_dir.join("catalog.sqlite");
        let _ = anvil_catalog::Store::open(&catalog).expect("catalog");
        let broker = BridgeBroker::new();
        let runtime = AnviBrowserRuntime::assemble(
            AnviRuntimeConfig::new(&data_dir).with_catalog_database(Some(catalog.clone())),
            broker.clone(),
            Box::new(SystemRuntimeClock),
            Arc::new(SystemRuntimeClock),
        )
        .expect("runtime");
        let backend = Arc::new(AnviRuntimeBrowserToolBackend::with_operator_compat(
            runtime.clone(),
            Arc::new(UnusedBridgeLauncher),
        ));
        let (sb, reasoner) = make(&dir, ScriptedBackend::new(Err("unused".into())), now);
        sb.set_browser_tool_backend(backend.clone());
        sb.set_collaborative_credential_continuation(backend.clone());
        runtime.set_collaborative_credential_card_sink(Arc::new(
            super::SuperbotCredentialCardSink::new(Arc::downgrade(&sb)),
        ));
        Self {
            dir,
            catalog,
            runtime,
            broker,
            backend,
            sb,
            reasoner,
        }
    }
}

fn bridge_card_request(session: &BrowserSessionId, request_id: &str) -> CollaborativeCredentialCardRequest {
    CollaborativeCredentialCardRequest {
        session_id: session.clone(),
        request_id: RequestId::new(request_id),
        origin: BRIDGE_ORIGIN.into(),
        display_site: BRIDGE_DISPLAY.into(),
        fields: bridge_fields(),
        message: None,
    }
}

#[test]
fn collaborative_missing_credentials_creates_one_trusted_card_via_runtime_and_tool_wait() {
    let now = anvil_session::clock::unix_millis();
    let env = BridgeEnv::new("bridge-card", now);
    let session = env.runtime.default_session();
    env.runtime
        .open(&session, "https://accounts.example.test/signin")
        .expect("open");
    env.runtime.start_operator(&session, "sign in").expect("start");
    let collab = env.runtime.collaboration_for(&session);
    collab.emit_operator_event(bridge_auth_event(
        "auth-card-1",
        AuthRequiredReason::CredentialsMissing,
    ));
    assert!(env.broker.credential_requests().is_empty());
    assert_eq!(
        env.runtime.activation_status(&session).unwrap().unwrap().status,
        anvil_browser_session::ActivationStatus::WaitingUser
    );

    // The main agent's operator wait observes the real supervisor action while
    // the runtime sink has already materialized the trusted card task.
    let wait = env
        .backend
        .operator_wait(&json!({ "afterSeq": 0, "timeoutMs": 0 }))
        .expect("operator wait");
    assert!(
        wait["workspaceEvents"].as_array().expect("workspace events").iter().any(|event| {
            event["payload"]["action"] == json!("ask_user_for_credentials")
                && event["payload"]["requestId"] == json!("auth-card-1")
        }),
        "{wait}"
    );
    assert!(
        wait["events"].as_array().expect("events").iter().any(|event| {
            event["kind"] == json!("auth_required")
                && event["payload"]["requestId"] == json!("auth-card-1")
        }),
        "{wait}"
    );

    let snapshot = snap(&env.sb, now);
    let tasks = snapshot["tasks"].as_array().expect("tasks");
    assert_eq!(tasks.len(), 1, "{snapshot}");
    let task = &tasks[0];
    assert_eq!(task["id"], json!("card-auth-card-1"));
    assert_eq!(task["kind"], json!("browser"));
    assert_eq!(task["status"], json!("handoff"));
    assert_eq!(task["anchorMessageId"], Value::Null);
    assert_eq!(task["sessionId"], json!("default"));
    assert!(task["title"].as_str().unwrap_or_default().contains(BRIDGE_DISPLAY));
    assert!(task["detail"].as_str().unwrap_or_default().contains(BRIDGE_DISPLAY));
    let attachments = task["attachments"].as_array().expect("attachments");
    assert_eq!(attachments.len(), 1, "{task}");
    let attachment = &attachments[0];
    assert_eq!(attachment["kind"], json!("credential_request"));
    assert_eq!(attachment["requestId"], json!("cred-card-auth-card-1"));
    assert_eq!(attachment["site"], json!(BRIDGE_ORIGIN));
    assert_eq!(attachment["displaySite"], json!(BRIDGE_DISPLAY));
    assert_eq!(attachment["resolvedAt"], Value::Null);
    assert!(attachment.get("savedAt").is_none());
    assert!(attachment.get("savedFields").is_none());
    assert!(attachment["createdAt"].as_i64().unwrap_or(0) > 0);
    let fields = attachment["fields"].as_array().expect("fields");
    assert_eq!(fields.len(), 2);
    assert_eq!(fields[0]["key"], json!("account"));
    assert_eq!(fields[0]["type"], json!("email"));
    assert_eq!(fields[0]["label"], json!("邮箱或账号"));
    assert_eq!(fields[0]["placeholder"], json!("请输入邮箱"));
    assert_eq!(fields[0]["required"], json!(true));
    assert_eq!(fields[0]["secret"], json!(false));
    assert!(fields[0].get("value").is_none());
    assert_eq!(fields[1]["key"], json!("password"));
    assert_eq!(fields[1]["type"], json!("password"));
    assert_eq!(fields[1]["label"], json!("密码"));
    assert_eq!(fields[1]["placeholder"], json!(""));
    assert_eq!(fields[1]["required"], json!(true));
    assert_eq!(fields[1]["secret"], json!(true));
    assert!(fields[1].get("value").is_none());
    let snapshot_text = snapshot.to_string();
    assert!(!snapshot_text.contains(BRIDGE_SECRET_SENTINEL));
    let state_path = env.dir.join("data").join("superbot").join("state.json");
    let state_text = std::fs::read_to_string(&state_path).expect("state.json");
    assert!(!state_text.contains(BRIDGE_SECRET_SENTINEL));
    assert!(state_text.contains("cred-card-auth-card-1"));

    // A repeated identical event (machine rejects duplicate request ids) and a
    // second wait must never create a second task or attachment.
    let _ = env.runtime.apply_operator_event(
        &session,
        bridge_auth_event("auth-card-1", AuthRequiredReason::CredentialsMissing),
    );
    let _ = env
        .backend
        .operator_wait(&json!({
            "afterSeq": wait["cursor"].as_u64().unwrap_or(0),
            "timeoutMs": 0
        }))
        .expect("second wait");
    let repeated = snap(&env.sb, now);
    assert_eq!(repeated["tasks"].as_array().map(Vec::len), Some(1), "{repeated}");
    assert_eq!(
        repeated["tasks"][0]["attachments"].as_array().map(Vec::len),
        Some(1)
    );

    // Direct re-delivery through the host sink is idempotent as well.
    assert!(
        env.sb
            .ensure_collaborative_credential_card(&bridge_card_request(&session, "auth-card-1"))
    );
    assert_eq!(
        snap(&env.sb, now)["tasks"].as_array().map(Vec::len),
        Some(1)
    );

    drop(collab);
    env.sb.shutdown();
    let _ = std::fs::remove_dir_all(&env.dir);
}

#[test]
fn collaborative_saved_and_rejected_credentials_never_create_cards() {
    let now = anvil_session::clock::unix_millis();
    let env = BridgeEnv::new("bridge-no-reprompt", now);
    let session = env.runtime.default_session();
    host::store_inline_credential_payload(
        &env.catalog,
        BRIDGE_ORIGIN,
        "synthetic-bridge-saved@example.test",
        "bridge-available-sentinel-44",
        now,
    )
    .expect("store saved credential row");
    assert_eq!(
        env.runtime.credential_status(BRIDGE_ORIGIN).state,
        anvil_browser_session::CredentialState::Available
    );
    env.runtime
        .open(&session, "https://accounts.example.test/signin")
        .expect("open");
    env.runtime.start_operator(&session, "sign in").expect("start");
    let collab = env.runtime.collaboration_for(&session);

    // Already-saved/user-supplied credentials auto-inject on the same page; no
    // credential card is created or re-prompted.
    collab.emit_operator_event(bridge_auth_event(
        "auth-available-1",
        AuthRequiredReason::CredentialsMissing,
    ));
    let requests = env.broker.credential_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].request_id.as_str(), "auth-available-1");
    let snapshot = snap(&env.sb, now);
    assert!(
        snapshot["tasks"].as_array().is_none_or(Vec::is_empty),
        "saved credentials must not create a credential card: {snapshot}"
    );
    let workspace_text = serde_json::to_string(
        &env.runtime.workspace_events_since(0, 200).expect("workspace events"),
    )
    .expect("serialize workspace events");
    assert!(!workspace_text.contains("bridge-available-sentinel-44"));
    assert!(workspace_text.contains("inject_saved_credential"), "{workspace_text}");

    // Rejected credentials must not auto-reinject and must not create a card;
    // the request_credential_update action/event stays visible for the model.
    env.runtime.mark_credentials_rejected(BRIDGE_ORIGIN);
    collab.emit_operator_event(bridge_auth_event(
        "auth-rejected-1",
        AuthRequiredReason::CredentialsMissing,
    ));
    assert_eq!(
        env.broker.credential_requests().len(),
        1,
        "rejected credentials must not be auto-reinjected"
    );
    let rejected_snapshot = snap(&env.sb, now);
    assert!(
        rejected_snapshot["tasks"].as_array().is_none_or(Vec::is_empty),
        "rejected credentials must not auto-create a credential card: {rejected_snapshot}"
    );
    let workspace = env.runtime.workspace_events_since(0, 200).expect("workspace events");
    assert!(
        workspace.iter().any(|event| {
            event.payload["action"] == json!("request_credential_update")
                && event.payload["requestId"] == json!("auth-rejected-1")
        }),
        "{workspace:?}"
    );
    assert!(!workspace.iter().any(|event| {
        event.payload["requestId"] == json!("auth-rejected-1")
            && event.payload["action"] == json!("ask_user_for_credentials")
    }));

    drop(collab);
    env.sb.shutdown();
    let _ = std::fs::remove_dir_all(&env.dir);
}

#[test]
fn collaborative_card_submit_resumes_waiting_operator_on_same_page_without_reprompt() {
    let now = anvil_session::clock::unix_millis();
    let env = BridgeEnv::new("bridge-resume", now);
    let session = env.runtime.default_session();
    env.runtime
        .open(&session, "https://accounts.example.test/signin")
        .expect("open");
    env.runtime.start_operator(&session, "sign in").expect("start");
    let collab = env.runtime.collaboration_for(&session);
    collab.emit_operator_event(bridge_auth_event(
        "auth-resume-1",
        AuthRequiredReason::CredentialsMissing,
    ));
    let pending = snap(&env.sb, now);
    assert_eq!(
        pending["tasks"][0]["attachments"][0]["resolvedAt"],
        Value::Null
    );
    assert!(env.broker.credential_requests().is_empty());
    let open_calls_before = env.broker.open_calls();
    let fresh_tabs_before = env.broker.fresh_tabs();

    // A second collaboration sink cursor starts after the already-queued
    // CredentialUnavailable notice, simulating the waiting operator that will
    // receive the post-submit CredentialFilled notice.
    let waiter = env.runtime.collaboration_for(&session);
    let wait_thread = std::thread::spawn(move || {
        waiter.wait_for_delivery(Duration::from_millis(4_000))
    });

    let email = "synthetic-bridge-user@example.test";
    let password = "bridge-password-sentinel-c41d";
    let event_reply = "已保存凭证，协作操作员正在同一页面继续原任务";
    env.reasoner
        .push_reply(json!({ "reply": event_reply, "operations": [] }));
    let requests_before = env.reasoner.request_count();
    let at = now + 1_000;
    let mut stored: Option<(String, String)> = None;
    let submission = json!({
        "requestId": "cred-card-auth-resume-1",
        "site": BRIDGE_ORIGIN,
        "values": { "account": email, "password": password },
        "save": true,
    });
    let catalog = env.catalog.clone();
    let result = env
        .sb
        .submit_credential(&submission, at, |name, payload| {
            stored = Some((name.to_string(), payload.to_string()));
            host::store_credential_payload(&catalog, name, payload, "2026-01-01T00:00:01Z")
        })
        .expect("valid collaborative credential submission");
    assert_eq!(
        result,
        json!({
            "ok": true,
            "requestId": "cred-card-auth-resume-1",
            "site": BRIDGE_ORIGIN,
            "savedFields": ["account", "password"],
            "savedAt": at,
        })
    );
    let (stored_name, stored_payload) = stored.expect("credential store called");
    assert_eq!(stored_name, format!("superbot-login:{BRIDGE_ORIGIN}"));
    let payload_json: Value = serde_json::from_str(&stored_payload).expect("payload json");
    assert_eq!(payload_json["site"], json!(BRIDGE_ORIGIN));
    assert_eq!(payload_json["requestId"], json!("cred-card-auth-resume-1"));
    assert_eq!(payload_json["fields"]["account"], json!(email));
    assert_eq!(payload_json["fields"]["password"], json!(password));

    // Waiting operator wakes with CredentialFilled on the same request/page.
    let delivery = wait_thread
        .join()
        .expect("wait thread join")
        .expect("CredentialFilled delivery");
    match delivery.as_notice().expect("host notice delivery") {
        anvil_browser_session::HostCredentialNotice::CredentialFilled {
            request_id,
            origin,
            fields_filled,
        } => {
            assert_eq!(request_id.as_str(), "auth-resume-1");
            assert_eq!(origin, BRIDGE_ORIGIN);
            assert_eq!(
                fields_filled,
                &vec!["account".to_string(), "password".to_string()]
            );
        }
        other => panic!("expected CredentialFilled notice, got {other:?}"),
    }
    assert_eq!(
        env.broker.credential_requests().len(),
        1,
        "operator must be filled exactly once"
    );
    assert_eq!(
        env.broker.credential_requests()[0].request_id.as_str(),
        "auth-resume-1"
    );
    assert_eq!(env.broker.fresh_tabs(), fresh_tabs_before, "no new tab");
    assert_eq!(env.broker.open_calls(), open_calls_before, "no reopen/reload");
    assert_eq!(
        env.runtime.activation_status(&session).unwrap().unwrap().status,
        anvil_browser_session::ActivationStatus::Running,
        "the same activation continues on the owned page"
    );

    // The model receives one safe collaborative host event, never values, and
    // produces the user-visible acknowledgement itself.
    wait_for_requests(&env.sb, &env.reasoner, requests_before + 1, at);
    let prompt = env.reasoner.last_prompt();
    assert!(
        prompt.contains(
            "【宿主事件】用户已通过凭证卡保存了站点 accounts.example.test 的登录凭证（已加密存储）"
        ),
        "{prompt}"
    );
    assert!(
        prompt.contains("请在当前持久浏览器页面上直接用 browser.observe/browser.text 查看页面并用 browser.act 继续原任务"),
        "{prompt}"
    );
    assert!(
        prompt.contains("不要重新打开页面、不要使用 browser.operator.*、也不要再次向用户索要或复述凭证"),
        "{prompt}"
    );
    assert!(!prompt.contains(email), "prompt leaked synthetic account");
    assert!(!prompt.contains(password), "prompt leaked synthetic password");

    let after = snap(&env.sb, at);
    let task = &after["tasks"][0];
    assert_eq!(task["id"], json!("card-auth-resume-1"));
    let attachment = &task["attachments"][0];
    assert_eq!(attachment["resolvedAt"], json!(at));
    assert_eq!(attachment["savedAt"], json!(at));
    assert_eq!(
        attachment["savedFields"],
        json!(["account", "password"])
    );
    assert!(attachment.get("values").is_none());
    assert_eq!(after["tasks"].as_array().map(Vec::len), Some(1));
    let after_text = after.to_string();
    assert!(after_text.contains(event_reply), "reply must be model-generated");
    assert!(!after_text.contains(email), "{after_text}");
    assert!(!after_text.contains(password), "{after_text}");
    let state_text = std::fs::read_to_string(
        env.dir.join("data").join("superbot").join("state.json"),
    )
    .expect("state.json");
    assert!(!state_text.contains(email), "{state_text}");
    assert!(!state_text.contains(password), "{state_text}");
    assert!(state_text.contains("\"resolvedAt\""));
    let db_bytes = std::fs::read(&env.catalog).expect("catalog bytes");
    assert!(!db_bytes.windows(email.len()).any(|window| window == email.as_bytes()));
    assert!(
        !db_bytes
            .windows(password.len())
            .any(|window| window == password.as_bytes())
    );
    let catalog_store = anvil_catalog::Store::open(&env.catalog).expect("open catalog");
    let ciphertext = catalog_store
        .load_credential(&stored_name)
        .expect("load credential")
        .expect("credential row");
    let decrypted =
        anvil_catalog::secrets::unprotect(catalog_store.dir(), &ciphertext).expect("unprotect");
    assert_eq!(decrypted, stored_payload);
    assert!(!decrypted.contains(email) || decrypted == stored_payload);

    // Replay is rejected with no second store, injection, notice, model wake
    // or state mutation.
    let before_replay = snap(&env.sb, at);
    let requests_before_replay = env.reasoner.request_count();
    let replay = env
        .sb
        .submit_credential(&submission, at + 1, |_, _| {
            panic!("replay must not call the credential store")
        })
        .expect_err("replay rejected");
    assert!(
        replay.contains("已保存") || replay.contains("已失效"),
        "{replay}"
    );
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(env.reasoner.request_count(), requests_before_replay);
    assert_eq!(env.broker.credential_requests().len(), 1);
    assert_eq!(snap(&env.sb, at), before_replay);

    // After the saved credential row exists (policy now UserSupplied), a new
    // missing-credential auth request auto-injects again and never creates a
    // second card or re-prompts the user.
    assert!(matches!(
        env.runtime.credential_status(BRIDGE_ORIGIN).state,
        anvil_browser_session::CredentialState::Available
            | anvil_browser_session::CredentialState::UserSupplied
    ));
    collab.emit_operator_event(bridge_auth_event(
        "auth-resume-2-reuse",
        AuthRequiredReason::CredentialsMissing,
    ));
    assert_eq!(
        env.broker.credential_requests().len(),
        2,
        "saved row must auto-inject without re-prompting"
    );
    let after_reuse = snap(&env.sb, at);
    assert_eq!(after_reuse["tasks"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        after_reuse["tasks"][0]["attachments"][0]["resolvedAt"],
        json!(at)
    );
    let reuse_workspace = env.runtime.workspace_events_since(0, 200).expect("workspace events");
    assert!(!reuse_workspace.iter().any(|event| {
        event.payload["requestId"] == json!("auth-resume-2-reuse")
            && event.payload["action"] == json!("ask_user_for_credentials")
    }));

    drop(collab);
    env.sb.shutdown();
    let _ = std::fs::remove_dir_all(&env.dir);
}

#[test]
fn collaborative_card_submit_without_pending_auth_still_saves_once_and_does_not_claim_resume() {
    let now = anvil_session::clock::unix_millis();
    let env = BridgeEnv::new("bridge-expired", now);
    let session = env.runtime.default_session();
    env.runtime
        .open(&session, "https://accounts.example.test/signin")
        .expect("open");
    env.runtime.start_operator(&session, "sign in").expect("start");
    let collab = env.runtime.collaboration_for(&session);
    collab.emit_operator_event(bridge_auth_event(
        "auth-expired-1",
        AuthRequiredReason::CredentialsMissing,
    ));
    let pending = snap(&env.sb, now);
    assert_eq!(pending["tasks"][0]["id"], json!("card-auth-expired-1"));
    // Stop/handoff ends the activation and cancels the pending auth request;
    // the saved credential must still be stored once and never misreported.
    env.runtime
        .stop_operator(&session, Some("test handoff before save"))
        .expect("stop");
    assert!(env.runtime.activation_status(&session).unwrap().is_none());

    let email = "synthetic-bridge-late@example.test";
    let password = "bridge-late-sentinel-81aa";
    let event_reply = "已保存凭证；当前没有等待中的协作操作员";
    env.reasoner
        .push_reply(json!({ "reply": event_reply, "operations": [] }));
    let requests_before = env.reasoner.request_count();
    let at = now + 1_000;
    let catalog = env.catalog.clone();
    let result = env
        .sb
        .submit_credential(
            &json!({
                "requestId": "cred-card-auth-expired-1",
                "site": BRIDGE_ORIGIN,
                "values": { "account": email, "password": password },
                "save": true,
            }),
            at,
            |name, payload| {
                host::store_credential_payload(&catalog, name, payload, "2026-01-01T00:00:01Z")
            },
        )
        .expect("late submission still saves");
    assert_eq!(result["ok"], json!(true));
    assert!(
        env.broker.credential_requests().is_empty(),
        "expired/handed-off auth must not inject into the page"
    );
    wait_for_requests(&env.sb, &env.reasoner, requests_before + 1, at);
    let prompt = env.reasoner.last_prompt();
    assert!(
        prompt.contains("请在当前 Anvi 持久浏览器页面上直接用 browser.observe/browser.text"),
        "{prompt}"
    );
    assert!(
        prompt.contains("不要重新打开页面、不要使用 browser.operator.*、也不要再次向用户索要或复述凭证"),
        "{prompt}"
    );
    assert!(!prompt.contains(email) && !prompt.contains(password));
    let after = snap(&env.sb, at);
    assert_eq!(after["tasks"].as_array().map(Vec::len), Some(1));
    assert_eq!(after["tasks"][0]["attachments"][0]["resolvedAt"], json!(at));
    let after_text = after.to_string();
    assert!(after_text.contains(event_reply));
    assert!(!after_text.contains(email) && !after_text.contains(password));

    // Exactly one host event/model wake; replay adds nothing.
    let requests_after = env.reasoner.request_count();
    let replay = env
        .sb
        .submit_credential(
            &json!({
                "requestId": "cred-card-auth-expired-1",
                "site": BRIDGE_ORIGIN,
                "values": { "account": email, "password": password },
                "save": true,
            }),
            at + 1,
            |_, _| panic!("replay must not store"),
        )
        .expect_err("replay rejected");
    assert!(replay.contains("已保存") || replay.contains("已失效"));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(env.reasoner.request_count(), requests_after);

    drop(collab);
    env.sb.shutdown();
    let _ = std::fs::remove_dir_all(&env.dir);
}

#[test]
fn persisted_collaborative_card_survives_restart_and_resolved_cards_do_not_repeat() {
    let now = anvil_session::clock::unix_millis();
    let env = BridgeEnv::new("bridge-persist", now);
    let session = env.runtime.default_session();
    env.runtime
        .open(&session, "https://accounts.example.test/signin")
        .expect("open");
    env.runtime.start_operator(&session, "sign in").expect("start");
    let collab = env.runtime.collaboration_for(&session);
    collab.emit_operator_event(bridge_auth_event(
        "auth-persist-1",
        AuthRequiredReason::CredentialsMissing,
    ));
    let pending = snap(&env.sb, now);
    assert_eq!(pending["tasks"][0]["id"], json!("card-auth-persist-1"));
    assert_eq!(
        pending["tasks"][0]["attachments"][0]["requestId"],
        json!("cred-card-auth-persist-1")
    );
    assert_eq!(
        pending["tasks"][0]["attachments"][0]["resolvedAt"],
        Value::Null
    );
    let dir = env.dir.clone();
    let catalog = env.catalog.clone();
    drop(collab);
    env.sb.shutdown();
    // Release the runtime/backend view; only Superbot state persists.
    let BridgeEnv { runtime, .. } = env;
    drop(runtime);

    // Restart: the unresolved card is restored, still submittable with the
    // same requestId/site/fields, and the sink cannot duplicate it.
    let now2 = now + 5_000;
    let (restarted, restarted_reasoner) = make(
        &dir,
        ScriptedBackend::new(Err("unused".into())),
        now2,
    );
    let restored = snap(&restarted, now2);
    let restored_task = &restored["tasks"][0];
    assert_eq!(restored_task["id"], json!("card-auth-persist-1"));
    assert_eq!(restored_task["status"], json!("handoff"));
    assert_eq!(
        restored_task["attachments"][0]["requestId"],
        json!("cred-card-auth-persist-1")
    );
    assert_eq!(restored_task["attachments"][0]["resolvedAt"], Value::Null);
    assert_eq!(
        restored_task["attachments"][0]["fields"].as_array().map(Vec::len),
        Some(2)
    );
    assert!(
        restarted.ensure_collaborative_credential_card(&bridge_card_request(
            &session,
            "auth-persist-1"
        ))
    );
    assert_eq!(
        snap(&restarted, now2)["tasks"].as_array().map(Vec::len),
        Some(1)
    );

    let email = "synthetic-bridge-restart@example.test";
    let password = "bridge-restart-sentinel-2c6e";
    let event_reply = "已保存凭证，正在原会话持久页面继续";
    restarted_reasoner.push_reply(json!({ "reply": event_reply, "operations": [] }));
    let requests_before = restarted_reasoner.request_count();
    let at = now2 + 1_000;
    let catalog_for_store = catalog.clone();
    let result = restarted
        .submit_credential(
            &json!({
                "requestId": "cred-card-auth-persist-1",
                "site": BRIDGE_ORIGIN,
                "values": { "account": email, "password": password },
                "save": true,
            }),
            at,
            |name, payload| {
                host::store_credential_payload(
                    &catalog_for_store,
                    name,
                    payload,
                    "2026-01-01T00:00:01Z",
                )
            },
        )
        .expect("restored card submittable");
    assert_eq!(result["ok"], json!(true));
    wait_for_requests(&restarted, &restarted_reasoner, requests_before + 1, at);
    // No runtime continuation is wired after restart: the host event must be
    // the safe not-resumed variant and never claim the operator continued.
    assert!(
        restarted_reasoner
            .last_prompt()
            .contains("请在当前 Anvi 持久浏览器页面上直接用 browser.observe/browser.text")
    );
    let resolved = snap(&restarted, at);
    assert_eq!(resolved["tasks"][0]["attachments"][0]["resolvedAt"], json!(at));
    assert_eq!(
        resolved["tasks"][0]["attachments"][0]["savedFields"],
        json!(["account", "password"])
    );
    let resolved_text = resolved.to_string();
    assert!(resolved_text.contains(event_reply));
    assert!(!resolved_text.contains(email) && !resolved_text.contains(password));
    restarted.shutdown();

    // Another restart keeps the resolved card and never re-creates or reopens
    // a pending card for the same request.
    let (again, _) = make(
        &dir,
        ScriptedBackend::new(Err("unused".into())),
        now2 + 10_000,
    );
    let again_snapshot = snap(&again, now2 + 10_000);
    assert_eq!(again_snapshot["tasks"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        again_snapshot["tasks"][0]["attachments"][0]["resolvedAt"],
        json!(at)
    );
    assert!(again.ensure_collaborative_credential_card(&bridge_card_request(
        &session,
        "auth-persist-1"
    )));
    let after_ensure = snap(&again, now2 + 10_000);
    assert_eq!(after_ensure["tasks"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        after_ensure["tasks"][0]["attachments"][0]["resolvedAt"],
        json!(at)
    );
    again.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn malformed_collaborative_metadata_fails_closed_without_card_or_secret_leak() {
    let now = anvil_session::clock::unix_millis();
    let dir = scratch("bridge-fail-closed");
    let (sb, _reasoner) = make(
        &dir,
        ScriptedBackend::new(Err("unused".into())),
        now,
    );
    let session = BrowserSessionId::from("default");
    let valid = bridge_card_request(&session, "auth-bad");

    let mut invalid_origin = valid.clone();
    invalid_origin.origin = "file:///etc/passwd".into();
    assert!(!sb.ensure_collaborative_credential_card(&invalid_origin));

    let mut invalid_type = valid.clone();
    invalid_type.fields = vec![CredentialFieldMeta {
        key: "password".into(),
        field_type: "evil".into(),
        label: "密码".into(),
        hint: Some("malformed-sentinel-1".into()),
        required: true,
        secret: true,
    }];
    assert!(!sb.ensure_collaborative_credential_card(&invalid_type));

    let mut empty_label = valid.clone();
    empty_label.fields = vec![CredentialFieldMeta {
        key: "account".into(),
        field_type: "email".into(),
        label: String::new(),
        hint: None,
        required: true,
        secret: false,
    }];
    assert!(!sb.ensure_collaborative_credential_card(&empty_label));

    let mut too_many = valid.clone();
    too_many.fields = (0..7)
        .map(|index| CredentialFieldMeta {
            key: format!("field_{index}"),
            field_type: "text".into(),
            label: format!("字段{index}"),
            hint: None,
            required: false,
            secret: false,
        })
        .collect();
    assert!(!sb.ensure_collaborative_credential_card(&too_many));

    let mut duplicate = valid.clone();
    duplicate.fields = vec![
        CredentialFieldMeta {
            key: "account".into(),
            field_type: "email".into(),
            label: "邮箱".into(),
            hint: None,
            required: true,
            secret: false,
        },
        CredentialFieldMeta {
            key: "account".into(),
            field_type: "text".into(),
            label: "账号".into(),
            hint: None,
            required: false,
            secret: false,
        },
    ];
    assert!(!sb.ensure_collaborative_credential_card(&duplicate));

    let mut oversized_id = valid.clone();
    oversized_id.request_id = RequestId::new(format!("auth-{}", "a".repeat(112)));
    assert!(!sb.ensure_collaborative_credential_card(&oversized_id));

    // Secret-field hint/value-bearing raw metadata is scrubbed or rejected by
    // the shared sanitizer; no value can ever enter the attachment.
    let sentinel = "SYNTHETIC-BRIDGE-VALUE-LEAK-77";
    let malicious = json!([
        {
            "key": "account",
            "type": "email",
            "label": "邮箱",
            "placeholder": "请输入邮箱",
            "required": true,
            "secret": false,
            "value": sentinel
        },
        {
            "key": "password",
            "type": "password",
            "label": "密码",
            "placeholder": sentinel,
            "required": true,
            "secret": false,
            "value": sentinel
        }
    ]);
    let attachment =
        credential::sanitize_collaborative_request(
            BRIDGE_ORIGIN,
            malicious.as_array().expect("fields"),
            "card-auth-malicious",
            now,
        )
            .expect("malicious metadata sanitized");
    let attachment_text = attachment.to_string();
    assert!(!attachment_text.contains(sentinel), "{attachment_text}");
    assert!(attachment["fields"][0].get("value").is_none());
    assert!(attachment["fields"][1].get("value").is_none());
    assert_eq!(attachment["fields"][1]["secret"], json!(true));
    assert_eq!(attachment["fields"][1]["placeholder"], json!(""));
    assert!(credential::sanitize_collaborative_request(
        BRIDGE_ORIGIN,
        json!([{ "key": "account" }]).as_array().expect("fields"),
        "card-auth-missing-fields",
        now
    )
    .is_none());

    let snapshot = snap(&sb, now);
    assert!(
        snapshot["tasks"].as_array().is_none_or(Vec::is_empty),
        "malformed metadata must not create any task/card: {snapshot}"
    );
    let snapshot_text = snapshot.to_string();
    assert!(!snapshot_text.contains(sentinel));
    assert!(!snapshot_text.contains("malformed-sentinel-1"));
    sb.shutdown();
    let state_path = dir.join("data").join("superbot").join("state.json");
    if let Ok(state_text) = std::fs::read_to_string(&state_path) {
        assert!(!state_text.contains(sentinel));
        assert!(!state_text.contains("malformed-sentinel-1"));
    }
    let _ = std::fs::remove_dir_all(&dir);
}


#[test]
fn direct_browser_missing_credentials_creates_card_and_saved_row_autofills_next_observe() {
    use crate::anvi::tool_backend::AnviRuntimeBrowserToolBackend;
    use crate::superbot::tool_backend::BrowserToolBackend;
    let now = anvil_session::clock::unix_millis();
    let env = BridgeEnv::new("direct-card", now);
    let direct_backend = Arc::new(AnviRuntimeBrowserToolBackend::new(
        env.runtime.clone(),
        Arc::new(UnusedBridgeLauncher),
    ));
    env.sb.set_browser_tool_backend(direct_backend.clone());
    env.sb
        .set_collaborative_credential_continuation(direct_backend.clone());

    // Production default backend rejects the retired operator entry.
    let disabled = direct_backend
        .operator_start(&json!({ "goal": "sign in" }))
        .expect_err("operator entry disabled");
    assert!(disabled.contains("已停用"), "{disabled}");

    env.broker.push_direct_login_outcome(DirectAutoLoginOutcome::Missing {
        page: DirectLoginPage {
            origin: BRIDGE_ORIGIN.into(),
            display_site: BRIDGE_DISPLAY.into(),
            fields: bridge_fields(),
        },
    });
    let opened = direct_backend
        .open(&json!({ "url": "https://accounts.example.test/signin" }))
        .expect("direct open login");
    assert_eq!(opened["credentialCardRequested"], json!(true));
    assert!(opened.get("credentialsAutoFilled").is_none());

    // The host created a real trusted credential card in Superbot state.
    let snapshot = snap(&env.sb, now);
    let tasks = snapshot["tasks"].as_array().expect("tasks");
    assert_eq!(tasks.len(), 1, "{snapshot}");
    let task = &tasks[0];
    assert_eq!(task["kind"], json!("browser"));
    assert_eq!(task["status"], json!("handoff"));
    assert!(task["id"].as_str().unwrap_or_default().starts_with("card-direct-"));
    let attachment = &task["attachments"][0];
    assert_eq!(attachment["kind"], json!("credential_request"));
    assert_eq!(attachment["site"], json!(BRIDGE_ORIGIN));
    assert_eq!(attachment["displaySite"], json!(BRIDGE_DISPLAY));
    let request_id = attachment["requestId"].as_str().expect("requestId").to_string();
    let fields = attachment["fields"].as_array().expect("fields");
    assert_eq!(fields.len(), 2);
    assert!(fields.iter().all(|field| field.get("value").is_none()));

    // Submitting the card encrypts the values once, emits one direct-guided
    // host event and wakes the model without fabricating success.
    let email = "synthetic-direct-user@example.test";
    let password = "{{SECRET_wqdbmvxd}}";
    let event_reply = "已保存凭证，宿主会在原页面继续使用。";
    env.reasoner
        .push_reply(json!({ "reply": event_reply, "operations": [] }));
    let requests_before = env.reasoner.request_count();
    let submission = json!({
        "requestId": request_id,
        "site": BRIDGE_ORIGIN,
        "values": { "account": email, "password": password },
        "save": true,
    });
    let catalog = env.catalog.clone();
    let at = now + 1_000;
    let result = env
        .sb
        .submit_credential(&submission, at, |name, payload| {
            host::store_credential_payload(&catalog, name, payload, "2026-01-01T00:00:01Z")
        })
        .expect("direct card submission");
    assert_eq!(result["ok"], json!(true));
    assert_eq!(result["savedFields"], json!(["account", "password"]));
    wait_for_requests(&env.sb, &env.reasoner, requests_before + 1, at);
    let prompt = env.reasoner.last_prompt();
    assert!(prompt.contains("browser.observe/browser.text"), "{prompt}");
    assert!(prompt.contains("当前 Anvi 持久浏览器页面"), "{prompt}");
    assert!(prompt.contains("不要使用 browser.operator.*"), "{prompt}");
    assert!(!prompt.contains(email), "prompt leaked account");
    assert!(!prompt.contains(password), "prompt leaked password");
    let snapshot_text = snap(&env.sb, at).to_string();
    assert!(!snapshot_text.contains(email));
    assert!(!snapshot_text.contains(password));
    let state_text = std::fs::read_to_string(env.dir.join("data").join("superbot").join("state.json"))
        .expect("state.json");
    assert!(!state_text.contains(email));
    assert!(!state_text.contains(password));

    // Next direct observe auto-fills the just-saved encrypted credential row.
    env.broker.push_direct_login_outcome(DirectAutoLoginOutcome::Filled {
        fields: vec!["account".into(), "password".into()],
    });
    let next = direct_backend
        .observe(&json!({}))
        .expect("observe after card saved");
    assert_eq!(
        next["credentialsAutoFilled"],
        json!(["account", "password"])
    );
    let next_text = next.to_string();
    assert!(!next_text.contains(email));
    assert!(!next_text.contains(password));
    let workspace_text = serde_json::to_string(
        &env.runtime.workspace_events_since(0, 200).expect("workspace events"),
    )
    .expect("serialize");
    assert!(!workspace_text.contains(email));
    assert!(!workspace_text.contains(password));

    env.sb.shutdown();
    let _ = std::fs::remove_dir_all(&env.dir);
}
