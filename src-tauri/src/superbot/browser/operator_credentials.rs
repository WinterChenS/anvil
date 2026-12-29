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
pub(crate) const MAX_SAVED_CREDENTIAL_CIPHERTEXT_BYTES: usize = 256 * 1024;
/// Bounded decrypted payload before strict JSON parsing.
pub(crate) const MAX_SAVED_CREDENTIAL_PLAINTEXT_BYTES: usize = 256 * 1024;
/// Payload contract bounds shared with the Anvi credential policy (ARCH-03).
pub(crate) const MAX_SAVED_PAYLOAD_FIELDS: usize = MAX_PAYLOAD_FIELDS;
/// Maximum characters of one saved credential field key.
pub(crate) const MAX_SAVED_FIELD_KEY_CHARS: usize = MAX_PAYLOAD_FIELD_KEY_CHARS;
/// Maximum characters of one saved credential field value.
pub(crate) const MAX_SAVED_VALUE_CHARS: usize = MAX_PAYLOAD_VALUE_CHARS;
/// Maximum total characters across all saved credential field values.
pub(crate) const MAX_SAVED_TOTAL_VALUE_CHARS: usize = MAX_PAYLOAD_TOTAL_CHARS;

const MAX_PAYLOAD_FIELD_KEY_CHARS: usize = credential::MAX_FIELD_KEY_CHARS;
const MAX_PAYLOAD_VALUE_CHARS: usize = credential::MAX_VALUE_CHARS;
const MAX_PAYLOAD_TOTAL_CHARS: usize = credential::MAX_TOTAL_VALUE_CHARS;
const MAX_PAYLOAD_SITE_CHARS: usize = credential::MAX_SITE_CHARS;
const MAX_PAYLOAD_REQUEST_ID_CHARS: usize = credential::MAX_REQUEST_ID_CHARS;
const MAX_CREDENTIAL_FIELDS: usize = credential::MAX_CREDENTIAL_FIELDS;
const MAX_PAYLOAD_FIELDS: usize = credential::MAX_CREDENTIAL_FIELDS;

/// Host-only decrypted saved credential. Deliberately not `Debug`/`Serialize`
/// so values can never be rendered into snapshots, events or logs.
pub(crate) struct SavedCredential {
    site: String,
    fields: BTreeMap<String, String>,
}

/// One host fill slot: observed ref + saved value (plaintext in host memory only).
/// Deliberately not `Debug`/`Serialize`.
pub(crate) struct SavedCredentialFill {
    pub key: String,
    pub field_type: &'static str,
    pub ref_id: String,
    pub required: bool,
    pub secret: bool,
    pub value: String,
}

