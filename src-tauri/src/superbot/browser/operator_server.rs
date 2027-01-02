//! Host-only loopback HTTP server for one browser-operator tool session.
//!
//! A dedicated listener on `127.0.0.1:0` owned by one browser task. It is
//! unrelated to the ordinary `/rpc` bridge server and never falls back to an
//! active tab. Only `POST /superbot-browser/<token>` is accepted with a random
//! 32-byte OS-entropy token; every other path or token gets the same generic
//! 404 so a probe cannot learn whether a token exists. Requests are bounded
//! (64 KiB body, 5 s socket read/write timeout, 8 KiB header, at most 4
//! concurrent handlers), malformed input gets a bounded JSON error, a panicking
//! handler becomes a bounded 500 without killing the server, and responses are
//! capped. The server thread owns the listener and is joined (closing the
//! port) on `stop`/drop; it logs nothing.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{Value, json};

/// Hard request body bound (64 KiB).
pub(super) const MAX_REQUEST_BODY_BYTES: usize = 64 * 1024;
const MAX_HEADER_BYTES: usize = 8 * 1024;
const MAX_RESPONSE_BODY_BYTES: usize = 32 * 1024;
const SOCKET_TIMEOUT: Duration = Duration::from_secs(5);
const ACCEPT_POLL: Duration = Duration::from_millis(5);
const MAX_INFLIGHT_HANDLERS: usize = 4;
const ROUTE_PREFIX: &str = "/superbot-browser/";
const TOKEN_BYTES: usize = 32;

pub(super) type ToolHandler = Arc<dyn Fn(&[u8]) -> (u16, Value) + Send + Sync>;

fn error_body(code: &str, message: &str) -> Value {
    json!({ "ok": false, "code": code, "error": message })
}

/// 32 bytes of OS entropy as lowercase hex. Unix reads `/dev/urandom` and
/// Windows calls `BCryptGenRandom`; every other platform fails closed instead
/// of emitting a guessable token.
#[cfg(unix)]
pub(crate) fn random_token() -> Result<String, String> {
    let mut bytes = [0u8; TOKEN_BYTES];
    let mut source = std::fs::File::open("/dev/urandom")
        .map_err(|error| format!("browser operator: open /dev/urandom: {error}"))?;
    source
        .read_exact(&mut bytes)
        .map_err(|error| format!("browser operator: read /dev/urandom: {error}"))?;
    let mut token = String::with_capacity(TOKEN_BYTES * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(token, "{byte:02x}");
    }
    Ok(token)
}

#[cfg(windows)]
#[link(name = "bcrypt")]
unsafe extern "system" {
    fn BCryptGenRandom(
        algorithm: *mut std::ffi::c_void,
        buffer: *mut u8,
        length: u32,
        flags: u32,
    ) -> i32;
}

#[cfg(windows)]
pub(crate) fn random_token() -> Result<String, String> {
    // BCRYPT_USE_SYSTEM_PREFERRED_RNG asks bcrypt to use the OS system-preferred
    // CSPRNG so no algorithm handle has to be opened or closed.
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    let mut bytes = [0u8; TOKEN_BYTES];
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            bytes.as_mut_ptr(),
            TOKEN_BYTES as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status != 0 {
        return Err(format!(
            "browser operator: BCryptGenRandom failed with status {status:#x}"
        ));
    }
    let mut token = String::with_capacity(TOKEN_BYTES * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(token, "{byte:02x}");
    }
    Ok(token)
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn random_token() -> Result<String, String> {
    Err(
        "browser operator: no OS entropy source is available on this platform; refusing to emit a guessable token"
            .to_string(),
    )
}

fn validate_token(token: &str) -> Result<(), String> {
    if token.is_empty() || token.len() > 128 {
        return Err("browser operator: tool token length is out of range".to_string());
    }
    if !token
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        return Err("browser operator: tool token contains unsafe characters".to_string());
    }
    Ok(())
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
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Unknown",
    }
}

fn respond_json(
    stream: &mut TcpStream,
    status: u16,
    body: &str,
    extra_headers: &str,
) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n{extra_headers}\r\n",
        status_reason(status),
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    stream.flush()?;
    let _ = stream.shutdown(Shutdown::Write);
    Ok(())
}

fn not_found(stream: &mut TcpStream) -> std::io::Result<()> {
    // Wrong path, missing token and wrong token all answer the same generic
    // body so the response never reveals whether a token exists.
    respond_json(
        stream,
        404,
        &error_body("not_found", "not found").to_string(),
        "",
    )
}

struct RequestHead {
    method: String,
    target: String,
    content_length: Option<usize>,
    body_prefix: Vec<u8>,
}

enum HeadOutcome {
    Parsed(RequestHead),
    Rejected { status: u16, body: String },
    Closed,
}

