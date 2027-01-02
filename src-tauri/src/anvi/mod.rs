//! Anvi collaborative browser runtime — Tauri/WebView host service (ARCH-03).
//!
//! This module is the production adapter between the pure collaborative
//! browser-session state machine (`anvil-browser-session`) and the Anvil
//! desktop host:
//!
//! * [`browser_broker::TauriBrowserBroker`] — persistent owned isolated tab
//!   broker (reuse existing Super Bot owned tab, create only when none is
//!   usable, bounded observations, guarded public acts, host-internal saved
//!   credential fill, explicit close).
//! * [`credentials::CatalogCredentialPolicy`] — encrypted catalog
//!   `superbot-login:<origin>` credential states, runtime rejection and
//!   encrypted user-supplied credential storage.
//! * [`gate::AnviActionGate`] — `anvil-agent` `PolicyEngine` +
//!   `WorkspaceAuditLog` action gate (`browser:<session>` scope, read
//!   auto-allow, write/sensitive approval, persisted audit).
//! * [`store::WorkspaceBrowserSessionStore`] — session record persistence in
//!   the `workspace-default` Anvi workspace (`browser-sessions.json` +
//!   workspace browser-binding metadata).
//! * [`AnviBrowserRuntime`] — owns the real `BrowserSessionMachine` over those
//!   adapters, mirrors machine events/deliveries/approval actions into the
//!   `anvil-agent` workspace EventLog (bounded, redacted), exposes the
//!   supervisor/operator/credential/approval methods ARCH-04 calls, and emits
//!   the `anvil://anvi-changed` invalidation event when a Tauri app handle is
//!   attached (no frontend change is required in this task).
//! * [`operator_bridge::RuntimeCollaboration`] — operator collaboration sink
//!   consumed by the browser operator's `OperatorCollaboration` hook.
//!
//! The runtime is registered in the desktop setup via `app.manage`
//! ([`AnviRuntimeHandle`]). No new Tauri command, capability or permission is
//! added; everything is reachable through the pure Rust API for the Anvi agent
//! tool loop (ARCH-04) and later trusted UI wiring.

pub mod browser_broker;
pub mod credentials;
pub mod gate;
pub mod operator_bridge;
pub mod store;
pub mod ui;
pub(crate) mod tool_backend;

#[cfg(test)]
mod runtime_tests;

pub use browser_broker::{MAX_SAVED_FILL_ATTEMPTS, SNAPSHOT_REF_LIMIT, TauriBrowserBroker};
#[allow(unused_imports)]
pub(crate) use browser_broker::{
    PublicActPlan, classify_bridge_failure_code, exact_origin, fill_outcome_from_rejection,
    observation_to_browser_observation, plan_public_act,
};
pub use credentials::{
    CatalogCredentialPolicy, CredentialSnapshot, CredentialStoreError,
    SAVED_CREDENTIAL_NAME_PREFIX, SharedCredentialPolicy, saved_credential_row_name,
};
pub use gate::{AnviActionGate, PolicyApprovalResolution, SharedActionGate};
pub use operator_bridge::AnviBrowserControl;
pub use store::{MAX_WORKSPACE_SESSIONS, SESSIONS_FILE, WorkspaceBrowserSessionStore};

/// Outcome status of one direct-path saved-login preparation step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DirectLoginStatus {
    /// Saved credentials were injected by the host; only field keys are exposed.
    Filled,
    /// No usable saved credential; a trusted credential card was requested.
    CardRequested,
    /// Page requires captcha / secondary verification; nothing was filled.
    VerificationRequired,
    /// Saved credential was structurally rejected / unmatched; no card created.
    Rejected,
    /// Auto-fill or card UI is temporarily unavailable; safe retry guidance.
    Unavailable,
}

/// Value-free summary of the host login preparation performed before/with one
/// direct browser tool call. Never contains credential values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DirectLoginPreparation {
    pub(crate) status: Option<DirectLoginStatus>,
    pub(crate) auto_filled: Vec<String>,
    pub(crate) card_requested: bool,
    pub(crate) card_request_id: Option<String>,
    pub(crate) note: Option<String>,
}

impl DirectLoginPreparation {
    pub(crate) fn is_empty(&self) -> bool {
        self.status.is_none() && self.auto_filled.is_empty() && !self.card_requested && self.note.is_none()
    }
}

/// Deterministic, valid request id for a direct-path credential card on one
/// exact origin (idempotent across repeated observations).
pub(crate) fn direct_card_request_id(origin: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in origin.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("direct-{hash:016x}")
}

pub(crate) use operator_bridge::RuntimeCollaboration;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use anvil_agent::credentials::CredentialSecrets;
use anvil_agent::events::{AgentId as EventAgentId, EventDraft, EventKind};
use anvil_agent::policy::AuditEntry;
use anvil_agent::workspace::WorkspaceStore;
use anvil_browser_session::broker::BrokerStatus;
use anvil_browser_session::protocol::{
    ApprovalId, CredentialFieldMeta, HostCredentialNotice, OperatorEventEnvelope, PageAuthState,
    RequestId, SupervisorCommand, bound_text, sanitize_operator_event,
};
use anvil_browser_session::{
    ActivationStarted, ActivationStatus, BrowserBroker, BrowserObservation, BrowserSessionId,
    BrowserSessionMachine, BrowserSessionRecord, CredentialState, DeliveryBatch, EventBatch,
    FillOutcome, MachineOutcome, OpenOutcome, OperatorDelivery, OperatorEvent, SessionClock,
    SessionError, StartActivation, SupervisorAction,
};
use tauri::{AppHandle, Emitter};

/// Workspace id holding the default Anvi collaborative workspace.
pub const DEFAULT_WORKSPACE_ID: &str = "workspace-default";
/// Default persistent browser session id.
pub const DEFAULT_SESSION_ID: &str = "default";
/// Tauri invalidation event emitted after a runtime mutation (no page text or
/// credential values are ever carried; ids/kinds only).
pub const ANVI_CHANGED_EVENT: &str = "anvil://anvi-changed";

/// Wall clock implementing both the session machine clock and the workspace /
/// policy clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemRuntimeClock;

impl SessionClock for SystemRuntimeClock {
    fn now_ms(&self) -> u64 {
        anvil_agent::clock::unix_ms()
    }
}

impl anvil_agent::clock::Clock for SystemRuntimeClock {
    fn now_ms(&self) -> u64 {
        anvil_agent::clock::unix_ms()
    }
}

/// Runtime construction inputs for the real desktop host (and test seams).
#[derive(Clone)]
pub struct AnviRuntimeConfig {
    /// Host data directory (`<dataDir>/anvi/workspaces/<workspaceId>` lives
    /// under it).
    pub data_dir: PathBuf,
    /// Anvi workspace id (default [`DEFAULT_WORKSPACE_ID`]).
    pub workspace_id: String,
    /// Default browser session id (default [`DEFAULT_SESSION_ID`]).
    pub session_id: BrowserSessionId,
    /// Catalog database carrying encrypted `superbot-login:*` rows.
    pub catalog_database: Option<PathBuf>,
    /// Host app handle used for the `anvil://anvi-changed` invalidation event
    /// and broker pane/tab events; `None` in unit tests without a Tauri app.
    pub app: Option<AppHandle>,
}

impl std::fmt::Debug for AnviRuntimeConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AnviRuntimeConfig")
            .field("data_dir", &self.data_dir)
            .field("workspace_id", &self.workspace_id)
            .field("session_id", &self.session_id)
            .field("catalog_database", &self.catalog_database)
            .field("app", &self.app.is_some())
            .finish()
    }
}

impl AnviRuntimeConfig {
    /// Creates a config rooted at `data_dir` with default workspace/session.
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            workspace_id: DEFAULT_WORKSPACE_ID.into(),
            session_id: BrowserSessionId::from(DEFAULT_SESSION_ID),
            catalog_database: None,
            app: None,
        }
    }

    /// Sets the catalog database carrying encrypted saved credentials.
    pub fn with_catalog_database(mut self, database: Option<PathBuf>) -> Self {
        self.catalog_database = database;
        self
    }

    /// Sets the Anvi workspace id.
    pub fn with_workspace_id(mut self, workspace_id: impl Into<String>) -> Self {
        self.workspace_id = workspace_id.into();
        self
    }

    /// Sets the default browser session id.
    pub fn with_session_id(mut self, session_id: impl Into<BrowserSessionId>) -> Self {
        self.session_id = session_id.into();
        self
    }

    /// Sets the host app handle.
    pub fn with_app(mut self, app: AppHandle) -> Self {
        self.app = Some(app);
        self
    }
}

