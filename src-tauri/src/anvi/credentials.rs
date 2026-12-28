//! Anvi credential policy backed by the encrypted catalog credential store
//! (ARCH-03).
//!
//! The state machine never sees a credential value: it only asks
//! [`CredentialPolicy`] for one of four states per canonical origin. This
//! adapter reads the same encrypted `superbot-login:<exact-origin>` row the
//! credential card store and the browser operator use (payload shape:
//! `{site, requestId, savedAt, fields}`), so a credential saved once is
//! available everywhere without a re-prompt.
//!
//! Structural rules:
//!
//! * Only an exact canonical `http`/`https` origin (`scheme://host[:port]`,
//!   no path/query/fragment/userinfo) is looked up. Anything else is
//!   `Missing` and can never be filled.
//! * `mark_rejected` records an in-memory rejection for the origin. It does
//!   **not** delete the stored credential and never triggers an automatic
//!   credential card; the supervisor/user decides what happens next.
//! * `store_user_credentials` encrypts the payload through the catalog secret
//!   store (`secrets::protect` and `Store::store_credential`) and flips the
//!   origin to `UserSupplied`, which suppresses every "please enter
//!   credentials" card for that origin.
//! * Error codes are static; plaintext values never appear in errors, logs,
//!   events or audit entries.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use anvil_agent::credentials::CredentialSecrets;
use anvil_browser_session::{CredentialPolicy, CredentialState};

use crate::superbot::browser::observation::credential_site;
use crate::superbot::browser::operator_credentials::{
    MAX_SAVED_CREDENTIAL_CIPHERTEXT_BYTES, MAX_SAVED_CREDENTIAL_PLAINTEXT_BYTES,
    MAX_SAVED_FIELD_KEY_CHARS, MAX_SAVED_PAYLOAD_FIELDS, MAX_SAVED_TOTAL_VALUE_CHARS,
    MAX_SAVED_VALUE_CHARS, SavedCredential, saved_field_key_allowed,
};

/// Prefix of the encrypted credential row name (`superbot-login:<origin>`).
pub const SAVED_CREDENTIAL_NAME_PREFIX: &str = "superbot-login:";

/// Safe credential storage failure. No plaintext or ciphertext in messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialStoreError {
    /// The origin is not an exact canonical `http`/`https` origin.
    InvalidOrigin,
    /// No fields/secrets were supplied.
    EmptyCredentials,
    /// Too many fields for one stored credential payload.
    TooManyFields,
    /// One field key/value violates the payload contract.
    InvalidField,
    /// The catalog store path is unavailable or could not be opened.
    StoreUnavailable,
    /// Encryption or writing the row failed.
    StoreFailed,
}

impl CredentialStoreError {
    /// Stable wire code.
    pub fn code(self) -> &'static str {
        match self {
            Self::InvalidOrigin => "invalid_origin",
            Self::EmptyCredentials => "empty_credentials",
            Self::TooManyFields => "too_many_fields",
            Self::InvalidField => "invalid_field",
            Self::StoreUnavailable => "store_unavailable",
            Self::StoreFailed => "store_failed",
        }
    }
}

impl std::fmt::Display for CredentialStoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.code())
    }
}

impl std::error::Error for CredentialStoreError {}

/// Safe credential status for one origin (no values).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialSnapshot {
    /// Canonical origin.
    pub origin: String,
    /// Display site (`host[:port]`).
    pub display_site: String,
    /// Current state.
    pub state: CredentialState,
}

fn canonical_origin(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    credential_site(trimmed)
}

fn canonical_exact_origin(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    let (canonical, display) = canonical_origin(trimmed)?;
    if canonical != trimmed {
        return None;
    }
    Some((canonical, display))
}

/// Host credential policy backed by the compressed/encrypted catalog row.
#[derive(Debug, Clone, Default)]
pub struct CatalogCredentialPolicy {
    catalog_database: Option<PathBuf>,
    user_supplied: BTreeSet<String>,
    rejected: BTreeSet<String>,
}

