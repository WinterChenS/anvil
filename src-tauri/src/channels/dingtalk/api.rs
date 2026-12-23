//! DingTalk HTTP OpenAPI client: accessToken cache, Stream registration and
//! robot message sending.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use anvil_catalog::channel::ChannelRecord;
use serde_json::{Value, json};

use crate::channels::dingtalk::protocol::PeerKind;
use crate::channels::split::{DEFAULT_MAX_CHARS, split_text};

/// DingTalk OpenAPI base URL.
pub const DEFAULT_API_BASE: &str = "https://api.dingtalk.com";
/// DingTalk legacy OAPI base URL (media uploads in phase two).
pub const DEFAULT_OAPI_BASE: &str = "https://oapi.dingtalk.com";

/// Resolved DingTalk robot credentials and endpoint overrides.
#[derive(Debug, Clone)]
pub struct DingTalkConfig {
    pub app_key: String,
    pub app_secret: String,
    pub robot_code: String,
    pub api_base: String,
    pub oapi_base: String,
}

impl DingTalkConfig {
    pub fn new(
        app_key: impl Into<String>,
        app_secret: impl Into<String>,
        robot_code: impl Into<String>,
        api_base: impl Into<String>,
        oapi_base: impl Into<String>,
    ) -> Self {
        Self {
            app_key: app_key.into(),
            app_secret: app_secret.into(),
            robot_code: robot_code.into(),
            api_base: api_base.into(),
            oapi_base: oapi_base.into(),
        }
    }

    pub fn from_channel(channel: &ChannelRecord) -> Result<Self, String> {
        let app_key = channel.config_string("appKey");
        if app_key.is_empty() {
            return Err("钉钉渠道缺少 appKey".to_string());
        }
        let app_secret = channel.config_string("appSecret");
        if app_secret.is_empty() {
            return Err("钉钉渠道缺少 appSecret".to_string());
        }
        let robot_code = channel.config_string("robotCode");
        if robot_code.is_empty() {
            return Err("钉钉渠道缺少 robotCode".to_string());
        }
        Ok(Self::new(
            app_key,
            app_secret,
            robot_code,
            DEFAULT_API_BASE,
            DEFAULT_OAPI_BASE,
        ))
    }
}

/// The WebSocket endpoint and one-time ticket returned by Stream open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamEndpoint {
    pub url: String,
    pub ticket: String,
}

struct CachedToken {
    token: String,
    expires_at: Instant,
}

struct RequestError {
    status: Option<u16>,
    code: String,
    message: String,
    raw: String,
    invalid_token: bool,
}

impl RequestError {
    fn transport(raw: String) -> Self {
        Self {
            status: None,
            code: String::new(),
            message: String::new(),
            raw,
            invalid_token: false,
        }
    }

    fn render(&self, config: &DingTalkConfig, tokens: &[&str]) -> String {
        let mut text = match self.status {
            Some(status) => {
                let code = self.code.trim();
                let message = self.message.trim();
                if !code.is_empty() || !message.is_empty() {
                    match (code.is_empty(), message.is_empty()) {
                        (false, false) => format!("HTTP {status}: {code} {message}"),
                        (false, true) => format!("HTTP {status}: {code}"),
                        (true, false) => format!("HTTP {status}: {message}"),
                        (true, true) => format!("HTTP {status}"),
                    }
                } else if !self.raw.trim().is_empty() {
                    format!("HTTP {status}: {}", self.raw.trim())
                } else {
                    format!("HTTP {status}")
                }
            }
            None => self.raw.clone(),
        };
        if !config.app_secret.is_empty() {
            text = text.replace(&config.app_secret, "[REDACTED]");
        }
        for token in tokens {
            if !token.is_empty() {
                text = text.replace(token, "[REDACTED]");
            }
        }
        text
    }
}

