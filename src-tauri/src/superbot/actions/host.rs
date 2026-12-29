//! Host-side execution of the main Bot's restricted action surface.
//!
//! Every action is prepared first: arguments are validated strictly, host
//! preconditions are captured from the live stores, and a one-time token is
//! recorded. `execute` consumes that token, checks the user's approval decision
//! for approval-gated writes, and revalidates every bound precondition immediately before
//! touching a service. The model never receives a generic invoke, a path, a
//! shell or an approval flag it can set.

use std::collections::HashSet;

use anvil_catalog::Store;
use anvil_catalog::channel::{ChannelPeerRecord, ChannelRecord};
use anvil_catalog::connector;
use anvil_catalog::model::{AgentDraft, AgentRecord, ModelRecord};
use anvil_session::memory::{
    MemoryDraft, PROMPT_BUDGET, normalize_kind, normalize_text, rank_memories,
};
use anvil_session::model::{Role, SessionStatus, THINKING_LEVELS};
use anvil_session::schedule::{self, ScheduleDraft, ScheduleTarget};
use anvil_session::SessionQuery;
use serde_json::{Map, Value, json};
use tauri::AppHandle;

use crate::session::{SendReport, SessionState};
use crate::superbot::subagent;
use super::redact_output;

use super::pending::{self, ACTION_TTL_MS, Pending};
use super::schema::{
    self, bounded_params, only_keys, optional_bool, optional_i64, optional_limit, optional_text,
    object_args, preview_json, redact_text, redact_value, required_prompt, required_text, truncate,
};

/// The only host side effects the action layer cannot do directly from a
/// `SessionState`/SQLite path. Production binds these to the existing services
/// (which keep credentials inside the host); unit tests use a recorder.
pub(super) trait External {
    fn call_connector(&self, connector_id: &str, tool: &str, params: &Value) -> Value;
    fn push_channel(&self, channel_id: &str, peer_key: &str, text: &str) -> Result<usize, String>;
}

/// Production bridge into the existing connector and channel services.
pub(super) struct AppExternal<'a> {
    pub app: &'a AppHandle,
}

impl External for AppExternal<'_> {
    fn call_connector(&self, connector_id: &str, tool: &str, params: &Value) -> Value {
        crate::connectors::call_tool(self.app, connector_id, tool, params)
    }

    fn push_channel(&self, channel_id: &str, peer_key: &str, text: &str) -> Result<usize, String> {
        crate::channels::push::push_text(self.app, channel_id, peer_key, text, &[])
    }
}

/// Fixed policy: a delegated/new turn never inherits a higher tool permission.
pub(super) fn delegated_permission(_agent_permission: &str) -> &'static str {
    "readonly"
}

fn catalog_store(session: &SessionState) -> Result<Store, String> {
    let path = session.catalog_database();
    if !path.exists() {
        return Err("catalog is not ready: no model/Bot inventory has been created yet".to_string());
    }
    Store::open(path).map_err(|error| format!("catalog: {error}"))
}

fn agents_of(store: &Store) -> Result<Vec<AgentRecord>, String> {
    store
        .agents()
        .map_err(|error| format!("catalog agents: {}", error.to_wire()))
}

fn models_of(store: &Store) -> Result<Vec<ModelRecord>, String> {
    store
        .models()
        .map_err(|error| format!("catalog models: {}", error.to_wire()))
}

fn find_model(
    store: &Store,
    runtime_id: &str,
    model_id: &str,
) -> Result<ModelRecord, String> {
    models_of(store)?
        .into_iter()
        .find(|row| row.runtime_id == runtime_id && row.model_id == model_id)
        .ok_or_else(|| format!("model {runtime_id}/{model_id} is not in the catalog"))
}

fn find_agent(store: &Store, selector: &str) -> Result<AgentRecord, String> {
    let needle = selector.trim();
    if needle.is_empty() {
        return Err("a Bot selector is required".to_string());
    }
    let mut matches: Vec<AgentRecord> = agents_of(store)?
        .into_iter()
        .filter(|agent| {
            agent.id.eq_ignore_ascii_case(needle)
                || agent.slug.eq_ignore_ascii_case(needle)
                || agent.name.eq_ignore_ascii_case(needle)
        })
        .collect();
    match matches.len() {
        1 => Ok(matches.remove(0)),
        0 => Err(format!("no Bot matches {needle:?}")),
        _ => Err(format!(
            "Bot selector {needle:?} is ambiguous; use the Bot id"
        )),
    }
}

fn find_agent_id(store: &Store, id: &str) -> Result<AgentRecord, String> {
    agents_of(store)?
        .into_iter()
        .find(|agent| agent.id == id)
        .ok_or_else(|| format!("Bot {id} no longer exists"))
}

fn bot_view(agent: &AgentRecord) -> Value {
    json!({
        "id": agent.id,
        "name": agent.name,
        "slug": agent.slug,
        "description": redact_text(&agent.description, 300),
        "runtimeId": agent.runtime_id,
        "modelId": agent.model_id,
        "permission": agent.permission,
        "thinking": agent.thinking,
        "enabled": agent.enabled,
        "groupKind": agent.group_kind,
        "delegationPolicy": agent.delegation_policy,
        "concurrency": agent.concurrency,
    })
}

fn model_view(model: &ModelRecord) -> Value {
    json!({
        "runtimeId": model.runtime_id,
        "modelId": model.model_id,
        "displayName": model.display_name,
        "enabled": model.enabled,
        "isDefault": model.is_default,
        "verified": model.verified,
        "contextWindow": model.context_window,
        "maxTokens": model.max_tokens,
        "updatedAt": model.updated_at,
    })
}

fn session_view(summary: &anvil_session::SessionSummary) -> Value {
    json!({
        "id": summary.id,
        "title": summary.title,
        "status": summary.status.as_str(),
        "runtimeId": summary.runtime_id,
        "model": summary.model,
        "agentId": summary.agent_id,
        "messageCount": summary.message_count,
        "pinned": summary.pinned,
        "archived": summary.archived,
        "updatedAt": summary.updated_at,
    })
}

/// Conservative write classification: anything that looks like a mutation or
/// outbound transfer requires the approved `write_connector` path; only the
/// connector's explicit read/list/search tools are classified read-only.
fn is_write_tool(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "create", "send", "append", "write", "update", "delete", "remove", "set",
        "move", "copy", "post", "put", "patch", "share", "invite", "insert", "add",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Only an explicit false-like value disables a connector guard, matching
/// `connectors::Config::flag`; bool `false` is also treated as disabled.
fn flag_disabled(config: &serde_json::Map<String, Value>, key: &str) -> bool {
    match config.get(key) {
        Some(Value::Bool(false)) => true,
        Some(Value::String(value)) => matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "false" | "0" | "no"
        ),
        _ => false,
    }
}

/// Fail closed before any connector write/send when the connector's own guard
/// is switched off (mail: `allowSend`; Notion/DingTalk: `allowWrite`).
fn ensure_connector_write_allowed(row: &anvil_catalog::connector::ConnectorRow) -> Result<(), String> {
    if flag_disabled(&row.config, "allowWrite") {
        return Err(format!(
            "connector {} has allowWrite disabled in settings",
            row.id
        ));
    }
    if row.kind.eq_ignore_ascii_case("MAIL") && flag_disabled(&row.config, "allowSend") {
        return Err(format!(
            "connector {} has allowSend disabled in settings",
            row.id
        ));
    }
    Ok(())
}

fn validate_slug(slug: &str) -> Result<(), String> {
    if slug.is_empty() {
        return Ok(());
    }
    if slug.chars().count() > 64 {
        return Err("slug exceeds 64 characters".to_string());
    }
    if !slug
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("slug may only contain ASCII letters, digits, '-' and '_'".to_string());
    }
    Ok(())
}

fn present_slugs(agents: &[AgentRecord]) -> HashSet<String> {
    agents
        .iter()
        .map(|agent| agent.slug.to_ascii_lowercase())
        .collect()
}

fn derive_slug(name: &str, taken: &HashSet<String>) -> String {
    let mut base = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            base.push(c.to_ascii_lowercase());
        } else if (c.is_whitespace() || c == '-' || c == '_') && !base.ends_with('-') && !base.is_empty() {
            base.push('-');
        }
        if base.len() >= 40 {
            break;
        }
    }
    let base = base.trim_matches('-').to_string();
    let base = if base.is_empty() { "bot".to_string() } else { base };
    if !taken.contains(&base) {
        return base;
    }
    for index in 2..1000 {
        let candidate = format!("{base}-{index}");
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
    format!("{base}-{}", pending::now_ms())
}

struct Draft {
    args: Value,
    public_args: Value,
    preconditions: Value,
    preview: String,
}

fn draft(
    args: Value,
    preconditions: Value,
    preview: String,
) -> Draft {
    let public_args = redact_value(&args);
    Draft {
        args,
        public_args,
        preconditions,
        preview: truncate(&redact_text(&preview, 1200), 1200),
    }
}

/// Prepare one action against the given session state and clock. Platform,
/// native switch, policy and lifecycle gates are enforced in `ensure_gate`.
pub(super) fn prepare_with(
    session: &SessionState,
    name: &str,
    args: &Value,
    now_ms: i64,
    ttl_ms: i64,
) -> Result<Value, String> {
    prepare_with_gate(session, name, args, now_ms, ttl_ms, false)
}

/// Same as [`prepare_with`], with an explicit gate-open seam for isolated
/// real-process tests. Platform, switch, policy and model validation are still
/// enforced inside `ensure_gate`/`validate_model_thinking`.
pub(super) fn prepare_with_gate(
    session: &SessionState,
    name: &str,
    args: &Value,
    now_ms: i64,
    ttl_ms: i64,
    dispatch_gate_open: bool,
) -> Result<Value, String> {
    let def = schema::action(name).ok_or_else(|| format!("unknown action: {name}"))?;
    let map = object_args(args)?;
    only_keys(&map, def.allowed_keys)?;
    let draft = match name {
        "list_bots" => prepare_list_bots(&map)?,
        "create_bot" => prepare_create_bot(session, &map)?,
        "delegate_to_bot" => prepare_delegate_to_bot(session, &map)?,
        "list_models" => prepare_list_models(session, &map)?,
        "search_sessions" => prepare_search_sessions(&map)?,
        "read_session" => prepare_read_session(session, &map)?,
        "create_session" => prepare_create_session(session, &map)?,
        "send_existing_session" => prepare_send_existing(session, &map)?,
        "search_memory" => prepare_search_memory(&map)?,
        "save_memory" => prepare_save_memory(&map)?,
        "list_connectors" => prepare_list_connectors(&map)?,
        "read_connector" | "write_connector" => prepare_connector(session, name, &map)?,
        "list_schedules" => prepare_list_schedules(&map)?,
        "create_schedule" => prepare_create_schedule(session, &map)?,
        "list_channels" => prepare_list_channels(&map)?,
        "send_channel" => prepare_send_channel(session, &map)?,
        "dispatch_subagent" => {
            prepare_dispatch_subagent(session, &map, dispatch_gate_open)?
        }
        other => return Err(format!("unknown action: {other}")),
    };
    let expires_at_ms = now_ms.saturating_add(ttl_ms);
    let token = pending::insert(Pending {
        name: name.to_string(),
        args: draft.args.clone(),
        public_args: draft.public_args.clone(),
        preconditions: draft.preconditions.clone(),
        requires_approval: def.requires_approval,
        preview: draft.preview.clone(),
        expires_at_ms,
        dispatch_gate_open,
    })?;
    Ok(json!({
        "name": name,
        "args": draft.public_args,
        "requiresApproval": def.requires_approval,
        "permission": def.permission,
        "preview": draft.preview,
        "preconditions": draft.preconditions,
        "expiresAt": expires_at_ms,
        "token": token,
    }))
}

