//! Shared whitelist dispatcher for application actions.
//!
//! Three callers use this one surface: the Superbot tool loop (`app.read` /
//! `app.write` tools), the ordinary Agent loopback bridge (`POST /app/read`,
//! `POST /app/write`) and the `anvil-app.mjs` CLI generated from that bridge.
//! The action table below is the single source of truth for the whitelist and
//! each action's read/write/sensitive risk class.
//!
//! Every action validates its own arguments, reuses the existing host
//! service/store (never a second implementation of the feature), and returns a
//! bounded, redacted JSON object `{ok, action, ...}`. Secrets never leave the
//! host: MCP/connector/channel views only expose key names or set flags, and a
//! final redaction + secret-value scrub pass runs over every response.

use anvil_agent::policy::RiskClass;
use anvil_catalog::channel;
use anvil_catalog::connector;
use anvil_catalog::model::{AgentDraft, AgentRecord, McpRecord};
use anvil_session::SessionQuery;
use anvil_session::memory::{MemoryDraft, MemoryPatch};
use anvil_session::schedule::{self, ScheduleDraft};
use serde_json::{Map, Value, json};
use tauri::{AppHandle, Emitter, Manager};

use crate::catalog::CatalogState;
use crate::meetings::service::{MeetingService, StartRequest};
use crate::session::SessionState;

/// Maximum serialized bytes accepted for one action's `params` object.
pub(crate) const MAX_PARAMS_BYTES: usize = 32 * 1024;
/// Maximum length of any single string returned by an action.
pub(crate) const MAX_OUTPUT_STRING_CHARS: usize = 8_000;
/// Maximum length accepted for any single string argument.
const MAX_INPUT_STRING_CHARS: usize = 16_000;

/// Who is calling the dispatcher. `Read` only permits read-class actions;
/// `Write` only permits write/sensitive actions (the caller has already
/// obtained the host approval where required).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AppActionMode {
    Read,
    Write,
}

/// One row of the strict action whitelist.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AppActionDef {
    pub name: &'static str,
    pub description: &'static str,
    /// Static risk class; `connector.call` is refined from `params.tool`.
    pub risk: RiskClass,
    /// Short argument hint shown by `app.capabilities` and the model prompt.
    pub args: &'static str,
}

macro_rules! action {
    ($name:literal, $risk:expr, $args:literal, $description:literal) => {
        AppActionDef {
            name: $name,
            description: $description,
            risk: $risk,
            args: $args,
        }
    };
}

use RiskClass::{Read, SensitiveWrite, Write};

/// The one action whitelist. Read actions are allowed through `app.read` /
/// `POST /app/read`; everything else requires `app.write` / `POST /app/write`
/// (and, in the Superbot tool loop, an explicit one-shot approval card).
pub(crate) const ACTIONS: &[AppActionDef] = &[
    action!("app.capabilities", Read, "{}", "列出可用应用动作、风险等级与参数提示"),
    action!("preferences.status", Read, "{}", "读取主题/语言/通知等偏好状态（只读）"),
    // MCP
    action!("mcp.list", Read, "{}", "列出已声明 MCP 服务器（不含 env/header 值）"),
    action!(
        "mcp.add",
        Write,
        "{runtimeId,name,transport,command?,args?,url?,env?,headers?}",
        "把 MCP 服务器写入运行时配置并重新扫描目录"
    ),
    action!(
        "mcp.test",
        SensitiveWrite,
        "{transport,command?,args?,url?}",
        "不保存草稿直接探测 MCP 声明"
    ),
    action!(
        "mcp.probe",
        SensitiveWrite,
        "{runtimeId,name}",
        "探测已声明的 MCP 服务器并记录状态/工具"
    ),
    action!("mcp.remove", Write, "{runtimeId,name}", "从运行时配置删除 MCP 服务器"),
    // Connectors
    action!("connector.types", Read, "{}", "列出连接器类型、字段与工具（不含凭据值）"),
    action!("connector.list", Read, "{}", "读取脱敏连接器概览与统计"),
    action!("connector.presets", Read, "{}", "列出内置声明式 HTTP 连接器预设模板（不含凭据）"),
    action!(
        "connector.save",
        Write,
        "{id?,kind,name,config}",
        "新建或更新连接器草稿/凭据（secret 字段只写不读）"
    ),
    action!(
        "connector.import_openapi",
        Write,
        "{name,document,baseUrl?,authType?,token?,username?,headerName?,headerValue?,probePath?}",
        "把 OpenAPI 3 子集文档转换为声明式 HTTP 连接器并保存（secret 只写不读）"
    ),
    action!("connector.toggle", Write, "{id,enabled}", "启用或停用连接器"),
    action!("connector.probe", SensitiveWrite, "{id}", "真实探测连接器凭据与连通性"),
    action!("connector.delete", SensitiveWrite, "{id}", "删除连接器及其调用记录"),
    action!(
        "connector.call",
        SensitiveWrite,
        "{connector,tool,params?}",
        "调用连接器工具（只读工具走 app.read；写/发工具走 app.write）"
    ),
    // Bots / agents
    action!("bot.list", Read, "{query?,limit?}", "列出已保存 Bot/Agent"),
    action!("bot.get", Read, "{id}", "读取一个 Bot/Agent 的配置"),
    action!(
        "bot.save",
        Write,
        "{id?,name,slug?,description?,runtimeId,modelId,thinking?,permission?,...}",
        "新建或更新 Bot/Agent（不含 provider 密钥）"
    ),
    action!("bot.delete", SensitiveWrite, "{id}", "删除一个 Bot/Agent（默认 Agent 不可删）"),
    // Skills
    action!("skill.list", Read, "{}", "列出已发现技能"),
    action!("skill.detail", Read, "{path}", "读取技能 SKILL.md 与文件列表"),
    action!(
        "skill.create",
        Write,
        "{name,description?,body?}",
        "在应用技能根目录新建技能"
    ),
    action!(
        "skill.save_file",
        Write,
        "{path,file,content}",
        "保存技能目录内一个文本文件"
    ),
    action!("skill.import", Write, "{path}", "复制一个含 SKILL.md 的文件夹到技能根目录"),
    action!("skill.remove", SensitiveWrite, "{path}", "删除技能根目录内的一个技能"),
    // Schedules
    action!(
        "schedule.overview",
        Read,
        "{utcOffsetMinutes?}",
        "读取定时任务总览、统计与趋势"
    ),
    action!("schedule.list", Read, "{}", "列出定时任务"),
    action!(
        "schedule.save",
        Write,
        "{id?,name,cron,agentId|agent,prompt,timeZone?,...}",
        "新建或更新定时任务"
    ),
    action!("schedule.toggle", Write, "{id,enabled}", "启用或停用定时任务"),
    action!("schedule.run_now", SensitiveWrite, "{id}", "立即运行一次定时任务"),
    action!("schedule.delete", Write, "{id}", "删除定时任务"),
    action!(
        "schedule.calendar",
        Read,
        "{month,day?,utcOffsetMinutes?}",
        "读取一个月度日历与某天运行记录"
    ),
    // Channels
    action!("channel.overview", Read, "{}", "读取脱敏渠道概览与绑定 Agent"),
    action!("channel.list", Read, "{}", "列出脱敏渠道及状态"),
    action!(
        "channel.save",
        Write,
        "{id?,kind,name,agentId,enabled?,config}",
        "新建或更新渠道（secret 字段只写不读）"
    ),
    action!("channel.toggle", Write, "{id,enabled}", "启用或停用渠道并重载运行时"),
    action!("channel.restart", Write, "{id}", "重载渠道运行时"),
    action!("channel.delete", SensitiveWrite, "{id}", "停用并删除渠道"),
    action!("channel.peers", Read, "{id}", "列出渠道已知会话/peer"),
    action!(
        "channel.send",
        SensitiveWrite,
        "{channel,peer,text,paths?}",
        "通过已启用渠道向指定 peer 发送消息"
    ),
    // Meetings
    action!("meeting.capabilities", Read, "{}", "读取会议录制能力矩阵"),
    action!("meeting.list", Read, "{limit?,offset?}", "列出会议记录"),
    action!("meeting.detail", Read, "{meetingId}", "读取会议详情"),
    action!(
        "meeting.start",
        SensitiveWrite,
        "{mode?,inputDevice?,outputDevice?,title?}",
        "开始会议录音（需要麦克风权限与可用设备）"
    ),
    action!("meeting.stop", SensitiveWrite, "{recordingId}", "停止当前录音"),
    action!("meeting.pause", SensitiveWrite, "{recordingId}", "暂停当前录音"),
    action!("meeting.resume", SensitiveWrite, "{recordingId}", "继续当前录音"),
    action!("meeting.rename", Write, "{meetingId,title}", "重命名会议"),
    action!("meeting.delete", SensitiveWrite, "{meetingId}", "删除会议及音频/转录"),
    // Memory
    action!("memory.overview", Read, "{query?}", "读取记忆列表与开关"),
    action!("memory.search", Read, "{query,limit?}", "按关键字检索用户长期记忆"),
    action!(
        "memory.save",
        Write,
        "{text,kind?,pinned?,scope?}",
        "保存一条长期记忆"
    ),
    action!(
        "memory.update",
        Write,
        "{id,text?,kind?,pinned?,enabled?}",
        "更新一条记忆"
    ),
    action!("memory.delete", Write, "{id}", "删除一条记忆"),
    action!(
        "memory.switches",
        Write,
        "{inject?,recordSessions?}",
        "切换记忆注入/会话记录开关"
    ),
    // Library
    action!("library.overview", Read, "{}", "读取资源库文件与统计"),
    action!("library.import", Write, "{paths}", "把本机文件复制进资源库"),
    action!("library.export", Write, "{paths}", "把资源库/会话文件复制到导出目录"),
    // Sessions
    action!(
        "session.list",
        Read,
        "{runtimeId?,projectPath?,includeArchived?,search?,limit?,cursor?}",
        "分页列出会话"
    ),
    action!(
        "session.search",
        Read,
        "{query,limit?,includeArchived?}",
        "按关键字搜索会话标题/摘要/消息"
    ),
    action!("session.detail", Read, "{sessionId}", "读取一个会话及有界消息/运行"),
    action!("session.rename", Write, "{sessionId,title}", "重命名会话"),
    action!("session.archive", Write, "{sessionId,archived?}", "归档或取消归档会话"),
    action!("session.pin", Write, "{sessionId,pinned?}", "置顶或取消置顶会话"),
    action!("session.delete", SensitiveWrite, "{sessionId}", "删除会话及其派生数据"),
    action!("session.fork", Write, "{sessionId,uptoSeq?}", "在指定消息处分叉会话"),
    action!(
        "session.compact",
        SensitiveWrite,
        "{sessionId,keepLast?,instructions?}",
        "压缩会话上下文"
    ),
    action!("session.set_model", Write, "{sessionId,model}", "切换会话使用的模型"),
];