/// Value-free metadata for one collaborative missing-credential request that
/// the trusted UI must surface as a real credential card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CollaborativeCredentialCardRequest {
    pub(crate) session_id: BrowserSessionId,
    pub(crate) request_id: RequestId,
    pub(crate) origin: String,
    pub(crate) display_site: String,
    pub(crate) fields: Vec<CredentialFieldMeta>,
    pub(crate) message: Option<String>,
}

/// Host sink projecting one collaborative `AskUserForCredentials` supervisor
/// action into the trusted credential card UI. Production implements this over
/// a `Weak<Superbot>` so the runtime never owns the coordinator and no
/// reference cycle exists.
pub(crate) trait CollaborativeCredentialCardSink: Send + Sync {
    /// Idempotently ensures one pending credential card exists for the auth
    /// request. Returns `true` only when a usable card is present; failures
    /// fail closed while the collaborative event/action stays visible.
    fn ensure_credential_card(&self, request: &CollaborativeCredentialCardRequest) -> bool;
}

type RuntimeMachine<B> = BrowserSessionMachine<
    WorkspaceBrowserSessionStore,
    B,
    SharedCredentialPolicy,
    SharedActionGate,
>;

struct RuntimeCore<B: BrowserBroker + Send + 'static> {
    machine: RuntimeMachine<B>,
    policy: SharedCredentialPolicy,
    gate: SharedActionGate,
    workspace: WorkspaceStore,
    app: Option<AppHandle>,
    credential_card_sink: Option<Arc<dyn CollaborativeCredentialCardSink>>,
    mirror_errors: u64,
    /// Last emitted page-report fingerprint per session/activation (dedupes
    /// repeated identical observations from operator tool steps).
    last_page_report: HashMap<String, String>,
    /// Last emitted progress fingerprint per session/activation (dedupes
    /// repeated identical progress updates).
    last_progress: HashMap<String, String>,
    /// Last document id + origin auto-filled on the direct path per session so
    /// the same document is never refilled repeatedly.
    last_direct_autofill: HashMap<String, String>,
    /// Last origin that already produced (or requested) a direct credential
    /// card, for value-free diagnostics/deduplication.
    last_direct_card: HashMap<String, String>,
}

/// Anvi collaborative browser runtime owning the real
/// [`BrowserSessionMachine`] over the host adapters.
pub struct AnviBrowserRuntime<B: BrowserBroker + Send + 'static> {
    inner: Mutex<RuntimeCore<B>>,
    session_id: BrowserSessionId,
}

impl<B: BrowserBroker + Send + 'static> std::fmt::Debug for AnviBrowserRuntime<B> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AnviBrowserRuntime")
            .field("session_id", &self.session_id)
            .finish()
    }
}

/// Host broker runtime type managed by the desktop app.
pub type HostAnviBrowserRuntime = AnviBrowserRuntime<TauriBrowserBroker>;

/// Managed state wrapper for the Tauri desktop app (`app.manage`).
#[derive(Clone)]
pub struct AnviRuntimeHandle(pub Arc<HostAnviBrowserRuntime>);

impl AnviRuntimeHandle {
    /// Borrows the managed runtime.
    pub fn runtime(&self) -> &Arc<HostAnviBrowserRuntime> {
        &self.0
    }

    /// Consumes the handle and returns the shared runtime.
    pub fn into_runtime(self) -> Arc<HostAnviBrowserRuntime> {
        self.0
    }
}

impl std::ops::Deref for AnviRuntimeHandle {
    type Target = HostAnviBrowserRuntime;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<B: BrowserBroker + Send + 'static> AnviBrowserRuntime<B> {
    /// Assembles the runtime from explicit parts (used by tests with a fake
    /// broker and by the desktop host constructor).
    pub fn assemble(
        config: AnviRuntimeConfig,
        broker: B,
        session_clock: Box<dyn SessionClock>,
        agent_clock: Arc<dyn anvil_agent::clock::Clock>,
    ) -> Result<Arc<Self>, String> {
        let workspace = WorkspaceStore::open_with_clock(
            &config.data_dir,
            &config.workspace_id,
            agent_clock.clone(),
        )
        .map_err(|error| format!("anvi workspace unavailable ({})", error.code()))?;
        let audit_path = workspace.audit_log_path();
        let gate = SharedActionGate::new(AnviActionGate::new(agent_clock, audit_path));
        let policy = SharedCredentialPolicy::new(CatalogCredentialPolicy::new(
            config.catalog_database.clone(),
        ));
        let store =
            WorkspaceBrowserSessionStore::new(config.data_dir.clone(), config.workspace_id.clone());
        let machine =
            BrowserSessionMachine::new(store, broker, policy.clone(), gate.clone(), session_clock);
        Ok(Arc::new(Self {
            inner: Mutex::new(RuntimeCore {
                machine,
                policy,
                gate,
                workspace,
                app: config.app.clone(),
                credential_card_sink: None,
                mirror_errors: 0,
                last_page_report: HashMap::new(),
                last_progress: HashMap::new(),
                last_direct_autofill: HashMap::new(),
                last_direct_card: HashMap::new(),
            }),
            session_id: config.session_id.clone(),
        }))
    }

    fn lock(&self) -> MutexGuard<'_, RuntimeCore<B>> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Default persistent session id configured for this runtime.
    pub fn default_session(&self) -> BrowserSessionId {
        self.session_id.clone()
    }

    /// Whether this runtime was assembled with a live Tauri app handle (the
    /// desktop host sets it so browser.open can wait for the pane to mount).
    pub(crate) fn has_host_app(&self) -> bool {
        self.lock().app.is_some()
    }

    /// Registers the host sink that turns collaborative `AskUserForCredentials`
    /// actions into trusted credential cards. Wired once by the desktop host
    /// startup (weak coordinator handle); absent in pure runtime tests.
    pub(crate) fn set_collaborative_credential_card_sink(
        &self,
        sink: Arc<dyn CollaborativeCredentialCardSink>,
    ) {
        self.lock().credential_card_sink = Some(sink);
    }

    /// Native machine wait timeout configuration (seconds/ms pass-through).
    pub fn set_wait_timeout_ms(&self, timeout_ms: u64) {
        self.lock().machine.set_wait_timeout_ms(timeout_ms);
    }

    /// Number of event-mirror append failures observed (diagnostics/tests).
    pub fn mirror_error_count(&self) -> u64 {
        self.lock().mirror_errors
    }

    /// Ensures the session record exists (creates a fresh active session when
    /// absent, rejects a closed session id).
    pub fn ensure_session(
        &self,
        session: &BrowserSessionId,
    ) -> Result<BrowserSessionRecord, SessionError> {
        self.lock().machine.ensure_session(session)
    }

    /// Persisted session record (tab binding, last URL/title/observation).
    pub fn session_record(
        &self,
        session: &BrowserSessionId,
    ) -> Result<BrowserSessionRecord, SessionError> {
        self.lock().machine.session_record(session)
    }

    /// Active activation summary, if any.
    pub fn activation_status(
        &self,
        session: &BrowserSessionId,
    ) -> Result<Option<anvil_browser_session::machine::ActivationSummary>, SessionError> {
        self.lock().machine.activation_status(session)
    }

    /// Broker status (attached flag, persistent binding, bounded URL/title).
    pub fn broker_status(
        &self,
        session: &BrowserSessionId,
    ) -> Result<Option<BrokerStatus>, SessionError> {
        self.lock().machine.broker_status(session)
    }

