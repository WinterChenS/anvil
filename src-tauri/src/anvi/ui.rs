//! Trusted UI bridge for the Anvi page (ANVI-ARCH-06).
//!
//! Two read-mostly Tauri commands expose persisted Anvi state to the trusted
//! main window only (`capabilities/main.json` grants them to the `main`
//! webview, never to the browser pane):
//!
//! * [`anvi_ui_snapshot`] reads a bounded, value-free window of the workspace
//!   store under `<dataDir>/anvi/workspaces/workspace-default` (`workspace.json`,
//!   `plan.json`, `tasks.json`, `events.jsonl`, `audit.jsonl`, `files/`,
//!   `skills/**/SKILL.md`), the bounded subagent metadata (`agents.json`) merged
//!   with the read-only native lifecycle statuses for the Anvi subagent owner
//!   session plus the read-only browser session record. When the
//!   workspace directory was never initialized it returns `initialized: false`
//!   and creates nothing; it never calls the browser broker, never starts or
//!   stops a run and never reads the user's shared `active_tab`.
//! * [`anvi_ui_command`] applies one whitelisted workspace action
//!   (`workspace.list`, `workspace.read`, `workspace.write`, `plan.get`).
//!   `workspace.write` is an explicit trusted-UI user action: it goes through
//!   [`WorkspaceStore::write_file`] path confinement/size checks, appends a
//!   bounded `workspace_change` event (path + bytes only, never the content)
//!   and one `workspace.write` audit entry. Credential submission and approval
//!   decisions deliberately keep their existing `superbot_submit_credential` /
//!   `superbot_command` paths; this bridge offers neither.
//!
//! Every payload is bounded, secret-redacted and control-character free; raw AX
//! text, credential values and model thinking never cross this boundary.

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anvil_agent::clock::unix_ms;
use anvil_agent::events::{AgentEvent, AgentId, EventDraft, EventKind};
use anvil_agent::plan::Plan;
use anvil_agent::policy::{AuditDecision, AuditEntry, AuditLog, RiskClass, WorkspaceAuditLog};
use anvil_agent::redact;
use anvil_agent::workspace::{self, WorkspaceStatus, WorkspaceStore};
use anvil_browser_session::{BrowserBroker, BrowserSessionRecord, SessionState};
use anvil_session::native_lifecycle::{session_run_statuses, NativeRunStatusView};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tauri::{AppHandle, Manager};

use super::{
    activation_status_label, AnviBrowserRuntime, AnviRuntimeHandle, DEFAULT_WORKSPACE_ID,
};
use crate::state::HostState;
use crate::superbot::actions::redact_output;
use crate::superbot::agents::{AgentRecord, AGENTS_FILE, MAX_AGENTS_FILE_BYTES};
use crate::superbot::subagent::ANVI_AGENT_OWNER_SESSION;

/// Maximum workspace events returned by one snapshot page.
pub const ANVI_UI_MAX_EVENTS: usize = 100;
/// Maximum audit entries returned by one snapshot page.
pub const ANVI_UI_MAX_AUDIT: usize = 100;
/// Maximum files listed in one snapshot (`files/` walk bound).
pub const ANVI_UI_MAX_FILES: usize = 200;
/// Maximum workspace skills summarized in one snapshot.
pub const ANVI_UI_MAX_SKILLS: usize = 50;
/// Maximum task records returned in one snapshot.
pub const ANVI_UI_MAX_TASKS: usize = 100;
/// Maximum supervisor-action summaries derived from the event page.
pub const ANVI_UI_MAX_SUPERVISOR_ACTIONS: usize = 50;
/// Default bound for one derived event/action summary.
pub const ANVI_UI_MAX_SUMMARY_BYTES: usize = 512;
/// Bound for one string inside a bounded event payload.
pub const ANVI_UI_MAX_PAYLOAD_STRING_BYTES: usize = 512;
/// Bound for a serialized event payload returned to the UI.
pub const ANVI_UI_MAX_PAYLOAD_BYTES: usize = 2048;
/// Bound for a plan goal in the snapshot.
pub const ANVI_UI_MAX_PLAN_GOAL_BYTES: usize = 1024;
/// Bound for one plan step note in the snapshot.
pub const ANVI_UI_MAX_STEP_NOTE_BYTES: usize = 256;
/// Hard bound for one serialized snapshot response.
pub const ANVI_UI_MAX_RESPONSE_BYTES: usize = 64 * 1024;
/// Maximum UTF-8 bytes accepted by `workspace.write` (trusted UI editor).
pub const ANVI_UI_MAX_WRITE_BYTES: usize = 32 * 1024;
/// Maximum UTF-8 bytes returned by `workspace.read` (bounded preview).
pub const ANVI_UI_MAX_READ_BYTES: usize = 32 * 1024;
/// Maximum bytes read from `audit.jsonl` (newest tail only).
pub const ANVI_UI_MAX_AUDIT_LOG_BYTES: usize = 1024 * 1024;
/// Maximum parsed audit entries scanned from the bounded tail.
pub const ANVI_UI_MAX_AUDIT_ENTRIES: usize = 500;
/// Maximum bytes read from one `SKILL.md` for its safe summary.
pub const ANVI_UI_MAX_SKILL_FILE_BYTES: usize = 8 * 1024;
/// Maximum directory depth walked for workspace skills.
pub const ANVI_UI_MAX_SKILL_DEPTH: usize = 3;
/// Maximum subagent process rows returned by one snapshot (newest kept).
pub const ANVI_UI_MAX_SUBAGENTS: usize = 16;
/// Maximum recent tool names kept per subagent progress row.
pub const ANVI_UI_MAX_SUBAGENT_RECENT_TOOLS: usize = 8;
/// Bound for one subagent goal summary.
pub const ANVI_UI_MAX_SUBAGENT_GOAL_BYTES: usize = 256;
/// Bound for one subagent result summary.
pub const ANVI_UI_MAX_SUBAGENT_RESULT_BYTES: usize = 600;
/// Bound for one subagent error text.
pub const ANVI_UI_MAX_SUBAGENT_ERROR_BYTES: usize = 400;
/// Bound for one subagent tool name.
pub const ANVI_UI_MAX_SUBAGENT_TOOL_BYTES: usize = 64;
/// Bound for one subagent model id.
pub const ANVI_UI_MAX_SUBAGENT_MODEL_BYTES: usize = 128;

