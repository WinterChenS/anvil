//! Wire protocol types shared by the collaborative browser operator and the
//! Anvi supervisor.
//!
//! Encoding rules:
//!
//! * Struct fields are `camelCase`; enum wire values are `snake_case` so they
//!   match the frozen contract in
//!   `docs/superpowers/plans/2026-12-28-anvi-collaborative-agent-plan.md`.
//! * Every free-text field has a hard character bound ([`MAX_TEXT_LEN`],
//!   [`MAX_SUMMARY_LEN`], ...). [`bound_text`] truncates at a char boundary and
//!   appends `…`.
//! * Credential values never appear in any type in this module. Credential
//!   metadata carries only `key`/`type`/`label`/`hint`/`required`/`secret`.
//! * Free text that may carry page or model output passes through
//!   [`redact_secrets`] before it is stored, logged or serialized by the state
//!   machine. `Debug` for those payloads prints `<redacted>` instead of raw
//!   text.
//! * `untrusted` marks text derived from a web page or another external
//!   source. `PageReport` is always forced to `untrusted = true`.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Hard bound for identifier strings and the network-like metadata fields.
pub const MAX_ID_LEN: usize = 128;
/// Hard bound for a URL carried by an event or observation.
pub const MAX_URL_LEN: usize = 2048;
/// Hard bound for a page title.
pub const MAX_TITLE_LEN: usize = 512;
/// Hard bound for a page text summary or a free-form answer.
pub const MAX_TEXT_LEN: usize = 4096;
/// Hard bound for a summary / args summary / question context.
pub const MAX_SUMMARY_LEN: usize = 2048;
/// Hard bound for a progress detail or step description.
pub const MAX_DETAIL_LEN: usize = 1024;
/// Hard bound for blocked/failed/stop reasons.
pub const MAX_REASON_LEN: usize = 1024;
/// Hard bound for supervisor instructions.
pub const MAX_INSTRUCTION_LEN: usize = 2048;
/// Hard bound for a question prompt.
pub const MAX_QUESTION_LEN: usize = 2048;
/// Hard bound for one answer choice.
pub const MAX_CHOICE_LEN: usize = 256;
/// Maximum number of answer choices retained on a question.
pub const MAX_CHOICES: usize = 16;
/// Maximum number of credential field metadata entries.
pub const MAX_FIELDS: usize = 32;
/// Hard bound for an origin or display site string.
pub const MAX_SITE_LEN: usize = 512;
/// Hard bound for a credential field key/type/label/hint.
pub const MAX_FIELD_TEXT_LEN: usize = 128;
/// Hard bound for an action scope key.
pub const MAX_SCOPE_LEN: usize = 512;
/// Mask used for a secret field hint. Never a credential value.
pub const SECRET_MASK: &str = "••••••••";

/// Returns `true` when `value` is a structurally valid identifier.
///
/// Identifiers are bounded ASCII tokens: letters, digits, `-`, `_`, `.`, `:`.
/// Whitespace, control characters and path separators are rejected so an id
/// can never smuggle text into logs or paths.
pub fn is_valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.chars().count() <= MAX_ID_LEN
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
}

macro_rules! string_id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Wraps an existing identifier string. Validation happens at the
            /// state-machine boundary via [`is_valid_id`].
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            /// Borrows the identifier.
            pub fn as_str(&self) -> &str {
                &self.0
            }

            /// Consumes the wrapper and returns the inner string.
            pub fn into_string(self) -> String {
                self.0
            }

            /// Returns `true` when the identifier satisfies [`is_valid_id`].
            pub fn is_valid(&self) -> bool {
                is_valid_id(&self.0)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_tuple(stringify!($name)).field(&self.0).finish()
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_owned())
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }
    };
}

string_id!(BrowserSessionId, "Persistent browser session identifier.");
string_id!(
    TaskId,
    "Task identifier associated with a browser activation."
);
string_id!(
    MessageId,
    "Unique message identifier for an event or command."
);
string_id!(RequestId, "Unique identifier for an auth request.");
string_id!(ActivationId, "Identifier for one operator activation.");
string_id!(ActionId, "Identifier for an action that needs approval.");
string_id!(ApprovalId, "Identifier for a pending approval ticket.");
string_id!(
    AgentId,
    "Agent identity string (`anvi`, `browser-operator`, `host`, `user`)."
);

impl AgentId {
    /// The Anvi supervisor agent identity.
    pub fn anvi() -> Self {
        Self("anvi".to_owned())
    }

    /// The browser operator agent identity.
    pub fn browser_operator() -> Self {
        Self("browser-operator".to_owned())
    }

