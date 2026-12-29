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
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use anvil_agent::events::EventKind;
use anvil_agent::plan::{MAX_PLAN_STEPS, PlanStatus, PlanStep, StepStatus};
use anvil_agent::redact;
use anvil_agent::workspace::{WorkspaceStore, normalize_relative_path};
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

/// Schema/defensive bound for external absolute paths (characters).
pub(crate) const MAX_EXTERNAL_PATH_CHARS: usize = 1_024;
/// Maximum bytes read for one approved external text file.
pub(crate) const MAX_EXTERNAL_READ_BYTES: usize = 1_024 * 1024;
/// Maximum external file size inspected during a bounded directory scan.
const MAX_EXTERNAL_SEARCH_FILE_BYTES: usize = 1_024 * 1024;
/// Default recursion depth for `workspace.list`.
const DEFAULT_LIST_DEPTH: usize = 4;
/// Hard recursion depth for `workspace.list`.
const MAX_LIST_DEPTH: usize = 8;
/// Default result limit for listings/searches.
const DEFAULT_LIST_LIMIT: usize = 50;
/// Hard result limit for listings/searches.
const MAX_LIST_LIMIT: usize = 200;
/// Hard bound on files scanned by one external listing/search.
const MAX_EXTERNAL_SCAN_FILES: usize = 4_000;
/// Hard bound on raw directory entries visited by one external scan.
const MAX_EXTERNAL_SCAN_ENTRIES: usize = 20_000;
/// Hard bound on bytes read while scanning external files.
const MAX_EXTERNAL_SCAN_BYTES: usize = 8 * 1024 * 1024;
/// Maximum matching lines returned per external file.
const MAX_EXTERNAL_MATCH_LINES: usize = 3;
/// Maximum snippet characters per external line match.
const MAX_EXTERNAL_SNIPPET_CHARS: usize = 160;
/// Maximum relative path characters kept in one external scan entry.
const MAX_EXTERNAL_REL_CHARS: usize = 512;
/// Output JSON budget for `workspace.list`.
const MAX_LIST_OUTPUT_BYTES: usize = 8_000;
/// Directories skipped by external scans (hidden directories are skipped too).
const SKIPPED_EXTERNAL_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    "coverage",
    "venv",
    "__pycache__",
];

/// Kind of approved external read-only target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExternalTargetKind {
    ListDir,
    ReadFile,
}

/// Canonicalized external path that needs host approval (or an existing
/// session approval root). Never persisted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExternalTarget {
    pub(crate) kind: ExternalTargetKind,
    pub(crate) canonical: PathBuf,
    pub(crate) canonical_text: String,
}

/// Policy scope key for an approved external read root.
pub(crate) fn external_scope_key(root: &Path) -> String {
    format!("external-read:{}", root.to_string_lossy())
}

impl ExternalTarget {
    /// Policy scope key for this target root. `list` uses the directory;
    /// `read` uses the concrete file path.
    pub(crate) fn scope_key(&self) -> String {
        external_scope_key(&self.canonical)
    }

    /// Canonical root path stored for the session after approval.
    pub(crate) fn root(&self) -> &Path {
        &self.canonical
    }

    pub(crate) fn is_list(&self) -> bool {
        matches!(self.kind, ExternalTargetKind::ListDir)
    }
}

/// True for absolute / drive / UNC-style paths. Workspace-relative paths stay
/// on the existing confined `WorkspaceStore` path.
pub(crate) fn is_external_absolute_path(raw: &str) -> bool {
    raw.starts_with('/')
        || raw.starts_with('\\')
        || raw.as_bytes().get(1) == Some(&b':')
        || Path::new(raw).is_absolute()
}

fn display_path(text: &str) -> String {
    super::store::clean_text(text, 240)
}

fn validate_external_raw_path(raw: &str) -> Result<(), String> {
    if raw.is_empty() {
        return Err("外部路径不能为空".to_string());
    }
    if raw.chars().count() > MAX_EXTERNAL_PATH_CHARS {
        return Err(format!(
            "外部路径超过 {MAX_EXTERNAL_PATH_CHARS} 字符上限"
        ));
    }
    if raw.chars().any(char::is_control) {
        return Err("外部路径包含控制字符，已拒绝".to_string());
    }
    if Path::new(raw)
        .components()
        .any(|component| matches!(component, Component::ParentDir))
        || raw
            .split(['/', '\\'])
            .any(|segment| segment == "..")
    {
        return Err("外部路径不能包含 '..' 上级目录片段".to_string());
    }
    Ok(())
}

