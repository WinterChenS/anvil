//! IPC surface for meetings.
//!
//! One command per user intent. Reads and writes go through
//! [`MeetingService`], which owns the single recorder and the store; nothing
//! here reaches a device or a path directly.

use tauri::{Manager, State};

use crate::catalog::CatalogState;

use super::devices::{AudioDeviceInfo, Capabilities};
use super::handoff::{self, ChatHandoff, SkillInstall};
use super::language::LanguageSetting;
use super::model::{self, Meeting, TranscriptJob};
use super::playback::PlaybackState;
use super::recording::Snapshot;
use super::service::{
    MeetingDetail, MeetingPage, MeetingService, OverlayView, StartRequest, TranscriptView,
    WireError,
};
use super::transcription::{ModelCatalog, ModelStatus};

#[tauri::command]
pub fn meeting_capabilities(service: State<'_, MeetingService>) -> Capabilities {
    service.capabilities()
}

/// What the system says about the microphone right now.
///
/// The recording page asks as soon as it opens, so the answer — and the prompt
/// that produces it — arrives before anything is expected to be recording.
#[tauri::command]
pub fn meeting_permission() -> String {
    super::permission::status_code().to_string()
}

/// Show the system prompt, if the microphone has never been asked for.
///
/// The answer takes as long as the person takes, so the wait runs off the IPC
/// thread; the page receives the resulting state and never a spurious timeout.
#[tauri::command]
pub async fn meeting_request_permission() -> Result<String, WireError> {
    tauri::async_runtime::spawn_blocking(|| super::permission::request_access().to_string())
        .await
        .map_err(|error| {
            WireError::new(
                model::codes::INTERNAL,
                format!("microphone request: {error}"),
            )
        })
}

/// Open the pane where the microphone can be allowed.
///
/// The app cannot grant itself the permission, and a message that only says
/// "allow it in the settings" sends the reader hunting: this opens the exact
/// pane. macOS only — the other platforms have no such switch.
#[tauri::command]
pub fn meeting_open_privacy_settings() -> Result<(), WireError> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
            .spawn()
            .map(|_| ())
            .map_err(|error| {
                WireError::new(
                    model::codes::INTERNAL,
                    format!("open microphone settings: {error}"),
                )
            })
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(WireError::new(
            model::codes::UNSUPPORTED_PLATFORM,
            "this platform has no microphone permission pane".to_string(),
        ))
    }
}

#[tauri::command]
pub fn meeting_devices(
    service: State<'_, MeetingService>,
) -> Result<Vec<AudioDeviceInfo>, WireError> {
    service.devices().map_err(WireError::from)
}

#[tauri::command]
pub fn meeting_list(
    service: State<'_, MeetingService>,
    limit: Option<i64>,
    offset: Option<i64>,
) -> Result<MeetingPage, WireError> {
    service
        .list(limit.unwrap_or(50), offset.unwrap_or(0))
        .map_err(WireError::from)
}

#[tauri::command]
pub fn meeting_detail(
    service: State<'_, MeetingService>,
    meeting_id: String,
) -> Result<MeetingDetail, WireError> {
    service.detail(&meeting_id).map_err(WireError::from)
}

#[tauri::command]
pub async fn meeting_recording_snapshot(app: tauri::AppHandle) -> Snapshot {
    tauri::async_runtime::spawn_blocking(move || {
        app.try_state::<MeetingService>()
            .map(|service| service.snapshot())
            .unwrap_or_else(super::service::idle_snapshot)
    })
    .await
    .unwrap_or_else(|error| {
        crate::log::error(format!(
            "meetings: recording snapshot task ended unexpectedly: {error}"
        ));
        super::service::idle_snapshot()
    })
}

#[tauri::command]
pub fn meeting_start(
    service: State<'_, MeetingService>,
    request: StartRequest,
) -> Result<Snapshot, WireError> {
    let started = service.start(&request).map_err(|error| {
        crate::log::error(format!(
            "meetings: a recording could not start: {} ({})",
            error.code(),
            error
        ));
        WireError::from(error)
    });
    if let Ok(snapshot) = &started {
        crate::log::info(format!(
            "meetings: recording {} started ({})",
            snapshot.meeting_id, snapshot.mode
        ));
    }
    started
}

