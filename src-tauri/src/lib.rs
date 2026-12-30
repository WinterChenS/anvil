//! Anvil desktop host (Tauri v2) for the existing React frontend.
//!
//! R0-RS02 migrates the retired Go/Wails host's behaviour, not its stack:
//!
//! * `host` — D:-only preflight of the data directory, the WebView2 user data
//!   directory, the log directory and the built frontend, before any window.
//! * `prefs` — `<dataDir>/preferences.json` (`theme`, `language`, 2-space JSON,
//!   trailing newline, tmp+rename) with the Go host's defaults/normalization.
//! * `log` — `<dataDir>/logs/anvil.log`, UTC, same prefixes the native runner
//!   reads: `theme-options:`, `i18n-options:`, `window-options:`, `starting:`.
//! * `inject` — first-frame theme/language injection (`__ANVIL_INITIAL_*`,
//!   `<html lang>`, `dataset.theme`, `colorScheme`).
//! * `assets` — runtime asset provider for `frontend/dist` (disk, not embedded).
//! * `state`/`commands` — window creation after preflight, typed preferences and
//!   log commands, and the system-theme event push;
//! * `catalog` — runtime discovery, resource sync and the phase-1 actions
//!   (custom model, verification, default model, MCP probe).
//! * `session` — the phase-2 chat path: open a session on a real runtime, send a
//!   turn, stream it by polling the ledger, stop it, and manage history.
//! * `extensions` — runtime extensions the chat path depends on: pi's
//!   `subagent` extension status and one-click install.
//! * `bundled` / `pi_import` — the Pi runtime this install carries (ADR 0009):
//!   what it is, whether it loaded, and the one-time import of an old `~/.pi`.
//!
//! The crate is Windows-first like the rest of this migration phase, but all
//! modules here are platform-neutral except `system_theme` (registry read).

pub mod app_actions;
pub mod assets;
pub mod anvi;
pub mod catalog;
pub mod channels;
pub mod commands;
pub mod browser;
pub mod bridge;
pub mod bundled;
pub mod connectors;
pub mod crash;
pub mod desktop;
pub mod extensions;
pub mod file_actions;
pub mod host;
pub mod inject;
pub mod library;
pub mod log;
pub mod main_thread;
pub mod meetings;
pub mod memory;
pub mod notifications;
pub mod options;
pub mod pi_auth;
pub mod pi_import;
pub mod prefs;
pub mod runtimes;
pub mod session;
pub mod state;
pub mod schedules;
pub mod updater;
pub mod skills;
pub mod subagents;
pub mod superbot;
pub mod system_theme;
pub mod tray;
pub mod workbench;
pub mod workspace;
pub mod workers;

