//! Host-side multi-agent hub for the Anvi workspace (`agent.spawn/send/wait/stop`,
//! ANVI-ARCH-05).
//!
//! The hub owns the bounded in-memory registry of subagents, their persisted
//! `agents.json` metadata, the shared `anvil_agent::messages::MessageBus` and
//! the cursor semantics of `agent.wait`. Dispatch, observation ticks and cancel
//! go through the injected [`AgentService`](super::agent_service::AgentService)
//! seam (production: Pi native subagents in an isolated owner session; tests: a
//! scripted fake). Nothing here invents subagent state or results: every
//! transition is written from a real dispatch/tick/cancel answer and mirrored
//! into bounded workspace events and bus messages.
//!
//! Role boundaries are host-enforced:
//! * `researcher` maps to the read-only native role `scout`;
//! * `worker` maps to the read-only native role `reviewer` because the native
//!   `worker` role has unrestricted write/bash tools and no Anvi-workspace-only
//!   filesystem sandbox exists; the result says `writesEnabled: false` instead
//!   of pretending a worker can write files;
//! * `browser` is refused with guidance to use direct `browser.*` tools, so the two spawn paths never race the browser
//!   single-flight and isolation guarantees.
//!
//! Concurrency is bounded to [`MAX_ACTIVE_AGENTS`] (2, matching the native
//! generic dispatch limit); a third concurrent spawn returns a structured error.
//! Unfinished agents are marked `interrupted` on restart and never replayed.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use anvil_agent::clock::unix_ms;
use anvil_agent::events::EventKind;
use anvil_agent::messages::{AgentMessage, MessageBus, MessageDraft, MessageKind};
use anvil_agent::redact;
use anvil_agent::workspace::WorkspaceStore;
use anvil_agent::{AgentId, EventDraft};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::agent_loop::{agent_lock, call_with_timeout, ensure_agent_runtime};
use super::agent_service::{
    AgentDispatchOutcome, AgentDispatchRequest, AgentTickOutcome,
};
use super::store;
use super::work_tools::HandlerOutput;
use super::Superbot;

/// Bounded concurrent Anvi subagents (mirrors the native generic dispatch cap).
pub(crate) const MAX_ACTIVE_AGENTS: usize = 2;
/// Bounded retained agent records in the hub/metadata file.
pub(crate) const MAX_AGENT_RECORDS: usize = 32;
/// Hard bound on the persisted `agents.json` metadata file.
pub(crate) const MAX_AGENTS_FILE_BYTES: usize = 256 * 1024;
/// Host metadata file kept at the workspace root (never inside `files/`).
pub(crate) const AGENTS_FILE: &str = "agents.json";
/// Bounded goal text accepted by `agent.spawn` (schema maxLength is 4_096).
pub(crate) const MAX_AGENT_GOAL_CHARS: usize = 4_096;
/// Bounded fresh brief handed to the native dispatcher (native limit 4_000).
pub(crate) const MAX_AGENT_BRIEF_CHARS: usize = 4_000;
/// Bounded result summary stored in the record and bus.
pub(crate) const MAX_AGENT_RESULT_CHARS: usize = 2_000;
/// Bounded error summary stored in the record/events/prompt.
pub(crate) const MAX_AGENT_ERROR_CHARS: usize = 400;
/// Default native subagent run timeout when the model omits `timeoutMs`.
pub(crate) const DEFAULT_AGENT_TIMEOUT_MS: u64 = 120_000;
/// Minimum accepted `timeoutMs` (native dispatch requires >= 1_000).
pub(crate) const MIN_AGENT_TIMEOUT_MS: u64 = 1_000;
/// Maximum accepted `timeoutMs` (schema bound).
pub(crate) const MAX_AGENT_TIMEOUT_MS: u64 = 600_000;
/// Hard bound on the host wait timeout (schema bound 60s).
pub(crate) const MAX_AGENT_WAIT_TIMEOUT_MS: u64 = 60_000;
/// Poll cadence between observer ticks while waiting.
const WAIT_POLL_MS: u64 = 100;
/// Hard wall-clock bound around one dispatch call (the native dispatcher owns
/// its own shorter RPC/handshake bounds).
const AGENT_DISPATCH_TIMEOUT_MS: u64 = 90_000;
/// Hard wall-clock bound around one cancel call.
const AGENT_CANCEL_TIMEOUT_MS: u64 = 20_000;
/// Maximum wait messages returned per page and their body preview length.
const WAIT_MESSAGE_PAGE: usize = 8;
const WAIT_MESSAGE_PREVIEW_CHARS: usize = 400;

/// Validated host role for `agent.spawn`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentRole {
    Researcher,
    Worker,
}

impl AgentRole {
    /// Parse the host role. `browser` is refused with explicit guidance so a
    /// generic spawn never bypasses the direct owned browser tools.
    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim() {
            "researcher" => Ok(Self::Researcher),
            "worker" => Ok(Self::Worker),
            "browser" => Err(
                "agent.spawn 不支持 browser 角色：浏览器页面请由主模型直接用 browser.open/observe/text/html/act/close 操作\
                 —— 宿主不会让 agent.spawn 绕过浏览器隔离标签；agent.spawn 没有启动任何任务"
                    .to_string(),
            ),
            other => Err(format!(
                "agent.spawn 的 role 无效：{other}；只允许 researcher 或 worker（浏览器页面请直接用 browser.* 工具）"
            )),
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Researcher => "researcher",
            Self::Worker => "worker",
        }
    }

    /// Native role actually dispatched. Always read-only.
    pub(crate) fn native_role(self) -> &'static str {
        match self {
            Self::Researcher => "scout",
            Self::Worker => "reviewer",
        }
    }

    /// Native tool ceiling for the mapped read-only role.
    fn allowed_tools(self) -> &'static [&'static str] {
        match self {
            Self::Researcher => &["bash", "find", "grep", "ls", "read"],
            Self::Worker => &["bash", "find", "grep", "ls", "read"],
        }
    }

    /// Honest capability note returned in every spawn result.
    pub(crate) fn capability_note(self) -> &'static str {
        match self {
            Self::Researcher => {
                "只读研究子代理（原生角色 scout）；不写文件、不访问真实外部服务；Anvi 工作区文件只作只读参考"
            }
            Self::Worker => {
                "worker 在原生侧映射为只读 reviewer；原生 worker 的写入工具因缺少 Anvi 工作区沙盒而被宿主禁用，\
                 本子代理不能写文件（写文件请由主 Agent 用 workspace.write 执行）"
            }
        }
    }
}

