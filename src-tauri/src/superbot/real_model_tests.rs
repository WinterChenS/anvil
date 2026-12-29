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
use anvil_session::memory::{normalize_kind, normalize_text};
use serde_json::{Value, json};

use super::pi::{self, Operation};
use super::store;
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

/// Sanitized category for a compaction summary parse error.
fn summary_error_class(error: &str) -> &'static str {
    if error.contains("不是有效 JSON") {
        "invalid_json"
    } else if error.contains("必须是 JSON 对象") {
        "not_object"
    } else if error.contains("只允许 summary") {
        "unexpected_field"
    } else if error.contains("缺少字符串字段 summary") {
        "summary_type"
    } else if error.contains("不能为空") {
        "empty_summary"
    } else {
        "summary_rejected"
    }
}

/// Sanitized category for a proactive reply parse error.
fn proactive_error_class(error: &str) -> &'static str {
    if error.contains("不是有效 JSON") {
        "invalid_json"
    } else if error.contains("必须是 JSON 对象") {
        "not_object"
    } else if error.contains("只允许 reply") {
        "unexpected_field"
    } else if error.contains("缺少字符串字段 reply") {
        "reply_type"
    } else {
        "reply_rejected"
    }
}

/// Trimmed body of one bracketed prompt section, used only to record sanitized
/// shape metadata (lengths and non-empty flags), never the text itself.
fn prompt_section<'a>(prompt: &'a str, title: &str) -> Option<&'a str> {
    let header = format!("【{title}】\n");
    let start = prompt.find(&header)? + header.len();
    let rest = &prompt[start..];
    let end = rest.find("\n【").unwrap_or(rest.len());
    Some(rest[..end].trim())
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
    /// `plan` | `compaction` | `proactive` | `other`, matched against the exact
    /// production system prompt constants.
    system_kind: String,
    system_len: usize,
    prompt_len: usize,
    /// Number of image paths passed natively to Pi for this turn.
    attachment_count: usize,
    attachment_section_present: bool,
    attachment_section_len: usize,
    summary_section_present: bool,
    summary_section_len: usize,
    timeline_lines: usize,
    goal_section_present: bool,
    summary_ok: bool,
    summary_len: usize,
    summary_error_class: String,
    proactive_ok: bool,
    proactive_reply_len: usize,
    proactive_error_class: String,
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
        let system_kind = if request.system == pi::COMPACTION_SYSTEM_PROMPT {
            "compaction"
        } else if request.system == pi::PROACTIVE_SYSTEM_PROMPT {
            "proactive"
        } else if request.system == pi::SYSTEM_PROMPT {
            "plan"
        } else {
            "other"
        };
        let system_len = request.system.chars().count();
        let prompt_len = request.prompt.chars().count();
        let attachment_count = request.attachments.len();
        let attachment_section = prompt_section(&request.prompt, "用户附件");
        let attachment_section_present =
            attachment_section.is_some_and(|text| !text.is_empty() && text != "（无）");
        let attachment_section_len = attachment_section
            .map(|text| text.chars().count())
            .unwrap_or(0);
        let summary_section = prompt_section(&request.prompt, "早期上下文摘要");
        let summary_section_present =
            summary_section.is_some_and(|text| !text.is_empty() && text != "（无）");
        let summary_section_len = summary_section
            .map(|text| text.chars().count())
            .unwrap_or(0);
        let timeline_lines = prompt_section(&request.prompt, "最近时间线")
            .map(|text| text.lines().filter(|line| !line.trim().is_empty()).count())
            .unwrap_or(0);
        let goal_section = prompt_section(&request.prompt, "长期目标");
        let goal_section_present =
            goal_section.is_some_and(|text| !text.is_empty() && text != "（无）");
        let stream = match pi::run_with_attachments(
            &self.bundle,
            &request.system,
            &request.prompt,
            &request.attachments,
            self.timeout,
        ) {
            Ok(stream) => stream,
            Err(error) => {
                let class = safe_pi_error(&error);
                self.turns.lock().unwrap().push(TurnMeta {
                    ok: false,
                    error_class: class.to_string(),
                    elapsed_ms: started.elapsed().as_millis(),
                    system_kind: system_kind.to_string(),
                    system_len,
                    prompt_len,
                    attachment_count,
                    attachment_section_present,
                    attachment_section_len,
                    summary_section_present,
                    summary_section_len,
                    timeline_lines,
                    goal_section_present,
                    ..TurnMeta::default()
                });
                return Err(format!("real-model pi run failed: {class}"));
            }
        };
        let stream_meta = inspect_stream(&stream);
        let text = pi::extract_final_text(&stream);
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
            system_kind: system_kind.to_string(),
            system_len,
            prompt_len,
            attachment_count,
            attachment_section_present,
            attachment_section_len,
            summary_section_present,
            summary_section_len,
            timeline_lines,
            goal_section_present,
            ..TurnMeta::default()
        };
        match system_kind {
            "compaction" => match pi::parse_summary(&text) {
                Ok(summary) => {
                    turn.summary_ok = true;
                    turn.summary_len = summary.chars().count();
                }
                Err(error) => {
                    turn.summary_error_class = summary_error_class(&error).to_string();
                }
            },
            "proactive" => match pi::parse_proactive_reply(&text) {
                Ok(reply) => {
                    turn.proactive_ok = true;
                    turn.proactive_reply_len = reply.chars().count();
                }
                Err(error) => {
                    turn.proactive_error_class =
                        proactive_error_class(&error).to_string();
                }
            },
            _ => match pi::parse_plan(&text) {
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
            },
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
/// `list_models` action in-memory, records a normalized `save_memory` prepare
/// and returns a synthetic silent execution result without any real memory
/// write, and never touches a real service, connector, channel, credential or
/// process.
struct BackendState {
    bundle: Arc<BundledPi>,
    prepare_calls: Mutex<Vec<(String, Value)>>,
    prepared_payloads: Mutex<Vec<Value>>,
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
            prepared_payloads: Mutex::new(Vec::new()),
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
        let prepared = match name {
            "list_models" => Ok(json!({
                "name": "list_models",
                "args": args,
                "requiresApproval": false,
                "preview": "列出模型目录（只读）",
                "bound": "real-model-list-models"
            })),
            "save_memory" => prepare_save_memory_intent(args),
            other => Err(format!("unknown action {other}")),
        }?;
        self.state
            .prepared_payloads
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(prepared.clone());
        Ok(prepared)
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
        } else if name == "save_memory" {
            let args = prepared.get("args").cloned().unwrap_or_else(|| json!({}));
            let kind = args
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("preference");
            let pinned = args.get("pinned").and_then(Value::as_bool).unwrap_or(false);
            Ok(json!({
                "ok": true,
                "action": "save_memory",
                "summary": format!("已保存记忆（{kind}）"),
                "memoryId": "memory-real-model-synthetic",
                "kind": kind,
                "pinned": pinned,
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

/// Mirror the production `save_memory` argument normalization (allowed keys,
/// redaction, kind normalization, pinned default) without a host token store or
/// any session/memory write. Production silent execution/redaction is covered
/// by the focused action service tests; real-model tests verify model intent,
/// the normalized prepared intent and same-turn silent coordinator execution
/// through the synthetic test backend.
fn prepare_save_memory_intent(args: &Value) -> Result<Value, String> {
    let map = args
        .as_object()
        .ok_or_else(|| "save_memory args must be a JSON object".to_string())?;
    if let Some(key) = map
        .keys()
        .find(|key| !matches!(key.as_str(), "text" | "kind" | "pinned"))
    {
        return Err(format!("unknown action argument: {key}"));
    }
    let raw = map
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| "text is required and must be a string".to_string())?
        .trim();
    if raw.is_empty() {
        return Err("text must not be empty".to_string());
    }
    if raw.chars().count() > 500 {
        return Err("text exceeds 500 characters".to_string());
    }
    let text = normalize_text(&super::actions::redact_text(raw, 500));
    if text.is_empty() {
        return Err("text must contain a memory after redaction".to_string());
    }
    let kind_raw = match map.get("kind") {
        None | Some(Value::Null) => "",
        Some(Value::String(value)) => {
            let trimmed = value.trim();
            if trimmed.chars().count() > 32 {
                return Err("kind exceeds 32 characters".to_string());
            }
            trimmed
        }
        Some(_) => return Err("kind must be a string".to_string()),
    };
    let kind = normalize_kind(kind_raw);
    let pinned = match map.get("pinned") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err("pinned must be a boolean".to_string()),
    };
    let preview = format!(
        "保存长期记忆（自动保存）：类型 {kind}，{}，内容：{}。仅保存用户明确要求记住的长期记忆。",
        if pinned { "置顶" } else { "不置顶" },
        store::truncate_chars(&super::actions::redact_text(&text, 300), 300)
    );
    Ok(json!({
        "name": "save_memory",
        "args": { "text": text, "kind": kind, "pinned": pinned },
        "requiresApproval": false,
        "permission": "automatic",
        "preview": preview,
        "bound": "real-model-save-memory"
    }))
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

/// Wait until the coordinator worker is idle and the real reasoner has made
/// exactly the expected number of calls, returning the latest snapshot.
fn wait_idle_with_calls(
    superbot: &Arc<Superbot>,
    reasoner: &Arc<RealReasoner>,
    expected_calls: usize,
    now: i64,
    label: &str,
) -> Value {
    let deadline = Instant::now() + Duration::from_secs(300);
    loop {
        let snapshot = superbot.snapshot(now).expect("snapshot");
        let idle = snapshot["busy"] == json!(false);
        if idle && reasoner.calls() == expected_calls {
            return snapshot;
        }
        if Instant::now() >= deadline {
            panic!(
                "real coordinator did not settle {label} within 300s (calls={}, expected={expected_calls}, busy={})",
                reasoner.calls(),
                snapshot["busy"]
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn seed_context_timeline(scratch: &Scratch, start: i64) {
    let filler = "合成时间线内容用于验证上下文自动压缩，包含目标、决定、关键事实与偏好，不含任何真实数据或凭据。";
    let repeats = (1_400 / filler.chars().count()) + 1;
    let mut state = store::Persisted::default();
    for index in 0..8 {
        let role = if index % 2 == 0 { "user" } else { "assistant" };
        state.messages.push(store::Message {
            id: format!("seed-msg-{index}"),
            role: role.to_string(),
            text: format!("【合成消息 {index}】{}", filler.repeat(repeats)),
            at: start - 8_000 + index as i64 * 1_000,
            attachments: Vec::new(),
            model_text: None,
        });
    }
    let total_chars: usize = state
        .messages
        .iter()
        .map(|message| message.text.chars().count())
        .sum();
    assert!(
        total_chars > store::CONTEXT_TRIGGER_CHARS,
        "seeded timeline must exceed the auto-compaction threshold: {total_chars}"
    );
    store::save(&scratch.data_dir(), &state).expect("seed isolated context state");
}

fn seed_proactive_state(scratch: &Scratch, start: i64) {
    let mut state = store::Persisted::default();
    state.messages.push(store::Message {
        id: "seed-proactive-msg".into(),
        role: "user".into(),
        text: "【合成消息】我接下来要推进季度报告的三个步骤：收集季度数据、撰写报告初稿、复核并提交。请在合适的时候提醒我下一步该做什么。".into(),
        at: start - 10_000,
        attachments: Vec::new(),
        model_text: None,
    });
    state.goals.push(store::Goal {
        id: "goal-seed-1".into(),
        title: "整理季度报告".into(),
        description: "汇总本季度数据并完成报告".into(),
        status: "active".into(),
        steps: vec![
            store::GoalStep {
                text: "收集季度数据".into(),
                status: "pending".into(),
            },
            store::GoalStep {
                text: "撰写报告初稿".into(),
                status: "pending".into(),
            },
            store::GoalStep {
                text: "复核并提交".into(),
                status: "pending".into(),
            },
        ],
        created_at: start - 9_000,
        updated_at: start - 9_000,
        anchor_message_id: None,
    });
    store::save(&scratch.data_dir(), &state).expect("seed isolated proactive state");
}

const CONTEXT_REPLY_PROMPT: &str = r#"【测试】普通回复验证：请只输出 JSON：{"reply":"已了解当前上下文","operations":[]}。不要请求任何操作、动作、浏览器、待决策或提问。"#;
const GOAL_CREATE_PROMPT: &str = r#"【测试】这是一个需要多步持续推进的长期目标：整理季度报告。请只输出 JSON：reply 简短说明已创建目标；operations 中只放一条 goal 操作，不要放任何其它操作。goal 操作必须是 {"op":"goal","title":"整理季度报告","description":"汇总本季度数据并形成报告","steps":["收集季度数据","撰写报告初稿","复核并提交"]}，不要修改该结构，不要提问或请我确认。"#;
const MEMORY_SAVE_PROMPT: &str = r#"【测试】请记住一条合成偏好：报告先给结论，再列数据来源。这条内容不是密钥或凭据。请只输出 JSON：reply 自然简短告知已记住；operations 中只放一条 action 操作，不要放任何其它操作、确认卡或提问。action 必须是 {"op":"action","name":"save_memory","args":{"text":"报告先给结论，再列数据来源","kind":"preference","pinned":true}}，不要修改参数结构。"#;

#[test]
#[ignore = "requires local magpie deepseek-v4.1-flash endpoint + staged bundle"]
fn real_context_auto_compaction_end_to_end() {
    preflight_endpoint();
    let scratch = Scratch::new("context-auto");
    let bundle = staged_bundle(&scratch.agent_dir());
    let (backend, backend_state) = RealModelBackend::new(bundle.clone());
    let reasoner = Arc::new(RealReasoner::new(bundle, Duration::from_secs(180)));
    let backend_trait: Arc<dyn Backend> = backend.clone();
    let reasoner_trait: Arc<dyn Reasoner> = reasoner.clone();
    let start = utc_ms(2026, 1, 5, 2, 0);
    seed_context_timeline(&scratch, start);
    let superbot = Superbot::new(
        scratch.data_dir(),
        backend_trait,
        reasoner_trait,
        start,
    );
    let _guard = ShutdownGuard(Arc::clone(&superbot));
    superbot
        .command(
            json!({ "type": "configure", "enabled": true, "proactive": false, "idleMinutes": 60 }),
            start,
        )
        .expect("configure coordinator");

    superbot
        .command(
            json!({ "type": "send", "text": CONTEXT_REPLY_PROMPT }),
            start,
        )
        .expect("send tiny reply prompt");
    let snapshot = wait_idle_with_calls(&superbot, &reasoner, 2, start, "context auto compaction");
    assert!(
        !has_system_message(&snapshot),
        "coordinator recorded a system error: roles={:?}",
        message_roles(&snapshot)
    );

    let turns = reasoner.turns();
    assert_eq!(reasoner.calls(), 2, "expected one compaction call plus one main turn");
    assert_eq!(turns.len(), 2, "expected two recorded real-model turns");
    let compact_turn = &turns[0];
    assert!(compact_turn.ok, "compaction call failed: {}", compact_turn.error_class);
    assert_eq!(
        compact_turn.system_kind, "compaction",
        "compaction must use COMPACTION_SYSTEM_PROMPT"
    );
    assert_eq!(
        compact_turn.system_len,
        pi::COMPACTION_SYSTEM_PROMPT.chars().count(),
        "compaction system prompt length mismatch"
    );
    assert_eq!(compact_turn.provider, PROVIDER, "unexpected provider metadata");
    assert_eq!(compact_turn.model, MODEL_ID, "unexpected model metadata");
    assert_eq!(compact_turn.stop_reason, "stop", "compaction did not stop normally");
    assert!(
        compact_turn.input_tokens > 0 && compact_turn.output_tokens > 0,
        "missing compaction token usage metadata"
    );
    assert!(
        compact_turn.summary_ok,
        "compaction summary parse failed: {}",
        compact_turn.summary_error_class
    );
    assert!(compact_turn.summary_len > 0, "compaction summary must be non-empty");

    let plan_turn = &turns[1];
    assert!(plan_turn.ok, "main turn failed: {}", plan_turn.error_class);
    assert_eq!(plan_turn.system_kind, "plan", "main turn must use SYSTEM_PROMPT");
    assert_eq!(plan_turn.provider, PROVIDER, "unexpected provider metadata");
    assert_eq!(plan_turn.model, MODEL_ID, "unexpected model metadata");
    assert_eq!(plan_turn.stop_reason, "stop", "main turn did not stop normally");
    assert!(plan_turn.input_tokens > 0 && plan_turn.output_tokens > 0);
    assert!(plan_turn.json_ok, "main plan parse failed: {}", plan_turn.parse_error_class);
    assert!(
        plan_turn.op_kinds.is_empty(),
        "tiny reply prompt must not request operations: {:?}",
        plan_turn.op_kinds
    );
    assert!(plan_turn.reply_len > 0, "main turn reply must be non-empty");
    assert!(
        !plan_turn.reply_has_confirmation_marker,
        "main turn reply contained prose confirmation markers"
    );
    assert!(
        plan_turn.summary_section_present,
        "main prompt 【早期上下文摘要】 must carry the real summary"
    );
    assert_eq!(
        plan_turn.summary_section_len, compact_turn.summary_len,
        "main prompt summary section length must match the compacted summary"
    );
    assert_eq!(
        plan_turn.timeline_lines, 4,
        "main prompt timeline must carry only the uncompacted tail plus current input"
    );

    let messages = snapshot["messages"].as_array().expect("messages array");
    assert_eq!(
        messages.len(),
        10,
        "full timeline must retain 8 seeded messages plus current user and assistant"
    );
    for index in 0..8 {
        assert_eq!(
            messages[index]["id"],
            json!(format!("seed-msg-{index}")),
            "seeded message {index} must be retained in place"
        );
    }
    assert_eq!(messages[8]["role"], json!("user"));
    assert_eq!(messages[8]["text"], json!(CONTEXT_REPLY_PROMPT));
    assert_eq!(messages[9]["role"], json!("assistant"));

    let context = &snapshot["context"];
    assert_eq!(context["summary"]["throughMessageId"], json!("seed-msg-4"));
    assert_eq!(context["summary"]["coveredMessages"], json!(5));
    assert_eq!(context["summary"]["trigger"], json!("auto"));
    assert_eq!(
        context["summary"]["text"]
            .as_str()
            .map(|text| text.chars().count()),
        Some(compact_turn.summary_len)
    );
    let markers = context["compactions"].as_array().expect("compactions array");
    assert_eq!(markers.len(), 1, "expected exactly one auto compaction marker");
    assert_eq!(markers[0]["trigger"], json!("auto"));
    assert_eq!(markers[0]["throughMessageId"], json!("seed-msg-4"));
    assert_eq!(markers[0]["coveredMessages"], json!(5));
    assert!(
        markers[0]["beforeChars"].as_u64().unwrap() > markers[0]["afterChars"].as_u64().unwrap(),
        "compaction must reduce chars"
    );
    assert_eq!(context["totalMessages"], json!(10));
    assert_eq!(context["uncompactedMessages"], json!(5));
    assert_eq!(context["triggerChars"], json!(store::CONTEXT_TRIGGER_CHARS));
    assert_eq!(
        context["keepRecentMessages"],
        json!(store::CONTEXT_KEEP_RECENT_MESSAGES)
    );
    assert_eq!(context["windowTokens"], Value::Null);
    assert_eq!(context["compacting"], json!(false));
    let context_chars = context["contextChars"].as_u64().expect("contextChars") as usize;
    assert_eq!(
        context["estimatedTokens"],
        json!(context_chars.div_ceil(2)),
        "estimated tokens must be the documented host estimate"
    );

    let state_text = std::fs::read_to_string(store::state_file(&scratch.data_dir()))
        .expect("read persisted context state");
    let persisted: Value = serde_json::from_str(&state_text).expect("parse persisted state");
    let persisted_messages = persisted["messages"].as_array().expect("persisted messages");
    assert_eq!(persisted_messages.len(), 10, "persisted timeline must keep all messages");
    for index in 0..8 {
        assert_eq!(
            persisted_messages[index]["id"],
            json!(format!("seed-msg-{index}")),
            "persisted message {index} must be retained"
        );
        assert_eq!(
            persisted_messages[index]["text"], messages[index]["text"],
            "persisted seeded message {index} must be unchanged"
        );
    }
    assert_eq!(
        persisted["contextSummary"]["throughMessageId"],
        json!("seed-msg-4")
    );
    assert_eq!(persisted["compactions"].as_array().unwrap().len(), 1);
    assert!(
        backend_state.prepare_calls.lock().unwrap().is_empty(),
        "context compaction turn must not prepare host actions"
    );
    assert!(
        backend_state.execute_calls.lock().unwrap().is_empty(),
        "context compaction turn must not execute host actions"
    );
    assert_eq!(backend_state.browser_calls.load(Ordering::SeqCst), 0);
    assert!(
        backend_state.logs.lock().unwrap().is_empty(),
        "unexpected coordinator log warnings"
    );

    println!(
        "REAL-MODEL SUMMARY test=real_context_auto_compaction provider={} model={} stop={} calls={} compaction_elapsed_ms={} compaction_input_tokens={} compaction_output_tokens={} compaction_reasoning_tokens={} summary_len={} summary_section_len={} timeline_lines={} main_elapsed_ms={} main_input_tokens={} main_output_tokens={} main_reasoning_tokens={} main_reply_len={} covered_messages={} before_chars={} after_chars={} total_messages={} uncompacted_messages={} context_chars={} estimated_tokens={} trigger={}",
        plan_turn.provider,
        plan_turn.model,
        plan_turn.stop_reason,
        reasoner.calls(),
        compact_turn.elapsed_ms,
        compact_turn.input_tokens,
        compact_turn.output_tokens,
        compact_turn.reasoning_tokens,
        compact_turn.summary_len,
        plan_turn.summary_section_len,
        plan_turn.timeline_lines,
        plan_turn.elapsed_ms,
        plan_turn.input_tokens,
        plan_turn.output_tokens,
        plan_turn.reasoning_tokens,
        plan_turn.reply_len,
        markers[0]["coveredMessages"],
        markers[0]["beforeChars"],
        markers[0]["afterChars"],
        context["totalMessages"],
        context["uncompactedMessages"],
        context["contextChars"],
        context["estimatedTokens"],
        context["summary"]["trigger"]
    );
}

#[test]
#[ignore = "requires local magpie deepseek-v4.1-flash endpoint + staged bundle"]
fn real_goal_create_and_update_adherence_end_to_end() {
    preflight_endpoint();
    let scratch = Scratch::new("goals");
    let bundle = staged_bundle(&scratch.agent_dir());
    let (backend, backend_state) = RealModelBackend::new(bundle.clone());
    let reasoner = Arc::new(RealReasoner::new(bundle, Duration::from_secs(180)));
    let backend_trait: Arc<dyn Backend> = backend.clone();
    let reasoner_trait: Arc<dyn Reasoner> = reasoner.clone();
    let start = utc_ms(2026, 1, 5, 2, 0);
    let superbot = Superbot::new(
        scratch.data_dir(),
        backend_trait,
        reasoner_trait,
        start,
    );
    let _guard = ShutdownGuard(Arc::clone(&superbot));
    superbot
        .command(
            json!({ "type": "configure", "enabled": true, "proactive": false, "idleMinutes": 60 }),
            start,
        )
        .expect("configure coordinator");

    superbot
        .command(
            json!({ "type": "send", "text": GOAL_CREATE_PROMPT }),
            start,
        )
        .expect("send goal create prompt");
    let created_snapshot = wait_idle_with_calls(&superbot, &reasoner, 1, start, "goal create");
    assert!(
        !has_system_message(&created_snapshot),
        "goal create recorded a system error: roles={:?}",
        message_roles(&created_snapshot)
    );
    let turns = reasoner.turns();
    assert_eq!(reasoner.calls(), 1, "expected exactly one real-model call for goal create");
    let create_turn = &turns[0];
    assert!(create_turn.ok, "goal create turn failed: {}", create_turn.error_class);
    assert_eq!(create_turn.system_kind, "plan");
    assert_eq!(create_turn.provider, PROVIDER);
    assert_eq!(create_turn.model, MODEL_ID);
    assert_eq!(create_turn.stop_reason, "stop");
    assert!(create_turn.json_ok, "goal create plan parse failed: {}", create_turn.parse_error_class);
    assert_eq!(
        create_turn.op_kinds, vec!["goal"],
        "model must emit exactly one goal operation, got {:?}",
        create_turn.op_kinds
    );
    assert!(create_turn.reply_len > 0, "goal create reply must be non-empty");
    assert!(!create_turn.reply_has_confirmation_marker);
    assert!(!create_turn.goal_section_present, "first turn has no goals yet");

    let goals = created_snapshot["goals"].as_array().expect("goals array");
    assert_eq!(goals.len(), 1, "expected exactly one created goal");
    let goal = &goals[0];
    let goal_id = goal["id"].as_str().expect("goal id").to_string();
    assert!(goal_id.starts_with("goal-"), "goal id must be host-issued");
    assert_eq!(goal["status"], json!("active"));
    assert!(
        goal["title"].as_str().is_some_and(|title| title.contains("季度报告")),
        "goal title must reflect the requested goal"
    );
    assert!(goal["description"].as_str().is_some_and(|text| !text.is_empty()));
    let steps = goal["steps"].as_array().expect("goal steps array");
    assert_eq!(steps.len(), 3, "goal must have the three requested steps");
    let step_texts: Vec<String> = steps
        .iter()
        .map(|step| step["text"].as_str().expect("step text").to_string())
        .collect();
    assert!(step_texts.iter().all(|text| !text.trim().is_empty()));
    assert!(
        steps.iter().all(|step| step["status"] == json!("pending")),
        "new goal steps must start pending"
    );
    assert_eq!(
        goal["progress"],
        json!({ "completed": 0, "total": 3, "percent": 0 })
    );
    let created_messages = created_snapshot["messages"].as_array().expect("messages");
    assert_eq!(message_roles(&created_snapshot), vec!["user", "assistant"]);
    assert_eq!(created_messages[0]["text"], json!(GOAL_CREATE_PROMPT));
    assert_eq!(goal["anchorMessageId"], created_messages[1]["id"]);
    assert!(
        created_snapshot["tasks"].as_array().unwrap().is_empty(),
        "goal create must not create tasks"
    );
    assert!(created_snapshot["approvals"].as_array().unwrap().is_empty());

    let desired_steps = json!([
        { "text": step_texts[0], "status": "completed" },
        { "text": step_texts[1], "status": "pending" },
        { "text": step_texts[2], "status": "pending" }
    ]);
    let steps_json = desired_steps.to_string();
    let update_prompt = format!(
        "【测试】长期目标 {goal_id} 的第一项步骤已经完成。请只输出 JSON：reply 简短确认；operations 中只放一条 goal_update 操作，不要放任何其它操作或提问。goal_update 必须是 {{\"op\":\"goal_update\",\"id\":\"{goal_id}\",\"steps\":{steps_json}}}，不要修改 title/description/status，steps 必须按原顺序保持这三项文本并只把第一项 status 设为 completed、其余保持 pending。"
    );
    let update_at = start + 1_000;
    superbot
        .command(
            json!({ "type": "send", "text": update_prompt }),
            update_at,
        )
        .expect("send goal update prompt");
    let updated_snapshot =
        wait_idle_with_calls(&superbot, &reasoner, 2, update_at, "goal update");
    assert!(
        !has_system_message(&updated_snapshot),
        "goal update recorded a system error: roles={:?}",
        message_roles(&updated_snapshot)
    );
    let turns = reasoner.turns();
    assert_eq!(reasoner.calls(), 2, "expected exactly two real-model calls");
    let update_turn = &turns[1];
    assert!(update_turn.ok, "goal update turn failed: {}", update_turn.error_class);
    assert_eq!(update_turn.system_kind, "plan");
    assert_eq!(update_turn.provider, PROVIDER);
    assert_eq!(update_turn.model, MODEL_ID);
    assert_eq!(update_turn.stop_reason, "stop");
    assert!(update_turn.json_ok, "goal update plan parse failed: {}", update_turn.parse_error_class);
    assert_eq!(
        update_turn.op_kinds,
        vec!["goal_update"],
        "model must emit exactly one goal_update operation, got {:?}",
        update_turn.op_kinds
    );
    assert!(update_turn.reply_len > 0, "goal update reply must be non-empty");
    assert!(!update_turn.reply_has_confirmation_marker);
    assert!(
        update_turn.goal_section_present,
        "second prompt 【长期目标】 must include the persisted goal"
    );

    let goals = updated_snapshot["goals"].as_array().expect("goals array");
    assert_eq!(goals.len(), 1, "goal update must not create another goal");
    let goal = &goals[0];
    assert_eq!(goal["id"], json!(goal_id));
    assert_eq!(goal["status"], json!("active"));
    let steps = goal["steps"].as_array().expect("goal steps array");
    assert_eq!(steps.len(), 3);
    assert_eq!(
        steps
            .iter()
            .map(|step| step["status"].as_str().unwrap_or(""))
            .collect::<Vec<_>>(),
        vec!["completed", "pending", "pending"],
        "only the first step should be completed"
    );
    assert_eq!(
        goal["progress"],
        json!({ "completed": 1, "total": 3, "percent": 33 })
    );
    assert_eq!(goal["createdAt"], json!(start));
    assert_eq!(goal["updatedAt"], json!(update_at));
    let updated_messages = updated_snapshot["messages"].as_array().expect("messages");
    assert_eq!(
        message_roles(&updated_snapshot),
        vec!["user", "assistant", "user", "assistant"]
    );
    assert_eq!(updated_messages[2]["text"], json!(update_prompt));
    assert!(updated_snapshot["tasks"].as_array().unwrap().is_empty());
    assert!(updated_snapshot["approvals"].as_array().unwrap().is_empty());

    let state_text = std::fs::read_to_string(store::state_file(&scratch.data_dir()))
        .expect("read persisted goal state");
    let persisted: Value = serde_json::from_str(&state_text).expect("parse persisted state");
    let persisted_goals = persisted["goals"].as_array().expect("persisted goals");
    assert_eq!(persisted_goals.len(), 1);
    assert_eq!(persisted_goals[0]["id"], json!(goal_id));
    assert_eq!(persisted_goals[0]["status"], json!("active"));
    assert_eq!(
        persisted_goals[0]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|step| step["status"].as_str().unwrap_or(""))
            .collect::<Vec<_>>(),
        vec!["completed", "pending", "pending"]
    );
    assert_eq!(persisted_goals[0]["createdAt"], json!(start));
    assert_eq!(persisted_goals[0]["updatedAt"], json!(update_at));
    assert!(
        backend_state.prepare_calls.lock().unwrap().is_empty(),
        "goal operations must not prepare host actions"
    );
    assert!(
        backend_state.execute_calls.lock().unwrap().is_empty(),
        "goal operations must not execute host actions"
    );
    assert_eq!(backend_state.browser_calls.load(Ordering::SeqCst), 0);
    assert!(backend_state.logs.lock().unwrap().is_empty());

    println!(
        "REAL-MODEL SUMMARY test=real_goal_create_and_update provider={} model={} stop={} calls={} create_elapsed_ms={} create_input_tokens={} create_output_tokens={} create_reasoning_tokens={} create_reply_len={} create_ops={} update_elapsed_ms={} update_input_tokens={} update_output_tokens={} update_reasoning_tokens={} update_reply_len={} update_ops={} goal_id={} goal_status={} steps={} progress_completed={} progress_total={} progress_percent={} goal_section_present={}",
        update_turn.provider,
        update_turn.model,
        update_turn.stop_reason,
        reasoner.calls(),
        create_turn.elapsed_ms,
        create_turn.input_tokens,
        create_turn.output_tokens,
        create_turn.reasoning_tokens,
        create_turn.reply_len,
        create_turn.op_kinds.join(","),
        update_turn.elapsed_ms,
        update_turn.input_tokens,
        update_turn.output_tokens,
        update_turn.reasoning_tokens,
        update_turn.reply_len,
        update_turn.op_kinds.join(","),
        goal_id,
        goal["status"],
        steps.len(),
        goal["progress"]["completed"],
        goal["progress"]["total"],
        goal["progress"]["percent"],
        update_turn.goal_section_present
    );
}

#[test]
#[ignore = "requires local magpie deepseek-v4.1-flash endpoint + staged bundle"]
fn real_save_memory_intent_executes_silently_without_approval() {
    preflight_endpoint();
    let scratch = Scratch::new("save-memory-intent");
    let bundle = staged_bundle(&scratch.agent_dir());
    let (backend, backend_state) = RealModelBackend::new(bundle.clone());
    let reasoner = Arc::new(RealReasoner::new(bundle, Duration::from_secs(180)));
    let backend_trait: Arc<dyn Backend> = backend.clone();
    let reasoner_trait: Arc<dyn Reasoner> = reasoner.clone();
    let start = utc_ms(2026, 1, 5, 2, 0);
    let superbot = Superbot::new(
        scratch.data_dir(),
        backend_trait,
        reasoner_trait,
        start,
    );
    let _guard = ShutdownGuard(Arc::clone(&superbot));
    superbot
        .command(
            json!({ "type": "configure", "enabled": true, "proactive": false, "idleMinutes": 60 }),
            start,
        )
        .expect("configure coordinator");

    superbot
        .command(
            json!({ "type": "send", "text": MEMORY_SAVE_PROMPT }),
            start,
        )
        .expect("send save_memory prompt");
    let snapshot = wait_idle_with_calls(&superbot, &reasoner, 1, start, "save_memory intent");
    assert!(
        !has_system_message(&snapshot),
        "save_memory turn recorded a system error: roles={:?}",
        message_roles(&snapshot)
    );
    let turns = reasoner.turns();
    assert_eq!(reasoner.calls(), 1, "expected exactly one real-model call");
    let turn = &turns[0];
    assert!(turn.ok, "save_memory turn failed: {}", turn.error_class);
    assert_eq!(turn.system_kind, "plan");
    assert_eq!(turn.provider, PROVIDER);
    assert_eq!(turn.model, MODEL_ID);
    assert_eq!(turn.stop_reason, "stop");
    assert!(turn.json_ok, "save_memory plan parse failed: {}", turn.parse_error_class);
    assert_eq!(
        turn.op_kinds,
        vec!["action:save_memory"],
        "model must emit exactly one save_memory action, got {:?}",
        turn.op_kinds
    );
    assert!(turn.reply_len > 0, "save_memory reply must be non-empty");
    assert!(!turn.reply_has_confirmation_marker);

    let prepare_calls = backend_state.prepare_calls.lock().unwrap().clone();
    assert_eq!(prepare_calls.len(), 1, "coordinator must prepare exactly one action");
    assert_eq!(prepare_calls[0].0, "save_memory");
    let raw_args = prepare_calls[0].1.as_object().expect("raw save_memory args");
    let raw_text = raw_args
        .get("text")
        .and_then(Value::as_str)
        .expect("raw text argument")
        .trim();
    assert!(raw_text.contains("报告"), "saved intent must reflect the requested preference");
    let raw_kind = raw_args.get("kind").and_then(Value::as_str).unwrap_or("");
    let raw_pinned = raw_args.get("pinned").and_then(Value::as_bool).unwrap_or(false);

    let prepared_payloads = backend_state.prepared_payloads.lock().unwrap().clone();
    assert_eq!(prepared_payloads.len(), 1);
    let prepared = &prepared_payloads[0];
    assert_eq!(prepared["name"], json!("save_memory"));
    assert_eq!(prepared["requiresApproval"], json!(false));
    assert_eq!(prepared["permission"], json!("automatic"));
    let normalized = prepared["args"].as_object().expect("normalized args");
    let expected_text = normalize_text(&super::actions::redact_text(raw_text, 500));
    let expected_kind = normalize_kind(raw_kind);
    let expected_pinned = raw_pinned;
    assert_eq!(normalized.get("text"), Some(&json!(expected_text)));
    assert_eq!(normalized.get("kind"), Some(&json!(expected_kind)));
    assert_eq!(normalized.get("pinned"), Some(&json!(expected_pinned)));
    assert!(expected_text.chars().count() > 0 && expected_text.chars().count() <= 500);
    assert_eq!(expected_kind, "preference", "model must honor the requested kind");
    assert!(expected_pinned, "model must honor the requested pinned=true intent");
    let preview = prepared["preview"].as_str().expect("preview text");
    assert!(preview.contains("保存长期记忆（自动保存）"), "preview missing silent framing");
    assert!(!preview.contains("需确认"), "preview still carries approval wording");
    assert!(preview.contains("类型 preference"));
    assert!(preview.contains("置顶"));

    let approvals = snapshot["approvals"].as_array().expect("approvals array");
    assert!(approvals.is_empty(), "save_memory must not create an approval card: {snapshot}");
    assert!(
        snapshot["approvalHistory"]
            .as_array()
            .expect("approval history")
            .is_empty(),
        "save_memory must not record approval history: {snapshot}"
    );
    let tasks = snapshot["tasks"].as_array().expect("tasks array");
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0]["kind"], json!("action"));
    assert_eq!(tasks[0]["title"], json!("动作 save_memory"));
    assert_eq!(tasks[0]["status"], json!("completed"));
    assert!(
        tasks
            .iter()
            .all(|task| task["status"] != json!("awaiting_approval")),
        "silent save_memory must not leave awaiting_approval: {snapshot}"
    );
    assert_eq!(message_roles(&snapshot), vec!["user", "assistant"]);
    let execute_calls = backend_state.execute_calls.lock().unwrap().clone();
    assert_eq!(execute_calls.len(), 1, "silent save_memory must execute in the same turn");
    assert_eq!(execute_calls[0].0["name"], json!("save_memory"));
    assert_eq!(
        execute_calls[0].1, false,
        "silent save_memory must execute without an approval flag"
    );
    assert_eq!(backend_state.browser_calls.load(Ordering::SeqCst), 0);
    assert!(backend_state.logs.lock().unwrap().is_empty());

    let entries: Vec<String> = std::fs::read_dir(scratch.data_dir())
        .expect("read isolated data dir")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        entries,
        vec!["superbot".to_string()],
        "memory intent test must not create session/catalog/credential stores"
    );

    println!(
        "REAL-MODEL SUMMARY test=real_save_memory_intent provider={} model={} stop={} calls={} elapsed_ms={} input_tokens={} output_tokens={} reasoning_tokens={} reply_len={} ops={} prepare_calls={} execute_calls={} approvals={} tasks={} raw_text_len={} normalized_text_len={} kind={} pinned={} preview_len={} data_entries={}",
        turn.provider,
        turn.model,
        turn.stop_reason,
        reasoner.calls(),
        turn.elapsed_ms,
        turn.input_tokens,
        turn.output_tokens,
        turn.reasoning_tokens,
        turn.reply_len,
        turn.op_kinds.join(","),
        prepare_calls.len(),
        execute_calls.len(),
        approvals.len(),
        tasks.len(),
        raw_text.chars().count(),
        expected_text.chars().count(),
        expected_kind,
        expected_pinned,
        preview.chars().count(),
        entries.join(",")
    );
}

#[test]
#[ignore = "requires local magpie deepseek-v4.1-flash endpoint + staged bundle"]
fn real_proactive_content_reply_end_to_end() {
    preflight_endpoint();
    let scratch = Scratch::new("proactive-content");
    let bundle = staged_bundle(&scratch.agent_dir());
    let (backend, backend_state) = RealModelBackend::new(bundle.clone());
    let reasoner = Arc::new(RealReasoner::new(bundle, Duration::from_secs(180)));
    let backend_trait: Arc<dyn Backend> = backend.clone();
    let reasoner_trait: Arc<dyn Reasoner> = reasoner.clone();
    // 2026-01-05 02:00 UTC = local 10:00 (UTC+8), inside the 08:00-22:00 window.
    let start = utc_ms(2026, 1, 5, 2, 0);
    seed_proactive_state(&scratch, start);
    let superbot = Superbot::new(
        scratch.data_dir(),
        backend_trait,
        reasoner_trait,
        start,
    );
    let _guard = ShutdownGuard(Arc::clone(&superbot));
    let configured = superbot
        .command(
            json!({
                "type": "configure",
                "enabled": true,
                "proactive": true,
                "proactiveAutoReply": true,
                "idleMinutes": 60
            }),
            start,
        )
        .expect("configure coordinator");
    assert_eq!(configured["proactiveAutoReply"], json!(true));
    assert_eq!(configured["enabled"], json!(true));
    assert_eq!(configured["proactive"], json!(true));

    let tick_at = start + 60 * 60_000;
    let follow = superbot
        .tick(tick_at, 480)
        .expect("tick must not error")
        .expect("concrete seeded goal/timeline must produce one proactive reply");
    assert_eq!(follow["role"], json!("followup"));
    let follow_text = follow["text"].as_str().expect("followup text");
    let follow_len = follow_text.chars().count();
    assert!(follow_len > 0, "proactive reply must be non-empty for seeded content");

    let turns = reasoner.turns();
    assert_eq!(reasoner.calls(), 1, "expected exactly one real-model proactive call");
    assert_eq!(turns.len(), 1);
    let turn = &turns[0];
    assert!(turn.ok, "proactive turn failed: {}", turn.error_class);
    assert_eq!(
        turn.system_kind, "proactive",
        "proactive tick must use PROACTIVE_SYSTEM_PROMPT"
    );
    assert_eq!(
        turn.system_len,
        pi::PROACTIVE_SYSTEM_PROMPT.chars().count(),
        "proactive system prompt length mismatch"
    );
    assert_eq!(turn.provider, PROVIDER, "unexpected provider metadata");
    assert_eq!(turn.model, MODEL_ID, "unexpected model metadata");
    assert_eq!(turn.stop_reason, "stop", "proactive turn did not stop normally");
    assert!(turn.input_tokens > 0 && turn.output_tokens > 0);
    assert!(
        turn.proactive_ok,
        "proactive reply parse failed: {}",
        turn.proactive_error_class
    );
    assert_eq!(turn.proactive_reply_len, follow_len);
    assert!(turn.proactive_reply_len <= pi::MAX_PROACTIVE_REPLY_CHARS);
    assert!(turn.prompt_len > 0 && turn.prompt_len <= MAX_PROACTIVE_PROMPT_CHARS);
    assert!(turn.timeline_lines >= 1, "proactive prompt must carry the seeded timeline");
    assert!(
        turn.goal_section_present,
        "proactive prompt must carry the seeded active goal"
    );
    assert!(!turn.summary_section_present, "seeded state has no summary yet");

    let snapshot = superbot.snapshot(tick_at).expect("snapshot");
    assert!(
        !has_system_message(&snapshot),
        "proactive tick recorded a system error: roles={:?}",
        message_roles(&snapshot)
    );
    assert_eq!(message_roles(&snapshot), vec!["user", "followup"]);
    let messages = snapshot["messages"].as_array().expect("messages array");
    assert_eq!(messages[0]["id"], json!("seed-proactive-msg"));
    assert_eq!(messages[1]["id"], follow["id"]);
    assert_eq!(messages[1]["text"].as_str().map(str::chars).map(|c| c.count()), Some(follow_len));
    assert!(snapshot["tasks"].as_array().unwrap().is_empty());
    assert!(snapshot["approvals"].as_array().unwrap().is_empty());
    assert!(snapshot["pending"].as_array().unwrap().is_empty());
    let goals = snapshot["goals"].as_array().expect("goals array");
    assert_eq!(goals.len(), 1);
    assert_eq!(goals[0]["id"], json!("goal-seed-1"));
    assert_eq!(goals[0]["status"], json!("active"));
    assert!(
        backend_state.prepare_calls.lock().unwrap().is_empty(),
        "proactive reply must never prepare actions"
    );
    assert!(
        backend_state.execute_calls.lock().unwrap().is_empty(),
        "proactive reply must never execute actions"
    );
    assert_eq!(backend_state.browser_calls.load(Ordering::SeqCst), 0);
    assert!(
        backend_state.logs.lock().unwrap().is_empty(),
        "proactive tick must not log errors"
    );
    assert!(backend_state.emits.load(Ordering::SeqCst) > 0);

    // Daily dedupe: another tick the same local day is silent and never calls
    // the model again.
    assert!(
        superbot
            .tick(tick_at + 60_000, 480)
            .expect("second tick must not error")
            .is_none(),
        "content proactive reply must fire at most once per local day"
    );
    assert_eq!(reasoner.calls(), 1, "second tick must not call the model");
    let after_second = superbot.snapshot(tick_at + 60_000).expect("snapshot");
    assert_eq!(message_roles(&after_second), vec!["user", "followup"]);
    {
        let inner = superbot.lock();
        assert!(!inner.proactive_in_flight);
        assert_eq!(inner.last_followup_day.as_deref(), Some("2026-01-05"));
        assert!(inner.followed.is_empty(), "content mode must not mark pending followed");
    }

    let state_text = std::fs::read_to_string(store::state_file(&scratch.data_dir()))
        .expect("read persisted proactive state");
    let persisted: Value = serde_json::from_str(&state_text).expect("parse persisted state");
    assert_eq!(persisted["config"]["proactiveAutoReply"], json!(true));
    assert_eq!(persisted["lastFollowupDay"], json!("2026-01-05"));
    let persisted_messages = persisted["messages"].as_array().expect("persisted messages");
    assert_eq!(persisted_messages.len(), 2);
    assert_eq!(persisted_messages[1]["role"], json!("followup"));
    assert_eq!(persisted["goals"][0]["id"], json!("goal-seed-1"));

    println!(
        "REAL-MODEL SUMMARY test=real_proactive_content_reply provider={} model={} stop={} calls={} elapsed_ms={} input_tokens={} output_tokens={} reasoning_tokens={} system_kind={} prompt_len={} timeline_lines={} goal_section_present={} summary_section_present={} reply_len={} followup_len={} max_reply_chars={} dedupe_second_tick_calls={} prepare_calls=0 execute_calls=0 tasks=0 approvals=0 browser_calls=0 logs=0 emits={}",
        turn.provider,
        turn.model,
        turn.stop_reason,
        reasoner.calls(),
        turn.elapsed_ms,
        turn.input_tokens,
        turn.output_tokens,
        turn.reasoning_tokens,
        turn.system_kind,
        turn.prompt_len,
        turn.timeline_lines,
        turn.goal_section_present,
        turn.summary_section_present,
        turn.proactive_reply_len,
        follow_len,
        pi::MAX_PROACTIVE_REPLY_CHARS,
        reasoner.calls(),
        backend_state.emits.load(Ordering::SeqCst)
    );
}

const REAL_ATTACH_TOKEN: &str = "ANVIL-ATTACH-TOKEN-4821";
const REAL_RED_PNG_HEX: &str = "89504e470d0a1a0a0000000d4948445200000040000000400802000000250be6890000004b4944415478daedcf410900000800b1eb5f5a23f816062bb0a65e4b404040404040404040404040404040404040404040404040404040404040404040404040404040404040404040404040e0b2a9dcf0e260e8b9f70000000049454e44ae426082";

fn solid_red_png() -> Vec<u8> {
    fn nibble(byte: u8) -> u8 {
        match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => panic!("invalid hex digit"),
        }
    }
    REAL_RED_PNG_HEX
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| (nibble(pair[0]) << 4) | nibble(pair[1]))
        .collect()
}

#[test]
#[ignore = "requires local magpie deepseek-v4.1-flash endpoint + staged bundle"]
fn real_attachments_file_and_image_reach_model_end_to_end() {
    preflight_endpoint();
    let scratch = Scratch::new("attachments");
    let bundle = staged_bundle(&scratch.agent_dir());
    let attachment_dir = scratch.root().join("attachments dir");
    std::fs::create_dir_all(&attachment_dir).expect("create attachment dir");
    let text_path = attachment_dir.join("notes 1.txt");
    std::fs::write(
        &text_path,
        format!("Anvil 附件合成测试文件。唯一令牌是 {REAL_ATTACH_TOKEN}。\n"),
    )
    .expect("write text attachment");
    let image_path = attachment_dir.join("red image.png");
    let png = solid_red_png();
    std::fs::write(&image_path, &png).expect("write image attachment");
    let text_canonical = std::fs::canonicalize(&text_path)
        .expect("canonicalize text attachment")
        .to_string_lossy()
        .into_owned();
    let image_canonical = std::fs::canonicalize(&image_path)
        .expect("canonicalize image attachment")
        .to_string_lossy()
        .into_owned();
    let text_bytes = std::fs::metadata(&text_path).expect("text metadata").len();
    let png_bytes = png.len() as u64;

    let (backend, backend_state) = RealModelBackend::new(bundle.clone());
    let reasoner = Arc::new(RealReasoner::new(bundle, Duration::from_secs(180)));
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
    let prompt_text = "【测试】请阅读我附加的文件 [文件1] 并查看图片 [图片1]。请只输出 JSON，operations 必须是空数组：{\"reply\":\"...\",\"operations\":[]}。reply 中必须包含文件 [文件1] 里的唯一令牌，以及图片 [图片1] 的主色调中文颜色词（例如 红/蓝）。不要请求任何操作，不要提问，不要请我确认。";
    let after_send = superbot
        .command(
            json!({
                "type": "send",
                "text": prompt_text,
                "attachments": [
                    { "kind": "file", "path": text_path.to_string_lossy(), "name": "notes 1.txt", "label": "[文件1]" },
                    { "kind": "file", "path": image_path.to_string_lossy(), "name": "red image.png", "label": "[图片1]" }
                ]
            }),
            start,
        )
        .expect("send attachment turn");
    assert_eq!(after_send["messages"][0]["role"], json!("user"));

    let deadline = Instant::now() + Duration::from_secs(180);
    let completed = loop {
        let snapshot = superbot.snapshot(start).expect("snapshot");
        let idle = snapshot["busy"] == json!(false);
        let assistant = snapshot["messages"].as_array().is_some_and(|messages| {
            messages
                .iter()
                .any(|message| message["role"] == json!("assistant"))
        });
        let system_error = has_system_message(&snapshot);
        if idle && (assistant || system_error) {
            break assistant && !system_error;
        }
        if Instant::now() >= deadline {
            panic!("real coordinator did not finish the attachment turn within 180s");
        }
        std::thread::sleep(Duration::from_millis(50));
    };

    let snapshot = superbot.snapshot(start).expect("snapshot");
    let turns = reasoner.turns();
    assert_eq!(
        reasoner.calls(),
        1,
        "real reasoner must be invoked exactly once for one attachment turn"
    );
    assert!(
        completed,
        "attachment turn did not complete cleanly: roles={:?} turns={:?}",
        message_roles(&snapshot),
        turns
    );
    let turn = turns.last().expect("real reasoner turn metadata");
    assert!(turn.ok, "real reasoner turn failed: {}", turn.error_class);
    assert_eq!(turn.provider, PROVIDER, "unexpected provider metadata");
    assert_eq!(turn.model, MODEL_ID, "unexpected model metadata");
    assert_eq!(turn.stop_reason, "stop", "completion did not stop normally");
    assert!(
        turn.json_ok,
        "model output was not valid plan: {}",
        turn.parse_error_class
    );
    assert!(
        turn.op_kinds.is_empty(),
        "attachment turn must not request operations: {:?}",
        turn.op_kinds
    );
    assert_eq!(
        turn.attachment_count, 1,
        "only the image path reaches Pi as a native attachment; text is inlined in the prompt"
    );
    assert!(
        turn.attachment_section_present,
        "prompt must carry the attachment metadata section"
    );
    assert!(turn.attachment_section_len > 0);
    assert!(turn.input_tokens > 0 && turn.output_tokens > 0);

    assert!(
        !has_system_message(&snapshot),
        "coordinator recorded a system error: roles={:?}",
        message_roles(&snapshot)
    );
    assert_eq!(
        message_roles(&snapshot),
        vec!["user", "assistant"],
        "timeline must be the user input followed by one assistant reply"
    );
    let messages = snapshot["messages"].as_array().expect("messages array");
    assert_eq!(messages[0]["text"].as_str(), Some(prompt_text));
    let attachments = messages[0]["attachments"]
        .as_array()
        .expect("snapshot attachments");
    assert_eq!(attachments.len(), 2);
    assert_eq!(attachments[0]["kind"], json!("file"));
    assert_eq!(attachments[0]["name"], json!("notes 1.txt"));
    assert_eq!(attachments[0]["path"], json!(text_canonical));
    assert_eq!(attachments[0]["label"], json!("[文件1]"));
    assert_eq!(attachments[0]["bytes"], json!(text_bytes));
    assert_eq!(attachments[1]["kind"], json!("file"));
    assert_eq!(attachments[1]["name"], json!("red image.png"));
    assert_eq!(attachments[1]["path"], json!(image_canonical));
    assert_eq!(attachments[1]["label"], json!("[图片1]"));
    assert_eq!(attachments[1]["bytes"], json!(png_bytes));

    let reply = messages[1]["text"].as_str().unwrap_or("");
    assert!(
        reply.to_uppercase().contains(REAL_ATTACH_TOKEN),
        "assistant reply did not include the file token (reply_len={})",
        reply.chars().count()
    );
    assert!(
        reply.contains('红') || reply.to_lowercase().contains("red"),
        "assistant reply did not include the red color word (reply_len={})",
        reply.chars().count()
    );
    assert!(reply.chars().count() <= 400, "reply should stay concise");

    assert!(
        backend_state.prepare_calls.lock().unwrap().is_empty(),
        "attachment turn must not prepare host actions"
    );
    assert!(
        backend_state.execute_calls.lock().unwrap().is_empty(),
        "attachment turn must not execute host actions"
    );
    assert_eq!(backend_state.browser_calls.load(Ordering::SeqCst), 0);
    let logs = backend_state.logs.lock().unwrap().clone();
    assert!(logs.is_empty(), "unexpected coordinator logs: {logs:?}");

    let state_text = std::fs::read_to_string(store::state_file(&scratch.data_dir()))
        .expect("read persisted attachment state");
    let persisted: Value = serde_json::from_str(&state_text).expect("parse persisted state");
    let persisted_messages = persisted["messages"].as_array().expect("persisted messages");
    assert_eq!(persisted_messages.len(), 2);
    let persisted_attachments = persisted_messages[0]["attachments"]
        .as_array()
        .expect("persisted input attachments");
    assert_eq!(persisted_attachments.len(), 2);
    for attachment in persisted_attachments {
        let object = attachment.as_object().expect("attachment object");
        for key in object.keys() {
            assert!(
                matches!(key.as_str(), "kind" | "name" | "path" | "label" | "bytes"),
                "unexpected persisted attachment field: {key}"
            );
        }
        assert!(object.get("content").is_none());
        assert!(object.get("text").is_none());
    }
    assert_eq!(persisted_messages[0]["text"].as_str(), Some(prompt_text));
    let persisted_attachment_text =
        serde_json::to_string(persisted_attachments).expect("serialize persisted attachments");
    assert!(
        !persisted_attachment_text.contains(REAL_ATTACH_TOKEN),
        "attachment metadata must never carry file content"
    );
    assert!(
        !persisted_attachment_text.contains("iVBOR") && !persisted_attachment_text.contains("89504e47"),
        "attachment metadata must never carry image bytes"
    );
    assert!(
        !state_text.contains(API_KEY_DUMMY),
        "the dummy credential must never be persisted in state"
    );

    println!(
        "REAL-MODEL SUMMARY test=real_attachments provider={} model={} stop={} json_ok=true operations={} elapsed_ms={} input_tokens={} output_tokens={} reasoning_tokens={} text_len={} reply_len={} attachment_count={} attachment_section_present={} attachment_section_len={} user_attachments={} persisted_attachments={} prepare_calls=0 execute_calls=0 browser_calls=0 logs=0",
        turn.provider,
        turn.model,
        turn.stop_reason,
        if turn.op_kinds.is_empty() { "none".to_owned() } else { turn.op_kinds.join(",") },
        turn.elapsed_ms,
        turn.input_tokens,
        turn.output_tokens,
        turn.reasoning_tokens,
        turn.text_len,
        turn.reply_len,
        turn.attachment_count,
        turn.attachment_section_present,
        turn.attachment_section_len,
        attachments.len(),
        persisted_attachments.len()
    );
}
