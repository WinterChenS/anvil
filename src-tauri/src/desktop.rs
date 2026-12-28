//! Desktop host wiring: preflight → assets → Tauri builder → window.
//!
//! The order is significant and matches the Go host: nothing Tauri-related
//! happens until `HostConfig::prepare` validated `ANVIL_DATA_DIR`,
//! `ANVIL_WEBVIEW_DATA_DIR`, the log directory and the built frontend. A failed
//! preflight returns before any window (or Tauri event loop) exists.

use std::path::{Path, PathBuf};

use tauri::{Emitter, Manager};

use crate::assets::DiskAssets;
use crate::catalog::CatalogState;
use crate::host::HostConfig;
use crate::inject::InitialState;
use crate::meetings::service::MeetingService;
use crate::session::SessionState;
use crate::state::{ExitPromptState, HostState, create_main_window, start_system_theme_poller};
use crate::system_theme;

/// What a main-window close request should do.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CloseAction {
    /// A recording is running: keep the window and ask the page what to do.
    AskExit { recording_id: String, state: String },
    /// Keep the host resident by hiding the window.
    HideToBackground,
    /// Really close the window and exit the host.
    Close,
}

/// Pure close policy: a live recording always wins, then the user's preference.
fn close_action(recording: Option<(String, String)>, close_to_background: bool) -> CloseAction {
    if let Some((recording_id, state)) = recording {
        CloseAction::AskExit {
            recording_id,
            state,
        }
    } else if close_to_background {
        CloseAction::HideToBackground
    } else {
        CloseAction::Close
    }
}

/// Apply the user's close preference when the recording prompt has not been
/// acknowledged by the page (hidden webview, lost event, dead renderer). This
/// is the bounded escape hatch: a resident user gets hide-to-background, which
/// keeps the recording alive; a quit-on-close user gets the quit they asked
/// for. It deliberately ignores the recording: the page that was supposed to
/// ask never answered.
fn exit_prompt_fallback(close_to_background: bool) -> CloseAction {
    if close_to_background {
        CloseAction::HideToBackground
    } else {
        CloseAction::Close
    }
}

/// How long the page has to acknowledge a close-while-recording prompt before
/// the host applies the close preference instead. The page answers as soon as
/// its dialog mounts; a hidden or broken webview never does.
const EXIT_PROMPT_FALLBACK: std::time::Duration = std::time::Duration::from_millis(4_000);

/// Hide the main window and retry once if the platform did not confirm it.
fn hide_to_background(handle: &tauri::AppHandle) {
    let hidden = crate::tray::hide_main_window(handle);
    handle
        .state::<HostState>()
        .config
        .log
        .info("window-options: close -> hidden to background");
    if !hidden {
        handle
            .state::<HostState>()
            .config
            .log
            .error("window-options: close -> hide to background did not confirm; retrying once");
        retry_hide_in_background(handle);
    }
}

/// Really leave: no hidden floating window or sign-in helper may keep the host
/// resident after the last window closes.
fn close_now(handle: &tauri::AppHandle) {
    // A hidden meeting-overlay is a second Tauri window: left alive it keeps
    // the event loop from exiting after the main window closes.
    crate::meetings::overlay::destroy(handle);
    handle.state::<crate::pi_auth::PiLoginState>().cancel_all();
    handle
        .state::<HostState>()
        .config
        .log
        .info("window-options: close -> exiting");
}

/// If the page never acknowledged the exit prompt, finish the close according
/// to the user's preference after a bounded delay, on the main thread.
fn schedule_exit_prompt_fallback(
    handle: &tauri::AppHandle,
    token: u64,
    close_to_background: bool,
) {
    let worker = handle.clone();
    let spawned = std::thread::Builder::new()
        .name("anvil-exit-fallback".to_string())
        .spawn(move || {
            std::thread::sleep(EXIT_PROMPT_FALLBACK);
            let dispatch = worker.clone();
            let main_handle = worker.clone();
            if let Err(error) = dispatch.run_on_main_thread(move || {
                let Some(prompts) = main_handle.try_state::<ExitPromptState>() else {
                    return;
                };
                if !prompts.unacknowledged(token) {
                    return;
                }
                prompts.clear();
                let host = main_handle.state::<HostState>();
                host.config.log.error(
                    "window-options: recording exit prompt was not acknowledged in time; applying the close preference",
                );
                match exit_prompt_fallback(close_to_background) {
                    CloseAction::HideToBackground => hide_to_background(&main_handle),
                    CloseAction::Close => {
                        close_now(&main_handle);
                        main_handle.exit(0);
                    }
                    CloseAction::AskExit { .. } => hide_to_background(&main_handle),
                }
            }) {
                if let Some(host) = worker.try_state::<HostState>() {
                    host.config.log.error(&format!(
                        "window-options: exit prompt fallback could not reach the main thread: {error}"
                    ));
                }
            }
        });
    if let Err(error) = spawned {
        handle
            .state::<HostState>()
            .config
            .log
            .error(&format!(
                "window-options: exit prompt fallback thread failed: {error}"
            ));
    }
}

/// One delayed retry for a hide that did not confirm, on a worker so the event
/// loop never waits on the window call. The worker only sleeps: Win32
/// visibility calls are thread-affine, so the actual hide is marshalled back
/// onto the main thread.
fn retry_hide_in_background(handle: &tauri::AppHandle) {
    let worker = handle.clone();
    let log = handle.state::<HostState>().config.log.clone();
    let spawned = std::thread::Builder::new()
        .name("anvil-hide-retry".to_string())
        .spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(120));
            let dispatch = worker.clone();
            let main_handle = worker.clone();
            let main_log = log.clone();
            if let Err(error) = dispatch.run_on_main_thread(move || {
                if !crate::tray::hide_main_window(&main_handle) {
                    main_log.error("window-options: close -> hide to background retry failed");
                }
            }) {
                log.error(&format!(
                    "window-options: hide retry could not reach the main thread: {error}"
                ));
            }
        });
    if let Err(error) = spawned {
        handle.state::<HostState>().config.log.error(&format!(
            "window-options: hide retry thread failed: {error}"
        ));
    }
}

