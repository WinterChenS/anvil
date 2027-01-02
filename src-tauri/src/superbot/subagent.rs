//! Restricted generic subagent service for the Super Bot host action.
//!
//! The Super Bot main Bot stays an isolated, tool-less coordinator (`pi.rs`).
//! A `dispatch_subagent` action is validated and bound by the host action layer,
//! then this module launches one isolated bundled Pi dispatcher with the
//! hardened native pi-subagents policy, a per-dispatch exact-request policy
//! extension, `--tools subagent` and a fresh brief only. The dispatcher is
//! closed as soon as the host has the real receipt/binding:
//!
//! * sync runs finish inside the dispatcher turn; the host returns the bounded
//!   result to the action and never creates a wake ledger;
//! * async runs bind the verified detached runner and the host observer claims
//!   exactly one delivery ledger entry before queueing the result.
//!
//! Native execution is enabled by default on the verified platform
//! (`native_execution_enabled()`), while unsupported platforms and an explicit
//! persisted legacy switch fail closed. Tests may use an explicit gate-open
//! seam with a temporary native policy/bundle; platform, switch, policy and
//! lifecycle gates are still validated.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use anvil_catalog::runtime::bundled::BundledPi;
use anvil_session::native_lifecycle::{
    DEFAULT_TERMINATION_GRACE_MS, HOST_DEADLINE_MAX_MS, NativeProjectionContext, NativeRunMode,
    NativeRunState, NativeSessionBridge, ControlAction, bind_runner_identity,
    capture_parent_identity, execute_stop_or_interrupt, lifecycle_gate, list_processes,
    load_binding, now_unix_ms, parse_subagent_tool_event, parse_subagent_tool_request,
    read_delivery, terminate_owned_runner, tick_session_lifecycle,
};
use anvil_session::native_subagents::{
    native_child_environment, native_execution_enabled, native_extension_args,
    ensure_native_platform_supported, execution_block_reason, mount_native_provider_state,
    roots, validate_native_role,
};
use anvil_session::subagents::{
    ModelCatalogEntry, ModelValue, SOURCE_EXPLICIT_TOOL_ARG, split_known_thinking_suffix,
    validate_requested_model,
};
use anvil_session::worker::WorkerStatus;
use anvil_session::model::THINKING_LEVELS;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::session::SessionState;

use super::actions::redact_output;
use super::browser::operator::BROWSER_OPERATOR_AGENT;
use super::store::{clean_text, truncate_chars};

/// The host binding owner session for every generic Super Bot subagent run.
pub(super) const OWNER_SESSION: &str = "superbot:main";
/// Separate owner session for browser-operator runs (ADR 0010 B3): browser
/// ticks/controls/ledgers never claim or steal the generic `superbot:main`
/// observer wakes or deliveries.
pub(super) const BROWSER_OWNER_SESSION: &str =
    anvil_session::native_lifecycle::BROWSER_OPERATOR_OWNER_SESSION;
/// Separate owner session for Anvi workspace subagents (`agent.spawn`, ANVI-ARCH-05).
/// Isolating it keeps Anvi agent wakes/deliveries from colliding with the legacy
/// generic `superbot:main` observer (and its generic cancel refused foreign bindings).
pub(crate) const ANVI_AGENT_OWNER_SESSION: &str = "superbot:anvi";
/// Read-only native roles an Anvi subagent may map to. `worker` (native write)
/// stays disabled until a workspace-only filesystem sandbox exists; the Anvi
/// `worker` role is mapped to the read-only `reviewer` and says so honestly.
pub(super) const ANVI_AGENT_ROLES: [&str; 2] = ["scout", "reviewer"];
/// Default per-dispatch timeout when the request omits `timeoutMs` (10 min).
pub(super) const DEFAULT_TIMEOUT_MS: u64 = 10 * 60 * 1000;
/// Hard upper bound shared with the native host deadline (30 min).
pub(super) const MAX_TIMEOUT_MS: u64 = HOST_DEADLINE_MAX_MS;
/// Bounded fresh brief size.
pub(super) const MAX_BRIEF_CHARS: usize = 4_000;
/// Upstream label limit.
pub(super) const MAX_LABEL_CHARS: usize = 80;
/// Read-only generic roles only. `worker` (edit/write) stays disabled for the
/// generic Super Bot dispatcher; fork/worktree/external CLI are not exposed.
pub(super) const ALLOWED_DISPATCH_AGENTS: [&str; 2] = ["scout", "reviewer"];
const MAX_TEXT_CHARS: usize = 4_000;
const MAX_DISPATCHER_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
/// Bounded concurrent generic subagent dispatches (matches Pi native
/// `maxActiveAsyncRunsPerSession=2`); browser tasks keep their single-flight
/// guard in `browser.rs`.
pub(super) const MAX_ACTIVE_DISPATCHES: usize = 2;

const DISPATCHER_SYSTEM_PROMPT: &str = "You are Anvil's isolated generic subagent dispatcher. You may call only the subagent tool, exactly once, with the exact JSON arguments provided in the user message. Do not call any other tool. After the tool returns, reply with one short line.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DispatchMode {
    Sync,
    Async,
}

impl DispatchMode {
    #[must_use]
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Sync => "sync",
            Self::Async => "async",
        }
    }

    #[must_use]
    pub(super) fn parse(raw: &str) -> Option<Self> {
        match raw {
            "sync" => Some(Self::Sync),
            "async" => Some(Self::Async),
            _ => None,
        }
    }

    #[must_use]
    fn is_async(self) -> bool {
        matches!(self, Self::Async)
    }
}

/// Fully validated dispatch request. `model` is the exact `provider/id` without
/// any thinking suffix; `thinking` is an explicit supported level.
#[derive(Debug, Clone)]
pub(super) struct DispatchRequest {
    pub mode: DispatchMode,
    pub agent: String,
    pub brief: String,
    pub model: String,
    pub provider: String,
    pub model_id: String,
    pub thinking: String,
    pub label: Option<String>,
    pub timeout_ms: u64,
    pub gate_open: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ValidatedModel {
    pub full_id: String,
    pub provider: String,
    pub model: String,
    pub thinking: String,
}

#[derive(Debug, Clone)]
pub(super) struct DispatchOutcome {
    pub mode: DispatchMode,
    pub state: String,
    pub run_id: String,
    pub text: String,
    pub error: Option<String>,
}

/// Which host-owned dispatch surface is being used. The generic action surface
/// keeps `scout`/`reviewer` only; the browser surface allows exactly the
/// host-generated `browser-operator` role and its separate owner session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DispatchScope {
    Generic,
    Browser,
    /// Anvi workspace subagents (ANVI-ARCH-05): host-selected Pi default model,
    /// read-only native roles only, separate owner session.
    Anvi,
}

impl DispatchScope {
    #[must_use]
    pub(super) fn owner_session(self) -> &'static str {
        match self {
            Self::Generic => OWNER_SESSION,
            Self::Browser => BROWSER_OWNER_SESSION,
            Self::Anvi => ANVI_AGENT_OWNER_SESSION,
        }
    }

    /// Host-resolved models (browser operator and Anvi subagents) come from the
    /// local Pi defaults, not model output, so they are validated without
    /// requiring an enabled host catalog row.
    #[must_use]
    pub(super) fn host_selected_model(self) -> bool {
        matches!(self, Self::Browser | Self::Anvi)
    }

    #[must_use]
    pub(super) fn allows_agent(self, agent: &str) -> bool {
        match self {
            Self::Generic => ALLOWED_DISPATCH_AGENTS.contains(&agent),
            Self::Browser => agent == BROWSER_OPERATOR_AGENT,
            Self::Anvi => ANVI_AGENT_ROLES.contains(&agent),
        }
    }

    fn agent_error(self, agent: &str) -> String {
        match self {
            Self::Generic => format!(
                "agent {:?} is not allowed for generic Anvi dispatch; only readonly roles {ALLOWED_DISPATCH_AGENTS:?} are allowed (worker/writes disabled)",
                agent
            ),
            Self::Browser => format!(
                "agent {:?} is not allowed for browser-operator dispatch; only the host-generated {BROWSER_OPERATOR_AGENT:?} role is allowed",
                agent
            ),
            Self::Anvi => format!(
                "agent {:?} is not allowed for Anvi subagent dispatch; only host-readonly roles {ANVI_AGENT_ROLES:?} are allowed (native worker/writes disabled)",
                agent
            ),
        }
    }
}

/// One host observer tick for the browser-operator owner session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BrowserObserverTick {
    pub terminal: bool,
    pub state: NativeRunState,
    pub state_reason: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct TickOutcome {
    pub terminal: bool,
    /// True only when this tick claimed the single host-wake delivery ledger.
    pub delivered: bool,
    pub ok: bool,
    pub detail: String,
}

