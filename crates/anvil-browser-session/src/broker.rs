//! Host-side browser broker, session store and page/credential boundary types.
//!
//! [`BrowserBroker`] is implemented by the Tauri/WebView adapter in ARCH-03.
//! The state machine in [`crate::machine`] only talks to this trait; it never
//! touches a DOM, a WebView or a credential value directly.
//!
//! Security boundary:
//!
//! * `observe` / `open` / `act` return bounded observations; the state machine
//!   sanitizes them again before storing or forwarding.
//! * `act` accepts only a public [`BrowserAct`]. Credential fields are filled
//!   exclusively through [`BrowserBroker::inject_credential_fill`], whose
//!   request and outcome carry field metadata/names only — never values.
//! * A persistent tab binding survives across activations. Only explicit
//!   `close` or a lost tab (`BrokerError::TabClosed`) releases it.

use crate::protocol::{
    CredentialFieldMeta, CredentialState, MAX_FIELD_TEXT_LEN, MAX_FIELDS, MAX_ID_LEN,
    MAX_REASON_LEN, MAX_SITE_LEN, MAX_TEXT_LEN, MAX_TITLE_LEN, MAX_URL_LEN, PageAuthState,
    RequestId, SECRET_MASK, contains_secret_marker, redact_and_bound,
    sanitize_credential_field_meta,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// Hard bound for the public action text fields (refs, keys, conditions).
pub const MAX_ACT_TEXT_LEN: usize = 512;
/// Maximum number of sessions kept by [`InMemoryBrowserSessionStore`].
pub const MAX_STORED_SESSIONS: usize = 64;

/// Persistent tab binding owned by the session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTabBinding {
    /// Broker-owned isolated tab id. Never the user's shared active tab.
    pub tab_id: String,
    /// Isolated browser profile identifier.
    pub profile: String,
    /// Optional generation counter; increments when a lost tab is recreated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
}

impl BrowserTabBinding {
    /// Sanitizes and bounds the binding strings.
    pub fn sanitize(&mut self) {
        self.tab_id = redact_and_bound(self.tab_id.trim(), MAX_ID_LEN);
        self.profile = redact_and_bound(self.profile.trim(), MAX_SITE_LEN);
    }
}

/// One structured, value-free interactive reference in a bounded
/// [`BrowserObservation`]. Never carries input values, selected option text or
/// raw DOM.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserObservationRef {
    /// Snapshot ref id (`@1`, `@2`, ...).
    #[serde(rename = "ref")]
    pub ref_id: String,
    /// Element tag name (bounded).
    pub tag: String,
    /// Accessible role (bounded).
    pub role: String,
    /// Accessible name (bounded, sanitized).
    pub name: String,
    /// Input kind / type attribute (bounded).
    #[serde(rename = "type")]
    pub kind: String,
    /// Snapshot visibility flag.
    #[serde(default)]
    pub visible: bool,
    /// Disabled state from the snapshot row.
    #[serde(default)]
    pub disabled: bool,
    /// Checked state for checkable controls only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked: Option<bool>,
    /// Selected state for option/select controls only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected: Option<bool>,
}

impl fmt::Debug for BrowserObservationRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserObservationRef")
            .field("ref", &self.ref_id)
            .field("tag", &self.tag)
            .field("role", &self.role)
            .field("name", &"<redacted>")
            .field("kind", &self.kind)
            .field("visible", &self.visible)
            .field("disabled", &self.disabled)
            .field("checked", &self.checked)
            .field("selected", &self.selected)
            .finish()
    }
}

impl BrowserObservationRef {
    fn sanitize(&mut self) {
        self.ref_id = redact_and_bound(self.ref_id.trim(), 24);
        self.tag = redact_and_bound(self.tag.trim(), 20);
        self.role = redact_and_bound(self.role.trim(), 30);
        self.name = redact_and_bound(self.name.trim(), 80);
        self.kind = redact_and_bound(self.kind.trim(), 24);
    }
}

/// Bounded page observation shared between operator and supervisor.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserObservation {
    /// Current URL.
    pub url: String,
    /// Current page title.
    pub title: String,
    /// Bounded accessible-text summary. Never input values or secrets.
    pub text_summary: String,
    /// Optional refs metadata summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refs_summary: Option<String>,
    /// Structured value-free refs for direct page actions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<BrowserObservationRef>,
    /// Detected authentication state.
    pub auth_state: PageAuthState,
    /// AX document guard id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_id: Option<String>,
    /// Snapshot guard id for ref-bound actions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    /// `true` when any text came from a web page / external source.
    pub untrusted: bool,
}

impl fmt::Debug for BrowserObservation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserObservation")
            .field("url", &"<redacted>")
            .field("title", &"<redacted>")
            .field(
                "text_summary",
                &format_args!("<redacted {} chars>", self.text_summary.chars().count()),
            )
            .field(
                "refs_summary",
                &self.refs_summary.as_ref().map(|_| "<redacted>"),
            )
            .field("auth_state", &self.auth_state)
            .field("document_id", &self.document_id)
            .field("snapshot_id", &self.snapshot_id)
            .field("untrusted", &self.untrusted)
            .finish()
    }
}