fn is_forbidden_external_path(canonical: &Path) -> bool {
    if canonical.parent().is_none() {
        return true;
    }
    let text = canonical.to_string_lossy();
    #[cfg(windows)]
    {
        let normalized = text.strip_prefix(r"\\?\").unwrap_or(&text);
        let lowered = normalized.to_ascii_lowercase();
        if lowered.len() <= 3 && lowered.ends_with(":\\") {
            return true;
        }
        for prefix in [
            "c:\\windows",
            "c:\\program files",
            "c:\\program files (x86)",
            "c:\\programdata",
        ] {
            if lowered == prefix || lowered.starts_with(&format!("{prefix}\\")) {
                return true;
            }
        }
        false
    }
    #[cfg(not(windows))]
    {
        if text == "/private" {
            return true;
        }
        for prefix in [
            "/System",
            "/Library",
            "/etc",
            "/usr",
            "/bin",
            "/sbin",
            "/dev",
            "/proc",
            "/sys",
            "/private/etc",
            "/private/var/db",
            "/private/var/root",
        ] {
            let path = Path::new(prefix);
            if canonical == path || canonical.starts_with(path) {
                return true;
            }
        }
        false
    }
}

fn workspace_files_root(workspace_root: Option<&Path>) -> Option<PathBuf> {
    let files = workspace_root?.join("files");
    fs::canonicalize(files).ok()
}

fn workspace_relative_from_canonical(files_root: &Path, canonical: &Path) -> Option<String> {
    let rel = canonical.strip_prefix(files_root).ok()?;
    if rel.as_os_str().is_empty() {
        return Some(String::new());
    }
    let mut parts = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?.to_string()),
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

fn workspace_relative_for_absolute_path(workspace: &WorkspaceStore, raw: &str) -> Option<String> {
    if !is_external_absolute_path(raw) {
        return None;
    }
    let canonical = fs::canonicalize(raw).ok()?;
    let files_root = fs::canonicalize(workspace.root().join("files")).ok()?;
    workspace_relative_from_canonical(&files_root, &canonical)
}

/// Classify a read/list tool call. Returns `Ok(None)` for workspace-relative
/// paths (including absolute paths that map safely inside the workspace files
/// directory), `Ok(Some(target))` for an external path that needs an approval
/// (or an existing session root), and `Err(message)` for invalid/nonexistent/
/// forbidden external paths that must fail closed without a card.
pub(crate) fn classify_external_path(
    tool: &str,
    args: &Value,
    workspace_root: Option<&Path>,
) -> Result<Option<ExternalTarget>, String> {
    let (kind, raw) = match tool {
        "workspace.read" => (
            ExternalTargetKind::ReadFile,
            args.get("path").and_then(Value::as_str).map(str::trim),
        ),
        "workspace.list" => (
            ExternalTargetKind::ListDir,
            args.get("path").and_then(Value::as_str).map(str::trim),
        ),
        _ => return Ok(None),
    };
    let Some(raw) = raw.filter(|path| !path.is_empty()) else {
        return Ok(None);
    };
    if !is_external_absolute_path(raw) {
        return Ok(None);
    }
    validate_external_raw_path(raw)?;
    let canonical = fs::canonicalize(raw).map_err(|_| {
        format!(
            "外部路径不存在或无法访问：{}",
            display_path(raw)
        )
    })?;
    let canonical_text = canonical
        .to_str()
        .ok_or_else(|| "外部路径包含无法识别的字符".to_string())?
        .to_string();
    if canonical_text.chars().any(char::is_control) {
        return Err("外部路径包含控制字符，已拒绝".to_string());
    }
    if let Some(files_root) = workspace_files_root(workspace_root)
        && workspace_relative_from_canonical(&files_root, &canonical).is_some()
    {
        return Ok(None);
    }
    let metadata = fs::metadata(&canonical).map_err(|_| {
        format!(
            "外部路径不存在或无法访问：{}",
            display_path(&canonical_text)
        )
    })?;
    match kind {
        ExternalTargetKind::ListDir => {
            if !metadata.is_dir() {
                return Err(format!(
                    "外部路径不是目录：{}",
                    display_path(&canonical_text)
                ));
            }
        }
        ExternalTargetKind::ReadFile => {
            if metadata.is_dir() {
                return Err(format!(
                    "外部路径是目录，不能作为文件读取：{}",
                    display_path(&canonical_text)
                ));
            }
            if !metadata.is_file() {
                return Err(format!(
                    "外部路径不是普通文件：{}",
                    display_path(&canonical_text)
                ));
            }
            if metadata.len() > MAX_EXTERNAL_READ_BYTES as u64 {
                return Err(format!(
                    "外部文件超过 {} KB 只读上限：{}",
                    MAX_EXTERNAL_READ_BYTES / 1024,
                    display_path(&canonical_text)
                ));
            }
        }
    }
    if is_forbidden_external_path(&canonical) {
        return Err(format!(
            "出于安全考虑不能授权访问该路径：{}",
            display_path(&canonical_text)
        ));
    }
    Ok(Some(ExternalTarget {
        kind,
        canonical,
        canonical_text,
    }))
}

/// Resolve an external target from the handler side, requiring the canonical
/// path to be covered by a session-approved read root (component boundary).
pub(crate) fn external_root_covering(
    canonical: &Path,
    approved_roots: &[PathBuf],
) -> Option<PathBuf> {
    approved_roots
        .iter()
        .find(|root| canonical.starts_with(root))
        .cloned()
}

/// True when the lexical location of `raw` falls under an already approved
/// root but its canonical target (following symlinks) escapes every approved
/// root. Such symlink escapes are rejected without minting a new approval card.
pub(crate) fn symlink_escapes_approved_roots(
    raw: &str,
    canonical: &Path,
    approved_roots: &[PathBuf],
) -> bool {
    if approved_roots.iter().any(|root| canonical.starts_with(root)) {
        return false;
    }
    let path = Path::new(raw);
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return false;
    };
    let Ok(parent_canonical) = fs::canonicalize(parent) else {
        return false;
    };
    let lexical = parent_canonical.join(name);
    approved_roots
        .iter()
        .any(|root| lexical.starts_with(root))
}

