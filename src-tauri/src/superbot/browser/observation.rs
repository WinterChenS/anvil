//! 紧凑、有界、带来源隔离的页面观察。
//!
//! 页面文本是不可信资料：进入模型提示前会去掉控制字符、替换尖括号，避免
//! 页面伪造 `</untrusted_page_data>` 之类的围栏逃逸；同时检测密码输入框和
//! 验证码/人机验证元素，交由宿主立即移交用户。

use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use serde_json::{Value, json};

use super::Limits;
use super::plan::contains_captcha_keyword;

/// 登录凭证请求最多携带的字段数。
pub(super) const MAX_CREDENTIAL_FIELDS: usize = 6;
const MAX_CREDENTIAL_FIELD_KEY_CHARS: usize = 32;
const MAX_CREDENTIAL_FIELD_LABEL_CHARS: usize = 80;
const MAX_CREDENTIAL_FIELD_PLACEHOLDER_CHARS: usize = 80;

/// 观察字段到当前 DOM 引用的确定性映射槽（宿主内部使用，不含任何值）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CredentialFieldSlot {
    pub key: String,
    pub field_type: &'static str,
    pub label: String,
    pub placeholder: String,
    pub required: bool,
    pub secret: bool,
    pub ref_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RefEntry {
    pub id: String,
    pub tag: String,
    pub role: String,
    pub name: String,
    pub text: String,
    pub kind: String,
    /// Native checked state (`checked` / `aria-checked`); exposed in compact
    /// observations only for checkbox/radio/switch controls.
    pub checked: bool,
    /// Option selected state (`selected` / `aria-selected`); exposed only for
    /// `<option>` / `role=option` refs.
    pub selected: bool,
    /// Current selected option label for native `<select>` refs (bounded).
    pub selected_text: String,
    /// Native disabled state (`disabled` / `aria-disabled`) from the snapshot
    /// row, so host structural guards can refuse disabled controls.
    pub disabled: bool,
    /// Snapshot row visibility (`visible` from the runtime). Hidden SPA/login
    /// DOM (for example a display:none login view left behind after an
    /// in-page hash-route login) is not a visible page state.
    pub visible: bool,
}

fn ref_is_checkable(entry: &RefEntry) -> bool {
    let tag = entry.tag.to_ascii_lowercase();
    let role = entry.role.to_ascii_lowercase();
    let kind = entry.kind.to_ascii_lowercase();
    (tag == "input" && matches!(kind.as_str(), "checkbox" | "radio"))
        || matches!(role.as_str(), "checkbox" | "radio" | "switch")
}

fn ref_is_option(entry: &RefEntry) -> bool {
    entry.tag.eq_ignore_ascii_case("option") || entry.role.eq_ignore_ascii_case("option")
}

fn ref_is_select(entry: &RefEntry) -> bool {
    entry.tag.eq_ignore_ascii_case("select")
}

/// Compact ref row with bounded checked/selected state metadata. State keys
/// are additive and omitted where they carry no meaning so the bounded
/// observation budget stays focused on actionable controls.
fn compact_ref_json(entry: &RefEntry) -> Value {
    let mut value = json!({
        "ref": sanitize_page_text(&entry.id, 24),
        "tag": sanitize_page_text(&entry.tag, 20),
        "role": sanitize_page_text(&entry.role, 30),
        "name": sanitize_page_text(&entry.name, 80),
        "text": sanitize_page_text(&entry.text, 160),
        "type": sanitize_page_text(&entry.kind, 24),
    });
    if let Value::Object(object) = &mut value {
        if ref_is_checkable(entry) {
            object.insert("checked".to_string(), json!(entry.checked));
        }
        if ref_is_option(entry) {
            object.insert("selected".to_string(), json!(entry.selected));
        }
        if ref_is_select(entry) && !entry.selected_text.is_empty() {
            object.insert(
                "selectedOption".to_string(),
                json!(sanitize_page_text(&entry.selected_text, 60)),
            );
        }
        if entry.disabled {
            object.insert("disabled".to_string(), json!(true));
        }
    }
    value
}

/// Page document + snapshot identity captured from the runtime's post_state.
/// Host actions bind to this guard so a new document or reassigned snapshot
/// cannot be mistaken for the observation the planner acted on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PageGuard {
    pub document_id: String,
    pub snapshot_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Observation {
    pub url: String,
    pub title: String,
    pub focused: String,
    pub text_summary: String,
    pub refs: Vec<RefEntry>,
    pub has_password: bool,
    pub has_captcha: bool,
    pub document_id: String,
    pub snapshot_id: String,
}

