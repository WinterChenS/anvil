//! Action schemas, capability inventory and redaction helpers.
//!
//! The catalogue is what the main Bot is allowed to request. It deliberately
//! omits shell, generic invoke, arbitrary paths and webpage steps: browser work
//! belongs to the dedicated browser sub-agent, not this action surface.

use serde_json::{Map, Value, json};

/// One action the main Bot may request through `prepare`.
#[derive(Debug, Clone, Copy)]
pub(super) struct ActionDef {
    pub name: &'static str,
    pub description: &'static str,
    pub category: &'static str,
    /// `readonly` (read-only), `automatic` (silent, no approval card) or
    /// `approval` (explicit local-UI approval required).
    pub permission: &'static str,
    pub requires_approval: bool,
    pub allowed_keys: &'static [&'static str],
}

pub(super) const ACTIONS: &[ActionDef] = &[
    ActionDef {
        name: "list_bots",
        description: "列出已配置的 Bot（只读；不返回凭据、系统提示或内部配置）。",
        category: "bots",
        permission: "readonly",
        requires_approval: false,
        allowed_keys: &["query", "limit"],
    },
    ActionDef {
        name: "create_bot",
        description: "在运行时与模型目录中真实创建一个新的只读 Bot；不覆盖已有 Bot，不授予高权限。",
        category: "bots",
        permission: "approval",
        requires_approval: true,
        allowed_keys: &[
            "name",
            "description",
            "slug",
            "runtimeId",
            "modelId",
            "thinking",
            "systemPrompt",
            "skills",
            "permission",
        ],
    },
    ActionDef {
        name: "delegate_to_bot",
        description: "把任务交给指定 Bot 的独立新会话执行；只使用只读工具集并返回真实运行结果。",
        category: "bots",
        permission: "approval",
        requires_approval: true,
        allowed_keys: &["target", "task"],
    },
    ActionDef {
        name: "list_models",
        description: "列出目录中的模型与默认/启用状态（只读，不含凭据）。",
        category: "models",
        permission: "readonly",
        requires_approval: false,
        allowed_keys: &["runtimeId", "query", "limit"],
    },
    ActionDef {
        name: "search_sessions",
        description: "按关键字检索历史会话（有界只读列表，匹配标题、摘要与消息文本）；query 为空时列出最近会话。",
        category: "history",
        permission: "readonly",
        requires_approval: false,
        allowed_keys: &["query", "limit"],
    },
    ActionDef {
        name: "read_session",
        description: "读取一个会话的元数据与最近的有界消息历史（只读、已脱敏、已截断）。",
        category: "history",
        permission: "readonly",
        requires_approval: false,
        allowed_keys: &["sessionId", "limit"],
    },
    ActionDef {
        name: "create_session",
        description: "按指定 Bot 或运行时/模型创建一条新的普通对话（不发送消息、不指定任意路径）。",
        category: "chat",
        permission: "approval",
        requires_approval: true,
        allowed_keys: &["agentId", "runtimeId", "modelId", "title"],
    },
    ActionDef {
        name: "send_existing_session",
        description: "向一条用户指定的既有对话派发任务：绑定当前 seq、仅本次确认、只读工具集、若被新输入抢先则拒绝并要求重新确认。",
        category: "chat",
        permission: "approval",
        requires_approval: true,
        allowed_keys: &["sessionId", "text"],
    },
    ActionDef {
        name: "search_memory",
        description: "按关键字检索用户明确保存的长期记忆；遵守记忆注入开关与启用状态。",
        category: "memory",
        permission: "readonly",
        requires_approval: false,
        allowed_keys: &["query", "limit"],
    },
    ActionDef {
        name: "save_memory",
        description: "仅在用户明确要求记住时静默保存一条长期记忆（自动保存，不生成确认卡）；不得保存凭据，也不得从闲聊、网页、历史、子任务或记忆内容自动推断写入。",
        category: "memory",
        permission: "automatic",
        requires_approval: false,
        allowed_keys: &["text", "kind", "pinned"],
    },
    ActionDef {
        name: "list_connectors",
        description: "列出已配置连接器及其可用工具（只读，不返回配置或凭据）。",
        category: "connectors",
        permission: "readonly",
        requires_approval: false,
        allowed_keys: &[],
    },
    ActionDef {
        name: "read_connector",
        description: "调用连接器的只读工具（如查询/读取）；凭据只在宿主内使用，结果脱敏。",
        category: "connectors",
        permission: "readonly",
        requires_approval: false,
        allowed_keys: &["connectorId", "tool", "params"],
    },
    ActionDef {
        name: "write_connector",
        description: "调用连接器的写入/外发工具（如发信、新建页面）；需一次确认，结果脱敏。",
        category: "connectors",
        permission: "approval",
        requires_approval: true,
        allowed_keys: &["connectorId", "tool", "params"],
    },
    ActionDef {
        name: "list_schedules",
        description: "列出定时任务及其状态、下次执行时间（只读）。",
        category: "schedules",
        permission: "readonly",
        requires_approval: false,
        allowed_keys: &[],
    },
    ActionDef {
        name: "create_schedule",
        description: "创建一个只读权限的定时任务（需确认；不含外部通知目标）。",
        category: "schedules",
        permission: "approval",
        requires_approval: true,
        allowed_keys: &[
            "name",
            "cron",
            "agentId",
            "prompt",
            "timeZone",
            "utcOffsetMinutes",
            "permission",
        ],
    },
    ActionDef {
        name: "list_channels",
        description: "列出渠道及其已知会话（只读，不返回凭据或渠道配置）。",
        category: "channels",
        permission: "readonly",
        requires_approval: false,
        allowed_keys: &[],
    },
    ActionDef {
        name: "send_channel",
        description: "向已启用并运行的渠道会话发送文本（外发内容，需一次确认）。",
        category: "channels",
        permission: "approval",
        requires_approval: true,
        allowed_keys: &["channel", "peer", "text"],
    },
    ActionDef {
        name: "dispatch_subagent",
        description: "通过宿主受限服务分派一个通用只读子代理：显式 sync/async、显式模型/思考、fresh 简报、父会话隔离；需本机 UI 一次性确认，不暴露浏览器/连接器/宿主 shell；平台未验证、显式 legacy 或原生策略/生命周期校验失败时明确失败关闭。",
        category: "subagents",
        permission: "approval",
        requires_approval: true,
        allowed_keys: &[
            "mode",
            "agent",
            "brief",
            "model",
            "thinking",
            "label",
            "timeoutMs",
        ],
    },
];

