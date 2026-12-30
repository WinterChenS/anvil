//! OpenAPI 3 subset → declarative `HTTP` connector config.
//!
//! Only the pieces a declarative connector can honestly represent are
//! converted: `servers[0].url`, path operations (GET/POST/PUT/PATCH/DELETE/
//! HEAD), required query parameters, a one-level JSON request body template,
//! `x-anvil-response-path`, and one supported security scheme (HTTP bearer,
//! HTTP basic, or an API key header). Unsupported constructs are ignored, not
//! invented; secrets are never read from or written into the spec.

use std::collections::{BTreeMap, BTreeSet};

use anvil_catalog::http_connector::{self, MAX_TOOLS_JSON_BYTES};
use serde_json::{Map, Value};

pub(crate) const MAX_OPENAPI_DOCUMENT_BYTES: usize = 512 * 1024;
const MAX_OPERATIONS: usize = 30;
const MAX_DESCRIPTION_CHARS: usize = 200;
const MAX_PARAMETERS_PER_OPERATION: usize = 32;

/// Caller overrides that take precedence over values derived from the spec.
#[derive(Debug, Clone, Default)]
pub(crate) struct OpenApiOverrides {
    pub base_url: Option<String>,
    pub auth_type: Option<String>,
    pub token: Option<String>,
    pub username: Option<String>,
    pub header_name: Option<String>,
    pub header_value: Option<String>,
    pub probe_path: Option<String>,
}

fn nonempty(value: Option<String>) -> Option<String> {
    value
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

fn truncate_chars(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

fn sanitize_param(raw: &str) -> String {
    let trimmed = raw.trim();
    if http_connector::valid_param_name(trimmed) {
        return trimmed.to_string();
    }
    let mut cleaned = String::new();
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            cleaned.push(ch);
        } else {
            cleaned.push('_');
        }
    }
    while cleaned.starts_with("__") {
        cleaned.remove(0);
    }
    if cleaned.is_empty() {
        cleaned.push_str("param");
    }
    if !cleaned
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_')
    {
        cleaned.insert(0, '_');
    }
    truncate_chars(&cleaned, 32)
}

fn sanitize_tool_name(raw: &str) -> String {
    let mut cleaned = String::new();
    let mut previous_lower_or_digit = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_uppercase() {
            // Keep camelCase operationIds readable: createContact → create_contact.
            if previous_lower_or_digit && !cleaned.ends_with('_') {
                cleaned.push('_');
            }
            cleaned.push(ch.to_ascii_lowercase());
            previous_lower_or_digit = false;
        } else if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            cleaned.push(ch);
            previous_lower_or_digit = true;
        } else {
            if !cleaned.ends_with('_') {
                cleaned.push('_');
            }
            previous_lower_or_digit = false;
        }
    }
    let trimmed = cleaned.trim_matches('_').to_string();
    let mut name = if trimmed.is_empty() {
        "operation".to_string()
    } else if trimmed
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_lowercase())
    {
        trimmed
    } else {
        format!("op_{trimmed}")
    };
    if name.len() > 48 {
        name.truncate(48);
    }
    name
}

fn fallback_tool_name(method: &str, path: &str) -> String {
    let mut raw = format!("{method}_{path}");
    if raw.len() > 48 {
        raw.truncate(48);
    }
    sanitize_tool_name(&raw)
}

fn unique_tool_name(base: &str, used: &mut BTreeSet<String>) -> String {
    if used.insert(base.to_string()) {
        return base.to_string();
    }
    let mut index = 2usize;
    loop {
        let suffix = format!("_{index}");
        let keep = 48usize.saturating_sub(suffix.len());
        let stem: String = base.chars().take(keep).collect();
        let candidate = format!("{stem}{suffix}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        index += 1;
    }
}

fn scalar_to_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(if *flag { "true" } else { "false" }.to_string()),
        _ => None,
    }
}

