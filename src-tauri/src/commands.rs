//! Typed Tauri commands replacing the Go host's `/__anvil/*` HTTP endpoints.
//!
//! Only the main-window capability lists the matching permissions
//! (`capabilities/main.json` + `permissions/anvil.toml`).

use tauri::{AppHandle, State};

use crate::state::{HostState, PreferencesResponse};

/// `GET /__anvil/preferences` equivalent.
#[tauri::command]
pub fn get_preferences(state: State<'_, HostState>) -> PreferencesResponse {
    state.sync_background();
    state.snapshot()
}

/// `PUT /__anvil/preferences` equivalent. `None` leaves a field untouched;
/// at least one field is required, and an unknown value is rejected with the
/// same message the Go host returned as HTTP 400.
#[tauri::command]
pub fn set_preferences(
    state: State<'_, HostState>,
    theme: Option<String>,
    language: Option<String>,
    close_to_background: Option<bool>,
    notify_on_completion: Option<bool>,
) -> Result<PreferencesResponse, String> {
    state.set_preferences(
        theme.as_deref(),
        language.as_deref(),
        close_to_background,
        notify_on_completion,
    )
}

/// Send one system notification to verify the platform permission and the
/// configured language. Uses the same delivery path as turn-completion
/// notifications, and works even when `notifyOnCompletion` is switched off or
/// the main window is focused.
///
/// Must stay async and run `send_test` on a blocking worker: macOS and Windows
/// delivery posts work to the main thread with `run_on_main_thread` and then
/// waits for it. A synchronous command already runs on the main thread, so that
/// wait would deadlock until the five-second timeout.
#[tauri::command]
pub async fn notification_test(
    app: AppHandle,
    state: State<'_, HostState>,
) -> Result<(), String> {
    let language = state.config.preferences.snapshot().language;
    let log = state.config.log.clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::notifications::send_test(&app, &language, &log)
    })
    .await
    .map_err(|error| format!("notifications: the test task ended unexpectedly: {error}"))?
}

/// `POST /__anvil/log` equivalent (theme/i18n/layout probe lines).
#[tauri::command]
pub fn log_event(state: State<'_, HostState>, message: String) {
    state.log_event(&message);
}

/// Read one picked image so the composer can show it on hover.
///
/// A chip in the composer is a path, and a path cannot be drawn: the page asks
/// for the bytes only while the pointer rests on the chip. Nothing is confined
/// to the project here — the reader picked the file themselves, and the bytes
/// go straight back to the window that asked, never to a log.
#[tauri::command]
pub async fn read_image_preview(path: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        anvil_session::preview::image_data_url(std::path::Path::new(&path))
            .map_err(|error| error.to_wire().to_string())
    })
    .await
    .map_err(|error| format!("image preview: the read ended unexpectedly: {error}"))?
}

/// Read the system clipboard's plain text for the composer's paste action.
///
/// The desktop page calls this instead of `navigator.clipboard.readText()`:
/// WKWebView answers the Web Clipboard read with a system "Paste"
/// authorization bubble over the custom menu. `None` means no text is present.
#[tauri::command]
pub fn read_clipboard_text(app: AppHandle) -> Result<Option<String>, String> {
    crate::browser::clipboard_read_text(Some(&app))
}

/// Store a picture the reader pasted into the composer, and return its path.
///
/// The composer names attachments by path because the turn reads the file
/// itself, and a clipboard picture has no path. The bytes are written once under
/// the app's data directory — not into the workspace, where a screenshot would
/// turn into an uncommitted file nobody meant to add.
#[tauri::command]
pub async fn save_pasted_image(
    state: State<'_, HostState>,
    name: String,
    data_url: String,
) -> Result<String, String> {
    let dir = state.config.data_dir.join("attachments");
    tauri::async_runtime::spawn_blocking(move || {
        anvil_session::preview::save_pasted_image(&dir, &name, &data_url)
            .map(|path| path.to_string_lossy().to_string())
            .map_err(|error| error.to_wire().to_string())
    })
    .await
    .map_err(|error| format!("pasted image: the write ended unexpectedly: {error}"))?
}

/// Open a link from an assistant answer in the reader's own browser.
///
/// A Tauri webview treats `target="_blank"` as a navigation it either refuses
/// or keeps inside the pane, so an answer's link looked dead. The host asks the
/// OS instead. Only absolute http(s) URLs are accepted: a link is data from the
/// model, and passing anything else to a platform opener would be unsafe. The
/// URL is one argument to a fixed program — never a shell string — so no part
/// of it can grow into a second command.
#[tauri::command]
pub fn open_external(url: String) -> Result<(), String> {
    let trimmed = url.trim();
    let valid = (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
        && !trimmed.chars().any(|c| c.is_whitespace() || c.is_control());
    if !valid {
        return Err("only http and https links can be opened".to_string());
    }
    #[cfg(target_os = "windows")]
    let launched = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut command = std::process::Command::new("rundll32.exe");
        command
            .args(["url.dll,FileProtocolHandler", trimmed])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
    };
    #[cfg(target_os = "macos")]
    let launched = std::process::Command::new("open").arg(trimmed).spawn();
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let launched = std::process::Command::new("xdg-open").arg(trimmed).spawn();

    launched
        .map(|_| ())
        .map_err(|error| format!("open link: {error}"))
}