    /// Opens/navigates the persistent session page (reusing the owned tab when
    /// usable) and returns the binding plus fresh bounded observation.
    pub fn open(&self, session: &BrowserSessionId, url: &str) -> Result<OpenOutcome, SessionError> {
        let mut core = self.lock();
        let observation = core.machine.open_page(session, url)?;
        let record = core.machine.session_record(session)?;
        let tab = record.tab.ok_or(SessionError::Broker(
            anvil_browser_session::BrokerError::NotFound,
        ))?;
        core.gate.lock().record_read_action(
            session,
            "browser.open",
            &format!("open url={}", redacted_text(&observation.url, 200)),
        );
        core.mirror_observation(session, &observation);
        core.emit_changed(session, "browser_observation");
        Ok(OpenOutcome { tab, observation })
    }

    /// Fresh observation of the current shared session page.
    pub fn observe_current(
        &self,
        session: &BrowserSessionId,
    ) -> Result<BrowserObservation, SessionError> {
        let mut core = self.lock();
        let observation = core.machine.observe_current(session)?;
        core.gate.lock().record_read_action(
            session,
            "browser.observe",
            &format!("observe url={}", redacted_text(&observation.url, 200)),
        );
        core.mirror_observation(session, &observation);
        core.emit_changed(session, "browser_observation");
        Ok(observation)
    }

    /// Direct main-agent observation with host-only saved-credential auto-fill.
    /// Mirrors the final observation into the workspace event log and records
    /// one audited read action; credential values never leave the host.
    pub(crate) fn direct_observe(
        &self,
        session: &BrowserSessionId,
    ) -> Result<(BrowserObservation, DirectLoginPreparation), SessionError> {
        let mut core = self.lock();
        let (observation, prep) = core.direct_login_prepare(session)?;
        core.gate.lock().record_read_action(
            session,
            "browser.observe",
            &format!("observe url={}", redacted_text(&observation.url, 200)),
        );
        core.mirror_observation(session, &observation);
        core.emit_changed(session, "browser_observation");
        Ok((observation, prep))
    }

    /// Direct open: reuse the persistent owned tab, navigate if needed, then
    /// run host login preparation and return the fresh observation.
    pub(crate) fn direct_open(
        &self,
        session: &BrowserSessionId,
        url: &str,
    ) -> Result<(OpenOutcome, DirectLoginPreparation), SessionError> {
        let outcome = self.open(session, url)?;
        let (observation, prep) = self.direct_observe(session)?;
        Ok((
            OpenOutcome {
                tab: outcome.tab,
                observation,
            },
            prep,
        ))
    }

    /// Direct bounded visible text read after host login preparation.
    pub(crate) fn direct_page_text(
        &self,
        session: &BrowserSessionId,
        selector: Option<&str>,
    ) -> Result<(anvil_browser_session::PageContent, BrowserObservation, DirectLoginPreparation), SessionError> {
        let mut core = self.lock();
        let (observation, prep) = core.direct_login_prepare(session)?;
        let content = core.machine.page_text(session, selector)?;
        core.gate.lock().record_read_action(
            session,
            "browser.text",
            &format!("text url={}", redacted_text(&observation.url, 200)),
        );
        core.mirror_observation(session, &observation);
        core.emit_changed(session, "browser_observation");
        Ok((content, observation, prep))
    }

    /// Direct bounded HTML read after host login preparation.
    pub(crate) fn direct_page_html(
        &self,
        session: &BrowserSessionId,
        selector: Option<&str>,
    ) -> Result<(anvil_browser_session::PageContent, BrowserObservation, DirectLoginPreparation), SessionError> {
        let mut core = self.lock();
        let (observation, prep) = core.direct_login_prepare(session)?;
        let content = core.machine.page_html(session, selector)?;
        core.gate.lock().record_read_action(
            session,
            "browser.html",
            &format!("html url={}", redacted_text(&observation.url, 200)),
        );
        core.mirror_observation(session, &observation);
        core.emit_changed(session, "browser_observation");
        Ok((content, observation, prep))
    }

    /// Direct action: host login preparation first (so a login submit click
    /// sees auto-filled fields), then the guarded machine act (gate/audit and
    /// approval-required semantics unchanged).
    pub(crate) fn direct_act(
        &self,
        session: &BrowserSessionId,
        act: anvil_browser_session::BrowserAct,
    ) -> Result<(BrowserObservation, DirectLoginPreparation), SessionError> {
        let prep = {
            let mut core = self.lock();
            let (_observation, prep) = core.direct_login_prepare(session)?;
            prep
        };
        let observation = self.act(session, act)?;
        Ok((observation, prep))
    }

    /// Direct explicit close of the owned tab/binding; the session stays
    /// active so a later `browser.open` creates a fresh owned tab.
    pub(crate) fn direct_close(&self, session: &BrowserSessionId) -> Result<bool, SessionError> {
        let mut core = self.lock();
        let closed = core.machine.close_page(session)?;
        core.last_direct_autofill.remove(session.as_str());
        core.last_direct_card.remove(session.as_str());
        core.gate.lock().record_read_action(
            session,
            "browser.close",
            if closed { "close owned page" } else { "close owned page (none)" },
        );
        core.append_event(
            EventKind::BrowserBlocked,
            EventAgentId::host(),
            None,
            session,
            false,
            serde_json::json!({ "reason": "owned browser page closed by direct tool", "source": "direct_browser" }),
        );
        core.emit_changed(session, "browser_closed");
        Ok(closed)
    }

    /// Supervisor direct browser action. Read actions execute immediately;
    /// gated write/sensitive actions return
    /// [`SessionError::ApprovalRequired`] with a pending ticket that
    /// [`Self::resolve_approval`] + [`Self::act_approved`] complete.
    pub fn act(
        &self,
        session: &BrowserSessionId,
        act: anvil_browser_session::BrowserAct,
    ) -> Result<BrowserObservation, SessionError> {
        let mut core = self.lock();
        let kind = act.kind_name();
        match core.machine.act(session, act) {
            Ok(observation) => {
                core.mirror_observation(session, &observation);
                core.emit_changed(session, "browser_observation");
                Ok(observation)
            }
            Err(error) => {
                if let SessionError::ApprovalRequired(approval_id) = &error {
                    let payload = serde_json::json!({
                        "approvalId": approval_id.as_str(),
                        "action": kind,
                        "summary": redacted_text(&format!("browser act {kind} requires explicit approval"), 200),
                        "risk": "write_or_sensitive",
                    });
                    core.append_event(
                        EventKind::ApprovalRequested,
                        EventAgentId::anvi(),
                        None,
                        session,
                        true,
                        payload,
                    );
                }
                core.emit_changed(session, "browser_approval");
                Err(error)
            }
        }
    }

    /// Executes one previously approved supervisor `act` (one-shot, signature
    /// bound by the state machine).
    pub fn act_approved(
        &self,
        session: &BrowserSessionId,
        approval_id: &ApprovalId,
        act: anvil_browser_session::BrowserAct,
    ) -> Result<BrowserObservation, SessionError> {
        let mut core = self.lock();
        let observation = core.machine.act_approved(session, approval_id, act)?;
        core.mirror_observation(session, &observation);
        core.emit_changed(session, "browser_observation");
        Ok(observation)
    }

    /// Starts an operator activation on the session, reusing the persistent
    /// tab/page when one exists and opening/navigating only when needed.
    pub fn start_operator(
        &self,
        session: &BrowserSessionId,
        goal: &str,
    ) -> Result<ActivationStarted, SessionError> {
        self.start_operator_with(session, StartActivation::new(goal))
    }

    /// Like [`Self::start_operator`] but records the URL for the first page
    /// open on this session.
    pub fn start_operator_at(
        &self,
        session: &BrowserSessionId,
        goal: &str,
        url: &str,
    ) -> Result<ActivationStarted, SessionError> {
        self.start_operator_with(session, StartActivation::new(goal).with_url(url))
    }

    fn start_operator_with(
        &self,
        session: &BrowserSessionId,
        request: StartActivation,
    ) -> Result<ActivationStarted, SessionError> {
        let mut core = self.lock();
        let started = core.machine.start_activation(session, request)?;
        if let Some(observation) = &started.observation {
            core.mirror_observation(session, observation);
        }
        core.mirror_deliveries(session, &started.deliveries);
        core.emit_changed(session, "operator_started");
        Ok(started)
    }

