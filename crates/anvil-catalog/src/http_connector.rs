//! Pure-data model for the declarative `HTTP` connector kind.
//!
//! An `HTTP` connector stores a base URL, one auth method and a bounded JSON
//! array of tool declarations. The host parses this config to expose dynamic
//! tools and to build requests; keeping the schema and its validation here
//! means the catalogue, the app-action dispatcher and the store all reject the
//! same malformed declarations before a row is written.
//!
//! Tool declarations are data, not code: each one names a method, a relative
//! path, optional query/header templates, an optional JSON body template, a
//! read-only flag and an optional `responsePath`. Only `{name}` placeholders
//! are substituted, and only with caller parameters.

use serde_json::{Map, Value};

pub const MAX_TOOLS: usize = 20;
pub const MAX_TOOLS_JSON_BYTES: usize = 16 * 1024;
pub const MAX_DESCRIPTION_CHARS: usize = 200;
pub const MAX_PATH_CHARS: usize = 512;
pub const MAX_RESPONSE_PATH_CHARS: usize = 128;
pub const MAX_TOOL_ENTRIES: usize = 32;
pub const MAX_TOOL_VALUE_CHARS: usize = 1024;
pub const DEFAULT_PROBE_PATH: &str = "/";

const ALLOWED_METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"];
const ALLOWED_TOOL_KEYS: &[&str] = &[
    "name",
    "description",
    "method",
    "path",
    "query",
    "headers",
    "body",
    "readOnly",
    "responsePath",
];
const ALLOWED_AUTH_TYPES: &[&str] = &["none", "bearer", "header", "basic"];
const FORBIDDEN_HEADER_NAMES: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "content-type",
];

/// One validated tool declaration parsed from `config.tools`.
#[derive(Debug, Clone, PartialEq)]
pub struct HttpTool {
    pub name: String,
    pub description: String,
    pub method: String,
    pub path: String,
    pub query: Map<String, Value>,
    pub headers: Map<String, Value>,
    pub body: Option<Value>,
    pub read_only: bool,
    pub response_path: Option<String>,
}

fn text_field<'a>(config: &'a Map<String, Value>, key: &str) -> &'a str {
    config
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
}

fn kept_secret(saved: Option<&Map<String, Value>>, key: &str) -> bool {
    saved
        .and_then(|saved| saved.get(key))
        .and_then(Value::as_str)
        .is_some_and(|value| !value.trim().is_empty())
}

/// `^[a-z][a-z0-9_]{0,47}$`.
pub fn valid_tool_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    match bytes.next() {
        Some(first) if first.is_ascii_lowercase() => {}
        _ => return false,
    }
    name.len() <= 48 && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

/// Placeholder names inside `{...}`: `^[A-Za-z_][A-Za-z0-9_-]{0,31}$`.
pub fn valid_param_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    name.len() <= 32
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

/// Header names are a restricted token subset; the host owns framing and
/// content-type headers so a declaration cannot break a request apart.
pub fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        && !FORBIDDEN_HEADER_NAMES.contains(&name.to_ascii_lowercase().as_str())
}

fn valid_query_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 64
        && !key.chars().any(|ch| {
            ch.is_control() || matches!(ch, ' ' | '&' | '=' | '#' | '?' | '{' | '}' | '/')
        })
}

/// Validate the placeholder grammar inside a template string: every `{` must
/// close on the same string and contain a valid parameter name.
pub fn validate_placeholders(template: &str, label: &str) -> Result<(), String> {
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            return Err(format!("{label} 的占位符缺少右花括号"));
        };
        let name = &after[..end];
        if !valid_param_name(name) {
            return Err(format!("{label} 的占位符 {{{name}}} 不合法"));
        }
        rest = &after[end + 1..];
    }
    if rest.contains('}') {
        return Err(format!("{label} 的占位符缺少左花括号"));
    }
    Ok(())
}

