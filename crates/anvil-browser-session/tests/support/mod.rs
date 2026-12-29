//! Shared pure fakes for the anvil-browser-session tests. No GUI, network,
//! real site, credential or Tauri dependency is involved.

#![allow(dead_code)]

use anvil_browser_session::{
    ActionDescriptor, ActionGate, BrokerError, BrokerStatus, BrowserAct, BrowserBroker,
    BrowserObservation, BrowserSessionId, BrowserSessionMachine, BrowserSessionRecord,
    BrowserSessionStore, BrowserTabBinding, CredentialFieldMeta, CredentialFillRequest,
    CredentialPolicy, CredentialState, FillOutcome, GateDecision, GateRequest, ManualClock,
    OpenOutcome, PageAuthState, RiskClass, StoreError,
};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

#[derive(Clone, Default)]
pub struct SharedStore {
    records: Rc<RefCell<HashMap<BrowserSessionId, BrowserSessionRecord>>>,
}

impl SharedStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, session: &BrowserSessionId) -> Option<BrowserSessionRecord> {
        self.records.borrow().get(session).cloned()
    }
}

impl BrowserSessionStore for SharedStore {
    fn load(&mut self, id: &BrowserSessionId) -> Result<Option<BrowserSessionRecord>, StoreError> {
        Ok(self.records.borrow().get(id).cloned())
    }

    fn save(&mut self, record: &BrowserSessionRecord) -> Result<(), StoreError> {
        if !record.id.is_valid() {
            return Err(StoreError::new("invalid session id"));
        }
        let mut record = record.clone();
        record.sanitize();
        self.records.borrow_mut().insert(record.id.clone(), record);
        Ok(())
    }
}

#[derive(Clone, Default)]
pub struct FakeCredentialPolicy {
    states: Rc<RefCell<HashMap<String, CredentialState>>>,
    display: Rc<RefCell<HashMap<String, String>>>,
}

impl FakeCredentialPolicy {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_state(&self, origin: &str, state: CredentialState) {
        self.states.borrow_mut().insert(origin.to_string(), state);
    }

    pub fn state(&self, origin: &str) -> CredentialState {
        self.states
            .borrow()
            .get(origin)
            .copied()
            .unwrap_or(CredentialState::Missing)
    }

    pub fn set_display_site(&self, origin: &str, name: &str) {
        self.display
            .borrow_mut()
            .insert(origin.to_string(), name.to_string());
    }
}

impl CredentialPolicy for FakeCredentialPolicy {
    fn credential_state(&mut self, origin: &str) -> CredentialState {
        self.state(origin)
    }

    fn display_site(&mut self, origin: &str) -> String {
        self.display
            .borrow()
            .get(origin)
            .cloned()
            .unwrap_or_else(|| origin.to_string())
    }

    fn mark_rejected(&mut self, origin: &str) {
        self.set_state(origin, CredentialState::Rejected);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GateMode {
    ByRisk,
    AlwaysAllow,
    AlwaysRequireApproval(String),
    AlwaysDeny(String),
}

#[derive(Clone, Default)]
pub struct FakeGateState {
    pub classify_override: Option<RiskClass>,
    pub mode: Option<GateMode>,
    pub classify_calls: u64,
    pub requests: Vec<GateRequest>,
}

#[derive(Clone, Default)]
pub struct FakeGate {
    state: Rc<RefCell<FakeGateState>>,
}

impl FakeGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn allow_all(&self) {
        self.state.borrow_mut().mode = Some(GateMode::AlwaysAllow);
    }

    pub fn require_approval(&self, reason: &str) {
        self.state.borrow_mut().mode = Some(GateMode::AlwaysRequireApproval(reason.into()));
    }

    pub fn deny(&self, reason: &str) {
        self.state.borrow_mut().mode = Some(GateMode::AlwaysDeny(reason.into()));
    }

    pub fn by_risk(&self) {
        self.state.borrow_mut().mode = Some(GateMode::ByRisk);
    }

    pub fn set_classify(&self, risk: Option<RiskClass>) {
        self.state.borrow_mut().classify_override = risk;
    }

    pub fn requests(&self) -> Vec<GateRequest> {
        self.state.borrow().requests.clone()
    }

    pub fn classify_calls(&self) -> u64 {
        self.state.borrow().classify_calls
    }
}

impl ActionGate for FakeGate {
    fn classify(&mut self, action: &ActionDescriptor) -> RiskClass {
        let mut state = self.state.borrow_mut();
        state.classify_calls += 1;
        state.classify_override.unwrap_or(action.declared_risk)
    }

