//! ARCH-03 runtime tests: real state machine + real workspace store/
//! credential policy/policy-engine audit gate over a pure fake broker. No
//! Tauri app, GUI, WebView, real site, account or credential is involved.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anvil_browser_session::protocol::{
    ActionId, AuthDecisionKind, AuthRequiredReason, CredentialFieldMeta, MessageId, OperatorEvent,
    PageAuthState, RequestId, RiskClass, SupervisorCommand,
};
use anvil_browser_session::{
    BrokerError, BrokerStatus, BrowserAct, BrowserBroker, BrowserObservation,
    BrowserObservationRef, BrowserSessionId, BrowserSessionStore, BrowserTabBinding,
    CredentialFillRequest, CredentialState, DirectAutoLoginOutcome, DirectLoginPage, FillOutcome,
    OpenOutcome, PageContent, ScrollDirection, SessionClock, SessionError,
};

use super::{
    AnviBrowserRuntime, AnviRuntimeConfig, CollaborativeCredentialCardRequest,
    CollaborativeCredentialCardSink, SystemRuntimeClock, fill_outcome_from_machine_outcome,
    mirror_payload_for_delivery, mirror_payload_for_event,
};

const ORIGIN: &str = "https://accounts.example.test";
const SECRET_SENTINEL: &str = "qa-arch03-not-a-real-credential-77";

/// Deterministic clock implementing both the session and agent clock traits.
#[derive(Clone, Default)]
struct TestClock {
    now: Arc<AtomicU64>,
}

impl TestClock {
    fn new(now_ms: u64) -> Self {
        Self {
            now: Arc::new(AtomicU64::new(now_ms)),
        }
    }

    fn advance(&self, delta_ms: u64) {
        self.now.fetch_add(delta_ms, Ordering::SeqCst);
    }

