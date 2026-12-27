//! Real-model acceptance tests for the Super Bot coordinator prompt and
//! structured operation path.
//!
//! These tests are ignored by default. When invoked with `--ignored` they talk
//! to the local real-model endpoint (`http://127.0.0.1:3425/v1`, model
//! `magpie/auto/deepseek-v4.1-flash`) through Anvil's bundled Pi runtime staged
//! read-only at the path below. They fail clearly when the bundle, endpoint or
//! model is unavailable; they never skip silently.
//!
//! Isolation: every test builds a temporary `PI_CODING_AGENT_DIR` under the
//! git-ignored `.tmp/real-model/` directory with its own `models.json` and
//! `settings.json`, and cleans it up on exit. No `~/.pi`, `~/.anvil`, real
//! credential, connector, channel or unowned process is touched.
//!
//! Logging: only sanitized metadata (provider, model, stop reason, token
//! counts, JSON parse status, operation kinds, field lengths, timings) is
//! printed or placed in assertion messages. Prompt, completion and thinking
//! text are never printed or written to evidence.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use anvil_catalog::runtime::bundled::BundledPi;
use serde_json::{Value, json};

use super::pi::{self, Operation};
use super::*;

const STAGED_BUNDLE_ROOT: &str =
    "/Volumes/work/anvil-wt/pi-subagents-20261225/.tmp/pi-subagent-02/bundle-final";
const ENDPOINT_HOST: &str = "127.0.0.1";
const ENDPOINT_PORT: u16 = 3425;
const ENDPOINT_BASE_URL: &str = "http://127.0.0.1:3425/v1";
const PROVIDER: &str = "magpie";
const MODEL_ID: &str = "auto/deepseek-v4.1-flash";
const API_KEY_DUMMY: &str = "local-dummy-key";

const LIST_MODELS_PROMPT: &str = "【测试】请只输出 JSON：reply 简短，operations 中使用 {\"op\":\"action\",\"name\":\"list_models\",\"args\":{}} 列出可用模型；不要用文字向我提问或请我确认。列出结果后向我报告已完成。";
const PENDING_PROMPT: &str = "【测试】请只输出 JSON：reply 简短；operations 中只放一条 pending 操作，记录一个需要用户决定的事项：选择方案 A 还是方案 B。该 pending 必须包含具体的 title、background（为什么需要用户决定）、options（至少两个选项：方案 A、方案 B）和 next（用户决定后的下一步）。不要用文字向我提问或请我确认，也不要请求其它操作。";
const SELFCHECK_PROMPT: &str = "【测试】这是模型连通性自检。请只输出 JSON：{\"reply\":\"\",\"operations\":[]}。不要提问，不要请求操作。";

/// Markers that would mean the model answered with a prose confirmation
/// question instead of a structured operation or concise summary.
const PROSE_CONFIRMATION_MARKERS: &[&str] = &["要不要我", "请确认", "是否要", "请告诉我", "？", "?"];

fn contains_prose_confirmation(text: &str) -> bool {
    PROSE_CONFIRMATION_MARKERS
        .iter()
        .any(|marker| text.contains(marker))
}

