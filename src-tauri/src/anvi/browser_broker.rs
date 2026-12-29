//! Tauri/WebView broker implementation for the collaborative browser session
//! (`anvil_browser_session::BrowserBroker`) — ARCH-03.
//!
//! The broker owns one persistent, browser-session-bound isolated tab per
//! session id:
//!
//! * Reuses the Super Bot owned isolated tab through
//!   `Browser::rebind_dedicated_tab` when a live or persisted binding exists
//!   (emitting the existing `SHOW_EVENT` with URL/tabId/profile and waiting for
//!   the pane to attach the view). Only when no usable owned tab exists does it
//!   create a fresh dedicated isolated tab (`new_dedicated_tab` + the host's
//!   dedicated blank placeholder page).
//! * Never looks at `active_tab` as a fallback and never touches a shared/user
//!   tab; ordinary agent browser paths (`/rpc`, bridge allow-list) are
//!   untouched.
//! * Every page action goes through the existing bound bridge
//!   (`bridge::dispatch_for_target`) with host-pinned `tabId` and host-injected
//!   `__guard` (`host::step_params_for_target`), so URL policy, risk
//!   confirmation and audit stay in force.
//! * Observations are converted to the bounded protocol observation: names,
//!   roles and disabled state only — never input values, selected option text
//!   or raw page bodies.
//! * Saved-credential injection is host-internal: values only live transiently
//!   inside the encrypted payload loader and the fill bridge params (which the
//!   bridge audit redacts). The outcome lists field keys/status only.
//!
//! Deferred/limitations (documented in the evidence file): a real desktop GUI
//! run is out of scope for ARCH-03; the broker's pure planning/conversion
//! helpers are unit-tested without a Tauri app.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anvil_browser_session::{
    ActTarget, BrokerError, BrokerStatus, BrowserAct, BrowserBroker, BrowserObservation,
    BrowserSessionId, BrowserSessionStore, BrowserTabBinding, CredentialFillRequest,
    CredentialState, DirectAutoLoginOutcome, DirectLoginPage, FillOutcome, FillValue, OpenOutcome,
    PageContent, ScrollDirection,
};
use serde_json::{Value, json};
use tauri::AppHandle;

use crate::browser::{Browser, BrowserProfile, BrowserTarget, SHOW_EVENT, parse_url};
use crate::superbot::browser::collab;
use crate::superbot::browser::host::{
    ACTION_NAVIGATION_START_WAIT, NAVIGATION_COMMIT_WAIT, PANEL_ATTACH_POLL, PANEL_ATTACH_WAIT,
    PENDING_NAVIGATION_GRACE, TabState, dedicated_blank_page_url, step_params_for_target, tab_gate,
    visibility_block, wait_for_attached_view,
};
use crate::superbot::browser::observation::{self, Observation};
use crate::superbot::browser::operator_credentials::{SavedCredential, SavedCredentialRejection};
use crate::superbot::browser::plan::{self, Step, validate_params};

/// Step methods available on the direct main-agent path in addition to the
/// narrower operator read/act lists. They are only reachable through the Anvi
/// bound broker (the operator extension allow-list stays unchanged).
const DIRECT_EXTRA_METHODS: &[&str] = &["dblclick", "back", "forward", "reload"];

fn preflight_direct_step(owned_tab_id: &str, step: &Step) -> Result<(), String> {
    if step.tab_id != owned_tab_id {
        return Err(format!(
            "步骤 tabId {} 不属于本任务的专属标签 {owned_tab_id}",
            step.tab_id
        ));
    }
    if !plan::params_are_unprivileged(&step.params) {
        return Err("步骤参数包含不允许自行授权的字段".to_string());
    }
    if !plan::READ_METHODS.contains(&step.method.as_str())
        && !plan::ACT_METHODS.contains(&step.method.as_str())
        && !DIRECT_EXTRA_METHODS.contains(&step.method.as_str())
    {
        return Err(format!("方法 {} 不在允许清单内", step.method));
    }
    Ok(())
}

use super::store::WorkspaceBrowserSessionStore;

/// Number of snapshot refs requested for a collaborative observation.
pub const SNAPSHOT_REF_LIMIT: usize = 40;
/// Bounded attempts for one saved-credential fill step (re-observing and
/// re-validating the same document/fields between attempts).
pub const MAX_SAVED_FILL_ATTEMPTS: u32 = 2;
/// Raw visible text fetched from the page runtime (final model bound is tighter).
pub(crate) const MAX_PAGE_TEXT_FETCH_CHARS: usize = 16_000;
/// Raw HTML fetched from the page runtime (final model bound is tighter).
pub(crate) const MAX_PAGE_HTML_FETCH_CHARS: usize = 12_000;
/// Bounded wait for back/forward/reload navigation to start after runtime hint.
const HISTORY_NAVIGATION_START_WAIT: Duration = Duration::from_millis(1_200);

/// The broker's per-session live target plus the last page guard.
#[derive(Clone, Debug)]
struct LivePage {
    target: BrowserTarget,
    guard: Option<observation::PageGuard>,
    generation: u64,
}

/// Pure result of mapping a public [`BrowserAct`] onto a bridge step.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PublicActPlan {
    /// Dispatch this bridge method/params (host adds `tabId` + `__guard`).
    Step {
        /// Bridge method name from the bound allow-list.
        method: String,
        /// Bridge params without the host-injected target/guard keys.
        params: Value,
    },
    /// The action is already satisfied by the current page state (a toggle
    /// whose checkbox already has the requested state); no dispatch needed.
    NoOp,
}

fn bound_code(raw: &str) -> String {
    let code: String = raw
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'))
        .take(40)
        .collect();
    if code.is_empty() {
        String::from("host_error")
    } else {
        code
    }
}

/// Maps a bridge failure code to a bounded broker error without page text.
pub(crate) fn classify_bridge_failure_code(code: &str) -> BrokerError {
    match code {
        "target_lost" | "browser_closed" => BrokerError::TabClosed,
        "navigation_in_progress" => {
            BrokerError::unavailable("navigation in progress; page is not ready yet")
        }
        "confirmation_required" => {
            BrokerError::failed("browser policy requires explicit confirmation for this action")
        }
        "policy_denied" => BrokerError::failed("browser URL policy denied the navigation"),
        "invalid_url" => BrokerError::failed("browser URL is invalid"),
        "timeout" => BrokerError::failed("browser action timed out"),
        other => BrokerError::failed(format!(
            "browser bridge action failed ({})",
            bound_code(other)
        )),
    }
}

/// True for an exact canonical `http`/`https` origin (`scheme://host[:port]`,
/// no path/query/fragment/userinfo).
pub(crate) fn exact_origin(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    let (canonical, display) = observation::credential_site(trimmed)?;
    if canonical != trimmed {
        return None;
    }
    Some((canonical, display))
}

/// Whether the observed input ref is a credential-shaped field (password,
/// account/email/username/phone or OTP/code). Used by the public fill guard so
/// generic fills can never type a credential.
fn is_credential_input_ref(entry: &observation::RefEntry) -> bool {
    let kind = entry.kind.trim().to_ascii_lowercase();
    if matches!(kind.as_str(), "password" | "email" | "tel" | "otp" | "code") {
        return true;
    }
    observation::is_login_input_ref(entry)
}

/// Maps visible host snapshot refs to bounded, value-free structured refs.
fn observation_refs(
    observation: &Observation,
) -> Vec<anvil_browser_session::BrowserObservationRef> {
    observation
        .refs
        .iter()
        .filter(|entry| entry.visible)
        .take(SNAPSHOT_REF_LIMIT)
        .filter_map(|entry| {
            let id = observation::sanitize_page_text(entry.id.trim(), 24);
            if id.is_empty() {
                return None;
            }
            let tag = entry.tag.trim().to_ascii_lowercase();
            let role = entry.role.trim().to_ascii_lowercase();
            let kind = entry.kind.trim().to_ascii_lowercase();
            let checkable = (tag == "input" && matches!(kind.as_str(), "checkbox" | "radio"))
                || matches!(role.as_str(), "checkbox" | "radio" | "switch");
            let option = tag == "option" || role == "option";
            Some(anvil_browser_session::BrowserObservationRef {
                ref_id: id,
                tag: observation::sanitize_page_text(&entry.tag, 20),
                role: observation::sanitize_page_text(&entry.role, 30),
                name: observation::sanitize_page_text(
                    if entry.name.trim().is_empty() {
                        entry.text.trim()
                    } else {
                        entry.name.trim()
                    },
                    80,
                ),
                kind: observation::sanitize_page_text(&entry.kind, 24),
                visible: true,
                disabled: entry.disabled,
                checked: checkable.then_some(entry.checked),
                selected: option.then_some(entry.selected),
            })
        })
        .collect()
}