fn read_head(stream: &mut TcpStream) -> std::io::Result<HeadOutcome> {
    let mut buffer = Vec::with_capacity(1024);
    let header_end = loop {
        if let Some(position) = find_header_end(&buffer) {
            break position;
        }
        if buffer.len() > MAX_HEADER_BYTES {
            return Ok(HeadOutcome::Rejected {
                status: 431,
                body: error_body("bad_request", "HTTP header exceeds limit").to_string(),
            });
        }
        let mut chunk = [0u8; 1024];
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Ok(HeadOutcome::Closed);
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let rejected = |status: u16, code: &str, message: &str| HeadOutcome::Rejected {
        status,
        body: error_body(code, message).to_string(),
    };
    if header_end > MAX_HEADER_BYTES {
        return Ok(rejected(431, "bad_request", "HTTP header exceeds limit"));
    }
    let Ok(head_text) = std::str::from_utf8(&buffer[..header_end]) else {
        return Ok(rejected(400, "bad_request", "malformed HTTP header"));
    };
    let mut lines = head_text.split("\r\n");
    let Some(request_line) = lines.next() else {
        return Ok(rejected(400, "bad_request", "malformed HTTP request line"));
    };
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Ok(rejected(400, "bad_request", "malformed HTTP request line"));
    };
    if !version.starts_with("HTTP/1.") {
        return Ok(rejected(400, "bad_request", "unsupported HTTP version"));
    }
    let mut content_length: Option<usize> = None;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Ok(rejected(400, "bad_request", "malformed HTTP header line"));
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim();
        match name.as_str() {
            "content-length" => {
                let Ok(length) = value.parse::<usize>() else {
                    return Ok(rejected(400, "bad_request", "invalid content-length"));
                };
                if let Some(previous) = content_length
                    && previous != length
                {
                    return Ok(rejected(400, "bad_request", "conflicting content-length"));
                }
                content_length = Some(length);
            }
            "transfer-encoding" => {
                return Ok(rejected(400, "bad_request", "chunked encoding is not accepted"));
            }
            _ => {}
        }
    }
    Ok(HeadOutcome::Parsed(RequestHead {
        method: method.to_string(),
        target: target.to_string(),
        content_length,
        body_prefix: buffer[header_end + 4..].to_vec(),
    }))
}

fn handle_connection(
    mut stream: TcpStream,
    handler: &ToolHandler,
    token: &str,
) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(SOCKET_TIMEOUT))?;
    stream.set_write_timeout(Some(SOCKET_TIMEOUT))?;
    let head = match read_head(&mut stream)? {
        HeadOutcome::Parsed(head) => head,
        HeadOutcome::Rejected { status, body } => {
            return respond_json(&mut stream, status, &body, "");
        }
        HeadOutcome::Closed => return Ok(()),
    };
    // Route and token are checked before the method so a wrong token never
    // learns that the route would accept POST.
    let Some(supplied_token) = head.target.strip_prefix(ROUTE_PREFIX) else {
        return not_found(&mut stream);
    };
    if !constant_time_eq(supplied_token.as_bytes(), token.as_bytes()) {
        return not_found(&mut stream);
    }
    if head.method != "POST" {
        return respond_json(
            &mut stream,
            405,
            &error_body("method_not_allowed", "only POST is allowed").to_string(),
            "Allow: POST\r\n",
        );
    }
    let Some(content_length) = head.content_length else {
        return respond_json(
            &mut stream,
            400,
            &error_body("bad_request", "content-length is required").to_string(),
            "",
        );
    };
    if content_length > MAX_REQUEST_BODY_BYTES {
        return respond_json(
            &mut stream,
            413,
            &error_body("request_too_large", "request body exceeds limit").to_string(),
            "",
        );
    }
    let mut body = head.body_prefix;
    if body.len() > content_length {
        return respond_json(
            &mut stream,
            400,
            &error_body("bad_request", "body exceeds content-length").to_string(),
            "",
        );
    }
    while body.len() < content_length {
        let mut chunk = [0u8; 1024];
        let remaining = content_length - body.len();
        let want = remaining.min(chunk.len());
        let read = stream.read(&mut chunk[..want])?;
        if read == 0 {
            return Ok(());
        }
        body.extend_from_slice(&chunk[..read]);
    }
    let outcome = catch_unwind(AssertUnwindSafe(|| handler(&body)));
    let (mut status, value) = match outcome {
        Ok(reply) => reply,
        Err(_) => (
            500,
            error_body("internal_error", "browser operator handler failed"),
        ),
    };
    let mut text = value.to_string();
    if text.len() > MAX_RESPONSE_BODY_BYTES {
        status = 500;
        text = error_body("response_too_large", "browser operator response exceeds limit")
            .to_string();
    }
    respond_json(&mut stream, status, &text, "")
}

