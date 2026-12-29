//! The host side of meetings: one recorder for the whole app, plus the store it
//! writes into.
//!
//! Lazily initialised on the first meeting command. A damaged meeting directory
//! or database must not stop Anvil from starting, so nothing here runs during
//! the normal launch path — the cost is paid when the user opens the page.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use super::handoff::{self, ChatHandoff};
use super::jobs::{self, JobContext, TinyAsrJob};
use super::language::{self, LanguageSetting};
use super::layout::MeetingLayout;
use super::live::LiveSpec;
use super::model::{
    self, AUDIO_READY, AUDIO_RECORDING, Meeting, NewMeeting, SOURCE_RECORDED, Segment,
    TranscriptHeader, TranscriptJob, codes,
};
use super::recording::{Recorder, Snapshot};
use super::playback::{Action, Playback, PlaybackState};
use super::store::{NewJob, Store};
use super::tinyasr_model::{self, TinyAsrPackSpec, TinyAsrPlan, TinyAsrStore};
use super::transcription::{self, EngineStore, ModelCatalog, ModelStatus, ModelStore};
use super::{Error, Result};

/// No recording in flight.
pub const IDLE: &str = "idle";

/// Event the host sends to the main window when a close was refused because a
/// recording is running.
pub const EXIT_EVENT: &str = "anvil://meeting-exit-requested";

/// Where the transcription language is stored in `meeting_settings`.
const LANGUAGE_KEY: &str = "transcription.language";
/// The models selected for the two transcription passes.
const MODEL_KEY: &str = "transcription.model";
const LIVE_MODEL_KEY: &str = "transcription.live_model";

/// Pick a selected model if it is installed, then the preferred default, then
/// any installed model in catalogue order. This is what makes a downloaded
/// model immediately effective after its predecessor was deleted.
fn choose_model(stored: Option<&str>, preferred: &str, installed: &[&'static str]) -> String {
    if let Some(id) = stored.filter(|id| installed.contains(id)) {
        return id.to_string();
    }
    if installed.contains(&preferred) {
        return preferred.to_string();
    }
    installed.first().copied().unwrap_or(preferred).to_string()
}

/// The language inside a TinyASR pack a setting asks for, when the selected
/// pack is not the one the setting would pick on its own.
///
/// The settings page lets the user select any language pack; the language
/// setting then names the language within that pack. A pack that has the
/// requested language runs it, otherwise the locale's language if the pack has
/// it, otherwise English, otherwise whatever the pack's first language is.
fn tinyasr_language_for(spec: &TinyAsrPackSpec, wanted: &str, locale: &str) -> &'static str {
    if let Some(code) = spec.languages.iter().find(|code| **code == wanted) {
        return code;
    }
    let by_locale = tinyasr_model::language_for_locale(locale);
    if let Some(code) = spec.languages.iter().find(|code| **code == by_locale) {
        return code;
    }
    if let Some(code) = spec
        .languages
        .iter()
        .find(|code| **code == tinyasr_model::DEFAULT_LANGUAGE)
    {
        return code;
    }
    spec.languages
        .first()
        .copied()
        .unwrap_or(tinyasr_model::DEFAULT_LANGUAGE)
}

/// The TinyASR plan a job or preview runs with.
///
/// `setting` is the stored or requested language setting, `locale` the
/// operating system's; the effective store decides the pack, so a pack the
/// user selected explicitly wins over the one the setting alone would pick.
/// `live` drops language detection: the rolling preview starts at once in the
/// plan's language, while the final pass can still run `tinylid`.
fn tinyasr_plan_for(
    store: &TinyAsrStore,
    setting: &str,
    locale: &str,
    live: bool,
) -> TinyAsrPlan {
    let base = tinyasr_model::plan_for_setting(setting, locale);
    let spec = store.spec();
    let language = if base.pack_id == spec.id {
        base.language
    } else {
        tinyasr_language_for(spec, base.language, locale)
    };
    TinyAsrPlan {
        pack_id: spec.id,
        language,
        detect: base.detect && !live,
    }
}

/// The language a job is given, from the stored choice and an optional override.
///
/// Both passes go through this: the final transcript and the rolling preview are
/// the same meeting, and the preview used to be started from the default choice
/// instead of the stored one — a Chinese setting produced an English preview.
fn effective_language(
    stored: Option<&str>,
    requested: Option<&str>,
    system: &str,
) -> &'static str {
    match requested.map(str::trim).filter(|value| !value.is_empty()) {
        None | Some(language::SETTING_SYSTEM) => {
            let setting = stored.unwrap_or(language::DEFAULT);
            language::resolve(setting, system)
        }
        Some(value) => match language::normalize(value) {
            language::SETTING_SYSTEM => language::resolve(language::SETTING_SYSTEM, system),
            other => other,
        },
    }
}

/// The meters, on their own. Read at animation rate while a recording runs.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Levels {
    pub state: String,
    pub mic_level: f32,
    pub system_level: f32,
    pub revision: u64,
}

impl Default for Levels {
    fn default() -> Self {
        Self {
            state: IDLE.to_string(),
            mic_level: 0.0,
            system_level: 0.0,
            revision: 0,
        }
    }
}

/// The snapshot shown when no recording is in flight.
#[must_use]
pub fn idle_snapshot() -> Snapshot {
    Snapshot {
        state: IDLE.to_string(),
        ..Snapshot::default()
    }
}

/// Which characters of `original` are missing from `kept`: the first change to
/// the last, so deleting from the middle of a line gives one span, not two.
fn removed_span(original: &[char], kept: &[char]) -> (usize, usize) {
    let mut prefix = 0;
    while prefix < original.len() && prefix < kept.len() && original[prefix] == kept[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < original.len() - prefix
        && suffix < kept.len() - prefix
        && original[original.len() - 1 - suffix] == kept[kept.len() - 1 - suffix]
    {
        suffix += 1;
    }
    (prefix, original.len() - suffix)
}

/// Whether the floating recorder stays on screen when the app is in front.
const OVERLAY_KEY: &str = "overlay.pinned";

/// Whether a recording also runs the rolling preview pass.
///
/// Worth a switch: the pass keeps one core busy for the length of the meeting,
/// and someone on battery may prefer the final transcript only.
const LIVE_KEY: &str = "transcription.live";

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

/// What the floating recorder needs to know.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayView {
    pub pinned: bool,
    /// Empty when nothing is being recorded.
    pub recording_id: String,
    pub state: String,
    /// Folded into the square. Filled in by the command, which can see the
    /// window; the recorder itself does not know what shape it is drawn in.
    pub collapsed: bool,
}

/// One published transcript, for the detail page.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptView {
    pub header: TranscriptHeader,
    /// One page of the transcript, in order.
    pub segments: Vec<Segment>,
    /// Segments in the whole version, so the page can page through it.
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
    /// The rolling transcript of the recording above, when one is running.
    live: Option<super::live::Pass>,
    /// Why the store could not be opened, if it could not.
    broken: Option<String>,
    /// The window handle used to emit transcription events, once Tauri has one.
    app: Option<tauri::AppHandle>,
}

/// A running transcription, from the service's side. The database owns the
/// status; this only carries the flag the engine polls to stop early.
struct ActiveJob {
    job_id: String,
    cancel: Arc<AtomicBool>,
}

/// A model download in flight.
struct DownloadState {
    running: bool,
    model_id: Option<String>,
    cancel: Option<Arc<AtomicBool>>,
    /// The last failure for each model, so one bad mirror does not color another
    /// model's row after the user switches.
    errors: HashMap<String, String>,
}

/// The one import the host is running, if any.
///
/// One at a time: a second file dropped while the first is decoding would double
/// the memory and the CPU of an operation the user is waiting on, and a cancel
/// would have to guess which of the two it meant.
#[derive(Default)]
struct ImportState {
    cancel: Option<Arc<AtomicBool>>,
}

/// Tauri-managed state.
pub struct MeetingService {
    data_root: PathBuf,
    /// The Whisper weights that came with the app, when this build shipped any.
    bundled_model: Option<PathBuf>,
    inner: Mutex<Inner>,
    /// True while `inner.recorder` holds a live recording.
    ///
    /// The close handler and the floating-window poller ask every few hundred
    /// milliseconds. Taking `inner` just to learn that no recording runs used
    /// to make those polls wait behind a database or transcription operation,
    /// and a window close could stall on the same lock.
    recording_active: AtomicBool,
    /// The active recording's `(recording_id, state)`, published by start,
    /// pause/resume and stop. Kept separate from `inner` so the window-close
    /// handler can ask without waiting behind a database, capture or model
    /// operation — and recovered from poisoning rather than dropping to None.
    recording_summary: Mutex<Option<(String, String)>>,
    download: Arc<Mutex<DownloadState>>,
    active_job: Mutex<Option<ActiveJob>>,
    import: Mutex<ImportState>,
    /// The one meeting playing right now, if any.
    ///
    /// Lock order everywhere in this file is player → inner: playback stops
    /// before the database is touched, so a recording that is starting never
    /// waits on a stream that is being torn down.
    player: Mutex<Option<Playback>>,
}

