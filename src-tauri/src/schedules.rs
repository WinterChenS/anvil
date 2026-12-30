//! Schedules: commands, the tick, and the bridge route an agent uses.
//!
//! The tab is only half of this feature. A schedule that can only be created by
//! filling a form is a setting; the point of a scheduled task is that the agent
//! can be *told* to make one ("每天 9 点帮我把站会纪要汇总一下"), so the loopback
//! bridge exposes the same create path to the runtime's shell, and every session
//! is told that command exists.
//!
//! The tick is one thread per app. It reads due rows, claims each scheduled
//! instant exactly once (the occurrence key is unique), opens a real session for
//! the schedule's agent, sends the prompt, and records the outcome — including
//! the session and run ids, so a fire is traceable back to its conversation.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anvil_session::schedule::{
    self, OccurrenceOutcome, ScheduleCalendar, ScheduleDraft, ScheduleTarget, ScheduleView,
};
use serde::Serialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::catalog::CatalogState;
use crate::channels::peers;
use crate::channels::push::{resolve_channel, resolve_peer};
use crate::session::SessionState;

/// Emitted after a fire so an open page can re-read the ledger.
pub const CHANGED_EVENT: &str = "anvil://schedules-changed";

/// How often the tick looks for work. Fifteen seconds keeps a 09:00 schedule
/// within one glance of 09:00 without a timer per row.
const TICK: Duration = Duration::from_secs(15);

pub(crate) fn overview_for_state(
    state: &SessionState,
    utc_offset_minutes: Option<i64>,
) -> Result<ScheduleView, String> {
    let offset = utc_offset_minutes.unwrap_or(0).clamp(-840, 840);
    state.with_reader(|store| {
        schedule::view(store.raw(), offset).map_err(|error| error.to_wire().to_string())
    })
}

#[tauri::command]
pub async fn schedule_overview(
    state: State<'_, SessionState>,
    utc_offset_minutes: Option<i64>,
) -> Result<ScheduleView, String> {
    overview_for_state(&state, utc_offset_minutes)
}

pub(crate) fn calendar_for_state(
    state: &SessionState,
    month: &str,
    day: Option<&str>,
    utc_offset_minutes: Option<i64>,
) -> Result<ScheduleCalendar, String> {
    let offset = utc_offset_minutes.unwrap_or(0).clamp(-840, 840);
    state.with_reader(|store| {
        schedule::calendar(store.raw(), month, day, offset)
            .map_err(|error| error.to_wire().to_string())
    })
}

#[tauri::command]
pub async fn schedule_calendar(
    state: State<'_, SessionState>,
    month: String,
    day: Option<String>,
    utc_offset_minutes: Option<i64>,
) -> Result<ScheduleCalendar, String> {
    calendar_for_state(&state, &month, day.as_deref(), utc_offset_minutes)
}

pub(crate) fn save_for_state(
    state: &SessionState,
    catalog: &CatalogState,
    mut draft: ScheduleDraft,
) -> Result<anvil_session::schedule::ScheduleRecord, String> {
    let existing = load_existing(state, draft.id.as_deref())?;
    validate_draft_targets(catalog, &mut draft, existing.as_ref())?;
    let target = resolve_target(state, &draft.agent_id)?;
    state.with_reader(|store| {
        schedule::save(store.raw(), &draft, &target).map_err(|error| error.to_wire().to_string())
    })
}

#[tauri::command]
pub async fn schedule_save(
    app: AppHandle,
    state: State<'_, SessionState>,
    draft: ScheduleDraft,
) -> Result<anvil_session::schedule::ScheduleRecord, String> {
    let catalog = app
        .try_state::<CatalogState>()
        .ok_or_else(|| "catalog is not ready".to_string())?;
    save_for_state(&state, &catalog, draft)
}

#[tauri::command]
pub async fn schedule_delete(state: State<'_, SessionState>, id: String) -> Result<(), String> {
    state.with_reader(|store| {
        schedule::remove(store.raw(), &id).map_err(|error| error.to_wire().to_string())
    })
}

#[tauri::command]
pub async fn schedule_toggle(
    state: State<'_, SessionState>,
    id: String,
    enabled: bool,
) -> Result<anvil_session::schedule::ScheduleRecord, String> {
    state.with_reader(|store| {
        schedule::set_enabled(store.raw(), &id, enabled)
            .map_err(|error| error.to_wire().to_string())
    })
}

/// What one manual fire produced.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunNowReport {
    pub session_id: String,
    pub run_id: String,
    pub status: String,
    pub error: Option<String>,
}

/// Fire one schedule now, ignoring its clock.
///
/// This is the button a user presses to check a prompt before trusting it at
/// 09:00; it records an occurrence like any other fire, so the detail panel and
/// the success rate stay truthful.
pub(crate) fn run_now_for_app(app: &AppHandle, id: &str) -> Result<RunNowReport, String> {
    let state = app.state::<SessionState>();
    let record = state
        .with_reader(|store| {
            schedule::list(store.raw())
                .map_err(|error| error.to_wire().to_string())
                .map(|rows| rows.into_iter().find(|row| row.id == id))
        })?
        .ok_or_else(|| format!("schedule {id} does not exist"))?;
    let scheduled_at = anvil_session::clock::now_rfc3339();
    let claimed = state.with_reader(|store| {
        schedule::claim(store.raw(), &record, &scheduled_at)
            .map_err(|error| error.to_wire().to_string())
    })?;
    if !claimed {
        return Err("this schedule is already running".to_string());
    }
    let outcome = run_one(app, &state, &record);
    let report = RunNowReport {
        session_id: outcome.session_id.clone(),
        run_id: outcome.run_id.clone(),
        status: outcome.state.clone(),
        error: (!outcome.reason.is_empty()).then(|| outcome.reason.clone()),
    };
    let _ = state.with_reader(|store| {
        schedule::finish(store.raw(), &record.id, &scheduled_at, &outcome)
            .map_err(|error| error.to_wire().to_string())
    });
    let _ = app.emit(CHANGED_EVENT, json!({ "scheduleId": record.id }));
    Ok(report)
}

#[tauri::command]
pub async fn schedule_run_now(app: AppHandle, id: String) -> Result<RunNowReport, String> {
    tauri::async_runtime::spawn_blocking(move || run_now_for_app(&app, &id))
        .await
        .map_err(|error| format!("schedule: the run task ended unexpectedly: {error}"))?
}

/// Start the tick. Called once from the app's setup on a dedicated thread, so a
/// long turn in the scheduler cannot block a window command.
pub fn spawn(app: AppHandle) {
    let app = Arc::new(app);
    let _ = std::thread::Builder::new()
        .name("anvil-scheduler".into())
        .spawn(move || {
            // A run left `running` by the previous process has no outcome.
            if let Some(state) = app.try_state::<SessionState>() {
                let _ = state.with_reader(|store| {
                    schedule::reset_interrupted(store.raw())
                        .map_err(|error| error.to_wire().to_string())
                });
            }
            loop {
                std::thread::sleep(TICK);
                tick(&app);
            }
        });
}

fn tick(app: &AppHandle) {
    let Some(state) = app.try_state::<SessionState>() else {
        return;
    };
    let now = anvil_session::clock::now_rfc3339();
    let due = match state.with_reader(|store| {
        schedule::due(store.raw(), &now).map_err(|error| error.to_wire().to_string())
    }) {
        Ok(rows) => rows,
        Err(error) => {
            eprintln!("anvil: scheduler: {error}");
            return;
        }
    };
    for record in due {
        let scheduled_at = record.next_run_at.clone();
        let claimed = state
            .with_reader(|store| {
                schedule::claim(store.raw(), &record, &scheduled_at)
                    .map_err(|error| error.to_wire().to_string())
            })
            .unwrap_or(false);
        if !claimed {
            continue;
        }
        // One thread per fire: a turn can take minutes, and the next schedule
        // must not wait behind it for its claim.
        let app = app.clone();
        let _ = std::thread::Builder::new()
            .name(format!("anvil-schedule-{}", record.id))
            .spawn(move || {
                let state = app.state::<SessionState>();
                let outcome = run_one(&app, &state, &record);
                let failed = outcome.state != "success";
                if let Err(error) = state.with_reader(|store| {
                    schedule::finish(store.raw(), &record.id, &scheduled_at, &outcome)
                        .map_err(|error| error.to_wire().to_string())
                }) {
                    eprintln!("anvil: scheduler: record {}: {error}", record.id);
                }
                if failed {
                    eprintln!(
                        "anvil: scheduler: {} ended {}: {}",
                        record.name, outcome.state, outcome.reason
                    );
                }
                let _ = app.emit(CHANGED_EVENT, json!({ "scheduleId": record.id }));
            });
    }
}