struct ServerState {
    stop: AtomicBool,
    active: AtomicUsize,
    handlers: Mutex<Vec<JoinHandle<()>>>,
}

struct ActiveGuard(Arc<ServerState>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

fn accept_loop(listener: TcpListener, handler: ToolHandler, token: String, state: Arc<ServerState>) {
    loop {
        if state.stop.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((mut stream, _peer)) => {
                if state.stop.load(Ordering::SeqCst) {
                    break;
                }
                let _ = stream.set_nonblocking(false);
                if state.active.load(Ordering::SeqCst) >= MAX_INFLIGHT_HANDLERS {
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
                    let _ = respond_json(
                        &mut stream,
                        503,
                        &error_body("busy", "browser operator is busy").to_string(),
                        "",
                    );
                    continue;
                }
                state.active.fetch_add(1, Ordering::SeqCst);
                let handler = handler.clone();
                let token = token.clone();
                let worker_state = state.clone();
                let spawned = thread::Builder::new()
                    .name("anvil-browser-tool-request".to_string())
                    .spawn(move || {
                        let _guard = ActiveGuard(worker_state);
                        let _ = handle_connection(stream, &handler, &token);
                    });
                match spawned {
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
    // The listener drops here, closing the port.
}

/// One running loopback tool server. `stop`/drop closes the listener and joins
/// the accept thread and every in-flight request handler, so the port is
/// released once `stop` returns.
pub(super) struct ToolServer {
    endpoint: String,
    state: Arc<ServerState>,
    accept_thread: Mutex<Option<JoinHandle<()>>>,
}

impl ToolServer {
    pub(super) fn start(handler: ToolHandler, token: &str) -> Result<Self, String> {
        validate_token(token)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .map_err(|error| format!("browser operator: bind loopback tool server: {error}"))?;
        let address = listener
            .local_addr()
            .map_err(|error| format!("browser operator: tool server address: {error}"))?;
        if !address.ip().is_loopback() {
            return Err("browser operator: tool server bound a non-loopback address".to_string());
        }
        let endpoint = format!("http://127.0.0.1:{}{ROUTE_PREFIX}{token}", address.port());
        listener
            .set_nonblocking(true)
            .map_err(|error| format!("browser operator: tool server nonblocking: {error}"))?;
        let state = Arc::new(ServerState {
            stop: AtomicBool::new(false),
            active: AtomicUsize::new(0),
            handlers: Mutex::new(Vec::new()),
        });
        let token_owned = token.to_string();
        let accept_state = state.clone();
        let accept_thread = thread::Builder::new()
            .name("anvil-browser-tool-server".to_string())
            .spawn(move || {
                accept_loop(listener, handler, token_owned, accept_state);
            })
            .map_err(|error| format!("browser operator: tool server thread: {error}"))?;
        Ok(Self {
            endpoint,
            state,
            accept_thread: Mutex::new(Some(accept_thread)),
        })
    }

    pub(super) fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub(super) fn is_running(&self) -> bool {
        !self.state.stop.load(Ordering::SeqCst)
    }

    /// Idempotent: signal stop, join the accept thread (dropping the listener)
    /// and join in-flight handler threads.
    pub(super) fn stop(&self) {
        self.state.stop.store(true, Ordering::SeqCst);
        let accept = self
            .accept_thread
            .lock()
            .map(|mut guard| guard.take())
            .unwrap_or(None);
        if let Some(handle) = accept {
            let _ = handle.join();
        }
        let handlers: Vec<JoinHandle<()>> = {
            let mut guard = self
                .state
                .handlers
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *guard)
        };
        for handle in handlers {
            let _ = handle.join();
        }
    }
}

impl Drop for ToolServer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(any(unix, windows))]
    fn random_token_is_32_bytes_of_os_entropy_hex() {
        let first = random_token().expect("token");
        let second = random_token().expect("token");
        assert_eq!(first.len(), 64, "32 bytes hex");
        assert!(first.chars().all(|ch| ch.is_ascii_hexdigit()), "{first}");
        assert_eq!(first, first.to_ascii_lowercase());
        assert_ne!(first, second, "tokens must not repeat");
        validate_token(&first).expect("token path-safe");
    }

    #[test]
    fn tokens_reject_empty_oversized_and_path_unsafe_values() {
        assert!(validate_token("").is_err());
        assert!(validate_token(&"a".repeat(129)).is_err());
        assert!(validate_token("abc/def").is_err());
        assert!(validate_token("abc?def").is_err());
        assert!(validate_token("abc def").is_err());
        validate_token(&"a".repeat(64)).expect("hex token ok");
    }

    #[test]
    fn constant_time_compare_matches_only_identical_tokens() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }
}