impl MeetingService {
    #[must_use]
    pub fn new(data_root: PathBuf) -> Self {
        Self::with_bundled_model(data_root, None)
    }

    /// `bundled` is the weights that came inside the installer, if this build
    /// shipped any: without it the model is a 252 MiB download the user may not
    /// be able to make.
    #[must_use]
    pub fn with_bundled_model(data_root: PathBuf, bundled: Option<PathBuf>) -> Self {
        Self {
            data_root,
            bundled_model: bundled,
            inner: Mutex::new(Inner {
                store: None,
                recorder: None,
                live: None,
                broken: None,
                app: None,
            }),
            recording_active: AtomicBool::new(false),
            recording_summary: Mutex::new(None),
            download: Arc::new(Mutex::new(DownloadState {
                running: false,
                model_id: None,
                cancel: None,
                errors: HashMap::new(),
            })),
            active_job: Mutex::new(None),
            import: Mutex::new(ImportState::default()),
            player: Mutex::new(None),
        }
    }

    /// One model store for either engine: Whisper weights first, then a
    /// TinyASR language pack. The bundled legacy Whisper copy is still
    /// accepted where it exists.
    fn store_for(&self, id: &str) -> Option<EngineStore> {
        if let Some(spec) = transcription::model_spec(id) {
            let bundled = self
                .bundled_model
                .as_ref()
                .map(|path| path.with_file_name(spec.file));
            return Some(EngineStore::Whisper(ModelStore::for_spec(
                &self.data_root,
                spec,
                bundled,
            )));
        }
        TinyAsrStore::for_id(&self.data_root, id).map(EngineStore::TinyAsr)
    }

    fn any_installed(&self, id: &str) -> bool {
        self.store_for(id)
            .and_then(|store| store.resolved())
            .is_some()
    }