#[tauri::command]
pub fn meeting_pause(
    service: State<'_, MeetingService>,
    recording_id: String,
) -> Result<Snapshot, WireError> {
    service
        .set_paused(&recording_id, true)
        .map_err(WireError::from)
}

#[tauri::command]
pub fn meeting_resume(
    service: State<'_, MeetingService>,
    recording_id: String,
) -> Result<Snapshot, WireError> {
    service
        .set_paused(&recording_id, false)
        .map_err(WireError::from)
}

#[tauri::command]
pub fn meeting_stop(
    service: State<'_, MeetingService>,
    recording_id: String,
) -> Result<Meeting, WireError> {
    service.stop(&recording_id).map_err(WireError::from)
}

#[tauri::command]
pub fn meeting_rename(
    service: State<'_, MeetingService>,
    meeting_id: String,
    title: String,
) -> Result<Meeting, WireError> {
    service.rename(&meeting_id, &title).map_err(WireError::from)
}

#[tauri::command]
pub fn meeting_delete(
    service: State<'_, MeetingService>,
    meeting_id: String,
) -> Result<(), WireError> {
    service.delete(&meeting_id).map_err(WireError::from)
}

/// Ask for one audio file. Returns the path the user chose, or `None` when the
/// dialog was closed.
///
/// Separate from the import itself on purpose: the dialog is open for as long as
/// the user browses, and the page must not show progress for time it is not
/// spending. The page shows work only once a path comes back.
#[tauri::command]
pub async fn meeting_pick_audio(
    app: tauri::AppHandle,
    window: tauri::Window,
) -> Result<Option<String>, WireError> {
    crate::workspace::pick_audio_file(&app, &window)
        .map_err(|message| WireError::new(model::codes::STORAGE_UNAVAILABLE, message))
}

/// Import one file the page just picked.
///
/// The decode happens on a blocking thread; a two-hour file takes tens of
/// seconds and must not hold the IPC runtime.
#[tauri::command]
pub async fn meeting_import(
    app: tauri::AppHandle,
    path: String,
) -> Result<Meeting, WireError> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        use tauri::Manager;
        let service = handle.state::<MeetingService>();
        service
            .import(std::path::Path::new(&path))
            .map_err(WireError::from)
    })
    .await
    .map_err(|error| {
        WireError::new(
            model::codes::INTERNAL,
            format!("the import task did not finish: {error}"),
        )
    })?
}

#[tauri::command]
pub fn meeting_transcript(
    service: State<'_, MeetingService>,
    meeting_id: String,
    version: Option<i64>,
    limit: Option<i64>,
    offset: Option<i64>,
) -> Result<TranscriptView, WireError> {
    service
        .transcript(
            &meeting_id,
            version,
            limit.unwrap_or(500),
            offset.unwrap_or(0),
        )
        .map_err(WireError::from)
}

/// Play, pause, seek or stop one meeting's own audio.
///
/// The page sends an id and an action; the host owns the device and the file,
/// so there is no URL a page could point somewhere else.
#[tauri::command]
pub fn meeting_playback(
    service: State<'_, MeetingService>,
    meeting_id: String,
    action: String,
    position_ms: Option<i64>,
) -> Result<PlaybackState, WireError> {
    service
        .playback(&meeting_id, &action, position_ms)
        .map_err(WireError::from)
}

/// The recording-exit prompt currently open, if any.
///
/// The page polls this so a dropped `anvil://meeting-exit-requested` event (a
/// hidden or reloading WebView can lose it) cannot leave the close button
/// permanently blocked. `ack` marks that exact prompt as seen on screen; it
/// stays open until the user answers it.
#[tauri::command]
pub async fn meeting_exit_prompt(
    app: tauri::AppHandle,
    ack: Option<u64>,
) -> Option<crate::state::ExitPromptView> {
    let prompts = app.try_state::<crate::state::ExitPromptState>()?;
    if let Some(token) = ack {
        prompts.acknowledge(token);
    }
    let active = app
        .try_state::<MeetingService>()
        .and_then(|service| service.active_recording());
    match active {
        Some((recording_id, _)) => match prompts.view() {
            Some(view) if view.recording_id == recording_id => Some(view),
            Some(_) => {
                // A prompt for an older recording is stale; the next window
                // close creates the question for the current one.
                prompts.clear();
                None
            }
            None => None,
        },
        None => {
            prompts.clear();
            None
        }
    }
}