/// Every app command the host registers, in ACL order.
///
/// `permissions/anvil.toml` generates one `allow-<slug>` permission per entry and
/// `capabilities/main.json` grants them to the trusted `main` window only.
/// `tests/host_contract.rs` asserts the three lists stay in sync.
pub const APP_COMMANDS: &[&str] = &[
    "get_preferences",
    "set_preferences",
    "notification_test",
    "log_event",
    "open_external",
    "read_image_preview",
    "save_pasted_image",
    "read_clipboard_text",
    "catalog_snapshot",
    "catalog_refresh",
    "catalog_sync",
    "catalog_sync_inventory",
    "catalog_add_model",
    "catalog_verify_model",
    "catalog_set_default_model",
    "catalog_set_model_enabled",
    "catalog_mark_setup_done",
    "catalog_save_agent",
    "catalog_delete_agent",
    "subagent_overview",
    "catalog_probe_mcp",
    "catalog_add_mcp",
    "catalog_test_mcp",
    "catalog_remove_mcp",
    "runtime_install",
    "runtime_update_check",
    "pi_runtime_status",
    "pi_import_plan",
    "pi_import_run",
    "pi_providers",
    "pi_provider_set_key",
    "pi_provider_logout",
    "pi_provider_models_fetch",
    "pi_provider_models",
    "pi_provider_models_import",
    "pi_provider_custom_save",
    "pi_provider_model_limits",
    "pi_provider_custom_remove",
    "pi_provider_login",
    "pi_provider_login_submit",
    "pi_provider_login_cancel",
    "app_update_check",
    "app_update_install",
    "session_list",
    "session_detail",
    "session_events",
    "session_latest_seq",
    "session_open",
    "session_send",
    "session_abort",
    "session_steer",
    "session_context",
    "session_rename",
    "session_set_model",
    "session_set_project",
    "file_preview",
    // A path an answer named: read it, open it, reveal it, copy it or save a
    // copy to Downloads. The path comes from model output, so each command
    // takes one absolute path and launches a fixed program with it as a single
    // argument.
    "path_preview",
    "path_open",
    "path_reveal",
    "path_copy",
    "path_download",
    "worker_overview",
    "browser_open",
    "browser_open_path",
    "browser_tabs",
    "browser_tab_new",
    "browser_tab_select",
    "browser_tab_close",
    "browser_bounds",
    "browser_close",
    "browser_status",
    "browser_action",
    "browser_scroll",
    "session_pin",
    "session_archive",
    "session_delete",
    "session_projects",
    "session_unbind_project",
    "session_fork",
    "session_compact",
    "session_approve",
    "session_extension_ui",
    "session_context_list",
    "session_rail",
    "session_export",
    "session_audit",
    "session_audit_export",
    "workbench_overview",
    "memory_overview",
    "memory_save",
    "memory_update",
    "memory_delete",
    "memory_clear",
    "memory_set_switches",
    "agent_runs",
    "workspace_defaults",
    "workspace_ensure",
    "workspace_create",
    "workspace_pick",
    "workspace_pick_file",
    "workspace_pick_files",
    "pi_subagent_status",
    "pi_extensions",
    "pi_subagent_install",
    "pi_subagent_update",
    "native_subagents_status",
    "native_subagents_control",
    "schedule_overview",
    "schedule_save",
    "schedule_delete",
    "schedule_toggle",
    "schedule_run_now",
    "schedule_calendar",
    "library_overview",
    "library_import",
    "library_export",
    "library_preview",
    "library_reveal",
    "connectors_overview",
    "connector_save",
    "connector_delete",
    "connector_toggle",
    "connector_probe",
    "channels_overview",
    "channel_save",
    "channel_delete",
    "channel_toggle",
    "channel_restart",
    "channel_peers",
    "channel_rename_peer",
    "channel_push",
    "skill_detail",
    "skill_read_file",
    "skill_save_file",
    "skill_create",
    "skill_import",
    "skill_remove",
    // Meetings (MT-02, MT-03). Recording, local transcription and playback all
    // resolve their paths and devices in the host; the page sends ids only.
    "meeting_capabilities",
    "meeting_permission",
    "meeting_request_permission",
    "meeting_open_privacy_settings",
    "meeting_devices",
    "meeting_list",
    "meeting_detail",
    "meeting_recording_snapshot",
    "meeting_start",
    "meeting_pause",
    "meeting_resume",
    "meeting_stop",
    "meeting_rename",
    "meeting_delete",
    // MT-03: import, local transcription and playback. The picker lives in the
    // host, so the page never hands over a path.
    "meeting_pick_audio",
    "meeting_import",
    "meeting_cancel_import",
    "meeting_exit_choice",
    "meeting_exit_prompt",
    "meeting_levels",
    "meeting_mark_deletion",
    "meeting_pending_deletions",
    "meeting_delete_line",
    "meeting_delete_lines",
    "meeting_delete_selection",
    "meeting_artifacts",
    "meeting_adopt_title",
    "meeting_open_artifact",
    "meeting_artifact_text",
    "meeting_summary_requested",
    "meeting_set_summary_requested",
    "meeting_live_preview",
    "meeting_set_live_preview",
    "meeting_live_transcript",
    "meeting_overlay",
    "meeting_overlay_set_pinned",
    "meeting_overlay_show",
    "meeting_overlay_focus",
    "meeting_overlay_set_collapsed",
    "meeting_playback",
    "meeting_transcript",
    "meeting_language",
    "meeting_set_language",
    "meeting_models",
    "meeting_model_status",
    "meeting_model_install",
    "meeting_model_cancel",
    "meeting_model_select",
    "meeting_model_delete",
    "meeting_transcribe",
    "meeting_cancel_transcription",
    // MT-05: hand a published transcript to a conversation as a Markdown file,
    // and install the Skill that turns that file into notes.
    "meeting_prepare_chat",
    "meeting_export_audio",
    "meeting_install_skill",
    // SUPERBOT-CORE host IPC: snapshot read and one validated command entry.
    "superbot_snapshot",
    "superbot_command",
    // SUPERBOT credential storage: the trusted main window submits one login
    // credential request; the host encrypts and stores it, never returning values.
    "superbot_submit_credential",
    // ANVI-ARCH-06 trusted UI bridge: the main window reads one bounded,
    // value-free Anvi workspace snapshot and sends whitelisted workspace
    // actions (list/read/write/plan.get). No approval or credential path.
    "anvi_ui_snapshot",
    "anvi_ui_command",
];
