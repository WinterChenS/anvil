//! DingTalk docs connector.
//!
//! Two things make DingTalk different from Notion:
//!
//! * the credential is an **enterprise app** (appKey/appSecret) exchanged for a
//!   two-hour access token, not a user token;
//! * almost every doc endpoint takes an `operatorId` — *whose* DingTalk
//!   identity is acting — and that person's own permissions decide what is
//!   visible. The doc OpenAPI wants a **unionId**; the bot channel stores a
//!   **staffId**, so staffId values are converted through the legacy contacts
//!   API and cached per `(appKey, raw)` for six hours.

use serde_json::{Value, json};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::http::{self, HttpRequest};
use super::{Config, ProbeOutcome};

const BASE: &str = "https://api.dingtalk.com";
const OAPI_BASE: &str = "https://oapi.dingtalk.com";
const UNION_ID_TTL: Duration = Duration::from_secs(6 * 3600);

/// One token per appKey, shared across probes and calls in this process.
fn token_cache() -> &'static Mutex<Vec<(String, String, Instant)>> {
    static CACHE: std::sync::OnceLock<Mutex<Vec<(String, String, Instant)>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

/// Legacy oapi token cache, used only for staffId → unionId conversion.
fn oapi_token_cache() -> &'static Mutex<Vec<(String, String, Instant)>> {
    static CACHE: std::sync::OnceLock<Mutex<Vec<(String, String, Instant)>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

#[derive(Clone)]
struct UnionCacheEntry {
    app_key: String,
    raw: String,
    union_id: String,
    expires: Instant,
}

fn union_cache() -> &'static Mutex<Vec<UnionCacheEntry>> {
    static CACHE: std::sync::OnceLock<Mutex<Vec<UnionCacheEntry>>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

/// Replace secrets/tokens that could otherwise leak from an HTTP error body.
fn sanitize(settings: &Config, tokens: &[&str], text: &str) -> String {
    let mut out = text.to_string();
    let mut sensitive: Vec<String> = vec![settings.get("appSecret")];
    for token in tokens {
        sensitive.push((*token).to_string());
    }
    for value in sensitive {
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        out = out.replace(value, "[REDACTED]");
        let encoded = encode(value);
        if encoded != value {
            out = out.replace(&encoded, "[REDACTED]");
        }
    }
    out
}

fn fetch_v1_access_token(settings: &Config) -> Result<String, String> {
    let app_key = settings.get("appKey");
    let app_secret = settings.get("appSecret");
    if app_key.is_empty() || app_secret.is_empty() {
        return Err(
            "缺少 AppKey / AppSecret（可在连接器留空，复用已启用的钉钉机器人渠道凭据）".to_string(),
        );
    }
    let cache = token_cache();
    if let Ok(guard) = cache.lock() {
        if let Some((_, token, _)) = guard.iter().find(|(key, _, expires)| {
            key == &app_key && *expires > Instant::now() + Duration::from_secs(30)
        }) {
            return Ok(token.clone());
        }
    }
    let body = json!({ "appKey": app_key, "appSecret": app_secret }).to_string();
    let response = http::send(
        &HttpRequest::new("POST", format!("{BASE}/v1.0/oauth2/accessToken"))
            .header("Content-Type", "application/json")
            .body(body)
            .timeout(20),
    )
    .map_err(|error| sanitize(settings, &[], &error))?;
    let value: Value = http::json_body(&response, "获取钉钉 accessToken")
        .map_err(|error| sanitize(settings, &[], &error))?;
    let token = value
        .get("accessToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| {
            sanitize(
                settings,
                &[],
                "钉钉没有返回 accessToken（检查 AppKey / AppSecret）",
            )
        })?
        .to_string();
    let expire = value
        .get("expireIn")
        .and_then(Value::as_u64)
        .unwrap_or(7200)
        .saturating_sub(120);
    if let Ok(mut guard) = cache.lock() {
        guard.retain(|(key, _, _)| key != &app_key);
        guard.push((
            app_key.clone(),
            token.clone(),
            Instant::now() + Duration::from_secs(expire),
        ));
    }
    Ok(token)
}

fn access_token(settings: &Config) -> Result<String, String> {
    let app_key = settings.get("appKey");
    if app_key.is_empty() {
        return Err(
            "缺少 AppKey / AppSecret（可在连接器留空，复用已启用的钉钉机器人渠道凭据）".to_string(),
        );
    }
    if let Ok(guard) = token_cache().lock() {
        if let Some((_, token, _)) = guard.iter().find(|(key, _, expires)| {
            key == &app_key && *expires > Instant::now() + Duration::from_secs(30)
        }) {
            return Ok(token.clone());
        }
    }
    fetch_v1_access_token(settings)
}

fn oapi_access_token(settings: &Config) -> Result<String, String> {
    let app_key = settings.get("appKey");
    let app_secret = settings.get("appSecret");
    if app_key.is_empty() || app_secret.is_empty() {
        return Err("缺少 AppKey / AppSecret，无法换算操作人 unionId".to_string());
    }
    if let Ok(guard) = oapi_token_cache().lock() {
        if let Some((_, token, _expires)) = guard
            .iter()
            .find(|(key, _, expires)| key == &app_key && *expires > Instant::now())
        {
            return Ok(token.clone());
        }
    }
    let url = format!(
        "{OAPI_BASE}/gettoken?appkey={}&appsecret={}",
        encode(&app_key),
        encode(&app_secret)
    );
    let response = http::send(&HttpRequest::new("GET", url).timeout(20))
        .map_err(|error| sanitize(settings, &[], &error))?;
    let value: Value = http::json_body(&response, "获取钉钉 oapi token")
        .map_err(|error| sanitize(settings, &[], &error))?;
    let errcode = value.get("errcode").and_then(Value::as_i64).unwrap_or(0);
    if errcode != 0 {
        let message = value
            .get("errmsg")
            .and_then(Value::as_str)
            .unwrap_or("未知错误");
        return Err(sanitize(
            settings,
            &[],
            &format!("获取钉钉 oapi token 失败（errcode {errcode}）：{message}"),
        ));
    }
    let token = value
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| "钉钉 oapi token 响应缺少 access_token".to_string())?
        .to_string();
    let expire_in = value
        .get("expires_in")
        .and_then(Value::as_u64)
        .unwrap_or(7200);
    let ttl = expire_in.saturating_sub(120).max(60);
    if let Ok(mut guard) = oapi_token_cache().lock() {
        guard.retain(|(key, _, _)| key != &app_key);
        guard.push((
            app_key.clone(),
            token.clone(),
            Instant::now() + Duration::from_secs(ttl),
        ));
    }
    Ok(token)
}

