//! Sub-agents as files pi already understands.
//!
//! pi has no sub-agents in its core: the official `subagent` extension scans
//! `<agent-dir>/agents/*.md` (and `<cwd>/.pi/agents/*.md` when the caller asks
//! for project scope) and turns every file with a `name` and a `description`
//! into one delegatable agent. The file *is* the interface:
//!
//! ```text
//! ---
//! name: reviewer
//! description: Reviews a diff for correctness and risk
//! tools: read, grep, find, ls
//! model: auto/gpt-6.1-sol        # optional; omitted means "inherit"
//! ---
//!
//! You are a reviewer. Read the diff, then ...
//! ```
//!
//! So the honest way to make an agent created in this app usable is to write
//! that file, not to invent a second registry the runtime has never heard of.
//! Three rules follow from it:
//!
//! 1. **Same directory as pi's own agents.** Anything else is invisible to the
//!    tool, and the model would be picking names that cannot resolve.
//! 2. **Only ever delete files this app wrote.** Each file carries `anvil: <id>`
//!    in its front matter; pi ignores the key. A file without it belongs to the
//!    user or to pi's example, and stays even when no agent row points at it.
//! 3. **The description is the selection input.** The tool's schema does not
//!    carry a roster, so the parent model only knows which agents exist if its
//!    prompt says so — [`roster`] builds that block from the same files, which
//!    keeps this app's agents and pi's own on one list.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::Result;

/// Front-matter key that marks a file as written by this app.
pub const MARKER: &str = "anvil";

/// One agent row that should be reachable by the `subagent` tool.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeclaredAgent {
    /// Catalog id; the ownership key. Never shown to the runtime.
    pub id: String,
    /// pi agent name (the `agent:` argument), unique inside the directory.
    pub slug: String,
    /// Display name, used when the description is empty.
    pub title: String,
    /// One line the parent model reads when choosing. Required by pi.
    pub description: String,
    /// `provider/model`; empty means the child inherits the parent's model.
    pub model: String,
    /// Tool allowlist for the child; empty means pi's default set.
    pub tools: Vec<String>,
    /// The body of the file: the child's appended system prompt.
    pub prompt: String,
}

/// What one sync wrote, removed, refused and could not use.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncReport {
    /// Files created or replaced.
    pub written: usize,
    /// Files deleted because their agent is gone, disabled or renamed.
    pub removed: usize,
    /// `slug: reason` for names already taken by a file this app does not own.
    pub conflicts: Vec<String>,
    /// `slug: reason` for agents the runtime would refuse to load.
    pub skipped: Vec<String>,
}

impl SyncReport {
    /// True when the directory already matched the rows.
    #[must_use]
    pub fn is_noop(&self) -> bool {
        self.written == 0 && self.removed == 0 && self.conflicts.is_empty() && self.skipped.is_empty()
    }
}

/// A file found in the agents directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentFile {
    pub name: String,
    pub description: String,
    /// The `anvil:` marker, when this app wrote the file.
    pub owner: Option<String>,
    pub path: PathBuf,
}

/// Split front matter from body. Returns `(front, body)`; a file without front
/// matter yields an empty front and the whole text as body.
fn split_front(text: &str) -> (String, String) {
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = trimmed.strip_prefix("---") else {
        return (String::new(), trimmed.to_string());
    };
    let rest = rest.strip_prefix("\r\n").or_else(|| rest.strip_prefix('\n')).unwrap_or(rest);
    let mut front = String::new();
    let mut body_from = None;
    let mut offset = 0usize;
    for line in rest.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\r', '\n']);
        if bare.trim() == "---" {
            body_from = Some(offset + line.len());
            break;
        }
        front.push_str(line);
        offset += line.len();
    }
    match body_from {
        Some(at) => (front, rest[at..].to_string()),
        None => (String::new(), trimmed.to_string()),
    }
}

/// Read one front-matter value, unquoting what [`quote`] wrote.
fn value_of<'a>(front: &'a str, key: &str) -> Option<&'a str> {
    let prefix = format!("{key}:");
    for line in front.lines() {
        let line = line.trim_start();
        let Some(rest) = line.strip_prefix(&prefix) else {
            continue;
        };
        return Some(rest.trim()).filter(|value| !value.is_empty());
    }
    None
}

/// Strip the quoting a YAML writer added around a scalar.
fn unquote(raw: &str) -> String {
    let text = raw.trim();
    if text.len() >= 2 && text.starts_with('"') && text.ends_with('"') {
        let inner = &text[1..text.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch != '\\' {
                out.push(ch);
                continue;
            }
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        }
        return out;
    }
    if text.len() >= 2 && text.starts_with('\'') && text.ends_with('\'') {
        return text[1..text.len() - 1].replace("''", "'");
    }
    text.to_string()
}

/// A scalar that a real YAML parser will read back unchanged.
///
/// Descriptions are prose: they contain colons, `#`, quotes and commas. An
/// unquoted `Design: notes` would parse as a mapping and pi would drop the file
/// for having no string description, so anything not obviously plain is quoted.
fn quote(text: &str) -> String {
    let plain = !text.is_empty()
        && !text.starts_with(['-', '?', ':', ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '@', '`', '"', '\'', '%'])
        && !text.contains([':', '#', '"', '\'', '\n', '\r', '\t'])
        && !text.ends_with(' ')
        && !text.starts_with(' ');
    if plain {
        text.to_string()
    } else {
        format!(
            "\"{}\"",
            text.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\t', "\\t")
        )
    }
}

/// Parse one file the way the extension will: name and description decide
/// whether it exists at all, so a file missing either is not an agent.
fn read_file(path: &Path) -> Option<AgentFile> {
    let text = std::fs::read_to_string(path).ok()?;
    let (front, _) = split_front(&text);
    if front.trim().is_empty() {
        return None;
    }
    let name = value_of(&front, "name").map(unquote)?;
    let description = value_of(&front, "description").map(unquote)?;
    let owner = value_of(&front, MARKER).map(unquote);
    Some(AgentFile {
        name,
        description,
        owner,
        path: path.to_path_buf(),
    })
}

/// Every agent file in `dir`, sorted by name.
#[must_use]
pub fn scan(dir: &Path) -> Vec<AgentFile> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<AgentFile> = entries
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("md")))
        .filter(|path| path.is_file())
        .filter_map(|path| read_file(&path))
        .collect();
    files.sort_by(|a, b| a.name.cmp(&b.name));
    files
}

/// The file body for one agent.
fn render(agent: &DeclaredAgent) -> String {
    let mut out = String::from("---\n");
    out.push_str(&format!("name: {}\n", agent.slug));
    let description = agent.description.trim();
    let description = if description.is_empty() {
        agent.title.trim()
    } else {
        description
    };
    out.push_str(&format!("description: {}\n", quote(description)));
    if !agent.tools.is_empty() {
        out.push_str(&format!("tools: {}\n", agent.tools.join(", ")));
    }
    // A bare id can resolve ambiguously across providers; pi then fails the
    // child with "Model ... is ambiguous". Inheriting is the safer default.
    if agent.model.contains('/') {
        out.push_str(&format!("model: {}\n", quote(&agent.model)));
    }
    out.push_str(&format!("{MARKER}: {}\n", quote(&agent.id)));
    out.push_str("---\n\n");
    let prompt = agent.prompt.trim();
    if prompt.is_empty() {
        out.push_str(&format!("You are {}. ", description));
        out.push_str("Do the task you are given, then answer with what you found — nothing else.\n");
    } else {
        out.push_str(prompt);
        out.push('\n');
    }
    out
}

/// Write `declared` into `dir`, removing files this app wrote for agents that
/// are no longer declared. Files it does not own are never touched.
///
/// Returns what happened instead of failing on one bad row: a name clash on one
/// agent must not stop the other nine from being saved.
pub fn sync(dir: &Path, declared: &[DeclaredAgent]) -> Result<SyncReport> {
    std::fs::create_dir_all(dir)?;
    let mut report = SyncReport::default();
    let existing = scan(dir);

    for agent in declared {
        if agent.slug.trim().is_empty() {
            report.skipped.push("(no name): the agent has no name".to_string());
            continue;
        }
        if agent.description.trim().is_empty() && agent.title.trim().is_empty() {
            // pi drops a file without a description, so writing one would only
            // pretend the agent works.
            report
                .skipped
                .push(format!("{}: no description, so the runtime would ignore it", agent.slug));
            continue;
        }
        let target = dir.join(format!("{}.md", agent.slug));
        if let Some(other) = existing.iter().find(|file| file.path == target) {
            let mine = other.owner.as_deref() == Some(agent.id.as_str());
            if !mine {
                report.conflicts.push(format!(
                    "{}: a file this app did not write already uses that name",
                    agent.slug
                ));
                continue;
            }
        }
        let body = render(agent);
        // Rewriting identical bytes on every save would touch mtimes for no
        // reason; the extension re-reads on every call either way.
        let same = std::fs::read_to_string(&target).is_ok_and(|old| old == body);
        if !same {
            std::fs::write(&target, body)?;
            report.written += 1;
        }
    }

    // Files this app wrote whose agent is gone, disabled, renamed, or no longer
    // a sub agent at all. Ownership is the marker, never the file name: the user
    // may have edited the body, and a rename leaves the old file behind.
    let live: Vec<(&str, &str)> = declared
        .iter()
        .map(|agent| (agent.id.as_str(), agent.slug.as_str()))
        .collect();
    for file in &existing {
        let Some(owner) = file.owner.as_deref() else {
            continue;
        };
        let keep = live
            .iter()
            .any(|(id, slug)| *id == owner && *slug == file.name);
        if keep {
            continue;
        }
        if std::fs::remove_file(&file.path).is_ok() {
            report.removed += 1;
        }
    }

    Ok(report)
}

/// The block appended to a session's system prompt: which agents exist, and when
/// not to use them.
///
/// Empty when there is nothing to delegate to, or when the agent's policy is
/// `never` — in that case the caller also drops `subagent` from the allowlist, so
/// a roster would describe a tool the model does not have.
/// Delegation block for the bundled native `pi-subagents 0.91.0` runtime.
///
/// Native execution uses Pi's own `subagent` tool under the host config
/// `asyncByDefault: false` / `forceTopLevelAsync: false`: omitting `async` does
/// not mean background async, so the prompt tells the model to pass
/// `async: true` explicitly for background runs and `async: false` when it
/// needs the result now. `boundedFanout` is off by default, so parallel/chain
/// composites are refused unless the host enables that capability; the roster
/// therefore only promises single-agent launches. The legacy host-owned
/// `background_worker` tool is neither loaded nor mentioned. Only roles allowed
/// by the host capability ceiling are listed; anything else would be refused
/// before launch.
#[must_use]
pub fn native_roster(policy: &str, concurrency: u32) -> String {
    const NATIVE_ROLES: [(&str, &str); 3] = [
        (
            "reviewer",
            "Code review specialist for quality and security analysis",
        ),
        (
            "scout",
            "Fast codebase recon that returns compressed context for handoff to other agents",
        ),
        (
            "worker",
            "General-purpose subagent with full capabilities, isolated context",
        ),
    ];
    if policy == "never" {
        return String::new();
    }
    let mut out = String::from("## 子 agent（委派）\n\n");
    out.push_str(
        "下面这些子 agent 可以直接用 `subagent` 工具调用：`agent` 填左边的名字，`task` 写要它做的事。每个子 agent 是独立进程、独立上下文，适合边界清楚、能独立完成、结论能压缩成一段话的活。\n\n",
    );
    for (name, description) in NATIVE_ROLES {
        out.push_str(&format!("- `{name}` — {description}\n"));
    }
    out.push_str("\n规则：\n");
    out.push_str("- 先判断值不值得委派：一句话能做完、或者需要你手上已有上下文的事，自己做更快。\n");
    out.push_str(
        "- 只有名字和任务真的对得上才用。上面没有合适的就自己做，不要硬套一个名字，也不要编名字——编出来的名字会直接失败。\n",
    );
    if policy == "explicit" {
        out.push_str("- 用户没有点名某个子 agent 时不要委派：自己完成。\n");
    }
    if concurrency > 0 {
        out.push_str(&format!("- 同时最多并行 {concurrency} 个子任务。\n"));
    }
    out.push_str(
        "- 调用 `subagent` 时显式指定执行方式：需要在后台运行时必须显式传 `async: true`（完成后的通知与唤醒由宿主处理）；省略 `async` 不能假定会在后台异步执行，当前配置 `asyncByDefault: false` 不会自动转后台。不要使用 `background_worker`。\n",
    );
    out.push_str(
        "- 答案现在就要用、必须拿到结果才能继续时，显式传 `async: false` 同步等待；也可以查询 `subagent_status` 或等待 `subagent_wait`。\n",
    );
    out.push_str(
        "- 当前策略默认只支持单个 agent 调用（一个 `agent` + 一个 `task`）：并行多个子任务或链式步骤属于复合运行，默认被拒绝（`boundedFanout` 默认关闭）。只有宿主显式开启 `boundedFanout` 能力后才可能执行组合；否则不要发起并行或链式调用，也不要传 `async: false` 去尝试执行组合。不要为同一个任务重复启动子 agent。\n",
    );
    out
}

/// Replace the legacy delegation block in an existing session's stored append
/// prompt with the native `subagent` block.
#[must_use]
pub fn rewrite_legacy_roster_for_native(append: &str) -> String {
    const HEADER: &str = "## 子 agent（委派）";
    let Some(start) = append.find(HEADER) else {
        return append.to_string();
    };
    let rest = &append[start..];
    let end = rest.find("\n## ").map_or(append.len(), |offset| start + offset);
    let block = &append[start..end];
    if !block.contains("`background_worker`")
        && !block.contains("`live-assistance`")
        && !block.contains("`planner`")
    {
        return append.to_string();
    }
    let concurrency = block
        .lines()
        .find_map(|line| {
            line.split("同时最多并行 ")
                .nth(1)
                .and_then(|tail| tail.split_whitespace().next())
                .and_then(|value| value.parse::<u32>().ok())
        })
        .unwrap_or(4);
    let policy = if block.contains("用户没有点名某个子 agent 时不要委派") {
        "explicit"
    } else {
        "auto"
    };
    let replacement = native_roster(policy, concurrency);
    let mut out = String::with_capacity(append.len() + replacement.len());
    out.push_str(&append[..start]);
    out.push_str(&replacement);
    out.push_str(&append[end..]);
    out
}

#[must_use]
pub fn roster(dir: &Path, policy: &str, concurrency: u32) -> String {
    if policy == "never" {
        return String::new();
    }
    let files = scan(dir);
    if files.is_empty() {
        return String::new();
    }
    let mut out = String::from("## 子 agent（委派）\n\n");
    out.push_str(
        "下面这些子 agent 可以直接用 `subagent` 工具调用：`agent` 填左边的名字，`task` 写要它做的事。每个子 agent 是独立进程、独立上下文，适合边界清楚、能独立完成、结论能压缩成一段话的活。\n\n",
    );
    for file in &files {
        out.push_str(&format!("- `{}` — {}\n", file.name, file.description));
    }
    out.push_str("\n规则：\n");
    out.push_str("- 先判断值不值得委派：一句话能做完、或者需要你手上已有上下文的事，自己做更快。\n");
    out.push_str(
        "- 只有名字和任务真的对得上才用。上面没有合适的就自己做，不要硬套一个名字，也不要编名字——编出来的名字会直接失败。\n",
    );
    if policy == "explicit" {
        out.push_str("- 用户没有点名某个子 agent 时不要委派：自己完成。\n");
    }
    if concurrency > 0 {
        out.push_str(&format!("- 同时最多并行 {concurrency} 个子任务。\n"));
    }
    out
}

// ---------------------------------------------------------------------------
// Native pi-subagents 0.91.0 event normalization and layered model evidence
// (PI-SUBAGENT-05)
// ---------------------------------------------------------------------------
//
// Upstream `pi-subagents` owns scheduling and child sessions; this module is
// the host's single, UI-agnostic normalization layer for its wire shapes:
//
// * the `subagent` tool request (`tasks`, `options.chain`, legacy `chain`/`agent`,
//   `async`, `model`, `thinking`, `timeoutMs`, `workflow`/`action` markers);
// * foreground progress/terminal `details` and async run receipts;
// * `subagent-notify` custom messages (`details.runs[]`);
// * layered model/thinking evidence: requested (explicit arg / role default /
//   parent inheritance / unknown), upstream effective (`model`, `launchModel`),
//   upstream `resolvedModel`, and host-observed child assistant `{provider,
//   model}` metadata read incrementally from bounded artifact tails.
//
// Legacy 1.8.0 extension shapes (`details.results` with `exitCode`/`messages`)
// keep parsing unchanged. Evidence never stores prompts, child output or
// thinking text; every file stays under `<data_dir>/pi-subagents/`.

/// Schema version for persisted model evidence documents.
pub const MODEL_EVIDENCE_SCHEMA: u32 = 1;
/// Upper bound for one incremental evidence scan tick.
pub const MAX_EVIDENCE_SCAN_BYTES: u64 = 256 * 1024;
/// Bound for persisted evidence history entries per layer.
pub const MAX_EVIDENCE_HISTORY: usize = 16;

pub const SOURCE_EXPLICIT_TOOL_ARG: &str = "explicit_tool_arg";
pub const SOURCE_EXPLICIT_TASK_ARG: &str = "explicit_task_arg";
pub const SOURCE_EXPLICIT_INHERIT: &str = "explicit_inherit";
pub const SOURCE_MODEL_SUFFIX: &str = "explicit_model_suffix";
pub const SOURCE_ROLE_DEFAULT: &str = "role_default";
pub const SOURCE_PARENT_INHERITANCE: &str = "parent_inheritance";
pub const SOURCE_UPSTREAM_REQUESTED: &str = "upstream_requested";
pub const SOURCE_UPSTREAM_RESULT: &str = "upstream_result";
pub const SOURCE_UPSTREAM_STATUS: &str = "upstream_status";
pub const SOURCE_UPSTREAM_RESOLVED: &str = "upstream_resolved_model";
pub const SOURCE_CHILD_ASSISTANT: &str = "child_assistant_message";
pub const SOURCE_CHILD_SESSION: &str = "child_session_assistant";
pub const SOURCE_NOTIFY: &str = "subagent_notify";
pub const SOURCE_LEGACY_FOREGROUND: &str = "legacy_foreground_receipt";
pub const SOURCE_RECEIPT: &str = "tool_receipt";
pub const SOURCE_UNKNOWN: &str = "unknown";

pub const EVIDENCE_STATUS_UNKNOWN: &str = "unknown";
pub const EVIDENCE_STATUS_REQUESTED_ONLY: &str = "requested_only";
pub const EVIDENCE_STATUS_REPORTED: &str = "reported";
pub const EVIDENCE_STATUS_CHANGED: &str = "changed";
pub const EVIDENCE_STATUS_CONFLICT: &str = "conflict";

/// How a run was requested upstream. `Unspecified` preserves an omitted
/// `async` field instead of silently coercing it to either mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NormalizedMode {
    Sync,
    Async,
    #[default]
    Unspecified,
}

