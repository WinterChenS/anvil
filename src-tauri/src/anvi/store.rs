//! Workspace-backed persistent browser-session store (ARCH-03).
//!
//! The collaborative browser session record — tab binding, last URL/title,
//! cached sanitized observation, goal and lifecycle state — is persisted inside
//! the Anvi workspace `<dataDir>/anvi/workspaces/<workspaceId>/` through the
//! existing `WorkspaceStore` file contract (`files/browser-sessions.json` plus
//! the workspace browser-binding metadata). No path is built by hand and no
//! unconfined write exists: every read/write goes through `WorkspaceStore`
//! validation, atomic writes and bounds.
//!
//! After a restart the record still carries the tab binding; the Tauri broker
//! tries to re-attach the exact owned tab (`Browser::rebind_dedicated_tab`) and
//! only reports `TabClosed` when the runtime tab is gone, which is the one path
//! that lets the state machine create a new binding.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anvil_agent::workspace::WorkspaceStore;
use anvil_browser_session::{
    BrowserSessionId, BrowserSessionRecord, BrowserSessionStore, SessionState, StoreError,
};

/// Workspace file holding the bounded map of persisted session records.
pub const SESSIONS_FILE: &str = "browser-sessions.json";
/// Maximum number of session records kept in the workspace file.
pub const MAX_WORKSPACE_SESSIONS: usize = 8;

/// `BrowserSessionStore` backed by one Anvi workspace directory.
#[derive(Clone, Debug)]
pub struct WorkspaceBrowserSessionStore {
    data_dir: PathBuf,
    workspace_id: String,
}

impl WorkspaceBrowserSessionStore {
    /// Creates a store rooted at `<data_dir>/anvi/workspaces/<workspace_id>`.
    pub fn new(data_dir: impl Into<PathBuf>, workspace_id: impl Into<String>) -> Self {
        Self {
            data_dir: data_dir.into(),
            workspace_id: workspace_id.into(),
        }
    }

    /// Workspace directory root (`<dataDir>/anvi/workspaces/<id>`).
    pub fn root(&self) -> PathBuf {
        self.data_dir
            .join("anvi")
            .join("workspaces")
            .join(&self.workspace_id)
    }

    /// Path of the persisted JSON map (inside the workspace `files/` dir).
    pub fn sessions_path(&self) -> PathBuf {
        self.root().join("files").join(SESSIONS_FILE)
    }

    fn open_workspace(&self) -> Result<WorkspaceStore, StoreError> {
        WorkspaceStore::open(&self.data_dir, &self.workspace_id).map_err(|error| {
            StoreError::new(format!("session workspace open failed ({})", error.code()))
        })
    }

    fn read_map(&self) -> Result<BTreeMap<String, BrowserSessionRecord>, StoreError> {
        let workspace = self.open_workspace()?;
        match workspace.read_file(SESSIONS_FILE) {
            Ok(text) => serde_json::from_str::<BTreeMap<String, BrowserSessionRecord>>(&text)
                .map_err(|_| StoreError::new("session store file is corrupt")),
            Err(error) if error.code() == "not_found" => Ok(BTreeMap::new()),
            Err(error) => Err(StoreError::new(format!(
                "session store read failed ({})",
                error.code()
            ))),
        }
    }
}

impl BrowserSessionStore for WorkspaceBrowserSessionStore {
    fn load(&mut self, id: &BrowserSessionId) -> Result<Option<BrowserSessionRecord>, StoreError> {
        if !id.is_valid() {
            return Err(StoreError::new("invalid session id"));
        }
        let map = self.read_map()?;
        Ok(map.get(id.as_str()).cloned())
    }

    fn save(&mut self, record: &BrowserSessionRecord) -> Result<(), StoreError> {
        if !record.id.is_valid() {
            return Err(StoreError::new("invalid session id"));
        }
        let mut record = record.clone();
        record.sanitize();
        let mut map = self.read_map()?;
        map.insert(record.id.as_str().to_string(), record.clone());
        // Bounded: drop the least recently updated unrelated records first.
        while map.len() > MAX_WORKSPACE_SESSIONS {
            let victim = map
                .values()
                .filter(|candidate| candidate.id.as_str() != record.id.as_str())
                .min_by_key(|candidate| candidate.updated_at)
                .map(|candidate| candidate.id.as_str().to_string());
            let Some(victim) = victim else {
                break;
            };
            map.remove(&victim);
        }
        let text = serde_json::to_string(&map)
            .map_err(|_| StoreError::new("session record could not be serialized"))?;
        let mut workspace = self.open_workspace()?;
        workspace
            .write_file(SESSIONS_FILE, &text)
            .map_err(|error| {
                StoreError::new(format!("session store write failed ({})", error.code()))
            })?;
        // Mirror the active binding into the workspace metadata so the
        // workspace snapshot (read by the trusted UI) names the session and
        // last visited page. Bounded by WorkspaceStore itself.
        workspace
            .bind_browser_session(record.id.as_str())
            .map_err(|error| {
                StoreError::new(format!("workspace binding failed ({})", error.code()))
            })?;
        if !record.last_url.is_empty() {
            workspace
                .record_browser_visit(&record.last_url, &record.last_title)
                .map_err(|error| {
                    StoreError::new(format!("workspace visit failed ({})", error.code()))
                })?;
        }
        if record.state == SessionState::Closed {
            // A closed session keeps its record (state=closed, no tab) for
            // audit; nothing else is removed here.
        }
        Ok(())
    }

