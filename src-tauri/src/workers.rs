//! Background worker supervisor.
//!
//! The `background_worker` extension does not spawn anything: it writes a
//! request file and returns, so the turn ends and the conversation goes idle
//! while the job keeps running. This module is the other half - it owns the
//! child process, and when the child exits it wakes the conversation with the
//! report as a new turn.
//!
//! Two rules keep that from stepping on the normal path:
//!
//! * A worker never starts while a turn is running. Spawning is cheap, but the
//!   turn that asked for it is still holding the ledger; the report has to be
//!   delivered to a conversation that can take it.
//! * A wake never takes the turn a user just typed. It waits for an idle
//!   window, and if the session turns out to be busy when it tries, it stands
//!   down and retries - the user's message is never the one that fails.

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anvil_session::worker::{
    self, WakeReport, WorkerRecord, WorkerRequest, WorkerStatus,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::session::SessionState;

/// How often the queue and the children are checked.
const TICK: Duration = Duration::from_millis(400);

/// How long a finished worker waits before it may wake the conversation.
///
/// Long enough for the page to send the message the user was writing when the
/// report landed: a wake that beats the user to the turn is the one failure
/// mode this feature could inflict on normal use.
const GRACE: Duration = Duration::from_millis(1200);

/// Hard ceiling for one worker.
///
/// pi retries a provider that refuses the call without ever exiting, so a
/// worker that cannot authenticate would otherwise sit "running" forever and
/// keep one of the four queue slots. Half an hour is past any real job this
/// build expects; the report says why it stopped rather than pretending.
const WORKER_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Event emitted when the running-worker snapshot changes. The page still polls
/// `worker_overview` so elapsed time keeps moving between changes.
pub const WORKERS_EVENT: &str = "anvil://workers";

/// One in-flight background worker as the composer status needs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerOverview {
    pub id: String,
    pub session_id: String,
    pub agent: String,
    pub task: String,
    pub model: Option<String>,
    pub status: WorkerStatus,
    pub started_at: String,
    pub elapsed_ms: u64,
}

/// Running workers, optionally scoped to one conversation.
pub fn overview(session_id: Option<&str>) -> Vec<WorkerOverview> {
    let Ok(inner) = shared().lock() else {
        return Vec::new();
    };
    let mut rows: Vec<WorkerOverview> = inner
        .running
        .values()
        .filter(|running| {
            session_id.is_none_or(|wanted| running.session_id == wanted)
        })
        .map(|running| WorkerOverview {
            id: running.record.id.clone(),
            session_id: running.session_id.clone(),
            agent: running.record.agent.clone(),
            task: running.record.task.clone(),
            model: running.record.model.clone(),
            status: running.record.status,
            started_at: running.record.started_at.clone(),
            elapsed_ms: running.started.elapsed().as_millis().min(u64::MAX as u128) as u64,
        })
        .collect();
    rows.sort_by(|left, right| {
        left.started_at
            .cmp(&right.started_at)
            .then_with(|| left.id.cmp(&right.id))
    });
    rows
}

/// Snapshot for the composer's running-worker chip.
///
/// The page polls this while a worker runs; keep the supervisor lock off the
/// main event loop.
#[tauri::command]
pub async fn worker_overview(session_id: Option<String>) -> Vec<WorkerOverview> {
    tauri::async_runtime::spawn_blocking(move || overview(session_id.as_deref()))
        .await
        .unwrap_or_else(|error| {
            crate::log::error(format!(
                "workers: overview task ended unexpectedly: {error}"
            ));
            Vec::new()
        })
}

/// A worker child this process owns.
struct Running {
    child: Child,
    session_id: String,
    record: WorkerRecord,
    /// Where its request, output and result live.
    dir: PathBuf,
    /// When it was started, for the ceiling above.
    started: Instant,
}

/// A report that has not been delivered yet.
struct Pending {
    session_id: String,
    report: WakeReport,
    ready_at: Instant,
}

#[derive(Default)]
struct Inner {
    running: HashMap<String, Running>,
    pending: Vec<Pending>,
    /// Sessions with a dispatch thread in flight, so one report is not sent
    /// twice while the first attempt is still waiting for the writer lock.
    dispatching: std::collections::HashSet<String>,
}

fn shared() -> &'static Arc<Mutex<Inner>> {
    static INNER: OnceLock<Arc<Mutex<Inner>>> = OnceLock::new();
    INNER.get_or_init(|| Arc::new(Mutex::new(Inner::default())))
}

/// Start supervising. Idempotent: a second call is a no-op.
pub fn start(app: AppHandle) {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    std::thread::Builder::new()
        .name("anvil-workers".into())
        .spawn(move || run(app))
        .expect("start the worker supervisor");
}