impl NormalizedMode {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sync => "sync",
            Self::Async => "async",
            Self::Unspecified => "unspecified",
        }
    }

    #[must_use]
    pub fn from_explicit_async(value: Option<bool>) -> Self {
        match value {
            Some(true) => Self::Async,
            Some(false) => Self::Sync,
            None => Self::Unspecified,
        }
    }
}

/// Requested execution shape. `Workflow`/`Unsupported` preserve shapes the
/// host does not bind (async composite/workflow is blocked by PI-SUBAGENT-04).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NormalizedOperation {
    Single,
    Parallel,
    Chain,
    Workflow,
    #[default]
    Unsupported,
    Unspecified,
}

impl NormalizedOperation {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Parallel => "parallel",
            Self::Chain => "chain",
            Self::Workflow => "workflow",
            Self::Unsupported => "unsupported",
            Self::Unspecified => "unspecified",
        }
    }

    #[must_use]
    pub fn from_upstream(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "single" | "agent" => Some(Self::Single),
            "parallel" | "tasks" | "fanout" => Some(Self::Parallel),
            "chain" => Some(Self::Chain),
            "workflow" | "script" => Some(Self::Workflow),
            "management" => Some(Self::Unsupported),
            _ => None,
        }
    }
}

/// One value plus the exact source layer that produced it. `None` means the
/// layer did not report a value; it is never filled in from another layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelValue {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<String>,
}

impl Default for ModelValue {
    fn default() -> Self {
        Self {
            value: None,
            source: SOURCE_UNKNOWN.to_string(),
            raw: None,
        }
    }
}

impl ModelValue {
    #[must_use]
    pub fn unknown() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn known(value: &str, source: &str, raw: Option<String>) -> Self {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Self::unknown();
        }
        Self {
            value: Some(trimmed.to_string()),
            source: source.to_string(),
            raw,
        }
    }
}

/// Strip a trailing known thinking suffix (`:low`, `:high`, ...), leaving any
/// other colon segment (for example `llama3:latest`) part of the model id.
#[must_use]
pub fn split_known_thinking_suffix(model: &str) -> (&str, Option<&str>) {
    if let Some((base, suffix)) = model.trim().rsplit_once(':') {
        if crate::model::thinking_level(Some(suffix)).is_some() && !base.is_empty() {
            return (base, Some(suffix));
        }
    }
    (model.trim(), None)
}

/// Split a model reference at the first `/`: provider is the leading segment,
/// and the id keeps every later `/` (for example `magpie/auto/deepseek-v4.1-flash`
/// is provider `magpie`, id `auto/deepseek-v4.1-flash`).
#[must_use]
pub fn split_provider_id(raw: &str) -> (Option<String>, String) {
    let trimmed = raw.trim();
    if let Some((provider, id)) = trimmed.split_once('/') {
        if !provider.trim().is_empty() && !id.trim().is_empty() {
            return (Some(provider.trim().to_string()), id.trim().to_string());
        }
    }
    (None, trimmed.to_string())
}

/// Parse a requested model string into its base value plus any inline thinking
/// suffix. `inherit` is kept as an explicit inheritance marker, never a model.
#[must_use]
pub fn model_value_from_raw(raw: &str, source: &str) -> (ModelValue, Option<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (ModelValue::unknown(), None);
    }
    if trimmed.eq_ignore_ascii_case("inherit") {
        return (
            ModelValue {
                value: None,
                source: SOURCE_EXPLICIT_INHERIT.to_string(),
                raw: Some(trimmed.to_string()),
            },
            None,
        );
    }
    let (base, suffix) = split_known_thinking_suffix(trimmed);
    let thinking = suffix.map(str::to_string);
    (
        ModelValue::known(base, source, Some(trimmed.to_string())),
        thinking,
    )
}

/// A reported model value: `provider` and `model` are stored separately, and
/// `model` keeps any `/` (provider-qualified ids such as
/// `auto/deepseek-v4.1-flash`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ReportedModel {
    pub provider: String,
    pub model: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at_ms: Option<u64>,
}

impl ReportedModel {
    #[must_use]
    pub fn full_id(&self) -> String {
        if self.provider.trim().is_empty() {
            self.model.clone()
        } else {
            format!("{}/{}", self.provider, self.model)
        }
    }

    #[must_use]
    pub fn same_identity(&self, other: &Self) -> bool {
        let left_provider = self.provider.trim().to_ascii_lowercase();
        let right_provider = other.provider.trim().to_ascii_lowercase();
        if !left_provider.is_empty() && !right_provider.is_empty() {
            return left_provider == right_provider && self.model == other.model;
        }
        self.model == other.model || self.full_id() == other.full_id()
    }
}

/// Derive a reported model from an upstream model string such as
/// `magpie/auto/deepseek-v4.1-flash:low` (thinking suffix stripped).
#[must_use]
pub fn reported_model_from_string(raw: &str, source: &str) -> Option<ReportedModel> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (base, _) = split_known_thinking_suffix(trimmed);
    if base.is_empty() {
        return None;
    }
    let (provider, model) = split_provider_id(base);
    Some(ReportedModel {
        provider: provider.unwrap_or_default(),
        model,
        source: source.to_string(),
        observed_at_ms: None,
    })
}

/// One child's requested model/thinking within a multi-child launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedChildRequest {
    pub index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    pub requested_model: ModelValue,
    pub requested_thinking: ModelValue,
}

/// Normalized `subagent` tool request (schema 0.91.0 + legacy 1.8.0 shapes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedRequest {
    pub mode: NormalizedMode,
    pub operation: NormalizedOperation,
    pub requested_model: ModelValue,
    pub requested_thinking: ModelValue,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<NormalizedChildRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(default)]
    pub worktree_requested: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_shape: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_digest: Option<String>,
}

fn read_task_items(args: &Value) -> Option<(NormalizedOperation, Vec<Value>)> {
    if let Some(chain) = args
        .pointer("/options/chain")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
    {
        return Some((NormalizedOperation::Chain, chain.clone()));
    }
    if let Some(chain) = args
        .get("chain")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
    {
        return Some((NormalizedOperation::Chain, chain.clone()));
    }
    if let Some(tasks) = args
        .get("tasks")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
    {
        return Some((NormalizedOperation::Parallel, tasks.clone()));
    }
    None
}

fn model_and_thinking_for_item(
    item: &Value,
    args: &Value,
    top_model: &ModelValue,
    top_model_thinking: Option<&str>,
    top_thinking: &ModelValue,
    single_from_args: bool,
) -> (ModelValue, ModelValue) {
    let item_model_source = if single_from_args {
        SOURCE_EXPLICIT_TOOL_ARG
    } else {
        SOURCE_EXPLICIT_TASK_ARG
    };
    let explicit_thinking = args.get("thinking").and_then(Value::as_str).map(|value| {
        ModelValue::known(value, SOURCE_EXPLICIT_TOOL_ARG, Some(value.to_string()))
    });
    let item_thinking = item.get("thinking").and_then(Value::as_str).map(|value| {
        ModelValue::known(value, item_model_source, Some(value.to_string()))
    });
    if let Some(raw_model) = item.get("model").and_then(Value::as_str) {
        let (model, suffix) = model_value_from_raw(raw_model, item_model_source);
        let thinking = item_thinking
            .clone()
            .or_else(|| explicit_thinking.clone())
            .or_else(|| {
                suffix.map(|level| {
                    ModelValue::known(&level, SOURCE_MODEL_SUFFIX, Some(format!(":{level}")))
                })
            })
            .unwrap_or_else(ModelValue::unknown);
        return (model, thinking);
    }
    let thinking = item_thinking
        .or_else(|| explicit_thinking.clone())
        .or_else(|| {
            top_model_thinking.map(|level| {
                ModelValue::known(level, SOURCE_MODEL_SUFFIX, Some(format!(":{level}")))
            })
        })
        .or_else(|| {
            if top_thinking.value.is_some() {
                Some(top_thinking.clone())
            } else {
                None
            }
        })
        .unwrap_or_else(ModelValue::unknown);
    (top_model.clone(), thinking)
}

/// Normalize a `subagent` tool call's `args` into explicit mode, operation,
/// per-child agents and layered requested model/thinking values. Nothing is
/// guessed from task text or the parent model.
#[must_use]
pub fn normalize_request(args: &Value) -> NormalizedRequest {
    let mode = NormalizedMode::from_explicit_async(args.get("async").and_then(Value::as_bool));
    let legacy_shape = if args.get("action").is_some_and(|value| !value.is_null()) {
        Some(format!(
            "action:{}",
            args.get("action").and_then(Value::as_str).unwrap_or("unknown")
        ))
    } else if args.get("workflow").is_some_and(|value| !value.is_null()) {
        Some("workflow_field".to_string())
    } else if args.get("args").is_some_and(|value| !value.is_null()) {
        Some("legacy_args_field".to_string())
    } else {
        None
    };

    let (top_model, top_model_thinking) = match args.get("model").and_then(Value::as_str) {
        Some(raw) => {
            let (model, suffix) = model_value_from_raw(raw, SOURCE_EXPLICIT_TOOL_ARG);
            (model, suffix)
        }
        None => (ModelValue::unknown(), None),
    };
    let top_thinking = match args.get("thinking").and_then(Value::as_str) {
        Some(raw) => ModelValue::known(raw, SOURCE_EXPLICIT_TOOL_ARG, Some(raw.to_string())),
        None => top_model_thinking
            .as_deref()
            .map(|level| ModelValue::known(level, SOURCE_MODEL_SUFFIX, Some(format!(":{level}"))))
            .unwrap_or_else(ModelValue::unknown),
    };

    let (operation, raw_children, single_from_args) = if let Some((operation, items)) = read_task_items(args) {
        (operation, items, false)
    } else if args.get("workflow").is_some_and(|value| !value.is_null()) {
        (NormalizedOperation::Workflow, Vec::new(), false)
    } else if args.get("agent").is_some_and(Value::is_string)
        || args.get("task").is_some_and(Value::is_string)
    {
        (NormalizedOperation::Single, vec![args.clone()], true)
    } else {
        (NormalizedOperation::Unspecified, Vec::new(), false)
    };

    let mut children = Vec::new();
    let mut task_texts = Vec::new();
    for (index, item) in raw_children.iter().enumerate() {
        let agent = item.get("agent").and_then(Value::as_str).map(str::to_string);
        let task = item.get("task").and_then(Value::as_str).unwrap_or("").to_string();
        if !task.is_empty() {
            task_texts.push(task);
        }
        let (requested_model, requested_thinking) = model_and_thinking_for_item(
            item,
            args,
            &top_model,
            top_model_thinking.as_deref(),
            &top_thinking,
            single_from_args,
        );
        children.push(NormalizedChildRequest {
            index,
            agent,
            requested_model,
            requested_thinking,
        });
    }
    let requested_model = children
        .first()
        .map_or_else(|| top_model.clone(), |child| child.requested_model.clone());
    let requested_thinking = children
        .first()
        .map_or_else(|| top_thinking.clone(), |child| child.requested_thinking.clone());
    let task_digest = if task_texts.is_empty() {
        None
    } else {
        Some(crate::native_subagents::sha256_hex(
            task_texts.join("\n").as_bytes(),
        ))
    };
    NormalizedRequest {
        mode,
        operation,
        requested_model,
        requested_thinking,
        children,
        timeout_ms: args.get("timeoutMs").and_then(Value::as_u64),
        label: args.get("label").and_then(Value::as_str).map(str::to_string),
        cwd: args.get("cwd").and_then(Value::as_str).map(str::to_string),
        context: args.get("context").and_then(Value::as_str).map(str::to_string),
        worktree_requested: args
            .get("worktree")
            .is_some_and(|value| value == &Value::Bool(true) || value.is_object()),
        legacy_shape,
        task_digest,
    }
}

/// Run identity fields parsed from a receipt/notification. A workflow receipt
/// can carry `runId` equal to `toolCallId` (observed in PI-SUBAGENT-04); that is
/// recorded explicitly instead of being treated as a child run id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RunIdentity {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub async_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub async_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_kind: Option<String>,
    #[serde(default)]
    pub workflow_receipt_run_id_equals_tool_call_id: bool,
}

/// Bounded streamed child progress metadata (PI-SUBAGENT-07). Only bounded
/// counters, tool names and activity labels are kept; prompt, child output,
/// tool arguments and thinking text are never captured here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ChildProgress {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_state: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at_ms: Option<u64>,
}

impl ChildProgress {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tool_count.is_none()
            && self.turn_count.is_none()
            && self.tokens.is_none()
            && self.current_tool.is_none()
            && self.activity_state.is_none()
            && self.recent_tools.is_empty()
    }
}

/// One child result from foreground progress/terminal details or async receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedChildResult {
    pub index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_model: Option<ModelValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_thinking: Option<ModelValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_model: Option<ReportedModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_thinking: Option<ModelValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_model: Option<ReportedModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<ChildProgress>,
}

/// Normalized tool update/terminal/receipt outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedToolOutcome {
    /// `update` or `end`.
    pub kind: String,
    #[serde(default)]
    pub legacy: bool,
    #[serde(default)]
    pub is_receipt_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<NormalizedMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<NormalizedOperation>,
    pub identity: RunIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<NormalizedChildResult>,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default)]
    pub timed_out: bool,
    #[serde(default)]
    pub cancelled: bool,
    #[serde(default)]
    pub stopped: bool,
    #[serde(default)]
    pub interrupted: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_text: Option<String>,
}

/// True for the tool names that can launch a subagent. Other pi-subagents
/// management tools stay ordinary tool cards on purpose.
#[must_use]
pub fn is_subagent_tool_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == "subagent" || name.starts_with("subagent:") || name == "spawn_subagent"
}

/// Extract the first RFC-4122-shaped run id from a free-form tool error text
/// (foreground timeouts report `details: {}` and only mention the run id there).
#[must_use]
pub fn extract_run_id_from_text(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    if bytes.len() < 36 {
        return None;
    }
    let is_hex = |byte: u8| byte.is_ascii_hexdigit();
    for start in 0..=bytes.len() - 36 {
        let window = &bytes[start..start + 36];
        if window[8] != b'-' || window[13] != b'-' || window[18] != b'-' || window[23] != b'-' {
            continue;
        }
        if window
            .iter()
            .enumerate()
            .all(|(index, byte)| matches!(index, 8 | 13 | 18 | 23) || is_hex(*byte))
        {
            let candidate = String::from_utf8_lossy(window).into_owned();
            if crate::native_subagents::validate_run_id(&candidate).is_ok() {
                return Some(candidate);
            }
        }
    }
    None
}

fn valid_run_id(value: Option<&str>) -> Option<String> {
    let candidate = value?.trim();
    if candidate.is_empty() {
        return None;
    }
    crate::native_subagents::validate_run_id(candidate)
        .ok()
        .map(|()| candidate.to_string())
}

fn content_text_of(value: &Value) -> String {
    value
        .get("content")
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

#[must_use]
pub fn text_signals_timeout(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("timed out")
        || lower.contains("timed-out")
        || lower.contains("timed_out")
        || lower.contains("timedout")
        || lower.contains("timeout exceeded")
        || lower.contains("deadline exceeded")
}

#[must_use]
pub fn text_signals_stop(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("cancelled")
        || lower.contains("canceled")
        || lower.contains("aborted")
        || lower.contains("stopped")
        || lower.contains("interrupted")
}

fn explicit_item_error(item: &Value) -> Option<String> {
    item.get("error")
        .and_then(Value::as_str)
        .or_else(|| item.get("errorMessage").and_then(Value::as_str))
        .map(str::to_string)
        .filter(|text| !text.trim().is_empty())
}

fn explicit_item_stderr(item: &Value) -> Option<String> {
    item.get("stderr")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|text| !text.trim().is_empty())
}

fn raw_status_signals_timeout(raw_status: &str) -> bool {
    let lower = raw_status.trim().to_ascii_lowercase();
    lower.contains("timeout")
        || lower.contains("timed_out")
        || lower.contains("timed out")
        || lower.contains("deadline_exceeded")
}

#[must_use]
pub fn status_from_text(status: &str) -> &'static str {
    let lower = status.trim().to_ascii_lowercase();
    if lower.contains("timed_out") || lower.contains("timed out") || lower.contains("timeout") {
        return "failed";
    }
    if lower.contains("cancel")
        || lower.contains("stop")
        || lower.contains("abort")
        || lower.contains("interrupt")
    {
        return "interrupted";
    }
    match lower.as_str() {
        "completed" | "complete" | "success" | "succeeded" | "done" => "completed",
        "failed" | "error" | "errored" => "failed",
        "running" | "active" | "in_progress" | "pending" | "queued" => "running",
        _ => "unknown",
    }
}

