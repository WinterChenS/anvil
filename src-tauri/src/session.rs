//! Session commands: the chat page's data path.
//!
//! Two SQLite connections, on purpose:
//!
//! * the **writer** owns the base `SessionService` for short lifecycle ops;
//!   each turn runs on a forked service with its own SQLite connection so a
//!   slow turn in one session never blocks opening or sending in another;
//! * the **reader** answers list/detail/event queries from a second connection.
//!
//! The ledger is WAL, so a reader sees committed rows while a run is still
//! writing. Without the second connection the UI could not stream a token: the
//! only handle to the database would be locked by the very call it is waiting
//! on.
//!
//! The UI polls the ledger instead of relying on pushed IPC events. The ledger
//! is the source of truth anyway, and a poll that arrives late still shows every
//! token, whereas a dropped event would silently lose text.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

use anvil_session::audit::{self, AuditReport};
use anvil_session::export::{ExportFormat, ExportOptions, ExportReport};
use anvil_session::native_lifecycle::{
    ControlAction, DeadlineOutcome, NativeControlReceipt, NativeControlRequest, NativeRunStatusView,
};
use anvil_session::native_subagents::{
    ApprovalAction, ApprovalLedger, ApprovalRequest, ApprovalSource, APPROVAL_MAX_TTL_MS,
    SubagentRuntimeMode,
};
use anvil_session::rail::RailView;
use anvil_session::schedule;
use anvil_session::{
    ApprovalDecision, Approvals, Cancels, CompactReport, ContextEntry, ContextRef, ContextUsage,
    Message, Steers,
    ProjectSummary, RunEvent, SessionContext, SessionDetail, SessionInput, SessionPage,
    SessionQuery, SessionService, SessionSpec, SessionSummary, Store,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

/// Folder under the workspace that holds one directory per scheduled task.
const SCHEDULE_DIR: &str = "schedules";

/// Session state shared by the commands.
pub struct SessionState {
    database: PathBuf,
    state_dir: PathBuf,
    /// The catalog holds the agent's persona. The ledger must not depend on the
    /// runtime inventory, so this is a path the host opens only when a session
    /// is created, not a shared service object.
    catalog_database: PathBuf,
    /// The Pi this install carries (ADR 0009). Set during desktop startup; read
    /// when the service is first created, which is after `setup` has run.
    pi: Mutex<Option<std::sync::Arc<anvil_catalog::runtime::bundled::BundledPi>>>,
    /// Why that runtime cannot be used. Either slot being filled means this
    /// process ships its own pi, so no turn may reach for the machine's copy.
    pi_error: Mutex<Option<String>>,
    writer: Mutex<Option<SessionService>>,
    /// Sessions claimed by a turn in this process. Two sends to the same
    /// session can race past the ledger's `status == Running` check before
    /// either commits it, so the host also claims the id here for the turn.
    inflight: Mutex<HashSet<String>>,
    reader: Mutex<Option<Store>>,
    cancels: Mutex<Option<Cancels>>,
    steers: Mutex<Option<Steers>>,
    approvals: Mutex<Option<Approvals>>,
    /// One-shot trusted-UI approval ids consumed by native sub-agent controls.
    /// In-memory on purpose: every restart requires fresh user confirmation.
    native_approvals: Mutex<ApprovalLedger>,
    init_error: Mutex<Option<String>>,
    /// Set once the connections exist. Reads and the cancel flag check this
    /// instead of the writer lock.
    ready: AtomicBool,
    /// Serialises the one-time initialisation without touching the writer lock.
    init: Mutex<()>,
    /// Set once during setup. Used only to *wake the page*, never to carry the
    /// transcript: a turn the reader did not send (a scheduled fire, a worker's
    /// wake) starts while the page is idle, and polling would not notice for
    /// another refresh. The event says "a run started"; the page still reads
    /// every token from the ledger.
    host: Mutex<Option<AppHandle>>,
}

/// Optional trusted-UI values for PI-SUBAGENT-07 controls (steer mode/message,
/// targeted child stop). Empty by default; the lifecycle layer checks switches.
#[derive(Debug, Clone, Default)]
pub(crate) struct NativeControlUiInput {
    pub mode: Option<String>,
    pub message: Option<String>,
    pub target_index: Option<u32>,
    pub child_id: Option<String>,
}

/// Releases a session's in-flight claim on every exit path (return, `?`, or
/// panic) so a failed or aborted turn never wedges the conversation.
struct TurnInFlight<'a> {
    state: &'a SessionState,
    session_id: String,
}

impl Drop for TurnInFlight<'_> {
    fn drop(&mut self) {
        if let Ok(mut inflight) = self.state.inflight.lock() {
            inflight.remove(&self.session_id);
        }
    }
}

impl SessionState {
    /// Build the state; both connections open on first use, so window creation
    /// never waits for SQLite.
    pub fn new(database: PathBuf, state_dir: PathBuf, catalog_database: PathBuf) -> Self {
        Self {
            database,
            state_dir,
            catalog_database,
            pi: Mutex::new(None),
            pi_error: Mutex::new(None),
            writer: Mutex::new(None),
            inflight: Mutex::new(HashSet::new()),
            reader: Mutex::new(None),
            cancels: Mutex::new(None),
            steers: Mutex::new(None),
            approvals: Mutex::new(None),
            native_approvals: Mutex::new(ApprovalLedger::default()),
            init_error: Mutex::new(None),
            ready: AtomicBool::new(false),
            init: Mutex::new(()),
            host: Mutex::new(None),
        }
    }

    /// The window to wake when a turn starts without the page's knowledge.
    pub(crate) fn set_host(&self, handle: AppHandle) {
        if let Ok(mut slot) = self.host.lock() {
            *slot = Some(handle);
        }
    }

    /// Adopt the runtime this install carries (ADR 0009).
    ///
    /// Both outcomes are recorded: a damaged bundle means this build still ships
    /// its own pi, so a turn has to fail with the loader's reason instead of
    /// starting whatever `pi` runs from `PATH`.
    pub fn set_pi(
        &self,
        result: &Result<std::sync::Arc<anvil_catalog::runtime::bundled::BundledPi>, String>,
    ) {
        match result {
            Ok(bundle) => {
                if let Ok(mut slot) = self.pi.lock() {
                    *slot = Some(std::sync::Arc::clone(bundle));
                }
            }
            Err(error) => {
                if let Ok(mut slot) = self.pi_error.lock() {
                    *slot = Some(error.clone());
                }
            }
        }
    }

    /// The Anvil data root (`<dataDir>`) that owns the isolated native
    /// pi-subagents policy/lifecycle tree.
    pub(crate) fn data_dir(&self) -> PathBuf {
        self.database
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    }

    /// Delegation instructions matching the active subagent runtime mode.
    /// Native mode uses Pi's own `subagent` tool (official `pi-subagents`
    /// sync/async); legacy mode keeps the same `subagent` surface without the
    /// retired custom `background_worker` extension.
    fn roster(&self, policy: &str, concurrency: u32) -> String {
        if anvil_session::native_subagents::read_mode(&self.data_dir())
            == SubagentRuntimeMode::Native
        {
            crate::subagents::native_roster_for(policy, concurrency)
        } else {
            crate::subagents::roster_for(policy, concurrency)
        }
    }

    /// Enabled `pi` models from the live host catalog, used to validate
    /// explicit per-task model/thinking before any generic subagent starts.
    pub(crate) fn native_model_catalog(&self) -> Vec<anvil_session::subagents::ModelCatalogEntry> {
        native_model_catalog(&self.catalog_database)
    }

    /// The enabled `pi` default model's provider-qualified id from the live
    /// host catalog, used only as the browser-operator fallback when Pi's own
    /// settings/models.json declare no default.
    pub(crate) fn native_model_catalog_default(&self) -> Option<String> {
        native_model_catalog_default(&self.catalog_database)
    }

    /// Reject a session id that is not in the ledger before any native status
    /// or control read. This keeps "invalid target / non-session" explicit
    /// instead of looking like an empty native run list.
    fn require_session(&self, session_id: &str) -> Result<(), String> {
        if session_id.trim().is_empty() {
            return Err("session id must not be empty".to_string());
        }
        self.with_reader(|store| match store.session(session_id) {
            Ok(_) => Ok(()),
            Err(_) => Err(format!("session {session_id:?} does not exist")),
        })
    }

