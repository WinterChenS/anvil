//! Real model verification over an OpenAI-compatible endpoint.
//!
//! The request goes through the operating system's `curl` so the host needs no
//! TLS stack of its own. The credential is written to the child's stdin as a
//! curl config, never to its command line, and never to a log.

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::error::{Error, Result};
use crate::runtime::adapter::ModelVerification;

/// One HTTP answer, body and status.
struct HttpResponse {
    status: u16,
    body: String,
}

/// One way a provider might expose its model list.
struct Candidate {
    label: &'static str,
    url: String,
    headers: Vec<(String, String)>,
}

/// One attempt, kept so a failed sync can say what it tried.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProbeAttempt {
    pub label: String,
    pub url: String,
    pub status: Option<u16>,
    pub models: usize,
    pub detail: Option<String>,
}

/// What a model-list sync found, and everything it tried.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProbeReport {
    pub models: Vec<String>,
    /// The numbers a gateway volunteered for its models, by id.
    ///
    /// Only some do: OpenRouter publishes `context_length`, vLLM
    /// `max_model_len`, others nothing at all. Where the answer is there it is
    /// the most authoritative number available — the route's own limit — so it
    /// travels back with the ids instead of being thrown away.
    pub limits: std::collections::BTreeMap<String, ProbedLimits>,
    pub attempts: Vec<ModelProbeAttempt>,
}

/// The window, output budget and reasoning ladder one model's endpoint claims.
///
/// `reasoning` is `None` when the gateway says nothing about it, which is not
/// the same as "no reasoning": an empty `thinking_levels` with `None` keeps a
/// stored ladder untouched, while an explicit `false` really means `off`.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbedLimits {
    pub context_window: Option<i64>,
    pub max_tokens: Option<i64>,
    pub reasoning: Option<bool>,
    /// Levels the gateway accepts, reduced to the rungs pi itself offers.
    pub thinking_levels: Vec<String>,
}

/// Ask a provider which models it serves.
///
/// Providers disagree about the path, the header and the shape of the answer.
/// This tries the common ones in a fixed order — the declared API first, then
/// the other styles a gateway in front of it may want — and stops at the first
/// answer that contains models. The attempts travel back with the result, so
/// "nothing came back" comes with the list of addresses that were tried rather
/// than a single opaque failure.
pub fn list_models(
    base_url: &str,
    api: &str,
    credential: Option<&str>,
    timeout: Duration,
) -> Result<ModelProbeReport> {
    let base = base_url.trim().trim_end_matches('/');
    if !(base.starts_with("http://") || base.starts_with("https://")) {
        return Err(Error::Rejected(format!(
            "endpoint {base_url:?} is not an http(s) URL"
        )));
    }
    let key = credential.map(str::trim).filter(|value| !value.is_empty());
    let mut report = ModelProbeReport {
        models: Vec::new(),
        limits: std::collections::BTreeMap::new(),
        attempts: Vec::new(),
    };

    for candidate in candidates(base, api, key) {
        if report.attempts.len() >= MAX_LIST_ATTEMPTS {
            break;
        }
        match request("GET", &candidate.url, &candidate.headers, None, timeout) {
            Ok(response) => {
                let models = if (200..300).contains(&response.status) {
                    model_ids(&response.body)
                } else {
                    Vec::new()
                };
                report.attempts.push(ModelProbeAttempt {
                    label: candidate.label.to_string(),
                    url: candidate.url.clone(),
                    status: Some(response.status),
                    models: models.len(),
                    detail: attempt_detail(response.status, models.len()),
                });
                if !models.is_empty() {
                    report.models = models;
                    report.limits = model_limits(&response.body);
                    return Ok(report);
                }
                // A host that does not answer at all will not answer the next
                // path either.
                if response.status == 0 {
                    break;
                }
            }
            Err(error) => {
                report.attempts.push(ModelProbeAttempt {
                    label: candidate.label.to_string(),
                    url: candidate.url.clone(),
                    status: None,
                    models: 0,
                    detail: Some(error.to_string()),
                });
                break;
            }
        }
    }
    Ok(report)
}

const MAX_LIST_ATTEMPTS: usize = 8;