/// Validate and execute one host-held prepared action.
pub(super) fn execute_with(
    session: &SessionState,
    external: &dyn External,
    prepared: &Value,
    approved: bool,
    now_ms: i64,
) -> Result<Value, String> {
    execute_with_task(session, external, None, prepared, approved, now_ms)
}

/// Same as [`execute_with`], carrying the coordinator task id for generic
/// subagent cancellation.
pub(super) fn execute_with_task(
    session: &SessionState,
    external: &dyn External,
    task_id: Option<&str>,
    prepared: &Value,
    approved: bool,
    now_ms: i64,
) -> Result<Value, String> {
    execute_with_task_progress(
        session,
        external,
        task_id,
        prepared,
        approved,
        now_ms,
        &mut |_| {},
    )
}

/// Same as [`execute_with_task`], reporting bounded progress updates to the
/// caller. Only the delegated-session actions report progress today: the
/// session id is emitted before the blocking run so the coordinator can bind
/// and steer/stop the live session.
pub(super) fn execute_with_task_progress(
    session: &SessionState,
    external: &dyn External,
    task_id: Option<&str>,
    prepared: &Value,
    approved: bool,
    now_ms: i64,
    progress: &mut dyn FnMut(Value),
) -> Result<Value, String> {
    let object = prepared
        .as_object()
        .ok_or_else(|| "prepared action must be a JSON object".to_string())?;
    let token = object
        .get("token")
        .and_then(Value::as_str)
        .ok_or_else(|| "prepared action is missing its host token".to_string())?;
    let record = pending::take(token, now_ms)?;
    if object.get("name").and_then(Value::as_str) != Some(record.name.as_str())
        || object.get("args") != Some(&record.public_args)
    {
        return Err(
            "superbot actions: prepared action does not match the host-issued payload; prepare again"
                .to_string(),
        );
    }
    if record.requires_approval && !approved {
        return Err(format!(
            "superbot actions: {} requires explicit approval from the local UI",
            record.name
        ));
    }
    let args = record
        .args
        .as_object()
        .ok_or_else(|| "prepared action arguments are not an object".to_string())?;
    match record.name.as_str() {
        "list_bots" => execute_list_bots(session, args),
        "create_bot" => execute_create_bot(session, args, &record.preconditions),
        "delegate_to_bot" => {
            execute_delegate_to_bot(session, args, &record.preconditions, progress)
        }
        "list_models" => execute_list_models(session, args),
        "search_sessions" => execute_search_sessions(session, args),
        "read_session" => execute_read_session(session, args),
        "create_session" => execute_create_session(session, args, &record.preconditions),
        "send_existing_session" => {
            execute_send_existing(session, args, &record.preconditions, progress)
        }
        "search_memory" => execute_search_memory(session, args),
        "save_memory" => execute_save_memory(session, args, &record.preconditions),
        "list_connectors" => execute_list_connectors(session),
        "read_connector" | "write_connector" => execute_connector(
            session,
            external,
            &record.name,
            args,
            &record.preconditions,
        ),
        "list_schedules" => execute_list_schedules(session),
        "create_schedule" => execute_create_schedule(session, args, &record.preconditions),
        "list_channels" => execute_list_channels(session),
        "send_channel" => {
            execute_send_channel(session, external, args, &record.preconditions)
        }
        "dispatch_subagent" => execute_dispatch_subagent(
            session,
            args,
            &record.preconditions,
            task_id,
            record.dispatch_gate_open,
        ),
        other => Err(format!("unknown action: {other}")),
    }
}

fn prepare_dispatch_subagent(
    session: &SessionState,
    map: &Map<String, Value>,
    gate_open: bool,
) -> Result<Draft, String> {
    let mode_raw = required_text(map, "mode", 16)?;
    let mode = subagent::DispatchMode::parse(&mode_raw).ok_or_else(|| {
        "mode must be explicitly \"sync\" or \"async\" (no default switch)".to_string()
    })?;
    let agent = optional_text(map, "agent", 32)?.unwrap_or_else(|| "scout".to_string());
    if !subagent::ALLOWED_DISPATCH_AGENTS.contains(&agent.as_str()) {
        return Err(format!(
            "agent {agent:?} is not allowed for generic Anvi dispatch; only readonly roles {:?} are allowed (worker/writes/fork/worktree/external CLI disabled)",
            subagent::ALLOWED_DISPATCH_AGENTS
        ));
    }
    anvil_session::native_subagents::validate_native_role(&agent)?;
    let brief = required_prompt(map, "brief", subagent::MAX_BRIEF_CHARS)?;
    if brief.chars().any(|c| c == '\0') {
        return Err("brief must not contain NUL".to_string());
    }
    let model = required_text(map, "model", 160)?;
    let thinking = required_text(map, "thinking", 16)?;
    let label = optional_text(map, "label", subagent::MAX_LABEL_CHARS)?;
    if let Some(label) = &label {
        if label.chars().any(char::is_control) {
            return Err("label must be printable".to_string());
        }
    }
    let timeout_ms = optional_i64(
        map,
        "timeoutMs",
        subagent::DEFAULT_TIMEOUT_MS as i64,
        1_000,
        subagent::MAX_TIMEOUT_MS as i64,
    )? as u64;
    let validated = subagent::validate_model_thinking(session, &model, &thinking)?;
    // Production and the test seam both validate platform, native switch,
    // policy and lifecycle; failures fail closed before any token/process.
    subagent::ensure_gate(session, gate_open)?;

    let args = json!({
        "mode": mode.as_str(),
        "agent": agent,
        "brief": brief,
        "model": validated.full_id,
        "thinking": validated.thinking,
        "label": label,
        "timeoutMs": timeout_ms,
    });
    let preconditions = json!({
        "action": "dispatch_subagent",
        "ownerSession": subagent::OWNER_SESSION,
        "mode": mode.as_str(),
        "agent": agent,
        "model": validated.full_id,
        "modelProvider": validated.provider,
        "modelId": validated.model,
        "thinking": validated.thinking,
        "briefDigest": subagent::sha256_hex(brief.as_bytes()),
        "briefChars": brief.chars().count() as i64,
        "label": label,
        "timeoutMs": timeout_ms,
        "freshContext": true,
        "dispatchVersion": 1,
    });
    let verb = match mode {
        subagent::DispatchMode::Sync => "同步",
        subagent::DispatchMode::Async => "异步",
    };
    let label_note = label
        .as_deref()
        .map(|value| format!("，标签“{}”", redact_text(value, 80)))
        .unwrap_or_default();
    let preview = format!(
        "分派{verb}子代理（模式 {}，只读角色 {agent}，fresh 上下文）：模型 {}，思考 {}，超时 {timeout_ms}ms{label_note}；任务简报：{}。仅使用 Anvil 内置 Pi 与硬化的原生策略，不继承主 Bot 工具/浏览器/连接器/凭据；需本机 UI 一次性确认；平台未验证、显式 legacy 或原生策略/生命周期校验失败时明确失败关闭。",
        mode.as_str(),
        validated.full_id,
        validated.thinking,
        truncate(&redact_text(&brief, 500), 500),
    );
    Ok(draft(args, preconditions, preview))
}

fn execute_dispatch_subagent(
    session: &SessionState,
    args: &Map<String, Value>,
    preconditions: &Value,
    task_id: Option<&str>,
    gate_open: bool,
) -> Result<Value, String> {
    let mode_raw = required_text(args, "mode", 16)?;
    let mode = subagent::DispatchMode::parse(&mode_raw)
        .ok_or_else(|| "prepared dispatch mode is not sync/async".to_string())?;
    let agent = optional_text(args, "agent", 32)?.unwrap_or_else(|| "scout".to_string());
    let brief = required_prompt(args, "brief", subagent::MAX_BRIEF_CHARS)?;
    let model = required_text(args, "model", 160)?;
    let thinking = required_text(args, "thinking", 16)?;
    let label = optional_text(args, "label", subagent::MAX_LABEL_CHARS)?;
    let timeout_ms = optional_i64(
        args,
        "timeoutMs",
        subagent::DEFAULT_TIMEOUT_MS as i64,
        1_000,
        subagent::MAX_TIMEOUT_MS as i64,
    )? as u64;
    if preconditions.get("action").and_then(Value::as_str) != Some("dispatch_subagent")
        || preconditions.get("ownerSession").and_then(Value::as_str)
            != Some(subagent::OWNER_SESSION)
        || preconditions.get("mode").and_then(Value::as_str) != Some(mode.as_str())
        || preconditions.get("agent").and_then(Value::as_str) != Some(agent.as_str())
        || preconditions.get("model").and_then(Value::as_str) != Some(model.as_str())
        || preconditions.get("thinking").and_then(Value::as_str) != Some(thinking.as_str())
        || preconditions.get("label") != Some(&json!(label))
        || preconditions.get("timeoutMs").and_then(Value::as_u64) != Some(timeout_ms)
        || preconditions.get("freshContext") != Some(&json!(true))
        || preconditions.get("briefDigest").and_then(Value::as_str)
            != Some(subagent::sha256_hex(brief.as_bytes()).as_str())
        || preconditions.get("briefChars").and_then(Value::as_i64)
            != Some(brief.chars().count() as i64)
    {
        return Err("prepared dispatch binding is inconsistent; confirm again".to_string());
    }
    let validated = subagent::validate_model_thinking(session, &model, &thinking)?;
    if validated.full_id != model
        || preconditions.get("modelProvider").and_then(Value::as_str)
            != Some(validated.provider.as_str())
        || preconditions.get("modelId").and_then(Value::as_str)
            != Some(validated.model.as_str())
    {
        return Err("prepared dispatch model binding changed; confirm again".to_string());
    }
    let request = subagent::DispatchRequest {
        mode,
        agent,
        brief,
        model: validated.full_id.clone(),
        provider: validated.provider.clone(),
        model_id: validated.model.clone(),
        thinking: validated.thinking.clone(),
        label,
        timeout_ms,
        gate_open,
    };
    let outcome = subagent::dispatch(session, &request, task_id)?;
    let text = truncate(&redact_output(&outcome.text, 4_000), 4_000);
    let error = outcome
        .error
        .as_ref()
        .map(|value| truncate(&redact_output(value, 600), 600));
    let ok = outcome.state == "completed" || outcome.state == "started";
    let summary = if outcome.state == "started" {
        format!(
            "子代理已启动（{} {} {}，runId={}）",
            outcome.mode.as_str(),
            request.agent,
            request.model,
            outcome.run_id
        )
    } else if ok {
        format!(
            "子代理完成（{} {} {}，runId={}）：{}",
            outcome.mode.as_str(),
            request.agent,
            request.model,
            outcome.run_id,
            truncate(&text, 120)
        )
    } else {
        format!(
            "子代理失败（{} {} {}，runId={}）：{}",
            outcome.mode.as_str(),
            request.agent,
            request.model,
            outcome.run_id,
            error.as_deref().unwrap_or("unknown")
        )
    };
    Ok(json!({
        "ok": ok,
        "action": "dispatch_subagent",
        "kind": "subagent",
        "mode": outcome.mode.as_str(),
        "state": outcome.state,
        "runId": outcome.run_id,
        "ownerSession": subagent::OWNER_SESSION,
        "agent": request.agent,
        "model": request.model,
        "thinking": request.thinking,
        "timeoutMs": request.timeout_ms,
        "text": text,
        "error": error,
        "summary": truncate(&redact_output(&summary, 600), 600),
    }))
}