fn union_id_from_user_response(value: &Value) -> Option<String> {
    for pointer in ["/result/unionid", "/result/unionId", "/unionid", "/unionId"] {
        if let Some(union_id) = value
            .pointer(pointer)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            return Some(union_id.to_string());
        }
    }
    None
}

trait UnionIdFetcher {
    fn oapi_token(&self, app_key: &str, app_secret: &str) -> Result<String, String>;
    fn user_union_id(&self, token: &str, userid: &str) -> Result<String, String>;
}

struct HttpUnionFetcher<'a, 'b> {
    settings: &'a Config<'b>,
}

impl UnionIdFetcher for HttpUnionFetcher<'_, '_> {
    fn oapi_token(&self, _app_key: &str, _app_secret: &str) -> Result<String, String> {
        oapi_access_token(self.settings)
    }

    fn user_union_id(&self, token: &str, userid: &str) -> Result<String, String> {
        let url = format!(
            "{OAPI_BASE}/topapi/v2/user/get?access_token={}",
            encode(token)
        );
        let response = http::send(
            &HttpRequest::new("POST", url)
                .header("Content-Type", "application/json")
                .body(json!({ "userid": userid }).to_string())
                .timeout(20),
        )
        .map_err(|error| sanitize(self.settings, &[token], &error))?;
        let value: Value = http::json_body(&response, "钉钉通讯录用户查询")
            .map_err(|error| sanitize(self.settings, &[token], &error))?;
        let errcode = value.get("errcode").and_then(Value::as_i64).unwrap_or(0);
        if errcode != 0 {
            let message = value
                .get("errmsg")
                .and_then(Value::as_str)
                .unwrap_or("未知错误");
            return Err(sanitize(
                self.settings,
                &[token],
                &format!("钉钉通讯录用户查询失败（errcode {errcode}）：{message}"),
            ));
        }
        union_id_from_user_response(&value)
            .ok_or_else(|| "钉钉通讯录响应中没有 unionid".to_string())
    }
}

fn cached_union_id(app_key: &str, raw: &str) -> Option<String> {
    let mut guard = union_cache().lock().ok()?;
    let now = Instant::now();
    guard.retain(|entry| entry.expires > now);
    guard
        .iter()
        .find(|entry| entry.app_key == app_key && entry.raw == raw)
        .map(|entry| entry.union_id.clone())
}

fn store_union_id(app_key: &str, raw: &str, union_id: &str) {
    if let Ok(mut guard) = union_cache().lock() {
        guard.retain(|entry| !(entry.app_key == app_key && entry.raw == raw));
        guard.push(UnionCacheEntry {
            app_key: app_key.to_string(),
            raw: raw.to_string(),
            union_id: union_id.to_string(),
            expires: Instant::now() + UNION_ID_TTL,
        });
    }
}

fn resolve_union_id_with<F: UnionIdFetcher>(settings: &Config, raw: &str, fetcher: &F) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        return String::new();
    }
    let app_key = settings.get("appKey");
    if app_key.is_empty() {
        return raw.to_string();
    }
    if let Some(cached) = cached_union_id(&app_key, raw) {
        return cached;
    }
    let app_secret = settings.get("appSecret");
    let token = match fetcher.oapi_token(&app_key, &app_secret) {
        Ok(token) => token,
        Err(_) => return raw.to_string(),
    };
    match fetcher.user_union_id(&token, raw) {
        Ok(union_id) => {
            let union_id = union_id.trim();
            if union_id.is_empty() {
                raw.to_string()
            } else {
                store_union_id(&app_key, raw, union_id);
                union_id.to_string()
            }
        }
        Err(_) => raw.to_string(),
    }
}

fn resolve_operator(settings: &Config, raw: &str) -> String {
    let fetcher = HttpUnionFetcher { settings };
    resolve_union_id_with(settings, raw, &fetcher)
}

fn operator(settings: &Config) -> Result<String, String> {
    let raw = settings.get("operatorId");
    if raw.trim().is_empty() {
        return Err(
            "缺少操作人：请在连接器里填写 unionId / staffId，或启用钉钉机器人渠道并先与机器人单聊一次（会自动取最近直聊用户）"
                .to_string(),
        );
    }
    Ok(resolve_operator(settings, &raw))
}