impl CatalogCredentialPolicy {
    /// Creates a policy reading `<catalog_database>` rows (`None` ⇒ every
    /// origin is `Missing` until credentials are stored for it in memory).
    pub fn new(catalog_database: Option<PathBuf>) -> Self {
        Self {
            catalog_database,
            user_supplied: BTreeSet::new(),
            rejected: BTreeSet::new(),
        }
    }

    /// Returns the exact-origin saved credential, if a valid encrypted row
    /// exists. Host-only; never serialize or log the returned value holder.
    #[allow(dead_code)]
    pub(crate) fn load_saved_credential(&self, origin: &str) -> Option<SavedCredential> {
        let (canonical, _) = canonical_exact_origin(origin)?;
        SavedCredential::load_for_origin(self.catalog_database.as_deref(), &canonical)
    }

    /// Whether a usable encrypted credential exists for the exact origin.
    pub fn has_saved_credential(&self, origin: &str) -> bool {
        let Some((canonical, _)) = canonical_exact_origin(origin) else {
            return false;
        };
        if self.rejected.contains(&canonical) {
            return false;
        }
        SavedCredential::load_for_origin(self.catalog_database.as_deref(), &canonical).is_some()
    }

    /// Safe status snapshot for an origin (never a value).
    pub fn status(&self, origin: &str) -> CredentialSnapshot {
        let (canonical, display) = canonical_origin(origin)
            .unwrap_or_else(|| (origin.trim().to_string(), origin.trim().to_string()));
        CredentialSnapshot {
            state: self.state_for_canonical(&canonical),
            origin: canonical,
            display_site: display,
        }
    }

    fn state_for_canonical(&self, canonical: &str) -> CredentialState {
        if self.rejected.contains(canonical) {
            return CredentialState::Rejected;
        }
        if self.user_supplied.contains(canonical) {
            return CredentialState::UserSupplied;
        }
        let (canonical_exact, _) = match canonical_exact_origin(canonical) {
            Some(pair) => pair,
            None => return CredentialState::Missing,
        };
        if SavedCredential::load_for_origin(self.catalog_database.as_deref(), &canonical_exact)
            .is_some()
        {
            CredentialState::Available
        } else {
            CredentialState::Missing
        }
    }

    /// Records that the site rejected the stored credential for `origin`.
    ///
    /// Only runtime state changes: the encrypted row is deliberately left in
    /// place (a user credential is never deleted implicitly) and the next
    /// `credential_state` is `Rejected`, which forces an explicit supervisor
    /// decision instead of an automatic re-prompt or loop.
    pub fn mark_rejected(&mut self, origin: &str) {
        if let Some((canonical, _)) = canonical_origin(origin) {
            self.rejected.insert(canonical);
        }
    }

    /// Clears a runtime rejection (used when the user supplies fresh
    /// credentials or explicitly resets the state).
    pub fn clear_rejected(&mut self, origin: &str) {
        if let Some((canonical, _)) = canonical_origin(origin) {
            self.rejected.remove(&canonical);
        }
    }