    /// The trusted host runtime identity.
    pub fn host() -> Self {
        Self("host".to_owned())
    }

    /// The local user identity.
    pub fn user() -> Self {
        Self("user".to_owned())
    }
}

/// Truncates `input` to at most `max_chars` characters.
///
/// Truncation happens on a char boundary and appends `…`, so the returned
/// string is always at most `max_chars` characters long.
pub fn bound_text(input: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if input.chars().count() <= max_chars {
        return input.to_owned();
    }
    let mut out: String = input.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

const SECRET_KEYWORDS: &[&str] = &[
    "password",
    "passwd",
    "pwd",
    "passcode",
    "secret",
    "token",
    "api_key",
    "apikey",
    "api-key",
    "authorization",
    "cookie",
    "credential",
    "otp",
];

fn is_secret_delimiter(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            ',' | ';' | '&' | ')' | '}' | '<' | '>' | '|' | '"' | '\'' | '`' | '#' | '[' | ']'
        )
}

fn is_keyword_boundary(prev: Option<char>) -> bool {
    match prev {
        None => true,
        Some(c) => !c.is_alphanumeric(),
    }
}

fn redact_url_userinfo(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find("://") {
        out.push_str(&rest[..pos + 3]);
        let after = &rest[pos + 3..];
        let end = after
            .find(['/', '?', '#', '"', '\'', '<', '>'])
            .unwrap_or(after.len());
        let authority = &after[..end];
        if let Some(at) = authority.rfind('@') {
            out.push_str("[redacted]");
            out.push_str(&after[at..]);
        } else {
            out.push_str(authority);
            out.push_str(&after[end..]);
            rest = "";
            continue;
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

fn redact_bearer_tokens(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while cursor < input.len() {
        let Some(rel) = lower[cursor..].find("bearer") else {
            out.push_str(&input[cursor..]);
            break;
        };
        let start = cursor + rel;
        let prev = input[..start].chars().next_back();
        let next = input[start + "bearer".len()..].chars().next();
        if !is_keyword_boundary(prev) || next.is_some_and(|c| c.is_alphanumeric()) {
            out.push_str(&input[cursor..start + "bearer".len()]);
            cursor = start + "bearer".len();
            continue;
        }
        out.push_str(&input[cursor..start + "bearer".len()]);
        let mut j = start + "bearer".len();
        let bytes = input.as_bytes();
        while j < input.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
            out.push(bytes[j] as char);
            j += 1;
        }
        let value_start = j;
        while j < input.len() && !is_secret_delimiter(bytes[j] as char) {
            j += 1;
        }
        if j > value_start {
            let value = &input[value_start..j];
            if value.starts_with("[redacted]") {
                out.push_str(value);
            } else {
                out.push_str("[redacted]");
            }
        }
        cursor = j;
    }
    out
}

/// Removes common credential shapes from free text.
///
/// This is a defense-in-depth filter, not a permission boundary: credential
/// values are never represented in this protocol at all. The filter masks
/// `key=value` / `key: value` / JSON pairs for secret-like keywords, `Bearer`
/// tokens and `scheme://user:pass@host` userinfo.
pub fn redact_secrets(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }
    let pass1 = redact_url_userinfo(input);
    let pass2 = redact_bearer_tokens(&pass1);
    let lower = pass2.to_ascii_lowercase();
    let bytes = pass2.as_bytes();
    let mut out = String::with_capacity(pass2.len());
    let mut i = 0usize;
    while i < pass2.len() {
        let prev = pass2[..i].chars().next_back();
        let mut matched = false;
        for keyword in SECRET_KEYWORDS {
            if !lower[i..].starts_with(keyword) {
                continue;
            }
            if !is_keyword_boundary(prev) {
                continue;
            }
            let after_kw = i + keyword.len();
            let next_char = pass2[after_kw..].chars().next();
            if next_char.is_some_and(|c| c.is_alphanumeric()) {
                continue;
            }
            let mut j = after_kw;
            // Optional closing quote of a quoted key, then optional spacing,
            // then `:` or `=`.
            if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                j += 1;
            }
            while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                j += 1;
            }
            if j >= bytes.len() || !(bytes[j] == b':' || bytes[j] == b'=') {
                continue;
            }
            j += 1;
            while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                j += 1;
            }
            if j >= bytes.len() {
                continue;
            }
            let quote = match bytes[j] {
                b'"' => Some(b'"'),
                b'\'' => Some(b'\''),
                _ => None,
            };
            let (value_start, value_end, consumed_end) = if let Some(q) = quote {
                let start = j + 1;
                let mut k = start;
                while k < bytes.len() {
                    if bytes[k] == b'\\' && k + 1 < bytes.len() {
                        k += 2;
                        continue;
                    }
                    if bytes[k] == q {
                        break;
                    }
                    k += 1;
                }
                let end = k.min(bytes.len());
                let consumed = if k < bytes.len() { k + 1 } else { k };
                (start, end, consumed)
            } else {
                let start = j;
                let mut k = start;
                while k < bytes.len() {
                    let c = pass2[k..].chars().next().expect("char boundary");
                    if is_secret_delimiter(c) {
                        break;
                    }
                    k += c.len_utf8();
                }
                (start, k, k)
            };
            if value_end <= value_start {
                continue;
            }
            let value = &pass2[value_start..value_end];
            out.push_str(&pass2[i..value_start]);
            if value.starts_with("[redacted]") {
                out.push_str(value);
            } else {
                out.push_str("[redacted]");
            }
            out.push_str(&pass2[value_end..consumed_end]);
            i = consumed_end;
            matched = true;
            break;
        }
        if matched {
            continue;
        }
        let c = pass2[i..].chars().next().expect("char boundary");
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// Applies [`redact_secrets`] and then [`bound_text`].
pub fn redact_and_bound(input: &str, max_chars: usize) -> String {
    bound_text(&redact_secrets(input), max_chars)
}