/// Answer the "a recording is running" prompt the host raised on close.
///
/// `continue` leaves everything as it is; `stop` seals the recording and then
/// exits the app. Exit is requested here rather than by the page so the stop
/// cannot race the seal — and it must bypass close-to-background: this button
/// is the explicit "stop and quit", not the window hide.
#[tauri::command]
pub fn meeting_exit_choice(
    app: tauri::AppHandle,
    service: State<'_, MeetingService>,
    action: String,
) -> Result<(), WireError> {
    let prompts = app.try_state::<crate::state::ExitPromptState>();
    match action.as_str() {
        "continue" => {
            if let Some(prompts) = prompts {
                prompts.clear();
            }
            Ok(())
        }
        "stop" => {
            // Clear the prompt whatever the seal outcome is: a failed stop has
            // consumed/cleared the recording flag, so keeping the question up
            // would make the close button look dead until "continue" is
            // clicked. The caller still gets the exact error to display.
            let outcome: Result<(), WireError> =
                if let Some((recording_id, _)) = service.active_recording() {
                    service
                        .stop_for_exit(&recording_id)
                        .map(|_| ())
                        .map_err(WireError::from)
                } else {
                    Ok(())
                };
            if let Some(prompts) = prompts {
                prompts.clear();
            }
            outcome?;
            app.exit(0);
            Ok(())
        }
        other => Err(WireError::new(
            model::codes::INVALID_AUDIO,
            format!("unknown exit action '{other}'"),
        )),
    }
}

/// Remember a deletion for a meeting that is still being recorded.
#[tauri::command]
pub fn meeting_mark_deletion(
    service: State<'_, MeetingService>,
    meeting_id: String,
    start_ms: i64,
    end_ms: i64,
) -> Result<Vec<super::deletions::Range>, WireError> {
    service
        .mark_deletion(&meeting_id, start_ms, end_ms)
        .map_err(WireError::from)
}

#[tauri::command]
pub fn meeting_pending_deletions(
    service: State<'_, MeetingService>,
    meeting_id: String,
) -> Result<Vec<super::deletions::Range>, WireError> {
    service
        .pending_deletions(&meeting_id)
        .map_err(WireError::from)
}

/// Delete several lines at once: one selection, one confirmation, one action.
#[tauri::command]
pub fn meeting_delete_lines(
    service: State<'_, MeetingService>,
    meeting_id: String,
    version: i64,
    segment_ids: Vec<String>,
) -> Result<usize, WireError> {
    service
        .delete_lines(&meeting_id, version, &segment_ids)
        .map_err(WireError::from)
}

/// Delete one line of transcript, and silence its audio.
#[tauri::command]
pub fn meeting_delete_line(
    service: State<'_, MeetingService>,
    meeting_id: String,
    version: i64,
    segment_id: String,
) -> Result<(), WireError> {
    service
        .delete_line(&meeting_id, version, &segment_id)
        .map_err(WireError::from)
}

/// Delete a selected part of one line, and silence what it covered.
#[tauri::command]
pub fn meeting_delete_selection(
    service: State<'_, MeetingService>,
    meeting_id: String,
    version: i64,
    segment_id: String,
    text: String,
) -> Result<(), WireError> {
    service
        .delete_selection(&meeting_id, version, &segment_id, &text)
        .map_err(WireError::from)
}

/// Files this meeting produced: the notes and whatever was exported beside them.
#[tauri::command]
pub fn meeting_artifacts(
    service: State<'_, MeetingService>,
    meeting_id: String,
) -> Result<Vec<super::artifacts::Artifact>, WireError> {
    service.artifacts(&meeting_id).map_err(WireError::from)
}

/// Take the meeting's name from its notes, when the user left it unnamed.
#[tauri::command]
pub fn meeting_adopt_title(
    service: State<'_, MeetingService>,
    meeting_id: String,
) -> Result<Option<String>, WireError> {
    service.adopt_title(&meeting_id).map_err(WireError::from)
}

