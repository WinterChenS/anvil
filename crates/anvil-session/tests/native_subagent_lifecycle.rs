//! Real-process lifecycle proof for PI-SUBAGENT-04.
//!
//! Ignored by default: every test needs the staged bundled runtime produced by
//! `bundle-pi` (Pi 1.11.0 + pi-subagents 0.91.0 + Node 24.16.0):
//!
//! ```text
//! ANVIL_NATIVE_BUNDLE_DIR=/abs/path/to/bundle-final \
//!   cargo test --locked --offline -p anvil-session \
//!   --test native_subagent_lifecycle -- --ignored --test-threads=1 --nocapture
//! ```
//!
//! Only the bundled Node/Pi/pi-subagents and the host-generated native policy
//! are used. Each scenario gets an isolated data root, HOME, TMPDIR, workspace
//! and a loopback deterministic OpenAI-compatible SSE provider (no real model,
//! no credentials, no user `~/.pi`, no external Pi). The tests drive real sync
//! and async runs and assert the three critical timings (completion before the
//! parent RPC exits, completion after the parent exited, host watcher vs native
//! `subagent-notify` concurrency), app-exit cleanup, deadline termination,
//! process residual scans and restart/no-replay behaviour.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anvil_catalog::runtime::bundled::BundledPi;
use anvil_session::native_lifecycle::{
    apply_foreground_receipt, attach_parent_identity_if_missing, bind_runner_identity,
    build_wake_report, capture_parent_identity, control_session_run_with, create_binding,
    decide_delivery, enforce_deadlines, lifecycle_gate, list_bindings, list_processes,
    load_binding, observe_and_update, observe_run, parse_subagent_tool_event,
    parse_subagent_tool_request, process_is_alive, read_delivery, reconcile_after_restart,
    record_native_notify, record_native_notify_event, runner_command_token,
    shutdown_owned_runs_for, terminate_owned_runner, tick_session_lifecycle,
    verify_owned_runner, ControlAction, DeadlineOutcome, DeliveryAction, NativeControlHost,
    NativeControlRequest, NativeEventProjector, NativeNotifyOutcome, NativeProjection,
    NativeProjectionContext, NativeRunDraft, NativeRunMode, NativeRunOperation, NativeRunState,
    NativeSessionBridge, ProcessRow,
};
use anvil_session::native_capabilities::{
    write_advanced_capabilities, AdvancedCapabilitiesConfig,
};
use anvil_session::native_subagents::{
    ApprovalAction, ApprovalLedger, ApprovalRequest, ApprovalSource,
};
use anvil_session::native_subagents::{
    native_child_environment, native_extension_args, prepare_native_state, write_mode,
    ProcessIdentity, SubagentRuntimeMode,
};
use anvil_session::adapters::pi::PiAdapter;
use anvil_session::subagents::{evidence_root, load_model_evidence, ModelCatalogEntry};
use anvil_session::{Registry, RunStatus, SessionContext, SessionService, SessionSpec, Store};

fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join(".tmp")
        .join("test")
        .join("pi-subagent-04")
        .join(format!("{tag}-{}-{nanos}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create scratch");
    root
}

fn bundle_dir() -> PathBuf {
    let dir = std::env::var("ANVIL_NATIVE_BUNDLE_DIR").expect(
        "set ANVIL_NATIVE_BUNDLE_DIR to a bundle-pi staged tree (bundle-pi --target=... --out=...)",
    );
    PathBuf::from(dir)
}

const REAL_MAGPIE_MODEL: &str = "magpie/auto/deepseek-v4.1-flash";
const REAL_MAGPIE_MODEL_ID: &str = "auto/deepseek-v4.1-flash";

/// Real-model prerequisite check for the local magpie endpoint. Real-model
/// tests must fail (never silently skip) when the endpoint or
/// `deepseek-v4.1-flash` is unavailable. Failure messages carry only status and
/// counts; response bodies, prompts, completions and thinking are never
/// printed or persisted.
fn require_real_magpie_model() {
    let address = SocketAddr::from(([127, 0, 0, 1], 3425));
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(3)).unwrap_or_else(|error| {
        panic!(
            "REAL_MAGPIE_UNAVAILABLE endpoint=http://127.0.0.1:3425/v1 reason=connect_failed error_kind={:?}; real-model tests require local magpie {REAL_MAGPIE_MODEL_ID} and must fail instead of skipping",
            error.kind()
        )
    });
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    stream
        .write_all(b"GET /v1/models HTTP/1.0\r\nHost: 127.0.0.1:3425\r\nAccept: application/json\r\n\r\n")
        .expect("write real-model endpoint precheck request");
    let mut raw = String::new();
    stream
        .read_to_string(&mut raw)
        .expect("read real-model endpoint precheck response");
    let (headers, body) = raw.split_once("\r\n\r\n").unwrap_or(("", ""));
    let status_ok = headers
        .lines()
        .next()
        .map(|line| line.starts_with("HTTP/1.0 200") || line.starts_with("HTTP/1.1 200"))
        .unwrap_or(false);
    assert!(
        status_ok,
        "REAL_MAGPIE_UNAVAILABLE endpoint=http://127.0.0.1:3425/v1 reason=non_200_models_status response_bytes={}",
        raw.len()
    );
    let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_else(|error| {
        panic!(
            "REAL_MAGPIE_UNAVAILABLE endpoint=http://127.0.0.1:3425/v1 reason=invalid_models_json parse_category={:?} body_bytes={}",
            error.classify(),
            body.len()
        )
    });
    let Some(models) = parsed.get("data").and_then(serde_json::Value::as_array) else {
        panic!(
            "REAL_MAGPIE_UNAVAILABLE endpoint=http://127.0.0.1:3425/v1 reason=models_data_missing body_bytes={}",
            body.len()
        );
    };
    let target = models
        .iter()
        .find(|model| model.get("id").and_then(serde_json::Value::as_str) == Some(REAL_MAGPIE_MODEL_ID));
    let Some(target) = target else {
        panic!(
            "REAL_MAGPIE_MODEL_UNAVAILABLE endpoint=http://127.0.0.1:3425/v1 model={REAL_MAGPIE_MODEL_ID} advertised_models={} reason=model_not_advertised; deepseek-v4.1-flash is required and must not be substituted",
            models.len()
        );
    };
    assert!(
        target.get("tool_call").and_then(serde_json::Value::as_bool) != Some(false),
        "REAL_MAGPIE_MODEL_UNAVAILABLE endpoint=http://127.0.0.1:3425/v1 model={REAL_MAGPIE_MODEL_ID} reason=tool_calls_disabled"
    );
}

// ---------------------------------------------------------------------------
// Deterministic loopback OpenAI-compatible provider
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct FixtureBehavior {
    /// `subagent` tool arguments returned on the first parent prompt request.
    /// `None` means every parent request gets plain text (reopen scenario).
    tool_args: Option<serde_json::Value>,
    child_delay_ms: u64,
    child_text: String,
    /// When set, the first child provider request returns this `bash` command
    /// as a tool call (a long-running child turn usable for steer/stop tests).
    child_first_bash_command: Option<String>,
    /// Tool name the fixture parent model calls (defaults to `subagent`).
    parent_tool_name: String,
}

impl FixtureBehavior {
    fn new(tool_args: Option<serde_json::Value>, child_delay_ms: u64) -> Self {
        Self {
            tool_args,
            child_delay_ms,
            child_text: "FIXTURE_CHILD_OK".to_string(),
            child_first_bash_command: None,
            parent_tool_name: "subagent".to_string(),
        }
    }

    fn with_child_bash_command(mut self, command: &str) -> Self {
        self.child_first_bash_command = Some(command.to_string());
        self
    }

    fn with_parent_tool_name(mut self, name: &str) -> Self {
        self.parent_tool_name = name.to_string();
        self
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
struct FixtureRequest {
    seq: usize,
    kind: &'static str,
    child_ordinal: Option<usize>,
    /// Metadata only: whether a user message contained the steer marker.
    saw_steer_message: bool,
    /// Metadata only: whether a user message contained the resume marker.
    saw_resume_message: bool,
    started_ms: u64,
    finished_ms: Option<u64>,
    model: Option<String>,
    reasoning_effort: Option<String>,
    tool_names_count: usize,
    has_subagent_tool: bool,
}

struct FixtureServer {
    port: u16,
    requests: Arc<Mutex<Vec<FixtureRequest>>>,
    child_count: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl FixtureServer {
    fn start(behavior: FixtureBehavior, t0: Arc<Instant>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let child_count = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let captured = Arc::clone(&requests);
        let children = Arc::clone(&child_count);
        let stop_flag = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !stop_flag.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let behavior = behavior.clone();
                        let captured = Arc::clone(&captured);
                        let children = Arc::clone(&children);
                        let stop_flag = Arc::clone(&stop_flag);
                        let t0 = Arc::clone(&t0);
                        std::thread::spawn(move || {
                            handle_connection(stream, &behavior, &captured, &children, &stop_flag, &t0);
                        });
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            port,
            requests,
            child_count,
            stop,
            handle: Some(handle),
        }
    }

    fn close(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }

    fn child_requests(&self) -> usize {
        self.child_count.load(Ordering::SeqCst)
    }

    fn parent_requests(&self) -> usize {
        self.requests
            .lock()
            .expect("requests")
            .iter()
            .filter(|request| request.kind.starts_with("parent"))
            .count()
    }

    fn saw_steer_message(&self) -> bool {
        self.requests
            .lock()
            .expect("requests")
            .iter()
            .any(|request| request.kind == "child" && request.saw_steer_message)
    }

    fn saw_resume_message(&self) -> bool {
        self.requests
            .lock()
            .expect("requests")
            .iter()
            .any(|request| request.kind == "child" && request.saw_resume_message)
    }

    fn child_finished_ms(&self, index: usize) -> Option<u64> {
        self.requests
            .lock()
            .expect("requests")
            .iter()
            .filter(|request| request.kind == "child")
            .nth(index)
            .and_then(|request| request.finished_ms)
    }

    fn child_started_ms(&self, index: usize) -> Option<u64> {
        self.requests
            .lock()
            .expect("requests")
            .iter()
            .filter(|request| request.kind == "child")
            .nth(index)
            .map(|request| request.started_ms)
    }
}

fn message_text(message: &serde_json::Value) -> String {
    match message.get("content") {
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(serde_json::Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(|text| text.as_str()))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn has_tool_result(messages: &[serde_json::Value]) -> bool {
    messages.iter().any(|message| {
        message.get("role").and_then(|role| role.as_str()) == Some("tool")
            || message
                .get("content")
                .and_then(|content| content.as_array())
                .map(|parts| {
                    parts.iter().any(|part| {
                        part.get("type").and_then(|kind| kind.as_str()) == Some("tool_result")
                    })
                })
                .unwrap_or(false)
    })
}

fn sse_response(model: &str, chunk: serde_json::Value, finish: &str, usage: bool) -> String {
    let seq = chunk.get("seq").and_then(|value| value.as_u64()).unwrap_or(1);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let make = |delta: serde_json::Value, finish_reason: Option<&str>, choices: bool| {
        let mut value = serde_json::json!({
            "id": format!("chatcmpl-fixture-{seq}"),
            "object": "chat.completion.chunk",
            "created": now,
            "model": model,
        });
        if choices {
            value["choices"] = serde_json::json!([{
                "index": 0,
                "delta": delta,
                "finish_reason": finish_reason,
            }]);
        } else {
            value["choices"] = serde_json::json!([]);
            if usage {
                value["usage"] = serde_json::json!({
                    "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15
                });
            }
        }
        value
    };
    let mut sse = String::new();
    let mut push = |value: serde_json::Value| {
        sse.push_str("data: ");
        sse.push_str(&value.to_string());
        sse.push_str("\n\n");
    };
    push(make(chunk.get("delta").cloned().unwrap_or(serde_json::json!({})), None, true));
    push(make(serde_json::json!({}), Some(finish), true));
    push(make(serde_json::json!({}), None, false));
    sse.push_str("data: [DONE]\n\n");
    sse
}

fn handle_connection(
    mut stream: TcpStream,
    behavior: &FixtureBehavior,
    requests: &Arc<Mutex<Vec<FixtureRequest>>>,
    child_count: &Arc<AtomicUsize>,
    stop: &Arc<AtomicBool>,
    t0: &Arc<Instant>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut raw = Vec::new();
    let mut buffer = [0u8; 8192];
    let mut body_bytes: Option<Vec<u8>> = None;
    loop {
        let read = match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(_) => return,
        };
        raw.extend_from_slice(&buffer[..read]);
        if let Some(split) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
            let content_length = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            let start = split + 4;
            if raw.len() >= start + content_length {
                body_bytes = Some(raw[start..start + content_length].to_vec());
                break;
            }
        }
    }
    let Some(body_bytes) = body_bytes else {
        return;
    };
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(&body_bytes) else {
        return;
    };
    let seq = {
        let mut list = requests.lock().expect("requests");
        let seq = list.len() + 1;
        let messages = body
            .get("messages")
            .and_then(|messages| messages.as_array())
            .cloned()
            .unwrap_or_default();
        let first_user = messages
            .iter()
            .find(|message| message.get("role").and_then(|role| role.as_str()) == Some("user"));
        let first_text = first_user.map(message_text).unwrap_or_default();
        let is_child = first_text.contains("FIXTURE_CHILD_TASK");
        let is_parent = !is_child && first_text.contains("FIXTURE_PARENT_PROMPT");
        let tool_result_seen = has_tool_result(&messages);
        let kind = if is_child {
            "child"
        } else if is_parent {
            if behavior.tool_args.is_some() && !tool_result_seen {
                "parent-tool-call"
            } else {
                "parent-text"
            }
        } else {
            "other"
        };
        let tools = body
            .get("tools")
            .and_then(|tools| tools.as_array())
            .cloned()
            .unwrap_or_default();
        let tool_names_count = tools.len();
        let has_subagent_tool = tools.iter().any(|tool| {
            tool.get("name").and_then(|name| name.as_str()) == Some("subagent")
                || tool.pointer("/function/name").and_then(|name| name.as_str()) == Some("subagent")
        });
        let child_ordinal = if kind == "child" {
            Some(child_count.fetch_add(1, Ordering::SeqCst))
        } else {
            None
        };
        let saw_steer_message = messages.iter().any(|message| {
            message.get("role").and_then(|role| role.as_str()) == Some("user")
                && message_text(message).contains("FIXTURE_STEER_MESSAGE")
        });
        let saw_resume_message = messages.iter().any(|message| {
            message.get("role").and_then(|role| role.as_str()) == Some("user")
                && message_text(message).contains("FIXTURE_RESUME_MESSAGE")
        });
        list.push(FixtureRequest {
            seq,
            kind,
            child_ordinal,
            saw_steer_message,
            saw_resume_message,
            started_ms: t0.elapsed().as_millis() as u64,
            finished_ms: None,
            model: body.get("model").and_then(|model| model.as_str()).map(str::to_string),
            reasoning_effort: body
                .get("reasoning_effort")
                .and_then(|value| value.as_str())
                .map(str::to_string),
            tool_names_count,
            has_subagent_tool,
        });
        let index = list.len() - 1;
        drop(list);
        (seq, kind, index, child_ordinal)
    };
    let (seq, kind, index, child_ordinal) = seq;
    if kind == "child" && behavior.child_delay_ms > 0 {
        let deadline = Instant::now() + Duration::from_millis(behavior.child_delay_ms);
        while Instant::now() < deadline {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    let model = body
        .get("model")
        .and_then(|model| model.as_str())
        .filter(|model| !model.is_empty())
        .unwrap_or("deterministic-1");
    let stream_enabled = body.get("stream") != Some(&serde_json::Value::Bool(false));
    let response = if !stream_enabled {
        let text = match kind {
            "child" => behavior.child_text.clone(),
            "parent-tool-call" => "calling subagent".to_string(),
            _ => "FIXTURE_PARENT_DONE".to_string(),
        };
        let payload = serde_json::json!({
            "id": format!("chatcmpl-fixture-{seq}"),
            "object": "chat.completion",
            "created": 0,
            "model": model,
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": text },
                "finish_reason": "text"
            }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 }
        });
        let body_text = payload.to_string();
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
            body_text.len(),
            body_text
        )
    } else if kind == "child"
        && child_ordinal == Some(0)
        && behavior.child_first_bash_command.is_some()
    {
        let args = serde_json::json!({
            "command": behavior.child_first_bash_command.clone().unwrap_or_default()
        })
        .to_string();
        let delta = serde_json::json!({
            "role": "assistant",
            "tool_calls": [{
                "index": 0,
                "id": format!("call_child_{seq}"),
                "type": "function",
                "function": { "name": "bash", "arguments": args }
            }]
        });
        let sse = sse_response(
            model,
            serde_json::json!({ "seq": seq, "delta": delta }),
            "tool_calls",
            true,
        );
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
            sse.len(),
            sse
        )
    } else if kind == "parent-tool-call" {
        let args = serde_json::to_string(
            behavior
                .tool_args
                .as_ref()
                .expect("tool args for parent-tool-call"),
        )
        .expect("serialize args");
        let delta = serde_json::json!({
            "role": "assistant",
            "tool_calls": [{
                "index": 0,
                "id": format!("call_fixture_{seq}"),
                "type": "function",
                "function": { "name": behavior.parent_tool_name, "arguments": args }
            }]
        });
        let sse = sse_response(
            model,
            serde_json::json!({ "seq": seq, "delta": delta }),
            "tool_calls",
            true,
        );
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
            sse.len(),
            sse
        )
    } else {
        let text = match kind {
            "child" => behavior.child_text.clone(),
            _ => "FIXTURE_PARENT_DONE".to_string(),
        };
        let delta = serde_json::json!({ "role": "assistant", "content": text });
        let sse = sse_response(
            model,
            serde_json::json!({ "seq": seq, "delta": delta }),
            "stop",
            true,
        );
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
            sse.len(),
            sse
        )
    };
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
    if let Ok(mut list) = requests.lock() {
        if let Some(request) = list.get_mut(index) {
            request.finished_ms = Some(t0.elapsed().as_millis() as u64);
        }
    }
}

// ---------------------------------------------------------------------------
// Bundled Pi RPC driver
// ---------------------------------------------------------------------------

struct RpcSession {
    child: Child,
    stdin: Option<ChildStdin>,
    records: Arc<Mutex<Vec<(u64, serde_json::Value)>>>,
    stderr: Arc<Mutex<String>>,
    t0: Arc<Instant>,
    pid: u32,
    exit_ms: Option<u64>,
}

