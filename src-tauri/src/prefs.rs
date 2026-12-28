//! Persisted host preferences at `<dataDir>/preferences.json`.
//!
//! Format, defaults, normalization and logging match the Go host
//! (`cmd/anvil/theme.go`): `{"theme", "language", "closeToBackground",
//! "notifyOnCompletion"}`, 2-space indent, trailing newline, `tmp` + rename
//! replacement, defaults `system`/`zh-CN`/resident true/notify true, unknown
//! values normalized and logged.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::log::HostLog;

/// File name inside the data directory.
pub const PREFERENCES_FILE: &str = "preferences.json";
/// Theme mode that follows the operating system.
pub const THEME_SYSTEM: &str = "system";
/// Forced light theme.
pub const THEME_LIGHT: &str = "light";
/// Forced dark theme.
pub const THEME_DARK: &str = "dark";
/// Chinese (default language).
pub const LANGUAGE_ZH_CN: &str = "zh-CN";
/// English.
pub const LANGUAGE_EN_US: &str = "en-US";

/// Whether closing the last window keeps the host (and its workers) resident.
#[must_use]
pub fn default_close_to_background() -> bool {
    true
}

/// Whether finishing a turn pushes a system notification. On by default; old
/// preference files without the field read as `true`.
#[must_use]
pub fn default_notify_on_completion() -> bool {
    true
}

/// Persisted theme mode, language and close-to-background behaviour.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preferences {
    /// Theme mode: `system`, `light` or `dark`.
    #[serde(default)]
    pub theme: String,
    /// Language: `zh-CN` or `en-US`.
    #[serde(default)]
    pub language: String,
    /// Closing the window hides it and keeps the service running. Old files
    /// without the field are resident by default.
    #[serde(default = "default_close_to_background", rename = "closeToBackground")]
    pub close_to_background: bool,
    /// Sends a system notification whenever a turn finishes (completed or
    /// failed); a user-stopped turn stays silent.
    #[serde(default = "default_notify_on_completion", rename = "notifyOnCompletion")]
    pub notify_on_completion: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: THEME_SYSTEM.to_string(),
            language: LANGUAGE_ZH_CN.to_string(),
            close_to_background: default_close_to_background(),
            notify_on_completion: default_notify_on_completion(),
        }
    }
}

/// Normalizes a theme mode (case-insensitive, trimmed) or returns `None`.
#[must_use]
pub fn normalize_theme(value: &str) -> Option<&'static str> {
    match value.trim().to_ascii_lowercase().as_str() {
        "system" => Some(THEME_SYSTEM),
        "light" => Some(THEME_LIGHT),
        "dark" => Some(THEME_DARK),
        _ => None,
    }
}

/// Normalizes a language or returns `None`.
#[must_use]
pub fn normalize_language(value: &str) -> Option<&'static str> {
    match value {
        LANGUAGE_ZH_CN => Some(LANGUAGE_ZH_CN),
        LANGUAGE_EN_US => Some(LANGUAGE_EN_US),
        _ => None,
    }
}

/// Resolves the effective light/dark value for a mode.
#[must_use]
pub fn resolve_theme(mode: &str, system_dark: bool) -> &'static str {
    match mode {
        THEME_DARK => THEME_DARK,
        THEME_LIGHT => THEME_LIGHT,
        _ => {
            if system_dark {
                THEME_DARK
            } else {
                THEME_LIGHT
            }
        }
    }
}

/// Serializes preferences exactly like the Go host: 2-space indent + `\n`.
#[must_use]
pub fn preferences_json(preferences: &Preferences) -> String {
    let mut body = serde_json::to_string_pretty(preferences)
        .expect("preferences always serialize to a JSON object");
    body.push('\n');
    body
}

/// Thread-safe preference store backed by one file.
pub struct PreferenceStore {
    path: PathBuf,
    preferences: Mutex<Preferences>,
}

impl PreferenceStore {
    /// Loads `<data_dir>/preferences.json`, logging and falling back to
    /// defaults on read/parse/validation problems (never fails to start).
    #[must_use]
    pub fn load(data_dir: &Path, log: &HostLog) -> Self {
        let path = data_dir.join(PREFERENCES_FILE);
        let mut preferences = Preferences::default();

        let body = match std::fs::read(&path) {
            Ok(body) => Some(body),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => {
                log.info(&format!(
                    "theme-options: read preferences: {error}; using system"
                ));
                None
            }
        };

        if let Some(body) = body {
            match serde_json::from_slice::<Preferences>(&body) {
                Ok(parsed) => {
                    match normalize_theme(&parsed.theme) {
                        Some(mode) => preferences.theme = mode.to_string(),
                        None => log.info(&format!(
                            "theme-options: unknown theme {:?}; using system",
                            parsed.theme
                        )),
                    }
                    match normalize_language(&parsed.language) {
                        Some(language) => preferences.language = language.to_string(),
                        None if !parsed.language.is_empty() => log.info(&format!(
                            "i18n-options: unknown language {:?}; using zh-CN",
                            parsed.language
                        )),
                        None => {}
                    }
                    preferences.close_to_background = parsed.close_to_background;
                    preferences.notify_on_completion = parsed.notify_on_completion;
                }
                Err(error) => log.info(&format!(
                    "theme-options: invalid preferences file: {error}; using system"
                )),
            }
        }

        Self {
            path,
            preferences: Mutex::new(preferences),
        }
    }

