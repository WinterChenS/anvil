//! DingTalk HTTP OpenAPI client: accessToken cache, Stream registration and
//! robot message sending.

use std::io::Read;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anvil_catalog::channel::ChannelRecord;
use serde_json::{Value, json};

use crate::channels::dingtalk::protocol::PeerKind;
use crate::channels::media::{MAX_MEDIA_BYTES, is_image_name, safe_upload_name};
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
        let text = match self.status {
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
        redact_sensitive(&text, config, tokens)
    }
}

fn redact_sensitive(text: &str, config: &DingTalkConfig, tokens: &[&str]) -> String {
    let mut text = text.to_string();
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
    let message_lower = message.to_ascii_lowercase();
    let invalid_token = status == 401
        || matches!(code.as_str(), "40014" | "41001" | "42001")
        || lower == "invalidauthentication"
        || lower.contains("invalidauthentication")
        || lower.contains("token.invalid")
        || message_lower.contains("invalid access_token")
        || message_lower.contains("access_token");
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

/// DingTalk HTTP API client with in-process v1 and OAPI accessToken caches.
///
/// Every request builds a fresh `ureq::Agent` instead of reusing a pooled
/// connection: this client lives for the whole channel session, and a pooled
/// connection that sat idle can be reset by the peer (`Connection reset by
/// peer`, os error 54) right when a reply or token refresh is needed.
pub struct DingTalkApi {
    config: DingTalkConfig,
    token: Mutex<Option<CachedToken>>,
    oapi_token: Mutex<Option<CachedToken>>,
}

static MEDIA_BOUNDARY_SEQ: AtomicU64 = AtomicU64::new(1);

impl DingTalkApi {
    pub fn new(config: DingTalkConfig) -> Self {
        Self {
            config,
            token: Mutex::new(None),
            oapi_token: Mutex::new(None),
        }
    }

    fn fresh_agent() -> ureq::Agent {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(20))
            .build()
    }

    fn post_json_once(
        &self,
        path: &str,
        body: &Value,
        token: Option<&str>,
    ) -> Result<Value, RequestError> {
        let url = format!("{}{}", self.config.api_base.trim_end_matches('/'), path);
        let mut request = Self::fresh_agent()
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

    /// Execute a JSON POST without a second attempt. Used for message sends:
    /// a transport failure after the request was written could otherwise
    /// duplicate a message on the recipient side.
    fn post_json(
        &self,
        path: &str,
        body: &Value,
        token: Option<&str>,
    ) -> Result<Value, RequestError> {
        self.post_json_once(path, body, token)
    }

    /// Execute a JSON POST that is safe to retry after a transport failure
    /// (token fetch and Stream registration). Only a transport-level error
    /// (no HTTP status) gets one retry; HTTP error responses are returned as-is.
    fn post_json_transport_retry(
        &self,
        path: &str,
        body: &Value,
        token: Option<&str>,
    ) -> Result<Value, RequestError> {
        match self.post_json_once(path, body, token) {
            Err(error) if error.status.is_none() => self.post_json_once(path, body, token),
            result => result,
        }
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
            .post_json_transport_retry("/v1.0/oauth2/accessToken", &body, None)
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
            .post_json_transport_retry("/v1.0/gateway/connections/open", &body, None)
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

    fn post_with_token_retry(&self, path: &str, body: &Value) -> Result<Value, String> {
        let token = self.access_token()?;
        match self.post_json(path, body, Some(&token)) {
            Ok(value) => Ok(value),
            Err(error) if error.invalid_token => {
                self.invalidate_token(&token);
                let fresh = self.access_token()?;
                match self.post_json(path, body, Some(&fresh)) {
                    Ok(value) => Ok(value),
                    Err(error) => Err(error.render(&self.config, &[&token, &fresh])),
                }
            }
            Err(error) => Err(error.render(&self.config, &[&token])),
        }
    }

    fn send_once(&self, path: &str, body: &Value) -> Result<(), String> {
        self.post_with_token_retry(path, body).map(|_| ())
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

    fn store_oapi_token(&self, token: String, expire_in: u64) {
        let ttl = expire_in.saturating_sub(120);
        let mut guard = self
            .oapi_token
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *guard = if ttl == 0 {
            None
        } else {
            Some(CachedToken {
                token,
                expires_at: Instant::now() + Duration::from_secs(ttl),
            })
        };
    }

    fn invalidate_oapi_token(&self, token: &str) {
        let mut guard = self
            .oapi_token
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if guard.as_ref().is_some_and(|cached| cached.token == token) {
            *guard = None;
        }
    }

    fn fetch_oapi_token(&self) -> Result<String, String> {
        let url = format!("{}/gettoken", self.config.oapi_base.trim_end_matches('/'));
        let mut transport_retried = false;
        let response = loop {
            match Self::fresh_agent()
                .get(&url)
                .query("appkey", &self.config.app_key)
                .query("appsecret", &self.config.app_secret)
                .call()
            {
                Ok(response) => break response,
                Err(ureq::Error::Status(status, response)) => {
                    let raw = response.into_string().unwrap_or_default();
                    return Err(parse_request_error(status, raw).render(&self.config, &[]));
                }
                Err(ureq::Error::Transport(_error)) if !transport_retried => {
                    transport_retried = true;
                }
                Err(ureq::Error::Transport(error)) => {
                    let text = format!("请求钉钉 oapi token 失败：{error}");
                    return Err(redact_sensitive(&text, &self.config, &[&url]));
                }
            }
        };
        let status = response.status();
        let text = response.into_string().map_err(|error| {
            let text = format!("读取钉钉 oapi token 响应失败：{error}");
            redact_sensitive(&text, &self.config, &[&url])
        })?;
        if !(200..300).contains(&status) {
            return Err(parse_request_error(status, text).render(&self.config, &[]));
        }
        let value: Value = serde_json::from_str(&text).map_err(|error| {
            let text = format!("钉钉 oapi token 响应不是合法 JSON：{error}");
            redact_sensitive(&text, &self.config, &[&url])
        })?;
        let errcode = value.get("errcode").and_then(Value::as_i64).unwrap_or(0);
        if errcode != 0 {
            let error = parse_request_error(status, value.to_string());
            return Err(error.render(&self.config, &[]));
        }
        let token = value
            .get("access_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .ok_or_else(|| "钉钉 oapi 响应缺少 access_token".to_string())?
            .to_string();
        let expire_in = value
            .get("expires_in")
            .and_then(|value| {
                value
                    .as_u64()
                    .or_else(|| value.as_f64().map(|number| number.max(0.0) as u64))
            })
            .unwrap_or(7200);
        self.store_oapi_token(token.clone(), expire_in);
        Ok(token)
    }

    fn oapi_access_token(&self) -> Result<String, String> {
        {
            let guard = self
                .oapi_token
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(cached) = guard.as_ref() {
                if Instant::now() < cached.expires_at {
                    return Ok(cached.token.clone());
                }
            }
        }
        self.fetch_oapi_token()
    }

    fn post_oapi_multipart(
        &self,
        path_and_query: &str,
        content_type: &str,
        body: &[u8],
    ) -> Result<Value, RequestError> {
        let url = format!(
            "{}{}",
            self.config.oapi_base.trim_end_matches('/'),
            path_and_query
        );
        let response = match Self::fresh_agent()
            .post(&url)
            .set("Content-Type", content_type)
            .send_bytes(body)
        {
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

    fn upload_media_once(
        &self,
        kind: &str,
        content_type: &str,
        body: &[u8],
        token: &str,
    ) -> Result<String, RequestError> {
        let path = format!(
            "/media/upload?access_token={}&type={}",
            url_encode_component(token),
            kind
        );
        let value = self.post_oapi_multipart(&path, content_type, body)?;
        let errcode = value.get("errcode").and_then(Value::as_i64).unwrap_or(0);
        if errcode != 0 {
            return Err(parse_request_error(200, value.to_string()));
        }
        value
            .get("media_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|media_id| !media_id.is_empty())
            .map(str::to_string)
            .ok_or_else(|| RequestError::transport("钉钉上传媒体响应缺少 media_id".to_string()))
    }

    pub fn download_media(&self, download_code: &str) -> Result<Vec<u8>, String> {
        let download_code = download_code.trim();
        if download_code.is_empty() {
            return Err("钉钉媒体缺少 downloadCode".to_string());
        }
        let body = json!({
            "downloadCode": download_code,
            "robotCode": self.config.robot_code,
        });
        let value = self.post_with_token_retry("/v1.0/robot/messageFiles/download", &body)?;
        let url = value
            .get("downloadUrl")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .ok_or_else(|| "钉钉媒体下载响应缺少 downloadUrl".to_string())?
            .to_string();
        let token = self.access_token()?;
        let response = match Self::fresh_agent().get(&url).call() {
            Ok(response) => response,
            Err(ureq::Error::Status(status, response)) => {
                let raw = response.into_string().unwrap_or_default();
                let preview: String = raw.trim().chars().take(300).collect();
                let text = if preview.is_empty() {
                    format!("下载钉钉媒体失败：HTTP {status}")
                } else {
                    format!("下载钉钉媒体失败：HTTP {status}: {preview}")
                };
                return Err(redact_sensitive(&text, &self.config, &[&url, &token]));
            }
            Err(ureq::Error::Transport(error)) => {
                let text = format!("下载钉钉媒体失败：{error}");
                return Err(redact_sensitive(&text, &self.config, &[&url, &token]));
            }
        };
        if let Some(length) = response
            .header("Content-Length")
            .and_then(|value| value.trim().parse::<u64>().ok())
        {
            if length > MAX_MEDIA_BYTES as u64 {
                return Err(format!(
                    "媒体文件超过上限 {}MB",
                    MAX_MEDIA_BYTES / 1024 / 1024
                ));
            }
        }
        let mut reader = response
            .into_reader()
            .take((MAX_MEDIA_BYTES as u64).saturating_add(1));
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).map_err(|error| {
            let text = format!("读取钉钉媒体内容失败：{error}");
            redact_sensitive(&text, &self.config, &[&url, &token])
        })?;
        if bytes.len() > MAX_MEDIA_BYTES {
            return Err(format!(
                "媒体文件超过上限 {}MB",
                MAX_MEDIA_BYTES / 1024 / 1024
            ));
        }
        Ok(bytes)
    }

    pub fn upload_media(&self, file_name: &str, bytes: &[u8]) -> Result<String, String> {
        if bytes.len() > MAX_MEDIA_BYTES {
            return Err(format!(
                "媒体文件超过上限 {}MB",
                MAX_MEDIA_BYTES / 1024 / 1024
            ));
        }
        let safe_name = safe_upload_name(file_name);
        let kind = if is_image_name(&safe_name) {
            "image"
        } else {
            "file"
        };
        let boundary = format!(
            "----anvil-media-{}",
            MEDIA_BOUNDARY_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let body = multipart_body(&boundary, &safe_name, bytes);
        let content_type = format!("multipart/form-data; boundary={boundary}");
        let token = self.oapi_access_token()?;
        match self.upload_media_once(kind, &content_type, &body, &token) {
            Ok(media_id) => Ok(media_id),
            Err(error) if error.invalid_token => {
                self.invalidate_oapi_token(&token);
                let fresh = self.oapi_access_token()?;
                match self.upload_media_once(kind, &content_type, &body, &fresh) {
                    Ok(media_id) => Ok(media_id),
                    Err(error) => Err(error.render(&self.config, &[&token, &fresh])),
                }
            }
            Err(error) => Err(error.render(&self.config, &[&token])),
        }
    }

    pub fn send_media(
        &self,
        peer_kind: PeerKind,
        peer_key: &str,
        file_name: &str,
        bytes: &[u8],
    ) -> Result<(), String> {
        let peer_key = peer_key.trim();
        if peer_key.is_empty() {
            return Err("钉钉消息缺少接收方".to_string());
        }
        let robot_code = self.config.robot_code.trim();
        if robot_code.is_empty() {
            return Err("钉钉渠道缺少 robotCode".to_string());
        }
        if bytes.is_empty() {
            return Err("媒体内容为空".to_string());
        }
        if bytes.len() > MAX_MEDIA_BYTES {
            return Err(format!(
                "媒体文件超过上限 {}MB",
                MAX_MEDIA_BYTES / 1024 / 1024
            ));
        }
        let safe_name = safe_upload_name(file_name);
        let media_id = self.upload_media(&safe_name, bytes)?;
        let (path, body) =
            media_send_request_body(robot_code, peer_kind, peer_key, &safe_name, &media_id)?;
        self.send_once(path, &body)
    }
}

fn extension_of_name(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => ext.to_ascii_lowercase(),
        _ => String::new(),
    }
}

fn media_send_request_body(
    robot_code: &str,
    peer_kind: PeerKind,
    peer_key: &str,
    file_name: &str,
    media_id: &str,
) -> Result<(&'static str, Value), String> {
    let (msg_key, param) = if is_image_name(file_name) {
        ("sampleImageMsg", json!({"photoURL": media_id}))
    } else {
        (
            "sampleFile",
            json!({
                "mediaId": media_id,
                "fileName": file_name,
                "fileType": extension_of_name(file_name),
            }),
        )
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

fn url_encode_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(*byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn multipart_body(boundary: &str, file_name: &str, bytes: &[u8]) -> Vec<u8> {
    let header_name = file_name
        .replace('"', "_")
        .replace('\r', "_")
        .replace('\n', "_");
    let head = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"media\"; filename=\"{header_name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
    );
    let tail = format!("\r\n--{boundary}--\r\n");
    let mut body = Vec::with_capacity(head.len() + bytes.len() + tail.len());
    body.extend_from_slice(head.as_bytes());
    body.extend_from_slice(bytes);
    body.extend_from_slice(tail.as_bytes());
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channels::media::MAX_MEDIA_BYTES;
    use anvil_catalog::channel::ChannelRecord;
    use serde_json::{Map, Value, json};
    use std::io::{Read, Write};
    use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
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
        fn method(&self) -> &str {
            self.headers
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().next())
                .unwrap_or("")
        }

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
            Self::start_with_base(move |index, request, _base| responder(index, request))
        }

        fn start_with_base<F>(responder: F) -> Self
        where
            F: Fn(usize, &Recorded, &str) -> (u16, String) + Send + 'static,
        {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let requests = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let recorded = requests.clone();
            let stop_thread = stop.clone();
            let handle = thread::spawn(move || {
                let mut index = 0usize;
                let base = format!("http://{addr}");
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
                    let (status, body) = responder(index, &request, &base);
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

    struct ScriptedFixture {
        base: String,
        requests: Arc<Mutex<Vec<Recorded>>>,
        stop: Arc<AtomicBool>,
        addr: SocketAddr,
        handle: Option<JoinHandle<()>>,
    }

    impl ScriptedFixture {
        fn start<F>(handler: F) -> Self
        where
            F: Fn(usize, &mut TcpStream, &Recorded) + Send + 'static,
        {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let requests = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let recorded = requests.clone();
            let stop_thread = stop.clone();
            let handle = thread::spawn(move || {
                let mut index = 0usize;
                while !stop_thread.load(Ordering::Relaxed) {
                    let Ok((mut stream, _)) = listener.accept() else {
                        break;
                    };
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
                    handler(index, &mut stream, &request);
                    index += 1;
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

        fn write_reply(stream: &mut TcpStream, status: u16, body: &str, keep_alive: bool) {
            let connection = if keep_alive { "keep-alive" } else { "close" };
            let response = format!(
                "HTTP/1.1 {status} TEST\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: {connection}\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    }

    impl Drop for ScriptedFixture {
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
    fn download_media_posts_json_with_token_then_gets_download_url() {
        let fixture = Fixture::start_with_base(|_, req, base| {
            if req.path == "/v1.0/oauth2/accessToken" {
                token_response("v1-token")
            } else if req.path == "/v1.0/robot/messageFiles/download" {
                (
                    200,
                    json!({"downloadUrl": format!("{base}/files/a.png")}).to_string(),
                )
            } else if req.path == "/files/a.png" {
                (200, "PNGDATA".to_string())
            } else {
                (404, "{}".to_string())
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
        let bytes = api.download_media("code-1").unwrap();
        assert_eq!(bytes, b"PNGDATA");

        let requests = fixture.requests();
        let post = requests
            .iter()
            .find(|req| req.path == "/v1.0/robot/messageFiles/download")
            .unwrap();
        assert_eq!(post.method(), "POST");
        assert_eq!(
            post.header("x-acs-dingtalk-access-token").as_deref(),
            Some("v1-token")
        );
        let body: Value = serde_json::from_str(&post.body).unwrap();
        assert_eq!(body["downloadCode"], "code-1");
        assert_eq!(body["robotCode"], "robot");
        let get = requests
            .iter()
            .find(|req| req.path == "/files/a.png")
            .unwrap();
        assert_eq!(get.method(), "GET");
    }

    #[test]
    fn download_media_rejects_oversize_payload_and_empty_code() {
        let oversized = "x".repeat(MAX_MEDIA_BYTES + 1);
        let fixture = Fixture::start_with_base(move |_, req, base| {
            if req.path == "/v1.0/oauth2/accessToken" {
                token_response("v1-token")
            } else if req.path == "/v1.0/robot/messageFiles/download" {
                (
                    200,
                    json!({"downloadUrl": format!("{base}/files/big.bin")}).to_string(),
                )
            } else {
                (200, oversized.clone())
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
        let err = api.download_media("code-big").unwrap_err();
        assert!(err.contains("上限"), "{err}");
        let err = api.download_media("   ").unwrap_err();
        assert!(err.contains("downloadCode"), "{err}");
    }

    #[test]
    fn upload_media_uploads_multipart_and_caches_oapi_token() {
        let fixture = Fixture::start(|_, req| {
            if req.path.starts_with("/gettoken?") {
                assert!(req.path.contains("appkey=app-key"), "{}", req.path);
                assert!(req.path.contains("appsecret=secret-xyz"), "{}", req.path);
                (
                    200,
                    json!({"errcode": 0, "errmsg": "ok", "access_token": "oapi-tok", "expires_in": 7200})
                        .to_string(),
                )
            } else if req.path.starts_with("/media/upload?") {
                let media_id = if req.path.contains("type=image") {
                    "@media-img"
                } else {
                    "@media-file"
                };
                (
                    200,
                    json!({"errcode": 0, "errmsg": "ok", "media_id": media_id}).to_string(),
                )
            } else {
                (404, "{}".to_string())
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
        assert_eq!(api.upload_media("a.png", b"PNGDATA").unwrap(), "@media-img");
        assert_eq!(
            api.upload_media("报告.pdf", b"PDFDATA").unwrap(),
            "@media-file"
        );

        let requests = fixture.requests();
        assert_eq!(
            requests
                .iter()
                .filter(|req| req.path.starts_with("/gettoken?"))
                .count(),
            1
        );
        let uploads: Vec<_> = requests
            .iter()
            .filter(|req| req.path.starts_with("/media/upload?"))
            .collect();
        assert_eq!(uploads.len(), 2);
        assert!(uploads[0].path.contains("access_token=oapi-tok"));
        assert!(uploads[0].path.contains("type=image"));
        assert!(uploads[1].path.contains("type=file"));
        let content_type = uploads[0]
            .header("content-type")
            .expect("multipart content type");
        assert!(content_type.starts_with("multipart/form-data; boundary="));
        assert!(uploads[0].body.contains("name=\"media\""));
        assert!(uploads[0].body.contains("filename=\"a.png\""));
        assert!(uploads[0].body.contains("PNGDATA"));
        assert!(uploads[1].body.contains("name=\"media\""));
        assert!(uploads[1].body.contains("report") == false);
        assert!(uploads[1].body.contains("PDFDATA"));
        assert!(uploads[1].body.contains("报告.pdf"));
    }

    #[test]
    fn upload_media_rejects_oversize_before_network_and_retries_invalid_token() {
        let fixture = Fixture::start(|idx, req| {
            if req.path.starts_with("/gettoken?") {
                let token = if idx == 0 { "oapi-old" } else { "oapi-new" };
                (
                    200,
                    json!({"errcode": 0, "errmsg": "ok", "access_token": token, "expires_in": 7200})
                        .to_string(),
                )
            } else if req.path.starts_with("/media/upload?") {
                if req.path.contains("access_token=oapi-old") {
                    (
                        200,
                        json!({"errcode": 40014, "errmsg": "invalid access_token"}).to_string(),
                    )
                } else {
                    (
                        200,
                        json!({"errcode": 0, "errmsg": "ok", "media_id": "@media-new"}).to_string(),
                    )
                }
            } else {
                (404, "{}".to_string())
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

        let big = vec![0u8; MAX_MEDIA_BYTES + 1];
        let err = api.upload_media("big.bin", &big).unwrap_err();
        assert!(err.contains("上限"), "{err}");
        let requests = fixture.requests();
        assert!(requests.is_empty());

        assert_eq!(api.upload_media("a.png", b"ok").unwrap(), "@media-new");
        let requests = fixture.requests();
        assert_eq!(
            requests
                .iter()
                .filter(|req| req.path.starts_with("/gettoken?"))
                .count(),
            2
        );
        let uploads: Vec<_> = requests
            .iter()
            .filter(|req| req.path.starts_with("/media/upload?"))
            .collect();
        assert_eq!(uploads.len(), 2);
        assert!(uploads[1].path.contains("access_token=oapi-new"));
    }

    #[test]
    fn send_media_posts_image_and_file_payloads_with_robot_code_and_token() {
        let fixture = Fixture::start(|_, req| {
            if req.path == "/v1.0/oauth2/accessToken" {
                token_response("v1-token")
            } else if req.path.starts_with("/gettoken?") {
                (
                    200,
                    json!({"errcode": 0, "errmsg": "ok", "access_token": "oapi-tok", "expires_in": 7200})
                        .to_string(),
                )
            } else if req.path.starts_with("/media/upload?") {
                let media_id = if req.path.contains("type=image") {
                    "@media-img"
                } else {
                    "@media-file"
                };
                (
                    200,
                    json!({"errcode": 0, "errmsg": "ok", "media_id": media_id}).to_string(),
                )
            } else if req.path == "/v1.0/robot/oToMessages/batchSend"
                || req.path == "/v1.0/robot/groupMessages/send"
            {
                (200, json!({"processQueryKey": "ok"}).to_string())
            } else {
                (404, "{}".to_string())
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
        api.send_media(PeerKind::Direct, "staff-1", "photo.PNG", b"PNGDATA")
            .unwrap();
        api.send_media(PeerKind::Group, "cid-1", "报告.pdf", b"PDFDATA")
            .unwrap();

        let requests = fixture.requests();
        let direct = requests
            .iter()
            .find(|req| req.path == "/v1.0/robot/oToMessages/batchSend")
            .unwrap();
        assert_eq!(
            direct.header("x-acs-dingtalk-access-token").as_deref(),
            Some("v1-token")
        );
        let body: Value = serde_json::from_str(&direct.body).unwrap();
        assert_eq!(body["robotCode"], "robot");
        assert_eq!(body["userIds"], json!(["staff-1"]));
        assert_eq!(body["msgKey"], "sampleImageMsg");
        let param: Value = serde_json::from_str(body["msgParam"].as_str().unwrap()).unwrap();
        assert_eq!(param["photoURL"], "@media-img");

        let group = requests
            .iter()
            .find(|req| req.path == "/v1.0/robot/groupMessages/send")
            .unwrap();
        assert_eq!(
            group.header("x-acs-dingtalk-access-token").as_deref(),
            Some("v1-token")
        );
        let body: Value = serde_json::from_str(&group.body).unwrap();
        assert_eq!(body["robotCode"], "robot");
        assert_eq!(body["openConversationId"], "cid-1");
        assert_eq!(body["msgKey"], "sampleFile");
        let param: Value = serde_json::from_str(body["msgParam"].as_str().unwrap()).unwrap();
        assert_eq!(param["mediaId"], "@media-file");
        assert_eq!(param["fileName"], "报告.pdf");
        assert_eq!(param["fileType"], "pdf");

        let upload_paths: Vec<_> = requests
            .iter()
            .filter(|req| req.path.starts_with("/media/upload?"))
            .map(|req| req.path.clone())
            .collect();
        assert_eq!(upload_paths.len(), 2);
        assert!(upload_paths[0].contains("type=image"));
        assert!(upload_paths[1].contains("type=file"));
    }

    #[test]
    fn media_api_errors_do_not_leak_secret_or_token() {
        let fixture = Fixture::start(|_, req| {
            if req.path == "/v1.0/oauth2/accessToken" {
                token_response("v1-secret-token")
            } else if req.path == "/v1.0/robot/messageFiles/download" {
                (
                    401,
                    json!({
                        "code": "InvalidAuthentication",
                        "message": "token v1-secret-token secret-xyz bad"
                    })
                    .to_string(),
                )
            } else if req.path.starts_with("/gettoken?") {
                (
                    200,
                    json!({
                        "errcode": 0,
                        "errmsg": "ok",
                        "access_token": "oapi-secret-token",
                        "expires_in": 7200
                    })
                    .to_string(),
                )
            } else {
                (
                    200,
                    json!({
                        "errcode": 40014,
                        "errmsg": "oapi-secret-token secret-xyz bad"
                    })
                    .to_string(),
                )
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
        let err = api.download_media("code-1").unwrap_err();
        assert!(err.contains("InvalidAuthentication"), "{err}");
        assert!(!err.contains("secret-xyz"), "{err}");
        assert!(!err.contains("v1-secret-token"), "{err}");
        let err = api.upload_media("a.png", b"data").unwrap_err();
        assert!(!err.contains("secret-xyz"), "{err}");
        assert!(!err.contains("oapi-secret-token"), "{err}");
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

    #[test]
    fn access_token_retries_once_after_connection_reset() {
        let fixture = ScriptedFixture::start(|index, stream, _request| {
            if index == 0 {
                // Simulate a peer resetting the connection before any response.
                let _ = stream.shutdown(Shutdown::Both);
                return;
            }
            let (status, body) = token_response("tok-after-reset");
            ScriptedFixture::write_reply(stream, status, &body, false);
        });
        let config = DingTalkConfig::new(
            "app-key",
            "secret-xyz",
            "robot",
            fixture.base.clone(),
            fixture.base.clone(),
        );
        let api = DingTalkApi::new(config);
        assert_eq!(api.access_token().unwrap(), "tok-after-reset");

        let requests = fixture.requests();
        assert_eq!(requests.len(), 2);
        assert!(
            requests
                .iter()
                .all(|request| request.path == "/v1.0/oauth2/accessToken")
        );
    }

    #[test]
    fn send_uses_fresh_connection_instead_of_stale_keep_alive_connection() {
        let fixture = ScriptedFixture::start(|index, stream, _request| {
            if index == 0 {
                let (status, body) = token_response("tok-keepalive");
                ScriptedFixture::write_reply(stream, status, &body, true);
                // Keep the first connection idle, then reset it like a stale
                // pooled connection after the peer has gone away.
                thread::sleep(Duration::from_millis(150));
                let _ = stream.shutdown(Shutdown::Both);
            } else {
                ScriptedFixture::write_reply(
                    stream,
                    200,
                    &json!({"processQueryKey": "ok"}).to_string(),
                    false,
                );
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
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].path, "/v1.0/oauth2/accessToken");
        assert_eq!(requests[1].path, "/v1.0/robot/oToMessages/batchSend");
        assert_eq!(
            requests[1].header("x-acs-dingtalk-access-token").as_deref(),
            Some("tok-keepalive")
        );
    }

    #[test]
    fn send_does_not_retry_message_after_transport_failure() {
        let fixture = ScriptedFixture::start(|index, stream, request| {
            if index == 0 {
                let (status, body) = token_response("tok-cached");
                ScriptedFixture::write_reply(stream, status, &body, false);
            } else if index == 1 {
                // Peer resets the send attempt. Retrying here could duplicate
                // a message that the server may already have received.
                let _ = stream.shutdown(Shutdown::Both);
            } else if request.path == "/v1.0/robot/oToMessages/batchSend" {
                ScriptedFixture::write_reply(
                    stream,
                    200,
                    &json!({"processQueryKey": "unexpected-retry"}).to_string(),
                    false,
                );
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
        let error = api
            .send_text(PeerKind::Direct, "staff-1", "hello")
            .unwrap_err();
        assert!(error.contains("请求钉钉失败"), "{error}");

        thread::sleep(Duration::from_millis(100));
        let requests = fixture.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].path, "/v1.0/oauth2/accessToken");
        assert_eq!(requests[1].path, "/v1.0/robot/oToMessages/batchSend");
    }
}