/// Look up one action definition.
pub(crate) fn action_def(name: &str) -> Option<&'static AppActionDef> {
    ACTIONS.iter().find(|item| item.name == name)
}

/// Resolve the effective risk class for an action call. `connector.call`
/// depends on the tool: read/list/search tools are Read, write/send tools are
/// SensitiveWrite. Declarative HTTP tools use their declared `readOnly` flag
/// when the catalog row is available; unknown tool names fail closed.
pub(crate) fn resolve_risk(name: &str, params: &Value) -> Option<RiskClass> {
    resolve_risk_for(None, name, params)
}

pub(crate) fn resolve_risk_for(
    catalog: Option<&CatalogState>,
    name: &str,
    params: &Value,
) -> Option<RiskClass> {
    let def = action_def(name)?;
    if name == "connector.call" {
        let tool = params
            .get("tool")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if tool.is_empty() {
            return Some(SensitiveWrite);
        }
        if let (Some(catalog), Some(connector_id)) = (
            catalog,
            params
                .get("connector")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty()),
        ) {
            let row = catalog.with_service(|service| {
                service
                    .store()
                    .connector(connector_id)
                    .map_err(|error| error.to_wire())
            });
            if let Ok(Some(row)) = row {
                if let Some(write) = crate::connectors::tool_write_flag(&row, tool) {
                    return Some(if write { SensitiveWrite } else { Read });
                }
                if row.kind.eq_ignore_ascii_case("HTTP") {
                    return Some(SensitiveWrite);
                }
            }
        }
        if crate::connectors::is_write_tool(tool) {
            return Some(SensitiveWrite);
        }
        return Some(Read);
    }
    Some(def.risk)
}

/// `app.capabilities`: static, safe JSON listing every action and its risk.
pub(crate) fn capabilities_value() -> Value {
    let actions: Vec<Value> = ACTIONS
        .iter()
        .map(|item| {
            json!({
                "name": item.name,
                "risk": item.risk.as_str(),
                "description": item.description,
                "args": item.args,
                "dynamicRisk": item.name == "connector.call",
            })
        })
        .collect();
    json!({
        "version": 1,
        "scope": "anvil_app_actions",
        "actions": actions,
        "notes": [
            "read actions use app.read / POST /app/read",
            "write and sensitive actions use app.write / POST /app/write and require host approval in the Superbot tool loop",
            "secrets (provider keys, connector tokens, MCP env/header values, channel secrets) are never returned or logged",
            "provider key management, runtime install/update and app update/install are not exposed"
        ]
    })
}

/// Production entry point: resolve the app's managed states and dispatch.
pub(crate) fn dispatch(
    app: &AppHandle,
    action: &str,
    params: &Value,
    mode: AppActionMode,
) -> Value {
    let catalog = app.try_state::<CatalogState>();
    let session = app.try_state::<SessionState>();
    let meetings = app.try_state::<MeetingService>();
    dispatch_with_states(
        Some(app),
        catalog.as_deref(),
        session.as_deref(),
        meetings.as_deref(),
        action,
        params,
        mode,
    )
}

/// State-injected dispatcher used by tests and by `dispatch`. Passing `None`
/// for a state keeps actions that need it returning an honest unavailable
/// error; actions only needing another state continue to work.
pub(crate) fn dispatch_with_states(
    app: Option<&AppHandle>,
    catalog: Option<&CatalogState>,
    session: Option<&SessionState>,
    meetings: Option<&MeetingService>,
    action: &str,
    params: &Value,
    mode: AppActionMode,
) -> Value {
    let Some(def) = action_def(action) else {
        return failure(action, "unknown_action", format!("unknown action: {action}"));
    };
    let risk = resolve_risk_for(catalog, action, params).unwrap_or(def.risk);
    let is_read = risk == Read;
    match (mode, is_read) {
        (AppActionMode::Read, false) => {
            return failure(
                action,
                "write_action_requires_approval",
                format!("{action} is a write/sensitive action; use app.write"),
            );
        }
        (AppActionMode::Write, true) => {
            return failure(
                action,
                "read_only_action",
                format!("{action} is read-only; use app.read"),
            );
        }
        _ => {}
    }
    let map = match validate_envelope(action, params) {
        Ok(map) => map,
        Err(error) => return failure(action, "invalid_params", error),
    };
    let secret_values = collect_secret_values(params, &map);
    let host = ActionHost {
        app,
        catalog,
        session,
        meetings,
    };
    match dispatch_inner(&host, action, &map) {
        Ok(value) => finish_success(action, value, &secret_values),
        Err(error) => finish_failure(action, &error, &secret_values),
    }
}

struct ActionHost<'a> {
    app: Option<&'a AppHandle>,
    catalog: Option<&'a CatalogState>,
    session: Option<&'a SessionState>,
    meetings: Option<&'a MeetingService>,
}

impl ActionHost<'_> {
    fn catalog(&self) -> Result<&CatalogState, String> {
        self.catalog
            .ok_or_else(|| "catalog service is not ready".to_string())
    }

    fn session(&self) -> Result<&SessionState, String> {
        self.session
            .ok_or_else(|| "session service is not ready".to_string())
    }

    fn meetings(&self) -> Result<&MeetingService, String> {
        self.meetings
            .ok_or_else(|| "meeting service is not ready".to_string())
    }

    fn app(&self) -> Result<&AppHandle, String> {
        self.app
            .ok_or_else(|| "application host is not available".to_string())
    }
}

fn dispatch_inner(host: &ActionHost<'_>, action: &str, map: &Map<String, Value>) -> Result<Value, String> {
    match action {
        "app.capabilities" => {
            only_keys(map, &[])?;
            Ok(capabilities_value())
        }
        "preferences.status" => {
            only_keys(map, &[])?;
            let app = host.app()?;
            let state = app
                .try_state::<crate::state::HostState>()
                .ok_or_else(|| "host preferences are not ready".to_string())?;
            Ok(json!({
                "preferences": serde_json::to_value(state.snapshot()).map_err(|error| error.to_string())?,
                "appVersion": env!("CARGO_PKG_VERSION"),
            }))
        }
        name if name.starts_with("mcp.") => mcp_action(host, name, map),
        name if name.starts_with("connector.") => connector_action(host, name, map),
        name if name.starts_with("bot.") => bot_action(host, name, map),
        name if name.starts_with("skill.") => skill_action(host, name, map),
        name if name.starts_with("schedule.") => schedule_action(host, name, map),
        name if name.starts_with("channel.") => channel_action(host, name, map),
        name if name.starts_with("meeting.") => meeting_action(host, name, map),
        name if name.starts_with("memory.") => memory_action(host, name, map),
        name if name.starts_with("library.") => library_action(host, name, map),
        name if name.starts_with("session.") => session_action(host, name, map),
        other => Err(format!("unknown action: {other}")),
    }
}

// ───────────────────────── Envelope / validation ─────────────────────────

/// OpenAPI import is the one action that carries a document; its envelope is
/// bounded separately so the ordinary 32 KiB action limit stays in force.
pub(crate) const MAX_REQUEST_BODY_BYTES: usize =
    crate::connectors::MAX_OPENAPI_DOCUMENT_BYTES + 16 * 1024 + 1024;

fn validate_envelope(action: &str, params: &Value) -> Result<Map<String, Value>, String> {
    let map = match params {
        Value::Null => Map::new(),
        Value::Object(map) => map.clone(),
        _ => return Err("params must be a JSON object".into()),
    };
    let import = action == "connector.import_openapi";
    let max_bytes = if import {
        crate::connectors::MAX_OPENAPI_DOCUMENT_BYTES + 16 * 1024
    } else if action == "connector.save" {
        // Up to 16 KiB of tools JSON inside config, plus JSON string escaping.
        64 * 1024
    } else {
        MAX_PARAMS_BYTES
    };
    let encoded = serde_json::to_vec(&map).map_err(|error| error.to_string())?;
    if encoded.len() > max_bytes {
        return Err(format!("params exceeds {max_bytes} bytes"));
    }
    let mut nodes = 0usize;
    let max_nodes = if import { 50_000 } else { 2_000 };
    let max_string_chars = if import {
        crate::connectors::MAX_OPENAPI_DOCUMENT_BYTES + 1_024
    } else if action == "connector.save" {
        // HTTP `tools` declarations are bounded to 16 KiB of JSON.
        17_000
    } else {
        MAX_INPUT_STRING_CHARS
    };
    check_tree(
        &Value::Object(map.clone()),
        0,
        &mut nodes,
        max_nodes,
        max_string_chars,
    )?;
    Ok(map)
}

fn check_tree(
    value: &Value,
    depth: usize,
    nodes: &mut usize,
    max_nodes: usize,
    max_string_chars: usize,
) -> Result<(), String> {
    if depth > 12 {
        return Err("params nesting is too deep".into());
    }
    *nodes = nodes.saturating_add(1);
    if *nodes > max_nodes {
        return Err("params has too many nodes".into());
    }
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                let lower = key.to_ascii_lowercase();
                if key.starts_with("__")
                    || matches!(lower.as_str(), "prototype" | "constructor" | "__proto__")
                {
                    return Err(format!("dangerous parameter key rejected: {key}"));
                }
                if key.len() > 128 || key.chars().any(char::is_control) {
                    return Err("parameter key is invalid".into());
                }
                check_tree(child, depth + 1, nodes, max_nodes, max_string_chars)?;
            }
        }
        Value::Array(items) => {
            for item in items {
                check_tree(item, depth + 1, nodes, max_nodes, max_string_chars)?;
            }
        }
        Value::String(text) => {
            if text.chars().count() > max_string_chars {
                return Err(format!("string value exceeds {max_string_chars} characters"));
            }
            if text.contains('\0') {
                return Err("string value contains a NUL byte".into());
            }
        }
        _ => {}
    }
    Ok(())
}

fn only_keys(map: &Map<String, Value>, allowed: &[&str]) -> Result<(), String> {
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("unknown parameter: {key}"));
        }
    }
    Ok(())
}

fn required_text(map: &Map<String, Value>, key: &str, max: usize) -> Result<String, String> {
    let value = map
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{key} is required and must be a string"))?
        .trim();
    if value.is_empty() {
        return Err(format!("{key} must not be empty"));
    }
    if value.chars().count() > max {
        return Err(format!("{key} exceeds {max} characters"));
    }
    Ok(value.to_string())
}

fn optional_text(map: &Map<String, Value>, key: &str, max: usize) -> Result<Option<String>, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => {
            if text.chars().count() > max {
                return Err(format!("{key} exceeds {max} characters"));
            }
            Ok(Some(text.trim().to_string()))
        }
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn optional_bool(map: &Map<String, Value>, key: &str) -> Result<Option<bool>, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(format!("{key} must be a boolean")),
    }
}