    /// Path of the preferences file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Current in-process preferences.
    ///
    /// A poisoned lock still holds the last value the user set: every write is
    /// a plain field assignment, so there is no half-updated invariant to
    /// distrust. Recovering the guard (instead of falling back to the defaults)
    /// keeps `closeToBackground` honest after a panic — the old fallback read as
    /// `true`, silently turning the close button into hide-to-background.
    #[must_use]
    pub fn snapshot(&self) -> Preferences {
        self.preferences
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Validates and persists a theme mode.
    pub fn set_theme(&self, raw: &str) -> Result<Preferences, String> {
        let Some(mode) = normalize_theme(raw) else {
            return Err(format!("unknown theme {raw:?}"));
        };
        let snapshot = {
            let mut guard = self
                .preferences
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.theme = mode.to_string();
            guard.clone()
        };
        self.write(&snapshot)
            .map_err(|error| format!("write {}: {error}", self.path.display()))?;
        Ok(snapshot)
    }

    /// Validates and persists a language.
    pub fn set_language(&self, raw: &str, log: &HostLog) -> Result<Preferences, String> {
        let Some(language) = normalize_language(raw) else {
            return Err(format!("unknown language {raw:?}"));
        };
        let snapshot = {
            let mut guard = self
                .preferences
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.language = language.to_string();
            guard.clone()
        };
        self.write(&snapshot)
            .map_err(|error| format!("write {}: {error}", self.path.display()))?;
        log.info(&format!("i18n-options: language={language}"));
        Ok(snapshot)
    }

    /// Validates and persists whether closing the window stays resident.
    pub fn set_close_to_background(&self, value: bool) -> Result<Preferences, String> {
        let snapshot = {
            let mut guard = self
                .preferences
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.close_to_background = value;
            guard.clone()
        };
        self.write(&snapshot)
            .map_err(|error| format!("write {}: {error}", self.path.display()))?;
        Ok(snapshot)
    }

    /// Persists whether finishing a turn should push a system notification.
    pub fn set_notify_on_completion(&self, value: bool) -> Result<Preferences, String> {
        let snapshot = {
            let mut guard = self
                .preferences
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.notify_on_completion = value;
            guard.clone()
        };
        self.write(&snapshot)
            .map_err(|error| format!("write {}: {error}", self.path.display()))?;
        Ok(snapshot)
    }

    fn write(&self, preferences: &Preferences) -> io::Result<()> {
        let body = preferences_json(preferences);
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, body)?;
        if let Err(error) = std::fs::rename(&tmp, &self.path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(error);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(label: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "anvil-prefs-{label}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        root
    }

    fn poison(store: &PreferenceStore) {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = store.preferences.lock().expect("preference lock");
            panic!("poison preference state");
        }));
        assert!(outcome.is_err(), "the panic must poison the preference lock");
    }

    #[test]
    fn a_poisoned_store_keeps_the_user_close_preference() {
        let root = temp_root("poison");
        let log = HostLog::open(&root.join("logs")).expect("log");
        let store = PreferenceStore::load(&root, &log);
        store
            .set_close_to_background(false)
            .expect("set closeToBackground false");
        poison(&store);

        // The old fallback answered Preferences::default(), where
        // closeToBackground is true: a resident-mode user would find the close
        // button hiding instead of quitting.
        assert!(!store.snapshot().close_to_background);
        // Later writes must keep working too, not report a permanently poisoned
        // store and leave settings read-only.
        assert!(store.set_close_to_background(true).is_ok());
        assert!(store.set_theme(THEME_DARK).is_ok());
        assert!(store
            .set_language(LANGUAGE_EN_US, &log)
            .is_ok());
        let snapshot = store.snapshot();
        assert!(snapshot.close_to_background);
        assert_eq!(snapshot.theme, THEME_DARK);
        assert_eq!(snapshot.language, LANGUAGE_EN_US);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_poisoned_store_keeps_notify_and_defaults_consistent() {
        let root = temp_root("poison-notify");
        let log = HostLog::open(&root.join("logs")).expect("log");
        let store = PreferenceStore::load(&root, &log);
        store
            .set_notify_on_completion(false)
            .expect("set notify false");
        poison(&store);
        assert!(!store.snapshot().notify_on_completion);
        assert!(store.set_notify_on_completion(true).is_ok());
        assert!(store.snapshot().notify_on_completion);
        std::fs::remove_dir_all(&root).ok();
    }
}