impl BrowserObservation {
    /// Whether the named observed ref is a credential-shaped input
    /// (password, identity/email/phone or OTP/code) based on its
    /// structural metadata. Never inspects input values.
    pub fn ref_is_credential_input(&self, ref_id: &str) -> bool {
        self.refs.iter().any(|entry| {
            entry.ref_id == ref_id
                && entry.visible
                && (matches!(
                    entry.kind.to_ascii_lowercase().as_str(),
                    "password" | "email" | "tel" | "otp" | "code"
                ) || {
                    let input_like = matches!(
                        entry.tag.to_ascii_lowercase().as_str(),
                        "input" | "textarea"
                    ) || matches!(
                        entry.role.to_ascii_lowercase().as_str(),
                        "textbox" | "searchbox" | "combobox" | "spinbutton"
                    );
                    let haystack = format!(
                        "{} {} {}",
                        entry.name.to_lowercase(),
                        entry.kind.to_lowercase(),
                        entry.role.to_lowercase()
                    );
                    input_like
                        && [
                            "password",
                            "passwd",
                            "密码",
                            "email",
                            "邮箱",
                            "phone",
                            "手机",
                            "otp",
                            "验证码",
                            "account",
                            "账号",
                            "username",
                            "用户名",
                        ]
                        .iter()
                        .any(|needle| haystack.contains(needle))
                })
        })
    }

    /// Sanitizes and bounds everything that can carry page text.
    pub fn sanitize(&mut self) {
        self.url = redact_and_bound(&self.url, MAX_URL_LEN);
        self.title = redact_and_bound(&self.title, MAX_TITLE_LEN);
        self.text_summary = redact_and_bound(&self.text_summary, MAX_TEXT_LEN);
        self.refs_summary = self
            .refs_summary
            .take()
            .map(|text| redact_and_bound(&text, crate::protocol::MAX_SUMMARY_LEN));
        self.refs.truncate(64);
        for entry in &mut self.refs {
            entry.sanitize();
        }
        self.document_id = self
            .document_id
            .take()
            .map(|id| redact_and_bound(id.as_str(), MAX_ID_LEN));
        self.snapshot_id = self
            .snapshot_id
            .take()
            .map(|id| redact_and_bound(id.as_str(), MAX_ID_LEN));
    }
}

/// Result of opening/navigating the session page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenOutcome {
    /// The persistent tab binding the broker associated with the session.
    pub tab: BrowserTabBinding,
    /// Observation of the page after navigation.
    pub observation: BrowserObservation,
}

impl OpenOutcome {
    /// Sanitizes the binding and the observation.
    pub fn sanitize(&mut self) {
        self.tab.sanitize();
        self.observation.sanitize();
    }
}

/// Non-secret value accepted by the public generic `Fill` action.
///
/// Credential inputs must never travel through this type; they are filled by
/// the host via [`BrowserBroker::inject_credential_fill`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum FillValue {
    /// Plain non-secret text (search box, filters, ...).
    Text {
        /// Text to type.
        value: String,
    },
    /// Toggle a checkbox/switch.
    Toggle {
        /// Desired checked state.
        checked: bool,
    },
    /// Choose an option by label/value.
    Select {
        /// Option label or value.
        option: String,
    },
}

impl fmt::Debug for FillValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FillValue::Text { value } => f
                .debug_struct("Text")
                .field(
                    "value",
                    &format_args!("<redacted {} chars>", value.chars().count()),
                )
                .finish(),
            FillValue::Toggle { checked } => {
                f.debug_struct("Toggle").field("checked", checked).finish()
            }
            FillValue::Select { option: _ } => f
                .debug_struct("Select")
                .field("option", &"<redacted>")
                .finish(),
        }
    }
}

/// Scroll direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrollDirection {
    /// Scroll up.
    Up,
    /// Scroll down.
    Down,
    /// Scroll left.
    Left,
    /// Scroll right.
    Right,
}

/// Target selector for a direct browser action. Ref targets bind to the current
/// snapshot guard; selector/text targets are resolved on the owned page.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum ActTarget {
    /// AX ref id from the latest observation.
    Ref {
        /// Snapshot ref id (`@1`, ...).
        #[serde(rename = "ref")]
        r#ref: String,
    },
    /// CSS selector resolved on the owned page.
    Selector {
        /// Non-empty CSS selector (bounded).
        selector: String,
    },
    /// Visible text used to resolve one interactive control.
    Text {
        /// Non-empty target text (bounded, redacted in summaries).
        text: String,
    },
    /// Viewport coordinates (bounded integers).
    Point {
        /// X coordinate in CSS pixels.
        x: i64,
        /// Y coordinate in CSS pixels.
        y: i64,
    },
}

impl fmt::Debug for ActTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ActTarget::Ref { .. } => f.write_str("Ref(<redacted>)"),
            ActTarget::Selector { .. } => f.write_str("Selector(<redacted>)"),
            ActTarget::Text { .. } => f.write_str("Text(<redacted>)"),
            ActTarget::Point { x, y } => write!(f, "Point({x},{y})"),
        }
    }
}