fn format_http_error(status: u16, body: &str) -> String {
    if let Ok(value) = serde_json::from_str::<Value>(body) {
        let code = value
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let message = value
            .get("message")
            .or_else(|| value.get("errmsg"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let request_id = value
            .get("requestid")
            .or_else(|| value.get("requestId"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if !code.is_empty() || !message.is_empty() {
            let mut out = format!("HTTP {status}");
            if !code.is_empty() {
                out.push_str(&format!("：{code}"));
            }
            if !message.is_empty() {
                out.push_str(&format!(" {message}"));
            }
            if !request_id.is_empty() {
                out.push_str(&format!("（requestid: {request_id}）"));
            }
            return out;
        }
    }
    let trimmed: String = body.trim().chars().take(300).collect();
    if trimmed.is_empty() {
        format!("HTTP {status}")
    } else {
        format!("HTTP {status}：{trimmed}")
    }
}

fn humanize_doc_error(error: &str) -> String {
    let lower = error.to_ascii_lowercase();
    if error.contains("HTTP 401")
        || lower.contains("invalidauthentication")
        || lower.contains("invalid access_token")
    {
        return format!("钉钉应用凭据无效或 accessToken 已过期：{error}");
    }
    if error.contains("HTTP 403")
        || lower.contains("forbidden")
        || lower.contains("permission")
        || error.contains("权限")
    {
        return format!(
            "钉钉应用或操作人没有访问权限（请确认应用已开通文档/知识库权限、操作人在应用可见范围内且本人有该文档权限）：{error}"
        );
    }
    if error.contains("HTTP 404")
        || lower.contains("notfound")
        || lower.contains("filenotexist")
        || error.contains("不存在")
    {
        return format!("文档不存在或已被删除（可能进了回收站）：{error}");
    }
    if error.contains("HTTP 429")
        || lower.contains("throttl")
        || lower.contains("ratelimit")
        || lower.contains("limit")
    {
        return format!("触发钉钉接口限流，请稍后重试：{error}");
    }
    if lower.contains("invalidrequest")
        || lower.contains("paramerror")
        || lower.contains("operatorid")
        || lower.contains("missingkeyword")
    {
        return format!(
            "钉钉拒绝了请求参数（请检查操作人 unionId/staffId、文档 ID 与关键词）：{error}"
        );
    }
    error.to_string()
}

fn get(settings: &Config, path_and_query: &str) -> Result<Value, String> {
    let token = access_token(settings)?;
    let response = http::send(
        &HttpRequest::new("GET", format!("{BASE}{path_and_query}"))
            .header("x-acs-dingtalk-access-token", token.as_str())
            .timeout(30),
    )
    .map_err(|error| sanitize(settings, &[&token], &error))?;
    if response.status >= 400 {
        let message = format_http_error(response.status, &response.body);
        return Err(sanitize(settings, &[&token], &message));
    }
    serde_json::from_str(&response.body).map_err(|error| {
        sanitize(
            settings,
            &[&token],
            &format!("钉钉文档接口返回的不是预期 JSON：{error}"),
        )
    })
}

/// Exchange the app credentials for a token and confirm the operator can see
/// at least the doc search endpoint.
pub fn probe(settings: &Config) -> ProbeOutcome {
    let mut steps = Vec::new();
    if let Err(error) = access_token(settings) {
        return ProbeOutcome::failed(error);
    }
    steps.push("AppKey / AppSecret 有效，已换取 accessToken".to_string());
    let raw_operator = settings.get("operatorId");
    if raw_operator.trim().is_empty() {
        return ProbeOutcome::failed(
            "还没有可用的操作人：请在连接器填写 operatorId，或在已启用的钉钉机器人渠道与机器人单聊一次（会自动取最近直聊用户）",
        );
    }
    let effective = resolve_operator(settings, &raw_operator);
    if effective != raw_operator.trim() {
        steps.push("已把操作人 staffId 换算为 unionId".to_string());
    }
    // `/v1.0/doc/docs` 强制要求 `keyword`，不带它返回的是
    // `400 Missingkeyword` —— 一个和权限毫无关系的失败。用它做探测，会让
    // 一个完全正常的连接器永远显示「验证失败」。「我参与的知识库」只认
    // operator，正好回答探测要问的那件事：这个身份能不能访问文档。
    let query = format!(
        "/v2.0/wiki/mineWorkspaces?operatorId={}&maxResults=1",
        encode(&effective)
    );
    match get(settings, &query) {
        Ok(value) => {
            let count = workspaces(&value).len();
            if count == 0 {
                steps.push(
                    "以操作人身份访问成功，但这个身份没有加入任何知识库（仍可按关键词搜索文档）"
                        .to_string(),
                );
            } else {
                steps.push(format!(
                    "以操作人身份访问知识库成功（看到 {count} 个知识库）"
                ));
            }
        }
        Err(error) => {
            let mut message = format!("以操作人身份访问文档失败：{}", humanize_doc_error(&error));
            if effective == raw_operator.trim()
                && (error.to_ascii_lowercase().contains("operatorid")
                    || error.to_ascii_lowercase().contains("paramerror"))
            {
                message.push_str(
                    "。若操作人填写的是 staffId，需要应用具备通讯录成员信息读权限（qyapi_get_member）才能换算 unionId，也可以直接填写 unionId",
                );
            }
            return ProbeOutcome::failed(message);
        }
    }
    ProbeOutcome::ok("连接正常", steps)
}

fn encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// DingTalk wraps lists differently per endpoint; find the array.
fn documents(value: &Value) -> Vec<Value> {
    for key in ["documents", "docs", "result", "data", "items"] {
        if let Some(rows) = value.get(key).and_then(Value::as_array) {
            return rows.clone();
        }
        if let Some(nested) = value
            .get(key)
            .and_then(|inner| inner.get("documents").or_else(|| inner.get("docs")))
        {
            if let Some(rows) = nested.as_array() {
                return rows.clone();
            }
        }
    }
    Vec::new()
}

/// `mineWorkspaces` answers with one `workspace` object or a list, depending on
/// how many the operator has; both shapes are read here.
fn workspaces(value: &Value) -> Vec<Value> {
    for key in ["workspaces", "items", "data"] {
        if let Some(rows) = value.get(key).and_then(Value::as_array) {
            return rows.clone();
        }
    }
    if let Some(one) = value.get("workspace").filter(|one| one.is_object()) {
        return vec![one.clone()];
    }
    if let Some(result) = value.get("result") {
        return workspaces(result);
    }
    Vec::new()
}

fn arg<'a>(params: &'a Value, key: &str) -> &'a str {
    params.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

fn number_arg(params: &Value, key: &str) -> Option<u64> {
    let value = params.get(key)?;
    value
        .as_u64()
        .or_else(|| value.as_i64().and_then(|number| u64::try_from(number).ok()))
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
}

fn first_nonempty<'a>(params: &'a Value, keys: &[&str]) -> &'a str {
    for key in keys {
        let value = arg(params, key);
        if !value.is_empty() {
            return value;
        }
    }
    ""
}

fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.trim().to_string(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        _ => String::new(),
    }
}

