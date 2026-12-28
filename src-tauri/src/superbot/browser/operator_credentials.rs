//! Host-only saved login credential reuse for the browser operator (ADR 0010).
//!
//! The browser child / model only ever sees page metadata. This module reads
//! the encrypted credential that the trusted Superbot modal stored under
//! `superbot-login:<exact-origin>` from the host catalog database, decrypts it
//! in host memory, and maps saved field keys onto the deterministic observed
//! field slots ([`Observation::credential_field_slots`]). Plaintext never
//! enters a serializable output, error string, progress record or log; every
//! lookup/parse failure collapses to a safe fallback (missing credential).
//!
//! Reuse is strictly exact-origin: scheme, host and port come from the same
//! [`superbot::browser::observation::credential_site`] canonicalizer the
//! credential request uses, and the payload `site` must equal the lookup
//! origin. Captcha/OTP/verification pages and non-login observations are
//! rejected before any host action.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

use super::observation::{self, CredentialFieldSlot, Observation};
use super::plan::Step;
use crate::superbot::credential;

/// Bounded ciphertext blob read from the catalog credential store.
pub(super) const MAX_SAVED_CREDENTIAL_CIPHERTEXT_BYTES: usize = 256 * 1024;
/// Bounded decrypted payload before strict JSON parsing.
pub(super) const MAX_SAVED_CREDENTIAL_PLAINTEXT_BYTES: usize = 256 * 1024;

const MAX_PAYLOAD_FIELD_KEY_CHARS: usize = credential::MAX_FIELD_KEY_CHARS;
const MAX_PAYLOAD_VALUE_CHARS: usize = credential::MAX_VALUE_CHARS;
const MAX_PAYLOAD_TOTAL_CHARS: usize = credential::MAX_TOTAL_VALUE_CHARS;
const MAX_PAYLOAD_SITE_CHARS: usize = credential::MAX_SITE_CHARS;
const MAX_PAYLOAD_REQUEST_ID_CHARS: usize = credential::MAX_REQUEST_ID_CHARS;
const MAX_CREDENTIAL_FIELDS: usize = credential::MAX_CREDENTIAL_FIELDS;

/// Host-only decrypted saved credential. Deliberately not `Debug`/`Serialize`
/// so values can never be rendered into snapshots, events or logs.
pub(super) struct SavedCredential {
    site: String,
    fields: BTreeMap<String, String>,
}

/// One host fill slot: observed ref + saved value (plaintext in host memory only).
/// Deliberately not `Debug`/`Serialize`.
pub(super) struct SavedCredentialFill {
    pub key: String,
    pub field_type: &'static str,
    pub ref_id: String,
    pub required: bool,
    pub secret: bool,
    pub value: String,
}

/// Safe rejection class (contains no credential or payload details).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SavedCredentialRejection {
    NotLoginPage,
    OriginMismatch,
    CaptchaPresent,
    VerificationPresent,
    SensitivePage,
    UnknownSavedField,
    MissingRequiredField,
    UnmappedField,
    AmbiguousIdentity,
    EmptyPlan,
}

/// Saved identity aliases that may fill a single observed identity slot when
/// the exact key is not present (for example an inline `account` credential
/// reused on an `email` or `username` login form).
fn is_identity_key(key: &str) -> bool {
    matches!(key, "account" | "username" | "email" | "phone")
}

