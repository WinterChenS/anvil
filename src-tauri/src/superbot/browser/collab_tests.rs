//! ARCH-03 operator collaboration tests: fake browser host + fake collaboration
//! sink, no Tauri app, WebView, Pi child, real model, site or credential.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anvil_browser_session::protocol::{
    AuthDecisionKind, AuthRequiredReason, HostCredentialNotice, MessageId, OperatorEvent,
    RequestId, SupervisorCommand,
};
use anvil_browser_session::{OperatorDelivery, OperatorInbound, SECRET_MASK};
use serde_json::{Value, json};

use super::Limits;
use super::collab::{
    COLLAB_CREDENTIAL_FILLED_NOTICE, OperatorCollaboration, auth_required_event,
    next_auth_request_id,
};
use super::host::{Host, TabState};
use super::observation::{Observation, RefEntry};
use super::operator::OperatorCore;
use super::plan::Step;

const OWNED: &str = "t-owned";

#[derive(Default)]
struct CaptureState {
    events: Mutex<Vec<OperatorEvent>>,
    deliveries: Mutex<VecDeque<OperatorDelivery>>,
}

#[derive(Clone, Default)]
struct CaptureCollab {
    state: Arc<CaptureState>,
}

impl CaptureCollab {
    fn push_command(&self, seq: u64, command: SupervisorCommand) {
        self.push_delivery(seq, OperatorInbound::Command { command });
    }

    fn push_notice(&self, seq: u64, notice: HostCredentialNotice) {
        self.push_delivery(seq, OperatorInbound::HostNotice { notice });
    }

    fn push_delivery(&self, seq: u64, payload: OperatorInbound) {
        self.state
            .deliveries
            .lock()
            .unwrap()
            .push_back(OperatorDelivery {
                id: MessageId::new(format!("delivery-{seq}")),
                seq,
                at: seq,
                session_id: anvil_browser_session::BrowserSessionId::from("default"),
                activation_id: None,
                payload,
            });
    }

    fn events(&self) -> Vec<OperatorEvent> {
        self.state.events.lock().unwrap().clone()
    }

    fn event_count(&self, kind: &str) -> usize {
        self.events()
            .iter()
            .filter(|event| event_kind(event) == kind)
            .count()
    }
}