    fn check(&mut self, request: &GateRequest) -> GateDecision {
        let mut state = self.state.borrow_mut();
        state.requests.push(request.clone());
        match state.mode.clone().unwrap_or(GateMode::ByRisk) {
            GateMode::ByRisk => {
                if request.effective_risk >= RiskClass::Write {
                    GateDecision::RequireApproval {
                        reason: format!("{:?} action needs approval", request.effective_risk),
                    }
                } else {
                    GateDecision::Allow
                }
            }
            GateMode::AlwaysAllow => GateDecision::Allow,
            GateMode::AlwaysRequireApproval(reason) => GateDecision::RequireApproval { reason },
            GateMode::AlwaysDeny(reason) => GateDecision::Deny { reason },
        }
    }
}

#[derive(Clone, Debug)]
pub struct FakeTab {
    pub tab_id: String,
    pub profile: String,
    pub generation: u64,
    pub url: String,
    pub title: String,
    pub text_summary: String,
    pub refs_summary: Option<String>,
    pub auth_state: PageAuthState,
    pub untrusted: bool,
}

impl FakeTab {
    fn observation(&self) -> BrowserObservation {
        BrowserObservation {
            url: self.url.clone(),
            title: self.title.clone(),
            text_summary: self.text_summary.clone(),
            refs_summary: self.refs_summary.clone(),
            refs: Vec::new(),
            auth_state: self.auth_state,
            document_id: Some(format!("doc-{}", self.tab_id)),
            snapshot_id: Some(format!("snap-{}", self.tab_id)),
            untrusted: self.untrusted,
        }
    }
}

#[derive(Default)]
pub struct FakeBrokerState {
    pub tabs: HashMap<String, FakeTab>,
    pub generations: HashMap<String, u64>,
    pub tab_counter: u64,
    pub open_calls: Vec<(String, String)>,
    pub observe_calls: Vec<String>,
    pub act_calls: Vec<(String, BrowserAct)>,
    pub inject_calls: Vec<(String, CredentialFillRequest)>,
    pub fill_outcomes: VecDeque<FillOutcome>,
    pub next_fill_error: Option<BrokerError>,
    pub close_calls: Vec<String>,
    pub secret_value: Option<String>,
    pub default_untrusted: bool,
}

#[derive(Clone, Default)]
pub struct FakeBroker {
    state: Rc<RefCell<FakeBrokerState>>,
}

impl FakeBroker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn lose_tab(&self, session: &BrowserSessionId) {
        self.state.borrow_mut().tabs.remove(session.as_str());
    }

    pub fn push_fill_outcome(&self, outcome: FillOutcome) {
        self.state.borrow_mut().fill_outcomes.push_back(outcome);
    }

    pub fn fail_next_fill(&self, error: BrokerError) {
        self.state.borrow_mut().next_fill_error = Some(error);
    }

    pub fn set_secret_value(&self, value: &str) {
        self.state.borrow_mut().secret_value = Some(value.to_string());
    }

