//! Host handlers for the Anvi main agent's workspace, plan, task and
//! user-question tools.
//!
//! Every handler receives arguments already validated against the
//! `anvil_agent` builtin tool schema and returns bounded, redacted output or a
//! structured error. Nothing here invents results: workspace/plan writes go
//! through `anvil_agent::WorkspaceStore`, tasks come from the live coordinator
//! state, memory goes through the existing host memory recall plus a bounded
//! workspace file keyword search. Multi-agent and schedule tools live in
//! [`super::agents`] and [`super::schedule_service`] respectively.

use std::collections::HashSet;
use std::sync::Arc;

use anvil_agent::events::EventKind;
use anvil_agent::plan::{MAX_PLAN_STEPS, PlanStatus, PlanStep, StepStatus};
use anvil_agent::redact;
use anvil_agent::workspace::WorkspaceStore;
use anvil_agent::{AgentId, EventDraft};
use serde_json::{Value, json};

use super::store;
use super::{Backend, Superbot, goal_snapshot_value, pending_values};

/// Result of one host work-tool handler before it is wrapped into an
/// `anvil_agent::ToolResult`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HandlerOutput {
    pub summary: String,
    pub output: Option<String>,
    /// True for external/webpage content that must be fenced as untrusted.
    pub untrusted: bool,
}

impl HandlerOutput {
    pub(crate) fn trusted(summary: impl Into<String>, output: Option<String>) -> Self {
        Self {
            summary: summary.into(),
            output,
            untrusted: false,
        }
    }

    pub(crate) fn untrusted(summary: impl Into<String>, output: Option<String>) -> Self {
        Self {
            summary: summary.into(),
            output,
            untrusted: true,
        }
    }
}

/// Redact sensitive keys and serialize one JSON value under a byte bound. When
/// the value is too large the output stays valid JSON with a bounded preview.
pub(crate) fn bounded_json(value: &Value, max_bytes: usize) -> String {
    let redacted = redact::redact_value(value);
    let serialized = serde_json::to_string(&redacted).unwrap_or_else(|_| "null".to_string());
    if serialized.len() <= max_bytes {
        return serialized;
    }
    let preview_budget = max_bytes.saturating_sub(64);
    let preview = redact::truncate_utf8(&serialized, preview_budget).to_string();
    serde_json::to_string(&json!({
        "truncated": true,
        "preview": preview,
    }))
    .unwrap_or_else(|_| "{\"truncated\":true}".to_string())
}