/// Public browser action accepted by the broker.
///
/// `Fill` is for non-secret form input only; `validate_public` rejects values
/// and refs that look like credential fields or contain secret markers.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum BrowserAct {
    /// Click an AX-ref target.
    Click {
        /// AX ref id from the latest observation.
        #[serde(rename = "ref")]
        r#ref: String,
    },
    /// Click any validated target (ref, selector, text or coordinates).
    ClickTarget {
        /// Click target.
        target: ActTarget,
    },
    /// Fill/toggle/select a non-secret form field.
    Fill {
        /// AX ref id of the input.
        #[serde(rename = "ref")]
        r#ref: String,
        /// Non-secret value.
        value: FillValue,
    },
    /// Fill/toggle/select any validated non-credential target.
    FillTarget {
        /// Target control.
        target: ActTarget,
        /// Non-secret value.
        value: FillValue,
    },
    /// Hover a validated target.
    Hover {
        /// Hover target.
        target: ActTarget,
    },
    /// Double-click a validated target.
    DblClick {
        /// Double-click target.
        target: ActTarget,
    },
    /// Press a key on the focused element.
    Press {
        /// Key name.
        key: String,
    },
    /// Scroll the page.
    Scroll {
        /// Direction to scroll.
        direction: ScrollDirection,
        /// Optional pixel amount.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        amount: Option<u32>,
    },
    /// Navigate the persistent tab to a URL.
    Navigate {
        /// Destination URL.
        url: String,
    },
    /// Wait for a page condition.
    WaitFor {
        /// Condition description or selector.
        condition: String,
        /// Optional timeout in milliseconds.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u32>,
    },
    /// Structured wait condition (selector/text/url) for direct tools.
    WaitForTarget {
        /// Optional CSS selector to wait for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selector: Option<String>,
        /// Optional visible text to wait for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        /// Optional URL fragment/substring to wait for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        /// Optional timeout in milliseconds.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u32>,
    },
    /// Navigate the owned page back in history.
    Back,
    /// Navigate the owned page forward in history.
    Forward,
    /// Reload the owned page.
    Reload,
}

fn looks_like_credential_ref(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    [
        "password",
        "passwd",
        "pwd",
        "passcode",
        "secret",
        "token",
        "otp",
        "captcha",
        "credential",
        "verification_code",
        "email",
        "e-mail",
        "phone",
        "mobile",
        "tel",
        "account",
        "username",
        "login",
        "密码",
        "验证码",
        "邮箱",
        "手机",
        "账号",
    ]
    .iter()
    .any(|keyword| lower.contains(keyword))
}

