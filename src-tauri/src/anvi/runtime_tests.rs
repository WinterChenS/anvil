//! ARCH-03 runtime tests: real state machine + real workspace store/
//! credential policy/policy-engine audit gate over a pure fake broker. No
//! Tauri app, GUI, WebView, real site, account or credential is involved.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use anvil_browser_session::protocol::{
    ActionId, AuthDecisionKind, AuthRequiredReason, CredentialFieldMeta, MessageId, OperatorEvent,
    PageAuthState, RequestId, RiskClass, SupervisorCommand,
};
use anvil_browser_session::{
    BrokerError, BrokerStatus, BrowserAct, BrowserBroker, BrowserObservation, BrowserSessionId,
    BrowserSessionStore, BrowserTabBinding, CredentialFillRequest, CredentialState, FillOutcome,
    OpenOutcome, ScrollDirection, SessionClock, SessionError,
};

use super::{
    AnviBrowserRuntime, AnviRuntimeConfig, SystemRuntimeClock, fill_outcome_from_machine_outcome,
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
    acts: Vec<String>,
    credential_requests: Vec<CredentialFillRequest>,
    fill_outcomes: VecDeque<FillOutcome>,
    observation: BrowserObservation,
    last_fill_outcome: Option<FillOutcome>,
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
                acts: Vec::new(),
                credential_requests: Vec::new(),
                fill_outcomes: VecDeque::new(),
                observation: fake_observation(url),
                last_fill_outcome: None,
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
}

fn fake_observation(url: &str) -> BrowserObservation {
    BrowserObservation {
        url: url.into(),
        title: "Example page".into(),
        text_summary: "qa example text".into(),
        refs_summary: Some("@1 button \"Go\"".into()),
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
        Ok(state.observation.clone())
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
        self.lock().pages.remove(session.as_str());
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

    // Click is classified Write -> requires approval; the ticket is persisted.
    let click = BrowserAct::Click { r#ref: "@1".into() };
    let error = runtime
        .act(&session, click.clone())
        .expect_err("approval required");
    let approval_id = match error {
        SessionError::ApprovalRequired(approval_id) => approval_id,
        other => panic!("unexpected error {other:?}"),
    };
    assert!(runtime.pending_policy_approvals() >= 1);
    let audit = runtime.audit_entries(100);
    let decisions: Vec<&str> = audit.iter().map(|entry| entry.decision.as_str()).collect();
    assert!(decisions.contains(&"allow"), "{decisions:?}");
    assert!(decisions.contains(&"require_approval"), "{decisions:?}");
    assert!(audit.iter().any(|entry| entry.tool == "browser.act"));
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
    assert!(audit.iter().any(|entry| entry.tool == "browser.act"));
    let audit_path = dir
        .join("anvi")
        .join("workspaces")
        .join(super::DEFAULT_WORKSPACE_ID)
        .join("audit.jsonl");
    let persisted = std::fs::read_to_string(&audit_path).expect("audit file persisted");
    assert!(persisted.contains("\"require_approval\""), "{persisted}");

    // Trusted approval resolves the policy ticket (one-shot grant + audit) and
    // the machine ticket; the approved act then executes once.
    let resolved = runtime
        .resolve_approval(&session, &approval_id, true)
        .expect("resolve approval");
    assert!(resolved.actions.iter().any(|action| matches!(
        action,
        anvil_browser_session::SupervisorAction::ApprovalDecided {
            approved: true,
            auto: false,
            ..
        }
    )));
    runtime
        .act_approved(&session, &approval_id, click.clone())
        .expect("approved click executes");
    assert_eq!(broker.acts(), vec!["scroll", "click"]);
    // The one-shot approval cannot be replayed.
    assert!(
        runtime
            .act_approved(&session, &approval_id, click.clone())
            .is_err()
    );

    // Deny path on a second session (no standing grant): audited denial, no
    // grant recorded, the machine approval is not executable.
    let other = BrowserSessionId::from("deny-session");
    runtime
        .open(&other, "https://example.test/page")
        .expect("open other");
    let error = runtime
        .act(&other, click.clone())
        .expect_err("approval required");
    let second_approval = match error {
        SessionError::ApprovalRequired(approval_id) => approval_id,
        other => panic!("unexpected error {other:?}"),
    };
    runtime
        .resolve_approval(&other, &second_approval, false)
        .expect("deny");
    assert!(
        runtime
            .act_approved(&other, &second_approval, click)
            .is_err()
    );
    let audit = runtime.audit_entries(100);
    assert!(
        audit.iter().any(|entry| entry.decision.as_str() == "deny"),
        "{audit:?}"
    );
    assert!(audit.iter().any(|entry| entry.tool == "browser.act"));

    // Operator approval request with read risk auto-allows via the gate.
    let started = runtime
        .start_operator(&session, "scroll around")
        .expect("start");
    let _ = started;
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

    // Workspace EventLog mirrors observations and approval decisions.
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