/// Open the schedule's agent and send its prompt, mapping the run's ending onto
/// the occurrence states the page knows.
fn run_one(
    app: &AppHandle,
    state: &SessionState,
    record: &schedule::ScheduleRecord,
) -> OccurrenceOutcome {
    // ANVI-ARCH-05: Anvi workspace schedules fire into the persistent workspace
    // event log and wake the main Anvi model; the host never opens a regular
    // session or composes a reply for them. Every other target keeps the
    // existing session path unchanged.
    if crate::superbot::schedule_service::is_anvi_target(record) {
        return run_anvi_schedule(app, state, record);
    }
    let started = Instant::now();
    let finish =
        |state: &str, reason: String, session_id: String, run_id: String| OccurrenceOutcome {
            state: state.to_string(),
            reason,
            session_id,
            run_id,
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        };
    let mut deliver = |channel: &str, peer: &str, text: &str| {
        crate::channels::push::push_text(app, channel, peer, text, &[])
    };
    let session = match state.open_scheduled(&record.agent_id, &record.id, &record.name) {
        Ok(session) => session,
        Err(error) => {
            let mut state_name = "failed".to_string();
            let mut reason = error;
            deliver_outcomes(&mut state_name, &mut reason, record, None, &mut deliver);
            return finish(&state_name, reason, String::new(), String::new());
        }
    };
    match state.send(
        &session.id,
        &record.prompt,
        Vec::new(),
        Some(record.permission.clone()),
        None,
    ) {
        Ok(report) => {
            let run_status = report.status.as_str();
            let (mut state_name, mut reason): (String, String) = match run_status {
                "completed" => ("success".to_string(), String::new()),
                "aborted" => ("skipped".to_string(), "the run was aborted".to_string()),
                _ => (
                    "failed".to_string(),
                    report
                        .error
                        .clone()
                        .unwrap_or_else(|| run_status.to_string()),
                ),
            };
            deliver_outcomes(
                &mut state_name,
                &mut reason,
                record,
                Some(&report),
                &mut deliver,
            );
            finish(
                &state_name,
                reason,
                session.id.clone(),
                report.run_id.clone(),
            )
        }
        Err(error) => {
            let mut state_name = "failed".to_string();
            let mut reason = error;
            deliver_outcomes(&mut state_name, &mut reason, record, None, &mut deliver);
            finish(&state_name, reason, session.id.clone(), String::new())
        }
    }
}

/// Fire one Anvi workspace schedule: append the bounded `schedule_triggered`
/// workspace event and wake the main worker (model reply only). A one-shot
/// `anvi-once` row is disabled after its single successful fire; occurrences
/// still go through the existing claim/finish ledger.
fn run_anvi_schedule(
    app: &AppHandle,
    state: &SessionState,
    record: &schedule::ScheduleRecord,
) -> OccurrenceOutcome {
    let started = Instant::now();
    let finish = |state_name: &str, reason: String, run_id: String| OccurrenceOutcome {
        state: state_name.to_string(),
        reason,
        session_id: String::new(),
        run_id,
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    };
    let Some(superbot_state) = app.try_state::<crate::superbot::host::SuperbotState>() else {
        return finish(
            "failed",
            "Anvi 工作区尚未就绪，无法写入事件或唤醒主 Agent".to_string(),
            String::new(),
        );
    };
    let superbot = superbot_state.coordinator();
    match superbot.trigger_schedule(
        &record.id,
        &record.name,
        &record.prompt,
        anvil_session::clock::unix_millis(),
    ) {
        Ok(result) => {
            if crate::superbot::schedule_service::is_anvi_once(record) {
                if let Err(error) = state.with_reader(|store| {
                    schedule::set_enabled(store.raw(), &record.id, false)
                        .map_err(|error| error.to_wire().to_string())
                        .map(|_| ())
                }) {
                    eprintln!("anvil: scheduler: {}: 一次性触发禁用失败：{error}", record.id);
                }
            }
            finish(
                "success",
                format!("已写入 Anvi 工作区事件（序号 {}）并唤醒主 Agent", result.event_seq),
                format!("anvi-event-{}", result.event_seq),
            )
        }
        Err(error) => {
            let reason = crate::superbot::actions::redact_output(
                &crate::superbot::store::clean_text(&error, 300),
                300,
            );
            finish("failed", reason, String::new())
        }
    }
}

/// The text a successful fire delivers: the final assistant reply, falling
/// back to a short completion notice when the turn produced no text.
fn delivery_text(report: Option<&crate::session::SendReport>, record_name: &str) -> String {
    report
        .and_then(|report| report.message.as_ref())
        .map(|message| message.text.trim().to_string())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| format!("定时任务「{}」已运行完成", record_name.trim()))
}

/// The short notice sent when a turn fails or is skipped.
fn notice_for_outcome(
    state_name: &str,
    reason: &str,
    report: Option<&crate::session::SendReport>,
    record_name: &str,
) -> Option<String> {
    let name = record_name.trim();
    let detail = reason.trim();
    match state_name {
        "success" => Some(delivery_text(report, record_name)),
        "failed" => Some(if detail.is_empty() {
            format!("定时任务「{name}」运行失败")
        } else {
            format!("定时任务「{name}」运行失败：{detail}")
        }),
        "skipped" => Some(if detail.is_empty() {
            format!("定时任务「{name}」已跳过")
        } else {
            format!("定时任务「{name}」已跳过：{detail}")
        }),
        _ => None,
    }
}

fn append_warning(reason: &mut String, warning: &str) {
    let base = reason.trim();
    if base.is_empty() {
        *reason = warning.to_string();
    } else {
        *reason = format!("{base}；{warning}");
    }
}

/// Deliver a fire's text to its output IM target and/or its independent notify
/// target.
///
/// A successful `output_target=im` still pushes only on success. An independent
/// notify target fires on success, failure and skip. A push failure never
/// changes the occurrence's state; it is appended to `reason` and logged.
/// When both targets point at the same channel and peer on success, one push
/// serves both and avoids a duplicate message.
fn deliver_outcomes<F>(
    state_name: &mut String,
    reason: &mut String,
    record: &schedule::ScheduleRecord,
    report: Option<&crate::session::SendReport>,
    deliver: &mut F,
) where
    F: FnMut(&str, &str, &str) -> Result<usize, String>,
{
    let output_im = record.output_target.trim().eq_ignore_ascii_case("im");
    let notify_channel = record.notify_channel_id.trim();
    let notify_peer = record.notify_channel_peer_key.trim();
    let notify_configured = !notify_channel.is_empty() && !notify_peer.is_empty();
    let same_target = output_im
        && record.channel_id.trim() == notify_channel
        && record.channel_peer_key.trim() == notify_peer;

    if output_im && state_name == "success" {
        let text = delivery_text(report, &record.name);
        if let Err(error) = deliver(
            record.channel_id.trim(),
            record.channel_peer_key.trim(),
            &text,
        ) {
            eprintln!(
                "anvil: scheduler: {}: 定时任务结果推送失败：{error}",
                record.name
            );
            append_warning(reason, &format!("定时任务结果推送失败：{error}"));
        }
    }

    if !notify_configured {
        return;
    }
    if same_target && state_name == "success" {
        return;
    }
    let Some(text) = notice_for_outcome(state_name, reason, report, &record.name) else {
        return;
    };
    if let Err(error) = deliver(notify_channel, notify_peer, &text) {
        eprintln!("anvil: scheduler: {}: 通知发送失败：{error}", record.name);
        append_warning(reason, &format!("通知发送失败：{error}"));
    }
}