fn clipped_name(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

fn progress_number(value: Option<&Value>) -> Option<u64> {
    value.and_then(|value| {
        value
            .as_u64()
            .or_else(|| value.as_f64().filter(|n| n.is_finite() && *n >= 0.0).map(|n| n as u64))
    })
}

/// Extract bounded progress metadata from one real 0.91.0 result/step item
/// (and the matching `details.progress[index]` snapshot when present). Text,
/// recent output, tool arguments and thinking are deliberately ignored.
#[must_use]
pub fn normalize_child_progress(item: &Value, fallback: Option<&Value>) -> Option<ChildProgress> {
    let progress = item
        .get("progress")
        .filter(|value| value.is_object())
        .or_else(|| fallback.filter(|value| value.is_object()));
    let summary = item.get("progressSummary").filter(|value| value.is_object());
    let source = progress.unwrap_or(item);
    let tool_count = progress_number(source.get("toolCount"))
        .or_else(|| summary.and_then(|value| progress_number(value.get("toolCount"))))
        .or_else(|| progress_number(item.get("toolCount")));
    let turn_count = progress_number(source.get("turnCount"))
        .or_else(|| progress_number(item.get("turnCount")));
    let tokens = progress_number(source.get("tokens"))
        .or_else(|| summary.and_then(|value| progress_number(value.get("tokens"))))
        .or_else(|| item.pointer("/usage/totalTokens").and_then(|value| progress_number(Some(value))));
    let current_tool = source
        .get("currentTool")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .or_else(|| {
            item.get("currentTool")
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
        })
        .map(|text| clipped_name(text.trim(), 64));
    let activity_state = source
        .get("activityState")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(|text| clipped_name(text.trim(), 64));
    let mut recent_tools: Vec<String> = Vec::new();
    if let Some(rows) = source.get("recentTools").and_then(Value::as_array) {
        for row in rows.iter().rev().take(MAX_PROGRESS_RECENT_TOOLS) {
            let name = row
                .as_str()
                .or_else(|| row.get("tool").and_then(Value::as_str))
                .or_else(|| row.get("name").and_then(Value::as_str))
                .or_else(|| row.get("toolName").and_then(Value::as_str))
                .map(str::trim)
                .filter(|name| !name.is_empty());
            if let Some(name) = name {
                recent_tools.push(clipped_name(name, 64));
            }
        }
        recent_tools.reverse();
    }
    let progress = ChildProgress {
        tool_count,
        turn_count,
        tokens,
        current_tool,
        activity_state,
        recent_tools,
        observed_at_ms: None,
    };
    (!progress.is_empty()).then_some(progress)
}

const MAX_PROGRESS_RECENT_TOOLS: usize = 16;

/// Apply host capability limits to streamed progress metadata. When the
/// `streamingProgress` switch is disabled every progress field is stripped so
/// the default evidence/rail shape is unchanged.
pub fn apply_progress_capability_limits(
    outcome: &mut NormalizedToolOutcome,
    enabled: bool,
    max_children: usize,
    max_recent_tools: usize,
) {
    for child in &mut outcome.children {
        if !enabled || child.index >= max_children {
            child.progress = None;
            continue;
        }
        if let Some(progress) = &mut child.progress {
            if progress.recent_tools.len() > max_recent_tools {
                let keep = progress.recent_tools.len().saturating_sub(max_recent_tools);
                progress.recent_tools.drain(0..keep);
            }
        }
    }
}

/// Normalize one `tool_execution_update` / `tool_execution_end` record for the
/// `subagent` tool. Returns `None` for other tools or non-tool events.
#[must_use]
pub fn normalize_tool_outcome(record: &Value) -> Option<NormalizedToolOutcome> {
    let kind = match record.get("type").and_then(Value::as_str) {
        Some("tool_execution_update") => "update",
        Some("tool_execution_end") => "end",
        _ => return None,
    };
    let name = record.get("toolName").and_then(Value::as_str)?;
    if !is_subagent_tool_name(name) {
        return None;
    }
    let payload = if kind == "update" {
        record.get("partialResult").or_else(|| record.get("result"))
    } else {
        record.get("result")
    };
    let is_error = record
        .get("isError")
        .and_then(Value::as_bool)
        .or_else(|| payload.and_then(|p| p.get("isError")).and_then(Value::as_bool))
        .unwrap_or(false);
    let content_text = payload.map(content_text_of).unwrap_or_default();
    let mut outcome = NormalizedToolOutcome {
        kind: kind.to_string(),
        is_error,
        ..NormalizedToolOutcome::default()
    };
    let Some(details) = payload
        .and_then(|payload| payload.get("details"))
        .or_else(|| record.get("details"))
    else {
        if kind == "end" && (is_error || !content_text.trim().is_empty()) {
            // Without details there is no completion status; only an explicit
            // tool error may turn its text into timeout/stop state. A successful
            // final answer that happens to mention these words stays success.
            if is_error {
                outcome.timed_out = text_signals_timeout(&content_text);
                outcome.cancelled = text_signals_stop(&content_text);
                outcome.stopped = outcome.cancelled;
            }
            outcome.identity.tool_call_id =
                valid_run_id(record.get("toolCallId").and_then(Value::as_str));
            outcome.identity.run_id = extract_run_id_from_text(&content_text);
            outcome.error_text = Some(content_text.trim().to_string());
            outcome.mode = Some(NormalizedMode::Sync);
            outcome.mode_source = Some(SOURCE_RECEIPT.to_string());
            return Some(outcome);
        }
        return None;
    };
    let new_shape = details.get("runId").is_some()
        || details.get("asyncDir").is_some()
        || details.get("asyncId").is_some()
        || details.get("deadlineAt").is_some()
        || details.get("toolCallId").is_some()
        || details.get("mode").is_some();
    outcome.legacy = !new_shape;
    let tool_call_id = valid_run_id(
        details
            .get("toolCallId")
            .and_then(Value::as_str)
            .or_else(|| record.get("toolCallId").and_then(Value::as_str)),
    );
    let run_id_from_text = extract_run_id_from_text(&content_text);
    let run_id = valid_run_id(
        details
            .get("runId")
            .and_then(Value::as_str)
            .or_else(|| details.get("asyncId").and_then(Value::as_str))
            .or(run_id_from_text.as_deref()),
    );
    if details.get("runId").is_some_and(|value| !value.is_null()) && run_id.is_none() {
        outcome.conflicts.push(
            "upstream runId was not a path-safe identifier and was ignored".to_string(),
        );
    }
    outcome.identity.tool_call_id = tool_call_id.clone();
    outcome.identity.run_id = run_id.clone();
    outcome.identity.async_id = valid_run_id(details.get("asyncId").and_then(Value::as_str));
    outcome.identity.async_dir = details
        .get("asyncDir")
        .and_then(Value::as_str)
        .map(str::to_string);
    outcome.operation = details
        .get("mode")
        .and_then(Value::as_str)
        .and_then(NormalizedOperation::from_upstream);
    outcome.deadline_at_ms = details.get("deadlineAt").and_then(Value::as_u64);
    outcome.timeout_ms = details.get("timeoutMs").and_then(Value::as_u64);

    if outcome.identity.async_dir.is_some() || outcome.identity.async_id.is_some() {
        outcome.is_receipt_only = true;
        outcome.mode = Some(NormalizedMode::Async);
        outcome.mode_source = Some("tool_receipt_async_dir".to_string());
        outcome.identity.identity_kind = Some("async_receipt".to_string());
        return Some(outcome);
    }

    let workflow = outcome.operation == Some(NormalizedOperation::Workflow)
        || details.get("workflowRunId").is_some();
    if workflow {
        outcome.identity.identity_kind = Some("workflow_receipt".to_string());
        outcome.identity.workflow_run_id = valid_run_id(
            details
                .get("workflowRunId")
                .and_then(Value::as_str)
                .or(run_id.as_deref()),
        );
        outcome.identity.workflow_receipt_run_id_equals_tool_call_id =
            run_id.is_some() && run_id == tool_call_id;
    } else if kind == "end" {
        outcome.mode = Some(NormalizedMode::Sync);
        outcome.mode_source = Some(if outcome.legacy {
            SOURCE_LEGACY_FOREGROUND.to_string()
        } else {
            "foreground_receipt".to_string()
        });
        if outcome.identity.identity_kind.is_none() {
            outcome.identity.identity_kind = Some(if outcome.legacy {
                "legacy_foreground".to_string()
            } else {
                "foreground_receipt".to_string()
            });
        }
    }

    let mut any_result = false;
    if let Some(results) = details.get("results").and_then(Value::as_array) {
        for (index, item) in results.iter().enumerate() {
            any_result = true;
            let mut child = NormalizedChildResult {
                index,
                agent: item.get("agent").and_then(Value::as_str).map(str::to_string),
                exit_code: item.get("exitCode").and_then(Value::as_i64),
                status: "unknown".to_string(),
                step: item.get("step").and_then(Value::as_i64),
                ..NormalizedChildResult::default()
            };
            let raw_status = item
                .get("status")
                .and_then(Value::as_str)
                .or_else(|| item.pointer("/progress/status").and_then(Value::as_str))
                .unwrap_or("")
                .to_string();
            let status_kind = status_from_text(&raw_status);
            let explicit_error = explicit_item_error(item);
            let stderr_text = explicit_item_stderr(item);
            let explicit_success = item.get("success").and_then(Value::as_bool);
            let item_is_error = item.get("isError").and_then(Value::as_bool) == Some(true);
            let explicit_timeout = item.get("timedOut").and_then(Value::as_bool) == Some(true)
                || item.get("timed_out").and_then(Value::as_bool) == Some(true);
            let explicit_stop = item.get("stopped").and_then(Value::as_bool) == Some(true)
                || item.get("cancelled").and_then(Value::as_bool) == Some(true)
                || item.get("canceled").and_then(Value::as_bool) == Some(true)
                || item.get("interrupted").and_then(Value::as_bool) == Some(true);
            let status_timeout = raw_status_signals_timeout(&raw_status);
            let status_stopped = status_kind == "interrupted";
            let explicit_error_timeout = explicit_error.as_deref().is_some_and(text_signals_timeout);
            let explicit_error_stop = explicit_error.as_deref().is_some_and(text_signals_stop);

            let exit_ok = child.exit_code.map(|code| code == 0);
            let legacy_ok = if !raw_status.trim().is_empty() {
                status_kind == "completed"
                    && child.exit_code.is_none_or(|code| code == 0)
                    && explicit_error.is_none()
                    && !is_error
                    && !item_is_error
            } else {
                child.exit_code.unwrap_or(1) == 0
                    && explicit_error.is_none()
                    && !is_error
                    && !item_is_error
            };
            let new_ok = if is_error || item_is_error {
                false
            } else if let Some(success) = explicit_success {
                success
            } else if let Some(exit_ok) = exit_ok {
                exit_ok && explicit_error.is_none() && status_kind != "failed"
            } else {
                status_kind == "completed" && explicit_error.is_none()
            };
            let base_ok = if outcome.legacy { legacy_ok } else { new_ok };

            // stderr is a diagnostic, never a success/failure signal on its own:
            // anvil-shell always prints an info line there. Only a genuinely
            // failed (non-stopped) result may fall back to it as error text, and
            // stderr wording never drives timed_out/stopped state — those come
            // only from explicit flags, raw status, or an explicit error field.
            let explicitly_stopped = !explicit_timeout
                && !status_timeout
                && !explicit_error_timeout
                && (explicit_stop || status_stopped || explicit_error_stop);
            let fallback_error = if !base_ok && !explicitly_stopped && explicit_error.is_none() {
                stderr_text
            } else {
                None
            };
            let item_timed_out =
                explicit_timeout || status_timeout || explicit_error_timeout;
            let item_stopped = !item_timed_out && explicitly_stopped;

            if item_timed_out {
                child.status = "failed".to_string();
                child.status_reason = Some("timed_out".to_string());
                outcome.timed_out = true;
            } else if item_stopped {
                child.status = "interrupted".to_string();
                child.status_reason = Some("stopped".to_string());
                outcome.cancelled = true;
            } else if base_ok {
                child.status = "completed".to_string();
                child.status_reason = Some("completed".to_string());
            } else if status_kind == "running"
                || (raw_status.trim().is_empty()
                    && kind == "update"
                    && explicit_success.is_none()
                    && child.exit_code.is_none())
            {
                child.status = "running".to_string();
                child.status_reason = Some("running".to_string());
            } else {
                let status_failed = status_kind == "failed";
                child.status = "failed".to_string();
                child.status_reason = Some(if status_failed
                    || explicit_error.is_some()
                    || is_error
                    || item_is_error
                {
                    "failed".to_string()
                } else {
                    "incomplete".to_string()
                });
            }
            child.error = if matches!(child.status.as_str(), "completed" | "running") {
                None
            } else {
                explicit_error.or(fallback_error)
            };
            if let Some(raw) = item.get("requestedModel").and_then(Value::as_str) {
                let (value, suffix) = model_value_from_raw(raw, SOURCE_UPSTREAM_REQUESTED);
                child.requested_model = Some(value);
                if let Some(level) = suffix {
                    child.requested_thinking = Some(ModelValue::known(
                        &level,
                        SOURCE_UPSTREAM_REQUESTED,
                        Some(format!(":{level}")),
                    ));
                }
            }
            if let Some(raw) = item.get("model").and_then(Value::as_str) {
                let mut model = reported_model_from_string(raw, SOURCE_UPSTREAM_RESULT);
                if let Some(model) = &mut model {
                    model.source = if outcome.legacy {
                        SOURCE_LEGACY_FOREGROUND.to_string()
                    } else {
                        SOURCE_UPSTREAM_RESULT.to_string()
                    };
                }
                child.effective_model = model;
            }
            if let Some(raw) = item.get("thinking").and_then(Value::as_str) {
                child.effective_thinking = Some(ModelValue::known(
                    raw,
                    if outcome.legacy {
                        SOURCE_LEGACY_FOREGROUND
                    } else {
                        SOURCE_UPSTREAM_RESULT
                    },
                    Some(raw.to_string()),
                ));
            }
            child.launch_model = item
                .get("launchModel")
                .and_then(Value::as_str)
                .map(str::to_string);
            child.launch_thinking = item
                .get("launchThinking")
                .and_then(Value::as_str)
                .map(str::to_string);
            if let Some(resolved) = item.get("resolvedModel") {
                if let (Some(provider), Some(model)) = (
                    resolved.get("provider").and_then(Value::as_str),
                    resolved.get("model").and_then(Value::as_str),
                ) {
                    if !provider.trim().is_empty() && !model.trim().is_empty() {
                        child.resolved_model = Some(ReportedModel {
                            provider: provider.to_string(),
                            model: model.to_string(),
                            source: SOURCE_UPSTREAM_RESOLVED.to_string(),
                            observed_at_ms: None,
                        });
                    }
                }
            }
            if let Some(session_file) = item.get("sessionFile").and_then(Value::as_str) {
                child.session_digest = Some(crate::native_subagents::sha256_hex(
                    session_file.as_bytes(),
                ));
                child.session_name = item
                    .get("sessionName")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                child.session_file = Some(session_file.to_string());
            }
            child.usage = item.get("usage").filter(|value| !value.is_null()).cloned();
            let fallback_progress = details
                .get("progress")
                .and_then(Value::as_array)
                .and_then(|list| list.get(index));
            child.progress = normalize_child_progress(item, fallback_progress);
            outcome.children.push(child);
        }
    }
    // The tool result text is the child's final answer on success. Only scan it
    // for timeout/stop wording when the tool errored or every reported child
    // failed/interrupted; completed output must never flip the run state.
    let any_completed = outcome
        .children
        .iter()
        .any(|child| child.status == "completed");
    let any_failed = outcome
        .children
        .iter()
        .any(|child| child.status == "failed" || child.status == "interrupted");
    if is_error || (any_failed && !any_completed) {
        if text_signals_timeout(&content_text) {
            outcome.timed_out = true;
        }
        if text_signals_stop(&content_text) {
            outcome.cancelled = true;
        }
    }
    if !any_result && kind == "end" {
        outcome.error_text = if content_text.trim().is_empty() {
            if is_error {
                Some("subagent tool reported an error".to_string())
            } else {
                None
            }
        } else {
            Some(content_text.trim().to_string())
        };
        if (is_error || outcome.timed_out || outcome.cancelled) && outcome.children.is_empty() {
            outcome.children.push(NormalizedChildResult {
                index: 0,
                agent: None,
                status: if outcome.cancelled { "interrupted" } else { "failed" }.to_string(),
                status_reason: Some(if outcome.timed_out {
                    "timed_out".to_string()
                } else if outcome.cancelled {
                    "stopped".to_string()
                } else {
                    "failed".to_string()
                }),
                error: outcome.error_text.clone(),
                ..NormalizedChildResult::default()
            });
        }
    }
    if outcome.legacy && outcome.children.is_empty() && !is_error {
        return None;
    }
    Some(outcome)
}

/// One normalized `subagent-notify` run entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedNotifyRun {
    pub run_id: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub async_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_value: Option<String>,
    pub source: String,
}

/// Parse a `message_start`/`message_end` custom `subagent-notify` message into
/// run hints. Both message phases parse the same shape; the adapter emits the
/// ledger observation once at `message_end`, and the delivery ledger stays the
/// idempotency authority for duplicates and late hints.
#[must_use]
pub fn normalize_notify_record(record: &Value) -> Vec<NormalizedNotifyRun> {
    let kind = record.get("type").and_then(Value::as_str);
    if !matches!(kind, Some("message_start") | Some("message_end")) {
        return Vec::new();
    }
    let Some(message) = record.get("message") else {
        return Vec::new();
    };
    if message.get("customType").and_then(Value::as_str) != Some("subagent-notify") {
        return Vec::new();
    }
    let mut runs = Vec::new();
    if let Some(items) = message.pointer("/details/runs").and_then(Value::as_array) {
        for item in items {
            let Some(run_id) = valid_run_id(item.get("runId").and_then(Value::as_str)) else {
                continue;
            };
            let raw_status = item.get("status").and_then(Value::as_str).map(str::to_string);
            let status = raw_status
                .as_deref()
                .map(status_from_text)
                .unwrap_or("unknown")
                .to_string();
            runs.push(NormalizedNotifyRun {
                run_id,
                status,
                raw_status,
                agent: item.get("agent").and_then(Value::as_str).map(str::to_string),
                async_dir: item.get("asyncDir").and_then(Value::as_str).map(str::to_string),
                duration_ms: item.get("durationMs").and_then(Value::as_u64),
                session_value: item
                    .get("sessionValue")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                source: SOURCE_NOTIFY.to_string(),
            });
        }
    }
    runs
}

// ---- Layered model/thinking evidence ------------------------------------

/// One host-observed child assistant `{provider, model}` metadata row. Only
/// metadata is kept: no content, no thinking text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AssistantModelObservation {
    pub provider: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    pub assistant_turn: u64,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at_ms: Option<u64>,
    #[serde(default)]
    pub first_observed: bool,
}

/// Per-child layered evidence: requested, upstream effective, upstream
/// `resolvedModel`, and host-observed child assistant metadata each keep their
/// own source and history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ChildModelEvidence {
    pub index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
    pub requested_model: ModelValue,
    pub requested_thinking: ModelValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_model: Option<ReportedModel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effective_history: Vec<ReportedModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_thinking: Option<ModelValue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effective_thinking_history: Vec<ModelValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_model: Option<ReportedModel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolved_history: Vec<ReportedModel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub observed_assistant: Vec<AssistantModelObservation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    #[serde(default)]
    pub late: bool,
    #[serde(default)]
    pub requested_vs_reported: String,
    #[serde(default)]
    pub thinking_vs_requested: String,
    #[serde(default)]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<ChildProgress>,
}

/// Incremental read offsets keyed by artifact; the next tick reads only new bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceOffsets {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub session_files: BTreeMap<String, u64>,
}

/// Persisted evidence document for one run
/// (`<data_dir>/pi-subagents/lifecycle/evidence/<runId>.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelEvidenceDocument {
    pub schema: u32,
    pub run_id: String,
    pub owner_session: String,
    pub mode: NormalizedMode,
    pub operation: NormalizedOperation,
    pub identity: RunIdentity,
    pub requested_model: ModelValue,
    pub requested_thinking: ModelValue,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<ChildModelEvidence>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub late_observations: Vec<String>,
    #[serde(default)]
    pub offsets: EvidenceOffsets,
    pub status: String,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

fn push_unique(target: &mut Vec<String>, value: String) {
    if !value.is_empty() && !target.iter().any(|existing| existing == &value) {
        target.push(value);
    }
}

fn merge_requested_value(target: &mut ModelValue, incoming: &ModelValue) {
    if incoming.value.is_none() && incoming.source == SOURCE_UNKNOWN {
        return;
    }
    if target.value.is_none() && incoming.value.is_some() {
        let mut adopted = incoming.clone();
        if adopted.source == SOURCE_UPSTREAM_REQUESTED {
            adopted.source = SOURCE_ROLE_DEFAULT.to_string();
        }
        *target = adopted;
        return;
    }
    if target.value.is_none() && target.source == SOURCE_UNKNOWN {
        let mut adopted = incoming.clone();
        if adopted.source == SOURCE_UPSTREAM_REQUESTED {
            adopted.source = SOURCE_ROLE_DEFAULT.to_string();
        }
        *target = adopted;
    }
}

fn reported_matches_requested(reported: &ReportedModel, requested: &str) -> bool {
    let (base, _) = split_known_thinking_suffix(requested);
    if reported.full_id().eq_ignore_ascii_case(base) {
        return true;
    }
    // A bare reported id (`deterministic-1`) matches the leaf of a qualified
    // requested id (`fixture/deterministic-1`); a provider-qualified id with
    // `/` (`fixture/family/deterministic-1`) keeps its full suffix.
    if reported.provider.trim().is_empty() {
        let requested_tail = base.rsplit('/').next().unwrap_or(base);
        return reported.model == requested_tail || reported.model == base;
    }
    let requested_leaf = base.rsplit('/').next().unwrap_or(base);
    reported.model == requested_leaf && base.starts_with(&format!("{}/", reported.provider))
}