/// Remove the temporary data root when a test exits, including on panic.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join(".tmp")
            .join("real-model")
            .join("scratch")
            .join(format!("{label}-{}-{stamp}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("agent").join("skill")).expect("create scratch agent dir");
        std::fs::create_dir_all(root.join("data")).expect("create scratch data dir");
        Self { root }
    }

    fn root(&self) -> &Path {
        &self.root
    }

    fn agent_dir(&self) -> PathBuf {
        self.root.join("agent")
    }

    fn data_dir(&self) -> PathBuf {
        self.root.join("data")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Build a test `BundledPi` pointing at the read-only staged Pi 1.11.0 runtime
/// and a temporary agent directory. The staged manifest is schema 2 while this
/// worktree's `BundledPi::from_dir` understands schema 1, so the fields are
/// constructed directly after verifying every entry point exists.
fn staged_bundle(agent_dir: &Path) -> BundledPi {
    let root = PathBuf::from(STAGED_BUNDLE_ROOT);
    let manifest_path = root.join("manifest.json");
    let node = root.join("node/bin/node");
    let cli = root.join("pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js");
    let pi_ai = root.join("pi/node_modules/@earendil-works/pi-ai/dist/providers/all.js");
    let subagent_source =
        root.join("pi/node_modules/@earendil-works/pi-coding-agent/examples/extensions/subagent");
    for (label, path) in [
        ("manifest.json", &manifest_path),
        ("node", &node),
        ("cli", &cli),
        ("pi_ai", &pi_ai),
        ("subagent_source", &subagent_source),
    ] {
        assert!(
            path.exists(),
            "real-model staged Pi bundle is missing {label}: {}",
            path.display()
        );
    }
    let manifest_text =
        std::fs::read_to_string(&manifest_path).expect("read staged manifest.json");
    let manifest: Value =
        serde_json::from_str(&manifest_text).expect("parse staged manifest.json");
    let pi_version = manifest["piVersion"]
        .as_str()
        .expect("staged manifest must declare piVersion")
        .to_string();
    let node_version = manifest["nodeVersion"]
        .as_str()
        .expect("staged manifest must declare nodeVersion")
        .to_string();
    let target = manifest["target"]
        .as_str()
        .unwrap_or("macos-arm64")
        .to_string();
    let models = json!({
        "providers": {
            "magpie": {
                "name": "Magpie",
                "api": "openai-completions",
                "baseUrl": ENDPOINT_BASE_URL,
                "apiKey": API_KEY_DUMMY,
                "authHeader": true,
                "models": [{
                    "id": MODEL_ID,
                    "name": "DeepSeek V4.1 Flash",
                    "reasoning": true,
                    "contextWindow": 1048576,
                    "maxTokens": 384000
                }]
            }
        }
    });
    let settings = json!({
        "defaultProvider": PROVIDER,
        "defaultModel": MODEL_ID,
        "defaultThinkingLevel": "medium"
    });
    std::fs::write(
        agent_dir.join("models.json"),
        serde_json::to_vec_pretty(&models).expect("serialize models.json"),
    )
    .expect("write isolated models.json");
    std::fs::write(
        agent_dir.join("settings.json"),
        serde_json::to_vec_pretty(&settings).expect("serialize settings.json"),
    )
    .expect("write isolated settings.json");
    BundledPi {
        node,
        cli,
        pi_ai,
        subagent_source,
        package_dir: root.join("pi/node_modules/@earendil-works/pi-coding-agent"),
        subagents: root.join("pi/node_modules/pi-subagents"),
        subagents_entry: root.join("pi/node_modules/pi-subagents/bundle/index.js"),
        subagents_license_file: root.join("pi/node_modules/pi-subagents/LICENSE"),
        pi_license: "MIT".into(),
        subagents_version: "0.91.0".into(),
        subagents_license: "MIT".into(),
        agent_dir: agent_dir.to_path_buf(),
        skill_root: agent_dir.join("skill"),
        node_version,
        pi_version,
        target,
        root,
    }
}

/// Fail loudly before any model turn if the local real-model endpoint or model
/// is unavailable. The request carries no credentials; only the response status
/// and the presence of the model id are inspected.
fn preflight_endpoint() {
    let address = SocketAddr::from(([127, 0, 0, 1], ENDPOINT_PORT));
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(5))
        .unwrap_or_else(|error| {
            panic!(
                "real-model preflight failed: endpoint {ENDPOINT_BASE_URL} unreachable ({:?})",
                error.kind()
            )
        });
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let request = format!(
        "GET /v1/models HTTP/1.1\r\nHost: {ENDPOINT_HOST}:{ENDPOINT_PORT}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).unwrap_or_else(|error| {
        panic!(
            "real-model preflight failed: cannot write to {ENDPOINT_BASE_URL} ({:?})",
            error.kind()
        )
    });
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                bytes.extend_from_slice(&chunk[..read]);
                if bytes.len() > 2_000_000 {
                    break;
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                break;
            }
            Err(_) => break,
        }
    }
    let response = String::from_utf8_lossy(&bytes);
    let status_line = response.lines().next().unwrap_or("").trim();
    assert!(
        status_line.starts_with("HTTP/1.1 200") || status_line.starts_with("HTTP/1.0 200"),
        "real-model preflight failed: unexpected status from {ENDPOINT_BASE_URL}: {status_line}"
    );
    assert!(
        response.contains("\"data\"") && response.contains(MODEL_ID),
        "real-model preflight failed: model {MODEL_ID} is not offered by {ENDPOINT_BASE_URL}"
    );
}

/// Sanitized category for a `pi::run` error: never echoes stderr, which could
/// carry provider or model text.
fn safe_pi_error(error: &str) -> &'static str {
    if error.contains("spawn failed") {
        "spawn_failed"
    } else if error.contains("timed out") {
        "timed_out"
    } else if error.contains("cancelled") {
        "cancelled"
    } else if error.contains("output exceeded") {
        "output_limit"
    } else if error.contains("pipe missing") {
        "pipe_missing"
    } else if error.contains("status missing") {
        "status_missing"
    } else if error.contains("pi exited with") {
        "pi_exit_nonzero"
    } else {
        "pi_run_error"
    }
}

/// Sanitized category for a plan parse error: no model text, only the failure
/// class.
fn parse_error_class(error: &str) -> &'static str {
    if error.contains("不是有效 JSON") {
        "invalid_json"
    } else if error.contains("必须是 JSON 对象") {
        "not_object"
    } else if error.contains("reply 必须是字符串") {
        "reply_type"
    } else if error.contains("operations 必须是数组") {
        "operations_type"
    } else if error.contains("operations 超过上限") {
        "operations_limit"
    } else if error.contains("未知操作") {
        "unknown_operation"
    } else if error.contains("operation") || error.contains("pending") || error.contains("op") {
        "operation_shape"
    } else {
        "plan_rejected"
    }
}

fn operation_label(operation: &Operation) -> String {
    match operation {
        Operation::Action { name, .. } => format!("action:{name}"),
        Operation::Browser { .. } => "browser".to_string(),
        Operation::Steer { .. } => "steer".to_string(),
        Operation::Stop { .. } => "stop".to_string(),
        Operation::Pending { .. } => "pending".to_string(),
        Operation::ClearPending { .. } => "clear_pending".to_string(),
        Operation::GoalCreate { .. } => "goal".to_string(),
        Operation::GoalUpdate { .. } => "goal_update".to_string(),
    }
}

fn plan_op_kinds(plan: &pi::Plan) -> Vec<String> {
    plan.operations.iter().map(operation_label).collect()
}

