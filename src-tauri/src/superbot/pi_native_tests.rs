//! Pi-native Anvi tests: Task 1 static host-extension contract plus Task 4
//! scripted runtime/wiring behavior. No real Pi child, user data or network
//! loopback is required here.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use anvil_catalog::runtime::bundled::BundledPi;
use serde_json::{Value, json};

use super::host;
use super::pi_runtime;
use super::pi_transport::{PiTransport, PiTransportEvent};
use super::store::InputAttachment;
use super::{Backend, ReasonRequest, Reasoner, Superbot};

const HOST_ASSET: &str = include_str!("../../assets/anvil-host/index.js");

/// Every bridge tool named by the Task 1 contract. The brief's prose says
/// "18", but the enumerated list, design and plan all name these 17 tools.
const HOST_TOOLS: [&str; 17] = [
    "anvil_app_capabilities",
    "anvil_app_read",
    "anvil_app_write",
    "anvil_browser_open",
    "anvil_browser_observe",
    "anvil_browser_text",
    "anvil_browser_html",
    "anvil_browser_act",
    "anvil_browser_close",
    "anvil_plan_get",
    "anvil_plan_update",
    "anvil_task_list",
    "anvil_ask_user",
    "anvil_goal_create",
    "anvil_goal_update",
    "anvil_pending_create",
    "anvil_pending_clear",
];

#[test]
fn host_extension_asset_registers_all_bridge_tools() {
    assert_eq!(
        HOST_ASSET.matches("pi.registerTool(bridgeTool({").count(),
        HOST_TOOLS.len(),
        "extension must register exactly the listed bridge tools"
    );

    // Tool objects are the only place in the asset with a `name: "..."` line,
    // so this pins the registered set and rejects extra or renamed tools.
    let mut registered: Vec<String> = HOST_ASSET
        .lines()
        .filter_map(|line| line.trim().strip_prefix("name: \""))
        .map(|rest| rest.split('"').next().unwrap_or("").to_string())
        .collect();
    registered.sort();
    let mut expected: Vec<String> = HOST_TOOLS.iter().map(|name| name.to_string()).collect();
    expected.sort();
    assert_eq!(registered, expected, "registered tool names must match the contract");

    // Every tool needs a snippet that names it so Pi can surface the contract
    // without a giant system prompt.
    for name in HOST_TOOLS {
        let marker = format!("promptSnippet: \"{name}(");
        assert!(
            HOST_ASSET.contains(&marker),
            "tool {name} must have a promptSnippet naming it"
        );
    }

    assert!(HOST_ASSET.contains("export default function anvilHostExtension(pi)"));
    assert!(HOST_ASSET.contains("process.env.ANVIL_HOST_BRIDGE_URL"));
    assert!(HOST_ASSET.contains("process.env.ANVIL_HOST_BRIDGE_TOKEN"));
    assert!(HOST_ASSET.contains("Anvil host bridge is not configured"));
    assert!(HOST_ASSET.contains("Authorization"));
    assert!(HOST_ASSET.contains("Bearer "));
    assert!(HOST_ASSET.contains("requestId:"));
    assert!(HOST_ASSET.contains("app.capabilities"));
    assert!(HOST_ASSET.contains("owned isolated page"));
    assert!(HOST_ASSET.contains("never shared tabs"));
    assert!(HOST_ASSET.contains("observe before act"));
}

#[test]
fn host_extension_asset_posts_to_tool_endpoint_not_bare_base_url() {
    // The bridge serves only `POST /tool`, and the wrapper must use node:http
    // instead of Node fetch so a long pending approval card cannot hit the
    // undici default ~5-minute headers/body timeout.
    assert!(
        HOST_ASSET.contains("import http from \"node:http\";"),
        "host extension must use node:http for the loopback bridge request"
    );
    assert!(
        !HOST_ASSET.contains("fetch("),
        "host extension must not use Node fetch for bridge requests"
    );
    assert!(
        HOST_ASSET.contains(r#"const endpoint = `${config.url.replace(/\/+$/, "")}/tool`;"#),
        "host extension must join the configured base URL with /tool"
    );
    assert!(
        HOST_ASSET.contains("http.request(endpoint, {"),
        "host extension must post to the /tool endpoint"
    );
    assert!(
        !HOST_ASSET.contains("http.request(config.url"),
        "host extension must not post to the bare bridge base URL"
    );
}

#[test]
fn host_extension_asset_has_no_legacy_agent_or_envelope_instructions() {
    for forbidden in [
        "background_worker",
        "agent.spawn",
        "agent_spawn",
        "superbot",
        "tool_calls",
        "JSON envelope",
        "json envelope",
    ] {
        assert!(
            !HOST_ASSET.contains(forbidden),
            "host extension asset must not mention legacy or envelope text: {forbidden}"
        );
    }
}

// ---------------------------------------------------------------------------
// Scripted native runtime doubles
// ---------------------------------------------------------------------------

const TEST_NOW: i64 = 1_800_000_000_000;

fn test_dir(label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "anvil-pi-native-{label}-{}-{stamp}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create test dir");
    dir
}

fn wait_until<F: FnMut() -> bool>(mut check: F, timeout_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        if check() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct NativeInspect {
    logs: Mutex<Vec<String>>,
    streams: Mutex<Vec<Value>>,
    busy: Mutex<Vec<Option<String>>>,
    notifications: Mutex<Vec<(String, String)>>,
    conclusions: Mutex<Vec<String>>,
    emits: AtomicUsize,
    bundled_pi: Mutex<Option<Result<Arc<BundledPi>, String>>>,
}

struct NativeBackend {
    inspect: Arc<NativeInspect>,
}

impl NativeBackend {
    fn new() -> (Arc<Self>, Arc<NativeInspect>) {
        let inspect = Arc::new(NativeInspect {
            logs: Mutex::new(Vec::new()),
            streams: Mutex::new(Vec::new()),
            busy: Mutex::new(Vec::new()),
            notifications: Mutex::new(Vec::new()),
            conclusions: Mutex::new(Vec::new()),
            emits: AtomicUsize::new(0),
            bundled_pi: Mutex::new(None),
        });
        (
            Arc::new(Self {
                inspect: Arc::clone(&inspect),
            }),
            inspect,
        )
    }
}

impl Backend for NativeBackend {
    fn catalog(&self) -> Value {
        json!({ "actions": [] })
    }

    fn context(&self, _query: &str) -> Value {
        json!({})
    }

    fn prepare(&self, _name: &str, _args: &Value) -> Result<Value, String> {
        Err("unused in native tests".into())
    }

    fn execute(&self, _prepared: &Value, _approved: bool) -> Result<Value, String> {
        Err("unused in native tests".into())
    }

    fn browser_run(
        &self,
        _goal: &str,
        _control: &std::sync::mpsc::Receiver<Value>,
        _progress: &mut dyn FnMut(Value),
    ) -> Result<Value, String> {
        Err("unused in native tests".into())
    }

    fn emit_changed(&self) {
        self.inspect.emits.fetch_add(1, Ordering::SeqCst);
    }

    fn emit_stream(&self, payload: Value) {
        self.inspect.streams.lock().unwrap().push(payload);
    }

    fn emit_busy(&self, operation: Option<&str>) {
        self.inspect
            .busy
            .lock()
            .unwrap()
            .push(operation.map(str::to_string));
    }

    fn bundled_pi(&self) -> Result<Arc<BundledPi>, String> {
        match self.inspect.bundled_pi.lock().unwrap().clone() {
            Some(result) => result,
            None => Err("fake backend has no bundled pi".into()),
        }
    }

    fn any_chat_running(&self) -> bool {
        false
    }

    fn log(&self, line: &str) {
        self.inspect.logs.lock().unwrap().push(line.to_string());
    }

    fn notify_assistant(&self, message_id: &str, text: &str) {
        self.inspect
            .notifications
            .lock()
            .unwrap()
            .push((message_id.to_string(), text.to_string()));
    }

    fn record_conclusion(&self, text: &str) {
        self.inspect.conclusions.lock().unwrap().push(text.to_string());
    }
}

struct PanicReasoner {
    calls: Arc<AtomicUsize>,
}

impl Reasoner for PanicReasoner {
    fn reason(&self, _request: &ReasonRequest) -> Result<String, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("legacy JSON reasoner must not be called in native mode");
    }
}