/// Open one artifact in the reader's own application.
#[tauri::command]
pub fn meeting_open_artifact(
    service: State<'_, MeetingService>,
    meeting_id: String,
    name: String,
) -> Result<(), WireError> {
    let path = service
        .artifact_path(&meeting_id, &name)
        .map_err(WireError::from)?;
    open_with_os(&path).map_err(|message| WireError::new(super::model::codes::STORAGE_UNAVAILABLE, message))
}

/// The text of one artifact, so the page can show it without a second window.
///
/// Capped: a preview is a convenience, and a file the agent wrote should not be
/// able to hand the webview a hundred megabytes.
#[tauri::command]
pub fn meeting_artifact_text(
    service: State<'_, MeetingService>,
    meeting_id: String,
    name: String,
) -> Result<String, WireError> {
    const LIMIT: u64 = 4 * 1024 * 1024;
    let path = service
        .artifact_path(&meeting_id, &name)
        .map_err(WireError::from)?;
    let meta = std::fs::metadata(&path).map_err(|error| {
        WireError::new(super::model::codes::STORAGE_UNAVAILABLE, error.to_string())
    })?;
    if meta.len() > LIMIT {
        return Err(WireError::new(
            super::model::codes::STORAGE_UNAVAILABLE,
            "artifact is too large to preview".to_string(),
        ));
    }
    std::fs::read_to_string(&path).map_err(|error| {
        WireError::new(super::model::codes::STORAGE_UNAVAILABLE, error.to_string())
    })
}

/// Hand a file to the platform's own opener.
fn open_with_os(path: &std::path::Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", &path.to_string_lossy()])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("open artifact: {error}"))
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("open artifact: {error}"))
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("open artifact: {error}"))
    }
}

/// Copy a meeting's recording wherever the user wants it.
///
/// The recording is the ground truth when a transcript looks wrong: channel
/// levels, clipping, a microphone that never opened. Handing the WAV to someone
/// else is the only way to check those without the app, so this is a plain save
/// dialog and a byte-for-byte copy — no re-encode, no trimming.
#[tauri::command]
pub async fn meeting_export_audio(
    app: tauri::AppHandle,
    service: State<'_, MeetingService>,
    meeting_id: String,
) -> Result<Option<String>, WireError> {
    let source = service.audio_path(&meeting_id).map_err(WireError::from)?;
    if !source.is_file() {
        return Err(WireError::from(super::Error::Storage(
            "this meeting has no audio file".to_string(),
        )));
    }
    let title = service.meeting_title(&meeting_id).unwrap_or_default();
    let suggested = export_name(&title);

    let picked = tauri::async_runtime::spawn_blocking(move || {
        use tauri::Manager;
        use tauri_plugin_dialog::DialogExt;
        let mut dialog = app
            .dialog()
            .file()
            .set_title("导出录音".to_string())
            .set_file_name(&suggested)
            .add_filter("WAV", &["wav"]);
        if let Some(window) = app.get_webview_window("main") {
            dialog = dialog.set_parent(&window);
        }
        dialog.blocking_save_file()
    })
    .await
    .map_err(|error| WireError::from(super::Error::Storage(error.to_string())))?;

    let Some(handle) = picked else {
        return Ok(None);
    };
    let dest = handle
        .into_path()
        .map_err(|error| WireError::from(super::Error::Storage(error.to_string())))?;
    std::fs::copy(&source, &dest).map_err(|error| {
        WireError::from(super::Error::Storage(format!(
            "could not copy the recording: {error}"
        )))
    })?;
    Ok(Some(dest.to_string_lossy().to_string()))
}

/// A file name the save dialog can open with.
///
/// Windows refuses eight characters outright and trims the rest, so they are
/// replaced rather than escaped. An unnamed meeting still gets a usable name.
fn export_name(title: &str) -> String {
    const BAD: [char; 9] = ['\\', '/', ':', '*', '?', '"', '<', '>', '|'];
    let cleaned: String = title
        .chars()
        .map(|ch| if BAD.contains(&ch) || ch.is_control() { ' ' } else { ch })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim();
    if cleaned.is_empty() {
        "会议录音.wav".to_string()
    } else {
        format!("{cleaned}.wav")
    }
}

