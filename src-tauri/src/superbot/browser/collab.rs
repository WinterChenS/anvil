//! ARCH-03 operator collaboration bridge.
//!
//! This module connects the existing host-bound browser operator
//! ([`super::operator::OperatorCore`]) with the Anvi collaborative session
//! state machine (`anvil-browser-session`) without touching the legacy planner,
//! the loopback tool protocol or the existing browser tools:
//!
//! * [`OperatorCollaboration`] is the optional sink the operator emits
//!   sanitized `OperatorEvent`s into (`PageReport`, `Progress`, `AuthRequired`,
//!   `Question`/`ApprovalNeeded` when present, `Done`/`Blocked`/`Failed`) and
//!   the bounded inbox it polls for supervisor commands and host credential
//!   notices (`Continue`/`Steer`/`Answer`/`AuthDecision`/`Stop`,
//!   `CredentialFilled`/`CredentialUnavailable`/`CredentialRejected`/
//!   `VerificationRequired`). The real sink
//!   (`anvi::operator_bridge::RuntimeCollaboration`) calls the Anvi runtime.
//! * The pure conversion helpers ([`page_report_event`],
//!   [`auth_required_event`], [`progress_event`], [`terminal_event`],
//!   [`credential_fields_meta`], [`refs_summary`], [`page_auth_state`]) are
//!   shared with the Tauri broker so page text is bounded once, sanitized once
//!   and never carries input values.
//! * [`CollaborativeOperatorSession`] is the session-tab mounting entry point:
//!   it attaches `OperatorCore<AppHost>` to the existing persistent Anvi
//!   browser-session tab (never a new tab, never `active_tab`) and wires the
//!   collaboration sink.
//!
//! Collaboration is **opt-in**: when no sink is attached, `OperatorCore` keeps
//! its exact legacy behavior (saved-login fill, forced handoff cards, tests).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anvil_browser_session::protocol::{
    MAX_FIELDS, MAX_SITE_LEN, MAX_SUMMARY_LEN, PageAuthState, RequestId, SECRET_MASK, bound_text,
    sanitize_credential_field_meta,
};
use anvil_browser_session::{
    AuthRequiredReason, CredentialFieldMeta, CredentialState, OperatorDelivery, OperatorEvent,
};
use tauri::AppHandle;

use super::observation::{self, Observation};
use super::operator::{OperatorHandoff, OperatorProgress, OperatorSession, OperatorStatusSnapshot};
use super::plan::Step;

/// Default bounded wait for a supervisor credential decision / host fill after
/// the operator reported `auth_required`. Kept below the state machine default
/// 30 s wait timeout so the operator never outlives the machine's own deadline
/// by much.
pub(crate) const COLLAB_AUTH_WAIT_DEFAULT_MS: u64 = 20_000;
/// Maximum number of deliveries the operator processes while waiting on one
/// auth request before it treats the wait as timed out.
pub(crate) const MAX_COLLAB_WAIT_DELIVERIES: usize = 8;
/// Maximum queued supervisor notices carried into tool responses.
pub(crate) const MAX_COLLAB_SUPERVISOR_NOTICES: usize = 8;
/// Character bound for one supervisor notice / queued guidance text.
pub(crate) const MAX_COLLAB_NOTICE_CHARS: usize = 200;
/// Interval the production runtime sink sleeps between delivery polls.
pub(crate) const COLLAB_POLL_INTERVAL_MS: u64 = 50;

/// Optional collaboration sink used by the browser operator core.
///
/// Implementations must be thread-safe: the loopback tool handler and the
/// supervisor runtime live on different threads.
pub(crate) trait OperatorCollaboration: Send + Sync + 'static {
    /// Forward one sanitized operator event to the session state machine.
    /// Implementations bound/redact and never store credential values.
    fn emit_operator_event(&self, event: OperatorEvent);
    /// Wait up to `timeout` for the next supervisor command / host credential
    /// notice addressed to this operator (advancing the delivery cursor).
    /// Returns `None` when the bound elapsed without a delivery.
    fn wait_for_delivery(&self, timeout: Duration) -> Option<OperatorDelivery>;
    /// Non-blocking drain of already queued deliveries (bounded by `limit`).
    fn take_ready_deliveries(&self, limit: usize) -> Vec<OperatorDelivery>;
}

/// Default bounded auth wait as a `Duration`.
pub(crate) fn default_collab_auth_wait() -> Duration {
    Duration::from_millis(COLLAB_AUTH_WAIT_DEFAULT_MS)
}