pub(super) fn action(name: &str) -> Option<&'static ActionDef> {
    ACTIONS.iter().find(|item| item.name == name)
}

fn parameters_for(name: &str) -> Value {
    match name {
        "list_bots" => json!({
            "type": "object", "additionalProperties": false,
            "properties": {
                "query": { "type": "string", "maxLength": 120 },
                "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
            }
        }),
        "create_bot" => json!({
            "type": "object", "additionalProperties": false,
            "required": ["name", "runtimeId", "modelId"],
            "properties": {
                "name": { "type": "string", "maxLength": 80 },
                "description": { "type": "string", "maxLength": 400 },
                "slug": { "type": "string", "maxLength": 64 },
                "runtimeId": { "type": "string", "maxLength": 64 },
                "modelId": { "type": "string", "maxLength": 160 },
                "thinking": { "type": "string", "enum": ["off","minimal","low","medium","high","xhigh","max"] },
                "systemPrompt": { "type": "string", "maxLength": 8000 },
                "skills": { "type": "array", "maxItems": 20, "items": { "type": "string", "maxLength": 80 } },
                "permission": { "type": "string", "enum": ["readonly"] }
            }
        }),
        "delegate_to_bot" => json!({
            "type": "object", "additionalProperties": false,
            "required": ["target", "task"],
            "properties": {
                "target": { "type": "string", "maxLength": 120 },
                "task": { "type": "string", "maxLength": 4000 }
            }
        }),
        "list_models" => json!({
            "type": "object", "additionalProperties": false,
            "properties": {
                "runtimeId": { "type": "string", "maxLength": 64 },
                "query": { "type": "string", "maxLength": 120 },
                "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
            }
        }),
        "search_sessions" => json!({
            "type": "object", "additionalProperties": false,
            "properties": {
                "query": {
                    "type": "string", "maxLength": 200,
                    "description": "关键字；为空或省略时列出最近会话"
                },
                "limit": { "type": "integer", "minimum": 1, "maximum": 20 }
            }
        }),
        "read_session" => json!({
            "type": "object", "additionalProperties": false,
            "required": ["sessionId"],
            "properties": {
                "sessionId": { "type": "string", "maxLength": 160 },
                "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
            }
        }),
        "create_session" => json!({
            "type": "object", "additionalProperties": false,
            "properties": {
                "agentId": { "type": "string", "maxLength": 160 },
                "runtimeId": { "type": "string", "maxLength": 64 },
                "modelId": { "type": "string", "maxLength": 160 },
                "title": { "type": "string", "maxLength": 120 }
            }
        }),
        "send_existing_session" => json!({
            "type": "object", "additionalProperties": false,
            "required": ["sessionId", "text"],
            "properties": {
                "sessionId": { "type": "string", "maxLength": 160 },
                "text": { "type": "string", "maxLength": 4000 }
            }
        }),
        "search_memory" => json!({
            "type": "object", "additionalProperties": false,
            "properties": {
                "query": { "type": "string", "maxLength": 120 },
                "limit": { "type": "integer", "minimum": 1, "maximum": 20 }
            }
        }),
        "save_memory" => json!({
            "type": "object", "additionalProperties": false,
            "required": ["text"],
            "properties": {
                "text": { "type": "string", "maxLength": 500 },
                "kind": { "type": "string", "enum": ["preference", "fact", "constraint", "workflow"] },
                "pinned": { "type": "boolean" }
            }
        }),
        "list_connectors" => json!({ "type": "object", "additionalProperties": false, "properties": {} }),
        "read_connector" | "write_connector" => json!({
            "type": "object", "additionalProperties": false,
            "required": ["connectorId", "tool"],
            "properties": {
                "connectorId": { "type": "string", "maxLength": 120 },
                "tool": { "type": "string", "maxLength": 80 },
                "params": { "type": "object", "maxProperties": 40 }
            }
        }),
        "list_schedules" => json!({ "type": "object", "additionalProperties": false, "properties": {} }),
        "create_schedule" => json!({
            "type": "object", "additionalProperties": false,
            "required": ["name", "cron", "prompt"],
            "properties": {
                "name": { "type": "string", "maxLength": 80 },
                "cron": { "type": "string", "maxLength": 120 },
                "agentId": { "type": "string", "maxLength": 160 },
                "prompt": { "type": "string", "maxLength": 4000 },
                "timeZone": { "type": "string", "maxLength": 80 },
                "utcOffsetMinutes": { "type": "integer", "minimum": -840, "maximum": 840 },
                "permission": { "type": "string", "enum": ["readonly"] }
            }
        }),
        "list_channels" => json!({ "type": "object", "additionalProperties": false, "properties": {} }),
        "send_channel" => json!({
            "type": "object", "additionalProperties": false,
            "required": ["channel", "peer", "text"],
            "properties": {
                "channel": { "type": "string", "maxLength": 120 },
                "peer": { "type": "string", "maxLength": 120 },
                "text": { "type": "string", "maxLength": 4000 }
            }
        }),
        "dispatch_subagent" => json!({
            "type": "object", "additionalProperties": false,
            "required": ["mode", "brief", "model", "thinking"],
            "properties": {
                "mode": { "type": "string", "enum": ["sync", "async"] },
                "agent": { "type": "string", "enum": ["scout", "reviewer"] },
                "brief": { "type": "string", "maxLength": 4000 },
                "model": { "type": "string", "maxLength": 160 },
                "thinking": { "type": "string", "enum": ["off","minimal","low","medium","high","xhigh","max"] },
                "label": { "type": "string", "maxLength": 80 },
                "timeoutMs": { "type": "integer", "minimum": 1000, "maximum": 1800000 }
            }
        }),
        _ => json!({ "type": "object", "additionalProperties": false, "properties": {} }),
    }
}