/// Returns `true` when [`redact_secrets`] would change `input`.
pub fn contains_secret_marker(input: &str) -> bool {
    redact_secrets(input) != input
}

fn redact_opt(value: &Option<String>, max_chars: usize) -> Option<String> {
    value.as_ref().map(|text| redact_and_bound(text, max_chars))
}

/// Risk classification shared with the policy/approval hook.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskClass {
    /// Read-only observation or navigation.
    Read,
    /// A write with bounded blast radius.
    Write,
    /// Payment, deletion, external send, permission or credential change.
    SensitiveWrite,
}

/// Credential availability reported by the host credential broker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialState {
    /// No credential is stored for the origin.
    Missing,
    /// A saved credential exists and can be injected by the host.
    Available,
    /// The user supplied credentials in this session. Treated like
    /// [`CredentialState::Available`]: never re-prompt.
    UserSupplied,
    /// The stored credential was rejected; supervisor/user must decide.
    Rejected,
}

/// Page authentication state reported by the operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageAuthState {
    /// No login or verification UI detected.
    None,
    /// A login form was detected.
    LoginDetected,
    /// A captcha / MFA / email verification was detected.
    VerificationRequired,
}

/// Why the operator requires authentication collaboration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthRequiredReason {
    /// No usable credential is available for the origin.
    CredentialsMissing,
    /// The submitted credential was rejected by the site.
    CredentialsRejected,
    /// A captcha or second factor needs the user on the same page.
    VerificationRequired,
    /// The operator cannot proceed without a manual take-over.
    ManualTakeover,
}

/// Supervisor decision for a pending auth request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthDecisionKind {
    /// Host injects saved/us
    /// selected credentials; values never reach the operator.
    UseVault,
    /// Ask the user for credentials through the trusted UI credential card.
    AskUser,
    /// Ask the user to take over on the same persistent page.
    TakeOver,
    /// Cancel this activation while keeping the page/session open.
    Cancel,
}

/// Metadata for one credential input field. Never carries a value.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialFieldMeta {
    /// Stable field key observed in the page snapshot.
    pub key: String,
    /// Field type such as `text`, `password` or `email`. Accepts
    /// the frozen plan spelling `type` as a deserialize alias.
    #[serde(rename = "fieldType", alias = "type")]
    pub field_type: String,
    /// Human-readable label (bounded, redacted).
    pub label: String,
    /// Optional placeholder/placeholder. For secret fields this is
    /// always replaced by [`SECRET_MASK`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// Whether the site requires this field.
    pub required: bool,
    /// Whether the field is a secret input. Values for secret fields are
    /// injected only by the host credential broker.
    pub secret: bool,
}

impl CredentialFieldMeta {
    /// Creates field metadata with a redacted/bounded hint.
    pub fn new(
        key: impl Into<String>,
        field_type: impl Into<String>,
        label: impl Into<String>,
        hint: Option<String>,
        required: bool,
        secret: bool,
    ) -> Self {
        let mut meta = Self {
            key: key.into(),
            field_type: field_type.into(),
            label: label.into(),
            hint,
            required,
            secret,
        };
        sanitize_credential_field_meta(&mut meta);
        meta
    }
}