/// Persisted/returned metadata for one Anvi subagent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AgentRecord {
    pub agent_id: String,
    pub role: String,
    pub native_role: String,
    #[serde(default)]
    pub goal_summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Outcome of one background observer poll (`Superbot::tick_agents`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct AgentPollOutcome {
    /// Active runs handed to the host agent service for one tick.
    pub ticked: usize,
    /// Agent ids whose record transitioned to a terminal state in this poll.
    pub terminal: Vec<String>,
    /// Agent ids for which this poll queued a host event wake.
    pub woken: Vec<String>,
    /// Tick errors (logged, never converted into a terminal state).
    pub errors: usize,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct StoredAgents {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    agents: Vec<AgentRecord>,
}

fn is_active_state(state: &str) -> bool {
    matches!(state, "starting" | "running")
}

pub(crate) fn is_terminal_agent_state(state: &str) -> bool {
    matches!(state, "completed" | "failed" | "stopped" | "interrupted")
}

/// Host-layer registry + shared bus for Anvi subagents. Stored inside the
/// agent runtime so workspace/plan/snapshot and agent tools stay consistent.
pub(crate) struct AgentHub {
    bus: MessageBus,
    records: Vec<AgentRecord>,
    idempotency: HashMap<String, String>,
    counter: u64,
}

impl AgentHub {
    pub(crate) fn new() -> Self {
        let mut bus = MessageBus::system();
        // The main Anvi agent is a first-class bus participant; subagents are
        // created lazily on their first message.
        let _ = bus.subscribe(&AgentId::anvi());
        Self {
            bus,
            records: Vec::new(),
            idempotency: HashMap::new(),
            counter: 0,
        }
    }

    fn record(&self, agent_id: &str) -> Option<&AgentRecord> {
        self.records.iter().find(|r| r.agent_id == agent_id)
    }

    fn record_mut(&mut self, agent_id: &str) -> Option<&mut AgentRecord> {
        self.records.iter_mut().find(|r| r.agent_id == agent_id)
    }

    fn active_count(&self) -> usize {
        self.records
            .iter()
            .filter(|record| is_active_state(&record.state))
            .count()
    }

    fn active_ids(&self) -> Vec<String> {
        self.records
            .iter()
            .filter(|record| is_active_state(&record.state))
            .map(|record| record.agent_id.clone())
            .collect()
    }

    fn insert(&mut self, record: AgentRecord) {
        if let Some(key) = &record.idempotency_key {
            self.idempotency
                .insert(key.clone(), record.agent_id.clone());
        }
        self.records.push(record);
    }

    fn prune_terminal_records(&mut self) {
        while self.records.len() >= MAX_AGENT_RECORDS {
            let Some(index) = self
                .records
                .iter()
                .position(|r| is_terminal_agent_state(&r.state))
            else {
                break;
            };
            let removed = self.records.remove(index);
            if let Some(key) = removed.idempotency_key
                && self.idempotency.get(&key) == Some(&removed.agent_id)
            {
                self.idempotency.remove(&key);
            }
        }
    }

    fn next_agent_id(&mut self) -> String {
        self.counter = self.counter.saturating_add(1);
        format!("anvi-agent-{}", self.counter)
    }

    /// Best-effort atomic write of the bounded agent metadata file at the
    /// workspace root. Never creates/writes inside `files/`.
    fn persist(&self, workspace: &WorkspaceStore) -> Result<(), String> {
        let start = self.records.len().saturating_sub(MAX_AGENT_RECORDS);
        let payload = StoredAgents {
            version: 1,
            agents: self.records.iter().skip(start).cloned().collect(),
        };
        let bytes = serde_json::to_vec(&payload).map_err(|error| error.to_string())?;
        if bytes.len() > MAX_AGENTS_FILE_BYTES {
            return Err(format!(
                "agents metadata exceeds {MAX_AGENTS_FILE_BYTES} bytes"
            ));
        }
        let root = workspace.root();
        let target = root.join(AGENTS_FILE);
        let tmp = root.join(format!("agents.json.tmp-{}", std::process::id()));
        std::fs::write(&tmp, &bytes).map_err(|error| format!("write {}: {error}", tmp.display()))?;
        std::fs::rename(&tmp, &target)
            .map_err(|error| format!("rename {}: {error}", target.display()))?;
        Ok(())
    }

    /// Load persisted metadata on runtime open. Any unfinished run becomes
    /// `interrupted` (never replayed), is mirrored into the workspace event log
    /// and rewritten to disk.
    pub(crate) fn restore(&mut self, workspace: &mut WorkspaceStore) -> bool {
        let path = workspace.root().join(AGENTS_FILE);
        let Ok(bytes) = std::fs::read(&path) else {
            return false;
        };
        if bytes.len() > MAX_AGENTS_FILE_BYTES {
            return false;
        }
        let Ok(stored) = serde_json::from_slice::<StoredAgents>(&bytes) else {
            return false;
        };
        let now = unix_ms();
        let mut changed = false;
        let mut restored: Vec<AgentRecord> = Vec::new();
        for record in stored.agents.into_iter().take(MAX_AGENT_RECORDS) {
            let Some(mut record) = normalize_restored_record(record) else {
                continue;
            };
            if is_active_state(&record.state) {
                record.state = "interrupted".to_string();
                record.error = Some(
                    "interrupted by restart（子代理未完成，重启后不自动重放）".to_string(),
                );
                record.updated_at = now;
                changed = true;
                append_task_status_event(workspace, &record, "restart");
            }
            if let Some(key) = &record.idempotency_key {
                self.idempotency.insert(key.clone(), record.agent_id.clone());
            }
            restored.push(record);
        }
        self.counter = restored
            .iter()
            .filter_map(|record| record.agent_id.rsplit('-').next())
            .filter_map(|suffix| suffix.parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        self.records = restored;
        if changed {
            let _ = self.persist(workspace);
        }
        changed
    }

    fn notify_subagent(
        &mut self,
        agent_id: &str,
        kind: MessageKind,
        body: &str,
    ) -> Option<AgentMessage> {
        let from = AgentId::subagent(agent_id).ok()?;
        let to = AgentId::anvi();
        let draft = MessageDraft::new(from, to, kind, body);
        self.bus.send(draft).ok()
    }

    fn command_subagent(
        &mut self,
        agent_id: &str,
        kind: MessageKind,
        body: &str,
        task_id: Option<&str>,
    ) -> Result<AgentMessage, String> {
        let to = AgentId::subagent(agent_id)
            .map_err(|error| format!("无效 agentId：{}", error.detail()))?;
        let from = AgentId::anvi();
        let mut draft = MessageDraft::new(from, to, kind, body);
        if let Some(task_id) = task_id {
            draft = draft.with_task_id(task_id);
        }
        self.bus
            .send(draft)
            .map_err(|error| format!("消息总线拒绝：{}", error.code()))
    }

    fn inbox_messages(&self, after_seq: u64, agent_id: Option<&str>) -> Vec<AgentMessage> {
        let all = self
            .bus
            .inbox_since(&AgentId::anvi(), after_seq, 50)
            .unwrap_or_default();
        all.into_iter()
            .filter(|message| match agent_id {
                Some(id) => message.from.as_str() == format!("subagent:{id}"),
                None => message.from.is_subagent(),
            })
            .collect()
    }
}

fn normalize_restored_record(record: AgentRecord) -> Option<AgentRecord> {
    let agent_id = record.agent_id.trim().to_string();
    AgentId::subagent(&agent_id).ok()?;
    if agent_id.len() > 96 || agent_id.chars().any(char::is_control) {
        return None;
    }
    let role_ok = matches!(record.role.as_str(), "researcher" | "worker");
    let native_ok = matches!(record.native_role.as_str(), "scout" | "reviewer");
    let state_ok = matches!(
        record.state.as_str(),
        "starting" | "running" | "completed" | "failed" | "stopped" | "interrupted"
    );
    if !(role_ok && native_ok && state_ok) {
        return None;
    }
    let mut record = record;
    record.agent_id = agent_id;
    record.goal_summary = bounded_redacted(&record.goal_summary, 160);
    record.result_summary = record
        .result_summary
        .map(|text| bounded_redacted(&text, MAX_AGENT_RESULT_CHARS));
    record.error = record
        .error
        .map(|text| bounded_redacted(&text, MAX_AGENT_ERROR_CHARS));
    record.idempotency_key = record
        .idempotency_key
        .map(|key| store::clean_text(key.trim(), 128))
        .filter(|key| !key.is_empty());
    Some(record)
}

/// Context for one agent tool call from the main loop (policy idempotency key).
#[derive(Debug, Clone)]
pub(crate) struct AgentToolContext {
    pub call_id: String,
    pub turn_key: String,
}

/// `agent.*` tool entry used by `agent_loop::run_handler`.
pub(crate) fn handle_agent_tool(
    superbot: &std::sync::Arc<Superbot>,
    name: &str,
    args: &Value,
    ctx: &AgentToolContext,
) -> Result<HandlerOutput, String> {
    match name {
        "agent.spawn" => spawn(superbot, args, ctx),
        "agent.send" => send(superbot, args),
        "agent.wait" => wait(superbot, args),
        "agent.stop" => stop(superbot, args),
        other => Err(format!("未知多 Agent 工具 {other}")),
    }
}

fn bounded_redacted(text: &str, max_chars: usize) -> String {
    let cleaned = store::clean_text(text.trim(), max_chars);
    super::actions::redact_output(&cleaned, max_chars)
}

fn required_text<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("缺少字符串参数 {key}"))
}

fn optional_text<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(format!("参数 {key} 必须是字符串")),
    }
}