fn target_summary(target: &ActTarget) -> String {
    match target {
        ActTarget::Ref { r#ref } => format!("ref={}", r#ref),
        ActTarget::Selector { selector } => format!(
            "selector={}",
            selector.chars().take(80).collect::<String>()
        ),
        ActTarget::Text { .. } => "text=<redacted>".into(),
        ActTarget::Point { x, y } => format!("x={x} y={y}"),
    }
}

impl BrowserAct {
    /// Human-readable action kind for summaries/audit.
    pub fn kind_name(&self) -> &'static str {
        match self {
            BrowserAct::Click { .. } | BrowserAct::ClickTarget { .. } => "click",
            BrowserAct::Fill { .. } | BrowserAct::FillTarget { .. } => "fill",
            BrowserAct::Press { .. } => "press",
            BrowserAct::Hover { .. } => "hover",
            BrowserAct::DblClick { .. } => "dblclick",
            BrowserAct::Scroll { .. } => "scroll",
            BrowserAct::Navigate { .. } => "navigate",
            BrowserAct::WaitFor { .. } | BrowserAct::WaitForTarget { .. } => "wait_for",
            BrowserAct::Back => "back",
            BrowserAct::Forward => "forward",
            BrowserAct::Reload => "reload",
        }
    }

    /// Default risk lower bound before the host gate classifies the action.
    pub fn declared_risk(&self) -> crate::protocol::RiskClass {
        match self {
            BrowserAct::Click { .. }
            | BrowserAct::Scroll { .. }
            | BrowserAct::Navigate { .. }
            | BrowserAct::WaitFor { .. }
            | BrowserAct::WaitForTarget { .. }
            | BrowserAct::Back
            | BrowserAct::Forward
            | BrowserAct::Reload => crate::protocol::RiskClass::Read,
            BrowserAct::Fill { .. }
            | BrowserAct::FillTarget { .. }
            | BrowserAct::ClickTarget { .. }
            | BrowserAct::Press { .. }
            | BrowserAct::Hover { .. }
            | BrowserAct::DblClick { .. } => crate::protocol::RiskClass::Write,
        }
    }

    /// Redacted, bounded description used as policy `argsSummary`.
    pub fn args_summary(&self) -> String {
        match self {
            BrowserAct::Click { r#ref } => format!("click ref={}", r#ref),
            BrowserAct::ClickTarget { target } => {
                format!("click {}", target_summary(target))
            }
            BrowserAct::Fill { r#ref, value } => match value {
                FillValue::Text { .. } => format!("fill ref={} text=<redacted>", r#ref),
                FillValue::Toggle { checked } => format!("fill ref={} toggle={checked}", r#ref),
                FillValue::Select { .. } => format!("fill ref={} select=<redacted>", r#ref),
            },
            BrowserAct::FillTarget { target, value } => match value {
                FillValue::Text { .. } => {
                    format!("fill {} text=<redacted>", target_summary(target))
                }
                FillValue::Toggle { checked } => {
                    format!("fill {} toggle={checked}", target_summary(target))
                }
                FillValue::Select { .. } => {
                    format!("fill {} select=<redacted>", target_summary(target))
                }
            },
            BrowserAct::Hover { target } => format!("hover {}", target_summary(target)),
            BrowserAct::DblClick { target } => format!("dblclick {}", target_summary(target)),
            BrowserAct::Press { key } => format!("press key={key}"),
            BrowserAct::Scroll { direction, amount } => {
                format!("scroll {direction:?} amount={amount:?}")
            }
            BrowserAct::Navigate { url } => format!("navigate url={url}"),
            BrowserAct::WaitFor {
                condition,
                timeout_ms,
            } => {
                format!("wait_for condition={condition} timeoutMs={timeout_ms:?}")
            }
            BrowserAct::WaitForTarget {
                selector,
                text,
                url,
                timeout_ms,
            } => format!(
                "wait_for selector={:?} text={:?} url={:?} timeoutMs={timeout_ms:?}",
                selector.as_deref().map(|value| value.chars().take(80).collect::<String>()),
                text.as_ref().map(|_| "<redacted>"),
                url.as_deref().is_some(),
            ),
            BrowserAct::Back => "back".into(),
            BrowserAct::Forward => "forward".into(),
            BrowserAct::Reload => "reload".into(),
        }
    }

    fn validate_text(label: &str, value: &str) -> Result<(), BrokerError> {
        if value.trim().is_empty() {
            return Err(BrokerError::InvalidAct(format!(
                "{label} must not be empty"
            )));
        }
        if value.chars().count() > MAX_ACT_TEXT_LEN {
            return Err(BrokerError::InvalidAct(format!(
                "{label} exceeds {MAX_ACT_TEXT_LEN} characters"
            )));
        }
        if value.chars().any(char::is_control) {
            return Err(BrokerError::InvalidAct(format!(
                "{label} must not contain control characters"
            )));
        }
        Ok(())
    }

    fn validate_fill_value(value: &FillValue) -> Result<(), BrokerError> {
        let (text, label) = match value {
            FillValue::Text { value } => (value.as_str(), "fill value"),
            FillValue::Select { option } => (option.as_str(), "select option"),
            FillValue::Toggle { .. } => ("", "toggle"),
        };
        if !text.is_empty() {
            Self::validate_text(label, text)?;
            if contains_secret_marker(text) {
                return Err(BrokerError::InvalidAct(
                    "credential values must be injected by the host credential broker".into(),
                ));
            }
        } else if matches!(value, FillValue::Text { .. }) {
            return Err(BrokerError::InvalidAct(
                "fill value must not be empty".into(),
            ));
        }
        Ok(())
    }

    fn validate_target(target: &ActTarget, fill: bool, allow_point: bool) -> Result<(), BrokerError> {
        match target {
            ActTarget::Ref { r#ref } => {
                Self::validate_text("ref", r#ref)?;
                if looks_like_credential_ref(r#ref) {
                    return Err(BrokerError::InvalidAct(
                        "credential fields must be filled by the host credential broker".into(),
                    ));
                }
            }
            ActTarget::Selector { selector } => {
                Self::validate_text("selector", selector)?;
                if fill && looks_like_credential_ref(selector) {
                    return Err(BrokerError::InvalidAct(
                        "credential fields must be filled by the host credential broker".into(),
                    ));
                }
            }
            ActTarget::Text { text } => {
                Self::validate_text("text", text)?;
                if fill && looks_like_credential_ref(text) {
                    return Err(BrokerError::InvalidAct(
                        "credential fields must be filled by the host credential broker".into(),
                    ));
                }
            }
            ActTarget::Point { x, y } => {
                if !allow_point {
                    return Err(BrokerError::InvalidAct(
                        "coordinates are only supported for click".into(),
                    ));
                }
                if !(0..=1_000_000).contains(x) || !(0..=1_000_000).contains(y) {
                    return Err(BrokerError::InvalidAct(
                        "click coordinates are out of bounds".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Validates the public act and rejects credential-like fills / secrets.
    ///
    /// This is a host enforcement hook, not a suggestion: the state machine
    /// calls it before every broker `act`.
    pub fn validate_public(&self) -> Result<(), BrokerError> {
        match self {
            BrowserAct::Click { r#ref } => {
                Self::validate_text("ref", r#ref)?;
                if looks_like_credential_ref(r#ref) {
                    return Err(BrokerError::InvalidAct(
                        "credential fields must be filled by the host credential broker".into(),
                    ));
                }
            }
            BrowserAct::ClickTarget { target } => {
                Self::validate_target(target, false, true)?;
            }
            BrowserAct::Fill { r#ref, value } => {
                Self::validate_text("ref", r#ref)?;
                if looks_like_credential_ref(r#ref) {
                    return Err(BrokerError::InvalidAct(
                        "credential fields must be filled by the host credential broker".into(),
                    ));
                }
                Self::validate_fill_value(value)?;
            }
            BrowserAct::FillTarget { target, value } => {
                Self::validate_target(target, true, false)?;
                if matches!(value, FillValue::Toggle { .. })
                    && !matches!(target, ActTarget::Ref { .. })
                {
                    return Err(BrokerError::InvalidAct(
                        "toggle fill requires a snapshot ref".into(),
                    ));
                }
                Self::validate_fill_value(value)?;
            }
            BrowserAct::Hover { target } | BrowserAct::DblClick { target } => {
                Self::validate_target(target, false, false)?;
            }
            BrowserAct::Press { key } => {
                Self::validate_text("key", key)?;
            }
            BrowserAct::Scroll { amount, .. } => {
                if amount.is_some_and(|value| value > 10_000_000) {
                    return Err(BrokerError::InvalidAct(
                        "scroll amount is out of bounds".into(),
                    ));
                }
            }
            BrowserAct::Navigate { url } => {
                Self::validate_text("url", url)?;
                if url.chars().count() > MAX_URL_LEN {
                    return Err(BrokerError::InvalidAct(format!(
                        "url exceeds {MAX_URL_LEN} characters"
                    )));
                }
                if contains_secret_marker(url) {
                    return Err(BrokerError::InvalidAct(
                        "url must not contain credentials".into(),
                    ));
                }
            }
            BrowserAct::WaitFor { condition, .. } => {
                Self::validate_text("condition", condition)?;
            }
            BrowserAct::WaitForTarget {
                selector,
                text,
                url,
                ..
            } => {
                if selector.is_none() && text.is_none() && url.is_none() {
                    return Err(BrokerError::InvalidAct(
                        "wait condition requires selector, text or url".into(),
                    ));
                }
                for (label, value) in [
                    ("selector", selector.as_deref()),
                    ("text", text.as_deref()),
                    ("url", url.as_deref()),
                ] {
                    if let Some(value) = value {
                        Self::validate_text(label, value)?;
                    }
                }
                if url.as_deref().is_some_and(contains_secret_marker) {
                    return Err(BrokerError::InvalidAct(
                        "url must not contain credentials".into(),
                    ));
                }
            }
            BrowserAct::Back | BrowserAct::Forward | BrowserAct::Reload => {}
        }
        Ok(())
    }
}

impl fmt::Debug for BrowserAct {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BrowserAct::Click { r#ref: _ } => {
                f.debug_struct("Click").field("ref", &"<redacted>").finish()
            }
            BrowserAct::ClickTarget { target } => f
                .debug_struct("ClickTarget")
                .field("target", target)
                .finish(),
            BrowserAct::Fill { value, .. } => f
                .debug_struct("Fill")
                .field("ref", &"<redacted>")
                .field("value", value)
                .finish(),
            BrowserAct::FillTarget { target, value } => f
                .debug_struct("FillTarget")
                .field("target", target)
                .field("value", value)
                .finish(),
            BrowserAct::Hover { target } => f
                .debug_struct("Hover")
                .field("target", target)
                .finish(),
            BrowserAct::DblClick { target } => f
                .debug_struct("DblClick")
                .field("target", target)
                .finish(),
            BrowserAct::Press { key: _ } => {
                f.debug_struct("Press").field("key", &"<redacted>").finish()
            }
            BrowserAct::Scroll { direction, amount } => f
                .debug_struct("Scroll")
                .field("direction", direction)
                .field("amount", amount)
                .finish(),
            BrowserAct::Navigate { url: _ } => f
                .debug_struct("Navigate")
                .field("url", &"<redacted>")
                .finish(),
            BrowserAct::WaitFor {
                condition: _,
                timeout_ms,
            } => f
                .debug_struct("WaitFor")
                .field("condition", &"<redacted>")
                .field("timeout_ms", timeout_ms)
                .finish(),
            BrowserAct::WaitForTarget { timeout_ms, .. } => f
                .debug_struct("WaitForTarget")
                .field("selector", &"<redacted>")
                .field("text", &"<redacted>")
                .field("url", &"<redacted>")
                .field("timeout_ms", timeout_ms)
                .finish(),
            BrowserAct::Back => f.write_str("Back"),
            BrowserAct::Forward => f.write_str("Forward"),
            BrowserAct::Reload => f.write_str("Reload"),
        }
    }
}

/// Bounded page content returned by direct `text` / `html` reads.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageContent {
    /// Page text or HTML (untrusted, bounded by the broker).
    pub content: String,
    /// `true` when the page returned more than the broker bound.
    pub truncated: bool,
    /// Optional selector used to scope the read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
}

impl fmt::Debug for PageContent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PageContent")
            .field(
                "content",
                &format_args!("<redacted {} chars>", self.content.chars().count()),
            )
            .field("truncated", &self.truncated)
            .field("selector", &self.selector)
            .finish()
    }
}

/// Value-free metadata for a login page observed by the direct browser path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectLoginPage {
    /// Exact canonical http/https origin.
    pub origin: String,
    /// Display site for the trusted UI.
    pub display_site: String,
    /// Bounded credential field metadata (no values).
    #[serde(default)]
    pub fields: Vec<CredentialFieldMeta>,
}

/// Outcome of one host-side saved-login auto-fill attempt on the direct path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum DirectAutoLoginOutcome {
    /// The page is not a visible login form.
    NotLogin,
    /// Saved credentials were injected; only field keys are returned.
    Filled {
        /// Field keys that were filled (never values).
        fields: Vec<String>,
    },
    /// A saved credential was structurally rejected (for example origin mismatch).
    Rejected,
    /// Captcha/verification fields are present; no fill was attempted.
    VerificationRequired {
        /// Bounded verification field metadata.
        #[serde(default)]
        fields: Option<Vec<CredentialFieldMeta>>,
    },
    /// No usable saved credential exists; the host may show a credential card.
    Missing {
        /// Value-free login page metadata for the card.
        page: DirectLoginPage,
    },
    /// Auto-fill is temporarily unavailable (panel closed, guard missing, ...).
    Unavailable,
}

/// Host-internal credential fill request. Carries field metadata only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialFillRequest {
    /// Auth request id this fill answers.
    pub request_id: RequestId,
    /// Origin the credential belongs to.
    pub origin: String,
    /// Field metadata (keys/types; never values).
    pub fields: Vec<CredentialFieldMeta>,
}

impl CredentialFillRequest {
    /// Sanitizes and bounds the request metadata.
    pub fn sanitize(&mut self) {
        self.origin = redact_and_bound(self.origin.trim(), MAX_SITE_LEN);
        self.fields.truncate(MAX_FIELDS);
        for field in &mut self.fields {
            sanitize_credential_field_meta(field);
        }
    }
}

/// Result of a host credential injection. Lists field names/status only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum FillOutcome {
    /// Credential values were injected. `fields` lists field keys, never values.
    Filled {
        /// Field keys that were filled.
        fields: Vec<String>,
    },
    /// The page requires user verification on the same page.
    VerificationRequired {
        /// Optional verification field metadata.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fields: Option<Vec<CredentialFieldMeta>>,
    },
    /// The site rejected the credential.
    Rejected,
    /// No usable credential is available; `state` explains why.
    Unavailable {
        /// Current credential state.
        state: CredentialState,
    },
}

impl fmt::Debug for FillOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FillOutcome::Filled { fields } => {
                f.debug_struct("Filled").field("fields", fields).finish()
            }
            FillOutcome::VerificationRequired { fields } => f
                .debug_struct("VerificationRequired")
                .field("fields", fields)
                .finish(),
            FillOutcome::Rejected => f.write_str("Rejected"),
            FillOutcome::Unavailable { state } => {
                f.debug_struct("Unavailable").field("state", state).finish()
            }
        }
    }
}

impl FillOutcome {
    /// Sanitizes field names/metadata in place.
    pub fn sanitize(&mut self) {
        match self {
            FillOutcome::Filled { fields } => {
                fields.truncate(MAX_FIELDS);
                for field in fields {
                    *field = redact_and_bound(field.trim(), MAX_FIELD_TEXT_LEN);
                }
            }
            FillOutcome::VerificationRequired { fields } => {
                if let Some(fields) = fields {
                    fields.truncate(MAX_FIELDS);
                    for field in fields {
                        sanitize_credential_field_meta(field);
                    }
                }
            }
            FillOutcome::Rejected | FillOutcome::Unavailable { .. } => {}
        }
    }
}

/// Optional broker status for a session.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrokerStatus {
    /// Whether a live page/tab is attached to the session.
    pub attached: bool,
    /// Current binding, if attached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<BrowserTabBinding>,
    /// Current URL (bounded/redacted).
    pub url: String,
    /// Current title (bounded/redacted).
    pub title: String,
}