// ---- prepare: read actions ------------------------------------------------

fn prepare_list_bots(map: &Map<String, Value>) -> Result<Draft, String> {
    let query = optional_text(map, "query", 120)?.unwrap_or_default();
    let limit = optional_limit(map, "limit", 20, 1, 50)?;
    let args = json!({ "query": query, "limit": limit });
    Ok(draft(
        args.clone(),
        json!({ "action": "list_bots" }),
        format!("只读列出 Bot（关键字：{}，最多 {limit} 个）。", if query.is_empty() { "全部" } else { &query }),
    ))
}

fn prepare_list_models(
    session: &SessionState,
    map: &Map<String, Value>,
) -> Result<Draft, String> {
    let runtime_id = optional_text(map, "runtimeId", 64)?.unwrap_or_default();
    let query = optional_text(map, "query", 120)?.unwrap_or_default();
    let limit = optional_limit(map, "limit", 20, 1, 50)?;
    // Fail at prepare if the catalog is not readable; a model action must not
    // look accepted when the list is empty because the store is missing.
    let store = catalog_store(session)?;
    let _ = models_of(&store)?;
    let args = json!({ "runtimeId": runtime_id, "query": query, "limit": limit });
    Ok(draft(
        args,
        json!({ "action": "list_models" }),
        format!("只读列出模型（运行时：{}，关键字：{}，最多 {limit} 个）。", if runtime_id.is_empty() { "全部" } else { &runtime_id }, if query.is_empty() { "无" } else { &query }),
    ))
}

fn prepare_search_sessions(map: &Map<String, Value>) -> Result<Draft, String> {
    // A missing or blank keyword is a valid request for the recent list; only
    // a nonempty query searches title, preview and message text.
    let query = optional_text(map, "query", 200)?.unwrap_or_default();
    let limit = optional_limit(map, "limit", 10, 1, 20)?;
    let summary = if query.is_empty() {
        format!("只读列出最近会话，最多 {limit} 条。")
    } else {
        format!("只读检索历史会话，关键字“{}”，最多 {limit} 条。", truncate(&query, 60))
    };
    let args = json!({ "query": query, "limit": limit });
    Ok(draft(args, json!({ "action": "search_sessions" }), summary))
}

fn prepare_read_session(session: &SessionState, map: &Map<String, Value>) -> Result<Draft, String> {
    let session_id = required_text(map, "sessionId", 160)?;
    let limit = optional_limit(map, "limit", 20, 1, 50)?;
    // Confirm the target exists before issuing a token, but do not bind a seq:
    // this is a bounded read, not a dispatch.
    session.with_reader(|store| {
        store
            .session(&session_id)
            .map(|_| ())
            .map_err(|error| error.to_wire().to_string())
    })?;
    let args = json!({ "sessionId": session_id, "limit": limit });
    Ok(draft(
        args,
        json!({ "action": "read_session", "sessionId": session_id }),
        format!("只读读取会话 {session_id} 的最近 {limit} 条消息（已截断/脱敏）。"),
    ))
}

fn prepare_search_memory(map: &Map<String, Value>) -> Result<Draft, String> {
    let query = optional_text(map, "query", 120)?.unwrap_or_default();
    let limit = optional_limit(map, "limit", 5, 1, 20)?;
    let args = json!({ "query": query, "limit": limit });
    Ok(draft(
        args,
        json!({ "action": "search_memory" }),
        format!("只读检索用户长期记忆（关键字：{}，最多 {limit} 条，遵守注入开关）。", if query.is_empty() { "全部" } else { &query }),
    ))
}

fn prepare_save_memory(map: &Map<String, Value>) -> Result<Draft, String> {
    let raw = required_text(map, "text", 500)?;
    let text = normalize_text(&redact_text(&raw, 500));
    if text.is_empty() {
        return Err("text must contain a memory after redaction".to_string());
    }
    let kind = normalize_kind(&optional_text(map, "kind", 32)?.unwrap_or_default());
    let pinned = optional_bool(map, "pinned", false)?;
    let text_digest = subagent::sha256_hex(text.as_bytes());
    let text_chars = text.chars().count() as i64;
    let preview_text = truncate(&text, 300);
    let preview = format!(
        "保存长期记忆（自动保存）：类型 {kind}，{}，内容：{preview_text}。仅保存用户明确要求记住的长期记忆。",
        if pinned { "置顶" } else { "不置顶" }
    );
    let args = json!({ "text": text, "kind": kind, "pinned": pinned });
    let preconditions = json!({
        "action": "save_memory",
        "scope": "user",
        "agentId": "superbot",
        "source": "agent",
        "kind": kind,
        "pinned": pinned,
        "textDigest": text_digest,
        "textChars": text_chars,
    });
    Ok(draft(args, preconditions, preview))
}

fn prepare_list_connectors(_map: &Map<String, Value>) -> Result<Draft, String> {
    Ok(draft(
        json!({}),
        json!({ "action": "list_connectors" }),
        "只读列出已配置连接器及可用工具（不含凭据）。".to_string(),
    ))
}

fn prepare_list_schedules(_map: &Map<String, Value>) -> Result<Draft, String> {
    Ok(draft(
        json!({}),
        json!({ "action": "list_schedules" }),
        "只读列出定时任务及状态。".to_string(),
    ))
}

fn prepare_list_channels(_map: &Map<String, Value>) -> Result<Draft, String> {
    Ok(draft(
        json!({}),
        json!({ "action": "list_channels" }),
        "只读列出渠道及已知会话（不含凭据）。".to_string(),
    ))
}

// ---- prepare: confirmed writes -------------------------------------------

fn prepare_create_bot(session: &SessionState, map: &Map<String, Value>) -> Result<Draft, String> {
    let name = required_text(map, "name", 80)?;
    let description = optional_text(map, "description", 400)?.unwrap_or_default();
    let store = catalog_store(session)?;
    let agents = agents_of(&store)?;
    let taken = present_slugs(&agents);
    let slug = match optional_text(map, "slug", 64)? {
        Some(slug) => {
            validate_slug(&slug)?;
            let slug = slug.to_ascii_lowercase();
            if taken.contains(&slug) {
                return Err(format!("Bot slug {slug:?} is already in use; creation never overwrites an existing Bot"));
            }
            slug
        }
        None => derive_slug(&name, &taken),
    };
    if let Some(permission) = optional_text(map, "permission", 32)? {
        if !permission.eq_ignore_ascii_case("readonly") {
            return Err(format!(
                "superbot can only create readonly Bots (got permission {permission:?}); raise permissions in Bot settings"
            ));
        }
    }
    let runtime_id = required_text(map, "runtimeId", 64)?;
    let model_id = required_text(map, "modelId", 160)?;
    let model = find_model(&store, &runtime_id, &model_id)?;
    if !model.enabled {
        return Err(format!("model {runtime_id}/{model_id} is disabled in the catalog"));
    }
    let thinking = optional_text(map, "thinking", 32)?.unwrap_or_else(|| "medium".to_string());
    if !THINKING_LEVELS.contains(&thinking.as_str()) {
        return Err(format!("unknown thinking level {thinking:?}"));
    }
    let system_prompt = optional_text(map, "systemPrompt", 8000)?.unwrap_or_default();
    let skills = match map.get("skills") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => {
            if items.len() > 20 {
                return Err("skills may contain at most 20 entries".to_string());
            }
            let available: HashSet<String> = store
                .skills()
                .map_err(|error| format!("catalog skills: {}", error.to_wire()))?
                .into_iter()
                .filter(|row| row.runtime_id == runtime_id)
                .map(|row| row.name)
                .collect();
            let mut out = Vec::new();
            for item in items {
                let skill = item
                    .as_str()
                    .map(str::trim)
                    .filter(|value| !value.is_empty() && value.chars().count() <= 80)
                    .ok_or_else(|| "each skill must be a non-empty string".to_string())?;
                if !available.contains(skill) {
                    return Err(format!("skill {skill:?} is not installed for {runtime_id}"));
                }
                if !out.iter().any(|existing: &String| existing == skill) {
                    out.push(skill.to_string());
                }
            }
            out
        }
        Some(_) => return Err("skills must be an array of strings".to_string()),
    };
    let args = json!({
        "name": name,
        "description": description,
        "slug": slug,
        "runtimeId": runtime_id,
        "modelId": model_id,
        "thinking": thinking,
        "systemPrompt": system_prompt,
        "skills": skills,
        "permission": "readonly",
    });
    let preconditions = json!({
        "action": "create_bot",
        "slug": slug,
        "runtimeId": runtime_id,
        "modelId": model_id,
        "modelUpdatedAt": model.updated_at,
        "skillsHash": redact_value(&args["skills"]),
    });
    let preview = format!(
        "创建新的只读 Bot“{name}”（slug: {slug}），绑定 {runtime_id}/{model_id}；不会覆盖已有 Bot，权限固定为只读。技能：{}。",
        if skills.is_empty() { "无".to_string() } else { skills.join(", ") },
    );
    Ok(draft(args, preconditions, preview))
}