/// Short bounded summary for one structured backend/handler value.
pub(crate) fn summarize_value(value: &Value, fallback: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for key in ["summary", "status", "title", "reason", "detail"] {
        if let Some(text) = value.get(key).and_then(Value::as_str) {
            let cleaned = store::clean_text(text, 120);
            if !cleaned.is_empty() {
                parts.push(format!("{key}={cleaned}"));
            }
        }
    }
    if parts.is_empty() {
        return store::clean_text(fallback, 200);
    }
    store::clean_text(&parts.join("；"), 300)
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

/// `workspace.read`: bounded UTF-8 read through the confined workspace store.
pub(crate) fn workspace_read(
    workspace: &WorkspaceStore,
    args: &Value,
) -> Result<HandlerOutput, String> {
    let path = required_text(args, "path")?.trim();
    if path.is_empty() {
        return Err("workspace.read 的 path 不能为空".to_string());
    }
    let content = workspace
        .read_file(path)
        .map_err(|error| format!("{}: {}", error.code(), error.detail()))?;
    let chars = content.chars().count();
    let bounded = redact::truncate_with_ellipsis(&content, 8_000);
    let summary = if bounded.len() < content.len() {
        format!("读取文件 {path}（{chars} 字符，输出已截断）")
    } else {
        format!("读取文件 {path}（{chars} 字符）")
    };
    Ok(HandlerOutput::trusted(summary, Some(bounded)))
}

/// `workspace.write`: atomic confined write plus one `workspace_change` event.
pub(crate) fn workspace_write(
    workspace: &mut WorkspaceStore,
    args: &Value,
) -> Result<HandlerOutput, String> {
    let path = required_text(args, "path")?.trim();
    if path.is_empty() {
        return Err("workspace.write 的 path 不能为空".to_string());
    }
    let content = required_text(args, "content")?;
    workspace
        .write_file(path, content)
        .map_err(|error| format!("{}: {}", error.code(), error.detail()))?;
    let bytes = content.len();
    let draft = EventDraft::new(
        EventKind::WorkspaceChange,
        AgentId::anvi(),
        json!({
            "action": "write",
            "path": path,
            "bytes": bytes,
            "chars": content.chars().count(),
        }),
    )
    .map_err(|error| format!("{}: {}", error.code(), error.detail()))?;
    workspace
        .append_event(draft)
        .map_err(|error| format!("文件已写入但事件记录失败：{}", error.code()))?;
    Ok(HandlerOutput::trusted(
        format!("已写入工作区文件 {path}（{bytes} 字节）"),
        None,
    ))
}

/// `workspace.list`: bounded sorted relative file listing.
pub(crate) fn workspace_list(
    workspace: &WorkspaceStore,
    _args: &Value,
) -> Result<HandlerOutput, String> {
    let files = workspace
        .list_files()
        .map_err(|error| format!("{}: {}", error.code(), error.detail()))?;
    let output = bounded_json(&json!({ "files": files }), 8_000);
    Ok(HandlerOutput::trusted(
        format!("工作区文件 {} 个", files.len()),
        Some(output),
    ))
}

/// `plan.get`: persistent plan plus progress summary.
pub(crate) fn plan_get(workspace: &WorkspaceStore, _args: &Value) -> Result<HandlerOutput, String> {
    let plan = workspace
        .load_plan()
        .map_err(|error| format!("{}: {}", error.code(), error.detail()))?;
    let progress = plan.progress();
    let output = bounded_json(&serde_json::to_value(&plan).unwrap_or(Value::Null), 8_000);
    Ok(HandlerOutput::trusted(
        format!(
            "计划状态 {}，进度 {}/{}（{}%）",
            plan.status.as_str(),
            progress.done,
            progress.total,
            progress.percent
        ),
        Some(output),
    ))
}

fn parse_plan_status(raw: &str) -> Result<PlanStatus, String> {
    let normalized = raw.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "active" | "in_progress" | "in-progress" | "running" | "ongoing" | "started"
        | "pending" | "planned" | "not_started" | "not-started" => Ok(PlanStatus::Active),
        "done" | "complete" | "completed" | "finished" | "succeeded" | "success"
        | "resolved" | "cancelled" | "canceled" | "stopped" | "aborted" => {
            Ok(PlanStatus::Done)
        }
        "blocked" | "stuck" | "waiting" | "error" | "errored" | "failed" => {
            Ok(PlanStatus::Blocked)
        }
        "paused" | "on_hold" | "on-hold" | "hold" | "suspended" => Ok(PlanStatus::Paused),
        _ => Err(format!(
            "计划状态无效：{}；只允许 active/done/blocked/paused（常见别名 completed/complete→done、in_progress/running→active）",
            store::clean_text(&normalized, 40)
        )),
    }
}

fn parse_step_status(raw: &str) -> Result<StepStatus, String> {
    let normalized = raw.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "todo" | "pending" | "not_started" | "not-started" | "to_do" | "to-do"
        | "planned" | "queued" | "open" | "new" => Ok(StepStatus::Todo),
        "doing" | "in_progress" | "in-progress" | "running" | "active" | "started"
        | "current" | "working" => Ok(StepStatus::Doing),
        "done" | "complete" | "completed" | "finished" | "succeeded" | "success"
        | "resolved" | "ok" => Ok(StepStatus::Done),
        "blocked" | "stuck" | "waiting" | "error" | "errored" | "failed" => {
            Ok(StepStatus::Blocked)
        }
        "skipped" | "skip" | "cancelled" | "canceled" | "not_applicable"
        | "not-applicable" | "n/a" | "na" | "dropped" => Ok(StepStatus::Skipped),
        _ => Err(format!(
            "步骤状态无效：{}；只允许 todo/doing/done/blocked/skipped（常见别名 completed/complete→done、in_progress/running→doing、pending→todo、cancelled→skipped）",
            store::clean_text(&normalized, 40)
        )),
    }
}