#[must_use]
pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn private_dir(path: &Path) -> Result<(), String> {
    std::fs::create_dir_all(path)
        .map_err(|error| format!("create {}: {error}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
            .map_err(|error| format!("chmod 0700 {}: {error}", path.display()))?;
    }
    Ok(())
}

fn private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        private_dir(parent)?;
    }
    std::fs::write(path, bytes).map_err(|error| format!("write {}: {error}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| format!("chmod 0600 {}: {error}", path.display()))?;
    }
    Ok(())
}

/// Production fails closed when the host execution gate or platform policy is
/// closed and whenever the runtime switch, policy preflight, lifecycle gate or
/// `autoResume:false` validation fails. The explicit `gate_open` seam only
/// stands in for the enabled constant; every other check is always revalidated.
pub(super) fn ensure_gate(session: &SessionState, gate_open: bool) -> Result<BundledPi, String> {
    let data_dir = session.data_dir();
    if !gate_open && !native_execution_enabled() {
        return Err(execution_block_reason(&data_dir));
    }
    ensure_native_platform_supported()?;
    let Some(bundle) = session.bundled_pi() else {
        return Err(match session.pi_failure() {
            Some(reason) => format!("superbot: bundled Pi is unavailable: {reason}"),
            None => "superbot: bundled Pi is not ready".to_string(),
        });
    };
    lifecycle_gate(&bundle, &data_dir)?;
    Ok((*bundle).clone())
}

/// Validate the shared explicit model shape before either dispatch scope runs.
/// Trimmed, bounded provider/id with no control characters, thinking suffix or
/// inheritance marker; the model text is never allowed to carry thinking.
fn validate_model_shape(model: &str, scope: &str) -> Result<(String, String), String> {
    if model.trim() != model
        || model.is_empty()
        || model.chars().count() > 160
        || model.chars().any(char::is_control)
    {
        return Err("model must be a non-empty exact provider/id".to_string());
    }
    if model.eq_ignore_ascii_case("inherit") {
        return Err(format!(
            "{scope} requires an explicit provider/id model; inherit is not allowed"
        ));
    }
    if split_known_thinking_suffix(model).1.is_some() {
        return Err(
            "model must be an exact provider/id without a thinking suffix; pass thinking separately"
                .to_string(),
        );
    }
    let Some((provider, model_id)) = model.split_once('/') else {
        return Err(format!(
            "model {model:?} must be an exact non-empty provider/id"
        ));
    };
    if provider.trim().is_empty()
        || model_id.trim().is_empty()
        || provider.trim() != provider
        || model_id.trim() != model_id
        || provider.chars().count() > 120
        || model_id.chars().count() > 200
        || provider.chars().any(char::is_control)
        || model_id.chars().any(char::is_control)
    {
        return Err(format!(
            "model {model:?} must be an exact non-empty provider/id"
        ));
    }
    Ok((provider.to_string(), model_id.to_string()))
}

fn validate_thinking_syntax(thinking: &str) -> Result<(), String> {
    if thinking.trim() != thinking || !THINKING_LEVELS.contains(&thinking) {
        return Err(format!(
            "invalid requested thinking level {thinking:?}: expected one of {THINKING_LEVELS:?}"
        ));
    }
    Ok(())
}

/// Validate an explicit model/thinking pair against the live host catalog.
/// Unavailable, ambiguous, bare, inherit or invalid thinking requests fail
/// closed before any process can start, with no silent fallback.
pub(super) fn validate_model_thinking(
    session: &SessionState,
    model: &str,
    thinking: &str,
) -> Result<ValidatedModel, String> {
    let (provider, model_id) = validate_model_shape(model, "generic subagent dispatch")?;
    validate_thinking_syntax(thinking)?;
    let catalog = session.native_model_catalog();
    let model_value = ModelValue::known(model, SOURCE_EXPLICIT_TOOL_ARG, Some(model.to_string()));
    let thinking_value =
        ModelValue::known(thinking, SOURCE_EXPLICIT_TOOL_ARG, Some(thinking.to_string()));
    let decision = validate_requested_model(&model_value, &thinking_value, None, &catalog)?;
    if decision.inherited {
        return Err("generic subagent dispatch requires an explicit model".to_string());
    }
    if decision.thinking.as_deref() != Some(thinking) {
        return Err(format!(
            "requested thinking level {thinking:?} was not preserved by validation"
        ));
    }
    let full = decision
        .full_id
        .ok_or_else(|| "host model catalog did not resolve the requested model".to_string())?;
    if full != model
        || decision.provider.as_deref() != Some(provider.as_str())
        || decision.model.as_deref() != Some(model_id.as_str())
    {
        return Err(format!(
            "model {model:?} must be an exact provider/id registered in the host catalog (resolved {full})"
        ));
    }
    let provider = decision
        .provider
        .ok_or_else(|| "host model catalog did not resolve a provider".to_string())?;
    let model_id = decision
        .model
        .ok_or_else(|| "host model catalog did not resolve a model id".to_string())?;
    Ok(ValidatedModel {
        full_id: full,
        provider,
        model: model_id,
        thinking: thinking.to_string(),
    })
}

/// Validate a host-selected browser-operator model. The model is chosen by the
/// host from Pi's own effective default (`settings.json`/`models.json`), so it
/// does not need an enabled host catalog row; format/bounds, inheritance,
/// thinking suffix, supported thinking level and any matching enabled catalog
/// row's thinking ladder are still enforced before any process can start.
pub(super) fn validate_host_browser_model(
    session: &SessionState,
    model: &str,
    thinking: &str,
) -> Result<ValidatedModel, String> {
    let (provider, model_id) = validate_model_shape(model, "browser-operator dispatch")?;
    validate_thinking_syntax(thinking)?;
    let catalog = session.native_model_catalog();
    let matching = catalog
        .iter()
        .find(|entry| {
            entry.provider.trim() == provider.as_str() && entry.id.trim() == model_id.as_str()
        })
        .or_else(|| {
            catalog.iter().find(|entry| {
                entry.provider.trim().is_empty() && entry.id.trim() == model
            })
        });
    if let Some(entry) = matching
        && !entry.thinking_levels.is_empty()
        && !entry.thinking_levels.iter().any(|level| level == thinking)
    {
        return Err(format!(
            "thinking level {thinking:?} is not supported by {}/{} (supported: {:?})",
            entry.provider, entry.id, entry.thinking_levels
        ));
    }
    Ok(ValidatedModel {
        full_id: model.to_string(),
        provider,
        model: model_id,
        thinking: thinking.to_string(),
    })
}

/// Per-dispatch host policy extension. It allows only the exact host-bound
/// `subagent` call and blocks every other tool (including declared native tools)
/// before any child can start. It embeds only the brief SHA-256 digest, never
/// the brief text itself.
pub(super) fn policy_extension_source(request: &DispatchRequest) -> Result<String, String> {
    let digest = sha256_hex(request.brief.as_bytes());
    let model_with_thinking = format!("{}:{}", request.model, request.thinking);
    let mut keys = vec![
        "agent",
        "async",
        "context",
        "model",
        "task",
        "timeoutMs",
    ];
    if request.label.is_some() {
        keys.push("label");
    }
    keys.sort_unstable();
    let expected = json!({
        "agent": request.agent,
        "async": request.mode.is_async(),
        "context": "fresh",
        "model": model_with_thinking,
        "label": request.label,
        "timeoutMs": request.timeout_ms,
        "keys": keys,
    });
    let expected_json = serde_json::to_string(&expected)
        .map_err(|error| error.to_string())?
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    let mut source = String::new();
    source.push_str("// Anvil Super Bot generic subagent dispatch policy (generated; do not edit).\n");
    source.push_str("import crypto from \"node:crypto\";\n");
    source.push_str("const EXPECTED = ");
    source.push_str(&expected_json);
    source.push_str(";\nconst TASK_DIGEST = \"");
    source.push_str(&digest);
    source.push_str("\";\n");
    source.push_str(
        r#"function digest(value) {
  return crypto.createHash("sha256").update(String(value), "utf8").digest("hex");
}
function block(reason) {
  return { block: true, reason };
}
export default function (pi) {
  pi.on("tool_call", (event) => {
    const name = typeof event?.toolName === "string" ? event.toolName : "";
    if (name !== "subagent") {
      return block("Super Bot generic dispatch allows only the host-bound subagent call.");
    }
    const input = event?.input;
    if (!input || typeof input !== "object" || Array.isArray(input)) {
      return block("Super Bot generic dispatch requires a structured subagent call.");
    }
    const keys = Object.keys(input).sort();
    const expectedKeys = EXPECTED.keys.slice().sort();
    if (keys.length !== expectedKeys.length || keys.some((key, index) => key !== expectedKeys[index])) {
      return block("Super Bot generic dispatch rejects undeclared subagent fields.");
    }
    if (input.agent !== EXPECTED.agent) {
      return block("Super Bot generic dispatch only allows the host-approved readonly role.");
    }
    if (input.async !== EXPECTED.async) {
      return block("Super Bot generic dispatch requires the host-approved sync/async mode.");
    }
    if (input.context !== EXPECTED.context) {
      return block("Super Bot generic dispatch requires a fresh child context.");
    }
    if (input.model !== EXPECTED.model) {
      return block("Super Bot generic dispatch requires the host-approved model and thinking level.");
    }
    if (input.timeoutMs !== EXPECTED.timeoutMs) {
      return block("Super Bot generic dispatch requires the host-approved timeout.");
    }
    if (EXPECTED.label === null) {
      if (Object.prototype.hasOwnProperty.call(input, "label")) {
        return block("Super Bot generic dispatch rejects an unapproved label.");
      }
    } else if (input.label !== EXPECTED.label) {
      return block("Super Bot generic dispatch requires the host-approved label.");
    }
    if (typeof input.task !== "string" || digest(input.task) !== TASK_DIGEST) {
      return block("Super Bot generic dispatch requires the exact host-approved brief.");
    }
    return undefined;
  });
}
"#,
    );
    Ok(source)
}