fn optional_u64(args: &Value, key: &str) -> Result<Option<u64>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("参数 {key} 必须是非负整数")),
        Some(_) => Err(format!("参数 {key} 必须是非负整数")),
    }
}

fn validate_id_text(raw: &str, label: &str, max_chars: usize) -> Result<String, String> {
    let value = raw.trim();
    if value.is_empty()
        || value.chars().count() > max_chars
        || value.chars().any(char::is_control)
    {
        return Err(format!("{label} 必须是 1..={max_chars} 个可打印字符"));
    }
    Ok(value.to_string())
}

fn idempotency_key(args: &Value, ctx: &AgentToolContext) -> Result<String, String> {
    match optional_text(args, "idempotencyKey")? {
        Some(raw) => validate_id_text(raw, "idempotencyKey", 128),
        None => Ok(format!("{}:{}", ctx.turn_key, ctx.call_id)),
    }
}

/// Validate optional `tools` against the mapped native read-only role ceiling.
/// The native dispatcher binds the exact subagent call arguments (no custom
/// tool list), so this is a closed validation: every requested tool must be a
/// subset of the role's native tools and the result records it as requested.
fn parse_requested_tools(args: &Value, role: AgentRole) -> Result<Vec<String>, String> {
    let Some(value) = args.get("tools") else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let items = value
        .as_array()
        .ok_or_else(|| "agent.spawn 的 tools 必须是字符串数组".to_string())?;
    if items.len() > 32 {
        return Err("agent.spawn 的 tools 最多 32 项".to_string());
    }
    let allowed = role.allowed_tools();
    let mut tools = Vec::with_capacity(items.len());
    for item in items {
        let raw = item
            .as_str()
            .ok_or_else(|| "agent.spawn 的 tools 必须是字符串数组".to_string())?;
        let name = raw.trim();
        if name.is_empty() || name.len() > 64 || name.chars().any(char::is_control) {
            return Err("agent.spawn 的 tools 含无效工具名".to_string());
        }
        if !allowed.contains(&name) {
            return Err(format!(
                "agent.spawn 的 tools 含 {name}，不在原生角色 {} 允许的工具集 {allowed:?} 中；请省略 tools 或只请求允许的只读工具",
                role.native_role()
            ));
        }
        if !tools.iter().any(|existing| existing == name) {
            tools.push(name.to_string());
        }
    }
    Ok(tools)
}

fn build_brief(role: AgentRole, goal: &str, tools: &[String], files_dir: Option<&Path>) -> String {
    let mut brief = String::new();
    brief.push_str(&format!(
        "Anvi 工作区子代理任务（role={}，原生角色 {}）。{}\n",
        role.as_str(),
        role.native_role(),
        role.capability_note()
    ));
    if let Some(dir) = files_dir {
        brief.push_str(&format!(
            "Anvi 工作区文件目录（只读参考，法律边界仅此目录；不要访问或修改真实用户目录）：{}\n",
            store::clean_text(&dir.to_string_lossy(), 240)
        ));
    }
    if !tools.is_empty() {
        brief.push_str(&format!(
            "请求参考的只读工具（宿主不额外收窄原生角色工具集）：{}\n",
            tools.join(", ")
        ));
    }
    brief.push_str("目标：\n");
    brief.push_str(&store::truncate_chars(&store::clean_text(goal, 3_300), 3_300));
    brief.push_str(
        "\n请给出真实、简洁、可核查的结论；不得声称执行了未运行的操作或修改了文件。",
    );
    store::truncate_chars(&brief, MAX_AGENT_BRIEF_CHARS)
}

