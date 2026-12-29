//! Host-only saved credential reuse helper tests: temp isolated catalog DBs,
//! synthetic values only, no Tauri app, browser tab, Pi process or GUI.

use std::path::{Path, PathBuf};

use serde_json::json;

use super::Limits;
use super::observation::{Observation, RefEntry};
use super::operator_credentials::{
    MAX_SAVED_CREDENTIAL_CIPHERTEXT_BYTES, SavedCredential, SavedCredentialRejection,
    validate_model_login_action,
};
use super::plan::Step;

const SITE: &str = "https://accounts.example.test";
const ACCOUNT_SECRET: &str = "SYNTHETIC-ACCOUNT-CRED-SENTINEL-000";
const EMAIL_SECRET: &str = "SYNTHETIC-EMAIL-CRED-SENTINEL-111";
const PASSWORD_SECRET: &str = "SYNTHETIC-PASSWORD-CRED-SENTINEL-222";
const OTP_SECRET: &str = "SYNTHETIC-OTP-CRED-SENTINEL-333";

struct ScratchDir(PathBuf);

impl std::ops::Deref for ScratchDir {
    type Target = PathBuf;
    fn deref(&self) -> &PathBuf {
        &self.0
    }
}
impl AsRef<Path> for ScratchDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}
impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(name: &str) -> ScratchDir {
    let dir = std::env::temp_dir().join(format!(
        "anvil-browser-cred-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    ScratchDir(dir)
}

fn db_path(dir: &ScratchDir) -> PathBuf {
    dir.join("data").join("catalog.sqlite")
}

fn store_raw(db: &Path, name: &str, ciphertext: &[u8]) {
    let mut store = anvil_catalog::Store::open(db).expect("open catalog");
    store
        .store_credential(name, ciphertext, "2026-01-01T00:00:00Z")
        .expect("store credential");
}

fn store_payload(db: &Path, name: &str, payload: &str) {
    let mut store = anvil_catalog::Store::open(db).expect("open catalog");
    let dir = store.dir().to_path_buf();
    let ciphertext = anvil_catalog::secrets::protect(&dir, payload).expect("protect");
    store
        .store_credential(name, &ciphertext, "2026-01-01T00:00:00Z")
        .expect("store credential");
}

fn seed_fields(db: &Path, site: &str, fields: &[(&str, &str)]) {
    let mut map = serde_json::Map::new();
    for (key, value) in fields {
        map.insert((*key).to_string(), json!(value));
    }
    let payload = json!({
        "site": site,
        "requestId": "cred-task-1",
        "savedAt": 1_700_000_000_000i64,
        "fields": map,
    })
    .to_string();
    store_payload(db, &format!("superbot-login:{site}"), &payload);
}

fn entry(id: &str, tag: &str, role: &str, name: &str, text: &str, kind: &str) -> RefEntry {
    RefEntry {
        id: id.to_string(),
        tag: tag.to_string(),
        role: role.to_string(),
        name: name.to_string(),
        text: text.to_string(),
        kind: kind.to_string(),
        checked: false,
        selected: false,
        selected_text: String::new(),
        disabled: false,
        visible: true,
    }
}

fn email_refs() -> Vec<RefEntry> {
    vec![
        entry("@1", "input", "textbox", "邮箱", "", "email"),
        entry("@2", "input", "textbox", "密码", "输入密码", "password"),
    ]
}

fn page_observation(url: &str, refs: Vec<RefEntry>) -> Observation {
    let mut observation = Observation {
        url: url.to_string(),
        title: "登录".to_string(),
        text_summary: "页面文本".to_string(),
        focused: String::new(),
        refs,
        has_password: false,
        has_captcha: false,
        document_id: "doc-1".to_string(),
        snapshot_id: "snap-1".to_string(),
    };
    let lower = |text: &str| text.to_lowercase();
    observation.has_password = observation.refs.iter().any(|entry| {
        entry.visible
            && (entry.kind.eq_ignore_ascii_case("password")
                || (entry.tag.eq_ignore_ascii_case("input")
                    && (lower(&entry.name).contains("密码")
                        || lower(&entry.name).contains("password")
                        || lower(&entry.text).contains("密码")
                        || lower(&entry.text).contains("password"))))
    });
    observation.has_captcha = observation.refs.iter().any(|entry| {
        entry.visible
            && (super::plan::contains_captcha_keyword(&entry.name)
                || super::plan::contains_captcha_keyword(&entry.text))
    });
    observation
}

fn login_observation(url: &str) -> Observation {
    page_observation(url, email_refs())
}

#[test]
fn saved_credential_loads_only_for_the_exact_canonical_origin() {
    let dir = scratch("exact-origin");
    let db = db_path(&dir);
    seed_fields(
        &db,
        SITE,
        &[("email", EMAIL_SECRET), ("password", PASSWORD_SECRET)],
    );

    let observation = login_observation("https://Accounts.Example.test:443/signin?next=%2Fhome");
    let saved = SavedCredential::for_observation(Some(&db), &observation).expect("exact match");
    assert_eq!(saved.site(), SITE);
    assert_eq!(saved.fields().get("email").map(String::as_str), Some(EMAIL_SECRET));
    assert_eq!(
        saved.fields().get("password").map(String::as_str),
        Some(PASSWORD_SECRET)
    );
    let fills = saved
        .fill_refs_for_observation(&observation)
        .expect("deterministic fill plan");
    assert_eq!(fills.len(), 2);
    assert_eq!(fills[0].key, "email");
    assert_eq!(fills[0].ref_id, "@1");
    assert_eq!(fills[0].value, EMAIL_SECRET);
    assert!(!fills[0].secret);
    assert_eq!(fills[1].key, "password");
    assert_eq!(fills[1].ref_id, "@2");
    assert_eq!(fills[1].value, PASSWORD_SECRET);
    assert!(fills[1].secret && fills[1].required);

    // Scheme, host, port, subdomain and userinfo must never wildcard-match.
    for url in [
        "http://accounts.example.test/signin",
        "https://accounts.example.test:8443/signin",
        "https://sub.accounts.example.test/signin",
        "https://accounts.example.test.evil.test/signin",
        "https://accounts.example.test@evil.test/signin",
        "https://user:pass@accounts.example.test/signin",
        "file:///accounts.example.test/signin",
        "https://accounts.example.test%2f.evil.test/signin",
    ]
    {
        let wrong = login_observation(&url);
        assert!(
            SavedCredential::for_observation(Some(&db), &wrong).is_none(),
            "url {url:?} must not match exact saved origin"
        );
    }

    // No database / absent database file / empty row are safe fallbacks and
    // never create a catalog file.
    assert!(SavedCredential::for_observation(None, &observation).is_none());
    let missing = dir.join("absent").join("catalog.sqlite");
    assert!(SavedCredential::for_observation(Some(&missing), &observation).is_none());
    assert!(!missing.exists(), "lookup must not create a catalog DB");
    let empty_dir = scratch("empty-store");
    let empty_db = db_path(&empty_dir);
    let empty_store = anvil_catalog::Store::open(&empty_db).expect("store");
    drop(empty_store);
    assert!(SavedCredential::for_observation(Some(&empty_db), &observation).is_none());
    // A directory is not a catalog database.
    assert!(SavedCredential::for_observation(Some(&dir), &observation).is_none());
}

#[test]
fn corrupt_ciphertext_payload_schema_bounds_and_wrong_site_fail_closed() {
    let dir = scratch("corrupt");
    let db = db_path(&dir);
    let name = format!("superbot-login:{SITE}");
    let observation = login_observation("https://accounts.example.test/signin");

    let assert_none = |label: &str| {
        assert!(
            SavedCredential::for_observation(Some(&db), &observation).is_none(),
            "{label} must fail closed"
        );
    };

    store_raw(&db, &name, b"not-a-valid-ciphertext-blob");
    assert_none("corrupt ciphertext");

    store_payload(&db, &name, "{not json");
    assert_none("corrupt JSON");

    store_payload(
        &db,
        &name,
        &json!({
            "site": "https://evil.example.test",
            "requestId": "cred-1",
            "savedAt": 1,
            "fields": { "email": EMAIL_SECRET, "password": PASSWORD_SECRET },
        })
        .to_string(),
    );
    assert_none("payload site mismatch");

    store_payload(
        &db,
        &name,
        &json!({
            "site": SITE,
            "requestId": "cred-1",
            "savedAt": 1,
            "fields": { "email": EMAIL_SECRET, "password": PASSWORD_SECRET },
            "extra": "unknown",
        })
        .to_string(),
    );
    assert_none("unknown top-level key");

    store_payload(
        &db,
        &name,
        &json!({
            "site": SITE,
            "savedAt": 1,
            "fields": { "email": EMAIL_SECRET, "password": PASSWORD_SECRET },
        })
        .to_string(),
    );
    assert_none("missing requestId");

    store_payload(
        &db,
        &name,
        &json!({
            "site": SITE,
            "requestId": "cred-1",
            "savedAt": -1,
            "fields": { "email": EMAIL_SECRET, "password": PASSWORD_SECRET },
        })
        .to_string(),
    );
    assert_none("negative savedAt");

    store_payload(
        &db,
        &name,
        &json!({
            "site": SITE,
            "requestId": "cred-1",
            "savedAt": 1,
            "fields": { "email": 123, "password": PASSWORD_SECRET },
        })
        .to_string(),
    );
    assert_none("non-string field value");

    store_payload(
        &db,
        &name,
        &json!({
            "site": SITE,
            "requestId": "cred-1",
            "savedAt": 1,
            "fields": { "bad key": EMAIL_SECRET, "password": PASSWORD_SECRET },
        })
        .to_string(),
    );
    assert_none("invalid field key");

    store_payload(
        &db,
        &name,
        &json!({
            "site": SITE,
            "requestId": "cred-1",
            "savedAt": 1,
            "fields": { "email": EMAIL_SECRET, "password": "" },
        })
        .to_string(),
    );
    assert_none("empty field value");

    store_payload(
        &db,
        &name,
        &json!({
            "site": SITE,
            "requestId": "cred-1",
            "savedAt": 1,
            "fields": {},
        })
        .to_string(),
    );
    assert_none("empty fields");

    // Seven saved fields exceed the max of six.
    let mut many = serde_json::Map::new();
    for index in 0..7 {
        many.insert(format!("field-{index}"), json!(format!("value-{index}")));
    }
    store_payload(
        &db,
        &name,
        &json!({ "site": SITE, "requestId": "cred-1", "savedAt": 1, "fields": many }).to_string(),
    );
    assert_none("too many fields");

    // One value over 4096 chars fails.
    let oversized_value = format!("SYNTHETIC-{}", "x".repeat(4100));
    store_payload(
        &db,
        &name,
        &json!({
            "site": SITE,
            "requestId": "cred-1",
            "savedAt": 1,
            "fields": { "email": oversized_value, "password": PASSWORD_SECRET },
        })
        .to_string(),
    );
    assert_none("oversized field value");

    // Total over 16384 chars across fields fails.
    let big = "y".repeat(4000);
    let mut total = serde_json::Map::new();
    total.insert("email".to_string(), json!(big));
    total.insert("password".to_string(), json!(PASSWORD_SECRET));
    total.insert("username".to_string(), json!("z".repeat(4000)));
    total.insert("account".to_string(), json!("z".repeat(4000)));
    total.insert("field".to_string(), json!("z".repeat(4000)));
    total.insert("field-2".to_string(), json!("z".repeat(4000)));
    store_payload(
        &db,
        &name,
        &json!({ "site": SITE, "requestId": "cred-1", "savedAt": 1, "fields": total }).to_string(),
    );
    assert_none("oversized total value length");

    // Oversized ciphertext blob is rejected before decrypt.
    store_raw(
        &db,
        &name,
        &vec![0u8; MAX_SAVED_CREDENTIAL_CIPHERTEXT_BYTES + 1],
    );
    assert_none("oversized ciphertext");
}

#[test]
fn fill_mapping_requires_required_fields_rejects_extra_and_blocks_captcha_otp() {
    let dir = scratch("mapping");
    let db = db_path(&dir);
    let observation = login_observation(SITE);

    // Missing required password -> reject.
    seed_fields(&db, SITE, &[("email", EMAIL_SECRET)]);
    let saved = SavedCredential::for_observation(Some(&db), &observation).expect("saved");
    assert_eq!(
        saved.fill_refs_for_observation(&observation).err(),
        Some(SavedCredentialRejection::MissingRequiredField)
    );

    // Extra saved key not in current observation -> reject.
    seed_fields(
        &db,
        SITE,
        &[
            ("email", EMAIL_SECRET),
            ("password", PASSWORD_SECRET),
            ("legacy", "extra"),
        ],
    );
    let saved = SavedCredential::for_observation(Some(&db), &observation).expect("saved");
    assert_eq!(
        saved.fill_refs_for_observation(&observation).err(),
        Some(SavedCredentialRejection::UnknownSavedField)
    );

    // Optional field may be omitted, and present optional fields are mapped.
    seed_fields(
        &db,
        SITE,
        &[("email", EMAIL_SECRET), ("password", PASSWORD_SECRET)],
    );
    let optional = page_observation(
        SITE,
        vec![
            entry("@1", "input", "textbox", "邮箱", "", "email"),
            entry("@2", "input", "textbox", "密码", "", "password"),
            entry("@3", "input", "textbox", "备注（可选）", "", "text"),
        ],
    );
    let saved = SavedCredential::for_observation(Some(&db), &optional).expect("saved");
    let fills = saved.fill_refs_for_observation(&optional).expect("optional omitted");
    assert_eq!(
        fills.iter().map(|fill| fill.key.as_str()).collect::<Vec<_>>(),
        vec!["email", "password"]
    );
    seed_fields(
        &db,
        SITE,
        &[
            ("email", EMAIL_SECRET),
            ("password", PASSWORD_SECRET),
            ("field", "SYNTHETIC-NOTE-SENTINEL"),
        ],
    );
    let observation_with_note = page_observation(
        SITE,
        vec![
            entry("@1", "input", "textbox", "邮箱", "", "email"),
            entry("@2", "input", "textbox", "密码", "", "password"),
            entry("@3", "input", "textbox", "备注（可选）", "", "text"),
        ],
    );
    let saved =
        SavedCredential::for_observation(Some(&db), &observation_with_note).expect("saved");
    let fills = saved
        .fill_refs_for_observation(&observation_with_note)
        .expect("optional present");
    assert_eq!(
        fills.iter().map(|fill| fill.key.as_str()).collect::<Vec<_>>(),
        vec!["email", "password", "field"]
    );

    // Captcha and OTP/verification pages never map, even with matching fields.
    seed_fields(
        &db,
        SITE,
        &[("password", PASSWORD_SECRET)],
    );
    let captcha = page_observation(
        SITE,
        vec![
            entry("@1", "input", "textbox", "邮箱", "", "email"),
            entry("@2", "input", "textbox", "密码", "", "password"),
            entry("@3", "img", "img", "人机验证 captcha", "", "image"),
        ],
    );
    assert!(captcha.has_captcha);
    let saved = SavedCredential::for_observation(Some(&db), &captcha).expect("site matches");
    assert_eq!(
        saved.fill_refs_for_observation(&captcha).err(),
        Some(SavedCredentialRejection::CaptchaPresent)
    );

    seed_fields(
        &db,
        SITE,
        &[("password", PASSWORD_SECRET), ("otp", OTP_SECRET)],
    );
    let otp = page_observation(
        SITE,
        vec![
            entry("@1", "input", "textbox", "密码", "", "password"),
            entry("@2", "input", "textbox", "一次性动态码", "", "text"),
        ],
    );
    assert!(otp.has_verification_field());
    assert!(!otp.has_captcha);
    let saved = SavedCredential::for_observation(Some(&db), &otp).expect("site matches");
    assert_eq!(
        saved.fill_refs_for_observation(&otp).err(),
        Some(SavedCredentialRejection::VerificationPresent)
    );

    // A payment/authorization page with a password field is still handoff-only.
    seed_fields(
        &db,
        SITE,
        &[("email", EMAIL_SECRET), ("password", PASSWORD_SECRET)],
    );
    let sensitive = page_observation(
        SITE,
        vec![
            entry("@1", "input", "textbox", "邮箱", "", "email"),
            entry("@2", "input", "textbox", "支付密码", "", "password"),
            entry("@3", "button", "button", "确认支付", "确认支付", "submit"),
        ],
    );
    assert!(sensitive.has_password);
    let saved = SavedCredential::for_observation(Some(&db), &sensitive).expect("site matches");
    assert_eq!(
        saved.fill_refs_for_observation(&sensitive).err(),
        Some(SavedCredentialRejection::SensitivePage)
    );

    // Non-login page and field plan without refs fail closed.
    let normal = page_observation(
        SITE,
        vec![entry("@1", "button", "button", "查看详情", "查看", "button")],
    );
    let saved = SavedCredential::for_observation(Some(&db), &normal).expect("site matches");
    assert_eq!(
        saved.fill_refs_for_observation(&normal).err(),
        Some(SavedCredentialRejection::NotLoginPage)
    );
    let mut blind = page_observation(SITE, vec![]);
    blind.has_password = true;
    seed_fields(&db, SITE, &[("account", EMAIL_SECRET), ("password", PASSWORD_SECRET)]);
    let saved = SavedCredential::for_observation(Some(&db), &blind).expect("site matches");
    assert_eq!(
        saved.fill_refs_for_observation(&blind).err(),
        Some(SavedCredentialRejection::UnmappedField)
    );
}

#[test]
fn field_slots_match_credential_request_algorithm_and_keep_deterministic_refs() {
    let cases = vec![
        (
            vec![
                entry("@1", "input", "textbox", "邮箱", "", "email"),
                entry("@2", "input", "textbox", "密码", "输入密码", "password"),
            ],
            vec![("email", "@1"), ("password", "@2")],
        ),
        (
            vec![
                entry("@1", "input", "textbox", "账号", "", "text"),
                entry("@2", "input", "textbox", "密码", "", "password"),
            ],
            vec![("account", "@1"), ("password", "@2")],
        ),
        (
            vec![
                entry("@1", "input", "textbox", "手机号", "", "tel"),
                entry("@2", "input", "textbox", "密码", "", "password"),
                entry("@3", "input", "textbox", "短信验证码", "", "text"),
            ],
            vec![("phone", "@1"), ("password", "@2"), ("otp", "@3")],
        ),
        (
            vec![
                entry("@1", "input", "textbox", "用户名", "", "text"),
                entry("@2", "input", "textbox", "密码", "", "password"),
                entry("@3", "input", "textbox", "备注（可选）", "", "text"),
            ],
            vec![
                ("username", "@1"),
                ("password", "@2"),
                ("field", "@3"),
            ],
        ),
    ];
    for (refs, expected) in cases {
        let observation = page_observation(SITE, refs);
        let request = observation
            .credential_request("cred-1", 1_700_000_000_000)
            .expect("request");
        let slots = observation.credential_field_slots();
        assert_eq!(slots.len(), expected.len());
        let fields = request["fields"].as_array().expect("fields");
        assert_eq!(fields.len(), slots.len());
        for (index, ((key, ref_id), slot)) in expected.iter().zip(&slots).enumerate() {
            assert_eq!(slot.key, *key);
            assert_eq!(slot.ref_id.as_deref(), Some(*ref_id));
            assert_eq!(fields[index]["key"], json!(key));
            assert_eq!(fields[index]["type"], json!(slot.field_type));
            assert_eq!(fields[index]["label"], json!(slot.label));
            assert_eq!(fields[index]["placeholder"], json!(slot.placeholder));
            assert_eq!(fields[index]["required"], json!(slot.required));
            assert_eq!(fields[index]["secret"], json!(slot.secret));
            // Request metadata never carries a ref or value key.
            assert!(fields[index].get("ref").is_none());
            assert!(fields[index].get("value").is_none());
        }
        // Deterministic across repeated calls.
        assert_eq!(observation.credential_field_slots(), slots);
    }
}

fn click_step(ref_id: &str) -> Step {
    Step {
        method: "click".to_string(),
        params: json!({ "ref": ref_id }),
        tab_id: "t-owned".to_string(),
    }
}

fn press_step(ref_id: &str, key: &str) -> Step {
    Step {
        method: "press".to_string(),
        params: json!({ "key": key, "ref": ref_id }),
        tab_id: "t-owned".to_string(),
    }
}

fn submit_button(id: &str, tag: &str, role: &str, label: &str, kind: &str) -> RefEntry {
    entry(id, tag, role, label, label, kind)
}

#[test]
fn validate_model_login_action_accepts_button_like_submit_controls_without_label_keywords() {
    // No positive login label matching: the model picks the control from the
    // page; the host structurally accepts button-like submit controls whatever
    // their label is, including spaced/custom/generic/empty explicit-submit ones.
    let observation = page_observation(
        SITE,
        vec![
            entry("@1", "input", "textbox", "邮箱", "", "email"),
            entry("@2", "input", "textbox", "密码", "", "password"),
            submit_button("@3", "button", "button", "登 录", "submit"),
            submit_button("@4", "button", "button", "继续", "button"),
            submit_button("@5", "input", "button", "进入控制台", "button"),
            submit_button("@6", "div", "button", "自定义按钮", ""),
            submit_button("@7", "button", "button", "", "submit"),
        ],
    );
    for ref_id in ["@3", "@4", "@5", "@6", "@7"] {
        let step = click_step(ref_id);
        validate_model_login_action(&step, &observation)
            .unwrap_or_else(|error| panic!("{ref_id}: {error}"));
    }

    // A bounded Enter/Return press on the password or identity field is allowed.
    for (ref_id, key) in [
        ("@1", "Enter"),
        ("@1", "Return"),
        ("@2", "Enter"),
        ("@2", "Return"),
    ] {
        let step = press_step(ref_id, key);
        validate_model_login_action(&step, &observation)
            .unwrap_or_else(|error| panic!("{ref_id} {key}: {error}"));
    }
}

#[test]
fn validate_model_login_action_rejects_links_tabs_checkables_disabled_and_text_controls() {
    let observation = page_observation(
        SITE,
        vec![
            entry("@1", "input", "textbox", "邮箱", "", "email"),
            entry("@2", "input", "textbox", "密码", "", "password"),
            submit_button("@3", "a", "link", "登录", ""),
            submit_button("@4", "button", "tab", "账号登录", "button"),
            submit_button("@5", "div", "menuitem", "登录", ""),
            submit_button("@6", "option", "option", "登录", ""),
            submit_button("@7", "input", "checkbox", "记住账号", "checkbox"),
            submit_button("@8", "input", "radio", "选项", "radio"),
            submit_button("@9", "button", "switch", "切换", "button"),
            submit_button("@10", "input", "textbox", "登录", "text"),
            submit_button("@11", "button", "button", "登录", "submit"),
            submit_button("@12", "div", "", "登录", ""),
            submit_button("@13", "button", "button", "", "button"),
            entry("@14", "input", "textbox", "短信验证码", "", "text"),
        ],
    );
    // Disabled submit controls are rejected from the raw snapshot metadata.
    let mut disabled = observation.clone();
    disabled.refs[10].disabled = true;
    for ref_id in ["@3", "@4", "@5", "@6", "@7", "@8", "@9", "@10"] {
        let error = validate_model_login_action(&click_step(ref_id), &observation)
            .expect_err("non-submit control must be rejected");
        assert!(
            error.contains("目标控件") || error.contains("链接"),
            "{ref_id}: {error}"
        );
    }
    let error = validate_model_login_action(&click_step("@11"), &disabled)
        .expect_err("disabled submit control must be rejected");
    assert!(error.contains("禁用"), "{error}");
    // A non-button div with no button role is rejected structurally even with a
    // login label; an unnamed plain button without explicit submit kind is rejected.
    for ref_id in ["@12", "@13"] {
        let error = validate_model_login_action(&click_step(ref_id), &observation)
            .expect_err("structural non-submit control must be rejected");
        assert!(
            error.contains("按钮") || error.contains("submit"),
            "{ref_id}: {error}"
        );
    }
    // Missing ref, selector-only target and unknown ref are tool errors.
    let missing = validate_model_login_action(
        &Step {
            method: "click".to_string(),
            params: json!({ "selector": "#submit" }),
            tab_id: "t-owned".to_string(),
        },
        &observation,
    )
    .expect_err("selector-only click must be rejected");
    assert!(missing.contains("ref"), "{missing}");
    let unknown = validate_model_login_action(&click_step("@99"), &observation)
        .expect_err("unknown ref must be rejected");
    assert!(unknown.contains("@99") && unknown.contains("观察"), "{unknown}");

    // Press only allows Enter/Return on identity or password inputs.
    for (step, needle) in [
        (press_step("@1", "Tab"), "Enter"),
        (press_step("@14", "Enter"), "press"),
        (press_step("@11", "Enter"), "press"),
        (press_step("@99", "Enter"), "@99"),
    ] {
        let error = validate_model_login_action(&step, &observation)
            .expect_err("unsupported press must be rejected");
        assert!(error.contains(needle), "{needle}: {error}");
    }
    let step = Step {
        method: "fill".to_string(),
        params: json!({ "ref": "@2", "value": "x" }),
        tab_id: "t-owned".to_string(),
    };
    assert!(validate_model_login_action(&step, &observation).is_err());
}

#[test]
fn validate_model_login_action_negative_guard_blocks_secondary_flows_only() {
    let observation = page_observation(
        SITE,
        vec![
            entry("@1", "input", "textbox", "密码", "", "password"),
            submit_button("@2", "button", "button", "注册", "button"),
            submit_button("@3", "button", "button", "忘记密码", "button"),
            submit_button("@4", "button", "button", "退出登录", "button"),
            submit_button("@5", "button", "button", "重置密码", "button"),
            submit_button("@6", "button", "button", "确认支付", "button"),
            submit_button("@7", "button", "button", "提交订单", "button"),
            submit_button("@8", "button", "button", "转账", "button"),
            submit_button("@9", "button", "button", "删除", "button"),
            submit_button("@10", "button", "button", "授权", "button"),
            submit_button("@11", "button", "button", "发送", "button"),
            submit_button("@12", "button", "button", "取消", "button"),
            // Spaced/zero-width unsafe labels are still blocked.
            submit_button("@13", "button", "button", "注 册", "button"),
            submit_button("@14", "button", "button", "注\u{200b}册", "button"),
            // Login-like or custom labels remain allowed: the host never
            // requires positive login keywords and the negative list stays bounded.
            submit_button("@15", "button", "button", "登录", "submit"),
            submit_button("@16", "button", "button", "账号登录", "button"),
            submit_button("@17", "button", "button", "Sign in", "submit"),
            submit_button("@18", "button", "button", "继续", "button"),
        ],
    );
    for ref_id in ["@2", "@3", "@4", "@5", "@6", "@7", "@8", "@9", "@10", "@11", "@12", "@13", "@14"] {
        let error = validate_model_login_action(&click_step(ref_id), &observation)
            .expect_err("secondary flow must be rejected");
        assert!(error.contains("次要/风险流程"), "{ref_id}: {error}");
    }
    for ref_id in ["@15", "@16", "@17", "@18"] {
        validate_model_login_action(&click_step(ref_id), &observation)
            .unwrap_or_else(|error| panic!("{ref_id}: {error}"));
    }
}

// Keep the synthetic constants referenced so a regression that drops one
// sentinel from the fixtures is still caught.
#[test]
fn sentinels_are_synthetic_and_absent_from_helper_debug_texts() {
    let dir = scratch("sentinel");
    let db = db_path(&dir);
    seed_fields(
        &db,
        SITE,
        &[("email", EMAIL_SECRET), ("password", PASSWORD_SECRET), ("otp", OTP_SECRET)],
    );
    let observation = page_observation(
        SITE,
        vec![
            entry("@1", "input", "textbox", "邮箱", "", "email"),
            entry("@2", "input", "textbox", "密码", "输入密码", "password"),
            submit_button("@3", "button", "button", "登 录", "submit"),
        ],
    );
    let saved = SavedCredential::for_observation(Some(&db), &observation).expect("saved");
    let rejection = saved.fill_refs_for_observation(&observation).err();
    let debug = format!("{:?} {:?}", rejection, saved.site());
    for secret in [ACCOUNT_SECRET, EMAIL_SECRET, PASSWORD_SECRET, OTP_SECRET] {
        assert!(!debug.contains(secret), "{debug}");
    }
    let step = click_step("@3");
    validate_model_login_action(&step, &observation).expect("structural submit click");
    let step_debug = format!("{:?}", step);
    assert!(!step_debug.contains(EMAIL_SECRET) && !step_debug.contains(PASSWORD_SECRET));
}

fn identity_observation(refs: Vec<RefEntry>) -> Observation {
    page_observation(SITE, refs)
}

#[test]
fn saved_identity_aliases_map_to_the_single_observed_identity_slot() {
    let dir = scratch("identity-map");
    let db = db_path(&dir);

    // Inline saved credential {account, password} reuses an email login form.
    seed_fields(
        &db,
        SITE,
        &[("account", ACCOUNT_SECRET), ("password", PASSWORD_SECRET)],
    );
    let email = login_observation(SITE);
    let saved = SavedCredential::for_observation(Some(&db), &email).expect("saved");
    let fills = saved.fill_refs_for_observation(&email).expect("account -> email");
    assert_eq!(
        fills.iter().map(|fill| fill.key.as_str()).collect::<Vec<_>>(),
        vec!["email", "password"],
        "order and keys stay observed slot order"
    );
    assert_eq!(fills[0].ref_id, "@1");
    assert_eq!(fills[1].ref_id, "@2");
    assert!(fills[0].value == ACCOUNT_SECRET, "account value mapped to email");
    assert!(fills[1].value == PASSWORD_SECRET, "password value mapped");
    assert_eq!(fills[0].field_type, "email");
    assert!(!fills[0].secret);
    assert!(fills[0].required);
    assert!(fills[1].secret && fills[1].required);

    // Same saved account reuses a username form.
    let username = identity_observation(vec![
        entry("@1", "input", "textbox", "用户名", "", "text"),
        entry("@2", "input", "textbox", "密码", "输入密码", "password"),
    ]);
    let saved = SavedCredential::for_observation(Some(&db), &username).expect("saved");
    let fills = saved
        .fill_refs_for_observation(&username)
        .expect("account -> username");
    assert_eq!(
        fills.iter().map(|fill| fill.key.as_str()).collect::<Vec<_>>(),
        vec!["username", "password"]
    );
    assert!(fills[0].value == ACCOUNT_SECRET);
    assert_eq!(fills[0].field_type, "username");
    assert_eq!(fills[0].ref_id, "@1");

    // Same saved account reuses a phone login form.
    let phone = identity_observation(vec![
        entry("@1", "input", "textbox", "手机号", "", "tel"),
        entry("@2", "input", "textbox", "密码", "", "password"),
    ]);
    let saved = SavedCredential::for_observation(Some(&db), &phone).expect("saved");
    let fills = saved.fill_refs_for_observation(&phone).expect("account -> phone");
    assert_eq!(
        fills.iter().map(|fill| fill.key.as_str()).collect::<Vec<_>>(),
        vec!["phone", "password"]
    );
    assert!(fills[0].value == ACCOUNT_SECRET);
    assert_eq!(fills[0].field_type, "tel");

    // Saved email maps onto an observed account slot and keeps observed order
    // even when an optional note slot sits between identity and password.
    seed_fields(
        &db,
        SITE,
        &[("email", EMAIL_SECRET), ("password", PASSWORD_SECRET)],
    );
    let account = identity_observation(vec![
        entry("@1", "input", "textbox", "账号", "", "text"),
        entry("@2", "input", "textbox", "备注（可选）", "", "text"),
        entry("@3", "input", "textbox", "密码", "", "password"),
    ]);
    let saved = SavedCredential::for_observation(Some(&db), &account).expect("saved");
    let fills = saved.fill_refs_for_observation(&account).expect("email -> account");
    assert_eq!(
        fills.iter().map(|fill| fill.key.as_str()).collect::<Vec<_>>(),
        vec!["account", "password"],
        "optional note omitted, observed order preserved"
    );
    assert!(fills[0].value == EMAIL_SECRET);
    assert_eq!(fills[0].ref_id, "@1");
    assert_eq!(fills[1].ref_id, "@3");

    // Exact-key mapping still wins and preserves the original C1/C2 behavior.
    let exact = login_observation(SITE);
    let saved = SavedCredential::for_observation(Some(&db), &exact).expect("saved");
    let fills = saved.fill_refs_for_observation(&exact).expect("exact keys");
    assert_eq!(
        fills.iter().map(|fill| fill.key.as_str()).collect::<Vec<_>>(),
        vec!["email", "password"]
    );
    assert!(fills[0].value == EMAIL_SECRET);
}

#[test]
fn identity_mapping_rejects_ambiguity_unknown_keys_and_early_safety_blocks() {
    let dir = scratch("identity-reject");
    let db = db_path(&dir);

    // Observed page has two identity slots (email + username) and saved
    // credential carries one unmapped identity alias: ambiguous, reject.
    seed_fields(
        &db,
        SITE,
        &[("account", ACCOUNT_SECRET), ("password", PASSWORD_SECRET)],
    );
    let two_identity = identity_observation(vec![
        entry("@1", "input", "textbox", "邮箱", "", "email"),
        entry("@2", "input", "textbox", "用户名", "", "text"),
        entry("@3", "input", "textbox", "密码", "", "password"),
    ]);
    let saved = SavedCredential::for_observation(Some(&db), &two_identity).expect("saved");
    assert_eq!(
        saved.fill_refs_for_observation(&two_identity).err(),
        Some(SavedCredentialRejection::AmbiguousIdentity)
    );

    // Saved credential carries two unmapped identity aliases: reject.
    seed_fields(
        &db,
        SITE,
        &[
            ("account", ACCOUNT_SECRET),
            ("email", EMAIL_SECRET),
            ("password", PASSWORD_SECRET),
        ],
    );
    let username = identity_observation(vec![
        entry("@1", "input", "textbox", "用户名", "", "text"),
        entry("@2", "input", "textbox", "密码", "", "password"),
    ]);
    let saved = SavedCredential::for_observation(Some(&db), &username).expect("saved");
    assert_eq!(
        saved.fill_refs_for_observation(&username).err(),
        Some(SavedCredentialRejection::AmbiguousIdentity)
    );

    // Saved identity alias with no observed identity slot left to map onto.
    let note_only = identity_observation(vec![
        entry("@1", "button", "button", "查看", "查看", "button"),
        entry("@2", "input", "textbox", "密码", "", "password"),
    ]);
    seed_fields(
        &db,
        SITE,
        &[("account", ACCOUNT_SECRET), ("password", PASSWORD_SECRET)],
    );
    let saved = SavedCredential::for_observation(Some(&db), &note_only).expect("saved");
    assert_eq!(
        saved.fill_refs_for_observation(&note_only).err(),
        Some(SavedCredentialRejection::UnknownSavedField)
    );

    // Unknown non-identity saved key still rejects.
    seed_fields(
        &db,
        SITE,
        &[
            ("account", ACCOUNT_SECRET),
            ("password", PASSWORD_SECRET),
            ("legacy", "extra"),
        ],
    );
    let email = login_observation(SITE);
    let saved = SavedCredential::for_observation(Some(&db), &email).expect("saved");
    assert_eq!(
        saved.fill_refs_for_observation(&email).err(),
        Some(SavedCredentialRejection::UnknownSavedField)
    );

    // Missing required non-identity slot rejects even when mapping succeeds.
    let missing_required = identity_observation(vec![
        entry("@1", "input", "textbox", "邮箱", "", "email"),
        entry("@2", "input", "textbox", "备注", "", "text"),
        entry("@3", "input", "textbox", "密码", "", "password"),
    ]);
    seed_fields(
        &db,
        SITE,
        &[("account", ACCOUNT_SECRET), ("password", PASSWORD_SECRET)],
    );
    let saved = SavedCredential::for_observation(Some(&db), &missing_required).expect("saved");
    assert_eq!(
        saved.fill_refs_for_observation(&missing_required).err(),
        Some(SavedCredentialRejection::MissingRequiredField)
    );

    // Wrong origin, captcha, sensitive page and no-password page reject before
    // any alias mapping happens.
    let wrong_origin = login_observation("https://other.example.test/signin");
    let saved = SavedCredential::for_observation(Some(&db), &wrong_origin);
    assert!(saved.is_none());

    let captcha = identity_observation(vec![
        entry("@1", "input", "textbox", "邮箱", "", "email"),
        entry("@2", "input", "textbox", "密码", "", "password"),
        entry("@3", "img", "img", "人机验证 captcha", "", "image"),
    ]);
    let saved = SavedCredential::for_observation(Some(&db), &captcha).expect("saved");
    assert_eq!(
        saved.fill_refs_for_observation(&captcha).err(),
        Some(SavedCredentialRejection::CaptchaPresent)
    );

    let sensitive = identity_observation(vec![
        entry("@1", "input", "textbox", "邮箱", "", "email"),
        entry("@2", "input", "textbox", "支付密码", "", "password"),
        entry("@3", "button", "button", "确认支付", "确认支付", "submit"),
    ]);
    let saved = SavedCredential::for_observation(Some(&db), &sensitive).expect("saved");
    assert_eq!(
        saved.fill_refs_for_observation(&sensitive).err(),
        Some(SavedCredentialRejection::SensitivePage)
    );

    let normal = identity_observation(vec![entry("@1", "button", "button", "查看详情", "查看", "button")]);
    let saved = SavedCredential::for_observation(Some(&db), &normal).expect("saved");
    assert_eq!(
        saved.fill_refs_for_observation(&normal).err(),
        Some(SavedCredentialRejection::NotLoginPage)
    );

    // Rejection/debug text never contains mapped or stored secret values.
    let debug = format!(
        "{:?} {:?} {:?}",
        SavedCredentialRejection::AmbiguousIdentity,
        SavedCredentialRejection::UnknownSavedField,
        saved.site()
    );
    for secret in [ACCOUNT_SECRET, EMAIL_SECRET, PASSWORD_SECRET, OTP_SECRET] {
        assert!(!debug.contains(secret), "debug leaked sentinel");
    }
}

#[test]
fn hidden_command_and_filter_snapshot_inputs_do_not_block_saved_account_phone_fill() {
    let dir = scratch("hidden-inputs-fill");
    let db = db_path(&dir);
    seed_fields(
        &db,
        SITE,
        &[("account", ACCOUNT_SECRET), ("password", PASSWORD_SECRET)],
    );
    // Real-site-shaped login snapshot: visible phone/password fields plus
    // hidden command/filter, hidden confirm-password and hidden OTP inputs.
    let reply = json!({
        "ok": true,
        "post_state": {
            "url": "https://accounts.example.test/#/signin",
            "title": "登录",
            "textSummary": "账号登录",
            "documentId": "doc-1",
            "snapshotId": "snap-1"
        },
        "value": [
            {"ref":"@1","tag":"input","role":"textbox","name":"账号 / 手机号","text":"","type":"tel","visible":true},
            {"ref":"@2","tag":"input","role":"textbox","name":"登录密码","text":"","type":"password","visible":true},
            {"ref":"@3","tag":"button","role":"button","name":"登 录","text":"登 录","type":"submit","visible":true},
            {"ref":"@4","tag":"input","role":"textbox","name":"command...","text":"command...","type":"text","visible":false},
            {"ref":"@5","tag":"input","role":"textbox","name":"filter...","text":"filter...","type":"text","visible":false},
            {"ref":"@6","tag":"input","role":"textbox","name":"确认密码","text":"","type":"password","visible":false},
            {"ref":"@7","tag":"input","role":"textbox","name":"短信验证码","text":"","type":"text","visible":false}
        ]
    });
    let observation = Observation::from_reply(&reply, &Limits::default());
    assert!(observation.has_password);
    assert!(!observation.has_verification_field());
    let saved = SavedCredential::for_observation(Some(&db), &observation).expect("exact saved");
    let fills = saved
        .fill_refs_for_observation(&observation)
        .expect("visible phone/password fields map saved account and password");
    assert_eq!(
        fills
            .iter()
            .map(|fill| (fill.key.as_str(), fill.ref_id.as_str()))
            .collect::<Vec<_>>(),
        vec![("phone", "@1"), ("password", "@2")]
    );
    assert_eq!(fills[0].field_type, "tel");
    assert!(!fills[0].secret && fills[0].required);
    assert_eq!(fills[1].field_type, "password");
    assert!(fills[1].secret && fills[1].required);
    assert!(
        fills[0].value == ACCOUNT_SECRET,
        "saved account alias maps to the visible phone slot"
    );
    assert!(fills[1].value == PASSWORD_SECRET);
    assert!(
        fills
            .iter()
            .all(|fill| !matches!(fill.ref_id.as_str(), "@4" | "@5" | "@6" | "@7")),
        "hidden refs must never be fill targets"
    );
    let hidden_press = validate_model_login_action(&press_step("@6", "Enter"), &observation)
        .expect_err("hidden password input must reject press Enter/Return");
    assert!(hidden_press.contains("press"), "{hidden_press}");
    let request = observation.credential_request("cred-1", 1).expect("request");
    let fields = request["fields"].as_array().expect("fields");
    assert_eq!(fields.len(), 2);
    let request_json = request.to_string();
    assert!(!request_json.contains("command") && !request_json.contains("filter"));
}

#[test]
fn inline_host_storage_encrypts_payload_and_loads_for_exact_origin() {
    let dir = scratch("inline-host");
    let db = db_path(&dir);
    let account = "SYNTHETIC-INLINE-ACCOUNT-444";
    let password = "SYNTHETIC-INLINE-PASSWORD-555";
    let password2 = "SYNTHETIC-INLINE-PASSWORD-666";
    let now_ms = 1_767_578_400_000i64;

    crate::superbot::host::store_inline_credential_payload(&db, SITE, account, password, now_ms)
        .expect("store inline credential");
    let saved = SavedCredential::load_for_origin(Some(&db), SITE).expect("load stored inline");
    assert_eq!(saved.site(), SITE);
    assert!(
        saved.fields().get("account").map(String::as_str) == Some(account),
        "stored account mismatch"
    );
    assert!(
        saved.fields().get("password").map(String::as_str) == Some(password),
        "stored password mismatch"
    );
    assert_eq!(saved.fields().len(), 2, "inline payload has account + password only");

    let store = anvil_catalog::Store::open(&db).expect("open catalog");
    let ciphertext = store
        .load_credential(&format!("superbot-login:{SITE}"))
        .expect("load row")
        .expect("row named superbot-login:<origin>");
    assert!(
        !ciphertext.windows(password.len()).any(|window| window == password.as_bytes()),
        "ciphertext leaked plaintext"
    );
    let dir_path = store.dir().to_path_buf();
    let payload = anvil_catalog::secrets::unprotect(&dir_path, &ciphertext).expect("unprotect");
    let payload_json: serde_json::Value = serde_json::from_str(&payload).expect("payload json");
    assert_eq!(payload_json["site"], json!(SITE));
    assert_eq!(payload_json["requestId"], json!(format!("inline-{now_ms}")));
    assert_eq!(payload_json["savedAt"], json!(now_ms));
    assert_eq!(payload_json.as_object().map(|object| object.len()), Some(4));

    let db_bytes = std::fs::read(&db).expect("catalog bytes");
    assert!(
        !db_bytes.windows(account.len()).any(|window| window == account.as_bytes()),
        "catalog bytes leaked account"
    );
    assert!(
        !db_bytes.windows(password.len()).any(|window| window == password.as_bytes()),
        "catalog bytes leaked password"
    );

    // Overwrite is allowed and the latest value wins under the same row name.
    crate::superbot::host::store_inline_credential_payload(&db, SITE, account, password2, now_ms + 1)
        .expect("overwrite inline credential");
    let saved = SavedCredential::load_for_origin(Some(&db), SITE).expect("reload overwritten");
    assert!(
        saved.fields().get("password").map(String::as_str) == Some(password2),
        "overwritten password mismatch"
    );
    assert!(saved.fields().get("password").map(String::as_str) != Some(password));
    let db_bytes = std::fs::read(&db).expect("catalog bytes after overwrite");
    for secret in [account, password, password2] {
        assert!(
            !db_bytes.windows(secret.len()).any(|window| window == secret.as_bytes()),
            "catalog bytes leaked plaintext after overwrite"
        );
    }
    assert!(
        store
            .load_credential("superbot-login:https://evil.example.test")
            .expect("load other")
            .is_none(),
        "only the exact origin row exists"
    );
}