impl fmt::Debug for CredentialFieldMeta {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialFieldMeta")
            .field("key", &self.key)
            .field("field_type", &self.field_type)
            .field("label", &"<redacted>")
            .field("hint", &self.hint.as_ref().map(|_| "<redacted>"))
            .field("required", &self.required)
            .field("secret", &self.secret)
            .finish()
    }
}

/// Sanitizes credential metadata: bounds every string, redacts secret-like
/// text and forces secret field hints to [`SECRET_MASK`].
pub fn sanitize_credential_field_meta(meta: &mut CredentialFieldMeta) {
    meta.key = redact_and_bound(meta.key.trim(), MAX_FIELD_TEXT_LEN);
    meta.field_type = redact_and_bound(meta.field_type.trim(), MAX_FIELD_TEXT_LEN);
    meta.label = redact_and_bound(meta.label.trim(), MAX_FIELD_TEXT_LEN);
    meta.hint = meta.hint.take().map(|hint| {
        if meta.secret {
            SECRET_MASK.to_owned()
        } else {
            redact_and_bound(hint.trim(), MAX_FIELD_TEXT_LEN)
        }
    });
}

/// Operator → supervisor event payloads.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum OperatorEvent {
    /// Non-terminal progress report from the operator.
    Progress {
        /// What the operator is doing / just observed.
        detail: String,
        /// Optional plan step label.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        step: Option<String>,
        /// Current page URL, if relevant.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        /// Current page title, if relevant.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// Optional task id override.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task_id: Option<TaskId>,
    },
    /// Shared page observation responding to a `look/report` request. The
    /// state machine always forces `untrusted = true`.
    PageReport {
        /// Current URL (bounded, redacted).
        url: String,
        /// Current title (bounded, redacted).
        title: String,
        /// Bounded AX text summary; never input values or secrets.
        text_summary: String,
        /// Optional refs summary (descriptive metadata only).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refs_summary: Option<String>,
        /// Authentication state detected on the page.
        auth: PageAuthState,
        /// External page data is untrusted; the state machine forces this to
        /// `true` at ingress.
        untrusted: bool,
    },
    /// A question that waits for a correlated supervisor `Answer`.
    Question {
        /// Supervisor message id used to correlate the reply.
        message_id: MessageId,
        /// The question text.
        question: String,
        /// Optional choices.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        choices: Option<Vec<String>>,
        /// Optional context (bounded, redacted).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context: Option<String>,
    },
    /// Login/verification collaboration request. Metadata and field hints
    /// only; never credential values.
    AuthRequired {
        /// Correlates the request with supervisor decisions and host notices.
        request_id: RequestId,
        /// Page origin (scheme + host + optional port).
        origin: String,
        /// Display name of the site for the UI.
        display_site: String,
        /// Why authentication is needed.
        reason: AuthRequiredReason,
        /// Observed credential field metadata.
        fields: Vec<CredentialFieldMeta>,
        /// Optional operator note.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// A risky action needs a policy/user approval decision.
    ApprovalNeeded {
        /// Correlates the approval decision with the action.
        action_id: ActionId,
        /// Human-readable action summary.
        summary: String,
        /// Operator-declared risk; the host policy may only escalate it.
        risk: RiskClass,
        /// Scope key (origin/tool/destination) the approval binds to.
        scope_key: String,
        /// Redacted, bounded description of arguments.
        args_summary: String,
    },
    /// Terminal success for the current activation. Does not close the
    /// browser session or tab.
    Done {
        /// Summary of what was accomplished.
        summary: String,
    },
    /// Terminal blocked state for the current activation.
    Blocked {
        /// Why the activation is blocked.
        reason: String,
    },
    /// Terminal failure for the current activation.
    Failed {
        /// Why the activation failed.
        reason: String,
    },
}