    #[allow(clippy::too_many_arguments)]
    pub fn publish_page(
        &self,
        session: &BrowserSessionId,
        url: &str,
        title: &str,
        text_summary: &str,
        refs_summary: Option<&str>,
        auth_state: PageAuthState,
        untrusted: bool,
    ) {
        let mut state = self.state.borrow_mut();
        if let Some(tab) = state.tabs.get_mut(session.as_str()) {
            tab.url = url.to_string();
            tab.title = title.to_string();
            tab.text_summary = text_summary.to_string();
            tab.refs_summary = refs_summary.map(str::to_string);
            tab.auth_state = auth_state;
            tab.untrusted = untrusted;
        }
    }

    pub fn open_calls(&self) -> Vec<(String, String)> {
        self.state.borrow().open_calls.clone()
    }

    pub fn observe_calls(&self) -> Vec<String> {
        self.state.borrow().observe_calls.clone()
    }

    pub fn act_calls(&self) -> Vec<(String, BrowserAct)> {
        self.state.borrow().act_calls.clone()
    }

    pub fn inject_calls(&self) -> Vec<(String, CredentialFillRequest)> {
        self.state.borrow().inject_calls.clone()
    }

    pub fn close_calls(&self) -> Vec<String> {
        self.state.borrow().close_calls.clone()
    }

    pub fn tab_binding(&self, session: &BrowserSessionId) -> Option<BrowserTabBinding> {
        self.state
            .borrow()
            .tabs
            .get(session.as_str())
            .map(|tab| BrowserTabBinding {
                tab_id: tab.tab_id.clone(),
                profile: tab.profile.clone(),
                generation: Some(tab.generation),
            })
    }

    pub fn raw_observation(&self, session: &BrowserSessionId) -> Option<BrowserObservation> {
        self.state
            .borrow()
            .tabs
            .get(session.as_str())
            .map(FakeTab::observation)
    }
}

impl BrowserBroker for FakeBroker {
    fn open(&mut self, session: &BrowserSessionId, url: &str) -> Result<OpenOutcome, BrokerError> {
        let mut state = self.state.borrow_mut();
        let default_untrusted = state.default_untrusted;
        state
            .open_calls
            .push((session.as_str().to_string(), url.to_string()));
        if !state.tabs.contains_key(session.as_str()) {
            state.tab_counter += 1;
            let tab_id = format!("tab-{}", state.tab_counter);
            let generation = state
                .generations
                .get(session.as_str())
                .copied()
                .unwrap_or(0)
                + 1;
            state
                .generations
                .insert(session.as_str().to_string(), generation);
            state.tabs.insert(
                session.as_str().to_string(),
                FakeTab {
                    tab_id,
                    profile: "profile-anvil".to_string(),
                    generation,
                    url: url.to_string(),
                    title: format!("Title for {url}"),
                    text_summary: format!("Visible content for {url}"),
                    refs_summary: Some("refs: e1 search, e2 submit".to_string()),
                    auth_state: PageAuthState::None,
                    untrusted: default_untrusted,
                },
            );
        } else if let Some(tab) = state.tabs.get_mut(session.as_str()) {
            tab.url = url.to_string();
            tab.title = format!("Title for {url}");
            tab.text_summary = format!("Visible content for {url}");
            tab.auth_state = PageAuthState::None;
            tab.untrusted = default_untrusted;
        }
        let tab = state.tabs.get(session.as_str()).expect("tab inserted");
        Ok(OpenOutcome {
            tab: BrowserTabBinding {
                tab_id: tab.tab_id.clone(),
                profile: tab.profile.clone(),
                generation: Some(tab.generation),
            },
            observation: tab.observation(),
        })
    }

    fn observe(&mut self, session: &BrowserSessionId) -> Result<BrowserObservation, BrokerError> {
        let mut state = self.state.borrow_mut();
        state.observe_calls.push(session.as_str().to_string());
        state
            .tabs
            .get(session.as_str())
            .map(FakeTab::observation)
            .ok_or(BrokerError::TabClosed)
    }