/// Derive one auth method from `components.securitySchemes`. Only the first
/// supported scheme is used; secrets are never part of the schema.
fn security_defaults(document: &Value) -> (String, String) {
    let schemes = document
        .get("components")
        .and_then(|components| components.get("securitySchemes"))
        .and_then(Value::as_object);
    let Some(schemes) = schemes else {
        return ("none".into(), String::new());
    };
    let supports = |name: &str| -> Option<(String, String)> {
        let scheme = schemes.get(name)?.as_object()?;
        let kind = scheme.get("type").and_then(Value::as_str).unwrap_or("");
        if kind == "http" {
            let http = scheme.get("scheme").and_then(Value::as_str).unwrap_or("");
            if http.eq_ignore_ascii_case("bearer") {
                return Some(("bearer".into(), String::new()));
            }
            if http.eq_ignore_ascii_case("basic") {
                return Some(("basic".into(), String::new()));
            }
        }
        if kind == "apiKey" && scheme.get("in").and_then(Value::as_str) == Some("header") {
            let name = scheme.get("name").and_then(Value::as_str).unwrap_or("").trim();
            if http_connector::valid_header_name(name) {
                return Some(("header".into(), name.to_string()));
            }
        }
        None
    };
    if let Some(referenced) = document
        .get("security")
        .and_then(Value::as_array)
        .and_then(|entries| entries.first())
        .and_then(Value::as_object)
    {
        for name in referenced.keys() {
            if let Some(found) = supports(name) {
                return found;
            }
        }
    }
    for name in schemes.keys() {
        if let Some(found) = supports(name) {
            return found;
        }
    }
    ("none".into(), String::new())
}

