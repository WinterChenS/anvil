//! Keeping the promise the stop button makes.
//!
//! "生成纪要" is asked once, at the end of a meeting, and the transcript it needs
//! lands minutes later — or after a restart. So the promise lives on the host,
//! against the meeting, and a supervisor keeps it: it scans for meetings that
//! asked for notes and have a transcript, and sends the turn itself.
//!
//! Why the host and not the page: a page is not a scheduler. The reader closes
//! the window, switches meeting, lets the laptop sleep — the notes still have to
//! happen, and nobody should have to notice that they did not.
//!
//! The claim is a row in `meeting_settings` (`notes.<id>`). Writing `sending:` with
//! a timestamp means a crash mid-turn is retried once the timestamp is old
//! enough, instead of either losing the job or looping on it.

use std::time::Duration;

use tauri::{AppHandle, Manager};
use tauri::Emitter;

use super::service::MeetingService;
use super::{Error, Result};

/// How often the supervisor looks for work.
const TICK: Duration = Duration::from_millis(20_000);

/// A claim older than this is a job whose process died; it is retried.
const STALE_MS: i64 = 10 * 60 * 1000;

/// Where a promise stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Asked for, transcript ready, not sent yet.
    Pending,
    /// A turn is running (or was, in a process that died).
    Claimed(i64),
    Done,
}

/// Read the promise for one meeting.
pub fn state(store: &super::store::Store, meeting_id: &str) -> Result<State> {
    let notes = store.setting(&format!("notes.{meeting_id}"))?;
    match notes.as_deref() {
        Some("sent") => Ok(State::Done),
        Some(value) if value.starts_with("sending:") => {
            let at = value["sending:".len()..].parse::<i64>().unwrap_or(0);
            Ok(State::Claimed(at))
        }
        _ => Ok(State::Pending),
    }
}

/// Which meetings are waiting for their notes right now.
///
/// A meeting qualifies when it asked (`summary.<id> = true`), it has a published
/// transcript, and nobody has sent the turn yet — or the claim on it is stale.
pub fn waiting(store: &super::store::Store, now_ms: i64) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for (key, value) in store.settings_with_prefix("summary.")? {
        if value != "true" {
            continue;
        }
        let Some(id) = key.strip_prefix("summary.") else {
            continue;
        };
        let meeting = match store.meeting(id) {
            Ok(meeting) => meeting,
            // Deleted between the promise and the transcript: nothing to do.
            Err(_) => continue,
        };
        if meeting.active_transcript_version <= 0 {
            continue;
        }
        match state(store, id)? {
            State::Done => continue,
            State::Claimed(at) if now_ms - at < STALE_MS => continue,
            _ => out.push(id.to_string()),
        }
    }
    Ok(out)
}

/// Take the job, so a second scan (or a second process) leaves it alone.
///
/// The caller holds the store lock, which is what makes "re-read then write"
/// safe against a scan running in another thread.
pub fn claim(store: &mut super::store::Store, meeting_id: &str, now_ms: i64) -> Result<bool> {
    if let State::Claimed(at) = state(store, meeting_id)?
        && now_ms - at < STALE_MS
    {
        return Ok(false);
    }
    store.set_setting(&format!("notes.{meeting_id}"), &format!("sending:{now_ms}"))?;
    Ok(true)
}