fn field_str(value: &Value, keys: &[&str]) -> String {
    for key in keys {
        if let Some(found) = value.get(*key) {
            let text = value_text(found);
            if !text.is_empty() {
                return text;
            }
        }
    }
    String::new()
}

fn first_field_str(values: &[Option<&Value>], keys: &[&str]) -> String {
    for value in values.iter().flatten() {
        let text = field_str(value, keys);
        if !text.is_empty() {
            return text;
        }
    }
    String::new()
}

fn unwrap_bo<'a>(row: &'a Value, key: &str) -> Option<&'a Value> {
    row.get(key).filter(|value| value.is_object())
}

/// Map one `/v1.0/doc/docs` row. The real API nests title/id/url under
/// `nodeBO` and workspace under `workspaceBO`; flat rows remain compatible.
fn document_from_row(row: &Value) -> Value {
    let node = unwrap_bo(row, "nodeBO");
    let workspace = unwrap_bo(row, "workspaceBO");
    let doc_key = first_field_str(
        &[node, Some(row)],
        &["nodeId", "docKey", "dentryUuid", "documentId", "id"],
    );
    let name = first_field_str(&[node, Some(row)], &["name", "title"]);
    let workspace_id = first_field_str(&[workspace, Some(row)], &["workspaceId", "id"]);
    let url = first_field_str(&[node, Some(row)], &["url", "docUrl"]);
    let updated_at = first_field_str(
        &[node, Some(row)],
        &["lastEditTime", "updatedTime", "modifiedTime"],
    );
    json!({
        "docKey": doc_key,
        "name": name,
        "workspaceId": workspace_id,
        "url": url,
        "updatedAt": updated_at,
    })
}

/// Accept a bare id or a pasted DingTalk URL, extracting the id after
/// `/nodes/`, `/docs/`, `/documents/` or `/i/`, falling back to the last path
/// segment. Mirrors the reference `Ids.normalize`.
fn normalize_doc_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if !trimmed.contains('/') && !trimmed.contains('?') && !trimmed.contains('#') {
        return trimmed.to_string();
    }
    let no_fragment = trimmed.split('#').next().unwrap_or(trimmed);
    let no_query = no_fragment.split('?').next().unwrap_or(no_fragment);
    let segments: Vec<&str> = no_query
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    for marker in ["nodes", "docs", "documents", "i"] {
        if let Some(index) = segments
            .iter()
            .position(|segment| segment.eq_ignore_ascii_case(marker))
        {
            if let Some(next) = segments.get(index + 1) {
                let next = next.trim();
                let is_marker = matches!(
                    next.to_ascii_lowercase().as_str(),
                    "nodes" | "docs" | "documents" | "i"
                );
                if !next.is_empty() && !is_marker {
                    return next.to_string();
                }
            }
        }
    }
    if let Some(last) = segments.last() {
        return (*last).to_string();
    }
    no_query.to_string()
}

fn extract_blocks(value: &Value) -> Option<Vec<Value>> {
    if let Some(rows) = value.as_array() {
        return Some(rows.clone());
    }
    if let Some(rows) = value.get("blocks").and_then(Value::as_array) {
        return Some(rows.clone());
    }
    if let Some(result) = value.get("result") {
        if let Some(rows) = result.get("data").and_then(Value::as_array) {
            return Some(rows.clone());
        }
        if let Some(rows) = result.get("blocks").and_then(Value::as_array) {
            return Some(rows.clone());
        }
        if let Some(rows) = result.as_array() {
            return Some(rows.clone());
        }
    }
    if let Some(data) = value.get("data") {
        if let Some(rows) = data.as_array() {
            return Some(rows.clone());
        }
        if let Some(rows) = data.get("blocks").and_then(Value::as_array) {
            return Some(rows.clone());
        }
    }
    None
}

fn has_more_hint(value: &Value) -> bool {
    for pointer in ["/result/hasMore", "/hasMore"] {
        if value.pointer(pointer).and_then(Value::as_bool) == Some(true) {
            return true;
        }
    }
    for pointer in ["/result/nextToken", "/nextToken"] {
        if let Some(token) = value.pointer(pointer).and_then(Value::as_str) {
            if !token.trim().is_empty() {
                return true;
            }
        }
    }
    false
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => matches!(
            text.trim().to_ascii_lowercase().as_str(),
            "true" | "1" | "yes"
        ),
        Some(Value::Number(number)) => number.as_i64().is_some_and(|number| number != 0),
        _ => false,
    }
}

fn block_type(block: &Value) -> String {
    for key in ["blockType", "type", "elementType"] {
        if let Some(value) = block.get(key).and_then(Value::as_str) {
            let value = value.trim();
            if !value.is_empty() {
                return value
                    .chars()
                    .filter(|ch| *ch != '_' && *ch != '-')
                    .flat_map(char::to_lowercase)
                    .collect();
            }
        }
    }
    String::new()
}

fn text_of(node: &Value) -> String {
    let mut parts = Vec::new();
    collect_text(node, &mut parts, 0);
    parts.join("")
}

fn collect_text(node: &Value, parts: &mut Vec<String>, depth: usize) {
    if depth > 12 {
        return;
    }
    match node {
        Value::Array(items) => {
            for item in items {
                collect_text(item, parts, depth + 1);
            }
        }
        Value::Object(map) => {
            for key in ["content", "text"] {
                if let Some(Value::String(text)) = map.get(key) {
                    if !text.is_empty() {
                        parts.push(text.clone());
                        return;
                    }
                }
            }
            if let Some(Value::String(text)) = map.get("textRun").and_then(|run| run.get("content"))
            {
                if !text.is_empty() {
                    parts.push(text.clone());
                    return;
                }
            }
            for (key, value) in map {
                if matches!(
                    key.as_str(),
                    "blockType" | "type" | "elementType" | "children"
                ) {
                    continue;
                }
                collect_text(value, parts, depth + 1);
            }
        }
        _ => {}
    }
}