fn resolve_bot_selector_for_delegate(
    store: &Store,
    map: &Map<String, Value>,
) -> Result<(AgentRecord, ModelRecord), String> {
    let target = required_text(map, "target", 120)?;
    let agent = find_agent(store, &target)?;
    if !agent.enabled {
        return Err(format!("Bot {} is disabled", agent.name));
    }
    if agent.group_kind == "sub" {
        return Err(format!(
            "Bot {} is a sub-agent; delegate only to a main Bot",
            agent.name
        ));
    }
    if agent.runtime_id.trim().is_empty() || agent.model_id.trim().is_empty() {
        return Err(format!("Bot {} has no runtime/model binding", agent.name));
    }
    let model = find_model(store, &agent.runtime_id, &agent.model_id)?;
    if !model.enabled {
        return Err(format!(
            "model {}/{} is disabled in the catalog",
            agent.runtime_id, agent.model_id
        ));
    }
    Ok((agent, model))
}

fn prepare_delegate_to_bot(
    session: &SessionState,
    map: &Map<String, Value>,
) -> Result<Draft, String> {
    let task = required_prompt(map, "task", 4000)?;
    let store = catalog_store(session)?;
    let (agent, model) = resolve_bot_selector_for_delegate(&store, map)?;
    let permission = delegated_permission(&agent.permission).to_string();
    let args = json!({ "target": agent.id, "task": task });
    let preconditions = json!({
        "action": "delegate_to_bot",
        "agentId": agent.id,
        "agentUpdatedAt": agent.updated_at,
        "runtimeId": agent.runtime_id,
        "modelId": agent.model_id,
        "modelUpdatedAt": model.updated_at,
        "delegatedPermission": permission,
    });
    let preview = format!(
        "委派给 Bot“{}”({}) 的新独立会话，使用只读工具集（不继承更高权限），任务：{}",
        agent.name,
        agent.id,
        truncate(&redact_text(&task, 400), 400),
    );
    Ok(draft(args, preconditions, preview))
}

fn prepare_create_session(
    session: &SessionState,
    map: &Map<String, Value>,
) -> Result<Draft, String> {
    let agent_id = optional_text(map, "agentId", 160)?;
    let runtime_id = optional_text(map, "runtimeId", 64)?;
    let model_id = optional_text(map, "modelId", 160)?;
    let title = optional_text(map, "title", 120)?;
    let store = catalog_store(session)?;
    if agent_id.is_some() && (runtime_id.is_some() || model_id.is_some()) {
        return Err("specify either agentId or runtimeId+modelId, not both".to_string());
    }
    if agent_id.is_none() && (runtime_id.is_none() || model_id.is_none()) {
        return Err("create_session requires agentId or both runtimeId and modelId".to_string());
    }
    if let Some(selector) = &agent_id {
        let agent = find_agent(&store, selector)?;
        if !agent.enabled {
            return Err(format!("Bot {} is disabled", agent.name));
        }
        if agent.group_kind == "sub" {
            return Err("a sub-agent cannot open a normal conversation".to_string());
        }
        let model = find_model(&store, &agent.runtime_id, &agent.model_id)?;
        if !model.enabled {
            return Err(format!(
                "model {}/{} is disabled in the catalog",
                agent.runtime_id, agent.model_id
            ));
        }
        let args = json!({ "agentId": agent.id, "title": title });
        let preconditions = json!({
            "action": "create_session",
            "targetKind": "agent",
            "agentId": agent.id,
            "agentUpdatedAt": agent.updated_at,
            "runtimeId": agent.runtime_id,
            "modelId": agent.model_id,
            "modelUpdatedAt": model.updated_at,
        });
        let preview = format!(
            "按 Bot“{}”({}) 的现有配置新建一条普通对话{}（权限：{}，需确认；不发送消息）。",
            agent.name,
            agent.id,
            title.as_deref().map(|v| format!("，标题“{v}”")).unwrap_or_default(),
            agent.permission,
        );
        Ok(draft(args, preconditions, preview))
    } else {
        let runtime_id = runtime_id.expect("checked above");
        let model_id = model_id.expect("checked above");
        let model = find_model(&store, &runtime_id, &model_id)?;
        if !model.enabled {
            return Err(format!("model {runtime_id}/{model_id} is disabled in the catalog"));
        }
        let args = json!({ "runtimeId": runtime_id, "modelId": model_id, "title": title });
        let preconditions = json!({
            "action": "create_session",
            "targetKind": "model",
            "runtimeId": runtime_id,
            "modelId": model_id,
            "modelUpdatedAt": model.updated_at,
        });
        let preview = format!(
            "按运行时/模型 {runtime_id}/{model_id} 新建一条普通对话{}（需确认；不发送消息）。",
            title.as_deref().map(|v| format!("，标题“{v}”")).unwrap_or_default(),
        );
        Ok(draft(args, preconditions, preview))
    }
}

fn prepare_send_existing(
    session: &SessionState,
    map: &Map<String, Value>,
) -> Result<Draft, String> {
    let session_id = required_text(map, "sessionId", 160)?;
    let text = required_prompt(map, "text", 4000)?;
    let (latest_seq, title) = session.with_reader(|store| {
        let summary = store
            .session(&session_id)
            .map_err(|error| error.to_wire().to_string())?;
        if summary.archived {
            return Err(format!("session {session_id:?} is archived"));
        }
        if summary.status == SessionStatus::Running {
            return Err(format!(
                "session {session_id:?} is busy with a run; user input has priority"
            ));
        }
        let seq = store
            .latest_seq(&session_id)
            .map_err(|error| error.to_wire().to_string())?;
        Ok((seq, summary.title))
    })?;
    let args = json!({ "sessionId": session_id, "text": text });
    let safe_title = redact_text(&title, 120);
    let preconditions = json!({
        "action": "send_existing_session",
        "sessionId": session_id,
        "latestSeq": latest_seq,
        "sessionTitle": safe_title,
    });
    let preview = format!(
        "向既有对话“{safe_title}”({session_id}) 的最新版本 seq={latest_seq} 发送任务：{}。仅只读工具集；若用户抢先输入或会话运行中则拒绝并需重新确认，有效期 5 分钟。",
        truncate(&redact_text(&text, 500), 500),
    );
    Ok(draft(args, preconditions, preview))
}

fn prepare_connector(
    session: &SessionState,
    action_name: &str,
    map: &Map<String, Value>,
) -> Result<Draft, String> {
    let connector_id = required_text(map, "connectorId", 120)?;
    let tool = required_text(map, "tool", 80)?;
    let params = bounded_params(map.get("params"))?;
    let store = catalog_store(session)?;
    let row = store
        .connector(&connector_id)
        .map_err(|error| error.to_wire().to_string())?
        .ok_or_else(|| format!("no connector with id {connector_id}"))?;
    if !row.enabled {
        return Err(format!("connector {connector_id} is disabled"));
    }
    let kind = connector::descriptor(&row.kind)
        .ok_or_else(|| format!("unsupported connector type {}", row.kind))?;
    if !kind.tools.iter().any(|(name, _)| *name == tool) {
        let names: Vec<&str> = kind.tools.iter().map(|(name, _)| *name).collect();
        return Err(format!(
            "{tool} is not a tool of connector {} (available: {})",
            connector_id,
            names.join(", ")
        ));
    }
    let write = is_write_tool(&tool);
    if action_name == "read_connector" && write {
        return Err(format!(
            "{tool} writes/sends externally; use write_connector with explicit approval"
        ));
    }
    if action_name == "write_connector" && !write {
        return Err(format!("{tool} is read-only; use read_connector"));
    }
    if write {
        ensure_connector_write_allowed(&row)?;
    }
    let args = json!({ "connectorId": row.id, "tool": tool, "params": params });
    let preconditions = json!({
        "action": action_name,
        "connectorId": row.id,
        "kind": row.kind,
        "tool": tool,
        "updatedAt": row.updated_at,
        "requiresWrite": write,
    });
    let verb = if write { "写入/外发" } else { "只读" };
    let preview = format!(
        "通过连接器“{}”({}) 执行{verb}工具 {tool}，参数（已脱敏）：{}。{}",
        row.name,
        row.id,
        preview_json(&params, 500),
        if write { "该操作会写入或外发，需用户明确确认。" } else { "" },
    );
    Ok(draft(args, preconditions, preview))
}

fn prepare_create_schedule(
    session: &SessionState,
    map: &Map<String, Value>,
) -> Result<Draft, String> {
    let name = required_text(map, "name", 80)?;
    let cron = required_text(map, "cron", 120)?;
    schedule::Cron::parse(&cron)
        .map_err(|error| format!("invalid cron: {}", error.to_wire()))?;
    let prompt = required_prompt(map, "prompt", 4000)?;
    if let Some(permission) = optional_text(map, "permission", 32)? {
        if !permission.eq_ignore_ascii_case("readonly") {
            return Err(format!(
                "superbot can only create readonly schedules (got permission {permission:?})"
            ));
        }
    }
    let time_zone = optional_text(map, "timeZone", 80)?.unwrap_or_default();
    let offset = optional_i64(map, "utcOffsetMinutes", 0, -840, 840)?;
    let store = catalog_store(session)?;
    let agent = match optional_text(map, "agentId", 160)? {
        Some(selector) => find_agent(&store, &selector)?,
        None => {
            let agents = agents_of(&store)?;
            agents
                .iter()
                .find(|agent| agent.is_default && agent.enabled)
                .or_else(|| {
                    agents
                        .iter()
                        .find(|agent| agent.enabled && agent.group_kind != "sub")
                })
                .cloned()
                .ok_or_else(|| "no enabled Bot for the schedule".to_string())?
        }
    };
    if !agent.enabled || agent.group_kind == "sub" {
        return Err(format!("Bot {} cannot run a schedule", agent.name));
    }
    let model = find_model(&store, &agent.runtime_id, &agent.model_id)?;
    if !model.enabled {
        return Err(format!(
            "model {}/{} is disabled in the catalog",
            agent.runtime_id, agent.model_id
        ));
    }
    let args = json!({
        "name": name,
        "cron": cron,
        "agentId": agent.id,
        "prompt": prompt,
        "timeZone": time_zone,
        "utcOffsetMinutes": offset,
        "permission": "readonly",
    });
    let preconditions = json!({
        "action": "create_schedule",
        "agentId": agent.id,
        "agentUpdatedAt": agent.updated_at,
        "runtimeId": agent.runtime_id,
        "modelId": agent.model_id,
        "modelUpdatedAt": model.updated_at,
    });
    let preview = format!(
        "创建只读定时任务“{name}”：cron `{cron}`（时区 {}，UTC 偏移 {offset} 分钟），由 Bot“{}”({}) 执行，任务：{}（仅只读权限，不配置外部通知目标）。",
        if time_zone.is_empty() { "默认" } else { &time_zone },
        agent.name,
        agent.id,
        truncate(&redact_text(&prompt, 400), 400),
    );
    Ok(draft(args, preconditions, preview))
}