/// Kill every child this process started.
///
/// Called from the exit path: a worker is a child of the host, not of pi, so
/// nothing else would stop it when the window closes.
pub fn shutdown() {
    let Ok(mut inner) = shared().lock() else {
        return;
    };
    for (_, mut running) in inner.running.drain() {
        // Do not let one unkillable child hold the main thread's exit handler:
        // kill, then reap with a bound and let the OS finish the job if needed.
        let _ = running.child.kill();
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline {
            match running.child.try_wait() {
                Ok(Some(_)) | Err(_) => break,
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }
    inner.pending.clear();
}

fn run(app: AppHandle) {
    let state = app.state::<SessionState>();
    let root = state.state_dir().join("workers");
    recover(&root);
    let mut last_snapshot: Option<Vec<WorkerOverview>> = None;

    loop {
        std::thread::sleep(TICK);
        let state = app.state::<SessionState>();
        scan(&state, &root);
        reap();
        let snapshot = overview(None);
        if last_snapshot.as_ref() != Some(&snapshot) {
            last_snapshot = Some(snapshot.clone());
            let _ = app.emit(WORKERS_EVENT, serde_json::json!({ "workers": snapshot }));
        }
        deliver(&app, &state);
    }
}

/// Seal workers a previous process left behind.
///
/// Their child died with the app, so "running" would be a promise nobody can
/// keep - the same rule sessions and sub-agents already follow.
fn recover(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        for mut record in worker::records(&dir) {
            if record.status.is_terminal() {
                continue;
            }
            record.status = WorkerStatus::Interrupted;
            record.error = Some("process exited during the run".into());
            record.ended_at = anvil_session::clock::now_rfc3339();
            if let Err(error) = worker::write_record(&dir, &record) {
                eprintln!("anvil: workers: could not seal {}: {error}", record.id);
            }
        }
    }
}

/// Start every request that is waiting in a conversation's queue.
fn scan(state: &SessionState, root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let native = entry.file_name().to_string_lossy().to_string();
        for (path, request) in worker::requests(&dir) {
            let Some(session_id) = session_for(state, &native) else {
                // The conversation is gone; its queue has nowhere to report to.
                let _ = std::fs::remove_file(&path);
                continue;
            };
            if worker::claim(&path, &request).is_err() {
                continue;
            }
            match spawn(&dir, &session_id, &request) {
                Ok(running) => {
                    if let Ok(mut inner) = shared().lock() {
                        inner.running.insert(request.id.clone(), running);
                    }
                }
                Err(error) => fail(&dir, &request, &session_id, &error),
            }
        }
    }
}

fn session_for(state: &SessionState, native: &str) -> Option<String> {
    state
        .with_reader(|store| {
            store
                .session_id_by_native(native)
                .map_err(|error| error.to_wire().to_string())
        })
        .ok()
        .flatten()
}

fn spawn(
    dir: &Path,
    session_id: &str,
    request: &WorkerRequest,
) -> Result<Running, String> {
    let mut command = worker::command(request, dir).map_err(|error| error.to_string())?;
    let out = File::create(dir.join(format!("out-{}.jsonl", request.id)))
        .map_err(|error| format!("worker output: {error}"))?;
    let err = File::create(dir.join(format!("err-{}.log", request.id)))
        .map_err(|error| format!("worker stderr: {error}"))?;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err));

    let started_at = anvil_session::clock::now_rfc3339();
    let record = WorkerRecord {
        id: request.id.clone(),
        agent: request.agent.clone(),
        task: request.task.clone(),
        status: WorkerStatus::Running,
        text: String::new(),
        error: None,
        model: request.model.clone(),
        exit_code: None,
        started_at,
        ended_at: String::new(),
    };
    // The record lands before the process does: a crash in between leaves a
    // "running" row that `recover` can seal, not an orphan nobody knows about.
    worker::write_record(dir, &record).map_err(|error| error.to_string())?;
    let child = command
        .spawn()
        .map_err(|error| format!("could not start {}: {error}", request.agent))?;
    Ok(Running {
        child,
        session_id: session_id.to_string(),
        record,
        dir: dir.to_path_buf(),
        started: Instant::now(),
    })
}

fn fail(dir: &Path, request: &WorkerRequest, session_id: &str, error: &str) {
    let at = anvil_session::clock::now_rfc3339();
    let record = WorkerRecord {
        id: request.id.clone(),
        agent: request.agent.clone(),
        task: request.task.clone(),
        status: WorkerStatus::Failed,
        text: String::new(),
        error: Some(error.to_string()),
        model: request.model.clone(),
        exit_code: None,
        started_at: at.clone(),
        ended_at: at,
    };
    if let Err(write) = worker::write_record(dir, &record) {
        eprintln!("anvil: workers: could not record failure: {write}");
    }
    queue(session_id, record);
}