fn validate_relative_path(path: &str, label: &str, allow_placeholders: bool) -> Result<(), String> {
    if path.is_empty() {
        return Err(format!("{label} 必填"));
    }
    if path.chars().count() > MAX_PATH_CHARS {
        return Err(format!("{label} 不能超过 {MAX_PATH_CHARS} 个字符"));
    }
    if !path.starts_with('/') {
        return Err(format!("{label} 必须以 / 开头"));
    }
    if path.starts_with("//") || path.contains("//") {
        return Err(format!("{label} 不能包含 //"));
    }
    if path.contains("://") {
        return Err(format!("{label} 不能包含协议或主机名"));
    }
    if path.contains('?') || path.contains('#') {
        return Err(format!("{label} 不能包含查询串或片段"));
    }
    if path.chars().any(|ch| ch.is_control() || ch == ' ' || ch == '\\') {
        return Err(format!("{label} 包含非法字符"));
    }
    for segment in path.split('/') {
        if segment == "." || segment == ".." {
            return Err(format!("{label} 不能包含 . 或 .. 路径段"));
        }
    }
    if allow_placeholders {
        validate_placeholders(path, label)?;
    } else if path.contains('{') || path.contains('}') {
        return Err(format!("{label} 不能包含占位符"));
    }
    Ok(())
}

/// Validate and normalise one `baseUrl`. Only absolute `http://`/`https://`
/// URLs without credentials, query strings or fragments are accepted.
pub fn validate_base_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("baseUrl 必填".into());
    }
    if trimmed.chars().count() > 2_048 {
        return Err("baseUrl 过长".into());
    }
    if trimmed.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return Err("baseUrl 包含空白或控制字符".into());
    }
    let lower = trimmed.to_ascii_lowercase();
    let scheme = if lower.starts_with("https://") {
        "https"
    } else if lower.starts_with("http://") {
        "http"
    } else {
        return Err("baseUrl 只支持 http:// 或 https://".into());
    };
    if trimmed.contains('?') || trimmed.contains('#') {
        return Err("baseUrl 不能包含查询串或片段".into());
    }
    let after_scheme = &trimmed[scheme.len() + 3..];
    if after_scheme.is_empty() {
        return Err("baseUrl 缺少主机名".into());
    }
    if after_scheme.contains('@') {
        return Err("baseUrl 不能包含用户名或密码".into());
    }
    let (authority, path) = match after_scheme.find('/') {
        Some(index) => (&after_scheme[..index], &after_scheme[index..]),
        None => (after_scheme, ""),
    };
    if authority.is_empty() {
        return Err("baseUrl 缺少主机名".into());
    }
    if let Some(stripped) = authority.strip_prefix('[') {
        // IPv6 literal, optional `:port`.
        let Some(end) = stripped.find(']') else {
            return Err("baseUrl 的 IPv6 地址不完整".into());
        };
        let inside = &stripped[..end];
        if inside.is_empty()
            || !inside
                .chars()
                .all(|ch| ch.is_ascii_hexdigit() || ch == ':' || ch == '.')
        {
            return Err("baseUrl 的主机名不合法".into());
        }
        let tail = &stripped[end + 1..];
        if !tail.is_empty() {
            let Some(port) = tail.strip_prefix(':') else {
                return Err("baseUrl 的主机名不合法".into());
            };
            validate_port(port)?;
        }
    } else {
        let (name, port) = match authority.rsplit_once(':') {
            Some((name, port)) => (name, Some(port)),
            None => (authority, None),
        };
        if name.is_empty()
            || !name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '.')
            || name.starts_with('.')
            || name.ends_with('.')
            || name.contains("..")
        {
            return Err("baseUrl 的主机名不合法".into());
        }
        if let Some(port) = port {
            validate_port(port)?;
        }
    }
    if !path.is_empty() {
        validate_relative_path(path, "baseUrl 路径", false)?;
    }
    let mut out = format!("{scheme}://{after_scheme}");
    while out.ends_with('/') {
        out.pop();
    }
    Ok(out)
}

fn validate_port(port: &str) -> Result<(), String> {
    let value: u32 = port
        .parse()
        .map_err(|_| "baseUrl 的端口不合法".to_string())?;
    if value == 0 || value > 65_535 {
        return Err("baseUrl 的端口不合法".into());
    }
    Ok(())
}

fn validate_string_map(
    value: &Value,
    label: &str,
    key_ok: fn(&str) -> bool,
) -> Result<Map<String, Value>, String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("{label} 必须是 JSON 对象"))?;
    if object.len() > MAX_TOOL_ENTRIES {
        return Err(format!("{label} 最多 {MAX_TOOL_ENTRIES} 项"));
    }
    let mut out = Map::new();
    for (key, raw) in object {
        if !key_ok(key) {
            return Err(format!("{label} 的键 {key} 不合法"));
        }
        let Some(text) = raw.as_str() else {
            return Err(format!("{label}.{key} 必须是字符串"));
        };
        if text.chars().count() > MAX_TOOL_VALUE_CHARS {
            return Err(format!("{label}.{key} 不能超过 {MAX_TOOL_VALUE_CHARS} 个字符"));
        }
        if text.chars().any(|ch| ch.is_control()) {
            return Err(format!("{label}.{key} 不能包含控制字符"));
        }
        validate_placeholders(text, &format!("{label}.{key}"))?;
        out.insert(key.clone(), Value::String(text.to_string()));
    }
    Ok(out)
}