    /// Execute one trusted-UI native control from the main window. The approval
    /// is built here from the UI's one-shot id; model/web/child output has no
    /// path to this command, and the lifecycle layer re-validates owner,
    /// state, deadline, quota and the confirmation flag.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn native_control(
        &self,
        session_id: &str,
        run_id: &str,
        action: &str,
        approval_id: &str,
        confirm: bool,
        new_run_id: Option<&str>,
    ) -> Result<NativeControlReceipt, String> {
        self.native_control_with(
            session_id,
            run_id,
            action,
            approval_id,
            confirm,
            new_run_id,
            NativeControlUiInput::default(),
        )
    }

    /// Trusted-UI control with the PI-SUBAGENT-07 optional steer/targeted-stop
    /// inputs. All capability switches remain default off in the lifecycle
    /// layer; this method only forwards explicit UI values.
    pub(crate) fn native_control_with(
        &self,
        session_id: &str,
        run_id: &str,
        action: &str,
        approval_id: &str,
        confirm: bool,
        new_run_id: Option<&str>,
        input: NativeControlUiInput,
    ) -> Result<NativeControlReceipt, String> {
        self.require_session(session_id)?;
        let session_model = self
            .with_reader(|store| {
                store
                    .session(session_id)
                    .map(|summary| summary.model)
                    .map_err(|_| format!("session {session_id:?} does not exist"))
            })
            .unwrap_or_default();
        let control_action = match action {
            "stop" => ControlAction::Stop,
            "interrupt" => ControlAction::Interrupt,
            "resume" => ControlAction::Resume,
            "steer" => ControlAction::Steer,
            other => {
                return Err(format!(
                    "invalid native control action {other:?}; expected stop, interrupt or resume (steer is refused)"
                ));
            }
        };
        let approval_action = match control_action {
            ControlAction::Stop | ControlAction::Interrupt => ApprovalAction::StopRun,
            ControlAction::Resume => ApprovalAction::ResumeRun,
            ControlAction::Steer => ApprovalAction::SteerRun,
        };
        if approval_id.trim().is_empty()
            || approval_id.len() > 200
            || approval_id.chars().any(char::is_control)
        {
            return Err(
                "native control requires a non-empty trusted-UI approval id (one-shot)".to_string(),
            );
        }
        let now = anvil_session::native_lifecycle::now_unix_ms();
        let approval = ApprovalRequest {
            id: approval_id.to_string(),
            session_id: session_id.to_string(),
            action: approval_action,
            target: run_id.to_string(),
            issued_at_ms: now,
            expires_at_ms: now.saturating_add(APPROVAL_MAX_TTL_MS),
            source: ApprovalSource::UserUi,
        };
        let request = NativeControlRequest {
            approval,
            action: control_action,
            run_id: run_id.to_string(),
            new_run_id: new_run_id.map(str::to_string),
            requested_agents: None,
            requested_timeout_ms: None,
            mode: input.mode,
            message: input.message,
            target_index: input.target_index,
            child_id: input.child_id,
        };
        let data_dir = self.data_dir();
        let bundle = self.bundled_pi();
        let host = anvil_session::native_lifecycle::NativeControlHost {
            bundle: bundle.as_deref(),
            parent_model: (!session_model.trim().is_empty()).then_some(session_model),
            catalog: native_model_catalog(&self.catalog_database),
        };
        let mut ledger = self
            .native_approvals
            .lock()
            .map_err(|_| "session: native approval lock poisoned".to_string())?;
        anvil_session::native_lifecycle::control_session_run_with(
            &data_dir,
            session_id,
            &request,
            confirm,
            now,
            std::time::Duration::from_millis(
                anvil_session::native_lifecycle::DEFAULT_TERMINATION_GRACE_MS,
            ),
            &mut ledger,
            &host,
        )
    }

    /// One automatic observer tick for every session that owns native runs:
    /// observe live async runs from bounded artifacts, enforce host deadlines,
    /// and return at most one host wake per terminal run. Delivery is performed
    /// by the observer loop through [`Self::deliver_native_wake`], which keeps
    /// the user's turn when the session is busy and never replays a report.
    pub(crate) fn native_lifecycle_tick(
        &self,
    ) -> Result<Vec<(String, anvil_session::worker::WakeReport)>, String> {
        let data_dir = self.data_dir();
        if anvil_session::native_subagents::read_mode(&data_dir) != SubagentRuntimeMode::Native {
            return Ok(Vec::new());
        }
        let bindings = anvil_session::native_lifecycle::list_bindings(&data_dir)?;
        let mut owners: BTreeSet<String> = BTreeSet::new();
        for binding in bindings {
            // PI-SUBAGENT-08: Super Bot generic subagent bindings are owned and
            // ticked by the Super Bot observer, not the ordinary chat observer.
            if !binding.owner_session.trim().is_empty()
                && !binding.owner_session.starts_with("superbot:")
            {
                owners.insert(binding.owner_session);
            }
        }
        let now = anvil_session::native_lifecycle::now_unix_ms();
        let grace = std::time::Duration::from_millis(
            anvil_session::native_lifecycle::DEFAULT_TERMINATION_GRACE_MS,
        );
        let mut wakes = Vec::new();
        for owner in owners {
            // Claiming a host wake consumes the one-time delivery ledger, so
            // the claim is only allowed while the owner can take the wake:
            // alive, idle in the ledger and with no turn in flight. A busy
            // session keeps the user's turn; the ledger stays unclaimed and the
            // next tick retries instead of dropping the report.
            let session_open = self.native_wake_claimable(&owner);
            let tick = anvil_session::native_lifecycle::tick_session_lifecycle(
                &data_dir,
                &owner,
                now,
                session_open,
                grace,
            )?;
            for error in tick.errors {
                eprintln!("anvil: native observer: {owner}: {error}");
            }
            let mut cancel_turn = false;
            for outcome in tick.deadline_outcomes {
                if let DeadlineOutcome::SyncCancelTurn { run_id } = outcome {
                    eprintln!(
                        "anvil: native observer: sync native run {run_id} exceeded its host deadline; cancelling the owning session turn"
                    );
                    cancel_turn = true;
                }
            }
            if cancel_turn {
                let _ = self.abort(&owner);
            }
            for wake in tick.wakes {
                wakes.push((owner.clone(), wake.report));
            }
        }
        Ok(wakes)
    }

    /// The bundled runtime, when startup loaded one.
    pub fn bundled_pi(
        &self,
    ) -> Option<std::sync::Arc<anvil_catalog::runtime::bundled::BundledPi>> {
        self.pi.lock().ok().and_then(|slot| slot.clone())
    }

    /// Why the bundled runtime is unusable, when startup tried and failed.
    pub fn pi_failure(&self) -> Option<String> {
        self.pi_error.lock().ok().and_then(|slot| slot.clone())
    }

    /// Path of the ledger (for the startup log line).
    pub fn database(&self) -> &Path {
        &self.database
    }

    /// The persona catalog, read alongside the ledger by the workbench view.
    pub fn catalog_database(&self) -> &Path {
        &self.catalog_database
    }

    /// Where exports land: beside the ledger, so both live on the data drive
    /// and both are covered by the same backup.
    fn export_dir(&self) -> PathBuf {
        self.database
            .parent()
            .map(|dir| dir.join("exports"))
            .unwrap_or_else(|| PathBuf::from("exports"))
    }

    fn fail(&self, message: String) -> String {
        if let Ok(mut slot) = self.init_error.lock() {
            *slot = Some(message.clone());
        }
        message
    }

    fn ensure(&self) -> Result<(), String> {
        if let Some(error) = self.init_error.lock().ok().and_then(|slot| slot.clone()) {
            return Err(error);
        }
        if self.ready.load(Ordering::Acquire) {
            return Ok(());
        }
        // Initialisation needs the writer, but only until the service exists.
        // Taking the writer lock on *every* call made a running turn block the
        // history list, the session detail read and the stop button: `send`
        // holds that lock for the whole turn, which is minutes.
        let _guard = self
            .init
            .lock()
            .map_err(|_| "session: init lock poisoned".to_string())?;
        if self.ready.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut writer = self
            .writer
            .lock()
            .map_err(|_| "session: state lock poisoned".to_string())?;
        if writer.is_some() {
            self.ready.store(true, Ordering::Release);
            return Ok(());
        }

        let store = Store::open(&self.database).map_err(|error| {
            self.fail(format!(
                "session: open {}: {error}",
                self.database.display()
            ))
        })?;
        let reader = Store::open(&self.database)
            .map_err(|error| self.fail(format!("session: open reader: {error}")))?;
        // The registry carries the runtime this build runs. For a bundled
        // install that is `node <cli>` with the data root pinned; for a damaged
        // one it is an adapter that refuses every turn with the loader's reason;
        // only a development host falls back to whatever `pi` PATH offers.
        let data_dir = self
            .database
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let subagent_mode = anvil_session::native_subagents::read_mode(&data_dir);
        let registry = if subagent_mode == anvil_session::native_subagents::SubagentRuntimeMode::Native {
            // PI-SUBAGENT-04 restart reconciliation: a binding left pending,
            // running or unknown by the previous host process is marked
            // interrupted and requires explicit user action; nothing is ever
            // auto-resumed, replayed or spawned here.
            if let Err(error) = anvil_session::native_lifecycle::reconcile_after_restart(
                &data_dir,
                anvil_session::native_lifecycle::now_unix_ms(),
            ) {
                eprintln!("anvil: session: native lifecycle restart reconciliation failed closed: {error}");
            }
            // PI-SUBAGENT-06 wires the isolated native adapter and automatic
            // host projection behind the native switch (default native on the
            // verified platform). Platform, switch, policy and lifecycle gate
            // failures keep the session registry an `unavailable` adapter with
            // the documented fail-closed reason and no silent legacy fallback.
            let reason = anvil_session::native_subagents::execution_block_reason(&data_dir);
            if anvil_session::native_subagents::native_execution_enabled()
                && anvil_session::native_subagents::native_platform_supported()
            {
                match self.bundled_pi() {
                    Some(bundle) => {
                        match anvil_session::native_lifecycle::lifecycle_gate(
                            &bundle, &data_dir,
                        ) {
                            Ok(_gate) => {
                                let catalog = native_model_catalog(&self.catalog_database);
                                anvil_session::default_registry_with_pi(std::sync::Arc::new(
                                    anvil_session::adapters::pi::PiAdapter::bundled_native(
                                        (*bundle).clone(),
                                        data_dir.clone(),
                                        catalog,
                                    ),
                                ))
                            }
                            Err(error) => anvil_session::default_registry_with_pi(
                                std::sync::Arc::new(
                                    anvil_session::adapters::pi::PiAdapter::unavailable(format!(
                                        "{reason}; native lifecycle gate failed: {error}"
                                    )),
                                ),
                            ),
                        }
                    }
                    None => {
                        let detail = self
                            .pi_failure()
                            .map(|error| format!(": {error}"))
                            .unwrap_or_default();
                        anvil_session::default_registry_with_pi(std::sync::Arc::new(
                            anvil_session::adapters::pi::PiAdapter::unavailable(format!(
                                "{reason}; bundled Pi runtime is unavailable{detail}"
                            )),
                        ))
                    }
                }
            } else {
                anvil_session::default_registry_with_pi(std::sync::Arc::new(
                    anvil_session::adapters::pi::PiAdapter::unavailable(reason),
                ))
            }
        } else {
            match (self.bundled_pi(), self.pi_failure()) {
                (Some(bundle), _) => anvil_session::default_registry_with_pi(std::sync::Arc::new(
                    anvil_session::adapters::pi::PiAdapter::bundled((*bundle).clone()),
                )),
                (None, Some(reason)) => anvil_session::default_registry_with_pi(std::sync::Arc::new(
                    anvil_session::adapters::pi::PiAdapter::unavailable(reason),
                )),
                (None, None) => anvil_session::default_registry(),
            }
        };
        let mut service = SessionService::new(
            store,
            registry,
            SessionContext {
                state_dir: self.state_dir.clone(),
                // No deadline: a turn ends when the runtime finishes, fails,
                // or the user stops it. A fixed budget cut long tool-using
                // turns mid-answer with "did not finish within 300s".
                run_timeout: None,
            },
        );
        // A run interrupted by the previous process is `failed`, not `running`:
        // otherwise the first send after a restart would be refused forever.
        let recovered = service
            .recover()
            .map_err(|error| self.fail(format!("session: recover: {error}")))?;
        if recovered > 0 {
            eprintln!("anvil: session: {recovered} interrupted run(s) marked failed");
        }
        if let Some(handle) = self.host.lock().ok().and_then(|slot| slot.clone()) {
            let started_handle = handle.clone();
            service.set_run_started(std::sync::Arc::new(
                move |session_id: &str, run_id: &str| {
                    let _ = started_handle.emit(
                        "anvil://run-started",
                        serde_json::json!({ "sessionId": session_id, "runId": run_id }),
                    );
                },
            ));
            // One terminal hook for every caller: ordinary chat, scheduled
            // fires, DingTalk channel turns and worker wakes all finish here.
            // Read the title through the reader connection, never the writer
            // lock the running turn holds, and never let a notification problem
            // feed back into the turn result.
            service.set_run_finished(std::sync::Arc::new(
                move |session_id: &str, run_id: &str, status, error, final_text| {
                    let Some(host) = handle.try_state::<crate::state::HostState>() else {
                        return;
                    };
                    // The shared notification path applies both the
                    // `notifyOnCompletion` preference and the foreground window
                    // gate, so focused/hidden/minimized window handling lives in
                    // one place with Super Bot replies.
                    let preferences = host.config.preferences.snapshot();
                    let title = handle
                        .try_state::<SessionState>()
                        .and_then(|state| {
                            state
                                .with_reader(|store| {
                                    store
                                        .session(session_id)
                                        .map(|session| session.title)
                                        .map_err(|error| error.to_wire().to_string())
                                })
                                .ok()
                        })
                        .unwrap_or_default();
                    crate::notifications::notify_run_finished(
                        &handle,
                        &title,
                        run_id,
                        status,
                        error,
                        final_text,
                        &preferences.language,
                        preferences.notify_on_completion,
                        &host.config.log,
                    );
                },
            ));
        }
        let cancels = service.cancels();
        let steers = service.steers();
        let approvals = service.approvals();
        if let Ok(mut slot) = self.reader.lock() {
            *slot = Some(reader);
        }
        if let Ok(mut slot) = self.cancels.lock() {
            *slot = Some(cancels);
        }
        if let Ok(mut slot) = self.steers.lock() {
            *slot = Some(steers);
        }
        if let Ok(mut slot) = self.approvals.lock() {
            *slot = Some(approvals);
        }
        *writer = Some(service);
        self.ready.store(true, Ordering::Release);
        Ok(())
    }

    pub(crate) fn with_writer<T>(
        &self,
        action: impl FnOnce(&mut SessionService) -> Result<T, String>,
    ) -> Result<T, String> {
        self.ensure()?;
        let mut guard: MutexGuard<'_, Option<SessionService>> = self
            .writer
            .lock()
            .map_err(|_| "session: state lock poisoned".to_string())?;
        let service = guard
            .as_mut()
            .ok_or_else(|| "session: service is not initialised".to_string())?;
        action(service)
    }

    /// Claim a session for one turn, rejecting a second concurrent send with
    /// the same wire error the service uses for a busy session.
    fn claim_turn(&self, session_id: &str) -> Result<TurnInFlight<'_>, String> {
        let mut inflight = self
            .inflight
            .lock()
            .map_err(|_| "session: inflight lock poisoned".to_string())?;
        if !inflight.insert(session_id.to_string()) {
            return Err(anvil_session::Error::Rejected(format!(
                "session {session_id:?} already has a run in flight"
            ))
            .to_wire()
            .to_string());
        }
        Ok(TurnInFlight {
            state: self,
            session_id: session_id.to_string(),
        })
    }

    /// A service for one turn, on its own SQLite connection and sharing the
    /// base service's cancel/steer/approval/run-started handles. The writer
    /// lock is held only long enough to clone those handles, never for the
    /// turn itself: otherwise opening or sending in another conversation waits
    /// behind a turn that may run for minutes.
    fn turn_service(&self) -> Result<SessionService, String> {
        self.ensure()?;
        let store = Store::open(&self.database).map_err(|error| {
            format!(
                "session: open turn store {}: {error}",
                self.database.display()
            )
        })?;
        let guard = self
            .writer
            .lock()
            .map_err(|_| "session: state lock poisoned".to_string())?;
        let base = guard
            .as_ref()
            .ok_or_else(|| "session: service is not initialised".to_string())?;
        Ok(base.fork_with_store(store))
    }

    pub(crate) fn with_reader<T>(
        &self,
        action: impl FnOnce(&Store) -> Result<T, String>,
    ) -> Result<T, String> {
        self.ensure()?;
        let guard = self
            .reader
            .lock()
            .map_err(|_| "session: reader lock poisoned".to_string())?;
        let store = guard
            .as_ref()
            .ok_or_else(|| "session: reader is not initialised".to_string())?;
        action(store)
    }

    /// The saved agent and the skill paths it mounts.
    ///
    /// Skill names are what the page stores; pi needs the actual files, and
    /// those live in the catalog's skill inventory, so resolution happens here
    /// (on the machine that will run the process) rather than in React.
    fn agent_config(
        &self,
        agent_id: &str,
    ) -> Result<(anvil_catalog::model::AgentRecord, Vec<String>), String> {
        let store = anvil_catalog::Store::open(&self.catalog_database).map_err(|error| {
            format!(
                "agent: open catalog {}: {error}",
                self.catalog_database.display()
            )
        })?;
        let agent = store
            .agent(agent_id)
            .map_err(|error| format!("agent: read catalog: {error}"))?
            .ok_or_else(|| format!("agent {agent_id} is not in the catalog"))?;
        let wanted: std::collections::HashSet<&str> =
            agent.skills.iter().map(String::as_str).collect();
        let skills = store
            .skills()
            .map_err(|error| format!("agent: read skills: {error}"))?
            .into_iter()
            .filter(|skill| {
                skill.runtime_id == agent.runtime_id && wanted.contains(skill.name.as_str())
            })
            .map(|skill| skill.path)
            .collect();
        Ok((agent, skills))
    }

    /// The name, runtime and model a saved agent runs as.
    ///
    /// The schedule table stores these beside the id so a row still explains
    /// itself after the agent is renamed; this is the single place that reads
    /// them from the catalog, so the two can never disagree at creation time.
    pub(crate) fn agent_target(&self, agent_id: &str) -> Result<(String, String, String), String> {
        let (agent, _) = self.agent_config(agent_id)?;
        Ok((agent.name, agent.runtime_id, agent.model_id))
    }

    /// Open a session for a schedule: the agent's persona, its own directory.
    ///
    /// A scheduled run has no composer, so it must not inherit a project from
    /// whatever the user last had open; the service gives it an isolated
    /// directory under the workspace root when `cwd` is empty.
    pub(crate) fn open_scheduled(
        &self,
        agent_id: &str,
        schedule_id: &str,
        title: &str,
    ) -> Result<SessionSummary, String> {
        let (agent, skills) = self.agent_config(agent_id)?;
        let memory = if agent.memory {
            self.memory_prompt(&agent)?
        } else {
            String::new()
        };
        let roster = self.roster(&agent.delegation_policy, agent.concurrency);
        let notes = join_notes(&self.memory_notes(), &roster);
        let cwd = self.schedule_workspace(schedule_id, title)?;
        let spec = spec_for_agent(
            agent,
            skills,
            memory,
            cwd,
            Some(title.to_string()),
            &notes,
        );
        self.with_writer(|service| {
            service
                .open(&spec)
                .map_err(|error| error.to_wire().to_string())
        })
    }

    /// The directory a schedule's runs share.
    ///
    /// A scheduled task is one task run many times: every fire is its own
    /// conversation, but they all work in one folder — and that folder is the
    /// schedule's name, not a session id. Without this each fire landed in a
    /// fresh `<workspace>/anvil-<timestamp>` directory, so a file one run wrote
    /// was invisible to the next.
    ///
    /// The folder is remembered through the ledger (the last fire's project
    /// path), so renaming a schedule keeps its history in the directory it
    /// already has instead of starting a second one. The name is the whole
    /// identity of the folder, so two schedules deliberately named the same
    /// thing run in the same place.
    fn schedule_workspace(&self, schedule_id: &str, name: &str) -> Result<String, String> {
        let root = self.state_dir.join(SCHEDULE_DIR);
        let previous = self.with_reader(|store| {
            schedule::last_workspace(store.raw(), schedule_id)
                .map_err(|error| error.to_wire().to_string())
        })?;
        if let Some(path) = previous {
            let path = PathBuf::from(path);
            // Only a folder this app made is reused; a user's project is not
            // ours to keep writing into just because a schedule ran there once.
            if path.starts_with(&root) && path.is_dir() {
                return Ok(path.to_string_lossy().into_owned());
            }
        }
        let dir = root.join(schedule::directory_name(name));
        std::fs::create_dir_all(&dir)
            .map_err(|error| format!("create schedule dir {}: {error}", dir.display()))?;
        Ok(dir.to_string_lossy().into_owned())
    }

    /// 用户长期记忆 as a prompt block, honouring the 注入 switch.
    ///
    /// Read straight from the ledger on every open: a memory the user deleted a
    /// second ago must not survive in a running session's persona.
    pub(crate) fn memory_notes(&self) -> String {
        let settings = match self.with_reader(|store| {
            store
                .memory_settings()
                .map_err(|error| error.to_wire().to_string())
        }) {
            Ok(settings) => settings,
            Err(_) => return String::new(),
        };
        if !settings.inject {
            return String::new();
        }
        let rows = match self.with_reader(|store| {
            store
                .memories(Some("user"), None)
                .map_err(|error| error.to_wire().to_string())
        }) {
            Ok(rows) => rows,
            Err(_) => return String::new(),
        };
        anvil_session::memory::prompt_block(&rows, anvil_session::memory::PROMPT_BUDGET)
    }

    /// Cross-session memory is a short block of the agent's own past conclusions.
    /// Truncation is by characters, never by byte index into UTF-8.
    ///
    /// The ledger files a session under the agent's *slug* (what `open` writes),
    /// the catalog is read by *id*, and a chat started from the model picker
    /// stores the empty id when it runs the built-in agent. Asking for only one
    /// of those made the switch look dead: the block was always empty.
    fn memory_prompt(&self, agent: &anvil_catalog::model::AgentRecord) -> Result<String, String> {
        let names = anvil_session::model::agent_memory_names(&agent.id, &agent.slug, agent.is_default);
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let entries = self.with_reader(|store| {
            store
                .agent_memory(&names, 3)
                .map_err(|error| error.to_wire().to_string())
        })?;
        if entries.is_empty() {
            return Ok(String::new());
        }
        let mut text =
            String::from("以下是此 Agent 近期会话留下的结论摘要；仅供回忆，未经本次会话复核：\n");
        for (title, preview) in entries {
            let short: String = preview.chars().take(240).collect();
            let name: String = title.chars().take(80).collect();
            text.push_str("- ");
            text.push_str(&name);
            text.push('：');
            text.push_str(&short);
            text.push('\n');
        }
        Ok(text)
    }

    /// Answer a pending approval without touching the writer lock.
    fn resolve_approval(
        &self,
        session_id: &str,
        approval_id: &str,
        decision: ApprovalDecision,
    ) -> Result<(), String> {
        self.ensure()?;
        let guard = self
            .approvals
            .lock()
            .map_err(|_| "session: approval lock poisoned".to_string())?;
        guard
            .as_ref()
            .ok_or_else(|| "session: approvals are not initialised".to_string())?
            .resolve(session_id, approval_id, decision)
            .map_err(|error| error.to_wire().to_string())
    }

    /// The runtime's own context-window estimate for one session.
    fn context_usage(&self, session_id: &str) -> Result<Option<ContextUsage>, String> {
        self.with_writer(|service| {
            service
                .context_usage(session_id)
                .map_err(|error| error.to_wire().to_string())
        })
    }

    /// Write a message into the turn that is streaming right now.
    ///
    /// Deliberately outside the writer lock for the same reason as `abort`: the
    /// run holds that lock for its whole duration, so a steer queued behind it
    /// would arrive after the answer it was meant to change.
    pub(crate) fn steer(
        &self,
        session_id: &str,
        text: &str,
        context: &[ContextRef],
    ) -> Result<bool, String> {
        self.ensure()?;
        let guard = self
            .steers
            .lock()
            .map_err(|_| "session: steer lock poisoned".to_string())?;
        guard
            .as_ref()
            .ok_or_else(|| "session: steers are not initialised".to_string())?
            .steer(session_id, text, context)
            .map_err(|error| error.to_wire().to_string())
    }

    /// Flip the cancel flag for one session without touching the writer lock.
    pub(crate) fn abort(&self, session_id: &str) -> Result<bool, String> {
        self.ensure()?;
        let guard = self
            .cancels
            .lock()
            .map_err(|_| "session: cancel lock poisoned".to_string())?;
        Ok(guard
            .as_ref()
            .map(|cancels| cancels.cancel(session_id))
            .unwrap_or(false))
    }

    /// Ask every in-flight run to stop, cooperatively.
    ///
    /// Called on `RunEvent::Exit`. This must not call `ensure()`: shutdown can
    /// happen before the service ever opened (a window closed on the welcome
    /// screen), and forcing a SQLite open during teardown only adds a path that
    /// can panic. A not-yet-initialised `cancels` slot simply means nothing was
    /// running to stop.
    pub fn shutdown(&self) {
        let count = self
            .cancels
            .lock()
            .map(|guard| {
                guard
                    .as_ref()
                    .map(|cancels| cancels.cancel_all())
                    .unwrap_or(0)
            })
            .unwrap_or(0);
        if count > 0 {
            eprintln!("anvil: session: asked {count} running run(s) to stop");
        }
    }

    /// Directories the catalog currently lists as skill roots.
    ///
    /// A missing or not-yet-scanned catalog simply yields no roots: the chat
    /// still works, and an `@skill` reference is refused rather than silently
    /// reading an arbitrary path.
    fn skill_roots(&self) -> Vec<PathBuf> {
        let Ok(store) = anvil_catalog::Store::open(&self.catalog_database) else {
            return Vec::new();
        };
        let Ok(skills) = store.skills() else {
            return Vec::new();
        };
        let mut roots: Vec<PathBuf> = Vec::new();
        for skill in skills {
            let root = PathBuf::from(&skill.root);
            if !root.as_os_str().is_empty() && !roots.contains(&root) {
                roots.push(root);
            }
        }
        roots
    }

    /// Deliver a PI-SUBAGENT-04 native completion report as a non-user wake
    /// turn, only when the owner session is still alive and idle. A closed,
    /// deleted, cancelled or busy session keeps the user's turn: the report is
    /// never injected over new input and never replayed (the one-time delivery
    /// ledger has already recorded the attempt).
    pub(crate) fn deliver_native_wake(
        &self,
        session_id: &str,
        report: anvil_session::worker::WakeReport,
    ) -> Result<(), String> {
        let started = std::time::Instant::now();
        let result = self.deliver_native_wake_turn(session_id, report);
        self.log_turn(session_id, &result, started.elapsed());
        result.map(|_| ())
    }

    fn deliver_native_wake_turn(
        &self,
        session_id: &str,
        report: anvil_session::worker::WakeReport,
    ) -> Result<SendReport, String> {
        if !self.is_live(session_id) {
            return Err(format!(
                "native wake: owner session {session_id:?} no longer exists; report not delivered"
            ));
        }
        if !self.is_idle(session_id) {
            return Err(format!(
                "native wake: session {session_id:?} already has a run in flight; the user keeps the turn and no wake is injected"
            ));
        }
        self.send_wake(session_id, report)
    }

    /// Drop the last turn's report into the conversation as a new turn.
    ///
    /// Called by the worker supervisor, never by the page: a wake is a turn the
    /// user did not type. Like `send`, it runs on its own forked service rather
    /// than holding the writer lock for the whole turn.
    pub(crate) fn send_wake(
        &self,
        session_id: &str,
        report: anvil_session::worker::WakeReport,
    ) -> Result<SendReport, String> {
        let _inflight = self.claim_turn(session_id)?;
        let roots = self.skill_roots();
        let mut service = self.turn_service()?;
        service.set_skill_roots(roots);
        let outcome = service
            .send_wake(session_id, report)
            .map_err(|error| error.to_wire().to_string())?;
        Ok(SendReport {
            run_id: outcome.run.id,
            status: outcome.run.status.as_str().to_string(),
            error: outcome.run.error,
            message: outcome.message,
            event_count: outcome.event_count,
        })
    }

    /// Whether a conversation can take a new turn right now.
    ///
    /// Read-only on purpose: the writer lock is held for the whole of a running
    /// turn, so asking it here would block the supervisor behind the very turn
    /// it is trying not to interrupt.
    pub(crate) fn is_idle(&self, session_id: &str) -> bool {
        self.with_reader(|store| {
            store
                .session(session_id)
                .map(|session| session.status != anvil_session::model::SessionStatus::Running)
                .map_err(|error| error.to_wire().to_string())
        })
        .unwrap_or(false)
    }

    /// Whether a conversation still exists; a deleted one is not woken.
    pub(crate) fn is_live(&self, session_id: &str) -> bool {
        self.with_reader(|store| Ok(store.session(session_id).is_ok()))
            .unwrap_or(false)
    }

    /// Whether the one-time host wake ledger may be claimed for this session:
    /// the owner must still exist, be idle in the ledger and have no turn
    /// claimed in flight. Anything else keeps the user's turn and leaves the
    /// ledger untouched for a later tick.
    pub(crate) fn native_wake_claimable(&self, session_id: &str) -> bool {
        if !self.is_live(session_id) || !self.is_idle(session_id) {
            return false;
        }
        self.inflight
            .lock()
            .map(|inflight| !inflight.contains(session_id))
            .unwrap_or(false)
    }

    /// Root of the runtime files. Background workers queue under it.
    pub(crate) fn state_dir(&self) -> &Path {
        &self.state_dir
    }