fn append_block(block: &Value, out: &mut String, depth: usize) {
    let kind = block_type(block);
    let mut text = text_of(block).trim().to_string();
    if text.is_empty() {
        if let Some(fallback) = block_text(block) {
            text = fallback;
        }
    }
    let indent = "    ".repeat(depth);
    if kind == "image" || kind == "img" {
        let url = field_str(block, &["url", "src"]);
        if !url.is_empty() {
            out.push_str(&format!("![图片]({url})\n"));
        }
    } else if text.is_empty() && !kind.contains("divider") && !kind.contains("horizontalrule") {
        // Container block without text: recurse into its children.
        if let Some(children) = block.get("children").and_then(Value::as_array) {
            for child in children {
                append_block(child, out, depth + 1);
            }
        }
        return;
    } else {
        match kind.as_str() {
            "heading" | "heading1" | "title" => {
                out.push_str(&format!("\n# {text}\n"));
            }
            "heading2" | "subtitle" => {
                out.push_str(&format!("\n## {text}\n"));
            }
            "heading3" => {
                out.push_str(&format!("\n### {text}\n"));
            }
            "bulletedlist" | "bulletedlistitem" | "unorderedlist" | "bullet" => {
                out.push_str(&format!("{indent}- {text}\n"));
            }
            "orderedlist" | "orderedlistitem" | "numberlist" => {
                out.push_str(&format!("{indent}1. {text}\n"));
            }
            "todo" | "todolist" | "checklist" => {
                let checked =
                    truthy(block.get("checked")) || truthy(block.pointer("/properties/checked"));
                out.push_str(&format!(
                    "{indent}{} {text}\n",
                    if checked { "- [x]" } else { "- [ ]" }
                ));
            }
            "quote" | "blockquote" => {
                out.push_str(&format!("> {text}\n"));
            }
            "code" | "codeblock" => {
                out.push_str(&format!("```\n{text}\n```\n"));
            }
            "divider" | "horizontalrule" => {
                out.push_str("\n---\n");
            }
            _ => {
                out.push_str(&format!("{indent}{text}\n"));
            }
        }
    }
    if let Some(children) = block.get("children").and_then(Value::as_array) {
        for child in children {
            append_block(child, out, depth + 1);
        }
    }
}

fn blocks_to_markdown(blocks: &[Value]) -> String {
    let mut out = String::new();
    for block in blocks {
        append_block(block, &mut out, 0);
    }
    out.trim_end().to_string()
}

fn workspace_row(row: &Value) -> Value {
    let inner = unwrap_bo(row, "workspaceBO")
        .or_else(|| unwrap_bo(row, "workspace"))
        .unwrap_or(row);
    let workspace_id =
        first_field_str(&[Some(inner), Some(row)], &["workspaceId", "id", "spaceId"]);
    let name = first_field_str(
        &[Some(inner), Some(row)],
        &["name", "title", "workspaceName"],
    );
    let url = first_field_str(
        &[Some(inner), Some(row)],
        &["url", "spaceUrl", "workspaceUrl"],
    );
    let mut kind = first_field_str(
        &[Some(inner), Some(row)],
        &["type", "workspaceType", "bizType"],
    );
    if kind.is_empty() {
        kind = "wiki".to_string();
    }
    let role = first_field_str(
        &[Some(inner), Some(row)],
        &["role", "roleType", "userRole", "memberRole"],
    );
    json!({
        "workspaceId": workspace_id,
        "name": name,
        "url": url,
        "type": kind,
        "role": role,
    })
}

fn node_from_response(value: &Value) -> Option<&Value> {
    let candidates = [
        value.get("result").and_then(|result| result.get("nodeBO")),
        value.get("result").and_then(|result| result.get("node")),
        value.get("result"),
        value.get("nodeBO"),
        value.get("node"),
        value.get("data").and_then(|data| data.get("nodeBO")),
        value.get("data").and_then(|data| data.get("node")),
        value.get("data"),
        Some(value),
    ];
    candidates
        .into_iter()
        .flatten()
        .find(|candidate| candidate.is_object())
}

pub fn call(settings: &Config, tool: &str, params: &Value) -> Result<Value, String> {
    match tool {
        "dingtalk_search_docs" => search(settings, params),
        "dingtalk_read_doc" => read_doc(settings, params),
        "dingtalk_list_workspaces" => list_workspaces(settings, params),
        "dingtalk_get_doc_by_url" => get_doc_by_url(settings, params),
        other => Err(format!("未知的钉钉工具：{other}")),
    }
}