/// Converts the host `Observation` into the bounded protocol observation.
///
/// Only interactive names/roles/disabled state are included; input values,
/// selected option text and raw page bodies never travel through this type.
pub(crate) fn observation_to_browser_observation(observation: &Observation) -> BrowserObservation {
    let mut converted = BrowserObservation {
        url: anvil_browser_session::bound_text(&observation.url, 512),
        title: anvil_browser_session::bound_text(&observation.title, 160),
        text_summary: anvil_browser_session::bound_text(&observation.text_summary, 400),
        refs_summary: collab::refs_summary(observation)
            .map(|summary| anvil_browser_session::bound_text(&summary, 512)),
        refs: observation_refs(observation),
        auth_state: collab::page_auth_state(observation),
        document_id: (!observation.document_id.is_empty())
            .then(|| anvil_browser_session::bound_text(&observation.document_id, 64)),
        snapshot_id: (!observation.snapshot_id.is_empty())
            .then(|| anvil_browser_session::bound_text(&observation.snapshot_id, 64)),
        untrusted: true,
    };
    converted.sanitize();
    converted
}

/// Maps a public [`BrowserAct`] to a bridge step grounded on `observation`.
///
/// The public act is validated first (credential-like refs/values and
/// secret-like URLs are rejected). `Fill` is for non-secret input only;
/// credential fields are filled exclusively by
/// [`BrowserBroker::inject_credential_fill`].
fn act_target_params(target: &ActTarget) -> Value {
    match target {
        ActTarget::Ref { r#ref } => json!({ "ref": r#ref }),
        ActTarget::Selector { selector } => json!({ "selector": selector }),
        ActTarget::Text { text } => json!({ "text": text }),
        ActTarget::Point { x, y } => json!({ "x": x, "y": y }),
    }
}

fn validate_fill_target_observation<'a>(
    target: &ActTarget,
    observation: &'a Observation,
) -> Result<Option<&'a observation::RefEntry>, BrokerError> {
    let ActTarget::Ref { r#ref } = target else {
        return Ok(None);
    };
    let Some(entry) = observation
        .refs
        .iter()
        .find(|entry| entry.id == *r#ref && entry.visible)
    else {
        return Err(BrokerError::failed(
            "fill target ref is not in the current observation",
        ));
    };
    if is_credential_input_ref(entry) {
        return Err(BrokerError::InvalidAct(String::from(
            "credential fields must be filled by the host credential broker",
        )));
    }
    Ok(Some(entry))
}