    fn list(&self) -> Result<Vec<BrowserSessionId>, StoreError> {
        let map = self.read_map()?;
        Ok(map
            .keys()
            .map(|id| BrowserSessionId::new(id.as_str()))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anvil_browser_session::{BrowserObservation, BrowserTabBinding, PageAuthState};

    fn scratch(tag: &str) -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "anvil-arch03-store-{}-{tag}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn record(id: &str, tab: Option<&str>, url: &str, updated_at: u64) -> BrowserSessionRecord {
        let mut record = BrowserSessionRecord::new(BrowserSessionId::from(id), updated_at);
        record.tab = tab.map(|tab_id| BrowserTabBinding {
            tab_id: tab_id.to_string(),
            profile: "isolated".into(),
            generation: Some(2),
        });
        record.last_url = url.to_string();
        record.last_title = "Example Page".into();
        record.last_goal = "check the page".into();
        record.last_observation = Some(BrowserObservation {
            url: url.to_string(),
            title: "Example Page".into(),
            text_summary: "bounded summary".into(),
            refs_summary: Some("@1 button \"Go\"".into()),
            refs: Vec::new(),
            auth_state: PageAuthState::None,
            document_id: Some("doc-1".into()),
            snapshot_id: Some("7".into()),
            untrusted: true,
        });
        record
    }

    #[test]
    fn save_load_round_trip_across_store_instances_and_restart() {
        let dir = scratch("round-trip");
        let mut first = WorkspaceBrowserSessionStore::new(&dir, "workspace-default");
        assert!(
            first
                .load(&BrowserSessionId::from("default"))
                .unwrap()
                .is_none()
        );
        first
            .save(&record("default", Some("t7"), "https://example.test/a", 10))
            .unwrap();
        // A fresh store instance reads the same persisted record (restart).
        let mut second = WorkspaceBrowserSessionStore::new(&dir, "workspace-default");
        let loaded = second
            .load(&BrowserSessionId::from("default"))
            .unwrap()
            .expect("restored record");
        assert_eq!(loaded.tab.as_ref().map(|t| t.tab_id.as_str()), Some("t7"));
        assert_eq!(loaded.tab.as_ref().and_then(|t| t.generation), Some(2));
        assert_eq!(loaded.last_url, "https://example.test/a");
        assert_eq!(loaded.last_goal, "check the page");
        assert_eq!(loaded.state, SessionState::Active);
        assert_eq!(second.list().unwrap().len(), 1);
        assert!(first.sessions_path().is_file());
        // Workspace metadata mirrors the session binding + last visit.
        let workspace = WorkspaceStore::open(&dir, "workspace-default").unwrap();
        let snapshot = workspace.snapshot().unwrap();
        assert_eq!(snapshot.browser.session_id, "default");
        assert_eq!(snapshot.browser.last_url, "https://example.test/a");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn records_are_bounded_and_sanitized_before_persistence() {
        let dir = scratch("bounded");
        let mut store = WorkspaceBrowserSessionStore::new(&dir, "workspace-default");
        for index in 0..(MAX_WORKSPACE_SESSIONS + 4) {
            let id = format!("s{index}");
            store
                .save(&record(
                    &id,
                    Some("t1"),
                    "https://example.test/",
                    index as u64,
                ))
                .unwrap();
        }
        let listed = store.list().unwrap();
        assert_eq!(listed.len(), MAX_WORKSPACE_SESSIONS);
        // The newest record survives; the oldest unrelated ones were dropped.
        assert!(listed.iter().any(|id| id.as_str() == "s11"));
        assert!(!listed.iter().any(|id| id.as_str() == "s0"));
        // Secret-looking text in the cached observation is redacted on save.
        let mut secret = record("secret", Some("t2"), "https://example.test/", 99);
        secret.last_observation.as_mut().unwrap().text_summary = "token=qa-secret-9f3a".into();
        store.save(&secret).unwrap();
        let text = std::fs::read_to_string(store.sessions_path()).unwrap();
        assert!(!text.contains("qa-secret-9f3a"), "leaked: {text}");
        let loaded = store
            .load(&BrowserSessionId::from("secret"))
            .unwrap()
            .expect("record");
        assert!(
            loaded
                .last_observation
                .unwrap()
                .text_summary
                .contains("[redacted]")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn closed_record_keeps_state_without_tab_and_invalid_ids_are_rejected() {
        let dir = scratch("closed");
        let mut store = WorkspaceBrowserSessionStore::new(&dir, "workspace-default");
        let mut closed = record("default", None, "https://example.test/", 5);
        closed.state = SessionState::Closed;
        store.save(&closed).unwrap();
        let loaded = store
            .load(&BrowserSessionId::from("default"))
            .unwrap()
            .expect("record");
        assert_eq!(loaded.state, SessionState::Closed);
        assert!(loaded.tab.is_none());
        let mut bad = loaded;
        bad.id = BrowserSessionId::new("bad id with spaces");
        assert!(store.save(&bad).is_err());
        assert!(store.load(&BrowserSessionId::new("bad/id")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn workspaces_are_isolated() {
        let dir = scratch("isolated");
        let mut one = WorkspaceBrowserSessionStore::new(&dir, "workspace-default");
        let mut two = WorkspaceBrowserSessionStore::new(&dir, "workspace-other");
        one.save(&record("default", Some("t1"), "https://one.test/", 1))
            .unwrap();
        assert!(
            two.load(&BrowserSessionId::from("default"))
                .unwrap()
                .is_none()
        );
        assert!(
            one.sessions_path().starts_with(
                dir.join("anvi")
                    .join("workspaces")
                    .join("workspace-default")
            )
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