fn parse_step_id(raw: &str) -> Result<Option<String>, String> {
    let id = store::clean_text(raw, 128);
    if id.is_empty() {
        return Ok(None);
    }
    let valid = id.len() <= 128
        && id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.' | ':'));
    if !valid {
        return Err("计划步骤的 id 只能包含 ASCII 字母、数字或 - _ . :（或省略由宿主生成）".into());
    }
    Ok(Some(id))
}

fn parse_step_title(entry: &serde_json::Map<String, Value>) -> Result<String, String> {
    let title = match entry.get("title") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) => Some(store::clean_text(raw, 512)),
        Some(_) => return Err("计划步骤的 title 必须是字符串".to_string()),
    };
    let text = match entry.get("text") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) => Some(store::clean_text(raw, 512)),
        Some(_) => return Err("计划步骤的 text 必须是字符串".to_string()),
    };
    match (title.filter(|value| !value.is_empty()), text.filter(|value| !value.is_empty())) {
        (Some(title), _) => Ok(title),
        (None, Some(text)) => Ok(text),
        (None, None) => Err("计划步骤缺少非空标题：title 或 text 至少提供一个".to_string()),
    }
}

fn parse_steps(args: &Value, now_ms: u64) -> Result<Option<Vec<PlanStep>>, String> {
    let Some(raw_steps) = args.get("steps") else {
        return Ok(None);
    };
    if raw_steps.is_null() {
        return Ok(None);
    }
    let items = raw_steps
        .as_array()
        .ok_or_else(|| "plan.update 的 steps 必须是数组".to_string())?;
    if items.is_empty() {
        return Err("plan.update 的 steps 不能为空数组；要保留现有步骤请省略 steps".to_string());
    }
    if items.len() > MAX_PLAN_STEPS {
        return Err(format!("plan.update 的 steps 超过上限 {MAX_PLAN_STEPS}"));
    }
    // First pass validates every field and records explicit ids so generated
    // `sN` ids never collide with a model-supplied id.
    struct ParsedStep {
        id: Option<String>,
        title: String,
        status: StepStatus,
        note: String,
    }
    let mut explicit_ids: HashSet<String> = HashSet::new();
    let mut parsed: Vec<ParsedStep> = Vec::with_capacity(items.len());
    for item in items {
        let entry = item
            .as_object()
            .ok_or_else(|| "plan.update 的步骤必须是对象".to_string())?;
        let id = match entry.get("id") {
            None | Some(Value::Null) => None,
            Some(Value::String(raw)) => parse_step_id(raw)?,
            Some(_) => return Err("计划步骤的 id 必须是字符串".to_string()),
        };
        if let Some(id) = &id
            && !explicit_ids.insert(id.clone())
        {
            return Err(format!("计划步骤 id 重复：{id}"));
        }
        let title = parse_step_title(entry)?;
        let status = match entry.get("status") {
            None | Some(Value::Null) => StepStatus::Todo,
            Some(Value::String(raw)) => parse_step_status(raw)?,
            Some(_) => return Err("计划步骤的 status 必须是字符串".to_string()),
        };
        let note = match entry.get("note") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(raw)) => store::clean_text(raw, 2_048),
            Some(_) => return Err("计划步骤的 note 必须是字符串".to_string()),
        };
        parsed.push(ParsedStep {
            id,
            title,
            status,
            note,
        });
    }
    let mut next_auto = 1u64;
    let mut steps = Vec::with_capacity(parsed.len());
    for step in parsed {
        let id = match step.id {
            Some(id) => id,
            None => loop {
                let candidate = format!("s{next_auto}");
                next_auto = next_auto.saturating_add(1);
                if !explicit_ids.contains(&candidate)
                    && !steps.iter().any(|existing: &PlanStep| existing.id == candidate)
                {
                    break candidate;
                }
            },
        };
        steps.push(PlanStep {
            id,
            title: step.title,
            status: step.status,
            note: step.note,
            updated_at: now_ms,
        });
    }
    Ok(Some(steps))
}