/// The addresses to try, most likely first.
fn candidates(base: &str, api: &str, key: Option<&str>) -> Vec<Candidate> {
    let google = api.starts_with("google") || base.contains("generativelanguage");
    let endpoints: Vec<String> = if google {
        let mut list = vec![format!("{base}/models")];
        if !base.ends_with("/v1beta") && !base.ends_with("/v1") {
            list = vec![
                format!("{base}/v1beta/models"),
                format!("{base}/v1/models"),
            ];
        }
        list
    } else {
        let mut list = vec![format!("{base}/models")];
        // A gateway given as `https://host` (not `https://host/v1`) keeps its
        // list one level down.
        if !base.ends_with("/v1") && !base.contains("/v1/") {
            list.push(format!("{base}/v1/models"));
        }
        list
    };

    let mut styles: Vec<(&'static str, Vec<(String, String)>)> = Vec::new();
    match key {
        None => styles.push(("no credential", Vec::new())),
        Some(key) => {
            if google {
                // Gemini takes the key in a header; no query encoding needed.
                styles.push((
                    "google key header",
                    vec![("x-goog-api-key".to_string(), key.to_string())],
                ));
            }
            if api == "anthropic-messages" {
                styles.push((
                    "anthropic key header",
                    vec![
                        ("x-api-key".to_string(), key.to_string()),
                        ("anthropic-version".to_string(), "2023-06-01".to_string()),
                    ],
                ));
            }
            styles.push((
                "bearer",
                vec![("Authorization".to_string(), format!("Bearer {key}"))],
            ));
            if api != "anthropic-messages" {
                styles.push((
                    "x-api-key",
                    vec![("x-api-key".to_string(), key.to_string())],
                ));
            }
            styles.push(("api-key", vec![("api-key".to_string(), key.to_string())]));
            styles.push(("query key", Vec::new()));
        }
    }

    let mut out: Vec<Candidate> = Vec::new();
    for (label, headers) in &styles {
        for endpoint in &endpoints {
            let mut url = endpoint.clone();
            // The query style appends the key to the URL instead of a header.
            if *label == "query key" {
                if let Some(key) = key {
                    url = format!("{url}?key={}", encode_query(key));
                }
            }
            if out
                .iter()
                .any(|seen| seen.url == url && seen.headers == *headers)
            {
                continue;
            }
            out.push(Candidate {
                label: *label,
                url,
                headers: headers.clone(),
            });
        }
    }

    // Local runtimes: Ollama lists tags without a credential. Cheap, and the
    // one style that works when nothing else does on a developer machine.
    if key.is_none() || base.contains("localhost") || base.contains("127.0.0.1") {
        out.push(Candidate {
            label: "ollama tags",
            url: format!("{base}/api/tags"),
            headers: Vec::new(),
        });
    }
    out
}

fn attempt_detail(status: u16, found: usize) -> Option<String> {
    match status {
        200..=299 if found == 0 => Some("answered, but listed no models".to_string()),
        200..=299 => None,
        401 | 403 => Some("credential rejected".to_string()),
        404 => Some("no model list at this path".to_string()),
        0 => Some("no answer".to_string()),
        other => Some(format!("HTTP {other}")),
    }
}

/// Model ids out of the shapes providers actually return.
/// The numbers a model list advertises for each of its models.
///
/// Gateways spell them differently and most say nothing at all, so every name in
/// common use is tried and an absent number simply does not appear. Nothing is
/// guessed: a wrong window is worse than none, because pi's auto-compaction and
/// the page's gauge both trust it.
fn model_limits(body: &str) -> std::collections::BTreeMap<String, ProbedLimits> {
    let mut out: std::collections::BTreeMap<String, ProbedLimits> =
        std::collections::BTreeMap::new();
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body.trim()) else {
        return out;
    };

    fn number(item: &serde_json::Value, keys: &[&str]) -> Option<i64> {
        for key in keys {
            match item.get(*key) {
                Some(serde_json::Value::Number(number)) => {
                    if let Some(value) = number.as_i64()
                        && value > 0
                    {
                        return Some(value);
                    }
                }
                // Some gateways quote their numbers.
                Some(serde_json::Value::String(text)) => {
                    if let Ok(value) = text.trim().parse::<i64>()
                        && value > 0
                    {
                        return Some(value);
                    }
                }
                _ => {}
            }
        }
        None
    }

    let mut add = |item: &serde_json::Value| {
        let Some(id) = item
            .get("id")
            .or_else(|| item.get("name"))
            .or_else(|| item.get("model"))
            .and_then(serde_json::Value::as_str)
        else {
            return;
        };
        let id = id.trim().trim_start_matches("models/");
        if id.is_empty() {
            return;
        }
        let nested = item.get("top_provider").unwrap_or(&serde_json::Value::Null);
        let context_window = number(
            item,
            &[
                "context_length",
                "context_window",
                "max_context_length",
                "max_model_len",
                "max_input_tokens",
                "contextWindow",
            ],
        )
        .or_else(|| number(nested, &["context_length", "context_window"]));
        let max_tokens = number(
            item,
            &["max_completion_tokens", "max_output_tokens", "maxTokens"],
        )
        .or_else(|| number(nested, &["max_completion_tokens", "max_output_tokens"]));
        let reasoning = item
            .get("reasoning")
            .and_then(serde_json::Value::as_bool)
            .or_else(|| {
                item.get("supports_reasoning")
                    .and_then(serde_json::Value::as_bool)
            });
        let thinking_levels = reasoning_levels(item);
        if context_window.is_none()
            && max_tokens.is_none()
            && reasoning.is_none()
            && thinking_levels.is_empty()
        {
            return;
        }
        out.insert(
            id.to_string(),
            ProbedLimits {
                context_window,
                max_tokens,
                reasoning,
                thinking_levels,
            },
        );
    };

    for key in ["data", "models"] {
        if let Some(items) = value.get(key).and_then(serde_json::Value::as_array) {
            for item in items {
                if item.is_object() {
                    add(item);
                }
            }
        }
    }
    if let Some(items) = value.as_array() {
        for item in items {
            if item.is_object() {
                add(item);
            }
        }
    }
    out
}