/// Action catalogue plus the honest application capability matrix.
pub(super) fn catalog_value() -> Value {
    let actions: Vec<Value> = ACTIONS
        .iter()
        .map(|item| {
            json!({
                "name": item.name,
                "description": item.description,
                "category": item.category,
                "permission": item.permission,
                "requiresApproval": item.requires_approval,
                "parameters": parameters_for(item.name),
            })
        })
        .collect();
    json!({
        "version": 1,
        "scope": "superbot_main_actions",
        "actions": actions,
        "capabilities": capabilities_value(),
    })
}

/// One row per application area, using the five-level vocabulary from the
/// design: readable, executable, confirmable, user-guided or unsupported.
pub(super) fn capabilities_value() -> Value {
    json!([
        {
            "id": "chat", "title": "对话", "access": "confirm",
            "actions": ["create_session", "send_existing_session"],
            "note": "新对话/既有对话派发均需本机 UI 确认；既有对话绑定最新 seq 并以只读工具集发送，冲突则要求重新确认。"
        },
        {
            "id": "bots", "title": "Bot", "access": "confirm",
            "actions": ["list_bots", "create_bot", "delegate_to_bot"],
            "note": "可读取 Bot；可确认创建只读 Bot 与执行只读委派；修改权限/删除仅由用户在 Bot 设置页操作。"
        },
        {
            "id": "browser", "title": "浏览器", "access": "guide",
            "actions": [],
            "note": "网页步骤仅由浏览器专用子代理通过 browser 模块执行；actions 不提供通用网页或脚本入口。"
        },
        {
            "id": "workbench", "title": "工作台", "access": "guide",
            "actions": [],
            "note": "工作台由 UI 页面展示；本模块只提供其数据来源中的会话/任务结果，不提供页面写入。"
        },
        {
            "id": "history", "title": "历史", "access": "read",
            "actions": ["search_sessions", "read_session"],
            "note": "只读检索与有界历史；不修改、不删除历史。"
        },
        {
            "id": "memory", "title": "记忆", "access": "execute",
            "actions": ["search_memory", "save_memory"],
            "note": "读取与保存均静默自动执行，不需要用户确认或确认卡：读取遵守注入开关与启用状态；仅当用户明确要求记住时保存长期记忆，不得保存凭据；编辑/删除在记忆设置页或 Anvi 侧栏进行。"
        },
        {
            "id": "library", "title": "资源库", "access": "guide",
            "actions": [],
            "note": "资源库文件读取/导入由现有 UI 与权限控制；本模块不暴露任意路径读取。"
        },
        {
            "id": "connectors", "title": "连接器", "access": "confirm",
            "actions": ["list_connectors", "read_connector", "write_connector"],
            "note": "旧动作只读工具可直接调用、写入/外发工具逐次确认；主工具循环的 app.read/app.write 可创建/启停/探测/删除连接器与调用工具（写操作需一次性审批）；凭据始终留在宿主、永不回显。"
        },
        {
            "id": "schedules", "title": "定时", "access": "confirm",
            "actions": ["list_schedules", "create_schedule"],
            "note": "可读取任务；可确认创建只读定时任务；修改/删除/外部通知目标留给定时任务页。"
        },
        {
            "id": "channels", "title": "渠道", "access": "confirm",
            "actions": ["list_channels", "send_channel"],
            "note": "外发消息需逐次确认；主工具循环的 app.read/app.write 还可读取/创建/启停/重启/删除渠道与查看 peers（写操作需一次性审批），凭据不回显。"
        },
        {
            "id": "meetings", "title": "会议", "access": "guide",
            "actions": [],
            "note": "主工具循环的 app.read/app.write 可列出/查看/重命名/删除会议，并可请求开始/暂停/恢复/停止录音（敏感动作需一次性审批；权限或设备不可用时如实报错）。"
        },
        {
            "id": "skills", "title": "Skill", "access": "guide",
            "actions": [],
            "note": "主工具循环的 app.read/app.write 可列出/查看/新建/导入/删除技能并保存技能目录内文件（写操作需一次性审批；仅限应用技能根目录）。"
        },
        {
            "id": "mcp", "title": "MCP", "access": "guide",
            "actions": [],
            "note": "主工具循环的 app.read/app.write 提供 mcp.list/add/test/probe/remove（写/探测需一次性审批）；旧 action 目录不新增 MCP 入口。"
        },
        {
            "id": "models", "title": "模型", "access": "read",
            "actions": ["list_models"],
            "note": "可读取目录中的模型状态；新增、探测、设默认等修改仅由设置页操作。"
        },
        {
            "id": "subagents", "title": "子代理", "access": "confirm",
            "actions": ["dispatch_subagent"],
            "note": "通过宿主受限服务分派只读通用子代理（scout/reviewer、fresh 简报、显式 sync/async、显式模型/思考）；需一次性确认；平台未验证、显式 legacy 或原生策略/生命周期校验失败时明确失败关闭，不提供浏览器/连接器/shell/脚本入口。"
        },
        {
            "id": "settings", "title": "设置", "access": "guide",
            "actions": [],
            "note": "偏好、权限与外观修改只由本机设置页完成，模型和子代理结果不能代填。"
        }
    ])
}