impl fmt::Debug for BrokerStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrokerStatus")
            .field("attached", &self.attached)
            .field("tab", &self.tab)
            .field("url", &"<redacted>")
            .field("title", &"<redacted>")
            .finish()
    }
}

/// Broker failures. Messages are static/bounded and never include page text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrokerError {
    /// The bound isolated tab no longer exists (user closed it, crash, ...).
    TabClosed,
    /// No page is bound to the session.
    NotFound,
    /// The broker cannot serve the request right now.
    Unavailable(String),
    /// The public action was rejected by the broker's public-act guard.
    InvalidAct(String),
    /// Generic broker failure.
    Failed(String),
}

impl BrokerError {
    /// Constructs a bounded unavailable error without page text.
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::Unavailable(redact_and_bound(&message.into(), MAX_REASON_LEN))
    }

    /// Constructs a bounded generic failure without page text.
    pub fn failed(message: impl Into<String>) -> Self {
        Self::Failed(redact_and_bound(&message.into(), MAX_REASON_LEN))
    }
}

impl fmt::Display for BrokerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BrokerError::TabClosed => f.write_str("tab closed"),
            BrokerError::NotFound => f.write_str("session page not found"),
            BrokerError::Unavailable(detail) => write!(f, "broker unavailable: {detail}"),
            BrokerError::InvalidAct(detail) => write!(f, "invalid act: {detail}"),
            BrokerError::Failed(detail) => write!(f, "broker failed: {detail}"),
        }
    }
}