/// Whether this meeting asked for a summary when it ended.
#[tauri::command]
pub fn meeting_summary_requested(
    service: State<'_, MeetingService>,
    meeting_id: String,
) -> Result<bool, WireError> {
    service.summary_requested(&meeting_id).map_err(WireError::from)
}

#[tauri::command]
pub fn meeting_set_summary_requested(
    service: State<'_, MeetingService>,
    meeting_id: String,
    requested: bool,
) -> Result<bool, WireError> {
    service
        .set_summary_requested(&meeting_id, requested)
        .map_err(WireError::from)
}

/// The microphone and system meters, for the ring around the record button.
///
/// Async on purpose: the page polls this at animation rate, and taking the
/// service lock on the main event loop would stall window and tray input while
/// another meeting operation runs.
#[tauri::command]
pub async fn meeting_levels(app: tauri::AppHandle) -> super::service::Levels {
    tauri::async_runtime::spawn_blocking(move || {
        app.try_state::<MeetingService>()
            .map(|service| service.levels())
            .unwrap_or_default()
    })
    .await
    .unwrap_or_else(|error| {
        crate::log::error(format!(
            "meetings: recording levels task ended unexpectedly: {error}"
        ));
        super::service::Levels::default()
    })
}

/// Whether the rolling preview runs while recording.
#[tauri::command]
pub fn meeting_live_preview(service: State<'_, MeetingService>) -> Result<bool, WireError> {
    service.live_preview().map_err(WireError::from)
}

#[tauri::command]
pub fn meeting_set_live_preview(
    service: State<'_, MeetingService>,
    enabled: bool,
) -> Result<bool, WireError> {
    service.set_live_preview(enabled).map_err(WireError::from)
}

/// The rolling transcript of the recording in progress.
#[tauri::command]
pub async fn meeting_live_transcript(app: tauri::AppHandle) -> super::live::LiveView {
    tauri::async_runtime::spawn_blocking(move || {
        app.try_state::<MeetingService>()
            .map(|service| service.live_transcript())
            .unwrap_or_default()
    })
    .await
    .unwrap_or_else(|error| {
        crate::log::error(format!(
            "meetings: live transcript task ended unexpectedly: {error}"
        ));
        super::live::LiveView::default()
    })
}

/// The floating recorder's state: pinned, and what it would be controlling.
#[tauri::command]
pub async fn meeting_overlay(app: tauri::AppHandle) -> Result<OverlayView, WireError> {
    tauri::async_runtime::spawn_blocking(move || -> Result<OverlayView, WireError> {
        let service = app.try_state::<MeetingService>().ok_or_else(|| {
            WireError::new(model::codes::INTERNAL, "the meeting service is unavailable")
        })?;
        let mut view = service.overlay().map_err(WireError::from)?;
        // The shape belongs to the window, not to the recorder, so it is read
        // here where the window state is reachable.
        view.collapsed = app
            .try_state::<super::overlay::OverlayState>()
            .map(|state| state.collapsed())
            .unwrap_or(false);
        Ok(view)
    })
    .await
    .map_err(|error| {
        crate::log::error(format!(
            "meetings: overlay state task ended unexpectedly: {error}"
        ));
        WireError::new(
            model::codes::INTERNAL,
            format!("overlay state task failed: {error}"),
        )
    })?
}

/// Pin the floating recorder so it stays up while the app is in front.
#[tauri::command]
pub fn meeting_overlay_set_pinned(
    service: State<'_, MeetingService>,
    pinned: bool,
) -> Result<OverlayView, WireError> {
    service.set_overlay_pinned(pinned).map_err(WireError::from)
}

/// Collapse the float to its square, or open it back into the card.
#[tauri::command]
pub fn meeting_overlay_set_collapsed(
    app: tauri::AppHandle,
    collapsed: bool,
) -> Result<bool, WireError> {
    super::overlay::set_collapsed(&app, collapsed).map_err(|error| {
        WireError::new(
            model::codes::STORAGE_UNAVAILABLE,
            format!("the floating window could not be reshaped: {error}"),
        )
    })?;
    Ok(collapsed)
}

/// Bring the main window back from the overlay, and open that meeting.
#[tauri::command]
pub fn meeting_overlay_focus(app: tauri::AppHandle, meeting_id: String) {
    super::overlay::focus_main(&app);
    let _ = meeting_id;
}