    /// Encrypts and stores user-supplied credentials for one exact origin
    /// (`superbot-login:<origin>` row, payload shape shared with the credential
    /// card store and the operator saved-login loader). The origin becomes
    /// `UserSupplied`, which suppresses any credential re-prompt.
    pub fn store_user_credentials(
        &mut self,
        origin: &str,
        secrets: &CredentialSecrets,
    ) -> Result<CredentialSnapshot, CredentialStoreError> {
        let (canonical, display_site) =
            canonical_exact_origin(origin).ok_or(CredentialStoreError::InvalidOrigin)?;
        let keys = secrets.keys();
        if keys.is_empty() {
            return Err(CredentialStoreError::EmptyCredentials);
        }
        if keys.len() > MAX_SAVED_PAYLOAD_FIELDS {
            return Err(CredentialStoreError::TooManyFields);
        }
        let mut fields = serde_json::Map::new();
        let mut total = 0usize;
        for key in &keys {
            if key.is_empty()
                || key.chars().count() > MAX_SAVED_FIELD_KEY_CHARS
                || !saved_field_key_allowed(key)
            {
                return Err(CredentialStoreError::InvalidField);
            }
            let Some(secret) = secrets.get(key) else {
                return Err(CredentialStoreError::InvalidField);
            };
            let value = secret.expose_secret();
            let chars = value.chars().count();
            if chars == 0 || chars > MAX_SAVED_VALUE_CHARS || value.contains('\0') {
                return Err(CredentialStoreError::InvalidField);
            }
            total = total.saturating_add(chars);
            if total > MAX_SAVED_TOTAL_VALUE_CHARS {
                return Err(CredentialStoreError::InvalidField);
            }
            fields.insert(
                key.to_string(),
                serde_json::Value::String(value.to_string()),
            );
        }
        let database = self
            .catalog_database
            .as_deref()
            .ok_or(CredentialStoreError::StoreUnavailable)?;
        let now_ms = anvil_agent::clock::unix_ms();
        let now_i64 = i64::try_from(now_ms).unwrap_or(i64::MAX);
        let payload = serde_json::json!({
            "site": canonical,
            "requestId": format!("anvi-user-{now_ms}"),
            "savedAt": now_i64,
            "fields": fields,
        });
        let payload_text =
            serde_json::to_string(&payload).map_err(|_| CredentialStoreError::StoreFailed)?;
        if payload_text.len() > MAX_SAVED_CREDENTIAL_PLAINTEXT_BYTES {
            return Err(CredentialStoreError::InvalidField);
        }
        let mut store = anvil_catalog::Store::open(database)
            .map_err(|_| CredentialStoreError::StoreUnavailable)?;
        let dir = store.dir().to_path_buf();
        let ciphertext = anvil_catalog::secrets::protect(&dir, &payload_text)
            .map_err(|_| CredentialStoreError::StoreFailed)?;
        if ciphertext.is_empty() || ciphertext.len() > MAX_SAVED_CREDENTIAL_CIPHERTEXT_BYTES {
            return Err(CredentialStoreError::StoreFailed);
        }
        let name = format!("{SAVED_CREDENTIAL_NAME_PREFIX}{canonical}");
        let at = anvil_catalog::clock::rfc3339(i64::try_from(now_ms / 1000).unwrap_or(i64::MAX));
        store
            .store_credential(&name, &ciphertext, &at)
            .map_err(|_| CredentialStoreError::StoreFailed)?;
        self.rejected.remove(&canonical);
        self.user_supplied.insert(canonical.clone());
        Ok(CredentialSnapshot {
            origin: canonical,
            display_site,
            state: CredentialState::UserSupplied,
        })
    }

    /// Test/UI helper: stores an account + password pair using the same
    /// encrypted payload path. Values are host-only arguments.
    pub fn store_account_credentials(
        &mut self,
        origin: &str,
        account: &str,
        password: &str,
    ) -> Result<CredentialSnapshot, CredentialStoreError> {
        let secrets = CredentialSecrets::from_pairs([
            (
                "account",
                anvil_agent::credentials::SecretString::new(account),
            ),
            (
                "password",
                anvil_agent::credentials::SecretString::new(password),
            ),
        ])
        .map_err(|_| CredentialStoreError::InvalidField)?;
        self.store_user_credentials(origin, &secrets)
    }
}

impl CredentialPolicy for CatalogCredentialPolicy {
    fn credential_state(&mut self, origin: &str) -> CredentialState {
        let Some((canonical, _)) = canonical_origin(origin) else {
            return CredentialState::Missing;
        };
        self.state_for_canonical(&canonical)
    }

    fn display_site(&mut self, origin: &str) -> String {
        canonical_origin(origin)
            .map(|(_, display)| display)
            .unwrap_or_else(|| origin.trim().to_string())
    }

    fn mark_rejected(&mut self, origin: &str) {
        CatalogCredentialPolicy::mark_rejected(self, origin);
    }
}

/// Shared handle so the state machine and the runtime surface can use one
/// policy instance. Methods lock the mutex; poisoning recovers the inner
/// value because the policy holds only bounded state.
#[derive(Clone, Debug)]
pub struct SharedCredentialPolicy(Arc<Mutex<CatalogCredentialPolicy>>);

impl SharedCredentialPolicy {
    /// Wraps one policy instance.
    pub fn new(policy: CatalogCredentialPolicy) -> Self {
        Self(Arc::new(Mutex::new(policy)))
    }