impl std::error::Error for BrokerError {}

/// Host-side browser broker contract implemented by ARCH-03.
///
/// Every method is `&mut self` so fakes/adapters can keep per-session state
/// without hidden global locks.
pub trait BrowserBroker {
    /// Opens or navigates the session's persistent owned tab. The broker must
    /// reuse the existing tab when one is attached; a new tab is only created
    /// when no tab exists.
    fn open(&mut self, session: &BrowserSessionId, url: &str) -> Result<OpenOutcome, BrokerError>;
    /// Observes the current page without mutating it.
    fn observe(&mut self, session: &BrowserSessionId) -> Result<BrowserObservation, BrokerError>;
    /// Performs a validated public action.
    fn act(
        &mut self,
        session: &BrowserSessionId,
        act: BrowserAct,
    ) -> Result<BrowserObservation, BrokerError>;
    /// Host-internal credential injection. Called only by the state machine's
    /// host callback path; returns field names/status, never values.
    fn inject_credential_fill(
        &mut self,
        session: &BrowserSessionId,
        request: CredentialFillRequest,
    ) -> Result<FillOutcome, BrokerError>;
    /// Explicitly closes the session's owned tab.
    fn close(&mut self, session: &BrowserSessionId) -> Result<(), BrokerError>;
    /// Reads bounded visible page text for the direct main-agent path.
    fn page_text(
        &mut self,
        session: &BrowserSessionId,
        selector: Option<&str>,
    ) -> Result<PageContent, BrokerError> {
        let _ = (session, selector);
        Err(BrokerError::unavailable(
            "page text is not supported by this browser broker",
        ))
    }
    /// Reads bounded page HTML for the direct main-agent path.
    fn page_html(
        &mut self,
        session: &BrowserSessionId,
        selector: Option<&str>,
    ) -> Result<PageContent, BrokerError> {
        let _ = (session, selector);
        Err(BrokerError::unavailable(
            "page html is not supported by this browser broker",
        ))
    }
    /// Host-only saved login auto-fill for the direct main-agent path.
    ///
    /// Implementations must never return credential values; only field keys,
    /// value-free metadata or a bounded outcome.
    fn direct_auto_login(
        &mut self,
        session: &BrowserSessionId,
    ) -> Result<DirectAutoLoginOutcome, BrokerError> {
        let _ = session;
        Ok(DirectAutoLoginOutcome::NotLogin)
    }
    /// Optional status query.
    fn status(&mut self, session: &BrowserSessionId) -> Result<Option<BrokerStatus>, BrokerError> {
        let _ = session;
        Ok(None)
    }
}

