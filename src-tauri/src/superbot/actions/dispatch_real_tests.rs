//! PI-SUBAGENT-08 real-process boundary tests.
//!
//! Ignored by default: every test requires the staged bundled runtime
//! (`ANVIL_NATIVE_BUNDLE_DIR` pointing at a `bundle-pi` tree with Node 24.16.0,
//! Pi 1.11.0 and pi-subagents 0.91.0). Each scenario uses an isolated temp
//! data root/HOME/TMP/workspace, the host native policy and a deterministic
//! loopback OpenAI-compatible fixture provider. No real model, credential,
//! external Pi, user `~/.pi` or network endpoint is touched.
//!
//! ```text
//! ANVIL_NATIVE_BUNDLE_DIR=/abs/path/to/bundle-final \
//!   cargo test --locked --offline -p anvil --lib \
//!   superbot::actions::dispatch_real_tests -- --ignored --nocapture --test-threads=1
//! ```

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anvil_catalog::Store as CatalogStore;
use anvil_catalog::model::ModelRecord;
use anvil_catalog::runtime::bundled::BundledPi;
use anvil_session::native_lifecycle::{
    list_bindings, list_processes, load_binding, read_delivery, NativeRunMode, NativeRunState,
};
use anvil_session::native_subagents::{roots, write_mode, SubagentRuntimeMode};
use anvil_session::subagents::{
    evidence_root, load_model_evidence, EVIDENCE_STATUS_REPORTED, SOURCE_EXPLICIT_TOOL_ARG,
    SOURCE_MODEL_SUFFIX,
};
use serde_json::{Value, json};

use super::host::{self, External};
use super::pending::ACTION_TTL_MS;
use super::pending;
use crate::session::SessionState;
use crate::superbot::subagent;

struct NoExternal;

impl External for NoExternal {
    fn call_connector(&self, _connector_id: &str, _tool: &str, _params: &Value) -> Value {
        json!({ "ok": false, "error": "test external must not be called" })
    }

    fn push_channel(&self, _channel_id: &str, _peer_key: &str, _text: &str) -> Result<usize, String> {
        Err("test external must not be called".to_string())
    }
}

// ---------------------------------------------------------------------------
// Deterministic loopback provider (metadata only; no prompts/output logged)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct FixtureBehavior {
    /// Exact `subagent` tool arguments returned by the fixture parent model.
    parent_tool_args: Value,
    child_delay_ms: u64,
    child_text: String,
}

impl FixtureBehavior {
    fn new(parent_tool_args: Value, child_delay_ms: u64) -> Self {
        Self {
            parent_tool_args,
            child_delay_ms,
            child_text: "FIXTURE_CHILD_OK".to_string(),
        }
    }
}

#[derive(Debug, Clone)]
struct FixtureRequest {
    kind: &'static str,
    model: Option<String>,
    reasoning_effort: Option<String>,
    tool_names: Vec<String>,
    finished_ms: Option<u64>,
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
        listener.set_nonblocking(true).expect("nonblocking");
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

    fn child_tool_names(&self) -> Vec<String> {
        self.requests
            .lock()
            .expect("requests")
            .iter()
            .find(|request| request.kind == "child")
            .map(|request| request.tool_names.clone())
            .unwrap_or_default()
    }

    fn parent_tool_names(&self) -> Vec<String> {
        self.requests
            .lock()
            .expect("requests")
            .iter()
            .find(|request| request.kind.starts_with("parent"))
            .map(|request| request.tool_names.clone())
            .unwrap_or_default()
    }

    fn child_model(&self) -> Option<String> {
        self.requests
            .lock()
            .expect("requests")
            .iter()
            .find(|request| request.kind == "child")
            .and_then(|request| request.model.clone())
    }

    fn child_reasoning_effort(&self) -> Option<String> {
        self.requests
            .lock()
            .expect("requests")
            .iter()
            .find(|request| request.kind == "child")
            .and_then(|request| request.reasoning_effort.clone())
    }

    fn child_finished_ms(&self) -> Option<u64> {
        self.requests
            .lock()
            .expect("requests")
            .iter()
            .find(|request| request.kind == "child")
            .and_then(|request| request.finished_ms)
    }
}

fn has_tool_result(messages: &[Value]) -> bool {
    messages.iter().any(|message| {
        message.get("role").and_then(Value::as_str) == Some("tool")
            || message
                .get("content")
                .and_then(Value::as_array)
                .map(|parts| {
                    parts.iter().any(|part| {
                        part.get("type").and_then(Value::as_str) == Some("tool_result")
                    })
                })
                .unwrap_or(false)
    })
}

