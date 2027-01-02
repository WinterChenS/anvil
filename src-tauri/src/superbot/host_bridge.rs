//! Host-side loopback bridge for the Anvi Pi-native host extension.
//!
//! The bundled Pi child only reaches Anvil capabilities through this loopback
//! HTTP server: `127.0.0.1:0`, OS-entropy bearer token, `POST /tool`, a bounded
//! JSON body and `Connection: close`. Every tool is mapped back into the
//! existing validated execution pipeline (`agent_loop::execute_host_tool`) or
//! the bounded goal/pending wrappers so validation, policy, audit and trusted
//! approval cards stay in one place. Errors are bounded and never echo the
//! token or model arguments.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anvil_agent::redact;
use anvil_agent::tools::ToolResult;
use serde_json::{Map, Value, json};

use super::agent_loop;
use super::browser::operator_server::random_token;
use super::Superbot;

/// Hard bound on one bridge request body (1 MiB).
pub(crate) const MAX_REQUEST_BODY_BYTES: usize = 1_048_576;
const MAX_HEADER_BYTES: usize = 8 * 1024;
const MAX_RESPONSE_BODY_BYTES: usize = 256 * 1024;
const MAX_TOOL_NAME_BYTES: usize = 128;
const MAX_BRIDGE_ERROR_BYTES: usize = 400;
const HEADER_TIMEOUT: Duration = Duration::from_secs(2);
const BODY_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const ACCEPT_POLL: Duration = Duration::from_millis(5);
const MAX_INFLIGHT_HANDLERS: usize = 8;

type BridgeHandler =
    Arc<dyn Fn(&str, &Value, &str) -> Result<Value, String> + Send + Sync>;