fn parse_optional_limit(args: &Value, key: &str, min: usize, max: usize) -> Result<Option<usize>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => {
            let value = number
                .as_u64()
                .ok_or_else(|| format!("workspace.list 的 {key} 必须是整数"))?;
            if value < min as u64 || value > max as u64 {
                return Err(format!(
                    "workspace.list 的 {key} 必须在 {min}..={max} 之间"
                ));
            }
            Ok(Some(value as usize))
        }
        Some(_) => Err(format!("workspace.list 的 {key} 必须是整数")),
    }
}

fn read_limited_file(path: &Path, max_bytes: usize) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|_| "无法读取该文件".to_string())?;
    let mut limited = file.take(
        u64::try_from(max_bytes)
            .unwrap_or(u64::MAX)
            .saturating_add(1),
    );
    let mut bytes = Vec::new();
    limited
        .read_to_end(&mut bytes)
        .map_err(|_| "无法读取该文件".to_string())?;
    if bytes.len() > max_bytes {
        return Err(format!("文件超过 {max_bytes} 字节上限"));
    }
    Ok(bytes)
}

fn decode_text(bytes: Vec<u8>) -> Option<String> {
    if bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn workspace_read_text(
    workspace: &WorkspaceStore,
    path: &str,
) -> Result<HandlerOutput, String> {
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

/// `workspace.read`: bounded UTF-8 read through the confined workspace store,
/// or through an explicitly approved read-only external root.
pub(crate) fn workspace_read(
    workspace: &WorkspaceStore,
    args: &Value,
    approved_external_roots: &[PathBuf],
) -> Result<HandlerOutput, String> {
    let path = required_text(args, "path")?.trim();
    if path.is_empty() {
        return Err("workspace.read 的 path 不能为空".to_string());
    }
    if !is_external_absolute_path(path) {
        return workspace_read_text(workspace, path);
    }
    if let Some(rel) = workspace_relative_for_absolute_path(workspace, path) {
        if rel.is_empty() {
            return Err("外部路径是目录，不能作为文件读取".to_string());
        }
        return workspace_read_text(workspace, &rel);
    }
    // Handler-level defense in depth: even a direct handler call must present
    // a session-approved external read root.
    validate_external_raw_path(path)?;
    if path.chars().count() > MAX_EXTERNAL_PATH_CHARS {
        return Err(format!(
            "外部路径超过 {MAX_EXTERNAL_PATH_CHARS} 字符上限"
        ));
    }
    let canonical = fs::canonicalize(path).map_err(|_| {
        format!(
            "外部路径不存在或无法访问：{}",
            display_path(path)
        )
    })?;
    let canonical_text = canonical
        .to_str()
        .ok_or_else(|| "外部路径包含无法识别的字符".to_string())?
        .to_string();
    let display = display_path(&canonical_text);
    if is_forbidden_external_path(&canonical) {
        return Err(format!("出于安全考虑不能读取该路径：{display}"));
    }
    let metadata = fs::metadata(&canonical)
        .map_err(|_| format!("外部路径不存在或无法访问：{display}"))?;
    if metadata.is_dir() {
        return Err(format!("外部路径是目录，不能作为文件读取：{display}"));
    }
    if !metadata.is_file() {
        return Err(format!("外部路径不是普通文件：{display}"));
    }
    if metadata.len() > MAX_EXTERNAL_READ_BYTES as u64 {
        return Err(format!(
            "外部文件超过 {} KB 只读上限：{display}",
            MAX_EXTERNAL_READ_BYTES / 1024
        ));
    }
    if external_root_covering(&canonical, approved_external_roots).is_none() {
        return Err(format!(
            "外部路径未获当前会话授权：{display}；需要先由宿主审批卡批准只读访问"
        ));
    }
    let bytes = read_limited_file(&canonical, MAX_EXTERNAL_READ_BYTES)?;
    let content = decode_text(bytes)
        .ok_or_else(|| format!("外部文件不是可读的 UTF-8 文本或看起来是二进制文件：{display}"))?;
    let chars = content.chars().count();
    let bounded = redact::truncate_with_ellipsis(&content, 8_000);
    let summary = if bounded.chars().count() < chars {
        format!("读取工作区外文件 {display}（{chars} 字符，输出已截断）")
    } else {
        format!("读取工作区外文件 {display}（{chars} 字符）")
    };
    Ok(HandlerOutput::untrusted(summary, Some(bounded)))
}

/// `workspace.write`: atomic confined write plus one `workspace_change` event.
/// External absolute paths are always rejected; external writes are never
/// offered.
pub(crate) fn workspace_write(
    workspace: &mut WorkspaceStore,
    args: &Value,
) -> Result<HandlerOutput, String> {
    let path = required_text(args, "path")?.trim();
    if path.is_empty() {
        return Err("workspace.write 的 path 不能为空".to_string());
    }
    if is_external_absolute_path(path) {
        return Err("workspace.write 只能写入工作区内的相对路径，不能写入工作区外的路径"
            .to_string());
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

struct ExternalScanSink<'a> {
    query_lower: Option<&'a str>,
    limit: usize,
    entries: Vec<Value>,
    scanned_files: usize,
    scanned_bytes: usize,
    visited: usize,
    truncated: bool,
    stop: bool,
}

impl ExternalScanSink<'_> {
    fn push(&mut self, entry: Value) -> bool {
        if self.entries.len() >= self.limit {
            self.truncated = true;
            return false;
        }
        self.entries.push(entry);
        true
    }

    fn budget_exhausted(&self) -> bool {
        self.scanned_files >= MAX_EXTERNAL_SCAN_FILES
            || self.scanned_bytes >= MAX_EXTERNAL_SCAN_BYTES
            || self.visited >= MAX_EXTERNAL_SCAN_ENTRIES
    }
}

fn should_skip_external_dir(name: &str) -> bool {
    if name.starts_with('.') {
        return true;
    }
    SKIPPED_EXTERNAL_DIRS
        .iter()
        .any(|skipped| name.eq_ignore_ascii_case(skipped))
}

fn walk_external_dir(
    dir: &Path,
    prefix: &str,
    depth: usize,
    max_depth: usize,
    sink: &mut ExternalScanSink<'_>,
) {
    if sink.stop || depth > max_depth {
        return;
    }
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<(String, PathBuf, fs::FileType)> = Vec::new();
    for entry in read_dir {
        if sink.visited >= MAX_EXTERNAL_SCAN_ENTRIES {
            sink.truncated = true;
            sink.stop = true;
            return;
        }
        let Ok(entry) = entry else {
            continue;
        };
        sink.visited = sink.visited.saturating_add(1);
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.is_empty() || name.starts_with('.') || name.chars().any(char::is_control) {
            continue;
        }
        children.push((name, entry.path(), file_type));
    }
    children.sort_by(|left, right| left.0.cmp(&right.0));
    for (name, path, file_type) in children {
        if sink.stop {
            return;
        }
        let relative = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if relative.chars().count() > MAX_EXTERNAL_REL_CHARS {
            continue;
        }
        if file_type.is_dir() {
            if should_skip_external_dir(&name) {
                continue;
            }
            if depth <= max_depth {
                let name_matches = sink.query_lower.is_some_and(|query| {
                    relative.to_lowercase().contains(query) || name.to_lowercase().contains(query)
                });
                if sink.query_lower.is_none() || name_matches {
                    if !sink.push(json!({ "path": relative, "type": "dir" })) {
                        sink.stop = true;
                        return;
                    }
                }
                if depth < max_depth {
                    walk_external_dir(&path, &relative, depth + 1, max_depth, sink);
                }
            }
        } else if file_type.is_file() {
            if sink.budget_exhausted() {
                sink.truncated = true;
                sink.stop = true;
                return;
            }
            sink.scanned_files = sink.scanned_files.saturating_add(1);
            let Ok(metadata) = fs::metadata(&path) else {
                continue;
            };
            let size = metadata.len();
            if size > MAX_EXTERNAL_SEARCH_FILE_BYTES as u64 {
                continue;
            }
            let Ok(bytes) = read_limited_file(&path, MAX_EXTERNAL_SEARCH_FILE_BYTES) else {
                continue;
            };
            sink.scanned_bytes = sink.scanned_bytes.saturating_add(bytes.len());
            let Some(text) = decode_text(bytes) else {
                continue;
            };
            match sink.query_lower {
                Some(query) => {
                    let name_match =
                        relative.to_lowercase().contains(query) || name.to_lowercase().contains(query);
                    let mut matches: Vec<Value> = Vec::new();
                    for (index, line) in text.lines().enumerate() {
                        if matches.len() >= MAX_EXTERNAL_MATCH_LINES {
                            break;
                        }
                        if line.to_lowercase().contains(query) {
                            let snippet = super::actions::redact_output(
                                &super::store::clean_text(line.trim(), MAX_EXTERNAL_SNIPPET_CHARS),
                                MAX_EXTERNAL_SNIPPET_CHARS,
                            );
                            matches.push(json!({
                                "line": index + 1,
                                "snippet": snippet,
                            }));
                        }
                    }
                    if name_match || !matches.is_empty() {
                        if !sink.push(json!({
                            "path": relative,
                            "type": "file",
                            "size": size,
                            "nameMatch": name_match,
                            "matches": matches,
                        })) {
                            sink.stop = true;
                            return;
                        }
                    }
                }
                None => {
                    if !sink.push(json!({
                        "path": relative,
                        "type": "file",
                        "size": size,
                    })) {
                        sink.stop = true;
                        return;
                    }
                }
            }
            if sink.scanned_bytes >= MAX_EXTERNAL_SCAN_BYTES {
                sink.truncated = true;
                sink.stop = true;
                return;
            }
        }
    }
}

fn fit_entries_json(mut value: Value, max_bytes: usize) -> (String, usize, bool) {
    let mut truncated = value
        .get("truncated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    loop {
        let encoded =
            serde_json::to_string(&redact::redact_value(&value)).unwrap_or_else(|_| "null".to_string());
        if encoded.len() <= max_bytes {
            let returned = value
                .get("entries")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0);
            return (encoded, returned, truncated);
        }
        let entries_len = value
            .get("entries")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        if entries_len <= 1 {
            let bounded = bounded_json(&value, max_bytes);
            let returned = value
                .get("entries")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0);
            return (bounded, returned, truncated || entries_len == 1);
        }
        if let Some(entries) = value.get_mut("entries").and_then(Value::as_array_mut) {
            entries.pop();
        }
        truncated = true;
        if let Some(object) = value.as_object_mut() {
            object.insert("truncated".to_string(), Value::Bool(true));
        }
    }
}