    fn now_ms(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
}

impl SessionClock for TestClock {
    fn now_ms(&self) -> u64 {
        TestClock::now_ms(self)
    }
}

impl anvil_agent::clock::Clock for TestClock {
    fn now_ms(&self) -> u64 {
        TestClock::now_ms(self)
    }
}

struct FakeState {
    pages: HashMap<String, BrowserTabBinding>,
    next_tab: u64,
    open_calls: u64,
    fresh_tabs: u64,
    close_calls: u64,
    acts: Vec<String>,
    act_summaries: Vec<String>,
    credential_requests: Vec<CredentialFillRequest>,
    fill_outcomes: VecDeque<FillOutcome>,
    observation: BrowserObservation,
    last_fill_outcome: Option<FillOutcome>,
    text_content: String,
    html_content: String,
    text_truncated: bool,
    html_truncated: bool,
    direct_login_outcomes: VecDeque<DirectAutoLoginOutcome>,
    direct_login_errors: VecDeque<BrokerError>,
    direct_login_calls: u64,
}

#[derive(Clone)]
struct FakeBrowserBroker {
    state: Arc<Mutex<FakeState>>,
}

impl FakeBrowserBroker {
    fn new(url: &str) -> Self {
        Self {
            state: Arc::new(Mutex::new(FakeState {
                pages: HashMap::new(),
                next_tab: 0,
                open_calls: 0,
                fresh_tabs: 0,
                close_calls: 0,
                acts: Vec::new(),
                act_summaries: Vec::new(),
                credential_requests: Vec::new(),
                fill_outcomes: VecDeque::new(),
                observation: fake_observation(url),
                last_fill_outcome: None,
                text_content: String::from("qa visible page text"),
                html_content: String::from("<main>qa page</main>"),
                text_truncated: false,
                html_truncated: false,
                direct_login_outcomes: VecDeque::new(),
                direct_login_errors: VecDeque::new(),
                direct_login_calls: 0,
            })),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, FakeState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn open_calls(&self) -> u64 {
        self.lock().open_calls
    }

    fn fresh_tabs(&self) -> u64 {
        self.lock().fresh_tabs
    }

    fn acts(&self) -> Vec<String> {
        self.lock().acts.clone()
    }

    fn credential_requests(&self) -> Vec<CredentialFillRequest> {
        self.lock().credential_requests.clone()
    }

    fn forget_live_pages(&self) {
        self.lock().pages.clear();
    }

    fn push_fill_outcome(&self, outcome: FillOutcome) {
        self.lock().fill_outcomes.push_back(outcome);
    }

    fn close_calls(&self) -> u64 {
        self.lock().close_calls
    }

    fn act_summaries(&self) -> Vec<String> {
        self.lock().act_summaries.clone()
    }

    fn set_text(&self, content: &str, truncated: bool) {
        let mut state = self.lock();
        state.text_content = content.into();
        state.text_truncated = truncated;
    }

    fn set_html(&self, content: &str, truncated: bool) {
        let mut state = self.lock();
        state.html_content = content.into();
        state.html_truncated = truncated;
    }

    fn set_observation(&self, observation: BrowserObservation) {
        self.lock().observation = observation;
    }

    fn push_direct_login_outcome(&self, outcome: DirectAutoLoginOutcome) {
        self.lock().direct_login_outcomes.push_back(outcome);
    }

    fn push_direct_login_error(&self, error: BrokerError) {
        self.lock().direct_login_errors.push_back(error);
    }

    fn direct_login_calls(&self) -> u64 {
        self.lock().direct_login_calls
    }
}

fn fake_observation(url: &str) -> BrowserObservation {
    BrowserObservation {
        url: url.into(),
        title: "Example page".into(),
        text_summary: "qa example text".into(),
        refs_summary: Some("@1 button \"Go\"".into()),
        refs: Vec::new(),
        auth_state: PageAuthState::None,
        document_id: Some("doc-1".into()),
        snapshot_id: Some("7".into()),
        untrusted: true,
    }
}

impl BrowserBroker for FakeBrowserBroker {
    fn open(&mut self, session: &BrowserSessionId, url: &str) -> Result<OpenOutcome, BrokerError> {
        let mut state = self.lock();
        state.open_calls += 1;
        let binding = if let Some(existing) = state.pages.get(session.as_str()).cloned() {
            existing
        } else {
            state.next_tab += 1;
            state.fresh_tabs += 1;
            let binding = BrowserTabBinding {
                tab_id: format!("t{}", state.next_tab),
                profile: "isolated".into(),
                generation: Some(state.fresh_tabs),
            };
            state.pages.insert(session.as_str().into(), binding.clone());
            binding
        };
        let mut observation = state.observation.clone();
        observation.url = url.into();
        state.observation = observation.clone();
        Ok(OpenOutcome {
            tab: binding,
            observation,
        })
    }

    fn observe(&mut self, session: &BrowserSessionId) -> Result<BrowserObservation, BrokerError> {
        let state = self.lock();
        if state.pages.contains_key(session.as_str()) {
            Ok(state.observation.clone())
        } else {
            // A persisted binding whose runtime tab is gone behaves like a
            // closed tab (the only path that allows a new binding).
            Err(BrokerError::TabClosed)
        }
    }

    fn act(
        &mut self,
        session: &BrowserSessionId,
        act: BrowserAct,
    ) -> Result<BrowserObservation, BrokerError> {
        let mut state = self.lock();
        if !state.pages.contains_key(session.as_str()) {
            return Err(BrokerError::TabClosed);
        }
        state.acts.push(act.kind_name().to_string());
        state.act_summaries.push(act.args_summary());
        Ok(state.observation.clone())
    }

    fn page_text(
        &mut self,
        session: &BrowserSessionId,
        selector: Option<&str>,
    ) -> Result<PageContent, BrokerError> {
        let state = self.lock();
        if !state.pages.contains_key(session.as_str()) {
            return Err(BrokerError::TabClosed);
        }
        Ok(PageContent {
            content: state.text_content.clone(),
            truncated: state.text_truncated,
            selector: selector.map(str::to_string),
        })
    }

    fn page_html(
        &mut self,
        session: &BrowserSessionId,
        selector: Option<&str>,
    ) -> Result<PageContent, BrokerError> {
        let state = self.lock();
        if !state.pages.contains_key(session.as_str()) {
            return Err(BrokerError::TabClosed);
        }
        Ok(PageContent {
            content: state.html_content.clone(),
            truncated: state.html_truncated,
            selector: selector.map(str::to_string),
        })
    }

    fn direct_auto_login(
        &mut self,
        session: &BrowserSessionId,
    ) -> Result<DirectAutoLoginOutcome, BrokerError> {
        let mut state = self.lock();
        if !state.pages.contains_key(session.as_str()) {
            return Err(BrokerError::TabClosed);
        }
        state.direct_login_calls += 1;
        if let Some(error) = state.direct_login_errors.pop_front() {
            return Err(error);
        }
        Ok(state
            .direct_login_outcomes
            .pop_front()
            .unwrap_or(DirectAutoLoginOutcome::NotLogin))
    }

    fn inject_credential_fill(
        &mut self,
        session: &BrowserSessionId,
        request: CredentialFillRequest,
    ) -> Result<FillOutcome, BrokerError> {
        let mut state = self.lock();
        if !state.pages.contains_key(session.as_str()) {
            return Err(BrokerError::TabClosed);
        }
        state.credential_requests.push(request.clone());
        let outcome = state
            .fill_outcomes
            .pop_front()
            .unwrap_or_else(|| FillOutcome::Filled {
                fields: request
                    .fields
                    .iter()
                    .map(|field| field.key.clone())
                    .collect(),
            });
        state.last_fill_outcome = Some(outcome.clone());
        Ok(outcome)
    }

    fn close(&mut self, session: &BrowserSessionId) -> Result<(), BrokerError> {
        let mut state = self.lock();
        state.close_calls += 1;
        state.pages.remove(session.as_str());
        Ok(())
    }

    fn status(&mut self, session: &BrowserSessionId) -> Result<Option<BrokerStatus>, BrokerError> {
        let state = self.lock();
        Ok(state
            .pages
            .get(session.as_str())
            .map(|binding| BrokerStatus {
                attached: true,
                tab: Some(binding.clone()),
                url: state.observation.url.clone(),
                title: state.observation.title.clone(),
            }))
    }
}

fn scratch(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "anvil-arch03-runtime-{}-{tag}-{seq}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn make_runtime(
    dir: &PathBuf,
    broker: FakeBrowserBroker,
    clock: &TestClock,
    catalog: Option<PathBuf>,
) -> Arc<AnviBrowserRuntime<FakeBrowserBroker>> {
    let config = AnviRuntimeConfig::new(dir)
        .with_catalog_database(catalog)
        .with_session_id(super::DEFAULT_SESSION_ID);
    AnviBrowserRuntime::assemble(
        config,
        broker,
        Box::new(clock.clone()),
        Arc::new(clock.clone()),
    )
    .expect("runtime")
}

fn session() -> BrowserSessionId {
    BrowserSessionId::from(super::DEFAULT_SESSION_ID)
}

fn field(key: &str, field_type: &str, secret: bool) -> CredentialFieldMeta {
    CredentialFieldMeta {
        key: key.into(),
        field_type: field_type.into(),
        label: key.into(),
        hint: None,
        required: true,
        secret,
    }
}

fn login_fields() -> Vec<CredentialFieldMeta> {
    let mut secret = field("password", "password", true);
    secret.hint = Some("输入password".into());
    vec![field("account", "email", false), secret]
}

fn auth_required_event(request_id: &str, reason: AuthRequiredReason) -> OperatorEvent {
    OperatorEvent::AuthRequired {
        request_id: RequestId::new(request_id),
        origin: ORIGIN.into(),
        display_site: "accounts.example.test".into(),
        reason,
        fields: login_fields(),
        message: None,
    }
}

#[test]
fn open_reuses_persistent_tab_across_activations_and_restart_creates_only_when_lost() {
    let dir = scratch("reuse");
    let clock = TestClock::new(1_000);
    let broker = FakeBrowserBroker::new("https://example.test/a");
    let runtime = make_runtime(&dir, broker.clone(), &clock, None);
    let session = session();

    let opened = runtime
        .open(&session, "https://example.test/a")
        .expect("open");
    assert_eq!(opened.tab.tab_id, "t1");
    assert_eq!(opened.tab.profile, "isolated");
    assert_eq!(opened.tab.generation, Some(1));
    assert!(opened.observation.untrusted);
    assert_eq!(broker.open_calls(), 1);
    assert_eq!(broker.fresh_tabs(), 1);
    // Opening the same URL again reuses the persistent tab (no new tab).
    let reopened = runtime
        .open(&session, "https://example.test/a")
        .expect("reopen");
    assert_eq!(reopened.tab.tab_id, "t1");
    assert_eq!(broker.open_calls(), 2);
    assert_eq!(broker.fresh_tabs(), 1);

    // First operator activation observes the bound tab; no new open/tab.
    let started = runtime
        .start_operator(&session, "inspect the page")
        .expect("start");
    assert!(started.reused_tab);
    assert_eq!(
        started.tab.as_ref().map(|tab| tab.tab_id.as_str()),
        Some("t1")
    );
    assert_eq!(broker.open_calls(), 2);
    assert_eq!(broker.fresh_tabs(), 1);
    let outcome = runtime
        .apply_operator_event(
            &session,
            OperatorEvent::PageReport {
                url: "https://example.test/a".into(),
                title: "Example page".into(),
                text_summary: "qa example text".into(),
                refs_summary: Some("@1 button \"Go\"".into()),
                auth: PageAuthState::None,
                untrusted: true,
            },
        )
        .expect("page report");
    assert!(outcome.event.is_some());
    let done = runtime
        .apply_operator_event(
            &session,
            OperatorEvent::Done {
                summary: "inspected".into(),
            },
        )
        .expect("done");
    assert!(matches!(
        done.actions.as_slice(),
        [anvil_browser_session::SupervisorAction::ActivationEnded { .. }]
    ));
    // Operator terminal event keeps the session/page/tab alive.
    let record = runtime.session_record(&session).expect("record");
    assert_eq!(
        record.tab.as_ref().map(|tab| tab.tab_id.as_str()),
        Some("t1")
    );
    assert_eq!(record.state, anvil_browser_session::SessionState::Active);

    // Follow-up activation reuses the same tab (no new open, no new tab).
    let continued = runtime
        .continue_operator(&session, Some("check pricing".into()))
        .expect("continue");
    assert!(continued.reused_tab);
    assert_eq!(
        continued.tab.as_ref().map(|tab| tab.tab_id.as_str()),
        Some("t1")
    );
    assert_eq!(broker.open_calls(), 2);
    assert_eq!(broker.fresh_tabs(), 1);
    runtime
        .apply_operator_event(
            &session,
            OperatorEvent::Done {
                summary: "priced".into(),
            },
        )
        .expect("done 2");

    // Persisted binding survives into a fresh runtime (restart) reading the
    // same workspace.
    let persisted = runtime.session_record(&session).expect("record");
    assert_eq!(persisted.last_url, "https://example.test/a");
    drop(runtime);
    broker.forget_live_pages();
    let restarted = make_runtime(&dir, broker.clone(), &clock, None);
    let record = restarted.session_record(&session).expect("restored record");
    assert_eq!(
        record.tab.as_ref().map(|tab| tab.tab_id.as_str()),
        Some("t1")
    );
    assert_eq!(record.last_url, "https://example.test/a");
    // The runtime tab is gone: the machine detects the lost binding through
    // the broker and only then creates a new binding.
    let started_after_restart = restarted
        .start_operator(&session, "check again")
        .expect("restart activation");
    assert!(!started_after_restart.reused_tab);
    assert_eq!(broker.fresh_tabs(), 2);
    let rebuilt = restarted.session_record(&session).expect("rebuilt record");
    let tab = rebuilt.tab.expect("new binding");
    assert_ne!(tab.tab_id, "t1");
    assert_eq!(tab.generation, Some(2));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn act_uses_gate_audit_approval_and_mirrors_events() {
    let dir = scratch("gate");
    let clock = TestClock::new(2_000);
    let broker = FakeBrowserBroker::new("https://example.test/page");
    let runtime = make_runtime(&dir, broker.clone(), &clock, None);
    let session = session();
    runtime
        .open(&session, "https://example.test/page")
        .expect("open");
    runtime.observe_current(&session).expect("observe");

    // Read action (scroll) auto-allows and is audited.
    runtime
        .act(
            &session,
            BrowserAct::Scroll {
                direction: ScrollDirection::Down,
                amount: Some(600),
            },
        )
        .expect("scroll allowed");
    assert_eq!(broker.acts(), vec!["scroll"]);
    assert!(runtime.pending_policy_approvals() == 0);

    // Ordinary click/fill/press writes on the owned isolated page are allowed
    // under the host-issued session grant (audited), even after untrusted
    // observations; no per-click approval ticket is created.
    let click = BrowserAct::Click { r#ref: "@1".into() };
    runtime.act(&session, click.clone()).expect("click allowed");
    runtime
        .act(
            &session,
            BrowserAct::Fill {
                r#ref: "@2".into(),
                value: anvil_browser_session::FillValue::Text {
                    value: "query".into(),
                },
            },
        )
        .expect("fill allowed");
    assert_eq!(broker.acts(), vec!["scroll", "click", "fill"]);
    assert_eq!(runtime.pending_policy_approvals(), 0);
    let audit = runtime.audit_entries(100);
    let decisions: Vec<&str> = audit.iter().map(|entry| entry.decision.as_str()).collect();
    assert!(decisions.contains(&"allow"), "{decisions:?}");
    assert!(!decisions.contains(&"require_approval"), "{decisions:?}");
    assert!(audit.iter().any(|entry| entry.tool == "browser.act" && entry.grant_id.is_some()));
    assert!(
        audit
            .iter()
            .any(|entry| entry.tool == "browser.open" && entry.decision.as_str() == "allow")
    );
    assert!(
        audit
            .iter()
            .any(|entry| entry.tool == "browser.observe" && entry.decision.as_str() == "allow")
    );
    let audit_path = dir
        .join("anvi")
        .join("workspaces")
        .join(super::DEFAULT_WORKSPACE_ID)
        .join("audit.jsonl");
    let persisted = std::fs::read_to_string(&audit_path).expect("audit file persisted");
    assert!(persisted.contains("allowed by grant"), "{persisted}");

    // Credential-like fill fails closed before any broker action.
    let error = runtime
        .act(
            &session,
            BrowserAct::Fill {
                r#ref: "password".into(),
                value: anvil_browser_session::FillValue::Text {
                    value: "not-allowed".into(),
                },
            },
        )
        .expect_err("credential-like fill must fail closed");
    assert!(matches!(error, SessionError::InvalidPayload(_)), "{error:?}");
    assert_eq!(broker.acts(), vec!["scroll", "click", "fill"]);

    runtime.start_operator(&session, "inspect").expect("start");

    // Operator approval request with read risk auto-allows via the gate.
    let outcome = runtime
        .apply_operator_event(
            &session,
            OperatorEvent::ApprovalNeeded {
                action_id: ActionId::new("act-op-1"),
                summary: "scroll the page".into(),
                risk: RiskClass::Read,
                scope_key: "browser:default".into(),
                args_summary: "scroll Down amount=Some(600)".into(),
            },
        )
        .expect("approval needed");
    assert!(outcome.actions.iter().any(|action| matches!(
        action,
        anvil_browser_session::SupervisorAction::ApprovalDecided {
            approved: true,
            auto: true,
            ..
        }
    )));
    assert!(outcome.deliveries.iter().any(|delivery| matches!(
        delivery.as_command(),
        Some(SupervisorCommand::Continue { .. })
    )));
    assert!(
        runtime
            .audit_entries(50)
            .iter()
            .any(|entry| entry.tool == "browser.operator" && entry.decision.as_str() == "allow")
    );

    // Declared SensitiveWrite while untrusted still requires an explicit
    // one-shot approval; denial is audited and mirrored.
    let sensitive = runtime
        .apply_operator_event(
            &session,
            OperatorEvent::ApprovalNeeded {
                action_id: ActionId::new("act-op-2"),
                summary: "operator action pay invoice".into(),
                risk: RiskClass::SensitiveWrite,
                scope_key: "browser:default".into(),
                args_summary: "pay amount=100".into(),
            },
        )
        .expect("sensitive approval needed");
    let approval_id = sensitive
        .actions
        .iter()
        .find_map(|action| match action {
            anvil_browser_session::SupervisorAction::ApprovalRequested {
                approval_id,
                untrusted_context,
                risk,
                ..
            } => {
                assert_eq!(*risk, RiskClass::SensitiveWrite);
                assert!(*untrusted_context);
                Some(approval_id.clone())
            }
            _ => None,
        })
        .expect("approval requested");
    assert!(runtime.pending_policy_approvals() >= 1);
    let denied = runtime
        .resolve_approval(&session, &approval_id, false)
        .expect("deny");
    assert!(denied.actions.iter().any(|action| matches!(
        action,
        anvil_browser_session::SupervisorAction::ApprovalDecided {
            approved: false,
            auto: false,
            ..
        }
    )));
    assert!(
        runtime
            .audit_entries(100)
            .iter()
            .any(|entry| entry.decision.as_str() == "deny"
                && entry.tool == "browser.operator")
    );

    // Workspace EventLog mirrors observations, operator action events and
    // approval decisions.
    let events = runtime
        .workspace_events_since(0, 200)
        .expect("workspace events");
    assert!(
        events
            .iter()
            .any(|event| event.kind == anvil_agent::events::EventKind::BrowserObservation)
    );
    assert!(
        events
            .iter()
            .any(|event| event.kind == anvil_agent::events::EventKind::ApprovalRequested)
    );
    assert!(
        events
            .iter()
            .any(|event| event.kind == anvil_agent::events::EventKind::ApprovalDecided)
    );
    let seq = runtime.latest_workspace_event_seq();
    assert!(seq > 0);
    assert_eq!(runtime.mirror_error_count(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn credential_available_fills_without_card_and_mirrors_value_free_events() {
    let dir = scratch("cred-available");
    let clock = TestClock::new(3_000);
    let catalog = dir.join("catalog.sqlite");
    let _ = anvil_catalog::Store::open(&catalog).expect("catalog");
    let broker = FakeBrowserBroker::new("https://accounts.example.test/signin");
    let runtime = make_runtime(&dir, broker.clone(), &clock, Some(catalog.clone()));
    let session = session();

    // User-supplied credential stored encrypted -> UserSupplied, then a fresh
    // runtime (restart) sees it as Available from the encrypted row.
    let snapshot = runtime
        .store_account_credentials(ORIGIN, "qa-user@example.test", SECRET_SENTINEL)
        .expect("store credentials");
    assert_eq!(snapshot.state, CredentialState::UserSupplied);
    assert_eq!(
        runtime.credential_status(ORIGIN).state,
        CredentialState::UserSupplied
    );
    drop(runtime);
    let restarted = make_runtime(&dir, broker.clone(), &clock, Some(catalog.clone()));
    assert_eq!(
        restarted.credential_status(ORIGIN).state,
        CredentialState::Available
    );
    let runtime = restarted;

    runtime
        .open(&session, "https://accounts.example.test/signin")
        .expect("open login page");
    runtime.start_operator(&session, "sign in").expect("start");
    let outcome = runtime
        .apply_operator_event(
            &session,
            auth_required_event("auth-1", AuthRequiredReason::CredentialsMissing),
        )
        .expect("auth required");
    // Saved credential exists: inject, never a credential card / re-prompt.
    assert!(outcome.actions.iter().any(|action| matches!(
        action,
        anvil_browser_session::SupervisorAction::InjectSavedCredential { .. }
    )));
    assert!(!outcome.actions.iter().any(|action| matches!(
        action,
        anvil_browser_session::SupervisorAction::AskUserForCredentials { .. }
    )));
    assert!(outcome.deliveries.is_empty());

    let fill = runtime
        .fill_saved_login(&session, &RequestId::new("auth-1"))
        .expect("fill saved login");
    assert_eq!(
        fill,
        FillOutcome::Filled {
            fields: vec!["account".into(), "password".into()],
        }
    );
    assert_eq!(broker.credential_requests().len(), 1);
    let request = &broker.credential_requests()[0];
    assert_eq!(request.origin, ORIGIN);
    assert_eq!(request.fields.len(), 2);
    // Field metadata carries no values and secret hints are masked.
    let secret_field = request
        .fields
        .iter()
        .find(|field| field.secret)
        .expect("secret field");
    assert_eq!(
        secret_field.hint.as_deref(),
        Some(anvil_browser_session::SECRET_MASK)
    );

    // The operator receives a value-free CredentialFilled notice; events and
    // audit never contain the credential sentinel.
    let deliveries = runtime.deliveries_for(&session, 0, 50).expect("deliveries");
    assert!(deliveries.deliveries.iter().any(|delivery| matches!(
        delivery.as_notice(),
        Some(anvil_browser_session::HostCredentialNotice::CredentialFilled { fields_filled, .. })
            if fields_filled.iter().map(String::as_str).collect::<Vec<_>>()
                == vec!["account", "password"]
    )));
    let events_json =
        serde_json::to_string(&runtime.workspace_events_since(0, 200).expect("events"))
            .expect("serialize events");
    assert!(
        !events_json.contains(SECRET_SENTINEL),
        "credential leaked: {events_json}"
    );
    assert!(
        events_json.contains("browser_auth_required"),
        "{events_json}"
    );
    let audit_path = dir
        .join("anvi")
        .join("workspaces")
        .join(super::DEFAULT_WORKSPACE_ID)
        .join("audit.jsonl");
    if let Ok(text) = std::fs::read_to_string(&audit_path) {
        assert!(!text.contains(SECRET_SENTINEL));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_supply_verification_and_rejected_paths_keep_same_tab() {
    let dir = scratch("cred-missing");
    let clock = TestClock::new(4_000);
    let catalog = dir.join("catalog.sqlite");
    let _ = anvil_catalog::Store::open(&catalog).expect("catalog");
    let broker = FakeBrowserBroker::new("https://accounts.example.test/signin");
    let runtime = make_runtime(&dir, broker.clone(), &clock, Some(catalog.clone()));
    let session = session();
    runtime
        .open(&session, "https://accounts.example.test/signin")
        .expect("open");
    runtime.start_operator(&session, "sign in").expect("start");

    // No credential stored: ask the user (no broker call yet).
    let outcome = runtime
        .apply_operator_event(
            &session,
            auth_required_event("auth-missing", AuthRequiredReason::CredentialsMissing),
        )
        .expect("missing");
    assert!(outcome.actions.iter().any(|action| matches!(
        action,
        anvil_browser_session::SupervisorAction::AskUserForCredentials { .. }
    )));
    assert!(broker.credential_requests().is_empty());
    assert_eq!(
        runtime.activation_status(&session).unwrap().unwrap().status,
        anvil_browser_session::ActivationStatus::WaitingUser
    );

    // Supplying credentials is rejected while the policy still reports
    // Missing (fail closed, no broker call).
    let missing_error = runtime
        .user_supplied_credentials(&session, &RequestId::new("auth-missing"))
        .expect_err("must fail without stored credentials");
    assert!(
        matches!(missing_error, SessionError::CredentialsMissing(_)),
        "{missing_error:?}"
    );
    assert!(broker.credential_requests().is_empty());

    // User supplies credentials through the trusted UI path -> inject.
    runtime
        .store_account_credentials(ORIGIN, "qa-user@example.test", SECRET_SENTINEL)
        .expect("store");
    let supplied = runtime
        .user_supplied_credentials(&session, &RequestId::new("auth-missing"))
        .expect("user supplied");
    let filled = fill_outcome_from_machine_outcome(&supplied);
    assert!(matches!(filled, FillOutcome::Filled { .. }), "{filled:?}");
    assert_eq!(broker.credential_requests().len(), 1);
    assert_eq!(
        runtime.activation_status(&session).unwrap().unwrap().status,
        anvil_browser_session::ActivationStatus::Running
    );

    // Verification page: user takes over on the SAME page/tab and resumes.
    let verify = runtime
        .apply_operator_event(
            &session,
            auth_required_event("auth-verify", AuthRequiredReason::VerificationRequired),
        )
        .expect("verification");
    assert!(verify.actions.iter().any(|action| matches!(
        action,
        anvil_browser_session::SupervisorAction::RequestUserTakeOver { .. }
    )));
    assert_eq!(
        runtime.activation_status(&session).unwrap().unwrap().status,
        anvil_browser_session::ActivationStatus::WaitingUser
    );
    let resumed = runtime
        .user_completed_verification(&session, &RequestId::new("auth-verify"))
        .expect("user completed verification");
    assert!(resumed.deliveries.iter().any(|delivery| matches!(
        delivery.as_command(),
        Some(SupervisorCommand::Continue { .. })
    )));
    assert_eq!(
        runtime.activation_status(&session).unwrap().unwrap().status,
        anvil_browser_session::ActivationStatus::Running
    );
    assert_eq!(
        broker.fresh_tabs(),
        1,
        "verification must not create a new tab"
    );

    // Rejected fill (deterministic structural Rejected outcome): policy marks
    // the origin rejected, no auto re-injection / re-prompt loop.
    broker.push_fill_outcome(FillOutcome::Rejected);
    runtime
        .apply_operator_event(
            &session,
            auth_required_event("auth-reject", AuthRequiredReason::CredentialsMissing),
        )
        .expect("auth before reject");
    let rejected = runtime
        .send_supervisor_command(
            &session,
            SupervisorCommand::AuthDecision {
                request_id: RequestId::new("auth-reject"),
                decision: AuthDecisionKind::UseVault,
                note: None,
            },
        )
        .expect("explicit vault decision");
    assert!(rejected.actions.iter().any(|action| matches!(
        action,
        anvil_browser_session::SupervisorAction::RequestCredentialUpdate { .. }
    )));
    assert!(rejected.deliveries.iter().any(|delivery| matches!(
        delivery.as_notice(),
        Some(anvil_browser_session::HostCredentialNotice::CredentialRejected { .. })
    )));
    assert_eq!(
        runtime.credential_status(ORIGIN).state,
        CredentialState::Rejected
    );
    let after_reject = runtime
        .apply_operator_event(
            &session,
            auth_required_event("auth-after", AuthRequiredReason::CredentialsMissing),
        )
        .expect("after reject");
    assert!(after_reject.actions.iter().any(|action| matches!(
        action,
        anvil_browser_session::SupervisorAction::RequestCredentialUpdate { .. }
    )));
    assert!(!after_reject.actions.iter().any(|action| matches!(
        action,
        anvil_browser_session::SupervisorAction::AskUserForCredentials { .. }
    )));
    assert_eq!(broker.credential_requests().len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wait_timeout_fails_closed_and_keeps_page_and_close_is_explicit() {
    let dir = scratch("timeout");
    let clock = TestClock::new(5_000);
    let broker = FakeBrowserBroker::new("https://accounts.example.test/signin");
    let runtime = make_runtime(&dir, broker.clone(), &clock, None);
    let session = session();
    runtime
        .open(&session, "https://accounts.example.test/signin")
        .expect("open");
    runtime.start_operator(&session, "sign in").expect("start");
    runtime
        .apply_operator_event(
            &session,
            auth_required_event("auth-wait", AuthRequiredReason::CredentialsMissing),
        )
        .expect("auth required");
    assert_eq!(
        runtime.activation_status(&session).unwrap().unwrap().status,
        anvil_browser_session::ActivationStatus::WaitingUser
    );
    // Before the deadline nothing expires.
    clock.advance(1_000);
    let early = runtime.tick(&session).expect("tick early");
    assert!(early.actions.is_empty());
    // After the default 30s wait timeout the wait expires fail-closed.
    clock.advance(30_000);
    let expired = runtime.tick(&session).expect("tick expired");
    assert!(expired.actions.iter().any(|action| matches!(
        action,
        anvil_browser_session::SupervisorAction::WaitTimedOut { .. }
    )));
    assert!(expired.actions.iter().any(|action| matches!(
        action,
        anvil_browser_session::SupervisorAction::ActivationEnded { .. }
    )));
    assert!(
        expired
            .deliveries
            .iter()
            .any(|delivery| matches!(delivery.as_command(), Some(SupervisorCommand::Stop { .. })))
    );
    let record = runtime.session_record(&session).expect("record kept");
    assert_eq!(record.state, anvil_browser_session::SessionState::Active);
    assert!(
        record.tab.is_some(),
        "page binding must be kept after timeout"
    );
    assert_eq!(broker.fresh_tabs(), 1);

    // Explicit close ends the session and clears the binding.
    runtime.close_session(&session).expect("close");
    let closed = runtime.session_record(&session).expect("closed record");
    assert_eq!(closed.state, anvil_browser_session::SessionState::Closed);
    assert!(closed.tab.is_none());
    assert!(runtime.observe_current(&session).is_err());
    let events = runtime.workspace_events_since(0, 200).expect("events");
    assert!(events.iter().any(|event| {
        event.kind == anvil_agent::events::EventKind::BrowserBlocked
            && event
                .payload
                .get("source")
                .and_then(serde_json::Value::as_str)
                == Some("anvi_runtime")
    }));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn store_persists_records_and_metadata_isolation() {
    let dir = scratch("store");
    let mut store = super::WorkspaceBrowserSessionStore::new(&dir, super::DEFAULT_WORKSPACE_ID);
    let mut record = anvil_browser_session::BrowserSessionRecord::new(session(), 10);
    record.tab = Some(BrowserTabBinding {
        tab_id: "t3".into(),
        profile: "isolated".into(),
        generation: Some(1),
    });
    record.last_url = "https://example.test/".into();
    store.save(&record).expect("save");
    let loaded = store.load(&session()).expect("load").expect("record");
    assert_eq!(
        loaded.tab.as_ref().map(|tab| tab.tab_id.as_str()),
        Some("t3")
    );
    assert!(store.list().expect("list").len() == 1);
}

#[test]
fn mirror_payloads_are_bounded_and_never_carry_values() {
    let huge_text = "x".repeat(10_000);
    let envelope = anvil_browser_session::OperatorEventEnvelope {
        id: MessageId::new("msg-1"),
        seq: 5,
        at: 1_000,
        agent: anvil_browser_session::AgentId::browser_operator(),
        task_id: Some(anvil_browser_session::TaskId::new("task-1")),
        session_id: session(),
        activation_id: Some(anvil_browser_session::ActivationId::new("activation-1")),
        untrusted: true,
        payload: OperatorEvent::PageReport {
            url: "https://example.test/?token=abc123".into(),
            title: huge_text.clone(),
            text_summary: huge_text,
            refs_summary: Some("@1 button \"Go\"".into()),
            auth: PageAuthState::LoginDetected,
            untrusted: true,
        },
    };
    let payload = mirror_payload_for_event(&envelope);
    let encoded = serde_json::to_string(&payload).expect("encode");
    assert!(encoded.len() < 8 * 1024, "payload {} bytes", encoded.len());
    assert_eq!(payload["kind"], "page_report");
    assert_eq!(payload["payload"]["auth"], "login_detected");
    assert_eq!(payload["payload"]["untrusted"], true);
    assert!(
        !encoded.contains("abc123"),
        "secret-like value leaked: {encoded}"
    );

    // AuthRequired metadata mirror omits hints and values.
    let auth_envelope = anvil_browser_session::OperatorEventEnvelope {
        id: MessageId::new("msg-2"),
        seq: 6,
        at: 1_000,
        agent: anvil_browser_session::AgentId::browser_operator(),
        task_id: None,
        session_id: session(),
        activation_id: None,
        untrusted: false,
        payload: auth_required_event("auth-9", AuthRequiredReason::CredentialsMissing),
    };
    let payload = mirror_payload_for_event(&auth_envelope);
    let encoded = serde_json::to_string(&payload).expect("encode");
    assert!(encoded.len() < 8 * 1024);
    assert_eq!(payload["kind"], "auth_required");
    assert_eq!(payload["payload"]["fields"][0]["key"], "account");
    assert!(payload["payload"]["fields"][1]["secret"] == true);
    assert!(payload["payload"]["fields"][1].get("hint").is_none());

    let delivery = anvil_browser_session::OperatorDelivery {
        id: MessageId::new("delivery-1"),
        seq: 9,
        at: 1_000,
        session_id: session(),
        activation_id: None,
        payload: anvil_browser_session::OperatorInbound::HostNotice {
            notice: anvil_browser_session::HostCredentialNotice::CredentialFilled {
                request_id: RequestId::new("auth-9"),
                origin: ORIGIN.into(),
                fields_filled: vec!["account".into(), "password".into()],
            },
        },
    };
    let payload = mirror_payload_for_delivery(&delivery);
    let encoded = serde_json::to_string(&payload).expect("encode");
    assert!(encoded.len() < 8 * 1024);
    assert_eq!(payload["notice"], "credential_filled");
    assert_eq!(payload["direction"], "to_operator");
}

#[test]
fn start_operator_at_validates_url_and_system_clock_is_monotonic() {
    let dir = scratch("start-at");
    let clock = TestClock::new(6_000);
    let broker = FakeBrowserBroker::new("https://example.test/start");
    let runtime = make_runtime(&dir, broker.clone(), &clock, None);
    let session = session();
    let started = runtime
        .start_operator_at(&session, "open and check", "https://example.test/start")
        .expect("start at url");
    assert_eq!(
        started.tab.as_ref().map(|tab| tab.tab_id.as_str()),
        Some("t1")
    );
    assert!(started.observation.is_some());
    assert_eq!(broker.fresh_tabs(), 1);
    // The default session id is configured as "default".
    assert_eq!(
        runtime.default_session().as_str(),
        super::DEFAULT_SESSION_ID
    );
    // An empty URL is rejected structurally before any tab is created.
    let other = BrowserSessionId::from("other");
    let error = runtime
        .start_operator_at(&other, "bad", "   ")
        .expect_err("empty url rejected");
    assert!(
        matches!(error, SessionError::InvalidPayload(_)),
        "{error:?}"
    );
    // System clock used by the desktop host is monotonic and in the past-safe range.
    let a = anvil_agent::clock::Clock::now_ms(&SystemRuntimeClock);
    let b = SessionClock::now_ms(&SystemRuntimeClock);
    assert!(b >= a.saturating_sub(1_000));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn runtime_collaboration_sink_forwards_events_and_consumes_deliveries_once() {
    use crate::superbot::browser::collab::terminal_event;
    let dir = scratch("collab-sink");
    let clock = TestClock::new(7_000);
    let broker = FakeBrowserBroker::new("https://example.test/page");
    let runtime = make_runtime(&dir, broker.clone(), &clock, None);
    let session = session();
    runtime
        .open(&session, "https://example.test/page")
        .expect("open");
    let started = runtime.start_operator(&session, "inspect").expect("start");
    // The operator sink starts after deliveries already queued (no replay of
    // the initial Continue delivery).
    let sink = runtime.collaboration_for(&session);
    assert!(
        sink.wait_for_delivery(std::time::Duration::from_millis(0))
            .is_none()
    );

    // Operator events forwarded through the sink reach the machine and the
    // mirrored workspace EventLog.
    let before = runtime
        .events_since(&session, 0, 50)
        .expect("events")
        .next_cursor;
    sink.emit_operator_event(anvil_browser_session::OperatorEvent::PageReport {
        url: "https://example.test/page".into(),
        title: "Example page".into(),
        text_summary: "qa example text".into(),
        refs_summary: Some("@1 button \"Go\"".into()),
        auth: PageAuthState::None,
        untrusted: true,
    });
    let after = runtime
        .events_since(&session, before, 50)
        .expect("events after");
    assert!(
        after
            .events
            .iter()
            .any(|event| matches!(event.payload, OperatorEvent::PageReport { .. }))
    );
    assert!(
        runtime
            .workspace_events_since(0, 200)
            .expect("workspace events")
            .iter()
            .any(|event| event.kind == anvil_agent::events::EventKind::BrowserPageReport)
    );

    // A new supervisor command is consumed exactly once by the sink.
    runtime
        .send_supervisor_command(
            &session,
            SupervisorCommand::Continue {
                instruction: Some("focus pricing".into()),
            },
        )
        .expect("continue delivery");
    let delivery = sink
        .wait_for_delivery(std::time::Duration::from_millis(0))
        .expect("queued supervisor delivery");
    assert!(matches!(
        delivery.as_command(),
        Some(SupervisorCommand::Continue { .. })
    ));
    assert!(
        sink.wait_for_delivery(std::time::Duration::from_millis(0))
            .is_none()
    );
    // Terminal outcome helper forwards Done and ends only the activation.
    sink.emit_operator_event(terminal_event("done", "finished inspecting"));
    let record = runtime.session_record(&session).expect("record");
    assert!(record.tab.is_some());
    assert_eq!(started.session_id, session);
    assert_eq!(runtime.activation_status(&session).unwrap(), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn runtime_collaboration_auto_injects_user_supplied_and_available_credentials() {
    use std::time::Duration;
    let dir = scratch("auto-inject");
    let clock = TestClock::new(8_000);
    let catalog = dir.join("catalog.sqlite");
    let _ = anvil_catalog::Store::open(&catalog).expect("catalog");
    let broker = FakeBrowserBroker::new("https://accounts.example.test/signin");
    let runtime = make_runtime(&dir, broker.clone(), &clock, Some(catalog.clone()));
    let session = session();

    // User-supplied credentials: auth_required is automatically answered by a
    // host credential injection, no user card/re-prompt, operator continues.
    runtime
        .store_account_credentials(ORIGIN, "qa-user@example.test", SECRET_SENTINEL)
        .expect("store credentials");
    assert_eq!(
        runtime.credential_status(ORIGIN).state,
        CredentialState::UserSupplied
    );
    runtime
        .open(&session, "https://accounts.example.test/signin")
        .expect("open login");
    runtime.start_operator(&session, "sign in").expect("start");
    let sink = runtime.collaboration_for(&session);
    sink.emit_operator_event(auth_required_event(
        "auth-auto-user",
        AuthRequiredReason::CredentialsMissing,
    ));
    assert_eq!(broker.credential_requests().len(), 1);
    let delivery = sink
        .wait_for_delivery(Duration::from_millis(0))
        .expect("credential_filled notice queued");
    assert!(matches!(
        delivery.as_notice(),
        Some(anvil_browser_session::HostCredentialNotice::CredentialFilled { .. })
    ));
    assert_eq!(
        runtime.activation_status(&session).unwrap().unwrap().status,
        anvil_browser_session::ActivationStatus::Running
    );
    let events_json =
        serde_json::to_string(&runtime.workspace_events_since(0, 200).expect("events"))
            .expect("serialize events");
    assert!(events_json.contains("credential_filled"), "{events_json}");
    assert!(!events_json.contains(SECRET_SENTINEL));
    // Re-emitting the same auth request must not inject a duplicate fill.
    sink.emit_operator_event(auth_required_event(
        "auth-auto-user",
        AuthRequiredReason::CredentialsMissing,
    ));
    assert_eq!(broker.credential_requests().len(), 1);
    sink.emit_operator_event(OperatorEvent::Done {
        summary: "signed in".into(),
    });
    drop(sink);
    drop(runtime);

    // Restart: the encrypted row is read as Available and is also auto-filled.
    let restarted = make_runtime(&dir, broker.clone(), &clock, Some(catalog.clone()));
    assert_eq!(
        restarted.credential_status(ORIGIN).state,
        CredentialState::Available
    );
    restarted
        .open(&session, "https://accounts.example.test/signin")
        .expect("open login");
    restarted
        .start_operator(&session, "sign in again")
        .expect("start again");
    let sink = restarted.collaboration_for(&session);
    sink.emit_operator_event(auth_required_event(
        "auth-auto-available",
        AuthRequiredReason::CredentialsMissing,
    ));
    assert_eq!(broker.credential_requests().len(), 2);
    let delivery = sink
        .wait_for_delivery(Duration::from_millis(0))
        .expect("credential_filled notice queued");
    assert!(matches!(
        delivery.as_notice(),
        Some(anvil_browser_session::HostCredentialNotice::CredentialFilled { .. })
    ));
    assert_eq!(
        restarted
            .activation_status(&session)
            .unwrap()
            .unwrap()
            .status,
        anvil_browser_session::ActivationStatus::Running
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn runtime_collaboration_missing_credentials_show_ask_user_action_without_injection() {
    use std::time::Duration;
    let dir = scratch("auto-missing");
    let clock = TestClock::new(9_000);
    let broker = FakeBrowserBroker::new("https://accounts.example.test/signin");
    let runtime = make_runtime(&dir, broker.clone(), &clock, None);
    let session = session();
    runtime
        .open(&session, "https://accounts.example.test/signin")
        .expect("open");
    runtime.start_operator(&session, "sign in").expect("start");
    let sink = runtime.collaboration_for(&session);
    sink.emit_operator_event(auth_required_event(
        "auth-missing-chat",
        AuthRequiredReason::CredentialsMissing,
    ));
    assert!(broker.credential_requests().is_empty());
    assert!(
        sink.wait_for_delivery(Duration::from_millis(0))
            .is_none()
    );
    assert_eq!(
        runtime.activation_status(&session).unwrap().unwrap().status,
        anvil_browser_session::ActivationStatus::WaitingUser
    );
    let events = runtime.events_since(&session, 0, 50).expect("events");
    assert!(
        events
            .events
            .iter()
            .any(|envelope| matches!(envelope.payload, OperatorEvent::AuthRequired { .. }))
    );
    let workspace = runtime
        .workspace_events_since(0, 200)
        .expect("workspace events");
    assert!(workspace.iter().any(|event| {
        event.kind == anvil_agent::events::EventKind::BrowserAuthRequired
            && event.payload["action"] == serde_json::json!("ask_user_for_credentials")
    }), "{workspace:?}");
    assert!(!workspace.iter().any(|event| {
        event.payload["action"] == serde_json::json!("inject_saved_credential")
    }));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn runtime_collaboration_rejected_credentials_do_not_auto_reinject_or_reprompt() {
    use std::time::Duration;
    let dir = scratch("auto-rejected");
    let clock = TestClock::new(10_000);
    let catalog = dir.join("catalog.sqlite");
    let _ = anvil_catalog::Store::open(&catalog).expect("catalog");
    let broker = FakeBrowserBroker::new("https://accounts.example.test/signin");
    let runtime = make_runtime(&dir, broker.clone(), &clock, Some(catalog.clone()));
    let session = session();
    runtime
        .store_account_credentials(ORIGIN, "qa-user@example.test", SECRET_SENTINEL)
        .expect("store credentials");
    runtime.mark_credentials_rejected(ORIGIN);
    assert_eq!(
        runtime.credential_status(ORIGIN).state,
        CredentialState::Rejected
    );
    runtime
        .open(&session, "https://accounts.example.test/signin")
        .expect("open");
    runtime.start_operator(&session, "sign in").expect("start");
    let sink = runtime.collaboration_for(&session);
    sink.emit_operator_event(auth_required_event(
        "auth-rejected-chat",
        AuthRequiredReason::CredentialsMissing,
    ));
    assert!(
        broker.credential_requests().is_empty(),
        "rejected credentials must not be auto-reinjected"
    );
    assert!(
        sink.wait_for_delivery(Duration::from_millis(0))
            .is_none()
    );
    append::assert_rejected_action_visible(&runtime);
    let _ = std::fs::remove_dir_all(&dir);
}

mod append {
    use super::*;

    pub(super) fn assert_rejected_action_visible(
        runtime: &Arc<AnviBrowserRuntime<FakeBrowserBroker>>,
    ) {
        let session = session();
        let workspace = runtime
            .workspace_events_since(0, 200)
            .expect("workspace events");
        assert!(workspace.iter().any(|event| {
            event.kind == anvil_agent::events::EventKind::BrowserAuthRequired
                && event.payload["action"] == serde_json::json!("request_credential_update")
        }), "{workspace:?}");
        assert!(!workspace.iter().any(|event| {
            event.payload["action"] == serde_json::json!("ask_user_for_credentials")
        }), "{workspace:?}");
        assert_eq!(
            runtime.activation_status(&session).unwrap().unwrap().status,
            anvil_browser_session::ActivationStatus::WaitingSupervisor
        );
    }
}

struct FakeLaunchRecord {
    goal: String,
    tab_id: String,
    gate_open: bool,
}

struct FakeCollaborativeLauncher {
    launches: Mutex<Vec<FakeLaunchRecord>>,
    controls: Mutex<Vec<serde_json::Value>>,
    emit_question: bool,
    emit_auth_required: bool,
    flood_progress: usize,
    delayed_page_report_ms: Option<u64>,
}

impl FakeCollaborativeLauncher {
    fn with_question() -> Arc<Self> {
        Arc::new(Self {
            launches: Mutex::new(Vec::new()),
            controls: Mutex::new(Vec::new()),
            emit_question: true,
            emit_auth_required: false,
            flood_progress: 0,
            delayed_page_report_ms: None,
        })
    }

    fn with_auth_required() -> Arc<Self> {
        Arc::new(Self {
            launches: Mutex::new(Vec::new()),
            controls: Mutex::new(Vec::new()),
            emit_question: false,
            emit_auth_required: true,
            flood_progress: 0,
            delayed_page_report_ms: None,
        })
    }

    fn with_progress_only(flood_progress: usize) -> Arc<Self> {
        Arc::new(Self {
            launches: Mutex::new(Vec::new()),
            controls: Mutex::new(Vec::new()),
            emit_question: false,
            emit_auth_required: false,
            flood_progress,
            delayed_page_report_ms: None,
        })
    }

    fn with_delayed_page_report(
        flood_progress: usize,
        delayed_page_report_ms: u64,
    ) -> Arc<Self> {
        Arc::new(Self {
            launches: Mutex::new(Vec::new()),
            controls: Mutex::new(Vec::new()),
            emit_question: false,
            emit_auth_required: false,
            flood_progress,
            delayed_page_report_ms: Some(delayed_page_report_ms),
        })
    }

    fn launches(&self) -> Vec<(String, String, bool)> {
        self.launches
            .lock()
            .unwrap()
            .iter()
            .map(|record| (record.goal.clone(), record.tab_id.clone(), record.gate_open))
            .collect()
    }

    fn controls(&self) -> Vec<serde_json::Value> {
        self.controls.lock().unwrap().clone()
    }
}

impl super::tool_backend::CollaborativeOperatorLauncher for FakeCollaborativeLauncher {
    fn launch(
        &self,
        goal: &str,
        control: &std::sync::mpsc::Receiver<serde_json::Value>,
        progress: &mut dyn FnMut(serde_json::Value),
        gate_open: bool,
        tab_id: &str,
        collaboration: Arc<dyn crate::superbot::browser::collab::OperatorCollaboration>,
    ) -> Result<serde_json::Value, String> {
        self.launches.lock().unwrap().push(FakeLaunchRecord {
            goal: goal.into(),
            tab_id: tab_id.into(),
            gate_open,
        });
        progress(serde_json::json!({
            "status": "running",
            "detail": format!("fake operator started: {goal}"),
            "tabId": tab_id,
        }));
        for index in 0..self.flood_progress {
            progress(serde_json::json!({
                "status": "running",
                "detail": format!("fake progress step {index}"),
                "tabId": tab_id,
            }));
        }
        if let Some(delay_ms) = self.delayed_page_report_ms {
            std::thread::sleep(Duration::from_millis(delay_ms));
            collaboration.emit_operator_event(OperatorEvent::PageReport {
                url: "https://example.test/page".into(),
                title: "Example page".into(),
                text_summary: "example text after progress".into(),
                refs_summary: Some("@1 button \"Go\"".into()),
                auth: PageAuthState::None,
                untrusted: true,
            });
        }
        if self.emit_question {
            collaboration.emit_operator_event(OperatorEvent::PageReport {
                url: "https://example.test/page".into(),
                title: "Example page".into(),
                text_summary: "example text".into(),
                refs_summary: Some("@1 button \"Go\"".into()),
                auth: PageAuthState::None,
                untrusted: true,
            });
            collaboration.emit_operator_event(OperatorEvent::Question {
                message_id: MessageId::new("msg-1"),
                question: "Continue?".into(),
                choices: Some(vec!["yes".into(), "no".into()]),
                context: None,
            });
        }
        if self.emit_auth_required {
            collaboration.emit_operator_event(auth_required_event(
                "auth-1",
                AuthRequiredReason::CredentialsMissing,
            ));
        }
        loop {
            match control.recv_timeout(std::time::Duration::from_millis(50)) {
                Ok(value) => {
                    let kind = value
                        .get("type")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    self.controls.lock().unwrap().push(value);
                    if kind == "stop" {
                        break;
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        Ok(serde_json::json!({
            "summary": "fake operator done",
            "tabId": tab_id,
        }))
    }
}

#[test]
fn tool_backend_services_browser_and_operator_tools_against_real_runtime() {
    use crate::superbot::tool_backend::BrowserToolBackend;
    use super::tool_backend::AnviRuntimeBrowserToolBackend;
    let dir = scratch("tool-backend");
    let clock = TestClock::new(11_000);
    let broker = FakeBrowserBroker::new("https://example.test/a");
    let runtime = make_runtime(&dir, broker.clone(), &clock, None);
    let launcher = FakeCollaborativeLauncher::with_question();
    let backend = AnviRuntimeBrowserToolBackend::with_operator_compat(runtime.clone(), launcher.clone());

    // browser.open returns the bounded public observation shape.
    let opened = backend
        .open(&serde_json::json!({ "url": "https://example.test/a" }))
        .expect("open");
    assert_eq!(opened["ok"], serde_json::json!(true));
    assert_eq!(opened["sessionId"], serde_json::json!("default"));
    assert_eq!(opened["tabId"], serde_json::json!("t1"));
    assert_eq!(opened["url"], serde_json::json!("https://example.test/a"));
    assert_eq!(opened["untrusted"], serde_json::json!(true));
    assert!(opened.get("textSummary").is_some());
    assert_eq!(broker.fresh_tabs(), 1);

    let observed = backend
        .observe(&serde_json::json!({}))
        .expect("observe");
    assert_eq!(observed["tabId"], serde_json::json!("t1"));
    assert_eq!(observed["authState"], serde_json::json!("none"));
    assert!(observed.get("refsSummary").is_some());

    // Ordinary click/fill/scroll actions execute through the runtime audit.
    let click = backend
        .act(&serde_json::json!({ "action": "click", "ref": "@1" }))
        .expect("click act");
    assert_eq!(click["ok"], serde_json::json!(true));
    assert_eq!(click["action"], serde_json::json!("click"));
    let scroll = backend
        .act(&serde_json::json!({ "action": "scroll", "text": "down" }))
        .expect("scroll act");
    assert_eq!(scroll["action"], serde_json::json!("scroll"));
    assert_eq!(broker.acts(), vec!["click", "scroll"]);
    // Fill of a credential-like field fails closed before any broker action.
    let credential_fill = backend.act(&serde_json::json!({
        "action": "fill",
        "ref": "password",
        "text": "plain-text"
    }));
    assert!(credential_fill.is_err(), "{credential_fill:?}");
    assert_eq!(broker.acts(), vec!["click", "scroll"]);

    // operator.start reuses the existing persistent session tab and launches
    // the collaborative child; the returned shape is bounded.
    let started = backend
        .operator_start(&serde_json::json!({ "goal": "inspect page" }))
        .expect("operator start");
    assert_eq!(started["ok"], serde_json::json!(true));
    assert_eq!(started["sessionId"], serde_json::json!("default"));
    assert_eq!(started["tabId"], serde_json::json!("t1"));
    assert_eq!(started["reusedTab"], serde_json::json!(true));
    assert!(started.get("activationId").and_then(|v| v.as_str()).is_some());
    assert!(started.get("cursor").and_then(|v| v.as_u64()).is_some());
    let mut launches = launcher.launches();
    for _ in 0..40 {
        if !launches.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
        launches = launcher.launches();
    }
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0].0, "inspect page");
    assert_eq!(launches[0].1, "t1");
    assert!(launches[0].2, "native execution gate passed through");
    assert_eq!(broker.fresh_tabs(), 1, "no new tab for the operator");

    // Single-flight per session: a second start while active fails safely.
    let duplicate = backend.operator_start(&serde_json::json!({ "goal": "again" }));
    assert!(duplicate.is_err(), "{duplicate:?}");

    // operator.wait returns operator events (page_report/question) plus the
    // mirrored supervisor action events with cursor semantics. The first wait
    // may return an earlier progress event; callers keep polling with the
    // returned cursor until the desired events arrive.
    let mut cursor = 0u64;
    let mut all_events: Vec<serde_json::Value> = Vec::new();
    let mut all_workspace: Vec<serde_json::Value> = Vec::new();
    let mut last_wait = serde_json::Value::Null;
    for _ in 0..20 {
        let wait = backend
            .operator_wait(&serde_json::json!({ "afterSeq": cursor, "timeoutMs": 500 }))
            .expect("operator wait");
        assert_eq!(wait["ok"], serde_json::json!(true));
        cursor = wait["cursor"].as_u64().expect("cursor");
        all_events.extend(wait["events"].as_array().cloned().unwrap_or_default());
        if let Some(items) = wait["workspaceEvents"].as_array() {
            all_workspace.extend(items.iter().cloned());
        }
        last_wait = wait;
        let kinds: Vec<&str> = all_events
            .iter()
            .filter_map(|event| event["kind"].as_str())
            .collect();
        if kinds.contains(&"page_report") && kinds.contains(&"question") {
            break;
        }
    }
    let kinds: Vec<&str> = all_events
        .iter()
        .filter_map(|event| event["kind"].as_str())
        .collect();
    assert!(kinds.contains(&"page_report"), "{kinds:?}");
    assert!(kinds.contains(&"question"), "{kinds:?}");
    assert_eq!(
        last_wait["activationStatus"],
        serde_json::json!("waiting_supervisor")
    );
    assert!(cursor >= 2, "{cursor}");
    assert!(all_workspace.iter().any(|event| {
        event["kind"] == serde_json::json!("browser_question")
            && event["payload"]["action"] == serde_json::json!("question_pending")
    }), "{all_workspace:?}");
    let again = backend
        .operator_wait(&serde_json::json!({ "afterSeq": cursor, "timeoutMs": 0 }))
        .expect("wait after cursor");
    assert_eq!(again["events"].as_array().unwrap().len(), 0);
    assert_eq!(again["cursor"].as_u64(), Some(cursor));

    // operator.send: messageId -> Answer, running instruction -> Steer (also
    // forwarded through the control channel).
    let answered = backend
        .operator_send(&serde_json::json!({ "messageId": "msg-1", "instruction": "yes" }))
        .expect("answer");
    assert_eq!(answered["command"], serde_json::json!("answer"));
    let steered = backend
        .operator_send(&serde_json::json!({ "instruction": "focus pricing" }))
        .expect("steer");
    assert_eq!(steered["command"], serde_json::json!("steer"));
    let mut saw_steer = false;
    for _ in 0..20 {
        if launcher
            .controls()
            .iter()
            .any(|value| value["type"] == serde_json::json!("steer")
                && value["text"] == serde_json::json!("focus pricing"))
        {
            saw_steer = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(saw_steer, "steer control not forwarded: {:?}", launcher.controls());

    // operator.stop stops the active run while keeping the persistent page.
    let stopped = backend
        .operator_stop(&serde_json::json!({ "reason": "done" }))
        .expect("stop");
    assert_eq!(stopped["ok"], serde_json::json!(true));
    assert_eq!(stopped["stopped"], serde_json::json!(true));
    for _ in 0..80 {
        if runtime.activation_status(&session()).unwrap().is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(runtime.activation_status(&session()).unwrap().is_none());
    let record = runtime.session_record(&session()).expect("record kept");
    assert_eq!(
        record.tab.as_ref().map(|tab| tab.tab_id.as_str()),
        Some("t1")
    );
    assert_eq!(broker.fresh_tabs(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tool_backend_operator_send_maps_auth_decision_and_missing_auth_is_visible() {
    use crate::superbot::tool_backend::BrowserToolBackend;
    use super::tool_backend::AnviRuntimeBrowserToolBackend;
    let dir = scratch("tool-backend-auth");
    let clock = TestClock::new(12_000);
    let broker = FakeBrowserBroker::new("https://accounts.example.test/signin");
    let runtime = make_runtime(&dir, broker.clone(), &clock, None);
    let launcher = FakeCollaborativeLauncher::with_auth_required();
    let backend = AnviRuntimeBrowserToolBackend::with_operator_compat(runtime.clone(), launcher.clone());

    let started = backend
        .operator_start(&serde_json::json!({
            "goal": "sign in",
            "url": "https://accounts.example.test/signin"
        }))
        .expect("operator start");
    assert_eq!(started["tabId"], serde_json::json!("t1"));
    // `operator_wait` is availability-bounded and returns on the first new
    // machine or mirrored workspace event. The fake launcher emits its
    // progress first and the auth event asynchronously, so advance the cursor
    // in a bounded loop until both `auth_required` and the mirrored
    // `ask_user_for_credentials` action have been observed; assertions are
    // identical to a single-event wait.
    let mut cursor = 0u64;
    let mut auth_event: Option<serde_json::Value> = None;
    let mut saw_ask_user = false;
    let mut last_wait = serde_json::Value::Null;
    for _ in 0..50 {
        let wait = backend
            .operator_wait(&serde_json::json!({ "afterSeq": cursor, "timeoutMs": 200 }))
            .expect("wait auth");
        cursor = wait["cursor"].as_u64().unwrap_or(cursor);
        if let Some(events) = wait["events"].as_array()
            && let Some(event) = events
                .iter()
                .find(|event| event["kind"] == serde_json::json!("auth_required"))
        {
            auth_event = Some(event.clone());
        }
        if wait["workspaceEvents"].as_array().is_some_and(|items| {
            items
                .iter()
                .any(|event| event["payload"]["action"] == serde_json::json!("ask_user_for_credentials"))
        }) {
            saw_ask_user = true;
        }
        last_wait = wait;
        if auth_event.is_some()
            && saw_ask_user
            && last_wait["activationStatus"] == serde_json::json!("waiting_user")
        {
            break;
        }
    }
    let auth_event = auth_event.expect("auth_required event");
    assert_eq!(auth_event["payload"]["requestId"], serde_json::json!("auth-1"));
    assert_eq!(
        last_wait["activationStatus"],
        serde_json::json!("waiting_user")
    );
    assert!(saw_ask_user, "ask_user_for_credentials action must be visible");
    assert!(broker.credential_requests().is_empty());

    let decided = backend
        .operator_send(&serde_json::json!({
            "authDecision": "ask_user",
            "requestId": "auth-1",
            "instruction": ""
        }))
        .expect("auth decision");
    assert_eq!(decided["command"], serde_json::json!("auth_decision"));
    assert!(decided["actions"].as_array().is_some_and(|items| items.iter().any(|action| {
        action["kind"] == serde_json::json!("waiting_for_user")
    })));
    assert_eq!(
        decided["activationStatus"],
        serde_json::json!("waiting_user")
    );

    let stopped = backend
        .operator_stop(&serde_json::json!({}))
        .expect("stop");
    assert_eq!(stopped["stopped"], serde_json::json!(true));
    for _ in 0..20 {
        if runtime.activation_status(&session()).unwrap().is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(runtime.activation_status(&session()).unwrap().is_none());
    assert!(broker.credential_requests().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn runtime_dedupes_consecutive_identical_page_reports_and_progress_per_activation() {
    let dir = scratch("dedupe-page-report");
    let clock = TestClock::new(12_500);
    let broker = FakeBrowserBroker::new("https://example.test/page");
    let runtime = make_runtime(&dir, broker.clone(), &clock, None);
    let session = session();
    runtime
        .open(&session, "https://example.test/page")
        .expect("open");
    runtime.start_operator(&session, "inspect").expect("start");

    let report = OperatorEvent::PageReport {
        url: "https://example.test/page".into(),
        title: "Example page".into(),
        text_summary: "qa example text".into(),
        refs_summary: Some("@1 button \"Go\"".into()),
        auth: PageAuthState::None,
        untrusted: true,
    };
    let first = runtime
        .apply_operator_event(&session, report.clone())
        .expect("first page report");
    assert!(first.event.is_some(), "first page report must emit");
    let duplicate = runtime
        .apply_operator_event(&session, report.clone())
        .expect("duplicate page report");
    assert!(
        duplicate.event.is_none(),
        "identical consecutive page report must be deduped"
    );
    let report_events = runtime
        .events_since(&session, 0, 50)
        .expect("operator events")
        .events
        .iter()
        .filter(|envelope| matches!(envelope.payload, OperatorEvent::PageReport { .. }))
        .count();
    assert_eq!(report_events, 1, "machine event log holds one page report");
    let mirrored = runtime
        .workspace_events_since(0, 200)
        .expect("workspace events")
        .iter()
        .filter(|event| {
            event.kind == anvil_agent::events::EventKind::BrowserPageReport
        })
        .count();
    assert_eq!(mirrored, 1, "deduped page report is not mirrored twice");

    // A content change emits again; changing back is a change relative to the
    // last emitted report and emits too.
    let mut changed = report.clone();
    if let OperatorEvent::PageReport { text_summary, .. } = &mut changed {
        *text_summary = "qa changed text".into();
    }
    let changed_outcome = runtime
        .apply_operator_event(&session, changed.clone())
        .expect("changed page report");
    assert!(changed_outcome.event.is_some());
    let changed_duplicate = runtime
        .apply_operator_event(&session, changed)
        .expect("duplicate changed report");
    assert!(changed_duplicate.event.is_none());
    let back = runtime
        .apply_operator_event(&session, report.clone())
        .expect("back to first text");
    assert!(back.event.is_some(), "changed content emits again");
    let mirrored_after = runtime
        .workspace_events_since(0, 200)
        .expect("workspace events")
        .iter()
        .filter(|event| {
            event.kind == anvil_agent::events::EventKind::BrowserPageReport
        })
        .count();
    assert_eq!(mirrored_after, 3, "only real page changes are mirrored");

    // Identical progress updates are deduped structurally too.
    let progress = OperatorEvent::Progress {
        detail: "browser snapshot ok".into(),
        step: None,
        url: Some("https://example.test/page".into()),
        title: Some("Example page".into()),
        task_id: None,
    };
    let before_progress = runtime
        .latest_workspace_event_seq();
    let progress_first = runtime
        .apply_operator_event(&session, progress.clone())
        .expect("progress first");
    assert!(progress_first.event.is_some());
    let progress_duplicate = runtime
        .apply_operator_event(&session, progress.clone())
        .expect("progress duplicate");
    assert!(
        progress_duplicate.event.is_none(),
        "identical consecutive progress must be deduped"
    );
    let mut changed_progress = progress;
    if let OperatorEvent::Progress { detail, .. } = &mut changed_progress {
        *detail = "browser click ok".into();
    }
    let progress_changed = runtime
        .apply_operator_event(&session, changed_progress)
        .expect("progress changed");
    assert!(progress_changed.event.is_some());
    let progress_mirrors = runtime
        .workspace_events_since(before_progress, 50)
        .expect("workspace events")
        .iter()
        .filter(|event| {
            event.kind == anvil_agent::events::EventKind::BrowserObservation
        })
        .count();
    assert_eq!(progress_mirrors, 2, "only distinct progress updates mirror");

    // A new activation starts with a clean dedupe state: the same page report
    // is emitted again on the follow-up activation reusing the same tab.
    runtime
        .apply_operator_event(
            &session,
            OperatorEvent::Done {
                summary: "first activation done".into(),
            },
        )
        .expect("done");
    let continued = runtime
        .continue_operator(&session, Some("inspect again".into()))
        .expect("continue");
    assert!(continued.reused_tab);
    let new_activation = runtime
        .apply_operator_event(&session, report)
        .expect("page report in new activation");
    assert!(
        new_activation.event.is_some(),
        "first page report of a new activation must emit"
    );
    assert_eq!(broker.fresh_tabs(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tool_backend_operator_wait_skips_progress_only_floods_and_advances_cursor() {
    use crate::superbot::tool_backend::BrowserToolBackend;
    use super::tool_backend::AnviRuntimeBrowserToolBackend;
    let dir = scratch("wait-progress-only");
    let clock = TestClock::new(13_000);
    let broker = FakeBrowserBroker::new("https://example.test/page");
    let runtime = make_runtime(&dir, broker.clone(), &clock, None);
    let launcher = FakeCollaborativeLauncher::with_progress_only(12);
    let backend = AnviRuntimeBrowserToolBackend::with_operator_compat(runtime.clone(), launcher.clone());
    let started = backend
        .operator_start(&serde_json::json!({
            "goal": "inspect page",
            "url": "https://example.test/page"
        }))
        .expect("operator start");
    let started_cursor = started["cursor"].as_u64().unwrap_or(0);

    // Wait until the initial + flood progress updates have been ingested.
    let session_id = session();
    let mut progress_count = 0usize;
    for _ in 0..80 {
        progress_count = runtime
            .events_since(&session_id, 0, 128)
            .expect("events")
            .events
            .iter()
            .filter(|envelope| matches!(envelope.payload, OperatorEvent::Progress { .. }))
            .count();
        if progress_count >= 13 {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(progress_count >= 13, "flood progress ingested: {progress_count}");

    let wait_started = Instant::now();
    let wait = backend
        .operator_wait(&serde_json::json!({
            "afterSeq": started_cursor,
            "timeoutMs": 300
        }))
        .expect("operator wait");
    let waited = wait_started.elapsed();
    assert!(
        waited >= Duration::from_millis(220),
        "progress-only events must not return early: {waited:?}"
    );
    assert_eq!(wait["ok"], serde_json::json!(true));
    assert!(
        wait["events"].as_array().unwrap().is_empty(),
        "progress is summarized, not returned as meaningful events: {wait}"
    );
    assert!(
        wait["workspaceEvents"].as_array().unwrap().is_empty(),
        "progress observations must not wake the supervisor: {wait}"
    );
    assert_eq!(wait["activationStatus"], serde_json::json!("running"));
    let progress = &wait["progress"];
    assert!(progress["count"].as_u64().unwrap_or(0) >= 13, "{wait}");
    assert_eq!(
        progress["latest"]["kind"],
        serde_json::json!("progress"),
        "{wait}"
    );
    let cursor = wait["cursor"].as_u64().expect("cursor");
    assert!(cursor > started_cursor, "{started_cursor} -> {cursor}");

    // The returned cursor already advanced past the progress flood: a repeat
    // wait with timeout 0 sees no duplicate events and no replayed progress.
    let again = backend
        .operator_wait(&serde_json::json!({ "afterSeq": cursor, "timeoutMs": 0 }))
        .expect("wait after cursor");
    assert!(again["events"].as_array().unwrap().is_empty(), "{again}");
    assert!(
        again["workspaceEvents"].as_array().unwrap().is_empty(),
        "{again}"
    );
    assert!(
        again.get("progress").is_none(),
        "old progress must not be re-read after cursor: {again}"
    );
    assert_eq!(again["cursor"].as_u64(), Some(cursor));

    let stopped = backend
        .operator_stop(&serde_json::json!({ "reason": "done" }))
        .expect("stop");
    assert_eq!(stopped["stopped"], serde_json::json!(true));
    assert_eq!(broker.fresh_tabs(), 1, "persistent page stays open");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tool_backend_operator_wait_returns_on_meaningful_event_after_skipping_progress() {
    use crate::superbot::tool_backend::BrowserToolBackend;
    use super::tool_backend::AnviRuntimeBrowserToolBackend;
    let dir = scratch("wait-meaningful");
    let clock = TestClock::new(14_000);
    let broker = FakeBrowserBroker::new("https://example.test/page");
    let runtime = make_runtime(&dir, broker.clone(), &clock, None);
    let launcher = FakeCollaborativeLauncher::with_delayed_page_report(10, 400);
    let backend = AnviRuntimeBrowserToolBackend::with_operator_compat(runtime.clone(), launcher.clone());
    let started = backend
        .operator_start(&serde_json::json!({
            "goal": "inspect page",
            "url": "https://example.test/page"
        }))
        .expect("operator start");
    let started_cursor = started["cursor"].as_u64().unwrap_or(0);
    // Ensure the progress flood has arrived before the meaningful delayed
    // page report so the wait must skip progress instead of returning on it.
    let session_id = session();
    for _ in 0..80 {
        let count = runtime
            .events_since(&session_id, 0, 128)
            .expect("events")
            .events
            .iter()
            .filter(|envelope| matches!(envelope.payload, OperatorEvent::Progress { .. }))
            .count();
        if count >= 11 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let wait_started = Instant::now();
    let wait = backend
        .operator_wait(&serde_json::json!({
            "afterSeq": started_cursor,
            "timeoutMs": 2_000
        }))
        .expect("operator wait");
    let waited = wait_started.elapsed();
    assert!(
        waited >= Duration::from_millis(150),
        "wait returned on progress instead of waiting for the page report: {waited:?}"
    );
    assert!(
        waited < Duration::from_millis(1_800),
        "meaningful page report must wake the wait before the timeout: {waited:?}"
    );
    let kinds: Vec<&str> = wait["events"]
        .as_array()
        .expect("events")
        .iter()
        .filter_map(|event| event["kind"].as_str())
        .collect();
    assert_eq!(kinds, vec!["page_report"], "{wait}");
    assert!(
        wait["progress"]["count"].as_u64().unwrap_or(0) >= 11,
        "bounded progress summary accompanies meaningful events: {wait}"
    );
    let workspace_kinds: Vec<&str> = wait["workspaceEvents"]
        .as_array()
        .expect("workspace events")
        .iter()
        .filter_map(|event| event["kind"].as_str())
        .collect();
    assert!(
        workspace_kinds.contains(&"browser_page_report"),
        "{wait}"
    );
    assert!(
        !workspace_kinds.contains(&"browser_observation"),
        "progress mirrors must not be returned as meaningful workspace events: {wait}"
    );
    backend
        .operator_stop(&serde_json::json!({ "reason": "done" }))
        .expect("stop");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tool_backend_stop_active_operators_keeps_page_and_allows_same_tab_restart() {
    use crate::superbot::tool_backend::BrowserToolBackend;
    use super::tool_backend::AnviRuntimeBrowserToolBackend;
    let dir = scratch("stop-active-operators");
    let clock = TestClock::new(15_000);
    let broker = FakeBrowserBroker::new("https://example.test/page");
    let runtime = make_runtime(&dir, broker.clone(), &clock, None);
    let launcher = FakeCollaborativeLauncher::with_progress_only(4);
    let backend = AnviRuntimeBrowserToolBackend::with_operator_compat(runtime.clone(), launcher.clone());
    let started = backend
        .operator_start(&serde_json::json!({
            "goal": "inspect page",
            "url": "https://example.test/page"
        }))
        .expect("operator start");
    assert_eq!(started["tabId"], serde_json::json!("t1"));
    let session_id = session();
    for _ in 0..80 {
        if runtime
            .events_since(&session_id, 0, 128)
            .expect("events")
            .events
            .iter()
            .any(|envelope| matches!(envelope.payload, OperatorEvent::Progress { .. }))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    // Early turn cleanup stops the active operator once and keeps the page.
    assert_eq!(backend.stop_active_operators(), 1);
    let mut saw_stop_control = false;
    for _ in 0..80 {
        if launcher
            .controls()
            .iter()
            .any(|value| value["type"] == serde_json::json!("stop"))
        {
            saw_stop_control = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(saw_stop_control, "operator control received stop");
    for _ in 0..80 {
        if runtime.activation_status(&session_id).unwrap().is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(runtime.activation_status(&session_id).unwrap().is_none());
    let record = runtime.session_record(&session_id).expect("record kept");
    assert_eq!(
        record.tab.as_ref().map(|tab| tab.tab_id.as_str()),
        Some("t1"),
        "stop cleanup never closes the persistent page"
    );
    assert_eq!(broker.fresh_tabs(), 1, "no replacement tab is opened");
    // Give the operator thread a bounded moment to exit, then prove no
    // further operator events or progress mirrors are produced.
    std::thread::sleep(Duration::from_millis(150));
    let event_cursor = runtime
        .events_since(&session_id, 0, 128)
        .expect("events")
        .next_cursor;
    let workspace_cursor = runtime.latest_workspace_event_seq();
    std::thread::sleep(Duration::from_millis(180));
    let later_events = runtime
        .events_since(&session_id, event_cursor, 128)
        .expect("events")
        .events;
    let later_workspace = runtime
        .workspace_events_since(workspace_cursor, 50)
        .expect("workspace events");
    assert!(
        later_events.is_empty(),
        "stopped operator must not keep emitting events: {later_events:?}"
    );
    assert!(
        later_workspace.is_empty(),
        "stopped operator must not keep mirroring events: {later_workspace:?}"
    );

    // The same persistent tab is reusable by a later turn on the session.
    let restarted = backend
        .operator_start(&serde_json::json!({
            "goal": "inspect page again",
            "url": "https://example.test/page"
        }))
        .expect("restart operator on same session");
    assert_eq!(restarted["tabId"], serde_json::json!("t1"));
    assert_eq!(restarted["reusedTab"], serde_json::json!(true));
    assert_eq!(broker.fresh_tabs(), 1, "same tab reused after cleanup");
    backend
        .operator_stop(&serde_json::json!({ "reason": "done" }))
        .expect("final stop");
    let _ = std::fs::remove_dir_all(&dir);
}

struct RecordingCardSink {
    requests: Mutex<Vec<CollaborativeCredentialCardRequest>>,
}

impl CollaborativeCredentialCardSink for RecordingCardSink {
    fn ensure_credential_card(&self, request: &CollaborativeCredentialCardRequest) -> bool {
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(request.clone());
        true
    }
}

#[test]
fn runtime_card_sink_fires_only_for_missing_credentials_and_stays_value_free() {
    let dir = scratch("card-sink");
    let clock = TestClock::new(14_000);
    let catalog = dir.join("catalog.sqlite");
    let _ = anvil_catalog::Store::open(&catalog).expect("catalog");
    let broker = FakeBrowserBroker::new("https://accounts.example.test/signin");
    let runtime = make_runtime(&dir, broker.clone(), &clock, Some(catalog.clone()));
    let sink = Arc::new(RecordingCardSink {
        requests: Mutex::new(Vec::new()),
    });
    runtime.set_collaborative_credential_card_sink(sink.clone());
    let session = session();
    runtime
        .open(&session, "https://accounts.example.test/signin")
        .expect("open");
    runtime.start_operator(&session, "sign in").expect("start");

    let sentinel = "synthetic-card-sink-hint-91";
    let mut fields = login_fields();
    fields[1].hint = Some(sentinel.into());
    let missing_event = OperatorEvent::AuthRequired {
        request_id: RequestId::new("auth-sink-1"),
        origin: ORIGIN.into(),
        display_site: "accounts.example.test".into(),
        reason: AuthRequiredReason::CredentialsMissing,
        fields,
        message: None,
    };
    let outcome = runtime
        .apply_operator_event(&session, missing_event.clone())
        .expect("missing auth");
    assert!(outcome.actions.iter().any(|action| matches!(
        action,
        anvil_browser_session::SupervisorAction::AskUserForCredentials { .. }
    )));
    let recorded = sink
        .requests
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].request_id.as_str(), "auth-sink-1");
    assert_eq!(recorded[0].origin, ORIGIN);
    assert_eq!(recorded[0].session_id, session);
    assert_eq!(recorded[0].fields.len(), 2);
    let secret_field = recorded[0]
        .fields
        .iter()
        .find(|field| field.secret)
        .expect("secret field");
    assert_eq!(
        secret_field.hint.as_deref(),
        Some(anvil_browser_session::SECRET_MASK)
    );
    assert!(
        recorded[0]
            .fields
            .iter()
            .all(|field| field.hint.as_deref() != Some(sentinel))
    );
    let recorded_debug = format!("{recorded:?}");
    assert!(!recorded_debug.contains(sentinel));

    // A duplicate request id is rejected before any state/action/sink change.
    let duplicate = runtime.apply_operator_event(&session, missing_event);
    assert!(duplicate.is_err(), "{duplicate:?}");
    assert_eq!(
        sink.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len(),
        1
    );

    // Already-saved/user-supplied credentials choose auto-injection, never the
    // credential card sink; rejected credentials require a supervisor decision
    // and likewise never create a card automatically.
    runtime
        .store_account_credentials(ORIGIN, "synthetic-sink@example.test", sentinel)
        .expect("store");
    let available = runtime
        .apply_operator_event(
            &session,
            OperatorEvent::AuthRequired {
                request_id: RequestId::new("auth-sink-available"),
                origin: ORIGIN.into(),
                display_site: "accounts.example.test".into(),
                reason: AuthRequiredReason::CredentialsMissing,
                fields: login_fields(),
                message: None,
            },
        )
        .expect("available auth");
    assert!(available.actions.iter().any(|action| matches!(
        action,
        anvil_browser_session::SupervisorAction::InjectSavedCredential { .. }
    )));
    assert_eq!(
        sink.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len(),
        1
    );
    runtime.mark_credentials_rejected(ORIGIN);
    let rejected = runtime
        .apply_operator_event(
            &session,
            OperatorEvent::AuthRequired {
                request_id: RequestId::new("auth-sink-rejected"),
                origin: ORIGIN.into(),
                display_site: "accounts.example.test".into(),
                reason: AuthRequiredReason::CredentialsMissing,
                fields: login_fields(),
                message: None,
            },
        )
        .expect("rejected auth");
    assert!(rejected.actions.iter().any(|action| matches!(
        action,
        anvil_browser_session::SupervisorAction::RequestCredentialUpdate { .. }
    )));
    assert!(!rejected.actions.iter().any(|action| matches!(
        action,
        anvil_browser_session::SupervisorAction::AskUserForCredentials { .. }
    )));
    assert_eq!(
        sink.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len(),
        1
    );
    let events_text = serde_json::to_string(
        &runtime.workspace_events_since(0, 200).expect("workspace events"),
    )
    .expect("serialize");
    assert!(!events_text.contains(sentinel));
    let _ = std::fs::remove_dir_all(&dir);
}

// ───────────────── Direct main-agent browser tools (BROWSER-DIRECT-01) ─────────────────

fn direct_page_observation(url: &str) -> BrowserObservation {
    let mut observation = fake_observation(url);
    observation.url = url.into();
    observation.title = "Example Page".into();
    observation.text_summary = "qa example text".into();
    observation.refs = vec![
        BrowserObservationRef {
            ref_id: "@1".into(),
            tag: "input".into(),
            role: "textbox".into(),
            name: "Search".into(),
            kind: "text".into(),
            visible: true,
            disabled: false,
            checked: None,
            selected: None,
        },
        BrowserObservationRef {
            ref_id: "@2".into(),
            tag: "input".into(),
            role: "textbox".into(),
            name: "password".into(),
            kind: "password".into(),
            visible: true,
            disabled: false,
            checked: None,
            selected: None,
        },
        BrowserObservationRef {
            ref_id: "@3".into(),
            tag: "input".into(),
            role: "checkbox".into(),
            name: "Remember".into(),
            kind: "checkbox".into(),
            visible: true,
            disabled: false,
            checked: Some(false),
            selected: None,
        },
    ];
    observation
}

fn direct_login_observation(url: &str, document_id: &str) -> BrowserObservation {
    let mut observation = fake_observation(url);
    observation.url = url.into();
    observation.title = "Sign in".into();
    observation.text_summary = "login form".into();
    observation.auth_state = PageAuthState::LoginDetected;
    observation.document_id = Some(document_id.into());
    observation.snapshot_id = Some(format!("snap-{document_id}"));
    observation.refs_summary = Some("@1 textbox \"Phone\"\n@2 textbox \"Password\"".into());
    observation.refs = vec![
        BrowserObservationRef {
            ref_id: "@1".into(),
            tag: "input".into(),
            role: "textbox".into(),
            name: "Phone".into(),
            kind: "tel".into(),
            visible: true,
            disabled: false,
            checked: None,
            selected: None,
        },
        BrowserObservationRef {
            ref_id: "@2".into(),
            tag: "input".into(),
            role: "textbox".into(),
            name: "Password".into(),
            kind: "password".into(),
            visible: true,
            disabled: false,
            checked: None,
            selected: None,
        },
    ];
    observation
}

#[test]
fn tool_backend_direct_browser_tools_cover_text_html_actions_limits_and_operator_disable() {
    use crate::superbot::tool_backend::BrowserToolBackend;
    use super::tool_backend::AnviRuntimeBrowserToolBackend;
    let dir = scratch("direct-tools");
    let clock = TestClock::new(20_000);
    let broker = FakeBrowserBroker::new("https://example.test/page");
    broker.set_observation(direct_page_observation("https://example.test/page"));
    let runtime = make_runtime(&dir, broker.clone(), &clock, None);
    let launcher = FakeCollaborativeLauncher::with_progress_only(0);
    let backend = AnviRuntimeBrowserToolBackend::new(runtime.clone(), launcher.clone());

    // Production default: nested operator entry is disabled with clear guidance.
    for (name, result) in [
        ("start", backend.operator_start(&serde_json::json!({ "goal": "x" }))),
        ("send", backend.operator_send(&serde_json::json!({ "instruction": "x" }))),
        ("wait", backend.operator_wait(&serde_json::json!({ "timeoutMs": 0 }))),
        ("stop", backend.operator_stop(&serde_json::json!({}))),
    ] {
        let error = result.expect_err("browser.operator.* must be disabled");
        assert!(error.contains("已停用"), "{name}: {error}");
        assert!(error.contains("browser.open"), "{name}: {error}");
        assert!(error.contains("browser.text"), "{name}: {error}");
    }
    assert!(launcher.launches().is_empty(), "no nested operator launched");

    // Direct browser tools only accept http/https URLs.
    for bad_url in ["file:///tmp/page.html", "about:blank", "javascript:alert(1)"] {
        let error = backend
            .open(&serde_json::json!({ "url": bad_url }))
            .expect_err("non-http open rejected");
        assert!(error.contains("http/https"), "{bad_url}: {error}");
        let error = backend
            .act(&serde_json::json!({ "action": "navigate", "url": bad_url }))
            .expect_err("non-http navigate rejected");
        assert!(error.contains("http/https"), "{bad_url}: {error}");
    }

    // Direct open/observe return structured, value-free refs.
    let opened = backend
        .open(&serde_json::json!({ "url": "https://example.test/page" }))
        .expect("open");
    assert_eq!(opened["ok"], serde_json::json!(true));
    assert_eq!(opened["tabId"], serde_json::json!("t1"));
    assert_eq!(opened["untrusted"], serde_json::json!(true));
    let refs = opened["refs"].as_array().expect("structured refs");
    assert_eq!(refs.len(), 3);
    assert_eq!(refs[0]["ref"], serde_json::json!("@1"));
    assert_eq!(refs[0]["role"], serde_json::json!("textbox"));
    assert_eq!(refs[0]["name"], serde_json::json!("Search"));
    assert_eq!(refs[0]["type"], serde_json::json!("text"));
    assert_eq!(refs[0]["visible"], serde_json::json!(true));
    assert_eq!(refs[2]["checked"], serde_json::json!(false));
    assert!(refs[0].get("value").is_none());
    let observed = backend.observe(&serde_json::json!({})).expect("observe");
    assert_eq!(observed["sessionId"], serde_json::json!("default"));
    assert_eq!(observed["refs"].as_array().map(Vec::len), Some(3));
    assert_eq!(observed["authState"], serde_json::json!("none"));

    // Long visible text is returned bounded (12k chars) and marked truncated.
    let long_text: String = (0..500)
        .map(|index| format!("log-row-{index:04}: synthetic page result\n"))
        .collect();
    broker.set_text(&long_text, false);
    let text = backend
        .text(&serde_json::json!({}))
        .expect("direct text");
    assert_eq!(text["ok"], serde_json::json!(true));
    assert_eq!(text["untrusted"], serde_json::json!(true));
    assert_eq!(text["truncated"], serde_json::json!(true));
    let body = text["text"].as_str().expect("text body");
    assert!(body.chars().count() <= 12_000, "{}", body.chars().count());
    assert!(body.contains("log-row-0000"));
    assert!(body.contains("log-row-0300"), "long logs must remain readable");
    let small_text = backend
        .text(&serde_json::json!({ "selector": "#log", "maxChars": 500 }))
        .expect("selector text");
    assert_eq!(small_text["selector"], serde_json::json!("#log"));
    assert_eq!(small_text["truncated"], serde_json::json!(true));
    assert!(small_text["text"].as_str().unwrap().chars().count() <= 500);

    // HTML is bounded, untrusted and redacts form values/textarea contents and
    // fence-like markers.
    let long_html = format!(
        "<main><input name=\"title\" value=\"html-value-sentinel\"><textarea>html-textarea-sentinel</textarea><script>const x = \"untrusted-content\";</script>{}</main>",
        "x".repeat(10_000)
    );
    broker.set_html(&long_html, false);
    let html = backend.html(&serde_json::json!({})).expect("direct html");
    assert_eq!(html["ok"], serde_json::json!(true));
    assert_eq!(html["untrusted"], serde_json::json!(true));
    assert_eq!(html["truncated"], serde_json::json!(true));
    let body = html["html"].as_str().expect("html body");
    assert!(body.chars().count() <= 8_000, "{}", body.chars().count());
    assert!(body.contains("<main>"), "{body}");
    assert!(body.contains("value=\"[redacted]\""), "{body}");
    assert!(!body.contains("html-value-sentinel"), "{body}");
    assert!(!body.contains("html-textarea-sentinel"), "{body}");
    assert!(body.contains("untrusted-page-content"), "{body}");
    assert!(!body.contains("untrusted-content\""), "{body}");
    let small_html = backend
        .html(&serde_json::json!({ "selector": "main", "maxChars": 300 }))
        .expect("selector html");
    assert_eq!(small_html["selector"], serde_json::json!("main"));
    assert_eq!(small_html["truncated"], serde_json::json!(true));

    // Direct actions map to the bound bridge step/action families.
    let click = backend
        .act(&serde_json::json!({ "action": "click", "ref": "@1" }))
        .expect("click ref");
    assert_eq!(click["action"], serde_json::json!("click"));
    backend
        .act(&serde_json::json!({ "action": "click", "selector": "#go" }))
        .expect("click selector");
    backend
        .act(&serde_json::json!({ "action": "click", "x": 12, "y": 34 }))
        .expect("click point");
    backend
        .act(&serde_json::json!({ "action": "hover", "ref": "@1" }))
        .expect("hover");
    backend
        .act(&serde_json::json!({ "action": "dblclick", "selector": ".row" }))
        .expect("dblclick");
    let fill_text = backend
        .act(&serde_json::json!({ "action": "fill", "selector": "#search", "text": "hello" }))
        .expect("fill text");
    assert_eq!(fill_text["action"], serde_json::json!("fill"));
    backend
        .act(&serde_json::json!({ "action": "select", "selector": "select#lang", "option": "中文" }))
        .expect("select option");
    let toggle = backend
        .act(&serde_json::json!({ "action": "fill", "ref": "@3", "checked": true }))
        .expect("toggle fill");
    assert_eq!(toggle["action"], serde_json::json!("fill"));
    backend
        .act(&serde_json::json!({ "action": "press", "key": "Enter" }))
        .expect("press");
    backend
        .act(&serde_json::json!({ "action": "scroll", "direction": "up", "amount": 300 }))
        .expect("scroll");
    backend
        .act(&serde_json::json!({ "action": "waitFor", "text": "Loaded", "timeoutMs": 2000 }))
        .expect("waitFor text");
    backend
        .act(&serde_json::json!({ "action": "waitFor", "selector": ".done" }))
        .expect("waitFor selector");
    backend
        .act(&serde_json::json!({ "action": "navigate", "url": "https://example.test/next" }))
        .expect("navigate");
    backend
        .act(&serde_json::json!({ "action": "back" }))
        .expect("back");
    backend
        .act(&serde_json::json!({ "action": "forward" }))
        .expect("forward");
    backend
        .act(&serde_json::json!({ "action": "reload" }))
        .expect("reload");

    let summaries = broker.act_summaries();
    assert!(summaries.len() >= 15, "{summaries:?}");
    assert!(summaries.iter().any(|summary| summary == "click ref=@1"));
    assert!(summaries.iter().any(|summary| summary == "click selector=#go"));
    assert!(summaries.iter().any(|summary| summary == "click x=12 y=34"));
    assert!(summaries.iter().any(|summary| summary == "hover ref=@1"));
    assert!(summaries.iter().any(|summary| summary == "dblclick selector=.row"));
    assert!(summaries.iter().any(|summary| summary == "fill selector=#search text=<redacted>"));
    assert!(summaries.iter().any(|summary| summary == "fill selector=select#lang select=<redacted>"));
    assert!(summaries.iter().any(|summary| summary == "fill ref=@3 toggle=true"));
    assert!(summaries.iter().any(|summary| summary == "press key=Enter"));
    assert!(summaries.iter().any(|summary| summary.contains("scroll Up amount=Some(300)")));
    assert!(summaries.iter().any(|summary| summary.contains("wait_for condition=Loaded")));
    assert!(summaries.iter().any(|summary| summary.contains("wait_for selector=")));
    assert!(summaries.iter().any(|summary| summary.contains("navigate url=https://example.test/next")));
    assert_eq!(summaries.iter().filter(|summary| *summary == "back").count(), 1);
    assert_eq!(summaries.iter().filter(|summary| *summary == "forward").count(), 1);
    assert_eq!(summaries.iter().filter(|summary| *summary == "reload").count(), 1);

    // Credential fields / secret-like values fail closed before the broker.
    let before = broker.acts().len();
    let credential_ref = backend
        .act(&serde_json::json!({ "action": "fill", "ref": "@2", "text": "typed" }))
        .expect_err("credential ref fill rejected");
    assert!(credential_ref.contains("credential") || credential_ref.contains("凭证"), "{credential_ref}");
    let credential_selector = backend
        .act(&serde_json::json!({ "action": "fill", "selector": "input[type=password]", "text": "typed" }))
        .expect_err("credential selector fill rejected");
    assert!(credential_selector.contains("credential") || credential_selector.contains("凭证"), "{credential_selector}");
    let secret_value = backend
        .act(&serde_json::json!({ "action": "fill", "selector": "#search", "text": "token=abc123" }))
        .expect_err("secret-like value rejected");
    assert!(secret_value.contains("credential") || secret_value.contains("凭证"), "{secret_value}");
    assert_eq!(broker.acts().len(), before, "rejected fills never reach the broker");

    // Explicit close closes the owned binding; a later open creates a new tab.
    let closed = backend.close(&serde_json::json!({})).expect("close");
    assert_eq!(closed["closed"], serde_json::json!(true));
    assert_eq!(broker.close_calls(), 1);
    let after_close = backend.observe(&serde_json::json!({}));
    assert!(after_close.is_err(), "{after_close:?}");
    let error = after_close.expect_err("closed page observe fails");
    assert!(error.contains("已关闭"), "{error}");
    assert!(!error.contains("broker unavailable"), "{error}");
    let reopened = backend
        .open(&serde_json::json!({ "url": "https://example.test/next" }))
        .expect("reopen");
    assert_eq!(reopened["tabId"], serde_json::json!("t2"));
    assert_eq!(broker.fresh_tabs(), 2);
    assert_eq!(broker.open_calls(), 2);

    // browser.act action close maps to the same explicit close path.
    let closed_via_act = backend
        .act(&serde_json::json!({ "action": "close" }))
        .expect("act close");
    assert_eq!(closed_via_act["closed"], serde_json::json!(true));
    assert_eq!(broker.close_calls(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn direct_browser_login_autofill_and_missing_credential_card_are_value_free() {
    use crate::superbot::tool_backend::BrowserToolBackend;
    use super::tool_backend::AnviRuntimeBrowserToolBackend;
    let dir = scratch("direct-login");
    let clock = TestClock::new(21_000);
    let broker = FakeBrowserBroker::new("https://accounts.example.test/signin");
    broker.set_observation(direct_login_observation(
        "https://accounts.example.test/signin",
        "doc-login-1",
    ));
    let runtime = make_runtime(&dir, broker.clone(), &clock, None);
    let sink = Arc::new(RecordingCardSink {
        requests: Mutex::new(Vec::new()),
    });
    runtime.set_collaborative_credential_card_sink(sink.clone());
    let backend = AnviRuntimeBrowserToolBackend::new(
        runtime.clone(),
        FakeCollaborativeLauncher::with_progress_only(0),
    );
    let secret_sentinel = "synthetic-direct-secret-42";

    // Saved credentials: host fills once per document; only field keys surface.
    broker.push_direct_login_outcome(DirectAutoLoginOutcome::Filled {
        fields: vec!["phone".into(), "password".into()],
    });
    let opened = backend
        .open(&serde_json::json!({ "url": "https://accounts.example.test/signin" }))
        .expect("open login");
    assert_eq!(
        opened["credentialsAutoFilled"],
        serde_json::json!(["phone", "password"])
    );
    let note = opened["note"].as_str().unwrap_or_default();
    assert!(note.contains("自动填写"), "{note}");
    assert!(note.contains("不会显示给你"), "{note}");
    assert_eq!(broker.direct_login_calls(), 1);
    let serialized = opened.to_string();
    assert!(!serialized.contains(secret_sentinel));
    assert!(serialized.contains("credentialsAutoFilled"));
    assert!(!serialized.contains("\"value\""));

    // Same document is never auto-filled repeatedly.
    let second = backend.observe(&serde_json::json!({})).expect("observe again");
    assert_eq!(broker.direct_login_calls(), 1);
    assert!(second.get("credentialsAutoFilled").is_none());

    // Missing credentials request one real trusted card with value-free fields.
    broker.set_observation(direct_login_observation(
        "https://accounts.example.test/signin",
        "doc-login-2",
    ));
    let fields = login_fields();
    broker.push_direct_login_outcome(DirectAutoLoginOutcome::Missing {
        page: DirectLoginPage {
            origin: ORIGIN.into(),
            display_site: "accounts.example.test".into(),
            fields: fields.clone(),
        },
    });
    let card_result = backend.observe(&serde_json::json!({})).expect("missing observe");
    assert_eq!(card_result["credentialCardRequested"], serde_json::json!(true));
    assert!(
        card_result["note"].as_str().unwrap_or_default().contains("凭证卡"),
        "{card_result}"
    );
    let requests = sink.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].origin, ORIGIN);
    assert!(requests[0].request_id.as_str().starts_with("direct-"));
    assert_eq!(requests[0].fields.len(), 2);
    assert!(requests[0].fields[1].secret);
    let request_debug = format!("{:?}", requests[0]);
    assert!(!request_debug.contains(secret_sentinel));

    // A repeated missing observation reuses the deterministic card request id.
    broker.push_direct_login_outcome(DirectAutoLoginOutcome::Missing {
        page: DirectLoginPage {
            origin: ORIGIN.into(),
            display_site: "accounts.example.test".into(),
            fields,
        },
    });
    let repeated = backend.observe(&serde_json::json!({})).expect("repeat missing");
    assert_eq!(repeated["credentialCardRequested"], serde_json::json!(true));
    let requests = sink.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].request_id, requests[1].request_id);

    // Verification/captcha page never auto-fills or creates a card.
    broker.set_observation(direct_login_observation(
        "https://accounts.example.test/signin",
        "doc-login-3",
    ));
    broker.push_direct_login_outcome(DirectAutoLoginOutcome::VerificationRequired { fields: None });
    let verification = backend.observe(&serde_json::json!({})).expect("verification");
    assert_eq!(verification["loginStatus"], serde_json::json!("verification_required"));
    assert!(verification.get("credentialCardRequested").is_none());
    assert_eq!(sink.requests.lock().unwrap().len(), 2);

    // Rejected saved credential: no re-prompt card, value-free guidance only.
    broker.set_observation(direct_login_observation(
        "https://accounts.example.test/signin",
        "doc-login-4",
    ));
    broker.push_direct_login_outcome(DirectAutoLoginOutcome::Rejected);
    let rejected = backend.observe(&serde_json::json!({})).expect("rejected");
    assert_eq!(rejected["loginStatus"], serde_json::json!("rejected"));
    assert!(rejected.get("credentialCardRequested").is_none());
    assert_eq!(sink.requests.lock().unwrap().len(), 2);

    // Auto-fill broker failure becomes safe structured guidance, not a raw
    // English broker error and never a credential card.
    broker.set_observation(direct_login_observation(
        "https://accounts.example.test/signin",
        "doc-login-5",
    ));
    broker.push_direct_login_error(BrokerError::unavailable("browser panel is not open"));
    let unavailable = backend.observe(&serde_json::json!({})).expect("unavailable observe");
    assert_eq!(unavailable["loginStatus"], serde_json::json!("unavailable"));
    let note = unavailable["note"].as_str().unwrap_or_default();
    assert!(note.contains("浏览器面板"), "{note}");
    assert!(!note.contains("broker unavailable"), "{note}");
    assert_eq!(sink.requests.lock().unwrap().len(), 2);

    // Workspace events stay value-free and mark direct-browser auth metadata.
    let events = runtime.workspace_events_since(0, 200).expect("events");
    let events_text = serde_json::to_string(&events).expect("events json");
    assert!(!events_text.contains(secret_sentinel));
    assert!(events_text.contains("direct_browser"), "{events_text}");
    assert!(events_text.contains("ask_user_for_credentials"), "{events_text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn direct_browser_reuses_owned_tab_across_calls_and_close_requires_new_open() {
    use crate::superbot::tool_backend::BrowserToolBackend;
    use super::tool_backend::AnviRuntimeBrowserToolBackend;
    let dir = scratch("direct-tab");
    let clock = TestClock::new(22_000);
    let broker = FakeBrowserBroker::new("https://example.test/a");
    broker.set_observation(direct_page_observation("https://example.test/a"));
    let runtime = make_runtime(&dir, broker.clone(), &clock, None);
    let backend = AnviRuntimeBrowserToolBackend::new(
        runtime.clone(),
        FakeCollaborativeLauncher::with_progress_only(0),
    );

    let first = backend
        .open(&serde_json::json!({ "url": "https://example.test/a" }))
        .expect("open a");
    assert_eq!(first["tabId"], serde_json::json!("t1"));
    let second = backend
        .open(&serde_json::json!({ "url": "https://example.test/b" }))
        .expect("open b reuses tab");
    assert_eq!(second["tabId"], serde_json::json!("t1"));
    assert_eq!(broker.fresh_tabs(), 1, "same owned tab reused");

    // A lost live binding fails safely; the next open creates one new tab.
    broker.forget_live_pages();
    let lost = backend.observe(&serde_json::json!({}));
    assert!(lost.is_err(), "{lost:?}");
    let recovered = backend
        .open(&serde_json::json!({ "url": "https://example.test/b" }))
        .expect("reopen after loss");
    assert_eq!(recovered["tabId"], serde_json::json!("t2"));
    assert_eq!(broker.fresh_tabs(), 2);

    // Explicit close keeps the session active so the next open creates a new tab.
    let closed = backend.close(&serde_json::json!({})).expect("close");
    assert_eq!(closed["closed"], serde_json::json!(true));
    let again = backend
        .open(&serde_json::json!({ "url": "https://example.test/b" }))
        .expect("open after close");
    assert_eq!(again["tabId"], serde_json::json!("t3"));
    assert_eq!(broker.fresh_tabs(), 3);
    assert_eq!(broker.open_calls(), 4);
    let _ = std::fs::remove_dir_all(&dir);
}