    /// Continues the active activation or starts a follow-up activation on the
    /// same persistent session/tab (never a new tab when the owned tab is
    /// still usable).
    pub fn continue_operator(
        &self,
        session: &BrowserSessionId,
        instruction: Option<String>,
    ) -> Result<ActivationStarted, SessionError> {
        let mut core = self.lock();
        let started = core.machine.continue_activation(session, instruction)?;
        if let Some(observation) = &started.observation {
            core.mirror_observation(session, observation);
        }
        core.mirror_deliveries(session, &started.deliveries);
        core.emit_changed(session, "operator_continued");
        Ok(started)
    }

    /// Routes one supervisor command (`continue/steer/answer/auth_decision/stop`)
    /// into the session machine.
    pub fn send_supervisor_command(
        &self,
        session: &BrowserSessionId,
        command: SupervisorCommand,
    ) -> Result<MachineOutcome, SessionError> {
        let mut core = self.lock();
        let outcome = core.machine.apply_supervisor_command(session, command)?;
        core.mirror_outcome(session, &outcome);
        core.emit_changed(session, "supervisor_command");
        Ok(outcome)
    }

    /// Applies one sanitized operator event to the session machine (operator
    /// bridge / direct test path). Consecutive identical `page_report` or
    /// `progress` updates within the same activation are structurally deduped
    /// before they reach the machine/workspace event log; any content change
    /// (or a new activation) is emitted again.
    pub fn apply_operator_event(
        &self,
        session: &BrowserSessionId,
        event: OperatorEvent,
    ) -> Result<MachineOutcome, SessionError> {
        let mut core = self.lock();
        let activation_id = core
            .machine
            .activation_status(session)
            .ok()
            .flatten()
            .map(|summary| summary.id.as_str().to_string());
        let page_key = activation_id
            .as_deref()
            .and_then(|id| page_report_fingerprint(id, &event));
        if let Some(key) = &page_key
            && core.last_page_report.get(session.as_str()) == Some(key)
        {
            return Ok(empty_outcome());
        }
        let progress_key = activation_id
            .as_deref()
            .and_then(|id| progress_fingerprint(id, &event));
        if let Some(key) = &progress_key
            && core.last_progress.get(session.as_str()) == Some(key)
        {
            return Ok(empty_outcome());
        }
        let outcome = core.machine.apply_operator_event(session, event)?;
        if let Some(key) = page_key {
            core.last_page_report.insert(session.as_str().to_string(), key);
        }
        if let Some(key) = progress_key {
            core.last_progress.insert(session.as_str().to_string(), key);
        }
        core.mirror_outcome(session, &outcome);
        core.emit_changed(session, "operator_event");
        Ok(outcome)
    }

    /// Operator events with `seq > cursor` (bounded page).
    pub fn events_since(
        &self,
        session: &BrowserSessionId,
        cursor: u64,
        limit: usize,
    ) -> Result<EventBatch, SessionError> {
        self.lock().machine.events_since(session, cursor, limit)
    }

    /// Supervisor/host deliveries with `seq > cursor` (bounded page).
    pub fn deliveries_for(
        &self,
        session: &BrowserSessionId,
        cursor: u64,
        limit: usize,
    ) -> Result<DeliveryBatch, SessionError> {
        self.lock().machine.deliveries_for(session, cursor, limit)
    }

    /// Host callback: injects the saved/user-supplied credential for a pending
    /// auth request through the broker. Values never leave host memory.
    pub fn perform_credential_injection(
        &self,
        session: &BrowserSessionId,
        request_id: &RequestId,
    ) -> Result<MachineOutcome, SessionError> {
        let mut core = self.lock();
        let outcome = core
            .machine
            .perform_credential_injection(session, request_id)?;
        core.mirror_outcome(session, &outcome);
        core.emit_changed(session, "credential_injection");
        Ok(outcome)
    }

    /// Convenience wrapper returning the value-free fill outcome for a pending
    /// auth request (`Filled{fields}` / `VerificationRequired` / `Rejected` /
    /// `Unavailable{state}`), mirroring the outcome event like
    /// [`Self::perform_credential_injection`].
    pub fn fill_saved_login(
        &self,
        session: &BrowserSessionId,
        request_id: &RequestId,
    ) -> Result<FillOutcome, SessionError> {
        let outcome = self.perform_credential_injection(session, request_id)?;
        Ok(fill_outcome_from_machine_outcome(&outcome))
    }

    /// Host callback: the trusted UI stored user-supplied credentials for a
    /// pending auth request. `CatalogCredentialPolicy` must now report
    /// `UserSupplied`/`Available`.
    pub fn user_supplied_credentials(
        &self,
        session: &BrowserSessionId,
        request_id: &RequestId,
    ) -> Result<MachineOutcome, SessionError> {
        let mut core = self.lock();
        let outcome = core
            .machine
            .user_supplied_credentials(session, request_id)?;
        core.mirror_outcome(session, &outcome);
        core.emit_changed(session, "credential_injection");
        Ok(outcome)
    }

    /// Host callback: the user completed verification (captcha/MFA) on the
    /// same persistent page; resumes the same activation/tab.
    pub fn user_completed_verification(
        &self,
        session: &BrowserSessionId,
        request_id: &RequestId,
    ) -> Result<MachineOutcome, SessionError> {
        let mut core = self.lock();
        let outcome = core
            .machine
            .user_completed_verification(session, request_id)?;
        core.mirror_outcome(session, &outcome);
        core.emit_changed(session, "verification_completed");
        Ok(outcome)
    }

    /// Trusted supervisor/UI approval decision for one pending machine
    /// approval id. Resolves the backing policy ticket (audited one-shot grant
    /// or denial) and the state machine ticket.
    pub fn resolve_approval(
        &self,
        session: &BrowserSessionId,
        approval_id: &ApprovalId,
        approved: bool,
    ) -> Result<MachineOutcome, SessionError> {
        let mut core = self.lock();
        // The policy engine audits the approve/deny decision; a missing
        // backing ticket is not fatal (the machine decision is authoritative).
        let _ = core.gate.lock().resolve_policy_approval(session, approved);
        let outcome = core
            .machine
            .resolve_approval(session, approval_id, approved)?;
        core.mirror_outcome(session, &outcome);
        core.emit_changed(session, "approval_decided");
        Ok(outcome)
    }

    /// Advances time-based wait deadlines (`tick` driver).
    pub fn tick(&self, session: &BrowserSessionId) -> Result<MachineOutcome, SessionError> {
        let mut core = self.lock();
        let outcome = core.machine.tick(session)?;
        core.mirror_outcome(session, &outcome);
        core.emit_changed(session, "tick");
        Ok(outcome)
    }

    /// Stops the active activation, keeps the persistent page/session open.
    pub fn stop_operator(
        &self,
        session: &BrowserSessionId,
        reason: Option<&str>,
    ) -> Result<MachineOutcome, SessionError> {
        let mut core = self.lock();
        let outcome = core.machine.stop_activation(session, reason)?;
        core.mirror_outcome(session, &outcome);
        core.emit_changed(session, "operator_stopped");
        Ok(outcome)
    }

    /// Operator disconnected: fail closed, keep the page for a later run.
    pub fn disconnect_operator(
        &self,
        session: &BrowserSessionId,
    ) -> Result<MachineOutcome, SessionError> {
        let mut core = self.lock();
        let outcome = core.machine.disconnect_operator(session)?;
        core.mirror_outcome(session, &outcome);
        core.emit_changed(session, "operator_disconnected");
        Ok(outcome)
    }

    /// Host notification that the bound isolated tab disappeared. Clears the
    /// binding so the next activation may create a new one.
    pub fn on_tab_closed(
        &self,
        session: &BrowserSessionId,
    ) -> Result<MachineOutcome, SessionError> {
        let mut core = self.lock();
        let outcome = core.machine.on_tab_closed(session)?;
        core.mirror_outcome(session, &outcome);
        core.emit_changed(session, "tab_closed");
        Ok(outcome)
    }

    /// Explicitly closes the session and its owned tab (the only path that
    /// ends the persistent page).
    pub fn close_session(&self, session: &BrowserSessionId) -> Result<(), SessionError> {
        let mut core = self.lock();
        core.machine.close_session(session)?;
        core.append_event(
            EventKind::BrowserBlocked,
            EventAgentId::host(),
            None,
            session,
            false,
            serde_json::json!({ "reason": "session closed explicitly", "source": "anvi_runtime" }),
        );
        core.emit_changed(session, "session_closed");
        Ok(())
    }

