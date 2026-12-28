//! Login credential requests: host-side sanitizing, submission validation and
//! safe credential naming.
//!
//! The browser sub-agent only ever describes *what* the login page asked for
//! (site, field keys/types/labels). Values arrive later from the trusted local
//! UI through `superbot_submit_credential`, are validated against the stored
//! request and are encrypted by the catalog's existing credential store. No
//! plaintext value is logged, returned, or kept in `superbot/state.json`.

use std::collections::{BTreeMap, HashSet};

use serde_json::{Map, Value, json};
use url::Url;

/// Upper bounds shared with the browser builder and the modal.
pub(crate) const MAX_CREDENTIAL_FIELDS: usize = 6;
pub(crate) const MAX_REQUEST_ID_CHARS: usize = 120;
pub(crate) const MAX_SITE_CHARS: usize = 200;
pub(crate) const MAX_FIELD_KEY_CHARS: usize = 32;
const MAX_FIELD_LABEL_CHARS: usize = 80;
const MAX_FIELD_PLACEHOLDER_CHARS: usize = 80;
const MAX_OPTIONAL_TEXT_CHARS: usize = 80;
pub(crate) const MAX_VALUE_CHARS: usize = 4096;
pub(crate) const MAX_TOTAL_VALUE_CHARS: usize = 16_384;
const MAX_CREDENTIAL_NAME_CHARS: usize = 240;

fn clean_text(raw: &str, max_chars: usize) -> Option<String> {
    let collapsed = raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>();
    let trimmed = collapsed.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.is_empty() {
        return None;
    }
    let mut shortened: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    if trimmed.chars().count() > max_chars {
        shortened.push('…');
    }
    Some(shortened)
}

fn field_type_allowed(raw: &str) -> bool {
    matches!(
        raw,
        "password" | "account" | "email" | "username" | "tel" | "otp" | "code" | "text"
    )
}

pub(crate) fn field_key_allowed(raw: &str) -> bool {
    !raw.is_empty()
        && raw.chars().count() <= MAX_FIELD_KEY_CHARS
        && raw
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

/// Canonical http/https origin for any URL (path, query and fragment allowed).
/// The single canonicalizer shared by credential requests, browser
/// observation and initial-message inline credential extraction.
pub(crate) fn canonical_origin(raw_url: &str) -> Option<(String, String)> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    let host = parsed.host_str()?.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let site = parsed.origin().ascii_serialization();
    if site.is_empty() || site.chars().count() > MAX_SITE_CHARS {
        return None;
    }
    let display_site = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    };
    Some((site, display_site))
}

/// Canonical http/https site used for submission matching and display.
/// Unlike [`canonical_origin`] the input must already be the exact origin.
fn canonical_site(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    let (site, display_site) = canonical_origin(trimmed)?;
    if site != trimmed {
        return None;
    }
    Some((site, display_site))
}

fn sanitize_field(value: &Value) -> Option<Value> {
    let obj = value.as_object()?;
    let raw_key = obj.get("key")?.as_str()?.trim();
    if !field_key_allowed(raw_key) {
        return None;
    }
    let raw_type = obj.get("type")?.as_str()?.trim();
    if !field_type_allowed(raw_type) {
        return None;
    }
    let label = clean_text(obj.get("label")?.as_str()?, MAX_FIELD_LABEL_CHARS)?;
    let placeholder = match obj.get("placeholder") {
        Some(Value::String(text)) => clean_text(text, MAX_FIELD_PLACEHOLDER_CHARS).unwrap_or_default(),
        Some(Value::Null) | None => String::new(),
        Some(_) => return None,
    };
    let required = obj.get("required")?.as_bool()?;
    let secret = obj.get("secret")?.as_bool()?;
    Some(json!({
        "key": raw_key,
        "type": raw_type,
        "label": label,
        "placeholder": placeholder,
        "required": required || raw_type == "password",
        "secret": secret || raw_type == "password",
    }))
}

fn sanitize_fields(value: &Value) -> Option<Vec<Value>> {
    let items = value.as_array()?;
    if items.is_empty() || items.len() > MAX_CREDENTIAL_FIELDS {
        return None;
    }
    let mut keys = HashSet::new();
    let mut fields = Vec::with_capacity(items.len());
    for item in items {
        let field = sanitize_field(item)?;
        let key = field.get("key")?.as_str()?.to_string();
        if !keys.insert(key) {
            return None;
        }
        fields.push(field);
    }
    Some(fields)
}