fn required_bool(map: &Map<String, Value>, key: &str) -> Result<bool, String> {
    optional_bool(map, key)?.ok_or_else(|| format!("{key} is required and must be a boolean"))
}

fn optional_i64(map: &Map<String, Value>, key: &str) -> Result<Option<i64>, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(value)) => value
            .as_i64()
            .map(Some)
            .ok_or_else(|| format!("{key} must be an integer")),
        Some(_) => Err(format!("{key} must be an integer")),
    }
}

fn optional_u64(map: &Map<String, Value>, key: &str) -> Result<Option<u64>, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(value)) => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("{key} must be a non-negative integer")),
        Some(_) => Err(format!("{key} must be a non-negative integer")),
    }
}

fn string_array(
    map: &Map<String, Value>,
    key: &str,
    max_items: usize,
    max_len: usize,
) -> Result<Vec<String>, String> {
    let Some(value) = map.get(key) else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let items = value
        .as_array()
        .ok_or_else(|| format!("{key} must be an array of strings"))?;
    if items.len() > max_items {
        return Err(format!("{key} exceeds {max_items} items"));
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let text = item
            .as_str()
            .ok_or_else(|| format!("{key} must be an array of strings"))?;
        if text.chars().count() > max_len || text.contains('\0') {
            return Err(format!("{key} contains an invalid string"));
        }
        out.push(text.to_string());
    }
    Ok(out)
}

fn string_pairs(
    map: &Map<String, Value>,
    key: &str,
    max_entries: usize,
    max_key_len: usize,
    max_value_len: usize,
    key_valid: fn(&str) -> bool,
) -> Result<Vec<(String, String)>, String> {
    let Some(value) = map.get(key) else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let object = value
        .as_object()
        .ok_or_else(|| format!("{key} must be an object of string values"))?;
    if object.len() > max_entries {
        return Err(format!("{key} exceeds {max_entries} entries"));
    }
    let mut out = Vec::with_capacity(object.len());
    for (name, value) in object {
        if name.is_empty()
            || name.len() > max_key_len
            || !key_valid(name)
            || name.chars().any(char::is_control)
        {
            return Err(format!("{key} contains an invalid key"));
        }
        let text = value
            .as_str()
            .ok_or_else(|| format!("{key} values must be strings"))?;
        if text.chars().count() > max_value_len || text.contains('\0') {
            return Err(format!("{key} contains an invalid value"));
        }
        out.push((name.clone(), text.to_string()));
    }
    out.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(out)
}

fn string_object(
    map: &Map<String, Value>,
    key: &str,
    max_entries: usize,
    max_value_len: usize,
) -> Result<Map<String, Value>, String> {
    let Some(value) = map.get(key) else {
        return Ok(Map::new());
    };
    if value.is_null() {
        return Ok(Map::new());
    }
    let object = value
        .as_object()
        .ok_or_else(|| format!("{key} must be an object"))?;
    if object.len() > max_entries {
        return Err(format!("{key} exceeds {max_entries} entries"));
    }
    let mut out = Map::new();
    for (name, value) in object {
        if name.is_empty()
            || name.len() > 128
            || name.chars().any(|ch| ch.is_control() || matches!(ch, '/' | '\\' | ':'))
        {
            return Err(format!("{key} contains an invalid field name"));
        }
        let text = value
            .as_str()
            .ok_or_else(|| format!("{key} values must be strings"))?;
        if text.chars().count() > max_value_len || text.contains('\0') {
            return Err(format!("{key} contains an invalid value"));
        }
        out.insert(name.clone(), Value::String(text.to_string()));
    }
    Ok(out)
}

fn validate_path_text(raw: &str, field: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    if trimmed.chars().count() > 1_024 || trimmed.contains('\0') || trimmed.chars().any(char::is_control) {
        return Err(format!("{field} is invalid"));
    }
    if trimmed.starts_with(r"\\") || trimmed.starts_with("//") {
        return Err(format!("{field} must not be a network path"));
    }
    if std::path::Path::new(trimmed)
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(format!("{field} must not contain '..'"));
    }
    Ok(trimmed.to_string())
}

fn validate_command(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 1_024 {
        return Err("command must be 1..=1024 characters".into());
    }
    if trimmed.contains('\0') || trimmed.chars().any(char::is_control) {
        return Err("command contains control characters".into());
    }
    if trimmed.starts_with(r"\\") || trimmed.starts_with("//") {
        return Err("command must not be a network path".into());
    }
    if std::path::Path::new(trimmed)
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err("command must not contain '..'".into());
    }
    Ok(trimmed.to_string())
}

fn validate_url(raw: &str, transport: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 2_048 || trimmed.chars().any(char::is_control) {
        return Err("url is invalid".into());
    }
    let lower = trimmed.to_ascii_lowercase();
    let ok = if transport == "websocket" {
        lower.starts_with("ws://")
            || lower.starts_with("wss://")
            || lower.starts_with("http://")
            || lower.starts_with("https://")
    } else {
        lower.starts_with("http://") || lower.starts_with("https://")
    };
    if !ok {
        return Err(format!("url scheme is not valid for transport {transport}"));
    }
    Ok(trimmed.to_string())
}

fn valid_env_key(key: &str) -> bool {
    let mut chars = key.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn valid_header_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
}

// ───────────────────────── Redaction ─────────────────────────

fn is_secret_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    let compact: String = lower.chars().filter(|ch| *ch != '_' && *ch != '-').collect();
    // `secretsSet` is metadata (which secret field names are stored), never a
    // secret value; the UI and agents need it to report the redacted view.
    if matches!(compact.as_str(), "secretsset" | "secretnames") {
        return false;
    }
    if anvil_agent::redact::is_sensitive_key(key) {
        return true;
    }
    compact == "key"
        || compact.ends_with("apikey")
        || compact.ends_with("accesskey")
        || compact.ends_with("privatekey")
        || compact.ends_with("secretkey")
        || compact.ends_with("signingkey")
        || compact.contains("appsecret")
        || compact.contains("password")
        || compact.contains("secret")
        || compact.contains("token")
        || compact.contains("password")
        || compact.contains("authorization")
        // Declarative HTTP custom auth header value (`headerValue`).
        || compact.ends_with("headervalue")
}

fn collect_secret_values(params: &Value, map: &Map<String, Value>) -> Vec<String> {
    let mut values = Vec::new();
    fn walk(value: &Value, secret_context: bool, out: &mut Vec<String>) {
        match value {
            Value::Object(object) => {
                for (key, child) in object {
                    let lower = key.to_ascii_lowercase();
                    let context = secret_context
                        || is_secret_key(key)
                        || lower == "env"
                        || lower == "headers"
                        || lower == "apikey";
                    if context && let Value::String(text) = child {
                        let trimmed = text.trim();
                        if trimmed.len() >= 4 && !out.iter().any(|item| item == trimmed) {
                            out.push(trimmed.to_string());
                        }
                    }
                    walk(child, context, out);
                }
            }
            Value::Array(items) => {
                for item in items {
                    walk(item, secret_context, out);
                }
            }
            _ => {}
        }
    }
    walk(params, false, &mut values);
    // Connector config secret keys named appKey are Password fields in the
    // descriptor even though the name itself is not a generic secret word.
    if let Some(config) = map.get("config").and_then(Value::as_object) {
        for (key, value) in config {
            let string_value = value.as_str();
            if key.eq_ignore_ascii_case("appKey")
                && let Some(text) = string_value
            {
                let trimmed = text.trim();
                if trimmed.len() >= 4 && !values.iter().any(|item| item == trimmed) {
                    values.push(trimmed.to_string());
                }
            }
        }
    }
    values
}

fn redact_string_value(text: &str, secrets: &[String]) -> String {
    for secret in secrets {
        if !secret.is_empty() && text.contains(secret) {
            return "[redacted]".to_string();
        }
    }
    if text.chars().count() > MAX_OUTPUT_STRING_CHARS {
        return anvil_agent::redact::truncate_with_ellipsis(text, MAX_OUTPUT_STRING_CHARS);
    }
    text.to_string()
}

fn redact_value_with_secrets(value: &Value, secrets: &[String], depth: usize) -> Value {
    if depth > 32 {
        return Value::String("[omitted]".into());
    }
    match value {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| redact_value_with_secrets(item, secrets, depth + 1))
                .collect(),
        ),
        Value::Object(object) => {
            let mut out = Map::new();
            for (key, child) in object {
                if is_secret_key(key) {
                    match child {
                        Value::String(text) if text.is_empty() => {
                            out.insert(key.clone(), Value::String(String::new()));
                        }
                        _ => {
                            out.insert(key.clone(), Value::String("[redacted]".into()));
                        }
                    }
                } else {
                    out.insert(
                        key.clone(),
                        redact_value_with_secrets(child, secrets, depth + 1),
                    );
                }
            }
            Value::Object(out)
        }
        Value::String(text) => Value::String(redact_string_value(text, secrets)),
        other => other.clone(),
    }
}

fn finish_success(action: &str, value: Value, secrets: &[String]) -> Value {
    let mut map = match value {
        Value::Object(map) => map,
        other => {
            let mut map = Map::new();
            map.insert("value".into(), other);
            map
        }
    };
    map.entry("ok".to_string()).or_insert(Value::Bool(true));
    map.insert("action".into(), Value::String(action.to_string()));
    Value::Object(redact_value_with_secrets(
        &Value::Object(map),
        secrets,
        0,
    )
    .as_object()
    .cloned()
    .unwrap_or_default())
}

fn finish_failure(action: &str, error: &str, secrets: &[String]) -> Value {
    let safe_error = redact_string_value(error, secrets);
    redact_value_with_secrets(
        &json!({
            "ok": false,
            "action": action,
            "error": safe_error,
        }),
        secrets,
        0,
    )
}

fn failure(action: &str, code: &str, error: impl Into<String>) -> Value {
    json!({
        "ok": false,
        "action": action,
        "code": code,
        "error": error.into(),
    })
}

// ───────────────────────── MCP ─────────────────────────

fn redact_url_text(raw: &str) -> String {
    let (base, query) = match raw.split_once('?') {
        Some((base, query)) => (base, Some(query)),
        None => (raw, None),
    };
    let mut base_out = base.to_string();
    if let Some((scheme, rest)) = base.split_once("://")
        && let Some((_, host)) = rest.rsplit_once('@')
    {
        base_out = format!("{scheme}://{host}");
    }
    let Some(query) = query else {
        return base_out;
    };
    let safe_query: Vec<String> = query
        .split('&')
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            let lower = key.to_ascii_lowercase();
            if lower.contains("token")
                || lower.contains("key")
                || lower.contains("secret")
                || lower.contains("sig")
                || lower.contains("auth")
                || lower.contains("password")
            {
                format!("{key}=[redacted]")
            } else {
                format!("{key}={value}")
            }
        })
        .collect();
    format!("{}?{}", base_out, safe_query.join("&"))
}