/// `plan.update`: validate, persist and event the updated persistent plan. At
/// least one of `goal`, `status` or `steps` must be present; omitted fields
/// keep their current value (and omitted `steps` keeps existing steps).
pub(crate) fn plan_update(
    workspace: &mut WorkspaceStore,
    args: &Value,
    now_ms: u64,
) -> Result<HandlerOutput, String> {
    let goal = optional_text(args, "goal")?;
    let status_raw = optional_text(args, "status")?;
    let steps = parse_steps(args, now_ms)?;
    if goal.is_none() && status_raw.is_none() && steps.is_none() {
        return Err("plan.update 至少需要 goal/status/steps 之一".to_string());
    }
    let mut plan = workspace
        .load_plan()
        .map_err(|error| format!("{}: {}", error.code(), error.detail()))?;
    if let Some(goal) = goal {
        plan.goal = store::clean_text(goal, 4_096);
    }
    if let Some(raw) = status_raw {
        plan.status = parse_plan_status(raw)?;
    }
    if let Some(steps) = steps {
        plan.steps = steps;
    }
    plan.updated_at = plan
        .updated_at
        .max(plan.created_at)
        .max(now_ms)
        .max(plan.steps.iter().map(|step| step.updated_at).max().unwrap_or(0));
    let saved = workspace
        .update_plan(&plan)
        .map_err(|error| format!("{}: {}", error.code(), error.detail()))?;
    let draft = saved
        .event_draft(&AgentId::anvi())
        .map_err(|error| format!("{}: {}", error.code(), error.detail()))?;
    workspace
        .append_event(draft)
        .map_err(|error| format!("计划已保存但事件记录失败：{}", error.code()))?;
    let progress = saved.progress();
    let output = bounded_json(&serde_json::to_value(&saved).unwrap_or(Value::Null), 8_000);
    Ok(HandlerOutput::trusted(
        format!(
            "计划已更新：状态 {}，步骤 {}，进度 {}/{}",
            saved.status.as_str(),
            saved.steps.len(),
            progress.done,
            progress.total
        ),
        Some(output),
    ))
}

fn safe_approval_value(approval: &super::ApprovalRecord) -> Value {
    json!({
        "id": approval.id,
        "title": approval.title,
        "preview": store::clean_text(&approval.preview, 240),
        "expiresAt": approval.expires_at,
        "createdAt": approval.created_at,
    })
}

/// `task.list`: bounded public snapshot of coordinator tasks, approvals, goals
/// and pending decisions. No prepared tokens, credentials or hidden state.
pub(crate) fn task_list(superbot: &Arc<Superbot>, args: &Value) -> Result<HandlerOutput, String> {
    let filter = optional_text(args, "status")?
        .map(str::trim)
        .filter(|status| !status.is_empty());
    let inner = superbot.lock();
    let mut tasks: Vec<Value> = inner
        .tasks
        .iter()
        .filter(|task| filter.is_none_or(|status| task.status == status))
        .rev()
        .take(20)
        .map(|task| serde_json::to_value(task).unwrap_or(Value::Null))
        .collect();
    tasks.reverse();
    let approvals: Vec<Value> = inner
        .approvals
        .iter()
        .rev()
        .take(10)
        .map(safe_approval_value)
        .collect();
    let goals: Vec<Value> = inner
        .goals
        .iter()
        .rev()
        .take(10)
        .map(goal_snapshot_value)
        .collect();
    let mut pending = pending_values(&inner);
    if pending.len() > 10 {
        let skip = pending.len() - 10;
        pending = pending.into_iter().skip(skip).collect();
    }
    let value = json!({
        "tasks": tasks,
        "approvals": approvals,
        "goals": goals,
        "pending": pending,
    });
    let output = bounded_json(&value, 8_000);
    Ok(HandlerOutput::trusted(
        format!(
            "任务 {} 个、待审批 {} 个、长期目标 {} 个、未决事项 {} 个",
            tasks.len(),
            approvals.len(),
            goals.len(),
            pending.len()
        ),
        Some(output),
    ))
}