fn add_effective_model(child: &mut ChildModelEvidence, model: ReportedModel) {
    if let Some(existing) = &child.effective_model {
        if existing.same_identity(&model) {
            if !child
                .effective_history
                .iter()
                .any(|entry| entry.same_identity(&model) && entry.source == model.source)
            {
                child.effective_history.push(model.clone());
            }
        } else {
            push_unique(
                &mut child.conflicts,
                format!(
                    "effective model changed: {} ({}) -> {} ({})",
                    existing.full_id(),
                    existing.source,
                    model.full_id(),
                    model.source
                ),
            );
            if !child.effective_history.iter().any(|entry| entry.same_identity(&model)) {
                child.effective_history.push(model.clone());
            }
            child.effective_model = Some(model.clone());
        }
    } else {
        child.effective_model = Some(model.clone());
        if !child
            .effective_history
            .iter()
            .any(|entry| entry.same_identity(&model) && entry.source == model.source)
        {
            child.effective_history.push(model);
        }
    }
}

fn add_resolved_model(child: &mut ChildModelEvidence, model: ReportedModel) {
    if let Some(existing) = &child.resolved_model {
        if existing.same_identity(&model) {
            if existing.source != model.source {
                push_unique(
                    &mut child.conflicts,
                    format!(
                        "resolvedModel reported by multiple sources: {} vs {}",
                        existing.source, model.source
                    ),
                );
            }
        } else {
            push_unique(
                &mut child.conflicts,
                format!(
                    "resolvedModel changed: {} ({}) -> {} ({})",
                    existing.full_id(),
                    existing.source,
                    model.full_id(),
                    model.source
                ),
            );
            if !child.resolved_history.iter().any(|entry| entry.same_identity(&model)) {
                child.resolved_history.push(existing.clone());
            }
            child.resolved_model = Some(model.clone());
        }
    } else {
        child.resolved_model = Some(model.clone());
    }
    if !child
        .resolved_history
        .iter()
        .any(|entry| entry.same_identity(&model) && entry.source == model.source)
    {
        child.resolved_history.push(model);
    }
    if let (Some(resolved), Some(effective)) = (&child.resolved_model, &child.effective_model) {
        if !resolved.same_identity(effective) {
            push_unique(
                &mut child.conflicts,
                format!(
                    "resolvedModel {} differs from effective model {} ({} / {})",
                    resolved.full_id(),
                    effective.full_id(),
                    resolved.source,
                    effective.source
                ),
            );
        }
    }
}

impl ModelEvidenceDocument {
    fn ensure_child(&mut self, index: usize, agent: Option<&str>) -> &mut ChildModelEvidence {
        if !self.children.iter().any(|child| child.index == index) {
            self.children.push(ChildModelEvidence {
                index,
                agent: agent.map(str::to_string),
                requested_model: self.requested_model.clone(),
                requested_thinking: self.requested_thinking.clone(),
                ..ChildModelEvidence::default()
            });
            self.children.sort_by_key(|child| child.index);
        }
        let position = self
            .children
            .iter()
            .position(|child| child.index == index)
            .expect("child exists");
        let child = &mut self.children[position];
        if let Some(agent) = agent.filter(|value| !value.trim().is_empty()) {
            match &child.agent {
                Some(existing) if existing != agent => push_unique(
                    &mut child.conflicts,
                    format!("child {index} agent changed from {existing} to {agent}"),
                ),
                None => child.agent = Some(agent.to_string()),
                _ => {}
            }
        }
        child
    }

    /// Create a fresh evidence document from a normalized request and identity.
    #[must_use]
    pub fn from_request(
        run_id: &str,
        owner_session: &str,
        identity: &RunIdentity,
        request: &NormalizedRequest,
        now_ms: u64,
    ) -> Self {
        let mut document = Self {
            schema: MODEL_EVIDENCE_SCHEMA,
            run_id: run_id.to_string(),
            owner_session: owner_session.to_string(),
            mode: request.mode,
            operation: request.operation,
            identity: identity.clone(),
            requested_model: request.requested_model.clone(),
            requested_thinking: request.requested_thinking.clone(),
            children: Vec::new(),
            conflicts: Vec::new(),
            late_observations: Vec::new(),
            offsets: EvidenceOffsets::default(),
            status: EVIDENCE_STATUS_UNKNOWN.to_string(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };
        if document.identity.run_id.is_none() {
            document.identity.run_id = Some(run_id.to_string());
        }
        let requests = if request.children.is_empty() {
            vec![NormalizedChildRequest {
                index: 0,
                agent: None,
                requested_model: request.requested_model.clone(),
                requested_thinking: request.requested_thinking.clone(),
            }]
        } else {
            request.children.clone()
        };
        for child_request in requests {
            let child = document.ensure_child(child_request.index, child_request.agent.as_deref());
            child.requested_model = child_request.requested_model;
            child.requested_thinking = child_request.requested_thinking;
        }
        document.refresh_status();
        document
    }

    /// Merge a normalized request without overwriting earlier conflicting
    /// requested values. Duplicate identical applications are idempotent.
    pub fn apply_request(
        &mut self,
        request: &NormalizedRequest,
        agent: Option<&str>,
        now_ms: u64,
        late: bool,
    ) {
        self.updated_at_ms = now_ms;
        if self.mode == NormalizedMode::Unspecified && request.mode != NormalizedMode::Unspecified {
            self.mode = request.mode;
        } else if request.mode != NormalizedMode::Unspecified && request.mode != self.mode {
            push_unique(
                &mut self.conflicts,
                format!(
                    "requested mode conflict: existing {} vs incoming {}",
                    self.mode.as_str(),
                    request.mode.as_str()
                ),
            );
        }
        if self.operation == NormalizedOperation::Unspecified
            && request.operation != NormalizedOperation::Unspecified
        {
            self.operation = request.operation;
        } else if request.operation != NormalizedOperation::Unspecified
            && request.operation != self.operation
            && self.operation != NormalizedOperation::Single
        {
            push_unique(
                &mut self.conflicts,
                format!(
                    "requested operation conflict: existing {} vs incoming {}",
                    self.operation.as_str(),
                    request.operation.as_str()
                ),
            );
        }
        merge_requested_value(&mut self.requested_model, &request.requested_model);
        merge_requested_value(&mut self.requested_thinking, &request.requested_thinking);
        let requests = if request.children.is_empty() {
            vec![NormalizedChildRequest {
                index: 0,
                agent: agent.map(str::to_string),
                requested_model: request.requested_model.clone(),
                requested_thinking: request.requested_thinking.clone(),
            }]
        } else {
            request.children.clone()
        };
        for child_request in requests {
            let child = self.ensure_child(child_request.index, child_request.agent.as_deref());
            merge_requested_value(&mut child.requested_model, &child_request.requested_model);
            merge_requested_value(&mut child.requested_thinking, &child_request.requested_thinking);
            if late {
                child.late = true;
            }
        }
        if late {
            push_unique(
                &mut self.late_observations,
                format!("late request evidence recorded at {now_ms}"),
            );
        }
        self.refresh_status();
    }

    /// Merge normalized outcome children (receipt/result/status-derived).
    /// Conflicting values are recorded and kept in history instead of being
    /// silently overwritten.
    pub fn apply_outcome(&mut self, outcome: &NormalizedToolOutcome, now_ms: u64, late: bool) {
        self.updated_at_ms = now_ms;
        if let Some(kind) = &outcome.identity.identity_kind {
            if self.identity.identity_kind.is_none() {
                self.identity.identity_kind = Some(kind.clone());
            }
        }
        if self.identity.tool_call_id.is_none() {
            self.identity.tool_call_id = outcome.identity.tool_call_id.clone();
        } else if outcome.identity.tool_call_id.is_some()
            && outcome.identity.tool_call_id != self.identity.tool_call_id
        {
            push_unique(
                &mut self.conflicts,
                format!(
                    "toolCallId conflict: existing {:?} vs incoming {:?}",
                    self.identity.tool_call_id, outcome.identity.tool_call_id
                ),
            );
        }
        if self.identity.async_id.is_none() {
            self.identity.async_id = outcome.identity.async_id.clone();
        }
        if self.identity.async_dir.is_none() {
            self.identity.async_dir = outcome.identity.async_dir.clone();
        }
        if self.identity.workflow_run_id.is_none() {
            self.identity.workflow_run_id = outcome.identity.workflow_run_id.clone();
        }
        if outcome.identity.workflow_receipt_run_id_equals_tool_call_id {
            self.identity.workflow_receipt_run_id_equals_tool_call_id = true;
        }
        if let Some(mode) = outcome.mode {
            if self.mode == NormalizedMode::Unspecified {
                self.mode = mode;
            } else if self.mode != mode {
                push_unique(
                    &mut self.conflicts,
                    format!(
                        "receipt mode conflict: existing {} vs receipt {} ({:?})",
                        self.mode.as_str(),
                        mode.as_str(),
                        outcome.mode_source
                    ),
                );
            }
        }
        if let Some(operation) = outcome.operation {
            if self.operation == NormalizedOperation::Unspecified {
                self.operation = operation;
            } else if self.operation != operation
                && self.operation != NormalizedOperation::Single
                && operation != NormalizedOperation::Single
                && operation != NormalizedOperation::Workflow
            {
                push_unique(
                    &mut self.conflicts,
                    format!(
                        "receipt operation conflict: existing {} vs receipt {}",
                        self.operation.as_str(),
                        operation.as_str()
                    ),
                );
            }
        }
        for conflict in &outcome.conflicts {
            push_unique(&mut self.conflicts, conflict.clone());
        }
        for result in &outcome.children {
            let existing_child_requested = self
                .children
                .iter()
                .find(|child| child.index == result.index)
                .map(|child| child.requested_model.clone());
            let mut pre_conflicts: Vec<String> = Vec::new();
            if let Some(requested) = &result.requested_model {
                if let Some(existing) = existing_child_requested.as_ref() {
                    if let (Some(existing_value), Some(incoming_value)) =
                        (existing.value.as_deref(), requested.value.as_deref())
                    {
                        if existing_value != incoming_value {
                            pre_conflicts.push(format!(
                                "child {} requested model conflict: {:?} vs upstream {:?}",
                                result.index, existing_value, incoming_value
                            ));
                        }
                    }
                    if existing.source == SOURCE_EXPLICIT_INHERIT
                        && requested.value.is_some()
                    {
                        pre_conflicts.push(format!(
                            "child {} requested inherit but upstream reports requestedModel {:?}",
                            result.index, requested.value
                        ));
                    }
                }
                merge_requested_value(&mut self.requested_model, requested);
                if let Some(thinking) = &result.requested_thinking {
                    merge_requested_value(&mut self.requested_thinking, thinking);
                }
            }
            let child = self.ensure_child(result.index, result.agent.as_deref());
            for conflict in pre_conflicts {
                push_unique(&mut child.conflicts, conflict);
            }
            if child.session_digest.is_none() {
                child.session_digest = result.session_digest.clone();
                child.session_name = result.session_name.clone();
            } else if result.session_digest.is_some()
                && result.session_digest != child.session_digest
            {
                push_unique(
                    &mut child.conflicts,
                    format!(
                        "child {} session identity changed: {:?} vs {:?}",
                        result.index, child.session_digest, result.session_digest
                    ),
                );
            }
            if let Some(requested) = &result.requested_model {
                merge_requested_value(&mut child.requested_model, requested);
                if let Some(thinking) = &result.requested_thinking {
                    merge_requested_value(&mut child.requested_thinking, thinking);
                }
            }
            if let Some(model) = &result.effective_model {
                let mut model = model.clone();
                model.observed_at_ms = Some(now_ms);
                add_effective_model(child, model);
            }
            if let Some(thinking) = &result.effective_thinking {
                let mut thinking = thinking.clone();
                if let Some(existing) = &child.effective_thinking {
                    if existing.value != thinking.value {
                        if !child
                            .effective_thinking_history
                            .iter()
                            .any(|item| item.value == existing.value)
                        {
                            child.effective_thinking_history.push(existing.clone());
                        }
                        push_unique(
                            &mut child.conflicts,
                            format!(
                                "child {} effective thinking changed from {:?} to {:?}",
                                result.index, existing.value, thinking.value
                            ),
                        );
                    }
                }
                if !child
                    .effective_thinking_history
                    .iter()
                    .any(|item| item.value == thinking.value)
                {
                    child.effective_thinking_history.push(thinking.clone());
                }
                thinking
                    .raw
                    .get_or_insert_with(|| thinking.value.clone().unwrap_or_default());
                child.effective_thinking = Some(thinking);
            }
            if let Some(launch) = &result.launch_model {
                if child.launch_model.is_none() {
                    child.launch_model = Some(launch.clone());
                } else if child.launch_model.as_ref() != Some(launch) {
                    push_unique(
                        &mut child.conflicts,
                        format!(
                            "child {} launch model changed from {:?} to {launch}",
                            result.index, child.launch_model
                        ),
                    );
                }
            }
            if let Some(launch_thinking) = &result.launch_thinking {
                if child.launch_thinking.is_none() {
                    child.launch_thinking = Some(launch_thinking.clone());
                }
            }
            if let Some(resolved) = &result.resolved_model {
                let mut resolved = resolved.clone();
                resolved.observed_at_ms = Some(now_ms);
                add_resolved_model(child, resolved);
            }
            if let Some(progress) = &result.progress {
                let mut progress = progress.clone();
                progress.observed_at_ms = Some(now_ms);
                child.progress = Some(progress);
            }
            if late {
                child.late = true;
            }
        }
        if late {
            let message = format!("late outcome evidence recorded at {now_ms}");
            push_unique(&mut self.late_observations, message.clone());
            push_unique(&mut self.conflicts, message);
        }
        // Upstream omits `requestedModel` when the child inherited the parent
        // model. Only mark that source when this outcome reported no requested
        // model at all and no explicit request was already recorded; a later
        // pinned role result replaces the unknown value with role_default.
        let any_requested_reported = outcome
            .children
            .iter()
            .any(|child| child.requested_model.is_some());
        if !outcome.legacy && !any_requested_reported && outcome.kind != "update" {
            if self.requested_model.value.is_none()
                && self.requested_model.source == SOURCE_UNKNOWN
            {
                self.requested_model.source = SOURCE_PARENT_INHERITANCE.to_string();
                self.requested_model.raw = Some("inherit".to_string());
            }
            for child in &mut self.children {
                if child.requested_model.value.is_none()
                    && child.requested_model.source == SOURCE_UNKNOWN
                {
                    child.requested_model.source = SOURCE_PARENT_INHERITANCE.to_string();
                    child.requested_model.raw = Some("inherit".to_string());
                }
            }
        }
        self.refresh_status();
    }

    /// Record child assistant metadata against a specific child/step index.
    pub fn record_child_assistant_at(
        &mut self,
        index: usize,
        agent: Option<&str>,
        mut observation: AssistantModelObservation,
        now_ms: u64,
        late: bool,
    ) {
        self.updated_at_ms = now_ms;
        observation.observed_at_ms = Some(now_ms);
        let child = self.ensure_child(index, agent);
        let duplicate = child.observed_assistant.iter().any(|existing| {
            existing.provider == observation.provider
                && existing.model == observation.model
                && existing.thinking == observation.thinking
                && existing.source == observation.source
                && existing.assistant_turn == observation.assistant_turn
        });
        if duplicate {
            return;
        }
        if let Some(existing) = child
            .observed_assistant
            .iter()
            .find(|existing| existing.assistant_turn == observation.assistant_turn)
        {
            if existing.provider != observation.provider || existing.model != observation.model {
                push_unique(
                    &mut child.conflicts,
                    format!(
                        "conflicting child assistant metadata for child {index} turn {}: {}/{} vs {}/{} ({})",
                        observation.assistant_turn,
                        existing.provider,
                        existing.model,
                        observation.provider,
                        observation.model,
                        observation.source
                    ),
                );
            }
        }
        let is_first = child.observed_assistant.is_empty();
        observation.first_observed = is_first;
        child.observed_assistant.push(observation);
        if child.observed_assistant.len() > MAX_EVIDENCE_HISTORY {
            let excess = child.observed_assistant.len() - MAX_EVIDENCE_HISTORY;
            child.observed_assistant.drain(0..excess);
        }
        if late {
            child.late = true;
            push_unique(
                &mut self.late_observations,
                format!("late child assistant metadata recorded at {now_ms}"),
            );
        }
        self.refresh_status();
    }

    /// Recompute stable, UI-agnostic statuses from the layered evidence.
    pub fn refresh_status(&mut self) {
        let mut all_conflicts: Vec<String> = Vec::new();
        for conflict in &self.conflicts {
            push_unique(&mut all_conflicts, conflict.clone());
        }
        let mut any_reported = false;
        let mut any_changed = false;
        for child in &mut self.children {
            let requested = child
                .requested_model
                .value
                .as_deref()
                .map(split_known_thinking_suffix)
                .map(|(base, _)| base);
            let mut reported: Vec<ReportedModel> = Vec::new();
            if let Some(model) = &child.resolved_model {
                reported.push(model.clone());
            }
            if let Some(model) = &child.effective_model {
                reported.push(model.clone());
            }
            for observation in &child.observed_assistant {
                reported.push(ReportedModel {
                    provider: observation.provider.clone(),
                    model: observation.model.clone(),
                    source: observation.source.clone(),
                    observed_at_ms: observation.observed_at_ms,
                });
            }
            child.requested_vs_reported = if requested.is_none() || reported.is_empty() {
                "unknown".to_string()
            } else if reported
                .iter()
                .all(|model| reported_matches_requested(model, requested.unwrap_or_default()))
            {
                "match".to_string()
            } else {
                "mismatch".to_string()
            };
            let requested_thinking = child.requested_thinking.value.as_deref();
            let effective_thinking = child
                .effective_thinking
                .as_ref()
                .and_then(|value| value.value.as_deref());
            child.thinking_vs_requested = match (requested_thinking, effective_thinking) {
                (Some(requested), Some(effective)) if requested == effective => "match".to_string(),
                (Some(_), Some(_)) => "mismatch".to_string(),
                _ => "unknown".to_string(),
            };
            let has_reported_child =
                !reported.is_empty() || !child.observed_assistant.is_empty();
            if has_reported_child {
                any_reported = true;
            }
            let has_requested = child.requested_model.value.is_some()
                || child.requested_thinking.value.is_some()
                || child.requested_model.source == SOURCE_EXPLICIT_INHERIT;
            child.status = if !child.conflicts.is_empty() {
                EVIDENCE_STATUS_CONFLICT.to_string()
            } else if has_reported_child {
                if child.requested_vs_reported == "mismatch"
                    || child.thinking_vs_requested == "mismatch"
                {
                    any_changed = true;
                    EVIDENCE_STATUS_CHANGED.to_string()
                } else {
                    EVIDENCE_STATUS_REPORTED.to_string()
                }
            } else if has_requested {
                EVIDENCE_STATUS_REQUESTED_ONLY.to_string()
            } else {
                EVIDENCE_STATUS_UNKNOWN.to_string()
            };
            for conflict in &child.conflicts {
                push_unique(&mut all_conflicts, conflict.clone());
            }
            if child.conflicts.iter().any(|conflict| {
                conflict.contains("conflicting child assistant") || conflict.contains("changed")
            }) {
                any_changed = true;
            }
        }
        let has_conflict = !all_conflicts.is_empty()
            || self
                .children
                .iter()
                .any(|child| child.status == EVIDENCE_STATUS_CONFLICT);
        self.conflicts = all_conflicts;
        let any_requested = self.requested_model.value.is_some()
            || self.requested_thinking.value.is_some()
            || self.requested_model.source == SOURCE_EXPLICIT_INHERIT
            || self
                .children
                .iter()
                .any(|child| child.status == EVIDENCE_STATUS_REQUESTED_ONLY);
        self.status = if has_conflict {
            EVIDENCE_STATUS_CONFLICT.to_string()
        } else if any_reported {
            if any_changed
                || self
                    .children
                    .iter()
                    .any(|child| child.status == EVIDENCE_STATUS_CHANGED)
            {
                EVIDENCE_STATUS_CHANGED.to_string()
            } else {
                EVIDENCE_STATUS_REPORTED.to_string()
            }
        } else if any_requested {
            EVIDENCE_STATUS_REQUESTED_ONLY.to_string()
        } else {
            EVIDENCE_STATUS_UNKNOWN.to_string()
        };
    }
}

/// Normalize one child item from a status snapshot or result file into the
/// same layered child shape used by tool receipts. `source` is the artifact
/// layer (`upstream_status` or `upstream_result`).
#[must_use]
pub fn normalize_snapshot_item(item: &Value, index: usize, source: &str) -> NormalizedChildResult {
    let mut child = NormalizedChildResult {
        index,
        agent: item.get("agent").and_then(Value::as_str).map(str::to_string),
        exit_code: item.get("exitCode").and_then(Value::as_i64),
        status: "unknown".to_string(),
        step: item.get("step").and_then(Value::as_i64),
        ..NormalizedChildResult::default()
    };
    let raw_status = item
        .get("status")
        .and_then(Value::as_str)
        .or_else(|| item.pointer("/progress/status").and_then(Value::as_str))
        .unwrap_or("")
        .to_string();
    let raw_lower = raw_status.to_ascii_lowercase();
    let item_error = item
        .get("error")
        .and_then(Value::as_str)
        .or_else(|| item.get("errorMessage").and_then(Value::as_str))
        .map(str::to_string)
        .filter(|text| !text.trim().is_empty());
    let timed_out = item.get("timedOut").and_then(Value::as_bool) == Some(true)
        || raw_lower.contains("timeout")
        || raw_lower.contains("timed_out")
        || raw_lower.contains("timed out")
        || item_error.as_deref().is_some_and(text_signals_timeout);
    let stopped = item.get("stopped").and_then(Value::as_bool) == Some(true)
        || item.get("cancelled").and_then(Value::as_bool) == Some(true)
        || item.get("interrupted").and_then(Value::as_bool) == Some(true)
        || status_from_text(&raw_status) == "interrupted";
    if timed_out {
        child.status = "failed".to_string();
        child.status_reason = Some("timed_out".to_string());
    } else if stopped {
        child.status = "interrupted".to_string();
        child.status_reason = Some("stopped".to_string());
    } else {
        let success = item.get("success").and_then(Value::as_bool);
        let ok = match success {
            Some(value) => value,
            None => match child.exit_code {
                Some(code) => code == 0 && item_error.is_none(),
                None => status_from_text(&raw_status) == "completed" && item_error.is_none(),
            },
        };
        if ok {
            child.status = "completed".to_string();
            child.status_reason = Some("completed".to_string());
        } else if status_from_text(&raw_status) == "running"
            || (raw_status.is_empty() && child.exit_code.is_none() && success.is_none())
        {
            child.status = "running".to_string();
            child.status_reason = Some("running".to_string());
        } else {
            child.status = "failed".to_string();
            child.status_reason = Some("failed".to_string());
        }
    }
    child.error = item_error;
    if let Some(raw) = item.get("requestedModel").and_then(Value::as_str) {
        let (value, suffix) = model_value_from_raw(raw, SOURCE_UPSTREAM_REQUESTED);
        child.requested_model = Some(value);
        if let Some(level) = suffix {
            child.requested_thinking = Some(ModelValue::known(
                &level,
                SOURCE_UPSTREAM_REQUESTED,
                Some(format!(":{level}")),
            ));
        }
    }
    if let Some(raw) = item.get("model").and_then(Value::as_str) {
        child.effective_model = reported_model_from_string(raw, source);
    }
    if let Some(raw) = item.get("thinking").and_then(Value::as_str) {
        child.effective_thinking = Some(ModelValue::known(raw, source, Some(raw.to_string())));
    }
    child.launch_model = item
        .get("launchModel")
        .and_then(Value::as_str)
        .map(str::to_string);
    child.launch_thinking = item
        .get("launchThinking")
        .and_then(Value::as_str)
        .map(str::to_string);
    if let Some(resolved) = item.get("resolvedModel") {
        if let (Some(provider), Some(model)) = (
            resolved.get("provider").and_then(Value::as_str),
            resolved.get("model").and_then(Value::as_str),
        ) {
            if !provider.trim().is_empty() && !model.trim().is_empty() {
                child.resolved_model = Some(ReportedModel {
                    provider: provider.to_string(),
                    model: model.to_string(),
                    source: SOURCE_UPSTREAM_RESOLVED.to_string(),
                    observed_at_ms: None,
                });
            }
        }
    }
    if let Some(session_file) = item.get("sessionFile").and_then(Value::as_str) {
        child.session_digest = Some(crate::native_subagents::sha256_hex(
            session_file.as_bytes(),
        ));
        child.session_name = item
            .get("sessionName")
            .and_then(Value::as_str)
            .map(str::to_string);
        child.session_file = Some(session_file.to_string());
    }
    child.usage = item.get("usage").filter(|value| !value.is_null()).cloned();
    child.progress = normalize_child_progress(item, None);
    child
}

// ---- Model catalog validation (fail before spawn, never silently fall back) --

/// One available model in the host-provided catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCatalogEntry {
    pub provider: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thinking_levels: Vec<String>,
}