fn prepare_send_channel(
    session: &SessionState,
    map: &Map<String, Value>,
) -> Result<Draft, String> {
    let channel_selector = required_text(map, "channel", 120)?;
    let peer_selector = required_text(map, "peer", 120)?;
    let text = required_prompt(map, "text", 4000)?;
    let store = catalog_store(session)?;
    let channels = store
        .channels()
        .map_err(|error| error.to_wire().to_string())?;
    let channel = crate::channels::push::resolve_channel(&channels, &channel_selector)?;
    let peer_rows = store
        .channel_peers(&channel.id)
        .map_err(|error| error.to_wire().to_string())?;
    let peer = resolve_channel_peer(&channel, &peer_rows, &peer_selector)?;
    let args = json!({
        "channel": channel.id,
        "peer": peer.peer_key,
        "text": text,
    });
    let preconditions = json!({
        "action": "send_channel",
        "channelId": channel.id,
        "channelUpdatedAt": channel.updated_at,
        "peerKey": peer.peer_key,
        "peerKind": peer.peer_kind,
    });
    let preview = format!(
        "向渠道“{}”({}) 的会话 {} 发送外发消息：{}（需用户明确确认）。",
        channel.name,
        channel.id,
        peer.peer_key,
        truncate(&redact_text(&text, 500), 500),
    );
    Ok(draft(args, preconditions, preview))
}

fn resolve_channel_peer(
    channel: &ChannelRecord,
    peers: &[ChannelPeerRecord],
    selector: &str,
) -> Result<ChannelPeerRecord, String> {
    match crate::channels::push::resolve_peer(peers, selector) {
        Ok(peer) => Ok(peer),
        Err(error) => {
            let needle = selector.trim();
            if channel
                .allowed_staff_ids()
                .iter()
                .any(|id| id.eq_ignore_ascii_case(needle))
            {
                Ok(ChannelPeerRecord {
                    channel_id: channel.id.clone(),
                    peer_key: needle.to_string(),
                    peer_kind: "direct".to_string(),
                    peer_name: String::new(),
                    session_id: String::new(),
                    last_active_at: String::new(),
                    created_at: String::new(),
                })
            } else if channel
                .allowed_group_ids()
                .iter()
                .any(|id| id.eq_ignore_ascii_case(needle))
            {
                Ok(ChannelPeerRecord {
                    channel_id: channel.id.clone(),
                    peer_key: needle.to_string(),
                    peer_kind: "group".to_string(),
                    peer_name: String::new(),
                    session_id: String::new(),
                    last_active_at: String::new(),
                    created_at: String::new(),
                })
            } else {
                Err(error)
            }
        }
    }
}

// ---- execute: read actions ------------------------------------------------

fn execute_list_bots(session: &SessionState, args: &Map<String, Value>) -> Result<Value, String> {
    let query = optional_text(args, "query", 120)?
        .unwrap_or_default()
        .to_ascii_lowercase();
    let limit = optional_limit(args, "limit", 20, 1, 50)?;
    let store = catalog_store(session)?;
    let agents = agents_of(&store)?;
    let matched: Vec<AgentRecord> = agents
        .into_iter()
        .filter(|agent| {
            query.is_empty()
                || agent.name.to_ascii_lowercase().contains(&query)
                || agent.slug.to_ascii_lowercase().contains(&query)
                || agent.id.to_ascii_lowercase().contains(&query)
                || agent.description.to_ascii_lowercase().contains(&query)
        })
        .collect();
    let total = matched.len();
    let mut summary = format!("Bot 列表：匹配 {total} 个");
    if total > 0 {
        let names: Vec<String> = matched
            .iter()
            .take(limit.min(8))
            .map(|agent| truncate(&redact_text(&agent.name, 60), 60))
            .collect();
        summary.push_str(&format!("（显示 {} 个）：{}", names.len(), names.join("、")));
        if total > names.len() {
            summary.push_str("…");
        }
    } else {
        summary.push_str("（无）");
    }
    let bots: Vec<Value> = matched
        .into_iter()
        .take(limit)
        .map(|agent| bot_view(&agent))
        .collect();
    Ok(json!({
        "ok": true,
        "action": "list_bots",
        "bots": bots,
        "total": total,
        "truncated": total > bots.len(),
        "summary": truncate(&summary, 600),
    }))
}

fn execute_list_models(
    session: &SessionState,
    args: &Map<String, Value>,
) -> Result<Value, String> {
    let runtime_id = optional_text(args, "runtimeId", 64)?.unwrap_or_default();
    let query = optional_text(args, "query", 120)?
        .unwrap_or_default()
        .to_ascii_lowercase();
    let limit = optional_limit(args, "limit", 20, 1, 50)?;
    let store = catalog_store(session)?;
    let models = models_of(&store)?;
    let matched: Vec<ModelRecord> = models
        .into_iter()
        .filter(|model| runtime_id.is_empty() || model.runtime_id == runtime_id)
        .filter(|model| {
            query.is_empty()
                || model.model_id.to_ascii_lowercase().contains(&query)
                || model.display_name.to_ascii_lowercase().contains(&query)
        })
        .collect();
    let total = matched.len();
    let mut summary = format!("模型目录：{total} 个匹配");
    if total > 0 {
        let entries: Vec<String> = matched
            .iter()
            .take(limit.min(6))
            .map(|model| {
                let default_mark = if model.is_default { "（默认）" } else { "" };
                format!(
                    "{}/{}{}",
                    truncate(&redact_text(&model.runtime_id, 32), 32),
                    truncate(&redact_text(&model.model_id, 80), 80),
                    default_mark
                )
            })
            .collect();
        summary.push_str(&format!("（显示 {} 个）：{}", entries.len(), entries.join("、")));
        if total > entries.len() {
            summary.push_str("…");
        }
    } else {
        summary.push_str("（无）");
    }
    let list: Vec<Value> = matched
        .into_iter()
        .take(limit)
        .map(|model| model_view(&model))
        .collect();
    Ok(json!({
        "ok": true,
        "action": "list_models",
        "models": list,
        "total": total,
        "truncated": total > list.len(),
        "summary": truncate(&summary, 600),
    }))
}

fn execute_search_sessions(
    session: &SessionState,
    args: &Map<String, Value>,
) -> Result<Value, String> {
    let query = optional_text(args, "query", 200)?.unwrap_or_default();
    let limit = optional_limit(args, "limit", 10, 1, 20)?;
    let search = if query.is_empty() {
        None
    } else {
        Some(query.clone())
    };
    let page = session.with_reader(|store| {
        store
            .sessions(&SessionQuery {
                search,
                limit: Some(limit),
                ..Default::default()
            })
            .map_err(|error| error.to_wire().to_string())
    })?;
    let total = page.total;
    let mut summary = if query.is_empty() {
        format!("最近会话：共 {total} 条")
    } else {
        format!("会话检索：匹配 {total} 条")
    };
    if !page.sessions.is_empty() {
        let entries: Vec<String> = page
            .sessions
            .iter()
            .take(5)
            .map(|item| {
                let title = truncate(&redact_text(&item.title, 40), 40);
                format!("{}（{} 条消息）", title, item.message_count)
            })
            .collect();
        summary.push_str(&format!("（显示 {} 条）：{}", entries.len(), entries.join("、")));
        if total > entries.len() as i64 || page.next_cursor.is_some() {
            summary.push_str("…");
        }
    } else {
        summary.push_str("（无）");
    }
    let sessions: Vec<Value> = page
        .sessions
        .into_iter()
        .map(|summary| {
            json!({
                "id": summary.id,
                "title": truncate(&redact_text(&summary.title, 200), 200),
                "status": summary.status.as_str(),
                "agentId": summary.agent_id,
                "runtimeId": summary.runtime_id,
                "preview": truncate(&redact_text(&summary.preview, 300), 300),
                "messageCount": summary.message_count,
                "updatedAt": summary.updated_at,
            })
        })
        .collect();
    Ok(json!({
        "ok": true,
        "action": "search_sessions",
        "sessions": sessions,
        "total": total,
        "truncated": page.next_cursor.is_some(),
        "summary": truncate(&summary, 600),
    }))
}

