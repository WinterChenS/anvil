//! The host side of meetings: one recorder for the whole app, plus the store it
//! writes into.
//!
//! Lazily initialised on the first meeting command. A damaged meeting directory
//! or database must not stop Anvil from starting, so nothing here runs during
//! the normal launch path — the cost is paid when the user opens the page.

use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::layout::MeetingLayout;
use super::model::{
    self, AUDIO_READY, AUDIO_RECORDING, Meeting, NewMeeting, SOURCE_RECORDED, TranscriptHeader,
    TranscriptJob, codes,
};
use super::recording::{Recorder, Snapshot};
use super::store::Store;
use super::{Error, Result};

/// No recording in flight.
pub const IDLE: &str = "idle";

/// A failure the page can translate.
///
/// The code is the contract; the message is for the log and for a page that has
/// no sentence for that code yet.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireError {
    pub code: String,
    pub message: String,
}

impl WireError {
    #[must_use]
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
        }
    }
}

impl From<Error> for WireError {
    fn from(error: Error) -> Self {
        Self {
            code: error.code().to_string(),
            message: error.to_string(),
        }
    }
}

/// What `meeting_start` was asked for.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartRequest {
    /// `dual` | `mic`. Empty means `dual` when the platform supports it.
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub input_device: String,
    #[serde(default)]
    pub output_device: String,
    #[serde(default)]
    pub title: String,
}

/// A page of the meeting list.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingPage {
    pub items: Vec<Meeting>,
    pub total: i64,
}

/// Everything the detail page needs in one round trip.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingDetail {
    pub meeting: Meeting,
    pub active_job: Option<TranscriptJob>,
    pub transcript_versions: Vec<TranscriptHeader>,
}

struct Inner {
    store: Option<Store>,
    recorder: Option<Recorder>,
    /// Why the store could not be opened, if it could not.
    broken: Option<String>,
}

/// Tauri-managed state.
pub struct MeetingService {
    data_root: PathBuf,
    inner: Mutex<Inner>,
}