/// Open a conversation for a background turn.
///
/// `session_open` needs the runtime and model the composer is showing; a worker
/// has no composer. The catalog's default agent supplies both, and the rest is
/// the same spec a page would build — no persona, because a notes turn is not a
/// conversation with the user.
pub(crate) fn open_for_task(
    &self,
    runtime_id: String,
    model_id: String,
    cwd: String,
    title: Option<String>,
) -> Result<SessionSummary, String> {
    self.with_writer(|service| {
        let roster = self.roster("auto", 4);
        let spec = model_spec(runtime_id, model_id, cwd, title, &roster);
        service.open(&spec).map_err(|error| error.to_wire().to_string())
    })
}

/// Open a conversation as a saved agent, for a background turn.
///
/// The agent path is the one that works when the catalog's default agent has no
/// model of its own — a runtime that picks its model internally (Pi does). Passing
/// that empty model to [`SessionState::open_for_task`] produced runtime `""` and a
/// failed notes turn.
pub(crate) fn open_for_agent(
    &self,
    agent_id: &str,
    cwd: String,
    title: Option<String>,
) -> Result<SessionSummary, String> {
    let (agent, skills) = self.agent_config(agent_id)?;
    let memory = if agent.memory {
        self.memory_prompt(&agent)?
    } else {
        String::new()
    };
    let roster = self.roster(&agent.delegation_policy, agent.concurrency);
    let notes = join_notes(&self.memory_notes(), &roster);
    let spec = spec_for_agent(agent, skills, memory, cwd, title, &notes);
    self.with_writer(|service| {
        service
            .open(&spec)
            .map_err(|error| error.to_wire().to_string())
    })
}

    pub(crate) fn send(
        &self,
        session_id: &str,
        text: &str,
        context: Vec<ContextRef>,
        permission: Option<String>,
        thinking: Option<String>,
    ) -> Result<SendReport, String> {
        let started = std::time::Instant::now();
        let result = self.send_turn(session_id, text, context, permission, thinking);
        self.log_turn(session_id, &result, started.elapsed());
        result
    }

    /// SUPERBOT-APP: guarded dispatch into an existing conversation.
    ///
    /// The caller binds the session's latest `seq` at preparation time. This
    /// method claims the session's in-flight slot first, then checks the live
    /// status and sequence inside that claim, and finally sends with the
    /// read-only permission plan. A user message that landed after preparation
    /// (or a run already in flight) is refused so the caller can ask again;
    /// no implicit prompt text is prepended or altered. Existing send paths
    /// keep their original semantics.
    pub(crate) fn dispatch_existing_guarded(
        &self,
        session_id: &str,
        text: &str,
        expected_seq: i64,
    ) -> Result<SendReport, String> {
        let started = std::time::Instant::now();
        let result = self.dispatch_existing_guarded_turn(session_id, text, expected_seq);
        self.log_turn(session_id, &result, started.elapsed());
        result
    }

    fn dispatch_existing_guarded_turn(
        &self,
        session_id: &str,
        text: &str,
        expected_seq: i64,
    ) -> Result<SendReport, String> {
        if expected_seq < 0 {
            return Err("superbot: expected session sequence is invalid".to_string());
        }
        if text.trim().is_empty() {
            return Err("superbot: an empty task cannot be sent".to_string());
        }
        let _inflight = self.claim_turn(session_id)?;
        let current_seq = self.with_reader(|store| {
            let summary = store
                .session(session_id)
                .map_err(|error| error.to_wire().to_string())?;
            if summary.archived {
                return Err(format!("session {session_id:?} is archived"));
            }
            if summary.status == anvil_session::model::SessionStatus::Running {
                return Err(anvil_session::Error::Rejected(format!(
                    "session {session_id:?} already has a run in flight"
                ))
                .to_wire()
                .to_string());
            }
            store
                .latest_seq(session_id)
                .map_err(|error| error.to_wire().to_string())
        })?;
        if current_seq != expected_seq {
            return Err(format!(
                "session {session_id:?} changed since it was prepared (expected seq {expected_seq}, current seq {current_seq}); confirm again"
            ));
        }
        let roots = self.skill_roots();
        let mut service = self.turn_service()?;
        service.set_skill_roots(roots);
        let outcome = service
            .send_with(
                session_id,
                &SessionInput {
                    prompt: text.to_string(),
                    context: Vec::new(),
                    permission: Some("readonly".to_string()),
                    thinking: None,
                    wake: None,
                },
            )
            .map_err(|error| error.to_wire().to_string())?;
        Ok(SendReport {
            run_id: outcome.run.id,
            status: outcome.run.status.as_str().to_string(),
            error: outcome.run.error,
            message: outcome.message,
            event_count: outcome.event_count,
        })
    }

    fn send_turn(
        &self,
        session_id: &str,
        text: &str,
        context: Vec<ContextRef>,
        permission: Option<String>,
        thinking: Option<String>,
    ) -> Result<SendReport, String> {
        let _inflight = self.claim_turn(session_id)?;
        let roots = self.skill_roots();
        let mut service = self.turn_service()?;
        // Picked up on every turn so a skill installed after the window
        // opened is usable without restarting the app.
        service.set_skill_roots(roots);
        let outcome = service
            .send_with(
                session_id,
                &SessionInput {
                    prompt: text.to_string(),
                    context,
                    permission,
                    thinking,
                    wake: None,
                },
            )
            .map_err(|error| error.to_wire().to_string())?;
        Ok(SendReport {
            run_id: outcome.run.id,
            status: outcome.run.status.as_str().to_string(),
            error: outcome.run.error,
            message: outcome.message,
            event_count: outcome.event_count,
        })
    }

    /// One line per turn in the host log.
    ///
    /// A turn that dies mid-answer is the case a reader reports as "the reply
    /// vanished", and the ledger is the only other record of it — on a machine
    /// away from the desk that is one file too many to ask for. The line carries
    /// the run id, the outcome, how long it took and why it failed, so a report
    /// can be checked against it without guessing.
    fn log_turn(
        &self,
        session_id: &str,
        result: &Result<SendReport, String>,
        took: std::time::Duration,
    ) {
        let Some(app) = self.host.lock().ok().and_then(|slot| slot.clone()) else {
            return;
        };
        let Some(host) = app.try_state::<crate::state::HostState>() else {
            return;
        };
        let line = turn_log_line(session_id, result, took);
        host.config.log.info(&line);
    }
}

/// One sanitized line per turn in the host log: ordinary chat turns and
/// host-woken turns (native subagent completion wake) share this exact format.
fn turn_log_line(
    session_id: &str,
    result: &Result<SendReport, String>,
    took: std::time::Duration,
) -> String {
    match result {
        Ok(report) => format!(
            "session: {session_id} turn {} in {} ms ({} events){}",
            report.status,
            took.as_millis(),
            report.event_count,
            report
                .error
                .as_deref()
                .filter(|reason| !reason.trim().is_empty())
                .map(|reason| format!(": {}", sanitize_log_reason(reason)))
                .unwrap_or_default(),
        ),
        Err(error) => format!(
            "session: {session_id} turn not started after {} ms: {}",
            took.as_millis(),
            sanitize_log_reason(error)
        ),
    }
}

