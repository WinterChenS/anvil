//! Persistent, path-confined workspace storage.
//!
//! A workspace lives in `<data_dir>/anvi/workspaces/<safe_id>/` and contains:
//!
//! * `workspace.json` — metadata snapshot ([`WorkspaceSnapshot`]);
//! * `plan.json` — durable plan ([`crate::plan::Plan`]);
//! * `tasks.json` — durable task board ([`crate::plan::TaskList`]);
//! * `events.jsonl` — append-only event log ([`crate::events::EventLog`]);
//! * `audit.jsonl` — reserved for the file-backed policy audit log;
//! * `files/` — user-visible workspace files.
//!
//! Every write is bounded and atomic (temp file + fsync + rename); every read
//! is bounded; relative file paths reject traversal, absolute paths, drive or
//! stream prefixes, control characters, Windows-reserved names and symlink
//! components. Missing or corrupt JSON documents fall back to safe defaults
//! instead of failing or panicking.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::clock::{Clock, SystemClock};
use crate::error::{Error, Result};
use crate::events::{AgentEvent, EventDraft, EventLog};
use crate::file_util;
use crate::plan::{Plan, TaskList};
use crate::redact::{self, MAX_ID_BYTES, MAX_TITLE_BYTES};

/// Maximum bytes for one workspace file.
pub const MAX_FILE_BYTES: usize = 256 * 1024;
/// Maximum files returned by [`WorkspaceStore::list_files`].
pub const MAX_LISTED_FILES: usize = 500;
/// Maximum bytes for a workspace-relative file path.
pub const MAX_RELATIVE_PATH_BYTES: usize = 200;
/// Maximum path components in a workspace-relative file path.
pub const MAX_PATH_SEGMENTS: usize = 16;
/// Maximum bytes for one path component.
pub const MAX_COMPONENT_BYTES: usize = 64;
/// Maximum bytes for a workspace id.
pub const MAX_WORKSPACE_ID_BYTES: usize = 96;
/// Maximum bytes for `workspace.json`.
pub const MAX_METADATA_BYTES: usize = 256 * 1024;
/// Maximum bytes for `plan.json`.
pub const MAX_PLAN_BYTES: usize = 256 * 1024;
/// Maximum bytes for `tasks.json`.
pub const MAX_TASKS_BYTES: usize = 1024 * 1024;
/// Maximum bytes for a recorded browser URL.
pub const MAX_URL_BYTES: usize = 2048;

/// Workspace roots live under `<data_dir>/anvi/workspaces/`.
pub const WORKSPACES_SUBDIR: &str = "anvi/workspaces";
/// Metadata file name.
pub const WORKSPACE_FILE: &str = "workspace.json";
/// Plan file name.
pub const PLAN_FILE: &str = "plan.json";
/// Task board file name.
pub const TASKS_FILE: &str = "tasks.json";
/// Event log file name.
pub const EVENTS_FILE: &str = "events.jsonl";
/// Audit log file name.
pub const AUDIT_FILE: &str = "audit.jsonl";
/// Workspace files directory name.
pub const FILES_DIR: &str = "files";

/// Validated workspace identifier. Only ASCII letters, digits, `-` and `_` are
/// accepted; a workspace id can never traverse out of the workspaces root.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorkspaceId(String);

impl WorkspaceId {
    /// Validate and wrap a workspace id.
    pub fn new(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_WORKSPACE_ID_BYTES {
            return Err(Error::Invalid(format!(
                "workspace id must be 1..={MAX_WORKSPACE_ID_BYTES} bytes"
            )));
        }
        if !trimmed
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
        {
            return Err(Error::Rejected(
                "workspace id may contain only ASCII letters, digits, '-' and '_'".to_string(),
            ));
        }
        if raw != trimmed {
            return Err(Error::Invalid(
                "workspace id must not contain leading or trailing whitespace".to_string(),
            ));
        }
        Ok(Self(trimmed.to_string()))
    }

    /// The default workspace id used by the single-workspace Anvi session.
    #[must_use]
    pub fn default_workspace() -> Self {
        Self("workspace-default".to_string())
    }

    /// Borrow the raw identifier.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for WorkspaceId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::str::FromStr for WorkspaceId {
    type Err = Error;

    fn from_str(raw: &str) -> std::result::Result<Self, Self::Err> {
        Self::new(raw)
    }
}

/// Workspace lifecycle status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceStatus {
    #[default]
    Active,
    Archived,
}

fn default_title() -> String {
    "Anvi".to_string()
}

fn default_memory_file() -> String {
    "memory.md".to_string()
}

fn default_plan_id() -> String {
    "plan-1".to_string()
}

fn default_session_id() -> String {
    "default".to_string()
}

/// Browser binding metadata persisted with the workspace. It is a weak
/// correlation to the `BrowserSession` owned by `anvil-browser-session`; the
/// session id survives operator terminal states and restarts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceBrowserBinding {
    #[serde(default = "default_session_id")]
    pub session_id: String,
    #[serde(default)]
    pub last_url: String,
    #[serde(default)]
    pub last_title: String,
}

impl Default for WorkspaceBrowserBinding {
    fn default() -> Self {
        Self {
            session_id: default_session_id(),
            last_url: String::new(),
            last_title: String::new(),
        }
    }
}

/// Persisted workspace metadata plus the current file listing. This is the
/// `workspace.json` shape and the return type of [`WorkspaceStore::snapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceSnapshot {
    #[serde(default = "WorkspaceId::default_workspace")]
    pub id: WorkspaceId,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default = "default_title")]
    pub title: String,
    #[serde(default)]
    pub browser: WorkspaceBrowserBinding,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default = "default_memory_file")]
    pub memory_file: String,
    #[serde(default = "default_plan_id")]
    pub plan_id: String,
    #[serde(default)]
    pub status: WorkspaceStatus,
}