fn mcp_args_summary(args: &[String]) -> Vec<String> {
    fn sensitive_flag(name: &str) -> bool {
        let lower = name.to_ascii_lowercase();
        lower.contains("token")
            || lower.contains("secret")
            || lower.contains("key")
            || lower.contains("password")
            || lower.contains("passwd")
            || lower.contains("auth")
    }
    let mut out = Vec::new();
    let mut mask_next = false;
    for arg in args.iter().take(64) {
        if mask_next {
            out.push("[redacted]".into());
            mask_next = false;
            continue;
        }
        if let Some((name, _value)) = arg.split_once('=') {
            if (name.starts_with('-') || name.starts_with('/')) && sensitive_flag(name) {
                out.push(format!("{name}=[redacted]"));
            } else {
                out.push(arg.clone());
            }
            continue;
        }
        if (arg.starts_with('-') || arg.starts_with('/')) && sensitive_flag(arg) {
            out.push(arg.clone());
            mask_next = true;
        } else if arg.to_ascii_lowercase().starts_with("bearer ") {
            out.push("[redacted]".into());
        } else {
            out.push(arg.clone());
        }
    }
    out
}

fn mcp_view(row: &McpRecord) -> Value {
    let tools: Vec<&String> = row.tools.iter().take(100).collect();
    json!({
        "runtimeId": row.runtime_id,
        "name": row.name,
        "transport": row.transport,
        "command": row.command,
        "args": mcp_args_summary(&row.args),
        "url": row.url.as_deref().map(redact_url_text),
        "envKeys": row.env_keys,
        "headerKeys": row.header_keys,
        "source": row.source,
        "state": row.state,
        "probedAt": row.probed_at,
        "toolCount": row.tools.len(),
        "tools": tools,
    })
}

fn mcp_list_value(catalog: &CatalogState) -> Result<Value, String> {
    let rows = catalog.with_service(|service| {
        service.store().mcp().map_err(|error| error.to_wire())
    })?;
    let servers: Vec<Value> = rows.iter().map(mcp_view).collect();
    Ok(json!({
        "servers": servers,
        "count": servers.len(),
    }))
}

fn mcp_action(host: &ActionHost<'_>, action: &str, map: &Map<String, Value>) -> Result<Value, String> {
    let catalog = host.catalog()?;
    match action {
        "mcp.list" => {
            only_keys(map, &[])?;
            mcp_list_value(catalog)
        }
        "mcp.add" => {
            only_keys(
                map,
                &[
                    "runtimeId", "name", "transport", "command", "args", "url", "env", "headers",
                ],
            )?;
            let runtime_id = required_text(map, "runtimeId", 32)?;
            if !runtime_id
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
            {
                return Err("runtimeId contains invalid characters".into());
            }
            let name = required_text(map, "name", 64)?;
            let transport = required_text(map, "transport", 16)?.to_ascii_lowercase();
            if !matches!(transport.as_str(), "stdio" | "http" | "websocket") {
                return Err("transport must be one of: stdio, http, websocket".into());
            }
            let command = optional_text(map, "command", 1_024)?
                .filter(|value| !value.is_empty())
                .map(|value| validate_command(&value))
                .transpose()?;
            let args = string_array(map, "args", 64, 1_024)?;
            let url = optional_text(map, "url", 2_048)?
                .filter(|value| !value.is_empty())
                .map(|value| validate_url(&value, &transport))
                .transpose()?;
            let env = string_pairs(map, "env", 32, 128, 4_096, valid_env_key)?;
            let headers = string_pairs(map, "headers", 32, 128, 4_096, valid_header_key)?;
            if transport == "stdio" {
                if command.is_none() {
                    return Err("stdio servers need a command".into());
                }
                if url.is_some() {
                    return Err("stdio servers must not have a url".into());
                }
                if !headers.is_empty() {
                    return Err("headers are only valid for remote servers".into());
                }
            } else {
                if url.is_none() {
                    return Err("remote servers need a url".into());
                }
                if command.is_some() || !args.is_empty() {
                    return Err("remote servers must not have command/args".into());
                }
                if !env.is_empty() {
                    return Err("env is only valid for stdio servers".into());
                }
            }
            let runtime_id_for_call = runtime_id.clone();
            let name_for_call = name.clone();
            let transport_for_call = transport.clone();
            let args_for_call = args.clone();
            let env_for_call = env.clone();
            let headers_for_call = headers.clone();
            catalog.with_service(|service| {
                service
                    .add_mcp_server_with_headers(
                        &runtime_id_for_call,
                        &name_for_call,
                        &transport_for_call,
                        command.as_deref(),
                        &args_for_call,
                        url.as_deref(),
                        &env_for_call,
                        &headers_for_call,
                    )
                    .map_err(|error| error.to_wire())
            })?;
            if let Some(app) = host.app {
                let _ = app.emit(crate::catalog::CATALOG_SCANNED_EVENT, ());
            }
            let list = mcp_list_value(catalog)?;
            Ok(json!({
                "runtimeId": runtime_id,
                "name": name,
                "transport": transport,
                "envKeys": env.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>(),
                "headerKeys": headers.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>(),
                "added": true,
                "servers": list.get("servers").cloned().unwrap_or(json!([])),
            }))
        }
        "mcp.test" => {
            only_keys(map, &["transport", "command", "args", "url"])?;
            let transport = required_text(map, "transport", 16)?.to_ascii_lowercase();
            if !matches!(transport.as_str(), "stdio" | "http" | "websocket") {
                return Err("transport must be one of: stdio, http, websocket".into());
            }
            let command = optional_text(map, "command", 1_024)?
                .filter(|value| !value.is_empty())
                .map(|value| validate_command(&value))
                .transpose()?;
            let args = string_array(map, "args", 64, 1_024)?;
            let url = optional_text(map, "url", 2_048)?
                .filter(|value| !value.is_empty())
                .map(|value| validate_url(&value, &transport))
                .transpose()?;
            if transport == "stdio" && command.is_none() {
                return Err("stdio servers need a command".into());
            }
            if transport != "stdio" && url.is_none() {
                return Err("remote servers need a url".into());
            }
            let probe = catalog.with_service(|service| {
                service
                    .test_mcp_server(&transport, command.as_deref(), &args, url.as_deref())
                    .map_err(|error| error.to_wire())
            })?;
            Ok(json!({
                "ok": probe.ok,
                "state": probe.state,
                "tools": probe.tools,
                "toolCount": probe.tools.len(),
                "detail": probe.detail,
                "error": if probe.ok { Value::Null } else { json!(probe.detail.clone().unwrap_or_else(|| "probe failed".into())) },
            }))
        }
        "mcp.probe" => {
            only_keys(map, &["runtimeId", "name"])?;
            let runtime_id = required_text(map, "runtimeId", 32)?;
            let name = required_text(map, "name", 64)?;
            let probe = catalog.with_service(|service| {
                service
                    .probe_mcp(&runtime_id, &name)
                    .map_err(|error| error.to_wire())
            })?;
            Ok(json!({
                "ok": probe.ok,
                "runtimeId": runtime_id,
                "name": name,
                "state": probe.state,
                "tools": probe.tools,
                "toolCount": probe.tools.len(),
                "detail": probe.detail,
                "error": if probe.ok { Value::Null } else { json!(probe.detail.clone().unwrap_or_else(|| "probe failed".into())) },
            }))
        }
        "mcp.remove" => {
            only_keys(map, &["runtimeId", "name"])?;
            let runtime_id = required_text(map, "runtimeId", 32)?;
            let name = required_text(map, "name", 64)?;
            catalog.with_service(|service| {
                service
                    .remove_mcp_server(&runtime_id, &name)
                    .map_err(|error| error.to_wire())
            })?;
            if let Some(app) = host.app {
                let _ = app.emit(crate::catalog::CATALOG_SCANNED_EVENT, ());
            }
            let list = mcp_list_value(catalog)?;
            Ok(json!({
                "runtimeId": runtime_id,
                "name": name,
                "removed": true,
                "servers": list.get("servers").cloned().unwrap_or(json!([])),
            }))
        }
        other => Err(format!("unknown mcp action: {other}")),
    }
}

// ───────────────────────── Connectors ─────────────────────────

fn connector_overview_value(overview: &crate::connectors::ConnectorOverview) -> Result<Value, String> {
    serde_json::to_value(overview).map_err(|error| error.to_string())
}

