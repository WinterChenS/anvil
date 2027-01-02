//! Declarative HTTP connector runtime.
//!
//! The `HTTP` connector kind stores a base URL, an auth method and a JSON array
//! of tool declarations (see `anvil_catalog::http_connector`). This module
//! turns one declaration into a real request: template substitution, host-owned
//! auth headers, bounded body/response sizes and origin checks. Requests go
//! through the existing `ureq` dependency with redirects disabled, so a tool
//! can only ever reach the configured `baseUrl` origin.

use std::io::Read;
use std::time::Duration;

use anvil_catalog::http_connector::{self, HttpTool, DEFAULT_PROBE_PATH};
use serde_json::{Value, json};

use super::http;
use super::{Config, ProbeOutcome};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_RESPONSE_BYTES: usize = 256 * 1024;
const MAX_REQUEST_BODY_BYTES: usize = 256 * 1024;
const MAX_RENDERED_PATH_CHARS: usize = 2_048;
const MAX_RENDERED_HEADER_VALUE_CHARS: usize = 4_096;
const MAX_RENDERED_QUERY_VALUE_CHARS: usize = 4_096;
const SUMMARY_CHARS: usize = 1_000;
const NOTION_VERSION: &str = "2026-03-11";

/// A fully rendered request, before the transport sends it.
#[derive(Debug, Clone)]
pub(crate) struct Outgoing {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

fn origin_of(base_url: &str) -> Option<String> {
    let lower = base_url.to_ascii_lowercase();
    let scheme = if lower.starts_with("https://") {
        "https"
    } else if lower.starts_with("http://") {
        "http"
    } else {
        return None;
    };
    let rest = &base_url[scheme.len() + 3..];
    let end = rest.find('/').unwrap_or(rest.len());
    Some(format!("{scheme}://{}", &rest[..end]))
}

/// Percent-encode everything except RFC 3986 unreserved characters.
fn encode_unreserved(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '.' | '_' | '~') {
            out.push(ch);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Query encoding keeps spaces readable as `%20`; `+` would be ambiguous.
fn encode_query(raw: &str) -> String {
    encode_unreserved(raw)
}

fn scalar_text(value: &Value, name: &str) -> Result<String, String> {
    match value {
        Value::String(text) => Ok(text.clone()),
        Value::Number(number) => Ok(number.to_string()),
        Value::Bool(flag) => Ok(if *flag { "true" } else { "false" }.to_string()),
        Value::Null => Err(format!("缺少参数：{name}")),
        Value::Array(_) | Value::Object(_) => {
            serde_json::to_string(value).map_err(|error| format!("参数 {name} 无法序列化：{error}"))
        }
    }
}

fn lookup_param<'a>(params: &'a Value, name: &str) -> Result<&'a Value, String> {
    match params.get(name) {
        Some(Value::Null) | None => Err(format!("缺少参数：{name}")),
        Some(value) => Ok(value),
    }
}

/// Substitute `{name}` placeholders in a string. `encode` controls whether
/// substituted values are percent-encoded (path/query/header vs body strings).
fn render_string(template: &str, params: &Value, encode: bool, label: &str) -> Result<String, String> {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            out.push('{');
            rest = after;
            continue;
        };
        let name = &after[..end];
        if !http_connector::valid_param_name(name) {
            out.push('{');
            out.push_str(name);
            out.push('}');
            rest = &after[end + 1..];
            continue;
        }
        let value = lookup_param(params, name)?;
        let text = scalar_text(value, name)?;
        if encode {
            out.push_str(&encode_unreserved(&text));
        } else {
            out.push_str(&text);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    if out.chars().count() > 8_192 {
        return Err(format!("{label} 替换后过长"));
    }
    Ok(out)
}