    /// Direct handle for the runtime adapter.
    pub fn lock(&self) -> MutexGuard<'_, CatalogCredentialPolicy> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl CredentialPolicy for SharedCredentialPolicy {
    fn credential_state(&mut self, origin: &str) -> CredentialState {
        self.lock().credential_state(origin)
    }

    fn display_site(&mut self, origin: &str) -> String {
        self.lock().display_site(origin)
    }

    fn mark_rejected(&mut self, origin: &str) {
        self.lock().mark_rejected(origin);
    }
}

/// Shared exact-origin payload needs for diagnostics/tests (no values).
pub fn saved_credential_row_name(origin: &str) -> Option<String> {
    let (canonical, _) = canonical_exact_origin(origin)?;
    Some(format!("{SAVED_CREDENTIAL_NAME_PREFIX}{canonical}"))
}

/// Whether a path looks like a usable catalog database (host fail-safe check).
pub fn catalog_database_available(database: Option<&Path>) -> bool {
    database.is_some_and(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use anvil_browser_session::CredentialState::{Available, Missing, Rejected, UserSupplied};

    const ORIGIN: &str = "https://accounts.example.test";
    const SECRET_VALUE: &str = "qa-not-a-real-password-1";

    fn scratch(tag: &str) -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "anvil-arch03-creds-{}-{tag}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn exact_origin_state_machine_and_encrypted_round_trip() {
        let dir = scratch("roundtrip");
        let db = dir.join("catalog.sqlite");
        // Opening creates the database file the same way the host catalog does.
        let _ = anvil_catalog::Store::open(&db).expect("catalog");
        let mut policy = CatalogCredentialPolicy::new(Some(db.clone()));
        assert_eq!(policy.credential_state(ORIGIN), Missing);
        assert_eq!(
            policy.credential_state("https://accounts.example.test/login"),
            Missing
        );
        assert_eq!(policy.credential_state("not a url"), Missing);
        assert_eq!(
            policy.credential_state("https://user:pw@accounts.example.test"),
            Missing
        );

        let snapshot = policy
            .store_account_credentials(ORIGIN, "qa-user@example.test", SECRET_VALUE)
            .expect("store");
        assert_eq!(snapshot.state, UserSupplied);
        assert_eq!(snapshot.display_site, "accounts.example.test");
        assert_eq!(policy.credential_state(ORIGIN), UserSupplied);
        // A fresh policy instance (restart) sees the encrypted row as Available.
        let mut restarted = CatalogCredentialPolicy::new(Some(db.clone()));
        assert_eq!(restarted.credential_state(ORIGIN), Available);
        assert_eq!(restarted.display_site(ORIGIN), "accounts.example.test");
        // The state is keyed by canonical origin: a same-origin URL resolves,
        // a different scheme/host/port never does.
        assert_eq!(
            restarted.credential_state("https://accounts.example.test/signin?x=1"),
            Available
        );
        assert_eq!(
            restarted.credential_state("http://accounts.example.test"),
            Missing
        );
        assert_eq!(
            restarted.credential_state("https://accounts.example.test:8443"),
            Missing
        );
        assert_eq!(
            restarted.credential_state("https://accounts.example.test.evil.test"),
            Missing
        );
        // The loader decrypts the same payload the operator reads.
        let saved = restarted.load_saved_credential(ORIGIN).expect("saved");
        assert_eq!(saved.site(), ORIGIN);
        assert_eq!(
            saved.fields().get("account").map(String::as_str),
            Some("qa-user@example.test")
        );
        assert_eq!(
            saved.fields().get("password").map(String::as_str),
            Some(SECRET_VALUE)
        );
        // No plaintext anywhere in the stored row / error strings.
        let store = anvil_catalog::Store::open(&db).expect("catalog");
        let ciphertext = store
            .load_credential(&format!("superbot-login:{ORIGIN}"))
            .expect("load")
            .expect("row");
        assert!(!String::from_utf8_lossy(&ciphertext).contains(SECRET_VALUE));
        assert!(!format!("{policy:?}").contains(SECRET_VALUE));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejection_is_runtime_only_and_never_deletes_or_reprompts() {
        let dir = scratch("rejected");
        let db = dir.join("catalog.sqlite");
        let _ = anvil_catalog::Store::open(&db).expect("catalog");
        let mut policy = CatalogCredentialPolicy::new(Some(db.clone()));
        policy
            .store_account_credentials(ORIGIN, "qa-user@example.test", SECRET_VALUE)
            .expect("store");
        policy.mark_rejected(ORIGIN);
        assert_eq!(policy.credential_state(ORIGIN), Rejected);
        assert!(!policy.has_saved_credential(ORIGIN));
        // The encrypted row is still there for a later explicit reset.
        let mut restarted = CatalogCredentialPolicy::new(Some(db));
        assert_eq!(restarted.credential_state(ORIGIN), Available);
        policy.clear_rejected(ORIGIN);
        assert_eq!(policy.credential_state(ORIGIN), UserSupplied);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_or_invalid_catalog_fails_safe() {
        let mut policy = CatalogCredentialPolicy::new(None);
        assert_eq!(policy.credential_state(ORIGIN), Missing);
        assert!(policy.load_saved_credential(ORIGIN).is_none());
        assert_eq!(policy.status(ORIGIN).state, Missing);
        assert!(matches!(
            policy.store_account_credentials(ORIGIN, "qa-user", "pw"),
            Err(CredentialStoreError::StoreUnavailable)
        ));

        let dir = scratch("invalid");
        let db = dir.join("catalog.sqlite");
        let mut policy = CatalogCredentialPolicy::new(Some(db.clone()));
        // No catalog file yet: lookups fail safe to Missing, never create it.
        assert_eq!(policy.credential_state(ORIGIN), Missing);
        assert!(!db.exists());
        // Structural validation rejects bad origins/fields before any write.
        assert_eq!(
            policy.store_account_credentials("https://user:pw@example.test", "a", "b"),
            Err(CredentialStoreError::InvalidOrigin)
        );
        assert_eq!(
            policy.store_account_credentials("http://example.test/path", "a", "b"),
            Err(CredentialStoreError::InvalidOrigin)
        );
        assert_eq!(
            policy.store_account_credentials(ORIGIN, "", "b"),
            Err(CredentialStoreError::InvalidField)
        );
        assert_eq!(
            policy.store_account_credentials(ORIGIN, "a", ""),
            Err(CredentialStoreError::InvalidField)
        );
        let many: Vec<(String, anvil_agent::credentials::SecretString)> = (0
            ..(MAX_SAVED_PAYLOAD_FIELDS + 1))
            .map(|index| {
                (
                    format!("field{index}"),
                    anvil_agent::credentials::SecretString::new("value"),
                )
            })
            .collect();
        let secrets = CredentialSecrets::from_pairs(many).expect("secrets");
        assert_eq!(
            policy.store_user_credentials(ORIGIN, &secrets),
            Err(CredentialStoreError::TooManyFields)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shared_policy_tracks_state_across_handles() {
        let shared = SharedCredentialPolicy::new(CatalogCredentialPolicy::new(None));
        let mut first = shared.clone();
        let mut second = shared.clone();
        assert_eq!(first.credential_state(ORIGIN), Missing);
        first.mark_rejected(ORIGIN);
        assert_eq!(second.credential_state(ORIGIN), Rejected);
        second.lock().clear_rejected(ORIGIN);
        assert_eq!(first.credential_state(ORIGIN), Missing);
    }

    #[test]
    fn row_name_and_catalog_probe_helpers() {
        assert_eq!(
            saved_credential_row_name(ORIGIN).as_deref(),
            Some("superbot-login:https://accounts.example.test")
        );
        assert_eq!(saved_credential_row_name("https://example.test/path"), None);
        assert!(saved_credential_row_name("nonsense").is_none());
        assert!(!catalog_database_available(None));
        let dir = scratch("probe");
        let path = dir.join("catalog.sqlite");
        assert!(!catalog_database_available(Some(&path)));
        std::fs::write(&path, b"x").unwrap();
        assert!(catalog_database_available(Some(&path)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