use crate::protocol::BrowserSessionId;

/// Store failures. Messages are static/bounded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreError {
    /// Human-readable bounded detail.
    pub detail: String,
}

impl StoreError {
    /// Creates a store error with a bounded detail string.
    pub fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: redact_and_bound(&detail.into(), MAX_REASON_LEN),
        }
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "session store error: {}", self.detail)
    }
}

impl std::error::Error for StoreError {}

/// Session lifecycle state persisted with the record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    /// Session can be used and owns (or may open) a persistent tab.
    Active,
    /// Session was explicitly closed; only an explicit new session id can
    /// revive a page.
    Closed,
}

/// Persisted session record.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserSessionRecord {
    /// Session id.
    pub id: BrowserSessionId,
    /// Persistent tab binding, preserved across activations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<BrowserTabBinding>,
    /// Last observed URL, retained for follow-up activations and reopen.
    #[serde(default)]
    pub last_url: String,
    /// Last observed title.
    #[serde(default)]
    pub last_title: String,
    /// Clock timestamp of the last update.
    pub updated_at: u64,
    /// Session lifecycle state.
    pub state: SessionState,
    /// Last cached observation (sanitized).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_observation: Option<BrowserObservation>,
    /// Last activation goal, used by `continue_activation`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_goal: String,
}

impl fmt::Debug for BrowserSessionRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserSessionRecord")
            .field("id", &self.id)
            .field("tab", &self.tab)
            .field("last_url", &"<redacted>")
            .field("last_title", &"<redacted>")
            .field("updated_at", &self.updated_at)
            .field("state", &self.state)
            .field("last_observation", &self.last_observation)
            .field("last_goal", &"<redacted>")
            .finish()
    }
}

impl BrowserSessionRecord {
    /// Creates a new active record without a tab binding.
    pub fn new(id: BrowserSessionId, now_ms: u64) -> Self {
        Self {
            id,
            tab: None,
            last_url: String::new(),
            last_title: String::new(),
            updated_at: now_ms,
            state: SessionState::Active,
            last_observation: None,
            last_goal: String::new(),
        }
    }

    /// Sanitizes the free-text/binding fields before persistence or return.
    pub fn sanitize(&mut self) {
        if let Some(tab) = &mut self.tab {
            tab.sanitize();
        }
        self.last_url = redact_and_bound(&self.last_url, MAX_URL_LEN);
        self.last_title = redact_and_bound(&self.last_title, MAX_TITLE_LEN);
        if let Some(observation) = &mut self.last_observation {
            observation.sanitize();
        }
        self.last_goal = redact_and_bound(&self.last_goal, MAX_TEXT_LEN);
    }
}