fn parse_saved_payload(plaintext: &str, origin: &str) -> Option<BTreeMap<String, String>> {
    if plaintext.is_empty() || plaintext.len() > MAX_SAVED_CREDENTIAL_PLAINTEXT_BYTES {
        return None;
    }
    let value: Value = serde_json::from_str(plaintext).ok()?;
    let object = value.as_object()?;
    for key in object.keys() {
        if !matches!(key.as_str(), "site" | "requestId" | "savedAt" | "fields") {
            return None;
        }
    }
    let site = object.get("site")?.as_str()?;
    if site != origin
        || site.is_empty()
        || site.chars().count() > MAX_PAYLOAD_SITE_CHARS
        || site.chars().any(char::is_control)
    {
        return None;
    }
    let request_id = object.get("requestId")?.as_str()?;
    if request_id.is_empty()
        || request_id.chars().count() > MAX_PAYLOAD_REQUEST_ID_CHARS
        || request_id.chars().any(char::is_control)
    {
        return None;
    }
    let saved_at = object.get("savedAt")?.as_i64()?;
    if saved_at < 0 {
        return None;
    }
    let raw_fields = object.get("fields")?.as_object()?;
    if raw_fields.is_empty() || raw_fields.len() > MAX_CREDENTIAL_FIELDS {
        return None;
    }
    let mut fields = BTreeMap::new();
    let mut total = 0usize;
    for (key, raw) in raw_fields {
        if key.is_empty()
            || key.chars().count() > MAX_PAYLOAD_FIELD_KEY_CHARS
            || !credential::field_key_allowed(key)
        {
            return None;
        }
        let text = raw.as_str()?;
        let chars = text.chars().count();
        if chars == 0 || chars > MAX_PAYLOAD_VALUE_CHARS || text.contains('\0') {
            return None;
        }
        total = total.saturating_add(chars);
        if total > MAX_PAYLOAD_TOTAL_CHARS {
            return None;
        }
        fields.insert(key.clone(), text.to_string());
    }
    Some(fields)
}