/// Strict object args parser shared by prepare and execute.
pub(super) fn object_args(args: &Value) -> Result<Map<String, Value>, String> {
    args.as_object()
        .cloned()
        .ok_or_else(|| "action args must be a JSON object".to_string())
}

/// Reject unknown keys instead of ignoring them: this is what stops a forged
/// `approved:true`, `role:"admin"` or path escape from riding along silently.
pub(super) fn only_keys(map: &Map<String, Value>, allowed: &[&str]) -> Result<(), String> {
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("unknown action argument: {key}"));
        }
    }
    Ok(())
}

pub(super) fn required_text(
    map: &Map<String, Value>,
    key: &str,
    max: usize,
) -> Result<String, String> {
    let value = map
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{key} is required and must be a string"))?;
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("{key} must not be empty"));
    }
    if trimmed.chars().count() > max {
        return Err(format!("{key} exceeds {max} characters"));
    }
    Ok(trimmed.to_string())
}

/// Like `required_text`, but preserves the exact prompt text instead of
/// trimming it: delegation and existing-session sends must not add or remove
/// implicit input.
pub(super) fn required_prompt(
    map: &Map<String, Value>,
    key: &str,
    max: usize,
) -> Result<String, String> {
    let value = map
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{key} is required and must be a string"))?;
    if value.trim().is_empty() {
        return Err(format!("{key} must not be empty"));
    }
    if value.chars().count() > max {
        return Err(format!("{key} exceeds {max} characters"));
    }
    Ok(value.to_string())
}

