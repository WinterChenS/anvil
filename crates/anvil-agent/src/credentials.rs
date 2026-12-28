//! Credential broker contract and a reference in-memory implementation.
//!
//! Models, events, audit entries, tool results and the UI timeline never see
//! credential values. They only receive [`CredentialStatus`] (origin, display
//! site, state) and [`FillOutcome`] (field keys that were filled, or a reason
//! code). Values live inside [`SecretString`] / [`CredentialSecrets`], which
//! deliberately do not implement `Serialize` or leak through `Debug`.
//!
//! The production host adapter (ARCH-03) wraps the encrypted catalog store and
//! injects values into the owned browser page inside the host process. This
//! crate provides the trait, the safe wire types and an in-memory reference
//! broker used by tests and fakes.

use std::collections::BTreeMap;
use std::fmt::{Debug, Formatter};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::clock::{Clock, SystemClock};
use crate::error::{Error, Result};
use crate::policy::Grant;
use crate::redact::{self, MAX_ID_BYTES, has_control_chars};

/// Maximum bytes for a normalized origin.
pub const MAX_ORIGIN_BYTES: usize = 512;
/// Maximum bytes for a field key.
pub const MAX_FIELD_KEY_BYTES: usize = 64;
/// Maximum bytes for a field type label.
pub const MAX_FIELD_TYPE_BYTES: usize = 32;
/// Maximum bytes for a human-readable field label/placeholder.
pub const MAX_FIELD_LABEL_BYTES: usize = 128;
/// Maximum fields in one credential form/secret set.
pub const MAX_CREDENTIAL_FIELDS: usize = 16;
/// Maximum bytes for one secret value (in memory only).
pub const MAX_SECRET_BYTES: usize = 4 * 1024;
/// Maximum distinct origins tracked by one broker instance.
pub const MAX_CREDENTIAL_ORIGINS: usize = 128;

/// Credential state for one origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialState {
    /// No credentials stored for the origin.
    Missing,
    /// Vault credentials imported/available without a prompt.
    Available,
    /// Credentials explicitly supplied by the user (safe card or inline).
    UserSupplied,
    /// The site rejected the stored credentials; an update is required.
    Rejected,
}

impl CredentialState {
    /// Wire label.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Available => "available",
            Self::UserSupplied => "user_supplied",
            Self::Rejected => "rejected",
        }
    }

    /// True when reusable credentials exist (`available` or `user_supplied`).
    /// These states must never trigger a "please enter credentials" card.
    #[must_use]
    pub fn has_saved_credentials(self) -> bool {
        matches!(self, Self::Available | Self::UserSupplied)
    }
}

/// Safe, serializable credential status. Never carries a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialStatus {
    /// Normalized origin (`scheme://host[:port]`, lowercase).
    pub origin: String,
    /// Human-readable site portion (host[:port]).
    pub display_site: String,
    /// Current state.
    pub state: CredentialState,
    /// Clock timestamp of the last state change, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<u64>,
}

impl CredentialStatus {
    /// True when saved credentials can be reused without prompting.
    #[must_use]
    pub fn has_saved_credentials(&self) -> bool {
        self.state.has_saved_credentials()
    }

    /// True when the host should request user input before filling.
    #[must_use]
    pub fn needs_user_input(&self) -> bool {
        !self.has_saved_credentials()
    }
}

/// Metadata observed for one login field. Never carries a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialFieldMeta {
    /// Stable field key (for example `username` or `password`).
    pub key: String,
    /// Input type / semantic hint (`text`, `email`, `password`, ...).
    pub field_type: String,
    /// Human-readable label (safe to show in UI).
    pub label: String,
    /// Optional placeholder text observed on the page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    /// Whether the page marks the field required.
    #[serde(default)]
    pub required: bool,
    /// Whether the field value is a secret (must never enter events/models).
    #[serde(default)]
    pub secret: bool,
}

impl CredentialFieldMeta {
    /// Validate and bound field metadata.
    pub fn new(
        key: &str,
        field_type: &str,
        label: &str,
        required: bool,
        secret: bool,
    ) -> Result<Self> {
        let key = normalize_field_key(key)?;
        let field_type = normalize_field_type(field_type)?;
        let label = redact::sanitize_inline(label, MAX_FIELD_LABEL_BYTES);
        let meta = Self {
            key,
            field_type,
            label,
            placeholder: None,
            required,
            secret,
        };
        meta.validate()?;
        Ok(meta)
    }