struct TempPolicy {
    path: PathBuf,
}

impl TempPolicy {
    fn write(roots: &anvil_session::native_subagents::NativeRoots, source: &str) -> Result<Self, String> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let path = PathBuf::from(&roots.temp_dir).join(format!(
            "superbot-dispatch-{}-{nanos}-{seq}.mjs",
            std::process::id()
        ));
        private_file(&path, source.as_bytes())?;
        Ok(Self { path })
    }
}

impl Drop for TempPolicy {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

struct ActiveDispatch {
    cancel: Arc<AtomicBool>,
}

fn active_map() -> &'static Mutex<HashMap<String, ActiveDispatch>> {
    static ACTIVE: OnceLock<Mutex<HashMap<String, ActiveDispatch>>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn active_key(task_id: Option<&str>) -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    match task_id {
        Some(id) if !id.trim().is_empty() => id.to_string(),
        _ => format!("dispatch-{}", SEQ.fetch_add(1, Ordering::Relaxed)),
    }
}

fn register_active(key: &str) -> Result<(Arc<AtomicBool>, String), String> {
    let mut map = active_map()
        .lock()
        .map_err(|_| "superbot subagent: active dispatch lock poisoned".to_string())?;
    if map.contains_key(key) {
        return Err(format!(
            "another generic subagent dispatch is already active ({key}); stop it first"
        ));
    }
    if map.len() >= MAX_ACTIVE_DISPATCHES {
        let mut active: Vec<&str> = map.keys().map(String::as_str).collect();
        active.sort_unstable();
        return Err(format!(
            "generic subagent dispatch limit reached: at most {MAX_ACTIVE_DISPATCHES} active dispatches are allowed (active: {}); stop one first",
            active.join(", ")
        ));
    }
    let cancel = Arc::new(AtomicBool::new(false));
    map.insert(key.to_string(), ActiveDispatch { cancel: Arc::clone(&cancel) });
    Ok((cancel, key.to_string()))
}

fn unregister_active(key: &str) {
    if let Ok(mut map) = active_map().lock() {
        map.remove(key);
    }
}

fn active_cancel_flag(key: &str) -> Option<Arc<AtomicBool>> {
    active_map()
        .lock()
        .ok()
        .and_then(|map| map.get(key).map(|entry| Arc::clone(&entry.cancel)))
}

pub(super) fn expected_tool_args(request: &DispatchRequest) -> Result<Value, String> {
    let model_with_thinking = format!("{}:{}", request.model, request.thinking);
    let mut args = Map::new();
    args.insert("agent".to_string(), json!(request.agent));
    args.insert("task".to_string(), json!(request.brief));
    args.insert("async".to_string(), json!(request.mode.is_async()));
    args.insert("context".to_string(), json!("fresh"));
    args.insert("model".to_string(), json!(model_with_thinking));
    args.insert("timeoutMs".to_string(), json!(request.timeout_ms));
    if let Some(label) = &request.label {
        args.insert("label".to_string(), json!(label));
    }
    Ok(Value::Object(args))
}

fn user_prompt(args: &Value) -> Result<String, String> {
    let json = serde_json::to_string(args).map_err(|error| error.to_string())?;
    Ok(format!(
        "Call the subagent tool exactly once with these exact JSON arguments and no other tool calls:\n{json}\nReply with one short line after the tool returns."
    ))
}

pub(super) fn validate_tool_args_against_request(
    raw_args: &Value,
    request: &DispatchRequest,
) -> Result<(), String> {
    let object = raw_args
        .as_object()
        .ok_or_else(|| "generic subagent call arguments must be a JSON object".to_string())?;
    let expected = expected_tool_args(request)?
        .as_object()
        .cloned()
        .expect("object");
    let mut got_keys: Vec<&String> = object.keys().collect();
    let mut expected_keys: Vec<&String> = expected.keys().collect();
    got_keys.sort();
    expected_keys.sort();
    if got_keys != expected_keys {
        return Err(
            "generic subagent call fields do not match the host-prepared request".to_string(),
        );
    }
    if object.get("agent") != expected.get("agent") {
        return Err("generic subagent call agent does not match the approved readonly role".to_string());
    }
    if object.get("async") != expected.get("async") {
        return Err("generic subagent call mode does not match the prepared sync/async request".to_string());
    }
    if object.get("context").and_then(Value::as_str) != Some("fresh") {
        return Err("generic subagent call must use fresh context".to_string());
    }
    if object.get("model") != expected.get("model") {
        return Err("generic subagent call model/thinking does not match the approved request".to_string());
    }
    if object.get("timeoutMs") != expected.get("timeoutMs") {
        return Err("generic subagent call timeout does not match the approved request".to_string());
    }
    if object.get("label") != expected.get("label") {
        return Err("generic subagent call label does not match the approved request".to_string());
    }
    let hint = parse_subagent_tool_request(raw_args);
    if hint.mode != Some(match request.mode {
        DispatchMode::Sync => NativeRunMode::Sync,
        DispatchMode::Async => NativeRunMode::Async,
    }) {
        return Err("generic subagent call is missing the explicit prepared mode".to_string());
    }
    if hint.agents != vec![request.agent.clone()] {
        return Err("generic subagent call agent does not match the approved role".to_string());
    }
    if hint.task_digest.as_deref() != Some(sha256_hex(request.brief.as_bytes()).as_str()) {
        return Err("generic subagent call brief does not match the approved digest".to_string());
    }
    if hint.timeout_ms != Some(request.timeout_ms) {
        return Err("generic subagent call timeout does not match the approved timeout".to_string());
    }
    if hint.label != request.label {
        return Err("generic subagent call label does not match the approved label".to_string());
    }
    if hint.cwd.is_some() {
        return Err("generic subagent call must not choose a cwd".to_string());
    }
    if hint.thinking.as_deref() != Some(request.thinking.as_str()) {
        return Err("generic subagent call thinking does not match the approved level".to_string());
    }
    Ok(())
}

struct RpcChild {
    child: Child,
    stdin: Option<ChildStdin>,
    records: Arc<Mutex<Vec<(u64, Value)>>>,
    overflow: Arc<AtomicBool>,
    pid: u32,
    exited: Option<std::process::ExitStatus>,
}