fn spawn(
    superbot: &std::sync::Arc<Superbot>,
    args: &Value,
    ctx: &AgentToolContext,
) -> Result<HandlerOutput, String> {
    let role = AgentRole::parse(required_text(args, "role")?)?;
    let goal = store::clean_text(required_text(args, "goal")?.trim(), MAX_AGENT_GOAL_CHARS);
    if goal.is_empty() {
        return Err("agent.spawn 的 goal 不能为空".to_string());
    }
    let timeout_ms = match optional_u64(args, "timeoutMs")? {
        None => DEFAULT_AGENT_TIMEOUT_MS,
        Some(value) => {
            if !(MIN_AGENT_TIMEOUT_MS..=MAX_AGENT_TIMEOUT_MS).contains(&value) {
                return Err(format!(
                    "agent.spawn 的 timeoutMs 必须在 {MIN_AGENT_TIMEOUT_MS}..={MAX_AGENT_TIMEOUT_MS} 之间"
                ));
            }
            value
        }
    };
    let requested_tools = parse_requested_tools(args, role)?;
    let key = idempotency_key(args, ctx)?;

    ensure_agent_runtime(superbot);
    let (agent_id, dispatch_request) = {
        let mut guard = agent_lock(superbot);
        let Some(runtime) = guard.as_mut() else {
            return Err("Anvi 工具运行时不可用".to_string());
        };
        if let Some(existing) = runtime.agents.idempotency.get(&key).cloned() {
            let record = runtime
                .agents
                .record(&existing)
                .cloned()
                .ok_or_else(|| format!("幂等记录指向不存在的子代理 {existing}"))?;
            return Ok(spawn_output(&record, timeout_ms, &requested_tools, None, true));
        }
        if runtime.agents.active_count() >= MAX_ACTIVE_AGENTS {
            let active = runtime.agents.active_ids().join(", ");
            return Err(format!(
                "子代理并发已达上限 {MAX_ACTIVE_AGENTS}（运行中: {active}）；请先 agent.wait 到终态或 agent.stop 一个再 agent.spawn"
            ));
        }
        runtime.agents.prune_terminal_records();
        if runtime.agents.records.len() >= MAX_AGENT_RECORDS {
            return Err(format!(
                "子代理记录已达上限 {MAX_AGENT_RECORDS} 且没有可回收的终态记录；请先 stop 或等待终态"
            ));
        }
        let now = unix_ms();
        let agent_id = runtime.agents.next_agent_id();
        let record = AgentRecord {
            agent_id: agent_id.clone(),
            role: role.as_str().to_string(),
            native_role: role.native_role().to_string(),
            goal_summary: bounded_redacted(&goal, 160),
            idempotency_key: Some(key.clone()),
            state: "starting".to_string(),
            run_id: None,
            created_at: now,
            updated_at: now,
            result_summary: None,
            error: None,
        };
        runtime.agents.insert(record.clone());
        if let Some(workspace) = runtime.workspace.as_ref() {
            let _ = runtime.agents.persist(workspace);
        }
        if let Some(workspace) = runtime.workspace.as_mut() {
            append_task_status_event(workspace, &record, "agent.spawn");
        }
        let files_dir = runtime
            .workspace
            .as_ref()
            .map(|w| w.root().join(anvil_agent::workspace::FILES_DIR));
        let brief = build_brief(role, &goal, &requested_tools, files_dir.as_deref());
        let request = AgentDispatchRequest {
            agent_id: agent_id.clone(),
            role: role.as_str().to_string(),
            native_role: role.native_role().to_string(),
            brief,
            timeout_ms,
        };
        (agent_id, request)
    };

    let service = superbot.agent_service();
    let request_for_call = dispatch_request;
    let outcome = call_with_timeout(AGENT_DISPATCH_TIMEOUT_MS, "agent.spawn", move || {
        service.dispatch(&request_for_call)
    });

    match outcome {
        Ok(outcome) => {
            let mut guard = agent_lock(superbot);
            let Some(runtime) = guard.as_mut() else {
                return Err("Anvi 工具运行时不可用".to_string());
            };
            let now = unix_ms();
            let terminal = outcome.state != "running" && outcome.state != "started";
            let state = if terminal {
                outcome.state.clone()
            } else {
                "running".to_string()
            };
            if let Some(record) = runtime.agents.record_mut(&agent_id) {
                record.run_id = Some(outcome.run_id.clone());
                record.state = state.clone();
                record.updated_at = now;
                if terminal {
                    apply_terminal_payload(record, &state, &outcome);
                }
            } else {
                return Err(format!("子代理 {agent_id} 的记录丢失"));
            }
            let snapshot = runtime
                .agents
                .record(&agent_id)
                .cloned()
                .ok_or_else(|| format!("子代理 {agent_id} 的记录丢失"))?;
            if let Some(workspace) = runtime.workspace.as_ref() {
                let _ = runtime.agents.persist(workspace);
            }
            if let Some(workspace) = runtime.workspace.as_mut() {
                append_task_status_event(workspace, &snapshot, "agent.spawn");
            }
            let kind = if terminal {
                MessageKind::Reply
            } else {
                MessageKind::Notify
            };
            let body = if terminal {
                terminal_bus_body(&snapshot)
            } else {
                format!(
                    "子代理已启动（agentId={}，role={}，nativeRole={}，runId={}）：{}",
                    snapshot.agent_id,
                    snapshot.role,
                    snapshot.native_role,
                    snapshot.run_id.as_deref().unwrap_or("?"),
                    snapshot.goal_summary
                )
            };
            let bus_seq = runtime.agents.notify_subagent(&agent_id, kind, &body).map(|msg| {
                if let Some(workspace) = runtime.workspace.as_mut() {
                    append_agent_message_event(
                        workspace,
                        &agent_id,
                        &format!("subagent:{agent_id}"),
                        "anvi",
                        msg.kind,
                        msg.seq,
                        &body,
                    );
                }
                msg.seq
            });
            Ok(spawn_output(&snapshot, timeout_ms, &requested_tools, bus_seq, false))
        }
        Err(error) => {
            let message = bounded_redacted(&error, MAX_AGENT_ERROR_CHARS);
            let mut guard = agent_lock(superbot);
            if let Some(runtime) = guard.as_mut() {
                let now = unix_ms();
                if let Some(record) = runtime.agents.record_mut(&agent_id) {
                    record.state = "failed".to_string();
                    record.error = Some(message.clone());
                    record.updated_at = now;
                }
                let snapshot = runtime.agents.record(&agent_id).cloned();
                if let Some(workspace) = runtime.workspace.as_ref() {
                    let _ = runtime.agents.persist(workspace);
                }
                if let (Some(workspace), Some(snapshot)) =
                    (runtime.workspace.as_mut(), snapshot.as_ref())
                {
                    append_task_status_event(workspace, snapshot, "agent.spawn");
                }
                let body = format!("子代理启动失败（agentId={agent_id}）：{message}");
                if let Some(msg) =
                    runtime
                        .agents
                        .notify_subagent(&agent_id, MessageKind::Reply, &body)
                    && let Some(workspace) = runtime.workspace.as_mut()
                {
                    append_agent_message_event(
                        workspace,
                        &agent_id,
                        &format!("subagent:{agent_id}"),
                        "anvi",
                        msg.kind,
                        msg.seq,
                        &body,
                    );
                }
            }
            Err(format!("子代理启动失败：{message}"))
        }
    }
}

fn apply_terminal_payload(record: &mut AgentRecord, state: &str, outcome: &AgentDispatchOutcome) {
    match state {
        "completed" => {
            record.error = None;
            record.result_summary = Some(bounded_redacted(&outcome.text, MAX_AGENT_RESULT_CHARS));
        }
        _ => {
            record.result_summary = None;
            record.error = Some(
                outcome
                    .error
                    .as_deref()
                    .map(|text| bounded_redacted(text, MAX_AGENT_ERROR_CHARS))
                    .unwrap_or_else(|| format!("子代理结束状态 {state}")),
            );
        }
    }
}