    /// Attach bounded placeholder text.
    #[must_use]
    pub fn with_placeholder(mut self, placeholder: &str) -> Self {
        let cleaned = redact::sanitize_inline(placeholder, MAX_FIELD_LABEL_BYTES);
        self.placeholder = if cleaned.trim().is_empty() {
            None
        } else {
            Some(cleaned.trim().to_string())
        };
        self
    }

    /// Validate identifiers and bounds.
    pub fn validate(&self) -> Result<()> {
        let _ = normalize_field_key(&self.key)?;
        let _ = normalize_field_type(&self.field_type)?;
        if self.label.len() > MAX_FIELD_LABEL_BYTES || has_control_chars(&self.label) {
            return Err(Error::Invalid(
                "credential field label is over budget or contains control characters".to_string(),
            ));
        }
        if let Some(placeholder) = &self.placeholder
            && (placeholder.len() > MAX_FIELD_LABEL_BYTES || has_control_chars(placeholder))
        {
            return Err(Error::Invalid(
                "credential field placeholder is over budget or contains control characters"
                    .to_string(),
            ));
        }
        Ok(())
    }
}

fn normalize_field_key(key: &str) -> Result<String> {
    let trimmed = key.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_FIELD_KEY_BYTES {
        return Err(Error::Invalid(format!(
            "credential field key must be 1..={MAX_FIELD_KEY_BYTES} bytes"
        )));
    }
    if trimmed
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err(Error::Invalid(
            "credential field key must not contain whitespace or control characters".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

fn normalize_field_type(field_type: &str) -> Result<String> {
    let trimmed = field_type.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_FIELD_TYPE_BYTES {
        return Err(Error::Invalid(format!(
            "credential field type must be 1..={MAX_FIELD_TYPE_BYTES} bytes"
        )));
    }
    if !trimmed.chars().all(|character| {
        character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.' | ':')
    }) {
        return Err(Error::Invalid(
            "credential field type may contain only ASCII letters, digits, '-', '_', '.' and ':'"
                .to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

/// A secret value that never serializes and redacts its `Debug` output.
///
/// `expose_secret` is intended for host-only injection code inside the trusted
/// process; callers must never log, serialize, or forward its result to a
/// model, event, audit entry or tool result. Values are accepted as-is from the
/// trusted UI. ([`SecretString`] does not implement `Serialize` or `Display`.)
#[derive(Clone)]
pub struct SecretString(String);

impl SecretString {
    /// Wrap a secret value.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Host-only access to the raw value. Never log or serialize the result.
    #[must_use]
    pub fn expose_secret(&self) -> &str {
        &self.0
    }

    /// True when the value is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Length of the value in bytes.
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.0.len()
    }
}

impl Debug for SecretString {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SecretString([redacted])")
    }
}

/// Bounded set of secret fields. Does not implement `Serialize`; its `Debug`
/// output lists field keys only.
#[derive(Clone, Default)]
pub struct CredentialSecrets {
    fields: BTreeMap<String, SecretString>,
}

impl CredentialSecrets {
    /// Empty secret set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert one field. Rejects empty, oversized or too many values.
    pub fn insert(&mut self, key: &str, value: SecretString) -> Result<()> {
        let key = normalize_field_key(key)?;
        if value.is_empty() {
            return Err(Error::Invalid(
                "credential value must not be empty".to_string(),
            ));
        }
        if value.byte_len() > MAX_SECRET_BYTES {
            return Err(Error::Bounded(format!(
                "credential value exceeds {MAX_SECRET_BYTES} bytes"
            )));
        }
        if !self.fields.contains_key(&key) && self.fields.len() >= MAX_CREDENTIAL_FIELDS {
            return Err(Error::Bounded(format!(
                "credential set exceeds {MAX_CREDENTIAL_FIELDS} fields"
            )));
        }
        self.fields.insert(key, value);
        Ok(())
    }

    /// Build a secret set from `(key, value)` pairs.
    pub fn from_pairs<I, K>(pairs: I) -> Result<Self>
    where
        I: IntoIterator<Item = (K, SecretString)>,
        K: AsRef<str>,
    {
        let mut secrets = Self::new();
        for (key, value) in pairs {
            secrets.insert(key.as_ref(), value)?;
        }
        Ok(secrets)
    }

    /// Field keys, sorted.
    #[must_use]
    pub fn keys(&self) -> Vec<String> {
        self.fields.keys().cloned().collect()
    }

    /// Number of stored fields.
    #[must_use]
    pub fn len(&self) -> usize {
        self.fields.len()
    }

    /// True when no fields are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// Whether a key exists.
    #[must_use]
    pub fn contains(&self, key: &str) -> bool {
        self.fields.contains_key(key.trim())
    }

    /// Host-only access to a secret value.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&SecretString> {
        self.fields.get(key.trim())
    }
}

impl Debug for CredentialSecrets {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CredentialSecrets")
            .field("keys", &self.fields.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// Result of a host-internal credential fill attempt. Carries field keys,
/// never values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "outcome",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum FillOutcome {
    Filled { fields_filled: Vec<String> },
    VerificationRequired,
    Rejected,
    Unavailable { reason_code: String },
}

impl FillOutcome {
    /// Build a `Filled` outcome, bounding field keys.
    #[must_use]
    pub fn filled(fields_filled: Vec<String>) -> Self {
        let cleaned: Vec<String> = fields_filled
            .into_iter()
            .take(MAX_CREDENTIAL_FIELDS)
            .map(|key| redact::sanitize_inline(key.trim(), MAX_FIELD_KEY_BYTES))
            .filter(|key| !key.is_empty())
            .collect();
        Self::Filled {
            fields_filled: cleaned,
        }
    }

    /// Build an `Unavailable` outcome with a stable reason code.
    #[must_use]
    pub fn unavailable(reason_code: &str) -> Self {
        let reason_code = redact::sanitize_inline(reason_code, MAX_FIELD_TYPE_BYTES);
        Self::Unavailable {
            reason_code: if reason_code.is_empty() {
                "unavailable".to_string()
            } else {
                reason_code
            },
        }
    }
}

/// Credential broker contract. Values only move through
/// [`CredentialBroker::store_user_credentials`] and host-internal fill code;
/// every public result is value-free.
pub trait CredentialBroker {
    /// Current status for `origin`; unknown origins are `Missing`. Never
    /// includes a value.
    fn status(&self, origin: &str) -> Result<CredentialStatus>;
    /// Store credentials supplied by the trusted user interface. Marks the
    /// origin `user_supplied`.
    fn store_user_credentials(
        &mut self,
        origin: &str,
        secrets: CredentialSecrets,
    ) -> Result<CredentialStatus>;
    /// Fill saved credentials into the observed login fields inside the host.
    /// The returned [`FillOutcome`] lists only field keys; values never cross
    /// this boundary. An optional policy grant is checked for expiry.
    fn fill_saved_login(
        &mut self,
        origin: &str,
        request_id: &str,
        fields: &[CredentialFieldMeta],
        grant: Option<&Grant>,
    ) -> Result<FillOutcome>;
    /// Mark the stored credentials for `origin` as rejected by the site and
    /// clear the stored values.
    fn mark_rejected(&mut self, origin: &str) -> Result<CredentialStatus>;
}

/// Normalize an origin to lowercase `scheme://host[:port]` with path/query/
/// fragment stripped. Rejects embedded userinfo (`@`) so credentials can never
/// be smuggled through an origin string.
pub fn normalize_origin(origin: &str) -> Result<String> {
    if has_control_chars(origin) {
        return Err(Error::Rejected(
            "origin contains control characters".to_string(),
        ));
    }
    let trimmed = origin.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_ORIGIN_BYTES {
        return Err(Error::Invalid(format!(
            "origin must be 1..={MAX_ORIGIN_BYTES} bytes"
        )));
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err(Error::Invalid(
            "origin must include a scheme:// prefix".to_string(),
        ));
    };
    if scheme.is_empty()
        || !scheme.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.')
        })
    {
        return Err(Error::Invalid(
            "origin scheme contains invalid characters".to_string(),
        ));
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest).trim();
    if authority.is_empty() {
        return Err(Error::Invalid("origin must include a host".to_string()));
    }
    if authority.contains('@') {
        return Err(Error::Rejected(
            "origin must not embed userinfo or credentials".to_string(),
        ));
    }
    if authority.chars().any(char::is_whitespace) {
        return Err(Error::Invalid(
            "origin authority must not contain whitespace".to_string(),
        ));
    }
    let normalized = format!(
        "{}://{}",
        scheme.to_ascii_lowercase(),
        authority.to_ascii_lowercase()
    );
    if normalized.len() > MAX_ORIGIN_BYTES {
        return Err(Error::Bounded(format!(
            "normalized origin exceeds {MAX_ORIGIN_BYTES} bytes"
        )));
    }
    Ok(normalized)
}

/// Derive the displayable site (host[:port]) from a normalized origin.
#[must_use]
pub fn display_site_from_origin(origin: &str) -> String {
    let host = origin
        .split_once("://")
        .map_or(origin, |(_, rest)| rest)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(origin);
    redact::sanitize_inline(host, 200)
}

#[derive(Debug, Clone)]
struct CredentialEntry {
    state: CredentialState,
    secrets: Option<CredentialSecrets>,
    display_site: String,
    updated_at: Option<u64>,
    verification_required: bool,
}

/// Reference in-memory credential broker for tests and fake hosts.
///
/// Stores secrets in process memory only; its `Debug` implementation prints
/// only the number of tracked origins. Not intended as production storage.
pub struct InMemoryCredentialBroker {
    clock: Arc<dyn Clock>,
    entries: BTreeMap<String, CredentialEntry>,
    max_origins: usize,
}

impl Debug for InMemoryCredentialBroker {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("InMemoryCredentialBroker")
            .field("origins", &self.entries.len())
            .finish()
    }
}

impl InMemoryCredentialBroker {
    /// Broker on `clock` with the default origin cap.
    #[must_use]
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self::with_max_origins(clock, MAX_CREDENTIAL_ORIGINS)
    }

    /// Broker on the system clock.
    #[must_use]
    pub fn system() -> Self {
        Self::new(Arc::new(SystemClock))
    }

    /// Broker with a tighter origin cap (clamped to 1..=`MAX_CREDENTIAL_ORIGINS`).
    #[must_use]
    pub fn with_max_origins(clock: Arc<dyn Clock>, max_origins: usize) -> Self {
        Self {
            clock,
            entries: BTreeMap::new(),
            max_origins: max_origins.clamp(1, MAX_CREDENTIAL_ORIGINS),
        }
    }

    fn status_for(origin: &str, entry: Option<&CredentialEntry>) -> CredentialStatus {
        match entry {
            Some(entry) => CredentialStatus {
                origin: origin.to_string(),
                display_site: entry.display_site.clone(),
                state: entry.state,
                updated_at: entry.updated_at,
            },
            None => CredentialStatus {
                origin: origin.to_string(),
                display_site: display_site_from_origin(origin),
                state: CredentialState::Missing,
                updated_at: None,
            },
        }
    }

    /// Convenience: does this origin have reusable credentials?
    pub fn has_credentials(&self, origin: &str) -> Result<bool> {
        let key = normalize_origin(origin)?;
        Ok(self
            .entries
            .get(&key)
            .is_some_and(|entry| entry.state.has_saved_credentials()))
    }

    fn store_with_state(
        &mut self,
        origin: &str,
        secrets: CredentialSecrets,
        state: CredentialState,
    ) -> Result<CredentialStatus> {
        let key = normalize_origin(origin)?;
        if secrets.is_empty() {
            return Err(Error::Invalid(
                "credential set must contain at least one field".to_string(),
            ));
        }
        if !self.entries.contains_key(&key) && self.entries.len() >= self.max_origins {
            return Err(Error::Bounded(format!(
                "credential broker is limited to {} origins",
                self.max_origins
            )));
        }
        let now = self.clock.now_ms();
        let display_site = display_site_from_origin(&key);
        let entry = CredentialEntry {
            state,
            secrets: Some(secrets),
            display_site,
            updated_at: Some(now),
            verification_required: false,
        };
        self.entries.insert(key.clone(), entry);
        Ok(Self::status_for(&key, self.entries.get(&key)))
    }

    /// Import vault credentials without a user prompt (state `available`).
    pub fn mark_available(
        &mut self,
        origin: &str,
        secrets: CredentialSecrets,
    ) -> Result<CredentialStatus> {
        self.store_with_state(origin, secrets, CredentialState::Available)
    }

    /// Mark the origin as requiring an interactive verification (captcha/2FA)
    /// before credentials may be filled again.
    pub fn set_verification_required(
        &mut self,
        origin: &str,
        required: bool,
    ) -> Result<CredentialStatus> {
        let key = normalize_origin(origin)?;
        let now = self.clock.now_ms();
        let entry = self
            .entries
            .get_mut(&key)
            .ok_or_else(|| Error::NotFound(format!("no credentials stored for {key}")))?;
        entry.verification_required = required;
        entry.updated_at = Some(now);
        Ok(Self::status_for(&key, self.entries.get(&key)))
    }

    /// Whether interactive verification is currently required for `origin`.
    pub fn is_verification_required(&self, origin: &str) -> Result<bool> {
        let key = normalize_origin(origin)?;
        Ok(self
            .entries
            .get(&key)
            .is_some_and(|entry| entry.verification_required))
    }
}

impl CredentialBroker for InMemoryCredentialBroker {
    fn status(&self, origin: &str) -> Result<CredentialStatus> {
        let key = normalize_origin(origin)?;
        Ok(Self::status_for(&key, self.entries.get(&key)))
    }

    fn store_user_credentials(
        &mut self,
        origin: &str,
        secrets: CredentialSecrets,
    ) -> Result<CredentialStatus> {
        self.store_with_state(origin, secrets, CredentialState::UserSupplied)
    }

    fn fill_saved_login(
        &mut self,
        origin: &str,
        request_id: &str,
        fields: &[CredentialFieldMeta],
        grant: Option<&Grant>,
    ) -> Result<FillOutcome> {
        let key = normalize_origin(origin)?;
        let request_id = redact::sanitize_inline(request_id.trim(), MAX_ID_BYTES);
        if request_id.is_empty() {
            return Err(Error::Invalid("request_id must not be empty".to_string()));
        }
        if fields.is_empty() {
            return Err(Error::Invalid(
                "at least one observed field is required to fill".to_string(),
            ));
        }
        if fields.len() > MAX_CREDENTIAL_FIELDS {
            return Err(Error::Bounded(format!(
                "fill request exceeds {MAX_CREDENTIAL_FIELDS} fields"
            )));
        }
        for field in fields {
            field.validate()?;
        }
        let now = self.clock.now_ms();
        if let Some(grant) = grant
            && !grant.is_valid_at(now)
        {
            return Ok(FillOutcome::unavailable("grant_expired"));
        }
        let Some(entry) = self.entries.get(&key) else {
            return Ok(FillOutcome::unavailable("credentials_missing"));
        };
        match entry.state {
            CredentialState::Missing => return Ok(FillOutcome::unavailable("credentials_missing")),
            CredentialState::Rejected => return Ok(FillOutcome::Rejected),
            CredentialState::Available | CredentialState::UserSupplied => {}
        }
        if entry.verification_required {
            return Ok(FillOutcome::VerificationRequired);
        }
        let Some(secrets) = &entry.secrets else {
            return Ok(FillOutcome::unavailable("credentials_missing"));
        };
        let mut matched: Vec<String> = Vec::new();
        for field in fields {
            if secrets.contains(&field.key) && !matched.iter().any(|key| key == &field.key) {
                matched.push(field.key.clone());
            }
        }
        if matched.is_empty() {
            return Ok(FillOutcome::unavailable("no_matching_fields"));
        }
        Ok(FillOutcome::Filled {
            fields_filled: matched,
        })
    }

    fn mark_rejected(&mut self, origin: &str) -> Result<CredentialStatus> {
        let key = normalize_origin(origin)?;
        let now = self.clock.now_ms();
        let Some(entry) = self.entries.get_mut(&key) else {
            return Err(Error::NotFound(format!("no credentials stored for {key}")));
        };
        entry.state = CredentialState::Rejected;
        entry.secrets = None;
        entry.verification_required = false;
        entry.updated_at = Some(now);
        Ok(Self::status_for(&key, self.entries.get(&key)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;
    use crate::policy::{GrantKind, RiskClass};

    const NOW: u64 = 1_700_000_000_000;
    const ORIGIN: &str = "https://login.example.test";

    fn clock() -> Arc<ManualClock> {
        Arc::new(ManualClock::new(NOW))
    }

    fn secrets() -> CredentialSecrets {
        CredentialSecrets::from_pairs([
            ("username", SecretString::new("alice")),
            ("password", SecretString::new("hunter2-secret")),
        ])
        .expect("secrets")
    }

    fn fields() -> Vec<CredentialFieldMeta> {
        vec![
            CredentialFieldMeta::new("username", "text", "Username", true, false)
                .expect("field")
                .with_placeholder("Enter username"),
            CredentialFieldMeta::new("password", "password", "password", true, true)
                .expect("field")
                .with_placeholder("Enter password"),
        ]
    }

    #[test]
    fn secret_wrapper_and_sets_redact_debug() {
        let secret = SecretString::new("hunter2-secret");
        assert_eq!(secret.expose_secret(), "hunter2-secret");
        assert_eq!(secret.byte_len(), 14);
        let debug = format!("{secret:?}");
        assert_eq!(debug, "SecretString([redacted])");
        assert!(!debug.contains("hunter2"));
        let set = secrets();
        let debug = format!("{set:?}");
        assert!(debug.contains("username"));
        assert!(!debug.contains("alice"));
        assert!(!debug.contains("hunter2"));
        assert_eq!(
            set.keys(),
            vec!["password".to_string(), "username".to_string()]
        );
        assert_eq!(
            set.get("password").map(SecretString::expose_secret),
            Some("hunter2-secret")
        );
    }

    #[test]
    fn field_metadata_validates_and_serializes_camel_case() {
        let meta = CredentialFieldMeta::new("username", "text", "Username", true, false)
            .expect("field")
            .with_placeholder("Enter username");
        let wire = serde_json::to_value(&meta).expect("wire");
        assert_eq!(wire["fieldType"], "text");
        assert_eq!(wire["placeholder"], "Enter username");
        assert_eq!(wire["required"], true);
        assert_eq!(wire["secret"], false);
        assert!(CredentialFieldMeta::new("", "text", "x", false, false).is_err());
        assert!(CredentialFieldMeta::new("bad key", "text", "x", false, false).is_err());
        assert!(CredentialFieldMeta::new("k", "", "x", false, false).is_err());
        assert!(CredentialFieldMeta::new("k", "bad type", "x", false, false).is_err());
    }

    #[test]
    fn store_then_fill_reports_only_field_keys() {
        let mut broker = InMemoryCredentialBroker::new(clock());
        let missing = broker.status(ORIGIN).expect("status");
        assert_eq!(missing.state, CredentialState::Missing);
        assert_eq!(missing.display_site, "login.example.test");
        assert!(missing.updated_at.is_none());
        assert!(missing.needs_user_input());
        assert!(!missing.has_saved_credentials());
        assert_eq!(
            broker
                .fill_saved_login(ORIGIN, "req-1", &fields(), None)
                .expect("fill"),
            FillOutcome::unavailable("credentials_missing")
        );

        let stored = broker
            .store_user_credentials(ORIGIN, secrets())
            .expect("store");
        assert_eq!(stored.state, CredentialState::UserSupplied);
        assert_eq!(stored.updated_at, Some(NOW));
        assert!(stored.has_saved_credentials());
        assert!(!stored.needs_user_input());
        assert!(broker.has_credentials(ORIGIN).expect("has"));

        let outcome = broker
            .fill_saved_login(ORIGIN, "req-2", &fields(), None)
            .expect("fill");
        assert_eq!(
            outcome,
            FillOutcome::Filled {
                fields_filled: vec!["username".to_string(), "password".to_string()]
            }
        );
        let wire = serde_json::to_string(&outcome).expect("wire");
        assert!(wire.contains("\"outcome\":\"filled\""));
        assert!(wire.contains("\"fieldsFilled\""));
        assert!(!wire.contains("alice"));
        assert!(!wire.contains("hunter2"));
        let status_wire = serde_json::to_string(&stored).expect("wire");
        assert!(!status_wire.contains("alice"));
        assert!(!status_wire.contains("hunter2"));
        let broker_debug = format!("{broker:?}");
        assert!(!broker_debug.contains("alice"));
        assert!(!broker_debug.contains("hunter2"));
        assert_string_like_debug_safe(&broker_debug);
    }

    fn assert_string_like_debug_safe(debug: &str) {
        assert!(debug.contains("InMemoryCredentialBroker"));
    }

    #[test]
    fn no_matching_fields_is_unavailable_without_values() {
        let mut broker = InMemoryCredentialBroker::new(clock());
        broker
            .store_user_credentials(ORIGIN, secrets())
            .expect("store");
        let observed =
            vec![CredentialFieldMeta::new("email", "email", "Email", true, false).expect("field")];
        assert_eq!(
            broker
                .fill_saved_login(ORIGIN, "req-1", &observed, None)
                .expect("fill"),
            FillOutcome::unavailable("no_matching_fields")
        );
    }

    #[test]
    fn rejected_flow_requires_update_and_new_credentials_reset_it() {
        let mut broker = InMemoryCredentialBroker::new(clock());
        broker
            .store_user_credentials(ORIGIN, secrets())
            .expect("store");
        assert_eq!(
            broker
                .fill_saved_login(ORIGIN, "req-1", &fields(), None)
                .expect("fill"),
            FillOutcome::Filled {
                fields_filled: vec!["username".to_string(), "password".to_string()]
            }
        );
        let rejected = broker.mark_rejected(ORIGIN).expect("reject");
        assert_eq!(rejected.state, CredentialState::Rejected);
        assert!(rejected.needs_user_input());
        assert!(!rejected.has_saved_credentials());
        assert_eq!(
            broker
                .fill_saved_login(ORIGIN, "req-2", &fields(), None)
                .expect("fill"),
            FillOutcome::Rejected
        );
        assert_eq!(
            broker
                .mark_rejected("https://unknown.example.test")
                .err()
                .expect("not found")
                .code(),
            "not_found"
        );

        let updated = broker
            .store_user_credentials(
                ORIGIN,
                CredentialSecrets::from_pairs([("username", SecretString::new("alice2"))])
                    .expect("secrets"),
            )
            .expect("update");
        assert_eq!(updated.state, CredentialState::UserSupplied);
        let outcome = broker
            .fill_saved_login(ORIGIN, "req-3", &fields(), None)
            .expect("fill");
        assert_eq!(
            outcome,
            FillOutcome::Filled {
                fields_filled: vec!["username".to_string()]
            }
        );
    }

    #[test]
    fn verification_required_state_is_reported_and_reset_by_user_input() {
        let mut broker = InMemoryCredentialBroker::new(clock());
        broker
            .store_user_credentials(ORIGIN, secrets())
            .expect("store");
        let status = broker
            .set_verification_required(ORIGIN, true)
            .expect("verification");
        assert_eq!(status.state, CredentialState::UserSupplied);
        assert!(broker.is_verification_required(ORIGIN).expect("flag"));
        assert_eq!(
            broker
                .fill_saved_login(ORIGIN, "req-1", &fields(), None)
                .expect("fill"),
            FillOutcome::VerificationRequired
        );
        broker
            .store_user_credentials(ORIGIN, secrets())
            .expect("store again");
        assert!(!broker.is_verification_required(ORIGIN).expect("flag"));
        assert!(matches!(
            broker
                .fill_saved_login(ORIGIN, "req-2", &fields(), None)
                .expect("fill"),
            FillOutcome::Filled { .. }
        ));
        assert!(
            broker
                .set_verification_required("https://missing.example.test", true)
                .is_err()
        );
    }

    #[test]
    fn available_state_counts_as_saved_and_never_reprompts() {
        let mut broker = InMemoryCredentialBroker::new(clock());
        let status = broker.mark_available(ORIGIN, secrets()).expect("import");
        assert_eq!(status.state, CredentialState::Available);
        assert!(status.has_saved_credentials());
        assert!(!status.needs_user_input());
        assert!(broker.has_credentials(ORIGIN).expect("has"));
        assert!(matches!(
            broker
                .fill_saved_login(ORIGIN, "req-1", &fields(), None)
                .expect("fill"),
            FillOutcome::Filled { .. }
        ));
        assert!(CredentialState::Missing.has_saved_credentials() == false);
        assert!(CredentialState::Rejected.has_saved_credentials() == false);
        assert!(CredentialState::UserSupplied.has_saved_credentials());
        assert!(CredentialState::Available.has_saved_credentials());
        assert_eq!(CredentialState::UserSupplied.as_str(), "user_supplied");
        let wire = serde_json::to_string(&status).expect("wire");
        assert!(wire.contains("\"state\":\"available\""));
        assert!(wire.contains("\"displaySite\":\"login.example.test\""));
    }

    #[test]
    fn fill_checks_grant_expiry() {
        let clock = clock();
        let mut broker = InMemoryCredentialBroker::new(clock.clone());
        broker
            .store_user_credentials(ORIGIN, secrets())
            .expect("store");
        let grant = Grant::new(
            "browser:default",
            RiskClass::Write,
            GrantKind::Time { ttl_ms: 100 },
            NOW,
            "user",
        )
        .expect("grant");
        assert!(matches!(
            broker
                .fill_saved_login(ORIGIN, "req-1", &fields(), Some(&grant))
                .expect("fill"),
            FillOutcome::Filled { .. }
        ));
        clock.advance(100);
        assert_eq!(
            broker
                .fill_saved_login(ORIGIN, "req-2", &fields(), Some(&grant))
                .expect("fill"),
            FillOutcome::unavailable("grant_expired")
        );
        assert!(matches!(
            broker
                .fill_saved_login(ORIGIN, "req-3", &fields(), None)
                .expect("fill"),
            FillOutcome::Filled { .. }
        ));
    }

    #[test]
    fn origin_normalization_rejects_embedded_credentials_and_controls() {
        assert_eq!(
            normalize_origin(" HTTPS://Login.Example.Test/path?q=1#frag ").expect("origin"),
            "https://login.example.test"
        );
        assert_eq!(
            display_site_from_origin("https://login.example.test:8443"),
            "login.example.test:8443"
        );
        assert!(normalize_origin("").is_err());
        assert!(normalize_origin("login.example.test").is_err());
        assert!(normalize_origin("https://user:pw@example.test").is_err());
        assert!(normalize_origin("https://example.test/\n").is_err());
        assert!(normalize_origin(&format!("https://{}/", "a".repeat(MAX_ORIGIN_BYTES))).is_err());
        let error = normalize_origin("https://user:pw@example.test")
            .err()
            .expect("rejected");
        assert_eq!(error.code(), "rejected");
        assert!(!error.detail().contains("pw"));
    }

    #[test]
    fn bounds_and_validation_for_secrets_fields_and_origins() {
        let mut secret_set = CredentialSecrets::new();
        assert!(secret_set.insert("", SecretString::new("x")).is_err());
        assert!(
            secret_set
                .insert("bad key", SecretString::new("x"))
                .is_err()
        );
        assert!(secret_set.insert("empty", SecretString::new("")).is_err());
        let too_big = SecretString::new("x".repeat(MAX_SECRET_BYTES + 1));
        assert_eq!(
            secret_set
                .insert("big", too_big)
                .err()
                .expect("bounded")
                .code(),
            "bounded"
        );
        for index in 0..MAX_CREDENTIAL_FIELDS {
            secret_set
                .insert(&format!("field{index}"), SecretString::new("value"))
                .expect("under limit");
        }
        let overflow = secret_set
            .insert("extra", SecretString::new("value"))
            .err()
            .expect("bounded");
        assert_eq!(overflow.code(), "bounded");

        let mut broker = InMemoryCredentialBroker::with_max_origins(clock(), 1);
        broker
            .store_user_credentials(ORIGIN, secret_set)
            .expect("first origin");
        let error = broker
            .store_user_credentials("https://second.example.test", secrets())
            .err()
            .expect("bounded");
        assert_eq!(error.code(), "bounded");
        assert!(
            broker
                .store_user_credentials(ORIGIN, CredentialSecrets::new())
                .is_err()
        );
        assert!(
            broker
                .fill_saved_login(ORIGIN, "", &fields(), None)
                .is_err()
        );
        assert!(broker.fill_saved_login(ORIGIN, "req", &[], None).is_err());
        let too_many_fields = vec![fields()[0].clone(); MAX_CREDENTIAL_FIELDS + 1];
        assert_eq!(
            broker
                .fill_saved_login(ORIGIN, "req", &too_many_fields, None)
                .err()
                .expect("bounded")
                .code(),
            "bounded"
        );
    }
}