impl fmt::Debug for OperatorEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OperatorEvent::Progress {
                detail,
                step,
                url,
                title,
                task_id,
            } => f
                .debug_struct("Progress")
                .field(
                    "detail",
                    &format_args!("<redacted {} chars>", detail.chars().count()),
                )
                .field("step", &step.as_ref().map(|_| "<redacted>"))
                .field("url", &url.as_ref().map(|_| "<redacted>"))
                .field("title", &title.as_ref().map(|_| "<redacted>"))
                .field("task_id", task_id)
                .finish(),
            OperatorEvent::PageReport {
                url,
                title,
                text_summary,
                refs_summary,
                auth,
                untrusted,
            } => f
                .debug_struct("PageReport")
                .field(
                    "url",
                    &format_args!("<redacted {} chars>", url.chars().count()),
                )
                .field(
                    "title",
                    &format_args!("<redacted {} chars>", title.chars().count()),
                )
                .field(
                    "text_summary",
                    &format_args!("<redacted {} chars>", text_summary.chars().count()),
                )
                .field("refs_summary", &refs_summary.as_ref().map(|_| "<redacted>"))
                .field("auth", auth)
                .field("untrusted", untrusted)
                .finish(),
            OperatorEvent::Question {
                message_id,
                question,
                choices,
                context,
            } => f
                .debug_struct("Question")
                .field("message_id", message_id)
                .field(
                    "question",
                    &format_args!("<redacted {} chars>", question.chars().count()),
                )
                .field(
                    "choices",
                    &choices
                        .as_ref()
                        .map(|c| format!("<{} redacted choices>", c.len())),
                )
                .field("context", &context.as_ref().map(|_| "<redacted>"))
                .finish(),
            OperatorEvent::AuthRequired {
                request_id,
                origin: _,
                display_site: _,
                reason,
                fields,
                message,
            } => f
                .debug_struct("AuthRequired")
                .field("request_id", request_id)
                .field("origin", &"<redacted>")
                .field("display_site", &"<redacted>")
                .field("reason", reason)
                .field("fields", fields)
                .field("message", &message.as_ref().map(|_| "<redacted>"))
                .finish(),
            OperatorEvent::ApprovalNeeded {
                action_id,
                summary: _,
                risk,
                scope_key: _,
                args_summary: _,
            } => f
                .debug_struct("ApprovalNeeded")
                .field("action_id", action_id)
                .field("summary", &"<redacted>")
                .field("risk", risk)
                .field("scope_key", &"<redacted>")
                .field("args_summary", &"<redacted>")
                .finish(),
            OperatorEvent::Done { summary } => f
                .debug_struct("Done")
                .field(
                    "summary",
                    &format_args!("<redacted {} chars>", summary.chars().count()),
                )
                .finish(),
            OperatorEvent::Blocked { reason } => f
                .debug_struct("Blocked")
                .field(
                    "reason",
                    &format_args!("<redacted {} chars>", reason.chars().count()),
                )
                .finish(),
            OperatorEvent::Failed { reason } => f
                .debug_struct("Failed")
                .field(
                    "reason",
                    &format_args!("<redacted {} chars>", reason.chars().count()),
                )
                .finish(),
        }
    }
}

/// Sanitizes an operator event in place: redacts + bounds every free-text
/// field, truncates bounded collections, masks secret field hints and forces
/// `PageReport.untrusted = true`.
pub fn sanitize_operator_event(event: &mut OperatorEvent) {
    match event {
        OperatorEvent::Progress {
            detail,
            step,
            url,
            title,
            ..
        } => {
            *detail = redact_and_bound(detail, MAX_DETAIL_LEN);
            *step = redact_opt(step, MAX_DETAIL_LEN);
            *url = redact_opt(url, MAX_URL_LEN);
            *title = redact_opt(title, MAX_TITLE_LEN);
        }
        OperatorEvent::PageReport {
            url,
            title,
            text_summary,
            refs_summary,
            untrusted,
            ..
        } => {
            *url = redact_and_bound(url, MAX_URL_LEN);
            *title = redact_and_bound(title, MAX_TITLE_LEN);
            *text_summary = redact_and_bound(text_summary, MAX_TEXT_LEN);
            *refs_summary = redact_opt(refs_summary, MAX_SUMMARY_LEN);
            *untrusted = true;
        }
        OperatorEvent::Question {
            question,
            choices,
            context,
            ..
        } => {
            *question = redact_and_bound(question, MAX_QUESTION_LEN);
            if let Some(choices) = choices {
                choices.truncate(MAX_CHOICES);
                for choice in choices {
                    *choice = redact_and_bound(choice, MAX_CHOICE_LEN);
                }
            }
            *context = redact_opt(context, MAX_TEXT_LEN);
        }
        OperatorEvent::AuthRequired {
            origin,
            display_site,
            fields,
            message,
            ..
        } => {
            *origin = redact_and_bound(origin.trim(), MAX_SITE_LEN);
            *display_site = redact_and_bound(display_site.trim(), MAX_SITE_LEN);
            fields.truncate(MAX_FIELDS);
            for field in fields {
                sanitize_credential_field_meta(field);
            }
            *message = redact_opt(message, MAX_SUMMARY_LEN);
        }
        OperatorEvent::ApprovalNeeded {
            summary,
            scope_key,
            args_summary,
            ..
        } => {
            *summary = redact_and_bound(summary, MAX_SUMMARY_LEN);
            *scope_key = redact_and_bound(scope_key, MAX_SCOPE_LEN);
            *args_summary = redact_and_bound(args_summary, MAX_SUMMARY_LEN);
        }
        OperatorEvent::Done { summary } => {
            *summary = redact_and_bound(summary, MAX_TEXT_LEN);
        }
        OperatorEvent::Blocked { reason } | OperatorEvent::Failed { reason } => {
            *reason = redact_and_bound(reason, MAX_REASON_LEN);
        }
    }
}