/// `task.get`: fetch one public task/approval/pending/goal record by id.
pub(crate) fn task_get(superbot: &Arc<Superbot>, args: &Value) -> Result<HandlerOutput, String> {
    let id = required_text(args, "taskId")?.trim();
    if id.is_empty() {
        return Err("task.get 的 taskId 不能为空".to_string());
    }
    let inner = superbot.lock();
    if let Some(task) = inner.tasks.iter().find(|task| task.id == id) {
        let value = json!({
            "kind": "task",
            "task": serde_json::to_value(task).unwrap_or(Value::Null),
        });
        return Ok(HandlerOutput::trusted(
            format!("找到任务 {id}（{}）", task.status),
            Some(bounded_json(&value, 8_000)),
        ));
    }
    if let Some(approval) = inner.approvals.iter().find(|item| item.id == id) {
        let value = json!({
            "kind": "approval",
            "approval": safe_approval_value(approval),
        });
        return Ok(HandlerOutput::trusted(
            format!("找到待审批 {id}"),
            Some(bounded_json(&value, 8_000)),
        ));
    }
    if let Some(goal) = inner.goals.iter().find(|goal| goal.id == id) {
        let value = json!({
            "kind": "goal",
            "goal": goal_snapshot_value(goal),
        });
        return Ok(HandlerOutput::trusted(
            format!("找到长期目标 {id}"),
            Some(bounded_json(&value, 8_000)),
        ));
    }
    if let Some(pending) = inner.pending.iter().find(|item| item.id == id) {
        let value = json!({
            "kind": "pending",
            "pending": {
                "id": pending.id,
                "title": pending.title,
                "background": store::clean_text(&pending.background, 300),
                "options": pending.options,
                "next": pending.next,
                "at": pending.at,
            },
        });
        return Ok(HandlerOutput::trusted(
            format!("找到未决事项 {id}"),
            Some(bounded_json(&value, 8_000)),
        ));
    }
    Err(format!("未找到任务/审批/目标/未决事项 {id}"))
}

/// `ask_user`: create a real pending decision card in the trusted UI state and
/// report its host id back to the model. Choices default to a safe single
/// continuation option; the user can always answer in natural language.
pub(crate) fn ask_user(
    superbot: &Arc<Superbot>,
    args: &Value,
    at: i64,
) -> Result<HandlerOutput, String> {
    let question = store::clean_text(required_text(args, "question")?, 2_048);
    if question.is_empty() {
        return Err("ask_user 的 question 不能为空".to_string());
    }
    let mut options: Vec<String> = match args.get("choices") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(|text| store::clean_text(text, 256))
            .filter(|text| !text.is_empty())
            .take(12)
            .collect(),
        Some(_) => return Err("ask_user 的 choices 必须是数组".to_string()),
    };
    if options.is_empty() {
        options.push("继续".to_string());
    }
    let title = store::truncate_chars(&question, 120);
    let next = "等待用户回复".to_string();
    let key = store::pending_key(&title, &question);
    superbot.add_pending(title.clone(), question.clone(), options.clone(), next, at, None);
    let pending_id = {
        let inner = superbot.lock();
        inner
            .pending
            .iter()
            .rev()
            .find(|item| item.key == key)
            .map(|item| item.id.clone())
    };
    let output = bounded_json(
        &json!({
            "status": "pending_question",
            "pendingId": pending_id,
            "question": question,
            "options": options,
        }),
        4_000,
    );
    Ok(HandlerOutput::trusted(
        format!(
            "已记录待用户回答的问题 {}",
            pending_id.as_deref().unwrap_or("pending")
        ),
        Some(output),
    ))
}

/// Parse and validate `memory.search` arguments: non-empty bounded query and
/// optional 1..=50 result limit.
pub(crate) fn memory_query(args: &Value) -> Result<(String, Option<usize>), String> {
    let query = required_text(args, "query")?.trim();
    if query.is_empty() {
        return Err("memory.search 的 query 不能为空".to_string());
    }
    let limit = match args.get("limit") {
        Some(Value::Number(number)) => number
            .as_u64()
            .map(|value| (value.clamp(1, 50)) as usize),
        None | Some(Value::Null) => None,
        Some(_) => return Err("memory.search 的 limit 必须是整数".to_string()),
    };
    Ok((query.to_string(), limit))
}