/// The persona a saved agent runs as; a schedule must point at something real.
fn resolve_target(state: &SessionState, agent_id: &str) -> Result<ScheduleTarget, String> {
    let (name, runtime_id, model) = state.agent_target(agent_id)?;
    Ok(ScheduleTarget {
        agent_id: agent_id.to_string(),
        agent_name: name,
        runtime_id,
        model,
    })
}

// ---- the bridge route -----------------------------------------------------

/// Body of `POST /schedule`.
///
/// Everything is optional except `name`, `cron` and `prompt`, because the caller
/// is a model writing JSON from a sentence: a missing agent falls back to the
/// machine's default, and a missing offset falls back to the caller's own clock
/// (the CLI always sends it).
pub fn create_from_bridge(app: &AppHandle, body: Value) -> Value {
    let Some(state) = app.try_state::<SessionState>() else {
        return json!({ "ok": false, "error": "the session service is not ready" });
    };
    let Some(catalog) = app.try_state::<CatalogState>() else {
        return json!({ "ok": false, "error": "catalog is not ready" });
    };
    match create_with_state(&state, &catalog, body) {
        Ok(record) => {
            let _ = app.emit(CHANGED_EVENT, json!({ "scheduleId": record.id }));
            json!({ "ok": true, "schedule": record })
        }
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

/// Body of `POST /schedule/update`: partial update by id.
pub fn update_from_bridge(app: &AppHandle, body: Value) -> Value {
    let Some(state) = app.try_state::<SessionState>() else {
        return json!({ "ok": false, "error": "the session service is not ready" });
    };
    let Some(catalog) = app.try_state::<CatalogState>() else {
        return json!({ "ok": false, "error": "catalog is not ready" });
    };
    match update_with_state(&state, &catalog, body) {
        Ok(record) => {
            let _ = app.emit(CHANGED_EVENT, json!({ "scheduleId": record.id }));
            json!({ "ok": true, "schedule": record })
        }
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

/// Create one schedule from a bridge body. Split from the Tauri command so the
/// parsing, validation and persistence path can be tested without an AppHandle.
fn create_with_state(
    state: &SessionState,
    catalog: &CatalogState,
    body: Value,
) -> Result<schedule::ScheduleRecord, String> {
    let agent_id = resolve_agent(
        state,
        &text_field(&body, "agentId").unwrap_or_default(),
        &text_field(&body, "agent").unwrap_or_default(),
    )?;
    let output_target = output_from_body(&body).unwrap_or_default();
    let channel_pair = target_pair_from_body(
        &body,
        "channelId",
        "channelPeerKey",
        "channel",
        "recipient",
    );
    let (channel_id, channel_peer_key) = if output_target.eq_ignore_ascii_case("im") {
        match channel_pair {
            None => {
                return Err(
                    "outputTarget=im requires channelId and channelPeerKey".to_string(),
                );
            }
            Some(pair) => {
                require_pair_keys(&pair)?;
                if pair.channel.is_empty() && pair.peer.is_empty() {
                    return Err(format!(
                        "outputTarget=im requires {} and {}",
                        pair.channel_param, pair.peer_param
                    ));
                }
                resolve_pair(catalog, &pair)?
            }
        }
    } else {
        if let Some(pair) = channel_pair {
            if !pair.channel.is_empty() || !pair.peer.is_empty() {
                return Err(format!(
                    "{} and {} must be empty unless outputTarget=im",
                    pair.channel_param, pair.peer_param
                ));
            }
        }
        (String::new(), String::new())
    };
    let notify_pair = target_pair_from_body(
        &body,
        "notifyChannelId",
        "notifyChannelPeerKey",
        "notifyChannel",
        "notifyRecipient",
    );
    let (notify_channel_id, notify_channel_peer_key) = match notify_pair {
        None => (String::new(), String::new()),
        Some(pair) => {
            require_pair_keys(&pair)?;
            if pair.channel.is_empty() && pair.peer.is_empty() {
                (String::new(), String::new())
            } else {
                resolve_pair(catalog, &pair)?
            }
        }
    };
    let draft = bridge_draft(
        &body,
        agent_id,
        output_target,
        channel_id,
        channel_peer_key,
        notify_channel_id,
        notify_channel_peer_key,
    );
    let target = resolve_target(state, &draft.agent_id)?;
    state.with_reader(|store| {
        schedule::save(store.raw(), &draft, &target).map_err(|error| error.to_wire().to_string())
    })
}

/// Update one schedule from a bridge body. Only fields present in the body are
/// changed; unmodified notify/channel fields are preserved without revalidating
/// them, so a temporarily stopped channel does not block unrelated edits.
fn update_with_state(
    state: &SessionState,
    catalog: &CatalogState,
    body: Value,
) -> Result<schedule::ScheduleRecord, String> {
    let id = text_field(&body, "id").unwrap_or_default();
    if id.is_empty() {
        return Err("id is required".to_string());
    }
    let existing = load_existing(state, Some(&id))?
        .ok_or_else(|| format!("schedule {id} does not exist"))?;
    let mut draft = draft_from_record(&existing);

    if let Some(value) = text_field(&body, "name") {
        draft.name = value;
    }
    if let Some(value) = text_field(&body, "cron") {
        draft.cron = value;
    }
    if let Some(value) = text_field(&body, "timeZone") {
        draft.time_zone = value;
    }
    if let Some(value) = body.get("utcOffsetMinutes").and_then(Value::as_i64) {
        draft.utc_offset_minutes = value.clamp(-840, 840);
    }
    if let Some(value) = text_field(&body, "prompt") {
        draft.prompt = value;
    }
    if let Some(value) = text_field(&body, "permission") {
        draft.permission = value;
    }
    if let Some(value) = body.get("enabled").and_then(Value::as_bool) {
        draft.enabled = value;
    }
    let agent_id = text_field(&body, "agentId").unwrap_or_default();
    let agent_name = text_field(&body, "agent").unwrap_or_default();
    if !agent_id.is_empty() || !agent_name.is_empty() {
        draft.agent_id = resolve_agent(state, &agent_id, &agent_name)?;
    }

    let output_field = output_from_body(&body);
    if let Some(value) = output_field.clone() {
        draft.output_target = value;
    }
    let output_is_im = draft.output_target.trim().eq_ignore_ascii_case("im");
    let output_was_im = existing.output_target.trim().eq_ignore_ascii_case("im");
    let channel_pair = target_pair_from_body(
        &body,
        "channelId",
        "channelPeerKey",
        "channel",
        "recipient",
    );
    if output_is_im {
        if let Some(pair) = channel_pair {
            require_pair_keys(&pair)?;
            if pair.channel.is_empty() && pair.peer.is_empty() {
                return Err(format!(
                    "outputTarget=im requires {} and {}",
                    pair.channel_param, pair.peer_param
                ));
            }
            let (channel, peer) = resolve_pair(catalog, &pair)?;
            draft.channel_id = channel;
            draft.channel_peer_key = peer;
        } else if !output_was_im {
            if draft.channel_id.trim().is_empty() || draft.channel_peer_key.trim().is_empty() {
                return Err("outputTarget=im requires channelId and channelPeerKey".to_string());
            }
            let (channel, peer) = resolve_channel_peer(
                catalog,
                draft.channel_id.trim(),
                draft.channel_peer_key.trim(),
                "channelId",
                "channelPeerKey",
            )?;
            draft.channel_id = channel;
            draft.channel_peer_key = peer;
        }
    } else if let Some(pair) = channel_pair {
        if !pair.channel.is_empty() || !pair.peer.is_empty() {
            return Err(format!(
                "{} and {} must be empty unless outputTarget=im",
                pair.channel_param, pair.peer_param
            ));
        }
        draft.channel_id.clear();
        draft.channel_peer_key.clear();
    }

    let notify_pair = target_pair_from_body(
        &body,
        "notifyChannelId",
        "notifyChannelPeerKey",
        "notifyChannel",
        "notifyRecipient",
    );
    if let Some(pair) = notify_pair {
        require_pair_keys(&pair)?;
        if pair.channel.is_empty() && pair.peer.is_empty() {
            draft.notify_channel_id.clear();
            draft.notify_channel_peer_key.clear();
        } else {
            let (channel, peer) = resolve_pair(catalog, &pair)?;
            draft.notify_channel_id = channel;
            draft.notify_channel_peer_key = peer;
        }
    }

    let target = resolve_target(state, &draft.agent_id)?;
    state.with_reader(|store| {
        schedule::save(store.raw(), &draft, &target).map_err(|error| error.to_wire().to_string())
    })
}

/// Validate a full draft coming from the UI. Unchanged existing notify/channel
/// pairs are kept as-is so a stopped channel does not block editing other
/// fields; newly supplied or changed targets go through the shared resolver.
fn validate_draft_targets(
    catalog: &CatalogState,
    draft: &mut ScheduleDraft,
    existing: Option<&schedule::ScheduleRecord>,
) -> Result<(), String> {
    let output_is_im = draft.output_target.trim().eq_ignore_ascii_case("im");
    if output_is_im {
        let channel = draft.channel_id.trim().to_string();
        let peer = draft.channel_peer_key.trim().to_string();
        if channel.is_empty() && peer.is_empty() {
            return Err("outputTarget=im requires channelId and channelPeerKey".to_string());
        }
        if channel.is_empty() {
            return Err("channelId is required".to_string());
        }
        if peer.is_empty() {
            return Err("channelPeerKey is required".to_string());
        }
        let unchanged = existing.is_some_and(|row| {
            row.output_target.trim().eq_ignore_ascii_case("im")
                && row.channel_id.trim() == channel
                && row.channel_peer_key.trim() == peer
        });
        if unchanged {
            draft.channel_id = channel;
            draft.channel_peer_key = peer;
        } else {
            let (resolved_channel, resolved_peer) =
                resolve_channel_peer(catalog, &channel, &peer, "channelId", "channelPeerKey")?;
            draft.channel_id = resolved_channel;
            draft.channel_peer_key = resolved_peer;
        }
    } else if !draft.channel_id.trim().is_empty() || !draft.channel_peer_key.trim().is_empty() {
        return Err("channelId and channelPeerKey must be empty unless outputTarget=im".to_string());
    } else {
        draft.channel_id.clear();
        draft.channel_peer_key.clear();
    }

    let notify_channel = draft.notify_channel_id.trim().to_string();
    let notify_peer = draft.notify_channel_peer_key.trim().to_string();
    if notify_channel.is_empty() && notify_peer.is_empty() {
        draft.notify_channel_id.clear();
        draft.notify_channel_peer_key.clear();
    } else if notify_channel.is_empty() {
        return Err("notifyChannelId is required".to_string());
    } else if notify_peer.is_empty() {
        return Err("notifyChannelPeerKey is required".to_string());
    } else {
        let unchanged = existing.is_some_and(|row| {
            row.notify_channel_id.trim() == notify_channel
                && row.notify_channel_peer_key.trim() == notify_peer
        });
        if unchanged {
            draft.notify_channel_id = notify_channel;
            draft.notify_channel_peer_key = notify_peer;
        } else {
            let (resolved_channel, resolved_peer) = resolve_channel_peer(
                catalog,
                &notify_channel,
                &notify_peer,
                "notifyChannelId",
                "notifyChannelPeerKey",
            )?;
            draft.notify_channel_id = resolved_channel;
            draft.notify_channel_peer_key = resolved_peer;
        }
    }
    Ok(())
}

fn load_existing(
    state: &SessionState,
    id: Option<&str>,
) -> Result<Option<schedule::ScheduleRecord>, String> {
    let Some(id) = id.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    state.with_reader(|store| {
        schedule::list(store.raw())
            .map_err(|error| error.to_wire().to_string())
            .map(|rows| rows.into_iter().find(|row| row.id == id))
    })
}

fn draft_from_record(record: &schedule::ScheduleRecord) -> ScheduleDraft {
    ScheduleDraft {
        id: Some(record.id.clone()),
        name: record.name.clone(),
        cron: record.cron.clone(),
        time_zone: record.time_zone.clone(),
        utc_offset_minutes: record.utc_offset_minutes,
        agent_id: record.agent_id.clone(),
        prompt: record.prompt.clone(),
        permission: record.permission.clone(),
        output_target: record.output_target.clone(),
        channel_id: record.channel_id.clone(),
        channel_peer_key: record.channel_peer_key.clone(),
        notify_channel_id: record.notify_channel_id.clone(),
        notify_channel_peer_key: record.notify_channel_peer_key.clone(),
        enabled: record.enabled,
    }
}

/// A trimmed string field from a bridge body, or `None` when the key is absent.
fn text_field(body: &Value, key: &str) -> Option<String> {
    body.get(key)
        .map(|value| value.as_str().unwrap_or_default().trim().to_string())
}

/// `outputTarget` wins when present; `output` remains the compatible alias.
fn output_from_body(body: &Value) -> Option<String> {
    if let Some(value) = text_field(body, "outputTarget") {
        Some(value)
    } else {
        text_field(body, "output")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TargetPair {
    channel: String,
    peer: String,
    channel_present: bool,
    peer_present: bool,
    channel_param: &'static str,
    peer_param: &'static str,
}

/// Extract a channel/peer pair from direct fields when any direct key is
/// present, otherwise from the compatible selector aliases.
fn target_pair_from_body(
    body: &Value,
    direct_channel: &'static str,
    direct_peer: &'static str,
    selector_channel: &'static str,
    selector_peer: &'static str,
) -> Option<TargetPair> {
    let direct_present = body.get(direct_channel).is_some() || body.get(direct_peer).is_some();
    if direct_present {
        return Some(TargetPair {
            channel: text_field(body, direct_channel).unwrap_or_default(),
            peer: text_field(body, direct_peer).unwrap_or_default(),
            channel_present: body.get(direct_channel).is_some(),
            peer_present: body.get(direct_peer).is_some(),
            channel_param: direct_channel,
            peer_param: direct_peer,
        });
    }
    let selector_present =
        body.get(selector_channel).is_some() || body.get(selector_peer).is_some();
    if selector_present {
        return Some(TargetPair {
            channel: text_field(body, selector_channel).unwrap_or_default(),
            peer: text_field(body, selector_peer).unwrap_or_default(),
            channel_present: body.get(selector_channel).is_some(),
            peer_present: body.get(selector_peer).is_some(),
            channel_param: selector_channel,
            peer_param: selector_peer,
        });
    }
    None
}

fn require_pair_keys(pair: &TargetPair) -> Result<(), String> {
    if !pair.channel_present {
        return Err(format!("{} is required", pair.channel_param));
    }
    if !pair.peer_present {
        return Err(format!("{} is required", pair.peer_param));
    }
    Ok(())
}

fn resolve_pair(
    catalog: &CatalogState,
    pair: &TargetPair,
) -> Result<(String, String), String> {
    require_pair_keys(pair)?;
    if pair.channel.is_empty() {
        return Err(format!("{} is required", pair.channel_param));
    }
    if pair.peer.is_empty() {
        return Err(format!("{} is required", pair.peer_param));
    }
    resolve_channel_peer(
        catalog,
        &pair.channel,
        &pair.peer,
        pair.channel_param,
        pair.peer_param,
    )
}

/// Resolve a channel/peer pair through the same rules as `channel/send`.
fn resolve_channel_peer(
    catalog: &CatalogState,
    channel_selector: &str,
    peer_selector: &str,
    channel_param: &str,
    peer_param: &str,
) -> Result<(String, String), String> {
    let channels = catalog.with_service(|service| {
        service.store().channels().map_err(|error| error.to_wire())
    })?;
    let channel = resolve_channel(&channels, channel_selector)
        .map_err(|error| format!("{channel_param}: {error}"))?;
    let peers = catalog.with_service(|service| {
        let store = service.store();
        peers::sync_allowlisted_peers(store, &channel)?;
        store
            .channel_peers(&channel.id)
            .map_err(|error| error.to_wire())
    })?;
    let peer = resolve_peer(&peers, peer_selector)
        .map_err(|error| format!("{peer_param}: {error}"))?;
    Ok((channel.id, peer.peer_key))
}

/// Build the draft of `POST /schedule` from the parsed body and any IM target
/// the caller resolved.
fn bridge_draft(
    body: &Value,
    agent_id: String,
    output_target: String,
    channel_id: String,
    channel_peer_key: String,
    notify_channel_id: String,
    notify_channel_peer_key: String,
) -> ScheduleDraft {
    ScheduleDraft {
        id: None,
        name: text_field(body, "name").unwrap_or_default(),
        cron: text_field(body, "cron").unwrap_or_default(),
        time_zone: text_field(body, "timeZone").unwrap_or_default(),
        utc_offset_minutes: body
            .get("utcOffsetMinutes")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .clamp(-840, 840),
        agent_id,
        prompt: text_field(body, "prompt").unwrap_or_default(),
        permission: {
            let value = text_field(body, "permission").unwrap_or_default();
            if value.is_empty() {
                "medium".to_string()
            } else {
                value
            }
        },
        output_target,
        channel_id,
        channel_peer_key,
        notify_channel_id,
        notify_channel_peer_key,
        enabled: body.get("enabled").and_then(Value::as_bool).unwrap_or(true),
    }
}

/// Body of `GET /schedule`: the rows, so an agent can check before adding one.
pub fn list_from_bridge(app: &AppHandle) -> Value {
    let Some(state) = app.try_state::<SessionState>() else {
        return json!({ "ok": false, "error": "the session service is not ready" });
    };
    match state.with_reader(|store| {
        schedule::list(store.raw()).map_err(|error| error.to_wire().to_string())
    }) {
        Ok(rows) => json!({ "ok": true, "schedules": rows }),
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

/// Body of `POST /schedule/toggle` and `/schedule/remove`.
pub fn mutate_from_bridge(app: &AppHandle, action: &str, body: Value) -> Value {
    let Some(state) = app.try_state::<SessionState>() else {
        return json!({ "ok": false, "error": "the session service is not ready" });
    };
    let id = body
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if id.trim().is_empty() {
        return json!({ "ok": false, "error": "id is required" });
    }
    let result = state.with_reader(|store| {
        match action {
            "toggle" => {
                let enabled = body.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                schedule::set_enabled(store.raw(), &id, enabled)
                    .map(|record| json!({ "ok": true, "schedule": record }))
            }
            _ => schedule::remove(store.raw(), &id).map(|()| json!({ "ok": true })),
        }
        .map_err(|error| error.to_wire().to_string())
    });
    match result {
        Ok(value) => {
            let _ = app.emit(CHANGED_EVENT, json!({ "scheduleId": id }));
            value
        }
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

/// Resolve the caller's agent: explicit id, then name, then the default.
fn resolve_agent(state: &SessionState, agent_id: &str, name: &str) -> Result<String, String> {
    let path = state.catalog_database();
    if !path.exists() {
        return Err("the catalog is empty: no agent to run this schedule".to_string());
    }
    let store = anvil_catalog::Store::open(path).map_err(|error| format!("catalog: {error}"))?;
    let agents = store
        .agents()
        .map_err(|error| format!("catalog: {error}"))?;
    if !agent_id.trim().is_empty() {
        if agents.iter().any(|agent| agent.id == agent_id) {
            return Ok(agent_id.to_string());
        }
        return Err(format!("agent {agent_id} is not in the catalog"));
    }
    if !name.trim().is_empty() {
        if let Some(agent) = agents
            .iter()
            .find(|agent| agent.name.eq_ignore_ascii_case(name.trim()))
        {
            return Ok(agent.id.clone());
        }
    }
    agents
        .iter()
        .find(|agent| agent.is_default && agent.enabled)
        .or_else(|| agents.iter().find(|agent| agent.enabled))
        .map(|agent| agent.id.clone())
        .ok_or_else(|| "no enabled agent to run this schedule".to_string())
}

#[cfg(test)]
mod tests {
    use anvil_session::model::{Message, Role};

    use super::*;

    fn record(output_target: &str) -> schedule::ScheduleRecord {
        schedule::ScheduleRecord {
            id: "sch-1".into(),
            name: "每日站会纪要".into(),
            cron: "0 9 * * *".into(),
            time_zone: "Asia/Shanghai".into(),
            utc_offset_minutes: 480,
            agent_id: "agent-1".into(),
            agent_name: "文档助手".into(),
            runtime_id: "pi".into(),
            model: "claude-haiku-4.5".into(),
            prompt: "汇总今天的会议记录".into(),
            permission: "medium".into(),
            output_target: output_target.into(),
            channel_id: "ch_1".into(),
            channel_peer_key: "staff-1".into(),
            notify_channel_id: String::new(),
            notify_channel_peer_key: String::new(),
            enabled: true,
            last_run_at: String::new(),
            last_status: String::new(),
            last_duration_ms: 0,
            next_run_at: String::new(),
            consecutive_failures: 0,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
        }
    }

    fn with_notify(
        mut row: schedule::ScheduleRecord,
        channel: &str,
        peer: &str,
    ) -> schedule::ScheduleRecord {
        row.notify_channel_id = channel.into();
        row.notify_channel_peer_key = peer.into();
        row
    }

    fn report(status: &str, text: Option<&str>) -> crate::session::SendReport {
        crate::session::SendReport {
            run_id: "run-1".into(),
            status: status.into(),
            error: Some("boom".into()),
            message: text.map(|text| Message {
                id: "msg-1".into(),
                session_id: "sess-1".into(),
                run_id: Some("run-1".into()),
                role: Role::Assistant,
                text: text.into(),
                seq: 1,
                created_at: "2026-01-01T00:00:00Z".into(),
                meta: None,
            }),
            event_count: 1,
        }
    }

    #[test]
    fn schedule_run_with_im_target_pushes_text_on_success() {
        let mut state_name = "success".to_string();
        let mut reason = String::new();
        let mut pushes: Vec<(String, String, String)> = Vec::new();
        deliver_outcomes(
            &mut state_name,
            &mut reason,
            &record("im"),
            Some(&report("completed", Some("  汇总完成  "))),
            &mut |channel, peer, text| {
                pushes.push((channel.into(), peer.into(), text.into()));
                Ok(1)
            },
        );
        assert_eq!(state_name, "success");
        assert!(reason.is_empty());
        assert_eq!(pushes.len(), 1);
        assert_eq!(pushes[0], ("ch_1".into(), "staff-1".into(), "汇总完成".into()));
    }

    #[test]
    fn schedule_run_with_im_target_uses_fallback_for_empty_reply() {
        let mut state_name = "success".to_string();
        let mut reason = String::new();
        let mut pushed = String::new();
        deliver_outcomes(
            &mut state_name,
            &mut reason,
            &record("IM"),
            Some(&report("completed", None)),
            &mut |_, _, text| {
                pushed = text.to_string();
                Ok(1)
            },
        );
        assert_eq!(state_name, "success");
        assert!(!pushed.trim().is_empty());
        assert!(pushed.contains("每日站会纪要"), "{pushed}");
    }

    #[test]
    fn schedule_run_im_push_failure_keeps_occurrence_success() {
        let mut state_name = "success".to_string();
        let mut reason = String::new();
        deliver_outcomes(
            &mut state_name,
            &mut reason,
            &record("im"),
            Some(&report("completed", Some("汇总完成"))),
            &mut |_, _, _| Err("渠道已停用：值班渠道".to_string()),
        );
        assert_eq!(state_name, "success");
        assert!(reason.contains("渠道已停用"), "{reason}");
        assert!(reason.contains("推送"), "{reason}");
    }

    #[test]
    fn schedule_run_other_output_targets_do_not_push() {
        for target in ["library", "inline", "mail", ""] {
            let mut state_name = "success".to_string();
            let mut reason = String::new();
            let mut called = false;
            deliver_outcomes(
                &mut state_name,
                &mut reason,
                &record(target),
                Some(&report("completed", Some("汇总完成"))),
                &mut |_, _, _| {
                    called = true;
                    Ok(1)
                },
            );
            assert!(!called, "{target} must not trigger an IM push");
            assert_eq!(state_name, "success");
            assert!(reason.is_empty());
        }
    }

    #[test]
    fn schedule_run_failed_turn_does_not_push_to_im() {
        let mut state_name = "failed".to_string();
        let mut reason = "runtime exited 1".to_string();
        let mut called = false;
        deliver_outcomes(
            &mut state_name,
            &mut reason,
            &record("im"),
            Some(&report("failed", None)),
            &mut |_, _, _| {
                called = true;
                Ok(1)
            },
        );
        assert!(!called);
        assert_eq!(state_name, "failed");
        assert_eq!(reason, "runtime exited 1");
    }

    #[test]
    fn schedule_notify_target_pushes_final_text_on_success() {
        let row = with_notify(record("library"), "ch_notify", "peer_notify");
        let mut state_name = "success".to_string();
        let mut reason = String::new();
        let mut pushes: Vec<(String, String, String)> = Vec::new();
        deliver_outcomes(
            &mut state_name,
            &mut reason,
            &row,
            Some(&report("completed", Some("  汇总完成  "))),
            &mut |channel, peer, text| {
                pushes.push((channel.into(), peer.into(), text.into()));
                Ok(1)
            },
        );
        assert_eq!(state_name, "success");
        assert!(reason.is_empty());
        assert_eq!(
            pushes,
            vec![(
                "ch_notify".to_string(),
                "peer_notify".to_string(),
                "汇总完成".to_string()
            )]
        );

        // Empty final text still sends a short completion notice.
        let mut pushed = String::new();
        deliver_outcomes(
            &mut state_name,
            &mut reason,
            &row,
            Some(&report("completed", None)),
            &mut |_, _, text| {
                pushed = text.to_string();
                Ok(1)
            },
        );
        assert!(pushed.contains("每日站会纪要"), "{pushed}");
        assert!(pushed.contains("完成"), "{pushed}");
    }

    #[test]
    fn schedule_notify_target_pushes_short_failure_and_skip_notices() {
        let row = with_notify(record("library"), "ch_notify", "peer_notify");

        let mut state_name = "failed".to_string();
        let mut reason = "runtime exited 1".to_string();
        let mut pushed = String::new();
        deliver_outcomes(
            &mut state_name,
            &mut reason,
            &row,
            Some(&report("failed", None)),
            &mut |_, _, text| {
                pushed = text.to_string();
                Ok(1)
            },
        );
        assert_eq!(state_name, "failed");
        assert_eq!(reason, "runtime exited 1");
        assert!(pushed.contains("每日站会纪要"), "{pushed}");
        assert!(pushed.contains("运行失败"), "{pushed}");
        assert!(pushed.contains("runtime exited 1"), "{pushed}");

        let mut state_name = "skipped".to_string();
        let mut reason = "the run was aborted".to_string();
        let mut pushed = String::new();
        deliver_outcomes(
            &mut state_name,
            &mut reason,
            &row,
            Some(&report("aborted", None)),
            &mut |_, _, text| {
                pushed = text.to_string();
                Ok(1)
            },
        );
        assert_eq!(state_name, "skipped");
        assert!(pushed.contains("每日站会纪要"), "{pushed}");
        assert!(pushed.contains("跳过"), "{pushed}");
    }

    #[test]
    fn schedule_notify_push_failure_keeps_state_and_appends_warning() {
        let row = with_notify(record("library"), "ch_notify", "peer_notify");
        let mut state_name = "success".to_string();
        let mut reason = "existing note".to_string();
        deliver_outcomes(
            &mut state_name,
            &mut reason,
            &row,
            Some(&report("completed", Some("汇总完成"))),
            &mut |_, _, _| Err("渠道已停用：通知渠道".to_string()),
        );
        assert_eq!(state_name, "success");
        assert!(reason.starts_with("existing note；"), "{reason}");
        assert!(reason.contains("通知发送失败"), "{reason}");
        assert!(reason.contains("渠道已停用"), "{reason}");

        let mut state_name = "failed".to_string();
        let mut reason = "runtime exited 1".to_string();
        deliver_outcomes(
            &mut state_name,
            &mut reason,
            &row,
            Some(&report("failed", None)),
            &mut |_, _, _| Err("network down".to_string()),
        );
        assert_eq!(state_name, "failed");
        assert!(reason.contains("runtime exited 1"), "{reason}");
        assert!(reason.contains("通知发送失败"), "{reason}");
    }

    #[test]
    fn schedule_im_and_notify_same_target_push_only_once() {
        let row = with_notify(record("im"), "ch_1", "staff-1");
        let mut state_name = "success".to_string();
        let mut reason = String::new();
        let mut pushes = Vec::new();
        deliver_outcomes(
            &mut state_name,
            &mut reason,
            &row,
            Some(&report("completed", Some("汇总完成"))),
            &mut |channel, peer, text| {
                pushes.push((channel.to_string(), peer.to_string(), text.to_string()));
                Ok(1)
            },
        );
        assert_eq!(state_name, "success");
        assert!(reason.is_empty());
        assert_eq!(pushes.len(), 1, "{pushes:?}");

        // Different notify peer still receives its own copy.
        let row = with_notify(record("im"), "ch_1", "staff-2");
        let mut state_name = "success".to_string();
        let mut reason = String::new();
        let mut pushes = Vec::new();
        deliver_outcomes(
            &mut state_name,
            &mut reason,
            &row,
            Some(&report("completed", Some("汇总完成"))),
            &mut |channel, peer, text| {
                pushes.push((channel.to_string(), peer.to_string(), text.to_string()));
                Ok(1)
            },
        );
        assert_eq!(pushes.len(), 2, "{pushes:?}");
        assert!(pushes.iter().any(|(_, peer, _)| peer == "staff-1"));
        assert!(pushes.iter().any(|(_, peer, _)| peer == "staff-2"));
    }

    #[test]
    fn bridge_draft_carries_im_and_notify_channel_and_recipient() {
        let body = json!({
            "name": "钉钉汇报",
            "cron": "0 9 * * *",
            "prompt": "汇总今天",
            "output": "im",
            "channel": "值班渠道",
            "recipient": "张三",
            "permission": "high",
            "utcOffsetMinutes": 480
        });
        let draft = bridge_draft(
            &body,
            "agent-1".to_string(),
            "im".to_string(),
            "ch_1".to_string(),
            "staff-1".to_string(),
            "ch_2".to_string(),
            "staff-2".to_string(),
        );
        assert_eq!(draft.agent_id, "agent-1");
        assert_eq!(draft.output_target, "im");
        assert_eq!(draft.channel_id, "ch_1");
        assert_eq!(draft.channel_peer_key, "staff-1");
        assert_eq!(draft.notify_channel_id, "ch_2");
        assert_eq!(draft.notify_channel_peer_key, "staff-2");
        assert_eq!(draft.permission, "high");
        assert_eq!(draft.utc_offset_minutes, 480);

        let plain = bridge_draft(
            &json!({"name": "每日", "cron": "0 9 * * *", "prompt": "汇总", "output": "library"}),
            "agent-1".to_string(),
            "library".to_string(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        );
        assert_eq!(plain.output_target, "library");
        assert!(plain.channel_id.is_empty());
        assert!(plain.channel_peer_key.is_empty());
        assert!(plain.notify_channel_id.is_empty());
        assert!(plain.notify_channel_peer_key.is_empty());
    }
    fn temp_env(prefix: &str) -> (SessionState, CatalogState, std::path::PathBuf) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "anvil-schedules-{prefix}-{}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&root).unwrap();
        let catalog_db = root.join("catalog.sqlite");
        let mut store = anvil_catalog::Store::open(&catalog_db).unwrap();
        let model = anvil_catalog::model::ModelRecord {
            runtime_id: "pi".into(),
            model_id: "model-1".into(),
            display_name: "model-1".into(),
            origin: "discovered".into(),
            protocol: Some("openai".into()),
            endpoint: None,
            verified: false,
            verified_at: None,
            is_default: false,
            enabled: true,
            updated_at: "2026-01-01T00:00:00Z".into(),
            has_credential: false,
            context_window: None,
            max_tokens: None,
            thinking_levels: Vec::new(),
        };
        store
            .replace_models("pi", &[model], "2026-01-01T00:00:00Z")
            .unwrap();
        let mut agent = anvil_catalog::model::AgentDraft::default();
        agent.id = Some("agent-1".into());
        agent.name = "文档助手".into();
        agent.slug = "agent-1".into();
        agent.runtime_id = "pi".into();
        agent.model_id = "model-1".into();
        agent.permission = "medium".into();
        agent.enabled = true;
        store
            .save_agent(&agent, "2026-01-01T00:00:00Z")
            .unwrap();
        let state = SessionState::new(
            root.join("sessions.sqlite"),
            root.join("state"),
            catalog_db.clone(),
        );
        let catalog = CatalogState::new(catalog_db, root.join("home"));
        (state, catalog, root)
    }

    fn test_channel(
        id: &str,
        name: &str,
        enabled: bool,
        status: &str,
        kind: &str,
    ) -> anvil_catalog::channel::ChannelRecord {
        let mut config = serde_json::Map::new();
        config.insert("appKey".into(), json!("ding-app-key"));
        config.insert("appSecret".into(), json!("top-secret-value"));
        config.insert("robotCode".into(), json!("robot-code"));
        config.insert("allowedStaffIds".into(), json!("staff-1"));
        config.insert("allowedGroupIds".into(), json!(""));
        config.insert("permission".into(), json!("readonly"));
        anvil_catalog::channel::ChannelRecord {
            id: id.into(),
            kind: kind.into(),
            name: name.into(),
            agent_id: "agent-1".into(),
            config,
            enabled,
            status: status.into(),
            last_error: None,
            last_connected_at: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
        }
    }

    fn save_channel(catalog: &CatalogState, row: &anvil_catalog::channel::ChannelRecord) {
        catalog
            .with_service(|service| {
                service
                    .store()
                    .save_channel(row)
                    .map_err(|error| error.to_wire())
            })
            .unwrap();
    }

    #[test]
    fn shared_channel_validation_rejects_missing_disabled_stopped_kind_and_peer() {
        let (_state, catalog, root) = temp_env("validate");
        save_channel(
            &catalog,
            &test_channel("ch_1", "值班渠道", true, "running", "DINGTALK_BOT"),
        );
        save_channel(
            &catalog,
            &test_channel("ch_2", "停用渠道", false, "stopped", "DINGTALK_BOT"),
        );
        save_channel(
            &catalog,
            &test_channel("ch_3", "未启动渠道", true, "stopped", "DINGTALK_BOT"),
        );
        save_channel(
            &catalog,
            &test_channel("ch_4", "未知渠道", true, "running", "OTHER_KIND"),
        );

        let missing = resolve_channel_peer(
            &catalog,
            "不存在",
            "staff-1",
            "notifyChannelId",
            "notifyChannelPeerKey",
        )
        .unwrap_err();
        assert!(missing.contains("notifyChannelId"), "{missing}");
        assert!(missing.contains("找不到渠道"), "{missing}");

        let disabled = resolve_channel_peer(
            &catalog,
            "停用渠道",
            "staff-1",
            "notifyChannelId",
            "notifyChannelPeerKey",
        )
        .unwrap_err();
        assert!(disabled.contains("notifyChannelId"), "{disabled}");
        assert!(disabled.contains("停用"), "{disabled}");

        let stopped = resolve_channel_peer(
            &catalog,
            "未启动渠道",
            "staff-1",
            "notifyChannelId",
            "notifyChannelPeerKey",
        )
        .unwrap_err();
        assert!(stopped.contains("notifyChannelId"), "{stopped}");
        assert!(stopped.contains("未运行"), "{stopped}");
        assert!(stopped.contains("stopped"), "{stopped}");

        let kind = resolve_channel_peer(
            &catalog,
            "未知渠道",
            "staff-1",
            "notifyChannelId",
            "notifyChannelPeerKey",
        )
        .unwrap_err();
        assert!(kind.contains("notifyChannelId"), "{kind}");
        assert!(kind.contains("暂不支持"), "{kind}");

        let peer = resolve_channel_peer(
            &catalog,
            "值班渠道",
            "nobody",
            "notifyChannelId",
            "notifyChannelPeerKey",
        )
        .unwrap_err();
        assert!(peer.contains("notifyChannelPeerKey"), "{peer}");
        assert!(peer.contains("没有这个会话"), "{peer}");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn create_with_notify_round_trips_through_list_and_rejects_bad_peer() {
        let (state, catalog, root) = temp_env("create");
        save_channel(
            &catalog,
            &test_channel("ch_1", "值班渠道", true, "running", "DINGTALK_BOT"),
        );
        let body = json!({
            "name": "钉钉汇报",
            "cron": "0 9 * * *",
            "prompt": "汇总今天",
            "agentId": "agent-1",
            "outputTarget": "im",
            "channelId": "ch_1",
            "channelPeerKey": "staff-1",
            "notifyChannelId": "ch_1",
            "notifyChannelPeerKey": "staff-1",
            "permission": "high",
            "utcOffsetMinutes": 480,
            "timeZone": "Asia/Shanghai"
        });
        let created = create_with_state(&state, &catalog, body).expect("create");
        assert_eq!(created.output_target, "im");
        assert_eq!(created.channel_id, "ch_1");
        assert_eq!(created.channel_peer_key, "staff-1");
        assert_eq!(created.notify_channel_id, "ch_1");
        assert_eq!(created.notify_channel_peer_key, "staff-1");
        assert_eq!(created.permission, "high");
        assert_eq!(created.utc_offset_minutes, 480);
        assert_eq!(created.time_zone, "Asia/Shanghai");

        let rows = state
            .with_reader(|store| {
                schedule::list(store.raw()).map_err(|error| error.to_wire().to_string())
            })
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, created.id);
        assert_eq!(rows[0].output_target, "im");
        assert_eq!(rows[0].channel_id, "ch_1");
        assert_eq!(rows[0].channel_peer_key, "staff-1");
        assert_eq!(rows[0].notify_channel_id, "ch_1");
        assert_eq!(rows[0].notify_channel_peer_key, "staff-1");

        let bad = json!({
            "name": "坏通知",
            "cron": "0 9 * * *",
            "prompt": "汇总",
            "agentId": "agent-1",
            "notifyChannelId": "ch_1",
            "notifyChannelPeerKey": "nobody"
        });
        let error = create_with_state(&state, &catalog, bad).unwrap_err();
        assert!(error.contains("notifyChannelPeerKey"), "{error}");
        assert!(error.contains("没有这个会话"), "{error}");
        let rows = state
            .with_reader(|store| {
                schedule::list(store.raw()).map_err(|error| error.to_wire().to_string())
            })
            .unwrap();
        assert_eq!(rows.len(), 1, "rejected create must not persist");

        let bad_output = json!({
            "name": "非 IM 带渠道",
            "cron": "0 9 * * *",
            "prompt": "汇总",
            "agentId": "agent-1",
            "outputTarget": "library",
            "channelId": "ch_1",
            "channelPeerKey": "staff-1"
        });
        let error = create_with_state(&state, &catalog, bad_output).unwrap_err();
        assert!(error.contains("channelId"), "{error}");

        let alias = json!({
            "name": "别名通知",
            "cron": "0 9 * * *",
            "prompt": "汇总",
            "agentId": "agent-1",
            "notifyChannel": "值班渠道",
            "notifyRecipient": "staff-1"
        });
        let aliased = create_with_state(&state, &catalog, alias).expect("alias create");
        assert_eq!(aliased.notify_channel_id, "ch_1");
        assert_eq!(aliased.notify_channel_peer_key, "staff-1");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn partial_update_preserves_fields_and_updates_or_clears_notify() {
        let (state, catalog, root) = temp_env("update");
        save_channel(
            &catalog,
            &test_channel("ch_1", "值班渠道", true, "running", "DINGTALK_BOT"),
        );
        let created = create_with_state(
            &state,
            &catalog,
            json!({
                "name": "原任务",
                "cron": "0 9 * * *",
                "prompt": "原提示",
                "agentId": "agent-1",
                "outputTarget": "library",
                "permission": "medium",
                "utcOffsetMinutes": 480,
                "timeZone": "Asia/Shanghai"
            }),
        )
        .unwrap();
        let updated = update_with_state(
            &state,
            &catalog,
            json!({
                "id": created.id,
                "notifyChannelId": "ch_1",
                "notifyChannelPeerKey": "staff-1"
            }),
        )
        .unwrap();
        assert_eq!(updated.name, "原任务");
        assert_eq!(updated.cron, "0 9 * * *");
        assert_eq!(updated.prompt, "原提示");
        assert_eq!(updated.agent_id, "agent-1");
        assert_eq!(updated.output_target, "library");
        assert_eq!(updated.notify_channel_id, "ch_1");
        assert_eq!(updated.notify_channel_peer_key, "staff-1");

        let renamed = update_with_state(
            &state,
            &catalog,
            json!({
                "id": created.id,
                "name": "新名字",
                "cron": "30 8 * * 1-5"
            }),
        )
        .unwrap();
        assert_eq!(renamed.name, "新名字");
        assert_eq!(renamed.cron, "30 8 * * 1-5");
        assert_eq!(renamed.notify_channel_id, "ch_1");
        assert_eq!(renamed.notify_channel_peer_key, "staff-1");

        let im = update_with_state(
            &state,
            &catalog,
            json!({
                "id": created.id,
                "outputTarget": "im",
                "channelId": "值班渠道",
                "channelPeerKey": "staff-1"
            }),
        )
        .unwrap();
        assert_eq!(im.output_target, "im");
        assert_eq!(im.channel_id, "ch_1");
        assert_eq!(im.channel_peer_key, "staff-1");
        assert_eq!(im.notify_channel_id, "ch_1");

        let error = update_with_state(
            &state,
            &catalog,
            json!({
                "id": created.id,
                "outputTarget": "library",
                "channelId": "ch_1",
                "channelPeerKey": "staff-1"
            }),
        )
        .unwrap_err();
        assert!(error.contains("channelId"), "{error}");

        let cleared_channel = update_with_state(
            &state,
            &catalog,
            json!({
                "id": created.id,
                "outputTarget": "library",
                "channelId": "",
                "channelPeerKey": ""
            }),
        )
        .unwrap();
        assert_eq!(cleared_channel.output_target, "library");
        assert!(cleared_channel.channel_id.is_empty());
        assert!(cleared_channel.channel_peer_key.is_empty());

        let mut disabled = test_channel("ch_1", "值班渠道", false, "stopped", "DINGTALK_BOT");
        disabled.updated_at = "2026-01-02T00:00:00Z".into();
        save_channel(&catalog, &disabled);
        let still = update_with_state(
            &state,
            &catalog,
            json!({
                "id": created.id,
                "prompt": "改提示"
            }),
        )
        .unwrap();
        assert_eq!(still.prompt, "改提示");
        assert_eq!(still.notify_channel_id, "ch_1");
        assert_eq!(still.notify_channel_peer_key, "staff-1");

        let error = update_with_state(
            &state,
            &catalog,
            json!({
                "id": created.id,
                "notifyChannelId": "ch_1",
                "notifyChannelPeerKey": "staff-1"
            }),
        )
        .unwrap_err();
        assert!(error.contains("notifyChannelId"), "{error}");
        assert!(error.contains("停用"), "{error}");

        let cleared = update_with_state(
            &state,
            &catalog,
            json!({
                "id": created.id,
                "notifyChannelId": "",
                "notifyChannelPeerKey": ""
            }),
        )
        .unwrap();
        assert!(cleared.notify_channel_id.is_empty());
        assert!(cleared.notify_channel_peer_key.is_empty());

        let missing_id = update_with_state(&state, &catalog, json!({"name": "x"})).unwrap_err();
        assert!(missing_id.contains("id"), "{missing_id}");
        let unknown = update_with_state(
            &state,
            &catalog,
            json!({"id": "sch-missing", "name": "x"}),
        )
        .unwrap_err();
        assert!(unknown.contains("sch-missing"), "{unknown}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn ui_draft_validation_rejects_half_states_and_allows_empty_clears() {
        let (_state, catalog, root) = temp_env("draft");
        save_channel(
            &catalog,
            &test_channel("ch_1", "值班渠道", true, "running", "DINGTALK_BOT"),
        );

        let draft = ScheduleDraft {
            name: "任务".into(),
            cron: "0 9 * * *".into(),
            agent_id: "agent-1".into(),
            prompt: "提示".into(),
            output_target: "library".into(),
            ..ScheduleDraft::default()
        };
        let mut empty = draft.clone();
        validate_draft_targets(&catalog, &mut empty, None).expect("empty targets pass");

        let mut half_notify = draft.clone();
        half_notify.notify_channel_id = "ch_1".into();
        let error = validate_draft_targets(&catalog, &mut half_notify, None).unwrap_err();
        assert!(error.contains("notifyChannelPeerKey"), "{error}");

        let mut bad_peer = draft.clone();
        bad_peer.notify_channel_id = "ch_1".into();
        bad_peer.notify_channel_peer_key = "nobody".into();
        let error = validate_draft_targets(&catalog, &mut bad_peer, None).unwrap_err();
        assert!(error.contains("notifyChannelPeerKey"), "{error}");
        assert!(error.contains("没有这个会话"), "{error}");

        let mut channel_without_im = draft.clone();
        channel_without_im.channel_id = "ch_1".into();
        channel_without_im.channel_peer_key = "staff-1".into();
        let error = validate_draft_targets(&catalog, &mut channel_without_im, None).unwrap_err();
        assert!(error.contains("channelId"), "{error}");

        let mut im_missing = draft.clone();
        im_missing.output_target = "im".into();
        let error = validate_draft_targets(&catalog, &mut im_missing, None).unwrap_err();
        assert!(error.contains("channelId"), "{error}");

        let mut valid = draft.clone();
        valid.output_target = "im".into();
        valid.channel_id = "值班渠道".into();
        valid.channel_peer_key = "staff-1".into();
        valid.notify_channel_id = "值班渠道".into();
        valid.notify_channel_peer_key = "staff-1".into();
        validate_draft_targets(&catalog, &mut valid, None).expect("valid targets pass");
        assert_eq!(valid.channel_id, "ch_1");
        assert_eq!(valid.channel_peer_key, "staff-1");
        assert_eq!(valid.notify_channel_id, "ch_1");
        assert_eq!(valid.notify_channel_peer_key, "staff-1");

        let mut stopped = test_channel("ch_1", "值班渠道", false, "stopped", "DINGTALK_BOT");
        stopped.updated_at = "2026-01-02T00:00:00Z".into();
        save_channel(&catalog, &stopped);
        let existing = schedule::ScheduleRecord {
            id: "sch-1".into(),
            name: "任务".into(),
            cron: "0 9 * * *".into(),
            time_zone: String::new(),
            utc_offset_minutes: 0,
            agent_id: "agent-1".into(),
            agent_name: "文档助手".into(),
            runtime_id: "pi".into(),
            model: "model-1".into(),
            prompt: "提示".into(),
            permission: "medium".into(),
            output_target: "library".into(),
            channel_id: String::new(),
            channel_peer_key: String::new(),
            notify_channel_id: "ch_1".into(),
            notify_channel_peer_key: "staff-1".into(),
            enabled: true,
            last_run_at: String::new(),
            last_status: String::new(),
            last_duration_ms: 0,
            next_run_at: String::new(),
            consecutive_failures: 0,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
        };
        let mut unchanged = draft.clone();
        unchanged.id = Some("sch-1".into());
        unchanged.notify_channel_id = "ch_1".into();
        unchanged.notify_channel_peer_key = "staff-1".into();
        validate_draft_targets(&catalog, &mut unchanged, Some(&existing))
            .expect("unchanged old pair kept");

        let _ = std::fs::remove_dir_all(root);
    }

}