/// Page authentication state derived structurally from the observation flags
/// (visible password / captcha / verification fields). Never keyword
/// classification of page prose.
pub(crate) fn page_auth_state(observation: &Observation) -> PageAuthState {
    if observation.has_captcha || observation.has_verification_field() {
        PageAuthState::VerificationRequired
    } else if observation.has_password {
        PageAuthState::LoginDetected
    } else {
        PageAuthState::None
    }
}

/// Bounded refs summary for the collaborative protocol: interactive names,
/// roles and disabled state only. Never input values, checked/selected values,
/// selected option text or raw text bodies.
pub(crate) fn refs_summary(observation: &Observation) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    for entry in &observation.refs {
        if !entry.visible {
            continue;
        }
        if lines.len() >= 40 {
            break;
        }
        let role = if entry.role.trim().is_empty() {
            entry.tag.trim()
        } else {
            entry.role.trim()
        };
        let name_source = if entry.name.trim().is_empty() {
            entry.text.trim()
        } else {
            entry.name.trim()
        };
        let name = observation::sanitize_page_text(name_source, 80);
        let id = observation::sanitize_page_text(entry.id.trim(), 24);
        if id.is_empty() {
            continue;
        }
        let mut line = format!("@{id} {role} \"{name}\"");
        if entry.disabled {
            line.push_str(" [disabled]");
        }
        lines.push(line);
    }
    if lines.is_empty() {
        return None;
    }
    let joined = lines.join("\n");
    Some(bound_text(&joined, MAX_SUMMARY_LEN))
}

/// Credential field metadata observed on the page (keys/types/labels and a
/// masked placeholder hint for secret fields; never values).
pub(crate) fn credential_fields_meta(observation: &Observation) -> Vec<CredentialFieldMeta> {
    let mut fields: Vec<CredentialFieldMeta> = observation
        .credential_field_slots()
        .into_iter()
        .map(|slot| {
            let hint = if slot.secret {
                Some(String::from(SECRET_MASK))
            } else if slot.placeholder.trim().is_empty() {
                None
            } else {
                Some(slot.placeholder.clone())
            };
            let mut meta = CredentialFieldMeta {
                key: slot.key,
                field_type: slot.field_type.to_string(),
                label: slot.label,
                hint,
                required: slot.required,
                secret: slot.secret,
            };
            sanitize_credential_field_meta(&mut meta);
            meta
        })
        .collect();
    fields.truncate(MAX_FIELDS);
    fields
}

/// Verification/OTP field metadata only (for `VerificationRequired` outcomes).
pub(crate) fn verification_fields_meta(
    observation: &Observation,
) -> Option<Vec<CredentialFieldMeta>> {
    let fields: Vec<CredentialFieldMeta> = credential_fields_meta(observation)
        .into_iter()
        .filter(|meta| matches!(meta.field_type.as_str(), "otp" | "code"))
        .collect();
    if fields.is_empty() {
        None
    } else {
        Some(fields)
    }
}

/// Exact canonical origin + display site for the observed page URL.
pub(crate) fn observation_site(observation: &Observation) -> Option<(String, String)> {
    let (origin, display) = observation::credential_site(&observation.url)?;
    if origin.is_empty() || origin.chars().count() > MAX_SITE_LEN {
        return None;
    }
    Some((origin, bound_text(&display, MAX_SITE_LEN)))
}

/// Shared page report event for the collaborative protocol. Always untrusted.
pub(crate) fn page_report_event(observation: &Observation) -> OperatorEvent {
    OperatorEvent::PageReport {
        url: bound_text(&observation.url, 512),
        title: bound_text(&observation.title, 160),
        text_summary: bound_text(&observation.text_summary, 400),
        refs_summary: refs_summary(observation).map(|summary| bound_text(&summary, 512)),
        auth: page_auth_state(observation),
        untrusted: true,
    }
}

/// `auth_required` event for a login/verification page. Returns `None` when
/// the page URL is not a canonical http/https origin (fail closed: never
/// emits credential metadata for an unparseable page).
pub(crate) fn auth_required_event(
    observation: &Observation,
    request_id: &str,
    reason: AuthRequiredReason,
) -> Option<OperatorEvent> {
    let (origin, display_site) = observation_site(observation)?;
    Some(OperatorEvent::AuthRequired {
        request_id: RequestId::new(bound_text(request_id.trim(), 120)),
        origin,
        display_site,
        reason,
        fields: credential_fields_meta(observation),
        message: None,
    })
}

