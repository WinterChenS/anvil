//! IPC surface for meetings.
//!
//! One command per user intent. Reads and writes go through
//! [`MeetingService`], which owns the single recorder and the store; nothing
//! here reaches a device or a path directly.

use tauri::State;

use super::devices::{AudioDeviceInfo, Capabilities};
use super::model::Meeting;
use super::recording::Snapshot;
use super::service::{MeetingDetail, MeetingPage, MeetingService, StartRequest, WireError};

#[tauri::command]
pub fn meeting_capabilities(service: State<'_, MeetingService>) -> Capabilities {
    service.capabilities()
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
pub fn meeting_recording_snapshot(service: State<'_, MeetingService>) -> Snapshot {
    service.snapshot()
}

#[tauri::command]
pub fn meeting_start(
    service: State<'_, MeetingService>,
    request: StartRequest,
) -> Result<Snapshot, WireError> {
    service.start(&request).map_err(WireError::from)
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