fn connector_action(host: &ActionHost<'_>, action: &str, map: &Map<String, Value>) -> Result<Value, String> {
    let catalog = host.catalog()?;
    match action {
        "connector.types" => {
            only_keys(map, &[])?;
            let types = serde_json::to_value(connector::types()).map_err(|error| error.to_string())?;
            Ok(json!({ "types": types }))
        }
        "connector.presets" => {
            only_keys(map, &[])?;
            Ok(json!({ "presets": crate::connectors::presets() }))
        }
        "connector.import_openapi" => {
            only_keys(
                map,
                &[
                    "name",
                    "document",
                    "baseUrl",
                    "authType",
                    "token",
                    "username",
                    "headerName",
                    "headerValue",
                    "probePath",
                ],
            )?;
            let name = required_text(map, "name", 120)?;
            let document = map
                .get("document")
                .filter(|value| !value.is_null())
                .ok_or_else(|| "document is required (OpenAPI JSON object or string)".to_string())?;
            let overrides = crate::connectors::OpenApiOverrides {
                base_url: optional_text(map, "baseUrl", 2_048)?,
                auth_type: optional_text(map, "authType", 32)?,
                token: optional_text(map, "token", 4_096)?,
                username: optional_text(map, "username", 256)?,
                header_name: optional_text(map, "headerName", 128)?,
                header_value: optional_text(map, "headerValue", 4_096)?,
                probe_path: optional_text(map, "probePath", 512)?,
            };
            let config = crate::connectors::import_openapi_config(document, overrides)?;
            let connector_name = name.clone();
            let (id, overview) = crate::connectors::save_for_state(
                catalog,
                crate::connectors::ConnectorDraft {
                    id: None,
                    kind: "HTTP".into(),
                    name,
                    config,
                },
            )?;
            let connector = overview
                .connectors
                .iter()
                .find(|row| row.id == id)
                .map(serde_json::to_value)
                .transpose()
                .map_err(|error| error.to_string())?
                .unwrap_or(Value::Null);
            let tools = connector.get("tools").cloned().unwrap_or_else(|| json!([]));
            let tool_count = tools.as_array().map_or(0, Vec::len);
            Ok(json!({
                "id": id,
                "name": connector_name,
                "kind": "HTTP",
                "toolCount": tool_count,
                "tools": tools,
                "connector": connector,
            }))
        }
        "connector.list" => {
            only_keys(map, &["utcOffsetMinutes"])?;
            let offset = optional_i64(map, "utcOffsetMinutes")?.map(|value| value.clamp(-840, 840));
            let overview = crate::connectors::overview_for_state(catalog, offset)?;
            connector_overview_value(&overview)
        }
        "connector.save" => {
            only_keys(map, &["id", "kind", "name", "config"])?;
            let id = optional_text(map, "id", 128)?.filter(|value| !value.is_empty());
            let kind = required_text(map, "kind", 32)?;
            let descriptor = connector::descriptor(&kind)
                .ok_or_else(|| format!("unsupported connector kind: {kind}"))?;
            let name = required_text(map, "name", 120)?;
            let config_max = if descriptor.id == "HTTP" { 17_000 } else { 4_096 };
            let config = string_object(map, "config", 64, config_max)?;
            for key in config.keys() {
                if !descriptor.fields.iter().any(|field| field.key == key.as_str()) {
                    return Err(format!("unknown connector config field: {key}"));
                }
            }
            let (id, overview) = crate::connectors::save_for_state(
                catalog,
                crate::connectors::ConnectorDraft {
                    id,
                    kind,
                    name,
                    config,
                },
            )?;
            let connector = overview
                .connectors
                .iter()
                .find(|row| row.id == id)
                .map(serde_json::to_value)
                .transpose()
                .map_err(|error| error.to_string())?
                .unwrap_or(Value::Null);
            Ok(json!({ "id": id, "connector": connector }))
        }
        "connector.toggle" => {
            only_keys(map, &["id", "enabled"])?;
            let id = required_text(map, "id", 128)?;
            let enabled = required_bool(map, "enabled")?;
            let overview = crate::connectors::toggle_for_state(catalog, &id, enabled)?;
            let connector = overview
                .connectors
                .iter()
                .find(|row| row.id == id)
                .map(serde_json::to_value)
                .transpose()
                .map_err(|error| error.to_string())?
                .unwrap_or(Value::Null);
            Ok(json!({ "id": id, "enabled": enabled, "connector": connector }))
        }
        "connector.probe" => {
            only_keys(map, &["id"])?;
            let id = required_text(map, "id", 128)?;
            let outcome = crate::connectors::probe_for_state(catalog, &id)?;
            Ok(json!({
                "ok": outcome.ok,
                "id": id,
                "state": if outcome.ok { "connected" } else { "failed" },
                "message": outcome.message,
                "steps": outcome.steps,
                "error": if outcome.ok { Value::Null } else { json!(outcome.message.clone()) },
            }))
        }
        "connector.delete" => {
            only_keys(map, &["id"])?;
            let id = required_text(map, "id", 128)?;
            let overview = crate::connectors::delete_for_state(catalog, &id)?;
            Ok(json!({
                "id": id,
                "deleted": true,
                "connectors": overview.connectors,
            }))
        }
        "connector.call" => {
            only_keys(map, &["connector", "tool", "params"])?;
            let connector_id = required_text(map, "connector", 128)?;
            let tool = required_text(map, "tool", 128)?;
            let params = match map.get("params") {
                None | Some(Value::Null) => json!({}),
                Some(Value::Object(_)) => map.get("params").cloned().unwrap_or(json!({})),
                Some(_) => return Err("params must be an object".into()),
            };
            let secret_values = connector_secret_values(catalog, &connector_id);
            let result = crate::connectors::call_tool_in(catalog, &connector_id, &tool, &params);
            let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(false);
            if !ok {
                let error = result
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("connector call failed");
                return Err(error.to_string());
            }
            let value = result.get("value").cloned().unwrap_or(Value::Null);
            let clean = scrub_strings(&value, &secret_values);
            let write = crate::connectors::call_tool_write_flag(catalog, &connector_id, &tool);
            Ok(json!({
                "connector": connector_id,
                "tool": tool,
                "write": write,
                "result": clean,
            }))
        }
        other => Err(format!("unknown connector action: {other}")),
    }
}