/// Existing host memory recall, redacted and truncated to the optional limit.
/// Never writes memory: `save_memory` stays on the legacy host action path and
/// executes silently in the coordinator turn without an approval card.
pub(crate) fn memory_context(
    backend: &Arc<dyn Backend>,
    query: &str,
    limit: Option<usize>,
) -> Value {
    let context = backend.context(query);
    let mut value = redact::redact_value(&context);
    if let Some(limit) = limit
        && let Some(memories) = value.get_mut("memories").and_then(Value::as_array_mut)
    {
        memories.truncate(limit);
    }
    value
}

/// Maximum workspace files scanned per `memory.search` call.
const MAX_MEMORY_WORKSPACE_FILES: usize = 24;
/// Maximum keyword hits returned from workspace files.
const MAX_MEMORY_WORKSPACE_HITS: usize = 12;
/// Snippet preview bound per matching line.
const MAX_MEMORY_SNIPPET_CHARS: usize = 160;

/// `memory.search`: read-only recall through the existing bounded host memory
/// context plus a bounded keyword search over workspace files (`memory.md`,
/// plans, notes). Both halves are redacted and bounded; nothing is written.
pub(crate) fn memory_search_output(context: Value, workspace_hits: Vec<Value>) -> Result<HandlerOutput, String> {
    let memories = context
        .get("memories")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let mut value = context;
    if let Some(object) = value.as_object_mut() {
        object.insert("workspaceFiles".to_string(), Value::Array(workspace_hits.clone()));
    } else {
        value = json!({ "context": value, "workspaceFiles": workspace_hits });
    }
    let output = bounded_json(&value, 4_000);
    Ok(HandlerOutput::trusted(
        format!(
            "检索到 {memories} 条相关记忆、{} 处工作区文件匹配",
            workspace_hits.len()
        ),
        Some(output),
    ))
}

/// Bounded, case-insensitive keyword search over workspace files. Tokens are
/// split on whitespace; a line matches when it contains any token. Each hit is
/// a bounded redacted snippet (no whole-file dump).
pub(crate) fn workspace_memory_search(
    workspace: &WorkspaceStore,
    query: &str,
    limit: Option<usize>,
) -> Vec<Value> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|token| token.to_lowercase())
        .filter(|token| !token.is_empty())
        .take(8)
        .collect();
    if tokens.is_empty() {
        return Vec::new();
    }
    let cap = limit
        .unwrap_or(MAX_MEMORY_WORKSPACE_HITS)
        .min(MAX_MEMORY_WORKSPACE_HITS);
    let Ok(files) = workspace.list_files() else {
        return Vec::new();
    };
    let mut hits: Vec<Value> = Vec::new();
    for path in files.into_iter().take(MAX_MEMORY_WORKSPACE_FILES) {
        if hits.len() >= cap {
            break;
        }
        let Ok(content) = workspace.read_file(&path) else {
            continue;
        };
        for (index, line) in content.lines().enumerate() {
            if hits.len() >= cap {
                break;
            }
            let lowered = line.to_lowercase();
            if !tokens.iter().any(|token| lowered.contains(token.as_str())) {
                continue;
            }
            let snippet = store::clean_text(line.trim(), MAX_MEMORY_SNIPPET_CHARS);
            let snippet = super::actions::redact_output(&snippet, MAX_MEMORY_SNIPPET_CHARS);
            hits.push(json!({
                "path": path,
                "line": index + 1,
                "snippet": snippet,
            }));
        }
    }
    hits
}

/// `approval.request`: models cannot self-approve or mint tickets; the host
/// policy layer issues tickets automatically when a target tool requires them.
pub(crate) fn approval_request_guidance(_args: &Value) -> Result<HandlerOutput, String> {
    Err(
        "approval.request 由宿主策略层自动管理：模型不能自批或伪造审批；请直接调用目标工具，由宿主生成审批请求并返回真实结果"
            .to_string(),
    )
}