fn render_path(path: &str, params: &Value) -> Result<String, String> {
    let rendered = render_string(path, params, true, "path")?;
    if !rendered.starts_with('/')
        || rendered.contains("//")
        || rendered.contains("://")
        || rendered.contains('?')
        || rendered.contains('#')
        || rendered.chars().count() > MAX_RENDERED_PATH_CHARS
    {
        return Err("工具路径不合法".into());
    }
    for segment in rendered.split('/') {
        if segment == "." || segment == ".." {
            return Err("工具路径不能包含 . 或 ..".into());
        }
    }
    Ok(rendered)
}

fn render_body_value(template: &Value, params: &Value) -> Result<Value, String> {
    match template {
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.starts_with('{') && trimmed.ends_with('}') {
                let name = &trimmed[1..trimmed.len() - 1];
                if !name.is_empty()
                    && !name.contains('{')
                    && !name.contains('}')
                    && http_connector::valid_param_name(name)
                {
                    return lookup_param(params, name).cloned();
                }
            }
            render_string(text, params, false, "body").map(Value::String)
        }
        Value::Array(items) => items
            .iter()
            .map(|item| render_body_value(item, params))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, value) in map {
                out.insert(key.clone(), render_body_value(value, params)?);
            }
            Ok(Value::Object(out))
        }
        other => Ok(other.clone()),
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let combined = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((combined >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((combined >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((combined >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(combined & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Auth headers the host injects, plus the values that must never appear in
/// logs, errors or returned content.
fn auth_headers(settings: &Config) -> Result<(Vec<(String, String)>, Vec<String>), String> {
    let auth_type = {
        let raw = settings.get("authType").to_ascii_lowercase();
        if raw.trim().is_empty() { "none".to_string() } else { raw }
    };
    let mut secrets = Vec::new();
    let token = settings.get("token");
    let header_value = settings.get("headerValue");
    if !token.is_empty() {
        secrets.push(token.clone());
    }
    if !header_value.is_empty() {
        secrets.push(header_value.clone());
    }
    match auth_type.as_str() {
        "none" => Ok((Vec::new(), secrets)),
        "bearer" => {
            if token.is_empty() {
                return Err("缺少 token（authType=bearer）".to_string());
            }
            Ok((vec![("Authorization".into(), format!("Bearer {token}"))], secrets))
        }
        "header" => {
            let name = settings.get("headerName");
            if name.is_empty() || !http_connector::valid_header_name(&name) {
                return Err("headerName 不合法（authType=header）".to_string());
            }
            if header_value.is_empty() {
                return Err("缺少 headerValue（authType=header）".to_string());
            }
            Ok((vec![(name, header_value)], secrets))
        }
        "basic" => {
            let username = settings.get("username");
            if username.is_empty() {
                return Err("缺少 username（authType=basic）".to_string());
            }
            if token.is_empty() {
                return Err("缺少 token（authType=basic）".to_string());
            }
            let encoded = base64_encode(format!("{username}:{token}").as_bytes());
            secrets.push(encoded.clone());
            Ok((
                vec![("Authorization".into(), format!("Basic {encoded}"))],
                secrets,
            ))
        }
        other => Err(format!("不支持的认证方式：{other}")),
    }
}

fn scrub_text(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_string();
    for secret in secrets {
        if !secret.is_empty() {
            out = out.replace(secret, "***");
        }
    }
    out
}

fn scrub_value(value: &Value, secrets: &[String]) -> Value {
    match value {
        Value::String(text) => Value::String(scrub_text(text, secrets)),
        Value::Array(items) => Value::Array(items.iter().map(|item| scrub_value(item, secrets)).collect()),
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, child) in map {
                out.insert(key.clone(), scrub_value(child, secrets));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn timeout_error_text(error_str: &str) -> bool {
    let lower = error_str.to_ascii_lowercase();
    lower.contains("timed out") || lower.contains("timeout") || lower.contains("time out")
}

/// `WSAETIMEDOUT` on Windows. Localized Windows error text has no English
/// keyword, so the numeric code and `ErrorKind` are the locale-independent
/// signals that a transport failure was a timeout.
const WSAETIMEDOUT: i32 = 10_060;

/// True when any link in the `source` chain is an I/O timeout. `ureq` keeps
/// the underlying `io::Error` as the transport error's source, and `Display`
/// text on non-English Windows locales cannot be matched by `timeout_error_text`.
fn timeout_error_source(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut current = Some(error);
    while let Some(err) = current {
        if let Some(io_error) = err.downcast_ref::<std::io::Error>() {
            if matches!(
                io_error.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) || io_error.raw_os_error() == Some(WSAETIMEDOUT)
            {
                return true;
            }
        }
        current = err.source();
    }
    false
}

fn read_bounded(reader: impl Read) -> Result<Vec<u8>, String> {
    let mut buffer = Vec::new();
    reader
        .take(MAX_RESPONSE_BYTES as u64 + 1)
        .read_to_end(&mut buffer)
        .map_err(|error| format!("读取响应失败：{error}"))?;
    if buffer.len() > MAX_RESPONSE_BYTES {
        return Err(format!(
            "响应超过 {} KiB 上限",
            MAX_RESPONSE_BYTES / 1024
        ));
    }
    Ok(buffer)
}

/// Send one rendered request with redirects disabled and a bounded body.
pub(crate) fn send_with_timeout(
    outgoing: &Outgoing,
    timeout: Duration,
    secrets: &[String],
) -> Result<(u16, String), String> {
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(CONNECT_TIMEOUT.min(timeout))
        .timeout(timeout)
        .build();
    let mut request = agent.request(&outgoing.method, &outgoing.url);
    for (name, value) in &outgoing.headers {
        request = request.set(name, value);
    }
    let response = match &outgoing.body {
        Some(body) => request.send_string(body),
        None => request.call(),
    };
    let response = match response {
        Ok(response) => response,
        Err(ureq::Error::Status(status, response)) => {
            let bytes = read_bounded(response.into_reader())?;
            let text = scrub_text(&String::from_utf8_lossy(&bytes), secrets);
            return Err(http::api_error(status, &text));
        }
        Err(ureq::Error::Transport(error)) => {
            let text = scrub_text(&error.to_string(), secrets);
            if timeout_error_source(&error) || timeout_error_text(&text) {
                return Err(format!("请求超时（{} 秒）", timeout.as_secs().max(1)));
            }
            return Err(format!("请求失败（检查地址、端口和网络）：{text}"));
        }
    };
    let status = response.status();
    let bytes = read_bounded(response.into_reader())?;
    let text = scrub_text(&String::from_utf8_lossy(&bytes), secrets);
    if !(200..300).contains(&status) {
        return Err(http::api_error(status, &text));
    }
    Ok((status, text))
}

fn validate_tool_path_for_probe(path: &str) -> Result<(), String> {
    if !path.starts_with('/')
        || path.contains("//")
        || path.contains("://")
        || path.contains('?')
        || path.contains('#')
        || path.contains('{')
        || path.contains('}')
        || path.chars().any(|ch| ch.is_control() || ch == ' ' || ch == '\\')
        || path.split('/').any(|segment| segment == "." || segment == "..")
    {
        return Err("probePath 不合法".to_string());
    }
    Ok(())
}

/// Build the probe request: `GET baseUrl + probePath` with the host auth header.
fn probe_outgoing(settings: &Config) -> Result<(Outgoing, Vec<String>), String> {
    let base_url = http_connector::validate_base_url(&settings.get("baseUrl"))?;
    let raw_path = settings.get("probePath");
    let path: String = if raw_path.trim().is_empty() {
        DEFAULT_PROBE_PATH.to_string()
    } else {
        raw_path.trim().to_string()
    };
    validate_tool_path_for_probe(&path)?;
    let (auth, secrets) = auth_headers(settings)?;
    let mut headers = auth;
    headers.push(("Accept".into(), "application/json".into()));
    let url = format!("{base_url}{path}");
    let origin = origin_of(&base_url).ok_or_else(|| "baseUrl 不合法".to_string())?;
    if !url.starts_with(&origin) || !url[origin.len()..].starts_with('/') {
        return Err("请求地址越过了 baseUrl".to_string());
    }
    Ok((
        Outgoing {
            method: "GET".into(),
            url,
            headers,
            body: None,
        },
        secrets,
    ))
}

/// Build one tool request from its validated declaration and caller params.
pub(crate) fn build_outgoing(
    settings: &Config,
    tool: &HttpTool,
    params: &Value,
) -> Result<(Outgoing, Vec<String>), String> {
    let params = match params {
        Value::Null => json!({}),
        Value::Object(map) => Value::Object(map.clone()),
        _ => return Err("params 必须是 JSON 对象".to_string()),
    };
    let base_url = http_connector::validate_base_url(&settings.get("baseUrl"))?;
    let origin = origin_of(&base_url).ok_or_else(|| "baseUrl 不合法".to_string())?;
    let path = render_path(&tool.path, &params)?;
    let mut url = format!("{base_url}{path}");
    if !url.starts_with(&origin) || !url[origin.len()..].starts_with('/') {
        return Err("请求地址越过了 baseUrl".to_string());
    }

    let mut pairs: Vec<String> = Vec::new();
    for (key, value) in &tool.query {
        let Some(template) = value.as_str() else {
            return Err(format!("query.{key} 必须是字符串"));
        };
        let rendered = render_string(template, &params, false, &format!("query.{key}"))?;
        if rendered.chars().count() > MAX_RENDERED_QUERY_VALUE_CHARS {
            return Err(format!("query.{key} 替换后过长"));
        }
        pairs.push(format!("{}={}", encode_query(key), encode_query(&rendered)));
    }
    if !pairs.is_empty() {
        url.push('?');
        url.push_str(&pairs.join("&"));
    }

    let mut headers: Vec<(String, String)> = Vec::new();
    for (name, value) in &tool.headers {
        let Some(template) = value.as_str() else {
            return Err(format!("headers.{name} 必须是字符串"));
        };
        let rendered = render_string(template, &params, false, &format!("headers.{name}"))?;
        if rendered.chars().count() > MAX_RENDERED_HEADER_VALUE_CHARS
            || rendered.chars().any(|ch| ch.is_control())
        {
            return Err(format!("headers.{name} 替换后不合法"));
        }
        headers.push((name.clone(), rendered));
    }

    let (auth, secrets) = auth_headers(settings)?;
    for (auth_name, auth_value) in auth {
        headers.retain(|(name, _)| !name.eq_ignore_ascii_case(&auth_name));
        headers.push((auth_name, auth_value));
    }

    let body = match &tool.body {
        None => None,
        Some(template) => {
            if tool.method == "GET" || tool.method == "HEAD" {
                return Err("GET / HEAD 工具不能携带请求体".to_string());
            }
            let rendered = render_body_value(template, &params)?;
            let text = serde_json::to_string(&rendered)
                .map_err(|error| format!("请求体序列化失败：{error}"))?;
            if text.len() > MAX_REQUEST_BODY_BYTES {
                return Err(format!(
                    "请求体超过 {} KiB 上限",
                    MAX_REQUEST_BODY_BYTES / 1024
                ));
            }
            headers.retain(|(name, _)| !name.eq_ignore_ascii_case("Content-Type"));
            headers.push(("Content-Type".into(), "application/json".into()));
            Some(text)
        }
    };

    Ok((
        Outgoing {
            method: tool.method.clone(),
            url,
            headers,
            body,
        },
        secrets,
    ))
}

fn extract_path<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = value;
    for segment in path.split('.') {
        current = match current {
            Value::Object(map) => map.get(segment)?,
            Value::Array(items) => items.get(segment.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(current)
}

fn summarize_value(value: &Value) -> String {
    match value {
        Value::String(text) => {
            let trimmed: String = text.chars().take(SUMMARY_CHARS).collect();
            if trimmed.trim().is_empty() {
                "HTTP 2xx".into()
            } else {
                trimmed
            }
        }
        other => {
            let compact = serde_json::to_string(other).unwrap_or_default();
            compact.chars().take(SUMMARY_CHARS).collect()
        }
    }
}

/// Probe the configured base URL: GET `probePath` with auth, 2xx is connected.
pub fn probe(settings: &Config) -> ProbeOutcome {
    let (outgoing, secrets) = match probe_outgoing(settings) {
        Ok(value) => value,
        Err(error) => return ProbeOutcome::failed(error),
    };
    match send_with_timeout(&outgoing, REQUEST_TIMEOUT, &secrets) {
        Ok((status, _body)) => ProbeOutcome::ok(
            "连接正常",
            vec![format!(
                "GET {} → HTTP {status}",
                outgoing.url
            )],
        ),
        Err(error) => ProbeOutcome::failed(error),
    }
}

/// Run one declared tool.
pub fn call(settings: &Config, tool: &str, params: &Value) -> Result<Value, String> {
    let tools = http_connector::parse_tools(&settings.get("tools"))?;
    let Some(definition) = tools.iter().find(|entry| entry.name == tool) else {
        let names: Vec<&str> = tools.iter().map(|entry| entry.name.as_str()).collect();
        return Err(format!(
            "{tool} 不属于这个连接器（可用：{}）",
            names.join(", ")
        ));
    };
    let (outgoing, secrets) = build_outgoing(settings, definition, params)?;
    let (status, text) = send_with_timeout(&outgoing, REQUEST_TIMEOUT, &secrets)?;
    let parsed: Option<Value> = serde_json::from_str(&text).ok();
    let (data, summary) = match &definition.response_path {
        Some(path) => {
            let Some(found) = parsed.as_ref().and_then(|value| extract_path(value, path)) else {
                return Err(format!("响应中没有字段：{path}"));
            };
            (found.clone(), summarize_value(found))
        }
        None => match parsed {
            Some(value) => {
                let summary = if text.trim().is_empty() {
                    format!("HTTP {status}")
                } else {
                    summarize_value(&value)
                };
                (value, summary)
            }
            None => {
                let summary = if text.trim().is_empty() {
                    format!("HTTP {status}")
                } else {
                    text.chars().take(SUMMARY_CHARS).collect()
                };
                (Value::String(text.clone()), summary)
            }
        },
    };
    let data = scrub_value(&data, &secrets);
    let summary = scrub_text(&summary, &secrets);
    Ok(json!({ "status": status, "data": data, "text": summary }))
}

fn notion_tools_json() -> String {
    serde_json::to_string(&json!([
        {
            "name": "notion_search",
            "description": "搜索可访问的页面与数据库",
            "method": "POST",
            "path": "/v1/search",
            "headers": { "Notion-Version": NOTION_VERSION },
            "body": { "page_size": 10, "query": "{query}" },
            "readOnly": true
        },
        {
            "name": "notion_read_page",
            "description": "读取一个页面的标题与正文块",
            "method": "GET",
            "path": "/v1/pages/{page_id}",
            "headers": { "Notion-Version": NOTION_VERSION },
            "readOnly": true
        },
        {
            "name": "notion_create_page",
            "description": "在指定父页面下新建一页",
            "method": "POST",
            "path": "/v1/pages",
            "headers": { "Notion-Version": NOTION_VERSION },
            "body": {
                "parent": { "page_id": "{parent_id}" },
                "properties": {
                    "title": [{ "type": "text", "text": { "content": "{title}" } }]
                }
            },
            "readOnly": false
        }
    ]))
    .unwrap_or_else(|_| "[]".to_string())
}

/// Built-in `notion-http` preset: a declarative HTTP copy of the static
/// `NOTION` connector's three tools. The static Notion connector is untouched;
/// this template exists to show that a real service can be described as data.
pub(crate) fn notion_http_preset() -> Value {
    json!({
        "id": "notion-http",
        "name": "Notion（HTTP 副本）",
        "kind": "HTTP",
        "description": "用声明式 HTTP 工具复制现有 Notion 连接器的搜索、读页面、建页面三个工具；内置 NOTION 类型保持不变，这只是可保存的示例模板",
        "config": {
            "baseUrl": "https://api.notion.com",
            "authType": "bearer",
            "token": "",
            "username": "",
            "headerName": "",
            "headerValue": "",
            "probePath": "/v1/users/me",
            "tools": notion_tools_json()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"user:pass"), "dXNlcjpwYXNz");
    }

    #[test]
    fn templates_replace_only_declared_placeholders_and_preserve_body_types() {
        let params = json!({ "id": "abc/def", "limit": 5, "flag": true, "filter": { "a": 1 } });
        assert_eq!(
            render_path("/pages/{id}", &params).expect("path"),
            "/pages/abc%2Fdef"
        );
        assert!(render_path("/pages/{missing}", &params).is_err());
        assert!(render_path("/pages/{id}/..", &params).is_err());
        let body = render_body_value(
            &json!({ "id": "{id}", "limit": "{limit}", "flag": "{flag}", "filter": "{filter}", "extra": "x" }),
            &params,
        )
        .expect("body");
        assert_eq!(body["id"], json!("abc/def"));
        assert_eq!(body["limit"], json!(5));
        assert_eq!(body["flag"], json!(true));
        assert_eq!(body["filter"], json!({ "a": 1 }));
    }

    #[test]
    fn read_only_methods_never_carry_a_body() {
        let settings = Config::from_pairs(&[
            ("baseUrl", "http://127.0.0.1:1"),
            ("authType", "none"),
        ]);
        let tool = HttpTool {
            name: "read".into(),
            description: String::new(),
            method: "GET".into(),
            path: "/x".into(),
            query: Default::default(),
            headers: Default::default(),
            body: Some(json!({})),
            read_only: true,
            response_path: None,
        };
        assert!(build_outgoing(&settings, &tool, &json!({})).is_err());
    }

    #[test]
    fn notion_preset_parses_and_marks_the_create_tool_as_write() {
        let preset = notion_http_preset();
        let tools = http_connector::parse_tools(
            preset["config"]["tools"].as_str().expect("tools"),
        )
        .expect("preset tools");
        let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(names, vec!["notion_search", "notion_read_page", "notion_create_page"]);
        assert!(tools[0].read_only);
        assert!(tools[1].read_only);
        assert!(!tools[2].read_only);
    }

    /// Wrapper with a `source` link, mimicking the transport error `ureq`
    /// returns on a non-English Windows locale.
    #[derive(Debug)]
    struct WrappedIo(Box<dyn std::error::Error + 'static>);

    impl std::fmt::Display for WrappedIo {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "Network Error")
        }
    }

    impl std::error::Error for WrappedIo {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(self.0.as_ref())
        }
    }

    #[test]
    fn timeout_source_reads_io_error_kind_when_text_is_localized() {
        let message =
            "由于连接方在一段时间后没有正确答复或连接的主机没有反应，连接尝试失败。 (os error 10060)";
        assert!(!timeout_error_text(message));

        let localized = std::io::Error::new(std::io::ErrorKind::TimedOut, message);
        assert!(timeout_error_source(&WrappedIo(Box::new(localized))));

        // `WSAETIMEDOUT` is also recognized by raw code when no `ErrorKind`
        // mapping is available.
        let raw_os = std::io::Error::from_raw_os_error(WSAETIMEDOUT);
        assert!(timeout_error_source(&WrappedIo(Box::new(raw_os))));

        // A genuine connection failure must not be reported as a timeout.
        let refused = std::io::Error::new(std::io::ErrorKind::ConnectionRefused, message);
        assert!(!timeout_error_source(&WrappedIo(Box::new(refused))));
    }
}