/// Keep turn-error text on one log line: control characters (including
/// newlines from provider output) become spaces and long reasons are clipped.
fn sanitize_log_reason(reason: &str) -> String {
    const MAX_CHARS: usize = 240;
    let cleaned: String = reason
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.chars().count() <= MAX_CHARS {
        return trimmed.to_owned();
    }
    let mut clipped: String = trimmed.chars().take(MAX_CHARS).collect();
    clipped.push('…');
    clipped
}

/// What one `session_send` produced.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendReport {
    pub run_id: String,
    /// `completed`, `aborted` or `failed`.
    pub status: String,
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<Message>,
    pub event_count: usize,
}

/// One page of the session list (pinned first, then most recently updated).
///
/// The filters travel as one object: the UI sends the same shape it stores, and
/// a caller cannot swap two optional strings by accident.
#[tauri::command]
pub async fn session_list(
    state: State<'_, SessionState>,
    query: Option<SessionQuery>,
) -> Result<SessionPage, String> {
    let query = query.unwrap_or_default();
    state.with_reader(|store| {
        store
            .sessions(&query)
            .map_err(|error| error.to_wire().to_string())
    })
}

/// Projects the history panel groups sessions by.
#[tauri::command]
pub async fn session_projects(
    state: State<'_, SessionState>,
) -> Result<Vec<ProjectSummary>, String> {
    state.with_reader(|store| {
        store
            .projects()
            .map_err(|error| error.to_wire().to_string())
    })
}

/// Remove a workspace binding: conversations under `path` are detached from
/// the project index, and the project is no longer listed. No local file or
/// folder is touched.
#[tauri::command]
pub async fn session_unbind_project(
    state: State<'_, SessionState>,
    path: String,
) -> Result<usize, String> {
    state.with_writer(|service| {
        service
            .unbind_project(&path)
            .map_err(|error| error.to_wire().to_string())
    })
}

/// One session with its messages and runs.
#[tauri::command]
pub async fn session_detail(
    state: State<'_, SessionState>,
    session_id: String,
) -> Result<SessionDetail, String> {
    state.with_reader(|store| {
        let session = store
            .session(&session_id)
            .map_err(|error| error.to_wire().to_string())?;
        let messages = store
            .messages(&session_id)
            .map_err(|error| error.to_wire().to_string())?;
        let runs = store
            .runs(&session_id)
            .map_err(|error| error.to_wire().to_string())?;
        Ok(SessionDetail {
            session,
            messages,
            runs,
        })
    })
}

/// Events after `after_seq`, so the UI can poll incrementally.
#[tauri::command]
pub async fn session_events(
    state: State<'_, SessionState>,
    session_id: String,
    after_seq: Option<i64>,
    run_id: Option<String>,
) -> Result<Vec<RunEvent>, String> {
    let after = after_seq.unwrap_or(0);
    state.with_reader(|store| {
        store
            .events_after(&session_id, after, run_id.as_deref())
            .map_err(|error| error.to_wire().to_string())
    })
}

/// The cursor the page starts from without replaying history.
///
/// A long conversation can hold hundreds of thousands of events; reading them
/// all just to learn the last sequence is what made every open and first poll
/// heavy. SQLite can answer this from the primary key alone.
#[tauri::command]
pub async fn session_latest_seq(
    state: State<'_, SessionState>,
    session_id: String,
) -> Result<i64, String> {
    state.with_reader(|store| {
        store
            .latest_seq(&session_id)
            .map_err(|error| error.to_wire().to_string())
    })
}

/// Create a session on one runtime. Nothing is sent yet.
///
/// With `agentId` the agent's saved persona becomes the session's persona: the
/// runtime, model, thinking level, system prompt, tool allowlist and skills are
/// read from the catalog once and stored on the session row. Every later turn
/// uses that row, so editing the agent afterwards does not rewrite a running
/// conversation.
#[tauri::command]
pub async fn session_open(
    state: State<'_, SessionState>,
    runtime_id: String,
    model: String,
    cwd: Option<String>,
    title: Option<String>,
    agent_id: Option<String>,
) -> Result<SessionSummary, String> {
    let persona = match agent_id.as_deref().filter(|id| !id.trim().is_empty()) {
        Some(id) => {
            let (agent, skills) = state.agent_config(id)?;
            let memory = if agent.memory {
                state.memory_prompt(&agent)?
            } else {
                String::new()
            };
            let roster = state.roster(&agent.delegation_policy, agent.concurrency);
            let notes = join_notes(&state.memory_notes(), &roster);
            Some(spec_for_agent(
                agent,
                skills,
                memory,
                cwd.clone().unwrap_or_default(),
                title.clone(),
                &notes,
            ))
        }
        None => None,
    };
    state.with_writer(|service| {
        let spec = persona.unwrap_or_else(|| {
            // No saved agent means no saved policy: delegation is on, at the
            // catalog's default ceiling.
            let roster = state.roster("auto", 4);
            let notes = join_notes(&state.memory_notes(), &roster);
            // No explicit project: the service gives the conversation its own
            // isolated directory under the workspace root.
            model_spec(runtime_id, model, cwd.unwrap_or_default(), title, &notes)
        });
        service
            .open(&spec)
            .map_err(|error| error.to_wire().to_string())
    })
}

/// What every session is told about the app it runs inside.
///
/// The pane's browser is driven by a command, not by a tool call. A model that
/// has never been told that command exists reaches for a browser it does know —
/// an MCP tool, the system default — and the page opens where the user cannot
/// see it. So the app writes this part of the prompt itself, for every session.
const PANE_TOOLS: &str = r##"## 本应用的浏览器（右侧面板）

这个应用的右侧有一个真实浏览器面板，用户就看着它。用户让你“打开 / 看看 / 操作某个网页”时，用这条命令，它会在右侧面板里打开并让用户看到：

  node ~/.anvil/bin/anvil-browser.mjs navigate '{"url":"https://example.com"}'

其它子命令：text（页面文字）、snapshot（可点元素）、click '{"text":"登录"}'、fill '{"selector":"#q","value":"…"}'、press、scroll、screenshot '{"path":"out/shot.png"}'（存成图片并返回路径，可用来核对页面到底长什么样）、back / forward / reload。

不要用外部浏览器（start / open / explorer / xdg-open）、系统默认浏览器或云电脑去打开网址：那会发生在用户看不见的地方，而用户要的是在应用里看到这个页面。

## 定时任务

用户说「每天 / 每周 / 明早九点 / 每小时帮我……」这类要按时间重复执行的请求时，直接创建定时任务，不要只给建议、也不要用 schtasks / cron / 系统计划任务：

  node ~/.anvil/bin/anvil-schedule.mjs create '{"name":"每日站会纪要","cron":"0 9 * * 1-5","prompt":"汇总今天的会议记录，按项目分组提炼结论、待办与阻塞","agent":"文档助手"}'

cron 为五段式：分 时 日 月 周（例：`0 9 * * 1-5` 工作日 9:00，`30 16 * * *` 每天 16:30）。agent 填当前 Agent 的名字，省略则用默认 Agent。

用户要求把定时任务结果推送到钉钉/渠道时，先 `node ~/.anvil/bin/anvil-channel.mjs list` 查渠道 id 和 peerKey，再在 create 里带 `notifyChannelId` / `notifyChannelPeerKey`（每次运行成功、失败、跳过都会通知）；`outputTarget` / `channelId` / `channelPeerKey` 可配置结果推送目标（`outputTarget=im` 时成功才推送）。已有任务可用 update 补推送，只传 `id` 和要改的字段：

  node ~/.anvil/bin/anvil-schedule.mjs update '{"id":"sch-…","notifyChannelId":"ch_…","notifyChannelPeerKey":"…"}'

其它子命令：list（看已有任务，创建前先查重）、pause / resume / remove '{"id":"sch-…"}'。

创建成功后，用一句话告诉用户任务名称与下次执行时间；执行结果会出现在「定时任务」页。

## 连接器（邮箱 / Notion / 钉钉文档 / 声明式 HTTP）

用户在「连接器」页配置好的服务，不在你的工具列表里，要走这条命令：

  node ~/.anvil/bin/anvil-connector.mjs list
  node ~/.anvil/bin/anvil-connector.mjs call '{"connector":"cn-…","tool":"mail_list","params":{"count":5}}'

先 list 看已连接的连接器和它们的工具名、参数，再 call。邮件用 mail_list / mail_read / mail_send，Notion 用 notion_search / notion_read_page / notion_create_page，钉钉文档用 dingtalk_search_docs / dingtalk_read_doc。声明式 HTTP 连接器（kind=HTTP）的工具由它的 tools 配置决定，list 会列出每个工具名与 write 标记（路径/参数里的 {name} 由 params 提供）；要快速复刻 Notion 可用 connector.presets 里的 notion-http 模板，要导入 OpenAPI 3 文档用 connector.import_openapi。

连接器不是 MCP：MCP 是工具服务端，连接器是用用户自己的账号访问一个外部服务。用户说「帮我查邮件 / 读 Notion 页面 / 搜钉钉文档」时用连接器；没有对应连接器就如实说明还没配置，不要编造内容。

## 应用操作（MCP / 连接器 / 其它应用功能）

你可以直接创建、测试、探测和删除 MCP 服务器，也可以创建、启用/停用、探测和删除连接器，并操作应用的其它功能（Bot、技能、定时任务、渠道、会议、记忆、资源库、会话等），不需要让用户自己去点设置页。统一通过 `anvil-app.mjs`：

  node ~/.anvil/bin/anvil-app.mjs capabilities
  node ~/.anvil/bin/anvil-app.mjs read '{"action":"mcp.list"}'
  node ~/.anvil/bin/anvil-app.mjs read '{"action":"connector.list"}'
  node ~/.anvil/bin/anvil-app.mjs read '{"action":"connector.presets"}'
  node ~/.anvil/bin/anvil-app.mjs write '{"action":"connector.import_openapi","params":{"name":"通讯录","document":{"openapi":"3.0.0","servers":[{"url":"https://api.example.com"}],"paths":{...}}}}
  node ~/.anvil/bin/anvil-app.mjs write '{"action":"mcp.add","params":{"runtimeId":"pi","name":"demo","transport":"stdio","command":"npx","args":["-y","demo-mcp"]}}'
  node ~/.anvil/bin/anvil-app.mjs write '{"action":"mcp.test","params":{"transport":"http","url":"https://example.com/mcp"}}'
  node ~/.anvil/bin/anvil-app.mjs write '{"action":"mcp.probe","params":{"runtimeId":"pi","name":"demo"}}'
  node ~/.anvil/bin/anvil-app.mjs write '{"action":"mcp.remove","params":{"runtimeId":"pi","name":"demo"}}'
  node ~/.anvil/bin/anvil-app.mjs write '{"action":"connector.save","params":{"kind":"NOTION","name":"笔记","config":{"token":"…"}}}'
  node ~/.anvil/bin/anvil-app.mjs write '{"action":"connector.toggle","params":{"id":"cn-…","enabled":true}}'
  node ~/.anvil/bin/anvil-app.mjs write '{"action":"connector.probe","params":{"id":"cn-…"}}'
  node ~/.anvil/bin/anvil-app.mjs write '{"action":"connector.delete","params":{"id":"cn-…"}}'

- `read` 只允许只读动作（如 mcp.list / connector.list / connector.types / connector.presets / bot.list / schedule.list / session.list）；`write` 才能执行写/敏感动作（mcp.add / mcp.test / mcp.probe / mcp.remove、connector.save / connector.import_openapi / connector.toggle / connector.probe / connector.delete / connector.call 的写发工具、channel.send、meeting.start/stop 等）。不确定动作名和参数时先运行 capabilities 查看 `actions` 的 `name`、`risk`、`args`。
- 用户明确要求「创建 MCP / 添加 MCP 服务器 / 配置连接器 / 添加连接 / 测试连接 / 删除连接」时，直接用 anvil-app.mjs write 的对应动作完成并如实汇报结果；不要让用户自己去设置页点击，也不要假装已经保存或连接成功。
- 动手创建或修改配置前，先用自然语言和用户确认缺的必要信息（MCP 的运行时/名字/stdio 命令或 HTTP 地址、连接器类型/名字/所需字段），不要编造；用户没有给的字段就问清楚，拿到真实命令结果后再汇报。
- 绝不在回复、命令参数或日志中复述或回显密钥、token、cookie、MCP 的 env/header 值、连接器 secret 字段；需要凭据时请用户在应用界面或用安全方式提供，不要要求用户把真实密码贴到聊天里。anvil-app.mjs 返回的结果已经脱敏，只汇报状态、数量和下一步。
- connector.call 的只读工具（mail_list / mail_read / notion_search / notion_read_page / dingtalk_*、HTTP 连接器里 readOnly=true 的工具）用 read；写/发工具（mail_send / notion_create_page 等以及 HTTP 连接器里 readOnly=false 的工具）用 write 并先向用户确认。频道外发、会议录音/停止等敏感动作同样走 write。
- 其它可用动作还包括 bot.list/get/save/delete、skill.list/detail/create/save_file/import/remove、schedule.overview/list/save/toggle/run_now/delete/calendar、channel.overview/list/save/toggle/restart/delete/peers/send、meeting.list/detail/start/stop/pause/resume/rename/delete、memory.overview/search/save/update/delete/switches、library.overview/import/export、session.list/search/detail/rename/archive/pin/delete/fork/compact/set_model；实际以 capabilities 为准。
- 不提供 provider 密钥管理、运行时安装/更新或应用更新安装；用户需要这些时请引导到设置页。

## 记忆

用户让你「记住」某件事（偏好、约定、项目事实）时，写进记忆库，不要只回一句「好的」：

  node ~/.anvil/bin/anvil-memory.mjs add '{"text":"回答先给结论，不要寒暄","kind":"preference"}'
  node ~/.anvil/bin/anvil-memory.mjs list
  node ~/.anvil/bin/anvil-memory.mjs forget '{"id":"mem-…"}'

kind 取 preference（偏好）/ fact（事实）/ constraint（约束）/ workflow（习惯）。只记用户明确要求保留的内容，一条一句话；不要自己推测着往里写，也不要替用户记录聊天里顺口提到的琐事。写进记忆库的东西会出现在「设置 → 记忆」，并且从下一轮开始每轮都会带上。用户说「忘掉…」时先 list 找到 id 再 forget，不要凭记忆猜 id。

## IM 渠道（钉钉）

用户说“发到钉钉 / 完成后通知我 / 提醒我”且当前有已连接的钉钉渠道时，先 list 再 send：

  node ~/.anvil/bin/anvil-channel.mjs list
  node ~/.anvil/bin/anvil-channel.mjs send '{"channel":"ch_...","peer":"...","text":"...","paths":["out/result.png"]}'

channel 可用渠道 id 或名称；peer 可用 peerKey 或显示名；paths 只能是当前渠道工作区内相对/绝对路径；不要编造 peer，没有渠道就如实说明。

## 技能（Skills）

用户说「帮我安装 / 新建一个技能」时，文件必须落在应用读取的那个目录，否则「技能」页看不到：

  <ANVIL_SKILL_ROOT>/<小写短横线名>/SKILL.md