/// Supervisor → operator commands.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum SupervisorCommand {
    /// Continue the current goal; optional extra instruction.
    Continue {
        /// Optional follow-up instruction.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instruction: Option<String>,
    },
    /// Add context/constraints while the operator keeps working.
    Steer {
        /// Steering instruction.
        instruction: String,
    },
    /// Correlated answer to a pending question.
    Answer {
        /// Question message id.
        message_id: MessageId,
        /// Answer text.
        text: String,
    },
    /// Decision for a pending auth request.
    AuthDecision {
        /// Auth request id.
        request_id: RequestId,
        /// Chosen decision.
        decision: AuthDecisionKind,
        /// Optional note.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// Stop the current activation; keep the session/page open.
    Stop {
        /// Optional stop reason.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

impl fmt::Debug for SupervisorCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SupervisorCommand::Continue { instruction } => f
                .debug_struct("Continue")
                .field("instruction", &instruction.as_ref().map(|_| "<redacted>"))
                .finish(),
            SupervisorCommand::Steer { instruction } => f
                .debug_struct("Steer")
                .field(
                    "instruction",
                    &format_args!("<redacted {} chars>", instruction.chars().count()),
                )
                .finish(),
            SupervisorCommand::Answer { message_id, text } => f
                .debug_struct("Answer")
                .field("message_id", message_id)
                .field(
                    "text",
                    &format_args!("<redacted {} chars>", text.chars().count()),
                )
                .finish(),
            SupervisorCommand::AuthDecision {
                request_id,
                decision,
                note,
            } => f
                .debug_struct("AuthDecision")
                .field("request_id", request_id)
                .field("decision", decision)
                .field("note", &note.as_ref().map(|_| "<redacted>"))
                .finish(),
            SupervisorCommand::Stop { reason } => f
                .debug_struct("Stop")
                .field("reason", &reason.as_ref().map(|_| "<redacted>"))
                .finish(),
        }
    }
}

/// Sanitizes a supervisor command in place.
pub fn sanitize_supervisor_command(command: &mut SupervisorCommand) {
    match command {
        SupervisorCommand::Continue { instruction } => {
            *instruction = redact_opt(instruction, MAX_INSTRUCTION_LEN);
        }
        SupervisorCommand::Steer { instruction } => {
            *instruction = redact_and_bound(instruction, MAX_INSTRUCTION_LEN);
        }
        SupervisorCommand::Answer { text, .. } => {
            *text = redact_and_bound(text, MAX_TEXT_LEN);
        }
        SupervisorCommand::AuthDecision { note, .. } => {
            *note = redact_opt(note, MAX_SUMMARY_LEN);
        }
        SupervisorCommand::Stop { reason } => {
            *reason = redact_opt(reason, MAX_REASON_LEN);
        }
    }
}

/// Host credential notification delivered to the operator. Internal to the
/// operator; carries only field names/status, never values.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum HostCredentialNotice {
    /// The host injected the saved credential into the page. `fields_filled`
    /// lists field keys, never values.
    CredentialFilled {
        /// Auth request id.
        request_id: RequestId,
        /// Origin where the fill happened.
        origin: String,
        /// Field keys that were filled.
        fields_filled: Vec<String>,
    },
    /// The saved credential could not be injected.
    CredentialUnavailable {
        /// Auth request id.
        request_id: RequestId,
        /// Origin where the fill was attempted.
        origin: String,
        /// Current credential state.
        state: CredentialState,
    },
    /// The site rejected the injected credential.
    CredentialRejected {
        /// Auth request id.
        request_id: RequestId,
        /// Origin where the rejection was observed.
        origin: String,
    },
    /// The page requires the user to complete verification on the same page.
    VerificationRequired {
        /// Auth request id.
        request_id: RequestId,
        /// Origin where verification is needed.
        origin: String,
        /// Optional verification field metadata (never values).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fields: Option<Vec<CredentialFieldMeta>>,
    },
}