fn parse_request_error(status: u16, raw: String) -> RequestError {
    let value: Option<Value> = serde_json::from_str(&raw).ok();
    let mut code = value
        .as_ref()
        .and_then(|value| value.get("code"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if code.is_empty() {
        if let Some(errcode) = value.as_ref().and_then(|value| value.get("errcode")) {
            if let Some(number) = errcode.as_i64() {
                code = number.to_string();
            }
        }
    }
    let mut message = value
        .as_ref()
        .and_then(|value| value.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if message.is_empty() {
        if let Some(fallback) = value.as_ref().and_then(|value| {
            value
                .get("errmsg")
                .or_else(|| value.get("msg"))
                .and_then(Value::as_str)
        }) {
            message = fallback.to_string();
        }
    }
    let lower = code.to_ascii_lowercase();
    let invalid_token = status == 401
        || lower == "invalidauthentication"
        || lower.contains("invalidauthentication")
        || lower.contains("token.invalid");
    RequestError {
        status: Some(status),
        code,
        message,
        raw,
        invalid_token,
    }
}

/// Request body for `POST /v1.0/oauth2/accessToken`.
pub fn access_token_body(app_key: &str, app_secret: &str) -> Value {
    json!({"appKey": app_key, "appSecret": app_secret})
}

/// Request body for `POST /v1.0/gateway/connections/open`.
pub fn stream_open_body(config: &DingTalkConfig) -> Value {
    json!({
        "clientId": config.app_key,
        "clientSecret": config.app_secret,
        "ua": format!("anvil/{}", env!("CARGO_PKG_VERSION")),
        "subscriptions": [{
            "type": "CALLBACK",
            "topic": "/v1.0/im/bot/messages/get",
        }],
    })
}

/// Whether a reply should use `sampleMarkdown` instead of `sampleText`.
pub fn looks_like_markdown(text: &str) -> bool {
    text.contains('\n') || text.contains("**") || text.contains("```") || text.contains('[')
}

/// Build the OpenAPI send path and JSON body for a direct or group peer.
pub fn send_request_body(
    robot_code: &str,
    peer_kind: PeerKind,
    peer_key: &str,
    text: &str,
) -> Result<(&'static str, Value), String> {
    let robot_code = robot_code.trim();
    if robot_code.is_empty() {
        return Err("钉钉渠道缺少 robotCode".to_string());
    }
    let peer_key = peer_key.trim();
    if peer_key.is_empty() {
        return Err("钉钉消息缺少接收方".to_string());
    }
    let markdown = looks_like_markdown(text);
    let msg_key = if markdown {
        "sampleMarkdown"
    } else {
        "sampleText"
    };
    let param = if markdown {
        json!({"title": "Anvil", "text": text})
    } else {
        json!({"content": text})
    };
    let msg_param = serde_json::to_string(&param)
        .map_err(|error| format!("钉钉消息参数序列化失败：{error}"))?;
    match peer_kind {
        PeerKind::Direct => Ok((
            "/v1.0/robot/oToMessages/batchSend",
            json!({
                "robotCode": robot_code,
                "userIds": [peer_key],
                "msgKey": msg_key,
                "msgParam": msg_param,
            }),
        )),
        PeerKind::Group => Ok((
            "/v1.0/robot/groupMessages/send",
            json!({
                "robotCode": robot_code,
                "openConversationId": peer_key,
                "msgKey": msg_key,
                "msgParam": msg_param,
            }),
        )),
    }
}

/// DingTalk HTTP API client with an in-process accessToken cache.
pub struct DingTalkApi {
    config: DingTalkConfig,
    agent: ureq::Agent,
    token: Mutex<Option<CachedToken>>,
}

impl DingTalkApi {
    pub fn new(config: DingTalkConfig) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(20))
            .build();
        Self {
            config,
            agent,
            token: Mutex::new(None),
        }
    }

    fn post_json(
        &self,
        path: &str,
        body: &Value,
        token: Option<&str>,
    ) -> Result<Value, RequestError> {
        let url = format!("{}{}", self.config.api_base.trim_end_matches('/'), path);
        let mut request = self
            .agent
            .post(&url)
            .set("Content-Type", "application/json");
        if let Some(token) = token {
            request = request.set("x-acs-dingtalk-access-token", token);
        }
        let payload = serde_json::to_string(body)
            .map_err(|error| RequestError::transport(format!("钉钉请求参数序列化失败：{error}")))?;
        let response = match request.send_string(&payload) {
            Ok(response) => response,
            Err(ureq::Error::Status(status, response)) => {
                let raw = response.into_string().unwrap_or_default();
                return Err(parse_request_error(status, raw));
            }
            Err(ureq::Error::Transport(error)) => {
                return Err(RequestError::transport(format!("请求钉钉失败：{error}")));
            }
        };
        let status = response.status();
        let text = response
            .into_string()
            .map_err(|error| RequestError::transport(format!("读取钉钉响应失败：{error}")))?;
        if !(200..300).contains(&status) {
            return Err(parse_request_error(status, text));
        }
        serde_json::from_str(&text).map_err(|error| RequestError {
            status: Some(status),
            code: "invalidResponse".to_string(),
            message: format!("钉钉响应不是合法 JSON：{error}"),
            raw: text,
            invalid_token: false,
        })
    }

    fn store_token(&self, token: String, expire_in: u64) {
        let ttl = expire_in.saturating_sub(120);
        let mut guard = self.token.lock().unwrap_or_else(|error| error.into_inner());
        *guard = if ttl == 0 {
            None
        } else {
            Some(CachedToken {
                token,
                expires_at: Instant::now() + Duration::from_secs(ttl),
            })
        };
    }

    fn fetch_access_token(&self) -> Result<String, String> {
        let body = access_token_body(&self.config.app_key, &self.config.app_secret);
        let value = self
            .post_json("/v1.0/oauth2/accessToken", &body, None)
            .map_err(|error| error.render(&self.config, &[]))?;
        let token = value
            .get("accessToken")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .ok_or_else(|| "钉钉 accessToken 响应缺少 accessToken".to_string())?
            .to_string();
        let expire_in = value
            .get("expireIn")
            .and_then(|value| {
                value
                    .as_u64()
                    .or_else(|| value.as_f64().map(|number| number.max(0.0) as u64))
            })
            .unwrap_or(7200);
        self.store_token(token.clone(), expire_in);
        Ok(token)
    }

    /// Validate credentials by fetching a fresh access token, bypassing cache.
    pub fn preflight(&self) -> Result<(), String> {
        self.fetch_access_token().map(|_| ())
    }

    pub fn access_token(&self) -> Result<String, String> {
        {
            let guard = self.token.lock().unwrap_or_else(|error| error.into_inner());
            if let Some(cached) = guard.as_ref() {
                if Instant::now() < cached.expires_at {
                    return Ok(cached.token.clone());
                }
            }
        }
        self.fetch_access_token()
    }

    fn invalidate_token(&self, token: &str) {
        let mut guard = self.token.lock().unwrap_or_else(|error| error.into_inner());
        if guard.as_ref().is_some_and(|cached| cached.token == token) {
            *guard = None;
        }
    }

    pub fn register_stream(&self) -> Result<StreamEndpoint, String> {
        let body = stream_open_body(&self.config);
        let value = self
            .post_json("/v1.0/gateway/connections/open", &body, None)
            .map_err(|error| error.render(&self.config, &[]))?;
        let url = value
            .get("endpoint")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| "钉钉 Stream 注册响应缺少 endpoint".to_string())?
            .to_string();
        let ticket = value
            .get("ticket")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| "钉钉 Stream 注册响应缺少 ticket".to_string())?
            .to_string();
        Ok(StreamEndpoint { url, ticket })
    }

    fn send_once(&self, path: &str, body: &Value) -> Result<(), String> {
        let token = self.access_token()?;
        match self.post_json(path, body, Some(&token)) {
            Ok(_) => Ok(()),
            Err(error) if error.invalid_token => {
                self.invalidate_token(&token);
                let fresh = self.access_token()?;
                match self.post_json(path, body, Some(&fresh)) {
                    Ok(_) => Ok(()),
                    Err(error) => Err(error.render(&self.config, &[&token, &fresh])),
                }
            }
            Err(error) => Err(error.render(&self.config, &[&token])),
        }
    }

    pub fn send_text(&self, peer_kind: PeerKind, peer_key: &str, text: &str) -> Result<(), String> {
        let parts = split_text(text, DEFAULT_MAX_CHARS);
        if parts.is_empty() {
            return Err("钉钉消息内容为空".to_string());
        }
        for part in parts {
            let (path, body) =
                send_request_body(&self.config.robot_code, peer_kind, peer_key, &part)?;
            self.send_once(path, &body)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anvil_catalog::channel::ChannelRecord;
    use serde_json::{Map, Value, json};
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    #[derive(Debug, Clone)]
    struct Recorded {
        path: String,
        headers: String,
        body: String,
    }

    impl Recorded {
        fn header(&self, name: &str) -> Option<String> {
            let wanted = name.to_ascii_lowercase();
            self.headers.lines().find_map(|line| {
                let (key, value) = line.split_once(':')?;
                if key.trim().to_ascii_lowercase() == wanted {
                    Some(value.trim().to_string())
                } else {
                    None
                }
            })
        }
    }

    struct Fixture {
        base: String,
        requests: Arc<Mutex<Vec<Recorded>>>,
        stop: Arc<AtomicBool>,
        addr: SocketAddr,
        handle: Option<JoinHandle<()>>,
    }

    fn read_request(stream: &mut TcpStream) -> Option<Recorded> {
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let header_end = loop {
            let read = stream.read(&mut buf).ok()?;
            if read == 0 {
                return None;
            }
            raw.extend_from_slice(&buf[..read]);
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let headers = String::from_utf8_lossy(&raw[..header_end]).to_string();
        let first = headers.lines().next().unwrap_or("");
        let path = first.split_whitespace().nth(1).unwrap_or("").to_string();
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (key, value) = line.split_once(':')?;
                if key.trim().eq_ignore_ascii_case("content-length") {
                    value.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);
        while raw.len() < header_end + content_length {
            let read = stream.read(&mut buf).ok()?;
            if read == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..read]);
        }
        let body_end = raw.len().min(header_end + content_length);
        Some(Recorded {
            path,
            headers,
            body: String::from_utf8_lossy(&raw[header_end..body_end]).to_string(),
        })
    }

    impl Fixture {
        fn start<F>(responder: F) -> Self
        where
            F: Fn(usize, &Recorded) -> (u16, String) + Send + 'static,
        {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let requests = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let recorded = requests.clone();
            let stop_thread = stop.clone();
            let handle = thread::spawn(move || {
                let mut index = 0usize;
                while let Ok((mut stream, _)) = listener.accept() {
                    if stop_thread.load(Ordering::Relaxed) {
                        break;
                    }
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let Some(request) = read_request(&mut stream) else {
                        continue;
                    };
                    recorded.lock().unwrap().push(request.clone());
                    let (status, body) = responder(index, &request);
                    index += 1;
                    let response = format!(
                        "HTTP/1.1 {status} TEST\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.flush();
                }
            });
            Self {
                base: format!("http://{addr}"),
                requests,
                stop,
                addr,
                handle: Some(handle),
            }
        }

        fn requests(&self) -> Vec<Recorded> {
            self.requests.lock().unwrap().clone()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            let _ = TcpStream::connect(self.addr);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn channel(config: Value) -> ChannelRecord {
        let config: Map<String, Value> = config.as_object().cloned().unwrap_or_default();
        ChannelRecord {
            id: "ch_test".to_string(),
            kind: "DINGTALK_BOT".to_string(),
            name: "test".to_string(),
            agent_id: "agent-1".to_string(),
            config,
            enabled: true,
            status: "stopped".to_string(),
            last_error: None,
            last_connected_at: None,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-01T00:00:00Z".to_string(),
        }
    }

    fn token_response(token: &str) -> (u16, String) {
        (
            200,
            json!({"accessToken": token, "expireIn": 7200}).to_string(),
        )
    }

    #[test]
    fn send_bodies_match_dingtalk_openapi_shape() {
        let (path, body) =
            send_request_body("ding-robot", PeerKind::Direct, "staff-1", "hello").unwrap();
        assert_eq!(path, "/v1.0/robot/oToMessages/batchSend");
        assert_eq!(body["robotCode"], "ding-robot");
        assert_eq!(body["userIds"], json!(["staff-1"]));
        assert_eq!(body["msgKey"], "sampleText");
        assert_eq!(body["msgParam"], "{\"content\":\"hello\"}");

        let (path, body) =
            send_request_body("ding-robot", PeerKind::Group, "cid-1", "**标题**\n内容").unwrap();
        assert_eq!(path, "/v1.0/robot/groupMessages/send");
        assert_eq!(body["robotCode"], "ding-robot");
        assert_eq!(body["openConversationId"], "cid-1");
        assert_eq!(body["msgKey"], "sampleMarkdown");
        assert!(body["msgParam"].is_string());
        let param: Value = serde_json::from_str(body["msgParam"].as_str().unwrap()).unwrap();
        assert_eq!(param["title"], "Anvil");
        assert_eq!(param["text"], "**标题**\n内容");

        for markdown in ["line1\nline2", "**bold**", "```code```", "[label](url)"] {
            let (_, body) = send_request_body("r", PeerKind::Group, "cid-1", markdown).unwrap();
            assert_eq!(body["msgKey"], "sampleMarkdown", "text: {markdown}");
        }
        for plain in ["hello", "plain text with *star*"] {
            let (_, body) = send_request_body("r", PeerKind::Direct, "staff-1", plain).unwrap();
            assert_eq!(body["msgKey"], "sampleText", "text: {plain}");
        }

        assert_eq!(access_token_body("key", "secret")["appKey"], "key");
        assert_eq!(access_token_body("key", "secret")["appSecret"], "secret");

        let cfg = DingTalkConfig::new("k", "s", "r", "http://localhost", "http://localhost");
        let stream = stream_open_body(&cfg);
        assert_eq!(stream["clientId"], "k");
        assert_eq!(stream["clientSecret"], "s");
        assert!(stream["ua"].as_str().unwrap().starts_with("anvil/"));
        assert_eq!(stream["subscriptions"][0]["type"], "CALLBACK");
        assert_eq!(
            stream["subscriptions"][0]["topic"],
            "/v1.0/im/bot/messages/get"
        );
    }

    #[test]
    fn from_channel_reads_required_fields_and_rejects_missing_ones() {
        let record = channel(json!({
            "appKey": " app-key ",
            "appSecret": "app-secret",
            "robotCode": "robot-code",
            "allowedStaffIds": "staff-1"
        }));
        let cfg = DingTalkConfig::from_channel(&record).unwrap();
        assert_eq!(cfg.app_key, "app-key");
        assert_eq!(cfg.app_secret, "app-secret");
        assert_eq!(cfg.robot_code, "robot-code");
        assert_eq!(cfg.api_base, DEFAULT_API_BASE);
        assert_eq!(cfg.oapi_base, DEFAULT_OAPI_BASE);

        let missing = channel(json!({
            "appKey": "app-key",
            "appSecret": "",
            "robotCode": "robot-code"
        }));
        let error = DingTalkConfig::from_channel(&missing).unwrap_err();
        assert!(error.contains("appSecret"), "{error}");
    }

    #[test]
    fn preflight_success_fetches_token_and_updates_cache() {
        let fixture = Fixture::start(|_, req| {
            if req.path == "/v1.0/oauth2/accessToken" {
                token_response("preflight-token")
            } else {
                (200, json!({"processQueryKey": "ok"}).to_string())
            }
        });
        let config = DingTalkConfig::new(
            "app-key",
            "secret-xyz",
            "robot",
            fixture.base.clone(),
            fixture.base.clone(),
        );
        let api = DingTalkApi::new(config);
        api.preflight().unwrap();

        let requests = fixture.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].path, "/v1.0/oauth2/accessToken");
        let body: Value = serde_json::from_str(&requests[0].body).unwrap();
        assert_eq!(body["appKey"], "app-key");
        assert_eq!(body["appSecret"], "secret-xyz");

        // The preflight token is cached, so a following send does not fetch again.
        api.send_text(PeerKind::Direct, "staff-1", "hello").unwrap();
        let requests = fixture.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.path == "/v1.0/oauth2/accessToken")
                .count(),
            1
        );
        let send = requests
            .iter()
            .find(|request| request.path == "/v1.0/robot/oToMessages/batchSend")
            .unwrap();
        assert_eq!(
            send.header("x-acs-dingtalk-access-token").as_deref(),
            Some("preflight-token")
        );
    }

    #[test]
    fn preflight_reports_real_dingtalk_error_without_leaking_secret() {
        let fixture = Fixture::start(|_, _| {
            (
                400,
                json!({"code": "invalidClientIdOrSecret", "message": "bad credentials"})
                    .to_string(),
            )
        });
        let config = DingTalkConfig::new(
            "app-key",
            "secret-xyz",
            "robot",
            fixture.base.clone(),
            fixture.base.clone(),
        );
        let api = DingTalkApi::new(config);
        let err = api.preflight().unwrap_err();
        assert!(err.contains("invalidClientIdOrSecret"), "{err}");
        assert!(err.contains("bad credentials"), "{err}");
        assert!(err.contains("400"), "{err}");
        assert!(!err.contains("secret-xyz"), "{err}");
    }

    #[test]
    fn token_is_cached_and_two_sends_fetch_token_once() {
        let fixture = Fixture::start(|idx, req| {
            if req.path == "/v1.0/oauth2/accessToken" {
                token_response(&format!("tok-{idx}"))
            } else {
                (200, json!({"processQueryKey": "ok"}).to_string())
            }
        });
        let config = DingTalkConfig::new(
            "app-key",
            "secret-xyz",
            "robot",
            fixture.base.clone(),
            fixture.base.clone(),
        );
        let api = DingTalkApi::new(config);
        api.send_text(PeerKind::Direct, "staff-1", "hello").unwrap();
        api.send_text(PeerKind::Direct, "staff-1", "again").unwrap();

        let requests = fixture.requests();
        let token_reqs: Vec<_> = requests
            .iter()
            .filter(|r| r.path == "/v1.0/oauth2/accessToken")
            .collect();
        let send_reqs: Vec<_> = requests
            .iter()
            .filter(|r| r.path == "/v1.0/robot/oToMessages/batchSend")
            .collect();
        assert_eq!(token_reqs.len(), 1);
        assert_eq!(send_reqs.len(), 2);
        for req in send_reqs {
            assert_eq!(
                req.header("x-acs-dingtalk-access-token").as_deref(),
                Some("tok-0")
            );
            let body: Value = serde_json::from_str(&req.body).unwrap();
            assert_eq!(body["robotCode"], "robot");
            assert_eq!(body["msgKey"], "sampleText");
        }
    }

    #[test]
    fn send_retries_once_after_401_with_fresh_token() {
        let fixture = Fixture::start(|idx, req| {
            if req.path == "/v1.0/oauth2/accessToken" {
                token_response(&format!("tok-{idx}"))
            } else {
                let send_index = idx - 1;
                if send_index == 0 {
                    (
                        401,
                        json!({"code": "InvalidAuthentication", "message": "token invalid"})
                            .to_string(),
                    )
                } else {
                    (200, json!({"processQueryKey": "ok"}).to_string())
                }
            }
        });
        let config = DingTalkConfig::new(
            "app-key",
            "secret-xyz",
            "robot",
            fixture.base.clone(),
            fixture.base.clone(),
        );
        let api = DingTalkApi::new(config);
        api.send_text(PeerKind::Group, "cid-1", "hello").unwrap();

        let requests = fixture.requests();
        let token_reqs: Vec<_> = requests
            .iter()
            .filter(|r| r.path == "/v1.0/oauth2/accessToken")
            .collect();
        let send_reqs: Vec<_> = requests
            .iter()
            .filter(|r| r.path == "/v1.0/robot/groupMessages/send")
            .collect();
        assert_eq!(token_reqs.len(), 2);
        assert_eq!(send_reqs.len(), 2);
        assert_eq!(
            send_reqs[0]
                .header("x-acs-dingtalk-access-token")
                .as_deref(),
            Some("tok-0")
        );
        assert_eq!(
            send_reqs[1]
                .header("x-acs-dingtalk-access-token")
                .as_deref(),
            Some("tok-2")
        );
        let body: Value = serde_json::from_str(&send_reqs[1].body).unwrap();
        assert_eq!(body["openConversationId"], "cid-1");
    }

    #[test]
    fn send_retries_once_after_token_invalid_error_and_error_hides_token() {
        let fixture = Fixture::start(|idx, req| {
            if req.path == "/v1.0/oauth2/accessToken" {
                token_response(&format!("tok-{idx}"))
            } else {
                let send_index = idx - 1;
                if send_index == 0 {
                    (
                        400,
                        json!({
                            "code": "invalidParameter.token.invalid",
                            "message": "token expired"
                        })
                        .to_string(),
                    )
                } else {
                    (200, json!({"processQueryKey": "ok"}).to_string())
                }
            }
        });
        let config = DingTalkConfig::new(
            "app-key",
            "secret-xyz",
            "robot",
            fixture.base.clone(),
            fixture.base.clone(),
        );
        let api = DingTalkApi::new(config);
        api.send_text(PeerKind::Direct, "staff-1", "hello").unwrap();
        let requests = fixture.requests();
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.path == "/v1.0/oauth2/accessToken")
                .count(),
            2
        );
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.path == "/v1.0/robot/oToMessages/batchSend")
                .count(),
            2
        );

        let failing = Fixture::start(|_, req| {
            if req.path == "/v1.0/oauth2/accessToken" {
                token_response("sensitive-token")
            } else {
                (
                    401,
                    json!({"code": "InvalidAuthentication", "message": "sensitive-token bad"})
                        .to_string(),
                )
            }
        });
        let config = DingTalkConfig::new(
            "app-key",
            "secret-xyz",
            "robot",
            failing.base.clone(),
            failing.base.clone(),
        );
        let api = DingTalkApi::new(config);
        let error = api
            .send_text(PeerKind::Direct, "staff-1", "hello")
            .unwrap_err();
        assert!(error.contains("InvalidAuthentication"), "{error}");
        assert!(!error.contains("secret-xyz"), "{error}");
        assert!(!error.contains("sensitive-token"), "{error}");
    }

    #[test]
    fn register_stream_posts_open_request_and_reads_endpoint_ticket() {
        let fixture = Fixture::start(|_, _| {
            (
                200,
                json!({"endpoint": "wss://example.invalid/connect", "ticket": "ticket-1"})
                    .to_string(),
            )
        });
        let config = DingTalkConfig::new(
            "app-key",
            "secret-xyz",
            "robot",
            fixture.base.clone(),
            fixture.base.clone(),
        );
        let api = DingTalkApi::new(config);
        let endpoint = api.register_stream().unwrap();
        assert_eq!(endpoint.url, "wss://example.invalid/connect");
        assert_eq!(endpoint.ticket, "ticket-1");

        let requests = fixture.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].path, "/v1.0/gateway/connections/open");
        let body: Value = serde_json::from_str(&requests[0].body).unwrap();
        assert_eq!(body["clientId"], "app-key");
        assert_eq!(body["clientSecret"], "secret-xyz");
        assert_eq!(
            body["subscriptions"][0]["topic"],
            "/v1.0/im/bot/messages/get"
        );
    }

    #[test]
    fn register_stream_rejects_missing_endpoint_or_ticket() {
        let fixture = Fixture::start(|_, _| (200, json!({"endpoint": "wss://x"}).to_string()));
        let config = DingTalkConfig::new(
            "app-key",
            "secret-xyz",
            "robot",
            fixture.base.clone(),
            fixture.base.clone(),
        );
        let api = DingTalkApi::new(config);
        let err = api.register_stream().unwrap_err();
        assert!(err.contains("ticket"), "{err}");
    }
}
