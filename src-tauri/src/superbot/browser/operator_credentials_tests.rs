//! Host-only saved credential reuse helper tests: temp isolated catalog DBs,
//! synthetic values only, no Tauri app, browser tab, Pi process or GUI.

use std::path::{Path, PathBuf};

use serde_json::json;

use super::observation::{Observation, RefEntry};
use super::operator_credentials::{
    self, MAX_SAVED_CREDENTIAL_CIPHERTEXT_BYTES, PostLoginOutcome, SavedCredential,
    SavedCredentialRejection, choose_login_submit, classify_post_login,
};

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
        entry.kind.eq_ignore_ascii_case("password")
            || (entry.tag.eq_ignore_ascii_case("input")
                && (lower(&entry.name).contains("密码")
                    || lower(&entry.name).contains("password")
                    || lower(&entry.text).contains("密码")
                    || lower(&entry.text).contains("password")))
    });
    observation.has_captcha = observation.refs.iter().any(|entry| {
        super::plan::contains_captcha_keyword(&entry.name)
            || super::plan::contains_captcha_keyword(&entry.text)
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

#[test]
fn choose_login_submit_prefers_one_safe_button_else_bounded_enter_press() {
    let observation = page_observation(
        SITE,
        vec![
            entry("@1", "a", "link", "登录帮助", "登录帮助", ""),
            entry("@2", "button", "button", "注册", "注册", "submit"),
            entry("@3", "input", "textbox", "邮箱", "", "email"),
            entry("@4", "input", "textbox", "密码", "", "password"),
            entry("@5", "button", "button", "登录", "登录", "submit"),
            entry("@6", "button", "button", "登录并支付", "登录并支付", "submit"),
        ],
    );
    let step = choose_login_submit(&observation, Some("@4"), "t-owned").expect("control");
    assert_eq!(step.method, "click");
    assert_eq!(step.tab_id, "t-owned");
    assert_eq!(step.params, json!({ "ref": "@5" }));
    assert!(!step.params.to_string().contains("登录"));

    // Explicit submit input with sign-in text is eligible.
    let submit_input = page_observation(
        SITE,
        vec![
            entry("@1", "input", "textbox", "Password", "", "password"),
            entry("@2", "input", "button", "Sign in", "Sign in", "submit"),
        ],
    );
    let step = choose_login_submit(&submit_input, Some("@1"), "t-owned").expect("submit input");
    assert_eq!(step.method, "click");
    assert_eq!(step.params, json!({ "ref": "@2" }));

    // Only disqualified/destructive or link controls -> bounded Enter on the
    // password ref, never a click on a link or secondary action.
    let no_button = page_observation(
        SITE,
        vec![
            entry("@1", "input", "textbox", "Password", "", "password"),
            entry("@2", "button", "button", "登录并支付", "登录并支付", "submit"),
            entry("@3", "a", "link", "Sign in", "Sign in", ""),
        ],
    );
    let step = choose_login_submit(&no_button, Some("@1"), "t-owned").expect("enter fallback");
    assert_eq!(step.method, "press");
    assert_eq!(step.params, json!({ "key": "Enter", "ref": "@1" }));
    assert_eq!(step.tab_id, "t-owned");
    assert!(choose_login_submit(&no_button, None, "t-owned").is_none());
}

#[test]
fn choose_login_submit_matches_spaced_or_obfuscated_labels_and_skips_method_tabs_third_party() {
    // Real-page structure reported by the user (synthetic refs only): method
    // tabs `账号登录` / `钉钉一键登录`, account + password inputs, remember
    // checkbox, forgot link and the bottom submit labelled `登 录`.
    let observation = page_observation(
        SITE,
        vec![
            entry("@1", "input", "textbox", "账号 / 手机号", "", "text"),
            entry("@2", "input", "textbox", "登录密码", "", "password"),
            entry("@3", "button", "tab", "账号登录", "账号登录", "button"),
            entry("@4", "button", "button", "钉钉一键登录", "钉钉一键登录", "button"),
            entry("@5", "input", "checkbox", "记住账号", "", "checkbox"),
            entry("@6", "a", "link", "忘记密码?", "忘记密码?", ""),
            entry("@7", "button", "button", "登 录", "登 录", "submit"),
        ],
    );
    let step = choose_login_submit(&observation, Some("@2"), "t-owned").expect("submit");
    assert_eq!(step.method, "click");
    assert_eq!(step.tab_id, "t-owned");
    assert_eq!(step.params, json!({ "ref": "@7" }));

    // Even when the active method tab loses its role and looks like a plain
    // button, the exact spaced submit still outscores the generic tab label.
    let mut generic_tab = observation.clone();
    generic_tab.refs[2].role = "button".to_string();
    let step = choose_login_submit(&generic_tab, Some("@2"), "t-owned").expect("submit");
    assert_eq!(
        step.params,
        json!({ "ref": "@7" }),
        "exact submit beats generic account-login button"
    );
}

#[test]
fn choose_login_submit_normalizes_spaces_zero_width_and_english_labels() {
    let cases = [
        ("登\u{200b}录", "button", "button", "submit"),
        ("登\u{3000}录", "button", "button", "button"),
        ("Sign in", "button", "button", "submit"),
        ("Log  in", "input", "button", "submit"),
    ];
    for (label, tag, role, kind) in cases {
        let observation = page_observation(
            SITE,
            vec![
                entry("@1", "input", "textbox", "Password", "", "password"),
                entry("@2", tag, role, label, label, kind),
            ],
        );
        let step = choose_login_submit(&observation, Some("@1"), "t-owned").expect(label);
        assert_eq!(step.method, "click", "{label}");
        assert_eq!(step.params, json!({ "ref": "@2" }), "{label}");
    }

    // Never clicks a link, tab or third-party login control, even when its
    // label contains login: bounded Enter on the password ref instead.
    let no_safe_control = page_observation(
        SITE,
        vec![
            entry("@1", "input", "textbox", "Password", "", "password"),
            entry("@2", "a", "link", "Sign in", "Sign in", ""),
            entry("@3", "button", "tab", "账号登录", "账号登录", "button"),
            entry("@4", "button", "button", "微信登录", "微信登录", "button"),
            entry("@5", "button", "button", "钉钉一键登录", "钉钉一键登录", "button"),
        ],
    );
    let step = choose_login_submit(&no_safe_control, Some("@1"), "t-owned").expect("enter");
    assert_eq!(step.method, "press");
    assert_eq!(step.params, json!({ "key": "Enter", "ref": "@1" }));
    assert!(choose_login_submit(&no_safe_control, None, "t-owned").is_none());
}

#[test]
fn choose_login_submit_prefers_exact_then_generic_and_favors_the_later_tie() {
    // Exact label placed before a generic account-login button: scoring, not
    // observation order, decides.
    let observation = page_observation(
        SITE,
        vec![
            entry("@1", "input", "textbox", "密码", "", "password"),
            entry("@2", "button", "button", "登录", "登录", "submit"),
            entry("@3", "button", "button", "账号登录", "账号登录", "button"),
        ],
    );
    let step = choose_login_submit(&observation, Some("@1"), "t-owned").expect("exact");
    assert_eq!(step.params, json!({ "ref": "@2" }));

    // Some sites label the submit itself `账号登录`/`密码登录`; when it is the
    // only login control it stays eligible.
    let only_generic = page_observation(
        SITE,
        vec![
            entry("@1", "input", "textbox", "密码", "", "password"),
            entry("@2", "button", "button", "账号登录", "账号登录", "button"),
            entry("@3", "button", "button", "钉钉一键登录", "钉钉一键登录", "button"),
        ],
    );
    let step = choose_login_submit(&only_generic, Some("@1"), "t-owned").expect("generic");
    assert_eq!(step.method, "click");
    assert_eq!(step.params, json!({ "ref": "@2" }));

    // Ties prefer the later control (the form action sits below a header).
    let tie = page_observation(
        SITE,
        vec![
            entry("@1", "button", "button", "登录", "登录", "submit"),
            entry("@2", "button", "button", "登 录", "登 录", "submit"),
        ],
    );
    let step = choose_login_submit(&tie, None, "t-owned").expect("tie");
    assert_eq!(step.params, json!({ "ref": "@2" }));
}

#[test]
fn classify_post_login_waits_only_for_plain_still_login_and_fails_fast_otherwise() {
    let dashboard = page_observation(
        "https://accounts.example.test/home",
        vec![entry("@1", "button", "button", "退出", "退出", "button")],
    );
    assert_eq!(classify_post_login(&dashboard), PostLoginOutcome::Succeeded);

    let still_login = login_observation(SITE);
    assert_eq!(classify_post_login(&still_login), PostLoginOutcome::Waiting);
    assert!(
        operator_credentials::post_login_handoff_reason(&still_login)
            .unwrap()
            .contains("密码")
    );

    // Explicit login error on a still-login page must fail fast, not wait.
    let mut still_with_error = login_observation(SITE);
    still_with_error.title = "密码错误".to_string();
    match classify_post_login(&still_with_error) {
        PostLoginOutcome::Failed(reason) => assert!(reason.contains("登录失败"), "{reason}"),
        other => panic!("expected immediate failure, got {other:?}"),
    }

    let mut captcha = login_observation(SITE);
    captcha.has_captcha = true;
    match classify_post_login(&captcha) {
        PostLoginOutcome::Failed(reason) => assert!(reason.contains("验证码"), "{reason}"),
        other => panic!("expected immediate failure, got {other:?}"),
    }

    let otp = page_observation(
        "https://accounts.example.test/verify",
        vec![entry("@1", "input", "textbox", "短信验证码", "", "text")],
    );
    match classify_post_login(&otp) {
        PostLoginOutcome::Failed(reason) => assert!(reason.contains("验证"), "{reason}"),
        other => panic!("expected immediate failure, got {other:?}"),
    }

    let mut error = page_observation(
        "https://accounts.example.test/home",
        vec![entry("@1", "button", "button", "重试", "重试", "button")],
    );
    error.title = "登录失败".to_string();
    match classify_post_login(&error) {
        PostLoginOutcome::Failed(reason) => assert!(reason.contains("登录失败"), "{reason}"),
        other => panic!("expected immediate failure, got {other:?}"),
    }

    let risk = page_observation(
        "https://accounts.example.test/home",
        vec![entry("@1", "text", "text", "二次验证", "二次验证", "")],
    );
    match classify_post_login(&risk) {
        PostLoginOutcome::Failed(reason) => assert!(reason.contains("二次验证"), "{reason}"),
        other => panic!("expected immediate failure, got {other:?}"),
    }

    let bad_url = page_observation(
        "javascript:alert(1)",
        vec![entry("@1", "button", "button", "下一步", "下一步", "button")],
    );
    assert!(matches!(classify_post_login(&bad_url), PostLoginOutcome::Failed(_)));
}

#[test]
fn classify_post_login_accepts_dashboard_menu_vocabulary_but_rejects_sensitive_still_login() {
    // A logged-in dashboard sidebar/menus legitimately contain 权限/授权/支付/
    // 订单 words (for example the real `/logManagement` target); a clean page
    // without a password field must succeed, not hand off.
    let dashboard_menus = page_observation(
        "https://accounts.example.test/logManagement",
        vec![
            entry("@1", "a", "link", "权限管理", "权限管理", ""),
            entry("@2", "a", "link", "授权管理", "授权管理", ""),
            entry("@3", "a", "link", "支付设置", "支付设置", ""),
            entry("@4", "a", "link", "订单管理", "订单管理", ""),
        ],
    );
    assert!(!dashboard_menus.has_password);
    assert_eq!(
        classify_post_login(&dashboard_menus),
        PostLoginOutcome::Succeeded
    );
    assert_eq!(
        operator_credentials::post_login_handoff_reason(&dashboard_menus),
        None
    );

    // The same vocabulary on a page that still shows a password field
    // (such as an OAuth permission-consent login page) fails fast.
    let mut sensitive_login = login_observation(SITE);
    sensitive_login.title = "OAuth 权限授权".to_string();
    match classify_post_login(&sensitive_login) {
        PostLoginOutcome::Failed(reason) => assert!(reason.contains("风险"), "{reason}"),
        other => panic!("expected immediate failure, got {other:?}"),
    }
    assert!(
        operator_credentials::post_login_handoff_reason(&sensitive_login)
            .unwrap()
            .contains("风险")
    );

    // Explicit post-login verification text still fails without a password field.
    let mut verification_dashboard = page_observation(
        "https://accounts.example.test/logManagement",
        vec![entry("@1", "button", "button", "下一步", "下一步", "button")],
    );
    verification_dashboard.title = "请输入验证码".to_string();
    match classify_post_login(&verification_dashboard) {
        PostLoginOutcome::Failed(reason) => assert!(reason.contains("二次验证"), "{reason}"),
        other => panic!("expected immediate failure, got {other:?}"),
    }
}

#[test]
fn post_login_handoff_detects_remaining_login_captcha_otp_error_and_risk() {
    let dashboard = page_observation(
        "https://accounts.example.test/home",
        vec![entry("@1", "button", "button", "退出", "退出", "button")],
    );
    assert_eq!(operator_credentials::post_login_handoff_reason(&dashboard), None);

    // Cross-origin redirect after successful login is accepted.
    let redirected = page_observation(
        "https://app.example.test/dashboard",
        vec![entry("@1", "button", "button", "设置", "设置", "button")],
    );
    assert_eq!(operator_credentials::post_login_handoff_reason(&redirected), None);

    let still_login = login_observation(SITE);
    assert!(
        operator_credentials::post_login_handoff_reason(&still_login)
            .unwrap()
            .contains("密码")
    );
    let captcha = page_observation(
        "https://accounts.example.test/home",
        vec![entry("@1", "img", "img", "人机验证", "", "image")],
    );
    assert!(
        operator_credentials::post_login_handoff_reason(&captcha)
            .unwrap()
            .contains("验证码")
    );
    let otp = page_observation(
        "https://accounts.example.test/verify",
        vec![entry("@1", "input", "textbox", "短信验证码", "", "text")],
    );
    assert!(
        operator_credentials::post_login_handoff_reason(&otp)
            .unwrap()
            .contains("验证")
    );
    let mut error = page_observation(
        "https://accounts.example.test/home",
        vec![entry("@1", "button", "button", "重试", "重试", "button")],
    );
    error.title = "登录失败".to_string();
    assert!(
        operator_credentials::post_login_handoff_reason(&error)
            .unwrap()
            .contains("登录失败")
    );
    let risk = page_observation(
        "https://accounts.example.test/home",
        vec![entry("@1", "text", "text", "二次验证", "二次验证", "")],
    );
    assert!(
        operator_credentials::post_login_handoff_reason(&risk)
            .unwrap()
            .contains("二次验证")
    );
    let bad_url = page_observation(
        "javascript:alert(1)",
        vec![entry("@1", "button", "button", "下一步", "下一步", "button")],
    );
    assert!(operator_credentials::post_login_handoff_reason(&bad_url).is_some());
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
    let observation = login_observation(SITE);
    let saved = SavedCredential::for_observation(Some(&db), &observation).expect("saved");
    let rejection = saved.fill_refs_for_observation(&observation).err();
    let debug = format!("{:?} {:?}", rejection, saved.site());
    for secret in [ACCOUNT_SECRET, EMAIL_SECRET, PASSWORD_SECRET, OTP_SECRET] {
        assert!(!debug.contains(secret), "{debug}");
    }
    let step = choose_login_submit(&observation, Some("@2"), "t-owned").expect("press");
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