impl fmt::Debug for HostCredentialNotice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HostCredentialNotice::CredentialFilled {
                request_id,
                fields_filled,
                ..
            } => f
                .debug_struct("CredentialFilled")
                .field("request_id", request_id)
                .field("origin", &"<redacted>")
                .field("fields_filled", fields_filled)
                .finish(),
            HostCredentialNotice::CredentialUnavailable {
                request_id, state, ..
            } => f
                .debug_struct("CredentialUnavailable")
                .field("request_id", request_id)
                .field("origin", &"<redacted>")
                .field("state", state)
                .finish(),
            HostCredentialNotice::CredentialRejected { request_id, .. } => f
                .debug_struct("CredentialRejected")
                .field("request_id", request_id)
                .field("origin", &"<redacted>")
                .finish(),
            HostCredentialNotice::VerificationRequired {
                request_id, fields, ..
            } => f
                .debug_struct("VerificationRequired")
                .field("request_id", request_id)
                .field("origin", &"<redacted>")
                .field("fields", fields)
                .finish(),
        }
    }
}

/// Sanitizes a host credential notice in place.
pub fn sanitize_host_credential_notice(notice: &mut HostCredentialNotice) {
    match notice {
        HostCredentialNotice::CredentialFilled {
            origin,
            fields_filled,
            ..
        } => {
            *origin = redact_and_bound(origin.trim(), MAX_SITE_LEN);
            fields_filled.truncate(MAX_FIELDS);
            for field in fields_filled {
                *field = redact_and_bound(field.trim(), MAX_FIELD_TEXT_LEN);
            }
        }
        HostCredentialNotice::CredentialUnavailable { origin, .. }
        | HostCredentialNotice::CredentialRejected { origin, .. } => {
            *origin = redact_and_bound(origin.trim(), MAX_SITE_LEN);
        }
        HostCredentialNotice::VerificationRequired { origin, fields, .. } => {
            *origin = redact_and_bound(origin.trim(), MAX_SITE_LEN);
            if let Some(fields) = fields {
                fields.truncate(MAX_FIELDS);
                for field in fields {
                    sanitize_credential_field_meta(field);
                }
            }
        }
    }
}

/// Envelope for events/messages exchanged between session participants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEnvelope<T> {
    /// Unique message id, generated by the state machine for events.
    pub id: MessageId,
    /// Monotonic per-session sequence number.
    pub seq: u64,
    /// Logical/clock timestamp in milliseconds.
    pub at: u64,
    /// Which agent emitted the message.
    pub agent: AgentId,
    /// Task id associated with the current activation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<TaskId>,
    /// Session id this message belongs to.
    pub session_id: BrowserSessionId,
    /// Activation id this message belongs to, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation_id: Option<ActivationId>,
    /// Whether the payload carries untrusted external content.
    pub untrusted: bool,
    /// Typed payload.
    pub payload: T,
}