/// Validated model/thinking request decision used before any binding/spawn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ValidatedModelRequest {
    pub requested_model: ModelValue,
    pub requested_thinking: ModelValue,
    pub inherited: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
}

fn find_catalog_entry<'a>(
    query: &str,
    catalog: &'a [ModelCatalogEntry],
) -> std::result::Result<&'a ModelCatalogEntry, String> {
    let (base, _) = split_known_thinking_suffix(query);
    let query = base.trim();
    if query.is_empty() {
        return Err("model request is empty".to_string());
    }
    if catalog.is_empty() {
        return Err(format!(
            "model request {query:?} cannot be verified: the host model catalog is unavailable"
        ));
    }
    if let Some(entry) = catalog
        .iter()
        .find(|entry| format!("{}/{}", entry.provider, entry.id) == query)
    {
        return Ok(entry);
    }
    let (provider_prefix, remainder) = match query.split_once('/') {
        Some((provider, rest)) if !provider.is_empty() && !rest.is_empty() => { (Some(provider), rest) }
        _ => (None, query),
    };
    if let Some(prefix) = provider_prefix {
        let provider_matches: Vec<&ModelCatalogEntry> = catalog
            .iter()
            .filter(|entry| entry.provider.eq_ignore_ascii_case(prefix) && entry.id == remainder)
            .collect();
        if provider_matches.len() == 1 {
            return Ok(provider_matches[0]);
        }
        if provider_matches.len() > 1 {
            return Err(format!(
                "model request {query:?} is ambiguous across providers: {}",
                provider_matches
                    .iter()
                    .map(|entry| format!("{}/{}", entry.provider, entry.id))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        let known_provider = catalog
            .iter()
            .any(|entry| entry.provider.eq_ignore_ascii_case(prefix));
        if known_provider {
            return Err(format!(
                "model request {query:?} is unavailable for provider {prefix:?}"
            ));
        }
    }
    let matches: Vec<&ModelCatalogEntry> = catalog.iter().filter(|entry| entry.id == query).collect();
    match matches.len() {
        1 => Ok(matches[0]),
        0 => Err(format!(
            "model request {query:?} is unavailable in the host model catalog"
        )),
        count => Err(format!(
            "model request {query:?} is ambiguous across {count} providers: {}",
            matches
                .iter()
                .map(|entry| format!("{}/{}", entry.provider, entry.id))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// Validate requested model/thinking against the host catalog and fail before
/// a child is spawned. Unavailable, ambiguous, or invalid thinking values are
/// explicit errors; nothing falls back to the parent model or another level.
///
/// `parent_model` is only used when the request explicitly inherits (`inherit`
/// or no model requested) to record the requested inheritance source; it never
/// sets a reported/measured model.
pub fn validate_requested_model(
    model: &ModelValue,
    thinking: &ModelValue,
    parent_model: Option<&(String, String)>,
    catalog: &[ModelCatalogEntry],
) -> std::result::Result<ValidatedModelRequest, String> {
    let mut decision = ValidatedModelRequest {
        requested_model: model.clone(),
        requested_thinking: thinking.clone(),
        ..ValidatedModelRequest::default()
    };
    let thinking_value = thinking
        .value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(value) = thinking_value {
        if !crate::model::THINKING_LEVELS.contains(&value) {
            return Err(format!(
                "invalid requested thinking level {value:?}: expected one of {:?}",
                crate::model::THINKING_LEVELS
            ));
        }
        decision.thinking = Some(value.to_string());
    }
    let inherits = model.source == SOURCE_EXPLICIT_INHERIT
        || model.value.as_deref() == Some("inherit")
        || model.value.is_none();
    let entry = if inherits {
        decision.inherited = true;
        if let Some((provider, id)) = parent_model {
            decision.provider = Some(provider.clone());
            decision.model = Some(id.clone());
            decision.full_id = Some(format!("{provider}/{id}"));
            catalog
                .iter()
                .find(|entry| entry.provider.eq_ignore_ascii_case(provider) && entry.id == *id)
                .or_else(|| {
                    let full = format!("{provider}/{id}");
                    catalog.iter().find(|entry| {
                        format!("{}/{}", entry.provider, entry.id).eq_ignore_ascii_case(&full)
                    })
                })
        } else {
            None
        }
    } else {
        let requested = model.value.as_deref().unwrap_or_default();
        let entry = find_catalog_entry(requested, catalog)?;
        decision.provider = Some(entry.provider.clone());
        decision.model = Some(entry.id.clone());
        decision.full_id = Some(format!("{}/{}", entry.provider, entry.id));
        Some(entry)
    };
    if let (Some(value), Some(entry)) = (thinking_value, entry) {
        if !entry.thinking_levels.is_empty()
            && !entry
                .thinking_levels
                .iter()
                .any(|level| level == value)
        {
            return Err(format!(
                "thinking level {value:?} is not supported by {}/{} (supported: {:?})",
                entry.provider, entry.id, entry.thinking_levels
            ));
        }
    }
    Ok(decision)
}

// ---- Bounded incremental artifact scans (metadata only) ------------------

fn read_incremental_lines(
    path: &Path,
    offset: u64,
    max_bytes: u64,
) -> std::result::Result<Option<(Vec<String>, u64, bool)>, String> {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("open {}: {error}", path.display())),
    };
    let len = file
        .metadata()
        .map_err(|error| format!("stat {}: {error}", path.display()))?
        .len();
    if offset > len {
        return Ok(Some((Vec::new(), 0, true)));
    }
    if offset == len {
        return Ok(Some((Vec::new(), offset, false)));
    }
    let read_len = (len - offset).min(max_bytes);
    file.seek(SeekFrom::Start(offset))
        .map_err(|error| format!("seek {}: {error}", path.display()))?;
    let mut buffer = vec![0u8; read_len as usize];
    file.read_exact(&mut buffer)
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    let chunk = String::from_utf8_lossy(&buffer).into_owned();
    let Some(last_newline) = chunk.rfind('\n') else {
        if offset + read_len >= len {
            return Ok(Some((Vec::new(), offset, false)));
        }
        return Ok(Some((Vec::new(), offset + read_len, true)));
    };
    let complete = &chunk[..last_newline];
    let lines: Vec<String> = complete
        .split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();
    let new_offset = offset + last_newline as u64 + 1;
    let truncated = new_offset < len && read_len == max_bytes;
    Ok(Some((lines, new_offset, truncated)))
}

/// Metadata extracted from one child assistant message; content is ignored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedAssistantMetadata {
    pub step_index: usize,
    pub agent: Option<String>,
    pub provider: String,
    pub model: String,
    pub thinking: Option<String>,
}

fn message_provider_model(
    message: &Value,
    step_index: usize,
    agent: Option<String>,
) -> Option<ScannedAssistantMetadata> {
    if message.get("role").and_then(Value::as_str) != Some("assistant") {
        return None;
    }
    let provider = message
        .get("provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())?
        .to_string();
    let model = message
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())?
        .to_string();
    let thinking = message
        .get("thinkingLevel")
        .and_then(Value::as_str)
        .filter(|level| crate::model::thinking_level(Some(level)).is_some())
        .map(str::to_string);
    Some(ScannedAssistantMetadata {
        step_index,
        agent,
        provider,
        model,
        thinking,
    })
}

/// Extract child assistant metadata from one `events.jsonl` line. Lines that
/// are not wrapped child `message_end` events for `run_id` are ignored, which
/// keeps mixed logs and parent messages out of evidence.
#[must_use]
pub fn event_assistant_metadata(line: &Value, run_id: &str) -> Option<ScannedAssistantMetadata> {
    if line.get("type").and_then(Value::as_str) != Some("message_end") {
        return None;
    }
    if line.get("subagentSource").and_then(Value::as_str) != Some("child") {
        return None;
    }
    if line.get("subagentRunId").and_then(Value::as_str) != Some(run_id) {
        return None;
    }
    let message = line.get("message")?;
    let step_index = line
        .get("subagentStepIndex")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let agent = line
        .get("subagentAgent")
        .and_then(Value::as_str)
        .map(str::to_string);
    message_provider_model(message, step_index, agent)
}

/// Extract child assistant metadata from one child `session.jsonl` line. Called
/// only for a session file whose identity is bound to the run/child.
#[must_use]
pub fn session_assistant_metadata(line: &Value) -> Option<ScannedAssistantMetadata> {
    let message = line.get("message")?;
    if message.get("role").and_then(Value::as_str).is_none()
        && line.get("role").and_then(Value::as_str).is_some()
    {
        return message_provider_model(line, 0, None);
    }
    message_provider_model(message, 0, None)
}

/// Scan new bytes of an `events.jsonl` file for child assistant metadata.
/// Returns `(metadata rows, new offset, truncated)`.
pub fn scan_events_for_child_assistant(
    path: &Path,
    run_id: &str,
    offset: u64,
) -> std::result::Result<(Vec<ScannedAssistantMetadata>, u64, bool), String> {
    let Some((lines, new_offset, truncated)) =
        read_incremental_lines(path, offset, MAX_EVIDENCE_SCAN_BYTES)?
    else {
        return Ok((Vec::new(), offset, false));
    };
    let mut rows = Vec::new();
    for line in lines {
        if let Ok(value) = serde_json::from_str::<Value>(&line) {
            if let Some(row) = event_assistant_metadata(&value, run_id) {
                rows.push(row);
            }
        }
    }
    Ok((rows, new_offset, truncated))
}

/// Scan new bytes of a child session JSONL file for assistant metadata.
/// Assistant turns are numbered in file order starting at `first_turn`.
pub fn scan_session_for_child_assistant(
    path: &Path,
    offset: u64,
    first_turn: u64,
) -> std::result::Result<(Vec<(u64, ScannedAssistantMetadata)>, u64, bool), String> {
    let Some((lines, new_offset, truncated)) =
        read_incremental_lines(path, offset, MAX_EVIDENCE_SCAN_BYTES)?
    else {
        return Ok((Vec::new(), offset, false));
    };
    let mut rows = Vec::new();
    let mut turn = first_turn;
    for line in lines {
        if let Ok(value) = serde_json::from_str::<Value>(&line) {
            if let Some(row) = session_assistant_metadata(&value) {
                turn += 1;
                rows.push((turn, row));
            }
        }
    }
    Ok((rows, new_offset, truncated))
}

// ---- Evidence persistence -------------------------------------------------

/// `<data_dir>/pi-subagents/lifecycle/evidence`.
pub fn evidence_root(data_dir: &Path) -> std::result::Result<PathBuf, String> {
    let (_, root) = crate::native_subagents::roots(data_dir)?;
    Ok(root.join("lifecycle").join("evidence"))
}

fn evidence_path(data_dir: &Path, run_id: &str) -> std::result::Result<PathBuf, String> {
    crate::native_subagents::validate_run_id(run_id)?;
    Ok(evidence_root(data_dir)?.join(format!("{run_id}.json")))
}

fn validate_evidence(document: &ModelEvidenceDocument) -> std::result::Result<(), String> {
    if document.schema != MODEL_EVIDENCE_SCHEMA {
        return Err(format!(
            "model evidence schema {} is not supported (expected {MODEL_EVIDENCE_SCHEMA})",
            document.schema
        ));
    }
    crate::native_subagents::validate_run_id(&document.run_id)?;
    if document.owner_session.trim().is_empty()
        || document.owner_session.chars().any(char::is_control)
    {
        return Err("model evidence requires a non-empty owner session".to_string());
    }
    Ok(())
}

/// Load one persisted evidence document; `None` when never created. A corrupt
/// file is an error, not silently replaced.
pub fn load_model_evidence(
    data_dir: &Path,
    run_id: &str,
) -> std::result::Result<Option<ModelEvidenceDocument>, String> {
    let path = evidence_path(data_dir, run_id)?;
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("read model evidence {}: {error}", path.display())),
    };
    let document: ModelEvidenceDocument = serde_json::from_str(&text)
        .map_err(|error| format!("parse model evidence {}: {error}", path.display()))?;
    validate_evidence(&document)?;
    if document.run_id != run_id {
        return Err(format!(
            "model evidence {} claims run id {}",
            path.display(),
            document.run_id
        ));
    }
    Ok(Some(document))
}

/// Persist one evidence document atomically with private permissions.
pub fn save_model_evidence(
    data_dir: &Path,
    document: &ModelEvidenceDocument,
) -> std::result::Result<(), String> {
    validate_evidence(document)?;
    let path = evidence_path(data_dir, &document.run_id)?;
    if let Some(parent) = path.parent() {
        crate::native_subagents::ensure_private_dir(parent)?;
    }
    let mut text = serde_json::to_string_pretty(document).map_err(|error| error.to_string())?;
    text.push('\n');
    let temporary = path.with_extension("json.tmp");
    crate::native_subagents::write_private_file(&temporary, text.as_bytes())?;
    std::fs::rename(&temporary, &path)
        .map_err(|error| format!("replace {}: {error}", path.display()))?;
    Ok(())
}

/// Open or create the evidence document for a run and merge a request.
pub fn open_or_create_evidence(
    data_dir: &Path,
    run_id: &str,
    owner_session: &str,
    identity: &RunIdentity,
    request: &NormalizedRequest,
    now_ms: u64,
    late: bool,
) -> std::result::Result<ModelEvidenceDocument, String> {
    let mut document = match load_model_evidence(data_dir, run_id)? {
        Some(existing) => {
            if existing.owner_session != owner_session {
                return Err(format!(
                    "model evidence for {run_id} belongs to another owner session"
                ));
            }
            existing
        }
        None => {
            ModelEvidenceDocument::from_request(run_id, owner_session, identity, request, now_ms)
        }
    };
    document.apply_request(request, None, now_ms, late);
    document.refresh_status();
    save_model_evidence(data_dir, &document)?;
    Ok(document)
}

/// Merge one normalized outcome into the persisted evidence document. Returns
/// `None` when no evidence document exists yet (the caller decides whether to
/// create one from the request).
pub fn record_evidence_outcome(
    data_dir: &Path,
    run_id: &str,
    outcome: &NormalizedToolOutcome,
    now_ms: u64,
    late: bool,
) -> std::result::Result<Option<ModelEvidenceDocument>, String> {
    let Some(mut document) = load_model_evidence(data_dir, run_id)? else {
        return Ok(None);
    };
    document.apply_outcome(outcome, now_ms, late);
    save_model_evidence(data_dir, &document)?;
    Ok(Some(document))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "anvil-subagents-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn agent(id: &str, slug: &str, description: &str) -> DeclaredAgent {
        DeclaredAgent {
            id: id.to_string(),
            slug: slug.to_string(),
            title: slug.to_string(),
            description: description.to_string(),
            model: String::new(),
            tools: vec!["read".into(), "grep".into()],
            prompt: "You review diffs.".to_string(),
        }
    }

    #[test]
    fn writes_a_file_pi_would_load() {
        let dir = scratch("write");
        let report = sync(&dir, &[agent("ag-1", "reviewer", "Reviews a diff: correctness, risk")])
            .expect("sync");
        assert_eq!(report.written, 1);
        let text = std::fs::read_to_string(dir.join("reviewer.md")).expect("file");
        assert!(text.starts_with("---\nname: reviewer\n"));
        // A colon in prose must not turn the description into a mapping.
        assert!(text.contains("description: \"Reviews a diff: correctness, risk\""));
        assert!(text.contains("tools: read, grep"));
        assert!(text.contains("anvil: ag-1"));
        assert!(text.contains("You review diffs."));

        let scanned = scan(&dir);
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].name, "reviewer");
        assert_eq!(scanned[0].description, "Reviews a diff: correctness, risk");
        assert_eq!(scanned[0].owner.as_deref(), Some("ag-1"));
    }

    #[test]
    fn rewrites_only_when_the_text_changed() {
        let dir = scratch("idempotent");
        let mut row = agent("ag-1", "reviewer", "Reviews a diff");
        sync(&dir, &[row.clone()]).expect("first");
        let again = sync(&dir, &[row.clone()]).expect("second");
        assert_eq!(again.written, 0, "identical bytes must not be rewritten");

        row.description = "Reviews a diff and a plan".to_string();
        let changed = sync(&dir, &[row]).expect("third");
        assert_eq!(changed.written, 1);
    }

    #[test]
    fn never_deletes_a_file_it_did_not_write() {
        let dir = scratch("foreign");
        std::fs::write(
            dir.join("planner.md"),
            "---\nname: planner\ndescription: from pi\n---\n\nPlan.\n",
        )
        .expect("foreign file");

        // Same name, not ours: refused, and the file survives untouched.
        let report = sync(&dir, &[agent("ag-1", "planner", "mine")]).expect("sync");
        assert_eq!(report.written, 0);
        assert_eq!(report.conflicts.len(), 1);
        assert!(dir.join("planner.md").is_file());

        // Rows with no file of their own: the foreign file still survives.
        let empty = sync(&dir, &[]).expect("empty sync");
        assert_eq!(empty.removed, 0);
        assert!(dir.join("planner.md").is_file());
    }

    #[test]
    fn removal_follows_the_marker_not_the_name() {
        let dir = scratch("remove");
        sync(&dir, &[agent("ag-1", "old-name", "Reviews")]).expect("first");
        assert!(dir.join("old-name.md").is_file());

        // Renamed: the new file appears, the old one goes.
        let report = sync(&dir, &[agent("ag-1", "new-name", "Reviews")]).expect("rename");
        assert_eq!(report.written, 1);
        assert_eq!(report.removed, 1);
        assert!(dir.join("new-name.md").is_file());
        assert!(!dir.join("old-name.md").exists());

        // Deleted: nothing left behind.
        let gone = sync(&dir, &[]).expect("delete");
        assert_eq!(gone.removed, 1);
        assert!(scan(&dir).is_empty());
    }

    #[test]
    fn an_agent_without_a_description_is_reported_not_written() {
        let dir = scratch("nodesc");
        let mut row = agent("ag-1", "reviewer", "");
        row.title = String::new();
        let report = sync(&dir, &[row]).expect("sync");
        assert_eq!(report.written, 0);
        assert_eq!(report.skipped.len(), 1);
        assert!(scan(&dir).is_empty());
    }

    #[test]
    fn a_model_without_a_provider_is_not_pinned() {
        let dir = scratch("model");
        let mut row = agent("ag-1", "reviewer", "Reviews");
        row.model = "gpt-6.1-sol".to_string();
        sync(&dir, &[row.clone()]).expect("bare");
        let bare = std::fs::read_to_string(dir.join("reviewer.md")).expect("file");
        assert!(!bare.contains("model:"), "a bare id must not become a pin");

        row.model = "auto/gpt-6.1-sol".to_string();
        sync(&dir, &[row]).expect("qualified");
        let pinned = std::fs::read_to_string(dir.join("reviewer.md")).expect("file");
        assert!(pinned.contains("model: auto/gpt-6.1-sol"));
    }

    #[test]
    fn roster_lists_every_agent_and_says_what_to_do_without_one() {
        let dir = scratch("roster");
        std::fs::write(
            dir.join("scout.md"),
            "---\nname: scout\ndescription: Fast recon\n---\n\nRecon.\n",
        )
        .expect("pi agent");
        sync(&dir, &[agent("ag-1", "reviewer", "Reviews a diff")]).expect("sync");

        let text = roster(&dir, "auto", 4);
        assert!(text.contains("`scout` — Fast recon"));
        assert!(text.contains("`reviewer` — Reviews a diff"));
        assert!(text.contains("上面没有合适的就自己做"));
        assert!(text.contains("同时最多并行 4 个子任务"));

        let explicit = roster(&dir, "explicit", 4);
        assert!(explicit.contains("用户没有点名某个子 agent 时不要委派"));
        assert!(roster(&dir, "never", 4).is_empty());
        assert!(roster(&scratch("roster-empty"), "auto", 4).is_empty());
    }

    #[test]
    fn native_roster_uses_pi_subagents_sync_and_async_not_background_worker() {
        let text = native_roster("auto", 2);
        assert!(text.contains("`subagent`"), "{text}");
        assert!(text.contains("async: true"), "{text}");
        assert!(text.contains("async: false"), "{text}");
        assert!(text.contains("asyncByDefault: false"), "{text}");
        assert!(text.contains("boundedFanout"), "{text}");
        assert!(text.contains("只支持单个 agent"), "{text}");
        assert!(!text.contains("默认在后台异步运行"), "{text}");
        assert!(!text.contains("单个 agent 默认"), "{text}");
        assert!(!text.contains("显式传 `async: false` 同步执行"), "{text}");
        assert!(text.contains("同时最多并行 2 个子任务"), "{text}");
        assert!(text.contains("`scout`") && text.contains("`reviewer`") && text.contains("`worker`"));
        assert!(native_roster("never", 2).is_empty());
        assert!(native_roster("explicit", 2).contains("用户没有点名某个子 agent 时不要委派"));
    }

    #[test]
    fn legacy_stored_roster_is_rewritten_to_point_at_official_subagent() {
        let stored = "# Notes\n\n## 子 agent（委派）\n\n- `custom` — old\n- 同时最多并行 6 个子任务。\n+ 用户没有点名某个子 agent 时不要委派：自己完成。\n- 改用 `background_worker`。\n\n## 其他\nkeep me";
        let rewritten = rewrite_legacy_roster_for_native(stored);
        assert!(rewritten.contains("# Notes"), "{rewritten}");
        assert!(rewritten.contains("## 其他\nkeep me"), "{rewritten}");
        assert!(rewritten.contains("`subagent`"), "{rewritten}");
        assert!(rewritten.contains("async: false"), "{rewritten}");
        assert!(rewritten.contains("同时最多并行 6 个子任务"), "{rewritten}");
        assert!(rewritten.contains("用户没有点名某个子 agent 时不要委派"), "{rewritten}");
        assert!(!rewritten.contains("改用 `background_worker`"), "{rewritten}");
        assert!(rewritten.contains("不要使用 `background_worker`"), "{rewritten}");
        assert!(!rewritten.contains("`custom`"), "{rewritten}");
        // Already-native blocks are left byte-for-byte alone.
        let native = native_roster("auto", 4);
        assert_eq!(rewrite_legacy_roster_for_native(&native), native);
    }

    #[test]
    fn front_matter_without_name_or_description_is_not_an_agent() {
        let dir = scratch("broken");
        std::fs::write(dir.join("a.md"), "---\nname: only\n---\n\nbody\n").expect("a");
        std::fs::write(dir.join("b.md"), "no front matter\n").expect("b");
        assert!(scan(&dir).is_empty());
    }
}