fn tool_names_of(body: &Value) -> Vec<String> {
    let mut names: Vec<String> = body
        .get("tools")
        .and_then(Value::as_array)
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| {
                    tool.get("name")
                        .and_then(Value::as_str)
                        .or_else(|| tool.pointer("/function/name").and_then(Value::as_str))
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

fn sse_response(model: &str, delta: Value, finish: &str) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let mut sse = String::new();
    let mut push = |value: Value| {
        sse.push_str("data: ");
        sse.push_str(&value.to_string());
        sse.push_str("\n\n");
    };
    push(json!({
        "id": "chatcmpl-fixture",
        "object": "chat.completion.chunk",
        "created": now,
        "model": model,
        "choices": [{ "index": 0, "delta": delta, "finish_reason": null }]
    }));
    push(json!({
        "id": "chatcmpl-fixture",
        "object": "chat.completion.chunk",
        "created": now,
        "model": model,
        "choices": [{ "index": 0, "delta": {}, "finish_reason": finish }]
    }));
    push(json!({
        "id": "chatcmpl-fixture",
        "object": "chat.completion.chunk",
        "created": now,
        "model": model,
        "choices": []
    }));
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
    let Ok(body) = serde_json::from_slice::<Value>(&body_bytes) else {
        return;
    };
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let tool_names = tool_names_of(&body);
    let has_subagent = tool_names.iter().any(|name| name == "subagent");
    let kind = if has_subagent {
        if !has_tool_result(&messages) {
            "parent-tool-call"
        } else {
            "parent-text"
        }
    } else {
        "child"
    };
    let child_ordinal = if kind == "child" {
        Some(child_count.fetch_add(1, Ordering::SeqCst))
    } else {
        None
    };
    let index = {
        let mut list = requests.lock().expect("requests");
        list.push(FixtureRequest {
            kind,
            model: body.get("model").and_then(Value::as_str).map(str::to_string),
            reasoning_effort: body
                .get("reasoning_effort")
                .and_then(Value::as_str)
                .map(str::to_string),
            tool_names,
            finished_ms: None,
        });
        list.len() - 1
    };
    if kind == "child" && behavior.child_delay_ms > 0 {
        let deadline = Instant::now() + Duration::from_millis(behavior.child_delay_ms);
        while Instant::now() < deadline {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    let _ = child_ordinal;
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty())
        .unwrap_or("deterministic-1");
    let response = if kind == "parent-tool-call" {
        let arguments = serde_json::to_string(&behavior.parent_tool_args).expect("args json");
        let delta = json!({
            "role": "assistant",
            "tool_calls": [{
                "index": 0,
                "id": "call_fixture_subagent",
                "type": "function",
                "function": { "name": "subagent", "arguments": arguments }
            }]
        });
        let sse = sse_response(model, delta, "tool_calls");
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
            sse.len(),
            sse
        )
    } else {
        let text = if kind == "child" {
            behavior.child_text.clone()
        } else {
            "FIXTURE_PARENT_DONE".to_string()
        };
        let sse = sse_response(
            model,
            json!({ "role": "assistant", "content": text }),
            "stop",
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
// Scenario setup
// ---------------------------------------------------------------------------

fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(".tmp")
        .join("test")
        .join("pi-subagent-08")
        .join(format!("{tag}-{}-{nanos}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("scratch");
    root
}

fn bundle_dir() -> PathBuf {
    PathBuf::from(
        std::env::var("ANVIL_NATIVE_BUNDLE_DIR").expect(
            "set ANVIL_NATIVE_BUNDLE_DIR to a bundle-pi staged tree (bundle-pi --target=... --out=...)",
        ),
    )
}

const REAL_MAGPIE_MODEL: &str = "magpie/auto/deepseek-v4.1-flash";
const REAL_MAGPIE_MODEL_ID: &str = "auto/deepseek-v4.1-flash";
const REAL_BRIEF: &str = "Reply with the single word OK and do not use tools.";

/// Real-model prerequisite check for the local magpie endpoint. Real-model
/// tests must fail (never silently skip) when the endpoint or
/// `deepseek-v4.1-flash` is unavailable. Failure messages carry only status and
/// counts; response bodies, prompts, completions and thinking are never
/// printed or persisted.
fn require_real_magpie_model() {
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], 3425));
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
    let parsed: Value = serde_json::from_str(body).unwrap_or_else(|error| {
        panic!(
            "REAL_MAGPIE_UNAVAILABLE endpoint=http://127.0.0.1:3425/v1 reason=invalid_models_json parse_category={:?} body_bytes={}",
            error.classify(),
            body.len()
        )
    });
    let Some(models) = parsed.get("data").and_then(Value::as_array) else {
        panic!(
            "REAL_MAGPIE_UNAVAILABLE endpoint=http://127.0.0.1:3425/v1 reason=models_data_missing body_bytes={}",
            body.len()
        );
    };
    let target = models
        .iter()
        .find(|model| model.get("id").and_then(Value::as_str) == Some(REAL_MAGPIE_MODEL_ID));
    let Some(target) = target else {
        panic!(
            "REAL_MAGPIE_MODEL_UNAVAILABLE endpoint=http://127.0.0.1:3425/v1 model={REAL_MAGPIE_MODEL_ID} advertised_models={} reason=model_not_advertised; deepseek-v4.1-flash is required and must not be substituted",
            models.len()
        );
    };
    assert!(
        target.get("tool_call").and_then(Value::as_bool) != Some(false),
        "REAL_MAGPIE_MODEL_UNAVAILABLE endpoint=http://127.0.0.1:3425/v1 model={REAL_MAGPIE_MODEL_ID} reason=tool_calls_disabled"
    );
}

fn seed_catalog(catalog: &Path) {
    let mut store = CatalogStore::open(catalog).expect("open catalog");
    let stamp = "2026-01-01T00:00:00Z";
    let rows: Vec<ModelRecord> = [
        ("fixture/deterministic-1", Vec::<String>::new()),
        (
            "fixture/family/model-a",
            vec!["off".to_string(), "low".to_string(), "high".to_string()],
        ),
        (
            "fixture/family/model-b",
            vec!["off".to_string(), "low".to_string(), "high".to_string()],
        ),
        (
            REAL_MAGPIE_MODEL,
            vec![
                "off".to_string(),
                "minimal".to_string(),
                "low".to_string(),
                "medium".to_string(),
                "high".to_string(),
            ],
        ),
    ]
    .into_iter()
    .map(|(model_id, thinking_levels)| ModelRecord {
        runtime_id: "pi".to_string(),
        model_id: model_id.to_string(),
        display_name: format!("Model {model_id}"),
        origin: "discovered".to_string(),
        protocol: Some("openai".to_string()),
        endpoint: Some(if model_id == REAL_MAGPIE_MODEL {
            "http://127.0.0.1:3425/v1".to_string()
        } else {
            "http://127.0.0.1:1/v1".to_string()
        }),
        verified: true,
        verified_at: Some(stamp.to_string()),
        is_default: false,
        enabled: true,
        updated_at: stamp.to_string(),
        has_credential: false,
        context_window: Some(128_000),
        max_tokens: Some(4096),
        thinking_levels,
    })
    .collect();
    store.replace_models("pi", &rows, stamp).expect("models");
}

struct Scenario {
    root: PathBuf,
    data_dir: PathBuf,
    temp_dir: PathBuf,
    workspace: PathBuf,
    state: Arc<SessionState>,
    server: FixtureServer,
}

impl Scenario {
    fn prepare(tag: &str, behavior: FixtureBehavior) -> Self {
        Self::prepare_with_magpie(tag, behavior, false)
    }

    /// Real-model scenario: mounts the local magpie `deepseek-v4.1-flash`
    /// provider with a literal dummy local key in addition to the fixture
    /// provider used by the untouched loopback fixture tests.
    fn prepare_real_model(tag: &str, behavior: FixtureBehavior) -> Self {
        Self::prepare_with_magpie(tag, behavior, true)
    }

    fn prepare_with_magpie(tag: &str, behavior: FixtureBehavior, include_real_magpie: bool) -> Self {
        let root = scratch(tag);
        let t0 = Arc::new(Instant::now());
        let data_dir = root.join("data");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        let catalog = root.join("catalog.sqlite");
        seed_catalog(&catalog);
        let bundle = BundledPi::from_dir(&bundle_dir(), &data_dir).expect("staged bundle must load");
        assert_eq!(bundle.pi_version, "1.11.0", "bundled Pi version");
        assert_eq!(bundle.subagents_version, "0.91.0", "bundled pi-subagents version");
        write_mode(&data_dir, SubagentRuntimeMode::Native).expect("native switch");
        let server = FixtureServer::start(behavior, Arc::clone(&t0));
        let mut providers = serde_json::Map::new();
        providers.insert(
            "fixture".to_string(),
            json!({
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
            }),
        );
        if include_real_magpie {
            providers.insert(
                "magpie".to_string(),
                json!({
                    "baseUrl": "http://127.0.0.1:3425/v1",
                    "api": "openai-completions",
                    "apiKey": "local-dummy-key",
                    "models": [{
                        "id": REAL_MAGPIE_MODEL_ID,
                        "name": "DeepSeek V4.1 Flash",
                        "reasoning": true,
                        "input": ["text"],
                        "contextWindow": 1048576,
                        "maxTokens": 384000,
                        "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 }
                    }]
                }),
            );
        }
        std::fs::write(
            data_dir.join("models.json"),
            json!({ "providers": Value::Object(providers) }).to_string(),
        )
        .expect("models.json");
        let state = Arc::new(SessionState::new(
            data_dir.join("sessions.sqlite"),
            data_dir.join("state"),
            catalog,
        ));
        state.set_pi(&Ok(Arc::new(bundle)));
        let (roots, _root) = roots(&data_dir).expect("roots");
        Self {
            root,
            data_dir,
            temp_dir: PathBuf::from(&roots.temp_dir),
            workspace: PathBuf::from(&roots.native_root).join("superbot-workspace"),
            state,
            server,
        }
    }

    fn scenario_processes(&self) -> Vec<anvil_session::native_lifecycle::ProcessRow> {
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

    fn wait_residual_zero(&self, timeout: Duration) -> Vec<anvil_session::native_lifecycle::ProcessRow> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = self.scenario_processes();
            if left.is_empty() {
                return left;
            }
            if Instant::now() >= deadline {
                return left;
            }
            std::thread::sleep(Duration::from_millis(80));
        }
    }

    fn assert_temp_policy_cleaned(&self) {
        let leftovers: Vec<String> = std::fs::read_dir(&self.temp_dir)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .filter(|name| name.starts_with("superbot-dispatch-"))
                    .collect()
            })
            .unwrap_or_default();
        assert!(leftovers.is_empty(), "dispatch policy leftovers: {leftovers:?}");
    }

    fn close(mut self) {
        self.state.shutdown();
        self.server.close();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn wait_residual_zero_path(root: &Path, timeout: Duration) -> usize {
    let root_text = root.to_string_lossy().into_owned();
    let self_pid = std::process::id();
    let deadline = Instant::now() + timeout;
    loop {
        let left = list_processes()
            .unwrap_or_default()
            .into_iter()
            .filter(|row| {
                row.pid != self_pid
                    && row.command.contains(&root_text)
                    && (row.command.contains("pi-coding-agent")
                        || row.command.contains("subagent-runner-bootstrap")
                        || row.command.contains("pi-subagents"))
            })
            .count();
        if left == 0 || Instant::now() >= deadline {
            return left;
        }
        std::thread::sleep(Duration::from_millis(80));
    }
}

const BRIEF: &str = "Inspect the bounded fixture and reply with OK.";

fn expected_tool_args(
    agent: &str,
    brief: &str,
    async_flag: bool,
    thinking: &str,
    label: &str,
    timeout_ms: u64,
) -> Value {
    json!({
        "agent": agent,
        "task": brief,
        "async": async_flag,
        "context": "fresh",
        "model": format!("fixture/family/model-a:{thinking}"),
        "label": label,
        "timeoutMs": timeout_ms
    })
}

fn action_args(mode: &str, brief: &str, label: &str, timeout_ms: u64) -> Value {
    json!({
        "mode": mode,
        "agent": "scout",
        "brief": brief,
        "model": "fixture/family/model-a",
        "thinking": "low",
        "label": label,
        "timeoutMs": timeout_ms
    })
}

fn assert_no_forbidden_tool_names(names: &[String]) {
    let forbidden = [
        "anvil-shell",
        "background_worker",
        "browser",
        "connector",
        "bridge",
        "mcp",
        "subagent_workflow",
        "subagent_resume",
        "subagent_steer",
        "subagent_stop",
        "subagent_schedule",
        "subagent_mission",
        "subagent_lane",
        "task",
    ];
    for name in names {
        for bad in forbidden {
            assert!(
                name != bad && !name.starts_with(&format!("{bad}_")),
                "forbidden ambient/host tool exposed: {name} in {names:?}"
            );
        }
        assert!(
            !name.starts_with("mcp__") && !name.starts_with("browser_") && !name.starts_with("connector_"),
            "forbidden tool exposed: {name} in {names:?}"
        );
    }
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_superbot_sync_dispatch_via_host_service() {
    let expected = expected_tool_args("scout", BRIEF, false, "low", "fixture-superbot-sync", 15000);
    let scenario = Scenario::prepare(
        "sync-dispatch",
        FixtureBehavior::new(expected, 250),
    );
    let now = pending::now_ms();
    let prepared = host::prepare_with_gate(
        &scenario.state,
        "dispatch_subagent",
        &action_args("sync", BRIEF, "fixture-superbot-sync", 15000),
        now,
        ACTION_TTL_MS,
        true,
    )
    .expect("prepare gate-open sync dispatch");
    let executed = host::execute_with_task(
        &scenario.state,
        &NoExternal,
        Some("task-sync-real"),
        &prepared,
        true,
        now,
    )
    .expect("sync dispatch completes through the host action service");
    assert_eq!(executed["ok"], json!(true), "{executed}");
    assert_eq!(executed["kind"], json!("subagent"));
    assert_eq!(executed["mode"], json!("sync"));
    assert_eq!(executed["state"], json!("completed"));
    assert_eq!(executed["ownerSession"], json!(subagent::OWNER_SESSION));
    assert_eq!(executed["agent"], json!("scout"));
    assert_eq!(executed["model"], json!("fixture/family/model-a"));
    assert_eq!(executed["thinking"], json!("low"));
    let run_id = executed["runId"].as_str().expect("run id").to_string();
    let result_text = executed["text"].as_str().expect("sync text");
    assert!(
        result_text.contains("FIXTURE_CHILD_OK"),
        "child result text must reach the host action result"
    );
    assert!(
        !result_text.contains("FIXTURE_PARENT_DONE"),
        "parent model final text must not replace child output"
    );

    let bindings = list_bindings(&scenario.data_dir).expect("bindings");
    assert_eq!(bindings.len(), 1, "one host binding: {bindings:?}");
    let binding = &bindings[0];
    assert_eq!(binding.run_id, run_id);
    assert_eq!(binding.owner_session, subagent::OWNER_SESSION);
    assert_eq!(binding.mode, anvil_session::native_lifecycle::NativeRunMode::Sync);
    assert_eq!(binding.agents, vec!["scout".to_string()]);
    assert_eq!(
        binding.requested.model.as_deref(),
        Some("fixture/family/model-a")
    );
    assert_eq!(binding.requested.thinking.as_deref(), Some("low"));
    assert_eq!(binding.state, NativeRunState::Completed);
    assert_eq!(
        binding.cwd,
        scenario.workspace.to_string_lossy().to_string(),
        "child cwd must be the isolated superbot workspace, not a user project"
    );
    assert!(binding.parent.is_some(), "sync parent identity captured while alive");
    assert!(
        read_delivery(&scenario.data_dir, &run_id)
            .expect("ledger")
            .is_none(),
        "sync runs never write a host-wake ledger"
    );

    let evidence = load_model_evidence(&scenario.data_dir, &run_id)
        .expect("load evidence")
        .expect("sync evidence document");
    assert_eq!(evidence.owner_session, subagent::OWNER_SESSION);
    assert_eq!(evidence.requested_model.source, SOURCE_EXPLICIT_TOOL_ARG);
    assert_eq!(evidence.requested_thinking.source, SOURCE_MODEL_SUFFIX);
    assert_eq!(evidence.requested_thinking.value.as_deref(), Some("low"));
    let raw = std::fs::read_to_string(
        evidence_root(&scenario.data_dir)
            .expect("evidence root")
            .join(format!("{run_id}.json")),
    )
    .expect("raw evidence");
    for needle in [BRIEF, "FIXTURE_CHILD_OK", "FIXTURE_PARENT_DONE"] {
        assert!(!raw.contains(needle), "evidence must not contain content: {needle}");
    }

    assert_eq!(scenario.server.child_requests(), 1, "exactly one child run");
    assert_eq!(scenario.server.parent_requests(), 2, "tool-call turn plus short final text turn");
    let parent_tools = scenario.server.parent_tool_names();
    assert!(
        parent_tools.iter().any(|name| name == "subagent"),
        "dispatcher parent must see the subagent tool: {parent_tools:?}"
    );
    assert_no_forbidden_tool_names(&parent_tools);
    assert!(
        !parent_tools.iter().any(|name| name == "bash" || name == "write" || name == "read"),
        "dispatcher parent must only declare the subagent tool: {parent_tools:?}"
    );
    let child_tools = scenario.server.child_tool_names();
    assert_no_forbidden_tool_names(&child_tools);
    let scout_allowed = ["bash", "find", "grep", "ls", "read"];
    for name in &child_tools {
        assert!(
            scout_allowed.contains(&name.as_str()),
            "child tool {name:?} is outside the readonly scout allowlist {scout_allowed:?}"
        );
    }
    assert!(!child_tools.iter().any(|name| name == "edit" || name == "write"));
    assert!(
        scenario.server.child_model().as_deref().is_some_and(|model| model.ends_with("family/model-a")),
        "child model request: {:?}",
        scenario.server.child_model()
    );
    if let Some(effort) = scenario.server.child_reasoning_effort() {
        assert_eq!(effort, "low", "child reasoning effort must reflect thinking=low");
    }
    // Mounted provider state lives only in the isolated native agent dir.
    let (roots_after, _) = roots(&scenario.data_dir).expect("roots");
    assert!(
        PathBuf::from(&roots_after.agent_dir).join("models.json").is_file(),
        "provider state must be mounted into the isolated native agent dir"
    );
    let home = PathBuf::from(&roots_after.home_dir);
    let data_real = std::fs::canonicalize(&scenario.data_dir).expect("canonical data dir");
    assert!(
        home.starts_with(&data_real),
        "native HOME must stay inside the isolated temp data root: {home:?}"
    );

    scenario.assert_temp_policy_cleaned();
    let left = scenario.wait_residual_zero(Duration::from_secs(10));
    assert!(left.is_empty(), "residual processes: {left:?}");
    println!(
        "SUMMARY real_superbot_sync run_id={run_id} parent_requests={} child_requests={} parent_tools={:?} child_tools={:?} residual=0",
        scenario.server.parent_requests(),
        scenario.server.child_requests(),
        parent_tools,
        child_tools
    );
    scenario.close();
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_superbot_async_dispatch_wakes_once_and_cleans_up() {
    let expected = expected_tool_args("scout", BRIEF, true, "low", "fixture-superbot-async", 20000);
    let scenario = Scenario::prepare(
        "async-dispatch",
        FixtureBehavior::new(expected, 2500),
    );
    let now = pending::now_ms();
    let prepared = host::prepare_with_gate(
        &scenario.state,
        "dispatch_subagent",
        &action_args("async", BRIEF, "fixture-superbot-async", 20000),
        now,
        ACTION_TTL_MS,
        true,
    )
    .expect("prepare gate-open async dispatch");
    let executed = host::execute_with_task(
        &scenario.state,
        &NoExternal,
        Some("task-async-real"),
        &prepared,
        true,
        now,
    )
    .expect("async dispatch starts through the host action service");
    assert_eq!(executed["ok"], json!(true), "{executed}");
    assert_eq!(executed["kind"], json!("subagent"));
    assert_eq!(executed["mode"], json!("async"));
    assert_eq!(executed["state"], json!("started"));
    let run_id = executed["runId"].as_str().expect("run id").to_string();
    let binding = load_binding(&scenario.data_dir, &run_id).expect("binding");
    assert_eq!(binding.owner_session, subagent::OWNER_SESSION);
    assert_eq!(binding.mode, anvil_session::native_lifecycle::NativeRunMode::Async);
    assert!(binding.parent.is_some(), "parent identity attached for delivery");
    assert!(binding.runner.is_some(), "verified detached runner bound before return");
    assert!(
        read_delivery(&scenario.data_dir, &run_id)
            .expect("ledger")
            .is_none(),
        "no delivery ledger before completion"
    );

    let deadline = Instant::now() + Duration::from_secs(30);
    let mut delivered = Vec::new();
    let mut final_state = binding.state;
    while Instant::now() < deadline {
        let tick = subagent::tick(&scenario.state, &run_id)
            .expect("host observer tick must not fail");
        if let Ok(current) = load_binding(&scenario.data_dir, &run_id) {
            final_state = current.state;
        }
        if tick.terminal && tick.delivered {
            delivered.push(tick);
        }
        if final_state == NativeRunState::Completed && !delivered.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    assert_eq!(final_state, NativeRunState::Completed, "async child terminal");
    assert_eq!(delivered.len(), 1, "exactly one host wake: {delivered:?}");
    assert!(delivered[0].ok, "wake reports success");
    assert!(
        delivered[0].detail.contains("FIXTURE_CHILD_OK"),
        "wake detail carries child result (not printed)"
    );
    let ledger = read_delivery(&scenario.data_dir, &run_id)
        .expect("ledger")
        .expect("host wake ledger");
    assert_eq!(
        ledger.channel,
        anvil_session::native_lifecycle::DeliveryChannel::HostWake
    );
    let second = subagent::tick(&scenario.state, &run_id).expect("second tick");
    assert!(!second.delivered, "second tick must not duplicate delivery: {second:?}");
    let ledger_files = std::fs::read_dir(
        anvil_session::native_lifecycle::lifecycle_root(&scenario.data_dir)
            .expect("lifecycle root")
            .join("deliveries"),
    )
    .expect("deliveries")
    .count();
    assert_eq!(ledger_files, 1, "exactly one delivery ledger entry");

    let evidence = load_model_evidence(&scenario.data_dir, &run_id)
        .expect("load evidence")
        .expect("evidence document");
    assert_eq!(evidence.status, EVIDENCE_STATUS_REPORTED);
    assert!(
        !evidence.children.is_empty() && !evidence.children[0].observed_assistant.is_empty(),
        "host observer recorded child assistant metadata"
    );
    let raw = std::fs::read_to_string(
        evidence_root(&scenario.data_dir)
            .expect("evidence root")
            .join(format!("{run_id}.json")),
    )
    .expect("raw evidence");
    for needle in [BRIEF, "FIXTURE_CHILD_OK", "FIXTURE_PARENT_DONE"] {
        assert!(!raw.contains(needle), "evidence must not contain content: {needle}");
    }
    assert_eq!(scenario.server.child_requests(), 1, "no replay of the child");
    let child_finished = scenario.server.child_finished_ms().expect("child finished");
    let _ = child_finished;
    scenario.assert_temp_policy_cleaned();
    let left = scenario.wait_residual_zero(Duration::from_secs(10));
    assert!(left.is_empty(), "residual processes: {left:?}");
    println!(
        "SUMMARY real_superbot_async run_id={run_id} child_requests={} deliveries=1 channel={} observed_assistant={} residual=0",
        scenario.server.child_requests(),
        ledger.channel.as_str(),
        evidence.children[0].observed_assistant.len()
    );
    scenario.close();
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_superbot_dispatch_policy_blocks_wrong_role_or_brief_before_spawn() {
    // Wrong role: the model asks for `worker` (write/edit) while the host
    // approved readonly `scout`. The dispatch policy must refuse pre-spawn.
    let wrong_agent = expected_tool_args("worker", BRIEF, false, "low", "wrong-role", 15000);
    let scenario = Scenario::prepare(
        "blocked-role",
        FixtureBehavior::new(wrong_agent, 200),
    );
    let now = pending::now_ms();
    let prepared = host::prepare_with_gate(
        &scenario.state,
        "dispatch_subagent",
        &action_args("sync", BRIEF, "wrong-role", 15000),
        now,
        ACTION_TTL_MS,
        true,
    )
    .expect("prepare");
    let error = host::execute_with_task(
        &scenario.state,
        &NoExternal,
        Some("task-wrong-role"),
        &prepared,
        true,
        now,
    )
    .expect_err("wrong role must be refused before spawn");
    assert!(
        error.contains("refused") || error.contains("failed") || error.contains("host-approved"),
        "{error}"
    );
    assert_eq!(scenario.server.child_requests(), 0, "no child may start for a wrong role");
    assert!(list_bindings(&scenario.data_dir).expect("bindings").is_empty());
    scenario.assert_temp_policy_cleaned();
    let left = scenario.wait_residual_zero(Duration::from_secs(10));
    assert!(left.is_empty(), "residual processes: {left:?}");
    scenario.close();

    // Wrong brief: the model substitutes task text; the digest check refuses.
    let changed_brief = "Inspect a different task than the approved one.";
    let wrong_task = expected_tool_args("scout", changed_brief, false, "low", "wrong-brief", 15000);
    let scenario = Scenario::prepare(
        "blocked-brief",
        FixtureBehavior::new(wrong_task, 200),
    );
    let now = pending::now_ms();
    let prepared = host::prepare_with_gate(
        &scenario.state,
        "dispatch_subagent",
        &action_args("sync", BRIEF, "wrong-brief", 15000),
        now,
        ACTION_TTL_MS,
        true,
    )
    .expect("prepare");
    let error = host::execute_with_task(
        &scenario.state,
        &NoExternal,
        Some("task-wrong-brief"),
        &prepared,
        true,
        now,
    )
    .expect_err("changed brief must be refused before spawn");
    assert!(
        error.contains("refused") || error.contains("failed") || error.contains("host-approved"),
        "{error}"
    );
    assert_eq!(scenario.server.child_requests(), 0, "no child may start for a changed brief");
    assert!(list_bindings(&scenario.data_dir).expect("bindings").is_empty());
    scenario.assert_temp_policy_cleaned();
    let left = scenario.wait_residual_zero(Duration::from_secs(10));
    assert!(left.is_empty(), "residual processes: {left:?}");
    println!("SUMMARY real_superbot_blocked wrong_role_child_requests=0 wrong_brief_child_requests=0 residual=0");
    scenario.close();
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_superbot_async_stop_cancels_owned_runner_without_wake() {
    let expected = expected_tool_args("scout", BRIEF, true, "low", "fixture-superbot-stop", 60000);
    let scenario = Scenario::prepare(
        "async-stop",
        FixtureBehavior::new(expected, 9000),
    );
    let now = pending::now_ms();
    let prepared = host::prepare_with_gate(
        &scenario.state,
        "dispatch_subagent",
        &action_args("async", BRIEF, "fixture-superbot-stop", 60000),
        now,
        ACTION_TTL_MS,
        true,
    )
    .expect("prepare");
    let executed = host::execute_with_task(
        &scenario.state,
        &NoExternal,
        Some("task-stop-real"),
        &prepared,
        true,
        now,
    )
    .expect("async start");
    let run_id = executed["runId"].as_str().expect("run id").to_string();
    let binding = load_binding(&scenario.data_dir, &run_id).expect("binding");
    assert!(binding.runner.is_some(), "runner verified before stop");
    let wait_child = Instant::now() + Duration::from_secs(10);
    while scenario.server.child_requests() == 0 && Instant::now() < wait_child {
        std::thread::sleep(Duration::from_millis(40));
    }
    assert!(
        scenario.server.child_requests() >= 1,
        "child must be running before explicit stop"
    );

    subagent::cancel(&scenario.state, Some("task-stop-real"), Some(&run_id))
        .expect("explicit host stop");
    let left = scenario.wait_residual_zero(Duration::from_secs(10));
    assert!(left.is_empty(), "runner must be cleaned up: {left:?}");
    let cancelled = load_binding(&scenario.data_dir, &run_id).expect("binding after stop");
    assert_eq!(cancelled.state, NativeRunState::Cancelled);
    assert!(cancelled.requires_user_action);
    assert!(
        read_delivery(&scenario.data_dir, &run_id)
            .expect("ledger")
            .is_none(),
        "stopped run must not write a delivery ledger"
    );
    let tick = subagent::tick(&scenario.state, &run_id).expect("tick after stop");
    assert!(!tick.delivered, "stopped run must never deliver a wake: {tick:?}");
    assert!(tick.terminal && !tick.ok, "stopped outcome is terminal failure: {tick:?}");
    let kinds: Vec<String> = scenario
        .server
        .requests
        .lock()
        .expect("requests")
        .iter()
        .map(|request| format!("{}:tools={}", request.kind, request.tool_names.len()))
        .collect();
    assert_eq!(
        scenario.server.child_requests(),
        1,
        "no retry/replay after stop (left={} right=1); requests={kinds:?}",
        scenario.server.child_requests()
    );
    scenario.assert_temp_policy_cleaned();
    assert_eq!(wait_residual_zero_path(&scenario.root, Duration::from_secs(5)), 0);
    println!(
        "SUMMARY real_superbot_async_stop run_id={run_id} binding_state={} deliveries=0 child_requests=1 residual=0",
        cancelled.state.as_str()
    );
    scenario.close();
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn real_superbot_sync_stop_reaps_dispatcher_and_children() {
    let expected = expected_tool_args("scout", BRIEF, false, "low", "fixture-superbot-sync-stop", 30000);
    let scenario = Scenario::prepare(
        "sync-stop",
        FixtureBehavior::new(expected, 9000),
    );
    let now = pending::now_ms();
    let prepared = host::prepare_with_gate(
        &scenario.state,
        "dispatch_subagent",
        &action_args("sync", BRIEF, "fixture-superbot-sync-stop", 30000),
        now,
        ACTION_TTL_MS,
        true,
    )
    .expect("prepare");
    let state = Arc::clone(&scenario.state);
    let prepared_for_thread = prepared.clone();
    let join = std::thread::spawn(move || {
        host::execute_with_task(
            &state,
            &NoExternal,
            Some("task-sync-stop"),
            &prepared_for_thread,
            true,
            now,
        )
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while scenario.server.child_requests() == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(40));
    }
    assert_eq!(scenario.server.child_requests(), 1, "sync child must have started");
    subagent::cancel(&scenario.state, Some("task-sync-stop"), None)
        .expect("cancel in-flight sync dispatcher");
    let result = join.join().expect("join sync launch thread");
    let error = result.expect_err("cancelled sync launch must fail closed");
    assert!(error.contains("cancelled"), "unexpected error: {error}");
    let left = scenario.wait_residual_zero(Duration::from_secs(10));
    assert!(left.is_empty(), "sync dispatcher/child must be reaped: {left:?}");
    assert!(list_bindings(&scenario.data_dir).expect("bindings").is_empty());
    scenario.assert_temp_policy_cleaned();
    println!("SUMMARY real_superbot_sync_stop cancelled=true residual=0");
    scenario.close();
}

fn real_model_action_args(mode: &str, label: &str, timeout_ms: u64) -> Value {
    json!({
        "mode": mode,
        "agent": "scout",
        "brief": REAL_BRIEF,
        "model": REAL_MAGPIE_MODEL,
        "thinking": "low",
        "label": label,
        "timeoutMs": timeout_ms
    })
}

/// Real-model Super Bot sync dispatch: the gate-open host service prepares and
/// executes `dispatch_subagent` with the local magpie `deepseek-v4.1-flash`
/// model (`thinking: low`); the dispatcher and child both run on the real
/// endpoint through the bundled Pi 1.11.0 + pi-subagents 0.91.0 runtime.
#[test]
#[ignore = "requires local magpie deepseek-v4.1-flash endpoint + staged bundle"]
fn real_model_dispatch_subagent_sync() {
    require_real_magpie_model();
    let started = Instant::now();
    let scenario = Scenario::prepare_real_model(
        "real-model-superbot-sync",
        FixtureBehavior::new(json!({}), 0),
    );
    let now = pending::now_ms();
    let prepared = host::prepare_with_gate(
        &scenario.state,
        "dispatch_subagent",
        &real_model_action_args("sync", "real-superbot-sync", 180000),
        now,
        ACTION_TTL_MS,
        true,
    )
    .expect("prepare gate-open real-model sync dispatch");
    let executed = host::execute_with_task(
        &scenario.state,
        &NoExternal,
        Some("task-real-sync"),
        &prepared,
        true,
        now,
    )
    .unwrap_or_else(|error| {
        panic!(
            "real-model sync dispatch failed (error_bytes={})",
            error.len()
        )
    });
    assert_eq!(
        executed["ok"],
        json!(true),
        "real-model sync ok=false state={} error_present={}",
        executed["state"].as_str().unwrap_or("?"),
        !executed["error"].is_null()
    );
    assert_eq!(executed["kind"], json!("subagent"));
    assert_eq!(executed["mode"], json!("sync"));
    assert_eq!(executed["state"], json!("completed"));
    assert_eq!(executed["ownerSession"], json!(subagent::OWNER_SESSION));
    assert_eq!(executed["agent"], json!("scout"));
    assert_eq!(executed["model"], json!(REAL_MAGPIE_MODEL));
    assert_eq!(executed["thinking"], json!("low"));
    let text_chars = executed["text"]
        .as_str()
        .map(|text| text.chars().count())
        .unwrap_or(0);
    assert!(
        text_chars > 0,
        "completed real-model sync dispatch must carry bounded child output (chars={text_chars})"
    );
    let run_id = executed["runId"].as_str().expect("run id").to_string();

    let bindings = list_bindings(&scenario.data_dir).expect("real-model bindings");
    assert_eq!(bindings.len(), 1, "one host binding expected (got {})", bindings.len());
    let binding = &bindings[0];
    assert_eq!(binding.run_id, run_id);
    assert_eq!(binding.owner_session, subagent::OWNER_SESSION);
    assert_eq!(binding.mode, NativeRunMode::Sync);
    assert_eq!(binding.agents, vec!["scout".to_string()]);
    assert_eq!(binding.requested.model.as_deref(), Some(REAL_MAGPIE_MODEL));
    assert_eq!(binding.requested.thinking.as_deref(), Some("low"));
    assert_eq!(
        binding.state,
        NativeRunState::Completed,
        "real-model sync binding state={} reason={:?}",
        binding.state.as_str(),
        binding.state_reason
    );
    assert_eq!(
        binding.cwd,
        scenario.workspace.to_string_lossy().to_string(),
        "child cwd must be the isolated superbot workspace"
    );
    assert!(binding.parent.is_some(), "real-model sync parent identity captured while alive");
    assert!(
        read_delivery(&scenario.data_dir, &run_id)
            .expect("real-model ledger")
            .is_none(),
        "sync runs never write a host-wake ledger"
    );

    let evidence = load_model_evidence(&scenario.data_dir, &run_id)
        .expect("load real-model sync evidence")
        .expect("real-model sync evidence document");
    assert_eq!(evidence.owner_session, subagent::OWNER_SESSION);
    assert_eq!(
        evidence.status,
        EVIDENCE_STATUS_REPORTED,
        "real-model sync evidence conflicts={}",
        evidence.conflicts.len()
    );
    assert_eq!(evidence.requested_model.source, SOURCE_EXPLICIT_TOOL_ARG);
    assert_eq!(evidence.requested_model.value.as_deref(), Some(REAL_MAGPIE_MODEL));
    assert_eq!(evidence.requested_thinking.source, SOURCE_MODEL_SUFFIX);
    assert_eq!(evidence.requested_thinking.value.as_deref(), Some("low"));
    assert_eq!(
        evidence.children.len(),
        1,
        "real-model sync must evidence exactly one child (got {})",
        evidence.children.len()
    );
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
    assert_eq!(mismatched, 0, "real-model sync observed assistant mismatch rows={mismatched}");
    let raw = std::fs::read_to_string(
        evidence_root(&scenario.data_dir)
            .expect("evidence root")
            .join(format!("{run_id}.json")),
    )
    .expect("real-model sync raw evidence");
    assert!(
        !raw.contains(REAL_BRIEF),
        "real-model sync evidence must not contain the brief text (bytes={})",
        raw.len()
    );
    assert!(
        !raw.contains("Call the subagent tool exactly once"),
        "real-model sync evidence must not contain the dispatcher prompt (bytes={})",
        raw.len()
    );
    assert!(
        !raw.contains("\"content\""),
        "real-model sync evidence must not contain content fields (bytes={})",
        raw.len()
    );

    scenario.assert_temp_policy_cleaned();
    let left = scenario.wait_residual_zero(Duration::from_secs(10));
    assert!(left.is_empty(), "real-model sync residual processes={}", left.len());
    println!(
        "SUMMARY real_model_dispatch_subagent_sync run_id={run_id} binding_state={} requested_source={} thinking_source={} effective_thinking={:?} thinking_vs_requested={} observed_assistant={} child_count=1 deliveries=0 elapsed_ms={} residual=0",
        binding.state.as_str(),
        evidence.requested_model.source,
        evidence.requested_thinking.source,
        child.effective_thinking.as_ref().and_then(|value| value.value.as_deref()),
        child.thinking_vs_requested,
        child.observed_assistant.len(),
        started.elapsed().as_millis()
    );
    scenario.close();
}

/// Real-model Super Bot async dispatch: `dispatch_subagent` returns
/// `started`, the detached runner completes on the real magpie
/// `deepseek-v4.1-flash` model, and the host observer claims exactly one
/// `host_wake` delivery with no duplicate tick and no replay.
#[test]
#[ignore = "requires local magpie deepseek-v4.1-flash endpoint + staged bundle"]
fn real_model_dispatch_subagent_async_wake_once() {
    require_real_magpie_model();
    let started = Instant::now();
    let scenario = Scenario::prepare_real_model(
        "real-model-superbot-async",
        FixtureBehavior::new(json!({}), 0),
    );
    let now = pending::now_ms();
    let prepared = host::prepare_with_gate(
        &scenario.state,
        "dispatch_subagent",
        &real_model_action_args("async", "real-superbot-async", 180000),
        now,
        ACTION_TTL_MS,
        true,
    )
    .expect("prepare gate-open real-model async dispatch");
    let executed = host::execute_with_task(
        &scenario.state,
        &NoExternal,
        Some("task-real-async"),
        &prepared,
        true,
        now,
    )
    .unwrap_or_else(|error| {
        panic!(
            "real-model async dispatch failed to start (error_bytes={})",
            error.len()
        )
    });
    assert_eq!(
        executed["ok"],
        json!(true),
        "real-model async ok=false state={} error_present={}",
        executed["state"].as_str().unwrap_or("?"),
        !executed["error"].is_null()
    );
    assert_eq!(executed["kind"], json!("subagent"));
    assert_eq!(executed["mode"], json!("async"));
    assert_eq!(executed["state"], json!("started"));
    let run_id = executed["runId"].as_str().expect("run id").to_string();
    let binding = load_binding(&scenario.data_dir, &run_id).expect("real-model async binding");
    assert_eq!(binding.owner_session, subagent::OWNER_SESSION);
    assert_eq!(binding.mode, NativeRunMode::Async);
    assert_eq!(binding.agents, vec!["scout".to_string()]);
    assert_eq!(binding.requested.model.as_deref(), Some(REAL_MAGPIE_MODEL));
    assert_eq!(binding.requested.thinking.as_deref(), Some("low"));
    assert!(binding.parent.is_some(), "real-model async parent identity attached for delivery");
    assert!(binding.runner.is_some(), "real-model async verified detached runner bound before return");
    assert!(
        read_delivery(&scenario.data_dir, &run_id)
            .expect("real-model ledger")
            .is_none(),
        "no delivery ledger before completion"
    );

    let deadline = Instant::now() + Duration::from_secs(240);
    let mut delivered = Vec::new();
    let mut final_state = binding.state;
    let mut tick_count = 0usize;
    while Instant::now() < deadline {
        let tick = subagent::tick(&scenario.state, &run_id).expect("real-model host observer tick");
        tick_count += 1;
        let terminal = tick.terminal;
        let delivered_now = tick.delivered;
        if let Ok(current) = load_binding(&scenario.data_dir, &run_id) {
            final_state = current.state;
        }
        if terminal && delivered_now {
            delivered.push(tick);
        }
        if final_state == NativeRunState::Completed && !delivered.is_empty() {
            break;
        }
        if terminal && !delivered_now {
            break;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    if final_state != NativeRunState::Completed || delivered.is_empty() {
        let _ = subagent::cancel(&scenario.state, Some("task-real-async"), Some(&run_id));
        let _ = wait_residual_zero_path(&scenario.root, Duration::from_secs(5));
    }
    assert_eq!(
        final_state,
        NativeRunState::Completed,
        "real-model async final state={} tick_count={tick_count}",
        final_state.as_str()
    );
    assert_eq!(
        delivered.len(),
        1,
        "real-model async must deliver exactly one host wake (got {} tick_count={tick_count})",
        delivered.len()
    );
    assert!(delivered[0].ok, "real-model async wake reports success=false");
    let ledger = read_delivery(&scenario.data_dir, &run_id)
        .expect("real-model ledger")
        .expect("real-model host wake ledger");
    assert_eq!(
        ledger.channel,
        anvil_session::native_lifecycle::DeliveryChannel::HostWake
    );
    let second = subagent::tick(&scenario.state, &run_id).expect("real-model second tick");
    assert!(
        !second.delivered,
        "real-model second tick must not duplicate delivery (terminal={} ok={})",
        second.terminal,
        second.ok
    );
    let ledger_dir = anvil_session::native_lifecycle::lifecycle_root(&scenario.data_dir)
        .expect("lifecycle root")
        .join("deliveries");
    let ledger_files = std::fs::read_dir(&ledger_dir)
        .expect("deliveries dir")
        .count();
    assert_eq!(
        ledger_files, 1,
        "real-model async exactly one delivery ledger entry (got {ledger_files})"
    );
    if let Ok(entries) = std::fs::read_dir(&ledger_dir) {
        for entry in entries.flatten() {
            if let Ok(ledger_raw) = std::fs::read_to_string(entry.path()) {
                assert!(
                    !ledger_raw.contains(REAL_BRIEF),
                    "real-model delivery ledger must not contain the brief text"
                );
                assert!(
                    !ledger_raw.contains("\"text\""),
                    "real-model delivery ledger must not contain result text fields"
                );
            }
        }
    }
    let bindings = list_bindings(&scenario.data_dir).expect("real-model bindings");
    assert_eq!(bindings.len(), 1, "one host binding expected (got {})", bindings.len());
    let evidence = load_model_evidence(&scenario.data_dir, &run_id)
        .expect("load real-model async evidence")
        .expect("real-model async evidence document");
    assert_eq!(evidence.owner_session, subagent::OWNER_SESSION);
    assert_eq!(
        evidence.status,
        EVIDENCE_STATUS_REPORTED,
        "real-model async evidence conflicts={}",
        evidence.conflicts.len()
    );
    assert_eq!(evidence.requested_model.source, SOURCE_EXPLICIT_TOOL_ARG);
    assert_eq!(evidence.requested_model.value.as_deref(), Some(REAL_MAGPIE_MODEL));
    assert_eq!(evidence.requested_thinking.source, SOURCE_MODEL_SUFFIX);
    assert_eq!(evidence.requested_thinking.value.as_deref(), Some("low"));
    assert_eq!(
        evidence.children.len(),
        1,
        "real-model async must evidence exactly one child (got {})",
        evidence.children.len()
    );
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
    assert_eq!(mismatched, 0, "real-model async observed assistant mismatch rows={mismatched}");
    let raw = std::fs::read_to_string(
        evidence_root(&scenario.data_dir)
            .expect("evidence root")
            .join(format!("{run_id}.json")),
    )
    .expect("real-model async raw evidence");
    assert!(
        !raw.contains(REAL_BRIEF),
        "real-model async evidence must not contain the brief text (bytes={})",
        raw.len()
    );
    assert!(
        !raw.contains("Call the subagent tool exactly once"),
        "real-model async evidence must not contain the dispatcher prompt (bytes={})",
        raw.len()
    );
    assert!(
        !raw.contains("\"content\""),
        "real-model async evidence must not contain content fields (bytes={})",
        raw.len()
    );
    scenario.assert_temp_policy_cleaned();
    let left = scenario.wait_residual_zero(Duration::from_secs(10));
    assert!(left.is_empty(), "real-model async residual processes={}", left.len());
    println!(
        "SUMMARY real_model_dispatch_subagent_async run_id={run_id} binding_state={} deliveries=1 channel={} requested_source={} thinking_source={} effective_thinking={:?} thinking_vs_requested={} observed_assistant={} tick_count={tick_count} child_count=1 elapsed_ms={} residual=0",
        final_state.as_str(),
        ledger.channel.as_str(),
        evidence.requested_model.source,
        evidence.requested_thinking.source,
        child.effective_thinking.as_ref().and_then(|value| value.value.as_deref()),
        child.thinking_vs_requested,
        child.observed_assistant.len(),
        started.elapsed().as_millis()
    );
    scenario.close();
}

/// Real-config pre-spawn guard: the mounted magpie `deepseek-v4.1-flash`
/// catalog entry validates `low`, refuses an unsupported level before any
/// process can spawn, and keeps the real provider config isolated.
#[test]
#[ignore = "requires local magpie deepseek-v4.1-flash endpoint + staged bundle"]
fn real_model_dispatch_prepare_rejects_unsupported_thinking_before_spawn() {
    require_real_magpie_model();
    let scenario = Scenario::prepare_real_model(
        "real-model-superbot-prepare",
        FixtureBehavior::new(json!({}), 0),
    );
    let now = pending::now_ms();
    let mut bad_args = real_model_action_args("sync", "real-model-reject", 30000);
    bad_args["thinking"] = json!("xhigh");
    let error = host::prepare_with_gate(
        &scenario.state,
        "dispatch_subagent",
        &bad_args,
        now,
        ACTION_TTL_MS,
        true,
    )
    .expect_err("unsupported thinking must be refused before spawn");
    assert!(
        error.contains("not supported"),
        "real-model prepare refusal must report unsupported thinking (reason_bytes={})",
        error.len()
    );
    assert!(
        list_bindings(&scenario.data_dir)
            .expect("real-model bindings")
            .is_empty(),
        "refused prepare must not create a binding"
    );
    let evidence_dir = evidence_root(&scenario.data_dir).expect("evidence root");
    assert!(
        !evidence_dir.exists()
            || std::fs::read_dir(&evidence_dir)
                .expect("evidence dir")
                .next()
                .is_none(),
        "refused prepare must not write evidence"
    );
    assert_eq!(scenario.server.child_requests(), 0, "refused prepare must not spawn a child");
    let prepared = host::prepare_with_gate(
        &scenario.state,
        "dispatch_subagent",
        &real_model_action_args("sync", "real-model-prepare-ok", 30000),
        now,
        ACTION_TTL_MS,
        true,
    )
    .expect("valid real-model request must prepare against the magpie catalog entry");
    assert_eq!(prepared["requiresApproval"], json!(true));
    assert!(prepared["token"].as_str().is_some());
    assert_eq!(prepared["args"]["model"], json!(REAL_MAGPIE_MODEL));
    assert_eq!(prepared["args"]["thinking"], json!("low"));
    assert!(
        list_bindings(&scenario.data_dir)
            .expect("real-model bindings")
            .is_empty(),
        "prepare alone must not spawn a child"
    );
    scenario.assert_temp_policy_cleaned();
    let left = scenario.wait_residual_zero(Duration::from_secs(5));
    assert!(left.is_empty(), "real-model prepare residual processes={}", left.len());
    println!("SUMMARY real_model_dispatch_prepare_guard error_class=unsupported_thinking valid_prepare=ok bindings=0 child_spawn=0 residual=0");
    scenario.close();
}