fn sanitize_saved_fields(value: Option<&Value>, fields: &[Value]) -> Option<Vec<String>> {
    let Some(value) = value else {
        return Some(Vec::new());
    };
    let items = value.as_array()?;
    if items.len() > fields.len() {
        return None;
    }
    let allowed: HashSet<&str> = fields
        .iter()
        .filter_map(|field| field.get("key").and_then(Value::as_str))
        .collect();
    let mut seen = HashSet::new();
    let mut saved = Vec::with_capacity(items.len());
    for item in items {
        let key = item.as_str()?;
        if !allowed.contains(key) || !seen.insert(key.to_string()) {
            return None;
        }
        saved.push(key.to_string());
    }
    Some(saved)
}

fn build_attachment(
    obj: &Map<String, Value>,
    request_id: &str,
    created_at: i64,
    preserve_resolution: bool,
) -> Option<Value> {
    if obj.get("kind").and_then(Value::as_str) != Some("credential_request") {
        return None;
    }
    if request_id.is_empty() || request_id.chars().count() > MAX_REQUEST_ID_CHARS {
        return None;
    }
    let (site, display_site) = canonical_site(obj.get("site")?.as_str()?)?;
    let fields = sanitize_fields(obj.get("fields")?)?;
    let mut out = Map::new();
    out.insert("kind".to_string(), json!("credential_request"));
    out.insert("requestId".to_string(), json!(request_id));
    out.insert("site".to_string(), json!(site));
    out.insert("displaySite".to_string(), json!(display_site));
    for key in ["title", "actionLabel"] {
        if let Some(raw) = obj.get(key).and_then(Value::as_str)
            && let Some(clean) = clean_text(raw, MAX_OPTIONAL_TEXT_CHARS)
        {
            out.insert(key.to_string(), json!(clean));
        }
    }
    out.insert("fields".to_string(), Value::Array(fields.clone()));
    out.insert("createdAt".to_string(), json!(created_at));
    if preserve_resolution {
        let resolved_at = match obj.get("resolvedAt") {
            Some(Value::Null) | None => None,
            Some(Value::Number(number)) => {
                let value = number.as_i64()?;
                if value < 0 {
                    return None;
                }
                Some(value)
            }
            Some(_) => return None,
        };
        out.insert(
            "resolvedAt".to_string(),
            resolved_at.map_or(Value::Null, |value| json!(value)),
        );
        if let Some(resolved_at) = resolved_at {
            let saved_at = match obj.get("savedAt") {
                Some(Value::Number(number)) => {
                    let value = number.as_i64()?;
                    if value < 0 {
                        return None;
                    }
                    value
                }
                _ => resolved_at,
            };
            let saved_fields = sanitize_saved_fields(obj.get("savedFields"), &fields)?;
            out.insert("savedAt".to_string(), json!(saved_at));
            out.insert("savedFields".to_string(), json!(saved_fields));
        }
    } else {
        out.insert("resolvedAt".to_string(), Value::Null);
    }
    Some(Value::Object(out))
}

/// Sanitize one browser-handoff `credentialRequest` into a bounded task
/// attachment. `requestId` is host-stable (`cred-<taskId>`), the resolved
/// state is always fresh (`resolvedAt: null`), unknown keys/values are dropped
/// and malformed requests yield `None` (fail closed).
pub(crate) fn sanitize_runner_request(value: &Value, task_id: &str, now: i64) -> Option<Value> {
    let obj = value.as_object()?;
    let request_id = format!("cred-{task_id}");
    build_attachment(obj, &request_id, now, false)
}

/// Task id prefix for collaborative missing-credential cards. Embedding the
/// machine auth request id in the task id keeps the requestId/session mapping
/// deterministic and recoverable after a restart without a new state file.
pub(crate) const COLLAB_CREDENTIAL_TASK_PREFIX: &str = "card-";

/// Builds the deterministic task id for one collaborative auth request id.
/// Fails closed when the request id is not a valid protocol identifier or the
/// persisted `cred-<taskId>` attachment id would exceed the stored bound.
pub(crate) fn collaborative_task_id(request_id: &str) -> Option<String> {
    if !anvil_browser_session::is_valid_id(request_id) {
        return None;
    }
    let task_id = format!("{COLLAB_CREDENTIAL_TASK_PREFIX}{request_id}");
    if format!("cred-{task_id}").chars().count() > MAX_REQUEST_ID_CHARS {
        return None;
    }
    Some(task_id)
}