fn connector_secret_values(catalog: &CatalogState, id: &str) -> Vec<String> {
    let Ok(row) = catalog.with_service(|service| {
        service.store().connector(id).map_err(|error| error.to_wire())
    }) else {
        return Vec::new();
    };
    let Some(row) = row else {
        return Vec::new();
    };
    let Some(kind) = connector::descriptor(&row.kind) else {
        return Vec::new();
    };
    kind.fields
        .iter()
        .filter(|field| field.secret)
        .filter_map(|field| row.config.get(field.key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| value.len() >= 4)
        .map(str::to_string)
        .collect()
}

fn scrub_strings(value: &Value, secrets: &[String]) -> Value {
    redact_value_with_secrets(value, secrets, 0)
}

// ───────────────────────── Bots ─────────────────────────

fn bot_view(agent: &AgentRecord) -> Value {
    json!({
        "id": agent.id,
        "name": agent.name,
        "avatar": agent.avatar,
        "slug": agent.slug,
        "description": agent.description,
        "runtimeId": agent.runtime_id,
        "modelId": agent.model_id,
        "isDefault": agent.is_default,
        "thinking": agent.thinking,
        "contextWindow": agent.context_window,
        "memory": agent.memory,
        "autoCompact": agent.auto_compact,
        "systemPrompt": agent.system_prompt,
        "tools": agent.tools,
        "skills": agent.skills,
        "permission": agent.permission,
        "writableDirs": agent.writable_dirs,
        "commandAllowlist": agent.command_allowlist,
        "network": agent.network,
        "confirmDangerous": agent.confirm_dangerous,
        "groupKind": agent.group_kind,
        "delegatedFrom": agent.delegated_from,
        "delegationPolicy": agent.delegation_policy,
        "concurrency": agent.concurrency,
        "enabled": agent.enabled,
        "updatedAt": agent.updated_at,
    })
}

fn catalog_agents(catalog: &CatalogState) -> Result<Vec<AgentRecord>, String> {
    catalog.with_service(|service| {
        service
            .snapshot()
            .map(|snapshot| snapshot.agents)
            .map_err(|error| error.to_wire())
    })
}

fn bot_action(host: &ActionHost<'_>, action: &str, map: &Map<String, Value>) -> Result<Value, String> {
    let catalog = host.catalog()?;
    match action {
        "bot.list" => {
            only_keys(map, &["query", "limit"])?;
            let query = optional_text(map, "query", 120)?
                .unwrap_or_default()
                .to_lowercase();
            let limit = optional_u64(map, "limit")?.unwrap_or(50).clamp(1, 50) as usize;
            let agents = catalog_agents(catalog)?;
            let bots: Vec<Value> = agents
                .iter()
                .filter(|agent| {
                    query.is_empty()
                        || agent.name.to_lowercase().contains(&query)
                        || agent.id.to_lowercase().contains(&query)
                        || agent.slug.to_lowercase().contains(&query)
                        || agent.description.to_lowercase().contains(&query)
                })
                .take(limit)
                .map(bot_view)
                .collect();
            Ok(json!({ "bots": bots, "count": bots.len() }))
        }
        "bot.get" => {
            only_keys(map, &["id"])?;
            let id = required_text(map, "id", 128)?;
            let agents = catalog_agents(catalog)?;
            let mut matches: Vec<&AgentRecord> = agents
                .iter()
                .filter(|agent| {
                    agent.id.eq_ignore_ascii_case(&id)
                        || agent.slug.eq_ignore_ascii_case(&id)
                        || agent.name.eq_ignore_ascii_case(&id)
                })
                .collect();
            match matches.len() {
                1 => Ok(json!({ "bot": bot_view(matches.remove(0)) })),
                0 => Err(format!("no bot matches {id}")),
                _ => Err(format!("bot selector {id} is ambiguous; use the id")),
            }
        }
        "bot.save" => bot_save(host, catalog, map),
        "bot.delete" => {
            only_keys(map, &["id"])?;
            let id = required_text(map, "id", 128)?;
            let snapshot = catalog.with_service(|service| {
                service.delete_agent(&id).map_err(|error| error.to_wire())?;
                service.snapshot().map_err(|error| error.to_wire())
            })?;
            if host.app.is_some() {
                let _ = crate::subagents::sync_agents(&snapshot.agents);
            }
            Ok(json!({ "id": id, "deleted": true, "bots": snapshot.agents.iter().map(bot_view).collect::<Vec<_>>() }))
        }
        other => Err(format!("unknown bot action: {other}")),
    }
}

fn bot_save(
    host: &ActionHost<'_>,
    catalog: &CatalogState,
    map: &Map<String, Value>,
) -> Result<Value, String> {
    only_keys(
        map,
        &[
            "id",
            "name",
            "avatar",
            "slug",
            "description",
            "runtimeId",
            "modelId",
            "thinking",
            "contextWindow",
            "memory",
            "autoCompact",
            "systemPrompt",
            "tools",
            "skills",
            "permission",
            "writableDirs",
            "commandAllowlist",
            "network",
            "confirmDangerous",
            "groupKind",
            "delegatedFrom",
            "delegationPolicy",
            "concurrency",
            "enabled",
        ],
    )?;
    let id = optional_text(map, "id", 128)?.filter(|value| !value.is_empty());
    let existing = match &id {
        Some(id) => catalog.with_service(|service| {
            service
                .store()
                .agent(id)
                .map_err(|error| error.to_wire())
        })?,
        None => None,
    };
    let base = existing.unwrap_or_else(AgentRecord::default_persona);
    let mut draft = AgentDraft {
        id: id.or_else(|| Some(base.id.clone()).filter(|value| !value.is_empty())),
        name: base.name.clone(),
        avatar: base.avatar.clone(),
        slug: base.slug.clone(),
        description: base.description.clone(),
        runtime_id: base.runtime_id.clone(),
        model_id: base.model_id.clone(),
        thinking: base.thinking.clone(),
        context_window: base.context_window.clone(),
        memory: base.memory,
        auto_compact: base.auto_compact,
        system_prompt: base.system_prompt.clone(),
        tools: base.tools.clone(),
        skills: base.skills.clone(),
        permission: base.permission.clone(),
        writable_dirs: base.writable_dirs.clone(),
        command_allowlist: base.command_allowlist.clone(),
        network: base.network,
        confirm_dangerous: base.confirm_dangerous,
        group_kind: base.group_kind.clone(),
        delegated_from: base.delegated_from.clone(),
        delegation_policy: base.delegation_policy.clone(),
        concurrency: base.concurrency,
        enabled: base.enabled,
    };
    if let Some(value) = optional_text(map, "name", 80)? {
        draft.name = value;
    }
    if let Some(value) = optional_text(map, "avatar", 32)? {
        draft.avatar = value;
    }
    if let Some(value) = optional_text(map, "slug", 64)? {
        draft.slug = value;
    }
    if let Some(value) = optional_text(map, "description", 1_000)? {
        draft.description = value;
    }
    if let Some(value) = optional_text(map, "runtimeId", 64)? {
        draft.runtime_id = value;
    }
    if let Some(value) = optional_text(map, "modelId", 200)? {
        draft.model_id = value;
    }
    if let Some(value) = optional_text(map, "thinking", 24)? {
        if !matches!(
            value.as_str(),
            "" | "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
        ) {
            return Err("thinking is not a supported level".into());
        }
        draft.thinking = value;
    }
    if let Some(value) = optional_text(map, "contextWindow", 16)? {
        if !matches!(value.as_str(), "" | "200K" | "400K" | "1M") {
            return Err("contextWindow must be 200K, 400K or 1M".into());
        }
        draft.context_window = value;
    }
    if let Some(value) = optional_bool(map, "memory")? {
        draft.memory = value;
    }
    if let Some(value) = optional_bool(map, "autoCompact")? {
        draft.auto_compact = value;
    }
    if let Some(value) = optional_text(map, "systemPrompt", 12_000)? {
        draft.system_prompt = value;
    }
    if map.contains_key("tools") {
        draft.tools = string_array(map, "tools", 64, 64)?;
    }
    if map.contains_key("skills") {
        draft.skills = string_array(map, "skills", 64, 80)?;
    }
    if let Some(value) = optional_text(map, "permission", 24)? {
        if !anvil_catalog::model::PERMISSION_MODES.contains(&value.as_str()) {
            return Err("permission must be readonly, medium, high or full".into());
        }
        draft.permission = value;
    }
    if let Some(value) = optional_text(map, "writableDirs", 2_000)? {
        draft.writable_dirs = value;
    }
    if let Some(value) = optional_text(map, "commandAllowlist", 2_000)? {
        draft.command_allowlist = value;
    }
    if let Some(value) = optional_bool(map, "network")? {
        draft.network = value;
    }
    if let Some(value) = optional_bool(map, "confirmDangerous")? {
        draft.confirm_dangerous = value;
    }
    if let Some(value) = optional_text(map, "groupKind", 16)? {
        if !anvil_catalog::model::AGENT_GROUPS.contains(&value.as_str()) {
            return Err("groupKind must be main or sub".into());
        }
        draft.group_kind = value;
    }
    if let Some(value) = optional_text(map, "delegatedFrom", 128)? {
        draft.delegated_from = value;
    }
    if let Some(value) = optional_text(map, "delegationPolicy", 16)? {
        if !anvil_catalog::model::DELEGATION_POLICIES.contains(&value.as_str()) {
            return Err("delegationPolicy must be auto, explicit or never".into());
        }
        draft.delegation_policy = value;
    }
    if let Some(value) = optional_u64(map, "concurrency")? {
        if !(1..=16).contains(&value) {
            return Err("concurrency must be 1..=16".into());
        }
        draft.concurrency = value as u32;
    }
    if let Some(value) = optional_bool(map, "enabled")? {
        draft.enabled = value;
    }
    if draft.name.trim().is_empty() {
        return Err("name is required".into());
    }
    if draft.runtime_id.trim().is_empty() || draft.model_id.trim().is_empty() {
        return Err("runtimeId and modelId are required".into());
    }
    let (saved_agent, snapshot) = catalog.with_service(|service| {
        let saved = service
            .save_agent(&draft)
            .map_err(|error| error.to_wire())?;
        let snapshot = service.snapshot().map_err(|error| error.to_wire())?;
        Ok((saved, snapshot))
    })?;
    if host.app.is_some() {
        let _ = crate::subagents::sync_agents(&snapshot.agents);
    }
    Ok(json!({
        "id": saved_agent.id,
        "bot": bot_view(&saved_agent),
    }))
}

// ───────────────────────── Skills ─────────────────────────

fn skill_action(host: &ActionHost<'_>, action: &str, map: &Map<String, Value>) -> Result<Value, String> {
    match action {
        "skill.list" => {
            only_keys(map, &[])?;
            let catalog = host.catalog()?;
            let skills = catalog.with_service(|service| {
                service.store().skills().map_err(|error| error.to_wire())
            })?;
            Ok(json!({
                "skills": serde_json::to_value(skills).map_err(|error| error.to_string())?,
            }))
        }
        "skill.detail" => {
            only_keys(map, &["path"])?;
            let path = required_text(map, "path", 1_024)?;
            let detail = crate::skills::detail_for_path(&path)?;
            Ok(json!({
                "skill": serde_json::to_value(detail).map_err(|error| error.to_string())?,
            }))
        }
        "skill.create" => {
            only_keys(map, &["name", "description", "body"])?;
            let catalog = host.catalog()?;
            let name = required_text(map, "name", 80)?;
            let description = optional_text(map, "description", 300)?.unwrap_or_default();
            let body = optional_text(map, "body", 12_000)?.unwrap_or_default();
            let path = crate::skills::create_for_state(catalog, &name, &description, &body)?;
            Ok(json!({ "path": path, "created": true }))
        }
        "skill.save_file" => {
            only_keys(map, &["path", "file", "content"])?;
            let catalog = host.catalog()?;
            let path = required_text(map, "path", 1_024)?;
            let file = required_text(map, "file", 256)?;
            let content = map
                .get("content")
                .and_then(Value::as_str)
                .ok_or_else(|| "content is required and must be a string".to_string())?;
            if content.chars().count() > 12_000 {
                return Err("content exceeds 12000 characters".into());
            }
            crate::skills::save_file_for_state(catalog, &path, &file, content)?;
            Ok(json!({ "path": path, "file": file, "saved": true }))
        }
        "skill.import" => {
            only_keys(map, &["path"])?;
            let catalog = host.catalog()?;
            let raw = required_text(map, "path", 1_024)?;
            let path = validate_path_text(&raw, "path")?;
            let target = crate::skills::import_for_state(catalog, &path)?;
            Ok(json!({ "path": target, "imported": true }))
        }
        "skill.remove" => {
            only_keys(map, &["path"])?;
            let catalog = host.catalog()?;
            let raw = required_text(map, "path", 1_024)?;
            let path = validate_path_text(&raw, "path")?;
            crate::skills::remove_for_state(catalog, &path)?;
            Ok(json!({ "path": path, "removed": true }))
        }
        other => Err(format!("unknown skill action: {other}")),
    }
}

// ───────────────────────── Schedules ─────────────────────────

fn schedule_draft_from_map(
    host: &ActionHost<'_>,
    map: &Map<String, Value>,
) -> Result<ScheduleDraft, String> {
    let id = optional_text(map, "id", 128)?.filter(|value| !value.is_empty());
    let name = required_text(map, "name", 200)?;
    let cron = required_text(map, "cron", 128)?;
    let prompt = required_text(map, "prompt", 8_000)?;
    let mut agent_id = optional_text(map, "agentId", 128)?.unwrap_or_default();
    if agent_id.is_empty()
        && let Some(agent) = optional_text(map, "agent", 120)?.filter(|value| !value.is_empty())
    {
        let catalog = host.catalog()?;
        let agents = catalog_agents(catalog)?;
        let found = agents.iter().find(|row| {
            row.name.eq_ignore_ascii_case(&agent)
                || row.slug.eq_ignore_ascii_case(&agent)
                || row.id.eq_ignore_ascii_case(&agent)
        });
        agent_id = found
            .map(|row| row.id.clone())
            .ok_or_else(|| format!("no bot matches {agent}"))?;
    }
    if agent_id.is_empty() {
        return Err("agentId (or agent name) is required".into());
    }
    let permission = optional_text(map, "permission", 24)?.unwrap_or_default();
    if !permission.is_empty() && !matches!(permission.as_str(), "readonly" | "medium" | "high" | "full") {
        return Err("permission must be readonly, medium, high or full".into());
    }
    Ok(ScheduleDraft {
        id,
        name,
        cron,
        time_zone: optional_text(map, "timeZone", 64)?.unwrap_or_default(),
        utc_offset_minutes: optional_i64(map, "utcOffsetMinutes")?
            .unwrap_or(0)
            .clamp(-840, 840),
        agent_id,
        prompt,
        permission,
        output_target: optional_text(map, "outputTarget", 32)?.unwrap_or_default(),
        channel_id: optional_text(map, "channelId", 128)?.unwrap_or_default(),
        channel_peer_key: optional_text(map, "channelPeerKey", 256)?.unwrap_or_default(),
        notify_channel_id: optional_text(map, "notifyChannelId", 128)?.unwrap_or_default(),
        notify_channel_peer_key: optional_text(map, "notifyChannelPeerKey", 256)?
            .unwrap_or_default(),
        enabled: optional_bool(map, "enabled")?.unwrap_or(true),
    })
}

fn schedule_action(host: &ActionHost<'_>, action: &str, map: &Map<String, Value>) -> Result<Value, String> {
    let session = host.session()?;
    match action {
        "schedule.overview" => {
            only_keys(map, &["utcOffsetMinutes"])?;
            let view = crate::schedules::overview_for_state(session, optional_i64(map, "utcOffsetMinutes")?)?;
            serde_json::to_value(view).map_err(|error| error.to_string())
        }
        "schedule.list" => {
            only_keys(map, &[])?;
            let rows = session.with_reader(|store| {
                schedule::list(store.raw()).map_err(|error| error.to_wire().to_string())
            })?;
            Ok(json!({
                "schedules": serde_json::to_value(rows).map_err(|error| error.to_string())?,
            }))
        }
        "schedule.calendar" => {
            only_keys(map, &["month", "day", "utcOffsetMinutes"])?;
            let month = required_text(map, "month", 16)?;
            let day = optional_text(map, "day", 16)?.filter(|value| !value.is_empty());
            let calendar = crate::schedules::calendar_for_state(
                session,
                &month,
                day.as_deref(),
                optional_i64(map, "utcOffsetMinutes")?,
            )?;
            serde_json::to_value(calendar).map_err(|error| error.to_string())
        }
        "schedule.save" => {
            only_keys(
                map,
                &[
                    "id",
                    "name",
                    "cron",
                    "timeZone",
                    "utcOffsetMinutes",
                    "agentId",
                    "agent",
                    "prompt",
                    "permission",
                    "outputTarget",
                    "channelId",
                    "channelPeerKey",
                    "notifyChannelId",
                    "notifyChannelPeerKey",
                    "enabled",
                ],
            )?;
            let catalog = host.catalog()?;
            // Ensure the default agent row exists before resolve_target opens
            // the catalog directly (a fresh profile has no snapshot yet).
            let _ = catalog_agents(catalog)?;
            let draft = schedule_draft_from_map(host, map)?;
            let record = crate::schedules::save_for_state(session, catalog, draft)?;
            if let Some(app) = host.app {
                let _ = app.emit(crate::schedules::CHANGED_EVENT, json!({ "scheduleId": record.id }));
            }
            Ok(json!({
                "schedule": serde_json::to_value(record).map_err(|error| error.to_string())?,
            }))
        }
        "schedule.toggle" => {
            only_keys(map, &["id", "enabled"])?;
            let id = required_text(map, "id", 128)?;
            let enabled = required_bool(map, "enabled")?;
            let record = session.with_reader(|store| {
                schedule::set_enabled(store.raw(), &id, enabled)
                    .map_err(|error| error.to_wire().to_string())
            })?;
            if let Some(app) = host.app {
                let _ = app.emit(crate::schedules::CHANGED_EVENT, json!({ "scheduleId": id }));
            }
            Ok(json!({
                "schedule": serde_json::to_value(record).map_err(|error| error.to_string())?,
            }))
        }
        "schedule.delete" => {
            only_keys(map, &["id"])?;
            let id = required_text(map, "id", 128)?;
            session.with_reader(|store| {
                schedule::remove(store.raw(), &id).map_err(|error| error.to_wire().to_string())
            })?;
            if let Some(app) = host.app {
                let _ = app.emit(crate::schedules::CHANGED_EVENT, json!({ "scheduleId": id }));
            }
            Ok(json!({ "id": id, "deleted": true }))
        }
        "schedule.run_now" => {
            only_keys(map, &["id"])?;
            let app = host.app()?;
            let id = required_text(map, "id", 128)?;
            let report = crate::schedules::run_now_for_app(app, &id)?;
            Ok(json!({
                "report": serde_json::to_value(report).map_err(|error| error.to_string())?,
            }))
        }
        other => Err(format!("unknown schedule action: {other}")),
    }
}

// ───────────────────────── Channels ─────────────────────────

fn channel_view_in(
    overview: &crate::channels::commands::ChannelOverview,
    id: &str,
) -> Value {
    overview
        .channels
        .iter()
        .find(|row| row.id == id)
        .and_then(|row| serde_json::to_value(row).ok())
        .unwrap_or(Value::Null)
}

fn channel_action(host: &ActionHost<'_>, action: &str, map: &Map<String, Value>) -> Result<Value, String> {
    let catalog = host.catalog()?;
    match action {
        "channel.overview" => {
            only_keys(map, &[])?;
            let overview = crate::channels::commands::load_overview(catalog)?;
            serde_json::to_value(overview).map_err(|error| error.to_string())
        }
        "channel.list" => {
            only_keys(map, &[])?;
            let overview = crate::channels::commands::load_overview(catalog)?;
            let count = overview.channels.len();
            Ok(json!({
                "channels": serde_json::to_value(overview.channels).map_err(|error| error.to_string())?,
                "count": count,
            }))
        }
        "channel.save" => {
            only_keys(
                map,
                &["id", "kind", "name", "agentId", "enabled", "config"],
            )?;
            let id = optional_text(map, "id", 128)?.filter(|value| !value.is_empty());
            let kind = required_text(map, "kind", 32)?;
            let descriptor = channel::descriptor(&kind)
                .ok_or_else(|| format!("unsupported channel kind: {kind}"))?;
            let name = required_text(map, "name", 120)?;
            let agent_id = required_text(map, "agentId", 128)?;
            let config = string_object(map, "config", 64, 4_096)?;
            for key in config.keys() {
                if !descriptor.fields.iter().any(|field| field.key == key.as_str()) {
                    return Err(format!("unknown channel config field: {key}"));
                }
            }
            let existing_enabled = match &id {
                Some(id) => catalog.with_service(|service| {
                    service
                        .store()
                        .channel(id)
                        .map(|row| row.map(|row| row.enabled))
                        .map_err(|error| error.to_wire())
                })?,
                None => None,
            };
            let enabled = optional_bool(map, "enabled")?.unwrap_or_else(|| existing_enabled.unwrap_or(true));
            let (id, enabled, overview) = crate::channels::commands::save_for_state(
                catalog,
                crate::channels::commands::ChannelDraft {
                    id,
                    kind,
                    name,
                    agent_id,
                    enabled,
                    config,
                },
            )?;
            if let Some(app) = host.app {
                if enabled {
                    crate::channels::runtime::reload(app, &id);
                } else {
                    crate::channels::runtime::stop_channel(app, &id);
                }
            }
            Ok(json!({
                "id": id,
                "enabled": enabled,
                "channel": channel_view_in(&overview, &id),
            }))
        }
        "channel.toggle" => {
            only_keys(map, &["id", "enabled"])?;
            let id = required_text(map, "id", 128)?;
            let enabled = required_bool(map, "enabled")?;
            let overview = crate::channels::commands::toggle_for_state(catalog, &id, enabled)?;
            if let Some(app) = host.app {
                if enabled {
                    crate::channels::runtime::reload(app, &id);
                } else {
                    crate::channels::runtime::stop_channel(app, &id);
                }
            }
            Ok(json!({
                "id": id,
                "enabled": enabled,
                "channel": channel_view_in(&overview, &id),
            }))
        }
        "channel.restart" => {
            only_keys(map, &["id"])?;
            let id = required_text(map, "id", 128)?;
            let app = host.app()?;
            let overview = crate::channels::commands::load_overview(catalog)?;
            if !overview.channels.iter().any(|row| row.id == id) {
                return Err(format!("没有这个渠道：{id}"));
            }
            crate::channels::runtime::reload(app, &id);
            Ok(json!({
                "id": id,
                "restarted": true,
                "channel": channel_view_in(&overview, &id),
            }))
        }
        "channel.delete" => {
            only_keys(map, &["id"])?;
            let id = required_text(map, "id", 128)?;
            if let Some(app) = host.app {
                crate::channels::runtime::stop_channel(app, &id);
            }
            let overview = crate::channels::commands::delete_for_state(catalog, &id)?;
            Ok(json!({
                "id": id,
                "deleted": true,
                "channels": serde_json::to_value(overview.channels).map_err(|error| error.to_string())?,
            }))
        }
        "channel.peers" => {
            only_keys(map, &["id"])?;
            let id = required_text(map, "id", 128)?;
            let peers = crate::channels::commands::peers_for_state(catalog, &id)?;
            Ok(json!({
                "id": id,
                "peers": serde_json::to_value(peers).map_err(|error| error.to_string())?,
            }))
        }
        "channel.send" => {
            only_keys(map, &["channel", "peer", "text", "paths"])?;
            let app = host.app()?;
            let channel = required_text(map, "channel", 128)?;
            let peer = required_text(map, "peer", 200)?;
            let text = required_text(map, "text", 8_000)?;
            let raw_paths = string_array(map, "paths", 20, 1_024)?;
            let mut paths = Vec::with_capacity(raw_paths.len());
            for raw in raw_paths {
                paths.push(validate_path_text(&raw, "paths")?);
            }
            let sent = crate::channels::push::push_text(app, &channel, &peer, &text, &paths)?;
            Ok(json!({
                "channel": channel,
                "peer": peer,
                "sent": sent,
            }))
        }
        other => Err(format!("unknown channel action: {other}")),
    }
}

// ───────────────────────── Meetings ─────────────────────────

fn meeting_action(host: &ActionHost<'_>, action: &str, map: &Map<String, Value>) -> Result<Value, String> {
    let service = host.meetings()?;
    match action {
        "meeting.capabilities" => {
            only_keys(map, &[])?;
            Ok(json!({
                "capabilities": serde_json::to_value(service.capabilities()).map_err(|error| error.to_string())?,
            }))
        }
        "meeting.list" => {
            only_keys(map, &["limit", "offset"])?;
            let limit = optional_i64(map, "limit")?.unwrap_or(50).clamp(1, 200);
            let offset = optional_i64(map, "offset")?.unwrap_or(0).max(0);
            let page = service
                .list(limit, offset)
                .map_err(|error| format!("meeting {}: {}", error.code(), error))?;
            serde_json::to_value(page).map_err(|error| error.to_string())
        }
        "meeting.detail" => {
            only_keys(map, &["meetingId"])?;
            let id = required_text(map, "meetingId", 128)?;
            let detail = service
                .detail(&id)
                .map_err(|error| format!("meeting {}: {}", error.code(), error))?;
            Ok(json!({
                "detail": serde_json::to_value(detail).map_err(|error| error.to_string())?,
            }))
        }
        "meeting.start" => {
            only_keys(map, &["mode", "inputDevice", "outputDevice", "title"])?;
            let mode = optional_text(map, "mode", 16)?.unwrap_or_default();
            if !matches!(mode.as_str(), "" | "dual" | "mic") {
                return Err("mode must be dual or mic".into());
            }
            let request = StartRequest {
                mode,
                input_device: optional_text(map, "inputDevice", 200)?.unwrap_or_default(),
                output_device: optional_text(map, "outputDevice", 200)?.unwrap_or_default(),
                title: optional_text(map, "title", 200)?.unwrap_or_default(),
            };
            let snapshot = service
                .start(&request)
                .map_err(|error| format!("meeting {}: {}", error.code(), error))?;
            Ok(json!({
                "snapshot": serde_json::to_value(snapshot).map_err(|error| error.to_string())?,
            }))
        }
        "meeting.pause" | "meeting.resume" => {
            only_keys(map, &["recordingId"])?;
            let id = required_text(map, "recordingId", 128)?;
            let snapshot = service
                .set_paused(&id, action == "meeting.pause")
                .map_err(|error| format!("meeting {}: {}", error.code(), error))?;
            Ok(json!({
                "recordingId": id,
                "snapshot": serde_json::to_value(snapshot).map_err(|error| error.to_string())?,
            }))
        }
        "meeting.stop" => {
            only_keys(map, &["recordingId"])?;
            let id = required_text(map, "recordingId", 128)?;
            let meeting = service
                .stop(&id)
                .map_err(|error| format!("meeting {}: {}", error.code(), error))?;
            Ok(json!({
                "meeting": serde_json::to_value(meeting).map_err(|error| error.to_string())?,
            }))
        }
        "meeting.rename" => {
            only_keys(map, &["meetingId", "title"])?;
            let id = required_text(map, "meetingId", 128)?;
            let title = required_text(map, "title", 200)?;
            let meeting = service
                .rename(&id, &title)
                .map_err(|error| format!("meeting {}: {}", error.code(), error))?;
            Ok(json!({
                "meeting": serde_json::to_value(meeting).map_err(|error| error.to_string())?,
            }))
        }
        "meeting.delete" => {
            only_keys(map, &["meetingId"])?;
            let id = required_text(map, "meetingId", 128)?;
            service
                .delete(&id)
                .map_err(|error| format!("meeting {}: {}", error.code(), error))?;
            Ok(json!({ "meetingId": id, "deleted": true }))
        }
        other => Err(format!("unknown meeting action: {other}")),
    }
}

// ───────────────────────── Memory ─────────────────────────

fn memory_action(host: &ActionHost<'_>, action: &str, map: &Map<String, Value>) -> Result<Value, String> {
    let session = host.session()?;
    match action {
        "memory.overview" => {
            only_keys(map, &["query"])?;
            let query = optional_text(map, "query", 500)?.filter(|value| !value.is_empty());
            let overview = crate::memory::overview_state(session, query.as_deref())?;
            Ok(json!({
                "settings": overview.settings,
                "user": overview.user,
                "sessionMemories": overview.session,
                "counts": overview.counts,
            }))
        }
        "memory.search" => {
            only_keys(map, &["query", "limit"])?;
            let query = required_text(map, "query", 500)?;
            let limit = optional_u64(map, "limit")?.unwrap_or(20).clamp(1, 50) as usize;
            let overview = crate::memory::overview_state(session, Some(&query))?;
            let user: Vec<_> = overview
                .user
                .into_iter()
                .filter(|row| row.enabled)
                .take(limit)
                .collect();
            let session_rows: Vec<_> = overview.session.into_iter().take(limit).collect();
            Ok(json!({
                "query": query,
                "inject": overview.settings.inject,
                "user": user,
                "sessionMemories": session_rows,
                "count": user.len(),
            }))
        }
        "memory.save" => {
            only_keys(map, &["text", "kind", "pinned", "scope", "agent", "sessionId"])?;
            let text = required_text(map, "text", 1_000)?;
            let scope = optional_text(map, "scope", 16)?.unwrap_or_else(|| "user".into());
            if !matches!(scope.as_str(), "user" | "session") {
                return Err("scope must be user or session".into());
            }
            let draft = MemoryDraft {
                scope,
                session_id: optional_text(map, "sessionId", 128)?.unwrap_or_default(),
                agent_id: optional_text(map, "agent", 128)?.unwrap_or_default(),
                kind: optional_text(map, "kind", 32)?.unwrap_or_else(|| "fact".into()),
                text,
                source: "agent".into(),
                pinned: optional_bool(map, "pinned")?.unwrap_or(false),
            };
            let at = anvil_session::clock::now_rfc3339();
            let memory = session.with_writer(|service| {
                service
                    .store_mut()
                    .add_memory(&draft, &at)
                    .map_err(|error| error.to_wire().to_string())
            })?;
            Ok(json!({ "memory": memory }))
        }
        "memory.update" => {
            only_keys(map, &["id", "text", "kind", "pinned", "enabled"])?;
            let id = required_text(map, "id", 128)?;
            if map.len() == 1 {
                return Err("at least one field to update is required".into());
            }
            let patch = MemoryPatch {
                text: optional_text(map, "text", 1_000)?,
                kind: optional_text(map, "kind", 32)?,
                pinned: optional_bool(map, "pinned")?,
                enabled: optional_bool(map, "enabled")?,
            };
            let at = anvil_session::clock::now_rfc3339();
            let memory = session.with_writer(|service| {
                service
                    .store_mut()
                    .update_memory(&id, &patch, &at)
                    .map_err(|error| error.to_wire().to_string())
            })?;
            Ok(json!({ "memory": memory }))
        }
        "memory.delete" => {
            only_keys(map, &["id"])?;
            let id = required_text(map, "id", 128)?;
            session.with_writer(|service| {
                service
                    .store_mut()
                    .delete_memory(&id)
                    .map_err(|error| error.to_wire().to_string())
            })?;
            Ok(json!({ "id": id, "deleted": true }))
        }
        "memory.switches" => {
            only_keys(map, &["inject", "recordSessions"])?;
            let inject = optional_bool(map, "inject")?;
            let record_sessions = optional_bool(map, "recordSessions")?;
            if inject.is_none() && record_sessions.is_none() {
                return Err("inject or recordSessions is required".into());
            }
            let settings = session.with_writer(|service| {
                service
                    .store_mut()
                    .set_memory_settings(inject, record_sessions)
                    .map_err(|error| error.to_wire().to_string())
            })?;
            Ok(json!({ "settings": settings }))
        }
        other => Err(format!("unknown memory action: {other}")),
    }
}

// ───────────────────────── Library ─────────────────────────

fn library_action(host: &ActionHost<'_>, action: &str, map: &Map<String, Value>) -> Result<Value, String> {
    let session = host.session()?;
    match action {
        "library.overview" => {
            only_keys(map, &[])?;
            let view = crate::library::overview_for_state(session)?;
            let total_assets = view.assets.len();
            let assets: Vec<_> = view.assets.into_iter().take(200).collect();
            Ok(json!({
                "assets": serde_json::to_value(assets).map_err(|error| error.to_string())?,
                "totalAssets": total_assets,
                "stats": view.stats,
                "root": view.root,
            }))
        }
        "library.import" => {
            only_keys(map, &["paths"])?;
            let raw = string_array(map, "paths", 50, 1_024)?;
            if raw.is_empty() {
                return Err("paths must contain at least one path".into());
            }
            let mut paths = Vec::with_capacity(raw.len());
            for path in raw {
                paths.push(validate_path_text(&path, "paths")?);
            }
            let report = crate::library::import_for_state(session, paths)?;
            serde_json::to_value(report).map_err(|error| error.to_string())
        }
        "library.export" => {
            only_keys(map, &["paths"])?;
            let raw = string_array(map, "paths", 50, 1_024)?;
            if raw.is_empty() {
                return Err("paths must contain at least one path".into());
            }
            let mut paths = Vec::with_capacity(raw.len());
            for path in raw {
                paths.push(validate_path_text(&path, "paths")?);
            }
            let directory = crate::library::export_for_state(session, paths)?;
            Ok(json!({ "directory": directory, "exported": true }))
        }
        other => Err(format!("unknown library action: {other}")),
    }
}

// ───────────────────────── Sessions ─────────────────────────

fn session_action(host: &ActionHost<'_>, action: &str, map: &Map<String, Value>) -> Result<Value, String> {
    let session = host.session()?;
    match action {
        "session.list" | "session.search" => {
            let allowed: &[&str] = if action == "session.search" {
                &["query", "search", "limit", "includeArchived"]
            } else {
                &[
                    "runtimeId",
                    "projectPath",
                    "includeArchived",
                    "search",
                    "limit",
                    "cursor",
                ]
            };
            only_keys(map, allowed)?;
            let search = optional_text(map, "search", 200)?
                .or(optional_text(map, "query", 200)?)
                .filter(|value| !value.is_empty());
            let query = SessionQuery {
                runtime_id: optional_text(map, "runtimeId", 64)?.filter(|value| !value.is_empty()),
                project_path: optional_text(map, "projectPath", 1_024)?
                    .filter(|value| !value.is_empty()),
                include_archived: optional_bool(map, "includeArchived")?.unwrap_or(false),
                search,
                limit: optional_u64(map, "limit")?.map(|value| value.clamp(1, 200) as usize),
                cursor: optional_text(map, "cursor", 256)?.filter(|value| !value.is_empty()),
            };
            let page = session.with_reader(|store| {
                store
                    .sessions(&query)
                    .map_err(|error| error.to_wire().to_string())
            })?;
            serde_json::to_value(page).map_err(|error| error.to_string())
        }
        "session.detail" => {
            only_keys(map, &["sessionId"])?;
            let id = required_text(map, "sessionId", 128)?;
            let detail = session.with_reader(|store| {
                let session_row = store.session(&id).map_err(|error| error.to_wire().to_string())?;
                let messages = store.messages(&id).map_err(|error| error.to_wire().to_string())?;
                let runs = store.runs(&id).map_err(|error| error.to_wire().to_string())?;
                let total_messages = messages.len();
                let messages: Vec<_> = messages.into_iter().rev().take(200).rev().collect();
                let runs: Vec<_> = runs.into_iter().rev().take(100).rev().collect();
                Ok(anvil_session::SessionDetail {
                    session: session_row,
                    messages,
                    runs,
                })
                .map(|detail| (detail, total_messages))
            })?;
            let (detail, total_messages) = detail;
            Ok(json!({
                "detail": serde_json::to_value(detail).map_err(|error| error.to_string())?,
                "totalMessages": total_messages,
            }))
        }
        "session.rename" => {
            only_keys(map, &["sessionId", "title"])?;
            let id = required_text(map, "sessionId", 128)?;
            let title = required_text(map, "title", 200)?;
            session.with_writer(|service| {
                service
                    .rename(&id, &title)
                    .map_err(|error| error.to_wire().to_string())
            })?;
            Ok(json!({ "sessionId": id, "title": title, "renamed": true }))
        }
        "session.archive" => {
            only_keys(map, &["sessionId", "archived"])?;
            let id = required_text(map, "sessionId", 128)?;
            let archived = optional_bool(map, "archived")?.unwrap_or(true);
            session.with_writer(|service| {
                service
                    .set_archived(&id, archived)
                    .map_err(|error| error.to_wire().to_string())
            })?;
            Ok(json!({ "sessionId": id, "archived": archived }))
        }
        "session.pin" => {
            only_keys(map, &["sessionId", "pinned"])?;
            let id = required_text(map, "sessionId", 128)?;
            let pinned = optional_bool(map, "pinned")?.unwrap_or(true);
            session.with_writer(|service| {
                service
                    .set_pinned(&id, pinned)
                    .map_err(|error| error.to_wire().to_string())
            })?;
            Ok(json!({ "sessionId": id, "pinned": pinned }))
        }
        "session.delete" => {
            only_keys(map, &["sessionId"])?;
            let id = required_text(map, "sessionId", 128)?;
            session.with_writer(|service| {
                service
                    .delete(&id)
                    .map_err(|error| error.to_wire().to_string())
            })?;
            Ok(json!({ "sessionId": id, "deleted": true }))
        }
        "session.fork" => {
            only_keys(map, &["sessionId", "uptoSeq"])?;
            let id = required_text(map, "sessionId", 128)?;
            let upto = optional_i64(map, "uptoSeq")?;
            let summary = session.with_writer(|service| {
                service
                    .fork(&id, upto)
                    .map_err(|error| error.to_wire().to_string())
            })?;
            Ok(json!({
                "session": serde_json::to_value(summary).map_err(|error| error.to_string())?,
            }))
        }
        "session.compact" => {
            only_keys(map, &["sessionId", "keepLast", "instructions"])?;
            let id = required_text(map, "sessionId", 128)?;
            let keep_last = optional_u64(map, "keepLast")?.unwrap_or(6).clamp(0, 100) as usize;
            let instructions = optional_text(map, "instructions", 2_000)?.filter(|value| !value.is_empty());
            let report = session.with_writer(|service| {
                service
                    .compact(&id, keep_last, instructions.as_deref())
                    .map_err(|error| error.to_wire().to_string())
            })?;
            Ok(json!({
                "report": serde_json::to_value(report).map_err(|error| error.to_string())?,
            }))
        }
        "session.set_model" => {
            only_keys(map, &["sessionId", "model"])?;
            let id = required_text(map, "sessionId", 128)?;
            let model = required_text(map, "model", 200)?;
            let summary = session.with_writer(|service| {
                service
                    .set_model(&id, &model)
                    .map_err(|error| error.to_wire().to_string())
            })?;
            Ok(json!({
                "session": serde_json::to_value(summary).map_err(|error| error.to_string())?,
            }))
        }
        other => Err(format!("unknown session action: {other}")),
    }
}

#[cfg(test)]
mod tests;