/// Read only the newest `limit` messages straight from the ledger so a long
/// conversation cannot be loaded wholesale just to show its tail.
fn recent_messages_bounded(
    store: &anvil_session::Store,
    session_id: &str,
    limit: usize,
) -> Result<Vec<(Role, i64, String, String)>, String> {
    let mut statement = store
        .raw()
        .prepare(
            "SELECT role, seq, created_at, text FROM messages
             WHERE session_id = ?1 ORDER BY seq DESC LIMIT ?2",
        )
        .map_err(|error| format!("messages: {error}"))?;
    let rows = statement
        .query_map(rusqlite::params![session_id, limit as i64], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(|error| format!("messages: {error}"))?;
    let mut out = Vec::new();
    for row in rows {
        let (role, seq, at, text) = row.map_err(|error| format!("messages: {error}"))?;
        let role = Role::from_label(&role).unwrap_or(Role::System);
        out.push((role, seq, at, text));
    }
    out.reverse();
    Ok(out)
}

fn execute_read_session(
    session: &SessionState,
    args: &Map<String, Value>,
) -> Result<Value, String> {
    let session_id = required_text(args, "sessionId", 160)?;
    let limit = optional_limit(args, "limit", 20, 1, 50)?;
    let (summary, recent, artifacts) = session.with_reader(|store| {
        let summary = store
            .session(&session_id)
            .map_err(|error| error.to_wire().to_string())?;
        let recent = recent_messages_bounded(store, &session_id, limit)?;
        // The rail's own confinement rules: only files the session's write
        // tools created inside its project, with scratch folders excluded.
        // A detached session has no project root, so it yields no artifacts.
        let artifacts = if summary.project_path.trim().is_empty() {
            Vec::new()
        } else {
            let events = store
                .events(&session_id)
                .map_err(|error| error.to_wire().to_string())?;
            // Canonical root so relative-path confinement and scratch-folder
            // exclusion compare equal paths even when the project was saved
            // with ".." segments.
            match std::fs::canonicalize(&summary.project_path) {
                Ok(root) => anvil_session::rail::artifact_files(
                    &root.to_string_lossy(),
                    &events,
                ),
                Err(_) => Vec::new(),
            }
        };
        Ok((summary, recent, artifacts))
    })?;
    let attachments = session_artifacts(&summary.project_path, &artifacts);
    let mut total_chars = 0usize;
    let mut truncated = summary.message_count > recent.len() as i64;
    let mut out = Vec::new();
    for (role, seq, at, raw_text) in recent {
        if total_chars >= 12_000 {
            truncated = true;
            break;
        }
        let remaining = 12_000usize.saturating_sub(total_chars);
        let budget = remaining.min(1500);
        let text = truncate(&redact_text(&raw_text, budget), budget);
        total_chars += text.chars().count();
        out.push(json!({
            "role": role.as_str(),
            "seq": seq,
            "at": at,
            "text": text,
        }));
    }
    let mut read_summary = format!(
        "会话 {}：返回 {} 条消息（共 {} 条）",
        summary.id,
        out.len(),
        summary.message_count
    );
    if truncated {
        read_summary.push_str("，已截断");
    }
    let previews: Vec<String> = out
        .iter()
        .rev()
        .take(3)
        .filter_map(|row| {
            let role = row.get("role").and_then(Value::as_str)?;
            let text = row.get("text").and_then(Value::as_str)?;
            Some(format!(
                "[{role}] {}",
                truncate(&redact_text(text, 80), 80)
            ))
        })
        .collect();
    if !previews.is_empty() {
        read_summary.push('：');
        read_summary.push_str(&previews.join(" ｜ "));
    }
    Ok(json!({
        "ok": true,
        "action": "read_session",
        "session": session_view(&summary),
        "messages": out,
        "truncated": truncated,
        "attachments": attachments,
        "summary": truncate(&read_summary, 600),
    }))
}

/// Bounded attachment cards for the files a session really wrote. Each path was
/// derived by the rail from tool-call events, canonicalized and confined to the
/// session project; here it is re-checked on disk and mapped to a card kind.
fn session_artifacts(
    project_path: &str,
    artifacts: &[anvil_session::rail::RailArtifact],
) -> Vec<Value> {
    const MAX_ARTIFACT_ATTACHMENTS: usize = 8;
    if project_path.trim().is_empty() {
        return Vec::new();
    }
    let Ok(root) = std::fs::canonicalize(project_path) else {
        return Vec::new();
    };
    let start = artifacts.len().saturating_sub(MAX_ARTIFACT_ATTACHMENTS);
    let mut out = Vec::new();
    for artifact in &artifacts[start..] {
        let Ok(path) = std::fs::canonicalize(&artifact.path) else {
            continue;
        };
        if !path.starts_with(&root) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let display_path = path.to_string_lossy().to_string();
        if display_path.chars().count() > 1024 || display_path.chars().any(char::is_control) {
            continue;
        }
        let ext = artifact
            .ext
            .trim()
            .trim_start_matches('.')
            .to_ascii_lowercase();
        let kind = if matches!(ext.as_str(), "html" | "htm") {
            "html"
        } else if matches!(
            ext.as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "avif" | "svg"
        ) {
            "image"
        } else {
            "file"
        };
        let name = path
            .file_name()
            .map(|value| value.to_string_lossy().to_string())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| artifact.relative.clone());
        let type_label: String = {
            let cleaned: String = ext
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(8)
                .collect::<String>()
                .to_ascii_uppercase();
            if !cleaned.is_empty() {
                cleaned
            } else {
                match kind {
                    "html" => "HTML".to_string(),
                    "image" => "IMAGE".to_string(),
                    _ => "FILE".to_string(),
                }
            }
        };
        let relative = truncate(&artifact.relative.replace('\\', "/"), 400);
        out.push(json!({
            "kind": kind,
            "name": truncate(&name, 200),
            "path": display_path,
            "relative": relative,
            "ext": truncate(&ext, 16),
            "typeLabel": type_label,
            "bytes": meta.len(),
        }));
    }
    out
}

fn execute_search_memory(
    session: &SessionState,
    args: &Map<String, Value>,
) -> Result<Value, String> {
    let query = optional_text(args, "query", 120)?.unwrap_or_default();
    let limit = optional_limit(args, "limit", 5, 1, 20)?;
    let (settings, rows) = session.with_reader(|store| {
        let settings = store
            .memory_settings()
            .map_err(|error| error.to_wire().to_string())?;
        let rows = store
            .memories(Some("user"), None)
            .map_err(|error| error.to_wire().to_string())?;
        Ok((settings, rows))
    })?;
    if !settings.inject {
        return Ok(json!({
            "ok": true,
            "action": "search_memory",
            "inject": false,
            "memories": [],
            "truncated": false,
            "notice": "memory injection is disabled in settings",
            "summary": "记忆检索：注入已关闭，返回 0 条",
        }));
    }
    let enabled: Vec<_> = rows
        .into_iter()
        .filter(|row| row.scope == "user" && row.enabled)
        .collect();
    let total = rank_memories(&enabled, &query, usize::MAX, usize::MAX).len();
    let selected = rank_memories(&enabled, &query, limit, PROMPT_BUDGET);
    let entries: Vec<String> = selected
        .iter()
        .take(limit.min(5))
        .map(|row| {
            let kind = truncate(&redact_text(&row.kind, 20), 20);
            let text = truncate(&redact_text(&row.text, 60), 60);
            format!("{kind}：{text}")
        })
        .collect();
    let mut summary = format!("记忆检索：匹配 {total} 条");
    if total > 0 && !entries.is_empty() {
        summary.push_str(&format!("（显示 {} 条）：{}", entries.len(), entries.join(" ｜ ")));
        if total > entries.len() {
            summary.push_str("…");
        }
    } else {
        summary.push_str("（无）");
    }
    let memories: Vec<Value> = selected
        .into_iter()
        .map(|row| {
            json!({
                "id": row.id,
                "kind": row.kind,
                "text": truncate(&redact_text(&row.text, 800), 800),
                "pinned": row.pinned,
                "updatedAt": row.updated_at,
                "source": "user_memory",
            })
        })
        .collect();
    let truncated = total > memories.len();
    Ok(json!({
        "ok": true,
        "action": "search_memory",
        "inject": true,
        "memories": memories,
        "truncated": truncated,
        "summary": truncate(&summary, 600),
    }))
}

fn execute_save_memory(
    session: &SessionState,
    args: &Map<String, Value>,
    preconditions: &Value,
) -> Result<Value, String> {
    let raw = required_text(args, "text", 500)?;
    let text = normalize_text(&raw);
    if text.is_empty() {
        return Err("text must contain a memory".to_string());
    }
    let kind = normalize_kind(&optional_text(args, "kind", 32)?.unwrap_or_default());
    let pinned = optional_bool(args, "pinned", false)?;
    let digest = subagent::sha256_hex(text.as_bytes());
    let chars = text.chars().count() as i64;
    if preconditions.get("action").and_then(Value::as_str) != Some("save_memory")
        || preconditions.get("scope").and_then(Value::as_str) != Some("user")
        || preconditions.get("agentId").and_then(Value::as_str) != Some("superbot")
        || preconditions.get("source").and_then(Value::as_str) != Some("agent")
        || preconditions.get("kind").and_then(Value::as_str) != Some(kind.as_str())
        || preconditions.get("pinned") != Some(&json!(pinned))
        || preconditions.get("textDigest").and_then(Value::as_str) != Some(digest.as_str())
        || preconditions.get("textChars").and_then(Value::as_i64) != Some(chars)
    {
        return Err("prepared memory binding is inconsistent; prepare again".to_string());
    }
    let at = anvil_session::clock::now_rfc3339();
    let saved = session.with_writer(|service| {
        service
            .store_mut()
            .add_memory(
                &MemoryDraft {
                    scope: "user".to_string(),
                    session_id: String::new(),
                    agent_id: "superbot".to_string(),
                    kind: kind.clone(),
                    text: text.clone(),
                    source: "agent".to_string(),
                    pinned,
                },
                &at,
            )
            .map_err(|error| error.to_wire().to_string())
    })?;
    Ok(json!({
        "ok": true,
        "action": "save_memory",
        "summary": format!("已保存记忆（{}）", saved.kind),
        "memoryId": saved.id,
        "kind": saved.kind,
        "pinned": saved.pinned,
    }))
}