/// Recovers the machine auth request id from a collaborative card task id.
pub(crate) fn collaborative_request_id(task_id: &str) -> Option<&str> {
    let request_id = task_id.strip_prefix(COLLAB_CREDENTIAL_TASK_PREFIX)?;
    anvil_browser_session::is_valid_id(request_id).then_some(request_id)
}

/// Sanitize value-free collaborative missing-credential metadata into a fresh
/// credential request attachment using the existing `cred-<taskId>` contract.
/// `fields` carries only field metadata objects (no values); malformed, empty,
/// oversized or value-bearing fields are dropped/fail closed by the shared
/// sanitizer.
pub(crate) fn sanitize_collaborative_request(
    origin: &str,
    fields: &[Value],
    task_id: &str,
    now: i64,
) -> Option<Value> {
    let (site, _display_site) = canonical_origin(origin)?;
    let mut prepared = Vec::with_capacity(fields.len());
    for field in fields {
        let obj = field.as_object()?;
        let mut copy = obj.clone();
        let secret = obj.get("secret").and_then(Value::as_bool).unwrap_or(false)
            || obj.get("type").and_then(Value::as_str) == Some("password");
        if secret {
            // Secret fields never carry a hint/value from the operator metadata.
            copy.insert("placeholder".into(), Value::String(String::new()));
        } else if let Some(Value::String(hint)) = copy.get("placeholder") {
            let bounded = anvil_browser_session::redact_and_bound(hint, MAX_FIELD_PLACEHOLDER_CHARS);
            copy.insert("placeholder".into(), Value::String(bounded));
        }
        prepared.push(Value::Object(copy));
    }
    let raw = json!({
        "kind": "credential_request",
        "site": site,
        "fields": prepared,
    });
    sanitize_runner_request(&raw, task_id, now)
}

/// Re-validate a persisted credential attachment on load; the request id must
/// still belong to its owning task, and no value-bearing field is accepted.
pub(crate) fn sanitize_persisted_attachment(value: &Value, task_id: &str) -> Option<Value> {
    let obj = value.as_object()?;
    if obj.get("kind").and_then(Value::as_str) != Some("credential_request") {
        return None;
    }
    let expected = format!("cred-{task_id}");
    if obj.get("requestId").and_then(Value::as_str) != Some(expected.as_str()) {
        return None;
    }
    let created_at = obj.get("createdAt").and_then(Value::as_i64)?;
    if created_at < 0 {
        return None;
    }
    build_attachment(obj, &expected, created_at, true)
}

/// Parsed `superbot_submit_credential` request from the trusted UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CredentialSubmission {
    pub(crate) request_id: String,
    pub(crate) site: String,
    pub(crate) save: bool,
    pub(crate) values: BTreeMap<String, String>,
}

/// What the host encrypts and marks resolved after validation succeeds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ValidatedCredential {
    pub(crate) request_id: String,
    pub(crate) site: String,
    pub(crate) credential_name: String,
    pub(crate) payload: String,
    pub(crate) saved_fields: Vec<String>,
}

fn submission_error(detail: &str) -> String {
    format!("superbot: {detail}")
}