/// Runs the desktop host. Returns an error when preflight fails.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let config = HostConfig::from_env()?;
    let system_dark = system_theme::system_dark();
    config.log_startup(system_dark);
    // First launch with the per-user data dir: bring the old fixed-location data
    // across so conversations and model/agent configuration are not lost.
    //
    // Only the default per-user directory is an upgrade target. An explicit
    // ANVIL_DATA_DIR is a deliberate choice (dev run, portable install, test
    // rig) and must never inherit another install's ledger behind the user's
    // back — that made a "clean" profile open with someone else's history.
    if config.data_dir == crate::host::default_data_dir() {
        crate::host::migrate_legacy_data(&config.data_dir, &config.log);
    }

    let assets = DiskAssets::load(&config.dist_dir)
        .map_err(|error| format!("frontend assets {}: {error}", config.dist_dir.display()))?;
    let initial = InitialState::new(&config.preferences.snapshot(), system_dark);
    assets.set_injection(initial);
    let injection = assets.injection_handle();

    // `assets = ...` keeps `frontend/dist` out of the compile-time dependency
    // set (see build.rs): the bundle is served from disk like the Go host.
    let context = tauri::generate_context!("tauri.conf.json", assets = assets);
    let catalog = CatalogState::new(
        config.data_dir.join("catalog.sqlite"),
        anvil_catalog::runtime::adapters::common::home(),
    );
    config.log.info(&format!(
        "catalog: database {}",
        catalog.database().display()
    ));
    let session = SessionState::new(
        config.data_dir.join("sessions.sqlite"),
        config.data_dir.join("workspace"),
        config.data_dir.join("catalog.sqlite"),
    );
    config
        .log
        .info(&format!("session: ledger {}", session.database().display()));
    // Meetings get their own service, opened lazily on the first meeting
    // command: a damaged meeting directory must not delay the window. It is
    // created in `.setup` once the Tauri app exists, because bundled resources
    // live under `app.path().resource_dir()` on macOS/Linux rather than beside
    // the executable.
    let state = HostState::new(config, system_dark, injection);

    tauri::Builder::default()
        .manage(state)
        .manage(ExitPromptState::default())
        .manage(catalog)
        .manage(session)
        // Provider sign-ins outlive the command that starts them; the sessions
        // live here so a cancel (or a closed window) can stop the helper.
        .manage(crate::pi_auth::PiLoginState::default())
        // The native folder/file dialogs (`workspace_pick*`).
        .plugin(tauri_plugin_dialog::init())
        // Updates come from the release the CI publishes; the plugin owns the
        // signature check and the per-platform install, both of which are
        // easier to get wrong by hand than to configure.
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            crate::commands::get_preferences,
            crate::commands::set_preferences,
            crate::commands::notification_test,
            crate::commands::log_event,
            crate::commands::open_external,
            crate::commands::read_image_preview,
            crate::commands::save_pasted_image,
            crate::commands::read_clipboard_text,
            crate::catalog::catalog_snapshot,
            crate::catalog::catalog_refresh,
            crate::catalog::catalog_sync,
            crate::catalog::catalog_sync_inventory,
            crate::catalog::catalog_add_model,
            crate::catalog::catalog_verify_model,
            crate::catalog::catalog_set_default_model,
            crate::catalog::catalog_set_model_enabled,
            crate::catalog::catalog_mark_setup_done,
            crate::catalog::catalog_save_agent,
            crate::catalog::catalog_delete_agent,
            crate::catalog::subagent_overview,
            crate::catalog::catalog_probe_mcp,
            crate::catalog::catalog_add_mcp,
            crate::catalog::catalog_test_mcp,
            crate::catalog::catalog_remove_mcp,
            crate::catalog::runtime_install,
            crate::catalog::runtime_update_check,
            crate::bundled::pi_runtime_status,
            crate::pi_import::pi_import_plan,
            crate::pi_import::pi_import_run,
            crate::pi_auth::pi_providers,
            crate::pi_auth::pi_provider_set_key,
            crate::pi_auth::pi_provider_logout,
            crate::pi_auth::pi_provider_models_fetch,
            crate::pi_auth::pi_provider_models,
            crate::pi_auth::pi_provider_models_import,
            crate::pi_auth::pi_provider_custom_save,
            crate::pi_auth::pi_provider_model_limits,
            crate::pi_auth::pi_provider_custom_remove,
            crate::pi_auth::pi_provider_login,
            crate::pi_auth::pi_provider_login_submit,
            crate::pi_auth::pi_provider_login_cancel,
            crate::updater::app_update_check,
            crate::updater::app_update_install,
            crate::session::session_list,
            crate::session::session_detail,
            crate::session::session_events,
            crate::session::session_latest_seq,
            crate::session::session_open,
            crate::session::session_send,
            crate::session::session_abort,
            crate::session::session_steer,
            crate::session::session_context,
            crate::session::session_rename,
            crate::session::session_set_model,
            crate::session::session_set_project,
            crate::session::file_preview,
            crate::file_actions::path_preview,
            crate::file_actions::path_open,
            crate::file_actions::path_reveal,
            crate::file_actions::path_copy,
            crate::file_actions::path_download,
            crate::workers::worker_overview,
            crate::browser::browser_open,
            crate::browser::browser_open_path,
            crate::browser::browser_tabs,
            crate::browser::browser_tab_new,
            crate::browser::browser_tab_select,
            crate::browser::browser_tab_close,
            crate::browser::browser_bounds,
            crate::browser::browser_close,
            crate::browser::browser_status,
            crate::browser::browser_action,
            crate::browser::browser_page_reply,
            crate::browser::browser_scroll,
            crate::session::session_pin,
            crate::session::session_archive,
            crate::session::session_delete,
            crate::session::session_projects,
            crate::session::session_unbind_project,
            crate::session::session_fork,
            crate::session::session_compact,
            crate::session::session_approve,
            crate::session::session_extension_ui,
            crate::session::session_context_list,
            crate::session::session_rail,
            crate::session::session_export,
            crate::session::session_audit,
            crate::session::session_audit_export,
            crate::workbench::workbench_overview,
            crate::memory::memory_overview,
            crate::memory::memory_save,
            crate::memory::memory_update,
            crate::memory::memory_delete,
            crate::memory::memory_clear,
            crate::memory::memory_set_switches,
            crate::session::agent_runs,
            crate::workspace::workspace_defaults,
            crate::workspace::workspace_ensure,
            crate::workspace::workspace_create,
            crate::workspace::workspace_pick,
            crate::workspace::workspace_pick_file,
            crate::workspace::workspace_pick_files,
            crate::extensions::pi_subagent_status,
            crate::extensions::pi_extensions,
            crate::extensions::pi_subagent_install,
            crate::extensions::pi_subagent_update,
            crate::session::native_subagents_status,
            crate::session::native_subagents_control,
            crate::schedules::schedule_overview,
            crate::schedules::schedule_save,
            crate::schedules::schedule_delete,
            crate::schedules::schedule_toggle,
            crate::schedules::schedule_run_now,
            crate::schedules::schedule_calendar,
            crate::library::library_overview,
            crate::library::library_import,
            crate::library::library_export,
            crate::library::library_preview,
            crate::library::library_reveal,
            crate::connectors::connectors_overview,
            crate::connectors::connector_save,
            crate::connectors::connector_delete,
            crate::connectors::connector_toggle,
            crate::connectors::connector_probe,
            crate::channels::commands::channels_overview,
            crate::channels::commands::channel_save,
            crate::channels::commands::channel_delete,
            crate::channels::commands::channel_toggle,
            crate::channels::commands::channel_restart,
            crate::channels::commands::channel_peers,
            crate::channels::commands::channel_rename_peer,
            crate::channels::commands::channel_push,
            crate::meetings::commands::meeting_capabilities,
            crate::meetings::commands::meeting_permission,
            crate::meetings::commands::meeting_request_permission,
            crate::meetings::commands::meeting_open_privacy_settings,
            crate::meetings::commands::meeting_devices,
            crate::meetings::commands::meeting_list,
            crate::meetings::commands::meeting_detail,
            crate::meetings::commands::meeting_recording_snapshot,
            crate::meetings::commands::meeting_start,
            crate::meetings::commands::meeting_pause,
            crate::meetings::commands::meeting_resume,
            crate::meetings::commands::meeting_stop,
            crate::meetings::commands::meeting_rename,
            crate::meetings::commands::meeting_delete,
            crate::meetings::commands::meeting_pick_audio,
            crate::meetings::commands::meeting_import,
            crate::meetings::commands::meeting_cancel_import,
            crate::meetings::commands::meeting_exit_choice,
            crate::meetings::commands::meeting_exit_prompt,
            crate::meetings::commands::meeting_levels,
            crate::meetings::commands::meeting_mark_deletion,
            crate::meetings::commands::meeting_pending_deletions,
            crate::meetings::commands::meeting_delete_line,
            crate::meetings::commands::meeting_delete_lines,
            crate::meetings::commands::meeting_delete_selection,
            crate::meetings::commands::meeting_artifacts,
            crate::meetings::commands::meeting_adopt_title,
            crate::meetings::commands::meeting_open_artifact,
            crate::meetings::commands::meeting_artifact_text,
            crate::meetings::commands::meeting_summary_requested,
            crate::meetings::commands::meeting_set_summary_requested,
            crate::meetings::commands::meeting_live_preview,
            crate::meetings::commands::meeting_set_live_preview,
            crate::meetings::commands::meeting_live_transcript,
            crate::meetings::commands::meeting_overlay,
            crate::meetings::commands::meeting_overlay_set_pinned,
            crate::meetings::commands::meeting_overlay_show,
            crate::meetings::commands::meeting_overlay_focus,
            crate::meetings::commands::meeting_overlay_set_collapsed,
            crate::meetings::commands::meeting_playback,
            crate::meetings::commands::meeting_transcript,
            crate::meetings::commands::meeting_language,
            crate::meetings::commands::meeting_set_language,
            crate::meetings::commands::meeting_models,
            crate::meetings::commands::meeting_model_status,
            crate::meetings::commands::meeting_model_install,
            crate::meetings::commands::meeting_model_cancel,
            crate::meetings::commands::meeting_model_select,
            crate::meetings::commands::meeting_model_delete,
            crate::meetings::commands::meeting_transcribe,
            crate::meetings::commands::meeting_cancel_transcription,
            crate::meetings::commands::meeting_prepare_chat,
            crate::meetings::commands::meeting_export_audio,
            crate::meetings::commands::meeting_install_skill,
            crate::skills::skill_detail,
            crate::skills::skill_read_file,
            crate::skills::skill_save_file,
            crate::skills::skill_create,
            crate::skills::skill_import,
            crate::skills::skill_remove,
            crate::superbot::host::superbot_snapshot,
            crate::superbot::host::superbot_command,
            crate::superbot::host::superbot_submit_credential,
            crate::anvi::ui::anvi_ui_snapshot,
            crate::anvi::ui::anvi_ui_command
        ])
        .setup(|app| {
            // From here on, background threads that have no state handle can log
            // through the process-wide one — and a panic leaves a line behind
            // instead of vanishing into a build with no console.
            let log = app.state::<HostState>().config.log.clone();
            crate::log::install(log.clone());
            crate::log::info(format!(
                "starting: anvil {} on {} {}",
                env!("CARGO_PKG_VERSION"),
                std::env::consts::OS,
                std::env::consts::ARCH
            ));
            // Native faults have no panic; this is the only place they can be
            // written down before the process goes.
            crate::crash::install();
            crate::crash::log_runtime_dlls();
            let panic_log = log.clone();
            std::panic::set_hook(Box::new(move |info| {
                let where_ = info
                    .location()
                    .map(|location| format!("{}:{}", location.file(), location.line()))
                    .unwrap_or_else(|| "unknown location".to_string());
                panic_log.error(&format!("panic at {where_}: {info}"));
                eprintln!("anvil: panic at {where_}: {info}");
            }));
            // Meetings get their own service, opened lazily on the first
            // meeting command: a damaged meeting directory must not delay the
            // window. Resolution happens here because the bundled model and
            // the ONNX runtime live under Tauri's resource dir on macOS/Linux
            // (`Anvil.app/Contents/Resources`), not beside the executable.
            let resource_dir = app.path().resource_dir().ok();
            let exe_dir = std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf));
            match resolve_onnxruntime(resource_dir.as_deref(), exe_dir.as_deref()) {
                Some(runtime) => {
                    // `init_from` is the only load that reports an error instead
                    // of panicking: every other entry point in `ort` aborts the
                    // caller when the library is missing, and the callers here
                    // are the live and batch transcription threads.
                    if let Err(error) = ort::init_from(runtime.to_string_lossy().into_owned())
                        .with_telemetry(false)
                        .commit()
                    {
                        crate::log::error(format!(
                            "meetings: the voice-activity runtime could not be loaded from {}: {error}",
                            runtime.display()
                        ));
                    }
                }
                None => crate::log::error(format!(
                    "meetings: no voice-activity runtime ({}) in {} or {}; the live transcript will report itself unavailable",
                    ONNXRUNTIME_FILE,
                    resource_dir
                        .as_ref()
                        .map_or_else(|| "<resource dir unavailable>".to_string(), |dir| dir.display().to_string()),
                    exe_dir
                        .as_ref()
                        .map_or_else(|| "<exe dir unavailable>".to_string(), |dir| dir.display().to_string()),
                )),
            }
            let bundled_model = resolve_bundled_model(resource_dir.as_deref(), exe_dir.as_deref());
            match &bundled_model {
                Some(path) => log.info(&format!("meetings: bundled model {}", path.display())),
                None => {
                    let model_file = crate::meetings::transcription::MODEL_FILE;
                    let resource_candidate = resource_dir
                        .as_ref()
                        .map(|dir| dir.join("models").join(model_file))
                        .map_or_else(
                            || "<resource dir unavailable>".to_string(),
                            |path| path.display().to_string(),
                        );
                    let exe_candidate = exe_dir
                        .as_ref()
                        .map(|dir| dir.join("models").join(model_file))
                        .map_or_else(
                            || "<executable dir unavailable>".to_string(),
                            |path| path.display().to_string(),
                        );
                    log.info(&format!(
                        "meetings: no bundled model found (checked {resource_candidate} and {exe_candidate})"
                    ));
                }
            }
            let data_dir = app.state::<HostState>().config.data_dir.clone();
            let meetings = MeetingService::with_bundled_model(data_dir, bundled_model);
            app.manage(meetings);
            // Transcription runs on a background thread and reports through an
            // event; the service needs the window handle before any job starts.
            app.state::<MeetingService>()
                .attach(app.handle().clone());
            // History rows used to inherit the persona's name, so one agent's
            // chats all read the same. Rename them after their opening question
            // before the first paint, or the sidebar shows the old list again.
            match crate::session::repair_persona_titles(&app.state::<SessionState>()) {
                Ok(0) => {}
                Ok(count) => app
                    .state::<HostState>()
                    .config
                    .log
                    .info(&format!("titles: renamed {count} persona-named chat(s)")),
                Err(error) => app
                    .state::<HostState>()
                    .config
                    .log
                    .info(&format!("titles: {error}")),
            }
            // The notes asked for at the end of a meeting are a promise, not
            // page state: a supervisor keeps it whether or not a window is open.
            crate::meetings::notes::spawn(app.handle().clone());
            create_main_window(app)?;
            let tray_language = app
                .state::<HostState>()
                .config
                .preferences
                .snapshot()
                .language;
            if let Err(error) = crate::tray::setup(app, &tray_language) {
                app.state::<HostState>()
                    .config
                    .log
                    .info(&format!("tray: unavailable: {error}"));
            }
            start_bundled_runtime(app);
            // A provider sign-in waits on a browser, not on the window. Closing
            // the window must not leave its Node process (and a session with no
            // page to answer it) behind.
            if let Some(window) = app.get_window("main") {
                let handle = app.handle().clone();
                window.on_window_event(move |event| {
                    // A recording outlives the page, so it also outlives the
                    // click that closes the window. Ask the page first: closing
                    // would otherwise end a capture the user is relying on with
                    // nothing but a truncated file to show for it.
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                        // The active recording comes from a small published
                        // summary, never from the service's `inner` lock: a
                        // capture start, seal or database operation holding that
                        // lock must not freeze the close button on the main
                        // thread.
                        let recording = handle
                            .state::<crate::meetings::service::MeetingService>()
                            .active_recording();
                        // Closing the window can keep the host resident: the
                        // schedules, workers and any background browser bridge
                        // stay alive while the tray / Dock icon is the way back.
                        let background = handle
                            .state::<HostState>()
                            .config
                            .preferences
                            .snapshot()
                            .close_to_background;
                        match close_action(recording, background) {
                            CloseAction::AskExit {
                                recording_id,
                                state,
                            } => {
                                api.prevent_close();
                                let token = handle
                                    .state::<ExitPromptState>()
                                    .request(&recording_id, &state);
                                // Bring the page back before emitting: a minimised
                                // or hidden WebView2 can drop the exit prompt.
                                crate::tray::show_main_window(&handle);
                                if let Err(error) = handle.emit_to(
                                    "main",
                                    crate::meetings::service::EXIT_EVENT,
                                    serde_json::json!({
                                        "recordingId": recording_id,
                                        "state": state,
                                        "token": token,
                                    }),
                                ) {
                                    handle
                                        .state::<HostState>()
                                        .config
                                        .log
                                        .error(&format!(
                                            "window-options: close -> exit prompt failed: {error}"
                                        ));
                                }
                                handle
                                    .state::<HostState>()
                                    .config
                                    .log
                                    .info("window-options: close -> recording exit requested");
                                schedule_exit_prompt_fallback(&handle, token, background);
                            }
                            CloseAction::HideToBackground => {
                                api.prevent_close();
                                handle.state::<ExitPromptState>().clear();
                                hide_to_background(&handle);
                            }
                            CloseAction::Close => {
                                handle.state::<ExitPromptState>().clear();
                                close_now(&handle);
                            }
                        }
                        return;
                    }
                    if matches!(event, tauri::WindowEvent::Destroyed) {
                        // Fallback for closes that never passed CloseRequested
                        // (OS shutdown or an explicit destroy): no hidden
                        // floating window may keep the host alive.
                        handle.state::<ExitPromptState>().clear();
                        crate::meetings::overlay::destroy(&handle);
                        handle.state::<crate::pi_auth::PiLoginState>().cancel_all();
                    }
                });
            }
            // macOS moves a window's child views itself while the window
            // resizes, and it does that after the page has already reported the
            // pane's new rect — so the last word belongs to AppKit and the page
            // is left where it was before the window changed size. Every resize
            // re-arms a placement that runs once the window is quiet.
            #[cfg(target_os = "macos")]
            if let Some(window) = app.get_window("main") {
                let handle = app.handle().clone();
                window.on_window_event(move |event| {
                    if matches!(
                        event,
                        tauri::WindowEvent::Resized(_)
                            | tauri::WindowEvent::ScaleFactorChanged { .. }
                    ) {
                        crate::browser::settle_later(&handle);
                    }
                    // macOS hides its title bar in fullscreen, and with it the
                    // strip the page reserves for the traffic lights. Only tell
                    // the page when the answer actually changed: a live resize
                    // fires this dozens of times a second.
                    #[cfg(target_os = "macos")]
                    if matches!(event, tauri::WindowEvent::Resized(_)) {
                        use std::sync::atomic::{AtomicBool, Ordering};
                        static WAS_FULLSCREEN: AtomicBool = AtomicBool::new(false);
                        let Some(window) = crate::tray::main_window(&handle) else {
                            return;
                        };
                        let fullscreen = window.is_fullscreen().unwrap_or(false);
                        if WAS_FULLSCREEN.swap(fullscreen, Ordering::Relaxed) != fullscreen {
                            let inset = if fullscreen {
                                0
                            } else {
                                crate::inject::TITLEBAR_INSET
                            };
                            // The window-level lookup above survives child
                            // browser webviews; the page itself still lives in
                            // the webview labelled "main", which keeps its own
                            // label and stays reachable through `get_webview`.
                            if let Some(view) = handle.get_webview("main") {
                                let _ = view.eval(&crate::inject::top_inset_script(inset));
                            }
                        }
                    }
                });
            }
            // The right pane's browser: a tab manager over child webviews, plus
            // the loopback bridge a runtime's shell commands use to drive it.
            let browser = std::sync::Arc::new(crate::browser::Browser::new());
            browser.attach_app(app.handle().clone());
            app.manage(crate::browser::BrowserHandle(browser.clone()));
            // ANVI-ARCH-03: the collaborative browser-session runtime (broker,
            // credential policy, action gate, session store) is managed app
            // state for the Anvi agent tool loop (ARCH-04) and later trusted UI
            // wiring. Construction only opens the workspace store and policy;
            // no tab, window, command or capability is created here, and a
            // construction failure is logged without blocking startup.
            let anvi_data_dir = app.state::<HostState>().config.data_dir.clone();
            let anvi_catalog = anvi_data_dir.join("catalog.sqlite");
            match crate::anvi::AnviBrowserRuntime::host(
                app.handle().clone(),
                browser.clone(),
                anvi_data_dir,
                Some(anvi_catalog),
            ) {
                Ok(runtime) => {
                    app.manage(crate::anvi::AnviRuntimeHandle(runtime));
                }
                Err(error) => {
                    crate::log::info(format!("anvi: browser runtime unavailable: {error}"));
                }
            }
            // A platform can move a child view without telling anyone; this
            // reads the frame back and corrects it.
            #[cfg(target_os = "macos")]
            crate::browser::spawn_watchdog(app.handle().clone());
            match crate::bridge::start(app.handle().clone(), browser) {
                Ok(port) => app
                    .state::<HostState>()
                    .config
                    .log
                    .info(&format!("browser bridge listening on 127.0.0.1:{port}")),
                Err(error) => app
                    .state::<HostState>()
                    .config
                    .log
                    .info(&format!("browser bridge unavailable: {error}")),
            }
            start_system_theme_poller(app.handle().clone());
            // Hand the session state the window it should wake when a turn
            // starts on its own (a scheduled fire, a worker's report). Set
            // before any turn can run, so no wake-up is lost to a race.
            app.state::<SessionState>().set_host(app.handle().clone());
            // PI-SUBAGENT-06: automatic native observer/wake loop, only when the
            // native switch is active (default on the verified platform; legacy
            // elsewhere) and the native execution gate/platform checks pass.
            let native_data_dir = app.state::<HostState>().config.data_dir.clone();
            if anvil_session::native_subagents::read_mode(&native_data_dir)
                == anvil_session::native_subagents::SubagentRuntimeMode::Native
                && anvil_session::native_subagents::native_execution_enabled()
                && anvil_session::native_subagents::native_platform_supported()
            {
                crate::session::spawn_native_observer(app.handle().clone());
            }
            // The scheduler: due rows become real turns, one thread per fire.
            crate::schedules::spawn(app.handle().clone());
            // The floating recorder: a second always-on-top window that keeps
            // the timer and the stop button reachable when Anvil is minimised.
            app.manage(crate::meetings::overlay::OverlayState::default());
            crate::meetings::overlay::spawn(app.handle().clone());
            // SUPERBOT-CORE: enabled by default but idle — no Pi starts until a
            // send and the scheduler ticks only while enabled && proactive;
            // shutdown stops it on exit.
            app.manage(crate::superbot::host::start(app.handle().clone()));
            // Background workers: the queue the `background_worker` tool writes
            // to, the children this host owns, and the wake-up when they finish.
            crate::workers::start(app.handle().clone());
            // Channel supervisors run after the window and worker plumbing are
            // ready; startup status flips are emitted for the UI to pick up.
            crate::channels::runtime::start(app.handle().clone());
            Ok(())
        })
        .build(context)?
        .run(|handle, event| {
            #[cfg(target_os = "macos")]
            if matches!(event, tauri::RunEvent::Reopen { .. }) {
                crate::tray::show_main_window(handle);
                return;
            }
            if matches!(event, tauri::RunEvent::Exit) {
                handle.state::<crate::pi_auth::PiLoginState>().cancel_all();
                if let Some(superbot) = handle.try_state::<crate::superbot::host::SuperbotState>() {
                    superbot.shutdown();
                }
                handle.state::<HostState>().stop();
                // A running turn owns a pi `node.exe` under the data directory;
                // leave it alive and the next installer cannot overwrite the
                // runtime ("Error opening file for writing"). Ask every session
                // to stop before the process goes away.
                handle.state::<SessionState>().shutdown();
                // Workers are children of this process, not of pi: nothing else
                // would stop them once the window is gone.
                crate::workers::shutdown();
                // PI-SUBAGENT-04: detached native subagent runners observed by
                // this host are identity-verified, stopped and marked
                // interrupted so nothing keeps working or auto-resumes after
                // the app exits.
                let native_shutdown = anvil_session::native_lifecycle::shutdown_owned_runs(
                    anvil_session::native_lifecycle::now_unix_ms(),
                    std::time::Duration::from_millis(
                        anvil_session::native_lifecycle::DEFAULT_TERMINATION_GRACE_MS,
                    ),
                );
                if !native_shutdown.terminated.is_empty()
                    || !native_shutdown.failed.is_empty()
                    || !native_shutdown.residual_pids.is_empty()
                {
                    eprintln!(
                        "anvil: native lifecycle exit cleanup: terminated={:?} alreadyGone={:?} failed={:?} residualPids={:?}",
                        native_shutdown.terminated,
                        native_shutdown.already_gone,
                        native_shutdown.failed,
                        native_shutdown.residual_pids
                    );
                }
                // Channel Stream connections live on their own threads; stop
                // and join them before the process exits.
                crate::channels::runtime::shutdown();
                // Quitting used to abort on macOS with
                // "Anvil quit unexpectedly". The crash report
                // (~/Library/Logs/DiagnosticReports/anvil-*.ips) is SIGABRT on
                // the main thread, `exit → __cxa_finalize_ranges →
                // std::terminate → _objc_terminate`, and stderr says
                // "libc++abi: terminating due to uncaught exception of type
                // std::__1::system_error: mutex lock failed: Invalid argument".
                // The throw comes from a C++ static destructor that runs while
                // `exit()` finalizes the dynamically loaded ONNX Runtime: the
                // same app with `libonnxruntime.dylib` removed quits with status
                // 0 and clean stderr, and the same binary without this block
                // reproduces the abort (A/B in docs/tasks/2026-12-15-fix-batch.md).
                // `_exit` ends the process without unwinding the C++ runtime, so
                // those destructors never get the chance to throw. Safe here:
                // every resource this host owns was stopped above, the log
                // writes line by line, SQLite commits in its own WAL, and the
                // rest (fds, sockets, child processes, the ONNX session pool) is
                // reclaimed by the OS. Only `Exit` takes this path; a close
                // during a recording still goes through `ExitRequested` first.
                //
                // SAFETY: `_exit` takes an integer, touches no Rust state, and
                // never returns. Nothing here can be corrupted by it.
                #[cfg(target_os = "macos")]
                unsafe {
                    libc::_exit(0);
                }
            }
        });

    Ok(())
}