    fn act(
        &mut self,
        session: &BrowserSessionId,
        act: BrowserAct,
    ) -> Result<BrowserObservation, BrokerError> {
        act.validate_public()?;
        let mut state = self.state.borrow_mut();
        state
            .act_calls
            .push((session.as_str().to_string(), act.clone()));
        let tab = state
            .tabs
            .get_mut(session.as_str())
            .ok_or(BrokerError::TabClosed)?;
        tab.text_summary = format!("after act {}", act.kind_name());
        Ok(tab.observation())
    }

    fn inject_credential_fill(
        &mut self,
        session: &BrowserSessionId,
        request: CredentialFillRequest,
    ) -> Result<FillOutcome, BrokerError> {
        let mut state = self.state.borrow_mut();
        state
            .inject_calls
            .push((session.as_str().to_string(), request.clone()));
        if let Some(error) = state.next_fill_error.take() {
            return Err(error);
        }
        if !state.tabs.contains_key(session.as_str()) {
            return Err(BrokerError::TabClosed);
        }
        Ok(state
            .fill_outcomes
            .pop_front()
            .unwrap_or(FillOutcome::Unavailable {
                state: CredentialState::Missing,
            }))
    }

    fn close(&mut self, session: &BrowserSessionId) -> Result<(), BrokerError> {
        let mut state = self.state.borrow_mut();
        state.close_calls.push(session.as_str().to_string());
        state.tabs.remove(session.as_str());
        Ok(())
    }

    fn status(&mut self, session: &BrowserSessionId) -> Result<Option<BrokerStatus>, BrokerError> {
        let state = self.state.borrow();
        let tab = state.tabs.get(session.as_str());
        Ok(Some(BrokerStatus {
            attached: tab.is_some(),
            tab: tab.map(|tab| BrowserTabBinding {
                tab_id: tab.tab_id.clone(),
                profile: tab.profile.clone(),
                generation: Some(tab.generation),
            }),
            url: tab.map(|tab| tab.url.clone()).unwrap_or_default(),
            title: tab.map(|tab| tab.title.clone()).unwrap_or_default(),
        }))
    }
}

pub type TestMachine =
    BrowserSessionMachine<SharedStore, FakeBroker, FakeCredentialPolicy, FakeGate>;

pub struct TestEnv {
    pub machine: TestMachine,
    pub clock: ManualClock,
    pub broker: FakeBroker,
    pub policy: FakeCredentialPolicy,
    pub gate: FakeGate,
    pub store: SharedStore,
}

impl Default for TestEnv {
    fn default() -> Self {
        Self::new()
    }
}

impl TestEnv {
    pub fn new() -> Self {
        Self::with_parts(
            SharedStore::new(),
            FakeBroker::new(),
            FakeCredentialPolicy::new(),
            FakeGate::new(),
            ManualClock::new(1_000),
        )
    }

    pub fn with_store(store: SharedStore, broker: FakeBroker) -> Self {
        Self::with_parts(
            store,
            broker,
            FakeCredentialPolicy::new(),
            FakeGate::new(),
            ManualClock::new(500_000),
        )
    }

    pub fn with_parts(
        store: SharedStore,
        broker: FakeBroker,
        policy: FakeCredentialPolicy,
        gate: FakeGate,
        clock: ManualClock,
    ) -> Self {
        let machine = BrowserSessionMachine::new(
            store.clone(),
            broker.clone(),
            policy.clone(),
            gate.clone(),
            Box::new(clock.clone()),
        );
        Self {
            machine,
            clock,
            broker,
            policy,
            gate,
            store,
        }
    }

    pub fn session(&self) -> BrowserSessionId {
        BrowserSessionId::from("default")
    }

    pub fn fill_fields(fields: Vec<(String, String, bool, bool)>) -> Vec<CredentialFieldMeta> {
        fields
            .into_iter()
            .map(|(key, field_type, required, secret)| {
                CredentialFieldMeta::new(
                    key,
                    field_type,
                    "Field label",
                    Some("hint".to_string()),
                    required,
                    secret,
                )
            })
            .collect()
    }
}

pub fn sentinel() -> &'static str {
    "SENTINEL_SECRET_PW_9f3a"
}