fn list_external_directory(
    target: &ExternalTarget,
    query: Option<&str>,
    depth: usize,
    limit: usize,
) -> Result<HandlerOutput, String> {
    let query_lower = query.map(str::to_lowercase);
    let mut sink = ExternalScanSink {
        query_lower: query_lower.as_deref(),
        limit,
        entries: Vec::new(),
        scanned_files: 0,
        scanned_bytes: 0,
        visited: 0,
        truncated: false,
        stop: false,
    };
    walk_external_dir(target.root(), "", 1, depth, &mut sink);
    let mut value = json!({
        "root": display_path(&target.canonical_text),
        "entries": sink.entries,
        "scannedFiles": sink.scanned_files,
        "truncated": sink.truncated,
    });
    if let Some(query) = query {
        value["query"] = json!(query);
    }
    let (output, returned, truncated) = fit_entries_json(value, MAX_LIST_OUTPUT_BYTES);
    let root_display = display_path(&target.canonical_text);
    let summary = match query {
        Some(_) => format!(
            "在目录 {root_display} 找到 {returned} 个匹配条目，扫描 {} 个文件{}",
            sink.scanned_files,
            if truncated { "（结果已截断）" } else { "" }
        ),
        None => format!(
            "在目录 {root_display} 列出 {returned} 个条目，扫描 {} 个文件{}",
            sink.scanned_files,
            if truncated { "（结果已截断）" } else { "" }
        ),
    };
    Ok(HandlerOutput::untrusted(summary, Some(output)))
}