#[cfg(test)]
mod native_tests {
    use super::*;

    const FOREGROUND_FIXTURE: &str =
        include_str!("../../../docs/evidence/pi-subagent-01/fixtures/foreground-tool-details.json");
    const ASYNC_RECEIPT_FIXTURE: &str =
        include_str!("../../../docs/evidence/pi-subagent-01/fixtures/async-tool-receipt.json");
    const NOTIFY_FIXTURE: &str =
        include_str!("../../../docs/evidence/pi-subagent-01/fixtures/subagent-notify-message.json");
    const STATUS_PARENT_EXIT_FIXTURE: &str =
        include_str!("../../../docs/evidence/pi-subagent-01/fixtures/status-complete-parent-exit.json");
    const ASYNC_RESULT_FIXTURE: &str =
        include_str!("../../../docs/evidence/pi-subagent-01/fixtures/async-result-file.json");
    const COMPLETION_REPLAY_FIXTURE: &str =
        include_str!("../../../docs/evidence/pi-subagent-01/fixtures/completion-replay.json");

    fn fixture_value(text: &str) -> Value {
        serde_json::from_str(text).expect("fixture JSON")
    }

    fn scratch(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "anvil-native-evidence-{name}-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn end_record(details: Value) -> Value {
        serde_json::json!({
            "type": "tool_execution_end",
            "toolCallId": "call_fixture_1",
            "toolName": "subagent",
            "isError": false,
            "result": { "content": [{ "type": "text", "text": "done" }], "details": details }
        })
    }

    fn catalog() -> Vec<ModelCatalogEntry> {
        vec![
            ModelCatalogEntry {
                provider: "fixture".into(),
                id: "deterministic-1".into(),
                thinking_levels: vec!["off".into(), "low".into(), "medium".into(), "high".into()],
            },
            ModelCatalogEntry {
                provider: "fixture".into(),
                id: "family/model-b".into(),
                thinking_levels: vec!["off".into(), "high".into()],
            },
            ModelCatalogEntry {
                provider: "other".into(),
                id: "family/model-b".into(),
                thinking_levels: vec!["off".into(), "high".into()],
            },
            ModelCatalogEntry {
                provider: "magpie".into(),
                id: "auto/deepseek-v4.1-flash".into(),
                thinking_levels: vec![
                    "off".into(),
                    "minimal".into(),
                    "low".into(),
                    "medium".into(),
                    "high".into(),
                ],
            },
        ]
    }

    #[test]
    fn fixtures_from_pi_subagent_01_normalize_into_layered_evidence() {
        // Foreground terminal details (fixtures/foreground-tool-details.json).
        let foreground = fixture_value(FOREGROUND_FIXTURE);
        let outcome = normalize_tool_outcome(&end_record(foreground["details"].clone()))
            .expect("foreground outcome");
        assert!(!outcome.legacy, "0.91 details are the new shape");
        assert!(!outcome.is_receipt_only);
        assert_eq!(outcome.mode, Some(NormalizedMode::Sync));
        assert_eq!(outcome.operation, Some(NormalizedOperation::Single));
        assert_eq!(
            outcome.identity.run_id.as_deref(),
            Some("00000000-0000-4000-8000-000000000001")
        );
        assert_eq!(outcome.children.len(), 1);
        let child = &outcome.children[0];
        assert_eq!(child.agent.as_deref(), Some("scout"));
        assert_eq!(child.status, "completed");
        assert_eq!(child.exit_code, Some(0));
        let effective = child.effective_model.as_ref().expect("effective model");
        assert_eq!(effective.provider, "fixture");
        assert_eq!(effective.model, "deterministic-1");
        assert_eq!(effective.source, SOURCE_UPSTREAM_RESULT);
        let thinking = child.effective_thinking.as_ref().expect("thinking");
        assert_eq!(thinking.value.as_deref(), Some("low"));
        assert_eq!(thinking.source, SOURCE_UPSTREAM_RESULT);
        assert!(child.session_digest.as_deref().is_some_and(|digest| digest.len() == 64));

        let args = serde_json::json!({
            "agent": "scout", "task": "fixture task", "async": false, "timeoutMs": 90000
        });
        let request = normalize_request(&args);
        let mut document = ModelEvidenceDocument::from_request(
            "00000000-0000-4000-8000-000000000001",
            "session-owner-fixture",
            &outcome.identity,
            &request,
            1_790_000_000_000,
        );
        document.apply_outcome(&outcome, 1_790_000_003_106, false);
        assert_eq!(document.status, EVIDENCE_STATUS_REPORTED);
        assert_eq!(document.requested_model.source, SOURCE_PARENT_INHERITANCE);
        assert!(document.conflicts.is_empty(), "{:?}", document.conflicts);

        // Status snapshot completes resolvedModel and launch metadata.
        let status_fixture = fixture_value(STATUS_PARENT_EXIT_FIXTURE);
        let steps = status_fixture["steps"].as_array().expect("status steps");
        let status_child = normalize_snapshot_item(&steps[0], 0, SOURCE_UPSTREAM_STATUS);
        assert_eq!(status_child.effective_model.as_ref().map(|m| m.full_id()), Some("fixture/deterministic-1".to_string()));
        assert_eq!(status_child.status, "completed");
        let resolved = status_child.resolved_model.as_ref().expect("resolvedModel");
        assert_eq!(resolved.provider, "fixture");
        assert_eq!(resolved.model, "deterministic-1");
        assert_eq!(resolved.source, SOURCE_UPSTREAM_RESOLVED);
        assert_eq!(status_child.launch_model.as_deref(), Some("fixture/deterministic-1:low"));
        assert_eq!(status_child.launch_thinking.as_deref(), Some("low"));
        let mut status_outcome = outcome.clone();
        status_outcome.children = vec![status_child];
        document.apply_outcome(&status_outcome, 1_790_000_004_000, false);
        assert_eq!(document.children[0].resolved_model.as_ref().map(|m| m.full_id()), Some("fixture/deterministic-1".to_string()));
        assert_eq!(document.children[0].requested_vs_reported, "unknown");
        assert!(document.conflicts.is_empty(), "{:?}", document.conflicts);

        // Async receipt shape: accepted, never completed, identity bound to runId.
        let receipt_fixture = fixture_value(ASYNC_RECEIPT_FIXTURE);
        let receipt = normalize_tool_outcome(&end_record(receipt_fixture["details"].clone()))
            .expect("async receipt");
        assert!(receipt.is_receipt_only);
        assert_eq!(receipt.mode, Some(NormalizedMode::Async));
        assert_eq!(receipt.identity.run_id.as_deref(), Some("00000000-0000-4000-8000-000000000001"));
        assert_eq!(receipt.identity.tool_call_id.as_deref(), Some("call_fixture_1"));
        assert_eq!(receipt.identity.async_id.as_deref(), Some("00000000-0000-4000-8000-000000000001"));
        assert!(receipt.identity.async_dir.as_deref().is_some_and(|dir| dir.ends_with("/async-subagent-runs/00000000-0000-4000-8000-000000000001")));
        assert_eq!(receipt.deadline_at_ms, Some(1790000090000));
        assert!(receipt.children.is_empty(), "receipt must not invent completed children");
        assert_eq!(receipt.operation, Some(NormalizedOperation::Single));

        // Notify message custom shape (message_end + message_start parse alike).
        let notify = fixture_value(NOTIFY_FIXTURE);
        let mut message_start = serde_json::json!({
            "type": "message_start", "message": notify["message"].clone()
        });
        let notify_end = serde_json::json!({
            "type": "message_end", "message": notify["message"].clone()
        });
        let end_runs = normalize_notify_record(&notify_end);
        assert_eq!(end_runs.len(), 1);
        assert_eq!(end_runs[0].run_id, "00000000-0000-4000-8000-000000000001");
        assert_eq!(end_runs[0].status, "completed");
        assert_eq!(end_runs[0].agent.as_deref(), Some("scout"));
        assert_eq!(end_runs[0].source, SOURCE_NOTIFY);
        message_start["type"] = serde_json::json!("message_start");
        assert_eq!(normalize_notify_record(&message_start).len(), 1);
        assert!(normalize_notify_record(&serde_json::json!({"type":"message_end","message":{"role":"assistant"}})).is_empty());

        // Async result file and completion replay shapes still normalize.
        let result_fixture = fixture_value(ASYNC_RESULT_FIXTURE);
        let result_item = normalize_snapshot_item(&result_fixture["results"][0], 0, SOURCE_UPSTREAM_RESULT);
        assert_eq!(result_item.status, "completed");
        assert_eq!(result_item.effective_model.as_ref().map(|m| m.full_id()), Some("fixture/deterministic-1".to_string()));
        assert_eq!(result_item.effective_thinking.as_ref().and_then(|v| v.value.as_deref()), Some("low"));
        let replay_fixture = fixture_value(COMPLETION_REPLAY_FIXTURE);
        assert_eq!(replay_fixture["runId"], "00000000-0000-4000-8000-000000000001");
        assert_eq!(replay_fixture["completion"]["state"], "complete");
    }