/// Bounded progress event for one executed/attempted tool method.
pub(crate) fn progress_event(
    method: &str,
    ok: bool,
    observation: Option<&Observation>,
    notice: Option<&str>,
) -> OperatorEvent {
    let mut detail = format!(
        "browser {} {}",
        bound_text(method.trim(), 40),
        if ok { "ok" } else { "failed" }
    );
    if let Some(notice) = notice.map(str::trim).filter(|text| !text.is_empty()) {
        detail.push_str(" — ");
        detail.push_str(&bound_text(notice, MAX_COLLAB_NOTICE_CHARS));
    }
    OperatorEvent::Progress {
        detail: bound_text(&detail, 320),
        step: None,
        url: observation.map(|obs| bound_text(&obs.url, 512)),
        title: observation.map(|obs| bound_text(&obs.title, 160)),
        task_id: None,
    }
}

/// Terminal operator event from a structured outcome (`done|blocked|failed`).
pub(crate) fn terminal_event(outcome: &str, text: &str) -> OperatorEvent {
    let text = text.trim();
    match outcome {
        "done" => OperatorEvent::Done {
            summary: bound_text(text, 1024),
        },
        "blocked" => OperatorEvent::Blocked {
            reason: bound_text(text, 400),
        },
        _ => OperatorEvent::Failed {
            reason: bound_text(text, 400),
        },
    }
}

/// Event builder for a tool step that reached the bridge (used by tests and
/// callers that forward per-step progress manually).
pub(crate) fn step_progress_event(step: &Step, ok: bool) -> OperatorEvent {
    progress_event(&step.method, ok, None, None)
}

/// Short human notice for a delivered `CredentialState`.
pub(crate) fn credential_state_label(state: CredentialState) -> &'static str {
    match state {
        CredentialState::Missing => "missing",
        CredentialState::Available => "available",
        CredentialState::UserSupplied => "user_supplied",
        CredentialState::Rejected => "rejected",
    }
}

/// Generates a unique, bounded auth request id valid under the protocol's
/// identifier rules (`auth-<tab>-<ms>-<seq>`).
pub(crate) fn next_auth_request_id(tab_id: &str) -> String {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tab: String = tab_id
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
        .take(24)
        .collect();
    let tab = if tab.is_empty() {
        String::from("session")
    } else {
        tab
    };
    let now = anvil_session::clock::unix_millis();
    bound_text(&format!("auth-{tab}-{now}-{seq}"), 120)
}

/// Static notice shown to the browser operator model after the host injected
/// saved credentials through the credential broker (never carries a value).
pub(crate) const COLLAB_CREDENTIAL_FILLED_NOTICE: &str = "宿主已在同一页面填写已保存凭证；请重新查看快照，根据需要选择登录提交控件（browser click 提交按钮或 browser press Enter）并观察结果";

/// Session-tab operator mount for Anvi collaborative sessions.
///
/// Wraps the existing `OperatorSession<AppHost>` bound to the already created
/// persistent Anvi session tab. No new tab is created, only the exact owned
/// tab id is accepted, and the operator's `cleanup(keep_open)` keeps the page
/// alive for follow-up activations.
pub(crate) struct CollaborativeOperatorSession {
    inner: OperatorSession<super::host::AppHost>,
}

impl CollaborativeOperatorSession {
    /// Attach the host-bound browser operator to the persistent session tab
    /// `tab_id` and wire the collaboration sink. Fails closed when the tab
    /// cannot be re-bound/attached or the isolated agent dir/server cannot be
    /// prepared (the existing session tab is never closed here).
    pub(crate) fn prepare_on_session_tab(
        app: &AppHandle,
        data_dir: &Path,
        catalog_database: Option<&Path>,
        tab_id: &str,
        collaboration: Arc<dyn OperatorCollaboration>,
    ) -> Result<Self, String> {
        let host = super::host::AppHost::attach_existing(app, tab_id)?;
        let inner = OperatorSession::prepare_with_collaboration(
            host,
            data_dir,
            catalog_database.map(Path::to_path_buf),
            collaboration,
        )?;
        Ok(Self { inner })
    }

    /// Loopback tool endpoint for the generated extension.
    pub(crate) fn endpoint(&self) -> &str {
        self.inner.endpoint()
    }

    /// Owned session tab id.
    pub(crate) fn tab_id(&self) -> &str {
        self.inner.tab_id()
    }

    /// Bounded host progress snapshot.
    pub(crate) fn last_progress(&self) -> Option<OperatorProgress> {
        self.inner.last_progress()
    }