    /// Encrypts and stores user-supplied credentials for an exact canonical
    /// origin (payload shape shared with the credential card store and the
    /// operator saved-login loader). Values are host-only inputs; nothing is
    /// returned or logged.
    pub fn store_user_credentials(
        &self,
        origin: &str,
        secrets: &CredentialSecrets,
    ) -> Result<CredentialSnapshot, CredentialStoreError> {
        self.lock()
            .policy
            .lock()
            .store_user_credentials(origin, secrets)
    }

    /// Convenience for the trusted UI: stores an account + password pair
    /// encrypted for the exact origin.
    pub fn store_account_credentials(
        &self,
        origin: &str,
        account: &str,
        password: &str,
    ) -> Result<CredentialSnapshot, CredentialStoreError> {
        self.lock()
            .policy
            .lock()
            .store_account_credentials(origin, account, password)
    }

    /// Safe credential status for one origin (no values).
    pub fn credential_status(&self, origin: &str) -> CredentialSnapshot {
        self.lock().policy.lock().status(origin)
    }

    /// Marks an origin's stored credential as rejected in runtime state
    /// without deleting the encrypted row (trusted supervisor/UI signal; never
    /// an automatic re-prompt).
    pub fn mark_credentials_rejected(&self, origin: &str) {
        self.lock().policy.lock().mark_rejected(origin);
    }

    /// Persisted workspace audit entries (newest last, bounded).
    pub fn audit_entries(&self, limit: usize) -> Vec<AuditEntry> {
        self.lock().gate.lock().audit_entries(limit)
    }

    /// Number of backing policy approval tickets pending (diagnostics/tests).
    pub fn pending_policy_approvals(&self) -> usize {
        self.lock().gate.lock().pending_policy_approval_count()
    }

    /// Mirrored `anvil-agent` workspace events with `seq > after_seq`.
    pub fn workspace_events_since(
        &self,
        after_seq: u64,
        limit: usize,
    ) -> Result<Vec<anvil_agent::events::AgentEvent>, SessionError> {
        self.lock()
            .workspace
            .events_since(after_seq, limit)
            .map_err(|error| {
                SessionError::InvalidPayload(format!(
                    "workspace event read failed ({})",
                    error.code()
                ))
            })
    }

    /// Latest mirrored workspace event sequence.
    pub fn latest_workspace_event_seq(&self) -> u64 {
        self.lock().workspace.latest_event_seq()
    }

    /// Collaboration sink for a browser operator mounted on this session tab
    /// (ARCH-04 wires this into the collaborative operator dispatch).
    #[allow(dead_code)]
    pub(crate) fn collaboration_for(
        self: &Arc<Self>,
        session: &BrowserSessionId,
    ) -> Arc<dyn crate::superbot::browser::collab::OperatorCollaboration> {
        let control: Arc<dyn AnviBrowserControl> = self.clone();
        Arc::new(RuntimeCollaboration::new(control, session.clone()))
    }
}

impl AnviBrowserRuntime<TauriBrowserBroker> {
    /// Desktop host constructor: real Tauri broker, encrypted catalog policy,
    /// workspace audit gate and session store, all under `data_dir`. It is
    /// registered in the desktop setup via
    /// `app.manage(AnviRuntimeHandle(runtime.clone()))`.
    pub fn host(
        app: AppHandle,
        browser: Arc<crate::browser::Browser>,
        data_dir: impl Into<PathBuf>,
        catalog_database: Option<PathBuf>,
    ) -> Result<Arc<Self>, String> {
        let data_dir = data_dir.into();
        let config = AnviRuntimeConfig::new(data_dir.clone())
            .with_catalog_database(catalog_database.clone())
            .with_app(app.clone());
        let broker = TauriBrowserBroker::new(app, browser, data_dir, catalog_database);
        Self::assemble(
            config,
            broker,
            Box::new(SystemRuntimeClock),
            Arc::new(SystemRuntimeClock),
        )
    }
}

/// Extracts the value-free [`FillOutcome`] from a credential-injection machine
/// outcome (host notice delivery).
pub fn fill_outcome_from_machine_outcome(outcome: &MachineOutcome) -> FillOutcome {
    for delivery in &outcome.deliveries {
        if let Some(notice) = delivery.as_notice() {
            match notice {
                HostCredentialNotice::CredentialFilled { fields_filled, .. } => {
                    return FillOutcome::Filled {
                        fields: fields_filled.clone(),
                    };
                }
                HostCredentialNotice::VerificationRequired { fields, .. } => {
                    return FillOutcome::VerificationRequired {
                        fields: fields.clone(),
                    };
                }
                HostCredentialNotice::CredentialRejected { .. } => return FillOutcome::Rejected,
                HostCredentialNotice::CredentialUnavailable { state, .. } => {
                    return FillOutcome::Unavailable { state: *state };
                }
            }
        }
    }
    // No notice (for example the broker failed closed and the activation was
    // blocked): report the credential as unavailable for the supervisor.
    FillOutcome::Unavailable {
        state: CredentialState::Available,
    }
}

fn empty_outcome() -> MachineOutcome {
    MachineOutcome {
        event: None,
        deliveries: Vec::new(),
        actions: Vec::new(),
    }
}

/// Fingerprint of a sanitized page report under one activation, using the same
/// bounded fields that `mirror_payload_for_event` publishes to the supervisor
/// and UI. `None` for other event kinds.
fn page_report_fingerprint(activation_id: &str, event: &OperatorEvent) -> Option<String> {
    let mut sanitized = event.clone();
    sanitize_operator_event(&mut sanitized);
    let OperatorEvent::PageReport {
        url,
        title,
        text_summary,
        refs_summary,
        auth,
        ..
    } = sanitized
    else {
        return None;
    };
    let parts = (
        activation_id,
        redacted_text(&url, 300),
        redacted_text(&title, 120),
        redacted_text(&text_summary, 600),
        refs_summary.map(|text| redacted_text(&text, 300)),
        serde_json::to_value(auth).unwrap_or(serde_json::Value::Null),
    );
    Some(format!(
        "page:{}",
        serde_json::to_string(&parts).unwrap_or_default()
    ))
}

/// Fingerprint of a sanitized progress update under one activation. `None`
/// for other event kinds.
fn progress_fingerprint(activation_id: &str, event: &OperatorEvent) -> Option<String> {
    let mut sanitized = event.clone();
    sanitize_operator_event(&mut sanitized);
    let OperatorEvent::Progress {
        detail,
        step,
        url,
        title,
        task_id,
    } = sanitized
    else {
        return None;
    };
    let parts = (
        activation_id,
        redacted_text(&detail, 300),
        step.map(|text| redacted_text(&text, 120)),
        url.map(|text| redacted_text(&text, 300)),
        title.map(|text| redacted_text(&text, 120)),
        task_id.map(|id| id.as_str().to_string()),
    );
    Some(format!(
        "progress:{}",
        serde_json::to_string(&parts).unwrap_or_default()
    ))
}

fn event_kind_for_payload(payload: &OperatorEvent) -> EventKind {
    match payload {
        OperatorEvent::Progress { .. } => EventKind::BrowserObservation,
        OperatorEvent::PageReport { .. } => EventKind::BrowserPageReport,
        OperatorEvent::Question { .. } => EventKind::BrowserQuestion,
        OperatorEvent::AuthRequired { .. } => EventKind::BrowserAuthRequired,
        OperatorEvent::ApprovalNeeded { .. } => EventKind::BrowserApprovalNeeded,
        OperatorEvent::Done { .. } => EventKind::BrowserDone,
        OperatorEvent::Blocked { .. } => EventKind::BrowserBlocked,
        OperatorEvent::Failed { .. } => EventKind::BrowserFailed,
    }
}

fn payload_kind_label(payload: &OperatorEvent) -> &'static str {
    match payload {
        OperatorEvent::Progress { .. } => "progress",
        OperatorEvent::PageReport { .. } => "page_report",
        OperatorEvent::Question { .. } => "question",
        OperatorEvent::AuthRequired { .. } => "auth_required",
        OperatorEvent::ApprovalNeeded { .. } => "approval_needed",
        OperatorEvent::Done { .. } => "done",
        OperatorEvent::Blocked { .. } => "blocked",
        OperatorEvent::Failed { .. } => "failed",
    }
}