    #[test]
    fn request_normalization_parses_0_91_and_legacy_schema_variants() {
        let single = normalize_request(&serde_json::json!({
            "agent": "scout",
            "task": "fixture task text",
            "async": false,
            "model": "fixture/family/model-b:high",
            "thinking": "medium",
            "timeoutMs": 30000,
            "label": "fixture",
            "context": "fresh",
            "worktree": false
        }));
        assert_eq!(single.mode, NormalizedMode::Sync);
        assert_eq!(single.operation, NormalizedOperation::Single);
        assert_eq!(
            single.requested_model.value.as_deref(),
            Some("fixture/family/model-b")
        );
        assert_eq!(single.requested_model.source, SOURCE_EXPLICIT_TOOL_ARG);
        assert_eq!(
            single.requested_model.raw.as_deref(),
            Some("fixture/family/model-b:high")
        );
        assert_eq!(single.requested_thinking.value.as_deref(), Some("medium"));
        assert_eq!(single.requested_thinking.source, SOURCE_EXPLICIT_TOOL_ARG);
        assert_eq!(single.children.len(), 1);
        assert_eq!(single.children[0].agent.as_deref(), Some("scout"));
        assert_eq!(single.timeout_ms, Some(30_000));
        assert_eq!(single.label.as_deref(), Some("fixture"));
        assert_eq!(single.context.as_deref(), Some("fresh"));
        assert!(!single.worktree_requested);
        assert!(single.task_digest.as_deref().is_some_and(|digest| digest.len() == 64));
        assert!(!serde_json::to_string(&single).unwrap().contains("fixture task text"));

        // Omitted async stays unspecified (never coerced).
        let omitted = normalize_request(&serde_json::json!({"agent": "scout", "task": "x"}));
        assert_eq!(omitted.mode, NormalizedMode::Unspecified);
        assert_eq!(omitted.requested_model.source, SOURCE_UNKNOWN);

        // Parallel tasks with top-level model and per-task thinking override.
        let parallel = normalize_request(&serde_json::json!({
            "async": true,
            "model": "magpie/auto/deepseek-v4.1-flash",
            "tasks": [
                {"agent": "scout", "task": "a"},
                {"agent": "reviewer", "task": "b", "thinking": "high", "model": "fixture/family/model-b"}
            ]
        }));
        assert_eq!(parallel.mode, NormalizedMode::Async);
        assert_eq!(parallel.operation, NormalizedOperation::Parallel);
        assert_eq!(parallel.children.len(), 2);
        assert_eq!(
            parallel.children[0].requested_model.value.as_deref(),
            Some("magpie/auto/deepseek-v4.1-flash")
        );
        assert_eq!(parallel.children[0].requested_model.source, SOURCE_EXPLICIT_TOOL_ARG);
        assert_eq!(parallel.children[1].requested_model.source, SOURCE_EXPLICIT_TASK_ARG);
        assert_eq!(
            parallel.children[1].requested_thinking.value.as_deref(),
            Some("high")
        );

        // 0.91 options.chain and legacy top-level chain parse the same shape.
        let options_chain = normalize_request(&serde_json::json!({
            "async": false,
            "options": {"chain": [
                {"agent": "scout", "task": "step1"},
                {"agent": "reviewer", "task": "step2"}
            ]}
        }));
        assert_eq!(options_chain.operation, NormalizedOperation::Chain);
        assert_eq!(options_chain.children.len(), 2);
        let legacy_chain = normalize_request(&serde_json::json!({
            "chain": [
                {"agent": "scout", "task": "step1"},
                {"agent": "reviewer", "task": "step2"}
            ]
        }));
        assert_eq!(legacy_chain.operation, NormalizedOperation::Chain);
        assert_eq!(legacy_chain.children.len(), 2);
        assert_eq!(legacy_chain.mode, NormalizedMode::Unspecified);

        // Model suffix thinking and explicit inherit marker.
        let suffix_only = normalize_request(&serde_json::json!({
            "agent": "scout", "task": "x", "model": "magpie/auto/deepseek-v4.1-flash:low"
        }));
        assert_eq!(
            suffix_only.requested_thinking.value.as_deref(),
            Some("low")
        );
        assert_eq!(suffix_only.requested_thinking.source, SOURCE_MODEL_SUFFIX);
        let inherit = normalize_request(&serde_json::json!({
            "agent": "scout", "task": "x", "model": "inherit"
        }));
        assert_eq!(inherit.requested_model.value, None);
        assert_eq!(inherit.requested_model.source, SOURCE_EXPLICIT_INHERIT);

        // Workflow/action markers are recorded, never silently treated as supported.
        let workflow = normalize_request(&serde_json::json!({"workflow": [{"agent": "scout"}]}));
        assert_eq!(workflow.operation, NormalizedOperation::Workflow);
        assert_eq!(workflow.legacy_shape.as_deref(), Some("workflow_field"));
        let action = normalize_request(&serde_json::json!({"action": "status"}));
        assert_eq!(action.legacy_shape.as_deref(), Some("action:status"));
        assert_eq!(action.operation, NormalizedOperation::Unspecified);
    }

    #[test]
    fn outcome_normalization_marks_failure_cancel_timeout_stop_never_completed() {
        for (label, item) in [
            ("cancelled", serde_json::json!({"agent": "scout", "status": "cancelled", "exitCode": 0})),
            ("stopped", serde_json::json!({"agent": "scout", "stopped": true, "exitCode": 0})),
            ("interrupted", serde_json::json!({"agent": "scout", "interrupted": true, "exitCode": 0})),
            ("failed", serde_json::json!({"agent": "scout", "status": "failed", "exitCode": 1})),
            ("timed_out", serde_json::json!({"agent": "scout", "status": "timed_out", "exitCode": 0})),
            ("false_success", serde_json::json!({"agent": "scout", "success": false, "exitCode": 0})),
            ("error", serde_json::json!({"agent": "scout", "error": "model failed", "exitCode": 0})),
        ] {
            let record = end_record(serde_json::json!({
                "mode": "single",
                "runId": "00000000-0000-4000-8000-000000000010",
                "results": [item]
            }));
            let outcome = normalize_tool_outcome(&record).expect(label);
            assert_ne!(outcome.children[0].status, "completed", "{label} must not be completed");
        }

        // isError with empty details and a timeout message extracts the run id.
        let timeout_record = serde_json::json!({
            "type": "tool_execution_end", "toolName": "subagent", "isError": true,
            "result": { "content": [{ "type": "text", "text": "Subagent timed out after 800ms (run 00000000-0000-4000-8000-000000000003)" }], "details": {} }
        });
        let timeout = normalize_tool_outcome(&timeout_record).expect("timeout outcome");
        assert!(timeout.timed_out);
        assert_eq!(timeout.identity.run_id.as_deref(), Some("00000000-0000-4000-8000-000000000003"));
        assert_eq!(timeout.children[0].status, "failed");
        assert_eq!(timeout.children[0].status_reason.as_deref(), Some("timed_out"));

        // Legacy 1.8.0 example shapes keep the old completed/failed semantics.
        let legacy_ok = normalize_tool_outcome(&serde_json::json!({
            "type": "tool_execution_end", "toolCallId": "call_1", "toolName": "subagent",
            "result": { "details": { "results": [{
                "agent": "scout", "exitCode": 0,
                "messages": [{"role": "assistant", "content": [{"type": "text", "text": "ok"}]}]
            }] } }
        }))
        .expect("legacy ok");
        assert!(legacy_ok.legacy);
        assert_eq!(legacy_ok.children[0].status, "completed");
        let legacy_fail = normalize_tool_outcome(&serde_json::json!({
            "type": "tool_execution_end", "toolCallId": "call_1", "toolName": "subagent",
            "result": { "details": { "results": [{"agent": "worker", "exitCode": 2, "messages": [], "errorMessage": "model quota exhausted"}] } }
        }))
        .expect("legacy fail");
        assert_eq!(legacy_fail.children[0].status, "failed");
        assert_eq!(legacy_fail.children[0].error.as_deref(), Some("model quota exhausted"));
        let legacy_update = normalize_tool_outcome(&serde_json::json!({
            "type": "tool_execution_update", "toolCallId": "call_1", "toolName": "subagent",
            "partialResult": { "details": { "results": [{"agent": "scout", "exitCode": -1, "messages": [{"role": "user", "content": [{"type": "text", "text": "task"}]}]}] } }
        }))
        .expect("legacy update");
        assert!(legacy_update.legacy);
        assert_eq!(legacy_update.kind, "update");

        // Async receipt with results still never marks completed.
        let receipt = normalize_tool_outcome(&end_record(serde_json::json!({
            "mode": "single", "runId": "00000000-0000-4000-8000-000000000011",
            "asyncDir": "/tmp/isolated/async-subagent-runs/00000000-0000-4000-8000-000000000011",
            "results": [{"agent": "scout", "exitCode": 0, "status": "completed"}]
        })))
        .expect("receipt");
        assert!(receipt.is_receipt_only);
        assert_eq!(receipt.mode, Some(NormalizedMode::Async));
    }

    #[test]
    fn legacy_completed_ignores_stderr_info_and_keywords_in_output() {
        let record = serde_json::json!({
            "type": "tool_execution_end",
            "toolCallId": "call_legacy_ok",
            "toolName": "subagent",
            "isError": false,
            "result": {
                "content": [{
                    "type": "text",
                    "text": "The timeout, cancelled, stopped and aborted branches are handled."
                }],
                "details": {
                    "results": [{
                        "agent": "scout",
                        "status": "completed",
                        "exitCode": 0,
                        "stderr": "[anvil-shell] Shell: Git Bash (bash syntax). The bash tool runs POSIX shell commands.",
                        "output": "timeout cancelled stopped aborted",
                        "messages": [{
                            "role": "assistant",
                            "content": [{"type": "text", "text": "timeout cancelled stopped aborted"}]
                        }]
                    }]
                }
            }
        });
        let outcome = normalize_tool_outcome(&record).expect("legacy completed outcome");
        assert!(outcome.legacy);
        let child = &outcome.children[0];
        assert_eq!(child.status, "completed");
        assert_eq!(child.status_reason.as_deref(), Some("completed"));
        assert_eq!(child.error, None);
        assert!(!outcome.timed_out);
        assert!(!outcome.cancelled);
        assert!(!outcome.stopped);
        assert!(!outcome.interrupted);
    }

    #[test]
    fn legacy_failed_keeps_error_message_and_aborted_maps_interrupted() {
        let failed = normalize_tool_outcome(&serde_json::json!({
            "type": "tool_execution_end",
            "toolCallId": "call_legacy_fail",
            "toolName": "subagent",
            "isError": false,
            "result": {
                "content": [{"type": "text", "text": "failed"}],
                "details": {
                    "results": [{
                        "agent": "worker",
                        "status": "failed",
                        "exitCode": 1,
                        "stderr": "[anvil-shell] Shell: Git Bash (bash syntax).",
                        "errorMessage": "model quota exhausted"
                    }]
                }
            }
        }))
        .expect("legacy failed outcome");
        assert!(failed.legacy);
        assert_eq!(failed.children[0].status, "failed");
        assert_eq!(failed.children[0].status_reason.as_deref(), Some("failed"));
        assert_eq!(failed.children[0].error.as_deref(), Some("model quota exhausted"));
        assert!(!failed.timed_out);
        assert!(!failed.cancelled);

        // A real failure with no explicit error may use stderr as diagnostics.
        let failed_stderr = normalize_tool_outcome(&serde_json::json!({
            "type": "tool_execution_end",
            "toolCallId": "call_legacy_fail_stderr",
            "toolName": "subagent",
            "result": { "details": { "results": [{
                "agent": "worker",
                "status": "failed",
                "exitCode": 1,
                "stderr": "[anvil-shell] Shell: Git Bash (bash syntax)."
            }] } }
        }))
        .expect("legacy failed with stderr");
        assert_eq!(failed_stderr.children[0].status, "failed");
        assert_eq!(
            failed_stderr.children[0].error.as_deref(),
            Some("[anvil-shell] Shell: Git Bash (bash syntax).")
        );

        let aborted = normalize_tool_outcome(&serde_json::json!({
            "type": "tool_execution_end",
            "toolCallId": "call_legacy_aborted",
            "toolName": "subagent",
            "result": { "details": { "results": [{
                "agent": "scout",
                "status": "aborted",
                "exitCode": 0,
                "stderr": "[anvil-shell] Shell: Git Bash (bash syntax).",
                "errorMessage": "Subagent was aborted before starting"
            }] } }
        }))
        .expect("legacy aborted outcome");
        assert!(aborted.legacy);
        assert_eq!(aborted.children[0].status, "interrupted");
        assert_eq!(aborted.children[0].status_reason.as_deref(), Some("stopped"));
        assert_eq!(
            aborted.children[0].error.as_deref(),
            Some("Subagent was aborted before starting")
        );
        assert!(aborted.cancelled || aborted.stopped || aborted.interrupted);
        assert!(!aborted.timed_out);
    }

    #[test]
    fn failed_stderr_timeout_and_stop_wording_stays_error_text_not_state() {
        let legacy = normalize_tool_outcome(&serde_json::json!({
            "type": "tool_execution_end",
            "toolCallId": "call_legacy_fail_stderr_words",
            "toolName": "subagent",
            "isError": false,
            "result": {
                "content": [{"type": "text", "text": "failed"}],
                "details": {
                    "results": [{
                        "agent": "worker",
                        "status": "failed",
                        "exitCode": 1,
                        "stderr": "note: timeout exceeded and cancelled/stopped earlier"
                    }]
                }
            }
        }))
        .expect("legacy failed with stderr wording");
        assert!(legacy.legacy);
        let child = &legacy.children[0];
        assert_eq!(child.status, "failed", "{child:?}");
        assert_eq!(child.status_reason.as_deref(), Some("failed"));
        assert_eq!(
            child.error.as_deref(),
            Some("note: timeout exceeded and cancelled/stopped earlier")
        );
        assert!(!legacy.timed_out);
        assert!(!legacy.cancelled);
        assert!(!legacy.stopped);
        assert!(!legacy.interrupted);

        let new_shape = normalize_tool_outcome(&serde_json::json!({
            "type": "tool_execution_end",
            "toolCallId": "call_new_fail_stderr_words",
            "toolName": "subagent",
            "isError": false,
            "result": {
                "content": [{"type": "text", "text": "failed"}],
                "details": {
                    "mode": "single",
                    "runId": "00000000-0000-4000-8000-000000000098",
                    "results": [{
                        "agent": "worker",
                        "status": "failed",
                        "exitCode": 1,
                        "stderr": "warning: no deadline set; timed out/stopped wording only"
                    }]
                }
            }
        }))
        .expect("new shape failed with stderr wording");
        assert!(!new_shape.legacy);
        let child = &new_shape.children[0];
        assert_eq!(child.status, "failed", "{child:?}");
        assert_eq!(child.status_reason.as_deref(), Some("failed"));
        assert_eq!(
            child.error.as_deref(),
            Some("warning: no deadline set; timed out/stopped wording only")
        );
        assert!(!new_shape.timed_out);
        assert!(!new_shape.cancelled);
        assert!(!new_shape.stopped);
        assert!(!new_shape.interrupted);
    }

    #[test]
    fn new_shape_completed_answer_keywords_do_not_mark_timeout_or_cancel() {
        let outcome = normalize_tool_outcome(&serde_json::json!({
            "type": "tool_execution_end",
            "toolCallId": "call_new_ok",
            "toolName": "subagent",
            "isError": false,
            "result": {
                "content": [{
                    "type": "text",
                    "text": "The timeout, cancelled, stopped and aborted paths were reviewed."
                }],
                "details": {
                    "mode": "single",
                    "runId": "00000000-0000-4000-8000-000000000099",
                    "results": [{
                        "agent": "scout",
                        "status": "completed",
                        "success": true,
                        "exitCode": 0,
                        "stderr": "[anvil-shell] Shell: Git Bash (bash syntax). timeout warning: no deadline set",
                        "finalOutput": "timeout cancelled stopped aborted",
                        "output": "timeout cancelled stopped aborted"
                    }]
                }
            }
        }))
        .expect("new shape completed outcome");
        assert!(!outcome.legacy);
        assert_eq!(outcome.children.len(), 1);
        assert_eq!(outcome.children[0].status, "completed");
        assert_eq!(outcome.children[0].status_reason.as_deref(), Some("completed"));
        assert_eq!(outcome.children[0].error, None);
        assert!(!outcome.timed_out);
        assert!(!outcome.cancelled);
        assert!(!outcome.stopped);
        assert!(!outcome.interrupted);
    }

    #[test]
    fn workflow_receipt_distinguishes_tool_call_and_child_identity() {
        let args = serde_json::json!({
            "async": false,
            "tasks": [
                {"agent": "scout", "task": "a"},
                {"agent": "reviewer", "task": "b"}
            ]
        });
        let request = normalize_request(&args);
        let details = serde_json::json!({
            "mode": "workflow",
            "runId": "call_fixture_1",
            "toolCallId": "call_fixture_1",
            "timeoutMs": 20000,
            "results": [
                {
                    "agent": "scout", "exitCode": 0, "status": "completed",
                    "model": "fixture/deterministic-1:low", "thinking": "low",
                    "sessionFile": "/tmp/isolated/sessions/run-0/session.jsonl"
                },
                {
                    "agent": "reviewer", "exitCode": 0, "status": "completed",
                    "model": "fixture/family/model-b:high", "thinking": "high",
                    "sessionFile": "/tmp/isolated/sessions/run-1/session.jsonl"
                }
            ]
        });
        let outcome = normalize_tool_outcome(&end_record(details)).expect("workflow outcome");
        assert_eq!(outcome.operation, Some(NormalizedOperation::Workflow));
        assert!(outcome.identity.workflow_receipt_run_id_equals_tool_call_id);
        assert_eq!(outcome.identity.identity_kind.as_deref(), Some("workflow_receipt"));
        assert_eq!(outcome.identity.workflow_run_id.as_deref(), Some("call_fixture_1"));
        assert_eq!(outcome.identity.run_id.as_deref(), Some("call_fixture_1"));
        assert_eq!(outcome.identity.tool_call_id.as_deref(), Some("call_fixture_1"));
        assert_eq!(outcome.children.len(), 2);
        assert_eq!(outcome.children[0].agent.as_deref(), Some("scout"));
        assert_eq!(outcome.children[1].agent.as_deref(), Some("reviewer"));
        assert_ne!(outcome.children[0].session_digest, outcome.children[1].session_digest);
        assert_eq!(outcome.children[0].effective_model.as_ref().map(|m| m.full_id()), Some("fixture/deterministic-1".to_string()));
        assert_eq!(outcome.children[1].effective_model.as_ref().map(|m| m.full_id()), Some("fixture/family/model-b".to_string()));

        let mut document = ModelEvidenceDocument::from_request(
            "call_fixture_1",
            "session-owner-fixture",
            &outcome.identity,
            &request,
            1_000,
        );
        document.apply_outcome(&outcome, 2_000, false);
        assert!(document.conflicts.is_empty(), "{:?}", document.conflicts);
        assert_eq!(document.operation, NormalizedOperation::Parallel);
        assert_eq!(document.identity.identity_kind.as_deref(), Some("workflow_receipt"));
        assert!(document.identity.workflow_receipt_run_id_equals_tool_call_id);
        assert_eq!(document.children.len(), 2);
        assert_eq!(document.children[0].agent.as_deref(), Some("scout"));
        assert_eq!(document.children[1].agent.as_deref(), Some("reviewer"));
        assert_ne!(document.children[0].session_digest, document.children[1].session_digest);
    }