fn event_kind(event: &OperatorEvent) -> &'static str {
    match event {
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

impl OperatorCollaboration for CaptureCollab {
    fn emit_operator_event(&self, event: OperatorEvent) {
        self.state.events.lock().unwrap().push(event);
    }

    fn wait_for_delivery(&self, _timeout: Duration) -> Option<OperatorDelivery> {
        self.state.deliveries.lock().unwrap().pop_front()
    }

    fn take_ready_deliveries(&self, limit: usize) -> Vec<OperatorDelivery> {
        let mut guard = self.state.deliveries.lock().unwrap();
        let count = guard.len().min(limit);
        guard.drain(..count).collect()
    }
}

struct HostState {
    check_queue: VecDeque<TabState>,
    observations: VecDeque<Result<Observation, String>>,
    default_observation: Observation,
    executed: Vec<Step>,
    cleanups: Vec<(String, bool)>,
}

#[derive(Clone)]
struct FakeHost {
    tab_id: String,
    state: Arc<Mutex<HostState>>,
}

impl FakeHost {
    fn new(observation: Observation) -> Self {
        Self {
            tab_id: OWNED.into(),
            state: Arc::new(Mutex::new(HostState {
                check_queue: VecDeque::new(),
                observations: VecDeque::new(),
                default_observation: observation,
                executed: Vec::new(),
                cleanups: Vec::new(),
            })),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HostState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn executed(&self) -> Vec<Step> {
        self.lock().executed.clone()
    }

    fn cleanups(&self) -> Vec<(String, bool)> {
        self.lock().cleanups.clone()
    }
}

impl Host for FakeHost {
    fn tab_id(&self) -> &str {
        &self.tab_id
    }

    fn check(&mut self, tab_id: &str) -> TabState {
        if tab_id != self.tab_id {
            return TabState::Lost("foreign tab".into());
        }
        self.lock()
            .check_queue
            .pop_front()
            .unwrap_or(TabState::Ready)
    }

    fn execute(&mut self, step: &Step) -> Value {
        self.lock().executed.push(step.clone());
        json!({
            "ok": true,
            "value": null,
            "post_state": {
                "url": "https://example.test/page",
                "title": "Example",
                "textSummary": "Example text",
            }
        })
    }

    fn observe(&mut self, tab_id: &str, _limits: &Limits) -> Result<Observation, String> {
        if tab_id != self.tab_id {
            return Err("foreign tab".into());
        }
        let mut state = self.lock();
        if let Some(next) = state.observations.pop_front() {
            return next;
        }
        Ok(state.default_observation.clone())
    }

    fn cleanup(&mut self, tab_id: &str, keep_open: bool) {
        self.lock().cleanups.push((tab_id.into(), keep_open));
    }
}

fn ref_entry(
    id: &str,
    tag: &str,
    role: &str,
    name: &str,
    text: &str,
    kind: &str,
    disabled: bool,
) -> RefEntry {
    RefEntry {
        id: id.into(),
        tag: tag.into(),
        role: role.into(),
        name: name.into(),
        text: text.into(),
        kind: kind.into(),
        checked: false,
        selected: false,
        selected_text: "SELECTED".into(),
        disabled,
        visible: true,
    }
}

fn observation(url: &str, refs: Vec<RefEntry>) -> Observation {
    let mut observation = Observation {
        url: url.into(),
        title: "Sign in".into(),
        focused: String::new(),
        text_summary: "示例页面文本".into(),
        refs,
        has_password: false,
        has_captcha: false,
        document_id: "doc-1".into(),
        snapshot_id: "7".into(),
    };
    let lower = |text: &str| text.to_lowercase();
    observation.has_password = observation.refs.iter().any(|entry| {
        entry.visible
            && (entry.kind.eq_ignore_ascii_case("password")
                || (entry.tag.eq_ignore_ascii_case("input")
                    && (lower(&entry.name).contains("密码")
                        || lower(&entry.name).contains("password")
                        || lower(&entry.text).contains("密码")
                        || lower(&entry.text).contains("password"))))
    });
    observation.has_captcha = observation.refs.iter().any(|entry| {
        entry.visible
            && (super::plan::contains_captcha_keyword(&entry.name)
                || super::plan::contains_captcha_keyword(&entry.text))
    });
    observation
}

fn login_observation() -> Observation {
    observation(
        "https://accounts.example.test/signin?next=%2Fhome",
        vec![
            ref_entry("@1", "input", "textbox", "邮箱", "", "email", false),
            ref_entry(
                "@2",
                "input",
                "textbox",
                "密码",
                "输入密码",
                "password",
                false,
            ),
            ref_entry("@3", "button", "button", "登录", "登录", "submit", false),
        ],
    )
}

fn normal_observation() -> Observation {
    observation(
        "https://example.test/page",
        vec![
            ref_entry("@1", "button", "button", "View", "View", "button", false),
            ref_entry("@2", "input", "textbox", "Search", "", "text", false),
        ],
    )
}

fn captcha_observation() -> Observation {
    observation(
        "https://example.test/page",
        vec![
            ref_entry("@1", "button", "button", "View", "View", "button", false),
            ref_entry(
                "@2",
                "input",
                "textbox",
                "验证码",
                "请输入验证码",
                "text",
                false,
            ),
        ],
    )
}

fn core_with_collab(host: FakeHost, collab: &CaptureCollab) -> OperatorCore<FakeHost> {
    OperatorCore::new(host, Limits::default())
        .with_collaboration(Arc::new(collab.clone()))
        .with_collab_auth_wait(Duration::from_millis(0))
}

fn snapshot(core: &mut OperatorCore<FakeHost>) -> Value {
    let (status, reply) = core.handle_body(br#"{"method":"snapshot","params":{}}"#);
    assert_eq!(status, 200, "{reply}");
    reply
}

fn click(core: &mut OperatorCore<FakeHost>, reference: &str) -> Value {
    let body = format!(r#"{{"method":"click","params":{{"ref":"{reference}"}}}}"#);
    let (status, reply) = core.handle_body(body.as_bytes());
    assert_eq!(status, 200, "{reply}");
    reply
}

#[test]
fn collab_auth_required_waits_for_host_fill_then_returns_same_page() {
    let host = FakeHost::new(login_observation());
    let collab = CaptureCollab::default();
    collab.push_notice(
        1,
        HostCredentialNotice::CredentialFilled {
            request_id: RequestId::new("auth-host"),
            origin: "https://accounts.example.test".into(),
            fields_filled: vec!["email".into(), "password".into()],
        },
    );
    let mut core = core_with_collab(host.clone(), &collab);
    let reply = snapshot(&mut core);
    assert_eq!(reply["ok"], json!(true), "{reply}");
    assert_eq!(reply["handoff"], json!(false), "{reply}");
    let text = reply["text"].as_str().unwrap();
    assert!(text.contains(COLLAB_CREDENTIAL_FILLED_NOTICE), "{text}");
    assert!(
        text.contains("supervisor: host filled saved credential fields"),
        "{text}"
    );

    let events = collab.events();
    let kinds: Vec<&str> = events.iter().map(event_kind).collect();
    assert!(kinds.contains(&"page_report"), "{kinds:?}");
    assert!(kinds.contains(&"auth_required"), "{kinds:?}");
    assert!(kinds.contains(&"progress"), "{kinds:?}");
    assert!(!kinds.contains(&"blocked"), "{kinds:?}");
    let auth = events
        .iter()
        .find(|event| event_kind(event) == "auth_required")
        .expect("auth_required event");
    match auth {
        OperatorEvent::AuthRequired {
            origin,
            display_site,
            reason,
            fields,
            message,
            ..
        } => {
            assert_eq!(origin, "https://accounts.example.test");
            assert_eq!(display_site, "accounts.example.test");
            assert_eq!(*reason, AuthRequiredReason::CredentialsMissing);
            assert!(message.is_none());
            assert_eq!(fields[0].key, "email");
            assert_eq!(fields[1].key, "password");
            assert_eq!(fields[1].hint.as_deref(), Some(SECRET_MASK));
            let json = serde_json::to_string(auth).unwrap();
            assert!(!json.contains("输入密码"), "hint leaked: {json}");
        }
        other => panic!("unexpected event {other:?}"),
    }
    // The page report is always untrusted and bounded.
    let report = events
        .iter()
        .find(|event| event_kind(event) == "page_report")
        .expect("page report");
    match report {
        OperatorEvent::PageReport {
            untrusted,
            refs_summary,
            ..
        } => {
            assert!(*untrusted);
            let summary = refs_summary.as_deref().unwrap();
            assert!(summary.contains("@1 textbox \"邮箱\""), "{summary}");
            assert!(summary.contains("@3 button \"登录\""), "{summary}");
            assert!(!summary.contains("SELECTED"), "{summary}");
        }
        other => panic!("unexpected event {other:?}"),
    }
    // The login phase continues: a later snapshot does not ask for credentials
    // again (no duplicate auth_required), and the page is still usable.
    let again = snapshot(&mut core);
    assert_eq!(again["ok"], json!(true), "{again}");
    assert_eq!(again["handoff"], json!(false), "{again}");
    assert_eq!(collab.event_count("auth_required"), 1);
    assert!(host.cleanups().is_empty());
}

#[test]
fn collab_verification_requests_takeover_and_keeps_page_open() {
    let host = FakeHost::new(captcha_observation());
    let collab = CaptureCollab::default();
    collab.push_command(
        1,
        SupervisorCommand::AuthDecision {
            request_id: RequestId::new("auth-ver"),
            decision: AuthDecisionKind::TakeOver,
            note: None,
        },
    );
    let mut core = core_with_collab(host.clone(), &collab);
    let reply = snapshot(&mut core);
    assert_eq!(reply["handoff"], json!(true), "{reply}");
    let text = reply["text"].as_str().unwrap();
    assert!(text.contains("HANDOFF REQUIRED"), "{text}");
    let events = collab.events();
    let auth = events
        .iter()
        .find(|event| event_kind(event) == "auth_required")
        .expect("auth_required");
    assert!(matches!(
        auth,
        OperatorEvent::AuthRequired {
            reason: AuthRequiredReason::VerificationRequired,
            ..
        }
    ));
    // Verification takeover is not reported as a blocked activation and the
    // owned page is never closed by the core.
    assert_eq!(collab.event_count("blocked"), 0);
    assert!(host.cleanups().is_empty());
    assert!(host.executed().is_empty());
}

#[test]
fn collab_supervisor_inbox_surfaces_continue_and_steer_notices() {
    let host = FakeHost::new(normal_observation());
    let collab = CaptureCollab::default();
    collab.push_command(
        1,
        SupervisorCommand::Continue {
            instruction: Some("focus pricing".into()),
        },
    );
    collab.push_command(
        2,
        SupervisorCommand::Steer {
            instruction: "keep it short".into(),
        },
    );
    let mut core = core_with_collab(host.clone(), &collab);
    let first = snapshot(&mut core);
    assert_eq!(first["ok"], json!(true), "{first}");
    let text = first["text"].as_str().unwrap();
    assert!(
        text.contains("supervisor: continue: focus pricing"),
        "{text}"
    );
    let second = snapshot(&mut core);
    let text = second["text"].as_str().unwrap();
    assert!(text.contains("supervisor: steer: keep it short"), "{text}");
    // Normal pages keep working and are reported.
    assert!(collab.event_count("page_report") >= 1);
    assert_eq!(collab.event_count("auth_required"), 0);
    // An auth decision for an unrelated request does not stop the operator.
    collab.push_command(
        3,
        SupervisorCommand::AuthDecision {
            request_id: RequestId::new("auth-ignored"),
            decision: AuthDecisionKind::UseVault,
            note: None,
        },
    );
    let third = snapshot(&mut core);
    assert_eq!(third["ok"], json!(true), "{third}");
    assert_eq!(third["handoff"], json!(false), "{third}");
}

#[test]
fn collab_stop_command_forces_handoff_keeping_page() {
    let host = FakeHost::new(normal_observation());
    let collab = CaptureCollab::default();
    collab.push_command(
        1,
        SupervisorCommand::Stop {
            reason: Some("supervisor stopped the run".into()),
        },
    );
    let mut core = core_with_collab(host.clone(), &collab);
    let reply = snapshot(&mut core);
    assert_eq!(reply["handoff"], json!(true), "{reply}");
    let text = reply["text"].as_str().unwrap();
    assert!(text.contains("supervisor stopped the run"), "{text}");
    // No page action executed after the stop; later calls stay handed off.
    assert!(host.executed().is_empty());
    let again = snapshot(&mut core);
    assert_eq!(again["handoff"], json!(true), "{again}");
}

#[test]
fn collab_auth_timeout_fails_closed_without_card_or_close() {
    let host = FakeHost::new(login_observation());
    let collab = CaptureCollab::default();
    let mut core = core_with_collab(host.clone(), &collab);
    let reply = snapshot(&mut core);
    assert_eq!(reply["handoff"], json!(true), "{reply}");
    let text = reply["text"].as_str().unwrap();
    assert!(text.contains("HANDOFF REQUIRED"), "{text}");
    assert_eq!(collab.event_count("auth_required"), 1);
    assert_eq!(collab.event_count("blocked"), 0);
    // Fail closed: no automatic click/submit, no page close, no duplicate card.
    assert!(host.executed().is_empty());
    assert!(host.cleanups().is_empty());
    let again = snapshot(&mut core);
    assert_eq!(again["handoff"], json!(true), "{again}");
    assert_eq!(collab.event_count("auth_required"), 1);
}

#[test]
fn collab_login_submit_cap_reports_credentials_rejected_structurally() {
    let host = FakeHost::new(login_observation());
    let collab = CaptureCollab::default();
    collab.push_notice(
        1,
        HostCredentialNotice::CredentialFilled {
            request_id: RequestId::new("auth-host"),
            origin: "https://accounts.example.test".into(),
            fields_filled: vec!["email".into(), "password".into()],
        },
    );
    let mut core = core_with_collab(host.clone(), &collab);
    // First snapshot: auth_required -> host fills -> page returned for submit.
    let filled = snapshot(&mut core);
    assert_eq!(filled["handoff"], json!(false), "{filled}");
    assert_eq!(collab.event_count("auth_required"), 1);

    // Submit control clicks are structurally validated; the first two return a
    // still-login notice (still same page, model decides), the third reaches
    // the bounded submit cap and reports credentials_rejected structurally.
    let first = click(&mut core, "@3");
    assert_eq!(first["handoff"], json!(false), "{first}");
    assert!(host.executed().iter().any(|step| step.method == "click"));
    let second = click(&mut core, "@3");
    assert_eq!(second["handoff"], json!(false), "{second}");
    let third = click(&mut core, "@3");
    assert_eq!(third["handoff"], json!(true), "{third}");
    let has_rejected_reason = collab.events().iter().any(|event| {
        matches!(
            event,
            OperatorEvent::AuthRequired {
                reason: AuthRequiredReason::CredentialsRejected,
                ..
            }
        )
    });
    assert!(has_rejected_reason, "{:?}", collab.events());
    assert!(host.cleanups().is_empty());
}

#[test]
fn collab_operator_step_cap_fails_closed_to_handoff_on_same_page() {
    use super::operator::MAX_OPERATOR_STEPS;
    let host = FakeHost::new(normal_observation());
    let collab = CaptureCollab::default();
    let mut core = core_with_collab(host.clone(), &collab);
    for _ in 0..MAX_OPERATOR_STEPS {
        let reply = snapshot(&mut core);
        assert_eq!(reply["handoff"], json!(false), "{reply}");
    }
    let capped = snapshot(&mut core);
    assert_eq!(capped["ok"], json!(true), "{capped}");
    assert_eq!(capped["handoff"], json!(true), "{capped}");
    let text = capped["text"].as_str().unwrap();
    assert!(text.contains("HANDOFF REQUIRED"), "{text}");
    assert!(text.contains("步骤上限"), "{text}");
    assert!(host.executed().is_empty(), "no page action after the step cap");
    assert!(host.cleanups().is_empty(), "page stays open after the step cap");
    let again = snapshot(&mut core);
    assert_eq!(again["handoff"], json!(true), "{again}");
    assert!(again["text"].as_str().unwrap().contains("步骤上限"), "{again}");
    assert_eq!(collab.event_count("blocked"), 0);
}

#[test]
fn collab_event_helpers_are_value_free_and_stable() {
    let observation = login_observation();
    let request_id = next_auth_request_id(OWNED);
    let event = auth_required_event(
        &observation,
        &request_id,
        AuthRequiredReason::CredentialsMissing,
    )
    .expect("event");
    let json = serde_json::to_string(&event).unwrap();
    assert!(!json.contains("SELECTED"), "{json}");
    assert!(!json.contains("输入密码"), "secret hint leaked: {json}");
    assert!(json.contains("••••••••"), "{json}");
    // The same helper never emits metadata for a non-http(s) page.
    let blank = observation_with_url("about:blank");
    assert!(auth_required_event(&blank, &request_id, AuthRequiredReason::ManualTakeover).is_none());
}

fn observation_with_url(url: &str) -> Observation {
    let mut observation = login_observation();
    observation.url = url.into();
    observation
}