/// 去掉控制字符、替换尖括号并截断，防止页面文本逃逸资料围栏。
pub(crate) fn sanitize_page_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut last_space = false;
    for ch in raw.chars() {
        if count >= max_chars {
            break;
        }
        let mapped = match ch {
            '<' => '‹',
            '>' => '›',
            '\u{0000}'..='\u{0008}' | '\u{000b}' | '\u{000c}' | '\u{000e}'..='\u{001f}' | '\u{007f}' => ' ',
            '\r' | '\n' | '\t' => ' ',
            other => other,
        };
        if mapped == ' ' {
            if last_space {
                continue;
            }
            last_space = true;
        } else {
            last_space = false;
        }
        out.push(mapped);
        count += 1;
    }
    // Defensive: no literal fence label from page content can break the fence.
    out.replace("untrusted_page_data", "untrusted-page-data")
        .replace("UNTRUSTED_PAGE_DATA", "UNTRUSTED-PAGE-DATA")
}

fn string_at(value: &Value, key: &str, max_chars: usize) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(|text| sanitize_page_text(text, max_chars))
        .unwrap_or_default()
}

struct CredentialFieldDraft {
    key: String,
    kind: &'static str,
    label: String,
    placeholder: String,
    required: bool,
    secret: bool,
}

/// 从观察 URL 解析登录站点：只接受 http/https，拒绝 userinfo、空主机和
/// 无法解析的地址；`site` 是用于提交校验的来源，`displaySite` 面向界面显示。
/// 与凭证提交校验共用同一个 host 规范化器。
pub(crate) fn credential_site(raw_url: &str) -> Option<(String, String)> {
    crate::superbot::credential::canonical_origin(raw_url)
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| haystack.contains(needle))
}