/// Locate the Whisper weights shipped inside the installer.
///
/// Tauri's resource directory is where macOS and Linux put them
/// (`Anvil.app/Contents/Resources/models`, `/usr/lib/anvil/models`); Windows
/// and local/dev builds keep them next to the executable. The resource dir
/// wins when both exist.
fn resolve_bundled_model(resource_dir: Option<&Path>, exe_dir: Option<&Path>) -> Option<PathBuf> {
    let file = crate::meetings::transcription::MODEL_FILE;
    [resource_dir, exe_dir]
        .into_iter()
        .flatten()
        .map(|dir| dir.join("models").join(file))
        .find(|path| path.exists())
}

/// The file name ONNX Runtime ships under on this platform.
#[cfg(windows)]
const ONNXRUNTIME_FILE: &str = "onnxruntime.dll";
#[cfg(target_os = "macos")]
const ONNXRUNTIME_FILE: &str = "libonnxruntime.dylib";
#[cfg(all(unix, not(target_os = "macos")))]
const ONNXRUNTIME_FILE: &str = "libonnxruntime.so";

/// Locate the ONNX Runtime shared library.
///
/// The loader is told this path explicitly, which is what keeps a missing copy
/// a logged error instead of a panic. Windows keeps it beside the executable and
/// under the resource dir (install directory); on macOS the installer puts it in
/// `Anvil.app/Contents/Resources`, and a hand-built or Homebrew copy can sit in
/// `Contents/Frameworks` or next to the binary.
fn resolve_onnxruntime(resource_dir: Option<&Path>, exe_dir: Option<&Path>) -> Option<PathBuf> {
    let resource_candidate = resource_dir.map(|dir| dir.join(ONNXRUNTIME_FILE));
    let frameworks = exe_dir
        .and_then(Path::parent)
        .map(|contents| contents.join("Frameworks").join(ONNXRUNTIME_FILE));
    resource_candidate
        .into_iter()
        .chain(exe_dir.map(|dir| dir.join(ONNXRUNTIME_FILE)))
        .chain(frameworks)
        .find(|path| path.exists())
}