/// Safe rejection class (contains no credential or payload details).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SavedCredentialRejection {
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
/// Shared payload key rule for the Anvi credential policy (ARCH-03).
pub(crate) fn saved_field_key_allowed(raw: &str) -> bool {
    credential::field_key_allowed(raw)
}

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
    pub(crate) fn load_for_origin(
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
    pub(crate) fn for_observation(
        catalog_database: Option<&Path>,
        observation: &Observation,
    ) -> Option<Self> {
        let (origin, _display) = observation::credential_site(&observation.url)?;
        Self::load_for_origin(catalog_database, &origin)
    }

    pub(crate) fn site(&self) -> &str {
        &self.site
    }

    /// Host-only field map accessor for future host uses/tests; values must
    /// never be serialized, logged or returned to the model.
    pub(crate) fn fields(&self) -> &BTreeMap<String, String> {
        &self.fields
    }

    /// Map saved fields onto the current observation's deterministic field
    /// slots (same algorithm as `Observation::credential_request`). Requires a
    /// password login page on the exact stored origin, rejects captcha/OTP/
    /// verification pages, requires every required observed slot to be present
    /// and mapped to an observed ref, rejects extra saved keys and any saved
    /// value whose slot has no observed ref (fail closed).
    pub(crate) fn fill_refs_for_observation(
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
        if observation.has_captcha || looks_like_verification_page(&text) {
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

/// Bounded negative safety guard for a model-chosen login submit click. This
/// never requires a positive login label: the model decides semantically from
/// the observation. The host only refuses a small set of secondary/destructive
/// flows (register, forgot/reset, sign-out, payment/order/transfer, delete,
/// authorization/grant, send) that must not run while logging in.
const LOGIN_ACTION_UNSAFE_LABEL_KEYWORDS: &[&str] = &[
    "注册", "sign up", "signup", "退出", "sign out", "signout", "logout", "登出",
    "忘记", "forgot", "重置", "reset", "取消", "cancel", "删除", "delete", "remove",
    "支付", "付款", "pay now", "checkout", "payment", "购买", "下单", "提交订单",
    "确认订单", "订单", "转账", "transfer", "授权", "authorize", "grant", "发送",
    "send",
];
/// Structural exclusions independent of any label text: links, tabs/menus/
/// options, checkables/switches and text inputs are never a submit click.
const LOGIN_CLICK_EXCLUDED_TAGS: &[&str] = &["a", "option", "select"];
const LOGIN_CLICK_EXCLUDED_ROLES: &[&str] = &[
    "link",
    "tab",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "option",
    "checkbox",
    "radio",
    "switch",
    "textbox",
    "searchbox",
    "combobox",
    "spinbutton",
    "slider",
];
const LOGIN_CLICK_EXCLUDED_KINDS: &[&str] = &[
    "checkbox", "radio", "hidden", "link", "file", "image", "reset", "range", "color",
    "password",
];

/// Lowercase and strip Unicode spaces and zero-width/format characters so the
/// negative safety guard still sees an obfuscated unsafe label (`注 册`).
fn normalize_action_label(text: &str) -> String {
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

fn unsafe_login_control_keyword(entry: &observation::RefEntry) -> Option<&'static str> {
    let name = normalize_action_label(&entry.name);
    let text = normalize_action_label(&entry.text);
    LOGIN_ACTION_UNSAFE_LABEL_KEYWORDS.iter().copied().find(|keyword| {
        let normalized = normalize_action_label(keyword);
        !normalized.is_empty() && (name.contains(&normalized) || text.contains(&normalized))
    })
}

/// Structural submit-control check: button tag, input submit/button, or
/// role=button; links, tabs/menus/options, checkables, switches, text inputs,
/// disabled controls and unnamed non-submit controls are rejected. Contains no
/// positive login-label matching.
fn validate_login_click_structure(entry: &observation::RefEntry) -> Result<(), String> {
    let tag = entry.tag.trim().to_ascii_lowercase();
    let role = entry.role.trim().to_ascii_lowercase();
    let kind = entry.kind.trim().to_ascii_lowercase();
    if LOGIN_CLICK_EXCLUDED_TAGS.contains(&tag.as_str())
        || LOGIN_CLICK_EXCLUDED_ROLES.contains(&role.as_str())
        || LOGIN_CLICK_EXCLUDED_KINDS.contains(&kind.as_str())
    {
        return Err(
            "目标控件是链接/标签页/选项/勾选或输入类控件，不能作为登录提交控件点击；请重新观察后在提交按钮上操作"
                .to_owned(),
        );
    }
    let explicit_submit_kind = kind == "submit";
    let button_like = tag == "button"
        || (tag == "input" && matches!(kind.as_str(), "submit" | "button"))
        || role == "button";
    if !button_like {
        return Err(
            "目标控件不是按钮类控件（需要 button、input submit/button 或 role=button）；请重新观察并选择提交按钮"
                .to_owned(),
        );
    }
    if entry.disabled {
        return Err(
            "目标控件处于禁用状态，未执行点击；请重新观察当前可用的登录提交控件".to_owned(),
        );
    }
    if entry.name.trim().is_empty() && entry.text.trim().is_empty() && !explicit_submit_kind {
        return Err(
            "目标按钮缺少可访问名称且不是显式 submit 控件，无法确认是登录提交控件".to_owned(),
        );
    }
    Ok(())
}

/// Structural host validation for a model-chosen login submit action. The
/// model reads the snapshot and picks the real submit control; the host only
/// enforces structural control safety, an optional Enter/Return press on an
/// identity or password input, and the bounded negative safety guard. Never
/// requires a positive login label. Errors are returned as normal tool errors
/// so the model can re-observe and replan without an automatic handoff.
pub(super) fn validate_model_login_action(
    step: &Step,
    observation: &Observation,
) -> Result<(), String> {
    if !matches!(step.method.as_str(), "click" | "press") {
        return Err(
            "已保存凭证登录阶段只允许选择提交控件 click 或在账号/密码输入框上 press Enter"
                .to_owned(),
        );
    }
    let ref_id = step
        .params
        .get("ref")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            "登录提交动作必须用当前观察中的 ref 指定目标（不支持 selector/text）".to_owned()
        })?;
    let Some(entry) = observation.refs.iter().find(|entry| entry.id == ref_id) else {
        return Err(format!(
            "目标引用 {ref_id} 不在当前观察中，无法安全确认；请重新 snapshot 后选择登录提交控件"
        ));
    };
    match step.method.as_str() {
        "click" => {
            validate_login_click_structure(entry)?;
            if let Some(keyword) = unsafe_login_control_keyword(entry) {
                return Err(format!(
                    "目标控件可能触发「{keyword}」类次要/风险流程，未执行；登录阶段只应点击登录提交控件"
                ));
            }
            Ok(())
        }
        "press" => {
            let key = step
                .params
                .get("key")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if !matches!(key, "Enter" | "Return") {
                return Err(
                    "登录阶段只允许在密码或账号输入框上按 Enter 或 Return".to_owned(),
                );
            }
            if entry.disabled {
                return Err(
                    "目标输入框处于禁用状态，未执行按键；请重新观察".to_owned(),
                );
            }
            if !observation::is_login_input_ref(entry) {
                return Err(
                    "press Enter/Return 只能作用于当前观察中的密码或账号输入框".to_owned(),
                );
            }
            Ok(())
        }
        _ => unreachable!("method checked above"),
    }
}

fn observation_text(observation: &Observation) -> String {
    let mut text = format!(
        "{} {} {}",
        observation.title, observation.text_summary, observation.focused
    );
    for entry in &observation.refs {
        // Hidden/offscreen snapshot rows are not visible page state; a hidden
        // OTP/sensitive label must not block saved-login fill planning.
        if !entry.visible {
            continue;
        }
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

/// OTP / 2FA / verification text guard before host auto-fill: saved
/// credentials are never reused on a page that asks for verification.
fn looks_like_verification_page(text: &str) -> bool {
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

/// Pre-fill sensitive login page guard (login pages only): saved credentials
/// are never reused on a page that mentions a secondary payment or risk action.
/// This is not used to classify any post-login page; a model-driven login
/// result is judged from the observation by the model.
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
