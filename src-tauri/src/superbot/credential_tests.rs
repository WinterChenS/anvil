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

struct ScriptedBackend {
    browser_result: Mutex<Option<Result<Value, String>>>,
}

impl ScriptedBackend {
    fn new(browser_result: Result<Value, String>) -> Arc<Self> {
        Arc::new(Self {
            browser_result: Mutex::new(Some(browser_result)),
        })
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

    fn browser_run(
        &self,
        _goal: &str,
        _control: &std::sync::mpsc::Receiver<Value>,
        _progress: &mut dyn FnMut(Value),
    ) -> Result<Value, String> {
        self.browser_result
            .lock()
            .unwrap()
            .take()
            .unwrap_or_else(|| Err("test: no browser script".to_string()))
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

fn run_browser_handoff(dir: &Path, now: i64, credential_request: Value) -> (Arc<Superbot>, Value) {
    let backend = ScriptedBackend::new(Ok(json!({
        "handoff": true,
        "summary": "页面出现密码输入框，需要用户本人登录",
        "credentialRequest": credential_request,
    })));
    let (sb, reasoner) = make(dir, backend, now);
    sb.command(json!({ "type": "configure", "enabled": true }), now)
        .expect("enable");
    reasoner.replies.lock().unwrap().push_back(json!({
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
    (sb, snapshot)
}

fn pending_request(dir: &Path, now: i64) -> (Arc<Superbot>, Value) {
    let (sb, snapshot) = run_browser_handoff(dir, now, credential_request_value());
    let task = &snapshot["tasks"][0];
    assert_eq!(task["status"], json!("handoff"), "{task}");
    assert_eq!(
        task["attachments"].as_array().map(Vec::len),
        Some(1),
        "{task}"
    );
    (sb, snapshot)
}

#[test]
fn browser_handoff_credential_request_is_sanitized_persisted_and_restored() {
    let dir = scratch("handoff");
    let now = 1_767_578_400_000;
    let (sb, snapshot) = run_browser_handoff(&dir, now, credential_request_value());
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
    let (sb, snapshot) = run_browser_handoff(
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
    let (sb, snapshot) = pending_request(&dir, now);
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

    // Replay after success is rejected with no second store call and no change.
    let before = snap(&sb, now + 2000);
    let replay = sb.submit_credential(&submission, now + 2000, |_, _| {
        panic!("replay must not call the credential store");
    });
    let error = replay.expect_err("replay rejected");
    assert!(error.contains("已保存") || error.contains("已失效"), "{error}");
    assert_eq!(snap(&sb, now + 2000), before);

    // Restart keeps the resolved attachment and still refuses replay.
    sb.shutdown();
    let (restarted, _) =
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
    restarted.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn submit_credential_rejects_invalid_submissions_without_side_effects() {
    let dir = scratch("invalid");
    let now = 1_767_578_400_000;
    let (sb, snapshot) = pending_request(&dir, now);
    let task_id = snapshot["tasks"][0]["id"].as_str().unwrap().to_string();
    let request_id = format!("cred-{task_id}");
    let catalog = dir.join("data").join("catalog.sqlite");
    let before = snap(&sb, now);
    let state_path = dir.join("data").join("superbot").join("state.json");
    let state_before = std::fs::read_to_string(&state_path).expect("state before");
    let secret_probe = "synthetic-secret-probe-value";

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
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn optional_fields_can_be_empty_and_store_errors_never_echo_values() {
    let dir = scratch("optional");
    let now = 1_767_578_400_000;
    let (sb, snapshot) = run_browser_handoff(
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