目录由环境变量 `ANVIL_SKILL_ROOT` 给出（bash 里是 `$ANVIL_SKILL_ROOT`，PowerShell 里是 `$env:ANVIL_SKILL_ROOT`；默认 `C:\Users\<用户>\.anvil\skill`）。每个技能一个文件夹，`SKILL.md` 开头必须是 YAML frontmatter：

  ---
  name: pdf-report
  description: 把数据整理成带图表的 PDF 报告
  ---

name 只能是小写字母、数字和连字符，且与文件夹同名。用户给的是压缩包或仓库时，解压 / 克隆后把含 `SKILL.md` 的那一层复制到 `<ANVIL_SKILL_ROOT>/<name>/`，不要多套一层目录。

不要写到 `~/.pi/skills`、项目的 `.pi/skills` 或 `.claude/skills`：那些位置不会出现在「技能」页，模型也未必读得到。写完告诉用户技能名和落盘路径，列表会在用户打开「技能」页时刷新。"##;

/// Append the app's own instructions after whatever the persona says.
///
/// Order is memory → delegation → app tools: recall is background, the roster is
/// the one place the parent learns which agents exist, and the app's tool
/// instructions come last so they read as the closing paragraph.
fn with_context(memory: String, roster: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !memory.trim().is_empty() {
        parts.push(memory);
    }
    if !roster.trim().is_empty() {
        parts.push(roster.to_string());
    }
    parts.push(PANE_TOOLS.to_string());
    parts.join("\n\n")
}

/// Join the two app-authored prompt blocks, skipping the empty ones.
fn join_notes(memory: &str, roster: &str) -> String {
    match (memory.trim().is_empty(), roster.trim().is_empty()) {
        (true, true) => String::new(),
        (true, false) => roster.to_string(),
        (false, true) => memory.to_string(),
        (false, false) => format!("{memory}\n\n{roster}"),
    }
}

/// The spec used when the user picks a model instead of a saved Agent.
///
/// Behaving like the CLI means the built-in tools are available. Only these
/// seven are named so `ask_question` cannot stall a headless run waiting for an
/// answer this build cannot give; a saved Agent still overrides the allowlist.
fn model_spec(
    runtime_id: String,
    model: String,
    cwd: String,
    title: Option<String>,
    roster: &str,
) -> SessionSpec {
    SessionSpec {
        runtime_id,
        model,
        cwd,
        title,
        allow_tools: true,
        tools: anvil_catalog::model::DEFAULT_TOOLS
            .iter()
            .map(|name| (*name).to_string())
            .collect(),
        append_system_prompt: with_context(String::new(), roster),
        ..Default::default()
    }
}

/// Turn a saved agent into the exact [`SessionSpec`] the runtime will see.
///
/// Pure on purpose: the host's part of "the configuration takes effect" is a
/// mapping, and a mapping can be tested without a Tauri app or a real window.
/// The catalog lookup, the memory digest and the roster are done by the caller.
///
/// `delegationPolicy` is the one field here that removes a capability instead of
/// adding one: `never` drops `subagent` from the allowlist, so the model is not
/// offered a tool whose only use would contradict the setting.
fn spec_for_agent(
    agent: anvil_catalog::model::AgentRecord,
    skills: Vec<String>,
    memory: String,
    cwd: String,
    title: Option<String>,
    roster: &str,
) -> SessionSpec {
    let tools = agent.runtime_tools();
    let allow_tools = if tools.is_empty() {
        agent.allows_tools()
    } else {
        true
    };
    SessionSpec {
        runtime_id: agent.runtime_id,
        model: agent.model_id,
        cwd,
        // The agent's name is not the conversation's name. A history row is
        // named after the question that opened it, exactly like a chat started
        // from the model picker; naming it after the persona made every row of
        // the same agent look identical in the sidebar.
        title,
        native_id: None,
        agent_id: agent.slug,
        thinking: agent.thinking,
        system_prompt: agent.system_prompt,
        append_system_prompt: with_context(memory, roster),
        skills,
        allow_tools,
        tools,
    }
}

/// Name conversations that older builds titled after their persona.
///
/// A history row used to inherit the agent's name, so one agent's chats were
/// indistinguishable in the sidebar. This renames those rows after the question
/// that opened them. Only rows whose title still equals the *current* name of
/// the agent they are bound to are touched, and only when the user actually said
/// something — a title typed by hand is not the fingerprint this looks for.
///
/// Runs once per launch, before the window loads: it is idempotent, and after
/// the first pass no row matches any more.
pub fn repair_persona_titles(session: &SessionState) -> Result<usize, String> {
    let catalog = anvil_catalog::Store::open(session.catalog_database()).map_err(|error| {
        format!(
            "titles: open catalog {}: {error}",
            session.catalog_database().display()
        )
    })?;
    let agents = catalog
        .agents()
        .map_err(|error| format!("titles: read agents: {error}"))?;
    let mut ledger = anvil_session::Store::open(session.database()).map_err(|error| {
        format!("titles: open ledger {}: {error}", session.database().display())
    })?;
    let now = anvil_session::clock::rfc3339(anvil_session::clock::unix_now());
    let mut renamed = 0;
    for agent in agents {
        let name = agent.name.trim();
        if name.is_empty() {
            continue;
        }
        let rows = ledger
            .sessions_titled(name)
            .map_err(|error| error.to_wire().to_string())?;
        for (id, bound, prompt) in rows {
            // Same words, different agent: the title was not this persona's.
            if bound != agent.slug || prompt.trim().is_empty() {
                continue;
            }
            let title = anvil_session::service::title_from_prompt(&prompt);
            if title.trim().is_empty() || title == name {
                continue;
            }
            ledger
                .rename_session(&id, &title, &now)
                .map_err(|error| error.to_wire().to_string())?;
            renamed += 1;
        }
    }
    Ok(renamed)
}

/// Run records of one agent, read from the ledger (never sample data).
#[tauri::command]
pub async fn agent_runs(    state: State<'_, SessionState>,
    agent_id: String,
    slug: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<anvil_session::model::AgentRun>, String> {
    // Sessions store the slug; the agents page selects by row id. Without the
    // slug a saved agent's own history looked empty. The default agent also
    // owns conversations opened from the model picker, whose agent id is empty.
    let mut aliases: Vec<String> = Vec::new();
    if let Some(slug) = slug.filter(|value| !value.trim().is_empty()) {
        aliases.push(slug);
    }
    if agent_id == "default" || aliases.iter().any(|value| value == "default") {
        aliases.push(String::new());
    }
    state.with_reader(|store| {
        store
            .agent_runs(&agent_id, &aliases, limit.unwrap_or(20).clamp(1, 100))
            .map_err(|error| error.to_wire().to_string())
    })
}

/// Run one turn. Blocking on purpose: it runs on a blocking thread, and the UI
/// streams the interim text by polling [`session_events`].
///
/// `thinking` is `off` | `minimal` | `low` | `medium` | `high` | `xhigh` | `max`;
/// omitting it keeps whatever the session was opened with.
#[tauri::command]
pub async fn session_send(
    app: AppHandle,
    session_id: String,
    text: String,
    context: Option<Vec<ContextRef>>,
    permission: Option<String>,
    thinking: Option<String>,
) -> Result<SendReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<SessionState>();
        state.send(
            &session_id,
            &text,
            context.unwrap_or_default(),
            permission,
            thinking,
        )
    })
    .await
    .map_err(|error| format!("io: the run task ended unexpectedly: {error}"))?
}

/// Answer one approval card.
///
/// This deliberately does not take the writer lock: the run that is waiting for
/// the answer holds it for the whole turn, and a stop/approve path that queued
/// behind it could never arrive.
#[tauri::command]
pub async fn session_approve(
    state: State<'_, SessionState>,
    session_id: String,
    approval_id: String,
    decision: ApprovalDecision,
) -> Result<(), String> {
    state.resolve_approval(&session_id, &approval_id, decision)
}

/// Answer a question the runtime asked on its own.
///
/// A runtime that runs headless still has to ask the human something: pi's
/// extensions reach for `ctx.ui`, which in RPC mode blocks the run until the
/// answer is written back. The answer therefore travels through the shared
/// registry rather than the service: the run that is waiting for it holds the
/// writer lock for the whole turn, and an answer that queued behind it could
/// never arrive.
#[tauri::command]
pub async fn session_extension_ui(
    session_id: String,
    request_id: String,
    answer: anvil_session::model::UiAnswer,
) -> Result<(), String> {
    anvil_session::ui::extension_uis()
        .resolve(&session_id, &request_id, answer)
}

/// Entries for the composer's `@` list, confined to the session's project.
#[tauri::command]
pub async fn session_context_list(
    state: State<'_, SessionState>,
    session_id: String,
    query: Option<String>,
    limit: Option<u32>,
) -> Result<Vec<ContextEntry>, String> {
    state.with_reader(|store| {
        let session = store
            .session(&session_id)
            .map_err(|error| error.to_wire().to_string())?;
        anvil_session::context::entries(
            &session.project_path,
            query.as_deref().unwrap_or(""),
            limit.unwrap_or(30) as usize,
        )
        .map_err(|error| error.to_wire().to_string())
    })
}

/// The right rail: execution rows, produced files, citations and the page this
/// build can preview.
///
/// A read, deliberately: the panels refresh while a turn is streaming, and a
/// rail that needed the write lock would freeze the transcript it describes.
#[tauri::command]
pub async fn session_rail(
    state: State<'_, SessionState>,
    session_id: String,
) -> Result<RailView, String> {
    state.with_reader(|store| {
        let session = store
            .session(&session_id)
            .map_err(|error| error.to_wire().to_string())?;
        let messages = store
            .messages(&session_id)
            .map_err(|error| error.to_wire().to_string())?;
        let runs = store
            .runs(&session_id)
            .map_err(|error| error.to_wire().to_string())?;
        let events = store
            .events(&session_id)
            .map_err(|error| error.to_wire().to_string())?;
        Ok(anvil_session::rail::build(
            &session.project_path,
            &messages,
            &runs,
            &events,
        ))
    })
}

/// Write the conversation to disk, under the application's own export folder.
///
/// The UI never sends a path: it picks a format, and the host decides where the
/// bytes go. That is what keeps an export from becoming an arbitrary write.
#[tauri::command]
pub async fn session_export(
    state: State<'_, SessionState>,
    session_id: String,
    format: String,
    include_tools: Option<bool>,
    include_thinking: Option<bool>,
    overwrite: Option<bool>,
) -> Result<ExportReport, String> {
    let format = ExportFormat::from_label(&format)
        .ok_or_else(|| format!("export: unknown format {format:?}"))?;
    let options = ExportOptions {
        format,
        include_tools: include_tools.unwrap_or(false),
        // Reasoning is part of the conversation; only an explicit "no" drops it.
        include_thinking: include_thinking.unwrap_or(true),
        overwrite: overwrite.unwrap_or(false),
    };
    let root = state.export_dir();
    state.with_writer(|service| {
        service
            .export(&session_id, &root, &options)
            .map_err(|error| error.to_wire().to_string())
    })
}

/// Ask the in-flight run to stop. `false` means nothing was running.
#[tauri::command]
pub async fn session_abort(
    state: State<'_, SessionState>,
    session_id: String,
) -> Result<bool, String> {
    state.abort(&session_id)
}

/// Write a message into the turn that is streaming right now.
///
/// Answers `true` when the runtime accepted it. `false` means there was nothing
/// live to steer — the turn ended between the click and the write — and the page
/// puts the text back in the queue instead of losing it.
#[tauri::command]
pub async fn session_steer(
    state: State<'_, SessionState>,
    session_id: String,
    text: String,
    context: Option<Vec<ContextRef>>,
) -> Result<bool, String> {
    state.steer(&session_id, &text, &context.unwrap_or_default())
}

/// Read host-owned native sub-agent status for one session. With `runId` and
/// `reattach: true` it performs one bounded authoritative observation for a
/// live run; otherwise it is a read-only status read (no log scan, no replay).
#[tauri::command]
pub async fn native_subagents_status(
    app: AppHandle,
    session_id: String,
    run_id: Option<String>,
    reattach: Option<bool>,
) -> Result<Vec<NativeRunStatusView>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<SessionState>();
        state.require_session(&session_id)?;
        let data_dir = state.data_dir();
        let now = anvil_session::native_lifecycle::now_unix_ms();
        if let Some(run_id) = run_id.filter(|id| !id.trim().is_empty()) {
            let view = if reattach.unwrap_or(false) {
                anvil_session::native_lifecycle::reattach_session_run(
                    &data_dir,
                    &session_id,
                    &run_id,
                    now,
                )?
            } else {
                anvil_session::native_lifecycle::session_run_status(
                    &data_dir,
                    &session_id,
                    &run_id,
                )?
            };
            Ok(vec![view])
        } else {
            anvil_session::native_lifecycle::session_run_statuses(&data_dir, &session_id)
        }
    })
    .await
    .map_err(|error| format!("io: the native status task ended unexpectedly: {error}"))?
}

/// Execute one explicit trusted-UI control for a same-session native run.
/// The UI must send `confirm: true` after its own confirmation step; the host
/// validates owner session, run identity, state, quota, deadline and the
/// one-shot approval id. Model, child output or web content can never approve.
#[tauri::command]
pub async fn native_subagents_control(
    app: AppHandle,
    session_id: String,
    run_id: String,
    action: String,
    approval_id: String,
    confirm: Option<bool>,
    new_run_id: Option<String>,
    mode: Option<String>,
    message: Option<String>,
    target_index: Option<u32>,
    child_id: Option<String>,
) -> Result<NativeControlReceipt, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<SessionState>();
        state.native_control_with(
            &session_id,
            &run_id,
            &action,
            &approval_id,
            confirm.unwrap_or(false),
            new_run_id.as_deref(),
            NativeControlUiInput {
                mode,
                message,
                target_index,
                child_id,
            },
        )
    })
    .await
    .map_err(|error| format!("io: the native control task ended unexpectedly: {error}"))?
}

/// How full this session's context window is, according to pi itself.
#[tauri::command]
pub async fn session_context(
    state: State<'_, SessionState>,
    session_id: String,
) -> Result<Option<ContextUsage>, String> {
    state.context_usage(&session_id)
}

/// Read one file of a session's project for the preview pane.
#[tauri::command]
pub async fn file_preview(
    state: State<'_, SessionState>,
    session_id: String,
    path: String,
) -> Result<anvil_session::preview::FilePreview, String> {
    state.with_writer(|service| {
        service
            .preview(&session_id, &path)
            .map_err(|error| error.to_wire().to_string())
    })
}

/// Rename a session.
/// Change the model an existing conversation uses from the next turn on.
#[tauri::command]
pub async fn session_set_model(
    state: State<'_, SessionState>,
    session_id: String,
    model: String,
) -> Result<SessionSummary, String> {
    state.with_writer(|service| {
        service
            .set_model(&session_id, &model)
            .map_err(|error| error.to_wire().to_string())
    })
}

/// Move a conversation into another project, or out of one when `path` is
/// empty. The folder on disk is never touched.
#[tauri::command]
pub async fn session_set_project(
    state: State<'_, SessionState>,
    session_id: String,
    path: String,
) -> Result<SessionSummary, String> {
    state.with_writer(|service| {
        service
            .set_project(&session_id, &path)
            .map_err(|error| error.to_wire().to_string())
    })
}