fn deep_workspace_prefix(files: &[String], prefix: &str, depth: Option<usize>) -> Vec<String> {
    files
        .iter()
        .filter(|path| {
            if prefix.is_empty() {
                true
            } else {
                path.as_str() == prefix || path.starts_with(&format!("{prefix}/"))
            }
        })
        .filter(|path| {
            depth.is_none_or(|max| {
                let relative = if prefix.is_empty() {
                    path.as_str()
                } else if let Some(rest) = path.strip_prefix(&format!("{prefix}/")) {
                    rest
                } else {
                    ""
                };
                let levels = relative
                    .split('/')
                    .filter(|segment| !segment.is_empty())
                    .count();
                levels <= max
            })
        })
        .cloned()
        .collect()
}

fn list_workspace_files(
    workspace: &WorkspaceStore,
    prefix: &str,
    query: Option<&str>,
    depth: Option<usize>,
    limit: Option<usize>,
) -> Result<HandlerOutput, String> {
    let files = workspace
        .list_files()
        .map_err(|error| format!("{}: {}", error.code(), error.detail()))?;
    let filtered = deep_workspace_prefix(&files, prefix, depth);
    let Some(query) = query else {
        let mut bounded = filtered;
        let mut truncated = false;
        if let Some(limit) = limit
            && bounded.len() > limit
        {
            bounded.truncate(limit);
            truncated = true;
        }
        let mut value = json!({ "files": bounded });
        if truncated && let Some(object) = value.as_object_mut() {
            object.insert("truncated".to_string(), Value::Bool(true));
        }
        let output = bounded_json(&value, MAX_LIST_OUTPUT_BYTES);
        return Ok(HandlerOutput::trusted(
            format!("工作区文件 {} 个", bounded.len()),
            Some(output),
        ));
    };
    let query_lower = query.to_lowercase();
    let cap = limit.unwrap_or(DEFAULT_LIST_LIMIT);
    let mut entries: Vec<Value> = Vec::new();
    let mut scanned_files = 0usize;
    let mut scanned_bytes = 0usize;
    let mut truncated = false;
    'files: for path in filtered {
        if scanned_files >= MAX_EXTERNAL_SCAN_FILES || scanned_bytes >= MAX_EXTERNAL_SCAN_BYTES {
            truncated = true;
            break;
        }
        scanned_files = scanned_files.saturating_add(1);
        let Ok(content) = workspace.read_file(&path) else {
            // Unreadable/binary workspace files can still match by name.
            if path.to_lowercase().contains(&query_lower) {
                if entries.len() >= cap {
                    truncated = true;
                    break;
                }
                entries.push(json!({ "path": path, "type": "file", "matches": [] }));
            }
            continue;
        };
        scanned_bytes = scanned_bytes.saturating_add(content.len());
        let name_match = path.to_lowercase().contains(&query_lower);
        let mut matches: Vec<Value> = Vec::new();
        for (index, line) in content.lines().enumerate() {
            if matches.len() >= MAX_EXTERNAL_MATCH_LINES {
                break;
            }
            if line.to_lowercase().contains(&query_lower) {
                let snippet = super::actions::redact_output(
                    &super::store::clean_text(line.trim(), MAX_EXTERNAL_SNIPPET_CHARS),
                    MAX_EXTERNAL_SNIPPET_CHARS,
                );
                matches.push(json!({ "line": index + 1, "snippet": snippet }));
            }
        }
        if name_match || !matches.is_empty() {
            if entries.len() >= cap {
                truncated = true;
                break 'files;
            }
            entries.push(json!({
                "path": path,
                "type": "file",
                "size": content.len(),
                "nameMatch": name_match,
                "matches": matches,
            }));
        }
    }
    let value = json!({
        "workspace": workspace.id().as_str(),
        "path": prefix,
        "query": query,
        "entries": entries,
        "scannedFiles": scanned_files,
        "truncated": truncated,
    });
    let (output, returned, truncated) = fit_entries_json(value, MAX_LIST_OUTPUT_BYTES);
    let summary = format!(
        "在工作区找到 {returned} 个匹配条目，扫描 {scanned_files} 个文件{}",
        if truncated { "（结果已截断）" } else { "" }
    );
    Ok(HandlerOutput::trusted(summary, Some(output)))
}