pub fn finish(store: &mut super::store::Store, meeting_id: &str, sent: bool) -> Result<()> {
    store.set_setting(
        &format!("notes.{meeting_id}"),
        if sent { "sent" } else { "failed" },
    )?;
    // The promise is spent either way: a failure is reported in the log and the
    // meeting page offers 交给 Agent by hand.
    store.set_setting(&format!("summary.{meeting_id}"), "false")?;
    Ok(())
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// Start the supervisor. Runs for the life of the process.
pub fn spawn(app: AppHandle) {
    std::thread::Builder::new()
        .name("meeting-notes".to_string())
        .spawn(move || {
            loop {
                std::thread::sleep(TICK);
                match run_once(&app) {
                    Ok(0) => {}
                    Ok(count) => crate::log::info(format!(
                        "meetings: sent the notes turn for {count} meeting(s)"
                    )),
                    Err(error) => crate::log::warn(format!(
                        "meetings: the notes supervisor could not run: {error}"
                    )),
                }
            }
        })
        .expect("spawn the notes supervisor");
}

/// One pass. Returns how many turns were sent.
fn run_once(app: &AppHandle) -> Result<usize> {
    let Some(service) = app.try_state::<MeetingService>() else {
        return Ok(0);
    };
    let ids = service.notes_candidates(now_ms())?;

    let mut sent = 0;
    for meeting_id in ids {
        if !service.claim_notes(&meeting_id, now_ms())? {
            continue;
        }
        match send_turn(app, &service, &meeting_id) {
            Ok(()) => {
                let _ = service.finish_notes(&meeting_id, true);
                sent += 1;
                crate::log::info(format!("meetings: notes sent for {meeting_id}"));
            }
            Err(error) => {
                let _ = service.finish_notes(&meeting_id, false);
                crate::log::error(format!(
                    "meetings: the notes turn for {meeting_id} failed: {} ({})",
                    error.code(),
                    error
                ));
            }
        }
    }
    Ok(sent)
}

/// Prepare the snapshot and run the turn that writes the notes.
fn send_turn(app: &AppHandle, service: &MeetingService, meeting_id: &str) -> Result<()> {
    let session = app
        .try_state::<crate::session::SessionState>()
        .ok_or_else(|| Error::Storage("no session service".to_string()))?;

    let title = service.meeting_title(meeting_id)?;
    let handoff = service.prepare_chat(meeting_id, None)?;
    let _ = super::handoff::install_skill(&crate::skills::skills_root());

    // A meeting with no name of its own gets one from the notes.
    let prompt = if title.trim().is_empty() || title.trim() == "未命名" {
        format!(
            "{}\n\n这场会议还没有名字。请根据内容给它起一个不超过 15 个字的名字，写在纪要第一行的 <title>…</title> 里。",
            handoff.prompt
        )
    } else {
        handoff.prompt.clone()
    };

    // The conversation runs in the meeting's own folder: the notes belong beside
    // the recording, and the agent needs no permission to reach them.
    let cwd = service
        .meeting_folder(meeting_id)
        .map(|path| path.to_string_lossy().to_string())
        .unwrap_or_default();
    let heading = Some(format!("会议纪要 · {title}"));
    let opened = match default_agent(app) {
        Some(agent_id) => match session.open_for_agent(&agent_id, cwd.clone(), heading.clone()) {
            Ok(opened) => opened,
            Err(error) => {
                // A catalog agent that cannot be read is not a reason to drop the
                // notes: fall through to the runtime+model pair.
                crate::log::warn(format!(
                    "meetings: the notes conversation could not open as agent {agent_id} ({error}); using the default model pair"
                ));
                let (runtime_id, model_id) = default_model(app);
                session
                    .open_for_task(runtime_id, model_id, cwd.clone(), heading.clone())
                    .map_err(Error::Storage)?
            }
        },
        None => {
            let (runtime_id, model_id) = default_model(app);
            session
                .open_for_task(runtime_id, model_id, cwd.clone(), heading)
                .map_err(Error::Storage)?
        }
    };

    let context = vec![anvil_session::model::ContextRef {
        kind: anvil_session::model::ContextKind::File,
        path: handoff.path.clone(),
        label: Some(format!("{}.md", handoff.title)),
    }];
    session
        .send(&opened.id, &prompt, context, None, None)
        .map_err(Error::Storage)?;

    // The meeting page shows the artefacts the agent wrote; tell it to look.
    let _ = app.emit_to("main", "anvil://meeting-notes-ready", serde_json::json!({
        "meetingId": meeting_id,
    }));
    Ok(())
}

/// The saved agent that should write the notes.
///
/// Preferred over a runtime+model pair: the default agent may carry an empty
/// model (a runtime that chooses its own), and passing that pair through made
/// every notes turn fail with `no session adapter for runtime ""`.
fn default_agent(app: &AppHandle) -> Option<String> {
    let catalog = app.try_state::<crate::catalog::CatalogState>()?;
    let snapshot = catalog.snapshot_now().ok()?;
    snapshot
        .agents
        .iter()
        .find(|agent| agent.is_default && agent.enabled)
        .or_else(|| snapshot.agents.first())
        .map(|agent| agent.id.clone())
}

/// The runtime and model a background turn should use.
///
/// The catalog's default agent carries the user's own choice; falling back to the
/// first available pair keeps the promise even before anyone opened settings.
fn default_model(app: &AppHandle) -> (String, String) {
    let Some(catalog) = app.try_state::<crate::catalog::CatalogState>() else {
        return (String::new(), String::new());
    };
    let Ok(snapshot) = catalog.snapshot_now() else {
        return (String::new(), String::new());
    };
    if let Some(agent) = snapshot
        .agents
        .iter()
        .find(|agent| agent.is_default && !agent.model_id.is_empty())
    {
        return (agent.runtime_id.clone(), agent.model_id.clone());
    }
    if let Some(model) = snapshot.models.first() {
        return (model.runtime_id.clone(), model.model_id.clone());
    }
    (String::new(), String::new())
}