impl MeetingService {
    #[must_use]
    pub fn new(data_root: PathBuf) -> Self {
        Self {
            data_root,
            inner: Mutex::new(Inner {
                store: None,
                recorder: None,
                broken: None,
            }),
        }
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Inner>> {
        self.inner
            .lock()
            .map_err(|_| Error::Storage("meeting state is poisoned".to_string()))
    }

    fn layout(&self) -> MeetingLayout {
        MeetingLayout::new(&self.data_root)
    }

    /// Open the database once, repairing what a previous process left behind.
    fn open<'a>(&self, inner: &'a mut Inner) -> Result<&'a mut Store> {
        if let Some(reason) = &inner.broken {
            return Err(Error::Storage(reason.clone()));
        }
        if inner.store.is_none() {
            let outcome = (|| -> Result<Store> {
                let layout = self.layout();
                layout.ensure()?;
                let mut store = Store::open(&layout.database())?;
                let at = anvil_session::clock::now_rfc3339();
                store.reconcile(&layout, &at)?;
                // A delete that failed last time is retried here, and one that
                // fails again simply stays queued.
                let _ = store.sweep_cleanup(&layout);
                Ok(store)
            })();
            match outcome {
                Ok(store) => inner.store = Some(store),
                Err(error) => {
                    inner.broken = Some(error.to_string());
                    return Err(error);
                }
            }
        }
        inner
            .store
            .as_mut()
            .ok_or_else(|| Error::Storage("the meeting database is unavailable".to_string()))
    }

    // ------------------------------------------------------------ read paths

    pub fn capabilities(&self) -> super::devices::Capabilities {
        super::devices::capabilities()
    }

    pub fn devices(&self) -> Result<Vec<super::devices::AudioDeviceInfo>> {
        super::devices::list_devices()
    }

    pub fn list(&self, limit: i64, offset: i64) -> Result<MeetingPage> {
        let mut inner = self.lock()?;
        let store = self.open(&mut inner)?;
        Ok(MeetingPage {
            items: store.list(limit, offset)?,
            total: store.count()?,
        })
    }

    pub fn detail(&self, id: &str) -> Result<MeetingDetail> {
        let mut inner = self.lock()?;
        let store = self.open(&mut inner)?;
        Ok(MeetingDetail {
            meeting: store.meeting(id)?,
            active_job: store.active_job(id)?,
            transcript_versions: store.transcript_versions(id)?,
        })
    }

    /// The recording state, whether or not the page that started it is open.
    pub fn snapshot(&self) -> Snapshot {
        let Ok(inner) = self.inner.lock() else {
            return Snapshot {
                state: IDLE.to_string(),
                ..Snapshot::default()
            };
        };
        match &inner.recorder {
            Some(recorder) => recorder.snapshot(),
            None => Snapshot {
                state: IDLE.to_string(),
                ..Snapshot::default()
            },
        }
    }

    // --------------------------------------------------------- recording

    pub fn start(&self, request: &StartRequest) -> Result<Snapshot> {
        let mut inner = self.lock()?;
        if inner.recorder.is_some() {
            return Err(Error::conflict(
                codes::RECORDING_BUSY,
                "a recording is already running",
            ));
        }
        let store = self.open(&mut inner)?;
        let mode = match request.mode.as_str() {
            "" | model::MODE_DUAL => model::MODE_DUAL,
            model::MODE_MIC => model::MODE_MIC,
            other => {
                return Err(Error::conflict(
                    codes::UNSUPPORTED_PLATFORM,
                    format!("unknown capture mode '{other}'"),
                ));
            }
        };
        let caps = self.capabilities();
        if mode == model::MODE_DUAL && !caps.can_capture_system {
            return Err(Error::conflict(
                codes::UNSUPPORTED_PLATFORM,
                "system audio capture is not available on this platform",
            ));
        }

        let id = model::new_id();
        let at = anvil_session::clock::now_rfc3339();
        store.create(&NewMeeting {
            id: &id,
            title: &request.title,
            source: SOURCE_RECORDED,
            duration_ms: 0,
            audio_state: AUDIO_RECORDING,
            recording_mode: mode,
            input_device: &request.input_device,
            output_device: &request.output_device,
            at: &at,
        })?;

        match Recorder::start(
            &self.layout(),
            &id,
            mode,
            &request.input_device,
            &request.output_device,
        ) {
            Ok(recorder) => {
                let snapshot = recorder.snapshot();
                inner.recorder = Some(recorder);
                Ok(snapshot)
            }
            Err(error) => {
                // Nothing was captured, so the row must not survive as an
                // empty meeting the user cannot open.
                let code = error.code().to_string();
                let _ = store.purge(&id);
                let _ = self.layout().remove_item(&id);
                Err(Error::conflict(&code, error.to_string()))
            }
        }
    }

    /// Pause or resume whichever recording is running.
    ///
    /// The id is checked against the live recorder: an old floating control
    /// from a previous meeting must not pause the new one.
    pub fn set_paused(&self, recording_id: &str, paused: bool) -> Result<Snapshot> {
        let inner = self.lock()?;
        let recorder = inner.recorder.as_ref().ok_or_else(|| {
            Error::conflict(codes::STALE_RECORDING, "there is no recording to control")
        })?;
        if recorder.meeting_id() != recording_id {
            return Err(Error::conflict(
                codes::STALE_RECORDING,
                "that recording already ended",
            ));
        }
        if paused {
            recorder.pause()
        } else {
            recorder.resume()
        }
    }

    /// Finish the recording and publish its audio.
    pub fn stop(&self, recording_id: &str) -> Result<Meeting> {
        let mut inner = self.lock()?;
        let recorder = match inner.recorder.take() {
            Some(recorder) => recorder,
            None => {
                return Err(Error::conflict(
                    codes::STALE_RECORDING,
                    "there is no recording to stop",
                ));
            }
        };
        if recorder.meeting_id() != recording_id {
            // Put it back: a stale control must not end the live recording.
            inner.recorder = Some(recorder);
            return Err(Error::conflict(
                codes::STALE_RECORDING,
                "that recording already ended",
            ));
        }
        let meeting_id = recorder.meeting_id().to_string();
        let at = anvil_session::clock::now_rfc3339();
        let store = self.open(&mut inner)?;
        match recorder.stop() {
            Ok(finished) => {
                store.set_duration(&meeting_id, finished.duration_ms, &at)?;
                store.set_audio_state(&meeting_id, AUDIO_READY, "", &at)?;
                Ok(store.meeting(&meeting_id)?)
            }
            Err(error) => {
                // The partial file is still there; mark the meeting so the page
                // offers play/retry instead of pretending nothing happened.
                let code = error.code().to_string();
                let _ = store.set_audio_state(&meeting_id, model::AUDIO_RECOVERABLE, &code, &at);
                Err(Error::conflict(&code, error.to_string()))
            }
        }
    }

    // ------------------------------------------------------------- editing

    pub fn rename(&self, id: &str, title: &str) -> Result<Meeting> {
        let mut inner = self.lock()?;
        let store = self.open(&mut inner)?;
        let at = anvil_session::clock::now_rfc3339();
        Ok(store.rename(id, title, &at)?)
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        let mut inner = self.lock()?;
        if let Some(recorder) = &inner.recorder
            && recorder.meeting_id() == id
        {
            return Err(Error::conflict(
                codes::BUSY,
                "stop the recording before deleting it",
            ));
        }
        let at = anvil_session::clock::now_rfc3339();
        let layout = self.layout();
        let store = self.open(&mut inner)?;
        store.mark_cleanup(id, &at)?;
        // Delete immediately; a file that is still locked stays queued and is
        // retried at the next start-up.
        match store.sweep_cleanup(&layout) {
            Ok(_) => Ok(()),
            Err(error) if matches!(error, Error::NotFound(_)) => Ok(()),
            Err(_) => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meetings::model::{AUDIO_READY, MODE_DUAL, SOURCE_RECORDED};
    use crate::meetings::store::NewJob;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "anvil-service-{tag}-{}-{}",
            std::process::id(),
            model::new_id()
        ));
        std::fs::create_dir_all(&root).expect("temp root");
        root
    }

    fn idle_id() -> String {
        "mtg-0000000000000-0000".to_string()
    }

    #[test]
    fn an_idle_service_reports_idle_and_refuses_stale_controls() {
        let root = temp_root("idle");
        let service = MeetingService::new(root.clone());
        assert_eq!(service.snapshot().state, IDLE);
        // A floating control from a previous meeting must not be able to act.
        assert!(matches!(
            service.set_paused(&idle_id(), true),
            Err(Error::Conflict { ref code, .. }) if code == codes::STALE_RECORDING
        ));
        assert!(matches!(
            service.stop(&idle_id()),
            Err(Error::Conflict { ref code, .. }) if code == codes::STALE_RECORDING
        ));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn meetings_are_visible_renamable_and_deletable_through_the_service() {
        let root = temp_root("crud");
        let service = MeetingService::new(root.clone());
        // First call opens and reconciles the database.
        assert_eq!(service.list(10, 0).expect("list").total, 0);

        let id = model::new_id();
        {
            let layout = MeetingLayout::new(&root);
            let mut store = Store::open(&layout.database()).expect("store");
            store
                .create(&NewMeeting {
                    id: &id,
                    title: "周会",
                    source: SOURCE_RECORDED,
                    duration_ms: 0,
                    audio_state: AUDIO_READY,
                    recording_mode: MODE_DUAL,
                    input_device: "",
                    output_device: "",
                    at: "2026-12-09T04:00:00Z",
                })
                .expect("create");
            std::fs::create_dir_all(layout.item_dir(&id).expect("dir")).expect("mkdir");
            std::fs::write(layout.audio(&id).expect("audio"), b"not really audio").ok();
        }

        let page = service.list(10, 0).expect("list");
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].id, id);

        let renamed = service.rename(&id, "改名后的会议").expect("rename");
        assert_eq!(renamed.title, "改名后的会议");

        let detail = service.detail(&id).expect("detail");
        assert_eq!(detail.meeting.id, id);
        assert!(detail.active_job.is_none());
        assert!(detail.transcript_versions.is_empty());

        service.delete(&id).expect("delete");
        assert_eq!(service.list(10, 0).expect("list").total, 0);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_meeting_that_does_not_exist_is_not_found() {
        let root = temp_root("missing");
        let service = MeetingService::new(root.clone());
        let error = service.detail(&idle_id()).expect_err("detail must fail");
        assert!(matches!(error, Error::NotFound(_)));
        assert!(matches!(
            service.delete(&idle_id()),
            Err(Error::NotFound(_))
        ));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_meeting_with_a_running_job_cannot_be_deleted() {
        let root = temp_root("busy-job");
        let service = MeetingService::new(root.clone());
        service.list(10, 0).expect("open");
        let id = model::new_id();
        {
            let layout = MeetingLayout::new(&root);
            let mut store = Store::open(&layout.database()).expect("store");
            store
                .create(&NewMeeting {
                    id: &id,
                    title: "",
                    source: SOURCE_RECORDED,
                    duration_ms: 1_000,
                    audio_state: AUDIO_READY,
                    recording_mode: MODE_DUAL,
                    input_device: "",
                    output_device: "",
                    at: "2026-12-09T04:00:00Z",
                })
                .expect("create");
            std::fs::create_dir_all(layout.item_dir(&id).expect("dir")).expect("mkdir");
            std::fs::write(layout.audio(&id).expect("audio"), b"x").ok();
            store
                .enqueue_job(&NewJob {
                    job_id: &model::new_job_id(),
                    meeting_id: &id,
                    model_id: "whisper-small",
                    model_revision: "",
                    language: "auto",
                    at: "2026-12-09T04:01:00Z",
                })
                .expect("job");
        }
        assert!(matches!(
            service.delete(&id),
            Err(Error::Conflict { ref code, .. }) if code == codes::JOB_BUSY
        ));
        std::fs::remove_dir_all(&root).ok();
    }
}