fn derive_servers_url(document: &Value) -> Option<String> {
    let raw = document
        .get("servers")
        .and_then(Value::as_array)
        .and_then(|servers| servers.first())
        .and_then(|server| server.get("url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|url| !url.is_empty())?;
    Some(raw.to_string())
}

fn collect_parameters(operation: &Map<String, Value>, path_item: &Map<String, Value>) -> Vec<Map<String, Value>> {
    let mut out = Vec::new();
    for source in [path_item.get("parameters"), operation.get("parameters")] {
        let Some(items) = source.and_then(Value::as_array) else {
            continue;
        };
        for item in items {
            if let Some(object) = item.as_object() {
                if object.contains_key("$ref") {
                    continue;
                }
                out.push(object.clone());
            }
        }
    }
    out
}

/// Build the request body template from a JSON schema in one level.
fn body_template(schema: &Value) -> Option<Value> {
    let properties = schema.get("properties").and_then(Value::as_object)?;
    if properties.is_empty() {
        return None;
    }
    let mut body = Map::new();
    for (name, property) in properties {
        let param = sanitize_param(name);
        let nested = property.get("properties").and_then(Value::as_object);
        match nested {
            Some(children) if !children.is_empty() => {
                let mut child_map = Map::new();
                for child in children.keys() {
                    let child_param = sanitize_param(&format!("{name}_{child}"));
                    child_map.insert(child.clone(), Value::String(format!("{{{child_param}}}")));
                }
                body.insert(name.clone(), Value::Object(child_map));
            }
            _ => {
                body.insert(name.clone(), Value::String(format!("{{{param}}}")));
            }
        }
    }
    Some(Value::Object(body))
}

fn body_param_info(schema: &Value) -> Vec<String> {
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for (name, property) in properties {
        match property.get("properties").and_then(Value::as_object) {
            Some(children) if !children.is_empty() => {
                for child in children.keys() {
                    names.push(format!("{name}_{child}"));
                }
            }
            _ => names.push(sanitize_param(name)),
        }
    }
    names
}

fn rewrite_path_placeholders(path: &str, mapping: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(path.len());
    let mut rest = path;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            out.push('{');
            rest = after;
            continue;
        };
        let raw = &after[..end];
        match mapping.get(raw) {
            Some(name) => {
                out.push('{');
                out.push_str(name);
                out.push('}');
            }
            None => {
                out.push('{');
                out.push_str(raw);
                out.push('}');
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Convert one parsed OpenAPI 3 document into an HTTP connector config map.
pub(crate) fn convert(document: &Value, overrides: &OpenApiOverrides) -> Result<Map<String, Value>, String> {
    let Some(root) = document.as_object() else {
        return Err("OpenAPI 文档必须是 JSON 对象".to_string());
    };
    let version = root.get("openapi").and_then(Value::as_str).unwrap_or("");
    if !version.starts_with("3.") {
        return Err("只支持 OpenAPI 3.x 文档（缺少 openapi: 3.x）".to_string());
    }
    let paths = root
        .get("paths")
        .and_then(Value::as_object)
        .ok_or_else(|| "OpenAPI 文档缺少 paths 对象".to_string())?;

    let override_base = nonempty(overrides.base_url.clone());
    let base_url = match &override_base {
        Some(url) => http_connector::validate_base_url(url)?,
        None => {
            let Some(server) = derive_servers_url(document) else {
                return Err("OpenAPI 文档缺少 servers[0].url，请通过 baseUrl 指定接口地址".to_string());
            };
            if server.contains('{') {
                return Err("OpenAPI servers[0].url 含变量，请通过 baseUrl 指定接口地址".to_string());
            }
            if server.starts_with('/') {
                return Err("OpenAPI servers[0].url 是相对路径，请通过 baseUrl 指定完整 http(s) 地址".to_string());
            }
            http_connector::validate_base_url(&server)?
        }
    };

    let methods = ["get", "post", "put", "patch", "delete", "head"];
    let mut operations: Vec<(String, String, &Map<String, Value>, Map<String, Value>)> = Vec::new();
    for (path, item) in paths {
        let Some(path_item) = item.as_object() else {
            continue;
        };
        for method in methods {
            let Some(operation) = path_item.get(method).and_then(Value::as_object) else {
                continue;
            };
            operations.push((
                path.clone(),
                method.to_ascii_uppercase(),
                operation,
                path_item.clone(),
            ));
        }
    }
    operations.sort_by(|left, right| (&left.0, &left.1).cmp(&(&right.0, &right.1)));
    if operations.is_empty() {
        return Err("OpenAPI 文档没有任何可转换的操作（get/post/put/patch/delete/head）".to_string());
    }
    if operations.len() > MAX_OPERATIONS {
        return Err(format!(
            "OpenAPI 文档操作数超过上限 {MAX_OPERATIONS}（共 {} 个）",
            operations.len()
        ));
    }

    let mut used_names = BTreeSet::new();
    let mut tools: Vec<Value> = Vec::with_capacity(operations.len());
    for (path, method, operation, path_item) in operations {
        let raw_operation_id = operation
            .get("operationId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let base_name = match raw_operation_id {
            Some(id) => sanitize_tool_name(id),
            None => fallback_tool_name(&method, &path),
        };
        let name = unique_tool_name(&base_name, &mut used_names);

        let mut path_mapping: BTreeMap<String, String> = BTreeMap::new();
        {
            let mut rest = path.as_str();
            while let Some(start) = rest.find('{') {
                let after = &rest[start + 1..];
                let Some(end) = after.find('}') else {
                    break;
                };
                let raw = &after[..end];
                if !raw.is_empty() {
                    path_mapping
                        .entry(raw.to_string())
                        .or_insert_with(|| sanitize_param(raw));
                }
                rest = &after[end + 1..];
            }
        }
        let converted_path = rewrite_path_placeholders(&path, &path_mapping);

        let parameters = collect_parameters(operation, &path_item);
        if parameters.len() > MAX_PARAMETERS_PER_OPERATION {
            return Err(format!(
                "操作 {name} 的参数超过上限 {MAX_PARAMETERS_PER_OPERATION}"
            ));
        }
        let mut query = Map::new();
        let mut required_names: Vec<String> = Vec::new();
        let mut optional_names: Vec<String> = Vec::new();
        for parameter in parameters {
            let location = parameter.get("in").and_then(Value::as_str).unwrap_or("");
            let raw_name = parameter.get("name").and_then(Value::as_str).unwrap_or("");
            if raw_name.is_empty() {
                continue;
            }
            let param_name = if location == "path" {
                path_mapping
                    .get(raw_name)
                    .cloned()
                    .unwrap_or_else(|| sanitize_param(raw_name))
            } else {
                sanitize_param(raw_name)
            };
            let required = parameter.get("required").and_then(Value::as_bool).unwrap_or(location == "path");
            if location == "query" {
                let default = parameter.get("schema").and_then(|schema| schema.get("default"));
                if required {
                    query.insert(raw_name.to_string(), Value::String(format!("{{{param_name}}}")));
                } else if let Some(value) = default.and_then(scalar_to_string) {
                    query.insert(raw_name.to_string(), Value::String(value));
                }
            }
            if location == "query" {
                if required {
                    required_names.push(param_name);
                } else {
                    optional_names.push(param_name);
                }
            } else if location == "header" {
                // Header parameters are documented in the description only;
                // the declaration template keeps caller control over values.
                optional_names.push(param_name);
            }
        }

        let mut description = operation
            .get("summary")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .or_else(|| {
                operation
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
            })
            .unwrap_or("")
            .chars()
            .filter(|ch| !ch.is_control())
            .collect::<String>();

        let mut body_schema: Option<Value> = None;
        let read_only = method == "GET" || method == "HEAD";
        if !read_only {
            if let Some(schema) = operation
                .get("requestBody")
                .and_then(|body| body.get("content"))
                .and_then(|content| content.get("application/json"))
                .and_then(|media| media.get("schema"))
            {
                if schema.get("properties").and_then(Value::as_object).is_some() {
                    body_schema = Some(schema.clone());
                }
            }
        }
        let mut body_param_names: Vec<String> = Vec::new();
        if let Some(schema) = &body_schema {
            body_param_names = body_param_info(schema);
        }

        let mut metadata: Vec<String> = Vec::new();
        if !required_names.is_empty() {
            metadata.push(format!("必填参数：{}", required_names.join("、")));
        }
        if !optional_names.is_empty() {
            metadata.push(format!("可选参数：{}", optional_names.join("、")));
        }
        if !body_param_names.is_empty() {
            metadata.push(format!("请求体参数：{}", body_param_names.join("、")));
        }
        let base_budget = if metadata.is_empty() {
            MAX_DESCRIPTION_CHARS
        } else {
            120
        };
        description = truncate_chars(description.trim(), base_budget);
        if !metadata.is_empty() {
            let joined = format!("{}（{}）", description, metadata.join("；"));
            description = truncate_chars(&joined, MAX_DESCRIPTION_CHARS);
        }
        if description.is_empty() {
            description = name.clone();
        }

        let mut tool = Map::new();
        tool.insert("name".into(), Value::String(name.clone()));
        tool.insert("description".into(), Value::String(description));
        tool.insert("method".into(), Value::String(method));
        tool.insert("path".into(), Value::String(converted_path));
        if !query.is_empty() {
            tool.insert("query".into(), Value::Object(query));
        }
        if let Some(schema) = &body_schema {
            if let Some(body) = body_template(schema) {
                tool.insert("body".into(), body);
            }
        }
        tool.insert("readOnly".into(), Value::Bool(read_only));
        if let Some(response_path) = operation
            .get("x-anvil-response-path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            tool.insert("responsePath".into(), Value::String(response_path.to_string()));
        }
        tools.push(Value::Object(tool));
    }

    let tools_json = serde_json::to_string(&tools)
        .map_err(|error| format!("工具定义序列化失败：{error}"))?;
    if tools_json.len() > MAX_TOOLS_JSON_BYTES {
        return Err(format!(
            "转换后的工具定义超过 {} KiB 上限",
            MAX_TOOLS_JSON_BYTES / 1024
        ));
    }
    if let Err(error) = http_connector::parse_tools(&tools_json) {
        // Surface the same validation message the save path would use.
        return Err(error);
    }

    let (derived_auth, derived_header) = security_defaults(document);
    let auth_type = nonempty(overrides.auth_type.clone()).unwrap_or(derived_auth);
    let header_name = nonempty(overrides.header_name.clone()).unwrap_or_else(|| {
        if auth_type == "header" {
            derived_header
        } else {
            String::new()
        }
    });
    let probe_path = nonempty(overrides.probe_path.clone()).unwrap_or_else(|| "/".into());

    let mut config = Map::new();
    config.insert("baseUrl".into(), Value::String(base_url));
    config.insert("authType".into(), Value::String(auth_type));
    config.insert(
        "token".into(),
        Value::String(nonempty(overrides.token.clone()).unwrap_or_default()),
    );
    config.insert(
        "username".into(),
        Value::String(nonempty(overrides.username.clone()).unwrap_or_default()),
    );
    config.insert("headerName".into(), Value::String(header_name));
    config.insert(
        "headerValue".into(),
        Value::String(nonempty(overrides.header_value.clone()).unwrap_or_default()),
    );
    config.insert("probePath".into(), Value::String(probe_path));
    config.insert("tools".into(), Value::String(tools_json));
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn minimal_spec() -> Value {
        json!({
            "openapi": "3.0.0",
            "servers": [{ "url": "https://api.example.test/" }],
            "paths": {
                "/contacts/{id}": {
                    "get": {
                        "operationId": "Get Contact!",
                        "summary": "读取联系人",
                        "parameters": [
                            { "name": "id", "in": "path", "required": true, "schema": { "type": "string" } },
                            { "name": "verbose", "in": "query", "schema": { "type": "boolean", "default": "yes" } },
                            { "name": "limit", "in": "query", "required": true, "schema": { "type": "integer" } }
                        ],
                        "responses": { "200": { "description": "ok" } }
                    }
                },
                "/contacts": {
                    "post": {
                        "operationId": "createContact",
                        "requestBody": {
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "object",
                                        "properties": {
                                            "name": { "type": "string" },
                                            "owner": {
                                                "type": "object",
                                                "properties": { "id": { "type": "string" } }
                                            }
                                        }
                                    }
                                }
                            }
                        },
                        "x-anvil-response-path": "data.id"
                    }
                }
            }
        })
    }

    #[test]
    fn converts_paths_parameters_style_and_body_templates() {
        let config = convert(&minimal_spec(), &OpenApiOverrides::default()).expect("config");
        assert_eq!(config["baseUrl"], json!("https://api.example.test"));
        assert_eq!(config["authType"], json!("none"));
        let tools = http_connector::parse_tools(config["tools"].as_str().expect("tools")).expect("tools");
        assert_eq!(tools.len(), 2);
        // Sorted by (path, method): `/contacts` sorts before `/contacts/{id}`.
        let post = &tools[0];
        assert_eq!(post.name, "create_contact");
        assert_eq!(post.method, "POST");
        assert!(!post.read_only);
        assert_eq!(post.response_path.as_deref(), Some("data.id"));
        let body = post.body.as_ref().expect("body");
        assert_eq!(body["name"], json!("{name}"));
        assert_eq!(body["owner"]["id"], json!("{owner_id}"));
        let get = &tools[1];
        assert_eq!(get.name, "get_contact");
        assert_eq!(get.method, "GET");
        assert_eq!(get.path, "/contacts/{id}");
        assert!(get.read_only);
        assert_eq!(get.query.get("limit"), Some(&json!("{limit}")));
        assert_eq!(get.query.get("verbose"), Some(&json!("yes")));
    }

    #[test]
    fn maps_security_schemes_and_caller_overrides() {
        let mut spec = minimal_spec();
        spec["components"] = json!({
            "securitySchemes": {
                "api": { "type": "apiKey", "in": "header", "name": "X-API-Key" }
            }
        });
        let config = convert(&spec, &OpenApiOverrides::default()).expect("config");
        assert_eq!(config["authType"], json!("header"));
        assert_eq!(config["headerName"], json!("X-API-Key"));
        assert_eq!(config["headerValue"], json!(""));

        let overridden = convert(
            &spec,
            &OpenApiOverrides {
                base_url: Some("http://127.0.0.1:9".into()),
                auth_type: Some("bearer".into()),
                token: Some("secret-token".into()),
                ..Default::default()
            },
        )
        .expect("override");
        assert_eq!(overridden["baseUrl"], json!("http://127.0.0.1:9"));
        assert_eq!(overridden["authType"], json!("bearer"));
        assert_eq!(overridden["token"], json!("secret-token"));
        assert_eq!(overridden["headerName"], json!(""));

        let mut bearer = minimal_spec();
        bearer["components"] = json!({
            "securitySchemes": { "b": { "type": "http", "scheme": "bearer" } }
        });
        assert_eq!(
            convert(&bearer, &OpenApiOverrides::default()).expect("bearer")["authType"],
            json!("bearer")
        );
    }

    #[test]
    fn sanitizes_and_dedupes_operation_names() {
        let spec = json!({
            "openapi": "3.0.0",
            "servers": [{ "url": "https://api.example.test" }],
            "paths": {
                "/a": {
                    "get": { "operationId": "list items" },
                    "post": { "operationId": "list items" }
                },
                "/b/{page-id}": {
                    "get": {}
                }
            }
        });
        let config = convert(&spec, &OpenApiOverrides::default()).expect("config");
        let tools = http_connector::parse_tools(config["tools"].as_str().expect("tools")).expect("tools");
        let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(names, vec!["list_items", "list_items_2", "get_b_page_id"]);
        assert_eq!(tools[2].path, "/b/{page-id}");
    }

    #[test]
    fn rejects_invalid_documents_and_bounds() {
        let overrides = OpenApiOverrides {
            base_url: Some("https://api.example.test".into()),
            ..Default::default()
        };
        assert!(convert(&json!("nope"), &overrides).is_err());
        assert!(convert(&json!({ "openapi": "2.0", "paths": {} }), &overrides).is_err());
        assert!(convert(&json!({ "openapi": "3.0.0", "paths": {} }), &overrides).is_err());
        assert!(
            convert(
                &json!({ "openapi": "3.0.0", "paths": { "/x": { "get": {} } } }),
                &OpenApiOverrides::default()
            )
            .is_err(),
            "missing servers without override"
        );
        let mut paths = Map::new();
        for index in 0..31 {
            paths.insert(
                format!("/p{index}"),
                json!({ "get": { "operationId": format!("op{index}") } }),
            );
        }
        let too_many = json!({ "openapi": "3.0.0", "paths": paths });
        let error = convert(&too_many, &overrides).unwrap_err();
        assert!(error.contains("超过上限"), "{error}");
    }
}