/// Envelope for operator → supervisor events.
pub type OperatorEventEnvelope = SessionEnvelope<OperatorEvent>;
/// Envelope for supervisor → operator commands.
pub type SupervisorCommandEnvelope = SessionEnvelope<SupervisorCommand>;
/// Envelope for host → operator credential notices.
pub type HostCredentialNoticeEnvelope = SessionEnvelope<HostCredentialNotice>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_validate_structure() {
        assert!(is_valid_id("default"));
        assert!(is_valid_id("subagent:researcher-1"));
        assert!(is_valid_id("msg.42"));
        assert!(!is_valid_id(""));
        assert!(!is_valid_id("bad id"));
        assert!(!is_valid_id("bad\nid"));
        assert!(!is_valid_id(&"x".repeat(MAX_ID_LEN + 1)));
        assert!(is_valid_id(&"x".repeat(MAX_ID_LEN)));
        assert!(BrowserSessionId::from("default").is_valid());
    }

    #[test]
    fn bound_text_truncates_on_char_boundary() {
        let text = "a".repeat(10);
        assert_eq!(bound_text(&text, 5), "aaaa…");
        assert_eq!(bound_text(&text, 5).chars().count(), 5);
        assert_eq!(bound_text(&text, 10), text);
        assert_eq!(bound_text("héllo", 3), "hé…");
        assert_eq!(bound_text("anything", 0), "");
    }

    #[test]
    fn redaction_masks_common_secret_shapes() {
        let sentinel = "SENTINEL_SECRET_PW_9f3a";
        let cases = [
            format!("password={sentinel}"),
            format!("pwd: {sentinel}"),
            format!("{{\"password\":\"{sentinel}\"}}"),
            format!("Authorization: Bearer {sentinel}"),
            format!("https://user:{sentinel}@example.test/login"),
            format!("https://example.test/?token={sentinel}&page=1"),
            format!("prefix api_key={sentinel} suffix"),
            format!("X-API-KEY: {sentinel}"),
            format!("secret='{sentinel}'"),
            format!("SENTINEL_SECRET={sentinel}"),
        ];
        for case in cases {
            let redacted = redact_secrets(&case);
            assert!(
                !redacted.contains(sentinel),
                "case leaked: {case} -> {redacted}"
            );
            assert!(
                redacted.contains("[redacted]"),
                "case not redacted: {case} -> {redacted}"
            );
        }
        assert_eq!(redact_secrets("plain text"), "plain text");
        assert_eq!(redact_secrets("a token bucket"), "a token bucket");
        let once = redact_secrets(&format!("password={sentinel}"));
        assert_eq!(redact_secrets(&once), once, "redaction is idempotent");
    }

    #[test]
    fn page_report_wire_shape_and_untrusted_force() {
        let mut event = OperatorEvent::PageReport {
            url: "https://example.test/".into(),
            title: "Example".into(),
            text_summary: "hello".into(),
            refs_summary: None,
            auth: PageAuthState::LoginDetected,
            untrusted: false,
        };
        sanitize_operator_event(&mut event);
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["kind"], "page_report");
        assert_eq!(value["textSummary"], "hello");
        assert_eq!(value["auth"], "login_detected");
        assert_eq!(value["untrusted"], true);
        assert!(value.get("refsSummary").is_none());
        let decoded: OperatorEvent = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, event);
    }

    #[test]
    fn auth_and_command_wire_shapes() {
        let required = OperatorEvent::AuthRequired {
            request_id: RequestId::from("req-1"),
            origin: "https://example.test".into(),
            display_site: "Example".into(),
            reason: AuthRequiredReason::CredentialsMissing,
            fields: vec![CredentialFieldMeta::new(
                "password",
                "password",
                "Password",
                Some("Enter password".into()),
                true,
                true,
            )],
            message: None,
        };
        let value = serde_json::to_value(&required).unwrap();
        assert_eq!(value["kind"], "auth_required");
        assert_eq!(value["reason"], "credentials_missing");
        assert_eq!(value["fields"][0]["fieldType"], "password");
        assert_eq!(value["fields"][0]["hint"], SECRET_MASK);

        let decision = SupervisorCommand::AuthDecision {
            request_id: RequestId::from("req-1"),
            decision: AuthDecisionKind::UseVault,
            note: None,
        };
        let value = serde_json::to_value(&decision).unwrap();
        assert_eq!(value["kind"], "auth_decision");
        assert_eq!(value["decision"], "use_vault");
        assert_eq!(value["requestId"], "req-1");

        let notice = HostCredentialNotice::CredentialFilled {
            request_id: RequestId::from("req-1"),
            origin: "https://example.test".into(),
            fields_filled: vec!["username".into(), "password".into()],
        };
        let value = serde_json::to_value(&notice).unwrap();
        assert_eq!(value["kind"], "credential_filled");
        assert_eq!(value["fieldsFilled"][1], "password");
    }

    #[test]
    fn credential_field_meta_accepts_plan_type_alias() {
        let raw =
            r#"{"key":"email","type":"email","label":"Email","required":true,"secret":false}"#;
        let meta: CredentialFieldMeta = serde_json::from_str(raw).unwrap();
        assert_eq!(meta.field_type, "email");
        let encoded = serde_json::to_value(&meta).unwrap();
        assert_eq!(encoded["fieldType"], "email");
        assert!(encoded.get("hint").is_none());
    }

    #[test]
    fn envelope_is_camel_case() {
        let env = OperatorEventEnvelope {
            id: MessageId::from("msg-1"),
            seq: 1,
            at: 10,
            agent: AgentId::browser_operator(),
            task_id: Some(TaskId::from("task-1")),
            session_id: BrowserSessionId::from("default"),
            activation_id: Some(ActivationId::from("activation-1")),
            untrusted: true,
            payload: OperatorEvent::Done {
                summary: "done".into(),
            },
        };
        let value = serde_json::to_value(&env).unwrap();
        assert_eq!(value["sessionId"], "default");
        assert_eq!(value["taskId"], "task-1");
        assert_eq!(value["activationId"], "activation-1");
        assert_eq!(value["agent"], "browser-operator");
        assert_eq!(value["payload"]["kind"], "done");
        let decoded: OperatorEventEnvelope = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, env);
    }
}