/// Show the floating recorder now, for the page's 桌面悬浮 action.
#[tauri::command]
pub fn meeting_overlay_show(app: tauri::AppHandle) -> Result<(), WireError> {
    super::overlay::show(&app).map(|_| ()).map_err(|error| {
        WireError::new(
            model::codes::UNSUPPORTED_PLATFORM,
            format!("the floating recorder could not open: {error}"),
        )
    })
}

/// Stop the import that is running in this process.
#[tauri::command]
pub fn meeting_cancel_import(service: State<'_, MeetingService>) -> Result<(), WireError> {
    service.cancel_import().map_err(WireError::from)
}

/// The transcription language: what the user picked, what it resolves to, and
/// what this machine is in.
#[tauri::command]
pub fn meeting_language(
    service: State<'_, MeetingService>,
) -> Result<LanguageSetting, WireError> {
    service.language().map_err(WireError::from)
}

/// Change the transcription language. `system` follows the OS.
#[tauri::command]
pub fn meeting_set_language(
    service: State<'_, MeetingService>,
    language: String,
) -> Result<LanguageSetting, WireError> {
    service.set_language(&language).map_err(WireError::from)
}

#[tauri::command]
pub fn meeting_models(service: State<'_, MeetingService>) -> Result<ModelCatalog, WireError> {
    service.model_catalog().map_err(WireError::from)
}

#[tauri::command]
pub fn meeting_model_status(service: State<'_, MeetingService>) -> ModelStatus {
    service.model_status()
}

#[tauri::command]
pub fn meeting_model_install(
    service: State<'_, MeetingService>,
    model_id: Option<String>,
) -> Result<ModelCatalog, WireError> {
    service
        .install_model(model_id.as_deref())
        .map_err(WireError::from)
}

#[tauri::command]
pub fn meeting_model_cancel(service: State<'_, MeetingService>) -> Result<ModelCatalog, WireError> {
    service.cancel_model_download().map_err(WireError::from)
}

#[tauri::command]
pub fn meeting_model_select(
    service: State<'_, MeetingService>,
    role: String,
    model_id: String,
) -> Result<ModelCatalog, WireError> {
    service
        .select_model(&role, &model_id)
        .map_err(WireError::from)
}

#[tauri::command]
pub fn meeting_model_delete(
    service: State<'_, MeetingService>,
    model_id: String,
) -> Result<ModelCatalog, WireError> {
    service.delete_model(&model_id).map_err(WireError::from)
}

#[tauri::command]
pub fn meeting_transcribe(
    service: State<'_, MeetingService>,
    meeting_id: String,
    language: Option<String>,
) -> Result<TranscriptJob, WireError> {
    service
        .transcribe(&meeting_id, language.as_deref())
        .map_err(WireError::from)
}

#[tauri::command]
pub fn meeting_cancel_transcription(
    service: State<'_, MeetingService>,
    job_id: String,
) -> Result<TranscriptJob, WireError> {
    service
        .cancel_transcription(&job_id)
        .map_err(WireError::from)
}

/// Materialise a published transcript into a Markdown file the page can attach.
///
/// The host writes the file and returns its path, so a conversation receives
/// something inside the meeting folder rather than a path the page chose.
#[tauri::command]
pub fn meeting_prepare_chat(
    service: State<'_, MeetingService>,
    meeting_id: String,
    version: Option<i64>,
) -> Result<ChatHandoff, WireError> {
    service
        .prepare_chat(&meeting_id, version)
        .map_err(WireError::from)
}

/// Install the meeting-notes skill, once.
///
/// The rescan runs even when a copy was already there: the command's job is to
/// make the Skill page show it, and a folder the user copied in themselves is
/// worth discovering just as much as one this command wrote.
#[tauri::command]
pub async fn meeting_install_skill(
    state: State<'_, CatalogState>,
) -> Result<SkillInstall, WireError> {
    let install = handoff::install_skill(&crate::skills::skills_root())?;
    crate::skills::rescan(&state)
        .map_err(|message| WireError::new(model::codes::STORAGE_UNAVAILABLE, message))?;
    Ok(install)
}