fn validate_response_path(path: &str) -> Result<(), String> {
    if path.chars().count() > MAX_RESPONSE_PATH_CHARS {
        return Err(format!("responsePath 不能超过 {MAX_RESPONSE_PATH_CHARS} 个字符"));
    }
    if path.is_empty() || path.starts_with('.') || path.ends_with('.') || path.contains("..") {
        return Err("responsePath 不合法".into());
    }
    for segment in path.split('.') {
        if segment.is_empty()
            || !segment
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
        {
            return Err("responsePath 不合法".into());
        }
    }
    Ok(())
}

fn validate_tool(value: &Value, index: usize) -> Result<HttpTool, String> {
    let prefix = format!("tools[{index}]");
    let Some(object) = value.as_object() else {
        return Err(format!("{prefix} 必须是 JSON 对象"));
    };
    for key in object.keys() {
        if !ALLOWED_TOOL_KEYS.contains(&key.as_str()) {
            return Err(format!("{prefix} 包含未知字段 {key}"));
        }
    }
    let name = object
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !valid_tool_name(name) {
        return Err(format!(
            "{prefix}.name 必须匹配 ^[a-z][a-z0-9_]{{0,47}}$"
        ));
    }
    let description = match object.get("description") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.trim().to_string(),
        Some(_) => return Err(format!("{prefix}.description 必须是字符串")),
    };
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(format!("{prefix}.description 不能超过 {MAX_DESCRIPTION_CHARS} 个字符"));
    }
    if description.chars().any(char::is_control) {
        return Err(format!("{prefix}.description 不能包含控制字符"));
    }
    let method = object
        .get("method")
        .and_then(Value::as_str)
        .map(|value| value.trim().to_ascii_uppercase())
        .unwrap_or_default();
    if !ALLOWED_METHODS.contains(&method.as_str()) {
        return Err(format!(
            "{prefix}.method 只能是 {}",
            ALLOWED_METHODS.join(" / ")
        ));
    }
    let path = object
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    validate_relative_path(path, &format!("{prefix}.path"), true)?;

    let read_only = match object.get("readOnly") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err(format!("{prefix}.readOnly 必须是布尔值")),
    };
    let response_path = match object.get("responsePath") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.trim().is_empty() => None,
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            validate_response_path(trimmed)?;
            Some(trimmed.to_string())
        }
        Some(_) => return Err(format!("{prefix}.responsePath 必须是字符串")),
    };
    let query = match object.get("query") {
        None | Some(Value::Null) => Map::new(),
        Some(value) => validate_string_map(value, &format!("{prefix}.query"), valid_query_key)?,
    };
    let headers = match object.get("headers") {
        None | Some(Value::Null) => Map::new(),
        Some(value) => validate_string_map(value, &format!("{prefix}.headers"), valid_header_name)?,
    };
    let body = match object.get("body") {
        None | Some(Value::Null) => None,
        Some(value) => {
            if method == "GET" || method == "HEAD" {
                return Err(format!("{prefix}：GET / HEAD 工具不能声明 body"));
            }
            Some(value.clone())
        }
    };
    Ok(HttpTool {
        name: name.to_string(),
        description,
        method,
        path: path.to_string(),
        query,
        headers,
        body,
        read_only,
        response_path,
    })
}

/// Parse `config.tools`: bounded JSON array of declarations, unique names.
pub fn parse_tools(raw: &str) -> Result<Vec<HttpTool>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("tools 必填：请填写 JSON 数组".into());
    }
    if trimmed.len() > MAX_TOOLS_JSON_BYTES {
        return Err(format!("tools JSON 不能超过 {} KiB", MAX_TOOLS_JSON_BYTES / 1024));
    }
    if trimmed.contains('\0') {
        return Err("tools 不能包含 NUL 字节".into());
    }
    let value: Value = serde_json::from_str(trimmed).map_err(|error| format!("tools 不是合法 JSON：{error}"))?;
    let items = value
        .as_array()
        .ok_or_else(|| "tools 必须是 JSON 数组".to_string())?;
    if items.is_empty() {
        return Err("tools 至少需要声明一个工具".into());
    }
    if items.len() > MAX_TOOLS {
        return Err(format!("tools 最多 {MAX_TOOLS} 个工具"));
    }
    let mut tools = Vec::with_capacity(items.len());
    let mut names = std::collections::BTreeSet::new();
    for (index, item) in items.iter().enumerate() {
        let tool = validate_tool(item, index)?;
        if !names.insert(tool.name.clone()) {
            return Err(format!("tools[{}].name 重复：{}", index, tool.name));
        }
        tools.push(tool);
    }
    Ok(tools)
}