/// `workspace.list`: bounded sorted workspace listing/search, or a defensive
/// read-only recursive listing/search of an approved external directory.
pub(crate) fn workspace_list(
    workspace: &WorkspaceStore,
    args: &Value,
    approved_external_roots: &[PathBuf],
) -> Result<HandlerOutput, String> {
    let raw_path = optional_text(args, "path")?
        .map(str::trim)
        .filter(|path| !path.is_empty());
    let query = optional_text(args, "query")?
        .map(str::trim)
        .filter(|query| !query.is_empty())
        .map(|query| query.to_string());
    if let Some(query) = &query
        && query.chars().count() > 256
    {
        return Err("workspace.list 的 query 超过 256 字符上限".to_string());
    }
    let depth_arg = parse_optional_limit(args, "depth", 1, MAX_LIST_DEPTH)?;
    let limit_arg = parse_optional_limit(args, "limit", 1, MAX_LIST_LIMIT)?;
    let limit = limit_arg.unwrap_or(DEFAULT_LIST_LIMIT);
    if let Some(path) = raw_path
        && is_external_absolute_path(path)
    {
        if let Some(rel) = workspace_relative_for_absolute_path(workspace, path) {
            return list_workspace_files(workspace, &rel, query.as_deref(), depth_arg, limit_arg);
        }
        // Handler-level defense in depth for external paths.
        validate_external_raw_path(path)?;
        let canonical = fs::canonicalize(path).map_err(|_| {
            format!(
                "外部路径不存在或无法访问：{}",
                display_path(path)
            )
        })?;
        let canonical_text = canonical
            .to_str()
            .ok_or_else(|| "外部路径包含无法识别的字符".to_string())?
            .to_string();
        let display = display_path(&canonical_text);
        let metadata = fs::metadata(&canonical)
            .map_err(|_| format!("外部路径不存在或无法访问：{display}"))?;
        if !metadata.is_dir() {
            return Err(format!("外部路径不是目录：{display}"));
        }
        if is_forbidden_external_path(&canonical) {
            return Err(format!("出于安全考虑不能授权访问该目录：{display}"));
        }
        if external_root_covering(&canonical, approved_external_roots).is_none() {
            return Err(format!(
                "外部路径未获当前会话授权：{display}；需要先由宿主审批卡批准只读访问"
            ));
        }
        let target = ExternalTarget {
            kind: ExternalTargetKind::ListDir,
            canonical,
            canonical_text,
        };
        return list_external_directory(
            &target,
            query.as_deref(),
            depth_arg.unwrap_or(DEFAULT_LIST_DEPTH),
            limit,
        );
    }
    let prefix = match raw_path {
        Some(path) => normalize_relative_path(path)
            .map_err(|error| format!("{}: {}", error.code(), error.detail()))?,
        None => String::new(),
    };
    list_workspace_files(
        workspace,
        &prefix,
        query.as_deref(),
        depth_arg,
        if raw_path.is_some() || query.is_some() || limit_arg.is_some() {
            Some(limit)
        } else {
            None
        },
    )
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static SERIAL: AtomicUsize = AtomicUsize::new(1);

    struct TempRoot {
        path: PathBuf,
    }

    impl TempRoot {
        fn new(tag: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |duration| duration.as_nanos());
            let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "anvil-work-tools-{tag}-{}-{nanos}-{serial}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp root");
            Self { path }
        }

        fn join(&self, relative: &str) -> PathBuf {
            self.path.join(relative)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn open_workspace(root: &Path) -> WorkspaceStore {
        WorkspaceStore::open(root, "workspace-default").expect("open workspace")
    }

    fn path_text(path: &Path) -> String {
        path.to_str().expect("utf8 path").to_string()
    }

    #[test]
    fn external_handler_requires_approved_root_and_returns_untrusted_output() {
        let temp = TempRoot::new("handler");
        let projects = temp.join("projects");
        fs::create_dir_all(projects.join("demo-a")).expect("create projects");
        let readme = projects.join("demo-a").join("README.md");
        fs::write(&readme, "PSD2SVG 0.15.0\nsentinel=work-tools-71\n").expect("write fixture");
        let projects = fs::canonicalize(&projects).expect("canonical projects");
        let readme = fs::canonicalize(&readme).expect("canonical readme");
        let mut workspace = open_workspace(&temp.join("data"));
        let file_arg = json!({ "path": path_text(&readme) });
        let list_arg = json!({ "path": path_text(&projects), "query": "psd2svg" });

        let error = workspace_read(&workspace, &file_arg, &[])
            .err()
            .expect("unapproved read must fail");
        assert!(error.contains("未获当前会话授权"), "{error}");
        let error = workspace_list(&workspace, &list_arg, &[])
            .err()
            .expect("unapproved list must fail");
        assert!(error.contains("未获当前会话授权"), "{error}");

        let roots = vec![projects.clone()];
        let output = workspace_read(&workspace, &file_arg, &roots).expect("approved read");
        assert!(output.untrusted);
        assert!(output.output.as_deref().unwrap_or_default().contains("PSD2SVG 0.15.0"));
        assert!(output.summary.contains("读取工作区外文件"));

        let output = workspace_list(&workspace, &list_arg, &roots).expect("approved list");
        assert!(output.untrusted);
        let rendered = output.output.as_deref().unwrap_or_default();
        assert!(rendered.contains("demo-a/README.md"), "{rendered}");
        assert!(rendered.contains("PSD2SVG 0.15.0"), "{rendered}");
        assert!(output.summary.contains("找到 1 个匹配条目"), "{}", output.summary);

        let output = workspace_list(&workspace, &json!({ "path": path_text(&projects) }), &roots)
            .expect("approved listing");
        let rendered = output.output.as_deref().unwrap_or_default();
        assert!(rendered.contains("\"type\":\"dir\""), "{rendered}");
        assert!(rendered.contains("\"type\":\"file\""), "{rendered}");

        let before = fs::read(&readme).expect("read fixture before");
        let error = workspace_write(
            &mut workspace,
            &json!({ "path": path_text(&readme), "content": "overwrite" }),
        )
        .err()
        .expect("external write must be rejected");
        assert!(error.contains("不能写入工作区外"), "{error}");
        assert_eq!(fs::read(&readme).expect("read fixture after"), before);
    }

    #[test]
    fn external_classification_rejects_bad_shapes_without_asking() {
        let temp = TempRoot::new("classify");
        let projects = temp.join("projects");
        fs::create_dir_all(projects.join("demo-a")).expect("create projects");
        let readme = projects.join("demo-a").join("README.md");
        fs::write(&readme, "psd2svg\n").expect("write readme");
        let projects = fs::canonicalize(&projects).expect("canonical");
        let readme = fs::canonicalize(&readme).expect("canonical");
        let mut workspace = open_workspace(&temp.join("data"));
        workspace
            .write_file("notes.md", "workspace note")
            .expect("write workspace note");
        let workspace_file = fs::canonicalize(workspace.root().join("files").join("notes.md"))
            .expect("canonical workspace file");
        let workspace_files = fs::canonicalize(workspace.root().join("files")).expect("files root");

        // Relative/workspace paths stay on the original path (no approval).
        assert_eq!(
            classify_external_path("workspace.read", &json!({ "path": "notes.md" }), Some(workspace.root())),
            Ok(None)
        );
        assert_eq!(
            classify_external_path(
                "workspace.read",
                &json!({ "path": path_text(&workspace_file) }),
                Some(workspace.root())
            ),
            Ok(None)
        );
        assert_eq!(
            classify_external_path(
                "workspace.list",
                &json!({ "path": path_text(&workspace_files) }),
                Some(workspace.root())
            ),
            Ok(None)
        );
        assert_eq!(
            classify_external_path("workspace.write", &json!({ "path": path_text(&readme), "content": "x" }), Some(workspace.root())),
            Ok(None)
        );

        // External file/dir classification.
        let read = classify_external_path(
            "workspace.read",
            &json!({ "path": path_text(&readme) }),
            Some(workspace.root()),
        )
        .expect("read classify")
        .expect("external target");
        assert_eq!(read.kind, ExternalTargetKind::ReadFile);
        assert_eq!(read.canonical, readme);
        assert_eq!(read.scope_key(), format!("external-read:{}", path_text(&readme)));
        let list = classify_external_path(
            "workspace.list",
            &json!({ "path": path_text(&projects) }),
            Some(workspace.root()),
        )
        .expect("list classify")
        .expect("external target");
        assert_eq!(list.kind, ExternalTargetKind::ListDir);
        assert_eq!(list.canonical, projects);

        let missing = projects.join("missing");
        for (tool, path) in [
            ("workspace.read", path_text(&missing)),
            ("workspace.list", path_text(&missing)),
            ("workspace.read", path_text(&projects)),
            ("workspace.list", path_text(&readme)),
            ("workspace.read", format!("{}/../escape", path_text(&projects))),
            ("workspace.list", format!("{}\u{7}", path_text(&projects))),
            ("workspace.list", "/".to_string()),
        ] {
            let error = classify_external_path(tool, &json!({ "path": path }), Some(workspace.root()))
                .err()
                .unwrap_or_else(|| panic!("{tool} {path:?} must be rejected"));
            assert!(!error.is_empty());
        }
    }

    #[cfg(unix)]
    #[test]
    fn external_scan_skips_dangerous_entries_and_bounds_depth_and_limit() {
        use std::os::unix::fs::symlink;

        let temp = TempRoot::new("scan");
        let projects = temp.join("projects");
        fs::create_dir_all(&projects).expect("create projects");
        fs::write(projects.join("README.md"), "root psd2svg line\n").expect("readme");
        fs::create_dir_all(projects.join("node_modules").join("pkg")).expect("node_modules");
        fs::write(projects.join("node_modules").join("pkg").join("index.js"), "psd2svg pkg\n")
            .expect("node module");
        fs::create_dir_all(projects.join(".git")).expect(".git");
        fs::write(projects.join(".git").join("config"), "psd2svg git\n").expect("git");
        fs::write(projects.join(".hidden.md"), "psd2svg hidden\n").expect("hidden");
        fs::write(projects.join("binary.bin"), [0xff, 0xfe, 0x00, b'p', b's']).expect("binary");
        fs::create_dir_all(projects.join("deep").join("a").join("b").join("c").join("d"))
            .expect("deep dirs");
        fs::write(
            projects.join("deep").join("a").join("b").join("c").join("d").join("deep.md"),
            "deep psd2svg line\n",
        )
        .expect("deep file");
        let outside = temp.join("outside.txt");
        fs::write(&outside, "outside psd2svg secret\n").expect("outside");
        symlink(&outside, projects.join("link.txt")).expect("symlink");

        let projects = fs::canonicalize(&projects).expect("canonical projects");
        let workspace = open_workspace(&temp.join("data"));
        let roots = vec![projects.clone()];

        let output = workspace_list(
            &workspace,
            &json!({ "path": path_text(&projects), "query": "psd2svg", "depth": 8, "limit": 50 }),
            &roots,
        )
        .expect("scan");
        let rendered = output.output.as_deref().unwrap_or_default();
        assert!(rendered.contains("README.md"), "{rendered}");
        assert!(rendered.contains("deep/a/b/c/d/deep.md"), "{rendered}");
        for skipped in [
            "node_modules",
            ".git",
            ".hidden",
            "binary.bin",
            "link.txt",
            "outside.txt",
        ] {
            assert!(!rendered.contains(skipped), "skipped {skipped} leaked: {rendered}");
        }
        assert_eq!(output.summary.matches("找到 2 个匹配条目").count(), 1, "{}", output.summary);

        let shallow = workspace_list(
            &workspace,
            &json!({ "path": path_text(&projects), "query": "psd2svg", "depth": 2, "limit": 50 }),
            &roots,
        )
        .expect("shallow scan");
        let rendered = shallow.output.as_deref().unwrap_or_default();
        assert!(rendered.contains("README.md"), "{rendered}");
        assert!(!rendered.contains("deep.md"), "depth bound missed: {rendered}");

        let limited = workspace_list(
            &workspace,
            &json!({ "path": path_text(&projects), "query": "psd2svg", "depth": 8, "limit": 1 }),
            &roots,
        )
        .expect("limited scan");
        assert!(limited.summary.contains("结果已截断"), "{}", limited.summary);
        let rendered = limited.output.as_deref().unwrap_or_default();
        assert!(rendered.contains("\"truncated\":true"), "{rendered}");
        let parsed: Value = serde_json::from_str(rendered).expect("bounded json");
        assert_eq!(parsed["entries"].as_array().map(Vec::len), Some(1));

        // Workspace-relative search/list stays functional without external roots.
        let mut workspace = workspace;
        workspace
            .write_file("docs/guide.md", "workspace psd2svg guide\n")
            .expect("workspace guide");
        let output = workspace_list(
            &workspace,
            &json!({ "path": "docs", "query": "psd2svg" }),
            &[],
        )
        .expect("workspace search");
        assert!(!output.untrusted);
        assert!(
            output.output.as_deref().unwrap_or_default().contains("docs/guide.md"),
            "{:?}",
            output.output
        );
        let output = workspace_list(&workspace, &json!({}), &[]).expect("legacy list");
        let parsed: Value =
            serde_json::from_str(output.output.as_deref().unwrap_or_default()).expect("legacy json");
        assert!(parsed["files"].as_array().is_some(), "{parsed}");
    }

    #[cfg(unix)]
    #[test]
    fn external_symlink_escape_and_file_limits_are_enforced() {
        use std::os::unix::fs::symlink;

        let temp = TempRoot::new("symlink");
        let projects = temp.join("projects");
        fs::create_dir_all(&projects).expect("create projects");
        let outside = temp.join("outside-secret.txt");
        fs::write(&outside, "outside secret sentinel\n").expect("outside");
        let link = projects.join("link.txt");
        symlink(&outside, &link).expect("symlink");
        fs::write(projects.join("binary.dat"), [0xff, 0xfe, 0x00, b'x']).expect("binary");
        let huge = "x".repeat(MAX_EXTERNAL_READ_BYTES + 10);
        fs::write(projects.join("huge.txt"), &huge).expect("huge");
        let long = "abcdefghij".repeat(900);
        fs::write(projects.join("long.txt"), &long).expect("long");
        let projects = fs::canonicalize(&projects).expect("canonical projects");
        let link_canonical = fs::canonicalize(&link).expect("canonical link target");
        let outside_canonical = fs::canonicalize(&outside).expect("canonical outside");
        assert_eq!(link_canonical, outside_canonical);
        let roots = vec![projects.clone()];
        assert!(symlink_escapes_approved_roots(
            &path_text(&link),
            &link_canonical,
            &roots
        ));
        assert!(!symlink_escapes_approved_roots(
            &path_text(&outside),
            &outside_canonical,
            &roots
        ));

        let workspace = open_workspace(&temp.join("data"));
        let error = workspace_read(
            &workspace,
            &json!({ "path": path_text(&link) }),
            &roots,
        )
        .err()
        .expect("symlink escape must fail");
        assert!(error.contains("未获当前会话授权"), "{error}");
        assert!(!error.contains("outside secret"));

        let error = workspace_read(
            &workspace,
            &json!({ "path": path_text(&projects.join("binary.dat")) }),
            &roots,
        )
        .err()
        .expect("binary read must fail");
        assert!(error.contains("UTF-8") || error.contains("二进制"), "{error}");

        let error = workspace_read(
            &workspace,
            &json!({ "path": path_text(&projects.join("huge.txt")) }),
            &roots,
        )
        .err()
        .expect("huge read must fail");
        assert!(error.contains("KB 只读上限"), "{error}");

        let output = workspace_read(
            &workspace,
            &json!({ "path": path_text(&projects.join("long.txt")) }),
            &roots,
        )
        .expect("long text read");
        assert!(output.summary.contains("输出已截断"), "{}", output.summary);
        let bounded = output.output.as_deref().unwrap_or_default();
        assert!(bounded.chars().count() <= 8_000, "{}", bounded.chars().count());
    }
}