fn event_agent_for(raw: &str) -> EventAgentId {
    EventAgentId::new(raw).unwrap_or_else(|_| EventAgentId::host())
}

fn bounded_fields(fields: &[CredentialFieldMeta]) -> serde_json::Value {
    serde_json::Value::Array(
        fields
            .iter()
            .take(8)
            .map(|field| {
                serde_json::json!({
                    "key": bound_text(&field.key, 32),
                    "fieldType": bound_text(&field.field_type, 24),
                    "label": bound_text(&field.label, 64),
                    "required": field.required,
                    "secret": field.secret,
                })
            })
            .collect(),
    )
}

fn redacted_text(raw: &str, max_chars: usize) -> String {
    anvil_browser_session::redact_and_bound(raw, max_chars)
}

/// Bounded, redacted mirror payload for one operator event envelope. Never
/// carries input values; every free-text field is bounded below the workspace
/// event payload limit.
pub fn mirror_payload_for_event(envelope: &OperatorEventEnvelope) -> serde_json::Value {
    let body = match &envelope.payload {
        OperatorEvent::Progress {
            detail,
            step,
            url,
            title,
            task_id,
        } => serde_json::json!({
            "detail": redacted_text(detail, 300),
            "step": step.as_ref().map(|text| redacted_text(text, 120)),
            "url": url.as_ref().map(|text| redacted_text(text, 300)),
            "title": title.as_ref().map(|text| redacted_text(text, 120)),
            "taskId": task_id.as_ref().map(|id| id.as_str()),
        }),
        OperatorEvent::PageReport {
            url,
            title,
            text_summary,
            refs_summary,
            auth,
            untrusted,
        } => serde_json::json!({
            "url": redacted_text(url, 300),
            "title": redacted_text(title, 120),
            "textSummary": redacted_text(text_summary, 600),
            "refsSummary": refs_summary.as_ref().map(|text| redacted_text(text, 300)),
            "auth": auth,
            "untrusted": untrusted,
        }),
        OperatorEvent::Question {
            message_id,
            question,
            choices,
            context,
        } => serde_json::json!({
            "messageId": message_id.as_str(),
            "question": redacted_text(question, 400),
            "choices": choices.as_ref().map(|items| items
                .iter()
                .take(8)
                .map(|item| redacted_text(item, 80))
                .collect::<Vec<_>>()),
            "context": context.as_ref().map(|text| redacted_text(text, 300)),
        }),
        OperatorEvent::AuthRequired {
            request_id,
            origin,
            display_site,
            reason,
            fields,
            message,
        } => serde_json::json!({
            "requestId": request_id.as_str(),
            "origin": redacted_text(origin, 200),
            "displaySite": redacted_text(display_site, 120),
            "reason": reason,
            "fields": bounded_fields(fields),
            "message": message.as_ref().map(|text| redacted_text(text, 300)),
        }),
        OperatorEvent::ApprovalNeeded {
            action_id,
            summary,
            risk,
            scope_key,
            args_summary,
        } => serde_json::json!({
            "actionId": action_id.as_str(),
            "summary": redacted_text(summary, 300),
            "risk": risk,
            "scopeKey": redacted_text(scope_key, 120),
            "argsSummary": redacted_text(args_summary, 300),
        }),
        OperatorEvent::Done { summary } => {
            serde_json::json!({ "summary": redacted_text(summary, 500) })
        }
        OperatorEvent::Blocked { reason } | OperatorEvent::Failed { reason } => {
            serde_json::json!({ "reason": redacted_text(reason, 300) })
        }
    };
    serde_json::json!({
        "eventId": envelope.id.as_str(),
        "seq": envelope.seq,
        "at": envelope.at,
        "activationId": envelope.activation_id.as_ref().map(|id| id.as_str()),
        "taskId": envelope.task_id.as_ref().map(|id| id.as_str()),
        "kind": payload_kind_label(&envelope.payload),
        "payload": body,
    })
}

/// Bounded mirror payload for one supervisor command / host credential notice
/// delivery (no values).
pub fn mirror_payload_for_delivery(delivery: &OperatorDelivery) -> serde_json::Value {
    match &delivery.payload {
        anvil_browser_session::OperatorInbound::Command { command } => match command {
            SupervisorCommand::Continue { instruction } => serde_json::json!({
                "direction": "to_operator",
                "deliveryId": delivery.id.as_str(),
                "seq": delivery.seq,
                "command": "continue",
                "instruction": instruction.as_ref().map(|text| redacted_text(text, 300)),
            }),
            SupervisorCommand::Steer { instruction } => serde_json::json!({
                "direction": "to_operator",
                "deliveryId": delivery.id.as_str(),
                "seq": delivery.seq,
                "command": "steer",
                "instruction": redacted_text(instruction, 300),
            }),
            SupervisorCommand::Answer { message_id, text } => serde_json::json!({
                "direction": "to_operator",
                "deliveryId": delivery.id.as_str(),
                "seq": delivery.seq,
                "command": "answer",
                "messageId": message_id.as_str(),
                "text": redacted_text(text, 300),
            }),
            SupervisorCommand::AuthDecision {
                request_id,
                decision,
                note,
            } => serde_json::json!({
                "direction": "to_operator",
                "deliveryId": delivery.id.as_str(),
                "seq": delivery.seq,
                "command": "auth_decision",
                "requestId": request_id.as_str(),
                "decision": decision,
                "note": note.as_ref().map(|text| redacted_text(text, 200)),
            }),
            SupervisorCommand::Stop { reason } => serde_json::json!({
                "direction": "to_operator",
                "deliveryId": delivery.id.as_str(),
                "seq": delivery.seq,
                "command": "stop",
                "reason": reason.as_ref().map(|text| redacted_text(text, 200)),
            }),
        },
        anvil_browser_session::OperatorInbound::HostNotice { notice } => match notice {
            HostCredentialNotice::CredentialFilled {
                request_id,
                origin,
                fields_filled,
            } => serde_json::json!({
                "direction": "to_operator",
                "deliveryId": delivery.id.as_str(),
                "seq": delivery.seq,
                "notice": "credential_filled",
                "requestId": request_id.as_str(),
                "origin": redacted_text(origin, 200),
                "fieldsFilled": fields_filled.iter().take(8).map(|field| redacted_text(field, 32)).collect::<Vec<_>>(),
            }),
            HostCredentialNotice::CredentialUnavailable {
                request_id,
                origin,
                state,
            } => serde_json::json!({
                "direction": "to_operator",
                "deliveryId": delivery.id.as_str(),
                "seq": delivery.seq,
                "notice": "credential_unavailable",
                "requestId": request_id.as_str(),
                "origin": redacted_text(origin, 200),
                "state": state,
            }),
            HostCredentialNotice::CredentialRejected { request_id, origin } => serde_json::json!({
                "direction": "to_operator",
                "deliveryId": delivery.id.as_str(),
                "seq": delivery.seq,
                "notice": "credential_rejected",
                "requestId": request_id.as_str(),
                "origin": redacted_text(origin, 200),
            }),
            HostCredentialNotice::VerificationRequired {
                request_id,
                origin,
                fields,
            } => serde_json::json!({
                "direction": "to_operator",
                "deliveryId": delivery.id.as_str(),
                "seq": delivery.seq,
                "notice": "verification_required",
                "requestId": request_id.as_str(),
                "origin": redacted_text(origin, 200),
                "fields": fields.as_ref().map(|items| bounded_fields(items)),
            }),
        },
    }
}