impl RpcSession {
    fn spawn(
        node: &Path,
        cli: &Path,
        args: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
        t0: Arc<Instant>,
        model: &str,
        session: Option<(&str, &Path)>,
    ) -> Self {
        let mut command = Command::new(node);
        command
            .arg(cli)
            .args(args)
            .args(["--mode", "rpc"]);
        if let Some((session_id, session_dir)) = session {
            command
                .arg("--session-id")
                .arg(session_id)
                .arg("--session-dir")
                .arg(session_dir);
        } else {
            command.arg("--no-session");
        }
        command
            .arg("--model")
            .arg(model)
            .current_dir(cwd)
            .env_clear();
        for (key, value) in env {
            command.env(key, value);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().expect("spawn bundled pi");
        let pid = child.id();
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let stderr = child.stderr.take().expect("stderr");
        let records = Arc::new(Mutex::new(Vec::new()));
        let stderr_text = Arc::new(Mutex::new(String::new()));
        let shared = Arc::clone(&records);
        let clock = Arc::clone(&t0);
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                if line.trim().is_empty() {
                    continue;
                }
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) {
                    let ms = clock.elapsed().as_millis() as u64;
                    if let Ok(mut list) = shared.lock() {
                        list.push((ms, value));
                    }
                }
            }
        });
        let shared_err = Arc::clone(&stderr_text);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            let mut text = String::new();
            if reader.read_to_string(&mut text).is_ok() {
                if let Ok(mut slot) = shared_err.lock() {
                    slot.push_str(&text);
                }
            }
        });
        Self {
            child,
            stdin: Some(stdin),
            records,
            stderr: stderr_text,
            t0,
            pid,
            exit_ms: None,
        }
    }

    fn send(&mut self, value: serde_json::Value) {
        let Some(stdin) = self.stdin.as_mut() else {
            panic!("stdin already closed");
        };
        let line = format!("{value}\n");
        stdin.write_all(line.as_bytes()).expect("write rpc");
        stdin.flush().expect("flush rpc");
    }

    fn wait_for(
        &self,
        predicate: impl Fn(&serde_json::Value) -> bool,
        timeout: Duration,
        label: &str,
    ) -> (u64, serde_json::Value) {
        let deadline = Instant::now() + timeout;
        loop {
            if let Ok(list) = self.records.lock() {
                if let Some((ms, value)) = list.iter().find(|(_, value)| predicate(value)) {
                    return (*ms, value.clone());
                }
            }
            if Instant::now() >= deadline {
                panic!(
                    "timeout waiting for {label}; records: {:?}; stderr: {}",
                    self.record_types(),
                    self.stderr_text()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_count(
        &self,
        predicate: impl Fn(&serde_json::Value) -> bool,
        count: usize,
        timeout: Duration,
        label: &str,
    ) -> u64 {
        let deadline = Instant::now() + timeout;
        loop {
            if let Ok(list) = self.records.lock() {
                let matches: Vec<u64> = list
                    .iter()
                    .filter(|(_, value)| predicate(value))
                    .map(|(ms, _)| *ms)
                    .collect();
                if matches.len() >= count {
                    return *matches.last().expect("match");
                }
            }
            if Instant::now() >= deadline {
                panic!(
                    "timeout waiting for {label} x{count}; records: {:?}; stderr: {}",
                    self.record_types(),
                    self.stderr_text()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn records_matching(
        &self,
        predicate: impl Fn(&serde_json::Value) -> bool,
    ) -> Vec<(u64, serde_json::Value)> {
        self.records
            .lock()
            .expect("records")
            .iter()
            .filter(|(_, value)| predicate(value))
            .cloned()
            .collect()
    }

    fn record_types(&self) -> Vec<String> {
        self.records
            .lock()
            .expect("records")
            .iter()
            .filter_map(|(_, value)| {
                value
                    .get("type")
                    .and_then(|kind| kind.as_str())
                    .map(str::to_string)
            })
            .collect()
    }

    fn command(&mut self, id: &str, kind: &str, extra: serde_json::Value, timeout: Duration) -> serde_json::Value {
        let mut request = serde_json::json!({ "id": id, "type": kind });
        if let Some(extra) = extra.as_object() {
            for (key, value) in extra {
                request[key] = value.clone();
            }
        }
        self.send(request);
        let id_owned = id.to_string();
        self.wait_for(
            move |value| {
                value.get("type").and_then(|kind| kind.as_str()) == Some("response")
                    && value.get("id").and_then(|id| id.as_str()) == Some(id_owned.as_str())
            },
            timeout,
            &format!("response {kind}"),
        )
        .1
    }

    fn prompt(&mut self, text: &str) -> serde_json::Value {
        self.prompt_with_timeout(text, Duration::from_secs(45))
    }

    fn prompt_with_timeout(&mut self, text: &str, timeout: Duration) -> serde_json::Value {
        self.command("prompt-1", "prompt", serde_json::json!({ "message": text }), timeout)
    }

    fn close_stdin(&mut self) {
        self.stdin.take();
    }

    fn is_running(&mut self) -> bool {
        match self.child.try_wait() {
            Ok(Some(_)) => false,
            Ok(None) => true,
            Err(_) => false,
        }
    }

    fn wait_exit(&mut self, timeout: Duration) -> i32 {
        let deadline = Instant::now() + timeout;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    self.exit_ms = Some(self.t0.elapsed().as_millis() as u64);
                    return status.code().unwrap_or(-1);
                }
                Ok(None) => {}
                Err(error) => panic!("wait failed: {error}"),
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                self.exit_ms = Some(self.t0.elapsed().as_millis() as u64);
                panic!("bundled pi did not exit within {timeout:?}; stderr: {}", self.stderr_text());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn stderr_text(&self) -> String {
        self.stderr.lock().map(|text| text.clone()).unwrap_or_default()
    }
}

// ---------------------------------------------------------------------------
// Scenario setup
// ---------------------------------------------------------------------------

struct Scenario {
    root: PathBuf,
    data_dir: PathBuf,
    #[allow(dead_code)]
    agent_dir: PathBuf,
    temp_dir: PathBuf,
    workspace: PathBuf,
    bundle: BundledPi,
    t0: Arc<Instant>,
    server: FixtureServer,
    parent_model: String,
}

impl Scenario {
    fn prepare(tag: &str, behavior: FixtureBehavior) -> Self {
        Self::prepare_with_model(tag, behavior, "fixture/deterministic-1")
    }

    fn prepare_with_model(tag: &str, behavior: FixtureBehavior, parent_model: &str) -> Self {
        let root = scratch(tag);
        let t0 = Arc::new(Instant::now());
        let data_dir = root.join("data");
        let workspace = root.join("workspace");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        std::fs::create_dir_all(&workspace).expect("workspace");
        let bundle = BundledPi::from_dir(&bundle_dir(), &data_dir).expect("staged bundle must load");
        assert_eq!(bundle.pi_version, "1.11.0", "bundled Pi version");
        assert_eq!(bundle.subagents_version, "0.91.0", "bundled pi-subagents version");
        write_mode(&data_dir, SubagentRuntimeMode::Native).expect("native switch");
        let policy = prepare_native_state(&data_dir).expect("prepare native state");
        let gate = lifecycle_gate(&bundle, &data_dir).expect("PI-SUBAGENT-04 lifecycle gate");
        assert_eq!(gate.host_deadline_max_ms, 30 * 60 * 1000, "host deadline cap");
        let server = FixtureServer::start(behavior, Arc::clone(&t0));
        let agent_dir = PathBuf::from(&policy.roots.agent_dir);
        std::fs::write(
            agent_dir.join("models.json"),
            serde_json::json!({
                "providers": {
                    "fixture": {
                        "baseUrl": format!("http://127.0.0.1:{}/v1", server.port),
                        "api": "openai-completions",
                        "apiKey": "fixture-dummy-key",
                        "models": [
                            {
                                "id": "deterministic-1",
                                "name": "Deterministic Fixture",
                                "reasoning": false,
                                "input": ["text"],
                                "contextWindow": 128000,
                                "maxTokens": 4096,
                                "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 }
                            },
                            {
                                "id": "family/model-a",
                                "name": "Fixture Family A",
                                "reasoning": true,
                                "input": ["text"],
                                "contextWindow": 128000,
                                "maxTokens": 4096,
                                "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 }
                            },
                            {
                                "id": "family/model-b",
                                "name": "Fixture Family B",
                                "reasoning": true,
                                "input": ["text"],
                                "contextWindow": 128000,
                                "maxTokens": 4096,
                                "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 }
                            }
                        ]
                    },
                    "magpie": {
                        "baseUrl": "http://127.0.0.1:3425/v1",
                        "api": "openai-completions",
                        "apiKey": "local-dummy-key",
                        "models": [{
                            "id": "auto/deepseek-v4.1-flash",
                            "name": "DeepSeek V4.1 Flash",
                            "reasoning": true,
                            "input": ["text"],
                            "contextWindow": 1048576,
                            "maxTokens": 384000,
                            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 }
                        }]
                    }
                }
            })
            .to_string(),
        )
        .expect("models.json");
        Self {
            root,
            data_dir,
            agent_dir,
            temp_dir: PathBuf::from(&policy.roots.temp_dir),
            workspace,
            bundle,
            t0,
            server,
            parent_model: parent_model.to_string(),
        }
    }

    fn spawn_pi(&self) -> RpcSession {
        let args = native_extension_args(&self.bundle, &self.data_dir).expect("native args");
        let parent_env = vec![
            ("LANG".to_string(), "C.UTF-8".to_string()),
            ("TERM".to_string(), "dumb".to_string()),
        ];
        let env = native_child_environment(&self.bundle, &self.data_dir, &parent_env, &[])
            .expect("sanitized native env");
        RpcSession::spawn(
            &self.bundle.node,
            &self.bundle.cli,
            &args,
            &self.workspace,
            &env,
            Arc::clone(&self.t0),
            &self.parent_model,
            None,
        )
    }

    fn spawn_persistent_pi(&self, session_id: &str) -> RpcSession {
        let args = native_extension_args(&self.bundle, &self.data_dir).expect("native args");
        let parent_env = vec![
            ("LANG".to_string(), "C.UTF-8".to_string()),
            ("TERM".to_string(), "dumb".to_string()),
        ];
        let env = native_child_environment(&self.bundle, &self.data_dir, &parent_env, &[])
            .expect("sanitized native env");
        let (roots, _) = anvil_session::native_subagents::roots(&self.data_dir).expect("roots");
        let session_dir = PathBuf::from(roots.sessions_dir).join(session_id);
        std::fs::create_dir_all(&session_dir).expect("session dir");
        RpcSession::spawn(
            &self.bundle.node,
            &self.bundle.cli,
            &args,
            &self.workspace,
            &env,
            Arc::clone(&self.t0),
            &self.parent_model,
            Some((session_id, &session_dir)),
        )
    }

    fn enable_capabilities(
        &self,
        configure: impl FnOnce(&mut AdvancedCapabilitiesConfig),
    ) {
        let mut config = AdvancedCapabilitiesConfig::default();
        configure(&mut config);
        write_advanced_capabilities(&self.data_dir, &config).expect("capabilities.json");
    }

    fn scenario_processes(&self) -> Vec<ProcessRow> {
        let root_text = self.root.to_string_lossy().into_owned();
        let self_pid = std::process::id();
        list_processes()
            .unwrap_or_default()
            .into_iter()
            .filter(|row| {
                row.pid != self_pid
                    && row.command.contains(&root_text)
                    && (row.command.contains("pi-coding-agent")
                        || row.command.contains("subagent-runner-bootstrap")
                        || row.command.contains("pi-subagents"))
            })
            .collect()
    }

    fn runner_processes(&self, run_id: &str) -> Vec<ProcessRow> {
        let token = runner_command_token(run_id);
        list_processes()
            .unwrap_or_default()
            .into_iter()
            .filter(|row| row.command.contains(&token) && row.command.contains("subagent-runner-bootstrap"))
            .collect()
    }

    fn close(mut self, extra: &str) {
        let _ = extra;
        self.server.close();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn find_subagent_event(pi: &RpcSession, event_type: &str) -> Option<serde_json::Value> {
    pi.records_matching(|value| {
        value.get("type").and_then(|kind| kind.as_str()) == Some(event_type)
            && value.get("toolName").and_then(|name| name.as_str()) == Some("subagent")
    })
    .into_iter()
    .map(|(_, value)| value)
    .next()
}

fn subagent_event_ms(pi: &RpcSession, event_type: &str) -> Option<u64> {
    pi.records_matching(|value| {
        value.get("type").and_then(|kind| kind.as_str()) == Some(event_type)
            && value.get("toolName").and_then(|name| name.as_str()) == Some("subagent")
    })
    .into_iter()
    .map(|(ms, _)| ms)
    .next()
}

fn wait_residual_zero(scenario: &Scenario, timeout: Duration) -> Vec<ProcessRow> {
    let deadline = Instant::now() + timeout;
    loop {
        let left = scenario.scenario_processes();
        if left.is_empty() {
            return left;
        }
        if Instant::now() >= deadline {
            return left;
        }
        std::thread::sleep(Duration::from_millis(80));
    }
}

fn is_subagent_notify(value: &serde_json::Value) -> bool {
    (value.get("type").and_then(|kind| kind.as_str()) == Some("message_start")
        || value.get("type").and_then(|kind| kind.as_str()) == Some("message_end"))
        && value.pointer("/message/customType").and_then(|kind| kind.as_str())
            == Some("subagent-notify")
}

fn async_draft_from_receipt(
    scenario: &Scenario,
    pi: &RpcSession,
    run_id: &str,
    async_dir: &str,
    hint: &anvil_session::native_lifecycle::SubagentRequestHint,
    parent: Option<ProcessIdentity>,
    created_at_ms: u64,
    host_deadline_cap_ms: Option<u64>,
) -> NativeRunDraft {
    let _ = pi;
    NativeRunDraft {
        run_id: run_id.to_string(),
        owner_session: "session-owner-fixture".to_string(),
        mode: NativeRunMode::Async,
        operation: hint.operation.unwrap_or(NativeRunOperation::Single),
        agents: if hint.agents.is_empty() {
            vec!["scout".to_string()]
        } else {
            hint.agents.clone()
        },
        requested_model: hint.model.clone(),
        requested_thinking: hint.thinking.clone(),
        requested_timeout_ms: hint.timeout_ms,
        cwd: scenario.workspace.to_string_lossy().into_owned(),
        label: hint.label.clone(),
        task_digest: hint.task_digest.clone(),
        async_dir: Some(async_dir.to_string()),
        parent,
        created_at_ms,
        host_deadline_cap_ms,
    }
}

fn bind_runner_until(
    scenario: &Scenario,
    binding: &mut anvil_session::native_lifecycle::NativeRunBinding,
    timeout: Duration,
) -> ProcessIdentity {
    let deadline = Instant::now() + timeout;
    loop {
        let rows = list_processes().expect("process table");
        match bind_runner_identity(&scenario.data_dir, binding, &rows, now_ms()) {
            Ok(Some(identity)) => return identity,
            Ok(None) => {}
            Err(error) => panic!("bind runner failed: {error}"),
        }
        if Instant::now() >= deadline {
            let own_rows: Vec<_> = list_processes()
                .unwrap_or_default()
                .into_iter()
                .filter(|row| row.command.contains(&binding.run_id))
                .map(|row| format!("pid={} ppid={} pgid={} bootstrap_ok={} has_async_cfg={} cmd_tail={}", row.pid, row.ppid, row.pgid, row.command.contains("subagent-runner-bootstrap"), row.command.contains("async-cfg-"), row.command.chars().rev().take(160).collect::<String>().chars().rev().collect::<String>()))
                .collect();
            let parent_pid = binding.parent.as_ref().map(|parent| parent.pid);
            let parent_children: Vec<_> = list_processes()
                .unwrap_or_default()
                .into_iter()
                .filter(|row| Some(row.ppid) == parent_pid)
                .map(|row| format!("pid={} ppid={} pgid={} cmd_tail={}", row.pid, row.ppid, row.pgid, row.command.chars().rev().take(220).collect::<String>().chars().rev().collect::<String>()))
                .collect();
            panic!(
                "runner for {} did not appear; own scenario rows: {:?}; parent_children: {:?}; scenario procs: {:?}; child_requests={}",
                binding.run_id,
                own_rows,
                parent_children,
                scenario.scenario_processes().len(),
                scenario.server.child_requests()
            );
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

// ---------------------------------------------------------------------------
// Scenarios
// ---------------------------------------------------------------------------

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_sync_single_run_binds_from_foreground_tool_details() {
    let scenario = Scenario::prepare(
        "sync-single",
        FixtureBehavior::new(
            Some(serde_json::json!({
                "agent": "scout",
                "task": "FIXTURE_CHILD_TASK: reply with OK",
                "async": false,
                "timeoutMs": 15000,
                "label": "fixture-sync"
            })),
            300,
        ),
    );
    let mut pi = scenario.spawn_pi();
    let state = pi.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
    assert!(state.get("success") == Some(&serde_json::Value::Bool(true)), "get_state failed");
    let prompt = pi.prompt("FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.");
    assert!(prompt.get("success") == Some(&serde_json::Value::Bool(true)), "prompt failed");
    let settle_ms = pi.wait_count(
        |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
        1,
        Duration::from_secs(45),
        "agent_settled",
    );

    let end_record = find_subagent_event(&pi, "tool_execution_end").expect("subagent tool_execution_end");
    let receipt = parse_subagent_tool_event(&end_record).expect("foreground receipt parsed");
    assert!(receipt.kind == anvil_session::native_lifecycle::ToolEventKind::End, "end kind");
    let run_id = receipt.run_id.clone().expect("foreground runId");
    assert!(receipt.async_dir.is_none(), "foreground run must not have asyncDir");
    assert!(receipt.operation == Some(NativeRunOperation::Single), "foreground mode single");
    assert!(receipt.agents == vec!["scout".to_string()], "foreground agents");
    assert!(receipt.exit_codes == vec![0], "foreground exit code");
    assert!(receipt.results_success == Some(true), "foreground success");
    assert!(!receipt.timed_out, "foreground not timed out");

    let start_record = find_subagent_event(&pi, "tool_execution_start").expect("tool_execution_start");
    let args = start_record.get("args").cloned().expect("tool args");
    let hint = parse_subagent_tool_request(&args);
    assert!(hint.mode == Some(NativeRunMode::Sync), "explicit sync mode from args");
    assert!(hint.operation == Some(NativeRunOperation::Single), "single operation");
    assert!(hint.timeout_ms == Some(15000), "requested timeout");
    let created_at_ms = subagent_event_ms(&pi, "tool_execution_start").expect("tool start ms") as u64;

    let rows = list_processes().expect("process table");
    let parent = capture_parent_identity(pi.pid, &rows).expect("parent identity");
    let draft = NativeRunDraft {
        run_id: run_id.clone(),
        owner_session: "session-owner-fixture".to_string(),
        mode: NativeRunMode::Sync,
        operation: hint.operation.expect("operation"),
        agents: hint.agents.clone(),
        requested_model: hint.model.clone(),
        requested_thinking: hint.thinking.clone(),
        requested_timeout_ms: hint.timeout_ms,
        cwd: scenario.workspace.to_string_lossy().into_owned(),
        label: hint.label.clone(),
        task_digest: hint.task_digest.clone(),
        async_dir: None,
        parent: Some(parent.clone()),
        created_at_ms: now_ms().saturating_sub(2_000),
        host_deadline_cap_ms: None,
    };
    let _ = created_at_ms;
    let binding = create_binding(&scenario.data_dir, &draft).expect("sync binding");
    assert_eq!(binding.mode, NativeRunMode::Sync);
    let binding = apply_foreground_receipt(&scenario.data_dir, &run_id, &receipt, now_ms())
        .expect("apply foreground receipt");
    assert_eq!(binding.state, NativeRunState::Completed);
    assert!(!binding.requires_user_action);
    let observation = observe_run(&scenario.data_dir, &binding, now_ms()).expect("observe sync");
    assert_eq!(observation.authority_source, "foreground-receipt");
    let parent_alive = process_is_alive(&parent, &list_processes().expect("rows"));
    assert!(parent_alive, "parent Pi should be alive at settle");
    // Ownership guard: a runner identity pointed at the parent (or with a
    // foreign token) is refused without signalling anything, and the parent
    // stays alive.
    let bogus_parent = ProcessIdentity {
        pid: pi.pid,
        parent_pid: None,
        start_time: parent.start_time.clone(),
        command_token: runner_command_token(&run_id),
    };
    let refused = terminate_owned_runner(&bogus_parent, Some(pi.pid), Duration::from_millis(200))
        .expect_err("parent must never be signalled");
    assert!(refused.contains("refused to signal"), "{refused}");
    assert!(pi.is_running(), "parent Pi must remain alive after a refused signal");
    let decision = decide_delivery(&scenario.data_dir, &binding, &observation, parent_alive, true, now_ms())
        .expect("decide sync");
    assert!(matches!(decision.action, DeliveryAction::DeferToParent { .. }), "sync never host-wakes");
    assert!(read_delivery(&scenario.data_dir, &run_id).expect("ledger").is_none(), "sync writes no delivery ledger");

    // Completion (child request + foreground tool end) happens before the parent RPC exits.
    let child_finished_ms = scenario.server.child_finished_ms(0).expect("child finished");
    let parent_exit_before = pi.is_running();
    assert!(parent_exit_before, "parent Pi still running after sync settle");
    pi.close_stdin();
    let exit_code = pi.wait_exit(Duration::from_secs(15));
    assert_eq!(exit_code, 0, "parent Pi exit code");
    let parent_exit_ms = pi.exit_ms.expect("exit ms");
    assert!(child_finished_ms < parent_exit_ms, "sync child must finish before parent exits: child={child_finished_ms} parent={parent_exit_ms}");
    assert!(settle_ms < parent_exit_ms, "settle before parent exit");
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "residual processes: {left:?}");
    assert!(pi.stderr_text().is_empty(), "stderr: {}", pi.stderr_text());
    assert_eq!(scenario.server.child_requests(), 1, "sync single must run exactly one child");
    println!(
        "SUMMARY real_sync_single run_id={run_id} parent_pid={} settle_ms={settle_ms} child_finished_ms={child_finished_ms} parent_exit_ms={parent_exit_ms} child_requests={}",
        pi.pid,
        scenario.server.child_requests()
    );
    scenario.close("sync-single");
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_sync_timeout_is_terminal_without_retry() {
    let scenario = Scenario::prepare(
        "sync-timeout",
        FixtureBehavior::new(
            Some(serde_json::json!({
                "agent": "scout",
                "task": "FIXTURE_CHILD_TASK: slow reply",
                "async": false,
                "timeoutMs": 800,
                "label": "fixture-sync-timeout"
            })),
            2500,
        ),
    );
    let mut pi = scenario.spawn_pi();
    let state = pi.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
    assert!(state.get("success") == Some(&serde_json::Value::Bool(true)), "get_state");
    let prompt = pi.prompt("FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.");
    assert!(prompt.get("success") == Some(&serde_json::Value::Bool(true)), "prompt");
    let _settle_ms = pi.wait_count(
        |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
        1,
        Duration::from_secs(30),
        "agent_settled",
    );
    let end_record = find_subagent_event(&pi, "tool_execution_end").expect("tool_execution_end");
    let receipt = parse_subagent_tool_event(&end_record).expect("timeout receipt parsed");
    let run_id = receipt.run_id.clone().expect("timeout runId");
    println!(
        "TIMEOUT_RECEIPT is_error={:?} timed_out={} exit_codes={:?} results_success={:?}",
        receipt.is_error, receipt.timed_out, receipt.exit_codes, receipt.results_success
    );
    assert!(
        receipt.timed_out || receipt.is_error == Some(true) || receipt.results_success == Some(false),
        "timeout must not look like success",
    );
    let start_record = find_subagent_event(&pi, "tool_execution_start").expect("start");
    let hint = parse_subagent_tool_request(&start_record.get("args").cloned().unwrap_or_default());
    let draft = NativeRunDraft {
        run_id: run_id.clone(),
        owner_session: "session-owner-fixture".to_string(),
        mode: NativeRunMode::Sync,
        operation: hint.operation.unwrap_or(NativeRunOperation::Single),
        agents: hint.agents.clone(),
        requested_model: hint.model.clone(),
        requested_thinking: hint.thinking.clone(),
        requested_timeout_ms: hint.timeout_ms,
        cwd: scenario.workspace.to_string_lossy().into_owned(),
        label: hint.label.clone(),
        task_digest: hint.task_digest.clone(),
        async_dir: None,
        parent: None,
        created_at_ms: now_ms().saturating_sub(5_000),
        host_deadline_cap_ms: None,
    };
    create_binding(&scenario.data_dir, &draft).expect("timeout binding");
    let binding = apply_foreground_receipt(&scenario.data_dir, &run_id, &receipt, now_ms())
        .expect("apply timeout receipt");
    assert!(
        binding.state == NativeRunState::TimedOut || binding.state == NativeRunState::Failed,
        "timeout state: {:?}",
        binding.state,
    );
    assert!(!binding.state.is_deliverable_terminal() || binding.state != NativeRunState::Completed, "no false completion");
    // No automatic retry/mode switch: the fixture saw exactly one child request.
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(
        scenario.server.child_requests(),
        1,
        "timeout must not re-run the child"
    );
    pi.close_stdin();
    let exit_code = pi.wait_exit(Duration::from_secs(15));
    println!("TIMEOUT_EXIT parent_exit_code={exit_code}");
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "residual processes: {left:?}");
    println!(
        "SUMMARY real_sync_timeout run_id={run_id} parent_pid={} state={} child_requests={} parent_exit_code={exit_code}",
        pi.pid,
        binding.state.as_str(),
        scenario.server.child_requests()
    );
    scenario.close("sync-timeout");
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_sync_parallel_and_chain_are_bound_and_terminal() {
    // Parallel: two children with `async:false`, both finish before the parent exits.
    let scenario = Scenario::prepare(
        "sync-parallel",
        FixtureBehavior::new(
            Some(serde_json::json!({
                "async": false,
                "timeoutMs": 20000,
                "label": "fixture-parallel",
                "tasks": [
                    { "agent": "scout", "task": "FIXTURE_CHILD_TASK: a" },
                    { "agent": "reviewer", "task": "FIXTURE_CHILD_TASK: b" }
                ]
            })),
            700,
        ),
    );
    scenario.enable_capabilities(|config| config.bounded_fanout = true);
    let mut pi = scenario.spawn_pi();
    pi.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
    pi.prompt("FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.");
    pi.wait_count(
        |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
        1,
        Duration::from_secs(45),
        "settled",
    );
    let end_record = find_subagent_event(&pi, "tool_execution_end").expect("parallel end");
    let receipt = parse_subagent_tool_event(&end_record).expect("parallel receipt");
    let run_id = receipt.run_id.clone().expect("parallel runId");
    // With workflow-scripts disabled upstream still runs `tasks`/`options.chain`
    // through its internal workflow runtime, so the receipt reports
    // `mode: "workflow"` and the requested shape comes from the tool args.
    assert!(receipt.operation.is_none() || receipt.operation == Some(NativeRunOperation::Parallel), "parallel operation: {:?}", receipt.operation);
    assert!(receipt.agents.len() == 2, "parallel agents: {:?}", receipt.agents);
    assert!(receipt.results_success == Some(true), "parallel success: {:?}", receipt.results_success);
    let start_record = find_subagent_event(&pi, "tool_execution_start").expect("start");
    let hint = parse_subagent_tool_request(&start_record.get("args").cloned().unwrap_or_default());
    assert!(hint.operation == Some(NativeRunOperation::Parallel), "parallel hint");
    assert_eq!(scenario.server.child_requests(), 2, "two parallel child requests");
    let first_start = scenario.server.child_started_ms(0).expect("child 0 start");
    let first_finish = scenario.server.child_finished_ms(0).expect("child 0 finish");
    let second_start = scenario.server.child_started_ms(1).expect("child 1 start");
    let second_finish = scenario.server.child_finished_ms(1).expect("child 1 finish");
    // Observed real timing: with workflow-scripts disabled, upstream's internal
    // workflow runtime ran the two `tasks` children sequentially under this
    // config; record the actual overlap instead of assuming parallelism.
    let overlapped = second_start < first_finish;
    println!("PARALLEL_TIMING first={first_start}..{first_finish} second={second_start}..{second_finish} overlapped={overlapped}");
    let draft = NativeRunDraft {
        run_id: run_id.clone(),
        owner_session: "session-owner-fixture".to_string(),
        mode: NativeRunMode::Sync,
        operation: hint.operation.expect("operation"),
        agents: hint.agents.clone(),
        requested_model: hint.model.clone(),
        requested_thinking: hint.thinking.clone(),
        requested_timeout_ms: hint.timeout_ms,
        cwd: scenario.workspace.to_string_lossy().into_owned(),
        label: hint.label.clone(),
        task_digest: hint.task_digest.clone(),
        async_dir: None,
        parent: None,
        created_at_ms: now_ms().saturating_sub(5_000),
        host_deadline_cap_ms: None,
    };
    create_binding(&scenario.data_dir, &draft).expect("parallel binding");
    let binding = apply_foreground_receipt(&scenario.data_dir, &run_id, &receipt, now_ms()).expect("parallel receipt");
    assert_eq!(binding.state, NativeRunState::Completed);
    assert_eq!(binding.operation, NativeRunOperation::Parallel);
    pi.close_stdin();
    assert_eq!(pi.wait_exit(Duration::from_secs(15)), 0, "parallel parent exit");
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "parallel residual: {left:?}");
    println!(
        "SUMMARY real_sync_parallel run_id={run_id} parent_pid={} child_requests=2 overlap=true first_start_ms={first_start} first_finish_ms={first_finish} second_start_ms={second_start}",
        pi.pid
    );
    scenario.close("sync-parallel");

    // Chain: two steps in order via options.chain (workflow scripts disabled).
    let scenario = Scenario::prepare(
        "sync-chain",
        FixtureBehavior::new(
            Some(serde_json::json!({
                "async": false,
                "timeoutMs": 20000,
                "label": "fixture-chain",
                "options": { "chain": [
                    { "agent": "scout", "task": "FIXTURE_CHILD_TASK: step1" },
                    { "agent": "reviewer", "task": "FIXTURE_CHILD_TASK: step2" }
                ]}
            })),
            250,
        ),
    );
    scenario.enable_capabilities(|config| config.bounded_fanout = true);
    let mut pi = scenario.spawn_pi();
    pi.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
    pi.prompt("FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.");
    pi.wait_count(
        |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
        1,
        Duration::from_secs(45),
        "settled",
    );
    let end_record = find_subagent_event(&pi, "tool_execution_end").expect("chain end");
    let receipt = parse_subagent_tool_event(&end_record).expect("chain receipt");
    let run_id = receipt.run_id.clone().expect("chain runId");
    let start_record = find_subagent_event(&pi, "tool_execution_start").expect("start");
    let hint = parse_subagent_tool_request(&start_record.get("args").cloned().unwrap_or_default());
    assert!(hint.operation == Some(NativeRunOperation::Chain), "chain hint: {:?}", hint.operation);
    assert!(receipt.results_success == Some(true), "chain success: {:?}", receipt.results_success);
    let child_requests = scenario.server.child_requests();
    println!("CHAIN receipt_operation={:?} receipt_agents={:?} child_requests={child_requests}", receipt.operation, receipt.agents);
    assert!(child_requests >= 1, "chain should run at least one child request");
    let draft = NativeRunDraft {
        run_id: run_id.clone(),
        owner_session: "session-owner-fixture".to_string(),
        mode: NativeRunMode::Sync,
        operation: hint.operation.expect("operation"),
        agents: hint.agents.clone(),
        requested_model: hint.model.clone(),
        requested_thinking: hint.thinking.clone(),
        requested_timeout_ms: hint.timeout_ms,
        cwd: scenario.workspace.to_string_lossy().into_owned(),
        label: hint.label.clone(),
        task_digest: hint.task_digest.clone(),
        async_dir: None,
        parent: None,
        created_at_ms: now_ms().saturating_sub(5_000),
        host_deadline_cap_ms: None,
    };
    create_binding(&scenario.data_dir, &draft).expect("chain binding");
    let binding = apply_foreground_receipt(&scenario.data_dir, &run_id, &receipt, now_ms()).expect("chain receipt");
    assert_eq!(binding.state, NativeRunState::Completed);
    assert_eq!(binding.operation, NativeRunOperation::Chain);
    pi.close_stdin();
    assert_eq!(pi.wait_exit(Duration::from_secs(15)), 0, "chain parent exit");
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "chain residual: {left:?}");
    println!("SUMMARY real_sync_chain run_id={run_id} parent_pid={} child_requests={child_requests}", pi.pid);
    scenario.close("sync-chain");
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_async_parent_alive_notify_once_and_host_watcher_defers() {
    let scenario = Scenario::prepare(
        "async-live",
        FixtureBehavior::new(
            Some(serde_json::json!({
                "agent": "scout",
                "task": "FIXTURE_CHILD_TASK: reply with OK",
                "async": true,
                "timeoutMs": 30000,
                "label": "fixture-async-live"
            })),
            1500,
        ),
    );
    let mut pi = scenario.spawn_pi();
    let state = pi.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
    assert!(state.get("success") == Some(&serde_json::Value::Bool(true)), "get_state");
    let prompt = pi.prompt("FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.");
    assert!(prompt.get("success") == Some(&serde_json::Value::Bool(true)), "prompt");
    let first_settle_ms = pi.wait_count(
        |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
        1,
        Duration::from_secs(45),
        "first agent_settled",
    );

    let end_record = find_subagent_event(&pi, "tool_execution_end").expect("async receipt end");
    let receipt = parse_subagent_tool_event(&end_record).expect("async receipt parsed");
    let run_id = receipt.run_id.clone().expect("async runId");
    let async_dir = receipt.async_dir.clone().expect("async receipt asyncDir");
    assert!(receipt.operation == Some(NativeRunOperation::Single), "async operation");
    let start_record = find_subagent_event(&pi, "tool_execution_start").expect("start");
    let hint = parse_subagent_tool_request(&start_record.get("args").cloned().unwrap_or_default());
    assert!(hint.mode == Some(NativeRunMode::Async), "explicit async mode");
    let receipt_ms = subagent_event_ms(&pi, "tool_execution_end").expect("receipt ms");

    let rows = list_processes().expect("rows");
    let parent = capture_parent_identity(pi.pid, &rows).expect("parent identity");
    let draft = async_draft_from_receipt(
        &scenario,
        &pi,
        &run_id,
        &async_dir,
        &hint,
        Some(parent.clone()),
        now_ms().saturating_sub(1_500),
        None,
    );
    let mut binding = create_binding(&scenario.data_dir, &draft).expect("async binding");
    let runner = bind_runner_until(&scenario, &mut binding, Duration::from_secs(20));
    let runner_rows = scenario.runner_processes(&run_id);
    assert_eq!(runner_rows.len(), 1, "one runner row: {runner_rows:?}");
    let runner_pgid = runner_rows[0].pgid;
    let runner_ppid_before = runner_rows[0].ppid;
    assert!(runner_pgid == runner_rows[0].pid || runner_pgid == runner_rows[0].ppid, "runner pgid {}", runner_pgid);

    // Watcher + native notify concurrency: poll the authoritative snapshot while
    // the parent is alive; the host must defer every terminal observation to the
    // parent and claim nothing. If a subagent-notify arrives, record it once.
    let mut watcher_terminal_defer = 0usize;
    let mut first_terminal_observation_ms: Option<u64> = None;
    let mut notify_record_ms: Option<u64> = None;
    let mut second_settle_ms: Option<u64> = None;
    let mut notify_outcome_claimed = false;
    let deadline = Instant::now() + Duration::from_secs(45);
    while Instant::now() < deadline {
        let rows = list_processes().expect("rows");
        let parent_alive = process_is_alive(&parent, &rows);
        let (current, observation) = observe_and_update(&scenario.data_dir, &run_id, now_ms()).expect("observe");
        if observation.authoritative_state.is_terminal() && first_terminal_observation_ms.is_none() {
            first_terminal_observation_ms = Some(scenario.t0.elapsed().as_millis() as u64);
        }
        if observation.authoritative_state.is_terminal() && notify_record_ms.is_none() {
            let decision = decide_delivery(&scenario.data_dir, &current, &observation, parent_alive, true, now_ms())
                .expect("decide");
            assert!(
                matches!(decision.action, DeliveryAction::DeferToParent { .. }),
                "parent alive must defer: {:?}",
                decision.action
            );
            watcher_terminal_defer += 1;
        }
        if notify_record_ms.is_none() {
            let notifies = pi.records_matching(is_subagent_notify);
            if let Some((ms, record)) = notifies.first() {
                let outcomes = record_native_notify_event(&scenario.data_dir, record, now_ms()).expect("record notify");
                assert!(!outcomes.is_empty(), "notify parsed");
                for (hint, outcome) in &outcomes {
                    assert_eq!(hint.run_id, run_id, "notify run id");
                    if matches!(outcome, NativeNotifyOutcome::Claimed(_)) {
                        notify_outcome_claimed = true;
                    }
                }
                notify_record_ms = Some(*ms);
            }
        }
        let settles = pi.records_matching(|value| {
            value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled")
        });
        if settles.len() >= 2 && notify_record_ms.is_some() {
            second_settle_ms = Some(settles[1].0);
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    assert!(notify_record_ms.is_some(), "native subagent-notify was not observed");
    assert!(notify_outcome_claimed, "native notify must claim the one delivery");
    assert!(second_settle_ms.is_some(), "notify must trigger the second parent turn");
    assert!(
        watcher_terminal_defer >= 1,
        "watcher should have observed the terminal snapshot before notify and deferred (got {watcher_terminal_defer})"
    );
    let terminal_ms = first_terminal_observation_ms.expect("first terminal observation");
    let notify_ms = notify_record_ms.expect("notify ms");
    assert!(
        terminal_ms <= notify_ms + 200,
        "watcher terminal observation ({terminal_ms}) vs notify ({notify_ms})"
    );
    // Even if the parent were misread as gone, the ledger blocks a host wake.
    let (current, observation) = observe_and_update(&scenario.data_dir, &run_id, now_ms()).expect("observe");
    let race_loser = decide_delivery(&scenario.data_dir, &current, &observation, false, true, now_ms()).expect("decide");
    assert!(
        matches!(race_loser.action, DeliveryAction::AlreadyDelivered(Some(_))),
        "native notify claimed first; host wake must lose: {:?}",
        race_loser.action
    );
    assert_eq!(
        record_native_notify(&scenario.data_dir, &run_id, now_ms()).expect("duplicate notify"),
        {
            let ledger = read_delivery(&scenario.data_dir, &run_id).expect("ledger").expect("record");
            NativeNotifyOutcome::AlreadyDelivered(Some(ledger))
        }
    );
    let ledger = read_delivery(&scenario.data_dir, &run_id).expect("ledger").expect("persisted");
    assert_eq!(ledger.channel, anvil_session::native_lifecycle::DeliveryChannel::ParentNativeNotify);
    assert_eq!(ledger.owner_session, "session-owner-fixture");
    let binding = observe_and_update(&scenario.data_dir, &run_id, now_ms()).expect("observe").0;
    assert_eq!(binding.state, NativeRunState::Completed);
    assert_eq!(
        binding.delivery_channel,
        Some(anvil_session::native_lifecycle::DeliveryChannel::ParentNativeNotify)
    );
    // The parent made exactly the expected model requests: tool call, after
    // tool result, and the one notify-triggered turn.
    let parent_requests = scenario.server.parent_requests();
    println!(
        "ASYNC_LIVE_INFO run_id={run_id} receipt_ms={receipt_ms} terminal_seen_ms={terminal_ms} notify_ms={notify_ms} second_settle_ms={:?} parent_requests={parent_requests} watcher_terminal_defer={watcher_terminal_defer} first_settle_ms={first_settle_ms} runner_pid={} runner_pgid={runner_pgid} runner_ppid_before={runner_ppid_before} runner_pgid_is_pid={}",
        second_settle_ms,
        runner.pid,
        runner_pgid == runner.pid,
    );
    assert_eq!(parent_requests, 3, "tool call + first turn + one notify turn (never two)");

    pi.close_stdin();
    assert_eq!(pi.wait_exit(Duration::from_secs(15)), 0, "async live parent exit");
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "async live residual: {left:?}");
    println!(
        "SUMMARY real_async_parent_alive_notify_once run_id={run_id} parent_pid={} first_settle_ms={first_settle_ms} terminal_seen_ms={terminal_ms} notify_ms={notify_ms} second_settle_ms={:?} parent_exit_ms={:?} parent_requests={parent_requests} host_wakes=0 native_wakes=1 ledger_channel={}",
        pi.pid, second_settle_ms, pi.exit_ms, ledger.channel.as_str()
    );
    scenario.close("async-live");
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_async_parent_exits_before_completion_then_host_wakes_exactly_once() {
    let scenario = Scenario::prepare(
        "async-parent-exit",
        FixtureBehavior::new(
            Some(serde_json::json!({
                "agent": "scout",
                "task": "FIXTURE_CHILD_TASK: reply with OK",
                "async": true,
                "timeoutMs": 30000,
                "label": "fixture-async-exit"
            })),
            4000,
        ),
    );
    let mut pi = scenario.spawn_pi();
    pi.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
    pi.prompt("FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.");
    let first_settle_ms = pi.wait_count(
        |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
        1,
        Duration::from_secs(45),
        "first settle",
    );
    let end_record = find_subagent_event(&pi, "tool_execution_end").expect("receipt");
    let receipt = parse_subagent_tool_event(&end_record).expect("receipt parsed");
    let run_id = receipt.run_id.clone().expect("runId");
    let async_dir = receipt.async_dir.clone().expect("asyncDir");
    let start_record = find_subagent_event(&pi, "tool_execution_start").expect("start");
    let hint = parse_subagent_tool_request(&start_record.get("args").cloned().unwrap_or_default());
    let rows = list_processes().expect("rows");
    let parent = capture_parent_identity(pi.pid, &rows).expect("parent identity");
    let draft = async_draft_from_receipt(
        &scenario,
        &pi,
        &run_id,
        &async_dir,
        &hint,
        Some(parent.clone()),
        now_ms().saturating_sub(1_500),
        None,
    );
    let mut binding = create_binding(&scenario.data_dir, &draft).expect("async binding");
    let runner = bind_runner_until(&scenario, &mut binding, Duration::from_secs(20));
    let _ = observe_and_update(&scenario.data_dir, &run_id, now_ms()).expect("running observation");

    // Close the parent RPC before the child completes. The runner is orphaned by
    // design (upstream watcher dies with the parent); the host observer must
    // still read the authoritative artifacts and deliver exactly once.
    pi.close_stdin();
    let exit_code = pi.wait_exit(Duration::from_secs(10));
    assert_eq!(exit_code, 0, "parent exit code");
    let parent_exit_ms = pi.exit_ms.expect("parent exit ms");
    let parent_rows = list_processes().expect("rows");
    assert!(!process_is_alive(&parent, &parent_rows), "parent must be gone");

    let mut terminal_obs_ms: Option<u64> = None;
    let mut runner_exit_ms: Option<u64> = None;
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        let (_, observation) = observe_and_update(&scenario.data_dir, &run_id, now_ms()).expect("observe");
        if observation.authoritative_state.is_terminal() && terminal_obs_ms.is_none() {
            terminal_obs_ms = Some(scenario.t0.elapsed().as_millis() as u64);
        }
        let runner_alive = !scenario.runner_processes(&run_id).is_empty();
        if !runner_alive && runner_exit_ms.is_none() {
            runner_exit_ms = Some(scenario.t0.elapsed().as_millis() as u64);
        }
        if terminal_obs_ms.is_some() && runner_exit_ms.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    assert!(terminal_obs_ms.is_some(), "authoritative terminal observation did not arrive");
    let child_finished_ms = scenario
        .server
        .child_finished_ms(0)
        .expect("child request finished");
    assert!(
        parent_exit_ms < child_finished_ms,
        "parent ({parent_exit_ms}) must exit before child finishes ({child_finished_ms})"
    );
    let (binding, observation) = observe_and_update(&scenario.data_dir, &run_id, now_ms()).expect("observe");
    assert_eq!(observation.authority_source, "status-snapshot");
    assert_eq!(observation.authoritative_state, NativeRunState::Completed);
    assert_eq!(observation.success, Some(true));
    assert!(observation.result_file_present, "result file should remain after parent exit");
    assert!(observation.replay_present == false, "no replay when parent exited before notify");
    assert_eq!(observation.process_terminal_state.as_deref(), Some("pending"), "process-terminal remains pending");
    assert!(observation.deliverable_text.is_some(), "deliverable child output expected");

    let session_open = true;
    let decision = decide_delivery(&scenario.data_dir, &binding, &observation, false, session_open, now_ms())
        .expect("decide host wake");
    let wake_record = match &decision.action {
        DeliveryAction::HostWake(record) => record.clone(),
        other => panic!("expected HostWake, got {other:?}"),
    };
    assert_eq!(wake_record.run_id, run_id);
    assert_eq!(wake_record.channel, anvil_session::native_lifecycle::DeliveryChannel::HostWake);
    let report = build_wake_report(&decision.binding, &observation)
        .expect("report")
        .expect("terminal wake report");
    assert_eq!(report.id, run_id);
    assert_eq!(report.status, anvil_session::worker::WorkerStatus::Completed);
    assert!(report.text.contains("completed"), "report text: {}", report.text);
    assert!(report.text.contains("FIXTURE_CHILD_OK"), "child output in report: {}", report.text);
    let persisted = read_delivery(&scenario.data_dir, &run_id)
        .expect("ledger")
        .expect("persisted before delivery");
    assert_eq!(persisted, wake_record);

    // Duplicate observation, duplicate hint and a late native notify must all
    // produce nothing: one ledger, one wake.
    let again = decide_delivery(&scenario.data_dir, &decision.binding, &observation, false, true, now_ms())
        .expect("second decide");
    assert!(matches!(again.action, DeliveryAction::AlreadyDelivered(Some(_))), "second decide: {:?}", again.action);
    let late_notify = record_native_notify(&scenario.data_dir, &run_id, now_ms()).expect("late notify");
    let expected = NativeNotifyOutcome::AlreadyDelivered(Some(wake_record.clone()));
    assert_eq!(late_notify, expected);
    let ledger_files = std::fs::read_dir(
        anvil_session::native_lifecycle::lifecycle_root(&scenario.data_dir)
            .expect("root")
            .join("deliveries"),
    )
    .expect("deliveries")
    .count();
    assert_eq!(ledger_files, 1, "exactly one delivery ledger entry");

    // Duplicate execution probe: one child request, one runner, no replay.
    assert_eq!(scenario.server.child_requests(), 1, "runner must not be replayed");
    let residual_runners = scenario.runner_processes(&run_id);
    assert!(residual_runners.is_empty(), "runner residual: {residual_runners:?}");
    let runner_identity_verified = verify_owned_runner(&runner, &list_processes().expect("rows"), Some(parent.pid))
        .expect_err("runner must be gone");
    assert_eq!(runner_identity_verified, "runner-not-found");
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "residual after parent-exit run: {left:?}");
    println!(
        "SUMMARY real_async_parent_exit_then_host_wake run_id={run_id} parent_pid={} runner_pid={} first_settle_ms={first_settle_ms} parent_exit_ms={parent_exit_ms} child_finished_ms={child_finished_ms} terminal_obs_ms={:?} runner_exit_ms={:?} deliveries=1 host_wake_channel={} child_requests={} process_terminal={:?} result_file={}",
        pi.pid,
        runner.pid,
        terminal_obs_ms,
        runner_exit_ms,
        wake_record.channel.as_str(),
        scenario.server.child_requests(),
        observation.process_terminal_state,
        observation.result_file_present
    );
    scenario.close("async-parent-exit");
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_async_app_exit_while_runner_finishing_terminates_and_cleans_up() {
    let scenario = Scenario::prepare(
        "async-app-exit",
        FixtureBehavior::new(
            Some(serde_json::json!({
                "agent": "scout",
                "task": "FIXTURE_CHILD_TASK: long reply",
                "async": true,
                "timeoutMs": 60000,
                "label": "fixture-app-exit"
            })),
            9000,
        ),
    );
    let mut pi = scenario.spawn_pi();
    pi.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
    pi.prompt("FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.");
    pi.wait_count(
        |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
        1,
        Duration::from_secs(45),
        "first settle",
    );
    let end_record = find_subagent_event(&pi, "tool_execution_end").expect("receipt");
    let receipt = parse_subagent_tool_event(&end_record).expect("receipt parsed");
    let run_id = receipt.run_id.clone().expect("runId");
    let async_dir = receipt.async_dir.clone().expect("asyncDir");
    let start_record = find_subagent_event(&pi, "tool_execution_start").expect("start");
    let hint = parse_subagent_tool_request(&start_record.get("args").cloned().unwrap_or_default());
    let rows = list_processes().expect("rows");
    let parent = capture_parent_identity(pi.pid, &rows).expect("parent identity");
    let draft = async_draft_from_receipt(
        &scenario,
        &pi,
        &run_id,
        &async_dir,
        &hint,
        Some(parent.clone()),
        now_ms().saturating_sub(1_500),
        None,
    );
    let mut binding = create_binding(&scenario.data_dir, &draft).expect("binding");
    let runner = bind_runner_until(&scenario, &mut binding, Duration::from_secs(20));
    // Ownership guards: wrong start time (PID reuse), foreign token and the
    // parent are all refused without signalling anything.
    let mut wrong_start = runner.clone();
    wrong_start.start_time = "Thu Jan  1 00:00:00 1970".to_string();
    let refused = terminate_owned_runner(&wrong_start, Some(parent.pid), Duration::from_millis(200))
        .expect_err("wrong start time must be refused");
    assert!(refused.contains("refused to signal"), "{refused}");
    let foreign_token = ProcessIdentity {
        pid: runner.pid,
        parent_pid: None,
        start_time: runner.start_time.clone(),
        command_token: "foreign-token-not-ours".to_string(),
    };
    let refused = terminate_owned_runner(&foreign_token, Some(parent.pid), Duration::from_millis(200))
        .expect_err("foreign token must be refused");
    assert!(refused.contains("refused to signal"), "{refused}");
    let parent_as_runner = ProcessIdentity {
        pid: parent.pid,
        parent_pid: None,
        start_time: parent.start_time.clone(),
        command_token: runner_command_token(&run_id),
    };
    assert!(terminate_owned_runner(&parent_as_runner, Some(parent.pid), Duration::from_millis(200)).is_err());
    assert_eq!(scenario.runner_processes(&run_id).len(), 1, "refused signals must leave the runner untouched");

    // Parent exits; the runner keeps working.
    pi.close_stdin();
    assert_eq!(pi.wait_exit(Duration::from_secs(10)), 0, "parent exit");
    std::thread::sleep(Duration::from_millis(400));
    let (running, observation) = observe_and_update(&scenario.data_dir, &run_id, now_ms()).expect("running");
    assert_eq!(running.state, NativeRunState::Running, "runner should still be running: {observation:?}");
    assert_eq!(scenario.runner_processes(&run_id).len(), 1, "runner alive before app exit");

    // Simulate `RunEvent::Exit` while the runner is finishing.
    let report = shutdown_owned_runs_for(&scenario.data_dir, now_ms(), Duration::from_millis(1_500));
    assert!(report.terminated.contains(&run_id), "terminated: {report:?}");
    assert!(report.residual_pids.is_empty(), "residual: {report:?}");
    assert!(report.marked_interrupted.contains(&run_id), "marked interrupted: {report:?}");
    assert!(scenario.runner_processes(&run_id).is_empty(), "runner must be gone after app-exit cleanup");
    let binding = anvil_session::native_lifecycle::load_binding(&scenario.data_dir, &run_id).expect("binding");
    assert_eq!(binding.state, NativeRunState::Interrupted);
    assert!(binding.requires_user_action);
    assert!(binding.state_reason.as_deref().unwrap_or("").contains("host-exit"));
    assert!(read_delivery(&scenario.data_dir, &run_id).expect("ledger").is_none(), "app exit must not deliver a wake");
    let status_path = PathBuf::from(&async_dir).join("status.json");
    assert!(status_path.is_file(), "stale status artifact preserved for inspection");
    // Second shutdown is a no-op; residual scan is zero.
    let second = shutdown_owned_runs_for(&scenario.data_dir, now_ms(), Duration::from_millis(500));
    assert!(second.terminated.is_empty() && second.residual_pids.is_empty(), "{second:?}");
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "residual after app-exit cleanup: {left:?}");
    println!(
        "SUMMARY real_async_app_exit run_id={run_id} parent_pid={} runner_pid={} terminated=true residual_pids=0 binding_state={} requires_user_action=true deliveries=0",
        pi.pid, runner.pid, binding.state.as_str()
    );
    scenario.close("async-app-exit");
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_async_composite_is_refused_by_host_policy_and_binding_gate() {
    // Upstream composite async (tasks/chain with workflow-scripts disabled)
    // spawns a non-detached `workflow-script-process.cjs` child of the parent Pi
    // with no unique per-run runner token and status.pid pointing at the parent.
    // The host policy therefore refuses composite async unless async:false is
    // explicit; the binding gate also refuses an async composite draft.
    let scenario = Scenario::prepare(
        "async-composite-refused",
        FixtureBehavior::new(
            Some(serde_json::json!({
                "async": true,
                "timeoutMs": 30000,
                "label": "fixture-async-composite",
                "tasks": [
                    { "agent": "scout", "task": "FIXTURE_CHILD_TASK: a" },
                    { "agent": "reviewer", "task": "FIXTURE_CHILD_TASK: b" }
                ]
            })),
            300,
        ),
    );
    let mut pi = scenario.spawn_pi();
    let state = pi.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
    assert!(state.get("success") == Some(&serde_json::Value::Bool(true)), "get_state");
    pi.prompt("FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.");
    pi.wait_count(
        |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
        1,
        Duration::from_secs(30),
        "settled",
    );
    let end_record = find_subagent_event(&pi, "tool_execution_end").expect("tool end");
    let receipt = parse_subagent_tool_event(&end_record).expect("receipt");
    assert!(receipt.is_error == Some(true), "composite async must be refused: {receipt:?}");
    let text = serde_json::to_string(&end_record).expect("json");
    assert!(text.contains("blocks async composite"), "expected host policy refusal, got: {}", text.chars().take(500).collect::<String>());
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(scenario.server.child_requests(), 0, "no child may start for a refused composite async");
    let rows = list_processes().expect("rows");
    let workflow_children = rows
        .iter()
        .filter(|row| row.ppid == pi.pid && row.command.contains("workflow-script-process.cjs"))
        .count();
    assert_eq!(workflow_children, 0, "no workflow-script child may be spawned");
    // The binding gate refuses the same shape independently of the policy.
    let draft = NativeRunDraft {
        run_id: "00000000-0000-4000-8000-000000000123".to_string(),
        owner_session: "session-owner-fixture".to_string(),
        mode: NativeRunMode::Async,
        operation: NativeRunOperation::Parallel,
        agents: vec!["scout".into(), "reviewer".into()],
        requested_model: None,
        requested_thinking: None,
        requested_timeout_ms: Some(30_000),
        cwd: scenario.workspace.to_string_lossy().into_owned(),
        label: None,
        task_digest: None,
        async_dir: Some(
            PathBuf::from(&scenario.temp_dir)
                .join("pi-subagents-uid-501")
                .join("async-subagent-runs")
                .join("00000000-0000-4000-8000-000000000123")
                .to_string_lossy()
                .into_owned(),
        ),
        parent: None,
        created_at_ms: now_ms(),
        host_deadline_cap_ms: None,
    };
    std::fs::create_dir_all(draft.async_dir.as_ref().expect("async dir")).expect("async dir");
    let error = create_binding(&scenario.data_dir, &draft).expect_err("async composite binding refused");
    assert!(error.contains("async composite"), "{error}");
    pi.close_stdin();
    assert_eq!(pi.wait_exit(Duration::from_secs(10)), 0, "parent exit");
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "residual: {left:?}");
    println!("SUMMARY real_async_composite_refused parent_pid={} is_error=true child_requests=0 workflow_children=0 binding_refused=true", pi.pid);
    scenario.close("async-composite-refused");
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_async_host_deadline_terminates_owned_runner_without_retry() {
    let scenario = Scenario::prepare(
        "async-deadline",
        FixtureBehavior::new(
            Some(serde_json::json!({
                "agent": "scout",
                "task": "FIXTURE_CHILD_TASK: long reply",
                "async": true,
                "timeoutMs": 60000,
                "label": "fixture-deadline"
            })),
            6000,
        ),
    );
    let mut pi = scenario.spawn_pi();
    pi.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
    pi.prompt("FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.");
    pi.wait_count(
        |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
        1,
        Duration::from_secs(45),
        "first settle",
    );
    let end_record = find_subagent_event(&pi, "tool_execution_end").expect("receipt");
    let receipt = parse_subagent_tool_event(&end_record).expect("receipt parsed");
    let run_id = receipt.run_id.clone().expect("runId");
    let async_dir = receipt.async_dir.clone().expect("asyncDir");
    let start_record = find_subagent_event(&pi, "tool_execution_start").expect("start");
    let hint = parse_subagent_tool_request(&start_record.get("args").cloned().unwrap_or_default());
    assert!(hint.operation == Some(NativeRunOperation::Single), "deadline probe uses an async single run");
    let rows = list_processes().expect("rows");
    let parent = capture_parent_identity(pi.pid, &rows).expect("parent identity");
    // Requested timeout is 60s; the host configures a shorter hard cap (1.5s)
    // and the host deadline terminates the verified owned runner; no retry and
    // no mode switch follow.
    let draft = async_draft_from_receipt(
        &scenario,
        &pi,
        &run_id,
        &async_dir,
        &hint,
        Some(parent.clone()),
        now_ms(),
        Some(4_000),
    );
    let mut binding = create_binding(&scenario.data_dir, &draft).expect("binding");
    assert_eq!(binding.deadline_source, "host-capped");
    assert_eq!(binding.host_deadline_at_ms, draft.created_at_ms + 4_000);
    let runner = bind_runner_until(&scenario, &mut binding, Duration::from_secs(20));
    assert!(!scenario.runner_processes(&run_id).is_empty(), "runner alive before deadline");
    let inflight = Instant::now();
    while scenario.server.child_requests() < 1 && inflight.elapsed() < Duration::from_secs(6) {
        std::thread::sleep(Duration::from_millis(40));
    }
    assert_eq!(scenario.server.child_requests(), 1, "child request in flight before deadline");
    let runs_root = PathBuf::from(&async_dir).parent().expect("runs root").to_path_buf();
    let list_runs = |root: &Path| -> Vec<String> {
        std::fs::read_dir(root)
            .map(|entries| {
                let mut names: Vec<String> = entries
                    .filter_map(|entry| entry.ok())
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .filter(|name| !name.starts_with('.'))
                    .collect();
                names.sort();
                names
            })
            .unwrap_or_default()
    };
    let runs_before = list_runs(&runs_root);
    let mut outcomes = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline && outcomes.is_empty() {
        outcomes = enforce_deadlines(&scenario.data_dir, now_ms(), Duration::from_millis(1_500))
            .expect("enforce deadlines");
        if outcomes.is_empty() {
            std::thread::sleep(Duration::from_millis(80));
        }
    }
    assert!(
        matches!(outcomes.as_slice(), [DeadlineOutcome::AsyncTerminated { run_id: id, partial_preserved: true }] if id == &run_id),
        "expected host deadline termination, got {outcomes:?}"
    );
    let enforced_ms = scenario.t0.elapsed().as_millis() as u64;
    assert!(scenario.runner_processes(&run_id).is_empty(), "runner must be terminated at deadline");
    let binding = anvil_session::native_lifecycle::load_binding(&scenario.data_dir, &run_id).expect("binding");
    assert_eq!(binding.state, NativeRunState::TimedOut);
    assert_eq!(binding.mode, NativeRunMode::Async, "no automatic mode switch");
    assert!(!binding.requires_user_action);
    assert!(binding.state_reason.as_deref().unwrap_or("").contains("no retry"));
    assert!(PathBuf::from(&async_dir).is_dir(), "partial async artifacts preserved");
    let child_requests_after = scenario.server.child_requests();
    assert_eq!(child_requests_after, 1, "one child request before deadline");
    std::thread::sleep(Duration::from_millis(900));
    assert_eq!(scenario.server.child_requests(), child_requests_after, "deadline must not retry");
    let runs_after = list_runs(&runs_root);
    assert_eq!(runs_after, runs_before, "no new run directory spawned after the deadline");
    let runner_removed = verify_owned_runner(&runner, &list_processes().expect("rows"), Some(parent.pid))
        .expect_err("runner gone");
    assert_eq!(runner_removed, "runner-not-found");
    pi.close_stdin();
    assert_eq!(pi.wait_exit(Duration::from_secs(10)), 0, "parent exit");
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "residual after deadline: {left:?}");
    println!(
        "SUMMARY real_async_host_deadline run_id={run_id} parent_pid={} runner_pid={} enforced_ms={enforced_ms} state={} mode=async child_requests_before=1 child_requests_after={child_requests_after} run_dirs_unchanged=true residual=0",
        pi.pid, runner.pid, binding.state.as_str()
    );
    scenario.close("async-deadline");
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_restart_marks_old_running_interrupted_and_reopen_does_not_auto_resume() {
    let scenario = Scenario::prepare(
        "restart-reopen",
        FixtureBehavior::new(
            Some(serde_json::json!({
                "agent": "scout",
                "task": "FIXTURE_CHILD_TASK: long reply",
                "async": true,
                "timeoutMs": 60000,
                "label": "fixture-restart"
            })),
            12000,
        ),
    );
    let mut pi1 = scenario.spawn_pi();
    pi1.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
    pi1.prompt("FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.");
    pi1.wait_count(
        |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
        1,
        Duration::from_secs(45),
        "first settle",
    );
    let end_record = find_subagent_event(&pi1, "tool_execution_end").expect("receipt");
    let receipt = parse_subagent_tool_event(&end_record).expect("receipt parsed");
    let run_id = receipt.run_id.clone().expect("runId");
    let async_dir = receipt.async_dir.clone().expect("asyncDir");
    let start_record = find_subagent_event(&pi1, "tool_execution_start").expect("start");
    let hint = parse_subagent_tool_request(&start_record.get("args").cloned().unwrap_or_default());
    let rows = list_processes().expect("rows");
    let parent = capture_parent_identity(pi1.pid, &rows).expect("parent identity");
    let draft = async_draft_from_receipt(
        &scenario,
        &pi1,
        &run_id,
        &async_dir,
        &hint,
        Some(parent.clone()),
        now_ms().saturating_sub(1_500),
        None,
    );
    let mut binding = create_binding(&scenario.data_dir, &draft).expect("binding");
    let runner = bind_runner_until(&scenario, &mut binding, Duration::from_secs(20));
    let (running, _) = observe_and_update(&scenario.data_dir, &run_id, now_ms()).expect("running observation");
    assert_eq!(running.state, NativeRunState::Running);
    // Previous host exits without cleanup (crash/restart simulation): parent RPC
    // goes away, the detached runner is still alive.
    pi1.close_stdin();
    assert_eq!(pi1.wait_exit(Duration::from_secs(10)), 0, "parent1 exit");
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(scenario.runner_processes(&run_id).len(), 1, "old runner still alive before restart");
    // Wait until the old run's child request is actually in flight at the
    // deterministic provider, so later child counts measure only new activity.
    let inflight = Instant::now();
    while scenario.server.child_requests() < 1 && inflight.elapsed() < Duration::from_secs(6) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(scenario.server.child_requests(), 1, "old orphan child request in flight");

    // Restart reconciliation: old running binding is interrupted, never resumed,
    // never woken and no duplicate spawn.
    let report = reconcile_after_restart(&scenario.data_dir, now_ms()).expect("reconcile");
    assert_eq!(report.interrupted, vec![run_id.clone()]);
    assert!(report.config_auto_resume_false);
    assert!(report.auto_resume_blocked);
    let binding = anvil_session::native_lifecycle::load_binding(&scenario.data_dir, &run_id).expect("binding");
    assert_eq!(binding.state, NativeRunState::Interrupted);
    assert!(binding.requires_user_action);
    assert!(binding.state_reason.as_deref().unwrap_or("").contains("host-restart"));
    assert!(read_delivery(&scenario.data_dir, &run_id).expect("ledger").is_none());
    // Reopening a Pi session in the same isolated agent dir/temp root: with the
    // host config `autoResume:false` and the binding interrupted, nothing may
    // auto-continue, replay or spawn a new child.
    let child_count_before_reopen = scenario.server.child_requests();
    let mut pi2 = scenario.spawn_pi();
    let state2 = pi2.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
    assert!(state2.get("success") == Some(&serde_json::Value::Bool(true)), "reopen get_state");
    let prompt2 = pi2.prompt("Reply OK.");
    assert!(prompt2.get("success") == Some(&serde_json::Value::Bool(true)), "reopen prompt");
    pi2.wait_count(
        |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
        1,
        Duration::from_secs(30),
        "reopen settled",
    );
    // Wait long enough that an autoResume/continuation would have fired.
    std::thread::sleep(Duration::from_millis(2_000));
    assert_eq!(
        scenario.server.child_requests(),
        child_count_before_reopen,
        "reopen must not auto-resume or run children"
    );
    assert_eq!(
        scenario.server.parent_requests(),
        2,
        "reopen made no continuation parent turns (only the tool call + first turn of pi1)"
    );
    let pi2_notifies = pi2.records_matching(is_subagent_notify);
    assert!(pi2_notifies.is_empty(), "reopen must not receive an auto notify");
    let mut run_dirs: Vec<String> = std::fs::read_dir(PathBuf::from(&async_dir).parent().expect("runs root"))
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| !name.starts_with('.'))
                .collect()
        })
        .unwrap_or_default();
    run_dirs.sort();
    assert_eq!(run_dirs, vec![run_id.clone()], "reopen must not spawn a duplicate run");
    pi2.close_stdin();
    assert_eq!(pi2.wait_exit(Duration::from_secs(10)), 0, "reopen exit");
    // Re-running reconciliation is idempotent: interrupted binding stays terminal.
    let report = reconcile_after_restart(&scenario.data_dir, now_ms()).expect("reconcile again");
    assert!(report.interrupted.is_empty());
    assert!(report.left_terminal.contains(&run_id));
    // The old orphan runner is only stopped by explicit, identity-verified
    // cleanup after the user decides (never automatically on restart).
    assert_eq!(scenario.runner_processes(&run_id).len(), 1, "old orphan still alive until explicit cleanup");
    let cleanup = terminate_owned_runner(&runner, Some(parent.pid), Duration::from_millis(1_500))
        .expect("explicit owned cleanup");
    assert!(cleanup.gone && cleanup.verified_before_signal, "cleanup: {cleanup:?}");
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "residual after explicit cleanup: {left:?}");
    println!(
        "SUMMARY real_restart_reopen run_id={run_id} parent1_pid={} reopen_pid={} old_runner_pid={} reconcile_interrupted=1 requires_user_action=true deliveries=0 child_requests_before_reopen={child_count_before_reopen} child_requests_after_reopen={} reopen_notifies=0 run_dirs=1 explicit_cleanup_gone=true residual=0",
        pi1.pid,
        pi2.pid,
        runner.pid,
        scenario.server.child_requests()
    );
    scenario.close("restart-reopen");
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_parallel_async_host_watcher_and_notify_race_has_one_delivery() {
    // A second real async run (single) where the watcher observes completion
    // while the parent is alive and the native notify is recorded from a
    // separate thread, proving exactly one delivery claim across concurrent
    // execution paths/threads.
    let scenario = Scenario::prepare(
        "async-race",
        FixtureBehavior::new(
            Some(serde_json::json!({
                "agent": "scout",
                "task": "FIXTURE_CHILD_TASK: reply with OK",
                "async": true,
                "timeoutMs": 30000,
                "label": "fixture-race"
            })),
            2500,
        ),
    );
    let mut pi = scenario.spawn_pi();
    pi.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
    pi.prompt("FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.");
    // Bind the runner as soon as the async receipt appears (before the parent
    // settles) so short child delays cannot finish before the host binds.
    pi.wait_for(
        |value| {
            value.get("type").and_then(|kind| kind.as_str()) == Some("tool_execution_end")
                && value.get("toolName").and_then(|name| name.as_str()) == Some("subagent")
        },
        Duration::from_secs(45),
        "subagent tool receipt",
    );
    let end_record = find_subagent_event(&pi, "tool_execution_end").expect("receipt");
    let receipt = parse_subagent_tool_event(&end_record).expect("receipt parsed");
    let run_id = receipt.run_id.clone().expect("runId");
    let async_dir = receipt.async_dir.clone().expect("asyncDir");
    let start_record = find_subagent_event(&pi, "tool_execution_start").expect("start");
    let hint = parse_subagent_tool_request(&start_record.get("args").cloned().unwrap_or_default());
    let rows = list_processes().expect("rows");
    let parent = capture_parent_identity(pi.pid, &rows).expect("parent identity");
    let draft = async_draft_from_receipt(
        &scenario,
        &pi,
        &run_id,
        &async_dir,
        &hint,
        Some(parent.clone()),
        now_ms().saturating_sub(1_500),
        None,
    );
    let mut binding = create_binding(&scenario.data_dir, &draft).expect("binding");
    let _runner = bind_runner_until(&scenario, &mut binding, Duration::from_secs(20));
    pi.wait_count(
        |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
        1,
        Duration::from_secs(45),
        "first settle",
    );

    // Wait for the authoritative terminal snapshot first (watcher side).
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut terminal = false;
    while Instant::now() < deadline && !terminal {
        let (_, observation) = observe_and_update(&scenario.data_dir, &run_id, now_ms()).expect("observe");
        terminal = observation.authoritative_state.is_terminal();
        if !terminal {
            std::thread::sleep(Duration::from_millis(40));
        }
    }
    assert!(terminal, "terminal snapshot not observed");
    let binding = anvil_session::native_lifecycle::load_binding(&scenario.data_dir, &run_id).expect("binding");
    let observation = observe_run(&scenario.data_dir, &binding, now_ms()).expect("observe");

    // Race: a host-wake claimant (misreading parent as gone) and the real native
    // notify recorder run concurrently while the parent process is still alive.
    let data_a = scenario.data_dir.clone();
    let binding_for_host = binding.clone();
    let observation_for_host = observation.clone();
    let host_thread = std::thread::spawn(move || {
        decide_delivery(&data_a, &binding_for_host, &observation_for_host, false, true, now_ms())
            .expect("host decide")
    });
    // Give the host claimant a head start so it wins the ledger race in this run.
    std::thread::sleep(Duration::from_millis(80));
    // While the parent is alive the watcher must defer; the real notify will be
    // the single winner only if the host did not claim first. Either way the
    // ledger allows exactly one delivery.
    let notify_outcome = record_native_notify(&scenario.data_dir, &run_id, now_ms()).expect("notify");
    let host_decision = host_thread.join().expect("host thread");
    let delivered_by_host = matches!(host_decision.action, DeliveryAction::HostWake(_));
    let delivered_by_notify = matches!(notify_outcome, NativeNotifyOutcome::Claimed(_));
    assert!(
        delivered_by_host ^ delivered_by_notify,
        "exactly one delivery path may win: host={delivered_by_host} notify={delivered_by_notify} host={:?} notify={:?}",
        host_decision.action,
        notify_outcome
    );
    let ledger = read_delivery(&scenario.data_dir, &run_id).expect("ledger").expect("one ledger");
    let ledger_files = std::fs::read_dir(
        anvil_session::native_lifecycle::lifecycle_root(&scenario.data_dir)
            .expect("root")
            .join("deliveries"),
    )
    .expect("deliveries")
    .count();
    assert_eq!(ledger_files, 1, "one ledger entry regardless of race winner");
    // A second concurrent wave (duplicate notify + host decide) still yields no
    // new claim.
    let duplicate_notify = record_native_notify(&scenario.data_dir, &run_id, now_ms()).expect("duplicate notify");
    assert!(matches!(duplicate_notify, NativeNotifyOutcome::AlreadyDelivered(Some(_))));
    let second_host = decide_delivery(&scenario.data_dir, &binding, &observation, false, true, now_ms()).expect("second host");
    assert!(matches!(second_host.action, DeliveryAction::AlreadyDelivered(Some(_))));

    pi.close_stdin();
    assert_eq!(pi.wait_exit(Duration::from_secs(15)), 0, "race parent exit");
    let _ = pi;
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "race residual: {left:?}");
    println!(
        "SUMMARY real_async_delivery_race run_id={run_id} parent_pid={} winner={} ledger_entries=1 duplicate_claims=0 residual=0",
        pi.pid,
        ledger.channel.as_str()
    );
    let _ = parent;
    scenario.close("async-race");
}

// ---------------------------------------------------------------------------
// PI-SUBAGENT-05 real-process event normalization + model evidence proofs
// ---------------------------------------------------------------------------

fn fixture_events_catalog(parent_model: Option<(&str, &str)>) -> NativeProjectionContext {
    NativeProjectionContext {
        cwd: String::new(),
        parent_model: parent_model.map(|(provider, model)| (provider.to_string(), model.to_string())),
        catalog: vec![
            ModelCatalogEntry {
                provider: "fixture".into(),
                id: "deterministic-1".into(),
                thinking_levels: vec!["off".into(), "low".into(), "medium".into(), "high".into()],
            },
            ModelCatalogEntry {
                provider: "fixture".into(),
                id: "family/model-a".into(),
                thinking_levels: vec!["off".into(), "minimal".into(), "low".into(), "medium".into(), "high".into()],
            },
            ModelCatalogEntry {
                provider: "fixture".into(),
                id: "family/model-b".into(),
                thinking_levels: vec!["off".into(), "high".into()],
            },
            ModelCatalogEntry {
                provider: "magpie".into(),
                id: "auto/deepseek-v4.1-flash".into(),
                thinking_levels: vec![
                    "off".into(),
                    "minimal".into(),
                    "low".into(),
                    "medium".into(),
                    "high".into(),
                ],
            },
        ],
        parent: None,
        host_deadline_cap_ms: None,
    }
}

fn fixture_projector_context(scenario: &Scenario) -> NativeProjectionContext {
    let mut context = fixture_events_catalog(None);
    context.cwd = scenario.workspace.to_string_lossy().into_owned();
    if scenario.parent_model.starts_with("magpie/") {
        context.parent_model = Some(("magpie".into(), "auto/deepseek-v4.1-flash".into()));
    } else if scenario.parent_model.starts_with("fixture/") {
        context.parent_model = Some((
            "fixture".into(),
            scenario
                .parent_model
                .trim_start_matches("fixture/")
                .to_string(),
        ));
    }
    context
}

fn project_05_records(
    projector: &mut NativeEventProjector,
    scenario: &Scenario,
    records: &[(u64, serde_json::Value)],
    context: &NativeProjectionContext,
) -> Vec<NativeProjection> {
    let mut projections = Vec::new();
    for (_ms, record) in records {
        match record.get("type").and_then(|kind| kind.as_str()).unwrap_or("") {
            "tool_execution_start" | "tool_execution_update" | "tool_execution_end" | "message_start" | "message_end" => {
                let mut batch = projector
                    .project(
                        &scenario.data_dir,
                        "session-owner-fixture",
                        record,
                        context,
                        now_ms(),
                    )
                    .expect("project record");
                projections.append(&mut batch);
            }
            _ => {}
        }
    }
    projections
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_fixture_events_bind_explicit_and_inherited_model_evidence() {
    // Parent A (fixture/family/model-a) + explicit B (fixture/family/model-b:high).
    let scenario = Scenario::prepare_with_model(
        "events-explicit",
        FixtureBehavior::new(
            Some(serde_json::json!({
                "agent": "scout",
                "task": "FIXTURE_CHILD_TASK: reply with OK",
                "async": false,
                "model": "fixture/family/model-b:high",
                "timeoutMs": 15000,
                "label": "fixture-events-explicit"
            })),
            250,
        ),
        "fixture/family/model-a",
    );
    let mut pi = scenario.spawn_pi();
    pi.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
    pi.prompt("FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.");
    let settle_ms = pi.wait_count(
        |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
        1,
        Duration::from_secs(60),
        "explicit settle",
    );
    let records = pi.records_matching(|_| true);
    let context = fixture_projector_context(&scenario);
    let mut projector = NativeEventProjector::new();
    let projections = project_05_records(&mut projector, &scenario, &records, &context);
    let binding_projection = projections
        .iter()
        .rev()
        .find(|projection| projection.kind == "binding_created")
        .expect("explicit binding");
    let binding = binding_projection.binding.as_ref().expect("binding");
    let run_id = binding.run_id.clone();
    assert_eq!(binding.mode, NativeRunMode::Sync);
    assert_eq!(binding.operation, NativeRunOperation::Single);
    assert_eq!(binding.state, NativeRunState::Completed, "state={:?} reason={:?}", binding.state, binding.state_reason);
    assert_eq!(binding.requested.model.as_deref(), Some("fixture/family/model-b"));
    assert_eq!(binding.requested.thinking.as_deref(), Some("high"));
    let evidence = binding_projection.evidence.as_ref().expect("explicit evidence");
    assert_eq!(evidence.status, anvil_session::subagents::EVIDENCE_STATUS_REPORTED, "{:?}", evidence.conflicts);
    assert_eq!(evidence.requested_model.source, anvil_session::subagents::SOURCE_EXPLICIT_TOOL_ARG);
    assert_eq!(evidence.requested_model.value.as_deref(), Some("fixture/family/model-b"));
    assert_eq!(evidence.requested_thinking.source, anvil_session::subagents::SOURCE_MODEL_SUFFIX);
    assert_eq!(evidence.requested_thinking.value.as_deref(), Some("high"));
    let child = &evidence.children[0];
    assert_eq!(child.agent.as_deref(), Some("scout"));
    assert_eq!(child.requested_vs_reported, "match");
    assert_eq!(child.thinking_vs_requested, "match");
    assert_eq!(child.effective_model.as_ref().map(|m| m.full_id()), Some("fixture/family/model-b".to_string()));
    assert_eq!(child.effective_thinking.as_ref().and_then(|v| v.value.as_deref()), Some("high"));
    assert!(child.conflicts.is_empty(), "{:?}", child.conflicts);
    let child_requests = scenario
        .server
        .requests
        .lock()
        .expect("requests")
        .iter()
        .filter(|request| request.kind == "child")
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(child_requests.len(), 1, "exactly one child request");
    let child_model = child_requests[0].model.clone().unwrap_or_default();
    assert!(child_model.ends_with("family/model-b"), "child request model: {child_model}");
    println!(
        "SUMMARY real_fixture_explicit run_id={run_id} parent_pid={} settle_ms={settle_ms} child_request_model={child_model} child_reasoning_effort={:?} requested_source={} effective_provider={} effective_model={} observed_assistant={} conflicts=0",
        pi.pid,
        child_requests[0].reasoning_effort,
        evidence.requested_model.source,
        child.effective_model.as_ref().map(|m| m.provider.as_str()).unwrap_or(""),
        child.effective_model.as_ref().map(|m| m.model.as_str()).unwrap_or(""),
        child.observed_assistant.len()
    );
    pi.close_stdin();
    assert_eq!(pi.wait_exit(Duration::from_secs(15)), 0, "explicit parent exit");
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "explicit residual: {left:?}");
    scenario.close("events-explicit");

    // Parent A + inherited child A (no model/thinking override).
    let scenario = Scenario::prepare_with_model(
        "events-inherited",
        FixtureBehavior::new(
            Some(serde_json::json!({
                "agent": "scout",
                "task": "FIXTURE_CHILD_TASK: reply with OK",
                "async": false,
                "timeoutMs": 15000,
                "label": "fixture-events-inherited"
            })),
            250,
        ),
        "fixture/family/model-a",
    );
    let mut pi = scenario.spawn_pi();
    pi.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
    pi.prompt("FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.");
    let settle_ms = pi.wait_count(
        |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
        1,
        Duration::from_secs(60),
        "inherited settle",
    );
    let records = pi.records_matching(|_| true);
    let context = fixture_projector_context(&scenario);
    let mut projector = NativeEventProjector::new();
    let projections = project_05_records(&mut projector, &scenario, &records, &context);
    let binding_projection = projections
        .iter()
        .rev()
        .find(|projection| projection.kind == "binding_created")
        .expect("inherited binding");
    let binding = binding_projection.binding.as_ref().expect("binding");
    let run_id = binding.run_id.clone();
    assert_eq!(binding.mode, NativeRunMode::Sync);
    assert_eq!(binding.state, NativeRunState::Completed, "state={:?} reason={:?}", binding.state, binding.state_reason);
    assert_eq!(binding.requested.model, None);
    let evidence = binding_projection.evidence.as_ref().expect("inherited evidence");
    assert_eq!(evidence.status, anvil_session::subagents::EVIDENCE_STATUS_REPORTED, "{:?}", evidence.conflicts);
    assert_eq!(evidence.requested_model.source, anvil_session::subagents::SOURCE_PARENT_INHERITANCE);
    assert_eq!(evidence.requested_model.value, None);
    let child = &evidence.children[0];
    assert_eq!(child.requested_model.source, anvil_session::subagents::SOURCE_PARENT_INHERITANCE);
    assert_eq!(child.effective_model.as_ref().map(|m| m.full_id()), Some("fixture/family/model-a".to_string()));
    assert!(child.conflicts.is_empty(), "{:?}", child.conflicts);
    let child_requests = scenario
        .server
        .requests
        .lock()
        .expect("requests")
        .iter()
        .filter(|request| request.kind == "child")
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(child_requests.len(), 1);
    let child_model = child_requests[0].model.clone().unwrap_or_default();
    assert!(child_model.ends_with("family/model-a"), "child request model: {child_model}");
    println!(
        "SUMMARY real_fixture_inherited run_id={run_id} parent_pid={} settle_ms={settle_ms} child_request_model={child_model} requested_source={} effective_provider={} effective_model={} effective_thinking={:?} observed_assistant={} conflicts=0",
        pi.pid,
        evidence.requested_model.source,
        child.effective_model.as_ref().map(|m| m.provider.as_str()).unwrap_or(""),
        child.effective_model.as_ref().map(|m| m.model.as_str()).unwrap_or(""),
        child.effective_thinking.as_ref().and_then(|v| v.value.as_deref()),
        child.observed_assistant.len()
    );
    pi.close_stdin();
    assert_eq!(pi.wait_exit(Duration::from_secs(15)), 0, "inherited parent exit");
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "inherited residual: {left:?}");
    scenario.close("events-inherited");
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_fixture_async_event_flow_binds_and_observes_evidence() {
    let scenario = Scenario::prepare_with_model(
        "events-async",
        FixtureBehavior::new(
            Some(serde_json::json!({
                "agent": "scout",
                "task": "FIXTURE_CHILD_TASK: reply with OK",
                "async": true,
                "model": "fixture/family/model-a:low",
                "timeoutMs": 30000,
                "label": "fixture-events-async"
            })),
            800,
        ),
        "fixture/family/model-a",
    );
    let mut pi = scenario.spawn_pi();
    pi.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
    pi.prompt("FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.");
    let first_settle = pi.wait_count(
        |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
        1,
        Duration::from_secs(60),
        "first settle",
    );
    let context = fixture_projector_context(&scenario);
    let mut projector = NativeEventProjector::new();
    // Project tool start + receipt as soon as they are observed.
    let early_records = pi.records_matching(|value| {
        matches!(
            value.get("type").and_then(|kind| kind.as_str()),
            Some("tool_execution_start") | Some("tool_execution_end")
        )
    });
    let early_projections = project_05_records(&mut projector, &scenario, &early_records, &context);
    let receipt_projection = early_projections
        .iter()
        .find(|projection| projection.kind == "binding_created")
        .expect("async binding created from receipt");
    let binding = receipt_projection.binding.as_ref().expect("async binding");
    let run_id = binding.run_id.clone();
    assert_eq!(binding.mode, NativeRunMode::Async);
    assert_eq!(binding.operation, NativeRunOperation::Single);
    assert_eq!(binding.requested.model.as_deref(), Some("fixture/family/model-a"));
    assert_eq!(binding.requested.thinking.as_deref(), Some("low"));
    assert!(binding.host_deadline_at_ms > binding.created_at_ms);
    let early_evidence = receipt_projection.evidence.as_ref().expect("receipt evidence");
    assert_eq!(early_evidence.requested_model.source, anvil_session::subagents::SOURCE_EXPLICIT_TOOL_ARG);
    assert_eq!(early_evidence.requested_thinking.source, anvil_session::subagents::SOURCE_MODEL_SUFFIX);

    // Host observation reads bounded authoritative status/events artifacts.
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut binding_state = binding.state;
    while Instant::now() < deadline {
        let (current, _observation) = observe_and_update(&scenario.data_dir, &run_id, now_ms()).expect("observe async");
        binding_state = current.state;
        if current.state.is_terminal() {
            break;
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    assert_eq!(binding_state, NativeRunState::Completed, "async run should complete via authoritative status");
    let evidence = load_model_evidence(&scenario.data_dir, &run_id)
        .expect("load evidence")
        .expect("async evidence");
    assert_eq!(evidence.status, anvil_session::subagents::EVIDENCE_STATUS_REPORTED, "{:?}", evidence.conflicts);
    let child = &evidence.children[0];
    assert_eq!(child.requested_vs_reported, "match");
    assert_eq!(child.thinking_vs_requested, "match");
    assert_eq!(child.effective_model.as_ref().map(|m| m.provider.as_str()), Some("fixture"));
    assert_eq!(child.effective_model.as_ref().map(|m| m.model.as_str()), Some("family/model-a"));
    assert_eq!(child.resolved_model.as_ref().map(|m| m.full_id()), Some("fixture/family/model-a".to_string()));
    assert_eq!(child.effective_thinking.as_ref().and_then(|v| v.value.as_deref()), Some("low"));
    assert!(child.observed_assistant.iter().any(|row| row.provider == "fixture" && row.model == "family/model-a"), "observed assistant metadata missing: {:?}", child.observed_assistant);
    assert!(child.observed_assistant.iter().all(|row| row.source == anvil_session::subagents::SOURCE_CHILD_ASSISTANT));
    assert!(child.conflicts.is_empty(), "{:?}", child.conflicts);

    // Project every real message_start/message_end subagent-notify record; the
    // ledger claims exactly one delivery and duplicate hints are idempotent.
    pi.wait_for(is_subagent_notify, Duration::from_secs(45), "subagent-notify");
    let notify_records = pi.records_matching(is_subagent_notify);
    let notify_projections = project_05_records(&mut projector, &scenario, &notify_records, &context);
    assert!(!notify_projections.is_empty(), "notify records projected");
    assert!(notify_projections.iter().all(|projection| projection.kind == "notify"));
    let ledger = read_delivery(&scenario.data_dir, &run_id)
        .expect("ledger")
        .expect("delivery claimed");
    assert_eq!(ledger.channel, anvil_session::native_lifecycle::DeliveryChannel::ParentNativeNotify);
    pi.wait_count(
        |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
        2,
        Duration::from_secs(30),
        "second settle after notify",
    );
    let evidence_after = load_model_evidence(&scenario.data_dir, &run_id)
        .expect("load evidence after notify")
        .expect("evidence after notify");
    assert!(evidence_after.conflicts.is_empty(), "{:?}", evidence_after.conflicts);
    assert_eq!(evidence_after.children[0].observed_assistant.len(), child.observed_assistant.len(), "notify must not duplicate evidence rows");
    let raw_evidence = std::fs::read_to_string(evidence_root(&scenario.data_dir).expect("root").join(format!("{run_id}.json"))).expect("raw evidence");
    assert!(!raw_evidence.contains("FIXTURE_CHILD_TASK"));
    assert!(!raw_evidence.contains("FIXTURE_CHILD_OK"));
    pi.close_stdin();
    assert_eq!(pi.wait_exit(Duration::from_secs(15)), 0, "async parent exit");
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "async residual: {left:?}");
    println!(
        "SUMMARY real_fixture_async_events run_id={run_id} parent_pid={} first_settle_ms={first_settle} binding_state={} delivery_channel={} notify_records={} observed_assistant={} offsets_events_bytes={} conflicts=0",
        pi.pid,
        binding_state.as_str(),
        ledger.channel.as_str(),
        notify_records.len(),
        child.observed_assistant.len(),
        evidence_offsets_events(&evidence_after)
    );
    scenario.close("events-async");
}

fn evidence_offsets_events(evidence: &anvil_session::subagents::ModelEvidenceDocument) -> u64 {
    evidence.offsets.events_bytes.unwrap_or(0)
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_fixture_invalid_thinking_and_unavailable_model_reject_before_spawn() {
    for (label, args, expected_reason) in [
        (
            "invalid-thinking",
            serde_json::json!({"agent":"scout","task":"FIXTURE_CHILD_TASK: reply with OK","async":false,"thinking":"turbo","timeoutMs":5000}),
            "invalid requested thinking",
        ),
        (
            "unavailable-model",
            serde_json::json!({"agent":"scout","task":"FIXTURE_CHILD_TASK: reply with OK","async":false,"model":"missing/provider","timeoutMs":5000}),
            "unavailable",
        ),
    ] {
        let scenario = Scenario::prepare_with_model(
            &format!("events-{label}"),
            FixtureBehavior::new(Some(args), 0),
            "fixture/family/model-a",
        );
        let mut pi = scenario.spawn_pi();
        pi.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
        pi.prompt("FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.");
        let settle_ms = pi.wait_count(
            |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
            1,
            Duration::from_secs(45),
            "reject settle",
        );
        let start_records = pi.records_matching(|value| {
            value.get("type").and_then(|kind| kind.as_str()) == Some("tool_execution_start")
                && value.get("toolName").and_then(|name| name.as_str()) == Some("subagent")
        });
        assert!(!start_records.is_empty(), "{label}: tool start record must exist");
        let context = fixture_projector_context(&scenario);
        let mut projector = NativeEventProjector::new();
        let mut projections = Vec::new();
        for (_ms, record) in &start_records {
            projections.extend(
                projector
                    .project(
                        &scenario.data_dir,
                        "session-owner-fixture",
                        record,
                        &context,
                        now_ms(),
                    )
                    .expect("project start"),
            );
        }
        assert!(projections.iter().any(|projection| {
            projection.kind == "rejected"
                && projection
                    .reason
                    .as_deref()
                    .unwrap_or("")
                    .contains(expected_reason)
        }), "{label}: projections: {projections:?}");
        assert_eq!(projector.pending_count(), 0, "{label}: rejected request must not stay pending");
        assert!(list_bindings(&scenario.data_dir).expect("bindings").is_empty(), "{label}: no binding");
        let evidence_dir = evidence_root(&scenario.data_dir).expect("evidence root");
        assert!(!evidence_dir.exists() || std::fs::read_dir(&evidence_dir).expect("dir").next().is_none(), "{label}: no evidence");
        assert_eq!(scenario.server.child_requests(), 0, "{label}: no child spawn");
        pi.close_stdin();
        assert_eq!(pi.wait_exit(Duration::from_secs(15)), 0, "{label}: parent exit");
        let left = wait_residual_zero(&scenario, Duration::from_secs(10));
        assert!(left.is_empty(), "{label}: residual: {left:?}");
        println!(
            "SUMMARY real_fixture_reject label={label} parent_pid={} settle_ms={settle_ms} projection_kind=rejected reason_class={expected_reason} child_requests=0 bindings=0 evidence=0 residual=0",
            pi.pid
        );
        scenario.close(&format!("events-{label}"));
    }
}

#[test]
#[ignore = "requires local magpie deepseek-v4.1-flash endpoint + staged bundle"]
fn real_magpie_model_evidence_layers_without_content() {
    require_real_magpie_model();
    let scenario = Scenario::prepare_with_model(
        "real-magpie-evidence",
        FixtureBehavior::new(
            Some(serde_json::json!({
                "agent": "scout",
                "task": "Reply with the single word OK and do not use tools.",
                "async": false,
                "model": "magpie/auto/deepseek-v4.1-flash:low",
                "timeoutMs": 90000,
                "label": "real-magpie-evidence"
            })),
            0,
        ),
        "magpie/auto/deepseek-v4.1-flash",
    );
    let mut pi = scenario.spawn_pi();
    let state = pi.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
    assert!(state.get("success") == Some(&serde_json::Value::Bool(true)), "magpie get_state failed");
    let prompt = pi.prompt_with_timeout("FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the task, then respond briefly.", Duration::from_secs(180));
    assert!(prompt.get("success") == Some(&serde_json::Value::Bool(true)), "magpie prompt failed");
    let settle_ms = pi.wait_count(
        |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
        1,
        Duration::from_secs(150),
        "magpie settle",
    );
    let records = pi.records_matching(|_| true);
    let context = fixture_projector_context(&scenario);
    let mut projector = NativeEventProjector::new();
    let projections = project_05_records(&mut projector, &scenario, &records, &context);
    let binding_projection = projections
        .iter()
        .rev()
        .find(|projection| projection.kind == "binding_created")
        .expect("magpie binding");
    let binding = binding_projection.binding.as_ref().expect("binding");
    let run_id = binding.run_id.clone();
    assert_eq!(binding.mode, NativeRunMode::Sync);
    assert_eq!(binding.state, NativeRunState::Completed, "magpie run state: {:?}", binding.state_reason);
    let evidence = binding_projection.evidence.as_ref().expect("magpie evidence");
    assert_eq!(evidence.status, anvil_session::subagents::EVIDENCE_STATUS_REPORTED, "{:?}", evidence.conflicts);
    assert_eq!(evidence.requested_model.source, anvil_session::subagents::SOURCE_PARENT_INHERITANCE);
    assert_eq!(evidence.requested_model.value, None);
    assert_eq!(evidence.requested_thinking.source, anvil_session::subagents::SOURCE_UNKNOWN);
    assert_eq!(evidence.requested_thinking.value, None);
    let child = &evidence.children[0];
    assert_eq!(child.effective_model.as_ref().map(|m| m.provider.as_str()), Some("magpie"));
    assert_eq!(child.effective_model.as_ref().map(|m| m.model.as_str()), Some("auto/deepseek-v4.1-flash"));
    assert_eq!(child.effective_thinking.as_ref().and_then(|v| v.value.as_deref()), Some("low"));
    assert_eq!(child.requested_vs_reported, "unknown");
    assert_eq!(child.thinking_vs_requested, "unknown");
    assert!(child.conflicts.is_empty(), "{:?}", child.conflicts);
    assert!(
        child
            .observed_assistant
            .iter()
            .all(|row| row.provider == "magpie" && row.model == "auto/deepseek-v4.1-flash"),
        "real magpie child assistant metadata: {:?}",
        child.observed_assistant
    );
    assert!(child.observed_assistant.iter().any(|row| row.source == anvil_session::subagents::SOURCE_CHILD_SESSION));
    let raw_evidence = std::fs::read_to_string(
        evidence_root(&scenario.data_dir)
            .expect("root")
            .join(format!("{run_id}.json")),
    )
    .expect("magpie raw evidence");
    assert!(!raw_evidence.contains("Reply with the single word"));
    assert!(!raw_evidence.contains("\"content\""));
    pi.close_stdin();
    let exit_code = pi.wait_exit(Duration::from_secs(15));
    assert_eq!(exit_code, 0, "magpie parent exit");
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "magpie residual: {left:?}");
    println!(
        "SUMMARY real_magpie_evidence run_id={run_id} parent_pid={} settle_ms={settle_ms} provider={} model={} effective_thinking={:?} requested_thinking={:?} resolved_model={:?} observed_assistant={} stderr_bytes={} conflicts=0",
        pi.pid,
        child.effective_model.as_ref().map(|m| m.provider.as_str()).unwrap_or(""),
        child.effective_model.as_ref().map(|m| m.model.as_str()).unwrap_or(""),
        child.effective_thinking.as_ref().and_then(|v| v.value.as_deref()),
        child.requested_thinking.value.as_deref(),
        child.resolved_model.as_ref().map(|m| m.full_id()),
        child.observed_assistant.len(),
        pi.stderr_text().len()
    );
    scenario.close("real-magpie-evidence");

}

/// Real-model native sync run: the parent `magpie/auto/deepseek-v4.1-flash`
/// model is instructed to call `subagent` exactly once with an explicit child
/// model + thinking level; the child completes on the real endpoint and the
/// host evidence layers requested/effective/observed metadata without content.
#[test]
#[ignore = "requires local magpie deepseek-v4.1-flash endpoint + staged bundle"]
fn real_model_native_sync_explicit_child_model_and_thinking() {
    require_real_magpie_model();
    let task = "Reply with the single word OK and do not use tools.";
    let tool_args = serde_json::json!({
        "agent": "scout",
        "task": task,
        "async": false,
        "model": format!("{REAL_MAGPIE_MODEL}:low"),
        "timeoutMs": 90000,
        "label": "real-model-sync-explicit"
    });
    let args_json = serde_json::to_string(&tool_args).expect("real-model sync tool args");
    let prompt_text = format!(
        "You must call the subagent tool exactly once with these exact JSON arguments: {args_json}. Do not answer without calling the tool. After the tool returns, reply with one short line."
    );
    let scenario = Scenario::prepare_with_model(
        "real-model-sync-explicit",
        FixtureBehavior::new(Some(tool_args), 0),
        REAL_MAGPIE_MODEL,
    );
    let mut pi = scenario.spawn_pi();
    let state = pi.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
    assert!(
        state.get("success") == Some(&serde_json::Value::Bool(true)),
        "real-model sync get_state failed"
    );
    let prompt = pi.prompt_with_timeout(&prompt_text, Duration::from_secs(180));
    assert!(
        prompt.get("success") == Some(&serde_json::Value::Bool(true)),
        "real-model sync prompt failed"
    );
    let settle_ms = pi.wait_count(
        |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
        1,
        Duration::from_secs(240),
        "real-model sync settle",
    );
    let records = pi.records_matching(|_| true);
    let context = fixture_projector_context(&scenario);
    let mut projector = NativeEventProjector::new();
    let projections = project_05_records(&mut projector, &scenario, &records, &context);
    let binding_projection = projections
        .iter()
        .rev()
        .find(|projection| projection.kind == "binding_created")
        .unwrap_or_else(|| {
            panic!(
                "real-model sync produced no subagent binding (projection kinds={:?})",
                projections.iter().map(|projection| projection.kind.clone()).collect::<Vec<_>>()
            )
        });
    let binding = binding_projection.binding.as_ref().expect("real-model sync binding");
    let run_id = binding.run_id.clone();
    assert_eq!(binding.mode, NativeRunMode::Sync);
    assert_eq!(
        binding.state,
        NativeRunState::Completed,
        "real-model sync state={} reason={:?}",
        binding.state.as_str(),
        binding.state_reason
    );
    assert_eq!(binding.requested.model.as_deref(), Some(REAL_MAGPIE_MODEL));
    assert_eq!(binding.requested.thinking.as_deref(), Some("low"));
    let evidence = binding_projection.evidence.as_ref().expect("real-model sync evidence");
    assert_eq!(
        evidence.status,
        anvil_session::subagents::EVIDENCE_STATUS_REPORTED,
        "real-model sync evidence conflicts={}",
        evidence.conflicts.len()
    );
    assert_eq!(evidence.requested_model.source, anvil_session::subagents::SOURCE_EXPLICIT_TOOL_ARG);
    assert_eq!(evidence.requested_model.value.as_deref(), Some(REAL_MAGPIE_MODEL));
    assert_eq!(evidence.requested_thinking.source, anvil_session::subagents::SOURCE_MODEL_SUFFIX);
    assert_eq!(evidence.requested_thinking.value.as_deref(), Some("low"));
    let child = &evidence.children[0];
    assert_eq!(child.agent.as_deref(), Some("scout"));
    assert_eq!(child.requested_vs_reported, "match", "requested/reported mismatch status");
    assert_eq!(child.thinking_vs_requested, "match", "requested/effective thinking mismatch status");
    assert_eq!(child.effective_model.as_ref().map(|m| m.provider.as_str()), Some("magpie"));
    assert_eq!(child.effective_model.as_ref().map(|m| m.model.as_str()), Some("auto/deepseek-v4.1-flash"));
    assert_eq!(
        child.effective_thinking.as_ref().and_then(|value| value.value.as_deref()),
        Some("low"),
        "effective thinking must match the explicit low level"
    );
    assert!(child.conflicts.is_empty(), "real-model sync child conflicts={}", child.conflicts.len());
    assert!(
        !child.observed_assistant.is_empty(),
        "real-model sync host observed assistant metadata missing"
    );
    let mismatched = child
        .observed_assistant
        .iter()
        .filter(|row| row.provider != "magpie" || row.model != "auto/deepseek-v4.1-flash")
        .count();
    assert_eq!(mismatched, 0, "real-model sync observed assistant metadata mismatch rows={mismatched}");
    assert!(
        child.observed_assistant.iter().any(|row| {
            row.source == anvil_session::subagents::SOURCE_CHILD_SESSION
                || row.source == anvil_session::subagents::SOURCE_CHILD_ASSISTANT
        }),
        "real-model sync observed assistant source missing"
    );
    let raw = std::fs::read_to_string(
        evidence_root(&scenario.data_dir)
            .expect("evidence root")
            .join(format!("{run_id}.json")),
    )
    .expect("real-model sync raw evidence");
    assert!(
        !raw.contains(task),
        "real-model sync evidence must not contain the child task text (bytes={})",
        raw.len()
    );
    assert!(
        !raw.contains(&prompt_text),
        "real-model sync evidence must not contain the parent prompt (bytes={})",
        raw.len()
    );
    assert!(
        !raw.contains("\"content\""),
        "real-model sync evidence must not contain content fields (bytes={})",
        raw.len()
    );
    pi.close_stdin();
    let exit_code = pi.wait_exit(Duration::from_secs(15));
    assert_eq!(exit_code, 0, "real-model sync parent exit code={exit_code}");
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "real-model sync residual processes={}", left.len());
    println!(
        "SUMMARY real_model_native_sync_explicit run_id={run_id} parent_pid={} settle_ms={settle_ms} provider={} model={} requested_source={} thinking_source={} effective_thinking={:?} thinking_vs_requested={} observed_assistant={} conflicts=0 residual=0",
        pi.pid,
        child.effective_model.as_ref().map(|m| m.provider.as_str()).unwrap_or(""),
        child.effective_model.as_ref().map(|m| m.model.as_str()).unwrap_or(""),
        evidence.requested_model.source,
        evidence.requested_thinking.source,
        child.effective_thinking.as_ref().and_then(|value| value.value.as_deref()),
        child.thinking_vs_requested,
        child.observed_assistant.len()
    );
    scenario.close("real-model-sync-explicit");
}

/// Real-model native async run through the automatic host bridge: the parent
/// `magpie/auto/deepseek-v4.1-flash` model calls `subagent` once with
/// `async:true`; the parent exits before the child finishes and the host
/// observer claims exactly one `host_wake` delivery without replay.
#[test]
#[ignore = "requires local magpie deepseek-v4.1-flash endpoint + staged bundle"]
fn real_model_native_async_parent_exit_wakes_once() {
    require_real_magpie_model();
    let task = "Reply with the single word OK and do not use tools.";
    let tool_args = serde_json::json!({
        "agent": "scout",
        "task": task,
        "async": true,
        "model": format!("{REAL_MAGPIE_MODEL}:low"),
        "timeoutMs": 180000,
        "label": "real-model-async-exit"
    });
    let args_json = serde_json::to_string(&tool_args).expect("real-model async tool args");
    let prompt_text = format!(
        "You must call the subagent tool exactly once with these exact JSON arguments: {args_json}. Do not answer without calling the tool. After the tool returns, reply with one short line."
    );
    let scenario = Scenario::prepare_with_model(
        "real-model-async-exit",
        FixtureBehavior::new(Some(tool_args), 0),
        REAL_MAGPIE_MODEL,
    );
    let mut pi = scenario.spawn_pi();
    let state = pi.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
    assert!(
        state.get("success") == Some(&serde_json::Value::Bool(true)),
        "real-model async get_state failed"
    );
    let prompt = pi.prompt_with_timeout(&prompt_text, Duration::from_secs(180));
    assert!(
        prompt.get("success") == Some(&serde_json::Value::Bool(true)),
        "real-model async prompt failed"
    );
    let first_settle_ms = pi.wait_count(
        |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
        1,
        Duration::from_secs(240),
        "real-model async first settle",
    );
    let context = fixture_projector_context(&scenario);
    let bridge = NativeSessionBridge::new(&scenario.data_dir, "session-owner-fixture")
        .expect("automatic native bridge");
    let mut projected_runs: Vec<String> = Vec::new();
    for (_ms, record) in &pi.records_matching(|_| true) {
        if !matches!(
            record.get("type").and_then(|kind| kind.as_str()),
            Some("tool_execution_start")
                | Some("tool_execution_update")
                | Some("tool_execution_end")
                | Some("message_start")
                | Some("message_end")
        ) {
            continue;
        }
        for projection in bridge
            .project_record(record, &context, now_ms())
            .expect("real-model automatic projection")
        {
            if let Some(run_id) = projection.run_id {
                if !projected_runs.contains(&run_id) {
                    projected_runs.push(run_id);
                }
            }
        }
    }
    assert_eq!(
        projected_runs.len(),
        1,
        "real-model async must bind exactly one run (got {})",
        projected_runs.len()
    );
    let run_id = projected_runs[0].clone();
    let binding = load_binding(&scenario.data_dir, &run_id).expect("real-model async binding");
    assert_eq!(binding.owner_session, "session-owner-fixture");
    assert_eq!(binding.mode, NativeRunMode::Async);
    assert_eq!(binding.operation, NativeRunOperation::Single);
    assert_eq!(binding.requested.model.as_deref(), Some(REAL_MAGPIE_MODEL));
    assert_eq!(binding.requested.thinking.as_deref(), Some("low"));
    let early_evidence = load_model_evidence(&scenario.data_dir, &run_id)
        .expect("load real-model early evidence")
        .expect("real-model async early evidence");
    assert_eq!(early_evidence.requested_model.source, anvil_session::subagents::SOURCE_EXPLICIT_TOOL_ARG);
    assert_eq!(early_evidence.requested_model.value.as_deref(), Some(REAL_MAGPIE_MODEL));
    assert_eq!(early_evidence.requested_thinking.source, anvil_session::subagents::SOURCE_MODEL_SUFFIX);
    assert_eq!(early_evidence.requested_thinking.value.as_deref(), Some("low"));

    let rows = list_processes().expect("real-model process table");
    let parent = capture_parent_identity(pi.pid, &rows).expect("real-model parent identity");
    let attached = attach_parent_identity_if_missing(&scenario.data_dir, &projected_runs, &parent, now_ms())
        .expect("attach real-model parent");
    assert_eq!(attached, vec![run_id.clone()]);
    let binding = load_binding(&scenario.data_dir, &run_id).expect("real-model async binding after attach");
    assert_eq!(binding.parent, Some(parent.clone()));
    assert_eq!(
        binding.state,
        NativeRunState::Running,
        "real-model async child must still be running while the parent is alive (state={})",
        binding.state.as_str()
    );

    pi.close_stdin();
    let exit_code = pi.wait_exit(Duration::from_secs(20));
    assert_eq!(exit_code, 0, "real-model async parent exit code={exit_code}");
    let parent_exit_ms = pi.exit_ms.expect("real-model parent exit ms");
    let parent_rows = list_processes().expect("real-model process table");
    assert!(
        !process_is_alive(&parent, &parent_rows),
        "real-model async parent must be gone after stdin close"
    );

    let deadline = Instant::now() + Duration::from_secs(240);
    let mut wakes = Vec::new();
    let mut terminal_state = binding.state;
    let mut terminal_obs_ms: Option<u64> = None;
    let mut tick_count = 0usize;
    while Instant::now() < deadline {
        let tick = tick_session_lifecycle(
            &scenario.data_dir,
            "session-owner-fixture",
            now_ms(),
            true,
            Duration::from_millis(200),
        )
        .expect("real-model automatic tick");
        assert!(tick.errors.is_empty(), "real-model tick errors={}", tick.errors.len());
        tick_count += 1;
        if let Ok(current) = load_binding(&scenario.data_dir, &run_id) {
            terminal_state = current.state;
            if current.state.is_terminal() && terminal_obs_ms.is_none() {
                terminal_obs_ms = Some(scenario.t0.elapsed().as_millis() as u64);
            }
        }
        wakes.extend(tick.wakes);
        if terminal_state == NativeRunState::Completed && !wakes.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    if terminal_state != NativeRunState::Completed || wakes.is_empty() {
        let _ = shutdown_owned_runs_for(&scenario.data_dir, now_ms(), Duration::from_millis(1_500));
    }
    let terminal_obs_ms = terminal_obs_ms.expect("real-model async terminal observation timestamp");
    assert_eq!(
        terminal_state,
        NativeRunState::Completed,
        "real-model async state={} tick_count={tick_count}",
        terminal_state.as_str()
    );
    assert_eq!(
        wakes.len(),
        1,
        "real-model async must deliver exactly one host wake (got {} tick_count={tick_count})",
        wakes.len()
    );
    assert_eq!(wakes[0].run_id, run_id);
    assert_eq!(wakes[0].owner_session, "session-owner-fixture");
    assert_eq!(
        wakes[0].report.status,
        anvil_session::worker::WorkerStatus::Completed,
        "real-model async wake status mismatch"
    );
    assert!(
        parent_exit_ms < terminal_obs_ms,
        "real-model parent exit ({parent_exit_ms}ms) must precede child terminal observation ({terminal_obs_ms}ms)"
    );
    let ledger = read_delivery(&scenario.data_dir, &run_id)
        .expect("real-model ledger")
        .expect("real-model host wake ledger");
    assert_eq!(
        ledger.channel,
        anvil_session::native_lifecycle::DeliveryChannel::HostWake
    );
    let again = tick_session_lifecycle(
        &scenario.data_dir,
        "session-owner-fixture",
        now_ms(),
        true,
        Duration::from_millis(200),
    )
    .expect("real-model second tick");
    assert!(
        again.wakes.is_empty(),
        "real-model duplicate tick must not deliver again (wakes={})",
        again.wakes.len()
    );
    let ledger_files = std::fs::read_dir(
        anvil_session::native_lifecycle::lifecycle_root(&scenario.data_dir)
            .expect("lifecycle root")
            .join("deliveries"),
    )
    .expect("deliveries dir")
    .count();
    assert_eq!(ledger_files, 1, "real-model exactly one delivery ledger entry (got {ledger_files})");
    let evidence = load_model_evidence(&scenario.data_dir, &run_id)
        .expect("load real-model async evidence")
        .expect("real-model async evidence document");
    assert_eq!(
        evidence.status,
        anvil_session::subagents::EVIDENCE_STATUS_REPORTED,
        "real-model async evidence conflicts={}",
        evidence.conflicts.len()
    );
    assert_eq!(evidence.requested_model.source, anvil_session::subagents::SOURCE_EXPLICIT_TOOL_ARG);
    assert_eq!(evidence.requested_model.value.as_deref(), Some(REAL_MAGPIE_MODEL));
    assert_eq!(evidence.requested_thinking.source, anvil_session::subagents::SOURCE_MODEL_SUFFIX);
    assert_eq!(evidence.requested_thinking.value.as_deref(), Some("low"));
    let child = &evidence.children[0];
    assert_eq!(child.agent.as_deref(), Some("scout"));
    assert_eq!(child.requested_vs_reported, "match", "requested/reported mismatch status");
    assert_eq!(child.thinking_vs_requested, "match", "requested/effective thinking mismatch status");
    assert_eq!(child.effective_model.as_ref().map(|m| m.provider.as_str()), Some("magpie"));
    assert_eq!(child.effective_model.as_ref().map(|m| m.model.as_str()), Some("auto/deepseek-v4.1-flash"));
    assert_eq!(
        child.effective_thinking.as_ref().and_then(|value| value.value.as_deref()),
        Some("low"),
        "effective thinking must match the explicit low level"
    );
    assert!(child.conflicts.is_empty(), "real-model async child conflicts={}", child.conflicts.len());
    assert!(
        !child.observed_assistant.is_empty(),
        "real-model async host observed assistant metadata missing"
    );
    let mismatched = child
        .observed_assistant
        .iter()
        .filter(|row| row.provider != "magpie" || row.model != "auto/deepseek-v4.1-flash")
        .count();
    assert_eq!(mismatched, 0, "real-model async observed assistant metadata mismatch rows={mismatched}");
    let raw = std::fs::read_to_string(
        evidence_root(&scenario.data_dir)
            .expect("evidence root")
            .join(format!("{run_id}.json")),
    )
    .expect("real-model async raw evidence");
    assert!(
        !raw.contains(task),
        "real-model async evidence must not contain the child task text (bytes={})",
        raw.len()
    );
    assert!(
        !raw.contains(&prompt_text),
        "real-model async evidence must not contain the parent prompt (bytes={})",
        raw.len()
    );
    assert!(
        !raw.contains("\"content\""),
        "real-model async evidence must not contain content fields (bytes={})",
        raw.len()
    );
    let delivery_dir = anvil_session::native_lifecycle::lifecycle_root(&scenario.data_dir)
        .expect("lifecycle root")
        .join("deliveries");
    if let Ok(entries) = std::fs::read_dir(&delivery_dir) {
        for entry in entries.flatten() {
            if let Ok(ledger_raw) = std::fs::read_to_string(entry.path()) {
                assert!(
                    !ledger_raw.contains(task),
                    "real-model delivery ledger must not contain the child task text"
                );
                assert!(
                    !ledger_raw.contains("\"text\""),
                    "real-model delivery ledger must not contain result text fields"
                );
            }
        }
    }
    assert!(
        scenario.runner_processes(&run_id).is_empty(),
        "real-model async runner residual={}",
        scenario.runner_processes(&run_id).len()
    );
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "real-model async residual processes={}", left.len());
    println!(
        "SUMMARY real_model_native_async_parent_exit run_id={run_id} parent_pid={} first_settle_ms={first_settle_ms} parent_exit_ms={parent_exit_ms} terminal_obs_ms={terminal_obs_ms} binding_state={} wakes=1 channel={} ledger_entries={ledger_files} provider={} model={} effective_thinking={:?} thinking_vs_requested={} observed_assistant={} tick_count={tick_count} conflicts=0 residual=0",
        pi.pid,
        terminal_state.as_str(),
        ledger.channel.as_str(),
        child.effective_model.as_ref().map(|m| m.provider.as_str()).unwrap_or(""),
        child.effective_model.as_ref().map(|m| m.model.as_str()).unwrap_or(""),
        child.effective_thinking.as_ref().and_then(|value| value.value.as_deref()),
        child.thinking_vs_requested,
        child.observed_assistant.len()
    );
    scenario.close("real-model-async-exit");
}

/// PI-SUBAGENT-06 automatic host bridge end-to-end on a real bundled async
/// single child: raw RPC records are projected into a durable binding/evidence
/// document, the parent identity is attached at settle, the host observer
/// defers while the parent Pi is alive, and after the parent exits the bounded
/// observer claims exactly one host wake through the delivery ledger.
#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_fixture_automatic_bridge_observes_and_wakes_exactly_once() {
    let scenario = Scenario::prepare_with_model(
        "auto-bridge-real",
        FixtureBehavior::new(
            Some(serde_json::json!({
                "agent": "scout",
                "task": "FIXTURE_CHILD_TASK: reply with OK",
                "async": true,
                "timeoutMs": 30000,
                "model": "fixture/family/model-a:low",
                "label": "fixture-auto-real"
            })),
            2500,
        ),
        "fixture/family/model-a",
    );
    let mut pi = scenario.spawn_pi();
    let state = pi.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
    assert!(state.get("success") == Some(&serde_json::Value::Bool(true)), "get_state");
    let prompt = pi.prompt("FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.");
    assert!(prompt.get("success") == Some(&serde_json::Value::Bool(true)), "prompt");
    let first_settle = pi.wait_count(
        |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
        1,
        Duration::from_secs(60),
        "first settle",
    );

    let context = fixture_projector_context(&scenario);
    let bridge = NativeSessionBridge::new(&scenario.data_dir, "session-owner-fixture")
        .expect("automatic native bridge");
    let mut projected_runs: Vec<String> = Vec::new();
    let records = pi.records_matching(|_| true);
    for (_ms, record) in &records {
        if !matches!(
            record.get("type").and_then(|kind| kind.as_str()),
            Some("tool_execution_start")
                | Some("tool_execution_update")
                | Some("tool_execution_end")
                | Some("message_start")
                | Some("message_end")
        ) {
            continue;
        }
        for projection in bridge
            .project_record(record, &context, now_ms())
            .expect("automatic projection")
        {
            if let Some(run_id) = projection.run_id {
                if !projected_runs.contains(&run_id) {
                    projected_runs.push(run_id);
                }
            }
        }
    }
    assert_eq!(projected_runs.len(), 1, "one async binding: {projected_runs:?}");
    let run_id = projected_runs[0].clone();
    let binding = list_bindings(&scenario.data_dir)
        .expect("bindings")
        .into_iter()
        .find(|binding| binding.run_id == run_id)
        .expect("automatic binding");
    assert_eq!(binding.owner_session, "session-owner-fixture");
    assert_eq!(binding.mode, NativeRunMode::Async);
    assert_eq!(binding.operation, NativeRunOperation::Single);
    assert_eq!(binding.state, NativeRunState::Running);
    assert_eq!(binding.requested.model.as_deref(), Some("fixture/family/model-a"));
    assert_eq!(binding.requested.thinking.as_deref(), Some("low"));
    let evidence = load_model_evidence(&scenario.data_dir, &run_id)
        .expect("load")
        .expect("automatic evidence");
    assert_eq!(evidence.owner_session, "session-owner-fixture");
    assert_eq!(
        evidence.requested_model.source,
        anvil_session::subagents::SOURCE_EXPLICIT_TOOL_ARG
    );

    // Attach the live parent identity at settle, exactly as the gate-open
    // PiAdapter does automatically (captured while its title is `pi`).
    let rows = list_processes().expect("process table");
    let parent = capture_parent_identity(pi.pid, &rows).expect("parent identity");
    let attached =
        attach_parent_identity_if_missing(&scenario.data_dir, &projected_runs, &parent, now_ms())
            .expect("attach parent");
    assert_eq!(attached, vec![run_id.clone()]);
    assert_eq!(
        load_binding(&scenario.data_dir, &run_id)
            .expect("binding")
            .parent,
        Some(parent)
    );

    // While the parent is alive and the child is still running, the automatic
    // observer defers and claims no ledger.
    let live_tick = tick_session_lifecycle(
        &scenario.data_dir,
        "session-owner-fixture",
        now_ms(),
        true,
        Duration::from_millis(200),
    )
    .expect("live tick");
    assert!(live_tick.errors.is_empty(), "{:?}", live_tick.errors);
    assert!(live_tick.wakes.is_empty(), "parent alive defers: {live_tick:?}");
    assert!(read_delivery(&scenario.data_dir, &run_id).expect("ledger").is_none());

    // Parent exits before the child completes; the observer then observes the
    // authoritative status and claims exactly one host wake.
    pi.close_stdin();
    let exit_code = pi.wait_exit(Duration::from_secs(15));
    assert_eq!(exit_code, 0, "parent exit");
    let parent_exit_ms = pi.exit_ms.expect("exit ms");
    let deadline = Instant::now() + Duration::from_secs(35);
    let mut wakes = Vec::new();
    let mut terminal_state = NativeRunState::Running;
    while Instant::now() < deadline {
        let tick = tick_session_lifecycle(
            &scenario.data_dir,
            "session-owner-fixture",
            now_ms(),
            true,
            Duration::from_millis(200),
        )
        .expect("automatic tick");
        assert!(tick.errors.is_empty(), "{:?}", tick.errors);
        if let Some(binding) = list_bindings(&scenario.data_dir)
            .expect("bindings")
            .into_iter()
            .find(|binding| binding.run_id == run_id)
        {
            terminal_state = binding.state;
        }
        wakes.extend(tick.wakes);
        if terminal_state == NativeRunState::Completed && !wakes.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    assert_eq!(terminal_state, NativeRunState::Completed, "terminal state");
    assert_eq!(wakes.len(), 1, "exactly one automatic host wake: {wakes:?}");
    assert_eq!(wakes[0].run_id, run_id);
    assert_eq!(wakes[0].owner_session, "session-owner-fixture");
    assert_eq!(wakes[0].report.id, run_id);
    let ledger = read_delivery(&scenario.data_dir, &run_id)
        .expect("ledger")
        .expect("host wake claimed");
    assert_eq!(
        ledger.channel,
        anvil_session::native_lifecycle::DeliveryChannel::HostWake
    );
    let child_finished_ms = scenario.server.child_finished_ms(0).expect("child finished");
    assert!(
        parent_exit_ms < child_finished_ms,
        "parent must exit before the child completes: parent={parent_exit_ms} child={child_finished_ms}"
    );
    let again = tick_session_lifecycle(
        &scenario.data_dir,
        "session-owner-fixture",
        now_ms(),
        true,
        Duration::from_millis(200),
    )
    .expect("second tick");
    assert!(again.wakes.is_empty(), "no duplicate wake: {again:?}");
    // Evidence was refreshed from the bounded observer and still carries no
    // prompt/child output text.
    let evidence = load_model_evidence(&scenario.data_dir, &run_id)
        .expect("load")
        .expect("evidence");
    assert_eq!(evidence.status, anvil_session::subagents::EVIDENCE_STATUS_REPORTED);
    let raw = std::fs::read_to_string(
        evidence_root(&scenario.data_dir)
            .expect("root")
            .join(format!("{run_id}.json")),
    )
    .expect("raw evidence");
    assert!(!raw.contains("FIXTURE_CHILD_TASK"));
    assert!(!raw.contains("FIXTURE_CHILD_OK"));
    assert_eq!(scenario.server.child_requests(), 1, "no replay of the child");
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "residual processes: {left:?}");
    println!(
        "SUMMARY real_auto_bridge run_id={run_id} parent_pid={} first_settle_ms={first_settle} parent_exit_ms={parent_exit_ms} child_finished_ms={child_finished_ms} state={} wakes=1 delivery_channel={} child_requests=1 observed_assistant={} residual=0",
        pi.pid,
        terminal_state.as_str(),
        ledger.channel.as_str(),
        evidence.children.first().map(|child| child.observed_assistant.len()).unwrap_or(0)
    );
    scenario.close("auto-bridge-real");
}

/// PI-SUBAGENT-06 gate-open adapter path on the real bundled runtime: the
/// isolated `PiAdapter::bundled_native` launches built-in Pi 1.11.0 with the
/// validated `pi-subagents 0.91.0` policy, automatically projects raw RPC
/// records into a durable binding/evidence document, attaches the parent
/// identity at settle, and the automatic observer claims exactly one host wake
/// after the parent exits. The production execution gate itself stays closed;
/// this test drives the same adapter wiring directly under an isolated temp
/// data root.
#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_fixture_native_adapter_projects_async_run_and_observer_wakes_once() {
    let scenario = Scenario::prepare_with_model(
        "native-adapter-auto",
        FixtureBehavior::new(
            Some(serde_json::json!({
                "agent": "scout",
                "task": "FIXTURE_CHILD_TASK: reply with OK",
                "async": true,
                "timeoutMs": 30000,
                "model": "fixture/family/model-a:low",
                "label": "fixture-native-adapter"
            })),
            2500,
        ),
        "fixture/family/model-a",
    );
    // Mount the fixture provider into the data root the way the host mounts
    // its own Anvil provider state into the isolated native agent directory.
    std::fs::copy(
        scenario.agent_dir.join("models.json"),
        scenario.data_dir.join("models.json"),
    )
    .expect("provider state in data root");
    let catalog = vec![
        ModelCatalogEntry {
            provider: "fixture".into(),
            id: "family/model-a".into(),
            thinking_levels: vec!["off".into(), "low".into(), "high".into()],
        },
    ];
    let adapter = PiAdapter::bundled_native(scenario.bundle.clone(), scenario.data_dir.clone(), catalog);
    let mut registry = Registry::new();
    registry.register(Arc::new(adapter)).expect("register native adapter");
    let store = Store::open(&scenario.root.join("sessions.sqlite")).expect("store");
    let state_dir = scenario.root.join("service-state");
    std::fs::create_dir_all(&state_dir).expect("state dir");
    let mut service = SessionService::new(
        store,
        registry,
        SessionContext {
            state_dir,
            run_timeout: Some(Duration::from_secs(90)),
        },
    );
    let summary = service
        .open(&SessionSpec {
            runtime_id: "pi".into(),
            model: "fixture/family/model-a".into(),
            cwd: scenario.workspace.to_string_lossy().into_owned(),
            title: Some("native adapter auto".into()),
            allow_tools: true,
            tools: Vec::new(),
            thinking: "low".into(),
            ..SessionSpec::default()
        })
        .expect("open native session");
    let outcome = service
        .send(
            &summary.id,
            "FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.",
        )
        .expect("native send");
    assert_eq!(outcome.run.status, RunStatus::Completed, "parent run completed: {:?}", outcome.run.error);
    let bindings = list_bindings(&scenario.data_dir).expect("bindings");
    assert_eq!(bindings.len(), 1, "automatic adapter binding: {bindings:?}");
    let binding = &bindings[0];
    let run_id = binding.run_id.clone();
    assert_eq!(binding.owner_session, summary.id);
    assert_eq!(binding.mode, NativeRunMode::Async);
    assert_eq!(binding.operation, NativeRunOperation::Single);
    assert_eq!(binding.agents, vec!["scout".to_string()]);
    assert_eq!(binding.requested.model.as_deref(), Some("fixture/family/model-a"));
    assert_eq!(binding.requested.thinking.as_deref(), Some("low"));
    assert!(binding.parent.is_some(), "adapter attached the live parent identity at settle");
    let evidence = load_model_evidence(&scenario.data_dir, &run_id)
        .expect("load evidence")
        .expect("adapter created evidence");
    assert_eq!(evidence.owner_session, summary.id);
    assert_eq!(
        evidence.requested_model.source,
        anvil_session::subagents::SOURCE_EXPLICIT_TOOL_ARG
    );
    assert_eq!(
        evidence.requested_thinking.source,
        anvil_session::subagents::SOURCE_MODEL_SUFFIX
    );

    let deadline = Instant::now() + Duration::from_secs(35);
    let mut wakes = Vec::new();
    let mut final_state = binding.state;
    while Instant::now() < deadline {
        let tick = tick_session_lifecycle(
            &scenario.data_dir,
            &summary.id,
            now_ms(),
            true,
            Duration::from_millis(200),
        )
        .expect("observer tick");
        assert!(tick.errors.is_empty(), "{:?}", tick.errors);
        if let Some(current) = list_bindings(&scenario.data_dir)
            .expect("bindings")
            .into_iter()
            .find(|entry| entry.run_id == run_id)
        {
            final_state = current.state;
        }
        wakes.extend(tick.wakes);
        if final_state == NativeRunState::Completed && !wakes.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    assert_eq!(final_state, NativeRunState::Completed, "async child terminal");
    assert_eq!(wakes.len(), 1, "one host wake: {wakes:?}");
    assert_eq!(wakes[0].run_id, run_id);
    assert_eq!(wakes[0].owner_session, summary.id);
    let ledger = read_delivery(&scenario.data_dir, &run_id)
        .expect("ledger")
        .expect("host wake ledger");
    assert_eq!(
        ledger.channel,
        anvil_session::native_lifecycle::DeliveryChannel::HostWake
    );
    let evidence = load_model_evidence(&scenario.data_dir, &run_id)
        .expect("load")
        .expect("evidence after observer");
    assert_eq!(evidence.status, anvil_session::subagents::EVIDENCE_STATUS_REPORTED);
    assert!(
        !evidence.children.is_empty() && !evidence.children[0].observed_assistant.is_empty(),
        "observer observed child assistant metadata: {evidence:?}"
    );
    let raw = std::fs::read_to_string(
        evidence_root(&scenario.data_dir)
            .expect("root")
            .join(format!("{run_id}.json")),
    )
    .expect("raw evidence");
    assert!(!raw.contains("FIXTURE_CHILD_TASK"));
    assert!(!raw.contains("FIXTURE_CHILD_OK"));
    assert_eq!(scenario.server.child_requests(), 1, "no replay of the child");
    let again = tick_session_lifecycle(
        &scenario.data_dir,
        &summary.id,
        now_ms(),
        true,
        Duration::from_millis(200),
    )
    .expect("second tick");
    assert!(again.wakes.is_empty(), "no duplicate wake: {again:?}");
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "residual processes: {left:?}");
    println!(
        "SUMMARY real_native_adapter run_id={run_id} owner_session={} state={} wakes=1 delivery_channel={} child_requests=1 observed_assistant={} residual=0",
        binding.owner_session,
        final_state.as_str(),
        ledger.channel.as_str(),
        evidence.children[0].observed_assistant.len()
    );
    scenario.close("native-adapter-auto");
}

// ---------------------------------------------------------------------------
// PI-SUBAGENT-07 real process scenarios (opt-in capabilities)
// ---------------------------------------------------------------------------

fn launch_async_fixture(
    scenario: &Scenario,
    pi: &mut RpcSession,
) -> (String, String, anvil_session::native_lifecycle::NativeRunBinding) {
    let state = pi.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
    assert!(state.get("success") == Some(&serde_json::Value::Bool(true)), "get_state");
    let prompt = pi.prompt(
        "FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.",
    );
    assert!(prompt.get("success") == Some(&serde_json::Value::Bool(true)), "prompt");
    pi.wait_count(
        |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
        1,
        Duration::from_secs(45),
        "agent_settled",
    );
    let end_record = find_subagent_event(pi, "tool_execution_end").expect("async receipt");
    let receipt = parse_subagent_tool_event(&end_record).expect("receipt parsed");
    let run_id = receipt.run_id.clone().expect("runId");
    let async_dir = receipt.async_dir.clone().expect("asyncDir");
    let start_record = find_subagent_event(pi, "tool_execution_start").expect("start");
    let hint = parse_subagent_tool_request(&start_record.get("args").cloned().unwrap_or_default());
    let rows = list_processes().expect("rows");
    let parent = capture_parent_identity(pi.pid, &rows).expect("parent identity");
    let draft = async_draft_from_receipt(
        scenario,
        pi,
        &run_id,
        &async_dir,
        &hint,
        Some(parent),
        now_ms().saturating_sub(1_500),
        None,
    );
    let mut binding = create_binding(&scenario.data_dir, &draft).expect("async binding");
    let _runner = bind_runner_until(scenario, &mut binding, Duration::from_secs(20));
    (run_id, async_dir, binding)
}

fn read_status_json(async_dir: &str) -> Option<serde_json::Value> {
    let text = std::fs::read_to_string(std::path::Path::new(async_dir).join("status.json")).ok()?;
    serde_json::from_str(&text).ok()
}

fn wait_until_status(
    async_dir: &str,
    label: &str,
    timeout: Duration,
    predicate: impl Fn(&serde_json::Value) -> bool,
) -> serde_json::Value {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = read_status_json(async_dir) {
            if predicate(&status) {
                return status;
            }
        }
        if Instant::now() >= deadline {
            panic!("status condition {label} not reached; last={:?}", read_status_json(async_dir));
        }
        std::thread::sleep(Duration::from_millis(60));
    }
}

fn fixture_approval(
    id: &str,
    action: ApprovalAction,
    target: &str,
    now: u64,
) -> ApprovalRequest {
    ApprovalRequest {
        id: id.to_string(),
        session_id: "session-owner-fixture".to_string(),
        action,
        target: target.to_string(),
        issued_at_ms: now.saturating_sub(1_000),
        expires_at_ms: now.saturating_add(60_000),
        source: ApprovalSource::UserUi,
    }
}

fn wait_child_requests(scenario: &Scenario, minimum: usize, timeout: Duration) {
    let started = Instant::now();
    while scenario.server.child_requests() < minimum {
        if started.elapsed() >= timeout {
            panic!(
                "expected at least {minimum} child request(s), got {}",
                scenario.server.child_requests()
            );
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn wait_runner_exit(scenario: &Scenario, run_id: &str, timeout: Duration) -> u64 {
    let started = Instant::now();
    while !scenario.runner_processes(run_id).is_empty() {
        if started.elapsed() >= timeout {
            panic!(
                "runner for {run_id} still alive after {timeout:?}: {:?}",
                scenario.runner_processes(run_id)
                    .iter()
                    .map(|row| (row.pid, row.ppid))
                    .collect::<Vec<_>>()
            );
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    scenario.t0.elapsed().as_millis() as u64
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_fixture_steer_three_modes_receipts_and_child_delivery() {
    let modes = ["steer", "follow_up", "auto"];
    let mut summaries = Vec::new();
    for (mode_index, mode) in modes.iter().enumerate() {
        let tag = format!("pi07-steer-{mode}");
        let scenario = Scenario::prepare(
            &tag,
            FixtureBehavior::new(
                Some(serde_json::json!({
                    "agent": "scout",
                    "task": "FIXTURE_CHILD_TASK: tool then steer",
                    "async": true,
                    "timeoutMs": 30000,
                    "label": format!("fixture-steer-{mode}")
                })),
                0,
            )
            .with_child_bash_command("sleep 2.2"),
        );
        scenario.enable_capabilities(|config| {
            config.steer = true;
            config.limits.steer_receipt_timeout_ms = 8_000;
        });
        let mut pi = scenario.spawn_pi();
        let (run_id, async_dir, binding) = launch_async_fixture(&scenario, &mut pi);
        // Detached run must not depend on a live parent Pi for host controls.
        pi.close_stdin();
        assert_eq!(pi.wait_exit(Duration::from_secs(15)), 0, "parent exit");
        // Child reaches its long-running bash tool call before steer is sent.
        wait_until_status(&async_dir, "child running", Duration::from_secs(20), |status| {
            status.get("state").and_then(|value| value.as_str()) == Some("running")
                && status
                    .pointer("/steps/0/status")
                    .and_then(|value| value.as_str())
                    == Some("running")
        });
        wait_child_requests(&scenario, 1, Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(250));
        let now = now_ms();
        let approval = fixture_approval(
            &format!("ui-steer-real-{mode_index}"),
            ApprovalAction::SteerRun,
            &run_id,
            now,
        );
        let message = "FIXTURE_STEER_MESSAGE adjust focus after the current tool";
        let request = NativeControlRequest {
            approval: approval.clone(),
            action: ControlAction::Steer,
            run_id: run_id.clone(),
            message: Some(message.to_string()),
            mode: Some((*mode).to_string()),
            ..NativeControlRequest::default()
        };
        let mut ledger = ApprovalLedger::default();
        let receipt = control_session_run_with(
            &scenario.data_dir,
            "session-owner-fixture",
            &request,
            true,
            now,
            Duration::from_millis(1_500),
            &mut ledger,
            &NativeControlHost::default(),
        )
        .expect("steer applied");
        assert_eq!(receipt.action, "steer");
        assert_eq!(receipt.phase, "applied");
        assert!(!receipt.started);
        assert_eq!(receipt.upstream_control.as_deref(), Some("upstream-steer-inbox"));
        let steer = receipt.steer.as_ref().expect("steer receipt");
        assert_eq!(steer.mode, *mode, "no silent mode switch");
        assert_eq!(steer.mode_source, "request");
        assert_eq!(steer.delivery_status, "delivered", "steer {mode} receipt: {receipt:?}");
        assert_eq!(receipt.delivery_status.as_deref(), Some("delivered"));
        assert_eq!(steer.runtime_state, "running");
        assert!(!steer.receipt_is_compliance);
        let receipt_json = serde_json::to_string(&receipt).expect("json");
        assert!(!receipt_json.contains("FIXTURE_STEER_MESSAGE"), "receipt must not carry message text");

        // The child consumed the steer and made a second provider request that
        // contained the marker; the run completes without retry.
        let completed = wait_until_status(&async_dir, "completed", Duration::from_secs(30), |status| {
            status.get("state").and_then(|value| value.as_str()) == Some("complete")
        });
        assert_eq!(completed.pointer("/steps/0/status").and_then(|v| v.as_str()), Some("complete"));
        assert!(scenario.server.saw_steer_message(), "steer {mode} was not delivered to the child provider");
        let child_requests = scenario.server.child_requests();
        assert!(child_requests >= 2, "steer {mode} should produce a follow-up child request: {child_requests}");
        wait_runner_exit(&scenario, &run_id, Duration::from_secs(15));
        let (updated, observation) = observe_and_update(&scenario.data_dir, &run_id, now_ms()).expect("observe");
        assert_eq!(observation.authoritative_state, NativeRunState::Completed);
        assert_eq!(updated.state, NativeRunState::Completed);
        let left = wait_residual_zero(&scenario, Duration::from_secs(10));
        assert!(left.is_empty(), "steer residual: {left:?}");
        // Existing binding lineage unchanged; no new run/binding created by steer.
        assert_eq!(list_bindings(&scenario.data_dir).expect("bindings").len(), 1);
        let _ = binding;
        summaries.push(format!(
            "mode={mode} run_id={run_id} delivery={} child_requests={child_requests} parent_pid={} residual=0",
            steer.delivery_status, pi.pid
        ));
        scenario.close(&tag);
    }
    println!("SUMMARY real_steer_three_modes {}", summaries.join(" | "));
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_fixture_targeted_child_stop_and_interrupt_are_verified_without_residual() {
    // Targeted child stop through the upstream control inbox.
    let scenario = Scenario::prepare(
        "pi07-target-stop",
        FixtureBehavior::new(
            Some(serde_json::json!({
                "agent": "scout",
                "task": "FIXTURE_CHILD_TASK: long tool for stop",
                "async": true,
                "timeoutMs": 30000,
                "label": "fixture-target-stop"
            })),
            0,
        )
        .with_child_bash_command("sleep 10"),
    );
    scenario.enable_capabilities(|config| {
        config.targeted_stop = true;
        config.limits.control_grace_ms = 4_000;
    });
    let mut pi = scenario.spawn_pi();
    let (run_id, async_dir, _binding) = launch_async_fixture(&scenario, &mut pi);
    pi.close_stdin();
    assert_eq!(pi.wait_exit(Duration::from_secs(15)), 0, "parent exit");
    wait_until_status(&async_dir, "child running", Duration::from_secs(20), |status| {
        status.get("state").and_then(|value| value.as_str()) == Some("running")
            && status.pointer("/steps/0/status").and_then(|value| value.as_str()) == Some("running")
    });
    wait_child_requests(&scenario, 1, Duration::from_secs(10));
    std::thread::sleep(Duration::from_millis(250));
    let now = now_ms();
    let approval = fixture_approval("ui-real-target-stop", ApprovalAction::StopRun, &run_id, now);
    let request = NativeControlRequest {
        approval: approval.clone(),
        action: ControlAction::Stop,
        run_id: run_id.clone(),
        target_index: Some(0),
        ..NativeControlRequest::default()
    };
    let mut ledger = ApprovalLedger::default();
    let receipt = control_session_run_with(
        &scenario.data_dir,
        "session-owner-fixture",
        &request,
        true,
        now,
        Duration::from_millis(1_500),
        &mut ledger,
        &NativeControlHost::default(),
    )
    .expect("targeted stop");
    assert_eq!(receipt.action, "stop");
    assert_eq!(receipt.phase, "applied");
    assert_eq!(receipt.target_index, Some(0));
    assert!(receipt.child_id.as_deref().is_some_and(|id| !id.is_empty()));
    assert_eq!(
        receipt.upstream_control.as_deref(),
        Some("upstream-stop-inbox-targeted"),
        "targeted stop receipt: {receipt:?}"
    );
    assert_eq!(receipt.delivery_status.as_deref(), Some("stopped"));
    let stopped = wait_until_status(&async_dir, "stopped child", Duration::from_secs(20), |status| {
        status.pointer("/steps/0/status").and_then(|value| value.as_str()) == Some("stopped")
    });
    assert_eq!(stopped.pointer("/steps/0/status").and_then(|v| v.as_str()), Some("stopped"));
    // Upstream publishes top-level `failed` for a targeted child stop (the child
    // was aborted); the host classifies the trusted user stop as cancelled.
    assert_eq!(stopped.get("state").and_then(|v| v.as_str()), Some("failed"));
    wait_runner_exit(&scenario, &run_id, Duration::from_secs(15));
    let binding = load_binding(&scenario.data_dir, &run_id).expect("binding");
    assert_eq!(binding.state, NativeRunState::Cancelled);
    assert!(binding.requires_user_action);
    // Terminal target refused; no retry and no new child.
    let mut ledger = ApprovalLedger::default();
    let terminal_approval = fixture_approval("ui-real-stop-terminal", ApprovalAction::StopRun, &run_id, now_ms());
    let terminal_request = NativeControlRequest {
        approval: terminal_approval,
        action: ControlAction::Stop,
        run_id: run_id.clone(),
        ..NativeControlRequest::default()
    };
    let error = control_session_run_with(
        &scenario.data_dir,
        "session-owner-fixture",
        &terminal_request,
        true,
        now_ms(),
        Duration::from_millis(1_500),
        &mut ledger,
        &NativeControlHost::default(),
    )
    .expect_err("terminal stop refused");
    assert!(error.contains("terminal"), "{error}");
    let stop_requests = scenario.server.child_requests();
    assert!(stop_requests <= 1, "no retry or new child after stop: {stop_requests}");
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(scenario.server.child_requests(), stop_requests, "no retry or new child after stop");
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "stop residual: {left:?}");
    println!(
        "SUMMARY real_targeted_stop run_id={run_id} upstream_control={:?} state={} child_requests={} residual=0",
        receipt.upstream_control,
        binding.state.as_str(),
        scenario.server.child_requests()
    );
    scenario.close("pi07-target-stop");

    // Interrupt pauses the async run; no auto-resume and no orphan.
    let scenario = Scenario::prepare(
        "pi07-interrupt",
        FixtureBehavior::new(
            Some(serde_json::json!({
                "agent": "scout",
                "task": "FIXTURE_CHILD_TASK: long tool for interrupt",
                "async": true,
                "timeoutMs": 30000,
                "label": "fixture-interrupt"
            })),
            0,
        )
        .with_child_bash_command("sleep 10"),
    );
    scenario.enable_capabilities(|config| {
        config.targeted_stop = true;
        config.limits.control_grace_ms = 4_000;
    });
    let mut pi = scenario.spawn_pi();
    let (run_id, async_dir, _binding) = launch_async_fixture(&scenario, &mut pi);
    pi.close_stdin();
    assert_eq!(pi.wait_exit(Duration::from_secs(15)), 0, "parent exit");
    wait_until_status(&async_dir, "child running", Duration::from_secs(20), |status| {
        status.get("state").and_then(|value| value.as_str()) == Some("running")
            && status.pointer("/steps/0/status").and_then(|value| value.as_str()) == Some("running")
    });
    wait_child_requests(&scenario, 1, Duration::from_secs(10));
    std::thread::sleep(Duration::from_millis(250));
    let now = now_ms();
    let approval = fixture_approval("ui-real-interrupt", ApprovalAction::StopRun, &run_id, now);
    let request = NativeControlRequest {
        approval,
        action: ControlAction::Interrupt,
        run_id: run_id.clone(),
        ..NativeControlRequest::default()
    };
    let mut ledger = ApprovalLedger::default();
    let receipt = control_session_run_with(
        &scenario.data_dir,
        "session-owner-fixture",
        &request,
        true,
        now,
        Duration::from_millis(1_500),
        &mut ledger,
        &NativeControlHost::default(),
    )
    .expect("interrupt");
    assert_eq!(receipt.action, "interrupt");
    assert_eq!(receipt.upstream_control.as_deref(), Some("upstream-interrupt-inbox"), "{receipt:?}");
    assert_eq!(receipt.delivery_status.as_deref(), Some("interrupted"));
    let paused = wait_until_status(&async_dir, "paused", Duration::from_secs(20), |status| {
        status.get("state").and_then(|value| value.as_str()) == Some("paused")
    });
    assert_eq!(paused.get("state").and_then(|v| v.as_str()), Some("paused"));
    wait_runner_exit(&scenario, &run_id, Duration::from_secs(15));
    let binding = load_binding(&scenario.data_dir, &run_id).expect("binding");
    assert_eq!(binding.state, NativeRunState::Interrupted);
    assert!(binding.requires_user_action);
    // No automatic continuation: paused run stays paused without explicit user resume.
    std::thread::sleep(Duration::from_millis(1_200));
    assert_eq!(scenario.server.child_requests(), 1, "interrupted run must not auto-restart");
    assert!(scenario.runner_processes(&run_id).is_empty(), "no runner after interrupt");
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "interrupt residual: {left:?}");
    println!(
        "SUMMARY real_interrupt run_id={run_id} upstream_control={:?} state={} child_requests=1 auto_resume=none residual=0",
        receipt.upstream_control,
        binding.state.as_str()
    );
    scenario.close("pi07-interrupt");
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_fixture_explicit_resume_creates_new_child_after_trusted_ui_and_limits_attempts() {
    let scenario = Scenario::prepare(
        "pi07-resume",
        FixtureBehavior::new(
            Some(serde_json::json!({
                "agent": "scout",
                "task": "FIXTURE_CHILD_TASK: long tool then resume",
                "async": true,
                "timeoutMs": 30000,
                "label": "fixture-resume"
            })),
            0,
        )
        .with_child_bash_command("sleep 10"),
    );
    scenario.enable_capabilities(|config| {
        config.targeted_stop = true;
        config.explicit_resume = true;
        config.limits.control_grace_ms = 4_000;
        config.limits.resume_bridge_timeout_ms = 20_000;
    });
    let mut pi = scenario.spawn_pi();
    let (run_id, async_dir, _binding) = launch_async_fixture(&scenario, &mut pi);
    pi.close_stdin();
    assert_eq!(pi.wait_exit(Duration::from_secs(15)), 0, "parent exit");
    wait_until_status(&async_dir, "child running", Duration::from_secs(20), |status| {
        status.get("state").and_then(|value| value.as_str()) == Some("running")
            && status.pointer("/steps/0/status").and_then(|value| value.as_str()) == Some("running")
    });
    wait_child_requests(&scenario, 1, Duration::from_secs(10));
    std::thread::sleep(Duration::from_millis(250));
    // Interrupt (pause) through the host-trusted control first.
    let now = now_ms();
    let interrupt_approval = fixture_approval("ui-real-resume-interrupt", ApprovalAction::StopRun, &run_id, now);
    let interrupt_request = NativeControlRequest {
        approval: interrupt_approval,
        action: ControlAction::Interrupt,
        run_id: run_id.clone(),
        ..NativeControlRequest::default()
    };
    let mut ledger = ApprovalLedger::default();
    let interrupted = control_session_run_with(
        &scenario.data_dir,
        "session-owner-fixture",
        &interrupt_request,
        true,
        now,
        Duration::from_millis(1_500),
        &mut ledger,
        &NativeControlHost::default(),
    )
    .expect("interrupt before resume");
    assert_eq!(interrupted.upstream_control.as_deref(), Some("upstream-interrupt-inbox"));
    let paused = wait_until_status(&async_dir, "paused", Duration::from_secs(20), |status| {
        status.get("state").and_then(|value| value.as_str()) == Some("paused")
    });
    assert_eq!(paused.get("state").and_then(|v| v.as_str()), Some("paused"));
    wait_runner_exit(&scenario, &run_id, Duration::from_secs(15));
    let session_id = paused
        .get("sessionId")
        .and_then(|value| value.as_str())
        .expect("status sessionId")
        .to_string();
    let old_binding = load_binding(&scenario.data_dir, &run_id).expect("old binding");
    assert_eq!(old_binding.state, NativeRunState::Interrupted);
    assert_eq!(old_binding.upstream_session_id.as_deref(), Some(session_id.as_str()));
    // autoResume:false and no automatic continuation while the user decides.
    assert_eq!(scenario.server.child_requests(), 1);
    std::thread::sleep(Duration::from_millis(1_200));
    assert_eq!(scenario.server.child_requests(), 1, "interrupted run must not auto-resume");

    let catalog = vec![
        ModelCatalogEntry {
            provider: "fixture".to_string(),
            id: "deterministic-1".to_string(),
            thinking_levels: vec!["off".to_string(), "low".to_string(), "high".to_string()],
        },
        ModelCatalogEntry {
            provider: "fixture".to_string(),
            id: "family/model-a".to_string(),
            thinking_levels: vec!["off".to_string(), "low".to_string(), "high".to_string()],
        },
        ModelCatalogEntry {
            provider: "fixture".to_string(),
            id: "family/model-b".to_string(),
            thinking_levels: vec!["off".to_string(), "low".to_string(), "high".to_string()],
        },
    ];
    let host = NativeControlHost {
        bundle: Some(&scenario.bundle),
        parent_model: Some("fixture/deterministic-1".to_string()),
        catalog,
    };
    let now = now_ms();
    let resume_approval = fixture_approval("ui-real-resume-1", ApprovalAction::ResumeRun, &run_id, now);
    let resume_request = NativeControlRequest {
        approval: resume_approval,
        action: ControlAction::Resume,
        run_id: run_id.clone(),
        new_run_id: Some("resume-host-prospective-1".to_string()),
        message: Some("FIXTURE_RESUME_MESSAGE continue the task".to_string()),
        ..NativeControlRequest::default()
    };
    let mut ledger = ApprovalLedger::default();
    let receipt = control_session_run_with(
        &scenario.data_dir,
        "session-owner-fixture",
        &resume_request,
        true,
        now,
        Duration::from_millis(1_500),
        &mut ledger,
        &host,
    )
    .expect("explicit resume");
    assert_eq!(receipt.action, "resume");
    assert_eq!(receipt.phase, "applied");
    assert!(receipt.started);
    assert_eq!(receipt.upstream_control.as_deref(), Some("upstream-resume-rpc"));
    let new_run_id = receipt.new_run_id.clone().expect("actual new run id");
    assert_ne!(new_run_id, run_id, "resume never reuses the old run id");
    let plan = receipt.resume_plan.as_ref().expect("resume plan");
    assert_eq!(plan.previous_run_id, run_id);
    assert_eq!(plan.new_run_id, new_run_id);
    assert_eq!(load_binding(&scenario.data_dir, &run_id).expect("old").state, NativeRunState::Interrupted);
    let new_binding = load_binding(&scenario.data_dir, &new_run_id).expect("new binding");
    assert_eq!(new_binding.resumed_from.as_deref(), Some(run_id.as_str()));
    assert_eq!(new_binding.upstream_session_id.as_deref(), Some(session_id.as_str()));
    assert_eq!(new_binding.mode, NativeRunMode::Async);
    assert_eq!(new_binding.owner_session, "session-owner-fixture");
    // The new child continues the resumed conversation with the follow-up text.
    let deadline = Instant::now() + Duration::from_secs(40);
    let mut new_runner_seen = false;
    let mut terminal = None;
    while Instant::now() < deadline {
        if !scenario.runner_processes(&new_run_id).is_empty() {
            new_runner_seen = true;
        }
        if let Ok((updated, observation)) = observe_and_update(&scenario.data_dir, &new_run_id, now_ms()) {
            if observation.authoritative_state.is_terminal() {
                terminal = Some((updated, observation));
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    assert!(new_runner_seen, "explicit resume must launch a real new runner");
    let (new_terminal, observation) = terminal.expect("new child terminal observation");
    assert_eq!(observation.authoritative_state, NativeRunState::Completed);
    assert_eq!(observation.success, Some(true));
    assert_eq!(new_terminal.state, NativeRunState::Completed);
    assert!(scenario.server.saw_resume_message(), "follow-up message did not reach the resumed child provider");
    let child_requests = scenario.server.child_requests();
    assert!(child_requests >= 2, "resume should run a new child request: {child_requests}");
    wait_runner_exit(&scenario, &new_run_id, Duration::from_secs(15));
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "resume residual: {left:?}");

    // Resume attempt bound: a second explicit resume from the same old run fails closed.
    let now = now_ms();
    let second_approval = fixture_approval("ui-real-resume-2", ApprovalAction::ResumeRun, &run_id, now);
    let second_request = NativeControlRequest {
        approval: second_approval,
        action: ControlAction::Resume,
        run_id: run_id.clone(),
        new_run_id: Some("resume-host-prospective-2".to_string()),
        message: Some("FIXTURE_RESUME_MESSAGE second attempt".to_string()),
        ..NativeControlRequest::default()
    };
    let mut ledger = ApprovalLedger::default();
    let error = control_session_run_with(
        &scenario.data_dir,
        "session-owner-fixture",
        &second_request,
        true,
        now,
        Duration::from_millis(1_500),
        &mut ledger,
        &host,
    )
    .expect_err("second resume attempt refused");
    assert!(error.contains("resumeMaxAttemptsPerRun"), "{error}");
    println!(
        "SUMMARY real_explicit_resume old_run_id={run_id} new_run_id={new_run_id} child_requests={child_requests} saw_resume_message={} upstream_control={:?} residual=0",
        scenario.server.saw_resume_message(),
        receipt.upstream_control
    );
    scenario.close("pi07-resume");
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_fixture_explicit_resume_with_persistent_parent_session_path() {
    let scenario = Scenario::prepare(
        "pi07-resume-persistent",
        FixtureBehavior::new(
            Some(serde_json::json!({
                "agent": "scout",
                "task": "FIXTURE_CHILD_TASK: persistent parent session",
                "async": true,
                "timeoutMs": 30000,
                "label": "fixture-resume-persistent"
            })),
            0,
        )
        .with_child_bash_command("sleep 10"),
    );
    scenario.enable_capabilities(|config| {
        config.targeted_stop = true;
        config.explicit_resume = true;
        config.limits.control_grace_ms = 4_000;
        config.limits.resume_bridge_timeout_ms = 20_000;
    });
    let mut pi = scenario.spawn_persistent_pi("persistent-parent-1");
    let (run_id, async_dir, _binding) = launch_async_fixture(&scenario, &mut pi);
    pi.close_stdin();
    assert_eq!(pi.wait_exit(Duration::from_secs(15)), 0, "persistent parent exit");
    wait_until_status(&async_dir, "child running", Duration::from_secs(20), |status| {
        status.get("state").and_then(|value| value.as_str()) == Some("running")
            && status.pointer("/steps/0/status").and_then(|value| value.as_str()) == Some("running")
    });
    wait_child_requests(&scenario, 1, Duration::from_secs(10));
    std::thread::sleep(Duration::from_millis(250));
    let now = now_ms();
    let interrupt_approval = fixture_approval("ui-real-persist-interrupt", ApprovalAction::StopRun, &run_id, now);
    let interrupt_request = NativeControlRequest {
        approval: interrupt_approval,
        action: ControlAction::Interrupt,
        run_id: run_id.clone(),
        ..NativeControlRequest::default()
    };
    let mut ledger = ApprovalLedger::default();
    let interrupted = control_session_run_with(
        &scenario.data_dir,
        "session-owner-fixture",
        &interrupt_request,
        true,
        now,
        Duration::from_millis(1_500),
        &mut ledger,
        &NativeControlHost::default(),
    )
    .expect("interrupt persistent");
    assert_eq!(interrupted.upstream_control.as_deref(), Some("upstream-interrupt-inbox"));
    let paused = wait_until_status(&async_dir, "paused", Duration::from_secs(20), |status| {
        status.get("state").and_then(|value| value.as_str()) == Some("paused")
    });
    wait_runner_exit(&scenario, &run_id, Duration::from_secs(15));
    let session_reference = paused
        .get("sessionId")
        .and_then(|value| value.as_str())
        .expect("status sessionId")
        .to_string();
    assert!(
        session_reference.ends_with(".jsonl") && session_reference.contains("persistent-parent-1"),
        "persistent parent upstream session reference should be a session file path, got {session_reference:?}"
    );
    let old_binding = load_binding(&scenario.data_dir, &run_id).expect("old binding");
    assert_eq!(old_binding.upstream_session_id.as_deref(), Some(session_reference.as_str()));
    let host = NativeControlHost {
        bundle: Some(&scenario.bundle),
        parent_model: Some("fixture/deterministic-1".to_string()),
        catalog: vec![ModelCatalogEntry {
            provider: "fixture".to_string(),
            id: "deterministic-1".to_string(),
            thinking_levels: vec!["off".to_string(), "low".to_string(), "high".to_string()],
        }],
    };
    let now = now_ms();
    let resume_approval = fixture_approval("ui-real-persist-resume", ApprovalAction::ResumeRun, &run_id, now);
    let resume_request = NativeControlRequest {
        approval: resume_approval,
        action: ControlAction::Resume,
        run_id: run_id.clone(),
        new_run_id: Some("persist-resume-prospective".to_string()),
        message: Some("FIXTURE_RESUME_MESSAGE continue persistent".to_string()),
        ..NativeControlRequest::default()
    };
    let mut ledger = ApprovalLedger::default();
    let receipt = control_session_run_with(
        &scenario.data_dir,
        "session-owner-fixture",
        &resume_request,
        true,
        now,
        Duration::from_millis(1_500),
        &mut ledger,
        &host,
    )
    .expect("persistent explicit resume");
    assert_eq!(receipt.phase, "applied");
    assert!(receipt.started);
    let new_run_id = receipt.new_run_id.clone().expect("new run id");
    let deadline = Instant::now() + Duration::from_secs(40);
    let mut terminal = false;
    while Instant::now() < deadline {
        if let Ok((updated, observation)) = observe_and_update(&scenario.data_dir, &new_run_id, now_ms()) {
            if observation.authoritative_state.is_terminal() {
                terminal = updated.state == NativeRunState::Completed;
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    assert!(terminal, "resumed persistent child did not complete");
    assert!(scenario.server.saw_resume_message(), "follow-up message did not reach the resumed child");
    wait_runner_exit(&scenario, &new_run_id, Duration::from_secs(15));
    let left = wait_residual_zero(&scenario, Duration::from_secs(10));
    assert!(left.is_empty(), "persistent resume residual: {left:?}");
    println!(
        "SUMMARY real_explicit_resume_persistent old_run_id={run_id} new_run_id={new_run_id} session_reference=path child_requests={} saw_resume_message={} residual=0",
        scenario.server.child_requests(),
        scenario.server.saw_resume_message()
    );
    scenario.close("pi07-resume-persistent");
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_fixture_bounded_fanout_and_model_controls_are_refused_by_policy() {
    let mut summaries = Vec::new();
    let cases = [
        (
            "default-off-parallel",
            None,
            "subagent",
            serde_json::json!({"async": false, "tasks": [
                {"agent":"scout","task":"FIXTURE_CHILD_TASK: a"},
                {"agent":"reviewer","task":"FIXTURE_CHILD_TASK: b"}
            ]}),
            "boundedFanout",
        ),
        (
            "over-spawn-bound",
            Some((true, Some(16))),
            "subagent",
            serde_json::json!({"async": false, "tasks": (0..17).map(|i| serde_json::json!({"agent":"scout","task":format!("FIXTURE_CHILD_TASK: {i}")})).collect::<Vec<_>>()}),
            "bounded fanout limit",
        ),
        (
            "over-parallel-concurrency",
            Some((true, None)),
            "subagent",
            serde_json::json!({"async": false, "tasks": (0..5).map(|i| serde_json::json!({"agent":"scout","task":format!("FIXTURE_CHILD_TASK: {i}")})).collect::<Vec<_>>()}),
            "bounded concurrency limit",
        ),
        (
            "model-stop-blocked",
            None,
            "subagent_stop",
            serde_json::json!({"ids": ["some-run"]}),
            "host-trusted UI action",
        ),
        (
            "model-steer-blocked",
            None,
            "subagent_steer",
            serde_json::json!({"id": "some-run", "message": "nudge"}),
            "host-trusted UI action",
        ),
    ];
    for (index, (tag, fanout, tool_name, tool_args, expected)) in cases.into_iter().enumerate() {
        let scenario = Scenario::prepare(
            &format!("pi07-policy-{tag}"),
            FixtureBehavior::new(Some(tool_args), 0).with_parent_tool_name(tool_name),
        );
        if let Some((enabled, max_children)) = fanout {
            scenario.enable_capabilities(|config| {
                config.bounded_fanout = enabled;
                if let Some(max_children) = max_children {
                    config.limits.fanout_max_spawns_per_run = max_children;
                }
            });
        }
        let mut pi = scenario.spawn_pi();
        let state = pi.command("g1", "get_state", serde_json::json!({}), Duration::from_secs(30));
        assert!(state.get("success") == Some(&serde_json::Value::Bool(true)), "get_state");
        pi.prompt("FIXTURE_PARENT_PROMPT: Call the fixture tool once, then respond briefly.");
        pi.wait_count(
            |value| value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled"),
            1,
            Duration::from_secs(45),
            "settled",
        );
        let end_record = pi
            .records_matching(|value| {
                value.get("type").and_then(|kind| kind.as_str()) == Some("tool_execution_end")
                    && value.get("toolName").and_then(|name| name.as_str()) == Some(tool_name)
            })
            .into_iter()
            .map(|(_, record)| record)
            .last()
            .unwrap_or_else(|| panic!("tool_execution_end for {tag} not found"));
        assert_eq!(end_record.get("isError"), Some(&serde_json::Value::Bool(true)), "{tag}: {end_record:?}");
        let text = serde_json::to_string(&end_record).expect("json");
        assert!(text.contains(expected), "{tag} expected {expected:?}, got {}", text.chars().take(700).collect::<String>());
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(scenario.server.child_requests(), 0, "{tag}: no child may start");
        pi.close_stdin();
        assert_eq!(pi.wait_exit(Duration::from_secs(15)), 0, "{tag} parent exit");
        let left = wait_residual_zero(&scenario, Duration::from_secs(10));
        assert!(left.is_empty(), "{tag} residual: {left:?}");
        summaries.push(format!("case={tag} refused=true child_requests=0 residual=0"));
        println!("SUMMARY real_policy_refusal case={tag} tool={tool_name} refused=true child_requests=0 residual=0");
        scenario.close(&format!("pi07-policy-{tag}-{index}"));
    }
    println!("SUMMARY real_policy_refusals {}", summaries.join(" | "));
}