impl RpcChild {
    fn spawn(
        bundle: &BundledPi,
        request: &DispatchRequest,
        policy: &TempPolicy,
        workspace: &Path,
        env: &[(String, String)],
        args: &[String],
        prompt: &str,
    ) -> Result<Self, String> {
        let mut command = Command::new(&bundle.node);
        anvil_catalog::runtime::process::hide_console(&mut command);
        command
            .arg(&bundle.cli)
            .args(args)
            .arg("--mode")
            .arg("rpc")
            .arg("--no-session")
            .arg("--model")
            .arg(&request.model)
            .arg("--tools")
            .arg("subagent")
            .arg("-e")
            .arg(&policy.path)
            .arg("--system-prompt")
            .arg(DISPATCHER_SYSTEM_PROMPT)
            .current_dir(workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command.env_clear();
        for (key, value) in env {
            command.env(key, value);
        }
        let mut child = command
            .spawn()
            .map_err(|error| format!("generic subagent dispatcher spawn failed: {error}"))?;
        let pid = child.id();
        let stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "generic subagent dispatcher stdout missing".to_string())?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| "generic subagent dispatcher stderr missing".to_string())?;
        let records = Arc::new(Mutex::new(Vec::new()));
        let overflow = Arc::new(AtomicBool::new(false));
        let reader_records = Arc::clone(&records);
        let reader_overflow = Arc::clone(&overflow);
        thread::Builder::new()
            .name("anvil-superbot-dispatch-pi".to_string())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) => break,
                        Ok(_) => {
                            if line.len() > MAX_DISPATCHER_OUTPUT_BYTES {
                                reader_overflow.store(true, Ordering::SeqCst);
                                break;
                            }
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
                                continue;
                            };
                            let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
                            if !matches!(
                                kind,
                                "response"
                                    | "tool_execution_start"
                                    | "tool_execution_update"
                                    | "tool_execution_end"
                                    | "message_start"
                                    | "message_end"
                                    | "agent_settled"
                            ) {
                                continue;
                            }
                            let Ok(mut list) = reader_records.lock() else {
                                break;
                            };
                            if list.len() >= 512 {
                                reader_overflow.store(true, Ordering::SeqCst);
                                break;
                            }
                            list.push((0, value));
                        }
                        Err(_) => break,
                    }
                }
            })
            .map_err(|error| format!("generic subagent dispatcher reader failed: {error}"))?;
        // Drain stderr without retaining or exposing its contents: dispatcher
        // failures are reported as bounded state codes, never prompt/output text.
        thread::Builder::new()
            .name("anvil-superbot-dispatch-err".to_string())
            .spawn(move || {
                let mut reader = BufReader::new(stderr);
                let mut buf = [0u8; 4096];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
            })
            .ok();
        let mut rpc = Self {
            child,
            stdin,
            records,
            overflow,
            pid,
            exited: None,
        };
        rpc.send(&json!({ "id": "sb-dispatch-state", "type": "get_state" }))?;
        rpc.send(&json!({ "id": "sb-dispatch-prompt", "type": "prompt", "message": prompt }))?;
        Ok(rpc)
    }

    fn send(&mut self, value: &Value) -> Result<(), String> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err("generic subagent dispatcher stdin is closed".to_string());
        };
        let line = format!("{value}\n");
        stdin
            .write_all(line.as_bytes())
            .and_then(|_| stdin.flush())
            .map_err(|error| format!("generic subagent dispatcher write failed: {error}"))
    }

    fn records(&self) -> Vec<(u64, Value)> {
        self.records.lock().map(|list| list.clone()).unwrap_or_default()
    }

    fn find(&self, predicate: impl Fn(&Value) -> bool) -> Option<(u64, Value)> {
        self.records()
            .into_iter()
            .find(|(_, value)| predicate(value))
    }

    fn wait_for(
        &mut self,
        predicate: impl Fn(&Value) -> bool,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err("cancelled".to_string());
            }
            if self.overflow.load(Ordering::SeqCst) {
                return Err("generic subagent dispatcher output exceeded its bound".to_string());
            }
            if let Some((_, value)) = self.find(&predicate) {
                let _ = value;
                return Ok(());
            }
            if self.exited.is_none() {
                if let Ok(Some(status)) = self.child.try_wait() {
                    self.exited = Some(status);
                    thread::sleep(Duration::from_millis(80));
                    if self.find(&predicate).is_some() {
                        return Ok(());
                    }
                    return Err(format!(
                        "generic subagent dispatcher exited before the expected event (status {status})"
                    ));
                }
            }
            if Instant::now() >= deadline {
                return Err("generic subagent dispatcher timed out waiting for the bound event".to_string());
            }
            thread::sleep(Duration::from_millis(15));
        }
    }

    fn close(&mut self, kill: bool) {
        self.stdin.take();
        if !kill {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                match self.child.try_wait() {
                    Ok(Some(_)) => return,
                    Ok(None) => thread::sleep(Duration::from_millis(20)),
                    Err(_) => break,
                }
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    fn kill_now(&mut self) {
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn find_subagent_event(records: &[(u64, Value)], event_type: &str) -> Option<Value> {
    records
        .iter()
        .map(|(_, value)| value)
        .find(|value| {
            value.get("type").and_then(Value::as_str) == Some(event_type)
                && value.get("toolName").and_then(Value::as_str) == Some("subagent")
        })
        .cloned()
}

fn tool_result_text(record: &Value) -> String {
    let Some(result) = record.get("result") else {
        return String::new();
    };
    let mut out = String::new();
    let mut push = |text: &str| {
        if out.chars().count() >= MAX_TEXT_CHARS * 2 {
            return;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(text);
    };
    match result {
        Value::String(text) => push(text),
        Value::Object(_) => {
            if let Some(content) = result.get("content") {
                match content {
                    Value::String(text) => push(text),
                    Value::Array(items) => {
                        for item in items {
                            if item.get("type").and_then(Value::as_str) == Some("text")
                                || item.get("text").is_some()
                            {
                                if let Some(text) = item.get("text").and_then(Value::as_str) {
                                    push(text);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            } else if let Some(text) = result.get("text").and_then(Value::as_str) {
                push(text);
            }
        }
        _ => {}
    }
    truncate_chars(&out, MAX_TEXT_CHARS * 2)
}

fn terminate_unbound_runner(data_dir: &Path, run_id: &str, parent_pid: Option<u32>) {
    let _ = data_dir;
    let Ok(rows) = list_processes() else {
        return;
    };
    let token = anvil_session::native_lifecycle::runner_command_token(run_id);
    let Some(row) = rows
        .iter()
        .find(|row| row.command.contains(&token) && row.command.contains("subagent-runner-bootstrap"))
        .cloned()
    else {
        return;
    };
    let identity = anvil_session::native_subagents::ProcessIdentity {
        pid: row.pid,
        parent_pid: None,
        start_time: row.start_time.clone(),
        command_token: token,
    };
    let _ = anvil_session::native_lifecycle::terminate_owned_runner(
        &identity,
        parent_pid,
        Duration::from_millis(DEFAULT_TERMINATION_GRACE_MS),
    );
}

/// The projector re-validates a subagent request's model against the host
/// catalog before binding it. Browser dispatch already resolved and validated
/// its model from the local Pi `settings.json`/`models.json` in
/// `preflight_native_browser` (a host-selected model need not have an enabled
/// catalog row), but discovered Pi catalog rows store the bare model id
/// verbatim (for example `auto/deepseek-v4.1-flash`) while the projection query
/// is provider-qualified (`magpie/auto/deepseek-v4.1-flash`). Add that exact
/// host-selected identity for browser scope only; generic dispatch keeps the
/// strict catalog requirement.
fn projection_catalog(
    scope: DispatchScope,
    request: &DispatchRequest,
    mut catalog: Vec<ModelCatalogEntry>,
) -> Vec<ModelCatalogEntry> {
    if !scope.host_selected_model() {
        return catalog;
    }
    let provider = request.provider.trim();
    let id = request.model_id.trim();
    if provider.is_empty() || id.is_empty() {
        return catalog;
    }
    let full = format!("{provider}/{id}");
    let already_known = catalog.iter().any(|entry| {
        let entry_provider = entry.provider.trim();
        let entry_id = entry.id.trim();
        (entry_provider.eq_ignore_ascii_case(provider) && entry_id == id)
            || (entry_provider.is_empty() && entry_id == full)
            || format!("{entry_provider}/{entry_id}") == full
    });
    if !already_known {
        catalog.push(ModelCatalogEntry {
            provider: provider.to_string(),
            id: id.to_string(),
            thinking_levels: Vec::new(),
        });
    }
    catalog
}

fn project_records(
    session: &SessionState,
    data_dir: &Path,
    records: &[(u64, Value)],
    request: &DispatchRequest,
    workspace: &Path,
    parent: Option<anvil_session::native_subagents::ProcessIdentity>,
    owner_session: &str,
    scope: DispatchScope,
) -> Result<(Option<String>, Option<anvil_session::native_lifecycle::NativeRunBinding>), String> {
    let bridge = NativeSessionBridge::new(data_dir, owner_session)?;
    let mut context = NativeProjectionContext::new(workspace.to_string_lossy().as_ref());
    context.parent_model = Some((request.provider.clone(), request.model_id.clone()));
    context.catalog = projection_catalog(scope, request, session.native_model_catalog());
    context.parent = parent;
    context.host_deadline_cap_ms = Some(MAX_TIMEOUT_MS);
    let mut run_id = None;
    let mut binding = None;
    for (_, record) in records {
        let kind = record.get("type").and_then(Value::as_str).unwrap_or("");
        if !matches!(
            kind,
            "tool_execution_start"
                | "tool_execution_update"
                | "tool_execution_end"
                | "message_start"
                | "message_end"
        ) {
            continue;
        }
        let projections = bridge.project_record(record, &context, now_unix_ms())?;
        for projection in projections {
            if let Some(reason) = &projection.reason {
                if matches!(
                    projection.kind.as_str(),
                    "rejected" | "binding_rejected" | "unbound"
                ) && projection.run_id.is_some()
                {
                    return Err(format!(
                        "generic subagent binding was refused: {}",
                        truncate_chars(&redact_output(reason, 240), 240)
                    ));
                }
            }
            if let Some(id) = projection.run_id {
                run_id = Some(id);
            }
            if let Some(current) = projection.binding {
                binding = Some(current);
            }
        }
    }
    Ok((run_id, binding))
}

fn payload_binding(
    session: &SessionState,
    data_dir: &Path,
    records: &[(u64, Value)],
    request: &DispatchRequest,
    workspace: &Path,
    parent: Option<anvil_session::native_subagents::ProcessIdentity>,
    owner_session: &str,
    scope: DispatchScope,
) -> Result<(String, anvil_session::native_lifecycle::NativeRunBinding), String> {
    let (run_id, binding) = project_records(
        session,
        data_dir,
        records,
        request,
        workspace,
        parent,
        owner_session,
        scope,
    )?;
    let run_id = run_id.ok_or_else(|| "generic subagent receipt did not carry a run id".to_string())?;
    let binding = binding.ok_or_else(|| "generic subagent binding was not created".to_string())?;
    if binding.owner_session != owner_session {
        return Err("generic subagent binding owner mismatch".to_string());
    }
    Ok((run_id, binding))
}

pub(super) fn dispatch(
    session: &SessionState,
    request: &DispatchRequest,
    task_id: Option<&str>,
) -> Result<DispatchOutcome, String> {
    dispatch_with_scope(session, request, task_id, DispatchScope::Generic)
}

/// Host-side browser-operator dispatch: async `browser-operator` only, separate
/// owner session `superbot:browser`, exact host-bound policy extension.
pub(super) fn dispatch_browser(
    session: &SessionState,
    request: &DispatchRequest,
    task_id: Option<&str>,
) -> Result<DispatchOutcome, String> {
    dispatch_with_scope(session, request, task_id, DispatchScope::Browser)
}

/// Host-side Anvi workspace subagent dispatch (`agent.spawn`, ANVI-ARCH-05):
/// async, host-readonly native role, host-selected Pi default model, separate
/// owner session `superbot:anvi`.
pub(super) fn dispatch_anvi(
    session: &SessionState,
    request: &DispatchRequest,
    task_id: Option<&str>,
) -> Result<DispatchOutcome, String> {
    dispatch_with_scope(session, request, task_id, DispatchScope::Anvi)
}

fn dispatch_with_scope(
    session: &SessionState,
    request: &DispatchRequest,
    task_id: Option<&str>,
    scope: DispatchScope,
) -> Result<DispatchOutcome, String> {
    // Defense in depth: the host action revalidates the exact bound request.
    // Browser scope accepts host-selected Pi models (settings.json/models.json)
    // without requiring an enabled catalog row; generic scope keeps the strict
    // catalog requirement unchanged.
    let validated = if scope.host_selected_model() {
        validate_host_browser_model(session, &request.model, &request.thinking)?
    } else {
        validate_model_thinking(session, &request.model, &request.thinking)?
    };
    if validated.full_id != request.model
        || validated.provider != request.provider
        || validated.model != request.model_id
        || validated.thinking != request.thinking
    {
        return Err("prepared dispatch model binding is inconsistent; prepare again".to_string());
    }
    if !scope.allows_agent(&request.agent) {
        return Err(scope.agent_error(&request.agent));
    }
    validate_native_role(&request.agent)?;
    if scope == DispatchScope::Browser {
        if request.mode != DispatchMode::Async {
            return Err("browser-operator dispatch must be async; no sync mode switch".to_string());
        }
        if request.label.is_none() {
            return Err("browser-operator dispatch requires a bounded host label".to_string());
        }
    }
    if scope == DispatchScope::Anvi {
        if request.mode != DispatchMode::Async {
            return Err("Anvi subagent dispatch must be async; no sync mode switch".to_string());
        }
        if request.label.is_none() {
            return Err("Anvi subagent dispatch requires a bounded host label".to_string());
        }
    }
    if !ANVI_AGENT_ROLES.contains(&request.agent.as_str()) && scope == DispatchScope::Anvi {
        return Err("Anvi subagent dispatch only allows host-readonly native roles".to_string());
    }
    if request.brief.trim().is_empty()
        || request.brief.chars().count() > MAX_BRIEF_CHARS
        || request.brief.chars().any(|c| c == '\0')
    {
        return Err("brief must be a bounded non-empty fresh brief".to_string());
    }
    if let Some(label) = &request.label {
        if label.trim().is_empty()
            || label.chars().count() > MAX_LABEL_CHARS
            || label.chars().any(|c| c.is_control())
        {
            return Err("label must be 1..=80 printable characters".to_string());
        }
    }
    if request.timeout_ms < 1_000 || request.timeout_ms > MAX_TIMEOUT_MS {
        return Err(format!(
            "timeoutMs must be between 1000 and {MAX_TIMEOUT_MS}"
        ));
    }
    let bundle = ensure_gate(session, request.gate_open)?;
    let data_dir = session.data_dir();
    let (roots, _root) = roots(&data_dir)?;
    mount_native_provider_state(&data_dir)?;
    let workspace = PathBuf::from(&roots.native_root).join("superbot-workspace");
    private_dir(&workspace)?;
    let policy_source = policy_extension_source(request)?;
    let policy = TempPolicy::write(&roots, &policy_source)?;
    let tool_args = expected_tool_args(request)?;
    let prompt = user_prompt(&tool_args)?;
    let native_args = native_extension_args(&bundle, &data_dir)?;
    let parent_env: Vec<(String, String)> = std::env::vars().collect();
    let env_map = native_child_environment(&bundle, &data_dir, &parent_env, &[])?;
    let env: Vec<(String, String)> = env_map.into_iter().collect();

    let owner_session = scope.owner_session();
    let key = active_key(task_id);
    let (cancel, key) = register_active(&key)?;
    let launch = (|| -> Result<DispatchOutcome, String> {
        let mut rpc = RpcChild::spawn(
            &bundle,
            request,
            &policy,
            &workspace,
            &env,
            &native_args,
            &prompt,
        )?;
        // Wait for the RPC handshake response before waiting on turn events.
        let state_ok = rpc.wait_for(
            |value| {
                value.get("type").and_then(Value::as_str) == Some("response")
                    && value.get("id").and_then(Value::as_str) == Some("sb-dispatch-state")
                    && value.get("success").and_then(Value::as_bool) == Some(true)
            },
            Duration::from_secs(30),
            &cancel,
        );
        if let Err(error) = state_ok {
            if error == "cancelled" {
                return Err("generic subagent dispatch cancelled before start".to_string());
            }
            rpc.kill_now();
            return Err(error);
        }
        if let Err(error) = rpc.wait_for(
            |value| {
                value.get("type").and_then(Value::as_str) == Some("response")
                    && value.get("id").and_then(Value::as_str) == Some("sb-dispatch-prompt")
                    && value.get("success").and_then(Value::as_bool) == Some(true)
            },
            Duration::from_secs(30),
            &cancel,
        ) {
            if error == "cancelled" {
                rpc.kill_now();
                return Err("generic subagent dispatch cancelled before start".to_string());
            }
            rpc.kill_now();
            return Err(error);
        }

        let timeout = Duration::from_millis(request.timeout_ms).saturating_add(Duration::from_secs(15));
        let wait_outcome = match request.mode {
            DispatchMode::Sync => rpc.wait_for(
                |value| {
                    has_event_value(value, "agent_settled")
                        || (value.get("type").and_then(Value::as_str) == Some("tool_execution_end")
                            && value.get("toolName").and_then(Value::as_str) == Some("subagent"))
                },
                timeout,
                &cancel,
            ),
            DispatchMode::Async => rpc.wait_for(
                |value| {
                    (value.get("type").and_then(Value::as_str) == Some("tool_execution_end")
                        && value.get("toolName").and_then(Value::as_str) == Some("subagent"))
                        || has_event_value(value, "agent_settled")
                },
                Duration::from_millis(request.timeout_ms.min(30_000)).saturating_add(Duration::from_secs(15)),
                &cancel,
            ),
        };
        if let Err(error) = wait_outcome {
            rpc.kill_now();
            if error == "cancelled" {
                return Err("generic subagent dispatch cancelled by host".to_string());
            }
            return Err(error);
        }
        if request.mode == DispatchMode::Sync {
            // Wait for the settle after the foreground receipt when available.
            let _ = rpc.wait_for(
                |value| has_event_value(value, "agent_settled"),
                Duration::from_secs(10),
                &cancel,
            );
            if cancel.load(Ordering::SeqCst) {
                rpc.kill_now();
                return Err("generic subagent dispatch cancelled by host".to_string());
            }
        }

        let records = rpc.records();
        let end_record = find_subagent_event(&records, "tool_execution_end");
        let Some(end_record) = end_record else {
            rpc.kill_now();
            return Err(
                "dispatcher did not produce a bound subagent tool receipt (no tool call or model failure)"
                    .to_string(),
            );
        };
        let Some(receipt) = parse_subagent_tool_event(&end_record) else {
            rpc.kill_now();
            return Err("generic subagent tool receipt could not be normalized".to_string());
        };
        if receipt.is_error == Some(true) {
            let reason = tool_result_text(&end_record);
            let reason = if reason.trim().is_empty() {
                "host dispatch policy refused the subagent call".to_string()
            } else {
                truncate_chars(&redact_output(reason.trim(), 300), 300)
            };
            rpc.kill_now();
            return Err(format!("generic subagent call refused or failed: {reason}"));
        }
        let start_record = find_subagent_event(&records, "tool_execution_start");
        let Some(start_record) = start_record else {
            rpc.kill_now();
            return Err("generic subagent call is missing its tool start record".to_string());
        };
        let raw_args = start_record.get("args").cloned().unwrap_or(Value::Null);
        if let Err(error) = validate_tool_args_against_request(&raw_args, request) {
            rpc.kill_now();
            return Err(error);
        }

        let rows = match list_processes() {
            Ok(rows) => rows,
            Err(error) => {
                rpc.kill_now();
                return Err(error);
            }
        };
        let parent = capture_parent_identity(rpc.pid, &rows).ok();
        if request.mode == DispatchMode::Async && parent.is_none() {
            rpc.kill_now();
            return Err("generic subagent dispatcher parent identity could not be verified".to_string());
        }
        let outcome = match request.mode {
            DispatchMode::Sync => {
                let (run_id, binding) =
                    match payload_binding(
                        session,
                        &data_dir,
                        &records,
                        request,
                        &workspace,
                        parent,
                        owner_session,
                        scope,
                    ) {
                        Ok(value) => value,
                        Err(error) => {
                            rpc.kill_now();
                            return Err(error);
                        }
                    };
                let success = binding.state == NativeRunState::Completed
                    && receipt.results_success != Some(false)
                    && !receipt.timed_out
                    && !receipt.cancelled;
                let text = tool_result_text(&end_record);
                let error = if success {
                    None
                } else {
                    Some(if receipt.timed_out {
                        "generic subagent run timed out; no retry or mode switch".to_string()
                    } else {
                        format!(
                            "generic subagent run finished in state {}; no retry or mode switch",
                            binding.state.as_str()
                        )
                    })
                };
                rpc.close(false);
                DispatchOutcome {
                    mode: DispatchMode::Sync,
                    state: if success { "completed" } else { "failed" }.to_string(),
                    run_id,
                    text: clean_text(&text, MAX_TEXT_CHARS * 2),
                    error,
                }
            }
            DispatchMode::Async => {
                let (run_id, mut binding) = match payload_binding(
                    session,
                    &data_dir,
                    &records,
                    request,
                    &workspace,
                    parent.clone(),
                    owner_session,
                    scope,
                ) {
                    Ok(value) => value,
                    Err(error) => {
                        rpc.kill_now();
                        let _ = terminate_unbound_runner(&data_dir, &receipt.run_id.clone().unwrap_or_default(), parent.as_ref().map(|p| p.pid));
                        return Err(error);
                    }
                };
                if binding.mode != NativeRunMode::Async {
                    rpc.kill_now();
                    let _ = execute_stop_or_interrupt(
                        &data_dir,
                        &mut binding,
                        ControlAction::Stop,
                        now_unix_ms(),
                        Duration::from_millis(DEFAULT_TERMINATION_GRACE_MS),
                    );
                    return Err("generic subagent binding mode mismatch".to_string());
                }
                let bind_deadline = Instant::now() + Duration::from_secs(20);
                let mut bound = false;
                while Instant::now() < bind_deadline {
                    if cancel.load(Ordering::SeqCst) {
                        break;
                    }
                    let rows = list_processes().unwrap_or_default();
                    match bind_runner_identity(&data_dir, &mut binding, &rows, now_unix_ms()) {
                        Ok(Some(_)) => {
                            bound = true;
                            break;
                        }
                        Ok(None) => {}
                        Err(error) => {
                            rpc.kill_now();
                            let _ = execute_stop_or_interrupt(
                                &data_dir,
                                &mut binding,
                                ControlAction::Stop,
                                now_unix_ms(),
                                Duration::from_millis(DEFAULT_TERMINATION_GRACE_MS),
                            );
                            return Err(format!("generic subagent runner bind failed: {error}"));
                        }
                    }
                    thread::sleep(Duration::from_millis(40));
                }
                if !bound {
                    rpc.kill_now();
                    let stopped = execute_stop_or_interrupt(
                        &data_dir,
                        &mut binding,
                        ControlAction::Stop,
                        now_unix_ms(),
                        Duration::from_millis(DEFAULT_TERMINATION_GRACE_MS),
                    );
                    terminate_unbound_runner(&data_dir, &run_id, parent.as_ref().map(|p| p.pid));
                    if stopped.is_err() {
                        // Best effort: unbound runner scan above still runs.
                    }
                    return Err(if cancel.load(Ordering::SeqCst) {
                        "generic subagent dispatch cancelled by host".to_string()
                    } else {
                        "generic subagent detached runner did not appear for verified ownership"
                            .to_string()
                    });
                }
                // Close the dispatcher parent before returning; the host owns
                // delivery from here and the child keeps running detached.
                rpc.close(false);
                if cancel.load(Ordering::SeqCst) {
                    let _ = execute_stop_or_interrupt(
                        &data_dir,
                        &mut binding,
                        ControlAction::Stop,
                        now_unix_ms(),
                        Duration::from_millis(DEFAULT_TERMINATION_GRACE_MS),
                    );
                    return Err("generic subagent dispatch cancelled by host".to_string());
                }
                DispatchOutcome {
                    mode: DispatchMode::Async,
                    state: "started".to_string(),
                    run_id,
                    text: String::new(),
                    error: None,
                }
            }
        };
        Ok(outcome)
    })();
    // Always release the active slot when the launch call returns (the async
    // run is protected by its binding/ledger, and stop uses the run id).
    unregister_active(&key);
    launch
}

fn has_event_value(value: &Value, event_type: &str) -> bool {
    value.get("type").and_then(Value::as_str) == Some(event_type)
}

/// One host observer tick for the Super Bot owner session. Returns a terminal
/// outcome only for this run's single claimed host wake (or a non-deliverable
/// cancelled/interrupted state); an already-delivered ledger never delivers a
/// second result.
pub(super) fn tick(session: &SessionState, run_id: &str) -> Result<TickOutcome, String> {
    let data_dir = session.data_dir();
    let now = now_unix_ms();
    let tick = tick_session_lifecycle(
        &data_dir,
        OWNER_SESSION,
        now,
        true,
        Duration::from_millis(DEFAULT_TERMINATION_GRACE_MS),
    )?;
    if let Some(wake) = tick.wakes.iter().find(|wake| wake.run_id == run_id) {
        let ok = matches!(wake.report.status, WorkerStatus::Completed);
        let detail = truncate_chars(&redact_output(&wake.report.text, MAX_TEXT_CHARS), MAX_TEXT_CHARS);
        return Ok(TickOutcome {
            terminal: true,
            delivered: true,
            ok,
            detail,
        });
    }
    if let Ok(binding) = load_binding(&data_dir, run_id)
        && binding.owner_session == OWNER_SESSION
    {
        if matches!(
            binding.state,
            NativeRunState::Cancelled | NativeRunState::Interrupted
        ) {
            let reason = binding
                .state_reason
                .unwrap_or_else(|| format!("generic subagent run {}", binding.state.as_str()));
            return Ok(TickOutcome {
                terminal: true,
                delivered: false,
                ok: false,
                detail: truncate_chars(&redact_output(&reason, 300), 300),
            });
        }
        if binding.state.is_deliverable_terminal()
            && read_delivery(&data_dir, run_id).ok().flatten().is_some()
        {
            return Ok(TickOutcome {
                terminal: true,
                delivered: false,
                ok: false,
                detail: String::new(),
            });
        }
    }
    if !tick.errors.is_empty() {
        return Err(format!(
            "generic subagent observer: {}",
            truncate_chars(&redact_output(&tick.errors.join("; "), 300), 300)
        ));
    }
    Ok(TickOutcome::default())
}

/// One host observer tick for the browser-operator owner session. Observes the
/// binding from bounded authoritative artifacts, enforces the host deadline and
/// binds/registers the runner for app-exit cleanup through the shared PI-04
/// tick. Any host wake produced for `superbot:browser` is intentionally not
/// routed to the main Bot result queue; the caller maps the structured result.
/// Consecutive observer errors are surfaced so the browser loop's bounded
/// breaker can fail closed.
pub(super) fn tick_browser(
    session: &SessionState,
    run_id: &str,
) -> Result<BrowserObserverTick, String> {
    let data_dir = session.data_dir();
    let now = now_unix_ms();
    let tick = tick_session_lifecycle(
        &data_dir,
        BROWSER_OWNER_SESSION,
        now,
        true,
        Duration::from_millis(DEFAULT_TERMINATION_GRACE_MS),
    )?;
    let binding = load_binding(&data_dir, run_id)?;
    if binding.owner_session != BROWSER_OWNER_SESSION {
        return Err("browser-operator binding owner mismatch".to_string());
    }
    let state = binding.state;
    let terminal = state.is_terminal();
    if !terminal && !tick.errors.is_empty() {
        return Err(format!(
            "browser-operator observer: {}",
            truncate_chars(&redact_output(&tick.errors.join("; "), 300), 300)
        ));
    }
    Ok(BrowserObserverTick {
        terminal,
        state,
        state_reason: binding
            .state_reason
            .map(|reason| truncate_chars(&redact_output(&reason, 300), 300)),
    })
}

/// Host-requested stop/reap for one browser-operator run. Active runs use the
/// PI-04 verified stop path (same helper as the generic host cancel; PI-07
/// trusted-UI controls and approval ledger arrive with B3b). A terminal
/// binding is never rewritten: a residual verified runner, if any, is only
/// terminated and never signalled by raw pid.
pub(super) fn stop_browser(session: &SessionState, run_id: &str) -> Result<(), String> {
    let data_dir = session.data_dir();
    let mut binding = load_binding(&data_dir, run_id)?;
    if binding.owner_session != BROWSER_OWNER_SESSION {
        return Err("browser-operator binding owner mismatch".to_string());
    }
    let grace = Duration::from_millis(DEFAULT_TERMINATION_GRACE_MS);
    if binding.state.is_terminal() {
        if let Some(identity) = binding.runner.clone() {
            let parent_pid = binding.parent.as_ref().map(|parent| parent.pid);
            let _ = terminate_owned_runner(&identity, parent_pid, grace)?;
        }
        return Ok(());
    }
    execute_stop_or_interrupt(
        &data_dir,
        &mut binding,
        ControlAction::Stop,
        now_unix_ms(),
        grace,
    )?;
    Ok(())
}

/// One host observer tick for an Anvi workspace subagent run (`agent.wait`,
/// ANVI-ARCH-05). Mirrors `tick` but only observes the isolated
/// `superbot:anvi` owner session and reports the native terminal state so the
/// host hub can record stopped/interrupted/failed/completed truthfully.
pub(super) struct AnviTickOutcome {
    pub terminal: bool,
    pub delivered: bool,
    pub ok: bool,
    pub detail: String,
    pub state: Option<String>,
}

impl Default for AnviTickOutcome {
    fn default() -> Self {
        Self {
            terminal: false,
            delivered: false,
            ok: false,
            detail: String::new(),
            state: None,
        }
    }
}

fn anvi_record_state(state: NativeRunState) -> &'static str {
    match state {
        NativeRunState::Completed => "completed",
        NativeRunState::Failed => "failed",
        NativeRunState::Cancelled => "stopped",
        NativeRunState::TimedOut => "failed",
        NativeRunState::Interrupted => "interrupted",
        NativeRunState::Pending | NativeRunState::Running | NativeRunState::Unknown => "running",
    }
}

/// One observer tick for an Anvi workspace subagent run. A terminal binding
/// that was cancelled/interrupted surfaces as `delivered:false` with its
/// native state, so the host hub records the true ending without inventing a
/// result; a delivered terminal wake is the single claimed host wake.
pub(super) fn tick_anvi(session: &SessionState, run_id: &str) -> Result<AnviTickOutcome, String> {
    let data_dir = session.data_dir();
    let now = now_unix_ms();
    let tick = tick_session_lifecycle(
        &data_dir,
        ANVI_AGENT_OWNER_SESSION,
        now,
        true,
        Duration::from_millis(DEFAULT_TERMINATION_GRACE_MS),
    )?;
    if let Some(wake) = tick.wakes.iter().find(|wake| wake.run_id == run_id) {
        let ok = matches!(wake.report.status, WorkerStatus::Completed);
        let state = match wake.report.status {
            WorkerStatus::Completed => "completed",
            WorkerStatus::Failed => "failed",
            WorkerStatus::Interrupted => "interrupted",
            WorkerStatus::Running => "running",
        };
        let detail = truncate_chars(&redact_output(&wake.report.text, MAX_TEXT_CHARS), MAX_TEXT_CHARS);
        return Ok(AnviTickOutcome {
            terminal: true,
            delivered: true,
            ok,
            detail,
            state: Some(state.to_string()),
        });
    }
    if let Ok(binding) = load_binding(&data_dir, run_id)
        && binding.owner_session == ANVI_AGENT_OWNER_SESSION
        && binding.state.is_terminal()
    {
        let ok = binding.state == NativeRunState::Completed;
        let detail = match &binding.state_reason {
            Some(reason) => reason.clone(),
            None if ok => String::new(),
            None => format!("anvi subagent run {}", binding.state.as_str()),
        };
        return Ok(AnviTickOutcome {
            terminal: true,
            delivered: false,
            ok,
            detail: truncate_chars(&redact_output(&detail, 300), 300),
            state: Some(anvi_record_state(binding.state).to_string()),
        });
    }
    if !tick.errors.is_empty() {
        return Err(format!(
            "anvi subagent observer: {}",
            truncate_chars(&redact_output(&tick.errors.join("; "), 300), 300)
        ));
    }
    Ok(AnviTickOutcome::default())
}

/// Explicit host stop/cancel for one Anvi workspace subagent. Mirrors
/// `cancel` but is confined to bindings owned by `superbot:anvi`; a binding of
/// another owner session is refused rather than signalled.
pub(super) fn cancel_anvi(
    session: &SessionState,
    task_id: Option<&str>,
    run_id: Option<&str>,
) -> Result<(), String> {
    let data_dir = session.data_dir();
    let mut flag_set = false;
    if let Some(task_id) = task_id {
        if let Some(flag) = active_cancel_flag(task_id) {
            flag.store(true, Ordering::SeqCst);
            flag_set = true;
        }
    }
    if let Some(run_id) = run_id {
        match load_binding(&data_dir, run_id) {
            Ok(mut binding) if binding.owner_session == ANVI_AGENT_OWNER_SESSION => {
                if !binding.state.is_terminal() {
                    let _ = execute_stop_or_interrupt(
                        &data_dir,
                        &mut binding,
                        ControlAction::Stop,
                        now_unix_ms(),
                        Duration::from_millis(DEFAULT_TERMINATION_GRACE_MS),
                    )?;
                }
            }
            Ok(_) => {
                return Err(
                    "Anvi subagent cancel refuses a binding owned by another owner session"
                        .to_string(),
                );
            }
            Err(_) => {}
        }
    }
    if let Some(task_id) = task_id
        && !flag_set
    {
        unregister_active(task_id);
    }
    Ok(())
}

/// Explicit host stop/cancel for one Super Bot generic dispatch. Ends the
/// owned runner after identity verification, marks the binding cancelled so no
/// wake is ever delivered, and flips the launch cancel flag for sync work in
/// progress.
pub(super) fn cancel(
    session: &SessionState,
    task_id: Option<&str>,
    run_id: Option<&str>,
) -> Result<(), String> {
    let data_dir = session.data_dir();
    let mut flag_set = false;
    if let Some(task_id) = task_id {
        if let Some(flag) = active_cancel_flag(task_id) {
            flag.store(true, Ordering::SeqCst);
            flag_set = true;
        }
    }
    if let Some(run_id) = run_id {
        match load_binding(&data_dir, run_id) {
            Ok(mut binding) if binding.owner_session == OWNER_SESSION => {
                if !binding.state.is_terminal() {
                    let _ = execute_stop_or_interrupt(
                        &data_dir,
                        &mut binding,
                        ControlAction::Stop,
                        now_unix_ms(),
                        Duration::from_millis(DEFAULT_TERMINATION_GRACE_MS),
                    )?;
                }
            }
            Ok(_) => {
                return Err(
                    "generic subagent cancel refuses a binding owned by another session".to_string(),
                );
            }
            Err(_) => {}
        }
    }
    if let Some(task_id) = task_id {
        if flag_set {
            // The launcher loop observes the flag and reaps its child; keep the
            // entry until it exits so a second dispatch cannot overlap.
        } else {
            unregister_active(task_id);
        }
    }
    Ok(())
}

#[cfg(test)]
mod active_dispatch_tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard};

    // `active_map` is process-wide, so these tests use unique keys and run one
    // at a time to avoid interfering with each other.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn serial() -> MutexGuard<'static, ()> {
        SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn register_active_allows_two_distinct_and_rejects_third() {
        let _guard = serial();
        assert_eq!(MAX_ACTIVE_DISPATCHES, 2);
        let pid = std::process::id();
        let k1 = format!("test-active-limit-{pid}-a");
        let k2 = format!("test-active-limit-{pid}-b");
        let k3 = format!("test-active-limit-{pid}-c");
        unregister_active(&k1);
        unregister_active(&k2);
        unregister_active(&k3);

        let (cancel1, returned1) = register_active(&k1).expect("first slot");
        assert_eq!(returned1, k1);
        assert!(!cancel1.load(Ordering::SeqCst));
        let (cancel2, returned2) = register_active(&k2).expect("second slot");
        assert_eq!(returned2, k2);
        assert!(!Arc::ptr_eq(&cancel1, &cancel2));

        let error = register_active(&k3).expect_err("third distinct key rejected");
        assert!(error.contains("at most 2 active dispatches"), "{error}");
        assert!(error.contains("stop one first"), "{error}");
        assert!(
            active_cancel_flag(&k3).is_none(),
            "rejected key must not reserve a slot"
        );

        let duplicate = register_active(&k1).expect_err("duplicate key rejected");
        assert!(duplicate.contains(&format!("already active ({k1})")), "{duplicate}");
        assert_eq!(
            active_cancel_flag(&k1).map(|flag| Arc::ptr_eq(&flag, &cancel1)),
            Some(true),
            "duplicate rejection must not replace the original cancel flag"
        );

        unregister_active(&k1);
        assert!(active_cancel_flag(&k1).is_none());
        assert!(
            active_cancel_flag(&k2).is_some(),
            "unregistering one key must keep the other active slot"
        );
        let (cancel3, _) = register_active(&k3).expect("freed slot accepts a new key");
        assert!(!Arc::ptr_eq(&cancel2, &cancel3));
        unregister_active(&k2);
        unregister_active(&k3);
        assert!(active_cancel_flag(&k2).is_none());
        assert!(active_cancel_flag(&k3).is_none());
    }

    #[test]
    fn active_cancel_flags_and_cleanup_are_independent_per_key() {
        let _guard = serial();
        let pid = std::process::id();
        let k1 = format!("test-active-flags-{pid}-a");
        let k2 = format!("test-active-flags-{pid}-b");
        let k3 = format!("test-active-flags-{pid}-c");
        unregister_active(&k1);
        unregister_active(&k2);
        unregister_active(&k3);

        let (flag1, _) = register_active(&k1).expect("first slot");
        let (flag2, _) = register_active(&k2).expect("second slot");
        let observed1 = active_cancel_flag(&k1).expect("first flag");
        let observed2 = active_cancel_flag(&k2).expect("second flag");
        assert!(Arc::ptr_eq(&observed1, &flag1));
        assert!(Arc::ptr_eq(&observed2, &flag2));

        observed1.store(true, Ordering::SeqCst);
        assert!(flag1.load(Ordering::SeqCst));
        assert!(
            !flag2.load(Ordering::SeqCst),
            "cancelling one active dispatch must not cancel the other"
        );
        assert!(active_cancel_flag(&k3).is_none());

        unregister_active(&k1);
        assert!(active_cancel_flag(&k1).is_none());
        assert!(
            active_cancel_flag(&k2).is_some(),
            "unregister must remove only its own key"
        );
        let (flag3, _) = register_active(&k3).expect("released slot can be reused");
        assert!(!flag3.load(Ordering::SeqCst));
        let duplicate = register_active(&k2).expect_err("duplicate at full capacity");
        assert!(duplicate.contains("already active"), "{duplicate}");

        unregister_active(&k2);
        unregister_active(&k3);
        assert!(active_cancel_flag(&k2).is_none());
        assert!(active_cancel_flag(&k3).is_none());
    }
}

#[cfg(test)]
mod browser_model_projection_tests {
    use super::*;
    use serde_json::json;

    fn browser_request() -> DispatchRequest {
        DispatchRequest {
            mode: DispatchMode::Async,
            agent: BROWSER_OPERATOR_AGENT.to_string(),
            brief: "打开本地验收页".into(),
            model: "magpie/auto/deepseek-v4.1-flash".into(),
            provider: "magpie".into(),
            model_id: "auto/deepseek-v4.1-flash".into(),
            thinking: "off".into(),
            label: Some("browser:task".into()),
            timeout_ms: DEFAULT_TIMEOUT_MS,
            gate_open: true,
        }
    }

    fn start_record(request: &DispatchRequest) -> Value {
        json!({
            "type": "tool_execution_start",
            "toolName": "subagent",
            "toolCallId": "call_test",
            "args": {
                "agent": request.agent,
                "task": request.brief,
                "async": true,
                "context": "fresh",
                "model": format!("{}:{}", request.model, request.thinking),
                "timeoutMs": request.timeout_ms,
                "label": request.label,
            }
        })
    }

    #[test]
    fn browser_projection_accepts_host_selected_model_without_enabled_catalog_row() {
        // What native_model_catalog() returns for the discovered bare Pi rows:
        // `auto/deepseek-v4.1-flash` splits into provider `auto`, id `deepseek-v4.1-flash`.
        let catalog = vec![
            ModelCatalogEntry {
                provider: "auto".into(),
                id: "deepseek-v4.1-flash".into(),
                thinking_levels: Vec::new(),
            },
            ModelCatalogEntry {
                provider: "auto".into(),
                id: "gpt-6.1-sol".into(),
                thinking_levels: Vec::new(),
            },
        ];
        let request = browser_request();
        let record = start_record(&request);
        let scratch = std::env::temp_dir().join(format!(
            "anvil-browser-projection-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).expect("scratch dir");
        let context_cwd = scratch.to_string_lossy().into_owned();

        // Without augmentation the lifecycle projector rejects the host-selected model.
        let bridge =
            NativeSessionBridge::new(&scratch, DispatchScope::Browser.owner_session()).expect("bridge");
        let mut context = NativeProjectionContext::new(&context_cwd);
        context.parent_model = Some((request.provider.clone(), request.model_id.clone()));
        context.catalog = catalog.clone();
        let rejected = bridge
            .project_record(&record, &context, 1)
            .expect("project start");
        assert_eq!(rejected[0].kind, "rejected");
        assert!(
            rejected[0]
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("unavailable in the host model catalog"),
            "{:?}",
            rejected[0].reason
        );

        // Browser scope accepts the host-resolved Pi default; generic scope does not.
        context.catalog = projection_catalog(DispatchScope::Browser, &request, catalog.clone());
        let accepted = bridge
            .project_record(&record, &context, 1)
            .expect("project start with browser catalog");
        assert_eq!(accepted[0].kind, "request_recorded");
        assert_eq!(accepted[0].tool_call_id.as_deref(), Some("call_test"));

        let generic = projection_catalog(DispatchScope::Generic, &request, catalog.clone());
        assert_eq!(generic, catalog);
        context.catalog = generic;
        let still_rejected = bridge
            .project_record(&record, &context, 1)
            .expect("project generic start");
        assert_eq!(still_rejected[0].kind, "rejected");

        // An already seeded provider-qualified catalog row is kept as-is (including
        // its thinking levels), so the augmentation never widens a known entry.
        let seeded = vec![ModelCatalogEntry {
            provider: "magpie".into(),
            id: "auto/deepseek-v4.1-flash".into(),
            thinking_levels: vec!["medium".into()],
        }];
        assert_eq!(
            projection_catalog(DispatchScope::Browser, &request, seeded.clone()),
            seeded
        );

        let _ = std::fs::remove_dir_all(&scratch);
    }
}