    /// The TinyASR packs in catalogue order: the locale's recommended pack
    /// first, then the other installed packs, then the remaining packs.
    ///
    /// The recommended pack has to be first even when nothing is installed:
    /// the settings page puts the first model at the top and `choose_model`
    /// falls back to it when the user has no installs yet.
    fn tinyasr_specs(&self) -> Vec<&'static TinyAsrPackSpec> {
        let preferred = tinyasr_model::pack_for_locale(&language::system_locale());
        let mut ordered: Vec<&'static TinyAsrPackSpec> = vec![preferred];
        for spec in tinyasr_model::PACKS {
            if spec.id != preferred.id && self.any_installed(spec.id) {
                ordered.push(spec);
            }
        }
        for spec in tinyasr_model::PACKS {
            if !ordered.iter().any(|existing| existing.id == spec.id) {
                ordered.push(spec);
            }
        }
        ordered
    }

    /// Every installed model id, in catalogue order: TinyASR packs first,
    /// then the compatible Whisper models.
    fn installed_ids(&self) -> Vec<&'static str> {
        let mut installed: Vec<&'static str> = Vec::new();
        for spec in self.tinyasr_specs() {
            if self.any_installed(spec.id) {
                installed.push(spec.id);
            }
        }
        for spec in transcription::MODELS {
            if self.any_installed(spec.id) {
                installed.push(spec.id);
            }
        }
        installed
    }

    /// The model this machine's language recommends: the TinyASR pack for the
    /// operating system's locale (English when the locale is unknown).
    fn preferred_model_id(&self) -> String {
        transcription::preferred_model_id(&language::system_locale())
    }

    /// The final/live model that is actually usable right now.
    ///
    /// A selected model wins only if its file is present. If it was deleted or
    /// never downloaded, the preferred default wins when installed, then the
    /// first installed model in catalogue order, so downloading a model is
    /// enough to make it effective even when it is not the default.
    fn effective_ids(&self) -> (String, String) {
        let (stored_final, stored_live) = self.stored_model_ids();
        let installed = self.installed_ids();
        let preferred = self.preferred_model_id();
        let final_id = choose_model(stored_final.as_deref(), &preferred, &installed);
        let live_id = choose_model(stored_live.as_deref(), &preferred, &installed);
        (final_id, live_id)
    }

    fn stored_model_ids(&self) -> (Option<String>, Option<String>) {
        let Ok(mut inner) = self.inner.lock() else {
            return (None, None);
        };
        let Ok(store) = self.open(&mut inner) else {
            return (None, None);
        };
        (
            store.setting(MODEL_KEY).ok().flatten(),
            store.setting(LIVE_MODEL_KEY).ok().flatten(),
        )
    }

    fn effective_final_store(&self) -> Option<EngineStore> {
        let (id, _) = self.effective_ids();
        self.store_for(&id)
    }

    fn effective_live_store(&self) -> Option<EngineStore> {
        let (_, id) = self.effective_ids();
        self.store_for(&id)
    }

    /// Give the service a window handle so background work can report progress.
    /// Called once from the Tauri setup hook; tests never call it and simply
    /// run without events.
    pub fn attach(&self, app: tauri::AppHandle) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.app = Some(app);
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

    /// One published transcript, newest version unless one is named.
    ///
    /// Paged: a two-hour meeting is thousands of segments, and the page renders
    /// them a screenful at a time.
    /// Apply anything the reader marked while the meeting was still running.
    ///
    /// Done on read rather than on publish: the job thread has paths, not the
    /// service, and the first read after the transcript lands is exactly when
    /// the result has to be right. The list is cleared, so this runs once.
    fn settle_deletions(&self, meeting_id: &str, version: i64) {
        if version <= 0 {
            return;
        }
        match super::deletions::list(&self.layout(), meeting_id) {
            Ok(ranges) if ranges.is_empty() => return,
            Ok(_) => {}
            Err(error) => {
                crate::log::warn(format!(
                    "meetings: the deletion list of {meeting_id} could not be read: {error}"
                ));
                return;
            }
        }
        if let Err(error) = self.apply_deletions(meeting_id, version) {
            crate::log::error(format!(
                "meetings: applying the deletions of {meeting_id} failed: {} ({})",
                error.code(),
                error
            ));
        }
    }

    pub fn transcript(
        &self,
        meeting_id: &str,
        version: Option<i64>,
        limit: i64,
        offset: i64,
    ) -> Result<TranscriptView> {
        {
            let mut inner = self.lock()?;
            let store = self.open(&mut inner)?;
            let active = store.meeting(meeting_id)?.active_transcript_version;
            let wanted = version.filter(|value| *value > 0).unwrap_or(active);
            drop(inner);
            self.settle_deletions(meeting_id, wanted);
        }
        let mut inner = self.lock()?;
        let store = self.open(&mut inner)?;
        let meeting = store.meeting(meeting_id)?;
        let version = version
            .filter(|value| *value > 0)
            .unwrap_or(meeting.active_transcript_version);
        if version <= 0 {
            return Err(Error::NotFound(format!("{meeting_id} has no transcript")));
        }
        Ok(TranscriptView {
            header: store.transcript_header(meeting_id, version)?,
            segments: store.segments(meeting_id, version, limit, offset)?,
            total: store.segment_count(meeting_id, version)?,
        })
    }

    /// Materialise one transcript version as a Markdown file a conversation can
    /// be given.
    ///
    /// Only published versions are read: a snapshot of a transcript still being
    /// written would be a document the user could not reproduce later. Nothing
    /// here reaches the network, starts an agent or changes the meeting row.
    pub fn prepare_chat(&self, meeting_id: &str, version: Option<i64>) -> Result<ChatHandoff> {
        if let Some(version) = version.filter(|value| *value > 0) {
            self.settle_deletions(meeting_id, version);
        }
        let (meeting, header, segments) = {
            let mut inner = self.lock()?;
            let store = self.open(&mut inner)?;
            let meeting = store.meeting(meeting_id)?;
            // Same rule as [`Self::transcript`]: a page that has not been told
            // which version is active yet sends nothing or zero.
            let version = version
                .filter(|value| *value > 0)
                .unwrap_or(meeting.active_transcript_version);
            if version <= 0 {
                return Err(Error::NotFound(format!("{meeting_id} has no transcript")));
            }
            let header = store.transcript_header(meeting_id, version)?;
            let total = store.segment_count(meeting_id, version)?;
            let mut segments: Vec<Segment> = Vec::with_capacity(total.clamp(0, 4_096) as usize);
            // The store pages every read; a two-hour meeting needs all of them
            // in one file, so the loop is the read side of that cap.
            while (segments.len() as i64) < total {
                let page = store.segments(meeting_id, version, 1_000, segments.len() as i64)?;
                if page.is_empty() {
                    break;
                }
                segments.extend(page);
            }
            (meeting, header, segments)
        };

        // A title is written into the snapshot as one heading line, so the
        // stored value is cleaned again rather than trusted to be one line.
        let title = model::clean_title(&meeting.title, "会议");
        let markdown = handoff::render_markdown(
            &title,
            header.version,
            &header.model,
            &header.language,
            meeting.duration_ms,
            &segments,
        );
        // The write happens with the lock released: it is file I/O next to a
        // page that keeps polling the list while the snapshot is produced.
        let path = handoff::write_snapshot(&self.layout(), meeting_id, header.version, &markdown)?;

        Ok(ChatHandoff {
            path: crate::workspace::display_path(&path),
            title,
            version: header.version,
            language: header.language,
            duration_ms: meeting.duration_ms,
            segments: segments.len() as i64,
            prompt: handoff::CHAT_PROMPT.to_string(),
        })
    }

    /// The rolling transcript of the recording in flight, if there is one.
    pub fn live_transcript(&self) -> super::live::LiveView {
        let Ok(inner) = self.inner.lock() else {
            return super::live::LiveView::default();
        };
        inner
            .live
            .as_ref()
            .map(|pass| pass.live().snapshot())
            .unwrap_or_default()
    }

    /// Whether a recording is in flight, without taking the service lock.
    #[must_use]
    pub fn recording_active(&self) -> bool {
        self.recording_active.load(Ordering::Acquire)
    }

    /// The recording in flight, if any: its id and state.
    ///
    /// The exit path asks this before closing a window or handing the app to an
    /// installer. Both would otherwise discard a capture the user is relying on.
    /// When the lock-free flag says nothing is recording this never touches
    /// `inner`, so an idle close cannot wait on an unrelated operation.
    pub fn active_recording(&self) -> Option<(String, String)> {
        if !self.recording_active() {
            return None;
        }
        // A poisoned service lock means the recorder cannot be controlled
        // (stop would fail on the same lock). Answering "nothing to protect"
        // lets the close preference act instead of showing a dead prompt.
        if self.inner.is_poisoned() {
            return None;
        }
        self.recording_summary
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn publish_recording_summary(&self, recording_id: &str, state: &str) {
        *self
            .recording_summary
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Some((recording_id.to_string(), state.to_string()));
    }

    fn clear_recording_summary(&self) {
        *self
            .recording_summary
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }

    /// The recording state, whether or not the page that started it is open.
    /// Just the meters. The page reads these many times a second while a
    /// recording runs, so they are kept off the snapshot the whole provider
    /// re-renders on: a level that arrives once a second is a bar that jumps
    /// once a second.
    pub fn levels(&self) -> Levels {
        let snapshot = self.snapshot();
        Levels {
            state: snapshot.state,
            mic_level: snapshot.mic_level,
            system_level: snapshot.system_level,
            revision: snapshot.revision,
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        if !self.recording_active() {
            return idle_snapshot();
        }
        let Ok(inner) = self.inner.lock() else {
            return idle_snapshot();
        };
        match &inner.recorder {
            Some(recorder) => recorder.snapshot(),
            None => idle_snapshot(),
        }
    }

    // -------------------------------------------------------- transcription

    /// The language setting, what it resolves to today, and what the machine is
    /// in — the three values the page needs to render one select.
    pub fn language(&self) -> Result<LanguageSetting> {
        let mut inner = self.lock()?;
        let store = self.open(&mut inner)?;
        let stored = store
            .setting(LANGUAGE_KEY)?
            .unwrap_or_else(|| language::DEFAULT.to_string());
        drop(inner);
        let setting = language::normalize(&stored).to_string();
        let system = language::system_locale();
        Ok(LanguageSetting {
            effective: language::resolve(&setting, &system).to_string(),
            setting,
            system,
        })
    }

    /// Whether the floating recorder is pinned, and whether a recording exists
    /// for it to control.
    pub fn overlay(&self) -> Result<OverlayView> {
        let mut inner = self.lock()?;
        let store = self.open(&mut inner)?;
        let pinned = store
            .setting(OVERLAY_KEY)?
            .map(|value| value == "true")
            .unwrap_or(false);
        drop(inner);
        let (recording_id, state) = self
            .active_recording()
            .unwrap_or_else(|| (String::new(), IDLE.to_string()));
        Ok(OverlayView {
            pinned,
            recording_id,
            state,
            // Filled in by the command, which can see the window's shape.
            collapsed: false,
        })
    }

    /// Pin or unpin the floating recorder. Persisted: the choice is about the
    /// user's desk, not about this launch.
    pub fn set_overlay_pinned(&self, pinned: bool) -> Result<OverlayView> {
        {
            let mut inner = self.lock()?;
            let store = self.open(&mut inner)?;
            store.set_setting(OVERLAY_KEY, if pinned { "true" } else { "false" })?;
        }
        self.overlay()
    }

    /// Meetings whose notes turn is due.
    pub fn notes_candidates(&self, now_ms: i64) -> Result<Vec<String>> {
        let mut inner = self.lock()?;
        let store = self.open(&mut inner)?;
        super::notes::waiting(&store, now_ms)
    }

    /// Take one of them, so a second supervisor leaves it alone.
    pub fn claim_notes(&self, meeting_id: &str, now_ms: i64) -> Result<bool> {
        let mut inner = self.lock()?;
        let store = self.open(&mut inner)?;
        super::notes::claim(store, meeting_id, now_ms)
    }

    /// Record how the turn ended and spend the promise.
    pub fn finish_notes(&self, meeting_id: &str, sent: bool) -> Result<()> {
        let mut inner = self.lock()?;
        let store = self.open(&mut inner)?;
        super::notes::finish(store, meeting_id, sent)
    }

    /// Folder of one meeting: where a notes turn runs and where it writes.
    pub fn meeting_folder(&self, meeting_id: &str) -> Option<std::path::PathBuf> {
        self.layout().item_dir(meeting_id).ok()
    }

    /// The published WAV of a meeting.
    ///
    /// The path is computed, not checked: a meeting whose audio was quarantined
    /// still has a meeting, and the caller decides whether the file's absence is
    /// an error.
    pub fn audio_path(&self, meeting_id: &str) -> Result<std::path::PathBuf> {
        self.layout().audio(meeting_id)
    }

    pub fn meeting_title(&self, meeting_id: &str) -> Result<String> {
        let mut inner = self.lock()?;
        let store = self.open(&mut inner)?;
        Ok(store.meeting(meeting_id)?.title)
    }

    /// Record a deletion for a meeting that is still being recorded.
    ///
    /// The live transcript is a preview; the one that counts is written after
    /// the audio is sealed. So the range is remembered now and applied then.
    pub fn mark_deletion(&self, meeting_id: &str, start_ms: i64, end_ms: i64) -> Result<Vec<super::deletions::Range>> {
        {
            let mut inner = self.lock()?;
            let store = self.open(&mut inner)?;
            store.meeting(meeting_id)?;
        }
        super::deletions::mark(&self.layout(), meeting_id, start_ms, end_ms)
    }

    pub fn pending_deletions(&self, meeting_id: &str) -> Result<Vec<super::deletions::Range>> {
        super::deletions::list(&self.layout(), meeting_id)
    }

    /// Apply every recorded deletion to a freshly published transcript.
    ///
    /// Called by the job that publishes it: the text and the audio are handled
    /// together, so a meeting never plays words the transcript says are gone.
    pub fn apply_deletions(&self, meeting_id: &str, version: i64) -> Result<usize> {
        let ranges = super::deletions::list(&self.layout(), meeting_id)?;
        if ranges.is_empty() {
            return Ok(0);
        }
        for range in &ranges {
            if let Ok(path) = self.layout().audio(meeting_id) {
                let _ = super::mute::mute_range(&path, range.start_ms, range.end_ms);
            }
        }
        {
            let mut inner = self.lock()?;
            let store = self.open(&mut inner)?;
            let segments = store.segments(meeting_id, version, 2_000, 0)?;
            for segment in segments {
                match super::deletions::trim_text(&segment, &ranges) {
                    Some(text) if text != segment.text => {
                        store.set_segment_text(meeting_id, version, &segment.segment_id, &text)?;
                    }
                    Some(_) => {}
                    None => {
                        store.delete_segment(meeting_id, version, &segment.segment_id)?;
                    }
                }
            }
        }
        super::deletions::clear(&self.layout(), meeting_id)?;
        Ok(ranges.len())
    }

    /// Delete one line of transcript, and silence the audio it came from.
    ///
    /// One call, two effects, in that order: the row goes first, because a mute
    /// that landed while the text stayed would be a transcript claiming words
    /// nobody can hear.
    pub fn delete_line(&self, meeting_id: &str, version: i64, segment_id: &str) -> Result<()> {
        let (audio, segment) = {
            let mut inner = self.lock()?;
            let store = self.open(&mut inner)?;
            let meeting = store.meeting(meeting_id)?;
            if meeting.audio_state != "ready" {
                return Err(Error::conflict(
                    codes::STORAGE_UNAVAILABLE,
                    "this meeting has no playable audio",
                ));
            }
            let version = if version > 0 {
                version
            } else {
                meeting.active_transcript_version
            };
            let segment = store
                .segment(meeting_id, version, segment_id)?
                .ok_or_else(|| Error::NotFound(segment_id.to_string()))?;
            store.delete_segment(meeting_id, version, segment_id)?;
            (meeting.audio_rel_path, segment)
        };
        let _ = audio;
        let path = self.layout().audio(meeting_id)?;
        super::mute::mute_range(&path, segment.start_ms, segment.end_ms)
            .map_err(|message| Error::Storage(message))?;
        Ok(())
    }

    /// Delete several segments at once: one action, one confirmation.
    ///
    /// The transcript rows go first and the audio second, because the rows are
    /// what the reader sees: if silencing fails half-way, the meeting says what
    /// was deleted and the log carries the error, rather than the reverse.
    pub fn delete_lines(&self, meeting_id: &str, version: i64, segment_ids: &[String]) -> Result<usize> {
        if segment_ids.is_empty() {
            return Ok(0);
        }
        let spans = {
            let mut inner = self.lock()?;
            let store = self.open(&mut inner)?;
            let meeting = store.meeting(meeting_id)?;
            if meeting.audio_state != "ready" {
                return Err(Error::conflict(
                    codes::STORAGE_UNAVAILABLE,
                    "this meeting has no playable audio",
                ));
            }
            let version = if version > 0 {
                version
            } else {
                meeting.active_transcript_version
            };
            let mut spans = Vec::with_capacity(segment_ids.len());
            for segment_id in segment_ids {
                // A stale id (the row was deleted in another window) is skipped
                // rather than failing the whole selection.
                let Some(segment) = store.segment(meeting_id, version, segment_id)? else {
                    continue;
                };
                store.delete_segment(meeting_id, version, segment_id)?;
                spans.push((segment.start_ms, segment.end_ms));
            }
            spans
        };
        let path = self.layout().audio(meeting_id)?;
        for (start, end) in &spans {
            super::mute::mute_range(&path, *start, *end).map_err(Error::Storage)?;
        }
        Ok(spans.len())
    }

    /// Replace a segment's text, and silence the part of the audio the removed
    /// words covered.
    ///
    /// The characters and the audio are different media, so the range is
    /// estimated from the removed text's share of the line: close enough that
    /// playing the meeting back no longer says what was deleted, and honest that
    /// it is an estimate.
    pub fn delete_selection(
        &self,
        meeting_id: &str,
        version: i64,
        segment_id: &str,
        text: &str,
    ) -> Result<()> {
        let mut inner = self.lock()?;
        let store = self.open(&mut inner)?;
        let meeting = store.meeting(meeting_id)?;
        let version = if version > 0 {
            version
        } else {
            meeting.active_transcript_version
        };
        let segment = store
            .segments(meeting_id, version, 2_000, 0)?
            .into_iter()
            .find(|segment| segment.segment_id == segment_id)
            .ok_or_else(|| Error::NotFound(segment_id.to_string()))?;

        let chars: Vec<char> = segment.text.chars().collect();
        let kept: Vec<char> = text.chars().collect();
        let (from, to) = removed_span(&chars, &kept);
        store.set_segment_text(meeting_id, version, segment_id, text)?;
        drop(inner);

        if to > from {
            let length = (segment.end_ms - segment.start_ms).max(1) as f64;
            let start = segment.start_ms + (length * from as f64 / chars.len() as f64) as i64;
            let end = segment.start_ms + (length * to as f64 / chars.len() as f64) as i64;
            let path = self.layout().audio(meeting_id)?;
            super::mute::mute_range(&path, start, end)
                .map_err(|message| Error::Storage(message))?;
        }
        Ok(())
    }

    /// Files this meeting produced: the notes the agent wrote, and any image it
    /// exported beside them.
    pub fn artifacts(&self, meeting_id: &str) -> Result<Vec<super::artifacts::Artifact>> {
        {
            let mut inner = self.lock()?;
            let store = self.open(&mut inner)?;
            // The row must exist, so a stale id reports not-found instead of
            // returning an empty list that looks like "no notes yet".
            store.meeting(meeting_id)?;
        }
        super::artifacts::list(&self.layout(), meeting_id)
    }

    /// One artifact by name, resolved inside this meeting's notes folder.
    pub fn artifact_path(&self, meeting_id: &str, name: &str) -> Result<PathBuf> {
        super::artifacts::resolve(&self.layout(), meeting_id, name)
    }

    /// Take the meeting's name from the notes it produced.
    ///
    /// Only when the user left it unnamed: a name someone typed is never
    /// replaced by one a model chose.
    pub fn adopt_title(&self, meeting_id: &str) -> Result<Option<String>> {
        let current = {
            let mut inner = self.lock()?;
            let store = self.open(&mut inner)?;
            store.meeting(meeting_id)?.title
        };
        if !model::unnamed_title(&current) {
            return Ok(None);
        }
        let notes = super::artifacts::list(&self.layout(), meeting_id)?;
        for artifact in notes.iter().filter(|artifact| artifact.kind == "html") {
            let path = super::artifacts::resolve(&self.layout(), meeting_id, &artifact.name)?;
            let Some(title) = super::artifacts::html_title(&path) else {
                continue;
            };
            return self.rename(meeting_id, &title).map(|meeting| Some(meeting.title));
        }
        Ok(None)
    }

    /// Whether this meeting asked for an automatic summary when it ended.
    ///
    /// Stored per meeting rather than per session: the page that stops the
    /// recording may be gone by the time the transcript lands, and the choice
    /// has to outlive it.
    pub fn summary_requested(&self, meeting_id: &str) -> Result<bool> {
        let mut inner = self.lock()?;
        let store = self.open(&mut inner)?;
        Ok(store
            .setting(&format!("summary.{meeting_id}"))?
            .map(|value| value == "true")
            .unwrap_or(false))
    }

    pub fn set_summary_requested(&self, meeting_id: &str, requested: bool) -> Result<bool> {
        {
            let mut inner = self.lock()?;
            let store = self.open(&mut inner)?;
            // The row must exist: a stale id would otherwise store a preference
            // for a meeting that was deleted.
            store.meeting(meeting_id)?;
            store.set_setting(
                &format!("summary.{meeting_id}"),
                if requested { "true" } else { "false" },
            )?;
        }
        self.summary_requested(meeting_id)
    }

    /// Whether the rolling preview runs while recording. On unless turned off.
    pub fn live_preview(&self) -> Result<bool> {
        let mut inner = self.lock()?;
        let store = self.open(&mut inner)?;
        Ok(store
            .setting(LIVE_KEY)?
            .map(|value| value != "false")
            .unwrap_or(true))
    }

    pub fn set_live_preview(&self, enabled: bool) -> Result<bool> {
        {
            let mut inner = self.lock()?;
            let store = self.open(&mut inner)?;
            store.set_setting(LIVE_KEY, if enabled { "true" } else { "false" })?;
        }
        self.live_preview()
    }

    /// Store a choice. `system` is the default and the one that follows the OS.
    pub fn set_language(&self, value: &str) -> Result<LanguageSetting> {
        let normalized = language::normalize(value);
        {
            let mut inner = self.lock()?;
            let store = self.open(&mut inner)?;
            store.set_setting(LANGUAGE_KEY, normalized)?;
        }
        self.language()
    }

    /// What the settings page needs: every known model, its download state and
    /// the two effective selections.
    pub fn model_catalog(&self) -> Result<ModelCatalog> {
        let (stored_final, stored_live) = self.stored_model_ids();
        let installed = self.installed_ids();
        let preferred = self.preferred_model_id();
        let final_model = choose_model(stored_final.as_deref(), &preferred, &installed);
        let live_model = choose_model(stored_live.as_deref(), &preferred, &installed);
        let download = self
            .download
            .lock()
            .map_err(|_| Error::Storage("model download state is poisoned".to_string()))?;
        let mut models = Vec::with_capacity(
            tinyasr_model::PACKS.len() + transcription::MODELS.len(),
        );
        // Recommended pack, other installed packs, remaining packs, then the
        // compatible Whisper models: the settings page renders the list in
        // this order and folds the tail behind "other languages".
        for spec in self.tinyasr_specs() {
            let Some(store) = self.store_for(spec.id) else {
                continue;
            };
            let mut status = store.status();
            status.recommended = spec.id == preferred.as_str();
            status.downloading = download.running && download.model_id.as_deref() == Some(spec.id);
            status.error = download.errors.get(spec.id).cloned();
            models.push(status);
        }
        for spec in transcription::MODELS {
            let Some(store) = self.store_for(spec.id) else {
                continue;
            };
            let mut status = store.status();
            status.downloading = download.running && download.model_id.as_deref() == Some(spec.id);
            status.error = download.errors.get(spec.id).cloned();
            models.push(status);
        }
        Ok(ModelCatalog {
            models,
            final_model,
            live_model,
        })
    }

    /// Legacy single-model status, kept for older callers and tests.
    pub fn model_status(&self) -> ModelStatus {
        let (final_id, _) = self.effective_ids();
        let mut status = self
            .store_for(&final_id)
            .map(|store| store.status())
            .unwrap_or_else(|| {
                EngineStore::Whisper(ModelStore::new(&self.data_root)).status()
            });
        if let Ok(download) = self.download.lock() {
            status.downloading =
                download.running && download.model_id.as_deref() == Some(final_id.as_str());
            status.error = download.errors.get(&final_id).cloned();
        }
        status
    }

    /// Start one model download on its own thread.
    ///
    /// The command returns immediately; `model_catalog` is the progress read.
    /// Only one download runs at a time, but any model can be chosen.
    pub fn install_model(&self, model_id: Option<&str>) -> Result<ModelCatalog> {
        let id = model_id
            .filter(|id| !id.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| self.effective_ids().0);
        let models = self.store_for(&id).ok_or_else(|| {
            Error::conflict(codes::MODEL_MISSING, format!("unknown model {id}"))
        })?;
        if models.status().installed {
            return self.model_catalog();
        }
        let mut download = self
            .download
            .lock()
            .map_err(|_| Error::Storage("model download state is poisoned".to_string()))?;
        if download.running {
            return Err(Error::conflict(
                codes::JOB_BUSY,
                "a model download is already running",
            ));
        }
        let cancel = Arc::new(AtomicBool::new(false));
        download.running = true;
        download.model_id = Some(id.clone());
        download.errors.remove(&id);
        download.cancel = Some(Arc::clone(&cancel));
        drop(download);

        let state = Arc::clone(&self.download);
        let thread_id = id.clone();
        std::thread::spawn(move || {
            let outcome = models.install(&cancel, |_, _| {});
            if let Err(error) = &outcome {
                crate::log::error(format!(
                    "meetings: model {thread_id} could not be installed: {} ({})",
                    error.code(),
                    error
                ));
            }
            if let Ok(mut download) = state.lock() {
                download.running = false;
                download.model_id = None;
                download.cancel = None;
                if let Err(error) = outcome {
                    download.errors.insert(thread_id, error.code().to_string());
                }
            }
        });
        self.model_catalog()
    }

    /// Stop the running download. Its `.partial` file is kept for resume.
    pub fn cancel_model_download(&self) -> Result<ModelCatalog> {
        if let Ok(download) = self.download.lock()
            && let Some(cancel) = &download.cancel
        {
            cancel.store(true, Ordering::Relaxed);
        }
        self.model_catalog()
    }

    /// Select an installed model for one pass.
    ///
    /// Selection is deliberately limited to installed files: a stored id that
    /// has no bytes on disk would make the next job fail with "model missing"
    /// and look like the download never happened.
    pub fn select_model(&self, role: &str, model_id: &str) -> Result<ModelCatalog> {
        let key = match role {
            "final" => MODEL_KEY,
            "live" => LIVE_MODEL_KEY,
            _ => {
                return Err(Error::conflict(
                    codes::INVALID_ID,
                    "model role must be final or live",
                ));
            }
        };
        let Some(store) = self.store_for(model_id) else {
            return Err(Error::conflict(
                codes::MODEL_MISSING,
                format!("unknown model {model_id}"),
            ));
        };
        if store.resolved().is_none() {
            return Err(Error::conflict(
                codes::MODEL_MISSING,
                "download the model before selecting it",
            ));
        }
        {
            let mut inner = self.lock()?;
            let store = self.open(&mut inner)?;
            store.set_setting(key, model_id)?;
        }
        self.model_catalog()
    }

    /// Delete a downloaded model. The selection falls back on the next read.
    pub fn delete_model(&self, model_id: &str) -> Result<ModelCatalog> {
        let Some(store) = self.store_for(model_id) else {
            return Err(Error::conflict(
                codes::MODEL_MISSING,
                format!("unknown model {model_id}"),
            ));
        };
        {
            let mut inner = self.lock()?;
            if inner.recorder.is_some() {
                return Err(Error::conflict(
                    codes::RECORDING_BUSY,
                    "stop the recording before deleting a model",
                ));
            }
            let _store = self.open(&mut inner)?;
        }
        if self.active_job.lock().map(|slot| slot.is_some()).unwrap_or(false) {
            return Err(Error::conflict(
                codes::JOB_BUSY,
                "cancel the transcription before deleting a model",
            ));
        }
        {
            let download = self
                .download
                .lock()
                .map_err(|_| Error::Storage("model download state is poisoned".to_string()))?;
            if download.running && download.model_id.as_deref() == Some(model_id) {
                return Err(Error::conflict(
                    codes::JOB_BUSY,
                    "cancel the download before deleting this model",
                ));
            }
        }
        store.delete()?;
        self.model_catalog()
    }

    /// Queue a transcription and start it on the worker thread.
    ///
    /// One job at a time per meeting, enforced by the store; one globally, by
    /// the engine being CPU-bound. A second meeting queues behind the first via
    /// the job table rather than by running concurrently.
    pub fn transcribe(&self, meeting_id: &str, requested: Option<&str>) -> Result<TranscriptJob> {
        // The setting is read here, once per job: the language a job runs in is
        // frozen into its row, so changing the setting later cannot rewrite a
        // transcript that is already being produced.
        let stored = {
            let mut inner = self.lock()?;
            let store = self.open(&mut inner)?;
            store.setting(LANGUAGE_KEY)?
        };
        let language = effective_language(
            stored.as_deref(),
            requested,
            &language::system_locale(),
        );
        let models = self.effective_final_store().ok_or_else(|| {
            Error::conflict(codes::MODEL_MISSING, "install a transcription model first")
        })?;
        if !models.status().installed {
            return Err(Error::conflict(
                codes::MODEL_MISSING,
                "install a transcription model before transcribing",
            ));
        }
        // Freeze the TinyASR selection here, like the language column: the
        // pack and plan this job runs with cannot change when the user picks
        // another model or language while it is queued. A `zh`/`en`/`auto`
        // request overrides the stored setting; `system` follows the locale.
        let tinyasr = match &models {
            EngineStore::TinyAsr(store) => {
                let locale = language::system_locale();
                let setting = match requested.map(str::trim).filter(|value| !value.is_empty()) {
                    None => stored.as_deref().unwrap_or(language::DEFAULT),
                    Some(value) => language::normalize(value),
                };
                let plan = tinyasr_plan_for(store, setting, &locale, false);
                Some(TinyAsrJob {
                    store: store.clone(),
                    spec: store.spec(),
                    plan,
                })
            }
            EngineStore::Whisper(_) => None,
        };

        let mut inner = self.lock()?;
        let store = self.open(&mut inner)?;
        let meeting = store.meeting(meeting_id)?;
        if !meeting.is_playable() {
            return Err(Error::conflict(
                codes::INVALID_AUDIO,
                "this meeting has no playable audio",
            ));
        }
        if store.active_job(meeting_id)?.is_some() {
            return Err(Error::conflict(
                codes::JOB_BUSY,
                "this meeting already has a transcription in flight",
            ));
        }
        // The engine is CPU-bound and the plan allows one job at a time. A
        // second meeting gets a code the page can explain, not a queued row
        // that silently waits behind a 40-minute job.
        if let Some(other) = store.any_active_job()? {
            return Err(Error::conflict(
                codes::JOB_BUSY,
                format!(
                    "another meeting ({}) is being transcribed",
                    other.meeting_id
                ),
            ));
        }

        let job_id = model::new_job_id();
        let at = anvil_session::clock::now_rfc3339();
        let job = store.enqueue_job(&NewJob {
            job_id: &job_id,
            meeting_id,
            model_id: models.id(),
            model_revision: "local",
            language,
            at: &at,
        })?;
        let app = inner.app.clone();
        drop(inner);

        let cancel = Arc::new(AtomicBool::new(false));
        if let Ok(mut active) = self.active_job.lock() {
            *active = Some(ActiveJob {
                job_id: job_id.clone(),
                cancel: Arc::clone(&cancel),
            });
        }

        let context = JobContext {
            db: self.layout().database(),
            audio: self.layout().audio(meeting_id)?,
            models,
            job_id,
            meeting_id: meeting_id.to_string(),
            language: language.to_string(),
            cancel,
            app,
            tinyasr,
        };
        std::thread::spawn(move || jobs::run(context));
        Ok(job)
    }

    /// Stop the job that is running in this process.
    ///
    /// A job left `queued` or `running` by an earlier process cannot be stopped
    /// here — there is no thread to signal. The store's reconcile marks those
    /// `interrupted` at start-up, so this only has to handle the live case.
    pub fn cancel_transcription(&self, job_id: &str) -> Result<TranscriptJob> {
        let mut inner = self.lock()?;
        let store = self.open(&mut inner)?;
        let job = store.job(job_id)?;
        if !job.is_active() {
            return Ok(job);
        }

        let cancel = self
            .active_job
            .lock()
            .ok()
            .and_then(|slot| {
                slot.as_ref()
                    .filter(|active| active.job_id == job_id)
                    .map(|active| Arc::clone(&active.cancel))
            });
        match cancel {
            Some(cancel) => {
                cancel.store(true, Ordering::Relaxed);
                Ok(job)
            }
            None => Err(Error::conflict(
                codes::JOB_BUSY,
                "this job is not running in this process",
            )),
        }
    }

    // --------------------------------------------------------- recording

    pub fn start(&self, request: &StartRequest) -> Result<Snapshot> {
        // A meeting playing through the speakers would be captured by the
        // system track and transcribed as if someone had said it.
        self.stop_playback();
        // Resolve the preview model before taking the service lock: model
        // selection reads the meeting database.
        let live_store = self.effective_live_store();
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
                self.publish_recording_summary(&id, &snapshot.state);
                self.recording_active.store(true, Ordering::Release);
                // The floating window shows the meeting as it happens, not only
                // once it is sealed. Started here so it can never outlive the
                // recorder it reads.
                let (preview, stored_language) = {
                    let store = self.open(&mut inner)?;
                    (
                        store
                            .setting(LIVE_KEY)?
                            .map(|value| value != "false")
                            .unwrap_or(true),
                        store.setting(LANGUAGE_KEY)?,
                    )
                };
                if preview {
                    // Hashing here is the difference between "the model is
                    // corrupt" and a native crash inside the decoder: neither
                    // engine checks, they read.
                    let Some(live_store) = live_store.as_ref() else {
                        return Ok(snapshot);
                    };
                    if let Err(problem) = live_store.verify() {
                        crate::log::error(format!(
                            "meetings: the live transcription model failed its check ({}): {problem}",
                            problem.code()
                        ));
                        return Ok(snapshot);
                    }
                    let locale = language::system_locale();
                    let setting = stored_language.as_deref().unwrap_or(language::DEFAULT);
                    let spec = match live_store {
                        // The weights may be the bundled copy rather than a
                        // download, so the pass is given the path that
                        // resolves, not the download location it would never
                        // find on a fresh install.
                        EngineStore::Whisper(store) => {
                            let Some(weights) = store.resolved() else {
                                return Ok(snapshot);
                            };
                            // The preview is the same meeting as the final
                            // pass, so it follows the same stored choice.
                            let live_language = effective_language(
                                stored_language.as_deref(),
                                None,
                                &locale,
                            );
                            LiveSpec::Whisper {
                                model: weights,
                                language: live_language.to_string(),
                            }
                        }
                        EngineStore::TinyAsr(store) => {
                            if store.resolved().is_none() {
                                return Ok(snapshot);
                            }
                            // `auto` starts in the plan's default language
                            // here; waiting for 30 s of audio to identify the
                            // language would leave the preview silent at the
                            // start of every meeting.
                            let plan = tinyasr_plan_for(store, setting, &locale, true);
                            LiveSpec::TinyAsr {
                                store: store.clone(),
                                spec: store.spec(),
                                plan,
                            }
                        }
                    };
                    inner.live = Some(super::live::Pass::start(self.layout(), &id, spec));
                }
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
        let snapshot = {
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
                recorder.pause()?
            } else {
                recorder.resume()?
            }
        };
        self.publish_recording_summary(recording_id, &snapshot.state);
        Ok(snapshot)
    }

    /// Finish the recording and publish its audio.
    pub fn stop(&self, recording_id: &str) -> Result<Meeting> {
        self.stop_inner(recording_id, true)
    }

    /// Finish the recording without starting a transcription.
    ///
    /// Used when the window is closing: queueing a 40-minute job on the way out
    /// only leaves an `interrupted` row behind.
    pub fn stop_for_exit(&self, recording_id: &str) -> Result<Meeting> {
        self.stop_inner(recording_id, false)
    }

    fn stop_inner(&self, recording_id: &str, queue: bool) -> Result<Meeting> {
        let mut inner = self.lock()?;
        let mut recorder = match inner.recorder.take() {
            Some(recorder) => recorder,
            None => {
                self.clear_recording_summary();
                self.recording_active.store(false, Ordering::Release);
                return Err(Error::conflict(
                    codes::STALE_RECORDING,
                    "there is no recording to stop",
                ));
            }
        };
        self.clear_recording_summary();
        self.recording_active.store(false, Ordering::Release);
        if recorder.meeting_id() != recording_id {
            // Put it back: a stale control must not end the live recording.
            let actual_id = recorder.meeting_id().to_string();
            let state = recorder.snapshot().state;
            inner.recorder = Some(recorder);
            self.publish_recording_summary(&actual_id, &state);
            self.recording_active.store(true, Ordering::Release);
            return Err(Error::conflict(
                codes::STALE_RECORDING,
                "that recording already ended",
            ));
        }
        let meeting_id = recorder.meeting_id().to_string();
        // Release the microphone/system streams first: the user has ended the
        // meeting, so the OS capture indicator must go out now, not after the
        // rolling pass finishes its current whisper window.
        recorder.release_captures();
        // Stop the rolling pass and wait for the engine: whisper-rs refuses two
        // concurrent jobs, and the final transcription is queued in a moment.
        if let Some(pass) = inner.live.take() {
            drop(inner);
            pass.finish();
            inner = self.lock()?;
        }
        let at = anvil_session::clock::now_rfc3339();
        let store = self.open(&mut inner)?;
        match recorder.stop() {
            Ok(finished) => {
                store.set_duration(&meeting_id, finished.duration_ms, &at)?;
                store.set_audio_state(&meeting_id, AUDIO_READY, "", &at)?;
                let meeting = store.meeting(&meeting_id)?;
                // The lock is released first: `transcribe` takes it again.
                drop(inner);
                if queue {
                    self.queue_when_ready(&meeting_id);
                }
                Ok(meeting)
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

    // -------------------------------------------------------------- import

    /// Import one file the user picked.
    ///
    /// The decode runs outside the service lock, so the list keeps loading
    /// while a two-hour file is being converted. The row is created only after
    /// the audio is published and verified: a failure anywhere leaves no
    /// half-imported meeting in the list, and the picked file untouched.
    pub fn import(&self, source: &Path) -> Result<Meeting> {
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut slot = self
                .import
                .lock()
                .map_err(|_| Error::Storage("import state is poisoned".to_string()))?;
            if slot.cancel.is_some() {
                return Err(Error::conflict(
                    codes::JOB_BUSY,
                    "an import is already running",
                ));
            }
            slot.cancel = Some(Arc::clone(&cancel));
        }
        let outcome = self.import_once(source, &cancel);
        if let Ok(mut slot) = self.import.lock() {
            slot.cancel = None;
        }
        outcome
    }

    /// Ask the running import to stop. The partial file is removed by the
    /// importer, so a cancelled import leaves nothing behind.
    pub fn cancel_import(&self) -> Result<()> {
        let slot = self
            .import
            .lock()
            .map_err(|_| Error::Storage("import state is poisoned".to_string()))?;
        match &slot.cancel {
            Some(cancel) => {
                cancel.store(true, Ordering::Relaxed);
                Ok(())
            }
            None => Err(Error::conflict(codes::JOB_BUSY, "no import is running")),
        }
    }

    fn import_once(&self, source: &Path, cancel: &AtomicBool) -> Result<Meeting> {
        // Prove the store is usable before spending a decode on it: a missing or
        // non-D: meeting root must fail with `storage_unavailable`, not after
        // two minutes of resampling.
        {
            let mut inner = self.lock()?;
            self.open(&mut inner)?;
        }

        let layout = self.layout();
        let id = model::new_id();
        let imported = match super::import::import(&layout, &id, source, cancel) {
            Ok(imported) => imported,
            Err(error) => {
                let _ = layout.remove_item(&id);
                return Err(error);
            }
        };

        let title = super::import::title_for(source);
        let at = anvil_session::clock::now_rfc3339();
        let mut inner = self.lock()?;
        let store = self.open(&mut inner)?;
        let created = store.create(&NewMeeting {
            id: &id,
            title: &title,
            source: model::SOURCE_IMPORTED,
            duration_ms: imported.duration_ms,
            audio_state: model::AUDIO_READY,
            recording_mode: "",
            input_device: "",
            output_device: "",
            at: &at,
        });
        match created {
            Ok(meeting) => {
                drop(inner);
                self.queue_when_ready(&meeting.id);
                Ok(meeting)
            }
            Err(error) => {
                // The row is what makes the files visible; without it they are
                // litter, so they go too.
                let _ = layout.remove_item(&id);
                Err(error)
            }
        }
    }

    /// Queue the meeting's first transcript if the model is already installed.
    ///
    /// The plan asks for this: a finished recording or a finished import should
    /// start transcribing without another click, and a machine without the
    /// model should show the preparation entry instead of a queued job that
    /// cannot run. Every refusal here is a state the page already explains —
    /// `model_missing`, `job_busy` — so it is deliberately not surfaced as an
    /// error on the meeting.
    fn queue_when_ready(&self, meeting_id: &str) {
        if !self
            .effective_final_store()
            .map(|store| store.status().installed)
            .unwrap_or(false)
        {
            return;
        }
        let _ = self.transcribe(meeting_id, None);
    }

    // ------------------------------------------------------------- playback

    /// Drive the player for one meeting.
    ///
    /// `action` is `play`, `pause`, `seek`, `status` or `close`. The meeting id
    /// is resolved against the store first, so a forged id cannot ask the host
    /// to play a file outside the meeting root.
    pub fn playback(
        &self,
        meeting_id: &str,
        action: &str,
        position_ms: Option<i64>,
    ) -> Result<PlaybackState> {
        let action = Action::parse(action).ok_or_else(|| {
            Error::conflict(codes::INVALID_AUDIO, format!("unknown action '{action}'"))
        })?;

        match action {
            Action::Status => Ok(self
                .player
                .lock()
                .ok()
                .and_then(|player| player.as_ref().map(Playback::snapshot))
                .unwrap_or_default()),

            Action::Play => {
                let mut player = self
                    .player
                    .lock()
                    .map_err(|_| Error::Storage("player is poisoned".to_string()))?;
                // Resuming what is already playing is not a restart: the page
                // sends this every time the pane mounts.
                if let Some(current) = player.as_ref()
                    && current.meeting_id() == meeting_id
                    && !current.is_finished()
                {
                    current.set_paused(false)?;
                    return Ok(current.snapshot());
                }
                // Switching meetings stops the old one before the new stream
                // opens, so two endpoints never hold the device at once.
                {
                    let mut inner = self.lock()?;
                    // A recording in progress must not hear a meeting played
                    // back: the system track would capture it and it would be
                    // transcribed as if someone had said it. `start` stops
                    // playback for the other direction; this is the missing
                    // half, checked before the output device is opened.
                    if inner.recorder.is_some() {
                        return Err(Error::conflict(
                            codes::RECORDING_BUSY,
                            "a recording is running; stop it before playing a meeting",
                        ));
                    }
                    let store = self.open(&mut inner)?;
                    let meeting = store.meeting(meeting_id)?;
                    if !meeting.is_playable() {
                        return Err(Error::conflict(
                            codes::INVALID_AUDIO,
                            "this meeting has no playable audio",
                        ));
                    }
                }
                // Only now is the old stream dropped: a request that is refused
                // above leaves whatever was playing untouched.
                *player = None;
                let started =
                    Playback::start(&self.layout(), meeting_id, position_ms.unwrap_or(0))?;
                let snapshot = started.snapshot();
                *player = Some(started);
                Ok(snapshot)
            }

            Action::Pause | Action::Seek => {
                let player = self
                    .player
                    .lock()
                    .map_err(|_| Error::Storage("player is poisoned".to_string()))?;
                let current = player
                    .as_ref()
                    .filter(|current| current.meeting_id() == meeting_id)
                    .ok_or_else(|| {
                        Error::conflict(codes::STALE_RECORDING, "this meeting is not playing")
                    })?;
                if action == Action::Pause {
                    current.set_paused(true)?;
                } else {
                    current.seek(position_ms.unwrap_or(0))?;
                    current.set_paused(false)?;
                }
                Ok(current.snapshot())
            }

            Action::Close => {
                let mut player = self
                    .player
                    .lock()
                    .map_err(|_| Error::Storage("player is poisoned".to_string()))?;
                if player
                    .as_ref()
                    .is_some_and(|current| current.meeting_id() == meeting_id)
                {
                    *player = None;
                }
                Ok(PlaybackState {
                    meeting_id: meeting_id.to_string(),
                    state: super::playback::STATE_IDLE.to_string(),
                    position_ms: 0,
                    duration_ms: 0,
                })
            }
        }
    }

    /// Stop whatever is playing. Used when a recording starts, so the host does
    /// not play a meeting into the microphone it is about to capture.
    fn stop_playback(&self) {
        if let Ok(mut player) = self.player.lock() {
            *player = None;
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
        // The file is about to be removed; a stream reading it must stop first.
        if self
            .player
            .lock()
            .ok()
            .and_then(|player| player.as_ref().map(|p| p.meeting_id() == id))
            .unwrap_or(false)
        {
            self.stop_playback();
        }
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

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("audio")
            .join(name)
    }

    #[test]
    fn an_import_becomes_a_listed_playable_meeting() {
        let root = temp_root("import");
        let service = MeetingService::new(root.clone());
        assert_eq!(service.list(10, 0).expect("open").total, 0);

        let meeting = service.import(&fixture("tone.m4a")).expect("import");
        assert_eq!(meeting.source, model::SOURCE_IMPORTED);
        assert_eq!(meeting.audio_state, model::AUDIO_READY);
        assert_eq!(meeting.audio_rel_path, "audio.wav");
        assert_eq!(meeting.title, "tone");
        assert!((500..=750).contains(&meeting.duration_ms), "{meeting:?}");
        assert!(meeting.is_playable());

        // Listed, openable, and its audio is where the row says it is.
        assert_eq!(service.list(10, 0).expect("list").total, 1);
        let detail = service.detail(&meeting.id).expect("detail");
        assert_eq!(detail.meeting.id, meeting.id);
        assert!(detail.transcript_versions.is_empty());
        let layout = MeetingLayout::new(&root);
        assert!(layout.audio(&meeting.id).expect("audio").is_file());
        assert!(!layout.partial_audio(&meeting.id).expect("partial").exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_failed_import_leaves_no_meeting_and_no_files() {
        let root = temp_root("import-bad");
        let service = MeetingService::new(root.clone());
        service.list(10, 0).expect("open");

        let source = root.join("broken.m4a");
        std::fs::write(&source, b"not audio at all").expect("write");
        let error = service.import(&source).expect_err("refused");
        assert!(matches!(
            error,
            Error::Conflict { ref code, .. }
                if code == codes::UNSUPPORTED_AUDIO || code == codes::INVALID_AUDIO
        ));

        assert_eq!(service.list(10, 0).expect("list").total, 0);
        let items = MeetingLayout::new(&root).items();
        let left = std::fs::read_dir(&items).map(|dir| dir.count()).unwrap_or(0);
        assert_eq!(left, 0, "a refused import must not leave a folder behind");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_stored_choice_beats_the_system_for_both_passes() {
        // The bug this guards: the live preview resolved `system` and ignored
        // the stored choice, so a Chinese setting produced English preview lines.
        assert_eq!(effective_language(Some("zh"), None, "en-US"), "zh");
        assert_eq!(effective_language(Some("en"), None, "zh-CN"), "en");
        assert_eq!(effective_language(Some("zh"), Some("system"), "en-US"), "zh");
        assert_eq!(effective_language(None, None, "zh-CN"), "zh");
        assert_eq!(effective_language(Some("system"), None, "en-US"), "en");
        // An explicit request still wins over the stored choice, and an unknown
        // one falls back to the system rule rather than reaching the engine.
        assert_eq!(effective_language(Some("zh"), Some("en-GB"), "zh-CN"), "en");
        assert_eq!(effective_language(Some("zh"), Some("klingon"), "en-US"), "en");
    }

    #[test]
    fn the_language_defaults_to_the_system_and_survives_a_reopen() {
        let root = temp_root("language");
        let service = MeetingService::new(root.clone());
        let initial = service.language().expect("language");
        assert_eq!(initial.setting, "system");
        assert_eq!(
            initial.effective,
            language::resolve("system", &language::system_locale()),
            "the default must be this machine's own language, not a hardcoded one"
        );
        assert!(["zh", "en", "auto"].contains(&initial.effective.as_str()));
        assert!(!initial.system.is_empty(), "the OS locale is reported");

        let english = service.set_language("en").expect("set");
        assert_eq!(english.setting, "en");
        assert_eq!(english.effective, "en");
        // A typo stores the default, not a value the page cannot render.
        let typo = service.set_language("klingon").expect("set");
        assert_eq!(typo.setting, "system");

        service.set_language("zh").expect("set");
        drop(service);
        let reopened = MeetingService::new(root.clone());
        assert_eq!(
            reopened.language().expect("language").setting,
            "zh",
            "the choice lives in the database, not in memory"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn an_idle_service_has_nothing_to_protect_on_exit() {
        // The close guard asks this before refusing a window close; an idle
        // service must answer "nothing", or the app could never be closed.
        let root = temp_root("exit-idle");
        let service = MeetingService::new(root.clone());
        assert!(!service.recording_active());
        assert!(service.active_recording().is_none());
        // Asking for the guard must not open the database either: the exit path
        // runs before any meeting command has been issued.
        assert!(!root.join("meetings").exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn the_recording_flag_is_lock_free_and_survives_a_stop_race() {
        let root = temp_root("recording-flag");
        let service = MeetingService::new(root.clone());
        assert!(!service.recording_active());
        // Hold `inner` on this same thread: an idle check that tried to take
        // the lock would deadlock here instead of answering "nothing".
        let guard = service.inner.lock().expect("service lock");
        assert!(service.active_recording().is_none());
        drop(guard);
        // A flag that is still true while the recorder is already gone (the
        // stop race) must answer None rather than keeping the close blocked.
        service.recording_active.store(true, Ordering::Release);
        assert!(service.recording_active());
        assert!(service.active_recording().is_none());
        // A failed stop with no recorder must also clear the flag.
        assert!(service.stop("missing").is_err());
        assert!(!service.recording_active());
        assert!(service.active_recording().is_none());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn active_recording_never_waits_behind_the_service_lock() {
        let root = temp_root("active-summary");
        let service = std::sync::Arc::new(MeetingService::new(root.clone()));
        service.publish_recording_summary("meeting-1", "recording");
        service.recording_active.store(true, Ordering::Release);

        // Hold the lock the capture/store work uses from another thread. The
        // close handler asks for the active recording while taking a lock must
        // not be able to block it.
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let holder = {
            let service = std::sync::Arc::clone(&service);
            std::thread::spawn(move || {
                let guard = service.inner.lock().expect("service lock");
                let _ = locked_tx.send(());
                let _ = release_rx.recv();
                drop(guard);
            })
        };
        locked_rx.recv().expect("holder acquired inner");

        let (answer_tx, answer_rx) = std::sync::mpsc::channel();
        let asker = {
            let service = std::sync::Arc::clone(&service);
            std::thread::spawn(move || {
                let _ = answer_tx.send(service.active_recording());
            })
        };
        let answer = answer_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("active_recording must not wait on the inner mutex");
        assert_eq!(
            answer,
            Some(("meeting-1".to_string(), "recording".to_string()))
        );
        let _ = release_tx.send(());
        holder.join().expect("holder");
        asker.join().expect("asker");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_poisoned_service_lock_falls_back_to_the_close_preference() {
        let root = temp_root("poisoned-active");
        let service = MeetingService::new(root.clone());
        service.publish_recording_summary("meeting-1", "recording");
        service.recording_active.store(true, Ordering::Release);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = service.inner.lock().expect("service lock");
            panic!("poison meeting service");
        }));
        assert!(
            service.active_recording().is_none(),
            "an uncontrollable recorder must not keep the close prompt open forever"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn pause_resume_and_stop_keep_the_published_summary_honest() {
        let root = temp_root("summary-state");
        let service = MeetingService::new(root.clone());
        // A stale flag with no published recording must still answer nothing.
        service.recording_active.store(true, Ordering::Release);
        assert!(service.active_recording().is_none());
        // Stopping when no recorder is left clears both stale pieces.
        assert!(service.stop("missing").is_err());
        assert!(!service.recording_active());
        assert!(service.active_recording().is_none());
        // A published recording survives the recorder having been dropped
        // without stop only when the publication itself is cleared.
        service.publish_recording_summary("meeting-2", "paused");
        service.recording_active.store(true, Ordering::Release);
        assert_eq!(
            service.active_recording(),
            Some(("meeting-2".to_string(), "paused".to_string()))
        );
        service.clear_recording_summary();
        service.recording_active.store(false, Ordering::Release);
        assert!(service.active_recording().is_none());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn an_import_without_the_model_leaves_no_queued_job() {
        // The plan says a finished import starts transcribing on its own. On a
        // machine without the model that must be a no-op, not a job row the
        // page polls at 0 % for a model that will never load.
        let root = temp_root("import-no-model");
        let service = MeetingService::new(root.clone());
        let meeting = service.import(&fixture("tone.m4a")).expect("import");
        let detail = service.detail(&meeting.id).expect("detail");
        assert!(detail.active_job.is_none());
        assert_eq!(detail.meeting.active_transcript_version, 0);
        assert_eq!(service.list(10, 0).expect("list").total, 1);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn cancelling_when_nothing_is_importing_is_refused() {
        let root = temp_root("import-cancel");
        let service = MeetingService::new(root.clone());
        assert!(matches!(
            service.cancel_import(),
            Err(Error::Conflict { ref code, .. }) if code == codes::JOB_BUSY
        ));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn model_choice_prefers_selection_then_default_then_any_installed() {
        let installed = ["whisper-medium-q5_0", "whisper-base-q5_1"];
        assert_eq!(
            choose_model(Some("whisper-base-q5_1"), transcription::MODEL_ID, &installed),
            "whisper-base-q5_1"
        );
        assert_eq!(
            choose_model(Some("missing"), transcription::MODEL_ID, &installed),
            "whisper-medium-q5_0"
        );
        assert_eq!(
            choose_model(
                None,
                transcription::MODEL_ID,
                &["whisper-large-v3-turbo-q5_0", "whisper-medium-q5_0"]
            ),
            "whisper-large-v3-turbo-q5_0"
        );
        assert_eq!(
            choose_model(None, transcription::MODEL_ID, &[]),
            transcription::MODEL_ID
        );
    }

    /// The settings page reads the first model as the recommendation: it must
    /// be the TinyASR pack for this machine's locale, flagged, with the
    /// compatible Whisper models still listed after the packs.
    #[test]
    fn the_catalogue_starts_with_the_locale_pack_and_keeps_whisper_as_fallback() {
        let root = temp_root("catalog");
        let service = MeetingService::new(root.clone());
        let catalog = service.model_catalog().expect("catalog");
        let preferred = transcription::preferred_model_id(&language::system_locale());
        let first = catalog.models.first().expect("first model");
        assert_eq!(first.id, preferred);
        assert!(first.recommended, "the locale's pack is flagged");
        assert_eq!(first.engine, "tinyasr");
        assert_eq!(catalog.final_model, preferred);
        assert_eq!(catalog.live_model, preferred);
        assert_eq!(
            catalog.models.iter().filter(|model| model.recommended).count(),
            1,
            "only the locale's pack is recommended"
        );
        assert_eq!(
            catalog.models.len(),
            tinyasr_model::PACKS.len() + transcription::MODELS.len()
        );
        for model in &catalog.models[tinyasr_model::PACKS.len()..] {
            assert_eq!(model.engine, "whisper", "Whisper stays as a fallback");
            assert!(!model.recommended);
        }
        std::fs::remove_dir_all(&root).ok();
    }

    /// The plan is frozen from the selected pack, the language setting and the
    /// OS locale: `zh`/`en` pin a pack, `system` follows the locale, `auto`
    /// asks tinylid in the final pass and starts in the default language for
    /// the live preview.
    #[test]
    fn the_tinyasr_plan_follows_the_setting_the_locale_and_the_selected_pack() {
        let zh_store = TinyAsrStore::new(Path::new("/nonexistent"), tinyasr_model::pack_spec("tinyasr-zh").expect("zh"));
        assert_eq!(
            tinyasr_plan_for(&zh_store, "zh", "en-US", false),
            TinyAsrPlan {
                pack_id: "tinyasr-zh",
                language: "zh-Hans",
                detect: false,
            }
        );
        assert_eq!(tinyasr_plan_for(&zh_store, "zh", "zh-TW", false).language, "zh-Hant");
        assert_eq!(
            tinyasr_plan_for(&zh_store, "system", "zh-CN", false).language,
            "zh-Hans"
        );

        let en_store = TinyAsrStore::new(
            Path::new("/nonexistent"),
            tinyasr_model::pack_spec("tinyasr-en-es-it-pt").expect("en"),
        );
        let auto = tinyasr_plan_for(&en_store, "auto", "en-US", false);
        assert_eq!(auto.pack_id, "tinyasr-en-es-it-pt");
        assert_eq!(auto.language, "en");
        assert!(auto.detect, "auto runs tinylid in the final pass");
        assert!(
            !tinyasr_plan_for(&en_store, "auto", "en-US", true).detect,
            "the live preview never waits for tinylid"
        );

        // A pack the user selected explicitly wins over the pack the setting
        // alone would choose; the language is adjusted to one it supports.
        let ja_store = TinyAsrStore::new(
            Path::new("/nonexistent"),
            tinyasr_model::pack_spec("tinyasr-ja").expect("ja"),
        );
        let plan = tinyasr_plan_for(&ja_store, "system", "zh-CN", false);
        assert_eq!(plan.pack_id, "tinyasr-ja");
        assert_eq!(plan.language, "ja");

        // An unknown locale follows the English fallback pack.
        let unknown = tinyasr_plan_for(&en_store, "system", "tlh", false);
        assert_eq!(unknown.language, "en");
    }
}