/// Parse and bound the trusted-UI submission. Unknown keys, non-string
/// values, oversized values and NUL bytes fail closed; `save` must be true.
pub(crate) fn parse_submission(value: &Value) -> Result<CredentialSubmission, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| submission_error("凭证提交必须是 JSON 对象"))?;
    for key in obj.keys() {
        if !matches!(key.as_str(), "requestId" | "site" | "values" | "save") {
            return Err(submission_error("凭证提交包含未知字段"));
        }
    }
    let request_id = obj
        .get("requestId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.chars().count() <= MAX_REQUEST_ID_CHARS)
        .filter(|value| !value.chars().any(char::is_control))
        .ok_or_else(|| submission_error("凭证请求编号无效"))?
        .to_string();
    let site = obj
        .get("site")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.chars().count() <= MAX_SITE_CHARS)
        .filter(|value| !value.chars().any(char::is_control))
        .ok_or_else(|| submission_error("凭证站点无效"))?
        .to_string();
    let save = obj
        .get("save")
        .and_then(Value::as_bool)
        .ok_or_else(|| submission_error("凭证提交缺少布尔字段 save"))?;
    if !save {
        return Err(submission_error(
            "未勾选保存到安全凭证存储，未写入任何凭据",
        ));
    }
    let raw_values = obj
        .get("values")
        .and_then(Value::as_object)
        .ok_or_else(|| submission_error("凭证提交缺少对象字段 values"))?;
    let mut values = BTreeMap::new();
    let mut total = 0usize;
    for (key, raw) in raw_values {
        if !field_key_allowed(key) {
            return Err(submission_error("凭证提交包含无效字段名"));
        }
        let text = raw
            .as_str()
            .ok_or_else(|| submission_error(&format!("字段 {key} 的值必须是字符串")))?;
        let chars = text.chars().count();
        if chars > MAX_VALUE_CHARS {
            return Err(submission_error(&format!("字段 {key} 超过长度上限")));
        }
        if text.contains('\0') {
            return Err(submission_error(&format!("字段 {key} 含无效字符")));
        }
        total = total.saturating_add(chars);
        if total > MAX_TOTAL_VALUE_CHARS {
            return Err(submission_error("凭证提交总长度超过上限"));
        }
        values.insert(key.clone(), text.to_string());
    }
    Ok(CredentialSubmission {
        request_id,
        site,
        save,
        values,
    })
}

fn credential_name_for(site: &str) -> Result<String, String> {
    let name = format!("superbot-login:{site}");
    if name.chars().count() > MAX_CREDENTIAL_NAME_CHARS {
        return Err(submission_error("凭证站点名称过长"));
    }
    Ok(name)
}

/// Validate a parsed submission against the stored credential request. Only
/// key names/labels appear in errors; no submitted value is ever echoed.
pub(crate) fn validate_for_request(
    attachment: &Value,
    submission: &CredentialSubmission,
    at: i64,
) -> Result<ValidatedCredential, String> {
    let request_id = attachment
        .get("requestId")
        .and_then(Value::as_str)
        .ok_or_else(|| submission_error("凭证请求已失效"))?;
    if request_id != submission.request_id {
        return Err(submission_error("凭证请求不存在或已失效"));
    }
    let site = attachment
        .get("site")
        .and_then(Value::as_str)
        .ok_or_else(|| submission_error("凭证请求缺少站点"))?;
    if site != submission.site {
        return Err(submission_error("站点与凭证请求不匹配"));
    }
    let fields = attachment
        .get("fields")
        .and_then(Value::as_array)
        .ok_or_else(|| submission_error("凭证请求字段无效"))?;
    let mut field_map: BTreeMap<&str, (&str, &str, bool)> = BTreeMap::new();
    for field in fields {
        let key = field
            .get("key")
            .and_then(Value::as_str)
            .ok_or_else(|| submission_error("凭证请求字段无效"))?;
        let kind = field
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| submission_error("凭证请求字段无效"))?;
        let label = field
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or(key);
        let required = field
            .get("required")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        field_map.insert(key, (kind, label, required));
    }
    for key in submission.values.keys() {
        if !field_map.contains_key(key.as_str()) {
            return Err(submission_error(&format!(
                "凭证提交包含请求之外的字段：{key}"
            )));
        }
    }
    let mut payload_fields: BTreeMap<String, String> = BTreeMap::new();
    let mut saved_fields: Vec<String> = Vec::new();
    for (key, (_kind, label, required)) in &field_map {
        let value = submission.values.get(*key).map(String::as_str).unwrap_or("");
        let empty = value.trim().is_empty();
        if *required && empty {
            return Err(submission_error(&format!("缺少必填字段：{label}")));
        }
        if !empty {
            payload_fields.insert((*key).to_string(), value.to_string());
            saved_fields.push((*key).to_string());
        }
    }
    if payload_fields.is_empty() {
        return Err(submission_error("凭证提交为空"));
    }
    let credential_name = credential_name_for(site)?;
    let payload = json!({
        "site": site,
        "requestId": request_id,
        "savedAt": at,
        "fields": payload_fields,
    })
    .to_string();
    Ok(ValidatedCredential {
        request_id: request_id.to_string(),
        site: site.to_string(),
        credential_name,
        payload,
        saved_fields,
    })
}