fn spawn_output(
    record: &AgentRecord,
    timeout_ms: u64,
    requested_tools: &[String],
    bus_seq: Option<u64>,
    idempotent_replay: bool,
) -> HandlerOutput {
    let value = json!({
        "agentId": record.agent_id,
        "role": record.role,
        "nativeRole": record.native_role,
        "state": record.state,
        "runId": record.run_id,
        "timeoutMs": timeout_ms,
        "writesEnabled": false,
        "requestedTools": requested_tools,
        "goalSummary": record.goal_summary,
        "busSeq": bus_seq,
        "idempotentReplay": idempotent_replay,
        "note": AgentRole::parse(&record.role).map(|r| r.capability_note()).unwrap_or(""),
    });
    let summary = if idempotent_replay {
        format!(
            "幂等重放：未重复启动子代理 {}（当前状态 {}）",
            record.agent_id, record.state
        )
    } else if record.state == "running" {
        format!(
            "子代理 {} 已启动（role={}，nativeRole={}，timeoutMs={}）；写权限禁用",
            record.agent_id, record.role, record.native_role, timeout_ms
        )
    } else {
        format!(
            "子代理 {} 已结束：state={}（role={}，nativeRole={}）",
            record.agent_id, record.state, record.role, record.native_role
        )
    };
    HandlerOutput::trusted(summary, Some(super::work_tools::bounded_json(&value, 8_000)))
}

fn terminal_bus_body(record: &AgentRecord) -> String {
    let body = match record.state.as_str() {
        "completed" => format!(
            "子代理结果（agentId={}，role={}，nativeRole={}）：{}",
            record.agent_id,
            record.role,
            record.native_role,
            record
                .result_summary
                .as_deref()
                .filter(|text| !text.trim().is_empty())
                .unwrap_or("（无文本输出）")
        ),
        "stopped" => format!(
            "子代理已停止（agentId={}）：{}",
            record.agent_id,
            record.error.as_deref().unwrap_or("已停止")
        ),
        "interrupted" => format!(
            "子代理被中断（agentId={}）：{}",
            record.agent_id,
            record.error.as_deref().unwrap_or("已中断")
        ),
        _ => format!(
            "子代理失败（agentId={}）：{}",
            record.agent_id,
            record.error.as_deref().unwrap_or("运行失败")
        ),
    };
    store::truncate_chars(&body, MAX_AGENT_RESULT_CHARS)
}

fn apply_terminal_tick(
    runtime: &mut super::agent_loop::AgentRuntime,
    agent_id: &str,
    tick: &AgentTickOutcome,
    source: &str,
) -> Option<AgentRecord> {
    let now = unix_ms();
    let snapshot = {
        let Some(record) = runtime.agents.record_mut(agent_id) else {
            return None;
        };
        if is_terminal_agent_state(&record.state) {
            return None;
        }
        let state = tick
            .state
            .clone()
            .filter(|state| is_terminal_agent_state(state))
            .unwrap_or_else(|| {
                if tick.ok {
                    "completed".to_string()
                } else {
                    "failed".to_string()
                }
            });
        record.updated_at = now;
        match state.as_str() {
            "completed" => {
                record.state = state.clone();
                record.error = None;
                record.result_summary = Some(bounded_redacted(&tick.detail, MAX_AGENT_RESULT_CHARS));
            }
            "stopped" | "interrupted" => {
                record.state = state.clone();
                record.result_summary = None;
                record.error = Some(if tick.detail.trim().is_empty() {
                    if state == "stopped" {
                        "子代理已停止".to_string()
                    } else {
                        "子代理被中断".to_string()
                    }
                } else {
                    bounded_redacted(&tick.detail, MAX_AGENT_ERROR_CHARS)
                });
            }
            _ => {
                record.state = "failed".to_string();
                record.result_summary = None;
                record.error = Some(if tick.detail.trim().is_empty() {
                    format!("子代理运行失败（native state {state}）")
                } else {
                    bounded_redacted(&tick.detail, MAX_AGENT_ERROR_CHARS)
                });
            }
        }
        record.clone()
    };
    if let Some(workspace) = runtime.workspace.as_ref() {
        let _ = runtime.agents.persist(workspace);
    }
    if let Some(workspace) = runtime.workspace.as_mut() {
        append_task_status_event(workspace, &snapshot, source);
    }
    let body = terminal_bus_body(&snapshot);
    if let Some(msg) = runtime
        .agents
        .notify_subagent(agent_id, MessageKind::Reply, &body)
        && let Some(workspace) = runtime.workspace.as_mut()
    {
        append_agent_message_event(
            workspace,
            agent_id,
            &format!("subagent:{agent_id}"),
            "anvi",
            msg.kind,
            msg.seq,
            &body,
        );
    }
    Some(snapshot)
}

/// Whether one terminal transition must wake the main model. A user-requested
/// stop is deliberate and never wakes; completed/failed/interrupted do.
fn should_wake_on_terminal(state: &str) -> bool {
    matches!(state, "completed" | "failed" | "interrupted")
}

/// One bounded host event that tells the main model a subagent reached a
/// terminal state. The model generates the user-facing reply from this real
/// state; the host never fabricates assistant text.
fn agent_wake_event(record: &AgentRecord) -> Option<String> {
    let role = bounded_redacted(&record.role, 32);
    let native_role = bounded_redacted(&record.native_role, 32);
    let role_label = format!("{role}，原生角色 {native_role}");
    let goal = bounded_redacted(&record.goal_summary, 160);
    let goal = if goal.is_empty() {
        "（未记录目标摘要）".to_string()
    } else {
        goal
    };
    match record.state.as_str() {
        "completed" => {
            let result = record
                .result_summary
                .as_deref()
                .map(|text| bounded_redacted(text, 900))
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| "（子代理没有返回文本结果）".to_string());
            Some(store::truncate_chars(
                &format!(
                    "【宿主事件】子代理（{role_label}）已完成任务：{goal}\n真实结果：{result}\n请根据真实结果用自然语言简短告诉用户；不要编造未返回内容，也不要重复派发。"
                ),
                super::MAX_HOST_EVENT_CHARS,
            ))
        }
        "failed" | "interrupted" => {
            let error = record
                .error
                .as_deref()
                .map(|text| bounded_redacted(text, MAX_AGENT_ERROR_CHARS))
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| format!("子代理结束状态 {}", record.state));
            Some(store::truncate_chars(
                &format!(
                    "【宿主事件】子代理（{role_label}）未能完成任务：{goal}\n失败原因：{error}\n请如实简短告诉用户失败原因和可行下一步；不要声称成功，也不要重复派发相同任务。"
                ),
                super::MAX_HOST_EVENT_CHARS,
            ))
        }
        _ => None,
    }
}