impl SavedCredential {
    /// Reusable host helper: load + decrypt + validate one saved credential for
    /// an exact canonical http/https origin. Missing DB/file/row, oversized
    /// ciphertext/plaintext, decrypt failure, malformed JSON, wrong payload
    /// site or any bound violation returns `None` (safe fallback); no error
    /// detail is ever surfaced or logged.
    pub(super) fn load_for_origin(
        catalog_database: Option<&Path>,
        origin: &str,
    ) -> Option<Self> {
        let database = catalog_database?;
        let trimmed = origin.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            return None;
        }
        let (canonical, _display) = observation::credential_site(trimmed)?;
        if canonical != trimmed {
            return None;
        }
        // An absent catalog means no saved credential; do not create a DB.
        match std::fs::metadata(database) {
            Ok(meta) if meta.is_file() => {}
            _ => return None,
        }
        let store = anvil_catalog::Store::open(database).ok()?;
        let name = format!("superbot-login:{canonical}");
        let ciphertext = store.load_credential(&name).ok()??;
        if ciphertext.is_empty() || ciphertext.len() > MAX_SAVED_CREDENTIAL_CIPHERTEXT_BYTES {
            return None;
        }
        let plaintext = anvil_catalog::secrets::unprotect(store.dir(), &ciphertext).ok()?;
        if plaintext.len() > MAX_SAVED_CREDENTIAL_PLAINTEXT_BYTES {
            return None;
        }
        let fields = parse_saved_payload(&plaintext, &canonical)?;
        Some(Self {
            site: canonical,
            fields,
        })
    }

    /// Load the saved credential matching the observation URL's exact origin.
    pub(super) fn for_observation(
        catalog_database: Option<&Path>,
        observation: &Observation,
    ) -> Option<Self> {
        let (origin, _display) = observation::credential_site(&observation.url)?;
        Self::load_for_origin(catalog_database, &origin)
    }

    pub(super) fn site(&self) -> &str {
        &self.site
    }

    /// Host-only field map accessor for future host uses/tests; values must
    /// never be serialized, logged or returned to the model.
    pub(super) fn fields(&self) -> &BTreeMap<String, String> {
        &self.fields
    }

    /// Map saved fields onto the current observation's deterministic field
    /// slots (same algorithm as `Observation::credential_request`). Requires a
    /// password login page on the exact stored origin, rejects captcha/OTP/
    /// verification pages, requires every required observed slot to be present
    /// and mapped to an observed ref, rejects extra saved keys and any saved
    /// value whose slot has no observed ref (fail closed).
    pub(super) fn fill_refs_for_observation(
        &self,
        observation: &Observation,
    ) -> Result<Vec<SavedCredentialFill>, SavedCredentialRejection> {
        self.fill_refs(&observation.credential_field_slots(), observation)
    }

    fn fill_refs(
        &self,
        slots: &[CredentialFieldSlot],
        observation: &Observation,
    ) -> Result<Vec<SavedCredentialFill>, SavedCredentialRejection> {
        if !observation.has_password {
            return Err(SavedCredentialRejection::NotLoginPage);
        }
        let (origin, _display) =
            observation::credential_site(&observation.url).ok_or(SavedCredentialRejection::OriginMismatch)?;
        if origin != self.site {
            return Err(SavedCredentialRejection::OriginMismatch);
        }
        let text = observation_text(observation);
        if observation.has_captcha || looks_like_post_login_verification(&text) {
            return Err(SavedCredentialRejection::CaptchaPresent);
        }
        if observation.has_verification_field() {
            return Err(SavedCredentialRejection::VerificationPresent);
        }
        if looks_like_sensitive_login_page(&text) {
            return Err(SavedCredentialRejection::SensitivePage);
        }
        if slots.is_empty() {
            return Err(SavedCredentialRejection::EmptyPlan);
        }
        // Exact observed keys always take priority. Unknown non-identity keys
        // fail closed, as do saved identity aliases that cannot map onto one
        // single observed identity slot.
        for key in self.fields.keys() {
            let Some(slot) = slots.iter().find(|slot| slot.key == *key) else {
                if is_identity_key(key) {
                    continue;
                }
                return Err(SavedCredentialRejection::UnknownSavedField);
            };
            if slot.ref_id.is_none() {
                return Err(SavedCredentialRejection::UnmappedField);
            }
        }
        let unmapped_saved_identities: Vec<&String> = self
            .fields
            .keys()
            .filter(|key| {
                is_identity_key(key) && !slots.iter().any(|slot| slot.key == **key)
            })
            .collect();
        if unmapped_saved_identities.len() > 1 {
            return Err(SavedCredentialRejection::AmbiguousIdentity);
        }
        let observed_identity_without_exact: Vec<&CredentialFieldSlot> = slots
            .iter()
            .filter(|slot| {
                is_identity_key(&slot.key) && !self.fields.contains_key(&slot.key)
            })
            .collect();
        let mapped_identity: Option<(&String, &str)> =
            match unmapped_saved_identities.first() {
                Some(saved_key) => {
                    if observed_identity_without_exact.len() > 1 {
                        return Err(SavedCredentialRejection::AmbiguousIdentity);
                    }
                    let Some(slot) = observed_identity_without_exact.first() else {
                        return Err(SavedCredentialRejection::UnknownSavedField);
                    };
                    if slot.ref_id.is_none() {
                        return Err(SavedCredentialRejection::UnmappedField);
                    }
                    Some((*saved_key, slot.key.as_str()))
                }
                None => None,
            };
        for slot in slots {
            if slot.required {
                let mapped = self.fields.contains_key(&slot.key)
                    || mapped_identity
                        .is_some_and(|(_, observed_key)| observed_key == slot.key);
                if !mapped {
                    return Err(SavedCredentialRejection::MissingRequiredField);
                }
                if slot.ref_id.is_none() {
                    return Err(SavedCredentialRejection::UnmappedField);
                }
            }
        }
        let mut fills = Vec::new();
        for slot in slots {
            let value = if let Some(value) = self.fields.get(&slot.key) {
                value
            } else if let Some((saved_key, observed_key)) = mapped_identity
                && observed_key == slot.key
            {
                self.fields.get(saved_key).ok_or(SavedCredentialRejection::UnmappedField)?
            } else {
                continue;
            };
            let Some(ref_id) = slot.ref_id.as_ref() else {
                return Err(SavedCredentialRejection::UnmappedField);
            };
            fills.push(SavedCredentialFill {
                key: slot.key.clone(),
                field_type: slot.field_type,
                ref_id: ref_id.clone(),
                required: slot.required,
                secret: slot.secret,
                value: value.clone(),
            });
        }
        if fills.is_empty() {
            return Err(SavedCredentialRejection::EmptyPlan);
        }
        Ok(fills)
    }
}