#[tauri::command]
pub async fn session_rename(
    state: State<'_, SessionState>,
    session_id: String,
    title: String,
) -> Result<(), String> {
    state.with_writer(|service| {
        service
            .rename(&session_id, &title)
            .map_err(|error| error.to_wire().to_string())
    })
}

/// Pin or unpin a session in the history list.
#[tauri::command]
pub async fn session_pin(
    state: State<'_, SessionState>,
    session_id: String,
    pinned: bool,
) -> Result<(), String> {
    state.with_writer(|service| {
        service
            .set_pinned(&session_id, pinned)
            .map_err(|error| error.to_wire().to_string())
    })
}

/// Archive a session out of the default list, or bring it back.
#[tauri::command]
pub async fn session_archive(
    state: State<'_, SessionState>,
    session_id: String,
    archived: bool,
) -> Result<(), String> {
    state.with_writer(|service| {
        service
            .set_archived(&session_id, archived)
            .map_err(|error| error.to_wire().to_string())
    })
}

/// Delete a session and everything derived from it.
#[tauri::command]
pub async fn session_delete(
    state: State<'_, SessionState>,
    session_id: String,
) -> Result<(), String> {
    state.with_writer(|service| {
        service
            .delete(&session_id)
            .map_err(|error| error.to_wire().to_string())
    })
}

/// Branch a session at one message. The branch is a new session on the same
/// runtime, carrying the transcript up to `upto_seq` (default: the last one).
#[tauri::command]
pub async fn session_fork(
    state: State<'_, SessionState>,
    session_id: String,
    upto_seq: Option<i64>,
) -> Result<SessionSummary, String> {
    state.with_writer(|service| {
        service
            .fork(&session_id, upto_seq)
            .map_err(|error| error.to_wire().to_string())
    })
}

/// Compact the runtime's context and fold the ledger into one summary row.
///
/// The runtime may summarize over the network, so this runs on a blocking
/// worker instead of the UI thread; the page shows its own progress card while
/// it waits.
#[tauri::command]
pub async fn session_compact(
    app: AppHandle,
    session_id: String,
    keep_last: u32,
    instructions: Option<String>,
) -> Result<CompactReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<SessionState>();
        state.with_writer(|service| {
            service
                .compact(
                    &session_id,
                    keep_last as usize,
                    instructions.as_deref(),
                )
                .map_err(|error| error.to_wire().to_string())
        })
    })
    .await
    .map_err(|error| format!("io: the compaction task ended unexpectedly: {error}"))?
}

/// Read the observability/audit view out of the session ledger.
///
/// Every number is derived from rows a runtime wrote: usage events, runs and
/// tool calls. The host does not estimate tokens or cost, and a runtime that
/// reported neither shows up as "not reported" rather than as a measured zero.
#[tauri::command]
pub async fn session_audit(
    app: AppHandle,
    period: Option<String>,
) -> Result<AuditReport, String> {
    let label = period.unwrap_or_else(|| "7".to_string());
    let period = audit::parse_period(&label).map_err(|error| error.to_wire().to_string())?;
    let today = anvil_session::clock::today();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<SessionState>();
        let agent_names = catalog_agent_names(state.catalog_database());
        state.with_reader(|store| {
            audit::report_with_agents(store.raw(), period, &today, &agent_names)
                .map_err(|error| error.to_wire().to_string())
        })
    })
    .await
    .map_err(|error| format!("session: the audit task ended unexpectedly: {error}"))?
}

/// Agent id/slug to display-name map read from the catalog. Observability must
/// stay usable when the catalog is missing or unreadable, so failures fall back
/// to an empty map and the ledger's raw ids.
fn catalog_agent_names(catalog_database: &Path) -> HashMap<String, String> {
    let mut names = HashMap::new();
    let Ok(store) = anvil_catalog::Store::open(catalog_database) else {
        return names;
    };
    let Ok(agents) = store.agents() else {
        return names;
    };
    for agent in agents {
        let label = if !agent.name.trim().is_empty() {
            agent.name.clone()
        } else if !agent.slug.is_empty() {
            agent.slug.clone()
        } else {
            agent.id.clone()
        };
        if !agent.slug.is_empty() {
            names.insert(agent.slug, label.clone());
        }
        if !agent.id.is_empty() {
            names.insert(agent.id, label);
        }
    }
    names
}

/// Write the execution log to a CSV beside the ledger and report where it went.
#[tauri::command]
pub async fn session_audit_export(
    app: AppHandle,
    period: Option<String>,
    mask: Option<bool>,
) -> Result<AuditExportReport, String> {
    let label = period.unwrap_or_else(|| "30".to_string());
    let period = audit::parse_period(&label).map_err(|error| error.to_wire().to_string())?;
    let today = anvil_session::clock::today();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<SessionState>();
        let agent_names = catalog_agent_names(state.catalog_database());
        let view = state.with_reader(|store| {
            audit::report_with_agents(store.raw(), period, &today, &agent_names)
                .map_err(|error| error.to_wire().to_string())
        })?;
        let csv = audit::executions_csv(&view.executions, mask.unwrap_or(true));
        let root = state.export_dir();
        std::fs::create_dir_all(&root).map_err(|error| format!("audit export dir: {error}"))?;
        let name = format!("audit-{}-{}.csv", view.since, view.today);
        let path = root.join(&name);
        let temp = root.join(format!("{name}.tmp"));
        std::fs::write(&temp, csv.as_bytes())
            .map_err(|error| format!("audit export write: {error}"))?;
        std::fs::rename(&temp, &path)
            .map_err(|error| format!("audit export replace: {error}"))?;
        Ok(AuditExportReport {
            path: path.to_string_lossy().to_string(),
            rows: view.executions.len(),
        })
    })
    .await
    .map_err(|error| format!("session: the audit export task ended unexpectedly: {error}"))?
}

/// Where an audit CSV landed, and how many execution rows it holds.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AuditExportReport {
    pub path: String,
    pub rows: usize,
}

// A conversation with no explicit project no longer inherits one shared
// directory: `Service::open` gives it `<state_dir>/<session-id>` (an isolated
// per-conversation folder under `~/.anvil/workspace`).

/// Start the automatic native sub-agent observer (only when the native switch
/// is on and the native execution gate is open on the verified platform). It
/// ticks once a second: bounded authoritative observation for live async runs,
/// host deadlines, and at-most-one host wake per terminal run through the
/// delivery ledger. Legacy or unsupported-platform hosts never start it.
pub(crate) fn spawn_native_observer(handle: AppHandle) {
    let _ = std::thread::Builder::new()
        .name("anvil-native-observer".into())
        .spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(1_000));
            let state = handle.state::<SessionState>();
            let data_dir = state.data_dir();
            if anvil_session::native_subagents::read_mode(&data_dir) != SubagentRuntimeMode::Native
            {
                continue;
            }
            if !anvil_session::native_subagents::native_execution_enabled() {
                continue;
            }
            if !anvil_session::native_subagents::native_platform_supported() {
                continue;
            }
            match state.native_lifecycle_tick() {
                Ok(wakes) => {
                    for (owner, report) in wakes {
                        let deliver = handle.clone();
                        let _ = std::thread::Builder::new()
                            .name("anvil-native-wake".into())
                            .spawn(move || {
                                let state = deliver.state::<SessionState>();
                                if let Err(error) = state.deliver_native_wake(&owner, report) {
                                    eprintln!(
                                        "anvil: native wake not delivered for owner session: {error}"
                                    );
                                }
                            });
                    }
                }
                Err(error) => {
                    eprintln!("anvil: native observer tick failed closed: {error}");
                }
            }
        });
}

/// Native model catalog entries derived from the host catalog database's
/// enabled `pi` models. Used only by the fail-closed native adapter path to
/// validate per-task model/thinking requests before spawn; an empty catalog
/// makes explicit model requests fail closed instead of guessing.
fn native_model_catalog(catalog_database: &Path) -> Vec<anvil_session::subagents::ModelCatalogEntry> {
    let Ok(store) = anvil_catalog::Store::open(catalog_database) else {
        return Vec::new();
    };
    let Ok(models) = store.models() else {
        return Vec::new();
    };
    models
        .into_iter()
        .filter(|model| model.runtime_id == "pi" && model.enabled)
        .map(|model| {
            let (provider, id) = anvil_session::subagents::split_provider_id(&model.model_id);
            anvil_session::subagents::ModelCatalogEntry {
                provider: provider.unwrap_or_default(),
                id,
                thinking_levels: model.thinking_levels,
            }
        })
        .collect()
}