pub(crate) fn plan_public_act(
    act: &BrowserAct,
    observation: &Observation,
) -> Result<PublicActPlan, BrokerError> {
    act.validate_public()?;
    let plan = match act {
        BrowserAct::Click { r#ref } => PublicActPlan::Step {
            method: "click".into(),
            params: json!({ "ref": r#ref }),
        },
        BrowserAct::ClickTarget { target } => PublicActPlan::Step {
            method: "click".into(),
            params: act_target_params(target),
        },
        BrowserAct::FillTarget { target, value } => {
            validate_fill_target_observation(target, observation)?;
            match value {
                FillValue::Text { value } => PublicActPlan::Step {
                    method: "fill".into(),
                    params: {
                        let mut params = act_target_params(target);
                        params["value"] = json!(value);
                        params
                    },
                },
                FillValue::Select { option } => PublicActPlan::Step {
                    method: "fill".into(),
                    params: {
                        let mut params = act_target_params(target);
                        params["value"] = json!(option);
                        params
                    },
                },
                FillValue::Toggle { checked } => match target {
                    ActTarget::Ref { r#ref } => {
                        let Some(entry) = observation
                            .refs
                            .iter()
                            .find(|entry| entry.id == *r#ref && entry.visible)
                        else {
                            return Err(BrokerError::failed(
                                "fill target ref is not in the current observation",
                            ));
                        };
                        if entry.checked == *checked {
                            PublicActPlan::NoOp
                        } else {
                            PublicActPlan::Step {
                                method: "click".into(),
                                params: json!({ "ref": r#ref }),
                            }
                        }
                    }
                    _ => {
                        return Err(BrokerError::InvalidAct(String::from(
                            "toggle fill requires a snapshot ref",
                        )));
                    }
                },
            }
        }
        BrowserAct::Hover { target } => PublicActPlan::Step {
            method: "hover".into(),
            params: act_target_params(target),
        },
        BrowserAct::DblClick { target } => PublicActPlan::Step {
            method: "dblclick".into(),
            params: act_target_params(target),
        },
        BrowserAct::Back => PublicActPlan::Step {
            method: "back".into(),
            params: json!({}),
        },
        BrowserAct::Forward => PublicActPlan::Step {
            method: "forward".into(),
            params: json!({}),
        },
        BrowserAct::Reload => PublicActPlan::Step {
            method: "reload".into(),
            params: json!({}),
        },
        BrowserAct::Fill { r#ref, value } => {
            let Some(entry) = observation
                .refs
                .iter()
                .find(|entry| entry.id == *r#ref && entry.visible)
            else {
                return Err(BrokerError::failed(
                    "fill target ref is not in the current observation",
                ));
            };
            // Public fill is for non-secret form input only. Credential-shaped
            // inputs (password, identity/account, OTP fields) are filled exclusively
            // through the host credential broker path.
            if is_credential_input_ref(entry) {
                return Err(BrokerError::InvalidAct(String::from(
                    "credential fields must be filled by the host credential broker",
                )));
            }
            match value {
                FillValue::Text { value } => PublicActPlan::Step {
                    method: "fill".into(),
                    params: json!({ "ref": r#ref, "value": value }),
                },
                FillValue::Select { option } => PublicActPlan::Step {
                    method: "fill".into(),
                    params: json!({ "ref": r#ref, "value": option }),
                },
                FillValue::Toggle { checked } => {
                    if entry.checked == *checked {
                        PublicActPlan::NoOp
                    } else {
                        PublicActPlan::Step {
                            method: "click".into(),
                            params: json!({ "ref": r#ref }),
                        }
                    }
                }
            }
        }
        BrowserAct::Press { key } => PublicActPlan::Step {
            method: "press".into(),
            params: json!({ "key": key }),
        },
        BrowserAct::Scroll { direction, amount } => {
            let amount = amount.unwrap_or(600).clamp(1, 10_000_000) as i64;
            match direction {
                ScrollDirection::Up => PublicActPlan::Step {
                    method: "scroll".into(),
                    params: json!({ "dy": -amount }),
                },
                ScrollDirection::Down => PublicActPlan::Step {
                    method: "scroll".into(),
                    params: json!({ "dy": amount }),
                },
                // The bound page runtime `scroll` method only scrolls
                // vertically; horizontal scroll is a fixed, numeric-only
                // read-only evaluate expression (no caller text).
                ScrollDirection::Left => PublicActPlan::Step {
                    method: "evaluate".into(),
                    params: json!({
                        "expression": format!("window.scrollBy({}, 0)", -amount),
                        "readOnly": true,
                    }),
                },
                ScrollDirection::Right => PublicActPlan::Step {
                    method: "evaluate".into(),
                    params: json!({
                        "expression": format!("window.scrollBy({amount}, 0)"),
                        "readOnly": true,
                    }),
                },
            }
        }
        BrowserAct::Navigate { url } => PublicActPlan::Step {
            method: "navigate".into(),
            params: json!({ "url": url }),
        },
        BrowserAct::WaitFor {
            condition,
            timeout_ms,
        } => PublicActPlan::Step {
            method: "waitFor".into(),
            params: json!({
                "text": condition,
                "state": "visible",
                "timeoutMs": timeout_ms.unwrap_or(10_000).clamp(1, 60_000),
            }),
        },
        BrowserAct::WaitForTarget {
            selector,
            text,
            url,
            timeout_ms,
        } => {
            let mut params = serde_json::Map::new();
            if let Some(selector) = selector {
                params.insert("selector".into(), json!(selector));
            }
            if let Some(text) = text {
                params.insert("text".into(), json!(text));
            }
            if let Some(url) = url {
                params.insert("url".into(), json!(url));
            }
            params.insert("state".into(), json!("visible"));
            params.insert(
                "timeoutMs".into(),
                json!(timeout_ms.unwrap_or(10_000).clamp(1, 60_000)),
            );
            PublicActPlan::Step {
                method: "waitFor".into(),
                params: Value::Object(params),
            }
        }
    };
    Ok(plan)
}

/// Maps a saved-credential mapping rejection to the value-free outcome. Only a
/// deterministic exact-origin mismatch becomes `Rejected`; page login-error
/// prose is never keyword-classified here (the model/supervisor reports
/// `auth_required` reason `credentials_rejected` instead). Every other
/// structural mismatch reports `Unavailable { state: Available }` so the
/// supervisor decides instead of re-prompting the user for stored credentials.
pub(crate) fn fill_outcome_from_rejection(
    rejection: SavedCredentialRejection,
    observation: &Observation,
) -> FillOutcome {
    match rejection {
        SavedCredentialRejection::OriginMismatch => FillOutcome::Rejected,
        SavedCredentialRejection::CaptchaPresent
        | SavedCredentialRejection::VerificationPresent => FillOutcome::VerificationRequired {
            fields: collab::verification_fields_meta(observation),
        },
        SavedCredentialRejection::NotLoginPage
        | SavedCredentialRejection::SensitivePage
        | SavedCredentialRejection::UnknownSavedField
        | SavedCredentialRejection::MissingRequiredField
        | SavedCredentialRejection::UnmappedField
        | SavedCredentialRejection::AmbiguousIdentity
        | SavedCredentialRejection::EmptyPlan => FillOutcome::Unavailable {
            state: CredentialState::Available,
        },
    }
}

fn snapshot_limits() -> crate::superbot::browser::Limits {
    crate::superbot::browser::Limits {
        max_refs: SNAPSHOT_REF_LIMIT,
        ..Default::default()
    }
}

/// Tauri/WebView implementation of [`BrowserBroker`].
pub struct TauriBrowserBroker {
    app: AppHandle,
    browser: std::sync::Arc<Browser>,
    data_dir: PathBuf,
    catalog_database: Option<PathBuf>,
    store: WorkspaceBrowserSessionStore,
    live: HashMap<BrowserSessionId, LivePage>,
    open_calls: u64,
    fresh_tabs: u64,
}

impl std::fmt::Debug for TauriBrowserBroker {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TauriBrowserBroker")
            .field("live", &self.live.len())
            .field("open_calls", &self.open_calls)
            .field("fresh_tabs", &self.fresh_tabs)
            .finish()
    }
}

impl TauriBrowserBroker {
    /// Creates the broker over the host `Browser` runtime.
    pub fn new(
        app: AppHandle,
        browser: std::sync::Arc<Browser>,
        data_dir: impl Into<PathBuf>,
        catalog_database: Option<PathBuf>,
    ) -> Self {
        let data_dir = data_dir.into();
        let store =
            WorkspaceBrowserSessionStore::new(data_dir.clone(), super::DEFAULT_WORKSPACE_ID);
        Self {
            app,
            browser,
            data_dir,
            catalog_database,
            store,
            live: HashMap::new(),
            open_calls: 0,
            fresh_tabs: 0,
        }
    }

    /// Number of `open` calls received (test/diagnostic counter).
    pub fn open_calls(&self) -> u64 {
        self.open_calls
    }

    /// Number of fresh dedicated tabs created (test/diagnostic counter).
    pub fn fresh_tabs(&self) -> u64 {
        self.fresh_tabs
    }

    /// Whether a live target handle is currently attached for `session`.
    pub fn has_live_target(&self, session: &BrowserSessionId) -> bool {
        self.live.contains_key(session)
    }

    fn emit_show(&self, url: &str, tab_id: &str) {
        let _ = tauri::Emitter::emit(
            &self.app,
            SHOW_EVENT,
            json!({
                "url": url,
                "tabId": tab_id,
                "profile": BrowserProfile::Isolated.as_str(),
            }),
        );
    }

    fn persisted_record(
        &mut self,
        session: &BrowserSessionId,
    ) -> Option<anvil_browser_session::BrowserSessionRecord> {
        self.store.load(session).ok().flatten()
    }

    fn attach_binding(
        &mut self,
        session: &BrowserSessionId,
        binding: &BrowserTabBinding,
        generation: u64,
    ) -> Result<(), BrokerError> {
        let (target, live_url) = self
            .browser
            .rebind_dedicated_tab(&self.app, &binding.tab_id)
            .map_err(|_| BrokerError::TabClosed)?;
        self.emit_show(&live_url, &target.tab_id);
        let deadline = Instant::now() + PANEL_ATTACH_WAIT;
        if !wait_for_attached_view(deadline, || self.browser.target_is_open(&target)) {
            return Err(BrokerError::unavailable("browser panel is not open"));
        }
        self.live.insert(
            session.clone(),
            LivePage {
                target,
                guard: None,
                generation,
            },
        );
        Ok(())
    }

    fn create_fresh_tab(
        &mut self,
        session: &BrowserSessionId,
        previous_generation: Option<u64>,
    ) -> Result<BrowserTabBinding, BrokerError> {
        let blank = dedicated_blank_page_url(&self.data_dir)
            .map_err(|_| BrokerError::unavailable("session blank page is unavailable"))?;
        let target = self
            .browser
            .new_dedicated_tab(&self.app, Some(blank.clone()), BrowserProfile::Isolated)
            .map_err(|_| BrokerError::unavailable("dedicated session tab could not be created"))?;
        self.emit_show(&blank, &target.tab_id);
        let deadline = Instant::now() + PANEL_ATTACH_WAIT;
        if !wait_for_attached_view(deadline, || self.browser.target_is_open(&target)) {
            let _ = self.browser.close_tab(&self.app, &target.tab_id);
            return Err(BrokerError::unavailable(
                "browser panel did not open the session tab in time",
            ));
        }
        let generation = previous_generation.unwrap_or(0).saturating_add(1);
        let binding = BrowserTabBinding {
            tab_id: target.tab_id.clone(),
            profile: BrowserProfile::Isolated.as_str().into(),
            generation: Some(generation),
        };
        self.live.insert(
            session.clone(),
            LivePage {
                target,
                guard: None,
                generation,
            },
        );
        self.fresh_tabs = self.fresh_tabs.saturating_add(1);
        Ok(binding)
    }

    /// Makes sure the session has a live owned target: re-attaches the exact
    /// bound tab (live target, or persisted binding after restart) and never
    /// falls back to `active_tab`. `TabClosed` when a bound owned tab is gone,
    /// `NotFound` when the session was never bound.
    fn ensure_live(&mut self, session: &BrowserSessionId) -> Result<(), BrokerError> {
        if let Some(existing) = self.live.get(session).cloned() {
            if self.browser.check_target_binding(&existing.target).is_ok()
                && self.browser.target_is_open(&existing.target)
            {
                return Ok(());
            }
            // The exact owned tab may still exist (the user switched to
            // another tab or the pane was re-placed): re-select only that
            // exact owned tab id and attach it again.
            match self
                .browser
                .rebind_dedicated_tab(&self.app, &existing.target.tab_id)
            {
                Ok((target, url)) => {
                    self.emit_show(&url, &target.tab_id);
                    let deadline = Instant::now() + PANEL_ATTACH_WAIT;
                    if !wait_for_attached_view(deadline, || self.browser.target_is_open(&target)) {
                        self.live.remove(session);
                        return Err(BrokerError::unavailable("browser panel is not open"));
                    }
                    if let Some(page) = self.live.get_mut(session) {
                        page.target = target;
                    }
                    return Ok(());
                }
                Err(_) => {
                    self.live.remove(session);
                    return Err(BrokerError::TabClosed);
                }
            }
        }
        if let Some(record) = self.persisted_record(session)
            && record.state == anvil_browser_session::SessionState::Active
            && let Some(binding) = record.tab
        {
            let generation = binding.generation.unwrap_or(1);
            return self.attach_binding(session, &binding, generation);
        }
        Err(BrokerError::NotFound)
    }

    fn live_target(&self, session: &BrowserSessionId) -> Result<BrowserTarget, BrokerError> {
        self.live
            .get(session)
            .map(|page| page.target.clone())
            .ok_or(BrokerError::NotFound)
    }

    /// Visibility + ownership gate before any page action or credential fill:
    /// the bound tab must still be the owned isolated active target, placed in
    /// the pane, and the main window visible/not minimized. Anything else fails
    /// closed with a bounded `Unavailable` error (page kept, no action run).
    fn require_ready(&mut self, session: &BrowserSessionId) -> Result<(), BrokerError> {
        self.ensure_live(session)?;
        let target = self.live_target(session)?;
        let payload = self.browser.tabs_payload();
        if let Err(state) = tab_gate(&payload, &target.tab_id, &target.tab_id) {
            return Err(match state {
                TabState::Ready => BrokerError::failed("session tab state changed"),
                TabState::Lost(_) => {
                    BrokerError::failed("session tab is no longer the owned active isolated tab")
                }
                TabState::Hidden(_) => BrokerError::unavailable("browser panel is not visible"),
            });
        }
        if self.browser.check_target_binding(&target).is_err() {
            return Err(BrokerError::failed("session tab binding changed"));
        }
        if !self.browser.target_is_open(&target) {
            return Err(BrokerError::unavailable("browser panel is not open"));
        }
        let app = self.app.clone();
        let measured =
            crate::main_thread::run_on_main(&self.app, Duration::from_millis(500), move || {
                use tauri::Manager;
                let window = app.get_window("main");
                (
                    window.as_ref().and_then(|window| window.is_visible().ok()),
                    window
                        .as_ref()
                        .and_then(|window| window.is_minimized().ok()),
                )
            });
        let Some((visible, minimized)) = measured else {
            return Err(BrokerError::unavailable(
                "main window state is unavailable; browser actions paused",
            ));
        };
        let visible = visible
            .ok_or_else(|| BrokerError::unavailable("main window visibility is unavailable"))?;
        let minimized = minimized
            .ok_or_else(|| BrokerError::unavailable("main window state is unavailable"))?;
        if let Some(reason) = visibility_block(&Ok(visible), &Ok(minimized)) {
            return Err(BrokerError::unavailable(reason));
        }
        Ok(())
    }

    fn dispatch(
        &self,
        target: &BrowserTarget,
        method: &str,
        params: Value,
    ) -> Result<Value, BrokerError> {
        let body = json!({ "method": method, "params": params }).to_string();
        let raw = crate::bridge::dispatch_for_target(&self.app, &self.browser, &body, target);
        let reply: Value = serde_json::from_str(&raw)
            .map_err(|_| BrokerError::failed("browser bridge reply could not be parsed"))?;
        if reply.get("ok").and_then(Value::as_bool) == Some(true) {
            return Ok(reply);
        }
        let code = reply
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("host_error");
        Err(classify_bridge_failure_code(code))
    }

    fn current_target_url(&self, target: &BrowserTarget) -> String {
        self.browser
            .target_post_state(target)
            .and_then(|state| state.get("url").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_default()
    }

    /// Bounded wait after an action that may have started a navigation (same
    /// bounds as the existing dedicated host adapter).
    fn wait_after_action(&self, target: &BrowserTarget, method: &str) -> Result<(), BrokerError> {
        let tab_id = target.tab_id.clone();
        if method == "navigate" {
            if self
                .browser
                .wait_for_pending_navigation(&tab_id, NAVIGATION_COMMIT_WAIT)
            {
                return Ok(());
            }
            return Err(BrokerError::unavailable(
                "navigation did not commit in time",
            ));
        }
        if matches!(
            method,
            "click" | "fill" | "press" | "hover" | "dblclick" | "back" | "forward" | "reload"
        ) {
            let start_wait = if matches!(method, "back" | "forward" | "reload") {
                HISTORY_NAVIGATION_START_WAIT
            } else {
                ACTION_NAVIGATION_START_WAIT
            };
            let deadline = Instant::now() + start_wait;
            loop {
                if self.browser.navigation_is_pending(&tab_id) {
                    if self
                        .browser
                        .wait_for_pending_navigation(&tab_id, NAVIGATION_COMMIT_WAIT)
                    {
                        return Ok(());
                    }
                    return Err(BrokerError::unavailable(
                        "navigation did not commit in time",
                    ));
                }
                if Instant::now() >= deadline {
                    return Ok(());
                }
                std::thread::sleep(PANEL_ATTACH_POLL);
            }
        }
        Ok(())
    }

    fn navigate_live(&mut self, session: &BrowserSessionId, url: &str) -> Result<(), BrokerError> {
        let target = self.live_target(session)?;
        let params = json!({ "url": url, "tabId": target.tab_id });
        self.dispatch(&target, "navigate", params)?;
        self.wait_after_action(&target, "navigate")?;
        if let Some(page) = self.live.get_mut(session) {
            page.guard = None;
        }
        Ok(())
    }

    /// Fresh snapshot of the live session page; refreshes the host page guard.
    fn observe_live(
        &mut self,
        session: &BrowserSessionId,
    ) -> Result<(Observation, BrowserObservation), BrokerError> {
        self.ensure_live(session)?;
        let target = self.live_target(session)?;
        if self.browser.navigation_is_pending(&target.tab_id)
            && !self
                .browser
                .wait_for_pending_navigation(&target.tab_id, PENDING_NAVIGATION_GRACE)
        {
            return Err(BrokerError::unavailable(
                "navigation in progress; the page has not committed yet",
            ));
        }
        let params = json!({ "limit": SNAPSHOT_REF_LIMIT, "tabId": target.tab_id });
        let reply = self.dispatch(&target, "snapshot", params)?;
        let observation = Observation::from_reply(&reply, &snapshot_limits());
        let guard = observation.page_guard();
        if let Some(page) = self.live.get_mut(session) {
            page.guard = guard;
        }
        let browser_observation = observation_to_browser_observation(&observation);
        Ok((observation, browser_observation))
    }

    /// Saved-credential injection through fresh observations and guarded fill
    /// bridge steps. Values never leave host memory; only field keys/status
    /// are returned.
    fn inject_saved_login(
        &mut self,
        session: &BrowserSessionId,
        request: &CredentialFillRequest,
    ) -> Result<FillOutcome, BrokerError> {
        self.require_ready(session)?;
        let Some((origin, _display)) = exact_origin(&request.origin) else {
            return Ok(FillOutcome::Unavailable {
                state: CredentialState::Available,
            });
        };
        let Some(saved) =
            SavedCredential::load_for_origin(self.catalog_database.as_deref(), &origin)
        else {
            // The policy reported a credential state but the encrypted payload
            // is not usable. Never re-prompt: let the supervisor decide.
            return Ok(FillOutcome::Unavailable {
                state: CredentialState::Available,
            });
        };
        let (observation, _) = self.observe_live(session)?;
        if observation.has_captcha || observation.has_verification_field() {
            return Ok(FillOutcome::VerificationRequired {
                fields: collab::verification_fields_meta(&observation),
            });
        }
        if !observation.has_password {
            return Ok(FillOutcome::Unavailable {
                state: CredentialState::Available,
            });
        }
        let planned = match saved.fill_refs_for_observation(&observation) {
            Ok(planned) => planned,
            Err(rejection) => {
                return Ok(fill_outcome_from_rejection(rejection, &observation));
            }
        };
        let base_document = observation.document_id.clone();
        if base_document.is_empty() || observation.page_guard().is_none() {
            return Ok(FillOutcome::Unavailable {
                state: CredentialState::Available,
            });
        }
        for planned_fill in &planned {
            let mut attempt = 1u32;
            loop {
                if attempt > MAX_SAVED_FILL_ATTEMPTS {
                    return Ok(FillOutcome::Unavailable {
                        state: CredentialState::Available,
                    });
                }
                let (fresh, _) = self.observe_live(session)?;
                if fresh.document_id != base_document || fresh.page_guard().is_none() {
                    return Ok(FillOutcome::Unavailable {
                        state: CredentialState::Available,
                    });
                }
                if fresh.has_captcha || fresh.has_verification_field() {
                    return Ok(FillOutcome::VerificationRequired {
                        fields: collab::verification_fields_meta(&fresh),
                    });
                }
                let fresh_fills = match saved.fill_refs_for_observation(&fresh) {
                    Ok(fills) => fills,
                    Err(rejection) => {
                        return Ok(fill_outcome_from_rejection(rejection, &fresh));
                    }
                };
                let Some(fresh_fill) = fresh_fills
                    .iter()
                    .find(|candidate| candidate.key == planned_fill.key)
                else {
                    return Ok(FillOutcome::Unavailable {
                        state: CredentialState::Available,
                    });
                };
                let target = self.live_target(session)?;
                let step = Step {
                    method: "fill".into(),
                    params: json!({ "ref": fresh_fill.ref_id, "value": fresh_fill.value }),
                    tab_id: target.tab_id.clone(),
                };
                if preflight_direct_step(&target.tab_id, &step).is_err() {
                    return Ok(FillOutcome::Unavailable {
                        state: CredentialState::Available,
                    });
                }
                let guard = self.live.get(session).and_then(|page| page.guard.clone());
                let dispatch_params = step_params_for_target(&step, &target, guard.as_ref());
                match self.dispatch(&target, "fill", dispatch_params) {
                    Ok(_) => break,
                    Err(error @ BrokerError::TabClosed) => return Err(error),
                    Err(_) if attempt < MAX_SAVED_FILL_ATTEMPTS => {
                        attempt = attempt.saturating_add(1);
                    }
                    Err(_) => {
                        return Ok(FillOutcome::Unavailable {
                            state: CredentialState::Available,
                        });
                    }
                }
            }
        }
        let (after, _) = self.observe_live(session)?;
        if after.has_captcha || after.has_verification_field() {
            return Ok(FillOutcome::VerificationRequired {
                fields: collab::verification_fields_meta(&after),
            });
        }
        Ok(FillOutcome::Filled {
            fields: planned.iter().map(|fill| fill.key.clone()).collect(),
        })
    }

    fn read_page_content(
        &mut self,
        session: &BrowserSessionId,
        method: &str,
        selector: Option<&str>,
        limit: usize,
    ) -> Result<PageContent, BrokerError> {
        self.require_ready(session)?;
        let target = self.live_target(session)?;
        let mut params = serde_json::Map::new();
        params.insert("tabId".into(), json!(target.tab_id));
        if let Some(selector) = selector {
            let trimmed = selector.trim();
            if trimmed.is_empty()
                || trimmed.chars().count() > 512
                || trimmed.chars().any(char::is_control)
            {
                return Err(BrokerError::InvalidAct(String::from(
                    "selector must be 1..=512 characters without control characters",
                )));
            }
            params.insert("selector".into(), json!(trimmed));
        }
        let reply = self.dispatch(&target, method, Value::Object(params))?;
        let raw = reply
            .get("value")
            .and_then(Value::as_str)
            .ok_or_else(|| BrokerError::failed("page content reply was not text"))?;
        let truncated = raw.chars().count() > limit;
        let content: String = raw.chars().take(limit).collect();
        Ok(PageContent {
            content,
            truncated,
            selector: selector.map(|value| value.trim().to_string()),
        })
    }

    fn direct_outcome_from_rejection(
        rejection: SavedCredentialRejection,
        observation: &Observation,
    ) -> DirectAutoLoginOutcome {
        match rejection {
            SavedCredentialRejection::OriginMismatch => DirectAutoLoginOutcome::Rejected,
            SavedCredentialRejection::CaptchaPresent
            | SavedCredentialRejection::VerificationPresent => {
                DirectAutoLoginOutcome::VerificationRequired {
                    fields: collab::verification_fields_meta(observation),
                }
            }
            SavedCredentialRejection::NotLoginPage
            | SavedCredentialRejection::SensitivePage
            | SavedCredentialRejection::UnknownSavedField
            | SavedCredentialRejection::MissingRequiredField
            | SavedCredentialRejection::UnmappedField
            | SavedCredentialRejection::AmbiguousIdentity
            | SavedCredentialRejection::EmptyPlan => DirectAutoLoginOutcome::Unavailable,
        }
    }

    /// Host-only saved-login auto-fill for the direct main-agent path. Never
    /// returns credential values; only value-free field keys/metadata.
    fn direct_auto_login_inner(
        &mut self,
        session: &BrowserSessionId,
    ) -> Result<DirectAutoLoginOutcome, BrokerError> {
        self.require_ready(session)?;
        let (observation, _) = self.observe_live(session)?;
        if observation.has_captcha || observation.has_verification_field() {
            return Ok(DirectAutoLoginOutcome::VerificationRequired {
                fields: collab::verification_fields_meta(&observation),
            });
        }
        if !observation.has_password {
            return Ok(DirectAutoLoginOutcome::NotLogin);
        }
        let Some((origin, display_site)) =
            crate::superbot::browser::observation::credential_site(&observation.url)
        else {
            return Ok(DirectAutoLoginOutcome::NotLogin);
        };
        let Some(saved) =
            SavedCredential::load_for_origin(self.catalog_database.as_deref(), &origin)
        else {
            return Ok(DirectAutoLoginOutcome::Missing {
                page: DirectLoginPage {
                    origin,
                    display_site,
                    fields: collab::credential_fields_meta(&observation),
                },
            });
        };
        let planned = match saved.fill_refs_for_observation(&observation) {
            Ok(planned) => planned,
            Err(rejection) => {
                return Ok(Self::direct_outcome_from_rejection(rejection, &observation));
            }
        };
        let base_document = observation.document_id.clone();
        if base_document.is_empty() || observation.page_guard().is_none() {
            return Ok(DirectAutoLoginOutcome::Unavailable);
        }
        for planned_fill in &planned {
            let mut attempt = 1u32;
            loop {
                if attempt > MAX_SAVED_FILL_ATTEMPTS {
                    return Ok(DirectAutoLoginOutcome::Unavailable);
                }
                let (fresh, _) = self.observe_live(session)?;
                if fresh.document_id != base_document || fresh.page_guard().is_none() {
                    return Ok(DirectAutoLoginOutcome::Unavailable);
                }
                if fresh.has_captcha || fresh.has_verification_field() {
                    return Ok(DirectAutoLoginOutcome::VerificationRequired {
                        fields: collab::verification_fields_meta(&fresh),
                    });
                }
                let fresh_fills = match saved.fill_refs_for_observation(&fresh) {
                    Ok(fills) => fills,
                    Err(rejection) => {
                        return Ok(Self::direct_outcome_from_rejection(rejection, &fresh));
                    }
                };
                let Some(fresh_fill) = fresh_fills
                    .iter()
                    .find(|candidate| candidate.key == planned_fill.key)
                else {
                    return Ok(DirectAutoLoginOutcome::Unavailable);
                };
                let target = self.live_target(session)?;
                let step = Step {
                    method: "fill".into(),
                    params: json!({ "ref": fresh_fill.ref_id, "value": fresh_fill.value }),
                    tab_id: target.tab_id.clone(),
                };
                if preflight_direct_step(&target.tab_id, &step).is_err() {
                    return Ok(DirectAutoLoginOutcome::Unavailable);
                }
                let guard = self.live.get(session).and_then(|page| page.guard.clone());
                let dispatch_params = step_params_for_target(&step, &target, guard.as_ref());
                match self.dispatch(&target, "fill", dispatch_params) {
                    Ok(_) => break,
                    Err(error @ BrokerError::TabClosed) => return Err(error),
                    Err(_) if attempt < MAX_SAVED_FILL_ATTEMPTS => {
                        attempt = attempt.saturating_add(1);
                    }
                    Err(_) => return Ok(DirectAutoLoginOutcome::Unavailable),
                }
            }
        }
        let (after, _) = self.observe_live(session)?;
        if after.has_captcha || after.has_verification_field() {
            return Ok(DirectAutoLoginOutcome::VerificationRequired {
                fields: collab::verification_fields_meta(&after),
            });
        }
        Ok(DirectAutoLoginOutcome::Filled {
            fields: planned.iter().map(|fill| fill.key.clone()).collect(),
        })
    }
}

impl BrowserBroker for TauriBrowserBroker {
    fn open(&mut self, session: &BrowserSessionId, url: &str) -> Result<OpenOutcome, BrokerError> {
        self.open_calls = self.open_calls.saturating_add(1);
        let trimmed = url.trim();
        // Validate structurally before touching any tab: the bridge validates
        // the URL policy on navigate/new-tab, this only rejects nonsense early.
        parse_url(trimmed).map_err(|_| BrokerError::failed("browser URL is invalid"))?;
        if self.ensure_live(session).is_err() {
            // No usable owned tab: create a fresh dedicated isolated tab.
            // (A persisted/live binding that could not be attached is gone;
            // this is the only path that creates a new binding.)
            let previous_generation = self
                .persisted_record(session)
                .and_then(|record| record.tab)
                .and_then(|binding| binding.generation);
            self.create_fresh_tab(session, previous_generation)?;
        }
        let target = self.live_target(session)?;
        let current = self.current_target_url(&target);
        if current != trimmed {
            self.navigate_live(session, trimmed)?;
        }
        let (_, observation) = self.observe_live(session)?;
        let page = self.live.get(session).ok_or(BrokerError::NotFound)?;
        let tab = BrowserTabBinding {
            tab_id: page.target.tab_id.clone(),
            profile: BrowserProfile::Isolated.as_str().into(),
            generation: Some(page.generation),
        };
        Ok(OpenOutcome { tab, observation })
    }

    fn observe(&mut self, session: &BrowserSessionId) -> Result<BrowserObservation, BrokerError> {
        let (_, observation) = self.observe_live(session)?;
        Ok(observation)
    }

    fn act(
        &mut self,
        session: &BrowserSessionId,
        act: BrowserAct,
    ) -> Result<BrowserObservation, BrokerError> {
        self.require_ready(session)?;
        let (observation, browser_observation) = self.observe_live(session)?;
        let plan = plan_public_act(&act, &observation)?;
        let PublicActPlan::Step { method, params } = plan else {
            return Ok(browser_observation);
        };
        let target = self.live_target(session)?;
        let step = Step {
            method: method.clone(),
            params,
            tab_id: target.tab_id.clone(),
        };
        preflight_direct_step(&target.tab_id, &step).map_err(|reason| {
            BrokerError::InvalidAct(anvil_browser_session::bound_text(&reason, 200))
        })?;
        validate_params(&step.method, &step.params).map_err(|reason| {
            BrokerError::InvalidAct(anvil_browser_session::bound_text(&reason, 200))
        })?;
        let guard = self.live.get(session).and_then(|page| page.guard.clone());
        let dispatch_params = step_params_for_target(&step, &target, guard.as_ref());
        self.dispatch(&target, &step.method, dispatch_params)?;
        self.wait_after_action(&target, &step.method)?;
        let (_, browser_observation) = self.observe_live(session)?;
        Ok(browser_observation)
    }

    fn inject_credential_fill(
        &mut self,
        session: &BrowserSessionId,
        request: CredentialFillRequest,
    ) -> Result<FillOutcome, BrokerError> {
        self.inject_saved_login(session, &request)
    }

    fn close(&mut self, session: &BrowserSessionId) -> Result<(), BrokerError> {
        if let Some(page) = self.live.remove(session) {
            return match self.browser.close_tab(&self.app, &page.target.tab_id) {
                Ok(_) => Ok(()),
                // Already gone counts as closed for the state machine.
                Err(_) => Err(BrokerError::TabClosed),
            };
        }
        Ok(())
    }

    fn page_text(
        &mut self,
        session: &BrowserSessionId,
        selector: Option<&str>,
    ) -> Result<PageContent, BrokerError> {
        self.read_page_content(session, "text", selector, MAX_PAGE_TEXT_FETCH_CHARS)
    }

    fn page_html(
        &mut self,
        session: &BrowserSessionId,
        selector: Option<&str>,
    ) -> Result<PageContent, BrokerError> {
        self.read_page_content(session, "html", selector, MAX_PAGE_HTML_FETCH_CHARS)
    }

    fn direct_auto_login(
        &mut self,
        session: &BrowserSessionId,
    ) -> Result<DirectAutoLoginOutcome, BrokerError> {
        self.direct_auto_login_inner(session)
    }

    fn status(&mut self, session: &BrowserSessionId) -> Result<Option<BrokerStatus>, BrokerError> {
        if let Some(page) = self.live.get(session) {
            let post_state = self.browser.target_post_state(&page.target);
            let url = post_state
                .as_ref()
                .and_then(|state| state.get("url").and_then(Value::as_str))
                .unwrap_or("")
                .to_string();
            let title = post_state
                .as_ref()
                .and_then(|state| state.get("title").and_then(Value::as_str))
                .unwrap_or("")
                .to_string();
            let attached = self.browser.target_is_open(&page.target);
            let tab = BrowserTabBinding {
                tab_id: page.target.tab_id.clone(),
                profile: BrowserProfile::Isolated.as_str().into(),
                generation: Some(page.generation),
            };
            return Ok(Some(BrokerStatus {
                attached,
                tab: Some(tab),
                url,
                title,
            }));
        }
        if let Some(record) = self.persisted_record(session)
            && let Some(tab) = record.tab
        {
            return Ok(Some(BrokerStatus {
                attached: false,
                tab: Some(tab),
                url: record.last_url,
                title: record.last_title,
            }));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::superbot::browser::observation::RefEntry;
    use anvil_browser_session::{CredentialFieldMeta, FillValue, PageAuthState, ScrollDirection};

    fn entry(
        id: &str,
        role: &str,
        name: &str,
        kind: &str,
        visible: bool,
        disabled: bool,
    ) -> RefEntry {
        RefEntry {
            id: id.to_string(),
            tag: "input".into(),
            role: role.to_string(),
            name: name.to_string(),
            text: "SELECTED-VALUE-SENTINEL".into(),
            kind: kind.to_string(),
            checked: false,
            selected: false,
            selected_text: "OPTION-VALUE-SENTINEL".into(),
            disabled,
            visible,
        }
    }

    fn page_observation() -> Observation {
        let mut observation = Observation {
            url: "https://example.test/signin?next=%2Fhome".into(),
            title: "Example Sign in".into(),
            focused: String::new(),
            text_summary: "Welcome to Example".into(),
            refs: vec![
                entry("@1", "textbox", "Email", "email", true, false),
                entry("@2", "textbox", "password", "password", true, false),
                entry("@3", "checkbox", "Remember me", "checkbox", true, false),
                entry("@4", "button", "Sign in", "submit", true, true),
                entry("@5", "button", "Hidden", "button", false, false),
                entry("@6", "textbox", "Search", "text", true, false),
            ],
            has_password: true,
            has_captcha: false,
            document_id: "doc-9".into(),
            snapshot_id: "42".into(),
        };
        observation.has_password = true;
        observation
    }

    #[test]
    fn observation_conversion_keeps_bounded_metadata_and_never_values() {
        let mut observation = page_observation();
        observation.text_summary = "sign in token={{SECRET_ftfyzka2}}".into();
        let converted = observation_to_browser_observation(&observation);
        assert_eq!(converted.url, "https://example.test/signin?next=%2Fhome");
        assert_eq!(converted.title, "Example Sign in");
        assert_eq!(converted.auth_state, PageAuthState::LoginDetected);
        assert_eq!(converted.document_id.as_deref(), Some("doc-9"));
        assert_eq!(converted.snapshot_id.as_deref(), Some("42"));
        assert!(converted.untrusted);
        let summary = converted.refs_summary.clone().expect("refs summary");
        assert!(summary.contains("@1 textbox \"Email\""), "{summary}");
        assert!(
            summary.contains("@4 button \"Sign in\" [disabled]"),
            "{summary}"
        );
        assert!(!summary.contains("@5"), "hidden ref leaked: {summary}");
        // Structured refs: visible controls only, value-free metadata + state.
        assert_eq!(converted.refs.len(), 5);
        assert_eq!(converted.refs[0].ref_id, "@1");
        assert_eq!(converted.refs[0].role, "textbox");
        assert_eq!(converted.refs[0].name, "Email");
        assert_eq!(converted.refs[0].kind, "email");
        assert!(converted.refs[0].visible);
        assert_eq!(converted.refs[2].checked, Some(false));
        assert_eq!(converted.refs[3].disabled, true);
        assert!(converted.refs.iter().all(|entry| entry.ref_id != "@5"));
        assert!(!summary.contains("SELECTED-VALUE-SENTINEL"), "{summary}");
        assert!(!summary.contains("OPTION-VALUE-SENTINEL"), "{summary}");
        let json = serde_json::to_string(&converted).unwrap();
        assert!(!json.contains("SUPERSECRET-FROM-PAGE"), "leaked: {json}");
        assert!(json.contains("[redacted]"), "{json}");
        // Captcha / verification fields switch the auth state structurally.
        observation.has_captcha = true;
        assert_eq!(
            observation_to_browser_observation(&observation).auth_state,
            PageAuthState::VerificationRequired
        );
        observation.has_captcha = false;
        observation.refs[1].kind = "otp".into();
        observation.refs[1].name = "验证码".into();
        observation.refs[1].text = "请输入验证码".into();
        assert_eq!(
            observation_to_browser_observation(&observation).auth_state,
            PageAuthState::VerificationRequired
        );
        observation.refs[1].kind = "password".into();
        observation.refs[1].name = "password".into();
        observation.has_password = false;
        let none = observation_to_browser_observation(&observation);
        assert_eq!(none.auth_state, PageAuthState::None);
        assert!(none.untrusted);
    }

    #[test]
    fn public_act_mapping_covers_safe_methods_and_rejects_secrets() {
        let observation = page_observation();
        let click = BrowserAct::Click { r#ref: "@4".into() };
        assert_eq!(
            plan_public_act(&click, &observation).unwrap(),
            PublicActPlan::Step {
                method: "click".into(),
                params: json!({ "ref": "@4" }),
            }
        );
        let fill = BrowserAct::Fill {
            r#ref: "@6".into(),
            value: FillValue::Text {
                value: "widgets".into(),
            },
        };
        assert_eq!(
            plan_public_act(&fill, &observation).unwrap(),
            PublicActPlan::Step {
                method: "fill".into(),
                params: json!({ "ref": "@6", "value": "widgets" }),
            }
        );
        let select = BrowserAct::Fill {
            r#ref: "@6".into(),
            value: FillValue::Select {
                option: "Option A".into(),
            },
        };
        assert_eq!(
            plan_public_act(&select, &observation).unwrap(),
            PublicActPlan::Step {
                method: "fill".into(),
                params: json!({ "ref": "@6", "value": "Option A" }),
            }
        );
        // Generic fills can never target credential-shaped fields: the
        // e-mail/account field and the password field both fail closed.
        let email_fill = BrowserAct::Fill {
            r#ref: "@1".into(),
            value: FillValue::Text {
                value: "qa-user@example.test".into(),
            },
        };
        assert!(matches!(
            plan_public_act(&email_fill, &observation),
            Err(BrokerError::InvalidAct(_))
        ));
        // Unknown / hidden target refs fail closed before any dispatch.
        let unknown_fill = BrowserAct::Fill {
            r#ref: "@99".into(),
            value: FillValue::Toggle { checked: true },
        };
        assert!(matches!(
            plan_public_act(&unknown_fill, &observation),
            Err(BrokerError::Failed(_))
        ));
        // Toggle already satisfied -> no-op; opposite state -> click.
        let same = BrowserAct::Fill {
            r#ref: "@3".into(),
            value: FillValue::Toggle { checked: false },
        };
        assert_eq!(
            plan_public_act(&same, &observation).unwrap(),
            PublicActPlan::NoOp
        );
        let flip = BrowserAct::Fill {
            r#ref: "@3".into(),
            value: FillValue::Toggle { checked: true },
        };
        assert_eq!(
            plan_public_act(&flip, &observation).unwrap(),
            PublicActPlan::Step {
                method: "click".into(),
                params: json!({ "ref": "@3" }),
            }
        );
        let hidden_toggle = BrowserAct::Fill {
            r#ref: "@5".into(),
            value: FillValue::Toggle { checked: true },
        };
        assert!(plan_public_act(&hidden_toggle, &observation).is_err());

        let press = BrowserAct::Press {
            key: "Enter".into(),
        };
        assert_eq!(
            plan_public_act(&press, &observation).unwrap(),
            PublicActPlan::Step {
                method: "press".into(),
                params: json!({ "key": "Enter" }),
            }
        );
        let scroll_down = BrowserAct::Scroll {
            direction: ScrollDirection::Down,
            amount: Some(900),
        };
        assert_eq!(
            plan_public_act(&scroll_down, &observation).unwrap(),
            PublicActPlan::Step {
                method: "scroll".into(),
                params: json!({ "dy": 900 }),
            }
        );
        let scroll_up = BrowserAct::Scroll {
            direction: ScrollDirection::Up,
            amount: None,
        };
        assert_eq!(
            plan_public_act(&scroll_up, &observation).unwrap(),
            PublicActPlan::Step {
                method: "scroll".into(),
                params: json!({ "dy": -600 }),
            }
        );
        let scroll_left = BrowserAct::Scroll {
            direction: ScrollDirection::Left,
            amount: Some(320),
        };
        assert_eq!(
            plan_public_act(&scroll_left, &observation).unwrap(),
            PublicActPlan::Step {
                method: "evaluate".into(),
                params: json!({ "expression": "window.scrollBy(-320, 0)", "readOnly": true }),
            }
        );
        let scroll_right = BrowserAct::Scroll {
            direction: ScrollDirection::Right,
            amount: Some(320),
        };
        assert_eq!(
            plan_public_act(&scroll_right, &observation).unwrap(),
            PublicActPlan::Step {
                method: "evaluate".into(),
                params: json!({ "expression": "window.scrollBy(320, 0)", "readOnly": true }),
            }
        );
        let navigate = BrowserAct::Navigate {
            url: "https://example.test/next".into(),
        };
        assert_eq!(
            plan_public_act(&navigate, &observation).unwrap(),
            PublicActPlan::Step {
                method: "navigate".into(),
                params: json!({ "url": "https://example.test/next" }),
            }
        );
        let wait = BrowserAct::WaitFor {
            condition: "Welcome".into(),
            timeout_ms: Some(120_000),
        };
        assert_eq!(
            plan_public_act(&wait, &observation).unwrap(),
            PublicActPlan::Step {
                method: "waitFor".into(),
                params: json!({ "text": "Welcome", "state": "visible", "timeoutMs": 60_000 }),
            }
        );

        // Direct target variants map the same owned page methods.
        let selector_click = BrowserAct::ClickTarget {
            target: ActTarget::Selector {
                selector: "#submit".into(),
            },
        };
        assert_eq!(
            plan_public_act(&selector_click, &observation).unwrap(),
            PublicActPlan::Step {
                method: "click".into(),
                params: json!({ "selector": "#submit" }),
            }
        );
        let point_click = BrowserAct::ClickTarget {
            target: ActTarget::Point { x: 12, y: 34 },
        };
        assert_eq!(
            plan_public_act(&point_click, &observation).unwrap(),
            PublicActPlan::Step {
                method: "click".into(),
                params: json!({ "x": 12, "y": 34 }),
            }
        );
        let selector_fill = BrowserAct::FillTarget {
            target: ActTarget::Selector {
                selector: "#search".into(),
            },
            value: FillValue::Text {
                value: "widgets".into(),
            },
        };
        assert_eq!(
            plan_public_act(&selector_fill, &observation).unwrap(),
            PublicActPlan::Step {
                method: "fill".into(),
                params: json!({ "selector": "#search", "value": "widgets" }),
            }
        );
        let select_target = BrowserAct::FillTarget {
            target: ActTarget::Selector {
                selector: "select#lang".into(),
            },
            value: FillValue::Select {
                option: "中文".into(),
            },
        };
        assert_eq!(
            plan_public_act(&select_target, &observation).unwrap(),
            PublicActPlan::Step {
                method: "fill".into(),
                params: json!({ "selector": "select#lang", "value": "中文" }),
            }
        );
        let toggle_target = BrowserAct::FillTarget {
            target: ActTarget::Ref {
                r#ref: "@3".into(),
            },
            value: FillValue::Toggle { checked: true },
        };
        assert_eq!(
            plan_public_act(&toggle_target, &observation).unwrap(),
            PublicActPlan::Step {
                method: "click".into(),
                params: json!({ "ref": "@3" }),
            }
        );
        let hover = BrowserAct::Hover {
            target: ActTarget::Ref {
                r#ref: "@1".into(),
            },
        };
        assert_eq!(
            plan_public_act(&hover, &observation).unwrap(),
            PublicActPlan::Step {
                method: "hover".into(),
                params: json!({ "ref": "@1" }),
            }
        );
        let dblclick = BrowserAct::DblClick {
            target: ActTarget::Selector {
                selector: ".row".into(),
            },
        };
        assert_eq!(
            plan_public_act(&dblclick, &observation).unwrap(),
            PublicActPlan::Step {
                method: "dblclick".into(),
                params: json!({ "selector": ".row" }),
            }
        );
        for (act, method) in [
            (BrowserAct::Back, "back"),
            (BrowserAct::Forward, "forward"),
            (BrowserAct::Reload, "reload"),
        ] {
            assert_eq!(
                plan_public_act(&act, &observation).unwrap(),
                PublicActPlan::Step {
                    method: method.into(),
                    params: json!({}),
                }
            );
        }
        let wait_target = BrowserAct::WaitForTarget {
            selector: Some(".done".into()),
            text: None,
            url: None,
            timeout_ms: Some(2_000),
        };
        assert_eq!(
            plan_public_act(&wait_target, &observation).unwrap(),
            PublicActPlan::Step {
                method: "waitFor".into(),
                params: json!({
                    "selector": ".done",
                    "state": "visible",
                    "timeoutMs": 2_000,
                }),
            }
        );

        // Credential-like refs / values / URLs are rejected by validate_public.
        let password_fill = BrowserAct::Fill {
            r#ref: "@2".into(),
            value: FillValue::Text {
                value: "typed-by-model".into(),
            },
        };
        assert!(matches!(
            plan_public_act(&password_fill, &observation),
            Err(BrokerError::InvalidAct(_))
        ));
        let secret_value = BrowserAct::Fill {
            r#ref: "@6".into(),
            value: FillValue::Text {
                value: "token=abc123".into(),
            },
        };
        assert!(matches!(
            plan_public_act(&secret_value, &observation),
            Err(BrokerError::InvalidAct(_))
        ));
        let credential_ref_target = BrowserAct::FillTarget {
            target: ActTarget::Ref {
                r#ref: "@2".into(),
            },
            value: FillValue::Text {
                value: "typed-by-model".into(),
            },
        };
        assert!(matches!(
            plan_public_act(&credential_ref_target, &observation),
            Err(BrokerError::InvalidAct(_))
        ));
        let credential_selector_target = BrowserAct::FillTarget {
            target: ActTarget::Selector {
                selector: "input[type=password]".into(),
            },
            value: FillValue::Text {
                value: "typed-by-model".into(),
            },
        };
        assert!(matches!(
            plan_public_act(&credential_selector_target, &observation),
            Err(BrokerError::InvalidAct(_))
        ));
        let secret_url = BrowserAct::Navigate {
            url: "https://user:pass@example.test/".into(),
        };
        assert!(matches!(
            plan_public_act(&secret_url, &observation),
            Err(BrokerError::InvalidAct(_))
        ));
    }

    #[test]
    fn exact_origin_normalization_and_rejection_mapping() {
        assert_eq!(
            exact_origin("https://accounts.example.test"),
            Some((
                "https://accounts.example.test".into(),
                "accounts.example.test".into()
            ))
        );
        assert!(exact_origin("https://accounts.example.test/login").is_none());
        assert!(exact_origin("https://user:pw@accounts.example.test").is_none());
        assert!(exact_origin("about:blank").is_none());
        assert!(exact_origin("").is_none());
        assert!(exact_origin("https://accounts.example.test\u{0001}").is_none());
        assert!(exact_origin("https://accounts.example.test/path").is_none());

        let observation = page_observation();
        assert_eq!(
            fill_outcome_from_rejection(SavedCredentialRejection::OriginMismatch, &observation),
            FillOutcome::Rejected
        );
        assert_eq!(
            fill_outcome_from_rejection(SavedCredentialRejection::CaptchaPresent, &observation),
            FillOutcome::VerificationRequired { fields: None }
        );
        for rejection in [
            SavedCredentialRejection::NotLoginPage,
            SavedCredentialRejection::SensitivePage,
            SavedCredentialRejection::UnknownSavedField,
            SavedCredentialRejection::MissingRequiredField,
            SavedCredentialRejection::UnmappedField,
            SavedCredentialRejection::AmbiguousIdentity,
            SavedCredentialRejection::EmptyPlan,
        ] {
            assert_eq!(
                fill_outcome_from_rejection(rejection, &observation),
                FillOutcome::Unavailable {
                    state: CredentialState::Available
                }
            );
        }
        let mut verification = page_observation();
        verification.refs[0].kind = "otp".into();
        verification.refs[0].name = "验证码".into();
        verification.refs[0].text = "请输入验证码".into();
        verification.has_password = false;
        let outcome = fill_outcome_from_rejection(
            SavedCredentialRejection::VerificationPresent,
            &verification,
        );
        match outcome {
            FillOutcome::VerificationRequired { fields } => {
                let fields: Vec<CredentialFieldMeta> = fields.expect("verification field meta");
                assert_eq!(fields.len(), 1);
                assert_eq!(fields[0].field_type, "otp");
                assert_eq!(fields[0].hint.as_deref(), Some("请输入验证码"));
                assert!(!fields[0].secret);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn direct_auto_login_rejection_mapping_is_value_free() {
        let observation = page_observation();
        assert_eq!(
            TauriBrowserBroker::direct_outcome_from_rejection(
                SavedCredentialRejection::OriginMismatch,
                &observation
            ),
            DirectAutoLoginOutcome::Rejected
        );
        assert_eq!(
            TauriBrowserBroker::direct_outcome_from_rejection(
                SavedCredentialRejection::CaptchaPresent,
                &observation
            ),
            DirectAutoLoginOutcome::VerificationRequired { fields: None }
        );
        let mut verification = page_observation();
        verification.refs[0].kind = "otp".into();
        verification.refs[0].name = "验证码".into();
        verification.refs[0].text = "请输入验证码".into();
        verification.has_password = false;
        match TauriBrowserBroker::direct_outcome_from_rejection(
            SavedCredentialRejection::VerificationPresent,
            &verification,
        ) {
            DirectAutoLoginOutcome::VerificationRequired { fields: Some(fields) } => {
                assert_eq!(fields[0].field_type, "otp");
                assert!(!fields[0].secret);
            }
            other => panic!("unexpected {other:?}"),
        }
        for rejection in [
            SavedCredentialRejection::NotLoginPage,
            SavedCredentialRejection::SensitivePage,
            SavedCredentialRejection::UnknownSavedField,
            SavedCredentialRejection::MissingRequiredField,
            SavedCredentialRejection::UnmappedField,
            SavedCredentialRejection::AmbiguousIdentity,
            SavedCredentialRejection::EmptyPlan,
        ] {
            assert_eq!(
                TauriBrowserBroker::direct_outcome_from_rejection(rejection, &observation),
                DirectAutoLoginOutcome::Unavailable
            );
        }
    }

    #[test]
    fn bridge_failure_codes_map_to_bounded_broker_errors() {
        assert_eq!(
            classify_bridge_failure_code("target_lost"),
            BrokerError::TabClosed
        );
        assert_eq!(
            classify_bridge_failure_code("browser_closed"),
            BrokerError::TabClosed
        );
        assert!(matches!(
            classify_bridge_failure_code("policy_denied"),
            BrokerError::Failed(_)
        ));
        assert!(matches!(
            classify_bridge_failure_code("confirmation_required"),
            BrokerError::Failed(_)
        ));
        assert!(matches!(
            classify_bridge_failure_code("timeout"),
            BrokerError::Failed(_)
        ));
        // Arbitrary page/bridge text never reaches the error message.
        let error = classify_bridge_failure_code("evil code with spaces and <html>");
        let text = format!("{error:?}");
        assert!(!text.contains("<html>"), "{text}");
        assert!(matches!(
            classify_bridge_failure_code("navigation_in_progress"),
            BrokerError::Unavailable(_)
        ));
    }
}