impl Default for WorkspaceSnapshot {
    fn default() -> Self {
        Self {
            id: WorkspaceId::default_workspace(),
            created_at: 0,
            updated_at: 0,
            title: default_title(),
            browser: WorkspaceBrowserBinding::default(),
            files: Vec::new(),
            memory_file: default_memory_file(),
            plan_id: default_plan_id(),
            status: WorkspaceStatus::default(),
        }
    }
}

fn is_reserved_name(segment: &str) -> bool {
    let stem = segment
        .split('.')
        .next()
        .unwrap_or(segment)
        .to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0')
}

fn path_segments(rel: &str) -> Result<Vec<&str>> {
    if rel.is_empty() {
        return Err(Error::Invalid(
            "workspace file path must not be empty".to_string(),
        ));
    }
    if rel.len() > MAX_RELATIVE_PATH_BYTES {
        return Err(Error::Bounded(format!(
            "workspace file path exceeds {MAX_RELATIVE_PATH_BYTES} bytes"
        )));
    }
    if rel.chars().any(char::is_control) {
        return Err(Error::Rejected(
            "workspace file path contains control characters".to_string(),
        ));
    }
    if rel.contains('\\') || rel.contains(':') {
        return Err(Error::Rejected(
            "workspace file path must use '/' separators and must not contain drive or stream prefixes"
                .to_string(),
        ));
    }
    if rel.starts_with('/') || rel.ends_with('/') {
        return Err(Error::Rejected(
            "workspace file path must be relative".to_string(),
        ));
    }
    let segments: Vec<&str> = rel.split('/').collect();
    if segments.len() > MAX_PATH_SEGMENTS {
        return Err(Error::Bounded(format!(
            "workspace file path has more than {MAX_PATH_SEGMENTS} components"
        )));
    }
    for segment in &segments {
        if segment.is_empty() || *segment == "." || *segment == ".." {
            return Err(Error::Rejected(
                "workspace file path must not contain empty, '.' or '..' components".to_string(),
            ));
        }
        if segment.len() > MAX_COMPONENT_BYTES {
            return Err(Error::Bounded(format!(
                "workspace path component exceeds {MAX_COMPONENT_BYTES} bytes"
            )));
        }
        if segment.ends_with('.') || segment.ends_with(' ') || segment.starts_with(' ') {
            return Err(Error::Rejected(
                "workspace path component has ambiguous leading/trailing whitespace or dots"
                    .to_string(),
            ));
        }
        if segment
            .chars()
            .any(|character| matches!(character, '<' | '>' | '"' | '|' | '?' | '*'))
        {
            return Err(Error::Rejected(
                "workspace path contains a character forbidden on Windows".to_string(),
            ));
        }
        if is_reserved_name(segment) {
            return Err(Error::Rejected(format!(
                "workspace path component '{segment}' is a reserved device name"
            )));
        }
    }
    Ok(segments)
}

/// Validate a workspace-relative path and return its normalized form.
pub fn normalize_relative_path(rel: &str) -> Result<String> {
    Ok(path_segments(rel)?.join("/"))
}

/// Validate a workspace-relative path and return a relative `PathBuf`.
pub fn validate_relative_path(rel: &str) -> Result<PathBuf> {
    let mut path = PathBuf::new();
    for segment in path_segments(rel)? {
        path.push(segment);
    }
    Ok(path)
}

fn sanitize_plan_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if !trimmed.is_empty()
        && trimmed.len() <= MAX_ID_BYTES
        && trimmed.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.' | ':')
        })
    {
        return trimmed.to_string();
    }
    default_plan_id()
}

fn sanitize_snapshot(
    mut snapshot: WorkspaceSnapshot,
    id: &WorkspaceId,
    now_ms: u64,
) -> WorkspaceSnapshot {
    snapshot.id = id.clone();
    if snapshot.created_at == 0 && snapshot.updated_at == 0 {
        snapshot.created_at = now_ms;
        snapshot.updated_at = now_ms;
    }
    if snapshot.updated_at < snapshot.created_at {
        snapshot.updated_at = snapshot.created_at;
    }
    let title = redact::sanitize_inline(&snapshot.title, MAX_TITLE_BYTES);
    snapshot.title = if title.trim().is_empty() {
        default_title()
    } else {
        title.trim().to_string()
    };
    let session = redact::sanitize_inline(&snapshot.browser.session_id, MAX_ID_BYTES);
    snapshot.browser.session_id = if session.trim().is_empty() {
        default_session_id()
    } else {
        session.trim().to_string()
    };
    snapshot.browser.last_url = redact::sanitize_inline(&snapshot.browser.last_url, MAX_URL_BYTES);
    snapshot.browser.last_title =
        redact::sanitize_inline(&snapshot.browser.last_title, MAX_TITLE_BYTES);
    snapshot.memory_file =
        normalize_relative_path(&snapshot.memory_file).unwrap_or_else(|_| default_memory_file());
    snapshot.plan_id = sanitize_plan_id(&snapshot.plan_id);
    snapshot.files.clear();
    snapshot
}

/// Persistent workspace store rooted at `<data_dir>/anvi/workspaces/<id>/`.
pub struct WorkspaceStore {
    root: PathBuf,
    id: WorkspaceId,
    clock: Arc<dyn Clock>,
    snapshot: WorkspaceSnapshot,
    events: EventLog,
}