/// Collect children that exited, and turn each into a report.
fn reap() {
    let mut finished: Vec<Running> = Vec::new();
    let mut expired: Vec<Running> = Vec::new();
    if let Ok(mut inner) = shared().lock() {
        let ids: Vec<String> = inner.running.keys().cloned().collect();
        for id in ids {
            let overdue = inner
                .running
                .get(&id)
                .is_some_and(|running| running.started.elapsed() > WORKER_TIMEOUT);
            if overdue {
                if let Some(mut running) = inner.running.remove(&id) {
                    let _ = running.child.kill();
                    expired.push(running);
                }
                continue;
            }
            let exited = match inner.running.get_mut(&id) {
                Some(running) => matches!(running.child.try_wait(), Ok(Some(_))),
                None => false,
            };
            if exited && let Some(running) = inner.running.remove(&id) {
                finished.push(running);
            }
        }
    }
    for mut running in expired {
        running.child.wait().ok();
        running.record.status = WorkerStatus::Interrupted;
        running.record.error = Some(format!(
            "worker ran longer than {} minutes and was stopped",
            WORKER_TIMEOUT.as_secs() / 60
        ));
        running.record.ended_at = anvil_session::clock::now_rfc3339();
        if let Err(error) = worker::write_record(&running.dir, &running.record) {
            eprintln!("anvil: workers: could not record the timeout: {error}");
        }
        queue(&running.session_id, running.record);
    }
    for mut running in finished {
        let dir = running.dir.clone();
        let status = running.child.wait().ok();
        let code = status.as_ref().and_then(std::process::ExitStatus::code);
        let out = std::fs::read_to_string(dir.join(format!("out-{}.jsonl", running.record.id)))
            .unwrap_or_default();
        let err = std::fs::read_to_string(dir.join(format!("err-{}.log", running.record.id)))
            .unwrap_or_default();
        let text = worker::final_text(&out);
        let failed = code.is_some_and(|code| code != 0);
        running.record.status = if failed {
            WorkerStatus::Failed
        } else {
            WorkerStatus::Completed
        };
        running.record.exit_code = code;
        running.record.text = text;
        if failed {
            let reason = worker::last_line(&err);
            running.record.error = Some(if reason.is_empty() {
                format!("worker exited with {code:?}")
            } else {
                reason
            });
        }
        running.record.ended_at = anvil_session::clock::now_rfc3339();
        if let Err(error) = worker::write_record(&dir, &running.record) {
            eprintln!("anvil: workers: could not record result: {error}");
        }
        queue(&running.session_id, running.record);
    }
}

fn queue(session_id: &str, record: WorkerRecord) {
    let report = WakeReport {
        id: record.id,
        agent: record.agent,
        task: record.task,
        status: record.status,
        text: record.text,
        error: record.error,
    };
    if let Ok(mut inner) = shared().lock() {
        inner.pending.push(Pending {
            session_id: session_id.to_string(),
            report,
            ready_at: Instant::now() + GRACE,
        });
    }
}

/// Wake one conversation per idle window.
fn deliver(app: &AppHandle, state: &SessionState) {
    let due: Vec<(usize, String, WakeReport)> = {
        let Ok(mut inner) = shared().lock() else {
            return;
        };
        // A conversation deleted while its worker ran has nobody to wake; its
        // report would otherwise sit in this list for the life of the process.
        inner.pending.retain(|item| state.is_live(&item.session_id));
        inner
            .pending
            .iter()
            .enumerate()
            .filter(|(_, item)| Instant::now() >= item.ready_at)
            .filter(|(_, item)| !inner.dispatching.contains(&item.session_id))
            .map(|(index, item)| (index, item.session_id.clone(), item.report.clone()))
            .collect()
    };

    for (index, session_id, report) in due.into_iter().rev() {
        // The user gets the first turn. A wake that arrives while they are
        // mid-sentence waits; one that arrives while they are idle does not.
        if !state.is_idle(&session_id) {
            continue;
        }
        {
            let Ok(mut inner) = shared().lock() else {
                return;
            };
            if index >= inner.pending.len() {
                continue;
            }
            inner.pending.remove(index);
            inner.dispatching.insert(session_id.clone());
        }

        let app = app.clone();
        let inner = shared().clone();
        std::thread::Builder::new()
            .name("anvil-worker-wake".into())
            .spawn(move || {
                let state = app.state::<SessionState>();
                let result = state.send_wake(&session_id, report.clone());
                if let Err(error) = result {
                    // Busy is not a failure: the user is talking, so the report
                    // waits for the next window. Anything else - a deleted
                    // conversation, a refused prompt - would retry forever, so
                    // it is logged once and dropped.
                    if error.contains("already has a run") {
                        if let Ok(mut inner) = inner.lock() {
                            inner.pending.push(Pending {
                                session_id: session_id.clone(),
                                report,
                                ready_at: Instant::now() + GRACE,
                            });
                        }
                    } else {
                        eprintln!("anvil: workers: wake {session_id}: {error}");
                    }
                }
                if let Ok(mut inner) = inner.lock() {
                    inner.dispatching.remove(&session_id);
                }
            })
            .ok();
    }
}