/// The reasoning rungs a gateway publishes, reduced to pi's own ladder.
///
/// Gateways spell this as `reasoning_levels: ["low", …]` or as
/// `supported_reasoning_levels: [{ "effort": "low" }, …]`. Both are read, and
/// anything pi cannot send (a gateway's `ultra` or `persistent`) is dropped
/// instead of being written into `models.json` where pi would reject it.
fn reasoning_levels(item: &serde_json::Value) -> Vec<String> {
    let raw = [
        item.get("reasoning_levels"),
        item.get("supported_reasoning_levels"),
        item.get("thinking_levels"),
        item.get("thinkingLevels"),
    ]
    .into_iter()
    .find_map(|item| item.and_then(serde_json::Value::as_array));
    let Some(raw) = raw else {
        return Vec::new();
    };
    let mut seen: Vec<String> = Vec::new();
    for entry in raw {
        let name = entry
            .as_str()
            .or_else(|| {
                entry
                    .get("effort")
                    .or_else(|| entry.get("level"))
                    .and_then(serde_json::Value::as_str)
            })
            .map(str::trim)
            .map(str::to_ascii_lowercase);
        let Some(name) = name else { continue };
        if name.is_empty() || seen.contains(&name) {
            continue;
        }
        seen.push(name);
    }
    crate::model::PI_THINKING_LEVELS
        .iter()
        .filter(|level| seen.iter().any(|name| name == *level))
        .map(|level| (*level).to_string())
        .collect()
}

fn model_ids(body: &str) -> Vec<String> {    let Ok(value) = serde_json::from_str::<serde_json::Value>(body.trim()) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    let mut add = |raw: &str| {
        // Gemini prefixes every name with `models/`; the id the API takes is
        // the part after it.
        let id = raw.trim().trim_start_matches("models/");
        if id.is_empty() || out.iter().any(|seen| seen == id) {
            return;
        }
        out.push(id.to_string());
    };
    let read_items = |items: &[serde_json::Value], add: &mut dyn FnMut(&str)| {
        for item in items {
            if let Some(id) = item.as_str() {
                add(id);
                continue;
            }
            for key in ["id", "name", "model"] {
                if let Some(id) = item.get(key).and_then(serde_json::Value::as_str) {
                    add(id);
                    break;
                }
            }
        }
    };

    if let Some(items) = value.get("data").and_then(serde_json::Value::as_array) {
        read_items(items, &mut add);
    }
    if let Some(items) = value.get("models").and_then(serde_json::Value::as_array) {
        read_items(items, &mut add);
    }
    if let Some(items) = value.as_array() {
        read_items(items, &mut add);
    }
    out
}