/// One background observer poll for Anvi workspace subagents
/// (ANVI-AGENT-WAKE-01).
///
/// Active runs are ticked outside every coordinator/agent lock so UI commands
/// are never blocked. A terminal tick is applied exactly once under the agent
/// lock (the same transition `agent.wait` uses), and a completed/failed/
/// interrupted transition queues exactly one bounded host event that wakes the
/// main model. Tick errors are logged honestly and never become a terminal
/// state. A disabled or shutting-down host never ticks or wakes.
pub(crate) fn poll_active(superbot: &Superbot, now: i64) -> AgentPollOutcome {
    let mut outcome = AgentPollOutcome::default();
    {
        let inner = superbot.lock();
        if superbot.shutdown.load(std::sync::atomic::Ordering::SeqCst) || !inner.config.enabled {
            return outcome;
        }
    }
    let targets: Vec<(String, String)> = {
        let guard = agent_lock(superbot);
        let Some(runtime) = guard.as_ref() else {
            return outcome;
        };
        runtime
            .agents
            .records
            .iter()
            .filter(|record| is_active_state(&record.state))
            .filter_map(|record| {
                record
                    .run_id
                    .clone()
                    .map(|run_id| (record.agent_id.clone(), run_id))
            })
            .collect()
    };
    if targets.is_empty() {
        return outcome;
    }
    let service = superbot.agent_service();
    let mut progress_changed = false;
    for (agent_id, run_id) in targets {
        outcome.ticked += 1;
        match service.tick(&agent_id, &run_id) {
            Ok(tick) if tick.terminal => {
                let transitioned = {
                    let mut guard = agent_lock(superbot);
                    guard.as_mut().and_then(|runtime| {
                        apply_terminal_tick(runtime, &agent_id, &tick, "agent.observe")
                    })
                };
                if let Some(record) = transitioned {
                    outcome.terminal.push(agent_id.clone());
                    progress_changed = true;
                    if should_wake_on_terminal(&record.state)
                        && !superbot.agent_is_awaited(&agent_id)
                        && host_can_wake(superbot)
                        && let Some(event) = agent_wake_event(&record)
                    {
                        superbot.queue_host_event(&event, now);
                        outcome.woken.push(agent_id);
                    }
                }
            }
            Ok(_) => {
                // The native tick may have advanced binding state/progress;
                // refresh the sidebar without rewriting state.json.
                progress_changed = true;
            }
            Err(error) => {
                outcome.errors += 1;
                let safe = bounded_redacted(&error, MAX_AGENT_ERROR_CHARS);
                superbot
                    .backend
                    .log(&format!("superbot: agent observer tick failed for {agent_id}: {safe}"));
            }
        }
    }
    if progress_changed {
        superbot.backend.emit_anvi_changed();
    }
    outcome
}

/// Re-check shutdown/disable right before queueing a wake so a stop that raced
/// with the observer tick never produces a new model turn.
fn host_can_wake(superbot: &Superbot) -> bool {
    let inner = superbot.lock();
    !superbot.shutdown.load(std::sync::atomic::Ordering::SeqCst) && inner.config.enabled
}

fn wait(
    superbot: &std::sync::Arc<Superbot>,
    args: &Value,
) -> Result<HandlerOutput, String> {
    let agent_id = optional_text(args, "agentId")?
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    if let Some(id) = &agent_id {
        validate_id_text(id, "agentId", 128)?;
    }
    let after_seq = optional_u64(args, "afterSeq")?.unwrap_or(0);
    let timeout_ms = optional_u64(args, "timeoutMs")?
        .unwrap_or(0)
        .min(MAX_AGENT_WAIT_TIMEOUT_MS);
    ensure_agent_runtime(superbot);
    // Tell the background observer which active ids this wait is already
    // observing, so a terminal transition it happens to make concurrently is
    // reported through the wait result instead of a second host wake.
    let awaited: Vec<String> = if timeout_ms == 0 {
        Vec::new()
    } else {
        let guard = agent_lock(superbot);
        guard
            .as_ref()
            .map(|runtime| {
                runtime
                    .agents
                    .records
                    .iter()
                    .filter(|record| !is_terminal_agent_state(&record.state))
                    .filter(|record| {
                        agent_id
                            .as_deref()
                            .is_none_or(|id| record.agent_id == id)
                    })
                    .map(|record| record.agent_id.clone())
                    .collect()
            })
            .unwrap_or_default()
    };
    superbot.agent_wait_begin(&awaited);
    let _wait_guard = AgentWaitGuard {
        superbot: superbot.as_ref(),
        ids: awaited,
    };
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut ticks = 0usize;
    let snapshot = loop {
        let collected = {
            let guard = agent_lock(superbot);
            let Some(runtime) = guard.as_ref() else {
                return Err("Anvi 工具运行时不可用".to_string());
            };
            let hub = &runtime.agents;
            let records: Vec<AgentRecord> = match &agent_id {
                Some(id) => match hub.record(id) {
                    Some(record) => vec![record.clone()],
                    None => return Err(format!("未找到子代理 {id}")),
                },
                None => hub.records.clone(),
            };
            let terminal = records.iter().all(|record| is_terminal_agent_state(&record.state));
            let messages = hub.inbox_messages(after_seq, agent_id.as_deref());
            WaitSnapshot {
                records,
                messages,
                after_seq,
                latest_seq: hub.bus.latest_seq(),
                timed_out: false,
                terminal,
            }
        };
        if collected.terminal {
            let mut done = collected;
            done.timed_out = false;
            break done;
        }
        if timeout_ms == 0 || Instant::now() >= deadline {
            let mut done = collected;
            done.timed_out = true;
            break done;
        }
        let poll_targets: Vec<(String, String)> = collected
            .records
            .iter()
            .filter(|record| !is_terminal_agent_state(&record.state))
            .filter_map(|record| {
                record
                    .run_id
                    .as_ref()
                    .map(|run_id| (record.agent_id.clone(), run_id.clone()))
            })
            .collect();
        for (id, run_id) in poll_targets {
            ticks += 1;
            let service = superbot.agent_service();
            match service.tick(&id, &run_id) {
                Ok(tick) => {
                    if tick.terminal {
                        let mut guard = agent_lock(superbot);
                        if let Some(runtime) = guard.as_mut() {
                            let _ = apply_terminal_tick(runtime, &id, &tick, "agent.wait");
                        }
                    }
                }
                Err(error) => {
                    return Err(format!(
                        "观察子代理 {id} 失败：{}",
                        bounded_redacted(&error, MAX_AGENT_ERROR_CHARS)
                    ));
                }
            }
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            continue;
        }
        std::thread::sleep(Duration::from_millis(WAIT_POLL_MS).min(remaining));
    };
    Ok(wait_output(&agent_id, &snapshot, ticks))
}

/// Removes the awaited agent ids when the wait call exits (including errors).
struct AgentWaitGuard<'a> {
    superbot: &'a Superbot,
    ids: Vec<String>,
}

impl Drop for AgentWaitGuard<'_> {
    fn drop(&mut self) {
        self.superbot.agent_wait_end(&self.ids);
    }
}

struct WaitSnapshot {
    records: Vec<AgentRecord>,
    messages: Vec<AgentMessage>,
    after_seq: u64,
    latest_seq: u64,
    timed_out: bool,
    terminal: bool,
}