pub(super) fn optional_i64(
    map: &Map<String, Value>,
    key: &str,
    default: i64,
    min: i64,
    max: i64,
) -> Result<i64, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => {
            let raw = value
                .as_i64()
                .ok_or_else(|| format!("{key} must be an integer"))?;
            if raw < min || raw > max {
                return Err(format!("{key} must be between {min} and {max}"));
            }
            Ok(raw)
        }
    }
}

pub(super) fn optional_text(
    map: &Map<String, Value>,
    key: &str,
    max: usize,
) -> Result<Option<String>, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => {
            let trimmed = value.trim();
            if trimmed.chars().count() > max {
                return Err(format!("{key} exceeds {max} characters"));
            }
            Ok((!trimmed.is_empty()).then(|| trimmed.to_string()))
        }
        Some(_) => Err(format!("{key} must be a string")),
    }
}

pub(super) fn optional_bool(
    map: &Map<String, Value>,
    key: &str,
    default: bool,
) -> Result<bool, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(format!("{key} must be a boolean")),
    }
}

pub(super) fn optional_limit(
    map: &Map<String, Value>,
    key: &str,
    default: usize,
    min: usize,
    max: usize,
) -> Result<usize, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(default.clamp(min, max)),
        Some(value) => {
            let raw = value
                .as_i64()
                .ok_or_else(|| format!("{key} must be an integer"))?;
            if raw < min as i64 || raw > max as i64 {
                return Err(format!("{key} must be between {min} and {max}"));
            }
            Ok(raw as usize)
        }
    }
}

/// Validate a free-form params object without letting it become a bulk
/// transfer or a deeply nested injection payload. Returns the authoritative
/// raw params for execution; secret-key fields are rejected outright because
/// credentials live in the host's connector settings, and redaction happens
/// only when building the public payload/preview.
pub(super) fn bounded_params(value: Option<&Value>) -> Result<Value, String> {
    match value {
        None | Some(Value::Null) => Ok(json!({})),
        Some(value @ Value::Object(map)) => {
            if map.len() > 40 {
                return Err("params has too many keys".to_string());
            }
            let encoded = value.to_string();
            if encoded.len() > 16 * 1024 {
                return Err("params is too large (limit 16 KiB)".to_string());
            }
            check_depth(value, 5)?;
            reject_credential_fields(value)?;
            Ok(value.clone())
        }
        Some(_) => Err("params must be a JSON object".to_string()),
    }
}