/// Validate the whole HTTP config. Secret fields fall back to the stored row
/// when the draft leaves them blank, matching the other connector kinds.
pub fn validate_config(
    config: &Map<String, Value>,
    saved: Option<&Map<String, Value>>,
) -> Result<(), String> {
    let base_url = text_field(config, "baseUrl");
    if base_url.is_empty() {
        return Err("baseUrl 必填".into());
    }
    validate_base_url(base_url)?;
    let auth_type = {
        let raw = text_field(config, "authType").to_ascii_lowercase();
        if raw.is_empty() { "none".to_string() } else { raw }
    };
    if !ALLOWED_AUTH_TYPES.contains(&auth_type.as_str()) {
        return Err("authType 只能是 none / bearer / header / basic".into());
    }
    let token = text_field(config, "token");
    let token_set = !token.is_empty() || kept_secret(saved, "token");
    match auth_type.as_str() {
        "bearer" | "basic" => {
            if !token_set {
                return Err("token 必填（当前认证方式需要）".into());
            }
        }
        "header" => {
            let header_name = text_field(config, "headerName");
            if header_name.is_empty() {
                return Err("headerName 必填（authType=header）".into());
            }
            if !valid_header_name(header_name) {
                return Err("headerName 不是合法的请求头名称".into());
            }
            if text_field(config, "headerValue").is_empty() && !kept_secret(saved, "headerValue") {
                return Err("headerValue 必填（authType=header）".into());
            }
        }
        _ => {}
    }
    if auth_type == "basic" && text_field(config, "username").is_empty() {
        return Err("username 必填（authType=basic）".into());
    }
    let probe_path = text_field(config, "probePath");
    if !probe_path.is_empty() {
        validate_relative_path(probe_path, "probePath", false)?;
    }
    let tools = text_field(config, "tools");
    if tools.is_empty() {
        return Err("tools 必填：请填写 JSON 数组".into());
    }
    parse_tools(tools)?;
    Ok(())
}