    #[test]
    fn evidence_layers_requested_effective_resolved_observed_and_conflicts() {
        fn request(args: Value) -> NormalizedRequest {
            normalize_request(&args)
        }
        fn child_outcome(details: Value) -> NormalizedToolOutcome {
            normalize_tool_outcome(&end_record(details)).expect("outcome")
        }

        // Parent A + inherited child A: requested source is parent_inheritance,
        // reported layers come from upstream artifacts only.
        let inherited_request = request(serde_json::json!({"agent": "scout", "task": "x", "async": false}));
        let inherited = child_outcome(serde_json::json!({
            "mode": "single", "runId": "00000000-0000-4000-8000-000000000020",
            "results": [{"agent": "scout", "exitCode": 0, "model": "fixture/deterministic-1:low", "thinking": "low"}]
        }));
        let mut doc = ModelEvidenceDocument::from_request(
            "00000000-0000-4000-8000-000000000020",
            "session-owner-fixture",
            &inherited.identity,
            &inherited_request,
            1_000,
        );
        doc.apply_outcome(&inherited, 2_000, false);
        assert_eq!(doc.requested_model.source, SOURCE_PARENT_INHERITANCE);
        assert_eq!(doc.children[0].requested_model.source, SOURCE_PARENT_INHERITANCE);
        assert!(doc.children[0].effective_model.is_some());
        assert_eq!(doc.status, EVIDENCE_STATUS_REPORTED);
        assert!(doc.conflicts.is_empty(), "{:?}", doc.conflicts);

        // Parent A + pinned role B (upstream requestedModel present, no args model).
        let pinned_request = request(serde_json::json!({"agent": "worker", "task": "x", "async": false}));
        let pinned = child_outcome(serde_json::json!({
            "mode": "single", "runId": "00000000-0000-4000-8000-000000000021",
            "results": [{
                "agent": "worker", "exitCode": 0,
                "requestedModel": "provider-b/family/model-b",
                "model": "provider-b/family/model-b:high", "thinking": "high"
            }]
        }));
        let mut doc = ModelEvidenceDocument::from_request(
            "00000000-0000-4000-8000-000000000021",
            "session-owner-fixture",
            &pinned.identity,
            &pinned_request,
            1_000,
        );
        doc.apply_outcome(&pinned, 2_000, false);
        assert_eq!(doc.requested_model.value.as_deref(), Some("provider-b/family/model-b"));
        assert_eq!(doc.requested_model.source, SOURCE_ROLE_DEFAULT);
        assert_eq!(doc.children[0].effective_model.as_ref().map(|m| m.full_id()), Some("provider-b/family/model-b".to_string()));
        assert_eq!(doc.children[0].requested_vs_reported, "match");
        assert_eq!(doc.children[0].thinking_vs_requested, "unknown");
        assert_eq!(doc.status, EVIDENCE_STATUS_REPORTED);
        assert!(doc.conflicts.is_empty(), "{:?}", doc.conflicts);

        // Parent A + explicit B (provider/id containing `/`).
        let explicit_request = request(serde_json::json!({
            "agent": "worker", "task": "x", "async": false,
            "model": "provider-b/family/model-b:high", "thinking": "high"
        }));
        let explicit = child_outcome(serde_json::json!({
            "mode": "single", "runId": "00000000-0000-4000-8000-000000000022",
            "results": [{
                "agent": "worker", "exitCode": 0,
                "requestedModel": "provider-b/family/model-b",
                "model": "provider-b/family/model-b:high", "thinking": "high"
            }]
        }));
        let mut doc = ModelEvidenceDocument::from_request(
            "00000000-0000-4000-8000-000000000022",
            "session-owner-fixture",
            &explicit.identity,
            &explicit_request,
            1_000,
        );
        doc.apply_outcome(&explicit, 2_000, false);
        assert_eq!(doc.requested_model.value.as_deref(), Some("provider-b/family/model-b"));
        assert_eq!(doc.requested_model.source, SOURCE_EXPLICIT_TOOL_ARG);
        assert_eq!(doc.children[0].requested_vs_reported, "match");
        assert_eq!(doc.status, EVIDENCE_STATUS_REPORTED);
        assert!(doc.conflicts.is_empty(), "{:?}", doc.conflicts);

        // Requested B but observed C: visible as changed, never reported as match.
        let changed_request = request(serde_json::json!({
            "agent": "worker", "task": "x", "async": false, "model": "fixture/deterministic-1"
        }));
        let changed = child_outcome(serde_json::json!({
            "mode": "single", "runId": "00000000-0000-4000-8000-000000000023",
            "results": [{
                "agent": "worker", "exitCode": 0,
                "requestedModel": "fixture/deterministic-1",
                "model": "fixture/family/model-b:high", "thinking": "low"
            }]
        }));
        let mut doc = ModelEvidenceDocument::from_request(
            "00000000-0000-4000-8000-000000000023",
            "session-owner-fixture",
            &changed.identity,
            &changed_request,
            1_000,
        );
        doc.apply_outcome(&changed, 2_000, false);
        assert_eq!(doc.children[0].requested_vs_reported, "mismatch");
        assert_eq!(doc.children[0].thinking_vs_requested, "unknown");
        assert_eq!(doc.status, EVIDENCE_STATUS_CHANGED);

        // Conflicting later report keeps history and sets conflict, not overwrite.
        let mut conflict_outcome = changed.clone();
        conflict_outcome.children[0].effective_model = reported_model_from_string(
            "fixture/deterministic-1",
            SOURCE_UPSTREAM_STATUS,
        );
        conflict_outcome.children[0].resolved_model = Some(ReportedModel {
            provider: "fixture".into(),
            model: "deterministic-1".into(),
            source: SOURCE_UPSTREAM_RESOLVED.into(),
            observed_at_ms: None,
        });
        doc.apply_outcome(&conflict_outcome, 3_000, false);
        assert_eq!(doc.status, EVIDENCE_STATUS_CONFLICT);
        assert!(doc.conflicts.iter().any(|item| item.contains("effective model changed")));
        assert!(doc.children[0].effective_history.len() >= 2);
        let mut second_resolved = conflict_outcome.clone();
        second_resolved.children[0].effective_model = None;
        second_resolved.children[0].resolved_model = Some(ReportedModel {
            provider: "fixture".into(),
            model: "family/model-b".into(),
            source: SOURCE_UPSTREAM_RESOLVED.into(),
            observed_at_ms: None,
        });
        doc.apply_outcome(&second_resolved, 3_500, false);
        assert!(doc.conflicts.iter().any(|item| item.contains("resolvedModel changed")));
        assert!(doc.children[0].resolved_history.len() >= 2);

        // Late completion metadata is recorded visibly without erasing layers.
        let late_conflict = child_outcome(serde_json::json!({
            "mode": "single", "runId": "00000000-0000-4000-8000-000000000023",
            "results": [{"agent": "worker", "exitCode": 0, "model": "fixture/deterministic-1:low", "thinking": "low"}]
        }));
        doc.apply_outcome(&late_conflict, 4_000, true);
        assert!(doc.late_observations.iter().any(|item| item.contains("late")));
        assert!(doc.children[0].late);
    }

    #[test]
    fn host_observed_child_assistant_metadata_is_incremental_bounded_and_attributed() {
        let dir = scratch("assistant-scan");
        let events = dir.join("events.jsonl");
        let secret_prose = "SECRET_CHILD_PROSE_0123456789";
        let secret_thinking = "SECRET_THINKING_9876543210";
        let line = |kind: &str, run: &str, source: &str, provider: &str, model: &str, step: u64| {
            serde_json::json!({
                "type": kind,
                "observedAt": 1,
                "subagentSource": source,
                "subagentRunId": run,
                "subagentAgent": "scout",
                "subagentStepIndex": step,
                "message": {
                    "role": if kind == "message_end" { "assistant" } else { "user" },
                    "content": [{"type": "text", "text": secret_prose}],
                    "provider": provider,
                    "model": model,
                    "thinkingLevel": "low"
                }
            })
            .to_string()
        };
        let mut text = String::new();
        text.push_str(&line("message_end", "other-run", "child", "fixture", "wrong", 0));
        text.push('\n');
        text.push_str(&line("message_end", "run-1", "parent", "fixture", "parent-model", 0));
        text.push('\n');
        text.push_str(&line("message_end", "run-1", "child", "fixture", "family/model-a", 0));
        text.push('\n');
        std::fs::write(&events, &text).expect("events file");

        let (rows, offset, truncated) =
            scan_events_for_child_assistant(&events, "run-1", 0).expect("scan");
        assert!(!truncated);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].provider, "fixture");
        assert_eq!(rows[0].model, "family/model-a");
        assert_eq!(rows[0].agent.as_deref(), Some("scout"));
        assert_eq!(rows[0].step_index, 0);
        assert_eq!(rows[0].thinking.as_deref(), Some("low"));
        assert!(offset > 0);

        // Re-scanning the same offset reads only new bytes: no duplicate rows.
        let (rows, offset_same, _) =
            scan_events_for_child_assistant(&events, "run-1", offset).expect("rescan");
        assert!(rows.is_empty());
        assert_eq!(offset_same, offset);

        let mut file = std::fs::OpenOptions::new().append(true).open(&events).expect("append");
        use std::io::Write;
        writeln!(
            file,
            "{}",
            line("message_end", "run-1", "child", "fixture", "family/model-b", 0)
        )
        .expect("append line");
        let (rows, offset2, _) =
            scan_events_for_child_assistant(&events, "run-1", offset).expect("incremental");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].model, "family/model-b");
        assert!(offset2 > offset);

        let mut doc = ModelEvidenceDocument::from_request(
            "run-1",
            "session-owner-fixture",
            &RunIdentity {
                run_id: Some("run-1".into()),
                ..RunIdentity::default()
            },
            &NormalizedRequest::default(),
            1,
        );
        // Seed one existing observation then record the incrementally scanned row.
        doc.record_child_assistant_at(
            0,
            Some("scout"),
            AssistantModelObservation {
                provider: "fixture".into(),
                model: "family/model-a".into(),
                thinking: Some("low".into()),
                assistant_turn: 1,
                source: SOURCE_CHILD_ASSISTANT.into(),
                observed_at_ms: None,
                first_observed: false,
            },
            10,
            false,
        );
        doc.record_child_assistant_at(
            0,
            Some("scout"),
            AssistantModelObservation {
                provider: "fixture".into(),
                model: "family/model-b".into(),
                thinking: Some("high".into()),
                assistant_turn: 2,
                source: SOURCE_CHILD_ASSISTANT.into(),
                observed_at_ms: None,
                first_observed: false,
            },
            20,
            false,
        );
        let child = &doc.children[0];
        assert_eq!(child.observed_assistant.len(), 2);
        assert!(child.observed_assistant[0].first_observed);
        assert!(!child.observed_assistant[1].first_observed);
        assert_eq!(child.observed_assistant[0].source, SOURCE_CHILD_ASSISTANT);
        assert_eq!(child.observed_assistant[1].provider, "fixture");
        assert_eq!(child.observed_assistant[1].model, "family/model-b");
        assert!(child.observed_assistant[0].observed_at_ms.is_some());

        // Same turn with conflicting metadata is visible, not overwritten.
        doc.record_child_assistant_at(
            0,
            Some("scout"),
            AssistantModelObservation {
                provider: "other".into(),
                model: "family/model-b".into(),
                thinking: None,
                assistant_turn: 2,
                source: SOURCE_CHILD_SESSION.into(),
                observed_at_ms: None,
                first_observed: false,
            },
            30,
            true,
        );
        assert!(doc.children[0].conflicts.iter().any(|item| item.contains("conflicting child assistant")));
        assert_eq!(doc.children[0].observed_assistant.len(), 3);
        assert!(doc.children[0].late);

        // Child session file scan (foreground) extracts metadata incrementally.
        let session = dir.join("session.jsonl");
        let session_line = |provider: &str, model: &str| {
            serde_json::json!({
                "type": "message",
                "message": {
                    "role": "assistant", "provider": provider, "model": model,
                    "thinkingLevel": "medium", "content": [{"type": "text", "text": secret_prose}],
                    "thinking": secret_thinking
                }
            })
            .to_string()
        };
        let mut session_text = String::new();
        session_text.push_str(&session_line("fixture", "family/model-a"));
        session_text.push('\n');
        session_text.push_str(&serde_json::json!({"type":"session","id":"s1"}).to_string());
        session_text.push('\n');
        std::fs::write(&session, session_text).expect("session file");
        let (rows, session_offset, _) =
            scan_session_for_child_assistant(&session, 0, 0).expect("session scan");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, 1);
        assert_eq!(rows[0].1.provider, "fixture");
        assert_eq!(rows[0].1.model, "family/model-a");
        assert_eq!(rows[0].1.thinking.as_deref(), Some("medium"));
        assert!(session_offset > 0);
        let serialized = serde_json::to_string(&doc).expect("serialize evidence");
        assert!(!serialized.contains(secret_prose));
        assert!(!serialized.contains(secret_thinking));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn evidence_persistence_and_restart_read_are_complete() {
        let dir = scratch("persist");
        let data = dir.join("data");
        let request = normalize_request(&serde_json::json!({
            "agent": "worker", "task": "SECRET_TASK_TEXT", "async": false,
            "model": "provider-b/family/model-b:high", "thinking": "high"
        }));
        let outcome = normalize_tool_outcome(&end_record(serde_json::json!({
            "mode": "single", "runId": "00000000-0000-4000-8000-000000000030",
            "results": [{
                "agent": "worker", "exitCode": 0,
                "requestedModel": "provider-b/family/model-b",
                "model": "provider-b/family/model-b:high", "thinking": "high",
                "resolvedModel": {"provider": "provider-b", "model": "family/model-b"},
                "finalOutput": "SECRET_CHILD_PROSE"
            }]
        })))
        .expect("outcome");
        let run_id = "00000000-0000-4000-8000-000000000030";
        let mut doc = open_or_create_evidence(
            &data,
            run_id,
            "session-owner-fixture",
            &outcome.identity,
            &request,
            1_000,
            false,
        )
        .expect("open evidence");
        doc.apply_outcome(&outcome, 2_000, false);
        doc.record_child_assistant_at(
            0,
            Some("worker"),
            AssistantModelObservation {
                provider: "provider-b".into(),
                model: "family/model-b".into(),
                thinking: Some("high".into()),
                assistant_turn: 1,
                source: SOURCE_CHILD_SESSION.into(),
                observed_at_ms: None,
                first_observed: false,
            },
            3_000,
            false,
        );
        save_model_evidence(&data, &doc).expect("save");

        let path = evidence_root(&data)
            .expect("root")
            .join(format!("{run_id}.json"));
        assert!(path.is_file());
        let text = std::fs::read_to_string(&path).expect("read raw");
        assert!(!text.contains("SECRET_TASK_TEXT"));
        assert!(!text.contains("SECRET_CHILD_PROSE"));
        assert!(!text.contains("prompt"));

        // Restart read: a fresh load sees the complete layered history.
        let reloaded = load_model_evidence(&data, run_id)
            .expect("load after restart")
            .expect("evidence exists");
        assert_eq!(reloaded, doc);
        assert_eq!(reloaded.requested_model.value.as_deref(), Some("provider-b/family/model-b"));
        assert_eq!(reloaded.requested_model.source, SOURCE_EXPLICIT_TOOL_ARG);
        assert_eq!(reloaded.requested_thinking.value.as_deref(), Some("high"));
        assert_eq!(reloaded.children[0].effective_model.as_ref().map(|m| m.full_id()), Some("provider-b/family/model-b".to_string()));
        assert_eq!(reloaded.children[0].resolved_model.as_ref().map(|m| m.full_id()), Some("provider-b/family/model-b".to_string()));
        assert_eq!(reloaded.children[0].observed_assistant.len(), 1);
        assert_eq!(reloaded.status, EVIDENCE_STATUS_REPORTED);

        // Owner session mismatch and corrupt files fail closed, never overwrite.
        let mismatch = open_or_create_evidence(
            &data,
            run_id,
            "other-session",
            &outcome.identity,
            &request,
            4_000,
            false,
        )
        .expect_err("owner mismatch");
        assert!(mismatch.contains("another owner session"), "{mismatch}");
        std::fs::write(&path, b"{not json").expect("corrupt");
        assert!(load_model_evidence(&data, run_id).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_request_validation_rejects_unavailable_ambiguous_and_invalid_thinking_before_spawn() {
        let entries = catalog();
        let check = |model: &str, thinking: Option<&str>| {
            let (model_value, suffix) = model_value_from_raw(model, SOURCE_EXPLICIT_TOOL_ARG);
            let thinking_value = match thinking {
                Some(value) => ModelValue::known(value, SOURCE_EXPLICIT_TOOL_ARG, Some(value.into())),
                None => suffix
                    .map(|level| ModelValue::known(&level, SOURCE_MODEL_SUFFIX, Some(format!(":{level}"))))
                    .unwrap_or_default(),
            };
            validate_requested_model(&model_value, &thinking_value, None, &entries)
        };

        // Provider/id containing `/` and explicit thinking values.
        let decision = check("fixture/family/model-b", Some("high")).expect("slash id");
        assert_eq!(decision.provider.as_deref(), Some("fixture"));
        assert_eq!(decision.model.as_deref(), Some("family/model-b"));
        assert_eq!(decision.full_id.as_deref(), Some("fixture/family/model-b"));
        assert_eq!(decision.thinking.as_deref(), Some("high"));
        let suffix_decision = check("magpie/auto/deepseek-v4.1-flash:medium", None).expect("suffix thinking");
        assert_eq!(suffix_decision.provider.as_deref(), Some("magpie"));
        assert_eq!(suffix_decision.model.as_deref(), Some("auto/deepseek-v4.1-flash"));
        assert_eq!(suffix_decision.thinking.as_deref(), Some("medium"));

        // Ambiguous bare id across providers.
        let ambiguous = check("family/model-b", None).expect_err("ambiguous");
        assert!(ambiguous.contains("ambiguous"), "{ambiguous}");
        // Known provider with missing id never silently switches providers.
        let wrong_provider = check("fixture/other-model", None).expect_err("unavailable provider");
        assert!(wrong_provider.contains("unavailable"), "{wrong_provider}");
        let unavailable = check("missing/provider", None).expect_err("unavailable");
        assert!(unavailable.contains("unavailable"), "{unavailable}");
        // Invalid thinking values fail before any spawn.
        let invalid = check("fixture/deterministic-1", Some("turbo")).expect_err("invalid thinking");
        assert!(invalid.contains("invalid requested thinking"), "{invalid}");
        let unsupported = check("fixture/family/model-b", Some("medium")).expect_err("unsupported thinking");
        assert!(unsupported.contains("not supported"), "{unsupported}");

        // Parent inheritance uses the explicit parent model only for source
        // context, never as a reported/measured child model.
        let inherited = validate_requested_model(
            &ModelValue::unknown(),
            &ModelValue::known("low", SOURCE_EXPLICIT_TOOL_ARG, None),
            Some(&("fixture".to_string(), "deterministic-1".to_string())),
            &entries,
        )
        .expect("inherit");
        assert!(inherited.inherited);
        assert_eq!(inherited.provider.as_deref(), Some("fixture"));
        assert_eq!(inherited.model.as_deref(), Some("deterministic-1"));
        assert_eq!(inherited.thinking.as_deref(), Some("low"));

        // No host catalog means fail-closed, never an unvalidated launch.
        let empty = validate_requested_model(
            &ModelValue::known("fixture/deterministic-1", SOURCE_EXPLICIT_TOOL_ARG, None),
            &ModelValue::unknown(),
            None,
            &[],
        )
        .expect_err("empty catalog");
        assert!(empty.contains("unavailable") || empty.contains("cannot be verified"), "{empty}");
    }
}