    /// Status snapshot for the supervisor observer.
    pub(crate) fn status_snapshot(&self) -> OperatorStatusSnapshot {
        self.inner.status_snapshot()
    }

    /// Forced handoff snapshot (reason + sanitized credential request).
    pub(crate) fn take_handoff(&self) -> Option<OperatorHandoff> {
        self.inner.take_handoff()
    }

    /// Host-forced handoff reason, if one was recorded.
    pub(crate) fn forced_handoff(&self) -> Option<String> {
        self.inner.forced_handoff()
    }

    /// Sanitized credential card metadata for a first-time login handoff
    /// (suppressed when an exact-origin saved credential exists).
    pub(crate) fn credential_request(&self) -> Option<serde_json::Value> {
        self.inner.credential_request()
    }

    /// Latest sanitized credential metadata for a model-requested update
    /// handoff (never carries values).
    pub(crate) fn credential_update_request(&self) -> Option<serde_json::Value> {
        self.inner.credential_update_request()
    }

    /// Whether an exact-origin saved credential exists for this task.
    pub(crate) fn saved_credential_present(&self) -> bool {
        self.inner.saved_credential_present()
    }

    /// Reports the child's structured terminal outcome (`done|blocked|failed`)
    /// to the collaboration sink. Returns `false` when no sink is attached.
    pub(crate) fn report_outcome(&self, outcome: &str, text: &str) -> bool {
        self.inner.report_collaboration_terminal(outcome, text)
    }

    /// Stop the tool server, remove generated files and keep the session tab
    /// open unless `keep_open` (terminal handoff). Idempotent.
    pub(crate) fn cleanup(&self, keep_open: bool) {
        self.inner.cleanup(keep_open);
    }
}

impl Drop for CollaborativeOperatorSession {
    fn drop(&mut self) {
        // The collaborative page is persistent: never close the session tab on
        // drop, regardless of whether a handoff was recorded.
        self.inner.cleanup(true);
    }
}