/// Host DOM heuristic for the single controlled login submit control: only a
/// button / submit input / role=button whose accessible name or text names
/// login/sign in and carries no destructive/secondary-flow/third-party keyword.
/// Links and tab/option/checkbox/radio controls are never eligible. Matching
/// normalizes Unicode spaces and zero-width characters first (`登 录` ->
/// `登录`, `Sign in` -> `signin`); exact submit controls score above generic
/// contains-login controls, and ties prefer the later control because the
/// form's submit action sits below header/method controls. Deterministic.
const LOGIN_SUBMIT_KEYWORDS: &[&str] = &[
    "登录", "登陆", "登入", "sign in", "signin", "log in", "login", "logon",
];
const LOGIN_SUBMIT_EXACT: &[&str] = &[
    "登录",
    "登陆",
    "登入",
    "立即登录",
    "马上登录",
    "立即登陆",
    "signin",
    "login",
    "logon",
];
const LOGIN_SUBMIT_DISQUALIFIERS: &[&str] = &[
    "注册", "sign up", "signup", "退出", "sign out", "signout", "logout", "忘记", "forgot", "重置",
    "reset", "取消", "cancel", "删除", "delete", "remove", "支付", "付款", "pay now", "checkout",
    "payment", "购买", "下单", "提交订单", "授权", "authorize", "grant", "发送", "send", "钉钉",
    "dingtalk", "ding ding", "dingding", "微信", "wechat", "weixin", "支付宝", "alipay", "扫码",
    "二维码", "qrcode", "qr code", "scan", "一键", "one-click", "one click", "oneclick", "快捷",
    "quick", "第三方", "third-party", "third party", "thirdparty", "其他方式", "other methods",
    "切换", "switch",
];
/// Non-submit control roles/kinds/links that must never receive the click.
const LOGIN_SUBMIT_EXCLUDED_ROLES: &[&str] = &[
    "link",
    "tab",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "option",
    "checkbox",
    "radio",
    "switch",
];
const LOGIN_SUBMIT_EXCLUDED_KINDS: &[&str] = &["checkbox", "radio", "link", "hidden"];

/// Lowercase and strip Unicode spaces and zero-width/format characters so a
/// spaced or obfuscated label compares equal to its plain keyword (`登 录` ->
/// `登录`, `Sign in` -> `signin`).
fn normalize_submit_label(text: &str) -> String {
    text.chars()
        .filter(|character| {
            !character.is_whitespace()
                && !matches!(
                    character,
                    '\u{00ad}'
                        | '\u{200b}'..='\u{200f}'
                        | '\u{202a}'..='\u{202e}'
                        | '\u{2060}'..='\u{206f}'
                        | '\u{feff}'
                )
        })
        .flat_map(char::to_lowercase)
        .collect()
}

fn contains_normalized(haystack: &str, phrases: &[&str]) -> bool {
    phrases.iter().any(|phrase| {
        let normalized = normalize_submit_label(phrase);
        !normalized.is_empty() && haystack.contains(&normalized)
    })
}

fn exact_normalized(label: &str, phrases: &[&str]) -> bool {
    phrases
        .iter()
        .any(|phrase| normalize_submit_label(phrase) == label)
}