/// Handle to one running host bridge. `shutdown` closes the listener and joins
/// the accept loop with a short poll bound; it is idempotent and safe on drop.
pub(crate) struct HostBridgeHandle {
    pub(crate) url: String,
    pub(crate) token: String,
    shutdown: Arc<AtomicBool>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl HostBridgeHandle {
    /// Start a bridge that dispatches validated tool calls into `superbot`.
    /// The weak reference keeps the bridge from extending the coordinator's
    /// lifetime; a dropped coordinator fails closed with a bounded error.
    pub(crate) fn start(superbot: Weak<Superbot>) -> Result<Self, String> {
        let handler: BridgeHandler = Arc::new(
            move |tool: &str, arguments: &Value, request_id: &str| -> Result<Value, String> {
                let Some(superbot) = superbot.upgrade() else {
                    return Err("host bridge: superbot is unavailable".to_string());
                };
                let at = i64::try_from(anvil_agent::clock::unix_ms()).unwrap_or(i64::MAX);
                dispatch_tool(&superbot, tool, arguments, request_id, at)
            },
        );
        Self::spawn(handler)
    }

    #[cfg(test)]
    pub(crate) fn start_with_handler(
        handler: Arc<dyn Fn(&str, &Value, &str) -> Result<Value, String> + Send + Sync>,
    ) -> Result<Self, String> {
        Self::spawn(handler)
    }

    fn spawn(handler: BridgeHandler) -> Result<Self, String> {
        let token = random_token().map_err(|error| format!("host bridge: token: {error}"))?;
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .map_err(|error| format!("host bridge: bind loopback: {error}"))?;
        let address = listener
            .local_addr()
            .map_err(|error| format!("host bridge: local address: {error}"))?;
        if !address.ip().is_loopback() {
            return Err("host bridge: listener is not loopback".to_string());
        }
        let url = format!("http://127.0.0.1:{}", address.port());
        listener
            .set_nonblocking(true)
            .map_err(|error| format!("host bridge: nonblocking listener: {error}"))?;
        let shutdown = Arc::new(AtomicBool::new(false));
        let state = Arc::new(ServerState {
            stop: Arc::clone(&shutdown),
            active: AtomicUsize::new(0),
            handlers: Mutex::new(Vec::new()),
        });
        let accept_state = Arc::clone(&state);
        let accept_token = token.clone();
        let thread = thread::Builder::new()
            .name("anvil-host-bridge".to_string())
            .spawn(move || accept_loop(listener, handler, accept_token, accept_state))
            .map_err(|error| format!("host bridge: accept thread: {error}"))?;
        Ok(Self {
            url,
            token,
            shutdown,
            thread: Mutex::new(Some(thread)),
        })
    }

    /// Idempotent shutdown: signal the accept loop, join it (bounded by the
    /// nonblocking accept poll) and let the listener close as it drops.
    pub(crate) fn shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let handle = self
            .thread
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

impl Drop for HostBridgeHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct ServerState {
    stop: Arc<AtomicBool>,
    active: AtomicUsize,
    handlers: Mutex<Vec<JoinHandle<()>>>,
}

struct ActiveGuard(Arc<ServerState>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

fn accept_loop(
    listener: TcpListener,
    handler: BridgeHandler,
    token: String,
    state: Arc<ServerState>,
) {
    loop {
        if state.stop.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((mut stream, _peer)) => {
                if state.stop.load(Ordering::SeqCst) {
                    drop(stream);
                    break;
                }
                let _ = stream.set_nonblocking(false);
                if state.active.load(Ordering::SeqCst) >= MAX_INFLIGHT_HANDLERS {
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
                    let _ = respond_error(&mut stream, 503, "host bridge is busy");
                    continue;
                }
                state.active.fetch_add(1, Ordering::SeqCst);
                let worker_handler = Arc::clone(&handler);
                let worker_token = token.clone();
                let worker_state = Arc::clone(&state);
                match thread::Builder::new()
                    .name("anvil-host-bridge-request".to_string())
                    .spawn(move || {
                        let _guard = ActiveGuard(worker_state);
                        let _ = handle_connection(stream, &worker_handler, &worker_token);
                    }) {
                    Ok(handle) => {
                        let mut handlers = state
                            .handlers
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        handlers.retain(|existing| !existing.is_finished());
                        handlers.push(handle);
                    }
                    Err(_) => {
                        state.active.fetch_sub(1, Ordering::SeqCst);
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(ACCEPT_POLL);
            }
            Err(_) => thread::sleep(ACCEPT_POLL),
        }
    }
    // The listener drops here, closing the port. In-flight connection threads
    // are detached: they are bounded by socket timeouts and never keep the
    // coordinator alive (the handler only holds a Weak<Superbot>).
    let handlers: Vec<JoinHandle<()>> = {
        let mut guard = state
            .handlers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::take(&mut *guard)
    };
    for handle in handlers {
        if handle.is_finished() {
            let _ = handle.join();
        }
    }
}

/// Map one bridge tool name to a builtin `anvil_agent` tool call. Returns
/// `Ok(None)` for host wrappers that bypass the tool registry (goal/pending).
pub(crate) fn map_bridge_tool(
    tool: &str,
    arguments: &Value,
) -> Result<Option<(String, Value)>, String> {
    let object = || -> Result<&Map<String, Value>, String> { arguments.as_object().ok_or_else(|| format!("{tool}: arguments must be an object")) };
    match tool {
        "anvil_app_capabilities" => Ok(Some((
            "app.read".to_string(),
            json!({ "action": "app.capabilities", "params": {} }),
        ))),
        "anvil_app_read" | "anvil_app_write" => {
            let args = object()?;
            if let Some(extra) = args
                .keys()
                .find(|key| !matches!(key.as_str(), "action" | "params"))
            {
                return Err(format!("{tool}: unexpected argument {extra}"));
            }
            let action = match args.get("action") {
                Some(Value::String(action)) => action.clone(),
                _ => return Err(format!("{tool}: missing string field action")),
            };
            let mut mapped = Map::new();
            mapped.insert("action".to_string(), Value::String(action));
            if let Some(params) = args.get("params") {
                mapped.insert("params".to_string(), params.clone());
            }
            let name = if tool == "anvil_app_read" {
                "app.read"
            } else {
                "app.write"
            };
            Ok(Some((name.to_string(), Value::Object(mapped))))
        }
        "anvil_browser_open" => Ok(Some(("browser.open".to_string(), Value::Object(object()?.clone())))),
        "anvil_browser_observe" => Ok(Some(("browser.observe".to_string(), Value::Object(object()?.clone())))),
        "anvil_browser_text" => Ok(Some(("browser.text".to_string(), Value::Object(object()?.clone())))),
        "anvil_browser_html" => Ok(Some(("browser.html".to_string(), Value::Object(object()?.clone())))),
        "anvil_browser_act" => Ok(Some(("browser.act".to_string(), Value::Object(object()?.clone())))),
        "anvil_browser_close" => Ok(Some(("browser.close".to_string(), Value::Object(object()?.clone())))),
        "anvil_plan_get" => Ok(Some(("plan.get".to_string(), Value::Object(object()?.clone())))),
        "anvil_plan_update" => Ok(Some(("plan.update".to_string(), Value::Object(object()?.clone())))),
        "anvil_task_list" => Ok(Some(("task.list".to_string(), Value::Object(object()?.clone())))),
        "anvil_ask_user" => Ok(Some(("ask_user".to_string(), Value::Object(object()?.clone())))),
        "anvil_goal_create" | "anvil_goal_update" | "anvil_pending_create" | "anvil_pending_clear" => {
            Ok(None)
        }
        other => Err(format!(
            "unknown host tool: {}",
            redact::sanitize_inline(other, 120)
        )),
    }
}

/// Dispatch one bridge tool call into the existing validated pipeline or the
/// bounded host wrappers.
pub(crate) fn dispatch_tool(
    superbot: &Arc<Superbot>,
    tool: &str,
    arguments: &Value,
    request_id: &str,
    at: i64,
) -> Result<Value, String> {
    match map_bridge_tool(tool, arguments)? {
        Some((mapped, mapped_arguments)) => {
            let result = agent_loop::execute_host_tool(
                superbot,
                &mapped,
                &mapped_arguments,
                request_id,
                at,
            );
            superbot.set_busy_operation(None);
            tool_result_to_value(result)
        }
        None => match tool {
            "anvil_goal_create" => superbot.host_goal_create(arguments, at),
            "anvil_goal_update" => superbot.host_goal_update(arguments, at),
            "anvil_pending_create" => superbot.host_pending_create(arguments, at),
            "anvil_pending_clear" => superbot.host_pending_clear(arguments, at),
            other => Err(format!(
                "unknown host tool: {}",
                redact::sanitize_inline(other, 120)
            )),
        },
    }
}

fn tool_result_to_value(result: ToolResult) -> Result<Value, String> {
    if result.approval_required {
        return Err(bounded_error(&format!(
            "approval required: {}",
            result.summary
        )));
    }
    if result.ok {
        if let Some(output) = result.output.as_deref() {
            let trimmed = output.trim();
            if !trimmed.is_empty()
                && let Ok(value) = serde_json::from_str::<Value>(trimmed)
            {
                return Ok(value);
            }
        }
        let mut summary = Map::new();
        summary.insert(
            "summary".to_string(),
            Value::String(bounded_error(&result.summary)),
        );
        if let Some(output) = result.output {
            summary.insert("output".to_string(), Value::String(output));
        }
        return Ok(Value::Object(summary));
    }
    let message = result
        .error
        .filter(|text| !text.trim().is_empty())
        .unwrap_or(result.summary);
    Err(bounded_error(&message))
}

fn bounded_error(text: &str) -> String {
    let cleaned = redact::sanitize_inline(text.trim(), MAX_BRIDGE_ERROR_BYTES);
    if cleaned.is_empty() {
        "request failed".to_string()
    } else {
        cleaned
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

fn status_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Unknown",
    }
}

fn respond_json_value(
    stream: &mut TcpStream,
    status: u16,
    value: &Value,
    extra_headers: &str,
) -> std::io::Result<()> {
    let body = serde_json::to_string(value).unwrap_or_else(|_| {
        "{\"ok\":false,\"error\":\"host bridge response encoding failed\"}".to_string()
    });
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n{extra_headers}\r\n",
        status_reason(status),
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    stream.flush()?;
    let _ = stream.shutdown(Shutdown::Write);
    Ok(())
}

fn respond_error(stream: &mut TcpStream, status: u16, message: &str) -> std::io::Result<()> {
    respond_json_value(
        stream,
        status,
        &json!({ "ok": false, "error": bounded_error(message) }),
        "",
    )
}

struct RequestHead {
    method: String,
    target: String,
    authorization: Option<String>,
    content_length: Option<usize>,
    transfer_encoding: bool,
    body_prefix: Vec<u8>,
}

enum HeadOutcome {
    Parsed(RequestHead),
    Rejected { status: u16, message: String },
    Closed,
}

fn read_head(stream: &mut TcpStream) -> std::io::Result<HeadOutcome> {
    let deadline = Instant::now() + HEADER_TIMEOUT;
    let mut buffer = Vec::with_capacity(1024);
    let header_end = loop {
        if let Some(position) = find_header_end(&buffer) {
            break position;
        }
        if buffer.len() > MAX_HEADER_BYTES {
            return Ok(HeadOutcome::Rejected {
                status: 400,
                message: "request header exceeds limit".to_string(),
            });
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(HeadOutcome::Rejected {
                status: 400,
                message: "request header timed out".to_string(),
            });
        }
        stream.set_read_timeout(Some(remaining))?;
        let mut chunk = [0u8; 1024];
        match stream.read(&mut chunk) {
            Ok(0) => {
                if buffer.is_empty() {
                    return Ok(HeadOutcome::Closed);
                }
                return Ok(HeadOutcome::Rejected {
                    status: 400,
                    message: "incomplete HTTP request".to_string(),
                });
            }
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return Ok(HeadOutcome::Rejected {
                    status: 400,
                    message: "request header timed out".to_string(),
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    };
    if header_end > MAX_HEADER_BYTES {
        return Ok(HeadOutcome::Rejected {
            status: 400,
            message: "request header exceeds limit".to_string(),
        });
    }
    let Ok(head_text) = std::str::from_utf8(&buffer[..header_end]) else {
        return Ok(HeadOutcome::Rejected {
            status: 400,
            message: "malformed HTTP header".to_string(),
        });
    };
    let mut lines = head_text.split("\r\n");
    let Some(request_line) = lines.next() else {
        return Ok(HeadOutcome::Rejected {
            status: 400,
            message: "malformed HTTP request line".to_string(),
        });
    };
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Ok(HeadOutcome::Rejected {
            status: 400,
            message: "malformed HTTP request line".to_string(),
        });
    };
    if !version.starts_with("HTTP/1.") {
        return Ok(HeadOutcome::Rejected {
            status: 400,
            message: "unsupported HTTP version".to_string(),
        });
    }
    let reject = |message: &str| {
        Ok(HeadOutcome::Rejected {
            status: 400,
            message: message.to_string(),
        })
    };
    let mut authorization: Option<String> = None;
    let mut content_length: Option<usize> = None;
    let mut transfer_encoding = false;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return reject("malformed HTTP header line");
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim();
        match name.as_str() {
            "authorization" => {
                if authorization.is_some() {
                    return reject("duplicate authorization header");
                }
                authorization = Some(value.to_string());
            }
            "content-length" => {
                let Ok(length) = value.parse::<usize>() else {
                    return reject("invalid content-length");
                };
                if let Some(previous) = content_length
                    && previous != length
                {
                    return reject("conflicting content-length");
                }
                content_length = Some(length);
            }
            "transfer-encoding" => {
                transfer_encoding = true;
            }
            _ => {}
        }
    }
    Ok(HeadOutcome::Parsed(RequestHead {
        method: method.to_string(),
        target: target.to_string(),
        authorization,
        content_length,
        transfer_encoding,
        body_prefix: buffer[header_end + 4..].to_vec(),
    }))
}

fn handle_connection(
    mut stream: TcpStream,
    handler: &BridgeHandler,
    token: &str,
) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    let head = match read_head(&mut stream)? {
        HeadOutcome::Parsed(head) => head,
        HeadOutcome::Rejected { status, message } => {
            return respond_error(&mut stream, status, &message);
        }
        HeadOutcome::Closed => return Ok(()),
    };
    if head.target != "/tool" {
        return respond_error(&mut stream, 404, "not found");
    }
    let authorized = head
        .authorization
        .as_deref()
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|supplied| constant_time_eq(supplied.as_bytes(), token.as_bytes()));
    if !authorized {
        return respond_error(&mut stream, 401, "unauthorized");
    }
    if head.method != "POST" {
        return respond_json_value(
            &mut stream,
            405,
            &json!({ "ok": false, "error": "method not allowed" }),
            "Allow: POST\r\n",
        );
    }
    if head.transfer_encoding {
        return respond_error(&mut stream, 400, "transfer-encoding is not accepted");
    }
    let Some(content_length) = head.content_length else {
        return respond_error(&mut stream, 400, "content-length is required");
    };
    if content_length > MAX_REQUEST_BODY_BYTES {
        return respond_error(&mut stream, 413, "request body exceeds limit");
    }
    let mut body = head.body_prefix;
    if body.len() > content_length {
        return respond_error(&mut stream, 400, "body exceeds content-length");
    }
    let deadline = Instant::now() + BODY_TIMEOUT;
    while body.len() < content_length {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return respond_error(&mut stream, 400, "request body timed out");
        }
        stream.set_read_timeout(Some(remaining))?;
        let mut chunk = [0u8; 4096];
        let want = (content_length - body.len()).min(chunk.len());
        match stream.read(&mut chunk[..want]) {
            Ok(0) => return respond_error(&mut stream, 400, "incomplete request body"),
            Ok(read) => body.extend_from_slice(&chunk[..read]),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return respond_error(&mut stream, 400, "request body timed out");
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    let value: Value = match serde_json::from_slice(&body) {
        Ok(value @ Value::Object(_)) => value,
        Ok(_) => return respond_error(&mut stream, 400, "request body must be a JSON object"),
        Err(_) => return respond_error(&mut stream, 400, "invalid JSON body"),
    };
    let object = match value.as_object() {
        Some(object) => object,
        None => return respond_error(&mut stream, 400, "request body must be a JSON object"),
    };
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "requestId" | "tool" | "arguments"))
    {
        return respond_error(&mut stream, 400, "unexpected request field");
    }
    let tool = match object.get("tool") {
        Some(Value::String(tool)) => tool.trim(),
        _ => return respond_error(&mut stream, 400, "missing string field tool"),
    };
    if tool.is_empty() || tool.len() > MAX_TOOL_NAME_BYTES || tool.chars().any(char::is_control) {
        return respond_error(&mut stream, 400, "invalid tool name");
    }
    let request_id = match object.get("requestId") {
        None | Some(Value::Null) => "",
        Some(Value::String(text)) => text.as_str(),
        Some(_) => return respond_error(&mut stream, 400, "requestId must be a string"),
    };
    let arguments = match object.get("arguments") {
        None => json!({}),
        Some(Value::Object(map)) => Value::Object(map.clone()),
        Some(_) => return respond_error(&mut stream, 400, "arguments must be an object"),
    };
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        handler(tool, &arguments, request_id)
    }));
    let (status, response) = match outcome {
        Ok(Ok(result)) => (200, json!({ "ok": true, "result": result })),
        Ok(Err(error)) => (
            200,
            json!({ "ok": false, "error": bounded_error(&error) }),
        ),
        Err(_) => (
            500,
            json!({ "ok": false, "error": "host bridge handler failed" }),
        ),
    };
    if let Ok(serialized) = serde_json::to_string(&response)
        && serialized.len() > MAX_RESPONSE_BODY_BYTES
    {
        return respond_error(&mut stream, 500, "host bridge response exceeds limit");
    }
    respond_json_value(&mut stream, status, &response, "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::Receiver;

    use crate::superbot::tool_backend::{
        ApprovalOutcome, BrowserToolBackend, ScriptedApprovalGate,
    };
    use crate::superbot::{Backend, ReasonRequest, Reasoner};

    const START: i64 = 1_700_000_000_000;
    const WORKSPACE_REL: &str = "anvi/workspaces/workspace-default";

    struct TestBackend {
        app_calls: Mutex<Vec<(String, Value, bool)>>,
        emits: AtomicUsize,
    }

    impl TestBackend {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                app_calls: Mutex::new(Vec::new()),
                emits: AtomicUsize::new(0),
            })
        }

        fn app_calls(&self) -> Vec<(String, Value, bool)> {
            self.app_calls.lock().unwrap().clone()
        }
    }

    impl Backend for TestBackend {
        fn catalog(&self) -> Value {
            json!({ "actions": [], "capabilities": {} })
        }

        fn context(&self, _query: &str) -> Value {
            json!({ "inject": false })
        }

        fn prepare(&self, _name: &str, _args: &Value) -> Result<Value, String> {
            Err("unexpected prepare".to_string())
        }

        fn execute(&self, _prepared: &Value, _approved: bool) -> Result<Value, String> {
            Err("unexpected execute".to_string())
        }

        fn app_action(&self, action: &str, params: &Value, write: bool) -> Result<Value, String> {
            self.app_calls
                .lock()
                .unwrap()
                .push((action.to_string(), params.clone(), write));
            let mode = if write { "write" } else { "read" };
            Ok(json!({
                "ok": true,
                "action": action,
                "params": params,
                "mode": mode,
                "summary": format!("应用操作 {action} 已完成"),
                "result": { "count": 3 }
            }))
        }

        fn browser_run(
            &self,
            _goal: &str,
            _control: &Receiver<Value>,
            _progress: &mut dyn FnMut(Value),
        ) -> Result<Value, String> {
            Err("unexpected browser run".to_string())
        }

        fn emit_changed(&self) {
            self.emits.fetch_add(1, Ordering::SeqCst);
        }

        fn bundled_pi(&self) -> Result<Arc<anvil_catalog::runtime::bundled::BundledPi>, String> {
            Err("test backend has no bundled pi".to_string())
        }

        fn any_chat_running(&self) -> bool {
            false
        }

        fn log(&self, _line: &str) {}
    }

    struct DummyReasoner;

    impl Reasoner for DummyReasoner {
        fn reason(&self, _request: &ReasonRequest) -> Result<String, String> {
            Ok(json!({ "reply": "（测试）", "operations": [] }).to_string())
        }
    }

    struct BridgeSuperbot {
        superbot: Arc<Superbot>,
        backend: Arc<TestBackend>,
        data_dir: std::path::PathBuf,
        root: std::path::PathBuf,
    }

    impl BridgeSuperbot {
        fn new(label: &str) -> Self {
            let root = scratch(label);
            let data_dir = root.join("data");
            let backend = TestBackend::new();
            let backend_trait: Arc<dyn Backend> = Arc::clone(&backend) as Arc<dyn Backend>;
            let reasoner: Arc<dyn Reasoner> = Arc::new(DummyReasoner);
            let superbot = Superbot::new(data_dir.clone(), backend_trait, reasoner, START);
            Self {
                superbot,
                backend,
                data_dir,
                root,
            }
        }

        fn cleanup(self) {
            self.superbot.shutdown();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn scratch(label: &str) -> std::path::PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "anvil-host-bridge-{label}-{}-{stamp}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create test dir");
        dir
    }

    struct FakeBrowser {
        calls: Mutex<Vec<(String, Value)>>,
    }

    impl FakeBrowser {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
            })
        }

        fn record(&self, name: &str, args: &Value) {
            self.calls
                .lock()
                .unwrap()
                .push((name.to_string(), args.clone()));
        }

        fn calls(&self) -> Vec<(String, Value)> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl BrowserToolBackend for FakeBrowser {
        fn open(&self, args: &Value) -> Result<Value, String> {
            self.record("browser.open", args);
            Ok(json!({
                "ok": true,
                "sessionId": "owned-1",
                "url": args.get("url").cloned().unwrap_or(Value::Null)
            }))
        }

        fn observe(&self, args: &Value) -> Result<Value, String> {
            self.record("browser.observe", args);
            Ok(json!({ "ok": true, "summary": "页面" }))
        }

        fn act(&self, args: &Value) -> Result<Value, String> {
            self.record("browser.act", args);
            Ok(json!({
                "ok": true,
                "action": args.get("action").cloned().unwrap_or(Value::Null)
            }))
        }

        fn text(&self, args: &Value) -> Result<Value, String> {
            self.record("browser.text", args);
            Ok(json!({ "ok": true, "text": "示例文本" }))
        }

        fn html(&self, args: &Value) -> Result<Value, String> {
            self.record("browser.html", args);
            Ok(json!({ "ok": true, "html": "<p>示例</p>" }))
        }

        fn close(&self, args: &Value) -> Result<Value, String> {
            self.record("browser.close", args);
            Ok(json!({ "ok": true, "closed": true }))
        }

        fn operator_start(&self, _args: &Value) -> Result<Value, String> {
            Err("browser.operator.start disabled".to_string())
        }

        fn operator_send(&self, _args: &Value) -> Result<Value, String> {
            Err("browser.operator.send disabled".to_string())
        }

        fn operator_wait(&self, _args: &Value) -> Result<Value, String> {
            Err("browser.operator.wait disabled".to_string())
        }

        fn operator_stop(&self, _args: &Value) -> Result<Value, String> {
            Err("browser.operator.stop disabled".to_string())
        }
    }

    struct RawResponse {
        status: u16,
        head: String,
        body: String,
    }

    fn send_request(
        url: &str,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: &str,
    ) -> RawResponse {
        let addr = url.strip_prefix("http://").unwrap_or(url);
        let mut stream = TcpStream::connect(addr).expect("connect bridge");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut request = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        request.push_str("\r\n");
        request.push_str(body);
        stream.write_all(request.as_bytes()).expect("write request");
        let _ = stream.flush();
        let _ = stream.shutdown(Shutdown::Write);
        let mut buffer = Vec::new();
        stream.read_to_end(&mut buffer).expect("read response");
        let text = String::from_utf8_lossy(&buffer).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        let status = head
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok())
            .unwrap_or(0);
        RawResponse {
            status,
            head: head.to_string(),
            body: body.to_string(),
        }
    }

    fn post_json(url: &str, token: Option<&str>, body: &str) -> RawResponse {
        let mut headers = Vec::new();
        if let Some(token) = token {
            headers.push(("Authorization".to_string(), format!("Bearer {token}")));
        }
        headers.push(("Content-Length".to_string(), body.len().to_string()));
        send_request(url, "POST", "/tool", &headers, body)
    }

    fn bridge_port(handle: &HostBridgeHandle) -> std::net::SocketAddr {
        let port = handle
            .url
            .rsplit(':')
            .next()
            .and_then(|port| port.parse::<u16>().ok())
            .expect("bridge url port");
        std::net::SocketAddr::from(([127, 0, 0, 1], port))
    }

    #[test]
    fn wrong_or_missing_token_is_rejected_without_dispatch() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let handle = HostBridgeHandle::start_with_handler(Arc::new(
            move |_tool: &str, _arguments: &Value, _request_id: &str| -> Result<Value, String> {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "ok": true }))
            },
        ))
        .expect("start bridge");

        let missing = post_json(&handle.url, None, "");
        assert_eq!(missing.status, 401);
        assert!(!missing.body.contains(&handle.token));
        let body: Value = serde_json::from_str(&missing.body).expect("error json");
        assert_eq!(body["ok"], json!(false));

        let wrong = post_json(&handle.url, Some("wrong-token"), "");
        assert_eq!(wrong.status, 401);
        assert!(!wrong.body.contains(&handle.token));
        assert!(!wrong.body.contains("wrong-token"));

        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "unauthorized requests must never reach the tool handler"
        );
        handle.shutdown();
    }

    #[test]
    fn malformed_oversized_and_unknown_requests_fail_closed() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let handle = HostBridgeHandle::start_with_handler(Arc::new(
            move |_tool: &str, _arguments: &Value, _request_id: &str| -> Result<Value, String> {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "ok": true }))
            },
        ))
        .expect("start bridge");
        let token = handle.token.clone();

        let bad_json = r#"{not-json"#;
        let response = post_json(&handle.url, Some(&token), bad_json);
        assert_eq!(response.status, 400);
        assert!(!response.body.contains(&token));

        // Missing Content-Length.
        let headers = vec![("Authorization".to_string(), format!("Bearer {token}"))];
        let response = send_request(&handle.url, "POST", "/tool", &headers, "");
        assert_eq!(response.status, 400);

        // Transfer-Encoding is rejected even when Content-Length is present.
        let headers = vec![
            ("Authorization".to_string(), format!("Bearer {token}")),
            ("Content-Length".to_string(), "0".to_string()),
            ("Transfer-Encoding".to_string(), "chunked".to_string()),
        ];
        let response = send_request(&handle.url, "POST", "/tool", &headers, "");
        assert_eq!(response.status, 400);

        // Oversized declared body is rejected before any body bytes are read.
        let headers = vec![
            ("Authorization".to_string(), format!("Bearer {token}")),
            (
                "Content-Length".to_string(),
                (MAX_REQUEST_BODY_BYTES + 1).to_string(),
            ),
        ];
        let response = send_request(&handle.url, "POST", "/tool", &headers, "");
        assert_eq!(response.status, 413);
        assert!(!response.body.contains(&token));
        assert!(response.body.len() < 500);

        // Unknown path and wrong method.
        let headers = vec![
            ("Authorization".to_string(), format!("Bearer {token}")),
            ("Content-Length".to_string(), "0".to_string()),
        ];
        let response = send_request(&handle.url, "POST", "/nope", &headers, "");
        assert_eq!(response.status, 404);
        let response = send_request(&handle.url, "GET", "/tool", &headers, "");
        assert_eq!(response.status, 405);

        // Malformed shape: non-object arguments and unexpected fields.
        let response = post_json(
            &handle.url,
            Some(&token),
            r#"{"tool":"anvil_app_read","arguments":[]}"#,
        );
        assert_eq!(response.status, 400);
        let response = post_json(
            &handle.url,
            Some(&token),
            r#"{"tool":"anvil_app_read","arguments":{},"extra":1}"#,
        );
        assert_eq!(response.status, 400);

        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "malformed requests must never reach the tool handler"
        );
        handle.shutdown();

        // Unknown tool through the real dispatcher fails closed with a bounded
        // error (no panic, no token echo, no args echo).
        let h = BridgeSuperbot::new("http-unknown-tool");
        let real = HostBridgeHandle::start(Arc::downgrade(&h.superbot)).expect("start real bridge");
        let secret_arg = "must-not-echo-secret-arg";
        let body = format!(
            r#"{{"requestId":"req-unknown","tool":"anvil_unknown_tool","arguments":{{"secret":"{secret_arg}"}}}}"#
        );
        let response = post_json(&real.url, Some(&real.token), &body);
        assert_eq!(response.status, 200);
        let parsed: Value = serde_json::from_str(&response.body).expect("unknown tool json");
        assert_eq!(parsed["ok"], json!(false));
        let error = parsed["error"].as_str().expect("error text");
        assert!(error.contains("unknown host tool"), "{error}");
        assert!(error.chars().count() <= 400, "{error}");
        assert!(!error.contains(&real.token));
        assert!(!error.contains(secret_arg));
        real.shutdown();
        h.cleanup();
    }

    #[test]
    fn bridge_routes_app_capabilities_and_read_without_approval() {
        let h = BridgeSuperbot::new("app-read");
        let result = dispatch_tool(
            &h.superbot,
            "anvil_app_capabilities",
            &json!({}),
            "req-cap",
            START,
        )
        .expect("capabilities route");
        assert_eq!(result["ok"], json!(true));
        assert_eq!(result["action"], json!("app.capabilities"));
        assert_eq!(result["mode"], json!("read"));
        assert_eq!(result["result"]["count"], json!(3));

        let calls = h.backend.app_calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "app.capabilities");
        assert_eq!(calls[0].1, json!({}));
        assert!(!calls[0].2, "anvil_app_capabilities must use read mode");

        let read = dispatch_tool(
            &h.superbot,
            "anvil_app_read",
            &json!({ "action": "mcp.list", "params": { "limit": 5 } }),
            "req-read",
            START,
        )
        .expect("app read route");
        assert_eq!(read["ok"], json!(true));
        assert_eq!(read["action"], json!("mcp.list"));
        assert_eq!(read["params"], json!({ "limit": 5 }));
        let calls = h.backend.app_calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].0, "mcp.list");
        assert_eq!(calls[1].1, json!({ "limit": 5 }));
        assert!(!calls[1].2);

        // Full loopback wiring: HostBridgeHandle::start(Weak<Superbot>) keeps
        // the protocol framing and parses the file/app result back through.
        let handle = HostBridgeHandle::start(Arc::downgrade(&h.superbot)).expect("start bridge");
        assert!(handle.url.starts_with("http://127.0.0.1:"));
        let body = r#"{"requestId":"req-http","tool":"anvil_app_capabilities","arguments":{}}"#;
        let response = post_json(&handle.url, Some(&handle.token), body);
        assert_eq!(response.status, 200);
        assert!(response.head.contains("Content-Type: application/json"));
        assert!(response.head.contains("Connection: close"));
        let parsed: Value = serde_json::from_str(&response.body).expect("response json");
        assert_eq!(parsed["ok"], json!(true));
        assert_eq!(parsed["result"]["action"], json!("app.capabilities"));
        assert_eq!(parsed["result"]["mode"], json!("read"));
        assert_eq!(h.backend.app_calls().len(), 3);
        handle.shutdown();
        h.cleanup();
    }

    #[test]
    fn bridge_write_action_requires_approval_and_policy_denies_self_approval() {
        let h = BridgeSuperbot::new("write-approval");
        // Production wires SuperbotUiApprovalGate (which would wait for a user
        // card); tests use the scripted pending gate so no self-approval is
        // possible and the call returns immediately.
        h.superbot
            .set_host_approval_gate(ScriptedApprovalGate::new([ApprovalOutcome::Pending]));
        let error = dispatch_tool(
            &h.superbot,
            "anvil_app_write",
            &json!({
                "action": "mcp.add",
                "params": { "runtimeId": "r", "name": "n", "transport": "stdio" }
            }),
            "req-write",
            START,
        )
        .expect_err("write must require approval");
        assert!(error.contains("approval required"), "{error}");
        assert!(error.chars().count() <= 400, "{error}");
        assert!(
            h.backend.app_calls().is_empty(),
            "backend must not execute before the trusted host approval"
        );

        let events_path = h.data_dir.join(WORKSPACE_REL).join("events.jsonl");
        let events = std::fs::read_to_string(&events_path).expect("workspace events");
        assert!(
            events.contains("approval_requested"),
            "pending approval must be recorded in the workspace event log"
        );
        let snapshot = h.superbot.snapshot(START).expect("snapshot");
        assert!(snapshot["busyOperation"].is_null(), "bridge must clear busy state");
        h.cleanup();
    }

    #[test]
    fn bridge_browser_plan_task_ask_user_routes_use_existing_executor() {
        let h = BridgeSuperbot::new("routes");
        let browser = FakeBrowser::new();
        h.superbot
            .set_browser_tool_backend(Arc::clone(&browser) as Arc<dyn BrowserToolBackend>);

        let opened = dispatch_tool(
            &h.superbot,
            "anvil_browser_open",
            &json!({ "url": "https://example.com" }),
            "req-b-open",
            START,
        )
        .expect("browser open route");
        assert_eq!(opened["ok"], json!(true));
        assert_eq!(opened["sessionId"], json!("owned-1"));
        let observed = dispatch_tool(
            &h.superbot,
            "anvil_browser_observe",
            &json!({ "includeRefs": true, "maxElements": 10 }),
            "req-b-observe",
            START,
        )
        .expect("browser observe route");
        assert_eq!(observed["ok"], json!(true));
        let calls = browser.calls();
        assert_eq!(calls[0].0, "browser.open");
        assert_eq!(calls[0].1["url"], json!("https://example.com"));
        assert_eq!(calls[1].0, "browser.observe");
        assert_eq!(calls[1].1["maxElements"], json!(10));

        let plan = dispatch_tool(&h.superbot, "anvil_plan_get", &json!({}), "req-plan", START)
            .expect("plan get route");
        assert!(plan.is_object(), "plan.get must return parsed plan JSON: {plan}");
        assert!(plan.get("status").is_some());

        let tasks = dispatch_tool(&h.superbot, "anvil_task_list", &json!({}), "req-tasks", START)
            .expect("task list route");
        assert!(tasks["tasks"].is_array());
        assert!(tasks["approvals"].is_array());
        assert!(tasks["goals"].is_array());
        assert!(tasks["pending"].is_array());

        let asked = dispatch_tool(
            &h.superbot,
            "anvil_ask_user",
            &json!({ "question": "要继续吗？", "choices": ["继续", "停止"] }),
            "req-ask",
            START,
        )
        .expect("ask_user route");
        assert_eq!(asked["status"], json!("pending_question"));
        let pending_id = asked["pendingId"].as_str().expect("pending id");
        let snapshot = h.superbot.snapshot(START).expect("snapshot");
        assert!(
            snapshot["pending"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["id"] == json!(pending_id)),
            "ask_user must persist pending through the existing handler"
        );

        let error = dispatch_tool(
            &h.superbot,
            "anvil_unknown_tool",
            &json!({}),
            "req-unknown",
            START,
        )
        .expect_err("unknown tool must fail closed");
        assert!(error.starts_with("unknown host tool:"));
        assert!(snapshot["busyOperation"].is_null());
        h.cleanup();
    }

    #[test]
    fn goal_and_pending_wrappers_validate_persist_and_clear() {
        let h = BridgeSuperbot::new("goal-pending");

        let created = dispatch_tool(
            &h.superbot,
            "anvil_goal_create",
            &json!({
                "title": "  发布计划  ",
                "description": "  分两步  ",
                "steps": ["第一步", { "text": "第二步", "status": "active" }]
            }),
            "req-goal-create",
            START,
        )
        .expect("goal create");
        assert_eq!(created["ok"], json!(true));
        let goal = &created["goal"];
        assert_eq!(goal["title"], json!("发布计划"));
        assert_eq!(goal["description"], json!("分两步"));
        assert_eq!(goal["status"], json!("active"));
        assert_eq!(goal["steps"].as_array().unwrap().len(), 2);
        assert_eq!(goal["steps"][1]["status"], json!("active"));
        let goal_id = goal["id"].as_str().expect("goal id").to_string();

        let state_path = h.data_dir.join("superbot").join("state.json");
        let state_text = std::fs::read_to_string(&state_path).expect("state.json");
        assert!(state_text.contains("发布计划"));

        let updated = dispatch_tool(
            &h.superbot,
            "anvil_goal_update",
            &json!({
                "id": goal_id,
                "title": "发布计划 2",
                "status": "paused",
                "steps": ["新步骤"]
            }),
            "req-goal-update",
            START,
        )
        .expect("goal update");
        assert_eq!(updated["ok"], json!(true));
        assert_eq!(updated["goal"]["id"], json!(goal_id));
        assert_eq!(updated["goal"]["title"], json!("发布计划 2"));
        assert_eq!(updated["goal"]["status"], json!("paused"));
        assert_eq!(updated["goal"]["steps"][0]["text"], json!("新步骤"));

        assert!(
            dispatch_tool(
                &h.superbot,
                "anvil_goal_create",
                &json!({ "title": "   " }),
                "req-goal-bad-title",
                START
            )
            .is_err()
        );
        assert!(
            dispatch_tool(
                &h.superbot,
                "anvil_goal_create",
                &json!({ "title": "x", "steps": "not-array" }),
                "req-goal-bad-steps",
                START
            )
            .is_err()
        );
        assert!(
            dispatch_tool(
                &h.superbot,
                "anvil_goal_update",
                &json!({ "id": goal_id }),
                "req-goal-empty-patch",
                START
            )
            .is_err()
        );
        assert!(
            dispatch_tool(
                &h.superbot,
                "anvil_goal_update",
                &json!({ "id": goal_id, "status": "bogus" }),
                "req-goal-bad-status",
                START
            )
            .is_err()
        );

        let pending = dispatch_tool(
            &h.superbot,
            "anvil_pending_create",
            &json!({
                "title": "选择方案",
                "background": "两个方案各有取舍",
                "options": ["方案 A", "方案 B"],
                "next": "等待用户选择"
            }),
            "req-pending-create",
            START,
        )
        .expect("pending create");
        assert_eq!(pending["ok"], json!(true));
        let state_with_pending = std::fs::read_to_string(&state_path).expect("state.json");
        assert!(state_with_pending.contains("选择方案"));
        let snapshot = h.superbot.snapshot(START).expect("snapshot");
        let pending_id = snapshot["pending"][0]["id"]
            .as_str()
            .expect("pending id")
            .to_string();

        for bad in [
            json!({ "title": "t", "background": "b", "next": "n", "options": [] }),
            json!({ "title": "t", "background": "b", "next": "n" }),
            json!({ "title": "t", "background": "b", "next": "n", "options": ["ok", "   "] }),
            json!({ "title": "t", "background": "b", "next": "n", "options": ["ok", 7] }),
            json!({ "title": "t", "background": "b", "next": "n", "options": ["1","2","3","4","5","6","7"] }),
            json!({ "title": "   ", "background": "b", "next": "n", "options": ["ok"] }),
        ] {
            assert!(
                dispatch_tool(
                    &h.superbot,
                    "anvil_pending_create",
                    &bad,
                    "req-pending-bad",
                    START
                )
                .is_err(),
                "invalid pending args must be rejected: {bad}"
            );
        }

        let cleared = dispatch_tool(
            &h.superbot,
            "anvil_pending_clear",
            &json!({ "id": pending_id }),
            "req-pending-clear",
            START,
        )
        .expect("pending clear");
        assert_eq!(cleared["ok"], json!(true));
        assert_eq!(cleared["cleared"], json!(true));
        let snapshot = h.superbot.snapshot(START).expect("snapshot");
        assert!(snapshot["pending"].as_array().unwrap().is_empty());

        let cleared_again = dispatch_tool(
            &h.superbot,
            "anvil_pending_clear",
            &json!({ "id": pending_id }),
            "req-pending-clear-again",
            START,
        )
        .expect("pending clear again");
        assert_eq!(cleared_again["ok"], json!(true));
        assert_eq!(cleared_again["cleared"], json!(false));
        assert!(
            dispatch_tool(
                &h.superbot,
                "anvil_pending_clear",
                &json!({}),
                "req-pending-clear-no-id",
                START
            )
            .is_err()
        );
        assert!(h.backend.emits.load(Ordering::SeqCst) > 0);
        assert!(snapshot["busyOperation"].is_null());
        h.cleanup();
    }

    #[test]
    fn bridge_shutdown_is_idempotent_and_stops_listening() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let handle = HostBridgeHandle::start_with_handler(Arc::new(
            move |tool: &str, arguments: &Value, request_id: &str| -> Result<Value, String> {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(json!({
                    "pong": true,
                    "tool": tool,
                    "url": arguments.get("url").cloned().unwrap_or(Value::Null),
                    "requestId": request_id
                }))
            },
        ))
        .expect("start bridge");
        let body = r#"{"requestId":"req-ping","tool":"anvil_ping","arguments":{"url":"https://example.com"}}"#;
        let response = post_json(&handle.url, Some(&handle.token), body);
        assert_eq!(response.status, 200);
        let parsed: Value = serde_json::from_str(&response.body).expect("response json");
        assert_eq!(parsed["ok"], json!(true));
        assert_eq!(parsed["result"]["pong"], json!(true));
        assert_eq!(parsed["result"]["tool"], json!("anvil_ping"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let header_content_length = response
            .head
            .lines()
            .find_map(|line| line.strip_prefix("Content-Length: "))
            .and_then(|value| value.trim().parse::<usize>().ok())
            .expect("content-length header");
        assert_eq!(header_content_length, response.body.len());

        let addr = bridge_port(&handle);
        let started = Instant::now();
        handle.shutdown();
        handle.shutdown();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "shutdown must be bounded"
        );
        assert!(
            TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_err(),
            "listener must be closed after shutdown"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