#[cfg(test)]
fn synthetic_observation_for_helpers(url: &str) -> Observation {
    let mut observation = Observation {
        url: url.to_string(),
        title: String::new(),
        focused: String::new(),
        text_summary: String::new(),
        refs: Vec::new(),
        has_password: false,
        has_captcha: false,
        document_id: String::new(),
        snapshot_id: String::new(),
    };
    observation.has_captcha = false;
    observation
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::superbot::browser::observation::RefEntry;

    fn entry(
        id: &str,
        role: &str,
        name: &str,
        text: &str,
        visible: bool,
        disabled: bool,
    ) -> RefEntry {
        RefEntry {
            id: id.to_string(),
            tag: "button".to_string(),
            role: role.to_string(),
            name: name.to_string(),
            text: text.to_string(),
            kind: "text".to_string(),
            checked: false,
            selected: false,
            selected_text: "VALUE-SHOULD-NOT-APPEAR".into(),
            disabled,
            visible,
        }
    }

    fn login_observation() -> Observation {
        let mut observation =
            synthetic_observation_for_helpers("https://accounts.example.test/signin?next=%2Fhome");
        observation.title = "登录".into();
        observation.text_summary = "请登录".into();
        observation.refs = vec![
            entry("@1", "textbox", "邮箱", "", true, false),
            entry("@2", "textbox", "密码", "", true, false),
            entry("@3", "button", "提交", "登录", true, true),
            entry("@4", "button", "隐藏", "", false, false),
        ];
        observation.refs[1].kind = "password".into();
        observation.has_password = true;
        observation
    }

    #[test]
    fn refs_summary_lists_names_roles_and_disabled_only() {
        let observation = login_observation();
        let summary = refs_summary(&observation).expect("summary");
        assert!(summary.contains("@1 textbox \"邮箱\""), "{summary}");
        assert!(summary.contains("@2 textbox \"密码\""), "{summary}");
        assert!(
            summary.contains("@3 button \"提交\" [disabled]"),
            "{summary}"
        );
        assert!(!summary.contains("@4"), "hidden ref leaked: {summary}");
        assert!(!summary.contains("VALUE-SHOULD-NOT-APPEAR"), "{summary}");
        let mut none = observation;
        none.refs.clear();
        assert!(refs_summary(&none).is_none());
    }

    #[test]
    fn page_report_and_auth_required_carry_metadata_but_no_values() {
        let observation = login_observation();
        let report = page_report_event(&observation);
        match &report {
            OperatorEvent::PageReport {
                url,
                auth,
                refs_summary,
                untrusted,
                ..
            } => {
                assert_eq!(url, "https://accounts.example.test/signin?next=%2Fhome");
                assert_eq!(*auth, PageAuthState::LoginDetected);
                assert!(refs_summary.is_some());
                assert!(*untrusted);
            }
            other => panic!("unexpected {other:?}"),
        }
        let event = auth_required_event(
            &observation,
            "auth-t2-1",
            AuthRequiredReason::CredentialsMissing,
        )
        .expect("auth required");
        match &event {
            OperatorEvent::AuthRequired {
                origin,
                display_site,
                fields,
                reason,
                message,
                ..
            } => {
                assert_eq!(origin, "https://accounts.example.test");
                assert_eq!(display_site, "accounts.example.test");
                assert_eq!(*reason, AuthRequiredReason::CredentialsMissing);
                assert!(message.is_none());
                let keys: Vec<&str> = fields.iter().map(|field| field.key.as_str()).collect();
                assert_eq!(keys, vec!["email", "password"]);
                let secret = fields
                    .iter()
                    .find(|field| field.secret)
                    .expect("secret field");
                assert_eq!(secret.hint.as_deref(), Some(SECRET_MASK));
                let json = serde_json::to_string(&event).unwrap();
                assert!(!json.contains("VALUE-SHOULD-NOT-APPEAR"));
                assert!(!json.contains("password="));
            }
            other => panic!("unexpected {other:?}"),
        }
        // Unparseable URL fails closed and emits no auth request.
        let bad = synthetic_observation_for_helpers("about:blank");
        assert!(
            auth_required_event(&bad, "auth-1", AuthRequiredReason::VerificationRequired).is_none()
        );
        assert_eq!(page_auth_state(&bad), PageAuthState::None);
    }

    #[test]
    fn verification_metadata_and_progress_and_terminal_events_are_bounded() {
        let mut observation = login_observation();
        for (index, item) in observation.refs.iter_mut().enumerate() {
            if index == 0 {
                item.kind = "otp".into();
                item.name = "验证码".into();
            }
        }
        observation.has_password = false;
        observation.has_captcha = true;
        assert_eq!(
            page_auth_state(&observation),
            PageAuthState::VerificationRequired
        );
        let meta = verification_fields_meta(&observation).expect("verification fields");
        assert_eq!(meta.len(), 1);
        assert_eq!(meta[0].key, "otp");
        assert_eq!(meta[0].field_type, "otp");

        let progress = progress_event("snapshot", true, Some(&observation), Some("host notice"));
        let json = serde_json::to_string(&progress).unwrap();
        assert!(json.contains("browser snapshot ok"), "{json}");
        assert!(json.contains("host notice"));
        let done = terminal_event("done", "finished");
        assert!(matches!(done, OperatorEvent::Done { .. }));
        let blocked = terminal_event("blocked", "login needed");
        assert!(matches!(blocked, OperatorEvent::Blocked { .. }));
        let failed = terminal_event("failed", "timeout");
        assert!(matches!(failed, OperatorEvent::Failed { .. }));
        // Oversize free text is bounded to protocol limits.
        let huge = "x".repeat(10_000);
        let huge_event = terminal_event("done", &huge);
        let serialized = serde_json::to_string(&huge_event).unwrap();
        assert!(serialized.chars().count() < 2_000);
    }

    #[test]
    fn request_ids_are_unique_valid_and_bounded() {
        let one = next_auth_request_id("t2");
        let two = next_auth_request_id("t2");
        assert_ne!(one, two);
        assert!(anvil_browser_session::is_valid_id(&one), "{one}");
        assert!(anvil_browser_session::is_valid_id(&two));
        let weird = next_auth_request_id("bad id/with spaces & symbols that is very long indeed");
        assert!(anvil_browser_session::is_valid_id(&weird), "{weird}");
        let bounded = next_auth_request_id(&"a".repeat(300));
        assert!(bounded.chars().count() <= 120, "{bounded}");
    }

    #[test]
    fn credential_state_labels_are_stable() {
        assert_eq!(credential_state_label(CredentialState::Missing), "missing");
        assert_eq!(
            credential_state_label(CredentialState::Available),
            "available"
        );
        assert_eq!(
            credential_state_label(CredentialState::UserSupplied),
            "user_supplied"
        );
        assert_eq!(
            credential_state_label(CredentialState::Rejected),
            "rejected"
        );
    }
}