impl<B: BrowserBroker + Send + 'static> RuntimeCore<B> {
    /// Host-only direct-path login preparation: observe, and when the page is
    /// a visible login form on an exact canonical origin, auto-fill saved
    /// credentials once per document or request one trusted credential card.
    /// Every returned string is value-free (field keys/metadata only).
    fn direct_login_prepare(
        &mut self,
        session: &BrowserSessionId,
    ) -> Result<(BrowserObservation, DirectLoginPreparation), SessionError> {
        let observation = self.machine.observe_current(session)?;
        let mut prep = DirectLoginPreparation::default();
        if observation.auth_state != PageAuthState::LoginDetected {
            if observation.auth_state == PageAuthState::VerificationRequired {
                prep.status = Some(DirectLoginStatus::VerificationRequired);
                prep.note = Some(
                    "页面需要验证码或二次验证，宿主未自动填写凭证；请查看页面并让用户完成验证。"
                        .into(),
                );
            }
            return Ok((observation, prep));
        }
        let Some((origin, display_site)) =
            crate::superbot::browser::observation::credential_site(&observation.url)
        else {
            return Ok((observation, prep));
        };
        let document_id = observation.document_id.clone().unwrap_or_default();
        if document_id.is_empty() {
            prep.status = Some(DirectLoginStatus::Unavailable);
            prep.note = Some(
                "当前页面没有可用的文档标识，宿主未自动填写凭证；请重新观察或提示用户打开浏览器面板后重试。"
                    .into(),
            );
            return Ok((observation, prep));
        }
        let key = format!("{document_id}|{origin}");
        if self.last_direct_autofill.get(session.as_str()) == Some(&key) {
            return Ok((observation, prep));
        }
        let policy_state = self.policy.lock().status(&origin).state;
        if policy_state == CredentialState::Rejected {
            prep.status = Some(DirectLoginStatus::Rejected);
            prep.note = Some(
                "已保存的登录凭证被标记为不可用，宿主未自动填写；请查看页面提示并让用户确认或更新凭证。"
                    .into(),
            );
            return Ok((observation, prep));
        }
        let outcome = match self.machine.direct_auto_login(session) {
            Ok(outcome) => outcome,
            Err(SessionError::Broker(
                anvil_browser_session::BrokerError::TabClosed
                | anvil_browser_session::BrokerError::NotFound,
            )) => {
                prep.status = Some(DirectLoginStatus::Unavailable);
                prep.note = Some(
                    "专属浏览器页面当前不可用，宿主未自动填写凭证；请重新 browser.open 或提示用户打开浏览器面板后重试。"
                        .into(),
                );
                return Ok((observation, prep));
            }
            Err(_) => {
                prep.status = Some(DirectLoginStatus::Unavailable);
                prep.note = Some(
                    "宿主暂时无法自动填写已保存凭证（可能浏览器面板未打开或页面未就绪）；请提示用户打开浏览器面板或稍后重试，不要编造已填写。"
                        .into(),
                );
                return Ok((observation, prep));
            }
        };
        match outcome {
            anvil_browser_session::DirectAutoLoginOutcome::NotLogin => {}
            anvil_browser_session::DirectAutoLoginOutcome::Filled { fields } => {
                self.last_direct_autofill
                    .insert(session.as_str().to_string(), key);
                let keys = if fields.is_empty() {
                    String::from("已保存凭证")
                } else {
                    bound_text(&fields.join("、"), 200)
                };
                prep.status = Some(DirectLoginStatus::Filled);
                prep.auto_filled = fields;
                prep.note = Some(format!(
                    "宿主已自动填写已保存的登录凭证（字段：{keys}）；凭证值不会显示给你。请查看页面并继续下一步。"
                ));
                let fresh = self.machine.observe_current(session)?;
                return Ok((fresh, prep));
            }
            anvil_browser_session::DirectAutoLoginOutcome::VerificationRequired { fields } => {
                let _ = fields;
                prep.status = Some(DirectLoginStatus::VerificationRequired);
                prep.note = Some(
                    "页面需要验证码或二次验证，宿主未自动填写凭证；请查看页面并让用户完成验证。"
                        .into(),
                );
            }
            anvil_browser_session::DirectAutoLoginOutcome::Missing { page } => {
                let request_id = RequestId::new(direct_card_request_id(&page.origin));
                let request = CollaborativeCredentialCardRequest {
                    session_id: session.clone(),
                    request_id: request_id.clone(),
                    origin: page.origin.clone(),
                    display_site: page.display_site.clone(),
                    fields: page.fields.clone(),
                    message: None,
                };
                let payload = serde_json::json!({
                    "source": "direct_browser",
                    "action": "ask_user_for_credentials",
                    "requestId": request_id.as_str(),
                    "origin": redacted_text(&page.origin, 200),
                    "displaySite": redacted_text(&page.display_site, 120),
                    "fields": bounded_fields(&page.fields),
                });
                self.append_event(
                    EventKind::BrowserAuthRequired,
                    EventAgentId::host(),
                    None,
                    session,
                    false,
                    payload,
                );
                let ensured = match self.credential_card_sink.as_ref() {
                    Some(sink) => sink.ensure_credential_card(&request),
                    None => false,
                };
                if ensured {
                    prep.status = Some(DirectLoginStatus::CardRequested);
                    prep.card_requested = true;
                    prep.card_request_id = Some(request_id.as_str().to_string());
                    prep.note = Some(
                        "当前登录页没有可用的已保存凭证：宿主已弹出凭证卡，等待用户保存；保存后请重新 browser.observe/browser.text 或继续操作，不要编造登录成功。"
                            .into(),
                    );
                    self.last_direct_card
                        .insert(session.as_str().to_string(), page.origin);
                } else {
                    prep.status = Some(DirectLoginStatus::Unavailable);
                    prep.note = Some(
                        "当前登录页需要凭证，但凭证卡界面暂不可用；请如实告知用户需要登录或提供凭证，不要编造成功。"
                            .into(),
                    );
                }
            }
            anvil_browser_session::DirectAutoLoginOutcome::Rejected => {
                prep.status = Some(DirectLoginStatus::Rejected);
                prep.note = Some(
                    "已保存的凭证与当前登录页不匹配，宿主未自动填写；请查看页面并让用户确认凭证。"
                        .into(),
                );
            }
            anvil_browser_session::DirectAutoLoginOutcome::Unavailable => {
                prep.status = Some(DirectLoginStatus::Unavailable);
                prep.note = Some(
                    "宿主暂时无法自动填写已保存凭证（可能浏览器面板未打开或页面未就绪）；请提示用户打开浏览器面板或稍后重试，不要编造已填写。"
                        .into(),
                );
            }
        }
        // The `display_site` binding is only a value-free label; keep it out of
        // structured output unless a card request already used it.
        let _ = display_site;
        Ok((observation, prep))
    }

    fn emit_changed(&self, session: &BrowserSessionId, kind: &str) {
        if let Some(app) = &self.app {
            let _ = Emitter::emit(
                app,
                ANVI_CHANGED_EVENT,
                serde_json::json!({
                    "sessionId": session.as_str(),
                    "kind": bound_text(kind, 40),
                }),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn append_event(
        &mut self,
        kind: EventKind,
        agent: EventAgentId,
        task_id: Option<&str>,
        session: &BrowserSessionId,
        untrusted: bool,
        payload: serde_json::Value,
    ) {
        let draft = match EventDraft::new(kind, agent, payload) {
            Ok(draft) => draft
                .with_session_id(session.as_str())
                .with_untrusted(untrusted),
            Err(_) => {
                self.mirror_errors = self.mirror_errors.saturating_add(1);
                return;
            }
        };
        let draft = match task_id {
            Some(task_id) => draft.with_task_id(task_id),
            None => draft,
        };
        if self.workspace.append_event(draft).is_err() {
            self.mirror_errors = self.mirror_errors.saturating_add(1);
        }
    }

    fn mirror_observation(&mut self, session: &BrowserSessionId, observation: &BrowserObservation) {
        let payload = serde_json::json!({
            "source": "broker_observation",
            "url": redacted_text(&observation.url, 300),
            "title": redacted_text(&observation.title, 120),
            "textSummary": redacted_text(&observation.text_summary, 600),
            "refsSummary": observation.refs_summary.as_ref().map(|text| redacted_text(text, 300)),
            "authState": observation.auth_state,
            "documentId": observation.document_id.as_ref().map(|text| redacted_text(text, 64)),
            "snapshotId": observation.snapshot_id.as_ref().map(|text| redacted_text(text, 64)),
            "untrusted": observation.untrusted,
        });
        self.append_event(
            EventKind::BrowserObservation,
            EventAgentId::host(),
            None,
            session,
            observation.untrusted,
            payload,
        );
    }

    fn mirror_deliveries(&mut self, session: &BrowserSessionId, deliveries: &[OperatorDelivery]) {
        for delivery in deliveries {
            let payload = mirror_payload_for_delivery(delivery);
            self.append_event(
                EventKind::Audit,
                EventAgentId::host(),
                None,
                session,
                false,
                payload,
            );
        }
    }

    fn mirror_outcome(&mut self, session: &BrowserSessionId, outcome: &MachineOutcome) {
        if let Some(envelope) = &outcome.event {
            let kind = event_kind_for_payload(&envelope.payload);
            let agent = event_agent_for(envelope.agent.as_str());
            let payload = mirror_payload_for_event(envelope);
            self.append_event(
                kind,
                agent,
                envelope.task_id.as_ref().map(|id| id.as_str()),
                session,
                envelope.untrusted,
                payload,
            );
        }
        self.mirror_deliveries(session, &outcome.deliveries);
        for action in &outcome.actions {
            match action {
                SupervisorAction::AskUserForCredentials {
                    request_id,
                    origin,
                    display_site,
                    fields,
                    message,
                } => {
                    let payload = serde_json::json!({
                        "source": "supervisor_action",
                        "action": "ask_user_for_credentials",
                        "requestId": request_id.as_str(),
                        "origin": redacted_text(origin, 200),
                        "displaySite": redacted_text(display_site, 120),
                        "fields": bounded_fields(fields),
                        "message": message.as_ref().map(|text| redacted_text(text, 300)),
                    });
                    self.append_event(
                        EventKind::BrowserAuthRequired,
                        EventAgentId::host(),
                        None,
                        session,
                        false,
                        payload,
                    );
                    if let Some(sink) = self.credential_card_sink.as_ref() {
                        let request = CollaborativeCredentialCardRequest {
                            session_id: session.clone(),
                            request_id: request_id.clone(),
                            origin: origin.clone(),
                            display_site: display_site.clone(),
                            fields: fields.clone(),
                            message: message.clone(),
                        };
                        let _ = sink.ensure_credential_card(&request);
                    }
                }
                SupervisorAction::RequestCredentialUpdate {
                    request_id,
                    origin,
                    display_site,
                    reason,
                    fields,
                } => {
                    let payload = serde_json::json!({
                        "source": "supervisor_action",
                        "action": "request_credential_update",
                        "requestId": request_id.as_str(),
                        "origin": redacted_text(origin, 200),
                        "displaySite": redacted_text(display_site, 120),
                        "reason": serde_json::to_value(reason).unwrap_or(serde_json::Value::Null),
                        "fields": bounded_fields(fields),
                    });
                    self.append_event(
                        EventKind::BrowserAuthRequired,
                        EventAgentId::host(),
                        None,
                        session,
                        false,
                        payload,
                    );
                }
                SupervisorAction::RequestUserTakeOver {
                    request_id,
                    origin,
                    display_site,
                    reason,
                    fields,
                } => {
                    let payload = serde_json::json!({
                        "source": "supervisor_action",
                        "action": "request_user_take_over",
                        "requestId": request_id.as_str(),
                        "origin": redacted_text(origin, 200),
                        "displaySite": redacted_text(display_site, 120),
                        "reason": serde_json::to_value(reason).unwrap_or(serde_json::Value::Null),
                        "fields": fields.as_ref().map(|items| bounded_fields(items)),
                    });
                    self.append_event(
                        EventKind::BrowserAuthRequired,
                        EventAgentId::host(),
                        None,
                        session,
                        false,
                        payload,
                    );
                }
                SupervisorAction::InjectSavedCredential {
                    request_id, origin, ..
                } => {
                    let payload = serde_json::json!({
                        "source": "supervisor_action",
                        "action": "inject_saved_credential",
                        "requestId": request_id.as_str(),
                        "origin": redacted_text(origin, 200),
                    });
                    self.append_event(
                        EventKind::Audit,
                        EventAgentId::host(),
                        None,
                        session,
                        false,
                        payload,
                    );
                }
                SupervisorAction::SupervisorDecisionRequired {
                    request_id,
                    origin,
                    reason,
                } => {
                    let payload = serde_json::json!({
                        "source": "supervisor_action",
                        "action": "supervisor_decision_required",
                        "requestId": request_id.as_str(),
                        "origin": redacted_text(origin, 200),
                        "reason": serde_json::to_value(reason).unwrap_or(serde_json::Value::Null),
                    });
                    self.append_event(
                        EventKind::BrowserAuthRequired,
                        EventAgentId::host(),
                        None,
                        session,
                        false,
                        payload,
                    );
                }
                SupervisorAction::WaitingForUser {
                    request_id, reason,
                } => {
                    let payload = serde_json::json!({
                        "source": "supervisor_action",
                        "action": "waiting_for_user",
                        "requestId": request_id.as_str(),
                        "reason": serde_json::to_value(reason).unwrap_or(serde_json::Value::Null),
                    });
                    self.append_event(
                        EventKind::BrowserAuthRequired,
                        EventAgentId::host(),
                        None,
                        session,
                        false,
                        payload,
                    );
                }
                SupervisorAction::QuestionPending { message_id } => {
                    let payload = serde_json::json!({
                        "source": "supervisor_action",
                        "action": "question_pending",
                        "messageId": message_id.as_str(),
                    });
                    self.append_event(
                        EventKind::BrowserQuestion,
                        EventAgentId::host(),
                        None,
                        session,
                        false,
                        payload,
                    );
                }
                SupervisorAction::ApprovalRequested {
                    approval_id,
                    action_id,
                    summary,
                    risk,
                    scope_key,
                    untrusted_context,
                } => {
                    let payload = serde_json::json!({
                        "approvalId": approval_id.as_str(),
                        "actionId": action_id.as_str(),
                        "summary": bound_text(summary, 300),
                        "risk": risk,
                        "scopeKey": bound_text(scope_key, 120),
                        "untrustedContext": untrusted_context,
                    });
                    self.append_event(
                        EventKind::ApprovalRequested,
                        EventAgentId::browser_operator(),
                        None,
                        session,
                        *untrusted_context,
                        payload,
                    );
                }
                SupervisorAction::ApprovalDecided {
                    approval_id,
                    action_id,
                    approved,
                    reason,
                    auto,
                } => {
                    let payload = serde_json::json!({
                        "approvalId": approval_id.as_ref().map(|id| id.as_str()),
                        "actionId": action_id.as_str(),
                        "approved": approved,
                        "reason": reason.as_ref().map(|text| bound_text(text, 200)),
                        "auto": auto,
                    });
                    self.append_event(
                        EventKind::ApprovalDecided,
                        EventAgentId::host(),
                        None,
                        session,
                        false,
                        payload,
                    );
                }
                SupervisorAction::WaitTimedOut { wait } => {
                    let payload = serde_json::json!({
                        "source": "supervisor_action",
                        "action": "wait_timed_out",
                        "wait": serde_json::to_value(wait).unwrap_or(serde_json::Value::Null),
                    });
                    self.append_event(
                        EventKind::Audit,
                        EventAgentId::host(),
                        None,
                        session,
                        false,
                        payload,
                    );
                }
                SupervisorAction::ActivationEnded {
                    activation_id,
                    status,
                    reason,
                } => {
                    let payload = serde_json::json!({
                        "source": "supervisor_action",
                        "action": "activation_ended",
                        "activationId": activation_id.as_str(),
                        "status": activation_status_label(*status),
                        "reason": bound_text(reason, 300),
                    });
                    self.append_event(
                        EventKind::TaskStatus,
                        EventAgentId::host(),
                        None,
                        session,
                        false,
                        payload,
                    );
                }
            }
        }
    }
}

/// Action status used by the runtime diagnostics (re-export convenience).
pub fn activation_status_label(status: ActivationStatus) -> &'static str {
    match status {
        ActivationStatus::Running => "running",
        ActivationStatus::WaitingSupervisor => "waiting_supervisor",
        ActivationStatus::WaitingUser => "waiting_user",
        ActivationStatus::WaitingApproval => "waiting_approval",
        ActivationStatus::Done => "done",
        ActivationStatus::Blocked => "blocked",
        ActivationStatus::Failed => "failed",
        ActivationStatus::Stopped => "stopped",
    }
}