/// The enabled `pi` default model's catalog id, if one is marked default.
fn native_model_catalog_default(catalog_database: &Path) -> Option<String> {
    let store = anvil_catalog::Store::open(catalog_database).ok()?;
    let models = store.models().ok()?;
    models
        .into_iter()
        .filter(|model| model.runtime_id == "pi" && model.enabled && model.is_default)
        .map(|model| model.model_id.trim().to_string())
        .find(|model_id| !model_id.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Picking a model (rather than a saved Agent) used to send `--no-tools`,
    /// so the runtime could not call anything at all.
    #[test]
    fn picking_a_model_keeps_the_builtin_tools_available() {
        let spec = model_spec("pi".into(), "auto/fast".into(), "D:/work".into(), None, "");
        assert!(spec.allow_tools);
        assert_eq!(
            spec.tools,
            anvil_catalog::model::DEFAULT_TOOLS
                .iter()
                .map(|name| (*name).to_string())
                .collect::<Vec<_>>()
        );
        assert!(!spec.tools.iter().any(|tool| tool == "ask_question"));
    }

    /// The host maps a saved agent to the exact spec the runtime receives.
    #[test]
    fn a_saved_agent_becomes_the_session_spec() {
        let mut agent = anvil_catalog::model::AgentRecord::default_persona();
        agent.slug = "migration-engineer".into();
        agent.name = "迁移工程师".into();
        agent.runtime_id = "pi".into();
        agent.model_id = "auto/fast".into();
        agent.thinking = "high".into();
        agent.system_prompt = "你是迁移工程师".into();
        agent.tools = vec!["read".into(), "grep".into()];
        agent.memory = true;

        let spec = spec_for_agent(
            agent,
            vec!["D:/skills/review.md".into()],
            "历史结论摘要".into(),
            "D:/work/api".into(),
            None,
            "## 子 agent（委派）\n\n- `scout` — Fast recon\n",
        );
        assert_eq!(spec.agent_id, "migration-engineer");
        // No title: the ledger names the conversation after its first prompt.
        assert_eq!(spec.title, None);
        assert_eq!(spec.thinking, "high");
        assert_eq!(spec.system_prompt, "你是迁移工程师");
        // The persona's digest stays first; the roster and then the app's own
        // instructions follow.
        assert!(spec.append_system_prompt.starts_with("历史结论摘要"));
        assert!(spec.append_system_prompt.contains("`scout` — Fast recon"));
        assert!(spec.append_system_prompt.contains("anvil-browser.mjs navigate"));
        assert_eq!(spec.skills, vec!["D:/skills/review.md"]);
        assert_eq!(spec.tools, vec!["read", "grep"]);
        assert!(spec.allow_tools);
    }

    /// Every session learns how to open a page the user can see. Without this
    /// the model picks a browser it already knows and the page opens elsewhere.
    #[test]
    fn every_session_is_told_about_the_pane_browser() {
        let spec = model_spec(
            "pi".into(),
            "claude-sonnet-4".into(),
            "D:/work/api".into(),
            None,
            "",
        );
        assert!(spec.append_system_prompt.contains("anvil-browser.mjs navigate"));
        assert!(spec.append_system_prompt.contains("anvil-channel.mjs list"));
        assert!(
            spec.append_system_prompt
                .contains("anvil-channel.mjs send")
        );

        let agent = anvil_catalog::model::AgentRecord::default_persona();
        let with_memory = spec_for_agent(
            agent,
            Vec::new(),
            "历史结论摘要".into(),
            "D:/work/api".into(),
            None,
            "",
        );
        // The persona's own text is not replaced; the app appends to it.
        assert!(with_memory.append_system_prompt.starts_with("历史结论摘要"));
        assert!(with_memory.append_system_prompt.contains("anvil-browser.mjs navigate"));
        assert!(with_memory.append_system_prompt.contains("anvil-channel.mjs"));
    }

    /// A proactive push needs the agent to know the loopback CLI exists.
    #[test]
    fn every_session_is_told_about_the_channel_cli() {
        let prompt = with_context(String::new(), "");
        assert!(prompt.contains("## IM 渠道（钉钉）"));
        assert!(prompt.contains("anvil-channel.mjs list"));
        assert!(prompt.contains("anvil-channel.mjs send"));
        assert!(prompt.contains("peerKey"));
        assert!(prompt.contains("工作区"));
    }

    #[test]
    fn every_session_is_told_it_can_create_mcp_and_connectors() {
        let prompt = with_context(String::new(), "");
        assert!(prompt.contains("## 应用操作（MCP / 连接器 / 其它应用功能）"));
        assert!(prompt.contains("anvil-app.mjs capabilities"));
        assert!(prompt.contains("anvil-app.mjs read"));
        assert!(prompt.contains("anvil-app.mjs write"));
        for action in [
            "mcp.list",
            "mcp.add",
            "mcp.test",
            "mcp.probe",
            "mcp.remove",
            "connector.save",
            "connector.import_openapi",
            "connector.presets",
            "connector.toggle",
            "connector.probe",
            "connector.delete",
        ] {
            assert!(prompt.contains(action), "prompt missing action {action}");
        }
        assert!(prompt.contains("不需要让用户自己去点设置页"));
        assert!(prompt.contains("已经脱敏"));
    }

    /// Read-only is the one permission mode that changes runtime arguments.
    #[test]
    fn readonly_permission_narrows_the_tool_allowlist() {
        let mut agent = anvil_catalog::model::AgentRecord::default_persona();
        agent.permission = "readonly".into();
        agent.tools = vec!["bash".into()];
        let spec = spec_for_agent(agent, vec![], String::new(), "D:/work".into(), None, "");
        assert_eq!(
            spec.tools,
            vec!["read", "grep", "find", "ls"],
            "bash must not survive a read-only agent"
        );
        assert!(spec.allow_tools);
    }

    fn state(name: &str) -> SessionState {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join(".tmp")
            .join("test")
            .join("host-session")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        SessionState::new(
            dir.join("sessions.sqlite"),
            dir.join("state"),
            dir.join("catalog.sqlite"),
        )
    }

    #[test]
    fn the_reader_sees_an_empty_ledger_before_anything_runs() {
        let state = state("empty");
        let page = state
            .with_reader(|store| {
                store
                    .sessions(&SessionQuery::default())
                    .map_err(|error| error.to_wire().to_string())
            })
            .expect("list");
        assert_eq!(page.total, 0);
        assert!(page.sessions.is_empty());
        let projects = state
            .with_reader(|store| {
                store
                    .projects()
                    .map_err(|error| error.to_wire().to_string())
            })
            .expect("projects");
        assert!(projects.is_empty());
    }

    #[test]
    fn abort_on_a_session_without_a_run_reports_nothing_to_stop() {
        let state = state("abort");
        state.ensure().expect("init");
        assert!(!state.abort("nope").expect("abort"));
    }

    #[test]
    fn a_second_claim_on_the_same_session_is_rejected_until_the_turn_ends() {
        let state = state("inflight");
        let first = state.claim_turn("s1").expect("first claim");
        let error = state.claim_turn("s1").err().expect("second claim refused");
        assert!(error.contains("\"code\":\"rejected\""), "{error}");
        assert!(error.contains("already has a run in flight"), "{error}");
        // Another session is unaffected while s1 is claimed.
        let other = state.claim_turn("s2").expect("other session");
        drop(other);
        drop(first);
        assert!(state.claim_turn("s1").is_ok(), "claim is released on drop");
    }

    #[test]
    fn a_running_turn_does_not_block_reads_or_the_stop_button() {
        let state = state("while-running");
        state.ensure().expect("init");
        // A short writer operation can hold the writer guard while the page
        // still has to list sessions, read a detail and press stop, so neither
        // may go through that guard.
        let writer = state
            .writer
            .lock()
            .expect("hold the writer like a run does");
        let (listed, list_rx) = std::sync::mpsc::channel();
        let (stopped, stop_rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let outcome = state
                    .with_reader(|store| {
                        store
                            .sessions(&SessionQuery::default())
                            .map_err(|error| error.to_wire().to_string())
                    })
                    .map(|page| page.total);
                let _ = listed.send(outcome);
            });
            scope.spawn(|| {
                let _ = stopped.send(state.abort("any-session"));
            });
            let list = list_rx.recv_timeout(std::time::Duration::from_secs(2));
            let stop = stop_rx.recv_timeout(std::time::Duration::from_secs(2));
            // Release before asserting: a regression would otherwise leave the
            // helper threads waiting for a guard this thread still owns.
            drop(writer);
            assert!(
                matches!(list, Ok(Ok(0))),
                "listing sessions waited for the running turn: {list:?}"
            );
            assert!(
                matches!(stop, Ok(Ok(false))),
                "stopping waited for the running turn: {stop:?}"
            );
        });
    }

    #[test]
    fn an_unknown_session_is_reported_as_not_found() {
        let state = state("unknown");
        let error = state
            .with_reader(|store| {
                store
                    .session("no-such-session")
                    .map_err(|error| error.to_wire().to_string())
            })
            .expect_err("missing session must not resolve");
        // The wire shape keeps the code, so the UI can tell "gone" from
        // "database broken" without matching on prose.
        assert!(error.contains("\"code\":\"not_found\""), "{error}");
    }
    /// The composer's `@skill` reference is refused unless the host has told
    /// the ledger which directories are skill roots. This proves the roots are
    /// read from the live catalog (and de-duplicated), not hardcoded or empty.
    #[test]
    fn skill_roots_are_read_from_the_catalog_before_each_turn() {
        let dir = std::env::temp_dir().join(format!(
            "anvil-skill-roots-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let root = dir.join("skills");
        std::fs::create_dir_all(root.join("code-review")).expect("skill dir");
        std::fs::write(root.join("code-review").join("SKILL.md"), "# review\n")
            .expect("skill file");

        let catalog = dir.join("catalog.sqlite");
        let mut store = anvil_catalog::Store::open(&catalog).expect("catalog");
        let record = |name: &str| anvil_catalog::model::SkillRecord {
            runtime_id: "pi".to_string(),
            name: name.to_string(),
            description: String::new(),
            root: root.to_string_lossy().into_owned(),
            path: root.join(name).to_string_lossy().into_owned(),
            state: "valid".to_string(),
            reason: None,
            updated_at: "2026-11-15T00:00:00Z".to_string(),
        };
        store
            .replace_skills(
                "pi",
                &[record("code-review"), record("dashi-ppt")],
                "2026-11-15T00:00:00Z",
            )
            .expect("write skills");

        let state = SessionState::new(
            dir.join("sessions.sqlite"),
            dir.join("state"),
            catalog.clone(),
        );
        assert_eq!(
            state.skill_roots(),
            vec![root.clone()],
            "roots de-duplicated"
        );

        // A catalog that does not exist yet must not break sending a message.
        let empty = SessionState::new(
            dir.join("sessions.sqlite"),
            dir.join("state"),
            dir.join("missing.sqlite"),
        );
        assert!(empty.skill_roots().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
    /// Observability resolves session agent slugs/ids through the catalog, and
    /// falls back to the ledger's raw values when the catalog is missing.
    #[test]
    fn audit_agent_names_come_from_the_catalog() {
        let dir = std::env::temp_dir().join(format!(
            "anvil-audit-agent-names-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let catalog = dir.join("catalog.sqlite");
        let mut store = anvil_catalog::Store::open(&catalog).expect("catalog");
        let model = anvil_catalog::model::ModelRecord {
            runtime_id: "pi".into(),
            model_id: "model-1".into(),
            display_name: "model-1".into(),
            origin: "discovered".into(),
            protocol: Some("openai".into()),
            endpoint: None,
            verified: false,
            verified_at: None,
            is_default: false,
            enabled: true,
            updated_at: "2026-11-15T00:00:00Z".into(),
            has_credential: false,
            context_window: None,
            max_tokens: None,
            thinking_levels: Vec::new(),
        };
        store
            .replace_models("pi", &[model], "2026-11-15T00:00:00Z")
            .expect("models");
        for (id, name, slug) in [
            ("default", "阿梅", "default"),
            ("agent-1795691784867-0", "生活小助手", "liveagent"),
        ] {
            let mut draft = anvil_catalog::model::AgentDraft::default();
            draft.id = Some(id.into());
            draft.name = name.into();
            draft.slug = slug.into();
            draft.runtime_id = "pi".into();
            draft.model_id = "model-1".into();
            draft.permission = "medium".into();
            draft.enabled = true;
            store
                .save_agent(&draft, "2026-11-15T00:00:00Z")
                .expect("agent");
        }
        let names = catalog_agent_names(&catalog);
        assert_eq!(names.get("default").map(String::as_str), Some("阿梅"));
        assert_eq!(names.get("liveagent").map(String::as_str), Some("生活小助手"));
        assert_eq!(
            names.get("agent-1795691784867-0").map(String::as_str),
            Some("生活小助手")
        );
        // Missing catalog must not break observability.
        assert!(catalog_agent_names(&dir.join("missing.sqlite")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_native_switch_defaults_by_platform_fails_closed_and_rolls_back_to_legacy() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join(".tmp")
            .join("test")
            .join("host-session")
            .join("native-switch");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        // Absent switch follows the platform default: native on verified macOS
        // arm64, legacy on every unsupported platform.
        let default_mode = anvil_session::native_subagents::default_runtime_mode();
        assert_eq!(anvil_session::native_subagents::read_mode(&dir), default_mode);
        assert_eq!(
            default_mode,
            if anvil_session::native_subagents::native_platform_supported() {
                anvil_session::native_subagents::SubagentRuntimeMode::Native
            } else {
                anvil_session::native_subagents::SubagentRuntimeMode::Legacy
            }
        );
        let state = SessionState::new(
            dir.join("sessions.sqlite"),
            dir.join("state"),
            dir.join("catalog.sqlite"),
        );
        state.ensure().expect("default init");
        assert!(!dir.join("pi-subagents").exists());

        // Explicit native switch without a usable bundled runtime fails closed
        // with the honest platform/bundle reason on every supported host.
        anvil_session::native_subagents::write_mode(
            &dir,
            anvil_session::native_subagents::SubagentRuntimeMode::Native,
        )
        .expect("write switch");
        let native = SessionState::new(
            dir.join("sessions.sqlite"),
            dir.join("state"),
            dir.join("catalog.sqlite"),
        );
        let mut agent = anvil_catalog::model::AgentRecord::default_persona();
        agent.runtime_id = "pi".to_string();
        agent.model_id = "model-1".to_string();
        let spec = spec_for_agent(
            agent,
            vec![],
            String::new(),
            dir.join("work").to_string_lossy().into_owned(),
            None,
            "",
        );
        let error = native
            .with_writer(|service| {
                service
                    .open(&spec)
                    .map_err(|error| error.to_wire().to_string())
            })
            .expect_err("native mode must fail closed");
        assert!(error.contains("native Pi subagents"), "{error}");
        if anvil_session::native_subagents::native_platform_supported() {
            assert!(error.contains("bundled Pi runtime is unavailable"), "{error}");
        } else {
            assert!(error.contains("disabled on this platform"), "{error}");
        }
        // Reads stay available.
        native
            .with_reader(|store| {
                store
                    .sessions(&SessionQuery::default())
                    .map_err(|error| error.to_wire().to_string())
            })
            .expect("history remains readable");

        // An explicit persisted legacy switch is respected for rollback.
        anvil_session::native_subagents::write_mode(
            &dir,
            anvil_session::native_subagents::SubagentRuntimeMode::Legacy,
        )
        .expect("rollback");
        assert_eq!(
            anvil_session::native_subagents::read_mode(&dir),
            anvil_session::native_subagents::SubagentRuntimeMode::Legacy
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_native_switch_reconciles_old_running_bindings_on_restart() {
        use anvil_session::native_lifecycle::{
            create_binding, load_binding, save_binding, NativeRunDraft, NativeRunMode,
            NativeRunOperation, NativeRunState,
        };
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .join(".tmp")
            .join("test")
            .join("host-session")
            .join("native-restart");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        anvil_session::native_subagents::write_mode(
            &dir,
            anvil_session::native_subagents::SubagentRuntimeMode::Native,
        )
        .expect("write native switch");
        anvil_session::native_subagents::prepare_native_state(&dir).expect("prepare native state");
        let run_id = "00000000-0000-4000-8000-000000000111";
        let async_dir = dir
            .join("pi-subagents")
            .join("tmp")
            .join("pi-subagents-uid-501")
            .join("async-subagent-runs")
            .join(run_id);
        std::fs::create_dir_all(&async_dir).expect("async run dir");
        let mut draft = NativeRunDraft {
            run_id: run_id.to_string(),
            owner_session: "session-owner-restart".to_string(),
            mode: NativeRunMode::Async,
            operation: NativeRunOperation::Single,
            agents: vec!["scout".to_string()],
            requested_model: None,
            requested_thinking: Some("low".to_string()),
            requested_timeout_ms: Some(30_000),
            cwd: dir.join("work").to_string_lossy().into_owned(),
            label: Some("restart-fixture".to_string()),
            task_digest: None,
            async_dir: Some(async_dir.to_string_lossy().into_owned()),
            parent: None,
            created_at_ms: 1_790_000_000_000,
            host_deadline_cap_ms: None,
        };
        draft.task_digest = None;
        let binding = create_binding(&dir, &draft).expect("native binding");
        let mut running = binding;
        running.state = NativeRunState::Running;
        save_binding(&dir, &running).expect("running binding");

        // A fresh host process (restart): the previous running binding is
        // marked interrupted with explicit user action required, and nothing is
        // auto-resumed, replayed or spawned.
        let restarted = SessionState::new(
            dir.join("sessions.sqlite"),
            dir.join("state"),
            dir.join("catalog.sqlite"),
        );
        restarted.ensure().expect("native init runs restart reconciliation");
        let reconciled = load_binding(&dir, run_id).expect("reconciled binding");
        assert_eq!(reconciled.state, NativeRunState::Interrupted);
        assert!(reconciled.requires_user_action);
        assert!(
            reconciled
                .state_reason
                .as_deref()
                .unwrap_or("")
                .contains("host-restart"),
            "{:?}",
            reconciled.state_reason
        );
        assert!(reconciled.delivery_channel.is_none());
        assert!(reconciled.runner.is_none(), "restart must never bind or spawn a runner");
        let config: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join("pi-subagents/config.json")).expect("config"),
        )
        .expect("config json");
        assert_eq!(config["autoResume"], serde_json::Value::Bool(false));
        assert!(
            !dir.join("pi-subagents/lifecycle/deliveries")
                .join(format!("{run_id}.json"))
                .exists(),
            "restart reconciliation must not claim a delivery"
        );
        // A second restart is idempotent; open still fails closed for chat.
        let second = SessionState::new(
            dir.join("sessions.sqlite"),
            dir.join("state"),
            dir.join("catalog.sqlite"),
        );
        second.ensure().expect("second restart");
        assert_eq!(
            load_binding(&dir, run_id).expect("binding").state,
            NativeRunState::Interrupted
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn native_wake_refuses_a_closed_session_without_touching_the_runtime() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .join(".tmp")
            .join("test")
            .join("host-session")
            .join("native-wake-refusal");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let state = SessionState::new(
            dir.join("sessions.sqlite"),
            dir.join("state"),
            dir.join("catalog.sqlite"),
        );
        let report = anvil_session::worker::WakeReport {
            id: "00000000-0000-4000-8000-000000000222".to_string(),
            agent: "scout".to_string(),
            task: "native single run".to_string(),
            status: anvil_session::worker::WorkerStatus::Completed,
            text: "native subagent run completed".to_string(),
            error: None,
        };
        let error = state
            .deliver_native_wake("missing-session-id", report)
            .expect_err("closed/deleted session must refuse the wake");
        assert!(error.contains("no longer exists"), "{error}");
        let sessions = state
            .with_reader(|store| {
                store
                    .sessions(&SessionQuery::default())
                    .map_err(|error| error.to_wire().to_string())
            })
            .expect("ledger readable");
        assert!(sessions.sessions.is_empty(), "no wake turn was created: {:?}", sessions.sessions);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wake_turn_log_lines_match_chat_turn_format_and_are_sanitized() {
        let report = |status: &str, error: Option<&str>| SendReport {
            run_id: "run-1".into(),
            status: status.into(),
            error: error.map(str::to_string),
            message: None,
            event_count: 7,
        };
        assert_eq!(
            turn_log_line(
                "pi-owner",
                &Ok(report("completed", None)),
                std::time::Duration::from_millis(1234)
            ),
            "session: pi-owner turn completed in 1234 ms (7 events)"
        );
        assert_eq!(
            turn_log_line(
                "pi-owner",
                &Ok(report("failed", Some("provider 401
second line"))),
                std::time::Duration::from_millis(50)
            ),
            "session: pi-owner turn failed in 50 ms (7 events): provider 401 second line"
        );
        assert_eq!(
            turn_log_line(
                "pi-owner",
                &Ok(report("aborted", None)),
                std::time::Duration::from_millis(2)
            ),
            "session: pi-owner turn aborted in 2 ms (7 events)"
        );
        let not_started = turn_log_line(
            "pi-owner",
            &Err("native wake: session busy".into()),
            std::time::Duration::from_millis(3),
        );
        assert_eq!(
            not_started,
            "session: pi-owner turn not started after 3 ms: native wake: session busy"
        );
        assert!(!not_started.contains('\n'));
    }

    #[test]
    fn native_observer_tick_leaves_the_wake_ledger_unclaimed_while_the_session_is_busy() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .join(".tmp")
            .join("test")
            .join("host-session")
            .join("native-wake-busy");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        anvil_session::native_subagents::write_mode(
            &dir,
            anvil_session::native_subagents::SubagentRuntimeMode::Native,
        )
        .expect("native switch");
        anvil_session::native_subagents::prepare_native_state(&dir).expect("native state");
        let database = dir.join("sessions.sqlite");
        let state = SessionState::new(
            database.clone(),
            dir.join("state"),
            dir.join("catalog.sqlite"),
        );
        state.ensure().expect("init");
        let session_id = "native-busy-owner";
        let mut store = anvil_session::Store::open(&database).expect("open ledger");
        store
            .create_session(&anvil_session::store::NewSession {
                id: session_id,
                runtime_id: "pi",
                title: "native busy owner",
                model: "fixture/model",
                project_path: "/tmp/native-busy",
                parent_id: "",
                branch_at: 0,
                allow_tools: true,
                tools: &[],
                agent_id: "",
                thinking: "",
                system_prompt: "",
                append_prompt: "",
                skills: &[],
                at: "2026-01-01T00:00:00Z",
            })
            .expect("create session");
        drop(store);
        let run_id = "00000000-0000-4000-8000-000000000901";
        // The observer tick uses real time, so the fixture's deadline has to
        // sit in the future of now (not a fixed 2026 timestamp) or the
        // deadline sweep marks the run timed out before delivery.
        let created_at_ms = anvil_session::native_lifecycle::now_unix_ms();
        let (roots, _) = anvil_session::native_subagents::roots(&dir).expect("native roots");
        let async_dir = Path::new(&roots.temp_dir)
            .join("pi-subagents-uid-501")
            .join("async-subagent-runs")
            .join(run_id);
        std::fs::create_dir_all(&async_dir).expect("async dir");
        anvil_session::native_lifecycle::create_binding(
            &dir,
            &anvil_session::native_lifecycle::NativeRunDraft {
                run_id: run_id.to_string(),
                owner_session: session_id.to_string(),
                mode: anvil_session::native_lifecycle::NativeRunMode::Async,
                operation: anvil_session::native_lifecycle::NativeRunOperation::Single,
                agents: vec!["scout".to_string()],
                requested_model: None,
                requested_thinking: Some("low".to_string()),
                requested_timeout_ms: Some(30_000),
                cwd: "/tmp/native-busy".to_string(),
                label: Some("fixture-label".to_string()),
                task_digest: None,
                async_dir: Some(async_dir.display().to_string()),
                parent: None,
                created_at_ms,
                host_deadline_cap_ms: None,
            },
        )
        .expect("binding");
        std::fs::write(
            async_dir.join("status.json"),
            serde_json::json!({
                "runId": run_id,
                "state": "complete",
                "lifecycleArtifactVersion": 3,
                "mode": "single",
                "pid": 42001,
                "turnCount": 1,
                "startedAt": created_at_ms,
                "endedAt": created_at_ms + 3_106,
                "steps": [{
                    "agent": "scout",
                    "exitCode": 0,
                    "model": "fixture/deterministic-1:low",
                    "thinking": "low",
                    "status": "completed"
                }],
                "processTerminal": { "version": 1, "runId": run_id, "state": "observed" }
            })
            .to_string(),
        )
        .expect("status artifact");
        let mut store = anvil_session::Store::open(&database).expect("open ledger");
        store
            .set_status(
                session_id,
                anvil_session::model::SessionStatus::Running,
                "2026-01-01T00:00:00Z",
            )
            .expect("mark running");
        drop(store);

        // Busy (ledger status Running): no wake may be claimed and the
        // one-time delivery ledger must stay untouched for a later tick.
        let busy = state.native_lifecycle_tick().expect("tick while busy");
        assert!(busy.is_empty(), "busy session must not be woken: {busy:?}");
        assert!(
            anvil_session::native_lifecycle::read_delivery(&dir, run_id)
                .expect("ledger read")
                .is_none(),
            "a busy session must not consume the one-time wake ledger"
        );

        // Idle in the ledger but a turn is claimed in flight: still busy.
        let mut store = anvil_session::Store::open(&database).expect("open ledger");
        store
            .set_status(
                session_id,
                anvil_session::model::SessionStatus::Idle,
                "2026-01-01T00:00:01Z",
            )
            .expect("mark idle");
        drop(store);
        let held = state.claim_turn(session_id).expect("claim in-flight turn");
        let inflight = state.native_lifecycle_tick().expect("tick in flight");
        assert!(
            inflight.is_empty(),
            "in-flight session must not be woken: {inflight:?}"
        );
        assert!(
            anvil_session::native_lifecycle::read_delivery(&dir, run_id)
                .expect("ledger read")
                .is_none()
        );
        drop(held);

        // Free again: the next tick claims the wake exactly once.
        let woken = state.native_lifecycle_tick().expect("tick when free");
        assert_eq!(woken.len(), 1, "{woken:?}");
        assert_eq!(woken[0].0, session_id);
        assert!(
            anvil_session::native_lifecycle::read_delivery(&dir, run_id)
                .expect("ledger read")
                .is_some()
        );
        state.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }


    #[test]
    fn native_commands_reject_unknown_sessions_bad_actions_and_missing_approval_ids() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join(".tmp")
            .join("test")
            .join("host-session")
            .join("native-commands");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        let database = dir.join("sessions.sqlite");
        // Keep this test focused on legacy-mode control refusals; absent
        // switches default by platform and are covered above.
        anvil_session::native_subagents::write_mode(
            &dir,
            anvil_session::native_subagents::SubagentRuntimeMode::Legacy,
        )
        .expect("legacy switch");
        let state = SessionState::new(
            database.clone(),
            dir.join("state"),
            dir.join("catalog.sqlite"),
        );
        state.ensure().expect("init");

        // A non-session target is an explicit error, not an empty run list.
        let error = state
            .native_control("no-such-session", "run-1", "stop", "ui-1", true, None)
            .expect_err("unknown session");
        assert!(error.contains("does not exist"), "{error}");

        let mut store = anvil_session::Store::open(&database).expect("store");
        store
            .create_session(&anvil_session::store::NewSession {
                id: "s1",
                runtime_id: "pi",
                title: "native test",
                model: "fixture/model",
                project_path: "/tmp/native-test",
                parent_id: "",
                branch_at: 0,
                allow_tools: true,
                tools: &[],
                agent_id: "",
                thinking: "",
                system_prompt: "",
                append_prompt: "",
                skills: &[],
                at: "2026-12-26T00:00:00Z",
            })
            .expect("create session");
        drop(store);

        let error = state
            .native_control("s1", "run-1", "explode", "ui-2", true, None)
            .expect_err("invalid action");
        assert!(error.contains("invalid native control action"), "{error}");
        let error = state
            .native_control("s1", "run-1", "stop", "", true, None)
            .expect_err("missing approval id");
        assert!(error.contains("approval id"), "{error}");
        // With a real session row the lifecycle layer still fails closed while
        // the runtime switch is legacy; steer is an explicit refusal too.
        let error = state
            .native_control("s1", "run-1", "steer", "ui-3", true, None)
            .expect_err("legacy steer");
        assert!(error.contains("legacy"), "{error}");
        let error = state
            .native_control("s1", "run-1", "stop", "ui-4", false, None)
            .expect_err("unconfirmed legacy");
        assert!(error.contains("legacy"), "{error}");
        // Automatic observer tick is a no-op in legacy mode.
        assert!(state.native_lifecycle_tick().expect("legacy tick").is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }


    #[test]
    fn native_model_catalog_keeps_enabled_pi_models_with_provider_qualified_ids() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join(".tmp")
            .join("test")
            .join("host-session")
            .join("native-catalog");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch");
        let catalog = dir.join("catalog.sqlite");
        let mut store = anvil_catalog::Store::open(&catalog).expect("catalog");
        let model = |runtime: &str, id: &str, enabled: bool, levels: Vec<&str>| {
            anvil_catalog::model::ModelRecord {
                runtime_id: runtime.into(),
                model_id: id.into(),
                display_name: id.into(),
                origin: "discovered".into(),
                protocol: Some("openai".into()),
                endpoint: None,
                verified: false,
                verified_at: None,
                is_default: false,
                enabled,
                updated_at: "2026-12-26T00:00:00Z".into(),
                has_credential: false,
                context_window: None,
                max_tokens: None,
                thinking_levels: levels.into_iter().map(str::to_string).collect(),
            }
        };
        store
            .replace_models(
                "pi",
                &[
                    model("pi", "fixture/family/model-a", true, vec!["off", "low", "high"]),
                    model("pi", "fixture/disabled-model", false, vec!["off"]),
                ],
                "2026-12-26T00:00:00Z",
            )
            .expect("pi models");
        store
            .set_model_enabled("pi", "fixture/disabled-model", false)
            .expect("disable model");
        store
            .replace_models(
                "codex",
                &[model("codex", "other/model", true, vec!["off"])],
                "2026-12-26T00:00:00Z",
            )
            .expect("codex models");
        let entries = native_model_catalog(&catalog);
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!(entries[0].provider, "fixture");
        assert_eq!(entries[0].id, "family/model-a");
        assert_eq!(entries[0].thinking_levels, vec!["off", "low", "high"]);
        assert_eq!(native_model_catalog_default(&catalog), None);
        store
            .set_default_model("pi", "fixture/family/model-a")
            .expect("default pi model");
        assert_eq!(
            native_model_catalog_default(&catalog).as_deref(),
            Some("fixture/family/model-a")
        );
        assert!(native_model_catalog(&dir.join("missing.sqlite")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- SUPERBOT-APP: guarded dispatch into an existing conversation ----

    fn superbot_guard_state(label: &str) -> (SessionState, PathBuf, PathBuf) {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join(".tmp")
            .join("test")
            .join(format!(
                "superbot-session-{label}-{}-{stamp}",
                std::process::id()
            ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        let database = dir.join("sessions.sqlite");
        // Keep this helper on the explicit legacy switch so guarded-dispatch
        // tests exercise the legacy adapter refusal path; default native mode
        // is covered separately.
        anvil_session::native_subagents::write_mode(
            &dir,
            anvil_session::native_subagents::SubagentRuntimeMode::Legacy,
        )
        .expect("legacy switch");
        let state = SessionState::new(
            database.clone(),
            dir.join("state"),
            dir.join("catalog.sqlite"),
        );
        // Never resolve or spawn any `pi` from PATH in these tests: the
        // adapter refuses every turn immediately.
        state.set_pi(&Err(
            "test: bundled Pi is unavailable; no process may start".to_string(),
        ));
        (state, dir, database)
    }

    fn superbot_seed_session(database: &Path, id: &str, project: &Path) -> i64 {
        let mut store = Store::open(database).expect("open ledger");
        store
            .create_session(&anvil_session::store::NewSession {
                id,
                runtime_id: "pi",
                title: "superbot guarded dispatch test",
                model: "test-model",
                project_path: project.to_str().unwrap_or_default(),
                parent_id: "",
                branch_at: 0,
                allow_tools: false,
                tools: &[],
                agent_id: "",
                thinking: "",
                system_prompt: "",
                append_prompt: "",
                skills: &[],
                at: "2026-01-01T00:00:00Z",
            })
            .expect("create session");
        let store = Store::open(database).expect("open ledger");
        store.latest_seq(id).expect("latest seq")
    }

    #[test]
    fn guarded_dispatch_refuses_invalid_input_and_unknown_session_without_writing() {
        let (state, dir, database) = superbot_guard_state("invalid");
        let id = "sb-guard-invalid";
        assert_eq!(superbot_seed_session(&database, id, &dir), 0);

        let error = state
            .dispatch_existing_guarded(id, "任务", -1)
            .expect_err("negative expected seq must be refused");
        assert!(error.contains("expected session sequence is invalid"), "{error}");
        let error = state
            .dispatch_existing_guarded(id, "   \n", 0)
            .expect_err("empty task must be refused");
        assert!(error.contains("empty task"), "{error}");
        let error = state
            .dispatch_existing_guarded("sb-missing", "任务", 0)
            .expect_err("unknown session must be refused");
        assert!(!error.is_empty());

        // Refusals never retained the in-flight claim or wrote a message.
        let held = state.claim_turn(id).expect("session is still free");
        drop(held);
        let rows = state
            .with_reader(|store| {
                store
                    .messages(id)
                    .map_err(|error| error.to_wire().to_string())
            })
            .expect("messages");
        assert!(rows.is_empty(), "{rows:?}");
        state.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn guarded_dispatch_refuses_stale_seq_running_and_in_flight() {
        let (state, dir, database) = superbot_guard_state("stale");
        let id = "sb-guard-stale";
        assert_eq!(superbot_seed_session(&database, id, &dir), 0);
        let mut store = Store::open(&database).expect("open ledger");
        store
            .append_event(
                id,
                "",
                anvil_session::model::EventKind::UserSteer,
                &serde_json::json!({ "text": "新的用户输入" }),
            )
            .expect("append event");
        let seq = store.latest_seq(id).expect("latest seq");
        assert_eq!(seq, 1);

        // A user input landed after preparation: stale seq is refused.
        let error = state
            .dispatch_existing_guarded(id, "旧任务", 0)
            .expect_err("stale seq must be refused");
        assert!(error.contains("changed since it was prepared"), "{error}");

        // The host's in-flight claim refuses a concurrent send.
        let held = state.claim_turn(id).expect("claim");
        let error = state
            .dispatch_existing_guarded(id, "并发任务", seq)
            .expect_err("in-flight session must be refused");
        assert!(error.contains("already has a run in flight"), "{error}");
        drop(held);

        // A run already reported as running by the ledger is refused too.
        let mut store = Store::open(&database).expect("open ledger");
        store
            .set_status(
                id,
                anvil_session::model::SessionStatus::Running,
                "2026-01-01T00:00:00Z",
            )
            .expect("mark running");
        let error = state
            .dispatch_existing_guarded(id, "运行中任务", seq)
            .expect_err("running session must be refused");
        assert!(error.contains("already has a run in flight"), "{error}");

        let rows = state
            .with_reader(|store| {
                store
                    .messages(id)
                    .map_err(|error| error.to_wire().to_string())
            })
            .expect("messages");
        assert!(rows.is_empty(), "{rows:?}");
        state.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn guarded_dispatch_keeps_exact_prompt_uses_readonly_and_releases_claim() {
        let (state, dir, database) = superbot_guard_state("exact");
        let id = "sb-guard-exact";
        assert_eq!(superbot_seed_session(&database, id, &dir), 0);
        let exact = "  第一行\n第二行  ";
        let report = state
            .dispatch_existing_guarded(id, exact, 0)
            .expect("guarded dispatch reaches the send path");
        // The bundled runtime is deliberately unavailable, so the turn fails
        // honestly; nothing was spawned from PATH.
        assert_eq!(report.status, "failed", "{report:?}");
        assert!(
            report
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("bundled Pi is unavailable"),
            "{report:?}"
        );
        let rows = state
            .with_reader(|store| {
                store
                    .messages(id)
                    .map_err(|error| error.to_wire().to_string())
            })
            .expect("messages");
        let user: Vec<&Message> = rows
            .iter()
            .filter(|message| message.role == anvil_session::model::Role::User)
            .collect();
        assert_eq!(user.len(), 1, "{rows:?}");
        assert_eq!(
            user[0].text, exact,
            "guarded dispatch must not trim or prepend implicit prompt text"
        );
        let again = state.claim_turn(id).expect("claim released on return");
        drop(again);
        state.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

}