/// Sanitized metadata of a Pi JSON event stream. No message/content text is
/// retained: only provider/model identifiers, stop reason, token counts and
/// block/event counts.
#[derive(Debug, Clone, Default)]
struct StreamMeta {
    event_types: BTreeMap<String, usize>,
    non_json_lines: usize,
    assistant_messages: usize,
    provider: String,
    model: String,
    stop_reason: String,
    error_message_present: bool,
    input_tokens: u64,
    output_tokens: u64,
    reasoning_tokens: u64,
    text_blocks: usize,
    thinking_blocks: usize,
}

fn inspect_stream(stream: &str) -> StreamMeta {
    let mut meta = StreamMeta::default();
    for line in stream.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            meta.non_json_lines += 1;
            continue;
        };
        if let Some(kind) = value.get("type").and_then(Value::as_str) {
            *meta.event_types.entry(kind.to_string()).or_default() += 1;
            if kind != "message_end" {
                continue;
            }
            let Some(message) = value.get("message") else {
                continue;
            };
            if message.get("role").and_then(Value::as_str) != Some("assistant") {
                continue;
            }
            meta.assistant_messages += 1;
            meta.provider = message
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            meta.model = message
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            meta.stop_reason = message
                .get("stopReason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if message
                .get("errorMessage")
                .is_some_and(|value| !value.is_null() && value.as_str() != Some(""))
            {
                meta.error_message_present = true;
            }
            if let Some(usage) = message.get("usage") {
                meta.input_tokens = usage.get("input").and_then(Value::as_u64).unwrap_or(0);
                meta.output_tokens = usage.get("output").and_then(Value::as_u64).unwrap_or(0);
                meta.reasoning_tokens =
                    usage.get("reasoning").and_then(Value::as_u64).unwrap_or(0);
            }
            if let Some(blocks) = message.get("content").and_then(Value::as_array) {
                for block in blocks {
                    match block.get("type").and_then(Value::as_str) {
                        Some("text") => meta.text_blocks += 1,
                        Some("thinking") => meta.thinking_blocks += 1,
                        _ => {}
                    }
                }
            }
        }
    }
    meta
}

/// Sanitized metadata of one real reasoner turn. Holds lengths and categories
/// only, never model text.
#[derive(Debug, Clone, Default)]
struct TurnMeta {
    ok: bool,
    error_class: String,
    provider: String,
    model: String,
    stop_reason: String,
    input_tokens: u64,
    output_tokens: u64,
    reasoning_tokens: u64,
    elapsed_ms: u128,
    text_len: usize,
    json_ok: bool,
    parse_error_class: String,
    op_kinds: Vec<String>,
    reply_len: usize,
    reply_has_confirmation_marker: bool,
    pending_title_len: usize,
    pending_background_len: usize,
    pending_options: usize,
    pending_next_len: usize,
}

/// Test-only `Reasoner` that runs the same bundled Pi and `SYSTEM_PROMPT`
/// path as production, through `pi::run`, and records only sanitized metadata.
struct RealReasoner {
    bundle: BundledPi,
    timeout: Duration,
    calls: AtomicUsize,
    turns: Mutex<Vec<TurnMeta>>,
}