impl std::fmt::Debug for WorkspaceStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WorkspaceStore")
            .field("root", &self.root)
            .field("id", &self.id)
            .field("snapshot", &self.snapshot)
            .field("events", &self.events)
            .finish()
    }
}

impl WorkspaceStore {
    /// Open or create a workspace using the system clock.
    pub fn open(data_dir: impl AsRef<Path>, workspace_id: &str) -> Result<Self> {
        Self::open_with_clock(data_dir, workspace_id, Arc::new(SystemClock))
    }

    /// Open or create a workspace with an injected clock (tests/replay).
    pub fn open_with_clock(
        data_dir: impl AsRef<Path>,
        workspace_id: &str,
        clock: Arc<dyn Clock>,
    ) -> Result<Self> {
        let id = WorkspaceId::new(workspace_id)?;
        let data_dir = data_dir.as_ref();
        if data_dir.as_os_str().is_empty() {
            return Err(Error::Invalid("data_dir must not be empty".to_string()));
        }
        let root = data_dir.join("anvi").join("workspaces").join(id.as_str());
        fs::create_dir_all(&root)
            .map_err(|error| Error::Io(format!("create {}: {error}", root.display())))?;
        let root_meta = fs::symlink_metadata(&root)
            .map_err(|error| Error::Io(format!("stat {}: {error}", root.display())))?;
        if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
            return Err(Error::Rejected(
                "workspace root must be a real directory, not a symlink".to_string(),
            ));
        }
        let files_dir = root.join(FILES_DIR);
        match fs::symlink_metadata(&files_dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(Error::Rejected(
                        "workspace files path must be a real directory".to_string(),
                    ));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir_all(&files_dir).map_err(|error| {
                    Error::Io(format!("create {}: {error}", files_dir.display()))
                })?;
            }
            Err(error) => {
                return Err(Error::Io(format!("stat {}: {error}", files_dir.display())));
            }
        }

        let now = clock.now_ms();
        let (mut snapshot, needs_persist) = load_or_default_snapshot(&root, &id, now)?;
        snapshot = sanitize_snapshot(snapshot, &id, now);
        let files = list_files_in(&files_dir)?;
        snapshot.files = files;
        if needs_persist {
            let bytes = serde_json::to_vec(&snapshot)?;
            if bytes.len() > MAX_METADATA_BYTES {
                return Err(Error::Bounded(format!(
                    "workspace metadata exceeds {MAX_METADATA_BYTES} bytes"
                )));
            }
            file_util::atomic_write(&root.join(WORKSPACE_FILE), &bytes)?;
        }
        let events = EventLog::open(root.join(EVENTS_FILE), clock.clone())?;
        Ok(Self {
            root,
            id,
            clock,
            snapshot,
            events,
        })
    }

    /// Workspace identifier.
    #[must_use]
    pub fn id(&self) -> &WorkspaceId {
        &self.id
    }

    /// Absolute-ish workspace root directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Path of the file-backed audit log (`audit.jsonl`) inside this workspace.
    #[must_use]
    pub fn audit_log_path(&self) -> PathBuf {
        self.root.join(AUDIT_FILE)
    }

    /// Current metadata plus a fresh bounded file listing.
    pub fn snapshot(&self) -> Result<WorkspaceSnapshot> {
        let mut snapshot = self.snapshot.clone();
        snapshot.files = self.list_files()?;
        Ok(snapshot)
    }

    fn commit_snapshot(&mut self, next: WorkspaceSnapshot) -> Result<WorkspaceSnapshot> {
        let bytes = serde_json::to_vec(&next)?;
        if bytes.len() > MAX_METADATA_BYTES {
            return Err(Error::Bounded(format!(
                "workspace metadata exceeds {MAX_METADATA_BYTES} bytes"
            )));
        }
        file_util::atomic_write(&self.root.join(WORKSPACE_FILE), &bytes)?;
        self.snapshot = next;
        Ok(self.snapshot.clone())
    }

    fn refresh_files(&mut self) -> Result<WorkspaceSnapshot> {
        let files = self.list_files()?;
        let now = self.clock.now_ms();
        let mut next = self.snapshot.clone();
        next.files = files;
        next.updated_at = next.updated_at.max(now);
        self.commit_snapshot(next)
    }

    /// Set the workspace title (bounded to [`MAX_TITLE_BYTES`]).
    pub fn set_title(&mut self, title: &str) -> Result<WorkspaceSnapshot> {
        let title = redact::sanitize_inline(title, MAX_TITLE_BYTES);
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err(Error::Invalid(
                "workspace title must not be empty".to_string(),
            ));
        }
        let mut next = self.snapshot.clone();
        next.title = trimmed.to_string();
        next.updated_at = next.updated_at.max(self.clock.now_ms());
        self.commit_snapshot(next)
    }

    /// Change the workspace status.
    pub fn set_status(&mut self, status: WorkspaceStatus) -> Result<WorkspaceSnapshot> {
        let mut next = self.snapshot.clone();
        next.status = status;
        next.updated_at = next.updated_at.max(self.clock.now_ms());
        self.commit_snapshot(next)
    }

    /// Record the last browser URL/title observed in the owned session.
    pub fn record_browser_visit(&mut self, url: &str, title: &str) -> Result<WorkspaceSnapshot> {
        let url = redact::sanitize_inline(url, MAX_URL_BYTES);
        let url = url.trim();
        if url.is_empty() {
            return Err(Error::Invalid("browser url must not be empty".to_string()));
        }
        let title = redact::sanitize_inline(title, MAX_TITLE_BYTES);
        let mut next = self.snapshot.clone();
        next.browser.last_url = url.to_string();
        next.browser.last_title = title.trim().to_string();
        next.updated_at = next.updated_at.max(self.clock.now_ms());
        self.commit_snapshot(next)
    }

    /// Bind the workspace to a browser session id.
    pub fn bind_browser_session(&mut self, session_id: &str) -> Result<WorkspaceSnapshot> {
        let session_id = redact::sanitize_inline(session_id, MAX_ID_BYTES);
        let trimmed = session_id.trim();
        if trimmed.is_empty() {
            return Err(Error::Invalid(
                "browser session id must not be empty".to_string(),
            ));
        }
        let mut next = self.snapshot.clone();
        next.browser.session_id = trimmed.to_string();
        next.updated_at = next.updated_at.max(self.clock.now_ms());
        self.commit_snapshot(next)
    }

    /// Set the workspace-relative memory file path.
    pub fn set_memory_file(&mut self, rel: &str) -> Result<WorkspaceSnapshot> {
        let normalized = normalize_relative_path(rel)?;
        let mut next = self.snapshot.clone();
        next.memory_file = normalized;
        next.updated_at = next.updated_at.max(self.clock.now_ms());
        self.commit_snapshot(next)
    }

    fn ensure_files_root(&self) -> Result<PathBuf> {
        let files_root = self.root.join(FILES_DIR);
        match fs::symlink_metadata(&files_root) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(Error::Rejected(
                        "workspace files directory must not be a symlink".to_string(),
                    ));
                }
                if !meta.is_dir() {
                    return Err(Error::Invalid(
                        "workspace files path is not a directory".to_string(),
                    ));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir_all(&files_root).map_err(|error| {
                    Error::Io(format!("create {}: {error}", files_root.display()))
                })?;
            }
            Err(error) => {
                return Err(Error::Io(format!("stat {}: {error}", files_root.display())));
            }
        }
        Ok(files_root)
    }

    /// Resolve a workspace-relative path inside `files/`, checking every
    /// existing component for symlinks. When `create_parents` is set, missing
    /// intermediate directories are created one component at a time.
    fn resolve_in_files(&self, rel: &str, create_parents: bool) -> Result<PathBuf> {
        let segments = path_segments(rel)?;
        let files_root = self.ensure_files_root()?;
        let canonical_root = fs::canonicalize(&files_root).map_err(|error| {
            Error::Io(format!("canonicalize {}: {error}", files_root.display()))
        })?;
        let last_index = segments.len().saturating_sub(1);
        let mut current = files_root.clone();
        for (index, segment) in segments.iter().enumerate() {
            current.push(segment);
            let is_last = index == last_index;
            match fs::symlink_metadata(&current) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(Error::Rejected(format!(
                            "workspace path component '{segment}' is a symlink"
                        )));
                    }
                    if !is_last && !meta.is_dir() {
                        return Err(Error::Invalid(format!(
                            "workspace path component '{segment}' is not a directory"
                        )));
                    }
                    if is_last && meta.is_dir() {
                        return Err(Error::Invalid(
                            "workspace file path points to a directory".to_string(),
                        ));
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    if is_last {
                        // Missing target is fine: reads report NotFound, writes create it.
                    } else if create_parents {
                        fs::create_dir(&current).map_err(|error| {
                            Error::Io(format!("create {}: {error}", current.display()))
                        })?;
                    } else {
                        return Err(Error::NotFound(format!(
                            "workspace file '{}' not found",
                            normalize_relative_path(rel).unwrap_or_else(|_| rel.to_string())
                        )));
                    }
                }
                Err(error) => {
                    return Err(Error::Io(format!("stat {}: {error}", current.display())));
                }
            }
        }
        let parent = current
            .parent()
            .ok_or_else(|| Error::Invalid("workspace target has no parent".to_string()))?;
        let canonical_parent = fs::canonicalize(parent)
            .map_err(|error| Error::Io(format!("canonicalize {}: {error}", parent.display())))?;
        if !canonical_parent.starts_with(&canonical_root) {
            return Err(Error::Rejected(
                "workspace path escapes the files directory".to_string(),
            ));
        }
        Ok(current)
    }

    /// Read a UTF-8 workspace file, bounded to [`MAX_FILE_BYTES`].
    pub fn read_file(&self, rel: &str) -> Result<String> {
        let target = self.resolve_in_files(rel, false)?;
        let metadata = fs::symlink_metadata(&target).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                Error::NotFound(format!("workspace file '{rel}' not found"))
            } else {
                Error::Io(format!("stat {}: {error}", target.display()))
            }
        })?;
        if metadata.file_type().is_symlink() {
            return Err(Error::Rejected(
                "workspace file must not be a symlink".to_string(),
            ));
        }
        if metadata.is_dir() {
            return Err(Error::Invalid(
                "workspace file path points to a directory".to_string(),
            ));
        }
        if metadata.len() > MAX_FILE_BYTES as u64 {
            return Err(Error::Bounded(format!(
                "workspace file exceeds {MAX_FILE_BYTES} bytes"
            )));
        }
        let bytes = file_util::read_bounded(&target, MAX_FILE_BYTES)?;
        String::from_utf8(bytes)
            .map_err(|_| Error::Invalid("workspace file is not valid UTF-8".to_string()))
    }

    /// Atomically write a UTF-8 workspace file after path and size checks.
    pub fn write_file(&mut self, rel: &str, text: &str) -> Result<()> {
        if text.len() > MAX_FILE_BYTES {
            return Err(Error::Bounded(format!(
                "workspace file content exceeds {MAX_FILE_BYTES} bytes"
            )));
        }
        let target = self.resolve_in_files(rel, true)?;
        file_util::atomic_write(&target, text.as_bytes())?;
        let _ = self.refresh_files()?;
        Ok(())
    }

    /// Delete a workspace file. Missing files report [`Error::NotFound`].
    pub fn delete_file(&mut self, rel: &str) -> Result<()> {
        let target = self.resolve_in_files(rel, false)?;
        let metadata = fs::symlink_metadata(&target).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                Error::NotFound(format!("workspace file '{rel}' not found"))
            } else {
                Error::Io(format!("stat {}: {error}", target.display()))
            }
        })?;
        if metadata.file_type().is_symlink() {
            return Err(Error::Rejected(
                "workspace file must not be a symlink".to_string(),
            ));
        }
        if metadata.is_dir() {
            return Err(Error::Invalid(
                "workspace file path points to a directory".to_string(),
            ));
        }
        fs::remove_file(&target)
            .map_err(|error| Error::Io(format!("delete {}: {error}", target.display())))?;
        let _ = self.refresh_files()?;
        Ok(())
    }

    /// List workspace files (relative, `/`-separated) in deterministic
    /// depth-first lexicographic order, capped at [`MAX_LISTED_FILES`].
    /// Symlinks and unrepresentable names are skipped.
    pub fn list_files(&self) -> Result<Vec<String>> {
        let files_root = self.ensure_files_root()?;
        list_files_in(&files_root)
    }

    /// Append an event to the workspace event log.
    pub fn append_event(&mut self, draft: EventDraft) -> Result<AgentEvent> {
        self.events.append(draft)
    }

    /// Query events with `seq > after_seq`, capped at the event log page size.
    pub fn events_since(&self, after_seq: u64, limit: usize) -> Result<Vec<AgentEvent>> {
        self.events.events_since(after_seq, limit)
    }

    /// Latest event sequence in the workspace, or `0` when empty.
    #[must_use]
    pub fn latest_event_seq(&self) -> u64 {
        self.events.latest_seq()
    }

    /// Borrow the workspace's event log.
    #[must_use]
    pub fn event_log(&self) -> &EventLog {
        &self.events
    }

    fn plan_id_hint(&self) -> String {
        sanitize_plan_id(&self.snapshot.plan_id)
    }

    /// Load `plan.json`, falling back to a valid empty plan when the file is
    /// missing, oversized or corrupt.
    pub fn load_plan(&self) -> Result<Plan> {
        let now = self.clock.now_ms();
        let fallback = Plan::fallback(&self.plan_id_hint(), now);
        let path = self.root.join(PLAN_FILE);
        let bytes = match file_util::read_bounded(&path, MAX_PLAN_BYTES) {
            Ok(bytes) => bytes,
            Err(Error::NotFound(_)) => return Ok(fallback),
            Err(Error::Bounded(_)) => return Ok(fallback),
            Err(Error::Invalid(_)) => return Ok(fallback),
            Err(other) => return Err(other),
        };
        match serde_json::from_slice::<Plan>(&bytes) {
            Ok(plan) if plan.validate().is_ok() => Ok(plan),
            _ => Ok(fallback),
        }
    }

    /// Validate, atomically persist and update the plan id in metadata.
    pub fn save_plan(&mut self, plan: &Plan) -> Result<Plan> {
        plan.validate()?;
        let bytes = serde_json::to_vec(plan)?;
        if bytes.len() > MAX_PLAN_BYTES {
            return Err(Error::Bounded(format!(
                "plan exceeds {MAX_PLAN_BYTES} bytes"
            )));
        }
        file_util::atomic_write(&self.root.join(PLAN_FILE), &bytes)?;
        let mut next = self.snapshot.clone();
        next.plan_id = plan.id.clone();
        next.updated_at = next.updated_at.max(self.clock.now_ms());
        let _ = self.commit_snapshot(next)?;
        Ok(plan.clone())
    }

    /// Alias for [`Self::save_plan`], matching the `plan.update` tool name.
    pub fn update_plan(&mut self, plan: &Plan) -> Result<Plan> {
        self.save_plan(plan)
    }

    /// Load `tasks.json`, falling back to an empty task board when missing,
    /// oversized or corrupt.
    pub fn load_tasks(&self) -> Result<TaskList> {
        let path = self.root.join(TASKS_FILE);
        let bytes = match file_util::read_bounded(&path, MAX_TASKS_BYTES) {
            Ok(bytes) => bytes,
            Err(Error::NotFound(_)) => return Ok(TaskList::new()),
            Err(Error::Bounded(_)) => return Ok(TaskList::new()),
            Err(Error::Invalid(_)) => return Ok(TaskList::new()),
            Err(other) => return Err(other),
        };
        match serde_json::from_slice::<TaskList>(&bytes) {
            Ok(tasks) if tasks.validate().is_ok() => Ok(tasks),
            _ => Ok(TaskList::new()),
        }
    }

    /// Validate and atomically persist the task board.
    pub fn save_tasks(&mut self, tasks: &TaskList) -> Result<()> {
        tasks.validate()?;
        let bytes = serde_json::to_vec(tasks)?;
        if bytes.len() > MAX_TASKS_BYTES {
            return Err(Error::Bounded(format!(
                "task board exceeds {MAX_TASKS_BYTES} bytes"
            )));
        }
        file_util::atomic_write(&self.root.join(TASKS_FILE), &bytes)?;
        Ok(())
    }
}