/// Percent-encode a query value. Keys are usually `[A-Za-z0-9_-]`, but a
/// gateway may hand out something with a `+` or `/` in it.
fn encode_query(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// POST a one-token chat request and classify the answer.
pub fn openai_chat(
    endpoint: &str,
    model_id: &str,
    credential: Option<&str>,
    timeout: Duration,
) -> Result<ModelVerification> {
    let base = endpoint.trim_end_matches('/');
    if !(base.starts_with("http://") || base.starts_with("https://")) {
        return Err(Error::Rejected(format!(
            "endpoint {endpoint:?} is not an http(s) URL"
        )));
    }
    let url = format!("{base}/chat/completions");
    let body = serde_json::json!({
        "model": model_id,
        "messages": [{"role": "user", "content": "ping"}],
        "max_tokens": 1,
    })
    .to_string();
    let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
    if let Some(credential) = credential {
        headers.push((
            "Authorization".to_string(),
            format!("Bearer {credential}"),
        ));
    }
    let response = request("POST", &url, &headers, Some(&body), timeout)?;
    // A gateway in front of an OpenAI-compatible service sometimes wants the
    // key in `x-api-key` instead of a Bearer token. One retry distinguishes
    // "wrong key" from "wrong header" instead of reporting every such gateway
    // as a rejected credential.
    if matches!(response.status, 401 | 403)
        && let Some(credential) = credential
    {
        let mut retry = vec![("Content-Type".to_string(), "application/json".to_string())];
        retry.push(("x-api-key".to_string(), credential.to_string()));
        let answer = request("POST", &url, &retry, Some(&body), timeout)?;
        if (200..300).contains(&answer.status) {
            return Ok(verification(answer.status));
        }
    }
    Ok(verification(response.status))
}

/// POST a one-token message to an Anthropic-compatible endpoint.
pub fn anthropic_messages(
    endpoint: &str,
    model_id: &str,
    credential: Option<&str>,
    timeout: Duration,
) -> Result<ModelVerification> {
    let base = endpoint.trim_end_matches('/');
    if !(base.starts_with("http://") || base.starts_with("https://")) {
        return Err(Error::Rejected(format!(
            "endpoint {endpoint:?} is not an http(s) URL"
        )));
    }
    let url = format!("{base}/messages");
    let body = serde_json::json!({
        "model": model_id,
        "max_tokens": 1,
        "messages": [{"role": "user", "content": "ping"}],
    })
    .to_string();
    let mut headers = vec![
        ("content-type".to_string(), "application/json".to_string()),
        ("anthropic-version".to_string(), "2023-06-01".to_string()),
    ];
    if let Some(credential) = credential {
        headers.push(("x-api-key".to_string(), credential.to_string()));
    }
    let response = request("POST", &url, &headers, Some(&body), timeout)?;
    if matches!(response.status, 401 | 403)
        && let Some(credential) = credential
    {
        let retry = vec![
            ("content-type".to_string(), "application/json".to_string()),
            ("anthropic-version".to_string(), "2023-06-01".to_string()),
            (
                "Authorization".to_string(),
                format!("Bearer {credential}"),
            ),
        ];
        let answer = request("POST", &url, &retry, Some(&body), timeout)?;
        if (200..300).contains(&answer.status) {
            return Ok(verification(answer.status));
        }
    }
    Ok(verification(response.status))
}

/// POST a one-token response to an OpenAI Responses endpoint.
pub fn openai_responses(
    endpoint: &str,
    model_id: &str,
    credential: Option<&str>,
    timeout: Duration,
) -> Result<ModelVerification> {
    let base = endpoint.trim_end_matches('/');
    if !(base.starts_with("http://") || base.starts_with("https://")) {
        return Err(Error::Rejected(format!(
            "endpoint {endpoint:?} is not an http(s) URL"
        )));
    }
    let url = format!("{base}/responses");
    let body = serde_json::json!({
        "model": model_id,
        "input": "ping",
        "max_output_tokens": 1,
    })
    .to_string();
    let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
    if let Some(credential) = credential {
        headers.push((
            "Authorization".to_string(),
            format!("Bearer {credential}"),
        ));
    }
    let response = request("POST", &url, &headers, Some(&body), timeout)?;
    Ok(verification(response.status))
}

/// Ask Gemini for one token.
pub fn google_generate(
    endpoint: &str,
    model_id: &str,
    credential: Option<&str>,
    timeout: Duration,
) -> Result<ModelVerification> {
    let base = endpoint.trim_end_matches('/');
    if !(base.starts_with("http://") || base.starts_with("https://")) {
        return Err(Error::Rejected(format!(
            "endpoint {endpoint:?} is not an http(s) URL"
        )));
    }
    // A host given without the version segment gets Gemini's stable one.
    let base = if base.ends_with("/v1") || base.ends_with("/v1beta") {
        base.to_string()
    } else {
        format!("{base}/v1beta")
    };
    let url = format!("{base}/models/{model_id}:generateContent");
    let body = serde_json::json!({
        "contents": [{"parts": [{"text": "ping"}]}],
        "generationConfig": {"maxOutputTokens": 1},
    })
    .to_string();
    let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
    if let Some(credential) = credential {
        headers.push(("x-goog-api-key".to_string(), credential.to_string()));
    }
    let response = request("POST", &url, &headers, Some(&body), timeout)?;
    Ok(verification(response.status))
}

/// Classify a status code the way the page reports it.
pub fn verification(status: u16) -> ModelVerification {
    match status {
        200..=299 => ModelVerification {
            ok: true,
            detail: Some(format!("HTTP {status}")),
        },
        401 | 403 => ModelVerification {
            ok: false,
            detail: Some(format!("credential rejected (HTTP {status})")),
        },
        404 => ModelVerification {
            ok: false,
            detail: Some("endpoint or model not found (HTTP 404)".to_string()),
        },
        0 => ModelVerification {
            ok: false,
            detail: Some("no HTTP status; the endpoint did not answer".to_string()),
        },
        other => ModelVerification {
            ok: false,
            detail: Some(format!("upstream answered HTTP {other}")),
        },
    }
}

/// One request through curl. The credential is passed as a header in the
/// child's config on stdin, never on its command line.
fn request(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&str>,
    timeout: Duration,
) -> Result<HttpResponse> {
    let mut config = String::new();
    config.push_str(&format!("url = \"{}\"\n", escape_config(url)));
    config.push_str(&format!("request = \"{method}\"\n"));
    for (name, value) in headers {
        config.push_str(&format!(
            "header = \"{}: {}\"\n",
            escape_config(name),
            escape_config(value)
        ));
    }
    if let Some(body) = body {
        config.push_str(&format!("data = \"{}\"\n", escape_config(body)));
    }
    // A loopback endpoint must not go through an HTTP proxy: the host export in
    // some environments points at a proxy that cannot reach 127.0.0.1.
    if is_loopback(url) {
        config.push_str("noproxy = \"localhost,127.0.0.1,::1\"\n");
    }
    config.push_str("silent\n");
    config.push_str("show-error\n");
    config.push_str("write-out = \"\\n__ANVIL_STATUS__%{http_code}\"\n");
    config.push_str(&format!("max-time = {}\n", timeout.as_secs().max(1)));

    let mut command_line = Command::new(curl_program());
    command_line
        .arg("--config")
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::runtime::process::hide_console(&mut command_line);
    let mut child = command_line
        .spawn()
        .map_err(|error| Error::Io(format!("spawn curl: {error}")))?;
    if let Some(stdin) = child.stdin.as_mut() {
        stdin
            .write_all(config.as_bytes())
            .map_err(|error| Error::Io(format!("write curl config: {error}")))?;
    }
    drop(child.stdin.take());

    let output = child
        .wait_with_output()
        .map_err(|error| Error::Io(format!("wait curl: {error}")))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let marker = "__ANVIL_STATUS__";
    let (body, status) = match stdout.rfind(marker) {
        Some(index) => {
            let tail = stdout[index + marker.len()..].trim();
            let status = tail.parse::<u16>().unwrap_or(0);
            (stdout[..index].trim_end_matches(['\n', '\r']).to_string(), status)
        }
        None => (String::new(), 0),
    };
    Ok(HttpResponse { status, body })
}

fn curl_program() -> String {
    if cfg!(windows) {
        "curl.exe".to_string()
    } else {
        "curl".to_string()
    }
}

/// Whether the request targets the local machine.
fn is_loopback(url: &str) -> bool {
    let rest = url
        .trim_start_matches("http://")
        .trim_start_matches("https://");
    let authority = rest.split('/').next().unwrap_or("");
    let authority = match authority.rsplit_once('@') {
        Some((_userinfo, host)) => host,
        None => authority,
    };
    let host = match authority.strip_prefix('[') {
        // IPv6 literal: `[::1]` or `[::1]:8080`.
        Some(bracketed) => bracketed.split(']').next().unwrap_or(""),
        None => match authority.rsplit_once(':') {
            Some((host, _port)) => host,
            None => authority,
        },
    };
    matches!(host, "localhost" | "127.0.0.1" | "::1")
}

/// curl config values are quoted; only quotes and backslashes need escaping.
fn escape_config(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_http_endpoints() {
        let error = openai_chat("ftp://example.invalid", "m", None, Duration::from_secs(1))
            .expect_err("rejected");
        assert_eq!(error.code(), "rejected");
    }

    #[test]
    fn unreachable_endpoint_is_unverified_not_a_crash() {
        // Port 9 (discard) is closed on the loopback, so curl returns no status.
        let result = openai_chat(
            "http://127.0.0.1:9",
            "demo",
            Some("sk-test"),
            Duration::from_secs(2),
        );
        match result {
            Ok(verification) => assert!(!verification.ok),
            Err(error) => assert!(matches!(error, Error::Io(_))),
        }
    }

    #[test]
    fn reads_the_shapes_providers_use() {
        let openai = r#"{"object":"list","data":[{"id":"gpt-4o"},{"id":"gpt-5"}]}"#;
        assert_eq!(model_ids(openai), vec!["gpt-4o", "gpt-5"]);
        let gemini = r#"{"models":[{"name":"models/gemini-2.5-pro"},{"name":"models/gemini-2.5-flash"}]}"#;
        assert_eq!(
            model_ids(gemini),
            vec!["gemini-2.5-pro", "gemini-2.5-flash"]
        );
        let ollama = r#"{"models":[{"name":"qwen3:latest"},{"name":"llama3.2:latest"}]}"#;
        assert_eq!(model_ids(ollama), vec!["qwen3:latest", "llama3.2:latest"]);
        // Duplicates across both shapes are one model.
        let both = r#"{"data":[{"id":"x"}],"models":[{"id":"x"},{"id":"y"}]}"#;
        assert_eq!(model_ids(both), vec!["x", "y"]);
        assert!(model_ids("not json").is_empty());
        assert!(model_ids(r#"{"data":[]}"#).is_empty());
    }

    #[test]
    fn reads_the_numbers_a_gateway_publishes() {
        // OpenRouter: window at the item, output budget under top_provider.
        let openrouter = r#"{"data":[{"id":"openai/gpt-5","context_length":400000,"top_provider":{"context_length":400000,"max_completion_tokens":128000}},{"id":"acme/small","context_length":32768}]}"#;
        let limits = model_limits(openrouter);
        assert_eq!(
            limits.get("openai/gpt-5"),
            Some(&ProbedLimits {
                context_window: Some(400_000),
                max_tokens: Some(128_000),
                ..ProbedLimits::default()
            })
        );
        assert_eq!(
            limits.get("acme/small"),
            Some(&ProbedLimits {
                context_window: Some(32_768),
                max_tokens: None,
                ..ProbedLimits::default()
            })
        );

        // vLLM spells the window differently and quotes it as a string.
        let vllm = r#"{"data":[{"id":"Qwen3-32B","max_model_len":"65536"}]}"#;
        assert_eq!(
            model_limits(vllm).get("Qwen3-32B").and_then(|row| row.context_window),
            Some(65_536)
        );

        // Gemini's prefixed names are the same ids the list reports.
        let gemini = r#"{"models":[{"name":"models/gemini-2.5-pro","inputTokenLimit":1048576}]}"#;
        assert!(model_limits(gemini).is_empty(), "inputTokenLimit is not a window");

        // Nothing published is nothing invented.
        assert!(model_limits(r#"{"data":[{"id":"gpt-4o"}]}"#).is_empty());
        assert!(model_limits("not json").is_empty());
    }

    /// A gateway that describes its reasoning is the case that made a resync
    /// necessary: the old catalog kept no ladder, and the sync had nowhere to
    /// put the new one.
    #[test]
    fn reads_the_reasoning_ladder_a_gateway_publishes() {
        let body = r#"{"data":[{"id":"thinker","context_length":500000,"max_output_tokens":128000,"reasoning":true,"reasoning_levels":["low","medium","high","xhigh","max","ultra"]},{"id":"plain","context_length":32000,"reasoning":false},{"id":"objects","supported_reasoning_levels":[{"effort":"low"},{"effort":"high"}]}]}"#;
        let limits = model_limits(body);
        let thinker = limits.get("thinker").expect("thinker");
        assert_eq!(thinker.reasoning, Some(true));
        // `ultra` is not a rung pi can send, so it must not reach models.json.
        assert_eq!(
            thinker.thinking_levels,
            ["low", "medium", "high", "xhigh", "max"]
        );
        // An explicit false is a declaration; silence is not.
        assert_eq!(limits.get("plain").expect("plain").reasoning, Some(false));
        assert_eq!(limits.get("objects").expect("objects").thinking_levels, ["low", "high"]);
    }

    #[test]
    fn endpoints_are_tried_without_duplicates_and_in_order() {
        let plan = candidates("https://api.example.com/v1", "openai-completions", Some("k"));
        // The base already ends in /v1: no second level is invented.
        assert!(plan.iter().all(|item| !item.url.contains("/v1/v1")));
        assert_eq!(plan[0].url, "https://api.example.com/v1/models");
        assert_eq!(plan[0].label, "bearer");
        // A second auth style exists for gateways that want the key in a header.
        assert!(plan.iter().any(|item| item.label == "x-api-key"));

        let plan = candidates("https://api.example.com", "openai-completions", Some("k"));
        let urls: Vec<&str> = plan.iter().map(|item| item.url.as_str()).collect();
        let first_v1 = urls
            .iter()
            .position(|url| url.contains("/v1/models"))
            .expect("v1 path");
        let second_base = urls
            .iter()
            .rposition(|url| *url == "https://api.example.com/models")
            .expect("base path");
        // Bearer is tried on both paths before the next header style.
        assert!(first_v1 < second_base);
    }

    #[test]
    fn a_key_with_a_slash_is_percent_encoded() {
        assert_eq!(encode_query("a+b/c"), "a%2Bb%2Fc");
        assert_eq!(encode_query("sk-abc_1"), "sk-abc_1");
    }

    #[test]
    fn a_gateway_that_wants_x_api_key_still_lists_models() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(4) {
                let Ok(mut stream) = stream else { continue };
                let mut buffer = [0u8; 4096];
                let read = stream.read(&mut buffer).unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).to_ascii_lowercase();
                let (status, body) = if request.contains("x-api-key: good") {
                    ("200 OK", r#"{"data":[{"id":"alpha"},{"id":"beta"}]}"#)
                } else {
                    ("401 Unauthorized", r#"{"error":"no"}"#)
                };
                let _ = stream.write_all(
                    format!(
                        "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                );
            }
        });

        let base = format!("http://127.0.0.1:{port}");
        let report = list_models(
            &base,
            "openai-completions",
            Some("good"),
            Duration::from_secs(4),
        )
        .expect("probe");
        assert_eq!(report.models, vec!["alpha", "beta"]);
        // Bearer went first and was refused; the next style found the list.
        assert!(
            report
                .attempts
                .iter()
                .any(|attempt| attempt.status == Some(401)),
            "{:?}",
            report.attempts
        );
    }

    #[test]
    fn detects_loopback_endpoints() {
        assert!(is_loopback("http://127.0.0.1:3425/v1"));
        assert!(is_loopback("http://localhost:8080/v1"));
        assert!(is_loopback("https://[::1]/v1"));
        assert!(!is_loopback("https://api.example.com/v1"));
    }

    #[test]
    fn escapes_quotes_for_curl_config() {
        assert_eq!(escape_config(r#"a"b\c"#), r#"a\"b\\c"#);
    }
}