fn wait_output(agent_id: &Option<String>, snapshot: &WaitSnapshot, ticks: usize) -> HandlerOutput {
    let page: Vec<&AgentMessage> = snapshot
        .messages
        .iter()
        .rev()
        .take(WAIT_MESSAGE_PAGE)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let cursor = page
        .last()
        .map(|message| message.seq)
        .unwrap_or(snapshot.after_seq);
    let messages: Vec<Value> = page
        .iter()
        .map(|message| {
            json!({
                "seq": message.seq,
                "id": message.id,
                "from": message.from.as_str(),
                "to": message.to.as_str(),
                "kind": message.kind.as_str(),
                "at": message.at,
                "taskId": message.task_id,
                "body": redact::sanitize_text(&message.body, WAIT_MESSAGE_PREVIEW_CHARS),
            })
        })
        .collect();
    let mut value = json!({
        "cursor": cursor,
        "latestSeq": snapshot.latest_seq,
        "messages": messages,
        "messageCount": snapshot.messages.len(),
        "timedOut": snapshot.timed_out,
        "ticks": ticks,
    });
    let summary;
    if let Some(id) = agent_id {
        let Some(record) = snapshot.records.first() else {
            return HandlerOutput::trusted(
                format!("未找到子代理 {id}"),
                Some(super::work_tools::bounded_json(&value, 8_000)),
            );
        };
        value["agentId"] = json!(record.agent_id);
        value["role"] = json!(record.role);
        value["nativeRole"] = json!(record.native_role);
        value["state"] = json!(record.state);
        value["runId"] = json!(record.run_id);
        value["result"] = json!(record.result_summary);
        value["error"] = json!(record.error);
        summary = format!(
            "子代理 {} 状态 {}；新消息 {} 条{}",
            record.agent_id,
            record.state,
            snapshot.messages.len(),
            if snapshot.timed_out {
                "（等待超时，仍在运行）"
            } else {
                ""
            }
        );
    } else {
        let agents: Vec<Value> = snapshot
            .records
            .iter()
            .map(|record| {
                json!({
                    "agentId": record.agent_id,
                    "role": record.role,
                    "nativeRole": record.native_role,
                    "state": record.state,
                    "runId": record.run_id,
                    "result": record.result_summary,
                    "error": record.error,
                })
            })
            .collect();
        let active = snapshot
            .records
            .iter()
            .filter(|record| !is_terminal_agent_state(&record.state))
            .count();
        value["agents"] = json!(agents);
        summary = format!(
            "子代理 {} 个（活跃 {}）；新消息 {} 条{}",
            snapshot.records.len(),
            active,
            snapshot.messages.len(),
            if snapshot.timed_out { "（等待超时）" } else { "" }
        );
    }
    HandlerOutput::trusted(summary, Some(super::work_tools::bounded_json(&value, 8_000)))
}

fn send(superbot: &std::sync::Arc<Superbot>, args: &Value) -> Result<HandlerOutput, String> {
    let agent_id = validate_id_text(required_text(args, "agentId")?, "agentId", 128)?;
    let message_raw = required_text(args, "message")?;
    let message = store::clean_text(message_raw.trim(), 4_096);
    if message.is_empty() {
        return Err("agent.send 的 message 不能为空".to_string());
    }
    let body = bounded_redacted(&message, 4_000);
    let kind_raw = optional_text(args, "kind")?.unwrap_or("request");
    let kind = MessageKind::from_label(kind_raw.trim())
        .ok_or_else(|| format!("agent.send 的 kind 无效：{kind_raw}"))?;
    let task_id = match optional_text(args, "taskId")? {
        Some(raw) => Some(validate_id_text(raw, "taskId", 128)?),
        None => None,
    };
    ensure_agent_runtime(superbot);
    let (snapshot, run_id) = {
        let guard = agent_lock(superbot);
        let Some(runtime) = guard.as_ref() else {
            return Err("Anvi 工具运行时不可用".to_string());
        };
        let Some(record) = runtime.agents.record(&agent_id) else {
            return Err(format!("未找到子代理 {agent_id}"));
        };
        (record.clone(), record.run_id.clone())
    };
    if kind == MessageKind::Stop {
        if is_terminal_agent_state(&snapshot.state) {
            let mut guard = agent_lock(superbot);
            if let Some(runtime) = guard.as_mut() {
                let seq = runtime
                    .agents
                    .command_subagent(&agent_id, kind, &body, task_id.as_deref())
                    .map(|msg| msg.seq)
                    .ok();
                if let Some(workspace) = runtime.workspace.as_ref() {
                    let _ = runtime.agents.persist(workspace);
                }
                if let Some(workspace) = runtime.workspace.as_mut() {
                    append_agent_message_event(
                        workspace,
                        &agent_id,
                        "anvi",
                        &format!("subagent:{agent_id}"),
                        kind,
                        seq.unwrap_or(0),
                        &body,
                    );
                }
            }
            let value = json!({
                "agentId": agent_id,
                "kind": "stop",
                "stopped": false,
                "alreadyTerminal": true,
                "state": snapshot.state,
                "runId": run_id,
            });
            return Ok(HandlerOutput::trusted(
                format!("子代理 {agent_id} 已处于终态 {}，未重复停止", snapshot.state),
                Some(super::work_tools::bounded_json(&value, 8_000)),
            ));
        }
        return stop_agent(superbot, &agent_id, &body);
    }
    let mut guard = agent_lock(superbot);
    let Some(runtime) = guard.as_mut() else {
        return Err("Anvi 工具运行时不可用".to_string());
    };
    let msg = runtime
        .agents
        .command_subagent(&agent_id, kind, &body, task_id.as_deref())?;
    let now = unix_ms();
    if let Some(record) = runtime.agents.record_mut(&agent_id) {
        record.updated_at = now;
    }
    if let Some(workspace) = runtime.workspace.as_ref() {
        let _ = runtime.agents.persist(workspace);
    }
    if let Some(workspace) = runtime.workspace.as_mut() {
        append_agent_message_event(
            workspace,
            &agent_id,
            "anvi",
            &format!("subagent:{agent_id}"),
            msg.kind,
            msg.seq,
            &body,
        );
    }
    let running = !is_terminal_agent_state(&snapshot.state);
    let delivery_note = if running {
        "消息已写入共享 MessageBus 队列；原生子代理没有运行中 steer/上下文注入通道，因此不会实时进入它当前上下文（appliedToRunningSubagent=false），主 Agent 可通过 agent.wait 读取总线历史"
    } else {
        "子代理已处于终态：消息只记录到共享 MessageBus/事件，供主 Agent 后续读取"
    };
    let value = json!({
        "agentId": agent_id,
        "kind": kind.as_str(),
        "seq": msg.seq,
        "state": snapshot.state,
        "runId": run_id,
        "delivered": "queued_in_bus",
        "appliedToRunningSubagent": false,
        "note": delivery_note,
    });
    Ok(HandlerOutput::trusted(
        format!(
            "消息已写入共享消息总线（seq={}，kind={}）；未实时注入运行中的原生子代理",
            msg.seq,
            kind.as_str()
        ),
        Some(super::work_tools::bounded_json(&value, 8_000)),
    ))
}