fn unique_credential_key(base: &str, used: &mut HashSet<String>) -> String {
    let cleaned = sanitize_page_text(base.trim(), MAX_CREDENTIAL_FIELD_KEY_CHARS);
    let base = if cleaned.is_empty() {
        "field".to_string()
    } else {
        cleaned
    };
    if used.insert(base.clone()) {
        return base;
    }
    for suffix in 2..=99u32 {
        let suffix_text = format!("-{suffix}");
        let keep = MAX_CREDENTIAL_FIELD_KEY_CHARS.saturating_sub(suffix_text.chars().count());
        let prefix: String = base.chars().take(keep).collect();
        let candidate = format!("{prefix}{suffix_text}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    let fallback = format!("field-{}", used.len().saturating_add(1));
    used.insert(fallback.clone());
    fallback
}

fn credential_field_from_ref(entry: &RefEntry) -> Option<CredentialFieldDraft> {
    // Hidden/offscreen snapshot rows are not visible page state. SPA leftovers
    // and offscreen command/filter inputs must never become credential slots,
    // verification fields or login fill targets.
    if !entry.visible {
        return None;
    }
    let kind = entry.kind.to_ascii_lowercase();
    let tag = entry.tag.to_ascii_lowercase();
    let role = entry.role.to_ascii_lowercase();
    let password_kind = kind == "password";
    let input_like = password_kind
        || tag == "input"
        || tag == "textarea"
        || matches!(role.as_str(), "textbox" | "combobox" | "spinbutton");
    if !input_like {
        return None;
    }
    if !password_kind {
        if matches!(
            kind.as_str(),
            "hidden"
                | "submit"
                | "button"
                | "reset"
                | "image"
                | "checkbox"
                | "radio"
                | "file"
                | "range"
                | "color"
                | "search"
                | "date"
                | "datetime-local"
                | "month"
                | "week"
                | "time"
        ) {
            return None;
        }
        if matches!(role.as_str(), "searchbox" | "button" | "checkbox" | "radio") {
            return None;
        }
    }
    let label_source = sanitize_page_text(entry.name.trim(), MAX_CREDENTIAL_FIELD_LABEL_CHARS)
        .trim()
        .to_string();
    let placeholder_source = sanitize_page_text(entry.text.trim(), MAX_CREDENTIAL_FIELD_PLACEHOLDER_CHARS)
        .trim()
        .to_string();
    let haystack = format!("{} {} {}", entry.name, entry.text, kind).to_lowercase();
    let optional = contains_any(&haystack, &["optional", "可选", "选填"]);
    let (base_key, field_kind, default_label, secret) = if password_kind
        || contains_any(&haystack, &["password", "passwd", "密码"])
    {
        ("password", "password", "密码", true)
    } else if kind == "email" || contains_any(&haystack, &["email", "e-mail", "邮箱", "邮件"]) {
        ("email", "email", "邮箱", false)
    } else if kind == "tel"
        || contains_any(&haystack, &["phone", "mobile", "手机", "电话", "telephone", "tel:"])
    {
        ("phone", "tel", "手机号", false)
    } else if contains_any(
        &haystack,
        &[
            "otp",
            "one-time",
            "one time",
            "2fa",
            "two-factor",
            "two factor",
            "verification",
            "验证码",
            "动态码",
            "校验码",
        ],
    ) {
        ("otp", "otp", "验证码", false)
    } else if contains_any(&haystack, &["code", "pin"]) {
        ("code", "code", "验证码", false)
    } else if contains_any(&haystack, &["username", "user name", "用户名"]) {
        ("username", "username", "用户名", false)
    } else if contains_any(&haystack, &["account", "账号", "帐号", "账户"]) {
        ("account", "account", "账号", false)
    } else {
        ("field", "text", "输入内容", false)
    };
    if field_kind == "text" && label_source.is_empty() && placeholder_source.is_empty() {
        // 没有标签的普通文本框不猜测含义；密码框始终保留，最终至少回退密码栏。
        return None;
    }
    let label = if !label_source.is_empty() {
        label_source
    } else if !placeholder_source.is_empty() {
        placeholder_source.clone()
    } else {
        default_label.to_string()
    };
    let placeholder = if placeholder_source == label {
        String::new()
    } else {
        placeholder_source
    };
    Some(CredentialFieldDraft {
        key: base_key.to_string(),
        kind: field_kind,
        label,
        placeholder,
        required: secret || !optional,
        secret,
    })
}

/// 宿主结构性判定：该可见引用是否是可作为登录账号/密码字段的输入控件（不含
/// 验证码/普通备注字段），供模型驱动的 login press Enter 结构校验复用。
pub(crate) fn is_login_input_ref(entry: &RefEntry) -> bool {
    credential_field_from_ref(entry).is_some_and(|draft| {
        matches!(draft.kind, "password" | "email" | "tel" | "username" | "account")
    })
}

impl Observation {
    fn set_flags(&mut self) {
        // Only visible snapshot refs count: SPA pages routinely leave the
        // previous login view hidden in the DOM after an in-page login, and a
        // hidden password/captcha field is not a page the user must take over.
        self.has_password = self.refs.iter().any(|entry| {
            entry.visible
                && (entry.kind.eq_ignore_ascii_case("password")
                    || (entry.tag.eq_ignore_ascii_case("input")
                        && (entry.name.to_lowercase().contains("密码")
                            || entry.name.to_lowercase().contains("password")
                            || entry.text.to_lowercase().contains("密码")
                            || entry.text.to_lowercase().contains("password"))))
        });
        self.has_captcha = self.refs.iter().any(|entry| {
            entry.visible
                && (contains_captcha_keyword(&entry.name)
                    || contains_captcha_keyword(&entry.text))
        });
    }

    fn from_snapshot_items(&mut self, items: &[Value], limits: &Limits) {
        let max_refs = limits.max_refs.max(1);
        let mut refs = Vec::new();
        for item in items {
            if refs.len() >= max_refs {
                break;
            }
            let id = string_at(item, "ref", 24);
            if id.is_empty() {
                continue;
            }
            refs.push(RefEntry {
                id,
                tag: string_at(item, "tag", 20),
                role: string_at(item, "role", 30),
                name: string_at(item, "name", 80),
                text: string_at(item, "text", 160),
                kind: string_at(item, "type", 24),
                checked: item.get("checked").and_then(Value::as_bool).unwrap_or(false),
                selected: item.get("selected").and_then(Value::as_bool).unwrap_or(false),
                selected_text: string_at(item, "selectedText", 60),
                disabled: item.get("disabled").and_then(Value::as_bool).unwrap_or(false),
                // Fail closed: a row without a visibility flag is counted as
                // visible so older/partial snapshot rows keep handing off.
                visible: item.get("visible").and_then(Value::as_bool).unwrap_or(true),
            });
        }
        self.refs = refs;
        self.set_flags();
    }

    fn from_post_state(&mut self, post_state: &Value) {
        self.url = string_at(post_state, "url", 512);
        self.title = string_at(post_state, "title", 160);
        self.document_id = string_at(post_state, "documentId", 64);
        self.snapshot_id = match post_state.get("snapshotId") {
            Some(Value::String(text)) => sanitize_page_text(text, 32),
            Some(Value::Number(number)) => sanitize_page_text(&number.to_string(), 32),
            _ => String::new(),
        };
        self.focused = match post_state.get("focused") {
            Some(Value::Object(object)) => {
                let tag = string_at(&Value::Object(object.clone()), "tag", 16);
                let role = string_at(&Value::Object(object.clone()), "role", 20);
                let name = string_at(&Value::Object(object.clone()), "name", 60);
                let reference = string_at(&Value::Object(object.clone()), "ref", 20);
                let parts: Vec<String> = [tag, role, name, reference]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect();
                sanitize_page_text(&parts.join(" "), 120)
            }
            Some(Value::String(text)) => sanitize_page_text(text, 120),
            _ => String::new(),
        };
        self.text_summary = string_at(post_state, "textSummary", 400);
    }

    /// 从一次 bridge 成功/失败响应构造观察。
    pub(crate) fn from_reply(reply: &Value, limits: &Limits) -> Self {
        let mut observation = Self::default();
        if let Some(post_state) = reply.get("post_state").filter(|value| value.is_object()) {
            observation.from_post_state(post_state);
        }
        if let Some(Value::Array(items)) = reply.get("value") {
            observation.from_snapshot_items(items, limits);
        } else if let Some(Value::String(text)) = reply.get("value") {
            observation.text_summary = sanitize_page_text(text, 400);
        }
        observation
    }

    /// 用最新响应更新观察；快照响应会重置 refs，其余保持 refs 但刷新状态。
    pub(super) fn apply_reply(&mut self, reply: &Value, limits: &Limits) {
        if let Some(post_state) = reply.get("post_state").filter(|value| value.is_object()) {
            self.from_post_state(post_state);
        }
        if let Some(Value::Array(items)) = reply.get("value") {
            self.from_snapshot_items(items, limits);
        } else if let Some(Value::String(text)) = reply.get("value") {
            self.text_summary = sanitize_page_text(text, 400);
        }
    }

    pub(super) fn requires_handoff(&self) -> Option<String> {
        super::plan::observation_handoff_reason(self)
    }

    pub(super) fn summary_line(&self) -> String {
        let title = if self.title.is_empty() {
            self.url.as_str()
        } else {
            self.title.as_str()
        };
        let mut line = sanitize_page_text(title, 160);
        if !self.text_summary.is_empty() {
            line.push_str(" · ");
            line.push_str(&sanitize_page_text(&self.text_summary, 400));
        }
        line.chars().take(160).collect()
    }

    pub(super) fn fingerprint(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.url.hash(&mut hasher);
        self.title.hash(&mut hasher);
        self.focused.hash(&mut hasher);
        self.text_summary.hash(&mut hasher);
        for entry in &self.refs {
            entry.id.hash(&mut hasher);
            entry.tag.hash(&mut hasher);
            entry.role.hash(&mut hasher);
            entry.name.hash(&mut hasher);
            entry.text.hash(&mut hasher);
            entry.kind.hash(&mut hasher);
            entry.checked.hash(&mut hasher);
            entry.selected.hash(&mut hasher);
            entry.selected_text.hash(&mut hasher);
            entry.disabled.hash(&mut hasher);
            entry.visible.hash(&mut hasher);
        }
        self.has_password.hash(&mut hasher);
        self.has_captcha.hash(&mut hasher);
        self.document_id.hash(&mut hasher);
        self.snapshot_id.hash(&mut hasher);
        hasher.finish()
    }

    /// Host-side guard for dedicated page actions; only present when both the
    /// document and snapshot identities were reported by the page runtime.
    pub(crate) fn page_guard(&self) -> Option<PageGuard> {
        if self.document_id.is_empty() || self.snapshot_id.is_empty() {
            return None;
        }
        Some(PageGuard {
            document_id: self.document_id.clone(),
            snapshot_id: self.snapshot_id.clone(),
        })
    }

    /// 确定性的字段槽映射：凭证请求构造与宿主自动填写共用同一算法与顺序，
    /// 返回每个请求字段对应的当前观察引用（绝不含输入值）。
    pub(super) fn credential_field_slots(&self) -> Vec<CredentialFieldSlot> {
        let mut fields: Vec<CredentialFieldSlot> = Vec::new();
        let mut used_keys: HashSet<String> = HashSet::new();
        for entry in &self.refs {
            if !entry.visible {
                continue;
            }
            if fields.len() >= MAX_CREDENTIAL_FIELDS {
                break;
            }
            let Some(draft) = credential_field_from_ref(entry) else {
                continue;
            };
            let key = unique_credential_key(&draft.key, &mut used_keys);
            fields.push(CredentialFieldSlot {
                key,
                field_type: draft.kind,
                label: draft.label,
                placeholder: draft.placeholder,
                required: draft.required,
                secret: draft.secret,
                ref_id: Some(entry.id.clone()),
            });
        }
        if fields.is_empty() {
            // 页面没有可用的输入框标签：退回最常见的账号/邮箱 + 密码两栏。
            fields.push(CredentialFieldSlot {
                key: "account".to_string(),
                field_type: "account",
                label: "邮箱或账号".to_string(),
                placeholder: String::new(),
                required: true,
                secret: false,
                ref_id: None,
            });
            fields.push(CredentialFieldSlot {
                key: "password".to_string(),
                field_type: "password",
                label: "密码".to_string(),
                placeholder: String::new(),
                required: true,
                secret: true,
                ref_id: None,
            });
        } else if !fields.iter().any(|field| field.secret) {
            if fields.len() >= MAX_CREDENTIAL_FIELDS {
                fields.truncate(MAX_CREDENTIAL_FIELDS - 1);
            }
            let key = unique_credential_key("password", &mut used_keys);
            fields.push(CredentialFieldSlot {
                key,
                field_type: "password",
                label: "密码".to_string(),
                placeholder: String::new(),
                required: true,
                secret: true,
                ref_id: None,
            });
        }
        fields.truncate(MAX_CREDENTIAL_FIELDS);
        fields
    }

    /// 观察中是否存在可见的验证码/二次验证类输入字段（宿主自动登录资格判定）。
    pub(crate) fn has_verification_field(&self) -> bool {
        self.refs
            .iter()
            .filter(|entry| entry.visible)
            .any(|entry| {
                credential_field_from_ref(entry).is_some_and(|draft| {
                    matches!(draft.kind, "otp" | "code")
                })
            })
    }

    /// 确定性的登录凭证请求构造器：只在观察同时带密码输入框且页面地址是
    /// 合法 http/https 来源时生成；字段只来自观察到的输入框元数据（标签、
    /// 占位提示），绝不读取或携带输入框的当前值。
    pub(super) fn credential_request(
        &self,
        request_id: &str,
        created_at: i64,
    ) -> Option<Value> {
        if !self.has_password {
            return None;
        }
        let (site, display_site) = credential_site(&self.url)?;
        let fields = self
            .credential_field_slots()
            .into_iter()
            .map(|slot| {
                json!({
                    "key": slot.key,
                    "type": slot.field_type,
                    "label": slot.label,
                    "placeholder": slot.placeholder,
                    "required": slot.required,
                    "secret": slot.secret,
                })
            })
            .collect::<Vec<_>>();
        Some(json!({
            "kind": "credential_request",
            "requestId": sanitize_page_text(request_id.trim(), 120),
            "site": site,
            "displaySite": display_site,
            "fields": fields,
            "createdAt": created_at,
            "resolvedAt": null,
        }))
    }

    /// 供模型提示使用的紧凑 JSON，带长度上限且字段均已净化。
    pub(super) fn compact_json(&self, max_chars: usize) -> String {
        let max_chars = max_chars.max(160);
        let mut refs = self.refs.clone();
        let mut text_summary = self.text_summary.clone();
        loop {
            // Re-sanitize every field here as defense in depth: even an
            // observation built or updated outside `from_reply` can never
            // escape the untrusted page fence or inject control characters.
            let value = json!({
                "source": "untrusted_page_data",
                "url": sanitize_page_text(&self.url, 512),
                "title": sanitize_page_text(&self.title, 160),
                "focused": sanitize_page_text(&self.focused, 120),
                "textSummary": sanitize_page_text(&text_summary, 400),
                "passwordField": self.has_password,
                "captcha": self.has_captcha,
                "refs": refs.iter().map(compact_ref_json).collect::<Vec<_>>(),
            });
            let text = value.to_string();
            if text.chars().count() <= max_chars {
                return text;
            }
            if !refs.is_empty() {
                refs.pop();
                continue;
            }
            if text_summary.chars().count() > 40 {
                let keep = text_summary.chars().count() / 2;
                text_summary = text_summary.chars().take(keep).collect();
                continue;
            }
            let minimal = json!({
                "source": "untrusted_page_data",
                "url": sanitize_page_text(&self.url, 200),
                "title": sanitize_page_text(&self.title, 80),
                "truncated": true,
            });
            let mut text = minimal.to_string();
            if text.chars().count() > max_chars {
                text = text.chars().take(max_chars).collect();
            }
            return text;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn login_observation(url: &str, refs: Vec<RefEntry>) -> Observation {
        let mut observation = Observation {
            url: url.to_string(),
            title: "登录".to_string(),
            text_summary: "页面正文".to_string(),
            refs,
            ..Default::default()
        };
        observation.set_flags();
        observation
    }

    fn keys(request: &Value) -> Vec<String> {
        request["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|field| field["key"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn email_and_password_login_builds_a_bounded_site_bound_request() {
        let observation = login_observation(
            "https://Accounts.Example.test:443/signin?next=%2Fhome",
            vec![
                entry("@1", "input", "textbox", "邮箱", "", "email"),
                entry("@2", "input", "textbox", "密码", "输入密码", "password"),
            ],
        );
        assert!(observation.has_password);
        let request = observation
            .credential_request("cred-1", 1_700_000_000_000)
            .expect("request");
        assert_eq!(request["kind"], json!("credential_request"));
        assert_eq!(request["requestId"], json!("cred-1"));
        assert_eq!(request["site"], json!("https://accounts.example.test"));
        assert_eq!(request["displaySite"], json!("accounts.example.test"));
        assert_eq!(request["createdAt"], json!(1_700_000_000_000i64));
        assert_eq!(request["resolvedAt"], Value::Null);
        let fields = request["fields"].as_array().unwrap();
        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0]["key"], json!("email"));
        assert_eq!(fields[0]["type"], json!("email"));
        assert_eq!(fields[0]["label"], json!("邮箱"));
        assert_eq!(fields[0]["placeholder"], json!(""));
        assert_eq!(fields[0]["required"], json!(true));
        assert_eq!(fields[0]["secret"], json!(false));
        assert_eq!(fields[1]["key"], json!("password"));
        assert_eq!(fields[1]["type"], json!("password"));
        assert_eq!(fields[1]["label"], json!("密码"));
        assert_eq!(fields[1]["placeholder"], json!("输入密码"));
        assert_eq!(fields[1]["required"], json!(true));
        assert_eq!(fields[1]["secret"], json!(true));
        // No field ever carries a value, and the page body never enters the request.
        assert!(request.to_string().find("value").is_none());
        assert!(!request.to_string().contains("页面正文"));
    }

    #[test]
    fn phone_password_and_otp_login_maps_each_field_type() {
        let observation = login_observation(
            "https://login.example.test/",
            vec![
                entry("@1", "input", "textbox", "手机号", "", "tel"),
                entry("@2", "input", "textbox", "密码", "", "password"),
                entry("@3", "input", "textbox", "短信验证码", "", "text"),
            ],
        );
        let request = observation.credential_request("cred-1", 1).expect("request");
        assert_eq!(keys(&request), vec!["phone", "password", "otp"]);
        let fields = request["fields"].as_array().unwrap();
        assert_eq!(fields[0]["type"], json!("tel"));
        assert_eq!(fields[0]["label"], json!("手机号"));
        assert_eq!(fields[1]["type"], json!("password"));
        assert_eq!(fields[1]["secret"], json!(true));
        assert_eq!(fields[2]["type"], json!("otp"));
        assert_eq!(fields[2]["label"], json!("短信验证码"));
        assert_eq!(fields[2]["required"], json!(true));
    }

    #[test]
    fn password_only_login_keeps_only_password_and_blank_refs_fall_back() {
        let password_only = login_observation(
            "https://accounts.example.test/login",
            vec![entry("@1", "input", "textbox", "密码", "", "password")],
        );
        let request = password_only
            .credential_request("cred-1", 1)
            .expect("request");
        assert_eq!(keys(&request), vec!["password"]);

        let mut fallback = login_observation("https://accounts.example.test/login", vec![]);
        fallback.has_password = true;
        let request = fallback.credential_request("cred-1", 1).expect("fallback");
        assert_eq!(keys(&request), vec!["account", "password"]);
        assert_eq!(request["fields"][0]["label"], json!("邮箱或账号"));
        assert_eq!(request["fields"][1]["secret"], json!(true));
    }

    #[test]
    fn invalid_urls_and_non_login_observations_fail_closed() {
        for url in [
            "",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "https://",
            "http://",
            "not a url",
            "https://user:pass@accounts.example.test/",
        ] {
            let observation = login_observation(
                url,
                vec![entry("@1", "input", "textbox", "密码", "", "password")],
            );
            assert!(
                observation.credential_request("cred-1", 1).is_none(),
                "url {url:?} must fail closed"
            );
        }
        let normal = login_observation(
            "https://example.test/page",
            vec![entry("@1", "button", "button", "查看详情", "查看", "button")],
        );
        assert!(!normal.has_password);
        assert!(normal.credential_request("cred-1", 1).is_none());
    }

    #[test]
    fn field_keys_are_deduped_bounded_and_text_is_sanitized() {
        let mut refs = Vec::new();
        for index in 0..6 {
            refs.push(entry(
                &format!("@{index}"),
                "input",
                "textbox",
                &format!("备注{index}<script>"),
                "",
                "text",
            ));
        }
        refs.push(entry("@9", "input", "textbox", "密码", "", "password"));
        let observation = login_observation("https://accounts.example.test/login", refs);
        let request = observation.credential_request("cred-1", 1).expect("request");
        let fields = request["fields"].as_array().unwrap();
        assert_eq!(fields.len(), MAX_CREDENTIAL_FIELDS);
        let mut unique: HashSet<String> = HashSet::new();
        for field in fields {
            let key = field["key"].as_str().unwrap();
            assert!(unique.insert(key.to_string()), "duplicate key {key}");
            assert!(key.chars().count() <= MAX_CREDENTIAL_FIELD_KEY_CHARS);
            assert!(
                !field["label"].as_str().unwrap().contains('<'),
                "label must be sanitized: {field}"
            );
        }
        assert_eq!(fields[0]["key"], json!("field"));
        assert_eq!(fields[1]["key"], json!("field-2"));
        assert_eq!(fields[5]["key"], json!("password"));
        assert_eq!(fields[5]["type"], json!("password"));
        assert_eq!(fields[5]["secret"], json!(true));
    }

    #[test]
    fn snapshot_rows_carry_bounded_checked_and_selected_state_metadata() {
        let mut observation = Observation::from_reply(
            &json!({
                "ok": true,
                "post_state": {
                    "url": "https://example.test/form",
                    "title": "表单",
                    "textSummary": "表单文本",
                    "documentId": "doc-1",
                    "snapshotId": 2
                },
                "value": [
                    {"ref":"@1","tag":"input","role":"checkbox","name":"同意","text":"","type":"checkbox","checked":true,"selected":false,"selectedText":""},
                    {"ref":"@2","tag":"input","role":"radio","name":"单选","text":"","type":"radio","checked":false,"selected":false,"selectedText":""},
                    {"ref":"@3","tag":"button","role":"switch","name":"通知","text":"开","type":"","checked":true,"selected":false,"selectedText":""},
                    {"ref":"@4","tag":"select","role":"combobox","name":"分类","text":"","type":"","checked":false,"selected":false,"selectedText":"硬件 <script>"},
                    {"ref":"@5","tag":"option","role":"option","name":"软件","text":"软件","type":"","checked":false,"selected":true,"selectedText":""},
                    {"ref":"@6","tag":"input","role":"textbox","name":"姓名","text":"","type":"text","checked":true,"selected":false,"selectedText":"","disabled":true}
                ]
            }),
            &Limits::default(),
        );
        assert_eq!(observation.refs.len(), 6);
        assert!(observation.refs[0].checked && !observation.refs[1].checked);
        assert!(observation.refs[2].checked);
        assert_eq!(observation.refs[3].selected_text, "硬件 ‹script›");
        assert!(observation.refs[4].selected);
        assert!(observation.refs[5].checked, "raw snapshot metadata is preserved for host tests");
        assert!(observation.refs[5].disabled, "raw disabled metadata is preserved for structural guards");
        assert!(!observation.refs[0].disabled);

        let compact = observation.compact_json(4096);
        let parsed: Value = serde_json::from_str(&compact).expect("compact json");
        let refs = parsed["refs"].as_array().expect("refs");
        assert_eq!(refs[0]["checked"], json!(true));
        assert_eq!(refs[1]["checked"], json!(false));
        assert_eq!(refs[2]["checked"], json!(true));
        assert_eq!(refs[3]["selectedOption"], json!("硬件 ‹script›"));
        assert!(refs[3].get("checked").is_none(), "select is not checkable");
        assert_eq!(refs[4]["selected"], json!(true));
        assert!(refs[4].get("checked").is_none(), "option has selected, not checked");
        assert!(
            refs[5].get("checked").is_none(),
            "plain text input must not expose checked metadata"
        );
        assert!(refs[5].get("selectedOption").is_none());
        assert_eq!(refs[5]["disabled"], json!(true));
        assert!(refs[0].get("disabled").is_none(), "enabled controls omit disabled metadata");

        // Old snapshot payloads without the new keys default safely.
        let legacy = Observation::from_reply(
            &json!({"ok":true,"value":[{"ref":"@1","tag":"input","role":"checkbox","name":"旧","text":"","type":"checkbox"}]}),
            &Limits::default(),
        );
        assert!(!legacy.refs[0].checked && !legacy.refs[0].selected);
        assert!(legacy.refs[0].selected_text.is_empty());
        assert!(!legacy.refs[0].disabled);

        // State metadata participates in the observation fingerprint.
        let before = observation.fingerprint();
        observation.refs[0].checked = false;
        assert_ne!(before, observation.fingerprint());
        let before_disabled = observation.fingerprint();
        observation.refs[0].disabled = true;
        assert_ne!(before_disabled, observation.fingerprint());
    }

    #[test]
    fn hidden_login_form_left_in_spa_dom_is_not_a_sensitive_login_observation() {
        // After an in-page hash-route login an SPA can keep the previous login
        // view hidden (display:none) in the DOM; the runtime snapshot still
        // lists those interactive inputs with `visible:false`, alongside the
        // visible dashboard controls.
        let dashboard_with_hidden_login = json!({
            "ok": true,
            "post_state": {
                "url": "http://127.0.0.1:56683/login?next=/logs#/logs",
                "title": "Synthetic Log Hub",
                "textSummary": "结果代码：ILOG-7421 加载更多",
                "documentId": "doc-1",
                "snapshotId": 7
            },
            "value": [
                {"ref":"@1","tag":"input","role":"textbox","name":"账号 / 手机号","text":"","type":"text","visible":false},
                {"ref":"@2","tag":"input","role":"textbox","name":"登录密码","text":"","type":"password","visible":false},
                {"ref":"@3","tag":"button","role":"button","name":"加载更多","text":"加载更多","type":"button","visible":true}
            ]
        });
        let mut observation = Observation::from_reply(&dashboard_with_hidden_login, &Limits::default());
        assert!(!observation.refs[0].visible);
        assert!(observation.refs[2].visible);
        assert!(
            !observation.has_password,
            "hidden login view is not a page the user must take over"
        );
        assert!(observation.requires_handoff().is_none());
        assert!(observation.credential_request("cred-1", 1).is_none());

        // Visibility participates in the observation fingerprint.
        let before_visible = observation.fingerprint();
        observation.refs[0].visible = true;
        assert_ne!(before_visible, observation.fingerprint());
        observation.refs[0].visible = false;

        // The same document shape with the password field visible still hands off.
        let mut visible_login = dashboard_with_hidden_login.clone();
        visible_login["value"][1]["visible"] = json!(true);
        visible_login["value"][2]["visible"] = json!(false);
        let observation = Observation::from_reply(&visible_login, &Limits::default());
        assert!(observation.has_password);
        assert!(observation.requires_handoff().is_some());

        // Rows without visibility metadata (older runtime) stay conservative.
        let legacy = Observation::from_reply(
            &json!({"ok":true,"value":[{"ref":"@1","tag":"input","role":"textbox","name":"登录密码","text":"","type":"password"}]}),
            &Limits::default(),
        );
        assert!(legacy.refs[0].visible);
        assert!(legacy.has_password);

        // A hidden captcha field is likewise not a visible verification page.
        let hidden_captcha = Observation::from_reply(
            &json!({"ok":true,"value":[{"ref":"@1","tag":"input","role":"textbox","name":"短信验证码","text":"","type":"text","visible":false}]}),
            &Limits::default(),
        );
        assert!(!hidden_captcha.has_captcha);
    }

    #[test]
    fn hidden_command_and_filter_snapshot_inputs_do_not_become_credential_fields() {
        // Real login pages can keep hidden/offscreen command/filter inputs in
        // the DOM; the runtime reports them with `visible:false`. They must
        // never enter credential field planning, verification detection or
        // login-input structural checks.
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
        let slots = observation.credential_field_slots();
        assert_eq!(
            slots.iter().map(|slot| slot.key.as_str()).collect::<Vec<_>>(),
            vec!["phone", "password"],
            "hidden command/filter/password/otp inputs must not add slots"
        );
        assert_eq!(slots[0].field_type, "tel");
        assert_eq!(slots[0].label, "账号 / 手机号");
        assert_eq!(slots[0].ref_id.as_deref(), Some("@1"));
        assert_eq!(slots[1].field_type, "password");
        assert_eq!(slots[1].label, "登录密码");
        assert_eq!(slots[1].ref_id.as_deref(), Some("@2"));
        assert!(slots[1].secret && slots[1].required);
        let visible_refs = slots
            .iter()
            .filter_map(|slot| slot.ref_id.as_deref())
            .collect::<Vec<_>>();
        assert_eq!(visible_refs, vec!["@1", "@2"]);

        let request = observation
            .credential_request("cred-1", 1_700_000_000_000)
            .expect("credential request");
        let fields = request["fields"].as_array().expect("fields");
        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0]["key"], json!("phone"));
        assert_eq!(fields[0]["type"], json!("tel"));
        assert_eq!(fields[0]["label"], json!("账号 / 手机号"));
        assert_eq!(fields[1]["key"], json!("password"));
        assert_eq!(fields[1]["type"], json!("password"));
        assert_eq!(fields[1]["label"], json!("登录密码"));
        let serialized = request.to_string();
        assert!(!serialized.contains("command"));
        assert!(!serialized.contains("filter"));
        assert!(!serialized.contains("field-2"));

        assert!(
            !observation.has_verification_field(),
            "hidden OTP field must not trigger verification detection"
        );
        for hidden in &observation.refs[3..] {
            assert!(!hidden.visible);
            assert!(
                !is_login_input_ref(hidden),
                "hidden ref {} must not be a login input",
                hidden.id
            );
        }
        assert!(is_login_input_ref(&observation.refs[0]));
        assert!(is_login_input_ref(&observation.refs[1]));
        assert!(
            !is_login_input_ref(&observation.refs[2]),
            "submit button is not a login input"
        );
    }
}