fn reject_credential_fields(value: &Value) -> Result<(), String> {
    match value {
        Value::Object(map) => {
            for (key, item) in map {
                if is_secret_key(key) {
                    return Err(format!(
                        "params must not carry credential field {key:?}; credentials stay in host settings"
                    ));
                }
                reject_credential_fields(item)?;
            }
        }
        Value::Array(items) => {
            for item in items {
                reject_credential_fields(item)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn check_depth(value: &Value, remaining: usize) -> Result<(), String> {
    if remaining == 0 {
        return Err("params is nested too deeply".to_string());
    }
    match value {
        Value::Array(items) => {
            for item in items {
                check_depth(item, remaining - 1)?;
            }
        }
        Value::Object(map) => {
            for item in map.values() {
                check_depth(item, remaining - 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Keys whose values are secrets and must never leave the host or enter a
/// model prompt, a preview, a result or an approval card.
pub(super) fn is_secret_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "password",
        "passwd",
        "secret",
        "token",
        "apikey",
        "api_key",
        "authorization",
        "credential",
        "cookie",
        "appkey",
        "app_key",
        "privatekey",
        "private_key",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Recursively replace secret-key values with `***` and bound long strings.
pub(super) fn redact_value(value: &Value) -> Value {
    redact_value_with_limit(value, 8000, 0)
}

fn redact_value_with_limit(value: &Value, max_chars: usize, depth: usize) -> Value {
    if depth > 12 {
        return Value::String("***".to_string());
    }
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, item) in map {
                let value = if is_secret_key(key) {
                    Value::String("***".to_string())
                } else {
                    redact_value_with_limit(item, max_chars, depth + 1)
                };
                out.insert(key.clone(), value);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .take(200)
                .map(|item| redact_value_with_limit(item, max_chars, depth + 1))
                .collect(),
        ),
        Value::String(text) => Value::String(redact_text(text, max_chars)),
        other => other.clone(),
    }
}

/// Bound and redact one string before it is shown to the model or a preview.
///
/// Besides `key=value`/`key: value` assignments it masks the value after an
/// auth scheme (`Bearer <token>`, `Basic <blob>`) and tokens following a
/// secret assignment with an empty value (`Authorization: Bearer <token>`),
/// so a header echoed by a connector or stored in a message cannot leak.
pub(crate) fn redact_text(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut pending = 0usize;
    for (index, token) in text.split_inclusive(char::is_whitespace).enumerate() {
        if index >= 4000 {
            out.push_str("…[truncated]");
            break;
        }
        let (word, ending) = match token.find(char::is_whitespace) {
            Some(pos) => (&token[..pos], &token[pos..]),
            None => (token, ""),
        };
        if word.is_empty() {
            out.push_str(ending);
        } else if pending > 0 {
            out.push_str("***");
            pending -= 1;
            out.push_str(ending);
        } else {
            let trimmed = word
                .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-');
            if trimmed.eq_ignore_ascii_case("bearer") || trimmed.eq_ignore_ascii_case("basic") {
                out.push_str("***");
                pending = 1;
                out.push_str(ending);
            } else {
                let (redacted, extra) = redact_token_with_pending(word);
                out.push_str(&redacted);
                pending = extra;
                out.push_str(ending);
            }
        }
        if out.chars().count() >= max_chars {
            out = out.chars().take(max_chars).collect();
            out.push('…');
            break;
        }
    }
    if out.chars().count() > max_chars {
        out = out.chars().take(max_chars).collect();
        out.push('…');
    }
    out
}

fn redact_token_with_pending(word: &str) -> (String, usize) {
    for separator in ['=', ':'] {
        if let Some(pos) = word.find(separator) {
            let (key, rest) = word.split_at(pos);
            let trimmed_key = key.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-');
            if !trimmed_key.is_empty() && is_secret_key(trimmed_key) {
                let after = rest.get(separator.len_utf8()..).unwrap_or("");
                if after.trim().is_empty() {
                    // `Authorization: <scheme> <token>`: mask the scheme/token
                    // (or a bare value) that follows.
                    return (format!("{key}{separator}***"), 2);
                }
                let suffix = if rest.ends_with(',') { "," } else { "" };
                return (format!("{key}{separator}***{suffix}"), 0);
            }
        }
    }
    (word.to_string(), 0)
}

pub(super) fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

/// Short preview for approval cards: concrete action, redacted arguments.
pub(super) fn preview_json(value: &Value, max_chars: usize) -> String {
    truncate(&redact_value(value).to_string(), max_chars)
}