/// Candidate submit control with its deterministic score: exact login labels
/// beat generic contains-login labels, explicit submit inputs/buttons beat
/// plain role=button controls.
fn login_submit_candidate(entry: &observation::RefEntry) -> Option<(u32, String)> {
    let tag = entry.tag.trim().to_ascii_lowercase();
    let role = entry.role.trim().to_ascii_lowercase();
    let kind = entry.kind.trim().to_ascii_lowercase();
    if matches!(tag.as_str(), "a" | "option" | "select")
        || LOGIN_SUBMIT_EXCLUDED_ROLES.contains(&role.as_str())
        || LOGIN_SUBMIT_EXCLUDED_KINDS.contains(&kind.as_str())
    {
        return None;
    }
    let explicit_submit = (tag == "input" || tag == "button") && kind == "submit";
    let control = explicit_submit
        || (tag == "input" && matches!(kind.as_str(), "submit" | "button"))
        || tag == "button"
        || role == "button";
    if !control {
        return None;
    }
    // Prefer the accessible name, otherwise visible text; matching checks
    // both separately so a generic name never hides an explicit label.
    let name = normalize_submit_label(&entry.name);
    let text = normalize_submit_label(&entry.text);
    if name.is_empty() && text.is_empty() {
        return None;
    }
    if !contains_normalized(&name, LOGIN_SUBMIT_KEYWORDS)
        && !contains_normalized(&text, LOGIN_SUBMIT_KEYWORDS)
    {
        return None;
    }
    if contains_normalized(&name, LOGIN_SUBMIT_DISQUALIFIERS)
        || contains_normalized(&text, LOGIN_SUBMIT_DISQUALIFIERS)
    {
        return None;
    }
    let id = entry.id.trim();
    if id.is_empty() {
        return None;
    }
    let exact = exact_normalized(&name, LOGIN_SUBMIT_EXACT)
        || exact_normalized(&text, LOGIN_SUBMIT_EXACT);
    let mut score = if exact { 100 } else { 10 };
    if explicit_submit {
        score += 30;
    } else if kind == "submit" {
        score += 10;
    }
    if tag == "button" || role == "button" {
        score += 5;
    }
    Some((score, id.to_string()))
}

/// Deterministically choose exactly one controlled login submit action on the
/// owned tab: the best-scoring login/submit control (ties prefer the later
/// control), otherwise one bounded Enter press on the password ref. Never
/// clicks a link, tab, third-party login or arbitrary control.
pub(super) fn choose_login_submit(
    observation: &Observation,
    password_ref: Option<&str>,
    tab_id: &str,
) -> Option<Step> {
    let mut best: Option<(u32, String)> = None;
    for entry in &observation.refs {
        let Some((score, ref_id)) = login_submit_candidate(entry) else {
            continue;
        };
        if best
            .as_ref()
            .is_none_or(|(best_score, _)| score >= *best_score)
        {
            best = Some((score, ref_id));
        }
    }
    if let Some((_, ref_id)) = best {
        return Some(Step {
            method: "click".to_string(),
            params: serde_json::json!({ "ref": ref_id }),
            tab_id: tab_id.to_string(),
        });
    }
    let password_ref = password_ref?.trim();
    if password_ref.is_empty() {
        return None;
    }
    Some(Step {
        method: "press".to_string(),
        params: serde_json::json!({ "key": "Enter", "ref": password_ref }),
        tab_id: tab_id.to_string(),
    })
}

fn observation_text(observation: &Observation) -> String {
    let mut text = format!(
        "{} {} {}",
        observation.title, observation.text_summary, observation.focused
    );
    for entry in &observation.refs {
        text.push(' ');
        text.push_str(&entry.name);
        text.push(' ');
        text.push_str(&entry.text);
    }
    text.to_lowercase()
}

fn contains_any(text: &str, phrases: &[&str]) -> bool {
    phrases.iter().any(|phrase| text.contains(phrase))
}