fn execute_list_connectors(session: &SessionState) -> Result<Value, String> {
    let store = catalog_store(session)?;
    let rows = store
        .connectors()
        .map_err(|error| error.to_wire().to_string())?;
    let total = rows.len();
    let names: Vec<String> = rows
        .iter()
        .take(6)
        .map(|row| truncate(&redact_text(&row.name, 40), 40))
        .collect();
    let summary = if total == 0 {
        "连接器：共 0 个".to_string()
    } else {
        format!("连接器：共 {total} 个（{}）", names.join("、"))
    };
    let connectors: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let kind = connector::descriptor(&row.kind);
            let tools: Vec<Value> = kind
                .as_ref()
                .map(|kind| {
                    kind.tools
                        .iter()
                        .map(|(name, description)| {
                            json!({
                                "name": name,
                                "description": description,
                                "requiresApproval": is_write_tool(name),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({
                "id": row.id,
                "name": row.name,
                "kind": row.kind,
                "typeName": kind.as_ref().map(|kind| kind.name).unwrap_or(""),
                "enabled": row.enabled,
                "state": row.state,
                "tools": tools,
            })
        })
        .collect();
    Ok(json!({
        "ok": true,
        "action": "list_connectors",
        "connectors": connectors,
        "summary": truncate(&summary, 600),
    }))
}

fn execute_list_schedules(session: &SessionState) -> Result<Value, String> {
    let rows = session.with_reader(|store| {
        schedule::list(store.raw()).map_err(|error| error.to_wire().to_string())
    })?;
    let total = rows.len();
    let enabled = rows.iter().filter(|row| row.enabled).count();
    let mut summary = format!("定时任务：共 {total} 个（启用 {enabled} 个）");
    if total > 0 {
        let entries: Vec<String> = rows
            .iter()
            .take(6)
            .map(|row| {
                let name = truncate(&redact_text(&row.name, 40), 40);
                let cron = truncate(&redact_text(&row.cron, 40), 40);
                let state = if row.enabled { "启用" } else { "暂停" };
                format!("{name}（{cron}/{state}）")
            })
            .collect();
        summary.push_str(&format!("：{}", entries.join("、")));
        if total > entries.len() {
            summary.push_str("…");
        }
    }
    let schedules: Vec<Value> = rows
        .into_iter()
        .take(100)
        .map(|row| {
            json!({
                "id": row.id,
                "name": row.name,
                "cron": row.cron,
                "timeZone": row.time_zone,
                "enabled": row.enabled,
                "agentId": row.agent_id,
                "agentName": row.agent_name,
                "permission": row.permission,
                "outputTarget": row.output_target,
                "lastStatus": row.last_status,
                "nextRunAt": row.next_run_at,
            })
        })
        .collect();
    Ok(json!({
        "ok": true,
        "action": "list_schedules",
        "schedules": schedules,
        "total": total,
        "truncated": total > schedules.len(),
        "summary": truncate(&summary, 600),
    }))
}

fn execute_list_channels(session: &SessionState) -> Result<Value, String> {
    let store = catalog_store(session)?;
    let rows = store
        .channels()
        .map_err(|error| error.to_wire().to_string())?;
    let total = rows.len();
    let enabled = rows.iter().filter(|row| row.enabled).count();
    let mut summary = format!("渠道：共 {total} 个（启用 {enabled} 个）");
    if total > 0 {
        let names: Vec<String> = rows
            .iter()
            .take(6)
            .map(|row| truncate(&redact_text(&row.name, 40), 40))
            .collect();
        summary.push_str(&format!("：{}", names.join("、")));
        if total > names.len() {
            summary.push_str("…");
        }
    }
    let mut channels = Vec::new();
    for row in rows {
        let peers = store
            .channel_peers(&row.id)
            .map_err(|error| error.to_wire().to_string())?;
        channels.push(json!({
            "id": row.id,
            "name": redact_text(&row.name, 120),
            "kind": row.kind,
            "enabled": row.enabled,
            "status": row.status,
            "agentId": row.agent_id,
            "permission": row.permission(),
            "peers": peers
                .into_iter()
                .map(|peer| json!({
                    "peerKey": peer.peer_key,
                    "peerKind": peer.peer_kind,
                    "peerName": redact_text(&peer.peer_name, 120),
                    "sessionId": peer.session_id,
                }))
                .collect::<Vec<_>>(),
        }));
    }
    Ok(json!({
        "ok": true,
        "action": "list_channels",
        "channels": channels,
        "summary": truncate(&summary, 600),
    }))
}

// ---- execute: confirmed writes -------------------------------------------

fn execute_create_bot(
    session: &SessionState,
    args: &Map<String, Value>,
    preconditions: &Value,
) -> Result<Value, String> {
    let name = required_text(args, "name", 80)?;
    let description = optional_text(args, "description", 400)?.unwrap_or_default();
    let slug = required_text(args, "slug", 64)?;
    validate_slug(&slug)?;
    let slug = slug.to_ascii_lowercase();
    let runtime_id = required_text(args, "runtimeId", 64)?;
    let model_id = required_text(args, "modelId", 160)?;
    if preconditions["action"] != json!("create_bot")
        || preconditions["slug"] != json!(slug)
        || preconditions["runtimeId"] != json!(runtime_id)
        || preconditions["modelId"] != json!(model_id)
    {
        return Err("prepared Bot binding is inconsistent; confirm again".to_string());
    }
    if args.get("permission").and_then(Value::as_str) != Some("readonly") {
        return Err("superbot can only create readonly Bots".to_string());
    }
    let store = catalog_store(session)?;
    let model = find_model(&store, &runtime_id, &model_id)?;
    if !model.enabled || preconditions["modelUpdatedAt"] != json!(model.updated_at) {
        return Err("model binding changed since preparation; confirm again".to_string());
    }
    let agents = agents_of(&store)?;
    if agents
        .iter()
        .any(|agent| agent.slug.eq_ignore_ascii_case(&slug))
    {
        return Err(format!(
            "Bot slug {slug:?} is already in use; creation never overwrites an existing Bot"
        ));
    }
    let skills = match args.get("skills") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => {
            if items.len() > 20 {
                return Err("skills may contain at most 20 entries".to_string());
            }
            let available: HashSet<String> = store
                .skills()
                .map_err(|error| format!("catalog skills: {}", error.to_wire()))?
                .into_iter()
                .filter(|row| row.runtime_id == runtime_id)
                .map(|row| row.name)
                .collect();
            let mut out = Vec::new();
            for item in items {
                let skill = item
                    .as_str()
                    .map(str::trim)
                    .filter(|value| !value.is_empty() && value.chars().count() <= 80)
                    .ok_or_else(|| "each skill must be a non-empty string".to_string())?;
                if !available.contains(skill) {
                    return Err(format!("skill {skill:?} is not installed for {runtime_id}"));
                }
                if !out.iter().any(|existing: &String| existing == skill) {
                    out.push(skill.to_string());
                }
            }
            out
        }
        Some(_) => return Err("skills must be an array of strings".to_string()),
    };
    let thinking = optional_text(args, "thinking", 32)?.unwrap_or_else(|| "medium".to_string());
    if !THINKING_LEVELS.contains(&thinking.as_str()) {
        return Err(format!("unknown thinking level {thinking:?}"));
    }
    let system_prompt = optional_text(args, "systemPrompt", 8000)?.unwrap_or_default();
    let draft = AgentDraft {
        id: None,
        name,
        avatar: "bot-1".to_string(),
        slug,
        description,
        runtime_id: runtime_id.clone(),
        model_id: model_id.clone(),
        thinking,
        context_window: "400K".to_string(),
        memory: false,
        auto_compact: true,
        system_prompt,
        tools: Vec::new(),
        skills,
        permission: "readonly".to_string(),
        writable_dirs: String::new(),
        command_allowlist: String::new(),
        network: false,
        confirm_dangerous: true,
        group_kind: "main".to_string(),
        delegated_from: String::new(),
        delegation_policy: "never".to_string(),
        concurrency: 1,
        enabled: true,
    };
    let stored = store
        .save_agent(&draft, &anvil_session::clock::now_rfc3339())
        .map_err(|error| error.to_wire().to_string())?;
    Ok(json!({
        "ok": true,
        "action": "create_bot",
        "bot": bot_view(&stored),
        "permission": "readonly",
    }))
}

fn run_result(
    action: &str,
    session_id: &str,
    report: SendReport,
) -> Result<Value, String> {
    let text = report
        .message
        .as_ref()
        .map(|message| truncate(&redact_text(&message.text, 4000), 4000))
        .unwrap_or_default();
    let error = report
        .error
        .as_deref()
        .map(|error| truncate(&redact_text(error, 1000), 1000));
    let ok = report.status == "completed";
    let summary = if text.is_empty() {
        format!("会话 {} 运行状态：{}", session_id, report.status)
    } else {
        truncate(&text, 120)
    };
    Ok(json!({
        "ok": ok,
        "dispatched": true,
        "action": action,
        "sessionId": session_id,
        "runId": report.run_id,
        "status": report.status,
        "text": text,
        "error": error,
        "eventCount": report.event_count,
        "summary": summary,
    }))
}

fn execute_delegate_to_bot(
    session: &SessionState,
    args: &Map<String, Value>,
    preconditions: &Value,
    progress: &mut dyn FnMut(Value),
) -> Result<Value, String> {
    let agent_id = preconditions["agentId"]
        .as_str()
        .ok_or_else(|| "prepared delegation is missing its Bot binding".to_string())?;
    let task = required_prompt(args, "task", 4000)?;
    if preconditions["action"] != json!("delegate_to_bot")
        || args.get("target").and_then(Value::as_str) != Some(agent_id)
        || preconditions["delegatedPermission"] != json!("readonly")
    {
        return Err("prepared delegation binding is inconsistent; confirm again".to_string());
    }
    let store = catalog_store(session)?;
    let agent = find_agent_id(&store, agent_id)?;
    if !agent.enabled || agent.group_kind == "sub" {
        return Err(format!("Bot {} cannot accept a delegation", agent.name));
    }
    if preconditions["agentUpdatedAt"] != json!(agent.updated_at)
        || preconditions["runtimeId"] != json!(agent.runtime_id)
        || preconditions["modelId"] != json!(agent.model_id)
    {
        return Err("Bot configuration changed since preparation; confirm again".to_string());
    }
    let model = find_model(&store, &agent.runtime_id, &agent.model_id)?;
    if !model.enabled || preconditions["modelUpdatedAt"] != json!(model.updated_at) {
        return Err("Bot model binding changed since preparation; confirm again".to_string());
    }
    let opened = session.open_for_agent(&agent.id, String::new(), None)?;
    progress(json!({
        "sessionId": opened.id,
        "detail": "委派会话运行中",
    }));
    let permission = delegated_permission(&agent.permission).to_string();
    let report = session.send(
        &opened.id,
        &task,
        Vec::new(),
        Some(permission),
        None,
    )?;
    run_result("delegate_to_bot", &opened.id, report)
}

fn execute_create_session(
    session: &SessionState,
    args: &Map<String, Value>,
    preconditions: &Value,
) -> Result<Value, String> {
    let store = catalog_store(session)?;
    let title = optional_text(args, "title", 120)?;
    if preconditions["action"] != json!("create_session") {
        return Err("prepared session binding is inconsistent; confirm again".to_string());
    }
    let opened = match preconditions["targetKind"].as_str() {
        Some("agent") => {
            let agent_id = preconditions["agentId"]
                .as_str()
                .ok_or_else(|| "prepared session is missing its Bot binding".to_string())?;
            if args.get("agentId").and_then(Value::as_str) != Some(agent_id) {
                return Err("prepared session binding is inconsistent; confirm again".to_string());
            }
            let agent = find_agent_id(&store, agent_id)?;
            if !agent.enabled || agent.group_kind == "sub" {
                return Err(format!("Bot {} cannot open a conversation", agent.name));
            }
            if preconditions["agentUpdatedAt"] != json!(agent.updated_at)
                || preconditions["runtimeId"] != json!(agent.runtime_id)
                || preconditions["modelId"] != json!(agent.model_id)
            {
                return Err("Bot configuration changed since preparation; confirm again".to_string());
            }
            let model = find_model(&store, &agent.runtime_id, &agent.model_id)?;
            if !model.enabled || preconditions["modelUpdatedAt"] != json!(model.updated_at) {
                return Err("model binding changed since preparation; confirm again".to_string());
            }
            session.open_for_agent(&agent.id, String::new(), title)?
        }
        Some("model") => {
            let runtime_id = preconditions["runtimeId"]
                .as_str()
                .ok_or_else(|| "prepared session is missing its runtime binding".to_string())?;
            let model_id = preconditions["modelId"]
                .as_str()
                .ok_or_else(|| "prepared session is missing its model binding".to_string())?;
            if args.get("runtimeId").and_then(Value::as_str) != Some(runtime_id)
                || args.get("modelId").and_then(Value::as_str) != Some(model_id)
            {
                return Err("prepared session binding is inconsistent; confirm again".to_string());
            }
            let model = find_model(&store, runtime_id, model_id)?;
            if !model.enabled || preconditions["modelUpdatedAt"] != json!(model.updated_at) {
                return Err("model binding changed since preparation; confirm again".to_string());
            }
            session.open_for_task(
                runtime_id.to_string(),
                model_id.to_string(),
                String::new(),
                title,
            )?
        }
        _ => return Err("prepared session has an unknown target binding".to_string()),
    };
    Ok(json!({
        "ok": true,
        "action": "create_session",
        "session": session_view(&opened),
    }))
}

fn execute_send_existing(
    session: &SessionState,
    args: &Map<String, Value>,
    preconditions: &Value,
    progress: &mut dyn FnMut(Value),
) -> Result<Value, String> {
    let session_id = preconditions["sessionId"]
        .as_str()
        .ok_or_else(|| "prepared dispatch is missing its session binding".to_string())?;
    let expected_seq = preconditions["latestSeq"]
        .as_i64()
        .ok_or_else(|| "prepared dispatch is missing its latest seq binding".to_string())?;
    let text = required_prompt(args, "text", 4000)?;
    if preconditions["action"] != json!("send_existing_session")
        || args.get("sessionId").and_then(Value::as_str) != Some(session_id)
    {
        return Err("prepared dispatch binding is inconsistent; confirm again".to_string());
    }
    progress(json!({
        "sessionId": session_id,
        "detail": "既有会话运行中",
    }));
    // Revalidate before claiming, then dispatch_existing_guarded claims the
    // in-flight slot and rechecks the sequence inside that critical section.
    let current_seq = session.with_reader(|store| {
        let summary = store
            .session(session_id)
            .map_err(|error| error.to_wire().to_string())?;
        if summary.archived {
            return Err(format!("session {session_id:?} is archived"));
        }
        if summary.status == SessionStatus::Running {
            return Err(format!(
                "session {session_id:?} is busy with a run; user input has priority"
            ));
        }
        store
            .latest_seq(session_id)
            .map_err(|error| error.to_wire().to_string())
    })?;
    if current_seq != expected_seq {
        return Err(format!(
            "session {session_id:?} changed since preparation (expected seq {expected_seq}, current seq {current_seq}); confirm again"
        ));
    }
    let report = session.dispatch_existing_guarded(session_id, &text, expected_seq)?;
    run_result("send_existing_session", session_id, report)
}

fn execute_connector(
    session: &SessionState,
    external: &dyn External,
    action_name: &str,
    args: &Map<String, Value>,
    preconditions: &Value,
) -> Result<Value, String> {
    let connector_id = required_text(args, "connectorId", 120)?;
    let tool = required_text(args, "tool", 80)?;
    let params = bounded_params(args.get("params"))?;
    if preconditions["action"] != json!(action_name)
        || preconditions["connectorId"] != json!(connector_id)
        || preconditions["tool"] != json!(tool)
    {
        return Err("prepared connector binding is inconsistent; confirm again".to_string());
    }
    let store = catalog_store(session)?;
    let row = store
        .connector(&connector_id)
        .map_err(|error| error.to_wire().to_string())?
        .ok_or_else(|| format!("no connector with id {connector_id}"))?;
    if !row.enabled {
        return Err(format!("connector {connector_id} is disabled"));
    }
    if preconditions["updatedAt"] != json!(row.updated_at)
        || preconditions["kind"] != json!(row.kind)
    {
        return Err("connector configuration changed since preparation; confirm again".to_string());
    }
    let kind = connector::descriptor(&row.kind)
        .ok_or_else(|| format!("unsupported connector type {}", row.kind))?;
    if !kind.tools.iter().any(|(name, _)| *name == tool) {
        return Err(format!("{tool} is not a tool of connector {connector_id}"));
    }
    let write = is_write_tool(&tool);
    let expected_write = action_name == "write_connector";
    if write != expected_write || preconditions["requiresWrite"].as_bool() != Some(write) {
        return Err("connector tool classification changed since preparation; prepare again".to_string());
    }
    if write {
        ensure_connector_write_allowed(&row)?;
    }
    let reply = external.call_connector(&connector_id, &tool, &params);
    let sanitized = redact_value(&reply);
    match sanitized.get("ok").and_then(Value::as_bool) {
        Some(true) => Ok(json!({
            "ok": true,
            "action": action_name,
            "connectorId": connector_id,
            "tool": tool,
            "result": sanitized.get("value").cloned().unwrap_or(Value::Null),
        })),
        _ => {
            let error = sanitized
                .get("error")
                .and_then(Value::as_str)
                .map(|error| truncate(&redact_text(error, 800), 800))
                .unwrap_or_else(|| "connector call failed".to_string());
            Err(error)
        }
    }
}

fn execute_create_schedule(
    session: &SessionState,
    args: &Map<String, Value>,
    preconditions: &Value,
) -> Result<Value, String> {
    let name = required_text(args, "name", 80)?;
    let cron = required_text(args, "cron", 120)?;
    let prompt = required_prompt(args, "prompt", 4000)?;
    let time_zone = optional_text(args, "timeZone", 80)?.unwrap_or_default();
    let offset = optional_i64(args, "utcOffsetMinutes", 0, -840, 840)?;
    let agent_id = preconditions["agentId"]
        .as_str()
        .ok_or_else(|| "prepared schedule is missing its Bot binding".to_string())?;
    if preconditions["action"] != json!("create_schedule")
        || args.get("agentId").and_then(Value::as_str) != Some(agent_id)
        || args.get("permission").and_then(Value::as_str) != Some("readonly")
    {
        return Err("prepared schedule binding is inconsistent; confirm again".to_string());
    }
    let store = catalog_store(session)?;
    let agent = find_agent_id(&store, agent_id)?;
    if !agent.enabled || agent.group_kind == "sub" {
        return Err(format!("Bot {} cannot run a schedule", agent.name));
    }
    if preconditions["agentUpdatedAt"] != json!(agent.updated_at)
        || preconditions["runtimeId"] != json!(agent.runtime_id)
        || preconditions["modelId"] != json!(agent.model_id)
    {
        return Err("Bot configuration changed since preparation; confirm again".to_string());
    }
    let model = find_model(&store, &agent.runtime_id, &agent.model_id)?;
    if !model.enabled || preconditions["modelUpdatedAt"] != json!(model.updated_at) {
        return Err("model binding changed since preparation; confirm again".to_string());
    }
    let draft = ScheduleDraft {
        id: None,
        name,
        cron,
        time_zone,
        utc_offset_minutes: offset,
        agent_id: agent.id.clone(),
        prompt,
        permission: "readonly".to_string(),
        output_target: String::new(),
        channel_id: String::new(),
        channel_peer_key: String::new(),
        notify_channel_id: String::new(),
        notify_channel_peer_key: String::new(),
        enabled: true,
    };
    let target = ScheduleTarget {
        agent_id: agent.id.clone(),
        agent_name: agent.name.clone(),
        runtime_id: agent.runtime_id.clone(),
        model: agent.model_id.clone(),
    };
    let record = session.with_reader(|store| {
        schedule::save(store.raw(), &draft, &target).map_err(|error| error.to_wire().to_string())
    })?;
    Ok(json!({
        "ok": true,
        "action": "create_schedule",
        "schedule": {
            "id": record.id,
            "name": record.name,
            "cron": record.cron,
            "timeZone": record.time_zone,
            "utcOffsetMinutes": record.utc_offset_minutes,
            "enabled": record.enabled,
            "permission": record.permission,
            "agentId": record.agent_id,
            "nextRunAt": record.next_run_at,
        }
    }))
}

fn execute_send_channel(
    session: &SessionState,
    external: &dyn External,
    args: &Map<String, Value>,
    preconditions: &Value,
) -> Result<Value, String> {
    let channel_id = preconditions["channelId"]
        .as_str()
        .ok_or_else(|| "prepared channel send is missing its channel binding".to_string())?;
    let peer_key = preconditions["peerKey"]
        .as_str()
        .ok_or_else(|| "prepared channel send is missing its peer binding".to_string())?;
    let text = required_prompt(args, "text", 4000)?;
    if preconditions["action"] != json!("send_channel")
        || args.get("channel").and_then(Value::as_str) != Some(channel_id)
        || args.get("peer").and_then(Value::as_str) != Some(peer_key)
    {
        return Err("prepared channel binding is inconsistent; confirm again".to_string());
    }
    let store = catalog_store(session)?;
    let channels = store
        .channels()
        .map_err(|error| error.to_wire().to_string())?;
    let channel = crate::channels::push::resolve_channel(&channels, channel_id)?;
    if channel.id != channel_id
        || preconditions["channelUpdatedAt"] != json!(channel.updated_at)
        || !channel.enabled
    {
        return Err("channel changed since preparation; confirm again".to_string());
    }
    let peer_rows = store
        .channel_peers(&channel.id)
        .map_err(|error| error.to_wire().to_string())?;
    let peer = resolve_channel_peer(&channel, &peer_rows, peer_key)?;
    if peer.peer_key != peer_key
        || preconditions["peerKind"] != json!(peer.peer_kind)
    {
        return Err("channel peer changed since preparation; confirm again".to_string());
    }
    let sent = external
        .push_channel(&channel.id, &peer.peer_key, &text)
        .map_err(|error| truncate(&redact_text(&error, 800), 800))?;
    Ok(json!({
        "ok": true,
        "action": "send_channel",
        "channelId": channel.id,
        "peerKey": peer.peer_key,
        "sent": sent,
    }))
}

// ---- context for the main Bot --------------------------------------------

/// Relevant user memories for one main-Bot turn, obeying the user's injection
/// switch and bounded by the ledger's prompt budget.
pub(super) fn context_with(session: &SessionState, query: &str) -> Value {
    let query = truncate(&redact_text(query.trim(), 120), 120);
    let outcome = session.with_reader(|store| {
        let settings = store
            .memory_settings()
            .map_err(|error| error.to_wire().to_string())?;
        if !settings.inject {
            return Ok(json!({
                "ok": true,
                "inject": false,
                "memories": [],
                "truncated": false,
                "notice": "memory injection is disabled in settings",
            }));
        }
        let rows = store
            .memories(Some("user"), None)
            .map_err(|error| error.to_wire().to_string())?;
        let enabled: Vec<_> = rows
            .into_iter()
            .filter(|row| row.scope == "user" && row.enabled)
            .collect();
        let total = rank_memories(&enabled, &query, usize::MAX, usize::MAX).len();
        let selected = rank_memories(&enabled, &query, 5, PROMPT_BUDGET);
        let memories: Vec<Value> = selected
            .into_iter()
            .map(|row| {
                let text = redact_text(&row.text, 800);
                json!({
                    "id": row.id,
                    "kind": row.kind,
                    "text": text,
                    "pinned": row.pinned,
                    "updatedAt": row.updated_at,
                    "source": "user_memory",
                })
            })
            .collect();
        Ok(json!({
            "ok": true,
            "inject": true,
            "memories": memories,
            "truncated": total > memories.len(),
        }))
    });
    match outcome {
        Ok(value) => value,
        Err(error) => json!({
            "ok": false,
            "inject": false,
            "memories": [],
            "truncated": false,
            "error": error,
        }),
    }
}

/// Default TTL used by the public `prepare` wrapper (visible to CORE/tests).
#[allow(dead_code)]
pub(super) const DEFAULT_TTL_MS: i64 = ACTION_TTL_MS;