struct FakeTransport {
    events: Mutex<VecDeque<PiTransportEvent>>,
    prompts: Mutex<Vec<(String, Vec<Value>)>>,
    steers: Mutex<Vec<(String, Vec<Value>)>>,
    ui_responses: Mutex<Vec<Value>>,
    aborts: AtomicUsize,
    shutdowns: AtomicUsize,
    closed: AtomicBool,
    fail_prompt: AtomicBool,
    prompt_tx: Mutex<Option<mpsc::Sender<()>>>,
    on_abort: Mutex<Vec<PiTransportEvent>>,
}

impl FakeTransport {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            events: Mutex::new(VecDeque::new()),
            prompts: Mutex::new(Vec::new()),
            steers: Mutex::new(Vec::new()),
            ui_responses: Mutex::new(Vec::new()),
            aborts: AtomicUsize::new(0),
            shutdowns: AtomicUsize::new(0),
            closed: AtomicBool::new(false),
            fail_prompt: AtomicBool::new(false),
            prompt_tx: Mutex::new(None),
            on_abort: Mutex::new(Vec::new()),
        })
    }

    fn with_prompt_signal() -> (Arc<Self>, mpsc::Receiver<()>) {
        let transport = Self::new();
        let (tx, rx) = mpsc::channel();
        *transport.prompt_tx.lock().unwrap() = Some(tx);
        (transport, rx)
    }

    fn push(&self, value: Value) {
        self.events
            .lock()
            .unwrap()
            .push_back(PiTransportEvent::Record(value));
    }

    fn push_closed(&self, reason: &str) {
        self.events.lock().unwrap().push_back(
            PiTransportEvent::Closed(reason.to_string()),
        );
    }

    fn on_abort_push(&self, value: Value) {
        self.on_abort
            .lock()
            .unwrap()
            .push(PiTransportEvent::Record(value));
    }
}

impl PiTransport for FakeTransport {
    fn prompt(&self, message: &str, images: &[Value]) -> Result<(), String> {
        if self.fail_prompt.load(Ordering::SeqCst) {
            return Err("prompt write failed".into());
        }
        self.prompts
            .lock()
            .unwrap()
            .push((message.to_string(), images.to_vec()));
        if let Some(tx) = self.prompt_tx.lock().unwrap().take() {
            let _ = tx.send(());
        }
        Ok(())
    }

    fn steer(&self, message: &str, images: &[Value]) -> Result<(), String> {
        self.steers
            .lock()
            .unwrap()
            .push((message.to_string(), images.to_vec()));
        Ok(())
    }

    fn abort(&self) -> Result<(), String> {
        self.aborts.fetch_add(1, Ordering::SeqCst);
        let pending = std::mem::take(&mut *self.on_abort.lock().unwrap());
        if !pending.is_empty() {
            let mut events = self.events.lock().unwrap();
            for event in pending {
                events.push_back(event);
            }
        }
        Ok(())
    }

    fn respond_ui(&self, response: Value) -> Result<(), String> {
        if !response.is_object() {
            return Err("pi rpc ui response must be a JSON object".into());
        }
        self.ui_responses.lock().unwrap().push(response);
        Ok(())
    }

    fn recv_timeout(&self, _timeout: Duration) -> Option<PiTransportEvent> {
        self.events.lock().unwrap().pop_front()
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn shutdown(&self) {
        self.shutdowns.fetch_add(1, Ordering::SeqCst);
        self.closed.store(true, Ordering::SeqCst);
    }
}

fn fixture_bundle(root: &Path, data_dir: &Path) -> BundledPi {
    BundledPi {
        root: root.to_path_buf(),
        node: root.join("node"),
        cli: root.join("cli.js"),
        pi_ai: root.join("pi-ai"),
        subagent_source: root.join("subagent"),
        package_dir: root.join("pi"),
        subagents: root.join("pi-subagents"),
        subagents_entry: root.join("pi-subagents").join("index.js"),
        subagents_license_file: root.join("pi-subagents").join("LICENSE"),
        pi_license: "MIT".into(),
        subagents_version: "0.91.0".into(),
        subagents_license: "MIT".into(),
        agent_dir: data_dir.to_path_buf(),
        skill_root: data_dir.join("skill"),
        node_version: "24.16.0".into(),
        pi_version: "1.11.0".into(),
        target: "win-x64".into(),
    }
}

struct NativeFixture {
    superbot: Arc<Superbot>,
    inspect: Arc<NativeInspect>,
    transport: Arc<FakeTransport>,
    reasoner_calls: Arc<AtomicUsize>,
    dir: PathBuf,
}

impl NativeFixture {
    fn new(label: &str) -> Self {
        Self::with_transport(label, FakeTransport::new())
    }

    fn with_transport(label: &str, transport: Arc<FakeTransport>) -> Self {
        let dir = test_dir(label);
        let (backend, inspect) = NativeBackend::new();
        let reasoner_calls = Arc::new(AtomicUsize::new(0));
        let reasoner = Arc::new(PanicReasoner {
            calls: Arc::clone(&reasoner_calls),
        });
        let superbot = Superbot::new_native(dir.join("data"), backend, reasoner, TEST_NOW);
        superbot.set_pi_transport_for_test(Arc::clone(&transport) as Arc<dyn PiTransport>);
        Self {
            superbot,
            inspect,
            transport,
            reasoner_calls,
            dir,
        }
    }