/// Login error page / failed login text heuristic after a submit attempt.
fn looks_like_login_error(text: &str) -> bool {
    contains_any(
        text,
        &[
            "登录失败",
            "登陆失败",
            "密码错误",
            "账号或密码错误",
            "账号或密码不正确",
            "用户名或密码错误",
            "用户名或密码不正确",
            "invalid password",
            "incorrect password",
            "wrong password",
            "login failed",
            "sign in failed",
            "sign-in failed",
            "authentication failed",
            "验证失败",
        ],
    )
}

/// OTP / 2FA / payment / risk confirmation page heuristic after submit.
fn looks_like_post_login_verification(text: &str) -> bool {
    contains_any(
        text,
        &[
            "二次验证",
            "两步验证",
            "双因素",
            "two-factor",
            "two factor",
            "2fa",
            "验证码",
            "人机验证",
            "安全验证",
            "captcha",
            "recaptcha",
        ],
    )
}

/// Payment / authorization / destructive page heuristic: saved credentials
/// are never reused on pages that mention a secondary payment or risk action.
fn looks_like_sensitive_login_page(text: &str) -> bool {
    contains_any(
        text,
        &[
            "支付",
            "付款",
            "下单",
            "购买",
            "提交订单",
            "确认订单",
            "确认支付",
            "支付密码",
            "转账",
            "删除",
            "授权",
            "权限",
            "pay now",
            "checkout",
            "payment",
            "purchase",
            "transfer",
            "authorize",
            "grant",
        ],
    )
}

/// Post-submit login page classification. `Waiting` means the page is still a
/// plain login page (password field present, no explicit failure/verification/
/// sensitive/URL signal), so an async SPA login API or hash-route transition
/// may still be settling and the caller may re-observe within its bounded poll
/// budget. Explicit failure/verification signals and an invalid URL are
/// immediate `Failed` and never waited on. Risk vocabulary (`权限`/`授权`/
/// `支付`/...) only rejects a page that still shows the password field, so a
/// logged-in dashboard whose sidebar/menus mention such words is `Succeeded`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PostLoginOutcome {
    Succeeded,
    Waiting,
    Failed(String),
}

pub(super) const STILL_LOGIN_HANDOFF_REASON: &str = "页面仍显示密码输入框，登录未确认成功，需要用户接管";

/// Classify the re-observed page after one controlled saved-login submit.
pub(super) fn classify_post_login(observation: &Observation) -> PostLoginOutcome {
    if observation.has_captcha {
        return PostLoginOutcome::Failed("页面出现验证码/人机验证，需要用户接管".to_string());
    }
    if observation.has_verification_field() {
        return PostLoginOutcome::Failed("页面出现验证码/二次验证字段，需要用户接管".to_string());
    }
    if observation::credential_site(&observation.url).is_none() {
        return PostLoginOutcome::Failed("页面地址无效，无法确认登录结果，需要用户接管".to_string());
    }
    let text = observation_text(observation);
    if looks_like_login_error(&text) {
        return PostLoginOutcome::Failed(
            "页面提示登录失败，需要用户接管并更新已保存凭证".to_string(),
        );
    }
    if looks_like_post_login_verification(&text) {
        return PostLoginOutcome::Failed("页面出现二次验证或风险确认，需要用户接管".to_string());
    }
    if observation.has_password {
        if looks_like_sensitive_login_page(&text) {
            return PostLoginOutcome::Failed(
                "页面出现二次验证或风险确认，需要用户接管".to_string(),
            );
        }
        return PostLoginOutcome::Waiting;
    }
    PostLoginOutcome::Succeeded
}

/// Safe handoff reason when the re-observed page after a saved-login submit is
/// not a clean logged-in page. `None` means the controlled login succeeded;
/// `Waiting` maps to the existing still-password handoff reason.
pub(super) fn post_login_handoff_reason(observation: &Observation) -> Option<String> {
    match classify_post_login(observation) {
        PostLoginOutcome::Succeeded => None,
        PostLoginOutcome::Waiting => Some(STILL_LOGIN_HANDOFF_REASON.to_string()),
        PostLoginOutcome::Failed(reason) => Some(reason),
    }
}