/// Load the Pi runtime this install carries and publish it (ADR 0009).
///
/// Runs before any page can ask for a snapshot, and before the sub-agent files
/// are reconciled: both of those resolve pi's directories, and for a bundled
/// install those are the Anvil data directory, not `~/.pi`.
///
/// A failure is reported, never fatal. An install whose resources are damaged
/// still has to open far enough to say "reinstall Anvil" — and the surfaces
/// that need pi (probe, chat, sign-in) get the same message from
/// [`HostState::pi`].
fn start_bundled_runtime(app: &tauri::App) {
    let handle = app.handle().clone();
    let host = app.state::<HostState>();
    let data_dir = host.config.data_dir.clone();
    let subagent_mode = anvil_session::native_subagents::read_mode(&data_dir);
    let result = crate::bundled::load(&handle, &data_dir);
    host.set_pi(&result);
    // Tell the catalogue as well, in both outcomes. A loaded bundle is the only
    // pi that may run; a failed load is a *reason*, and a registry that received
    // neither would fall back to scanning `PATH` for the machine's copy — which
    // is exactly the fallback ADR 0009 removes.
    app.state::<CatalogState>().set_pi(&result);
    app.state::<SessionState>().set_pi(&result);
    match &result {
        Ok(bundle) => {
            host.config.log.info(&format!(
                "pi: bundled {} (node {}) at {}",
                bundle.pi_version,
                bundle.node_version,
                bundle.root.display()
            ));
            host.config.log.info(&format!(
                "pi: agent_dir={} skill_root={}",
                bundle.agent_dir.display(),
                bundle.skill_root.display()
            ));
            // Pi only loads skill directories its own settings list. Registering
            // ours here keeps "the skills page wrote a folder" and "pi loads that
            // folder" the same statement. Idempotent, so a second launch is a
            // no-op; a settings file Anvil cannot parse is reported, not fixed.
            match anvil_catalog::runtime::bundled::ensure_skill_root(bundle) {
                Ok(true) => host.config.log.info(&format!(
                    "pi: registered skill root {}",
                    bundle.skill_root.display()
                )),
                Ok(false) => {}
                Err(error) => host
                    .config
                    .log
                    .info(&format!("pi: skill root not registered: {error}")),
            }
            if subagent_mode == anvil_session::native_subagents::SubagentRuntimeMode::Native {
                match anvil_session::native_subagents::startup_check(bundle, &data_dir) {
                    Ok(summary) => host.config.log.info(&format!(
                        "pi-subagents: startup assertions passed: {summary}"
                    )),
                    Err(error) => host.config.log.info(&format!(
                        "pi-subagents: native startup assertions failed (execution stays blocked): {error}"
                    )),
                }
            }
        }
        Err(error) => {
            host.config.log.info(&format!(
                "pi: bundled runtime unavailable at {}: {error}",
                crate::bundled::describe_location(&handle)
            ));
        }
    }

    // Older builds wrote custom gateway models without an `input` field.
    // Pi reads that silence as `["text"]`, so those models could not receive
    // images even when the upstream model was multimodal — the model was then
    // reduced to asking a tool to OCR the picture locally. Backfill the
    // image-capable default; an explicit `["text"]` declaration stays as set.
    {
        let catalog = app.state::<CatalogState>();
        match anvil_catalog::providers::ensure_custom_models_image_input(catalog.home()) {
            Ok(0) => {}
            Ok(count) => host.config.log.info(&format!(
                "providers: enabled image input for {count} custom model(s)"
            )),
            Err(error) => host
                .config
                .log
                .info(&format!("providers: could not backfill model input: {error}")),
        }
    }

    // `shellPath` is retired. A path written at startup is a promise the
    // machine can break (an interpreter moves, the Windows Store `bash.exe`
    // alias starts WSL and fails); the shell is now resolved when a command
    // runs. Remove the leftover key once, preserving the rest of the profile.
    if let Some(bundle) = app.state::<CatalogState>().bundled_pi() {
        let settings = bundle.agent_dir.join("settings.json");
        match anvil_session::settings::retire_shell_path(&settings) {
            Ok(true) => host
                .config
                .log
                .info("shell: removed the retired shellPath setting"),
            Ok(false) => {}
            Err(error) => host
                .config
                .log
                .info(&format!("shell: could not retire shellPath: {error}")),
        }
    }

    // The tool that runs commands is part of the shipped runtime. It resolves
    // the interpreter at command time; installing it is also what makes
    // `shellPath` disappear from pi's settings for good.
    {
        use anvil_session::extensions::install_shell_extension;
        match install_shell_extension() {
            Ok(report) if report.written > 0 => host.config.log.info(&format!(
                "shell: installed the runtime shell extension ({} file(s) in {})",
                report.written, report.dir
            )),
            Ok(_) => {}
            Err(error) => host.config.log.info(&format!(
                "shell: could not install the runtime shell extension: {}",
                error.to_wire()
            )),
        }
    }

    if subagent_mode == anvil_session::native_subagents::SubagentRuntimeMode::Native {
        // Native mode is selected (default on verified macOS arm64): keep
        // legacy extension files/agents untouched and do not install legacy
        // subagent/background extensions. Platform/policy/lifecycle failures
        // still fail closed in `session.rs`; rollback is writing `legacy` to
        // the switch.
        let reason = anvil_session::native_subagents::execution_block_reason(
            &app.state::<HostState>().config.data_dir,
        );
        host.config.log.info(&format!(
            "pi-subagents: runtime mode=native (execution stays fail-closed: {reason}; legacy extension install skipped)"
        ));
    } else {
        // Delegation is part of the shipped runtime, not an optional plugin the
        // reader has to discover in settings. Install it once when this build first
        // sees a profile; `install_pi_subagent` is idempotent and leaves agent and
        // prompt files the user edited alone.
        {
            use anvil_session::extensions::{install_pi_subagent, pi_subagent_status};
            let before = pi_subagent_status();
            if !before.installed && before.can_install {
                match install_pi_subagent() {
                    Ok(report) => host.config.log.info(&format!(
                        "pi: installed the bundled subagent extension ({} agent(s), {} prompt(s))",
                        report.status.agents, report.status.prompts
                    )),
                    Err(error) => host.config.log.info(&format!(
                        "pi: could not install the bundled subagent extension: {}",
                        error.to_wire()
                    )),
                }
            }
        }

        // The tool that lets a long job outlive its turn. Installed next to
        // `subagent` (it imports that extension's agent discovery), and refreshed
        // on every launch so an upgrade replaces the copy the old build wrote.
        match anvil_session::extensions::install_background_extension() {
            Ok(report) if report.written > 0 => host.config.log.info(&format!(
                "pi: installed the background worker extension at {}",
                report.dir
            )),
            Ok(_) => {}
            Err(error) => host.config.log.info(&format!(
                "pi: could not install the background worker extension: {}",
                error.to_wire()
            )),
        }

        // A sub agent saved by an older build has a row and no file, so pi has never
        // been able to delegate to it. Reconcile once at startup instead of waiting
        // for the user to press 保存 again.
        let catalog = app.state::<CatalogState>();
        match catalog.with_service(|service| service.snapshot().map_err(|error| error.to_wire())) {
            Ok(snapshot) => {
                let report = crate::subagents::sync_agents(&snapshot.agents);
                if !report.is_noop() {
                    host.config.log.info(&crate::subagents::summary(
                        crate::subagents::agents_dir(),
                        &report,
                    ));
                }
            }
            Err(error) => host
                .config
                .log
                .info(&format!("subagents: not synced at startup: {error}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(label: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "anvil-desktop-{label}-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(&root).expect("create temp root");
        root
    }

    fn write_model(dir: &Path) {
        let models = dir.join("models");
        fs::create_dir_all(&models).expect("create models dir");
        fs::write(models.join(crate::meetings::transcription::MODEL_FILE), b"dummy")
            .expect("write dummy model");
    }

    #[test]
    fn resolve_bundled_model_prefers_resource_dir() {
        let root = temp_root("prefer");
        let resource = root.join("resources");
        let exe = root.join("exe");
        write_model(&resource);
        write_model(&exe);
        let resolved = resolve_bundled_model(Some(&resource), Some(&exe));
        assert_eq!(
            resolved,
            Some(
                resource
                    .join("models")
                    .join(crate::meetings::transcription::MODEL_FILE)
            )
        );
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn resolve_bundled_model_falls_back_to_exe_dir() {
        let root = temp_root("fallback");
        let resource = root.join("resources");
        let exe = root.join("exe");
        fs::create_dir_all(&resource).expect("create resources dir");
        write_model(&exe);
        let resolved = resolve_bundled_model(Some(&resource), Some(&exe));
        assert_eq!(
            resolved,
            Some(
                exe.join("models")
                    .join(crate::meetings::transcription::MODEL_FILE)
            )
        );
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn close_action_prefers_a_recording_then_the_preference() {
        let recording = ("meeting-1".to_string(), "recording".to_string());
        assert_eq!(
            close_action(Some(recording.clone()), true),
            CloseAction::AskExit {
                recording_id: "meeting-1".to_string(),
                state: "recording".to_string(),
            }
        );
        assert_eq!(
            close_action(Some(recording), false),
            CloseAction::AskExit {
                recording_id: "meeting-1".to_string(),
                state: "recording".to_string(),
            }
        );
        assert_eq!(close_action(None, true), CloseAction::HideToBackground);
        assert_eq!(close_action(None, false), CloseAction::Close);
    }

    #[test]
    fn an_unacknowledged_exit_prompt_falls_back_to_the_close_preference() {
        // A resident user's fallback keeps the host and recording alive by hiding;
        // a quit-on-close user's fallback exits instead of staying stuck at a
        // prompt the page never showed.
        assert_eq!(exit_prompt_fallback(true), CloseAction::HideToBackground);
        assert_eq!(exit_prompt_fallback(false), CloseAction::Close);
        // The fallback deliberately ignores the recording: the page that should
        // have asked never acknowledged the question.
        assert_eq!(exit_prompt_fallback(true), close_action(None, true));
        assert_eq!(exit_prompt_fallback(false), close_action(None, false));
    }

    #[test]
    fn resolve_bundled_model_returns_none_when_missing() {
        let root = temp_root("missing");
        let resource = root.join("resources");
        let exe = root.join("exe");
        fs::create_dir_all(&resource).expect("create resources dir");
        fs::create_dir_all(&exe).expect("create exe dir");
        assert_eq!(resolve_bundled_model(Some(&resource), Some(&exe)), None);
        assert_eq!(resolve_bundled_model(None, None), None);
        fs::remove_dir_all(&root).ok();
    }
}