    fn cleanup(self) {
        self.superbot.shutdown();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn input(text: &str, attachments: Vec<InputAttachment>) -> super::QueuedInput {
    super::QueuedInput {
        text: text.to_string(),
        at: TEST_NOW,
        attachments,
        message_id: Some("msg-user-test".into()),
    }
}

fn assistant_end(text: &str) -> Value {
    json!({
        "type": "message_end",
        "message": {
            "role": "assistant",
            "content": [{ "type": "text", "text": text }],
            "stopReason": "stop",
        }
    })
}

fn snapshot(superbot: &Superbot) -> Value {
    superbot.snapshot(TEST_NOW).expect("snapshot")
}

fn role_texts(snap: &Value, role: &str) -> Vec<String> {
    snap["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"].as_str() == Some(role))
        .map(|message| message["text"].as_str().unwrap_or("").to_string())
        .collect()
}

fn wait_idle(superbot: &Superbot) {
    assert!(
        wait_until(
            || snapshot(superbot)["busy"].as_bool() == Some(false),
            3_000
        ),
        "superbot did not become idle: {}",
        snapshot(superbot)
    );
}

fn hex_bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).expect("hex"))
        .collect()
}

fn decode_base64(input: &str) -> Vec<u8> {
    let table = |byte: u8| -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::new();
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in input.bytes() {
        if byte == b'=' {
            break;
        }
        let Some(value) = table(byte) else {
            continue;
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xFF) as u8);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Runtime behavior
// ---------------------------------------------------------------------------

#[test]
fn plain_text_reply_commits_without_json_parse_error_and_streams() {
    let fixture = NativeFixture::new("plain");
    fixture
        .transport
        .push(json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
    fixture.transport.push(json!({
        "type": "message_update",
        "assistantMessageEvent": { "type": "text_delta", "delta": "你好！" }
    }));
    fixture.transport.push(assistant_end("你好！"));
    fixture.transport.push(json!({"type": "agent_settled"}));

    pi_runtime::run_turn(&fixture.superbot, &input("打个招呼", vec![]));

    let snap = snapshot(&fixture.superbot);
    assert_eq!(role_texts(&snap, "assistant"), vec!["你好！"]);
    assert!(role_texts(&snap, "system").is_empty());
    assert!(snap["busyOperation"].is_null());
    assert_eq!(fixture.reasoner_calls.load(Ordering::SeqCst), 0);

    let streams = fixture.inspect.streams.lock().unwrap();
    let delta_payload = streams
        .iter()
        .find(|payload| payload["done"] == json!(false))
        .expect("stream delta emitted");
    assert_eq!(delta_payload["text"], json!("你好！"));
    assert_eq!(delta_payload["delta"], json!("你好！"));
    assert!(delta_payload["streamId"].as_str().is_some());
    assert!(delta_payload["turnId"].as_str().is_some());
    assert!(streams.iter().any(|payload| payload["done"] == json!(true)));
    drop(streams);
    {
        let notifications = fixture.inspect.notifications.lock().unwrap();
        assert_eq!(notifications.len(), 1);
        assert_eq!(notifications[0].1, "你好！");
    }
    assert_eq!(fixture.inspect.conclusions.lock().unwrap().as_slice(), ["你好！"]);
    fixture.cleanup();
}

#[test]
fn provider_error_appends_bounded_system_message_and_settles() {
    let fixture = NativeFixture::new("provider-error");
    let huge = format!("provider exploded {}", "x".repeat(2000));
    fixture
        .transport
        .push(json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
    fixture.transport.push(json!({
        "type": "message_end",
        "message": {
            "role": "assistant",
            "content": [{"type":"text","text":"partial"}],
            "stopReason": "error",
            "errorMessage": huge,
        }
    }));
    fixture.transport.push(json!({"type": "agent_settled"}));

    pi_runtime::run_turn(&fixture.superbot, &input("hi", vec![]));

    let snap = snapshot(&fixture.superbot);
    assert!(role_texts(&snap, "assistant").is_empty());
    let systems = role_texts(&snap, "system");
    assert_eq!(systems.len(), 1, "{systems:?}");
    assert!(systems[0].starts_with("superbot: 模型推理失败："), "{}", systems[0]);
    assert!(
        systems[0].chars().count() <= pi_runtime::MAX_SYSTEM_ERROR_CHARS,
        "{}",
        systems[0]
    );
    assert!(snap["busyOperation"].is_null());
    assert!(fixture.inspect.notifications.lock().unwrap().is_empty());
    fixture.cleanup();
}

#[test]
fn steering_sends_pi_steer_and_preserves_user_message_order() {
    let (transport, prompt_rx) = FakeTransport::with_prompt_signal();
    let fixture = NativeFixture::with_transport("steering", transport);
    fixture
        .superbot
        .command(json!({"type": "send", "text": "第一句"}), TEST_NOW)
        .expect("first send");
    prompt_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("prompt reached transport");

    fixture
        .superbot
        .command(json!({"type": "send", "text": "补充要求"}), TEST_NOW + 1)
        .expect("steer send");
    assert!(
        wait_until(|| !fixture.transport.steers.lock().unwrap().is_empty(), 3_000),
        "runtime did not send steer"
    );
    let steers = fixture.transport.steers.lock().unwrap();
    assert_eq!(steers.len(), 1);
    assert_eq!(steers[0].0, "补充要求");
    drop(steers);

    fixture.transport.push(assistant_end("已处理补充"));
    fixture.transport.push(json!({"type": "agent_settled"}));
    wait_idle(&fixture.superbot);

    let snap = snapshot(&fixture.superbot);
    assert_eq!(role_texts(&snap, "user"), vec!["第一句", "补充要求"]);
    assert_eq!(role_texts(&snap, "assistant"), vec!["已处理补充"]);
    let roles: Vec<String> = snap["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|message| message["role"].as_str().unwrap_or("").to_string())
        .collect();
    assert_eq!(roles, vec!["user", "user", "assistant"]);
    fixture.cleanup();
}

#[test]
fn stop_sends_abort_and_agent_settled_finishes_quietly() {
    let (transport, prompt_rx) = FakeTransport::with_prompt_signal();
    transport.on_abort_push(json!({"type": "agent_settled"}));
    let fixture = NativeFixture::with_transport("stop", transport);
    fixture
        .superbot
        .command(json!({"type": "send", "text": "长任务"}), TEST_NOW)
        .expect("send");
    prompt_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("prompt reached transport");

    fixture.superbot.agent_cancel.store(true, Ordering::SeqCst);
    wait_idle(&fixture.superbot);

    assert_eq!(fixture.transport.aborts.load(Ordering::SeqCst), 1);
    let snap = snapshot(&fixture.superbot);
    assert!(role_texts(&snap, "system").is_empty(), "{}", snap);
    assert!(role_texts(&snap, "assistant").is_empty());
    assert!(snap["busyOperation"].is_null());
    fixture.cleanup();
}

#[test]
fn subagent_tool_events_create_and_complete_task_with_bounded_detail() {
    let fixture = NativeFixture::new("subagent");
    let long_progress = format!("progress {}", "长".repeat(1500));
    fixture.transport.push(json!({
        "type": "tool_execution_start",
        "toolCallId": "call-1",
        "toolName": "subagent",
        "args": { "label": "research", "task": "delegate research" }
    }));
    fixture.transport.push(json!({
        "type": "tool_execution_update",
        "toolCallId": "call-1",
        "partialResult": { "content": [{ "type": "text", "text": long_progress }] }
    }));
    fixture
        .superbot
        .command(json!({"type": "send", "text": "delegate"}), TEST_NOW)
        .expect("send");
    assert!(
        wait_until(
            || {
                let snap = snapshot(&fixture.superbot);
                snap["tasks"][0]["detail"]
                    .as_str()
                    .is_some_and(|detail| detail.contains("progress"))
            },
            3_000
        ),
        "update detail was not projected: {}",
        snapshot(&fixture.superbot)
    );
    let snap = snapshot(&fixture.superbot);
    let task = &snap["tasks"][0];
    assert_eq!(task["kind"], json!("subagent"));
    assert_eq!(task["status"], json!("running"));
    assert_eq!(task["title"], json!("research"));
    assert!(
        task["detail"].as_str().unwrap().chars().count()
            <= pi_runtime::MAX_TASK_DETAIL_CHARS
    );

    fixture.transport.push(json!({
        "type": "tool_execution_end",
        "toolCallId": "call-1",
        "toolName": "subagent",
        "isError": false,
        "result": { "content": [{ "type": "text", "text": "final result" }] }
    }));
    fixture.transport.push(json!({"type": "agent_settled"}));
    wait_idle(&fixture.superbot);
    let snap = snapshot(&fixture.superbot);
    assert_eq!(snap["tasks"][0]["status"], json!("completed"));
    assert_eq!(snap["tasks"][0]["detail"], json!("final result"));
    fixture.cleanup();
}

#[test]
fn async_subagent_results_keep_running_and_status_tools_do_not_create_tasks() {
    let fixture = NativeFixture::new("subagent-async");
    fixture.transport.push(json!({
        "type": "tool_execution_start",
        "toolCallId": "call-async",
        "toolName": "subagent",
        "args": { "label": "background", "async": true, "task": "run in background" }
    }));
    fixture.transport.push(json!({
        "type": "tool_execution_end",
        "toolCallId": "call-async",
        "toolName": "subagent",
        "isError": false,
        "result": {
            "content": [{ "type": "text", "text": "started in background" }],
            "details": { "runId": "run-1" }
        }
    }));
    fixture.transport.push(json!({
        "type": "tool_execution_start",
        "toolCallId": "call-marker",
        "toolName": "subagent",
        "args": { "label": "marker", "task": "marker task" }
    }));
    fixture.transport.push(json!({
        "type": "tool_execution_end",
        "toolCallId": "call-marker",
        "toolName": "subagent",
        "isError": false,
        "result": { "content": [], "details": { "asyncId": "async-2" } }
    }));
    fixture.transport.push(json!({
        "type": "tool_execution_start",
        "toolCallId": "call-text",
        "toolName": "subagent",
        "args": { "label": "text-only", "task": "text marker task" }
    }));
    fixture.transport.push(json!({
        "type": "tool_execution_end",
        "toolCallId": "call-text",
        "toolName": "subagent",
        "isError": false,
        "result": {
            "content": [{ "type": "text", "text": "started in background running runId asyncId" }]
        }
    }));
    fixture.transport.push(json!({
        "type": "tool_execution_start",
        "toolCallId": "call-status",
        "toolName": "subagent_status",
        "args": { "taskId": "run-1" }
    }));
    fixture.transport.push(json!({
        "type": "tool_execution_end",
        "toolCallId": "call-status",
        "toolName": "subagent_status",
        "isError": false,
        "result": { "content": [{ "type": "text", "text": "running" }] }
    }));
    fixture.transport.push(json!({"type": "agent_settled"}));

    pi_runtime::run_turn(&fixture.superbot, &input("delegate", vec![]));

    let snap = snapshot(&fixture.superbot);
    let tasks = snap["tasks"].as_array().expect("tasks");
    assert_eq!(tasks.len(), 3, "{snap}");
    assert_eq!(tasks[0]["status"], json!("running"));
    assert_eq!(tasks[1]["status"], json!("running"));
    assert_eq!(tasks[1]["title"], json!("marker"));
    assert_eq!(tasks[2]["title"], json!("text-only"));
    assert_eq!(tasks[2]["status"], json!("completed"));
    fixture.cleanup();
}

#[test]
fn compaction_end_updates_context_compaction_snapshot() {
    let fixture = NativeFixture::new("compaction");
    fixture.transport.push(assistant_end("compacted source"));
    fixture.transport.push(json!({"type": "compaction_start", "reason": "auto"}));
    let summary = format!("compact summary {}", "长".repeat(3500));
    fixture.transport.push(json!({
        "type": "compaction_end",
        "reason": "auto",
        "aborted": false,
        "result": { "summary": summary }
    }));
    fixture.transport.push(json!({"type": "agent_settled"}));

    pi_runtime::run_turn(&fixture.superbot, &input("go on", vec![]));

    let snap = snapshot(&fixture.superbot);
    let context = &snap["context"]["summary"];
    assert!(context["text"].as_str().unwrap().starts_with("compact summary"));
    assert!(
        context["text"].as_str().unwrap().chars().count()
            <= super::store::CONTEXT_SUMMARY_MAX_CHARS
    );
    assert_eq!(context["trigger"], json!("auto"));
    assert_eq!(context["updatedAt"], json!(TEST_NOW));
    assert_eq!(context["throughMessageId"], snap["messages"][0]["id"]);
    let compactions = snap["context"]["compactions"].as_array().expect("compactions");
    assert_eq!(compactions.len(), 1);
    assert_eq!(compactions[0]["trigger"], json!("auto"));
    assert_eq!(compactions[0]["throughMessageId"], snap["messages"][0]["id"]);
    assert_eq!(
        compactions[0]["afterChars"],
        json!(context["text"].as_str().unwrap().chars().count() as u64)
    );
    assert!(snap["busyOperation"].is_null());
    fixture.cleanup();
}

#[test]
fn extension_dialog_request_is_cancelled_fail_closed() {
    let fixture = NativeFixture::new("extension-ui");
    fixture.transport.push(json!({
        "type": "extension_ui_request",
        "id": "notify-1",
        "method": "notify",
        "message": "hello notify"
    }));
    fixture.transport.push(json!({
        "type": "extension_ui_request",
        "id": "dlg-1",
        "method": "confirm",
        "title": "approve?"
    }));
    fixture.transport.push(json!({
        "type": "extension_ui_request",
        "id": "dlg-2",
        "method": "input",
        "prompt": "value?"
    }));
    fixture.transport.push(json!({
        "type": "extension_ui_request",
        "id": "status-1",
        "method": "setStatus",
        "status": "working"
    }));
    fixture.transport.push(json!({"type": "agent_settled"}));

    pi_runtime::run_turn(&fixture.superbot, &input("hi", vec![]));

    let responses = fixture.transport.ui_responses.lock().unwrap();
    assert_eq!(responses.len(), 2, "{responses:?}");
    assert_eq!(responses[0]["type"], json!("extension_ui_response"));
    assert_eq!(responses[0]["id"], json!("dlg-1"));
    assert_eq!(responses[0]["cancelled"], json!(true));
    assert_eq!(responses[1]["id"], json!("dlg-2"));
    assert_eq!(responses[1]["cancelled"], json!(true));
    let logs = fixture.inspect.logs.lock().unwrap();
    assert!(logs.iter().any(|line| line.contains("hello notify")));
    assert!(
        logs.iter()
            .any(|line| line.contains("fail-closed") && line.contains("confirm"))
    );
    drop(logs);
    drop(responses);
    fixture.cleanup();
}

#[test]
fn native_superbot_does_not_call_old_json_reasoner() {
    let fixture = NativeFixture::new("no-old-reasoner");
    fixture.transport.push(assistant_end("native reply"));
    fixture.transport.push(json!({"type": "agent_settled"}));

    pi_runtime::run_turn(&fixture.superbot, &input("hello", vec![]));

    assert_eq!(fixture.reasoner_calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        role_texts(&snapshot(&fixture.superbot), "assistant"),
        vec!["native reply"]
    );
    fixture.cleanup();
}

#[test]
fn native_constructor_and_shutdown_are_idempotent_and_legacy_constructor_unchanged() {
    let dir = test_dir("constructors");
    let (backend, _inspect) = NativeBackend::new();
    let backend: Arc<dyn Backend> = backend;
    let calls = Arc::new(AtomicUsize::new(0));
    let reasoner: Arc<dyn Reasoner> = Arc::new(PanicReasoner {
        calls: Arc::clone(&calls),
    });

    let legacy = Superbot::new(dir.join("legacy"), Arc::clone(&backend), Arc::clone(&reasoner), TEST_NOW);
    assert!(!legacy.is_native_agent());
    legacy.shutdown();
    legacy.shutdown();

    let native = Superbot::new_native(dir.join("native"), backend, reasoner, TEST_NOW);
    assert!(native.is_native_agent());
    let transport = FakeTransport::new();
    let transport_dyn: Arc<dyn PiTransport> = Arc::clone(&transport) as Arc<dyn PiTransport>;
    native.set_pi_transport_for_test(transport_dyn);
    native.shutdown();
    native.shutdown();
    assert_eq!(transport.shutdowns.load(Ordering::SeqCst), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ensure_pi_transport_without_config_fails_honestly() {
    let dir = test_dir("unconfigured");
    let (backend, _inspect) = NativeBackend::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let reasoner = Arc::new(PanicReasoner { calls });
    let superbot = Superbot::new_native(dir.join("data"), backend, reasoner, TEST_NOW);
    let error = match superbot.ensure_pi_transport() {
        Err(error) => error,
        Ok(_) => panic!("unconfigured transport must fail closed"),
    };
    assert_eq!(error, "Anvi Pi runtime is not configured");

    pi_runtime::run_turn(&superbot, &input("hi", vec![]));
    let snap = snapshot(&superbot);
    let systems = role_texts(&snap, "system");
    assert_eq!(systems.len(), 1);
    assert!(systems[0].contains("Pi 会话不可用"), "{}", systems[0]);
    assert!(systems[0].contains("not configured"), "{}", systems[0]);
    assert!(snap["busyOperation"].is_null());
    superbot.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prompt_rejected_response_settles_without_hanging() {
    let fixture = NativeFixture::new("prompt-rejected");
    fixture.transport.push(json!({
        "type": "response",
        "id": "req-1",
        "command": "prompt",
        "success": false,
        "error": "busy session"
    }));

    pi_runtime::run_turn(&fixture.superbot, &input("hello", vec![]));

    let snap = snapshot(&fixture.superbot);
    let systems = role_texts(&snap, "system");
    assert_eq!(systems.len(), 1);
    assert_eq!(systems[0], "superbot: Pi 拒绝消息：busy session");
    assert!(snap["busyOperation"].is_null());
    fixture.cleanup();
}

#[test]
fn attachment_images_become_base64_pi_blocks() {
    let fixture = NativeFixture::new("attachments");
    const RED_PNG_HEX: &str = "89504e470d0a1a0a0000000d4948445200000040000000400802000000250be6890000004b4944415478daedcf410900000800b1eb5f5a23f816062bb0a65e4b4040404040404040404040404040404040404040404040404040404040404040404040404040404040404040404040e0b2a9dcf0e260e8b9f70000000049454e44ae426082";
    let bytes = hex_bytes(RED_PNG_HEX);
    let work = fixture.dir.join("work");
    std::fs::create_dir_all(&work).expect("work dir");
    let image_path = work.join("red shot.png");
    std::fs::write(&image_path, &bytes).expect("write png");
    let canonical = std::fs::canonicalize(&image_path).expect("canonical");
    let attachment = InputAttachment {
        kind: "file".into(),
        name: "red shot.png".into(),
        path: canonical.to_string_lossy().into_owned(),
        label: None,
        bytes: Some(bytes.len() as u64),
    };
    fixture.transport.push(assistant_end("收到图片"));
    fixture.transport.push(json!({"type": "agent_settled"}));

    pi_runtime::run_turn(&fixture.superbot, &input("看看图", vec![attachment]));

    let prompts = fixture.transport.prompts.lock().unwrap();
    assert_eq!(prompts.len(), 1);
    let (prompt_text, images) = &prompts[0];
    assert!(prompt_text.contains("【用户附件】"), "{prompt_text}");
    assert!(prompt_text.contains(&canonical.to_string_lossy().to_string()));
    assert_eq!(images.len(), 1, "{images:?}");
    assert_eq!(images[0]["type"], json!("image"));
    assert_eq!(images[0]["mimeType"], json!("image/png"));
    let data = images[0]["data"].as_str().expect("base64 data");
    assert!(!data.is_empty());
    assert_eq!(decode_base64(data), bytes);
    assert!(!prompt_text.contains(data), "image bytes must not be inlined in prompt");
    drop(prompts);
    fixture.cleanup();
}

#[test]
fn host_bridge_wiring_sets_launch_config_without_logging_token() {
    let dir = test_dir("host-wiring");
    let data_dir = dir.join("data");
    std::fs::create_dir_all(&data_dir).expect("data dir");
    let (backend, inspect) = NativeBackend::new();
    let bundle = Arc::new(fixture_bundle(&dir.join("bundle"), &data_dir));
    *inspect.bundled_pi.lock().unwrap() = Some(Ok(bundle));
    let calls = Arc::new(AtomicUsize::new(0));
    let reasoner = Arc::new(PanicReasoner { calls });
    let backend_dyn: Arc<dyn Backend> = backend.clone();
    let superbot = Superbot::new_native(
        data_dir.clone(),
        Arc::clone(&backend_dyn),
        reasoner,
        TEST_NOW,
    );

    let bridge =
        host::start_native_host_bridge(&superbot, &backend_dyn, &data_dir).expect("bridge starts");
    let config = superbot
        .pi_launch
        .lock()
        .unwrap()
        .clone()
        .expect("launch config installed");
    assert_eq!(config.data_dir, data_dir);
    assert_eq!(config.bridge_url, bridge.url);
    assert_eq!(config.bridge_token, bridge.token);
    assert!(!config.bridge_url.is_empty());
    assert!(!config.bridge_token.is_empty());
    let logs = inspect.logs.lock().unwrap();
    assert!(
        logs.iter()
            .any(|line| line == "superbot: pi-native host bridge ready"),
        "{logs:?}"
    );
    assert!(
        logs.iter().all(|line| !line.contains(&bridge.token)),
        "bridge token must never reach logs"
    );
    drop(logs);
    bridge.shutdown();
    superbot.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn closed_transport_event_reports_bounded_system_error_and_clears_busy() {
    let fixture = NativeFixture::new("closed");
    fixture
        .transport
        .push_closed(&format!("stdout closed {}", "x".repeat(2000)));

    pi_runtime::run_turn(&fixture.superbot, &input("hi", vec![]));

    let snap = snapshot(&fixture.superbot);
    let systems = role_texts(&snap, "system");
    assert_eq!(systems.len(), 1, "{systems:?}");
    assert!(systems[0].starts_with("superbot: Pi 会话已断开："));
    assert!(
        systems[0].chars().count() <= pi_runtime::MAX_SYSTEM_ERROR_CHARS,
        "{}",
        systems[0]
    );
    assert!(snap["busyOperation"].is_null());
    fixture.cleanup();
}

#[test]
fn stop_marks_subagent_task_stopped_and_late_tool_end_cannot_overwrite_it() {
    let (transport, prompt_rx) = FakeTransport::with_prompt_signal();
    let fixture = NativeFixture::with_transport("stop-subagent", transport);
    fixture.transport.on_abort_push(json!({
        "type": "tool_execution_end",
        "toolCallId": "call-stop",
        "toolName": "subagent",
        "isError": false,
        "result": { "content": [{ "type": "text", "text": "late completion" }] }
    }));
    fixture.transport.on_abort_push(json!({"type": "agent_settled"}));
    fixture.transport.push(json!({
        "type": "tool_execution_start",
        "toolCallId": "call-stop",
        "toolName": "subagent",
        "args": { "label": "worker", "task": "do work" }
    }));

    fixture
        .superbot
        .command(json!({"type": "send", "text": "delegate"}), TEST_NOW)
        .expect("send");
    prompt_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("prompt reached transport");
    assert!(
        wait_until(
            || {
                let snap = snapshot(&fixture.superbot);
                snap["tasks"][0]["status"] == json!("running")
            },
            3_000
        ),
        "subagent task never started: {}",
        snapshot(&fixture.superbot)
    );

    fixture
        .superbot
        .command(json!({"type": "stop"}), TEST_NOW + 1)
        .expect("stop");
    wait_idle(&fixture.superbot);

    let snap = snapshot(&fixture.superbot);
    assert_eq!(snap["tasks"][0]["status"], json!("stopped"), "{snap}");
    assert_eq!(snap["tasks"][0]["detail"], json!("已停止"), "{snap}");
    fixture.cleanup();
}

#[test]
fn abort_timeout_resets_transport_and_next_turn_ignores_stale_events() {
    let dir = test_dir("abort-reset");
    let (backend, _inspect) = NativeBackend::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let reasoner = Arc::new(PanicReasoner { calls });
    let superbot = Superbot::new_native(dir.join("data"), backend, reasoner, TEST_NOW);
    let created: Arc<Mutex<Vec<Arc<FakeTransport>>>> = Arc::new(Mutex::new(Vec::new()));
    let created_for_factory = Arc::clone(&created);
    superbot.set_pi_transport_factory_for_test(Arc::new(move || {
        let transport = FakeTransport::new();
        created_for_factory.lock().unwrap().push(Arc::clone(&transport));
        Arc::clone(&transport) as Arc<dyn PiTransport>
    }));

    superbot
        .command(json!({"type": "send", "text": "first"}), TEST_NOW)
        .expect("first send");
    assert!(
        wait_until(
            || {
                created.lock().unwrap().first().is_some_and(|transport| {
                    !transport.prompts.lock().unwrap().is_empty()
                })
            },
            3_000
        ),
        "first prompt never reached transport"
    );
    let first = Arc::clone(&created.lock().unwrap()[0]);
    superbot.agent_cancel.store(true, Ordering::SeqCst);
    assert!(
        wait_until(
            || snapshot(&superbot)["busy"].as_bool() == Some(false),
            6_000
        ),
        "aborted turn did not time out and become idle: {}",
        snapshot(&superbot)
    );
    assert_eq!(first.shutdowns.load(Ordering::SeqCst), 1);
    assert!(superbot.pi_transport.read().unwrap().is_none());

    // A late record left in the old process queue must not settle the next turn.
    first.push(json!({"type": "agent_settled"}));
    superbot
        .command(json!({"type": "send", "text": "second"}), TEST_NOW + 1)
        .expect("second send");
    assert!(
        wait_until(|| created.lock().unwrap().len() == 2, 3_000),
        "next turn did not create a fresh transport"
    );
    let second = Arc::clone(&created.lock().unwrap()[1]);
    assert!(
        wait_until(|| !second.prompts.lock().unwrap().is_empty(), 3_000),
        "second prompt never reached fresh transport"
    );
    second.push(assistant_end("fresh reply"));
    second.push(json!({"type": "agent_settled"}));
    assert!(
        wait_until(
            || snapshot(&superbot)["busy"].as_bool() == Some(false),
            3_000
        ),
        "second turn did not settle: {}",
        snapshot(&superbot)
    );

    let snap = snapshot(&superbot);
    assert_eq!(role_texts(&snap, "assistant"), vec!["fresh reply"]);
    assert!(role_texts(&snap, "system").is_empty(), "{snap}");
    assert_eq!(first.prompts.lock().unwrap().len(), 1);
    superbot.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn disable_early_exit_resets_cached_transport() {
    let (transport, prompt_rx) = FakeTransport::with_prompt_signal();
    let fixture = NativeFixture::with_transport("disable-reset", transport);
    fixture
        .superbot
        .command(json!({"type": "send", "text": "long turn"}), TEST_NOW)
        .expect("send");
    prompt_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("prompt reached transport");

    fixture
        .superbot
        .command(json!({"type": "configure", "enabled": false}), TEST_NOW + 1)
        .expect("disable");
    wait_idle(&fixture.superbot);

    assert_eq!(fixture.transport.shutdowns.load(Ordering::SeqCst), 1);
    assert!(fixture.superbot.pi_transport.read().unwrap().is_none());
    assert!(role_texts(&snapshot(&fixture.superbot), "system").is_empty());
    fixture.cleanup();
}

#[test]
fn prompt_send_failure_resets_cached_transport() {
    let fixture = NativeFixture::new("prompt-fail-reset");
    fixture.transport.fail_prompt.store(true, Ordering::SeqCst);

    pi_runtime::run_turn(&fixture.superbot, &input("hi", vec![]));

    let snap = snapshot(&fixture.superbot);
    let systems = role_texts(&snap, "system");
    assert_eq!(systems.len(), 1, "{systems:?}");
    assert!(systems[0].contains("Pi 会话不可用"), "{}", systems[0]);
    assert!(systems[0].contains("prompt write failed"), "{}", systems[0]);
    assert_eq!(fixture.transport.shutdowns.load(Ordering::SeqCst), 1);
    assert!(fixture.superbot.pi_transport.read().unwrap().is_none());
    fixture.cleanup();
}

#[test]
fn record_native_compaction_respects_disabled_and_shutdown_guards() {
    let fixture = NativeFixture::new("compaction-guard");
    fixture
        .superbot
        .command(json!({"type": "configure", "enabled": false}), TEST_NOW)
        .expect("disable");
    fixture
        .superbot
        .record_native_compaction("late disabled summary", TEST_NOW);
    let snap = snapshot(&fixture.superbot);
    assert!(snap["context"]["summary"].is_null(), "{snap}");
    assert!(
        snap["context"]["compactions"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{snap}"
    );

    fixture.superbot.shutdown();
    fixture
        .superbot
        .record_native_compaction("late shutdown summary", TEST_NOW + 1);
    let snap = snapshot(&fixture.superbot);
    assert!(snap["context"]["summary"].is_null(), "{snap}");
    assert!(
        snap["context"]["compactions"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{snap}"
    );
    fixture.cleanup();
}

#[test]
fn late_tool_start_after_stop_does_not_create_orphan_task() {
    let (transport, prompt_rx) = FakeTransport::with_prompt_signal();
    let fixture = NativeFixture::with_transport("late-task", transport);
    fixture.transport.on_abort_push(json!({
        "type": "tool_execution_start",
        "toolCallId": "call-late",
        "toolName": "subagent",
        "args": { "label": "late", "task": "late task" }
    }));
    fixture.transport.on_abort_push(json!({"type": "agent_settled"}));
    fixture
        .superbot
        .command(json!({"type": "send", "text": "long turn"}), TEST_NOW)
        .expect("send");
    prompt_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("prompt reached transport");

    fixture.superbot.agent_cancel.store(true, Ordering::SeqCst);
    wait_idle(&fixture.superbot);

    let snap = snapshot(&fixture.superbot);
    assert!(
        snap["tasks"].as_array().unwrap().is_empty(),
        "late tool start must not create an orphan task: {snap}"
    );
    fixture.cleanup();
}

fn custom_subagent_notify(run_id: &str, status: &str, summary: &str) -> Value {
    json!({
        "role": "custom",
        "customType": "subagent-notify",
        "content": [{ "type": "text", "text": "异步 scout 子代理通知" }],
        "details": {
            "runs": [{
                "runId": run_id,
                "status": status,
                "summary": summary,
            }]
        }
    })
}

#[test]
fn sync_subagent_result_details_run_id_marks_task_completed() {
    let fixture = NativeFixture::new("sync-runid");
    fixture.transport.push(json!({
        "type": "tool_execution_start",
        "toolCallId": "call-sync",
        "toolName": "subagent",
        "args": { "label": "sync-scout", "task": "do sync work" }
    }));
    fixture.transport.push(json!({
        "type": "tool_execution_end",
        "toolCallId": "call-sync",
        "toolName": "subagent",
        "isError": false,
        "result": {
            "content": [{ "type": "text", "text": "sync result done" }],
            "details": { "mode": "single", "runId": "run-sync-1" }
        }
    }));
    fixture.transport.push(json!({"type": "agent_settled"}));

    pi_runtime::run_turn(&fixture.superbot, &input("delegate sync", vec![]));

    let snap = snapshot(&fixture.superbot);
    assert_eq!(snap["tasks"][0]["status"], json!("completed"), "{snap}");
    assert_eq!(snap["tasks"][0]["detail"], json!("sync result done"), "{snap}");
    assert_eq!(snap["busy"].as_bool(), Some(false), "{snap}");
    fixture.cleanup();
}

#[test]
fn async_subagent_stays_running_until_custom_notify_and_idle_wake_is_projected() {
    let fixture = NativeFixture::new("idle-wake");
    fixture
        .superbot
        .command(json!({"type": "send", "text": "delegate async"}), TEST_NOW)
        .expect("send");
    assert!(
        wait_until(|| !fixture.transport.prompts.lock().unwrap().is_empty(), 3_000),
        "prompt never reached transport"
    );
    fixture.transport.push(json!({
        "type": "tool_execution_start",
        "toolCallId": "call-async",
        "toolName": "subagent",
        "args": { "label": "scout", "task": "delegate research" }
    }));
    fixture.transport.push(json!({
        "type": "tool_execution_end",
        "toolCallId": "call-async",
        "toolName": "subagent",
        "isError": false,
        "result": {
            "content": [{ "type": "text", "text": "Async: scout [run-async-1] started" }],
            "details": {
                "mode": "single",
                "runId": "run-async-1",
                "asyncId": "async-1",
                "asyncDir": "/tmp/anvil-async-run"
            }
        }
    }));
    fixture.transport.push(assistant_end("已启动异步 scout 子代理"));
    fixture.transport.push(json!({"type": "agent_settled"}));

    assert!(
        wait_until(
            || role_texts(&snapshot(&fixture.superbot), "assistant").len() == 1,
            3_000
        ),
        "first turn never committed: {}",
        snapshot(&fixture.superbot)
    );
    let snap = snapshot(&fixture.superbot);
    assert_eq!(snap["tasks"][0]["status"], json!("running"), "{snap}");
    assert!(
        snap["tasks"][0]["detail"]
            .as_str()
            .unwrap_or("")
            .contains("run-async-1"),
        "{snap}"
    );

    // No new user send: the async completion arrives as an unsolicited idle run.
    fixture.transport.push(json!({
        "type": "message_start",
        "message": custom_subagent_notify("run-async-1", "completed", "scout 完成总结")
    }));
    fixture.transport.push(json!({
        "type": "message_end",
        "message": custom_subagent_notify("run-async-1", "completed", "scout 完成总结")
    }));
    fixture.transport.push(assistant_end("异步子代理完成"));
    fixture.transport.push(json!({"type": "agent_settled"}));

    assert!(
        wait_until(
            || {
                let snap = snapshot(&fixture.superbot);
                role_texts(&snap, "assistant").len() == 2
                    && snap["tasks"][0]["status"] == json!("completed")
                    && snap["busy"].as_bool() == Some(false)
            },
            3_000
        ),
        "idle wake was not projected: {}",
        snapshot(&fixture.superbot)
    );
    let snap = snapshot(&fixture.superbot);
    assert_eq!(
        role_texts(&snap, "assistant"),
        vec!["已启动异步 scout 子代理", "异步子代理完成"]
    );
    assert_eq!(snap["tasks"][0]["status"], json!("completed"), "{snap}");
    assert!(
        snap["tasks"][0]["detail"]
            .as_str()
            .unwrap_or("")
            .contains("scout 完成总结"),
        "{snap}"
    );
    assert_eq!(
        fixture.transport.prompts.lock().unwrap().len(),
        1,
        "idle wake must not send a second user prompt"
    );
    fixture.cleanup();
}

#[test]
fn idle_extension_ui_chatter_does_not_start_turns_or_append_messages() {
    let fixture = NativeFixture::new("idle-chatter");
    fixture.transport.push(json!({
        "type": "extension_ui_request",
        "id": "widget-1",
        "method": "setWidget",
        "widgetKey": "status",
        "widgetLines": ["working"]
    }));
    fixture.transport.push(json!({
        "type": "extension_ui_request",
        "id": "notify-1",
        "method": "notify",
        "message": "idle chatter notify"
    }));
    fixture.transport.push(json!({
        "type": "entry_appended",
        "entry": {}
    }));
    fixture.transport.push(json!({
        "type": "queue_update",
        "pending": []
    }));

    assert!(
        wait_until(
            || fixture
                .inspect
                .logs
                .lock()
                .unwrap()
                .iter()
                .any(|line| line.contains("idle chatter notify")),
            3_000
        ),
        "worker never consumed idle chatter: {:?}",
        fixture.inspect.logs.lock().unwrap()
    );
    assert!(
        wait_until(|| fixture.transport.events.lock().unwrap().is_empty(), 3_000),
        "idle chatter events remained queued"
    );
    let snap = snapshot(&fixture.superbot);
    assert!(
        snap["messages"].as_array().unwrap().is_empty(),
        "idle chatter must not append messages: {snap}"
    );
    assert!(snap["tasks"].as_array().unwrap().is_empty(), "{snap}");
    assert_eq!(snap["busy"].as_bool(), Some(false), "{snap}");
    assert!(snap["busyOperation"].is_null(), "{snap}");
    assert!(
        fixture.transport.prompts.lock().unwrap().is_empty(),
        "idle chatter must not prompt Pi"
    );
    assert!(!fixture.superbot.lock().in_reasoning);
    fixture.cleanup();
}

#[test]
fn idle_shutdown_or_stop_aborts_spontaneous_turn_quietly() {
    let fixture = NativeFixture::new("idle-stop");
    fixture
        .transport
        .on_abort_push(json!({"type": "agent_settled"}));
    fixture
        .transport
        .push(json!({"type": "message_start", "message": {"role": "assistant", "content": []}}));
    fixture.transport.push(json!({
        "type": "message_update",
        "assistantMessageEvent": { "type": "text_delta", "delta": "spontaneous partial" }
    }));
    assert!(
        wait_until(
            || !fixture.inspect.streams.lock().unwrap().is_empty(),
            3_000
        ),
        "idle spontaneous turn did not start streaming"
    );
    assert!(fixture.superbot.lock().in_reasoning);

    fixture
        .superbot
        .command(json!({"type": "stop"}), TEST_NOW)
        .expect("stop");
    assert!(
        wait_until(
            || snapshot(&fixture.superbot)["busy"].as_bool() == Some(false),
            3_000
        ),
        "idle spontaneous turn did not stop: {}",
        snapshot(&fixture.superbot)
    );
    assert!(fixture.transport.aborts.load(Ordering::SeqCst) >= 1);
    assert!(fixture.transport.shutdowns.load(Ordering::SeqCst) >= 1);
    let snap = snapshot(&fixture.superbot);
    assert!(role_texts(&snap, "system").is_empty(), "{snap}");
    assert!(role_texts(&snap, "assistant").is_empty(), "{snap}");
    assert!(snap["busyOperation"].is_null(), "{snap}");
    assert!(!fixture.superbot.lock().in_reasoning);
    assert!(
        fixture
            .inspect
            .streams
            .lock()
            .unwrap()
            .iter()
            .any(|payload| payload["done"] == json!(true)),
        "stream must close on abort"
    );
    fixture.cleanup();
}

#[test]
fn idle_shutdown_aborts_spontaneous_turn_quietly() {
    let fixture = NativeFixture::new("idle-shutdown");
    fixture
        .transport
        .push(json!({"type": "message_start", "message": {"role": "assistant", "content": []}}));
    fixture.transport.push(json!({
        "type": "message_update",
        "assistantMessageEvent": { "type": "text_delta", "delta": "spontaneous partial" }
    }));
    assert!(
        wait_until(
            || !fixture.inspect.streams.lock().unwrap().is_empty(),
            3_000
        ),
        "idle spontaneous turn did not start streaming"
    );

    fixture.superbot.shutdown();
    assert!(fixture.transport.shutdowns.load(Ordering::SeqCst) >= 1);
    let snap = snapshot(&fixture.superbot);
    assert!(role_texts(&snap, "system").is_empty(), "{snap}");
    assert!(role_texts(&snap, "assistant").is_empty(), "{snap}");
    assert_eq!(snap["busy"].as_bool(), Some(false), "{snap}");
    assert!(!fixture.superbot.lock().in_reasoning);
    fixture.cleanup();
}