fn load_or_default_snapshot(
    root: &Path,
    id: &WorkspaceId,
    now_ms: u64,
) -> Result<(WorkspaceSnapshot, bool)> {
    let path = root.join(WORKSPACE_FILE);
    let default = || WorkspaceSnapshot {
        id: id.clone(),
        created_at: now_ms,
        updated_at: now_ms,
        ..WorkspaceSnapshot::default()
    };
    match file_util::read_bounded(&path, MAX_METADATA_BYTES) {
        Ok(bytes) => match serde_json::from_slice::<WorkspaceSnapshot>(&bytes) {
            Ok(snapshot) => Ok((snapshot, false)),
            Err(_) => Ok((default(), true)),
        },
        Err(Error::NotFound(_)) => Ok((default(), true)),
        Err(Error::Bounded(_)) => Ok((default(), true)),
        Err(Error::Invalid(_)) => Ok((default(), true)),
        Err(other) => Err(other),
    }
}

fn list_files_in(files_root: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    walk_files(files_root, "", &mut out, 0)?;
    Ok(out)
}

fn walk_files(dir: &Path, prefix: &str, out: &mut Vec<String>, depth: usize) -> Result<()> {
    if out.len() >= MAX_LISTED_FILES || depth > MAX_PATH_SEGMENTS {
        return Ok(());
    }
    let read_dir = match fs::read_dir(dir) {
        Ok(read_dir) => read_dir,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(Error::Io(format!("read {}: {error}", dir.display()))),
    };
    let mut entries: Vec<(String, PathBuf, fs::FileType)> = Vec::new();
    for entry in read_dir {
        let Ok(entry) = entry else {
            continue;
        };
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        entries.push((name, entry.path(), file_type));
    }
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    for (name, path, file_type) in entries {
        if out.len() >= MAX_LISTED_FILES {
            break;
        }
        let relative = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if validate_relative_path(&relative).is_err() {
            continue;
        }
        if file_type.is_dir() {
            walk_files(&path, &relative, out, depth + 1)?;
        } else if file_type.is_file() {
            out.push(relative);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;
    use crate::events::{AgentId, EventKind};
    use crate::plan::{TaskRecord, TaskStatus};
    use serde_json::json;

    const NOW: u64 = 1_700_000_000_000;

    fn clock() -> Arc<ManualClock> {
        Arc::new(ManualClock::new(NOW))
    }

    fn open(dir: &Path, clock: Arc<ManualClock>) -> WorkspaceStore {
        WorkspaceStore::open_with_clock(dir, "workspace-default", clock).expect("open workspace")
    }

    #[test]
    fn workspace_id_validation() {
        assert_eq!(
            WorkspaceId::default_workspace().as_str(),
            "workspace-default"
        );
        assert!(WorkspaceId::new("workspace-1").is_ok());
        assert!(WorkspaceId::new("../escape").is_err());
        assert!(WorkspaceId::new("a/b").is_err());
        assert!(WorkspaceId::new("").is_err());
        assert!(WorkspaceId::new(" space").is_err());
        let encoded = serde_json::to_string(&WorkspaceId::default_workspace()).expect("wire");
        assert_eq!(encoded, "\"workspace-default\"");
    }

    #[test]
    fn open_creates_directories_and_default_metadata() {
        let dir = crate::test_support::TempDir::new("workspace-open");
        let store = open(dir.path(), clock());
        assert_eq!(store.id().as_str(), "workspace-default");
        assert_eq!(
            store.root(),
            dir.path()
                .join("anvi")
                .join("workspaces")
                .join("workspace-default")
        );
        assert!(store.root().join(FILES_DIR).is_dir());
        assert!(store.root().join(WORKSPACE_FILE).is_file());
        let snapshot = store.snapshot().expect("snapshot");
        assert_eq!(snapshot.title, "Anvi");
        assert_eq!(snapshot.browser.session_id, "default");
        assert_eq!(snapshot.memory_file, "memory.md");
        assert_eq!(snapshot.plan_id, "plan-1");
        assert_eq!(snapshot.status, WorkspaceStatus::Active);
        assert_eq!(snapshot.created_at, NOW);
        assert!(snapshot.files.is_empty());
        let wire = serde_json::to_value(&snapshot).expect("wire");
        assert_eq!(wire["createdAt"], NOW);
        assert_eq!(wire["memoryFile"], "memory.md");
        assert_eq!(wire["planId"], "plan-1");
        assert_eq!(wire["browser"]["sessionId"], "default");
    }

    #[test]
    fn files_round_trip_and_are_listed_sorted() {
        let dir = crate::test_support::TempDir::new("workspace-files");
        let mut store = open(dir.path(), clock());
        store.write_file("notes.md", "# Notes").expect("write");
        store
            .write_file("nested/plan.txt", "nested body")
            .expect("write");
        store.write_file("a.txt", "a").expect("write");
        assert_eq!(store.read_file("notes.md").expect("read"), "# Notes");
        assert_eq!(
            store.read_file("nested/plan.txt").expect("read"),
            "nested body"
        );
        assert_eq!(
            store.list_files().expect("list"),
            vec![
                "a.txt".to_string(),
                "nested/plan.txt".to_string(),
                "notes.md".to_string()
            ]
        );
        let snapshot = store.snapshot().expect("snapshot");
        assert_eq!(snapshot.files.len(), 3);
        store.delete_file("a.txt").expect("delete");
        assert!(store.read_file("a.txt").is_err());
        assert!(store.delete_file("a.txt").is_err());
        assert_eq!(store.list_files().expect("list").len(), 2);
    }

    #[test]
    fn metadata_plan_events_and_files_survive_restart() {
        let dir = crate::test_support::TempDir::new("workspace-restart");
        let now_clock = clock();
        {
            let mut store = open(dir.path(), now_clock.clone());
            store.set_title("Research login flow").expect("title");
            store
                .record_browser_visit("https://login.example.test/start", "Sign in")
                .expect("visit");
            store.bind_browser_session("session-7").expect("session");
            store
                .set_memory_file("memory/notes.md")
                .expect("memory file");
            store.write_file("notes.md", "kept").expect("write");
            let mut plan = Plan::new("plan-9", "Goal", NOW).expect("plan");
            plan.add_step("step-1", "Observe", NOW).expect("step");
            store.save_plan(&plan).expect("save plan");
            let mut tasks = TaskList::new();
            tasks
                .upsert(
                    TaskRecord::new("task-1", "Observe page", NOW)
                        .expect("task")
                        .with_status(TaskStatus::Running),
                )
                .expect("task");
            store.save_tasks(&tasks).expect("save tasks");
            let event = store
                .append_event(
                    EventDraft::new(
                        EventKind::UserMessage,
                        AgentId::user(),
                        json!({ "text": "open the site" }),
                    )
                    .expect("draft"),
                )
                .expect("append");
            assert_eq!(event.seq, 1);
        }
        let later = Arc::new(ManualClock::new(NOW + 5_000));
        let mut store = open(dir.path(), later.clone());
        let snapshot = store.snapshot().expect("snapshot");
        assert_eq!(snapshot.title, "Research login flow");
        assert_eq!(
            snapshot.browser.last_url,
            "https://login.example.test/start"
        );
        assert_eq!(snapshot.browser.last_title, "Sign in");
        assert_eq!(snapshot.browser.session_id, "session-7");
        assert_eq!(snapshot.memory_file, "memory/notes.md");
        assert_eq!(snapshot.plan_id, "plan-9");
        assert_eq!(snapshot.files, vec!["notes.md".to_string()]);
        assert_eq!(store.read_file("notes.md").expect("read"), "kept");
        let plan = store.load_plan().expect("load plan");
        assert_eq!(plan.id, "plan-9");
        assert_eq!(plan.steps.len(), 1);
        let tasks = store.load_tasks().expect("load tasks");
        assert_eq!(tasks.len(), 1);
        assert_eq!(
            tasks.get("task-1").map(|task| task.status),
            Some(TaskStatus::Running)
        );
        assert_eq!(store.latest_event_seq(), 1);
        let events = store.events_since(0, 10).expect("events");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].payload["text"], "open the site");
        let next = store
            .append_event(
                EventDraft::new(EventKind::Audit, AgentId::host(), json!({})).expect("draft"),
            )
            .expect("append");
        assert_eq!(next.seq, 2);
    }

    #[test]
    fn path_confinement_rejects_traversal_absolute_and_unsafe_paths() {
        let dir = crate::test_support::TempDir::new("workspace-paths");
        let mut store = open(dir.path(), clock());
        let bad_paths = [
            "",
            "../outside.txt",
            "/etc/passwd",
            "a/../b.txt",
            "a//b.txt",
            "a/",
            "a\\b.txt",
            "C:/temp/x.txt",
            "C:x.txt",
            "con",
            "sub/CON.txt",
            "trailing.",
            "trailing ",
            " leading",
            "bad\u{7}name",
            "a?b",
            "bad*name",
        ];
        for bad in bad_paths {
            let write = store.write_file(bad, "x");
            assert!(write.is_err(), "write should reject {bad:?}");
            assert!(store.read_file(bad).is_err(), "read should reject {bad:?}");
        }
        let too_long = "a".repeat(MAX_COMPONENT_BYTES + 1);
        assert_eq!(
            store
                .write_file(&too_long, "x")
                .err()
                .expect("bounded")
                .code(),
            "bounded"
        );
        let deep = (0..MAX_PATH_SEGMENTS + 1)
            .map(|index| format!("d{index}"))
            .collect::<Vec<_>>()
            .join("/");
        assert!(store.write_file(&deep, "x").is_err());
        let long_path = format!("{}/{}", "a".repeat(64), "b".repeat(64));
        let long_path = format!("{}/{}", long_path, "c".repeat(80));
        assert!(long_path.len() > MAX_RELATIVE_PATH_BYTES);
        assert!(store.write_file(&long_path, "x").is_err());
        assert!(!dir.path().join("outside.txt").exists());
        assert!(store.list_files().expect("list").is_empty());
    }

    #[test]
    fn file_size_bounds_and_utf8_read() {
        let dir = crate::test_support::TempDir::new("workspace-bounds");
        let mut store = open(dir.path(), clock());
        let too_big = "x".repeat(MAX_FILE_BYTES + 1);
        let error = store
            .write_file("big.txt", &too_big)
            .err()
            .expect("bounded");
        assert_eq!(error.code(), "bounded");
        let exact = "x".repeat(MAX_FILE_BYTES);
        store.write_file("exact.txt", &exact).expect("exact limit");
        assert_eq!(
            store.read_file("exact.txt").expect("read").len(),
            MAX_FILE_BYTES
        );
        // Non-UTF-8 files written outside the store are rejected on read.
        fs::write(
            store.root().join(FILES_DIR).join("raw.bin"),
            [0xff, 0xfe, 0x00],
        )
        .expect("raw file");
        let error = store.read_file("raw.bin").err().expect("invalid utf8");
        assert_eq!(error.code(), "invalid");
    }

    #[test]
    fn corrupt_or_missing_json_falls_back_to_defaults() {
        let dir = crate::test_support::TempDir::new("workspace-corrupt");
        let store = open(dir.path(), clock());
        fs::write(store.root().join(WORKSPACE_FILE), b"{ broken json").expect("corrupt");
        fs::write(store.root().join(PLAN_FILE), b"{ broken json").expect("corrupt");
        fs::write(store.root().join(TASKS_FILE), b"[]").expect("corrupt shape");
        let reopened = open(dir.path(), clock());
        let snapshot = reopened.snapshot().expect("snapshot");
        assert_eq!(snapshot.id.as_str(), "workspace-default");
        assert_eq!(snapshot.title, "Anvi");
        let loaded = reopened.load_plan().expect("plan");
        assert_eq!(loaded.id, "plan-1");
        loaded.validate().expect("fallback plan valid");
        assert!(reopened.load_tasks().expect("tasks").is_empty());
        fs::remove_file(store.root().join(PLAN_FILE)).expect("remove plan");
        assert_eq!(reopened.load_plan().expect("missing plan").id, "plan-1");
    }

    #[test]
    fn metadata_updates_are_bounded_and_sanitized() {
        let dir = crate::test_support::TempDir::new("workspace-meta");
        let mut store = open(dir.path(), clock());
        assert!(store.set_title("   ").is_err());
        let long_title = "t".repeat(MAX_TITLE_BYTES + 100);
        let snapshot = store.set_title(&long_title).expect("title");
        assert_eq!(snapshot.title.len(), MAX_TITLE_BYTES);
        let long_url = format!("https://example.test/{}", "u".repeat(MAX_URL_BYTES + 50));
        let snapshot = store
            .record_browser_visit(&long_url, "tab\ncontrol\u{7}")
            .expect("visit");
        assert_eq!(snapshot.browser.last_url.len(), MAX_URL_BYTES);
        assert!(!snapshot.browser.last_title.contains('\n'));
        assert!(store.record_browser_visit("", "x").is_err());
        assert!(store.bind_browser_session("  ").is_err());
        assert!(store.set_memory_file("../escape.md").is_err());
        let snapshot = store.set_status(WorkspaceStatus::Archived).expect("status");
        assert_eq!(snapshot.status, WorkspaceStatus::Archived);
    }

    #[test]
    fn list_files_is_capped_at_500() {
        let dir = crate::test_support::TempDir::new("workspace-list-cap");
        let store = open(dir.path(), clock());
        let files_dir = store.root().join(FILES_DIR);
        for index in 0..(MAX_LISTED_FILES + 5) {
            fs::write(files_dir.join(format!("f-{index:04}.txt")), "x").expect("write file");
        }
        let listed = store.list_files().expect("list");
        assert_eq!(listed.len(), MAX_LISTED_FILES);
        assert_eq!(listed[0], "f-0000.txt");
        assert_eq!(listed[MAX_LISTED_FILES - 1], "f-0499.txt");
    }

    #[test]
    fn workspaces_are_isolated_directory_trees() {
        let dir = crate::test_support::TempDir::new("workspace-isolated");
        let clock = clock();
        let mut first =
            WorkspaceStore::open_with_clock(dir.path(), "alpha", clock.clone()).expect("open");
        let mut second = WorkspaceStore::open_with_clock(dir.path(), "beta", clock).expect("open");
        first.write_file("only.txt", "alpha").expect("write");
        second.write_file("only.txt", "beta").expect("write");
        assert_eq!(first.read_file("only.txt").expect("read"), "alpha");
        assert_eq!(second.read_file("only.txt").expect("read"), "beta");
        assert_ne!(first.root(), second.root());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_inside_files_are_rejected_and_skipped() {
        use std::os::unix::fs::symlink;

        let dir = crate::test_support::TempDir::new("workspace-symlink");
        let mut store = open(dir.path(), clock());
        let files_dir = store.root().join(FILES_DIR);
        let outside = dir.path().join("outside-secret.txt");
        fs::write(&outside, "outside").expect("outside file");
        symlink(&outside, files_dir.join("link.txt")).expect("symlink");
        symlink(dir.path(), files_dir.join("linkdir")).expect("dir symlink");

        let error = store.read_file("link.txt").err().expect("rejected");
        assert_eq!(error.code(), "rejected");
        let error = store.write_file("link.txt", "new").err().expect("rejected");
        assert_eq!(error.code(), "rejected");
        let error = store
            .write_file("linkdir/new.txt", "new")
            .err()
            .expect("rejected");
        assert_eq!(error.code(), "rejected");
        assert_eq!(fs::read_to_string(&outside).expect("outside"), "outside");
        assert!(!dir.path().join("new.txt").exists());
        assert!(store.list_files().expect("list").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn files_directory_replaced_with_symlink_is_rejected() {
        use std::os::unix::fs::symlink;

        let dir = crate::test_support::TempDir::new("workspace-rootlink");
        let mut store = open(dir.path(), clock());
        let files_dir = store.root().join(FILES_DIR);
        fs::remove_dir(&files_dir).expect("remove files dir");
        let outside = dir.path().join("outside-dir");
        fs::create_dir(&outside).expect("outside dir");
        symlink(&outside, &files_dir).expect("symlink dir");
        let error = store.write_file("x.txt", "x").err().expect("rejected");
        assert_eq!(error.code(), "rejected");
        assert!(store.list_files().is_err());
        assert!(!outside.join("x.txt").exists());
    }

    #[test]
    fn plan_and_task_events_are_appended_through_workspace() {
        let dir = crate::test_support::TempDir::new("workspace-events");
        let mut store = open(dir.path(), clock());
        let plan = Plan::new("plan-1", "Goal", NOW).expect("plan");
        let draft = plan.event_draft(&AgentId::anvi()).expect("draft");
        let event = store.append_event(draft).expect("append");
        assert_eq!(event.kind, EventKind::PlanUpdated);
        assert!(event.task_id.is_none());
        let cursor = event.seq;
        assert!(store.events_since(cursor, 10).expect("empty").is_empty());
    }
}