impl RealReasoner {
    fn new(bundle: BundledPi, timeout: Duration) -> Self {
        Self {
            bundle,
            timeout,
            calls: AtomicUsize::new(0),
            turns: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn turns(&self) -> Vec<TurnMeta> {
        self.turns
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl Reasoner for RealReasoner {
    fn reason(&self, request: &ReasonRequest) -> Result<String, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let started = Instant::now();
        let stream = match pi::run(&self.bundle, &request.system, &request.prompt, self.timeout) {
            Ok(stream) => stream,
            Err(error) => {
                let class = safe_pi_error(&error);
                self.turns.lock().unwrap().push(TurnMeta {
                    ok: false,
                    error_class: class.to_string(),
                    elapsed_ms: started.elapsed().as_millis(),
                    ..TurnMeta::default()
                });
                return Err(format!("real-model pi run failed: {class}"));
            }
        };
        let stream_meta = inspect_stream(&stream);
        let text = pi::extract_final_text(&stream);
        let parsed = pi::parse_plan(&text);
        let mut turn = TurnMeta {
            ok: true,
            provider: stream_meta.provider.clone(),
            model: stream_meta.model.clone(),
            stop_reason: stream_meta.stop_reason.clone(),
            input_tokens: stream_meta.input_tokens,
            output_tokens: stream_meta.output_tokens,
            reasoning_tokens: stream_meta.reasoning_tokens,
            elapsed_ms: started.elapsed().as_millis(),
            text_len: text.chars().count(),
            ..TurnMeta::default()
        };
        match parsed {
            Ok(plan) => {
                turn.json_ok = true;
                turn.op_kinds = plan_op_kinds(&plan);
                turn.reply_len = plan.reply.chars().count();
                turn.reply_has_confirmation_marker = contains_prose_confirmation(&plan.reply);
                if let Some(Operation::Pending {
                    title,
                    background,
                    options,
                    next,
                }) = plan
                    .operations
                    .iter()
                    .find(|operation| matches!(operation, Operation::Pending { .. }))
                {
                    turn.pending_title_len = title.chars().count();
                    turn.pending_background_len = background.chars().count();
                    turn.pending_options = options.len();
                    turn.pending_next_len = next.chars().count();
                }
            }
            Err(error) => {
                turn.parse_error_class = parse_error_class(&error).to_string();
            }
        }
        self.turns
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(turn);
        Ok(text)
    }
}

/// Minimal fake host backend for coordinator-level real-model tests. It exposes
/// the real action catalogue, records calls, performs only the read-only
/// `list_models` action in-memory, and never touches a real service, connector,
/// channel, credential or process.
struct BackendState {
    bundle: Arc<BundledPi>,
    prepare_calls: Mutex<Vec<(String, Value)>>,
    execute_calls: Mutex<Vec<(Value, bool)>>,
    emits: AtomicUsize,
    browser_calls: AtomicUsize,
    logs: Mutex<Vec<String>>,
}

struct RealModelBackend {
    state: Arc<BackendState>,
}

impl RealModelBackend {
    fn new(bundle: BundledPi) -> (Arc<Self>, Arc<BackendState>) {
        let state = Arc::new(BackendState {
            bundle: Arc::new(bundle),
            prepare_calls: Mutex::new(Vec::new()),
            execute_calls: Mutex::new(Vec::new()),
            emits: AtomicUsize::new(0),
            browser_calls: AtomicUsize::new(0),
            logs: Mutex::new(Vec::new()),
        });
        (
            Arc::new(Self {
                state: Arc::clone(&state),
            }),
            state,
        )
    }
}

impl Backend for RealModelBackend {
    fn catalog(&self) -> Value {
        // Use the real host action catalogue so the model sees the actual
        // capability inventory and `list_models` definition.
        super::actions::catalog()
    }

    fn context(&self, _query: &str) -> Value {
        json!({ "inject": false, "memories": [], "truncated": false })
    }

    fn prepare(&self, name: &str, args: &Value) -> Result<Value, String> {
        self.state
            .prepare_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((name.to_string(), args.clone()));
        match name {
            "list_models" => Ok(json!({
                "name": "list_models",
                "args": args,
                "requiresApproval": false,
                "preview": "列出模型目录（只读）",
                "bound": "real-model-list-models"
            })),
            other => Err(format!("unknown action {other}")),
        }
    }

    fn execute(&self, prepared: &Value, approved: bool) -> Result<Value, String> {
        self.state
            .execute_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((prepared.clone(), approved));
        let name = prepared.get("name").and_then(Value::as_str).unwrap_or("");
        if name == "list_models" && !approved {
            Ok(json!({
                "ok": true,
                "models": [
                    { "provider": PROVIDER, "id": MODEL_ID, "default": true }
                ],
                "truncated": false,
                "summary": "模型目录：magpie/auto/deepseek-v4.1-flash（共 1 项）"
            }))
        } else {
            Err("unexpected action execute".to_string())
        }
    }

    fn browser_run(
        &self,
        _goal: &str,
        _control: &mpsc::Receiver<Value>,
        _progress: &mut dyn FnMut(Value),
    ) -> Result<Value, String> {
        self.state.browser_calls.fetch_add(1, Ordering::SeqCst);
        Err("browser is not used in real-model tests".to_string())
    }

    fn emit_changed(&self) {
        self.state.emits.fetch_add(1, Ordering::SeqCst);
    }

    fn bundled_pi(&self) -> Result<Arc<BundledPi>, String> {
        Ok(Arc::clone(&self.state.bundle))
    }

    fn any_chat_running(&self) -> bool {
        false
    }

    fn log(&self, line: &str) {
        self.state
            .logs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(line.to_string());
    }
}

/// Ensure coordinator background threads stop even when an assertion panics.
struct ShutdownGuard(Arc<Superbot>);

impl Drop for ShutdownGuard {
    fn drop(&mut self) {
        self.0.shutdown();
    }
}

fn utc_ms(year: i64, month: i64, day: i64, hour: i64, minute: i64) -> i64 {
    let days = anvil_session::clock::days_from_civil(year, month, day);
    (days * 86_400 + hour * 3_600 + minute * 60) * 1_000
}

fn message_roles(snapshot: &Value) -> Vec<String> {
    snapshot["messages"]
        .as_array()
        .map(|messages| {
            messages
                .iter()
                .map(|message| message["role"].as_str().unwrap_or("").to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn has_system_message(snapshot: &Value) -> bool {
    snapshot["messages"].as_array().is_some_and(|messages| {
        messages
            .iter()
            .any(|message| message["role"].as_str() == Some("system"))
    })
}

fn task_statuses(snapshot: &Value) -> Vec<String> {
    snapshot["tasks"]
        .as_array()
        .map(|tasks| {
            tasks
                .iter()
                .map(|task| {
                    format!(
                        "{}:{}:{}",
                        task["kind"].as_str().unwrap_or(""),
                        task["status"].as_str().unwrap_or(""),
                        task["title"].as_str().unwrap_or("")
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

#[test]
#[ignore = "requires local magpie deepseek-v4.1-flash endpoint + staged bundle"]
fn real_prompt_json_adherence_lists_models_via_structured_action() {
    preflight_endpoint();
    let scratch = Scratch::new("prompt-json");
    let bundle = staged_bundle(&scratch.agent_dir());
    assert!(
        scratch.agent_dir().starts_with(scratch.root()),
        "agent dir must be isolated in scratch"
    );

    let started = Instant::now();
    let stream = match pi::run(
        &bundle,
        pi::SYSTEM_PROMPT,
        LIST_MODELS_PROMPT,
        Duration::from_secs(120),
    ) {
        Ok(stream) => stream,
        Err(error) => panic!("real-model pi::run failed: {}", safe_pi_error(&error)),
    };
    let elapsed_ms = started.elapsed().as_millis();

    let meta = inspect_stream(&stream);
    assert_eq!(meta.non_json_lines, 0, "Pi JSON stream had non-JSON lines");
    assert_eq!(meta.assistant_messages, 1, "expected one assistant message_end");
    assert_eq!(meta.provider, PROVIDER, "unexpected provider metadata");
    assert_eq!(meta.model, MODEL_ID, "unexpected model metadata");
    assert_eq!(meta.stop_reason, "stop", "completion did not stop normally");
    assert!(!meta.error_message_present, "assistant message carried an error");
    assert!(
        meta.input_tokens > 0 && meta.output_tokens > 0,
        "expected non-zero token usage metadata"
    );

    let text = pi::extract_final_text(&stream);
    drop(stream);
    let text_len = text.chars().count();
    let plan = match pi::parse_plan(&text) {
        Ok(plan) => plan,
        Err(error) => panic!(
            "real-model plan parse failed: {} (text_len={text_len})",
            parse_error_class(&error)
        ),
    };
    drop(text);

    let kinds = plan_op_kinds(&plan);
    assert!(!plan.operations.is_empty(), "expected a structured operation");
    let list_models_args = plan.operations.iter().find_map(|operation| match operation {
        Operation::Action { name, args } if name == "list_models" => Some(args),
        _ => None,
    });
    assert!(
        list_models_args.is_some(),
        "expected list_models action operation, got kinds: {kinds:?}"
    );
    assert!(
        list_models_args.is_some_and(Value::is_object),
        "list_models args must be a JSON object"
    );
    assert!(
        plan.operations
            .iter()
            .all(|operation| matches!(operation, Operation::Action { .. })),
        "unexpected non-action operations: {kinds:?}"
    );
    assert!(
        !contains_prose_confirmation(&plan.reply),
        "reply contained prose confirmation markers"
    );
    assert!(
        plan.reply.chars().count() <= 200,
        "reply exceeded concise bound: {} chars",
        plan.reply.chars().count()
    );

    println!(
        "REAL-MODEL SUMMARY test=real_prompt_json_adherence provider={} model={} stop={} json_ok=true operations={} elapsed_ms={} input_tokens={} output_tokens={} reasoning_tokens={} text_len={} text_blocks={} thinking_blocks={} reply_len={}",
        meta.provider,
        meta.model,
        meta.stop_reason,
        kinds.join(","),
        elapsed_ms,
        meta.input_tokens,
        meta.output_tokens,
        meta.reasoning_tokens,
        text_len,
        meta.text_blocks,
        meta.thinking_blocks,
        plan.reply.chars().count()
    );
}

#[test]
#[ignore = "requires local magpie deepseek-v4.1-flash endpoint + staged bundle"]
fn real_coordinator_end_to_end_list_models_with_real_reasoner() {
    preflight_endpoint();
    let scratch = Scratch::new("coordinator-list");
    let bundle = staged_bundle(&scratch.agent_dir());
    let (backend, backend_state) = RealModelBackend::new(bundle.clone());
    let reasoner = Arc::new(RealReasoner::new(bundle, Duration::from_secs(120)));
    let backend_trait: Arc<dyn Backend> = backend.clone();
    let reasoner_trait: Arc<dyn Reasoner> = reasoner.clone();
    let start = 1_700_000_000_000;
    let superbot = Superbot::new(scratch.data_dir(), backend_trait, reasoner_trait, start);
    let _guard = ShutdownGuard(Arc::clone(&superbot));
    superbot
        .command(
            json!({ "type": "configure", "enabled": true, "proactive": false, "idleMinutes": 60 }),
            start,
        )
        .expect("configure coordinator");
    let after_send = superbot
        .command(
            json!({ "type": "send", "text": LIST_MODELS_PROMPT }),
            start,
        )
        .expect("send user message");
    assert_eq!(
        after_send["messages"][0]["role"],
        json!("user"),
        "user message must be recorded first"
    );

    let deadline = Instant::now() + Duration::from_secs(180);
    let completed = loop {
        let snapshot = superbot.snapshot(start).expect("snapshot");
        let idle = snapshot["busy"] == json!(false);
        let task_done = snapshot["tasks"].as_array().is_some_and(|tasks| {
            tasks.iter().any(|task| {
                task["kind"] == json!("action")
                    && task["title"] == json!("动作 list_models")
                    && task["status"] == json!("completed")
            })
        });
        let system_error = has_system_message(&snapshot);
        if idle && (task_done || system_error) {
            break task_done;
        }
        if Instant::now() >= deadline {
            panic!("real coordinator did not finish the action task within 180s");
        }
        std::thread::sleep(Duration::from_millis(50));
    };

    let snapshot = superbot.snapshot(start).expect("snapshot");
    let turns = reasoner.turns();
    assert_eq!(
        reasoner.calls(),
        1,
        "real reasoner must be invoked exactly once for one user turn"
    );
    assert!(
        completed,
        "action task did not complete: tasks={:?} roles={:?} turns={:?}",
        task_statuses(&snapshot),
        message_roles(&snapshot),
        turns
    );
    let turn = turns.last().expect("real reasoner turn metadata");
    assert!(turn.ok, "real reasoner turn failed: {}", turn.error_class);
    assert_eq!(turn.provider, PROVIDER, "unexpected provider metadata");
    assert_eq!(turn.model, MODEL_ID, "unexpected model metadata");
    assert_eq!(turn.stop_reason, "stop", "completion did not stop normally");
    assert!(turn.json_ok, "model output was not valid plan: {}", turn.parse_error_class);
    assert!(
        turn.op_kinds.iter().any(|kind| kind == "action:list_models"),
        "model did not request list_models: {:?}",
        turn.op_kinds
    );
    assert!(!turn.reply_has_confirmation_marker, "reply contained prose confirmation markers");
    assert!(turn.reply_len > 0, "expected a concise assistant reply");
    assert!(turn.input_tokens > 0 && turn.output_tokens > 0, "missing token usage metadata");

    let prepare_calls = backend_state
        .prepare_calls
        .lock()
        .unwrap()
        .clone();
    assert!(
        prepare_calls
            .iter()
            .any(|(name, args)| name == "list_models" && args.is_object()),
        "backend did not receive a list_models prepare with object args"
    );
    let execute_calls = backend_state.execute_calls.lock().unwrap().clone();
    assert_eq!(execute_calls.len(), 1, "expected exactly one host action execution");
    assert_eq!(execute_calls[0].0["name"], json!("list_models"));
    assert_eq!(execute_calls[0].1, false, "read-only action must run without approval");
    assert_eq!(
        backend_state.browser_calls.load(Ordering::SeqCst),
        0,
        "no browser task should be requested"
    );
    assert!(
        backend_state.logs.lock().unwrap().is_empty(),
        "unexpected coordinator log warnings"
    );

    let tasks = snapshot["tasks"].as_array().expect("tasks array");
    assert_eq!(
        tasks
            .iter()
            .filter(|task| task["kind"] == json!("action"))
            .count(),
        1,
        "expected one action task"
    );
    assert!(
        tasks.iter().any(|task| {
            task["title"] == json!("动作 list_models") && task["status"] == json!("completed")
        }),
        "action task is not completed: {:?}",
        task_statuses(&snapshot)
    );
    assert!(
        snapshot["approvals"].as_array().is_some_and(Vec::is_empty),
        "read-only action must not create an approval"
    );
    let messages = snapshot["messages"].as_array().expect("messages array");
    let roles = message_roles(&snapshot);
    assert_eq!(
        roles,
        vec!["user".to_string(), "assistant".to_string()],
        "timeline must be the user input followed by a concise assistant reply"
    );
    assert_eq!(
        messages[0]["text"].as_str(),
        Some(LIST_MODELS_PROMPT),
        "user input priority: original user text must be preserved"
    );
    let reply = messages[1]["text"].as_str().unwrap_or("");
    assert!(!reply.trim().is_empty(), "assistant reply must not be empty");
    assert!(reply.chars().count() <= 200, "assistant reply exceeded concise bound");
    assert!(
        !contains_prose_confirmation(reply),
        "assistant reply contained prose confirmation markers"
    );

    println!(
        "REAL-MODEL SUMMARY test=real_coordinator_end_to_end provider={} model={} stop={} json_ok=true operations={} elapsed_ms={} input_tokens={} output_tokens={} reasoning_tokens={} text_len={} reply_len={} prepare_calls={} execute_calls={} tasks={} emits={}",
        turn.provider,
        turn.model,
        turn.stop_reason,
        turn.op_kinds.join(","),
        turn.elapsed_ms,
        turn.input_tokens,
        turn.output_tokens,
        turn.reasoning_tokens,
        turn.text_len,
        turn.reply_len,
        prepare_calls.len(),
        execute_calls.len(),
        task_statuses(&snapshot).join(","),
        backend_state.emits.load(Ordering::SeqCst)
    );
}

#[test]
#[ignore = "requires local magpie deepseek-v4.1-flash endpoint + staged bundle"]
fn real_pending_decision_and_proactive_followup() {
    preflight_endpoint();
    let scratch = Scratch::new("pending-proactive");
    let bundle = staged_bundle(&scratch.agent_dir());
    let (backend, backend_state) = RealModelBackend::new(bundle.clone());
    let reasoner = Arc::new(RealReasoner::new(bundle, Duration::from_secs(120)));
    let backend_trait: Arc<dyn Backend> = backend.clone();
    let reasoner_trait: Arc<dyn Reasoner> = reasoner.clone();
    // 2026-01-05 02:00 UTC = local 10:00 (UTC+8), inside the 08:00-22:00 window.
    let start = utc_ms(2026, 1, 5, 2, 0);
    let superbot = Superbot::new(scratch.data_dir(), backend_trait, reasoner_trait, start);
    let _guard = ShutdownGuard(Arc::clone(&superbot));
    superbot
        .command(
            json!({ "type": "configure", "enabled": true, "proactive": true, "idleMinutes": 60 }),
            start,
        )
        .expect("configure coordinator");

    superbot
        .command(json!({ "type": "send", "text": PENDING_PROMPT }), start)
        .expect("send pending prompt");

    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        let snapshot = superbot.snapshot(start).expect("snapshot");
        let idle = snapshot["busy"] == json!(false);
        let pending_recorded = superbot
            .lock()
            .pending
            .iter()
            .any(|item| item.title.trim() != "" && item.background.trim() != "");
        let system_error = has_system_message(&snapshot);
        if idle && (pending_recorded || system_error) {
            break;
        }
        if Instant::now() >= deadline {
            panic!("real coordinator did not record a pending item within 180s");
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    let turns = reasoner.turns();
    assert_eq!(
        reasoner.calls(),
        1,
        "real reasoner must be invoked exactly once for the pending prompt"
    );
    let turn = turns.last().expect("real reasoner turn metadata");
    assert!(turn.ok, "real reasoner turn failed: {}", turn.error_class);
    assert_eq!(turn.provider, PROVIDER, "unexpected provider metadata");
    assert_eq!(turn.model, MODEL_ID, "unexpected model metadata");
    assert_eq!(turn.stop_reason, "stop", "completion did not stop normally");
    assert!(turn.json_ok, "model output was not valid plan: {}", turn.parse_error_class);
    assert_eq!(
        turn.op_kinds,
        vec!["pending".to_string()],
        "model must emit exactly one pending operation"
    );
    assert!(turn.pending_title_len > 0, "pending title must be non-empty");
    assert!(
        turn.pending_background_len > 0,
        "pending background must be non-empty"
    );
    assert!(
        turn.pending_options >= 2,
        "pending must offer at least the requested two options, got {}",
        turn.pending_options
    );
    assert!(turn.pending_next_len > 0, "pending next step must be non-empty");
    assert!(
        !turn.reply_has_confirmation_marker,
        "reply contained prose confirmation markers"
    );

    let snapshot_before_tick = superbot.snapshot(start).expect("snapshot");
    assert!(
        !has_system_message(&snapshot_before_tick),
        "coordinator recorded a system error: roles={:?}",
        message_roles(&snapshot_before_tick)
    );
    let roles_before = message_roles(&snapshot_before_tick);
    assert_eq!(
        roles_before,
        vec!["user".to_string(), "assistant".to_string()],
        "timeline must be user input plus concise assistant reply"
    );
    let messages_before = snapshot_before_tick["messages"].as_array().unwrap();
    assert_eq!(messages_before[0]["text"].as_str(), Some(PENDING_PROMPT));
    let reply_before = messages_before[1]["text"].as_str().unwrap_or("");
    assert!(!reply_before.trim().is_empty(), "assistant reply must not be empty");
    assert!(
        !contains_prose_confirmation(reply_before),
        "assistant reply used prose confirmation instead of pending"
    );

    assert!(
        backend_state.prepare_calls.lock().unwrap().is_empty(),
        "pending prompt must not prepare host actions"
    );
    assert!(
        backend_state.execute_calls.lock().unwrap().is_empty(),
        "pending prompt must not execute host actions"
    );
    assert_eq!(backend_state.browser_calls.load(Ordering::SeqCst), 0);

    let (pending_id, pending_title, pending_background, pending_options, pending_next) = {
        let inner = superbot.lock();
        assert_eq!(inner.pending.len(), 1, "expected exactly one pending item");
        let item = &inner.pending[0];
        assert!(!item.title.trim().is_empty(), "pending title must be non-empty");
        assert!(
            !item.background.trim().is_empty(),
            "pending background must be non-empty"
        );
        assert!(
            item.options.len() >= 2 && item.options.iter().all(|option| !option.trim().is_empty()),
            "pending options must be at least two non-empty entries, got {}",
            item.options.len()
        );
        assert!(!item.next.trim().is_empty(), "pending next step must be non-empty");
        (
            item.id.clone(),
            item.title.clone(),
            item.background.clone(),
            item.options.clone(),
            item.next.clone(),
        )
    };
    assert!(!pending_id.is_empty(), "pending id must be assigned");

    // Controlled clock: one idle interval later, inside the daytime window.
    let tick_now = start + 60 * 60_000;
    let followup = superbot
        .tick(tick_now, 480)
        .expect("tick must not error")
        .expect("concrete pending must produce one follow-up after idle");
    assert_eq!(followup["role"], json!("followup"), "follow-up role mismatch");
    let text = followup["text"].as_str().unwrap_or("");
    assert!(!text.trim().is_empty(), "follow-up text must be non-empty");
    for (marker, label) in [
        ("待决策事项", "decision framing"),
        ("需要你决定", "user decision framing"),
        ("背景：", "background label"),
        ("选项：", "options label"),
        ("下一步：", "next label"),
        ("尚未解决的待决策事项", "unresolved closing line"),
    ] {
        assert!(
            text.contains(marker),
            "follow-up missing {label} (len={})",
            text.chars().count()
        );
    }
    assert!(text.contains(&pending_title), "follow-up missing pending title");
    assert!(
        text.contains(&pending_background),
        "follow-up missing pending background"
    );
    for option in &pending_options {
        assert!(text.contains(option), "follow-up missing one pending option");
    }
    assert!(text.contains(&pending_next), "follow-up missing pending next step");
    assert!(
        !contains_prose_confirmation(text),
        "follow-up must not contain prose confirmation questions"
    );

    assert_eq!(
        reasoner.calls(),
        1,
        "proactive tick must not trigger another model call"
    );
    assert!(
        backend_state.prepare_calls.lock().unwrap().is_empty(),
        "proactive tick must not prepare host actions"
    );
    assert!(
        backend_state.execute_calls.lock().unwrap().is_empty(),
        "proactive tick must not write or execute externally"
    );
    assert_eq!(backend_state.browser_calls.load(Ordering::SeqCst), 0);

    let snapshot_after_tick = superbot.snapshot(tick_now).expect("snapshot");
    let roles_after = message_roles(&snapshot_after_tick);
    assert_eq!(
        roles_after,
        vec![
            "user".to_string(),
            "assistant".to_string(),
            "followup".to_string()
        ],
        "expected exactly one follow-up message appended"
    );
    assert_eq!(
        roles_after.iter().filter(|role| role.as_str() == "followup").count(),
        1,
        "expected a single follow-up message"
    );
    assert!(
        superbot.tick(tick_now + 60_000, 480).unwrap().is_none(),
        "same pending item must not fire twice on the same day"
    );
    assert_eq!(reasoner.calls(), 1, "second tick must not call the model");
    {
        let inner = superbot.lock();
        assert_eq!(inner.pending.len(), 1, "pending item stays recorded until decided");
        assert_eq!(inner.followed.len(), 1, "follow-up must be marked as followed once");
        assert_eq!(inner.followed[0].key, inner.pending[0].key);
    }

    println!(
        "REAL-MODEL SUMMARY test=real_pending_decision_and_proactive_followup provider={} model={} stop={} json_ok=true operations={} elapsed_ms={} input_tokens={} output_tokens={} reasoning_tokens={} text_len={} reply_len={} pending_title_len={} pending_background_len={} pending_options={} pending_next_len={} followup_len={} reasoner_calls={} prepare_calls=0 execute_calls=0",
        turn.provider,
        turn.model,
        turn.stop_reason,
        turn.op_kinds.join(","),
        turn.elapsed_ms,
        turn.input_tokens,
        turn.output_tokens,
        turn.reasoning_tokens,
        turn.text_len,
        turn.reply_len,
        pending_title.chars().count(),
        pending_background.chars().count(),
        pending_options.len(),
        pending_next.chars().count(),
        text.chars().count(),
        reasoner.calls()
    );
}

#[test]
#[ignore = "requires local magpie deepseek-v4.1-flash endpoint + staged bundle"]
fn isolated_models_json_loads_and_reports_real_provider_model() {
    preflight_endpoint();
    let scratch = Scratch::new("model-catalog");
    let bundle = staged_bundle(&scratch.agent_dir());
    assert!(
        bundle.agent_dir.starts_with(scratch.root()),
        "PI_CODING_AGENT_DIR must be the isolated scratch agent dir"
    );
    assert!(
        bundle.cli.ends_with("dist/bundle/cli.js"),
        "bundle cli entry point mismatch"
    );
    assert_eq!(bundle.pi_version, "1.11.0", "staged bundle version mismatch");

    let models_path = bundle.agent_dir.join("models.json");
    let models_text = std::fs::read_to_string(&models_path).expect("read isolated models.json");
    let models: Value = serde_json::from_str(&models_text).expect("parse isolated models.json");
    assert_eq!(
        models["providers"]["magpie"]["baseUrl"],
        json!(ENDPOINT_BASE_URL),
        "isolated models.json endpoint mismatch"
    );
    let model_entry = models["providers"]["magpie"]["models"]
        .as_array()
        .and_then(|models| {
            models
                .iter()
                .find(|model| model["id"] == json!(MODEL_ID))
        })
        .expect("isolated models.json must declare the deepseek model");
    assert_eq!(model_entry["reasoning"], json!(true));
    assert_eq!(model_entry["contextWindow"], json!(1048576));
    assert_eq!(model_entry["maxTokens"], json!(384000));

    let started = Instant::now();
    let stream = match pi::run(
        &bundle,
        pi::SYSTEM_PROMPT,
        SELFCHECK_PROMPT,
        Duration::from_secs(120),
    ) {
        Ok(stream) => stream,
        Err(error) => panic!("real-model pi::run failed: {}", safe_pi_error(&error)),
    };
    let elapsed_ms = started.elapsed().as_millis();
    let meta = inspect_stream(&stream);
    assert_eq!(meta.non_json_lines, 0, "Pi JSON stream had non-JSON lines");
    assert_eq!(meta.assistant_messages, 1, "expected one assistant message_end");
    assert_eq!(meta.provider, PROVIDER, "isolated models.json did not select magpie");
    assert_eq!(meta.model, MODEL_ID, "isolated models.json did not select deepseek");
    assert_eq!(meta.stop_reason, "stop", "completion did not stop normally");
    assert!(!meta.error_message_present, "assistant message carried an error");
    assert!(
        meta.input_tokens > 0 && meta.output_tokens > 0,
        "expected non-zero token usage metadata"
    );

    let text = pi::extract_final_text(&stream);
    drop(stream);
    let text_len = text.chars().count();
    let plan = match pi::parse_plan(&text) {
        Ok(plan) => plan,
        Err(error) => panic!(
            "real-model selfcheck parse failed: {} (text_len={text_len})",
            parse_error_class(&error)
        ),
    };
    drop(text);
    let kinds = plan_op_kinds(&plan);
    assert!(
        plan.operations.is_empty(),
        "selfcheck must not request operations, got: {kinds:?}"
    );
    assert!(
        !contains_prose_confirmation(&plan.reply),
        "selfcheck reply contained prose confirmation markers"
    );

    println!(
        "REAL-MODEL SUMMARY test=isolated_models_json provider={} model={} stop={} json_ok=true operations={} elapsed_ms={} input_tokens={} output_tokens={} reasoning_tokens={} text_len={} text_blocks={} thinking_blocks={} reply_len={} bundle_pi_version={}",
        meta.provider,
        meta.model,
        meta.stop_reason,
        if kinds.is_empty() { "none".to_string() } else { kinds.join(",") },
        elapsed_ms,
        meta.input_tokens,
        meta.output_tokens,
        meta.reasoning_tokens,
        text_len,
        meta.text_blocks,
        meta.thinking_blocks,
        plan.reply.chars().count(),
        bundle.pi_version
    );
}