/// Persistent store contract for session records.
pub trait BrowserSessionStore {
    /// Loads a saved record, if any.
    fn load(&mut self, id: &BrowserSessionId) -> Result<Option<BrowserSessionRecord>, StoreError>;
    /// Saves (creates or replaces) a record.
    fn save(&mut self, record: &BrowserSessionRecord) -> Result<(), StoreError>;
    /// Lists known session ids (optional; default empty).
    fn list(&self) -> Result<Vec<BrowserSessionId>, StoreError> {
        Ok(Vec::new())
    }
}

/// Bounded in-memory store useful for tests and as a default host store.
#[derive(Debug, Default)]
pub struct InMemoryBrowserSessionStore {
    records: BTreeMap<BrowserSessionId, BrowserSessionRecord>,
}

impl InMemoryBrowserSessionStore {
    /// Creates an empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns how many records are stored.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Returns `true` when no record is stored.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Returns a snapshot of all records (cloned).
    pub fn snapshot(&self) -> Vec<BrowserSessionRecord> {
        self.records.values().cloned().collect()
    }
}

impl BrowserSessionStore for InMemoryBrowserSessionStore {
    fn load(&mut self, id: &BrowserSessionId) -> Result<Option<BrowserSessionRecord>, StoreError> {
        Ok(self.records.get(id).cloned())
    }

    fn save(&mut self, record: &BrowserSessionRecord) -> Result<(), StoreError> {
        if !record.id.is_valid() {
            return Err(StoreError::new("invalid session id"));
        }
        if !self.records.contains_key(&record.id) && self.records.len() >= MAX_STORED_SESSIONS {
            return Err(StoreError::new("session store limit reached"));
        }
        let mut record = record.clone();
        record.sanitize();
        self.records.insert(record.id.clone(), record);
        Ok(())
    }

    fn list(&self) -> Result<Vec<BrowserSessionId>, StoreError> {
        Ok(self.records.keys().cloned().collect())
    }
}

/// Returns a masked hint for a potentially secret field. Kept here so tests
/// can assert the mask is a constant that never carries an input value.
pub fn redacted_secret_hint() -> &'static str {
    SECRET_MASK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_fill_guard_rejects_secret_like_inputs() {
        let password_field = BrowserAct::Fill {
            r#ref: "password-input".into(),
            value: FillValue::Text {
                value: "hunter2".into(),
            },
        };
        assert!(matches!(
            password_field.validate_public(),
            Err(BrokerError::InvalidAct(_))
        ));
        let secret_value = BrowserAct::Fill {
            r#ref: "search".into(),
            value: FillValue::Text {
                value: "token=SENTINEL_SECRET_PW_9f3a".into(),
            },
        };
        assert!(secret_value.validate_public().is_err());
        let normal = BrowserAct::Fill {
            r#ref: "search".into(),
            value: FillValue::Text {
                value: "widgets".into(),
            },
        };
        assert!(normal.validate_public().is_ok());
        let toggle = BrowserAct::Fill {
            r#ref: "remember".into(),
            value: FillValue::Toggle { checked: true },
        };
        assert!(toggle.validate_public().is_ok());
        let navigate_secret = BrowserAct::Navigate {
            url: "https://user:SENTINEL@example.test/".into(),
        };
        assert!(navigate_secret.validate_public().is_err());
    }

    #[test]
    fn wire_shapes_are_camel_case() {
        let act = BrowserAct::Fill {
            r#ref: "search".into(),
            value: FillValue::Toggle { checked: true },
        };
        let value = serde_json::to_value(&act).unwrap();
        assert_eq!(value["kind"], "fill");
        assert_eq!(value["ref"], "search");
        assert_eq!(value["value"]["kind"], "toggle");
        assert_eq!(value["value"]["checked"], true);

        let outcome = FillOutcome::Unavailable {
            state: CredentialState::UserSupplied,
        };
        let value = serde_json::to_value(&outcome).unwrap();
        assert_eq!(value["kind"], "unavailable");
        assert_eq!(value["state"], "user_supplied");

        let record = BrowserSessionRecord::new(BrowserSessionId::from("default"), 5);
        let value = serde_json::to_value(&record).unwrap();
        assert_eq!(value["lastUrl"], "");
        assert_eq!(value["state"], "active");
        assert!(value.get("tab").is_none());
    }

    #[test]
    fn observation_sanitizes_secrets_and_debug_is_redacted() {
        let sentinel = "SENTINEL_SECRET_PW_9f3a";
        let mut observation = BrowserObservation {
            url: format!("https://example.test/?password={sentinel}"),
            title: format!("Title token={sentinel}"),
            text_summary: format!("password={sentinel}"),
            refs_summary: Some(format!("Bearer {sentinel}")),
            refs: Vec::new(),
            auth_state: PageAuthState::LoginDetected,
            document_id: Some("doc-1".into()),
            snapshot_id: Some("snap-1".into()),
            untrusted: true,
        };
        let debug = format!("{observation:?}");
        assert!(!debug.contains(sentinel));
        observation.sanitize();
        let json = serde_json::to_string(&observation).unwrap();
        assert!(!json.contains(sentinel), "json leaked: {json}");
        assert!(!format!("{observation:?}").contains(sentinel));
    }
}