fn stop(superbot: &std::sync::Arc<Superbot>, args: &Value) -> Result<HandlerOutput, String> {
    let agent_id = validate_id_text(required_text(args, "agentId")?, "agentId", 128)?;
    let reason = match optional_text(args, "reason")? {
        Some(raw) => bounded_redacted(raw, 400),
        None => "主 Agent 请求停止该子代理".to_string(),
    };
    ensure_agent_runtime(superbot);
    let snapshot = {
        let guard = agent_lock(superbot);
        let Some(runtime) = guard.as_ref() else {
            return Err("Anvi 工具运行时不可用".to_string());
        };
        runtime
            .agents
            .record(&agent_id)
            .cloned()
            .ok_or_else(|| format!("未找到子代理 {agent_id}"))?
    };
    if is_terminal_agent_state(&snapshot.state) {
        let value = json!({
            "agentId": agent_id,
            "stopped": false,
            "alreadyTerminal": true,
            "state": snapshot.state,
            "runId": snapshot.run_id,
        });
        return Ok(HandlerOutput::trusted(
            format!("子代理 {agent_id} 已处于终态 {}，无需停止", snapshot.state),
            Some(super::work_tools::bounded_json(&value, 8_000)),
        ));
    }
    stop_agent(superbot, &agent_id, &reason)
}

fn stop_agent(
    superbot: &std::sync::Arc<Superbot>,
    agent_id: &str,
    reason: &str,
) -> Result<HandlerOutput, String> {
    let snapshot = {
        let guard = agent_lock(superbot);
        let Some(runtime) = guard.as_ref() else {
            return Err("Anvi 工具运行时不可用".to_string());
        };
        runtime
            .agents
            .record(agent_id)
            .cloned()
            .ok_or_else(|| format!("未找到子代理 {agent_id}"))?
    };
    let service = superbot.agent_service();
    let requested_agent = agent_id.to_string();
    let run_id = snapshot.run_id.clone();
    let reason_for_call = reason.to_string();
    let cancel_run = run_id.clone();
    let outcome = call_with_timeout(AGENT_CANCEL_TIMEOUT_MS, "agent.stop", move || {
        service.cancel(&requested_agent, cancel_run.as_deref(), &reason_for_call)
    });
    match outcome {
        Ok(()) => {
            let mut guard = agent_lock(superbot);
            let Some(runtime) = guard.as_mut() else {
                return Err("Anvi 工具运行时不可用".to_string());
            };
            let now = unix_ms();
            if let Some(record) = runtime.agents.record_mut(agent_id) {
                if !is_terminal_agent_state(&record.state) {
                    record.state = "stopped".to_string();
                    record.result_summary = None;
                    record.error = Some(reason.to_string());
                }
                record.updated_at = now;
            }
            let updated = runtime.agents.record(agent_id).cloned();
            if let Some(workspace) = runtime.workspace.as_ref() {
                let _ = runtime.agents.persist(workspace);
            }
            if let (Some(workspace), Some(updated)) = (runtime.workspace.as_mut(), updated.as_ref()) {
                append_task_status_event(workspace, updated, "agent.stop");
            }
            let command_seq = runtime
                .agents
                .command_subagent(agent_id, MessageKind::Stop, reason, None)
                .map(|msg| msg.seq)
                .ok();
            if let Some(workspace) = runtime.workspace.as_mut() {
                append_agent_message_event(
                    workspace,
                    agent_id,
                    "anvi",
                    &format!("subagent:{agent_id}"),
                    MessageKind::Stop,
                    command_seq.unwrap_or(0),
                    reason,
                );
            }
            let body = format!("已停止子代理（agentId={agent_id}）：{reason}");
            let notify_seq = runtime
                .agents
                .notify_subagent(agent_id, MessageKind::Notify, &body)
                .map(|msg| msg.seq);
            if let Some(workspace) = runtime.workspace.as_mut() {
                append_agent_message_event(
                    workspace,
                    agent_id,
                    &format!("subagent:{agent_id}"),
                    "anvi",
                    MessageKind::Notify,
                    notify_seq.unwrap_or(0),
                    &body,
                );
            }
            let value = json!({
                "agentId": agent_id,
                "stopped": true,
                "alreadyTerminal": false,
                "state": "stopped",
                "runId": run_id,
                "reason": reason,
                "commandSeq": command_seq,
            });
            Ok(HandlerOutput::trusted(
                format!("已停止子代理 {agent_id}（真实取消链路已执行）"),
                Some(super::work_tools::bounded_json(&value, 8_000)),
            ))
        }
        Err(error) => Err(format!(
            "停止子代理 {agent_id} 失败：{}",
            bounded_redacted(&error, MAX_AGENT_ERROR_CHARS)
        )),
    }
}

fn append_task_status_event(workspace: &mut WorkspaceStore, record: &AgentRecord, source: &str) {
    let payload = json!({
        "kind": "anvi_agent",
        "agentId": redact::sanitize_inline(&record.agent_id, 128),
        "agent": format!("subagent:{}", redact::sanitize_inline(&record.agent_id, 96)),
        "role": redact::sanitize_inline(&record.role, 32),
        "nativeRole": redact::sanitize_inline(&record.native_role, 32),
        "status": redact::sanitize_inline(&record.state, 32),
        "state": redact::sanitize_inline(&record.state, 32),
        "runId": record.run_id.as_deref().map(|id| redact::sanitize_inline(id, 128)),
        "goalSummary": redact::sanitize_text(&record.goal_summary, 160),
        "resultSummary": record.result_summary.as_deref().map(|text| redact::sanitize_summary(text, 400)),
        "error": record.error.as_deref().map(|text| redact::sanitize_summary(text, 240)),
        "source": source,
        "updatedAt": record.updated_at,
    });
    if let Ok(draft) = EventDraft::new(EventKind::TaskStatus, AgentId::host(), payload) {
        let _ = workspace.append_event(draft);
    }
}

#[allow(clippy::too_many_arguments)]
fn append_agent_message_event(
    workspace: &mut WorkspaceStore,
    agent_id: &str,
    from: &str,
    to: &str,
    kind: MessageKind,
    seq: u64,
    body: &str,
) {
    let payload = json!({
        "agentId": redact::sanitize_inline(agent_id, 128),
        "from": redact::sanitize_inline(from, 128),
        "to": redact::sanitize_inline(to, 128),
        "kind": kind.as_str(),
        "seq": seq,
        "summary": redact::sanitize_summary(body, 240),
    });
    if let Ok(draft) = EventDraft::new(EventKind::AgentMessage, AgentId::host(), payload) {
        let _ = workspace.append_event(draft);
    }
}

/// Read-only summary of bounded subagent records for `workspace_summary`.
pub(crate) fn snapshot_value(hub: &AgentHub) -> Value {
    let active = hub.active_count();
    let start = hub.records.len().saturating_sub(8);
    let agents: Vec<Value> = hub
        .records
        .iter()
        .skip(start)
        .map(|record| {
            json!({
                "agentId": record.agent_id,
                "role": record.role,
                "nativeRole": record.native_role,
                "state": record.state,
                "runId": record.run_id,
            })
        })
        .collect();
    json!({
        "count": hub.records.len(),
        "active": active,
        "agents": agents,
    })
}