/// Keep only the HTTP fields, trim them and carry saved secrets forward.
pub fn normalize_config(
    config: &Map<String, Value>,
    saved: Option<&Map<String, Value>>,
) -> Map<String, Value> {
    let mut out = Map::new();
    let base_url = text_field(config, "baseUrl");
    let base_url = base_url.trim_end_matches('/').to_string();
    out.insert("baseUrl".into(), Value::String(base_url));
    let auth_type = text_field(config, "authType").to_ascii_lowercase();
    out.insert(
        "authType".into(),
        Value::String(if auth_type.is_empty() { "none".into() } else { auth_type }),
    );
    let probe_path = text_field(config, "probePath");
    out.insert(
        "probePath".into(),
        Value::String(if probe_path.is_empty() {
            DEFAULT_PROBE_PATH.to_string()
        } else {
            probe_path.to_string()
        }),
    );
    for key in ["username", "headerName"] {
        out.insert(key.into(), Value::String(text_field(config, key).to_string()));
    }
    for key in ["token", "headerValue"] {
        let value = text_field(config, key);
        let kept = if value.is_empty() { saved.and_then(|row| row.get(key)).and_then(Value::as_str).map(str::trim).unwrap_or("") } else { value };
        out.insert(key.into(), Value::String(kept.to_string()));
    }
    out.insert("tools".into(), Value::String(text_field(config, "tools").to_string()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn config(pairs: &[(&str, &str)]) -> Map<String, Value> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), Value::String((*value).to_string())))
            .collect()
    }

    const BASIC_TOOLS: &str = r#"[{"name":"list_contacts","description":"列出联系人","method":"GET","path":"/contacts","query":{"limit":"{limit}"},"readOnly":true}]"#;

    #[test]
    fn base_url_accepts_only_http_and_https_without_credentials() {
        assert_eq!(
            validate_base_url("https://api.example.com/").expect("https"),
            "https://api.example.com"
        );
        assert_eq!(
            validate_base_url("http://127.0.0.1:8080/api/").expect("local"),
            "http://127.0.0.1:8080/api"
        );
        for bad in [
            "",
            "ftp://example.com",
            "file:///etc/passwd",
            "https://user:pass@example.com",
            "https://example.com?x=1",
            "https://example.com/#frag",
            "https://",
            "http://example.com:0",
            "https://example.com/a/../b",
            "example.com",
        ] {
            assert!(validate_base_url(bad).is_err(), "should reject {bad}");
        }
    }

    #[test]
    fn tools_parse_templates_and_flags() {
        let tools = parse_tools(BASIC_TOOLS).expect("tools");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "list_contacts");
        assert_eq!(tools[0].method, "GET");
        assert!(tools[0].read_only);
        assert_eq!(tools[0].query.get("limit").and_then(Value::as_str), Some("{limit}"));
    }

    #[test]
    fn tools_reject_bad_names_unknown_keys_schemes_and_writes_with_get_body() {
        for bad in [
            r#"[]"#,
            r#"{}"#,
            r#"[{"name":"Bad","method":"GET","path":"/x"}]"#,
            r#"[{"name":"ok","method":"GET","path":"/x","extra":1}]"#,
            r#"[{"name":"ok","method":"GET","path":"x"}]"#,
            r#"[{"name":"ok","method":"GET","path":"//evil"}]"#,
            r#"[{"name":"ok","method":"GET","path":"/a/../b"}]"#,
            r#"[{"name":"ok","method":"GET","path":"https://evil/x"}]"#,
            r#"[{"name":"ok","method":"TRACE","path":"/x"}]"#,
            r#"[{"name":"ok","method":"GET","path":"/x","body":{"a":1}}]"#,
            r#"[{"name":"ok","method":"GET","path":"/x"},{"name":"ok","method":"POST","path":"/y"}]"#,
            r#"[{"name":"ok","method":"GET","path":"/x","responsePath":"a..b"}]"#,
            r#"[{"name":"ok","method":"GET","path":"/x","headers":{"Host":"evil"}}]"#,
        ] {
            assert!(parse_tools(bad).is_err(), "should reject {bad}");
        }
    }

    #[test]
    fn validation_enforces_auth_specific_secrets_and_keeps_saved_tokens() {
        let draft = config(&[("baseUrl", "http://127.0.0.1:1"), ("authType", "bearer"), ("tools", BASIC_TOOLS)]);
        assert!(validate_config(&draft, None).is_err());

        let saved = config(&[("token", "stored")]);
        assert!(validate_config(&draft, Some(&saved)).is_ok());
        let normalized = normalize_config(&draft, Some(&saved));
        assert_eq!(normalized.get("token").and_then(Value::as_str), Some("stored"));
        assert_eq!(normalized.get("probePath").and_then(Value::as_str), Some("/"));

        let header = config(&[
            ("baseUrl", "http://127.0.0.1:1"),
            ("authType", "header"),
            ("headerName", "X-Key"),
            ("headerValue", "secret"),
            ("tools", BASIC_TOOLS),
        ]);
        assert!(validate_config(&header, None).is_ok());
        let missing = config(&[
            ("baseUrl", "http://127.0.0.1:1"),
            ("authType", "header"),
            ("headerName", "X-Key"),
            ("tools", BASIC_TOOLS),
        ]);
        assert!(validate_config(&missing, None).is_err());

        let basic = config(&[
            ("baseUrl", "http://127.0.0.1:1"),
            ("authType", "basic"),
            ("token", "secret"),
            ("tools", BASIC_TOOLS),
        ]);
        assert!(validate_config(&basic, None).is_err());
    }

    #[test]
    fn tools_json_size_and_count_are_bounded() {
        let mut tools = Vec::new();
        for index in 0..=MAX_TOOLS {
            tools.push(json!({"name": format!("tool_{index}"), "method": "GET", "path": "/x"}));
        }
        let error = parse_tools(&serde_json::to_string(&tools).expect("json")).unwrap_err();
        assert!(error.contains("最多"), "{error}");
        let big = format!(
            r#"[{{"name":"big","method":"GET","path":"/x","description":"{}"}}]"#,
            "x".repeat(MAX_TOOLS_JSON_BYTES)
        );
        assert!(parse_tools(&big).is_err());
    }
}