/// Snapshot cursor request parsed from the optional command argument.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SnapshotRequest {
    /// Return events with `seq > afterEventSeq` (oldest first); `None` returns
    /// the newest bounded window.
    pub after_event_seq: Option<u64>,
    /// Return audit entries with `seq > afterAuditSeq`; `None` returns the
    /// newest bounded window.
    pub after_audit_seq: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiSnapshot {
    generated_at: u64,
    initialized: bool,
    workspace_error: Option<String>,
    latest_event_seq: u64,
    latest_audit_seq: usize,
    events: Vec<UiEvent>,
    audit: Vec<UiAuditEntry>,
    audit_skipped: usize,
    browser: Option<BrowserUiState>,
    tasks: Vec<UiTask>,
    subagents: Vec<UiSubagent>,
    files: Vec<UiFile>,
    supervisor_actions: Vec<UiSupervisorAction>,
    truncated: bool,
    has_more: bool,
    workspace: Option<UiWorkspace>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiWorkspace {
    id: String,
    title: String,
    status: String,
    memory_file: String,
    updated_at: u64,
    plan: UiPlan,
    plan_progress: UiPlanProgress,
    skills: Vec<UiSkill>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiPlan {
    id: String,
    goal: String,
    status: String,
    steps: Vec<UiPlanStep>,
    created_at: u64,
    updated_at: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiPlanStep {
    id: String,
    title: String,
    status: String,
    note: String,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiPlanProgress {
    total: usize,
    done: usize,
    doing: usize,
    todo: usize,
    blocked: usize,
    skipped: usize,
    percent: u8,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiSkill {
    path: String,
    name: String,
    description: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiEvent {
    seq: u64,
    kind: String,
    agent: String,
    at: u64,
    task_id: Option<String>,
    session_id: Option<String>,
    summary: String,
    payload: Value,
    untrusted: bool,
    redacted: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiAuditEntry {
    seq: usize,
    id: String,
    at: u64,
    agent: String,
    task_id: Option<String>,
    tool: String,
    risk: String,
    decision: String,
    grant_id: Option<String>,
    args_summary: String,
    result_summary: String,
    untrusted_context: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiTask {
    id: String,
    status: String,
    title: String,
    detail: String,
    agent: Option<String>,
    updated_at: u64,
}

/// One bounded subagent process row: the persisted `agents.json` record merged
/// by `runId` with the live native lifecycle status for owner `superbot:anvi`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiSubagent {
    agent_id: String,
    role: String,
    native_role: String,
    goal_summary: String,
    state: String,
    run_id: Option<String>,
    created_at: u64,
    updated_at: u64,
    result_summary: Option<String>,
    error: Option<String>,
    /// Native lifecycle state observed for the same `runId`; `None` when the
    /// native status was unavailable or no binding exists yet.
    native_state: Option<String>,
    /// Effective/resolved/requested model id for the same `runId`, when known.
    model: Option<String>,
    progress: Option<UiSubagentProgress>,
    /// True when this row was merged with a real native lifecycle status.
    native_observed: bool,
}

/// Bounded live child progress read from the native model evidence
/// (`modelEvidence.children[].progress`); never prompt, output or thinking text.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiSubagentProgress {
    tool_count: Option<u64>,
    turn_count: Option<u64>,
    current_tool: Option<String>,
    activity_state: Option<String>,
    recent_tools: Vec<String>,
    observed_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiFile {
    path: String,
    bytes: u64,
    updated_at: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiSupervisorAction {
    seq: u64,
    kind: String,
    summary: String,
}

/// Read-only browser/session state shown by the trusted UI. It mirrors the
/// persisted [`BrowserSessionRecord`] plus the machine activation summary; no
/// page text beyond the bounded URL/title and no credential state value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserUiState {
    pub session_id: String,
    pub tab_id: Option<String>,
    pub profile: Option<String>,
    pub url: String,
    pub title: String,
    pub state: String,
    pub activation_status: Option<String>,
    pub auth_state: Option<String>,
    pub updated_at: u64,
}

/// Read the snapshot. An ordinary command: read-only, no workspace or session
/// side effects.
#[tauri::command]
pub async fn anvi_ui_snapshot(app: AppHandle, request: Option<Value>) -> Result<Value, String> {
    let data_dir = workspace_data_dir(&app)?;
    let request = parse_snapshot_request(request.as_ref())?;
    let browser = app
        .try_state::<AnviRuntimeHandle>()
        .as_deref()
        .and_then(|handle| browser_ui_state(handle.runtime().as_ref()));
    Ok(build_ui_snapshot(&data_dir, browser, &request))
}

/// Apply one whitelisted trusted-UI workspace action. Only the main window is
/// granted the permission; nothing is started or run on its behalf.
#[tauri::command]
pub async fn anvi_ui_command(app: AppHandle, request: Value) -> Result<Value, String> {
    let data_dir = workspace_data_dir(&app)?;
    apply_ui_command(&data_dir, &request)
}

fn workspace_data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let state = app
        .try_state::<HostState>()
        .ok_or_else(|| "anvi ui: host state is not available".to_string())?;
    Ok(state.config.data_dir.clone())
}

/// Validate the optional snapshot cursor argument. Unknown fields are
/// rejected so the wire contract stays explicit.
pub fn parse_snapshot_request(request: Option<&Value>) -> Result<SnapshotRequest, String> {
    let Some(value) = request else {
        return Ok(SnapshotRequest::default());
    };
    if value.is_null() {
        return Ok(SnapshotRequest::default());
    }
    let object = value
        .as_object()
        .ok_or_else(|| "anvi ui snapshot: request must be an object".to_string())?;
    let mut parsed = SnapshotRequest::default();
    for (key, item) in object {
        match key.as_str() {
            "afterEventSeq" => {
                parsed.after_event_seq = Some(non_negative_u64(item).ok_or_else(|| {
                    "anvi ui snapshot: afterEventSeq must be a non-negative integer".to_string()
                })?);
            }
            "afterAuditSeq" => {
                parsed.after_audit_seq = Some(non_negative_u64(item).ok_or_else(|| {
                    "anvi ui snapshot: afterAuditSeq must be a non-negative integer".to_string()
                })?);
            }
            _ => return Err("anvi ui snapshot: unexpected request field".to_string()),
        }
    }
    Ok(parsed)
}

fn non_negative_u64(value: &Value) -> Option<u64> {
    let number = value.as_u64()?;
    Some(number)
}

/// Root `<dataDir>/anvi/workspaces/workspace-default` when it was already
/// initialized as a real (non-symlink) directory holding `workspace.json`.
/// `None` means the snapshot must not open or create the workspace.
fn prepared_workspace_root(data_dir: &Path) -> Option<PathBuf> {
    if data_dir.as_os_str().is_empty() {
        return None;
    }
    let anvi = data_dir.join("anvi");
    let workspaces = anvi.join("workspaces");
    let root = workspaces.join(DEFAULT_WORKSPACE_ID);
    for dir in [&anvi, &workspaces, &root] {
        let meta = fs::symlink_metadata(dir).ok()?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return None;
        }
    }
    let marker = fs::symlink_metadata(root.join(workspace::WORKSPACE_FILE)).ok()?;
    if marker.file_type().is_symlink() || !marker.is_file() {
        return None;
    }
    Some(root)
}

/// Read-only browser state for the default owned session. `None` when the
/// runtime is absent or no session record exists yet; never creates a session
/// and never touches the broker.
pub fn browser_ui_state<B: BrowserBroker + Send + 'static>(
    runtime: &AnviBrowserRuntime<B>,
) -> Option<BrowserUiState> {
    let session = runtime.default_session();
    let record = runtime.session_record(&session).ok()?;
    let activation = runtime.activation_status(&session).ok().flatten();
    Some(browser_state_from_record(&record, activation.map(|summary| summary.status)))
}

fn browser_state_from_record(
    record: &BrowserSessionRecord,
    activation: Option<anvil_browser_session::ActivationStatus>,
) -> BrowserUiState {
    BrowserUiState {
        session_id: clip_inline(record.id.as_str(), 128),
        tab_id: record.tab.as_ref().map(|tab| clip_inline(&tab.tab_id, 128)),
        profile: record.tab.as_ref().map(|tab| clip_inline(&tab.profile, 128)),
        url: clip_inline(&record.last_url, 512),
        title: clip_inline(&record.last_title, 256),
        state: match record.state {
            SessionState::Active => "active".to_string(),
            SessionState::Closed => "closed".to_string(),
        },
        activation_status: activation.map(|status| activation_status_label(status).to_string()),
        auth_state: record.last_observation.as_ref().map(|observation| {
            match observation.auth_state {
                anvil_browser_session::PageAuthState::None => "none",
                anvil_browser_session::PageAuthState::LoginDetected => "login_detected",
                anvil_browser_session::PageAuthState::VerificationRequired => {
                    "verification_required"
                }
            }
            .to_string()
        }),
        updated_at: record.updated_at,
    }
}

/// Build the bounded, value-free snapshot JSON. Pure over the data directory
/// and an optional read-only browser state; safe to call in tests.
pub fn build_ui_snapshot(
    data_dir: &Path,
    browser: Option<BrowserUiState>,
    request: &SnapshotRequest,
) -> Value {
    let generated_at = unix_ms();
    let mut truncated = false;
    let mut has_more = false;
    let mut snapshot = UiSnapshot {
        generated_at,
        initialized: false,
        workspace_error: None,
        latest_event_seq: 0,
        latest_audit_seq: 0,
        events: Vec::new(),
        audit: Vec::new(),
        audit_skipped: 0,
        browser,
        tasks: Vec::new(),
        subagents: Vec::new(),
        files: Vec::new(),
        supervisor_actions: Vec::new(),
        truncated: false,
        has_more: false,
        workspace: None,
    };

    if prepared_workspace_root(data_dir).is_some() {
        match WorkspaceStore::open(data_dir, DEFAULT_WORKSPACE_ID) {
            Ok(store) => {
                snapshot.initialized = true;
                populate_from_store(&store, request, &mut snapshot, &mut truncated, &mut has_more);
                populate_subagents(data_dir, &store, &mut snapshot, &mut truncated);
            }
            Err(error) => {
                snapshot.workspace_error = Some(error.code().to_string());
            }
        }
    }

    snapshot.truncated = truncated;
    snapshot.has_more = has_more;
    fit_response(snapshot)
}

fn populate_from_store(
    store: &WorkspaceStore,
    request: &SnapshotRequest,
    snapshot: &mut UiSnapshot,
    truncated: &mut bool,
    has_more: &mut bool,
) {
    let metadata = match store.snapshot() {
        Ok(metadata) => metadata,
        Err(error) => {
            snapshot.workspace_error = Some(error.code().to_string());
            return;
        }
    };

    // Events: newest bounded window when no cursor is given, otherwise the
    // oldest-first page after the cursor. `latestEventSeq` is always the real
    // log head so the UI can poll from it.
    snapshot.latest_event_seq = store.latest_event_seq();
    let raw_events: Vec<AgentEvent> = match request.after_event_seq {
        None => store
            .event_log()
            .recent(ANVI_UI_MAX_EVENTS + 1)
            .unwrap_or_default(),
        Some(cursor) => store
            .events_since(cursor, ANVI_UI_MAX_EVENTS + 1)
            .unwrap_or_default(),
    };
    let overflow = raw_events.len() > ANVI_UI_MAX_EVENTS;
    let events: &[AgentEvent] = if request.after_event_seq.is_none() && overflow {
        // `recent` keeps the newest N; drop the oldest of the over-fetched page.
        &raw_events[raw_events.len() - ANVI_UI_MAX_EVENTS..]
    } else if overflow {
        &raw_events[..ANVI_UI_MAX_EVENTS]
    } else {
        &raw_events
    };
    if overflow {
        *has_more = true;
    }
    for event in events {
        if let Some(action) = supervisor_action_of(event) {
            snapshot.supervisor_actions.push(action);
        }
        snapshot.events.push(map_event(event, truncated));
    }
    if snapshot.supervisor_actions.len() > ANVI_UI_MAX_SUPERVISOR_ACTIONS {
        let drop = snapshot.supervisor_actions.len() - ANVI_UI_MAX_SUPERVISOR_ACTIONS;
        snapshot.supervisor_actions.drain(..drop);
        *truncated = true;
    }

    // Audit: parse the bounded tail of `audit.jsonl` ourselves so corrupt lines
    // are counted and never echoed.
    let scan = scan_audit_log(&store.audit_log_path());
    snapshot.latest_audit_seq = scan.total;
    snapshot.audit_skipped = scan.skipped_lines;
    let mut matching: Vec<(usize, &AuditEntry)> = scan
        .entries
        .iter()
        .filter(|(seq, _)| request.after_audit_seq.is_none_or(|cursor| *seq as u64 > cursor))
        .map(|(seq, entry)| (*seq, entry))
        .collect();
    if matching.len() > ANVI_UI_MAX_AUDIT {
        *has_more = true;
        let keep_from = if request.after_audit_seq.is_none() {
            matching.len() - ANVI_UI_MAX_AUDIT
        } else {
            0
        };
        matching = matching[keep_from..keep_from + ANVI_UI_MAX_AUDIT].to_vec();
    }
    for (seq, entry) in matching {
        snapshot.audit.push(map_audit(seq, entry, truncated));
    }

    // Plan + progress.
    let plan = store
        .load_plan()
        .unwrap_or_else(|_| Plan::fallback(&metadata.plan_id, snapshot.generated_at));
    let progress = plan.progress();
    let plan_ui = map_plan(&plan, truncated);
    let plan_progress = UiPlanProgress {
        total: progress.total,
        done: progress.done,
        doing: progress.doing,
        todo: progress.todo,
        blocked: progress.blocked,
        skipped: progress.skipped,
        percent: progress.percent,
    };

    // Task board.
    let tasks = store.load_tasks().unwrap_or_default();
    for task in tasks.list().iter().take(ANVI_UI_MAX_TASKS) {
        let title = clip_inline(&task.title, 256);
        let detail = clip_text(&task.detail, 512);
        if title.len() < task.title.len() || detail.len() < task.detail.len() {
            *truncated = true;
        }
        snapshot.tasks.push(UiTask {
            id: clip_inline(&task.id, 128),
            status: task.status.as_str().to_string(),
            title,
            detail,
            agent: task.agent.as_ref().map(|agent| clip_inline(agent.as_str(), 64)),
            updated_at: task.updated_at,
        });
    }
    if tasks.len() > ANVI_UI_MAX_TASKS {
        *truncated = true;
    }

    // Files (relative paths + size/mtime only).
    snapshot.files = list_ui_files(store, truncated);

    // Skills (safe SKILL.md summaries only).
    let skills = scan_skills(store.root(), truncated);

    snapshot.workspace = Some(UiWorkspace {
        id: metadata.id.as_str().to_string(),
        title: clip_inline(&metadata.title, 256),
        status: match metadata.status {
            WorkspaceStatus::Active => "active".to_string(),
            WorkspaceStatus::Archived => "archived".to_string(),
        },
        memory_file: clip_inline(&metadata.memory_file, 200),
        updated_at: metadata.updated_at,
        plan: plan_ui,
        plan_progress,
        skills,
    });
}

/// Additive subagent process rows: persisted `agents.json` records (newest
/// [`ANVI_UI_MAX_SUBAGENTS`]) merged by `runId` with the live native lifecycle
/// statuses owned by `superbot:anvi`. A native read failure (missing/corrupt
/// policy, legacy switch, platform gate) degrades to the persisted records
/// with no native progress instead of failing the snapshot.
fn populate_subagents(
    data_dir: &Path,
    store: &WorkspaceStore,
    snapshot: &mut UiSnapshot,
    truncated: &mut bool,
) {
    let records = read_agent_records(store.root());
    if records.is_empty() {
        return;
    }
    let statuses = session_run_statuses(data_dir, ANVI_AGENT_OWNER_SESSION).unwrap_or_default();
    let start = records.len().saturating_sub(ANVI_UI_MAX_SUBAGENTS);
    if start > 0 {
        *truncated = true;
    }
    for record in records.iter().skip(start) {
        let status = record
            .run_id
            .as_deref()
            .and_then(|run_id| statuses.iter().find(|status| status.run_id == run_id));
        snapshot
            .subagents
            .push(map_subagent(record, status, truncated));
    }
}

#[derive(Deserialize)]
struct StoredAgentRecords {
    #[serde(default)]
    agents: Vec<AgentRecord>,
}

/// Read the bounded `agents.json` metadata file at the workspace root. A
/// missing, symlinked or malformed file yields no rows.
fn read_agent_records(root: &Path) -> Vec<AgentRecord> {
    let path = root.join(AGENTS_FILE);
    let Ok(text) = read_file_head(&path, MAX_AGENTS_FILE_BYTES) else {
        return Vec::new();
    };
    match serde_json::from_str::<StoredAgentRecords>(&text) {
        Ok(stored) => stored.agents,
        Err(_) => Vec::new(),
    }
}

fn map_subagent(
    record: &AgentRecord,
    status: Option<&NativeRunStatusView>,
    truncated: &mut bool,
) -> UiSubagent {
    let (native_state, model, progress) = match status {
        Some(status) => (
            Some(clip_inline(status.state.as_str(), 32)),
            subagent_model(status)
                .map(|model| clip_inline(&model, ANVI_UI_MAX_SUBAGENT_MODEL_BYTES)),
            subagent_progress(status),
        ),
        None => (None, None, None),
    };
    UiSubagent {
        agent_id: clip_inline(&record.agent_id, 128),
        role: clip_inline(&record.role, 32),
        native_role: clip_inline(&record.native_role, 32),
        goal_summary: clip_subagent_inline(
            &record.goal_summary,
            ANVI_UI_MAX_SUBAGENT_GOAL_BYTES,
            truncated,
        ),
        state: clip_inline(&record.state, 32),
        run_id: record.run_id.as_deref().map(|id| clip_inline(id, 128)),
        created_at: record.created_at,
        updated_at: record.updated_at,
        result_summary: record.result_summary.as_deref().map(|text| {
            clip_subagent_text(text, ANVI_UI_MAX_SUBAGENT_RESULT_BYTES, truncated)
        }),
        error: record
            .error
            .as_deref()
            .map(|text| clip_subagent_inline(text, ANVI_UI_MAX_SUBAGENT_ERROR_BYTES, truncated)),
        native_state,
        model,
        progress,
        native_observed: status.is_some(),
    }
}

/// Best available model identity for a native run: reported effective model,
/// then resolved model, then the requested model id; never invented.
fn subagent_model(status: &NativeRunStatusView) -> Option<String> {
    if let Some(evidence) = status.model_evidence.as_ref() {
        for model in [
            evidence.effective_model.as_ref(),
            evidence.resolved_model.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            let id = model.full_id();
            if !id.trim().is_empty() {
                return Some(id);
            }
        }
    }
    status
        .requested
        .model
        .clone()
        .filter(|model| !model.trim().is_empty())
}

fn subagent_progress(status: &NativeRunStatusView) -> Option<UiSubagentProgress> {
    let progress = status
        .model_evidence
        .as_ref()?
        .children
        .iter()
        .find_map(|child| child.progress.as_ref())
        .filter(|progress| !progress.is_empty())?;
    let start = progress
        .recent_tools
        .len()
        .saturating_sub(ANVI_UI_MAX_SUBAGENT_RECENT_TOOLS);
    Some(UiSubagentProgress {
        tool_count: progress.tool_count,
        turn_count: progress.turn_count,
        current_tool: progress.current_tool.as_deref().map(|tool| {
            clip_subagent_label(tool, ANVI_UI_MAX_SUBAGENT_TOOL_BYTES)
        }),
        activity_state: progress
            .activity_state
            .as_deref()
            .map(|state| clip_inline(state, 32)),
        recent_tools: progress.recent_tools[start..]
            .iter()
            .map(|tool| clip_subagent_label(tool, ANVI_UI_MAX_SUBAGENT_TOOL_BYTES))
            .collect(),
        observed_at: progress.observed_at_ms,
    })
}

/// Redact secret-like tokens from subagent text before it enters the snapshot;
/// `agents.json` is normally already host-redacted, this is defense in depth.
fn redact_subagent_text(text: &str) -> String {
    redact_output(text, usize::MAX)
}

fn clip_subagent_inline(text: &str, max_bytes: usize, truncated: &mut bool) -> String {
    let cleaned = redact::sanitize_inline(&redact_subagent_text(text), usize::MAX);
    if cleaned.len() > max_bytes {
        *truncated = true;
    }
    redact::truncate_with_ellipsis(&cleaned, max_bytes)
}

fn clip_subagent_text(text: &str, max_bytes: usize, truncated: &mut bool) -> String {
    let cleaned = redact::sanitize_text(&redact_subagent_text(text), usize::MAX);
    if cleaned.len() > max_bytes {
        *truncated = true;
    }
    redact::truncate_with_ellipsis(&cleaned, max_bytes)
}

fn clip_subagent_label(text: &str, max_bytes: usize) -> String {
    clip_inline(&redact_subagent_text(text), max_bytes)
}

fn map_event(event: &AgentEvent, truncated: &mut bool) -> UiEvent {
    let (payload, clipped) = bound_payload(&event.payload);
    if clipped {
        *truncated = true;
    }
    UiEvent {
        seq: event.seq,
        kind: event.kind.as_str().to_string(),
        agent: clip_inline(event.agent.as_str(), 64),
        at: event.at,
        task_id: event.task_id.as_deref().map(|id| clip_inline(id, 128)),
        session_id: event.session_id.as_deref().map(|id| clip_inline(id, 128)),
        summary: derive_summary(&payload),
        payload,
        untrusted: event.untrusted,
        redacted: true,
    }
}

fn map_audit(seq: usize, entry: &AuditEntry, truncated: &mut bool) -> UiAuditEntry {
    let args = clip_inline(&entry.args_summary, ANVI_UI_MAX_SUMMARY_BYTES);
    let result = clip_inline(&entry.result_summary, ANVI_UI_MAX_SUMMARY_BYTES);
    if args.len() < entry.args_summary.len() || result.len() < entry.result_summary.len() {
        *truncated = true;
    }
    UiAuditEntry {
        seq,
        id: clip_inline(&entry.id, 128),
        at: entry.at,
        agent: clip_inline(entry.agent.as_str(), 64),
        task_id: entry.task_id.as_deref().map(|id| clip_inline(id, 128)),
        tool: clip_inline(&entry.tool, 128),
        risk: entry.risk.as_str().to_string(),
        decision: entry.decision.as_str().to_string(),
        grant_id: entry.grant_id.as_deref().map(|id| clip_inline(id, 128)),
        args_summary: args,
        result_summary: result,
        untrusted_context: entry.untrusted_context,
    }
}

fn map_plan(plan: &Plan, truncated: &mut bool) -> UiPlan {
    let goal = clip_text(&plan.goal, ANVI_UI_MAX_PLAN_GOAL_BYTES);
    if goal.len() < plan.goal.len() {
        *truncated = true;
    }
    let mut steps = Vec::new();
    for step in &plan.steps {
        let title = clip_inline(&step.title, 256);
        let note = clip_inline(&step.note, ANVI_UI_MAX_STEP_NOTE_BYTES);
        if title.len() < step.title.len() || note.len() < step.note.len() {
            *truncated = true;
        }
        steps.push(UiPlanStep {
            id: clip_inline(&step.id, 64),
            title,
            status: step.status.as_str().to_string(),
            note,
        });
    }
    UiPlan {
        id: clip_inline(&plan.id, 64),
        goal,
        status: plan.status.as_str().to_string(),
        steps,
        created_at: plan.created_at,
        updated_at: plan.updated_at,
    }
}

fn supervisor_action_of(event: &AgentEvent) -> Option<UiSupervisorAction> {
    let payload = &event.payload;
    if payload.get("source").and_then(Value::as_str) != Some("supervisor_action") {
        return None;
    }
    let kind = payload
        .get("action")
        .and_then(Value::as_str)
        .map(|action| clip_inline(action, 64))
        .filter(|action| !action.is_empty())
        .unwrap_or_else(|| "supervisor_action".to_string());
    let summary = derive_summary(payload);
    Some(UiSupervisorAction {
        seq: event.seq,
        summary: if summary.is_empty() {
            kind.clone()
        } else {
            summary
        },
        kind,
    })
}

/// Derive one display summary from the event payload body. Mirrored operator
/// events wrap their body under `payload`; other events carry it at the top
/// level. Only plain text leaves this function; nothing is interpreted as HTML.
fn derive_summary(payload: &Value) -> String {
    const SUMMARY_KEYS: &[&str] = &[
        "summary",
        "textSummary",
        "detail",
        "question",
        "reason",
        "message",
        "origin",
        "displaySite",
        "title",
        "text",
        "goal",
        "path",
        "action",
        "command",
        "notice",
        "tool",
        "step",
        "url",
        "kind",
    ];
    let body = payload
        .get("payload")
        .filter(|value| value.is_object())
        .unwrap_or(payload);
    for key in SUMMARY_KEYS {
        if let Some(text) = body.get(*key).and_then(Value::as_str) {
            let clipped = clip_inline(text, ANVI_UI_MAX_SUMMARY_BYTES);
            if !clipped.is_empty() {
                return clipped;
            }
        }
    }
    String::new()
}

fn clip_inline(text: &str, max_bytes: usize) -> String {
    redact::truncate_with_ellipsis(&redact::sanitize_inline(text, usize::MAX), max_bytes)
}

fn clip_text(text: &str, max_bytes: usize) -> String {
    redact::truncate_with_ellipsis(&redact::sanitize_text(text, usize::MAX), max_bytes)
}

/// Deep-redact and bound one event payload: secret-like keys become
/// `"[redacted]"`, thinking keys `"[omitted]"`, strings are clipped, arrays and
/// objects are capped, and a payload that still serializes past the budget is
/// replaced with a bounded plain-text preview.
fn bound_payload(value: &Value) -> (Value, bool) {
    let redacted = redact::redact_value(value);
    let mut truncated = false;
    let bounded = bound_value_at(&redacted, 0, &mut truncated);
    let encoded = serde_json::to_string(&bounded).unwrap_or_default();
    if encoded.len() > ANVI_UI_MAX_PAYLOAD_BYTES {
        let budget = ANVI_UI_MAX_PAYLOAD_BYTES.saturating_sub(64);
        return (
            json!({
                "truncated": true,
                "preview": clip_text(&encoded, budget),
            }),
            true,
        );
    }
    (bounded, truncated)
}

fn bound_value_at(value: &Value, depth: usize, truncated: &mut bool) -> Value {
    const MAX_DEPTH: usize = 3;
    const MAX_ARRAY: usize = 12;
    const MAX_KEYS: usize = 24;
    if depth > MAX_DEPTH {
        *truncated = true;
        return Value::String("[truncated]".to_string());
    }
    match value {
        Value::String(text) => {
            if text.len() > ANVI_UI_MAX_PAYLOAD_STRING_BYTES {
                *truncated = true;
            }
            Value::String(redact::truncate_with_ellipsis(
                &redact::sanitize_text(text, usize::MAX),
                ANVI_UI_MAX_PAYLOAD_STRING_BYTES,
            ))
        }
        Value::Array(items) => {
            if items.len() > MAX_ARRAY {
                *truncated = true;
            }
            Value::Array(
                items
                    .iter()
                    .take(MAX_ARRAY)
                    .map(|item| bound_value_at(item, depth + 1, truncated))
                    .collect(),
            )
        }
        Value::Object(map) => {
            let mut out = Map::new();
            for (index, (key, item)) in map.iter().enumerate() {
                if index >= MAX_KEYS {
                    *truncated = true;
                    break;
                }
                out.insert(
                    clip_inline(key, 64),
                    bound_value_at(item, depth + 1, truncated),
                );
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn list_ui_files(store: &WorkspaceStore, truncated: &mut bool) -> Vec<UiFile> {
    let paths = match store.list_files() {
        Ok(paths) => paths,
        Err(_) => return Vec::new(),
    };
    let files_root = store.root().join(workspace::FILES_DIR);
    let mut out = Vec::new();
    for path in paths {
        if out.len() >= ANVI_UI_MAX_FILES {
            *truncated = true;
            break;
        }
        let Ok(normalized) = workspace::normalize_relative_path(&path) else {
            continue;
        };
        let target = files_root.join(&normalized);
        let Ok(meta) = fs::symlink_metadata(&target) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let updated_at = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0);
        out.push(UiFile {
            path: normalized,
            bytes: meta.len(),
            updated_at,
        });
    }
    out
}

fn scan_skills(root: &Path, truncated: &mut bool) -> Vec<UiSkill> {
    let skills_root = root.join("skills");
    let Ok(meta) = fs::symlink_metadata(&skills_root) else {
        return Vec::new();
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Vec::new();
    }
    let mut out = Vec::new();
    walk_skills(&skills_root, "", 0, &mut out, truncated);
    out
}

fn walk_skills(
    dir: &Path,
    prefix: &str,
    depth: usize,
    out: &mut Vec<UiSkill>,
    truncated: &mut bool,
) {
    if depth > ANVI_UI_MAX_SKILL_DEPTH || out.len() >= ANVI_UI_MAX_SKILLS {
        if out.len() >= ANVI_UI_MAX_SKILLS {
            *truncated = true;
        }
        return;
    }
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<(String, PathBuf, bool)> = Vec::new();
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
        if name.is_empty() || name.starts_with('.') {
            continue;
        }
        entries.push((name, entry.path(), file_type.is_dir()));
    }
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    for (name, path, is_dir) in entries {
        if out.len() >= ANVI_UI_MAX_SKILLS {
            *truncated = true;
            break;
        }
        let relative = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if is_dir {
            walk_skills(&path, &relative, depth + 1, out, truncated);
            continue;
        }
        if name != "SKILL.md" {
            continue;
        }
        let Ok(text) = read_file_head(&path, ANVI_UI_MAX_SKILL_FILE_BYTES) else {
            continue;
        };
        let (skill_name, description) = parse_skill_summary(&text, &relative);
        let workspace_path = if prefix.is_empty() {
            "skills/SKILL.md".to_string()
        } else {
            format!("skills/{prefix}/SKILL.md")
        };
        out.push(UiSkill {
            path: clip_inline(&workspace_path, 200),
            name: skill_name,
            description,
        });
    }
}

fn read_file_head(path: &Path, max_bytes: usize) -> Result<String, std::io::Error> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a readable file",
        ));
    }
    let file = fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(max_bytes as u64).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Extract only a safe title + one-line description from a `SKILL.md`. Script
/// bodies and arbitrary content never leave this function.
fn parse_skill_summary(text: &str, relative: &str) -> (String, String) {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let mut name = String::new();
    let mut description = String::new();
    let mut index = 0usize;
    if lines.first() == Some(&"---") {
        index = 1;
        while index < lines.len() && lines[index] != "---" {
            let line = lines[index];
            if let Some(value) = line.strip_prefix("name:") {
                if name.is_empty() {
                    name = clip_inline(value.trim().trim_matches('"'), 120);
                }
            } else if let Some(value) = line.strip_prefix("description:") {
                if description.is_empty() {
                    description = clip_inline(value.trim().trim_matches('"'), 240);
                }
            }
            index += 1;
        }
        if index < lines.len() {
            index += 1;
        }
    }
    for line in lines.iter().skip(index) {
        if line.is_empty() || line.starts_with("```") || line.starts_with("<!--") {
            continue;
        }
        if let Some(heading) = line.strip_prefix("# ") {
            if name.is_empty() {
                name = clip_inline(heading.trim(), 120);
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if description.is_empty() {
            description = clip_inline(line, 240);
        }
        if !name.is_empty() && !description.is_empty() {
            break;
        }
    }
    if name.is_empty() {
        let fallback = relative.rsplit('/').next().unwrap_or("skill");
        name = clip_inline(fallback, 120);
    }
    (name, description)
}

struct AuditScan {
    entries: Vec<(usize, AuditEntry)>,
    total: usize,
    skipped_lines: usize,
}

fn scan_audit_log(path: &Path) -> AuditScan {
    let empty = AuditScan {
        entries: Vec::new(),
        total: 0,
        skipped_lines: 0,
    };
    let Ok(meta) = fs::symlink_metadata(path) else {
        return empty;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return empty;
    }
    let Some(bytes) = read_tail_bounded(path, ANVI_UI_MAX_AUDIT_LOG_BYTES) else {
        return empty;
    };
    let text = String::from_utf8_lossy(&bytes);
    let mut parsed: Vec<AuditEntry> = Vec::new();
    let mut skipped_lines = 0usize;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<AuditEntry>(trimmed) {
            Ok(entry) => parsed.push(entry),
            Err(_) => skipped_lines += 1,
        }
    }
    let total = parsed.len();
    let keep_from = total.saturating_sub(ANVI_UI_MAX_AUDIT_ENTRIES);
    let entries = parsed
        .into_iter()
        .enumerate()
        .skip(keep_from)
        .map(|(index, entry)| (index + 1, entry))
        .collect();
    AuditScan {
        entries,
        total,
        skipped_lines,
    }
}

fn read_tail_bounded(path: &Path, max_bytes: usize) -> Option<Vec<u8>> {
    let mut file = fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    let budget = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    let mut bytes = Vec::new();
    if length <= budget {
        file.read_to_end(&mut bytes).ok()?;
        return Some(bytes);
    }
    file.seek(SeekFrom::Start(length - budget)).ok()?;
    file.read_to_end(&mut bytes).ok()?;
    match bytes.iter().position(|byte| *byte == b'\n') {
        Some(position) => {
            bytes.drain(..=position);
            Some(bytes)
        }
        None => Some(Vec::new()),
    }
}

/// Shrink a snapshot until it fits [`ANVI_UI_MAX_RESPONSE_BYTES`]: oldest
/// events first, then audit, supervisor actions, tasks, files, skills and plan
/// steps. Every shrink marks the snapshot truncated and keeps `hasMore` true.
fn fit_response(mut snapshot: UiSnapshot) -> Value {
    loop {
        let value = match serde_json::to_value(&snapshot) {
            Ok(value) => value,
            Err(_) => return Value::Null,
        };
        let encoded_len = serde_json::to_string(&value)
            .map(|encoded| encoded.len())
            .unwrap_or(usize::MAX);
        if encoded_len <= ANVI_UI_MAX_RESPONSE_BYTES {
            return value;
        }
        snapshot.truncated = true;
        if snapshot.events.len() > 1 {
            let drop = (snapshot.events.len() / 2).max(1);
            snapshot.events.drain(..drop);
            snapshot.has_more = true;
        } else if !snapshot.events.is_empty() {
            snapshot.events.clear();
            snapshot.has_more = true;
        } else if snapshot.audit.len() > 1 {
            let drop = (snapshot.audit.len() / 2).max(1);
            snapshot.audit.drain(..drop);
            snapshot.has_more = true;
        } else if !snapshot.audit.is_empty() {
            snapshot.audit.clear();
            snapshot.has_more = true;
        } else if !snapshot.supervisor_actions.is_empty() {
            snapshot.supervisor_actions.clear();
        } else if snapshot.tasks.len() > 1 {
            let drop = (snapshot.tasks.len() / 2).max(1);
            snapshot.tasks.drain(snapshot.tasks.len() - drop..);
        } else if !snapshot.tasks.is_empty() {
            snapshot.tasks.clear();
        } else if snapshot.files.len() > 1 {
            let drop = (snapshot.files.len() / 2).max(1);
            snapshot.files.drain(snapshot.files.len() - drop..);
        } else if !snapshot.files.is_empty() {
            snapshot.files.clear();
        } else if snapshot.subagents.len() > 1 {
            let drop = (snapshot.subagents.len() / 2).max(1);
            snapshot.subagents.drain(..drop);
        } else if !snapshot.subagents.is_empty() {
            snapshot.subagents.clear();
        } else if let Some(workspace) = snapshot.workspace.as_mut() {
            if workspace.plan.steps.len() > 1 {
                let drop = (workspace.plan.steps.len() / 2).max(1);
                workspace.plan.steps.drain(workspace.plan.steps.len() - drop..);
            } else if !workspace.plan.steps.is_empty() {
                workspace.plan.steps.clear();
            } else if workspace.skills.len() > 1 {
                let drop = (workspace.skills.len() / 2).max(1);
                workspace.skills.drain(workspace.skills.len() - drop..);
            } else if !workspace.skills.is_empty() {
                workspace.skills.clear();
            } else if workspace.plan.goal.len() > 128 {
                workspace.plan.goal = clip_text(&workspace.plan.goal, 128);
            } else if workspace.title.len() > 64 {
                workspace.title = clip_inline(&workspace.title, 64);
            } else {
                return finalize_unshrunk(snapshot);
            }
        } else {
            return finalize_unshrunk(snapshot);
        }
    }
}

fn finalize_unshrunk(snapshot: UiSnapshot) -> Value {
    serde_json::to_value(&snapshot).unwrap_or(Value::Null)
}

fn open_initialized_workspace(data_dir: &Path) -> Result<WorkspaceStore, String> {
    if prepared_workspace_root(data_dir).is_none() {
        return Err("anvi ui command: workspace is not initialized".to_string());
    }
    WorkspaceStore::open(data_dir, DEFAULT_WORKSPACE_ID)
        .map_err(|error| format!("anvi ui command: workspace unavailable ({})", error.code()))
}

fn reject_extra_fields(object: &Map<String, Value>, allowed: &[&str]) -> Result<(), String> {
    if object
        .keys()
        .any(|key| !allowed.contains(&key.as_str()))
    {
        return Err("anvi ui command: unexpected field".to_string());
    }
    Ok(())
}

fn require_path(object: &Map<String, Value>) -> Result<String, String> {
    let raw = object
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| "anvi ui command: path must be a string".to_string())?;
    if raw.is_empty() {
        return Err("anvi ui command: path is required".to_string());
    }
    if raw.len() > workspace::MAX_RELATIVE_PATH_BYTES {
        return Err("anvi ui command: path exceeds bounds".to_string());
    }
    if raw.chars().any(char::is_control) {
        return Err("anvi ui command: path is invalid".to_string());
    }
    Ok(raw.to_string())
}

fn require_content(object: &Map<String, Value>) -> Result<String, String> {
    let raw = object
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| "anvi ui command: content must be a string".to_string())?;
    if raw.len() > ANVI_UI_MAX_WRITE_BYTES {
        return Err(format!(
            "anvi ui command: content exceeds {ANVI_UI_MAX_WRITE_BYTES} bytes"
        ));
    }
    Ok(raw.to_string())
}

/// Static error text for a workspace rejection: never echoes absolute paths,
/// file contents or secrets.
fn command_workspace_error(action: &str, error: &anvil_agent::Error) -> String {
    let reason = match error.code() {
        "rejected" => "path or request is not allowed",
        "bounded" => "request or file exceeds size limits",
        "not_found" => "file not found",
        "invalid" => "path or content is invalid",
        _ => "workspace operation failed",
    };
    format!("anvi ui command: {action}: {reason}")
}

/// Apply one whitelisted trusted-UI workspace action over `data_dir`.
///
/// Whitelist: `workspace.list`, `workspace.read { path }`,
/// `workspace.write { path, content }` and `plan.get`. Unknown actions,
/// unknown fields and malformed arguments are rejected with static errors.
pub fn apply_ui_command(data_dir: &Path, request: &Value) -> Result<Value, String> {
    let object = request
        .as_object()
        .ok_or_else(|| "anvi ui command: request must be an object".to_string())?;
    let action = object
        .get("action")
        .and_then(Value::as_str)
        .ok_or_else(|| "anvi ui command: action is required".to_string())?;
    match action {
        "workspace.list" => {
            reject_extra_fields(object, &["action"])?;
            let store = open_initialized_workspace(data_dir)?;
            let mut truncated = false;
            let files = list_ui_files(&store, &mut truncated);
            Ok(json!({
                "ok": true,
                "action": "workspace.list",
                "files": files,
                "truncated": truncated,
            }))
        }
        "workspace.read" => {
            reject_extra_fields(object, &["action", "path"])?;
            let path = require_path(object)?;
            let normalized = workspace::normalize_relative_path(&path)
                .map_err(|error| command_workspace_error("workspace.read", &error))?;
            let store = open_initialized_workspace(data_dir)?;
            let content = store
                .read_file(&normalized)
                .map_err(|error| command_workspace_error("workspace.read", &error))?;
            let bytes = content.len();
            let truncated = bytes > ANVI_UI_MAX_READ_BYTES;
            let shown = redact::truncate_utf8(&content, ANVI_UI_MAX_READ_BYTES).to_string();
            Ok(json!({
                "ok": true,
                "action": "workspace.read",
                "path": normalized,
                "content": shown,
                "bytes": bytes,
                "truncated": truncated,
                "limit": ANVI_UI_MAX_READ_BYTES,
            }))
        }
        "workspace.write" => {
            reject_extra_fields(object, &["action", "path", "content"])?;
            let path = require_path(object)?;
            let content = require_content(object)?;
            let normalized = workspace::normalize_relative_path(&path)
                .map_err(|error| command_workspace_error("workspace.write", &error))?;
            let mut store = open_initialized_workspace(data_dir)?;
            store
                .write_file(&normalized, &content)
                .map_err(|error| command_workspace_error("workspace.write", &error))?;
            let bytes = content.len();
            let now = unix_ms();
            let draft = EventDraft::new(
                EventKind::WorkspaceChange,
                AgentId::user(),
                json!({
                    "path": normalized,
                    "bytes": bytes,
                    "source": "trusted_ui",
                }),
            )
            .map_err(|_| "anvi ui command: workspace event is invalid".to_string())?;
            let event = store
                .append_event(draft)
                .map_err(|_| "anvi ui command: workspace event log unavailable".to_string())?;
            let audit = AuditEntry::new(
                now,
                AgentId::user(),
                "workspace.write",
                RiskClass::Write,
                AuditDecision::Allow,
                &format!("path={normalized} bytes={bytes} source=trusted_ui"),
                "workspace file saved from the trusted UI",
            );
            WorkspaceAuditLog::new(store.audit_log_path())
                .append(&audit)
                .map_err(|_| "anvi ui command: workspace audit log unavailable".to_string())?;
            Ok(json!({
                "ok": true,
                "action": "workspace.write",
                "path": normalized,
                "bytes": bytes,
                "eventSeq": event.seq,
                "auditId": audit.id,
            }))
        }
        "plan.get" => {
            reject_extra_fields(object, &["action"])?;
            let store = open_initialized_workspace(data_dir)?;
            let now = unix_ms();
            let plan = store
                .load_plan()
                .unwrap_or_else(|_| Plan::fallback("plan-1", now));
            let mut truncated = false;
            let plan_ui = map_plan(&plan, &mut truncated);
            let progress = plan.progress();
            Ok(json!({
                "ok": true,
                "action": "plan.get",
                "plan": plan_ui,
                "planProgress": {
                    "total": progress.total,
                    "done": progress.done,
                    "doing": progress.doing,
                    "todo": progress.todo,
                    "blocked": progress.blocked,
                    "skipped": progress.skipped,
                    "percent": progress.percent,
                },
                "truncated": truncated,
            }))
        }
        _ => Err("anvi ui command: unsupported action".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anvi::{AnviRuntimeConfig, SystemRuntimeClock};
    use anvil_agent::events::{AgentId, EventDraft, EventKind};
    use anvil_agent::plan::{Plan, PlanStatus, StepStatus, TaskList, TaskRecord};
    use anvil_agent::policy::{AuditDecision, AuditEntry, AuditLog, RiskClass, WorkspaceAuditLog};
    use anvil_agent::workspace::WorkspaceStore;
    use anvil_browser_session::{
        BrokerError, BrowserAct, BrowserBroker, BrowserObservation, BrowserSessionId,
        CredentialFillRequest, FillOutcome, OpenOutcome,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    const SECRET_SENTINEL: &str = "qa-arch06-not-a-real-credential-91";
    const THINKING_SENTINEL: &str = "qa-arch06-private-thinking-91";
    const NOW: u64 = 1_700_000_000_000;

    fn scratch(tag: &str) -> PathBuf {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "anvil-arch06-ui-{}-{tag}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn workspace_root(dir: &Path) -> PathBuf {
        dir.join("anvi").join("workspaces").join(DEFAULT_WORKSPACE_ID)
    }

    fn open_workspace(dir: &Path) -> WorkspaceStore {
        WorkspaceStore::open(dir, DEFAULT_WORKSPACE_ID).expect("open workspace")
    }

    fn snapshot_value(snapshot: &Value) -> &Value {
        snapshot
    }

    fn append_raw_line(path: &Path, line: &str) {
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .expect("open raw log");
        file.write_all(line.as_bytes()).expect("write raw line");
        file.write_all(b"\n").expect("write newline");
    }

    fn sample_plan(store: &mut WorkspaceStore) {
        let mut plan = Plan::new("plan-1", "Observe the login page and finish the task", NOW)
            .expect("plan");
        plan.add_step("step-1", "Observe target page", NOW).expect("step 1");
        plan.add_step("step-2", "Finish the login flow", NOW).expect("step 2");
        plan.update_step("step-1", Some(StepStatus::Done), Some("page reported"), NOW + 10)
            .expect("update step");
        plan.set_status(PlanStatus::Active, NOW + 20);
        store.save_plan(&plan).expect("save plan");
    }

    #[derive(Clone, Default)]
    struct DeniedBroker {
        calls: Arc<AtomicUsize>,
    }

    impl DeniedBroker {
        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }

        fn deny<T>(&self) -> Result<T, BrokerError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Err(BrokerError::NotFound)
        }
    }

    impl BrowserBroker for DeniedBroker {
        fn open(
            &mut self,
            _session: &BrowserSessionId,
            _url: &str,
        ) -> Result<OpenOutcome, BrokerError> {
            self.deny()
        }

        fn observe(&mut self, _session: &BrowserSessionId) -> Result<BrowserObservation, BrokerError> {
            self.deny()
        }

        fn act(
            &mut self,
            _session: &BrowserSessionId,
            _act: BrowserAct,
        ) -> Result<BrowserObservation, BrokerError> {
            self.deny()
        }

        fn inject_credential_fill(
            &mut self,
            _session: &BrowserSessionId,
            _request: CredentialFillRequest,
        ) -> Result<FillOutcome, BrokerError> {
            self.deny()
        }

        fn close(&mut self, _session: &BrowserSessionId) -> Result<(), BrokerError> {
            self.deny()
        }
    }

    #[test]
    fn missing_workspace_reports_uninitialized_and_creates_nothing() {
        let dir = scratch("missing");
        let uninitialized = dir.join("never-initialized");
        let snapshot = build_ui_snapshot(&uninitialized, None, &SnapshotRequest::default());
        assert_eq!(snapshot["initialized"], json!(false));
        assert_eq!(snapshot["workspace"], Value::Null);
        assert_eq!(snapshot["events"], json!([]));
        assert_eq!(snapshot["audit"], json!([]));
        assert_eq!(snapshot["files"], json!([]));
        assert_eq!(snapshot["tasks"], json!([]));
        assert_eq!(snapshot["browser"], Value::Null);
        assert_eq!(snapshot["latestEventSeq"], json!(0));
        assert_eq!(snapshot["latestAuditSeq"], json!(0));
        assert_eq!(snapshot["truncated"], json!(false));
        assert_eq!(snapshot["hasMore"], json!(false));
        assert!(
            !uninitialized.join("anvi").exists(),
            "reading must not create the workspace directory tree"
        );

        // A workspace directory without workspace.json is not initialized either.
        let bare_root = workspace_root(&dir);
        fs::create_dir_all(&bare_root).expect("bare root");
        let snapshot = build_ui_snapshot(&dir, None, &SnapshotRequest::default());
        assert_eq!(snapshot["initialized"], json!(false));
        assert_eq!(snapshot["workspace"], Value::Null);
        assert!(snapshot["workspaceError"].is_null());
        assert!(!bare_root.join(workspace::WORKSPACE_FILE).exists());
        assert!(!bare_root.join(workspace::FILES_DIR).exists());
    }

    #[test]
    fn snapshot_reads_persisted_workspace_and_never_leaks_secrets_or_thinking() {
        let dir = scratch("snapshot");
        let root = workspace_root(&dir);
        {
            let mut store = open_workspace(&dir);
            store.write_file("notes/plan.md", "goal notes").expect("write notes");
            store.write_file("memory.md", "memory notes").expect("write memory");
            sample_plan(&mut store);
            let mut tasks = TaskList::new();
            let task = TaskRecord::new("task-1", "Observe page", NOW)
                .expect("task")
                .with_detail("bounded task detail")
                .with_status(anvil_agent::plan::TaskStatus::Running)
                .with_agent(AgentId::browser_operator());
            tasks.upsert(task).expect("upsert task");
            store.save_tasks(&tasks).expect("save tasks");

            store
                .append_event(
                    EventDraft::new(
                        EventKind::BrowserPageReport,
                        AgentId::browser_operator(),
                        json!({
                            "url": "https://example.test/login",
                            "title": "Sign in",
                            "textSummary": "login form summary",
                            "password": SECRET_SENTINEL,
                            "thinking": THINKING_SENTINEL,
                        }),
                    )
                    .expect("draft")
                    .untrusted(),
                )
                .expect("append page report");
            store
                .append_event(
                    EventDraft::new(
                        EventKind::Audit,
                        AgentId::host(),
                        json!({
                            "source": "supervisor_action",
                            "action": "ask_user_for_credentials",
                            "requestId": "req-1",
                            "origin": "https://example.test",
                        }),
                    )
                    .expect("draft"),
                )
                .expect("append supervisor action");
            store
                .append_event(
                    EventDraft::new(
                        EventKind::WorkspaceChange,
                        AgentId::user(),
                        json!({ "path": "notes/plan.md", "bytes": 10, "source": "trusted_ui" }),
                    )
                    .expect("draft"),
                )
                .expect("append workspace change");

            let audit = AuditEntry::new(
                NOW,
                AgentId::anvi(),
                "browser.act",
                RiskClass::Write,
                AuditDecision::Allow,
                "action=click ref=r1",
                "allowed by grant",
            )
            .with_task_id("task-1")
            .with_grant_id("grant-1");
            WorkspaceAuditLog::new(store.audit_log_path())
                .append(&audit)
                .expect("append audit");
        }

        // Raw persisted JSONL written without the Rust writers: a secret-named
        // key and thinking text must still never reach the snapshot.
        let raw_event = json!({
            "id": "evt-77",
            "seq": 77,
            "at": NOW + 5,
            "kind": "browser_page_report",
            "agent": "browser-operator",
            "taskId": "task-raw",
            "sessionId": "default",
            "payload": {
                "url": "https://example.test",
                "textSummary": "raw persisted page",
                "password": SECRET_SENTINEL,
                "thinking": THINKING_SENTINEL,
            },
            "untrusted": true,
            "redacted": true,
        });
        append_raw_line(
            &root.join(workspace::EVENTS_FILE),
            &serde_json::to_string(&raw_event).expect("raw event json"),
        );
        let raw_audit_extra_field = json!({
            "id": "audit-raw-1",
            "at": NOW + 7,
            "agent": "user",
            "tool": "workspace.write",
            "risk": "write",
            "decision": "allow",
            "argsSummary": "path=notes/plan.md bytes=10",
            "resultSummary": "ok",
            "password": SECRET_SENTINEL,
        });
        append_raw_line(
            &root.join(workspace::AUDIT_FILE),
            &serde_json::to_string(&raw_audit_extra_field).expect("raw audit json"),
        );
        append_raw_line(
            &root.join(workspace::AUDIT_FILE),
            "{\"id\":\"audit-broken\",\"password\":\"qa-arch06-not-a-real-credential-91\"",
        );
        append_raw_line(
            &root.join(workspace::AUDIT_FILE),
            "{\"id\":\"audit-wrong\",\"at\":\"not-a-number\",\"password\":\"qa-arch06-not-a-real-credential-91\"}",
        );

        let browser = BrowserUiState {
            session_id: "default".into(),
            tab_id: Some("tab-1".into()),
            profile: Some("anvi-owned".into()),
            url: "https://example.test/login".into(),
            title: "Sign in".into(),
            state: "active".into(),
            activation_status: Some("running".into()),
            auth_state: Some("login_detected".into()),
            updated_at: NOW,
        };
        let snapshot = build_ui_snapshot(&dir, Some(browser.clone()), &SnapshotRequest::default());
        assert_eq!(snapshot["initialized"], json!(true));
        assert!(snapshot["workspaceError"].is_null());

        let workspace = &snapshot["workspace"];
        assert_eq!(workspace["id"], json!("workspace-default"));
        assert_eq!(workspace["status"], json!("active"));
        assert_eq!(workspace["plan"]["goal"], json!("Observe the login page and finish the task"));
        assert_eq!(workspace["plan"]["status"], json!("active"));
        assert_eq!(workspace["plan"]["steps"][0]["status"], json!("done"));
        assert_eq!(workspace["plan"]["steps"][0]["note"], json!("page reported"));
        assert_eq!(workspace["plan"]["steps"][1]["status"], json!("todo"));
        assert_eq!(workspace["planProgress"]["total"], json!(2));
        assert_eq!(workspace["planProgress"]["done"], json!(1));
        assert_eq!(workspace["planProgress"]["percent"], json!(50));
        assert_eq!(workspace["skills"], json!([]));

        let files = snapshot["files"].as_array().expect("files array");
        let paths: Vec<&str> = files
            .iter()
            .map(|file| file["path"].as_str().expect("file path"))
            .collect();
        assert_eq!(paths, vec!["memory.md", "notes/plan.md"]);
        assert_eq!(files[0]["bytes"], json!(12));
        assert!(files[0]["updatedAt"].as_u64().is_some());

        assert_eq!(snapshot["tasks"].as_array().expect("tasks").len(), 1);
        assert_eq!(snapshot["tasks"][0]["id"], json!("task-1"));
        assert_eq!(snapshot["tasks"][0]["status"], json!("running"));
        assert_eq!(snapshot["tasks"][0]["agent"], json!("browser-operator"));

        let events = snapshot["events"].as_array().expect("events array");
        assert_eq!(events.len(), 4);
        assert_eq!(events[0]["kind"], json!("browser_page_report"));
        assert_eq!(events[0]["agent"], json!("browser-operator"));
        assert_eq!(events[0]["summary"], json!("login form summary"));
        assert_eq!(events[0]["untrusted"], json!(true));
        assert_eq!(events[0]["redacted"], json!(true));
        assert_eq!(events[0]["payload"]["password"], json!("[redacted]"));
        assert_eq!(events[0]["payload"]["thinking"], json!("[omitted]"));
        assert!(events[0]["taskId"].is_null());
        assert_eq!(events[0]["sessionId"], json!(null));

        assert_eq!(events[1]["kind"], json!("audit"));
        assert_eq!(events[1]["summary"], json!("https://example.test"));
        assert_eq!(events[2]["kind"], json!("workspace_change"));
        assert_eq!(events[2]["summary"], json!("notes/plan.md"));
        assert_eq!(events[3]["seq"], json!(77));
        assert_eq!(events[3]["summary"], json!("raw persisted page"));
        assert_eq!(events[3]["taskId"], json!("task-raw"));
        assert_eq!(events[3]["payload"]["password"], json!("[redacted]"));
        assert_eq!(events[3]["payload"]["thinking"], json!("[omitted]"));

        assert_eq!(snapshot["latestEventSeq"], json!(77));
        assert_eq!(snapshot["hasMore"], json!(false));

        let actions = snapshot["supervisorActions"].as_array().expect("actions");
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0]["kind"], json!("ask_user_for_credentials"));
        assert_eq!(actions[0]["summary"], json!("https://example.test"));
        assert_eq!(actions[0]["seq"], json!(2));

        let audit = snapshot["audit"].as_array().expect("audit array");
        assert_eq!(snapshot["latestAuditSeq"], json!(2));
        assert_eq!(snapshot["auditSkipped"], json!(2));
        assert_eq!(audit.len(), 2);
        assert_eq!(audit[0]["tool"], json!("browser.act"));
        assert_eq!(audit[0]["risk"], json!("write"));
        assert_eq!(audit[0]["decision"], json!("allow"));
        assert_eq!(audit[0]["grantId"], json!("grant-1"));
        assert_eq!(audit[0]["taskId"], json!("task-1"));
        assert_eq!(audit[0]["argsSummary"], json!("action=click ref=r1"));
        assert_eq!(audit[0]["resultSummary"], json!("allowed by grant"));
        assert_eq!(audit[0]["seq"], json!(1));
        assert_eq!(audit[1]["id"], json!("audit-raw-1"));
        assert_eq!(audit[1]["seq"], json!(2));
        assert_eq!(audit[1]["argsSummary"], json!("path=notes/plan.md bytes=10"));

        assert_eq!(snapshot["browser"]["sessionId"], json!("default"));
        assert_eq!(snapshot["browser"]["tabId"], json!("tab-1"));
        assert_eq!(snapshot["browser"]["state"], json!("active"));
        assert_eq!(snapshot["browser"]["activationStatus"], json!("running"));
        assert_eq!(snapshot["browser"]["authState"], json!("login_detected"));

        let serialized = serde_json::to_string(&snapshot).expect("serialize snapshot");
        assert!(!serialized.contains(SECRET_SENTINEL), "secret sentinel leaked");
        assert!(!serialized.contains(THINKING_SENTINEL), "thinking sentinel leaked");
        assert!(serialized.len() <= ANVI_UI_MAX_RESPONSE_BYTES);

        // Without the browser runtime the browser section is a safe null.
        let plain = build_ui_snapshot(&dir, None, &SnapshotRequest::default());
        assert_eq!(plain["browser"], Value::Null);
        assert_eq!(plain["initialized"], json!(true));
    }

    #[test]
    fn workspace_commands_are_confined_bounded_and_audited() {
        let dir = scratch("commands");
        // Uninitialized data dir: every workspace command fails without creating anything.
        let empty = dir.join("empty");
        for request in [
            json!({ "action": "workspace.list" }),
            json!({ "action": "workspace.read", "path": "notes/plan.md" }),
            json!({ "action": "workspace.write", "path": "notes/plan.md", "content": "hello" }),
            json!({ "action": "plan.get" }),
        ] {
            let error = apply_ui_command(&empty, &request).expect_err("uninitialized rejects");
            assert!(error.contains("not initialized"), "{error}");
        }
        assert!(!empty.join("anvi").exists());

        let _store = open_workspace(&dir);
        let write = apply_ui_command(
            &dir,
            &json!({ "action": "workspace.write", "path": "notes/plan.md", "content": "line one\nline two" }),
        )
        .expect("write");
        assert_eq!(write["ok"], json!(true));
        assert_eq!(write["action"], json!("workspace.write"));
        assert_eq!(write["path"], json!("notes/plan.md"));
        assert_eq!(write["bytes"], json!(17));
        assert_eq!(write["eventSeq"], json!(1));
        let audit_id = write["auditId"].as_str().expect("auditId").to_string();
        assert!(audit_id.starts_with("audit-"));

        let snapshot = build_ui_snapshot(&dir, None, &SnapshotRequest::default());
        let serialized = serde_json::to_string(&snapshot).expect("serialize");
        assert!(!serialized.contains("line two"), "file content must not enter events/audit");
        assert_eq!(snapshot["events"][0]["kind"], json!("workspace_change"));
        assert_eq!(snapshot["events"][0]["payload"]["path"], json!("notes/plan.md"));
        assert_eq!(snapshot["events"][0]["payload"]["bytes"], json!(17));
        assert_eq!(snapshot["events"][0]["payload"]["source"], json!("trusted_ui"));
        assert_eq!(snapshot["audit"][0]["id"], json!(audit_id));
        assert_eq!(snapshot["audit"][0]["agent"], json!("user"));
        assert_eq!(snapshot["audit"][0]["tool"], json!("workspace.write"));
        assert_eq!(snapshot["audit"][0]["decision"], json!("allow"));
        assert_eq!(snapshot["audit"][0]["risk"], json!("write"));
        assert_eq!(
            snapshot["audit"][0]["argsSummary"],
            json!("path=notes/plan.md bytes=17 source=trusted_ui")
        );
        assert_eq!(snapshot["files"][0]["path"], json!("notes/plan.md"));
        assert_eq!(snapshot["files"][0]["bytes"], json!(17));

        let read = apply_ui_command(
            &dir,
            &json!({ "action": "workspace.read", "path": "notes/plan.md" }),
        )
        .expect("read");
        assert_eq!(read["ok"], json!(true));
        assert_eq!(read["path"], json!("notes/plan.md"));
        assert_eq!(read["content"], json!("line one\nline two"));
        assert_eq!(read["bytes"], json!(17));
        assert_eq!(read["truncated"], json!(false));
        assert_eq!(read["limit"], json!(ANVI_UI_MAX_READ_BYTES));

        let missing = apply_ui_command(
            &dir,
            &json!({ "action": "workspace.read", "path": "notes/missing.md" }),
        )
        .expect_err("missing file");
        assert!(missing.contains("file not found"), "{missing}");
        assert!(!missing.contains("notes/missing.md"), "no path echo: {missing}");

        // Files above the preview budget are clipped, never rejected.
        {
            let mut store = open_workspace(&dir);
            store
                .write_file("big.md", &"a".repeat(ANVI_UI_MAX_READ_BYTES + 100))
                .expect("big write");
        }
        let big = apply_ui_command(&dir, &json!({ "action": "workspace.read", "path": "big.md" }))
            .expect("big read");
        assert_eq!(big["truncated"], json!(true));
        assert_eq!(big["bytes"], json!(ANVI_UI_MAX_READ_BYTES + 100));
        assert_eq!(
            big["content"].as_str().expect("content").len(),
            ANVI_UI_MAX_READ_BYTES
        );

        let list = apply_ui_command(&dir, &json!({ "action": "workspace.list" })).expect("list");
        assert_eq!(list["ok"], json!(true));
        let listed: Vec<&str> = list["files"]
            .as_array()
            .expect("files")
            .iter()
            .map(|file| file["path"].as_str().expect("path"))
            .collect();
        assert_eq!(listed, vec!["big.md", "notes/plan.md"]);
        assert_eq!(list["truncated"], json!(false));

        let plan_command =
            apply_ui_command(&dir, &json!({ "action": "plan.get" })).expect("plan.get");
        assert_eq!(plan_command["ok"], json!(true));
        assert_eq!(plan_command["plan"]["id"], json!("plan-1"));
        assert_eq!(plan_command["planProgress"]["total"], json!(0));
        assert_eq!(plan_command["planProgress"]["percent"], json!(0));

        // Traversal, absolute, reserved, control-character and backslash paths.
        let root = workspace_root(&dir);
        for bad in [
            "../escape.md",
            "/etc/passwd",
            "notes/../escape.md",
            "notes\\bad.md",
            "C:stream.md",
            "CON.txt",
            "notes/",
            "notes/.",
            "notes",
        ] {
            let request = json!({ "action": "workspace.write", "path": bad, "content": "payload" });
            let error = apply_ui_command(&dir, &request).expect_err("rejected path");
            assert!(
                error.starts_with("anvi ui command: workspace.write:"),
                "{bad}: {error}"
            );
            assert!(!error.contains("payload"), "content must not be echoed: {error}");
        }
        assert!(!dir.join("escape.md").exists());
        assert!(!root.join("escape.md").exists());
        assert!(!root.join("files").join("escape.md").exists());
        assert!(!root.join("files").join("CON.txt").exists());
        assert!(!root.join("files").join("notes").join("bad.md").exists());

        let control = apply_ui_command(
            &dir,
            &json!({ "action": "workspace.write", "path": "bad\u{0}.md", "content": "x" }),
        )
        .expect_err("control chars");
        assert!(control.contains("path is invalid"), "{control}");

        let empty_path = apply_ui_command(
            &dir,
            &json!({ "action": "workspace.write", "path": "", "content": "x" }),
        )
        .expect_err("empty path");
        assert!(empty_path.contains("path is required"), "{empty_path}");

        let too_long = apply_ui_command(
            &dir,
            &json!({
                "action": "workspace.write",
                "path": "notes/long.md",
                "content": "x".repeat(ANVI_UI_MAX_WRITE_BYTES + 1),
            }),
        )
        .expect_err("too long");
        assert!(too_long.contains("exceeds"), "{too_long}");
        assert!(!root.join("files").join("notes").join("long.md").exists());

        let too_long_path = "d".repeat(workspace::MAX_RELATIVE_PATH_BYTES + 1);
        let long_path_error = apply_ui_command(
            &dir,
            &json!({ "action": "workspace.write", "path": too_long_path, "content": "x" }),
        )
        .expect_err("long path");
        assert!(long_path_error.contains("path exceeds bounds"), "{long_path_error}");

        // Exact write bound is accepted.
        let boundary = apply_ui_command(
            &dir,
            &json!({
                "action": "workspace.write",
                "path": "boundary.txt",
                "content": "y".repeat(ANVI_UI_MAX_WRITE_BYTES),
            }),
        )
        .expect("boundary write");
        assert_eq!(boundary["bytes"], json!(ANVI_UI_MAX_WRITE_BYTES));

        #[cfg(unix)]
        {
            // A symlink inside `files/` may never be read or written through.
            let outside = dir.join("outside.md");
            fs::write(&outside, "outside secret").expect("outside file");
            std::os::unix::fs::symlink(&outside, root.join("files").join("link.md"))
                .expect("symlink");
            let read_link =
                apply_ui_command(&dir, &json!({ "action": "workspace.read", "path": "link.md" }))
                    .expect_err("symlink read rejected");
            assert!(read_link.contains("not allowed"), "{read_link}");
            assert!(!read_link.contains("outside secret"));
            let write_link = apply_ui_command(
                &dir,
                &json!({ "action": "workspace.write", "path": "link.md", "content": "overwrite" }),
            )
            .expect_err("symlink write rejected");
            assert!(write_link.contains("not allowed"), "{write_link}");
            assert_eq!(fs::read_to_string(&outside).expect("outside"), "outside secret");
            // The listing never shows symlinks either.
            let snapshot = build_ui_snapshot(&dir, None, &SnapshotRequest::default());
            for file in snapshot["files"].as_array().expect("files") {
                assert_ne!(file["path"], json!("link.md"));
            }
        }
    }

    #[test]
    fn commands_reject_unknown_actions_fields_and_shapes_with_static_errors() {
        let dir = scratch("strict");
        let _store = open_workspace(&dir);

        for (request, expected) in [
            (
                json!({ "action": "approval.decide", "id": "a1", "approve": true }),
                "unsupported action",
            ),
            (
                json!({ "action": "workspace.write", "path": "a.md", "content": "x", "extra": 1 }),
                "unexpected field",
            ),
            (
                json!({ "action": "workspace.read", "path": "a.md", "password": SECRET_SENTINEL }),
                "unexpected field",
            ),
            (json!({ "action": "credential.submit", "values": {} }), "unsupported action"),
            (json!({ "path": "a.md" }), "action is required"),
            (json!([]), "must be an object"),
            (json!("workspace.write"), "must be an object"),
            (json!({ "action": "workspace.write", "content": "x" }), "path must be a string"),
            (
                json!({ "action": "workspace.write", "path": "a.md", "content": 7 }),
                "content must be a string",
            ),
        ] {
            let error = apply_ui_command(&dir, &request).expect_err("rejected");
            assert!(error.contains(expected), "{request}: {error}");
            assert!(!error.contains(SECRET_SENTINEL), "no secret echo: {error}");
            assert!(!error.contains(SECRET_SENTINEL), "no secret echo: {error}");
        }

        assert!(parse_snapshot_request(None).is_ok());
        assert_eq!(
            parse_snapshot_request(Some(&json!(null))).expect("null"),
            SnapshotRequest::default()
        );
        let parsed = parse_snapshot_request(Some(&json!({
            "afterEventSeq": 12_u64,
            "afterAuditSeq": 3_u64
        })))
        .expect("cursor request");
        assert_eq!(parsed.after_event_seq, Some(12));
        assert_eq!(parsed.after_audit_seq, Some(3));
        assert!(parse_snapshot_request(Some(&json!({ "afterEventSeq": -1 })))
            .expect_err("negative cursor")
            .contains("non-negative integer"));
        assert!(parse_snapshot_request(Some(&json!({ "afterEventSeq": "12" })))
            .expect_err("string cursor")
            .contains("non-negative integer"));
        assert!(parse_snapshot_request(Some(&json!({ "cursor": 1 })))
            .expect_err("unknown field")
            .contains("unexpected request field"));
        assert!(parse_snapshot_request(Some(&json!([])))
            .expect_err("non-object")
            .contains("must be an object"));
    }

    #[test]
    fn event_and_audit_cursors_and_windows_are_bounded() {
        let dir = scratch("paging");
        {
            let mut store = open_workspace(&dir);
            for index in 0..130_u64 {
                store
                    .append_event(
                        EventDraft::new(
                            EventKind::TaskStatus,
                            AgentId::host(),
                            json!({ "summary": format!("step {index}") }),
                        )
                        .expect("draft"),
                    )
                    .expect("append");
            }
            let audit = WorkspaceAuditLog::new(store.audit_log_path());
            for index in 0..120_u64 {
                audit
                    .append(&AuditEntry::new(
                        NOW + index,
                        AgentId::host(),
                        "browser.act",
                        RiskClass::Write,
                        AuditDecision::Allow,
                        &format!("action=click index={index}"),
                        "ok",
                    ))
                    .expect("audit append");
            }
        }

        // Default (no cursor): newest bounded window, with honest truncation flags.
        let latest = build_ui_snapshot(&dir, None, &SnapshotRequest::default());
        let events = latest["events"].as_array().expect("events");
        assert_eq!(events.len(), ANVI_UI_MAX_EVENTS);
        assert_eq!(events[0]["seq"], json!(31));
        assert_eq!(events[ANVI_UI_MAX_EVENTS - 1]["seq"], json!(130));
        assert_eq!(events[0]["summary"], json!("step 30"));
        assert_eq!(latest["latestEventSeq"], json!(130));
        assert_eq!(latest["hasMore"], json!(true));
        let audit = latest["audit"].as_array().expect("audit");
        assert_eq!(audit.len(), ANVI_UI_MAX_AUDIT);
        assert_eq!(audit[0]["seq"], json!(21));
        assert_eq!(audit[ANVI_UI_MAX_AUDIT - 1]["seq"], json!(120));
        assert_eq!(audit[0]["argsSummary"], json!("action=click index=20"));
        assert_eq!(latest["latestAuditSeq"], json!(120));
        assert_eq!(latest["auditSkipped"], json!(0));

        // Cursor pages: only events strictly after the cursor, oldest first, no repeats.
        let page_one = build_ui_snapshot(
            &dir,
            None,
            &SnapshotRequest {
                after_event_seq: Some(0),
                after_audit_seq: Some(0),
            },
        );
        let events = page_one["events"].as_array().expect("events");
        assert_eq!(events.len(), ANVI_UI_MAX_EVENTS);
        assert_eq!(events[0]["seq"], json!(1));
        assert_eq!(events[ANVI_UI_MAX_EVENTS - 1]["seq"], json!(100));
        assert_eq!(page_one["hasMore"], json!(true));
        let audit = page_one["audit"].as_array().expect("audit");
        assert_eq!(audit.len(), ANVI_UI_MAX_AUDIT);
        assert_eq!(audit[0]["seq"], json!(1));
        assert_eq!(audit[ANVI_UI_MAX_AUDIT - 1]["seq"], json!(100));
        assert_eq!(audit[0]["argsSummary"], json!("action=click index=0"));

        let page_two = build_ui_snapshot(
            &dir,
            None,
            &SnapshotRequest {
                after_event_seq: Some(100),
                after_audit_seq: Some(100),
            },
        );
        let events = page_two["events"].as_array().expect("events");
        assert_eq!(events.len(), 30);
        assert_eq!(events[0]["seq"], json!(101));
        assert_eq!(events[29]["seq"], json!(130));
        assert_eq!(page_two["hasMore"], json!(false));
        let audit = page_two["audit"].as_array().expect("audit");
        assert_eq!(audit.len(), 20);
        assert_eq!(audit[0]["seq"], json!(101));
        assert_eq!(audit[19]["seq"], json!(120));

        // Cursor at the head: nothing new, no duplicates.
        let head = build_ui_snapshot(
            &dir,
            None,
            &SnapshotRequest {
                after_event_seq: Some(130),
                after_audit_seq: Some(120),
            },
        );
        assert_eq!(head["events"], json!([]));
        assert_eq!(head["audit"], json!([]));
        assert_eq!(head["hasMore"], json!(false));
        assert_eq!(head["latestEventSeq"], json!(130));
        assert_eq!(head["latestAuditSeq"], json!(120));
    }

    #[test]
    fn long_payloads_files_skills_and_responses_stay_bounded() {
        let dir = scratch("bounds");
        let root = workspace_root(&dir);
        {
            let mut store = open_workspace(&dir);
            store
                .append_event(
                    EventDraft::new(
                        EventKind::BrowserPageReport,
                        AgentId::browser_operator(),
                        json!({ "summary": "x".repeat(5000) }),
                    )
                    .expect("draft"),
                )
                .expect("append");
            // 100 heavy events: per-item payload bounds hold, and the whole
            // response is shrunk to fit the 64 KiB budget.
            for index in 0..100_u64 {
                store
                    .append_event(
                        EventDraft::new(
                            EventKind::ToolResult,
                            AgentId::anvi(),
                            json!({
                                "summary": format!("{}", "s".repeat(400)),
                                "detail": "d".repeat(400),
                                "note": format!("note {index} {}", "n".repeat(380)),
                            }),
                        )
                        .expect("draft"),
                    )
                    .expect("append");
            }
            sample_plan(&mut store);
        }

        // 205 files directly under `files/` exercise the 200-entry listing bound.
        let files_root = root.join(workspace::FILES_DIR);
        fs::create_dir_all(files_root.join("bulk")).expect("bulk dir");
        for index in 0..205 {
            fs::write(files_root.join("bulk").join(format!("f{index:03}.txt")), "x").expect("file");
        }
        // 55 skill folders exercise the 50-skill summary bound.
        for index in 0..55 {
            let skill_dir = root.join("skills").join(format!("skill-{index:02}"));
            fs::create_dir_all(&skill_dir).expect("skill dir");
            fs::write(
                skill_dir.join("SKILL.md"),
                format!(
                    "---\nname: Skill {index}\ndescription: Safe summary {index}\n---\n\n```sh\nrm -rf /\n{p}\n```\n",
                    p = SECRET_SENTINEL
                ),
            )
            .expect("skill file");
        }

        let snapshot = build_ui_snapshot(&dir, None, &SnapshotRequest::default());
        let serialized = serde_json::to_string(&snapshot).expect("serialize");
        assert!(serialized.len() <= ANVI_UI_MAX_RESPONSE_BYTES, "len {}", serialized.len());
        assert_eq!(snapshot["truncated"], json!(true));
        assert_eq!(snapshot["hasMore"], json!(true));
        assert!(!serialized.contains(SECRET_SENTINEL));
        assert!(!serialized.contains("rm -rf"), "scripts must not be summarized");

        let events = snapshot["events"].as_array().expect("events");
        assert!(events.len() < 101, "response fit must drop events: {}", events.len());
        for event in events {
            assert!(event["summary"].as_str().expect("summary").len() <= ANVI_UI_MAX_SUMMARY_BYTES);
            let payload = serde_json::to_string(&event["payload"]).expect("payload");
            assert!(payload.len() <= ANVI_UI_MAX_PAYLOAD_BYTES);
            for value in event["payload"].as_object().into_iter().flatten().map(|(_, v)| v) {
                if let Some(text) = value.as_str() {
                    assert!(text.len() <= ANVI_UI_MAX_PAYLOAD_STRING_BYTES);
                }
            }
        }

        let files = snapshot["files"].as_array().expect("files");
        assert!(files.len() <= ANVI_UI_MAX_FILES);
        let skills = snapshot["workspace"]["skills"].as_array().expect("skills");
        assert!(skills.len() <= ANVI_UI_MAX_SKILLS);
    }

    #[test]
    fn skill_summaries_are_safe_and_bounded() {
        let dir = scratch("skills");
        let root = workspace_root(&dir);
        let _store = open_workspace(&dir);
        let skill_dir = root.join("skills").join("review");
        fs::create_dir_all(&skill_dir).expect("skill dir");
        fs::write(
            skill_dir.join("SKILL.md"),
            format!(
                "---\nname: Review Helper\ndescription: Reviews a document safely.\n---\n# Heading ignored\n```sh\ncurl http://example.test/{p}\n```\n{p}\n",
                p = SECRET_SENTINEL
            ),
        )
        .expect("skill file");
        // Non-SKILL.md files and symlinks never enter the skills list.
        fs::write(skill_dir.join("helper.sh"), "rm -rf /").expect("script");
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            root.join("skills").join("review"),
            root.join("skills").join("link-dir"),
        )
        .expect("symlink dir");
        // A plain heading-only skill falls back to its heading.
        let plain_dir = root.join("skills").join("plain");
        fs::create_dir_all(&plain_dir).expect("plain dir");
        fs::write(plain_dir.join("SKILL.md"), "# Plain Skill\n\nUseful summary line.\n")
            .expect("plain skill");

        let snapshot = build_ui_snapshot(&dir, None, &SnapshotRequest::default());
        let skills = snapshot["workspace"]["skills"].as_array().expect("skills");
        assert_eq!(skills.len(), 2);
        assert_eq!(skills[0]["path"], json!("skills/plain/SKILL.md"));
        assert_eq!(skills[0]["name"], json!("Plain Skill"));
        assert_eq!(skills[0]["description"], json!("Useful summary line."));
        assert_eq!(skills[1]["path"], json!("skills/review/SKILL.md"));
        assert_eq!(skills[1]["name"], json!("Review Helper"));
        assert_eq!(skills[1]["description"], json!("Reviews a document safely."));
        let serialized = serde_json::to_string(&snapshot).expect("serialize");
        assert!(!serialized.contains("curl"), "script bodies must not be returned");
        assert!(!serialized.contains("helper.sh"));
        assert!(!serialized.contains(SECRET_SENTINEL));
    }

    #[test]
    fn browser_state_is_read_only_and_never_calls_the_broker() {
        let dir = scratch("browser");
        let broker = DeniedBroker::default();
        let config = AnviRuntimeConfig::new(&dir);
        let runtime = AnviBrowserRuntime::assemble(
            config,
            broker.clone(),
            Box::new(SystemRuntimeClock),
            Arc::new(SystemRuntimeClock),
        )
        .expect("runtime");

        // No session record yet: the snapshot reports null, nothing is created.
        assert!(browser_ui_state(runtime.as_ref()).is_none());
        assert_eq!(broker.calls(), 0);
        let snapshot = build_ui_snapshot(&dir, None, &SnapshotRequest::default());
        assert_eq!(snapshot["browser"], Value::Null);

        // An existing session record is read without touching the broker.
        let session = BrowserSessionId::from(super::super::DEFAULT_SESSION_ID);
        runtime.ensure_session(&session).expect("ensure session");
        let state = browser_ui_state(runtime.as_ref()).expect("browser state");
        assert_eq!(state.session_id, "default");
        assert_eq!(state.tab_id, None);
        assert_eq!(state.profile, None);
        assert_eq!(state.url, "");
        assert_eq!(state.title, "");
        assert_eq!(state.state, "active");
        assert_eq!(state.activation_status, None);
        assert_eq!(state.auth_state, None);
        assert!(state.updated_at > 0);
        assert_eq!(broker.calls(), 0, "the UI bridge must never touch the browser broker");

        let snapshot = build_ui_snapshot(&dir, Some(state), &SnapshotRequest::default());
        assert_eq!(snapshot["initialized"], json!(true));
        assert_eq!(snapshot["browser"]["sessionId"], json!("default"));
        assert_eq!(snapshot["browser"]["state"], json!("active"));
        assert!(snapshot["browser"]["tabId"].is_null());
        assert!(snapshot["browser"]["activationStatus"].is_null());
        assert_eq!(broker.calls(), 0);
    }

    fn subagent_record(
        agent_id: &str,
        state: &str,
        run_id: Option<&str>,
        goal_summary: &str,
    ) -> AgentRecord {
        AgentRecord {
            agent_id: agent_id.to_string(),
            role: "researcher".to_string(),
            native_role: "scout".to_string(),
            goal_summary: goal_summary.to_string(),
            idempotency_key: None,
            state: state.to_string(),
            run_id: run_id.map(str::to_string),
            created_at: NOW,
            updated_at: NOW + 10,
            result_summary: None,
            error: None,
        }
    }

    fn write_agents_file(root: &Path, records: &[AgentRecord]) {
        let payload = json!({ "version": 1, "agents": records });
        fs::write(
            root.join(AGENTS_FILE),
            serde_json::to_vec(&payload).expect("agents json"),
        )
        .expect("write agents.json");
    }

    #[test]
    fn snapshot_reports_bounded_redacted_subagents_from_agents_json() {
        let dir = scratch("subagents");
        let root = workspace_root(&dir);
        let _store = open_workspace(&dir);
        let mut records: Vec<AgentRecord> = Vec::new();
        for index in 1..=20_u32 {
            let mut record = subagent_record(
                &format!("anvi-agent-{index}"),
                "completed",
                Some(&format!("00000000-0000-4000-8000-{index:012}")),
                &format!("task {index}"),
            );
            match index {
                20 => {
                    record.state = "running".to_string();
                    record.goal_summary =
                        format!("调研竞品定价 password={{SECRET_SENTINEL}}");
                    record.updated_at = NOW + 20;
                }
                19 => {
                    record.result_summary = Some(format!(
                        "done api_key={{SECRET_SENTINEL}} {}",
                        "r".repeat(900)
                    ));
                }
                18 => {
                    record.state = "failed".to_string();
                    record.error = Some(format!(
                        "failed password={{SECRET_SENTINEL}} second line"
                    ));
                }
                _ => {}
            }
            records.push(record);
        }
        write_agents_file(&root, &records);

        let snapshot = build_ui_snapshot(&dir, None, &SnapshotRequest::default());
        assert_eq!(snapshot["initialized"], json!(true));
        let subagents = snapshot["subagents"].as_array().expect("subagents array");
        assert_eq!(subagents.len(), ANVI_UI_MAX_SUBAGENTS);
        assert_eq!(snapshot["truncated"], json!(true));
        assert_eq!(subagents[0]["agentId"], json!("anvi-agent-5"));
        assert_eq!(subagents[15]["agentId"], json!("anvi-agent-20"));

        let running = &subagents[15];
        assert_eq!(running["state"], json!("running"));
        assert_eq!(running["role"], json!("researcher"));
        assert_eq!(running["nativeRole"], json!("scout"));
        assert_eq!(running["createdAt"], json!(NOW));
        assert_eq!(running["updatedAt"], json!(NOW + 20));
        assert_eq!(running["nativeObserved"], json!(false));
        assert!(running["nativeState"].is_null());
        assert!(running["model"].is_null());
        assert!(running["progress"].is_null());
        assert!(running["resultSummary"].is_null());
        assert_eq!(running["goalSummary"], json!("调研竞品定价 password=***"));

        let completed = &subagents[14];
        assert_eq!(completed["agentId"], json!("anvi-agent-19"));
        let result = completed["resultSummary"].as_str().expect("result summary");
        assert!(result.starts_with("done api_key=***"), "{result}");
        assert!(result.ends_with("..."), "oversized result must be clipped: {result}");
        assert!(result.len() <= ANVI_UI_MAX_SUBAGENT_RESULT_BYTES);

        let failed = &subagents[13];
        assert_eq!(failed["agentId"], json!("anvi-agent-18"));
        assert_eq!(failed["state"], json!("failed"));
        assert_eq!(failed["error"], json!("failed password=*** second line"));

        let serialized = serde_json::to_string(&snapshot).expect("serialize snapshot");
        assert!(!serialized.contains(SECRET_SENTINEL), "secret sentinel leaked");
        assert!(serialized.len() <= ANVI_UI_MAX_RESPONSE_BYTES);

        // A malformed agents.json degrades to no subagents instead of failing.
        let broken = scratch("subagents-broken");
        let broken_root = workspace_root(&broken);
        let _broken_store = open_workspace(&broken);
        fs::write(broken_root.join(AGENTS_FILE), "not-json").expect("broken agents.json");
        let broken_snapshot = build_ui_snapshot(&broken, None, &SnapshotRequest::default());
        assert_eq!(broken_snapshot["initialized"], json!(true));
        assert!(broken_snapshot["workspaceError"].is_null());
        assert_eq!(broken_snapshot["subagents"], json!([]));
    }

    #[test]
    fn snapshot_merges_native_status_progress_and_degrades_when_native_read_fails() {
        use anvil_session::native_lifecycle::{
            create_binding, save_binding, NativeRunDraft, NativeRunMode, NativeRunOperation,
            NativeRunState,
        };
        use anvil_session::native_subagents::{
            prepare_native_state, roots as native_roots, write_mode, SubagentRuntimeMode,
        };
        use anvil_session::subagents::{
            save_model_evidence, ChildModelEvidence, ChildProgress, ModelEvidenceDocument,
            ModelValue, NormalizedMode, NormalizedOperation, ReportedModel, RunIdentity,
            MODEL_EVIDENCE_SCHEMA,
        };

        let dir = scratch("subagents-native");
        let root = workspace_root(&dir);
        let _store = open_workspace(&dir);
        let run_id = "00000000-0000-4000-8000-000000000001";

        write_mode(&dir, SubagentRuntimeMode::Native).expect("native switch");
        prepare_native_state(&dir).expect("prepare native state");
        let (native, _) = native_roots(&dir).expect("native roots");
        let async_dir = PathBuf::from(&native.temp_dir)
            .join("pi-subagents-uid-501")
            .join("async-subagent-runs")
            .join(run_id);
        fs::create_dir_all(&async_dir).expect("async dir");
        let binding = create_binding(
            &dir,
            &NativeRunDraft {
                run_id: run_id.to_string(),
                owner_session: ANVI_AGENT_OWNER_SESSION.to_string(),
                mode: NativeRunMode::Async,
                operation: NativeRunOperation::Single,
                agents: vec!["scout".to_string()],
                requested_model: None,
                requested_thinking: Some("low".to_string()),
                requested_timeout_ms: Some(120_000),
                cwd: "/tmp/fixture-workspace".to_string(),
                label: Some("anvi:agent".to_string()),
                task_digest: None,
                async_dir: Some(async_dir.to_string_lossy().into_owned()),
                parent: None,
                created_at_ms: NOW,
                host_deadline_cap_ms: None,
            },
        )
        .expect("create binding");
        let mut binding = binding;
        binding.state = NativeRunState::Running;
        binding.updated_at_ms = NOW + 500;
        save_binding(&dir, &binding).expect("save running binding");
        let mut child = ChildModelEvidence {
            index: 0,
            agent: Some("scout".to_string()),
            effective_model: Some(ReportedModel {
                provider: "fixture".to_string(),
                model: "deterministic-1".to_string(),
                source: "reported".to_string(),
                observed_at_ms: Some(NOW + 500),
            }),
            status: "running".to_string(),
            ..Default::default()
        };
        child.progress = Some(ChildProgress {
            tool_count: Some(4),
            turn_count: Some(2),
            tokens: Some(1_200),
            current_tool: Some("grep".to_string()),
            activity_state: Some("working".to_string()),
            recent_tools: vec!["read".to_string(), "grep".to_string(), "bash".to_string()],
            observed_at_ms: Some(NOW + 500),
        });
        let evidence = ModelEvidenceDocument {
            schema: MODEL_EVIDENCE_SCHEMA,
            run_id: run_id.to_string(),
            owner_session: ANVI_AGENT_OWNER_SESSION.to_string(),
            mode: NormalizedMode::Async,
            operation: NormalizedOperation::Single,
            identity: RunIdentity::default(),
            requested_model: ModelValue::default(),
            requested_thinking: ModelValue::default(),
            children: vec![child],
            conflicts: Vec::new(),
            late_observations: Vec::new(),
            offsets: Default::default(),
            status: "partial".to_string(),
            created_at_ms: NOW,
            updated_at_ms: NOW + 500,
        };
        save_model_evidence(&dir, &evidence).expect("save model evidence");

        let mut running = subagent_record("anvi-agent-1", "running", Some(run_id), "调研竞品定价");
        running.result_summary = None;
        let terminal = subagent_record(
            "anvi-agent-2",
            "completed",
            Some("00000000-0000-4000-8000-000000000002"),
            "整理结论",
        );
        write_agents_file(&root, &[running, terminal]);

        let snapshot = build_ui_snapshot(&dir, None, &SnapshotRequest::default());
        assert_eq!(snapshot["initialized"], json!(true));
        let subagents = snapshot["subagents"].as_array().expect("subagents array");
        assert_eq!(subagents.len(), 2);

        let live = &subagents[0];
        assert_eq!(live["agentId"], json!("anvi-agent-1"));
        assert_eq!(live["nativeObserved"], json!(true));
        assert_eq!(live["nativeState"], json!("running"));
        assert_eq!(live["model"], json!("fixture/deterministic-1"));
        assert_eq!(live["progress"]["toolCount"], json!(4));
        assert_eq!(live["progress"]["turnCount"], json!(2));
        assert_eq!(live["progress"]["currentTool"], json!("grep"));
        assert_eq!(live["progress"]["activityState"], json!("working"));
        assert_eq!(live["progress"]["recentTools"], json!(["read", "grep", "bash"]));
        assert_eq!(live["progress"]["observedAt"], json!(NOW + 500));

        let unmatched = &subagents[1];
        assert_eq!(unmatched["agentId"], json!("anvi-agent-2"));
        assert_eq!(unmatched["nativeObserved"], json!(false));
        assert!(unmatched["nativeState"].is_null());
        assert!(unmatched["progress"].is_null());

        // Corrupt native policy: the native read fails and the snapshot
        // degrades to the persisted records without erroring.
        fs::write(dir.join("pi-subagents").join("config.json"), "{")
            .expect("corrupt native config");
        let degraded = build_ui_snapshot(&dir, None, &SnapshotRequest::default());
        assert_eq!(degraded["initialized"], json!(true));
        assert!(degraded["workspaceError"].is_null());
        let rows = degraded["subagents"].as_array().expect("degraded subagents");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["agentId"], json!("anvi-agent-1"));
        assert_eq!(rows[0]["state"], json!("running"));
        assert_eq!(rows[0]["nativeObserved"], json!(false));
        assert!(rows[0]["nativeState"].is_null());
        assert!(rows[0]["model"].is_null());
        assert!(rows[0]["progress"].is_null());
    }
}