fn search(settings: &Config, params: &Value) -> Result<Value, String> {
    let keyword = first_nonempty(params, &["query", "keyword"]);
    if keyword.is_empty() {
        return Err(
            "缺少搜索关键词：请提供 query 或 keyword（钉钉文档搜索接口要求关键词不能为空）"
                .to_string(),
        );
    }
    let effective = operator(settings)?;
    let limit = number_arg(params, "limit").unwrap_or(10).clamp(1, 50);
    let mut query = format!(
        "/v1.0/doc/docs?operatorId={}&keyword={}&maxResults={limit}",
        encode(&effective),
        encode(keyword)
    );
    let workspace = {
        let from_params = arg(params, "workspaceId");
        if !from_params.is_empty() {
            from_params.to_string()
        } else {
            settings.get("defaultWorkspaceId")
        }
    };
    if !workspace.is_empty() {
        query.push_str(&format!("&workspaceId={}", encode(&workspace)));
    }
    let value = get(settings, &query).map_err(|error| humanize_doc_error(&error))?;
    let items: Vec<Value> = documents(&value).iter().map(document_from_row).collect();
    let text = items
        .iter()
        .map(|item| {
            format!(
                "{} · {} · {} · {}",
                item["name"].as_str().unwrap_or(""),
                item["docKey"].as_str().unwrap_or(""),
                item["workspaceId"].as_str().unwrap_or(""),
                item["url"].as_str().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    Ok(json!({ "count": items.len(), "documents": items, "text": text }))
}

fn read_document(settings: &Config, doc_key: &str, limit: u64) -> Result<Value, String> {
    let effective = operator(settings)?;
    let limit = limit.clamp(1, 1000);
    let query = format!(
        "/v1.0/doc/suites/documents/{}/blocks?operatorId={}&startIndex=0&endIndex={limit}",
        encode(doc_key),
        encode(&effective)
    );
    let value = get(settings, &query).map_err(|error| {
        format!(
            "读取文档正文失败（docKey={doc_key}）：{}。说明：钉钉 blocks 接口主要支持通过 API 创建或可识别为文档的文档，『我的文档』等既有文档可能受平台限制无法读取。",
            humanize_doc_error(&error)
        )
    })?;
    let Some(blocks) = extract_blocks(&value) else {
        return Err(format!(
            "文档 {doc_key} 返回格式无法识别（未找到 result.data / data / blocks 块数组）。说明：blocks 接口主要支持通过 API 创建或可识别为文档的文档，『我的文档』等既有文档可能受平台限制无法读取。"
        ));
    };
    if blocks.is_empty() {
        return Err(format!(
            "文档 {doc_key} 没有返回任何正文块（可能为空文档、非文档类型，或『我的文档』等既有文档受钉钉平台限制无法读取）。"
        ));
    }
    let limit = limit as usize;
    let truncated = blocks.len() >= limit || has_more_hint(&value);
    let count = blocks.len().min(limit);
    let mut markdown = blocks_to_markdown(&blocks[..count]);
    if markdown.trim().is_empty() {
        return Err(format!(
            "文档 {doc_key} 的正文块中没有可识别文本（可能不是文档正文，或块结构不在当前解析范围内）。说明：blocks 接口主要支持通过 API 创建或可识别为文档的文档，『我的文档』等既有文档可能受钉钉平台限制无法读取。"
        ));
    }
    if truncated {
        markdown.push_str("\n…（已截断）");
    }
    Ok(json!({
        "docKey": doc_key,
        "blocks": count,
        "truncated": truncated,
        "text": markdown,
    }))
}

fn read_doc(settings: &Config, params: &Value) -> Result<Value, String> {
    let raw = first_nonempty(params, &["doc_key", "docKey", "url", "id"]);
    if raw.is_empty() {
        return Err(
            "缺少 doc_key（可先用 dingtalk_search_docs 找到，或直接粘贴钉钉文档链接）".to_string(),
        );
    }
    let doc_key = normalize_doc_id(raw);
    if doc_key.is_empty() {
        return Err("没能从参数中解析出文档 ID，请传 docKey 或完整钉钉文档链接".to_string());
    }
    let limit = number_arg(params, "maxBlocks")
        .or_else(|| number_arg(params, "limit"))
        .unwrap_or_else(|| settings.number("maxBlocks", 300))
        .clamp(1, 1000);
    read_document(settings, &doc_key, limit)
}

fn list_workspaces(settings: &Config, params: &Value) -> Result<Value, String> {
    let effective = operator(settings)?;
    let limit = number_arg(params, "limit").unwrap_or(20).clamp(1, 50);
    let query = format!(
        "/v2.0/wiki/mineWorkspaces?operatorId={}&maxResults={limit}",
        encode(&effective)
    );
    let value = get(settings, &query).map_err(|error| {
        format!(
            "列出可访问知识库失败：{}。说明：当前只调用「我参与的知识库」接口，不依赖需要额外权限的文档空间接口；可改用 dingtalk_search_docs 按关键词搜索文档。",
            humanize_doc_error(&error)
        )
    })?;
    let items: Vec<Value> = workspaces(&value).iter().map(workspace_row).collect();
    let text = if items.is_empty() {
        "没有可访问的知识库 / 我的空间（可以用 dingtalk_search_docs 按关键词搜索文档，或确认应用具备知识库/文档权限）".to_string()
    } else {
        items
            .iter()
            .map(|item| {
                let name = item["name"].as_str().unwrap_or("");
                let id = item["workspaceId"].as_str().unwrap_or("");
                let url = item["url"].as_str().unwrap_or("");
                if url.is_empty() {
                    format!("- {name} · {id}")
                } else {
                    format!("- {name} · {id} · {url}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    Ok(json!({ "count": items.len(), "workspaces": items, "text": text }))
}

fn get_doc_by_url(settings: &Config, params: &Value) -> Result<Value, String> {
    let url = first_nonempty(params, &["url", "doc_key", "docKey"]);
    if url.is_empty() {
        return Err("缺少文档链接（url）".to_string());
    }
    let effective = operator(settings)?;
    let query = format!(
        "/v2.0/wiki/nodes/queryByUrl?operatorId={}&url={}",
        encode(&effective),
        encode(url)
    );
    let value = get(settings, &query).map_err(|error| {
        let extracted = normalize_doc_id(url);
        let hint = if extracted.is_empty() || extracted == url {
            String::new()
        } else {
            format!("；也可以把链接里的文档 ID（{extracted}）交给 dingtalk_read_doc 尝试读取")
        };
        format!(
            "通过链接查询钉钉节点失败：{}。说明：知识库节点查询需要应用具备知识库/文档权限，且 blocks 正文读取对『我的文档』等既有文档可能受平台限制{hint}",
            humanize_doc_error(&error)
        )
    })?;
    let node = node_from_response(&value);
    let node_id = node
        .map(|node| {
            field_str(
                node,
                &["docKey", "documentId", "dentryUuid", "nodeId", "id"],
            )
        })
        .unwrap_or_default();
    let doc_key = if !node_id.trim().is_empty() {
        normalize_doc_id(&node_id)
    } else {
        normalize_doc_id(url)
    };
    if doc_key.is_empty() {
        return Err("已查询钉钉节点，但没能从响应或链接里解析出文档 docKey/nodeId；请确认链接完整（形如 https://alidocs.dingtalk.com/i/nodes/...）".to_string());
    }
    let name = node
        .map(|node| field_str(node, &["name", "title"]))
        .unwrap_or_default();
    let limit = number_arg(params, "maxBlocks")
        .unwrap_or_else(|| settings.number("maxBlocks", 300))
        .clamp(1, 1000);
    let mut result = read_document(settings, &doc_key, limit).map_err(|error| {
        format!(
            "链接已解析到文档 {doc_key}，但正文读取失败：{error}。说明：钉钉只对 API 创建或可识别的文档开放 blocks 正文读取，『我的文档』等既有文档可能只能拿到节点信息、无法读取正文。"
        )
    })?;
    if let Some(object) = result.as_object_mut() {
        object.insert("url".to_string(), Value::String(url.to_string()));
        if !name.is_empty() {
            object.insert("name".to_string(), Value::String(name));
        }
    }
    Ok(result)
}

/// Blocks carry plain text in different shapes; take whichever is present.
fn block_text(block: &Value) -> Option<String> {
    for key in ["text", "content", "plainText"] {
        if let Some(text) = block.get(key).and_then(Value::as_str) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        if let Some(nested) = block.get(key).and_then(|inner| inner.get("text")) {
            if let Some(text) = nested.as_str() {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    if let Some(rows) = block.get("richText").and_then(Value::as_array) {
        let joined: String = rows
            .iter()
            .filter_map(|row| {
                row.get("text")
                    .and_then(Value::as_str)
                    .or_else(|| row.get("content").and_then(Value::as_str))
            })
            .collect::<Vec<_>>()
            .join("");
        if !joined.trim().is_empty() {
            return Some(joined.trim().to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn clear_union_cache_for_test() {
        if let Ok(mut guard) = union_cache().lock() {
            guard.clear();
        }
    }

    #[test]
    fn lists_are_found_under_any_wrapper() {
        assert_eq!(
            documents(&json!({ "documents": [{ "name": "a" }] })).len(),
            1
        );
        assert_eq!(
            documents(&json!({ "result": { "documents": [{ "name": "b" }] } })).len(),
            1
        );
        assert_eq!(documents(&json!({ "documents": [] })).len(), 0);
        // Real response shape: { docs: [...] }
        assert_eq!(
            documents(&json!({ "docs": [{ "nodeBO": { "nodeId": "n1" } }] })).len(),
            1
        );
    }

    #[test]
    fn block_text_accepts_the_shapes_dingtalk_uses() {
        assert_eq!(
            block_text(&json!({ "text": " hello " })),
            Some("hello".into())
        );
        assert_eq!(
            block_text(&json!({ "richText": [{ "text": "a" }, { "text": "b" }] })),
            Some("ab".into())
        );
        assert_eq!(block_text(&json!({ "blockType": "divider" })), None);
    }

    /// `mineWorkspaces` returns a single object when the operator has one
    /// workspace, and a list otherwise. The probe counts either.
    #[test]
    fn workspaces_are_read_in_both_shapes() {
        assert_eq!(
            workspaces(&json!({ "workspace": { "workspaceId": "a" } })).len(),
            1
        );
        assert_eq!(
            workspaces(&json!({ "workspaces": [{ "workspaceId": "a" }, { "workspaceId": "b" }] }))
                .len(),
            2
        );
        assert_eq!(
            workspaces(&json!({ "result": { "workspaces": [{ "workspaceId": "c" }] } })).len(),
            1
        );
        assert_eq!(workspaces(&json!({})).len(), 0);
    }

    #[test]
    fn nested_search_rows_map_to_document_fields_and_keep_flat_compatibility() {
        let row = json!({
            "workspaceBO": { "workspaceId": "ws-1", "name": "知识库" },
            "nodeBO": {
                "name": "钉钉接入说明",
                "nodeId": "node-abc",
                "docType": "DOC",
                "url": "https://alidocs.dingtalk.com/i/nodes/node-abc",
                "lastEditTime": 1766400000000u64
            }
        });
        let parsed = document_from_row(&row);
        assert_eq!(parsed["docKey"], "node-abc");
        assert_eq!(parsed["name"], "钉钉接入说明");
        assert_eq!(parsed["workspaceId"], "ws-1");
        assert_eq!(
            parsed["url"],
            "https://alidocs.dingtalk.com/i/nodes/node-abc"
        );
        assert_eq!(parsed["updatedAt"], "1766400000000");

        let flat = document_from_row(&json!({
            "docKey": "flat-key",
            "name": "Flat",
            "workspaceId": "ws-flat",
            "dentryUuid": "ignored",
            "updatedTime": "2026-01-01T00:00:00Z"
        }));
        assert_eq!(flat["docKey"], "flat-key");
        assert_eq!(flat["name"], "Flat");
        assert_eq!(flat["workspaceId"], "ws-flat");
        assert_eq!(flat["updatedAt"], "2026-01-01T00:00:00Z");
    }

    #[test]
    fn blocks_are_extracted_from_result_data_data_or_blocks() {
        let block = json!({ "blockType": "paragraph", "content": "hi" });
        assert_eq!(
            extract_blocks(&json!({ "result": { "data": [block.clone()] } }))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            extract_blocks(&json!({ "data": [block.clone()] }))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            extract_blocks(&json!({ "blocks": [block] })).unwrap().len(),
            1
        );
        assert!(extract_blocks(&json!({ "result": { "other": [] } })).is_none());
    }

    #[test]
    fn markdown_converter_handles_headings_lists_code_text_runs_and_rich_text() {
        let response = json!({
            "result": {
                "data": [
                    { "blockType": "heading", "paragraph": { "elements": [{ "textRun": { "content": "标题" } }] } },
                    { "blockType": "bulleted_list_item", "content": "条目一" },
                    { "blockType": "ordered_list_item", "content": "编号一" },
                    { "blockType": "todo", "checked": true, "content": "完成项" },
                    { "blockType": "quote", "content": "引用" },
                    { "blockType": "code", "content": "let x = 1;" },
                    { "blockType": "divider" },
                    { "blockType": "paragraph", "richText": [{ "text": "富" }, { "text": "文本" }] },
                    {
                        "blockType": "container",
                        "children": [
                            { "blockType": "paragraph", "content": "子块" }
                        ]
                    }
                ]
            }
        });
        let blocks = extract_blocks(&response).expect("blocks");
        let markdown = blocks_to_markdown(&blocks);
        assert!(markdown.contains("# 标题"), "{markdown}");
        assert!(markdown.contains("- 条目一"), "{markdown}");
        assert!(markdown.contains("1. 编号一"), "{markdown}");
        assert!(markdown.contains("- [x] 完成项"), "{markdown}");
        assert!(markdown.contains("> 引用"), "{markdown}");
        assert!(markdown.contains("```\nlet x = 1;\n```"), "{markdown}");
        assert!(markdown.contains("---"), "{markdown}");
        assert!(markdown.contains("富文本"), "{markdown}");
        assert!(markdown.contains("子块"), "{markdown}");
        // Children are not emitted twice through text_of.
        assert_eq!(markdown.matches("子块").count(), 1, "{markdown}");
    }

    #[test]
    fn markdown_converter_reads_text_run_and_content_objects() {
        let block = json!({
            "blockType": "paragraph",
            "paragraph": {
                "elements": [
                    { "textRun": { "content": "Hello " } },
                    { "textRun": { "content": "world" } }
                ]
            }
        });
        assert_eq!(text_of(&block), "Hello world");
        assert_eq!(blocks_to_markdown(&[block]), "Hello world");
    }

    #[test]
    fn document_ids_come_from_links_or_bare_keys() {
        assert_eq!(normalize_doc_id("docKey123"), "docKey123");
        assert_eq!(
            normalize_doc_id("https://alidocs.dingtalk.com/i/nodes/abc123?utm_scene=team_space"),
            "abc123"
        );
        assert_eq!(
            normalize_doc_id("https://alidocs.dingtalk.com/docs/def456/"),
            "def456"
        );
        assert_eq!(
            normalize_doc_id("https://alidocs.dingtalk.com/i/key789"),
            "key789"
        );
        assert_eq!(
            normalize_doc_id("https://example.test/path/last-segment"),
            "last-segment"
        );
    }

    struct FakeFetcher {
        token_calls: Cell<u32>,
        user_calls: Cell<u32>,
        union_id: Option<&'static str>,
    }

    impl UnionIdFetcher for FakeFetcher {
        fn oapi_token(&self, _app_key: &str, _app_secret: &str) -> Result<String, String> {
            self.token_calls.set(self.token_calls.get() + 1);
            Ok("fake-token".to_string())
        }

        fn user_union_id(&self, _token: &str, _userid: &str) -> Result<String, String> {
            self.user_calls.set(self.user_calls.get() + 1);
            self.union_id
                .map(str::to_string)
                .ok_or_else(|| "no unionid".to_string())
        }
    }

    #[test]
    fn union_id_parse_cache_and_fallback_work_without_network() {
        clear_union_cache_for_test();
        assert_eq!(
            union_id_from_user_response(&json!({ "result": { "unionid": "U-1" } })),
            Some("U-1".to_string())
        );
        assert_eq!(
            union_id_from_user_response(&json!({ "errcode": 0, "result": {} })),
            None
        );

        let settings =
            Config::from_pairs(&[("appKey", "test-union-cache-key"), ("appSecret", "secret")]);
        let success = FakeFetcher {
            token_calls: Cell::new(0),
            user_calls: Cell::new(0),
            union_id: Some("union-123"),
        };
        assert_eq!(
            resolve_union_id_with(&settings, "staff-1", &success),
            "union-123"
        );
        assert_eq!(
            resolve_union_id_with(&settings, "staff-1", &success),
            "union-123"
        );
        assert_eq!(
            success.user_calls.get(),
            1,
            "second lookup should hit cache"
        );
        assert_eq!(success.token_calls.get(), 1);

        let failure = FakeFetcher {
            token_calls: Cell::new(0),
            user_calls: Cell::new(0),
            union_id: None,
        };
        assert_eq!(
            resolve_union_id_with(&settings, "staff-fallback", &failure),
            "staff-fallback"
        );
        clear_union_cache_for_test();
    }

    #[test]
    fn workspace_rows_and_errors_are_readable() {
        let row = workspace_row(&json!({
            "workspaceId": "ws-1",
            "name": "测试知识库",
            "url": "https://alidocs.dingtalk.com/i/workspaces/ws-1",
            "type": "WIKI",
            "role": "owner"
        }));
        assert_eq!(row["workspaceId"], "ws-1");
        assert_eq!(row["name"], "测试知识库");
        assert_eq!(row["type"], "WIKI");
        assert_eq!(row["role"], "owner");
        let defaulted = workspace_row(&json!({ "workspaceId": "ws-2", "name": "无类型" }));
        assert_eq!(defaulted["type"], "wiki");

        assert!(humanize_doc_error("HTTP 403：forbidden").contains("没有访问权限"));
        assert!(humanize_doc_error("HTTP 404：FileNotExist").contains("不存在"));
    }

    #[test]
    fn errors_redact_app_secret_and_tokens() {
        let settings =
            Config::from_pairs(&[("appKey", "key"), ("appSecret", "super-secret-value")]);
        let message = sanitize(
            &settings,
            &["access-token-value"],
            "failed super-secret-value with access-token-value",
        );
        assert!(!message.contains("super-secret-value"));
        assert!(!message.contains("access-token-value"));
        assert!(message.contains("[REDACTED]"));
    }
}
