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
    self, OccurrenceOutcome, ScheduleDraft, ScheduleTarget, ScheduleView,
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

#[tauri::command]
pub async fn schedule_overview(
    state: State<'_, SessionState>,
    utc_offset_minutes: Option<i64>,
) -> Result<ScheduleView, String> {
    let offset = utc_offset_minutes.unwrap_or(0).clamp(-840, 840);
    state.with_reader(|store| {
        schedule::view(store.raw(), offset).map_err(|error| error.to_wire().to_string())
    })
}

#[tauri::command]
pub async fn schedule_save(
    state: State<'_, SessionState>,
    draft: ScheduleDraft,
) -> Result<anvil_session::schedule::ScheduleRecord, String> {
    let target = resolve_target(&state, &draft.agent_id)?;
    state.with_reader(|store| {
        schedule::save(store.raw(), &draft, &target).map_err(|error| error.to_wire().to_string())
    })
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
#[tauri::command]
pub async fn schedule_run_now(app: AppHandle, id: String) -> Result<RunNowReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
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
        let outcome = run_one(&app, &state, &record);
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
    })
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
    let text = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let agent_id = match resolve_agent(&state, &text("agentId"), &text("agent")) {
        Ok(id) => id,
        Err(error) => return json!({ "ok": false, "error": error }),
    };
    let output = text("output");
    let (channel_id, channel_peer_key) = if output.eq_ignore_ascii_case("im") {
        let channel = text("channel");
        let recipient = text("recipient");
        if channel.is_empty() || recipient.is_empty() {
            // Let the schedule validator report the missing channel/peer.
            (String::new(), String::new())
        } else {
            match resolve_im_target(app, &channel, &recipient) {
                Ok(pair) => pair,
                Err(error) => return json!({ "ok": false, "error": error }),
            }
        }
    } else {
        (String::new(), String::new())
    };
    let notify_channel = text("notifyChannel");
    let notify_recipient = text("notifyRecipient");
    let (notify_channel_id, notify_channel_peer_key) =
        if notify_channel.is_empty() && notify_recipient.is_empty() {
            (String::new(), String::new())
        } else if notify_channel.is_empty() || notify_recipient.is_empty() {
            return json!({
                "ok": false,
                "error": "notifyChannel and notifyRecipient must be provided together",
            });
        } else {
            match resolve_im_target(app, &notify_channel, &notify_recipient) {
                Ok(pair) => pair,
                Err(error) => return json!({ "ok": false, "error": error }),
            }
        };
    let draft = bridge_draft(
        &body,
        agent_id,
        channel_id,
        channel_peer_key,
        notify_channel_id,
        notify_channel_peer_key,
    );
    let target = match resolve_target(&state, &draft.agent_id) {
        Ok(target) => target,
        Err(error) => return json!({ "ok": false, "error": error }),
    };
    match state.with_reader(|store| {
        schedule::save(store.raw(), &draft, &target).map_err(|error| error.to_wire().to_string())
    }) {
        Ok(record) => {
            let _ = app.emit(CHANGED_EVENT, json!({ "scheduleId": record.id }));
            json!({ "ok": true, "schedule": record })
        }
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

/// Build the draft of `POST /schedule` from the parsed body and any IM target
/// the caller resolved.
fn bridge_draft(
    body: &Value,
    agent_id: String,
    channel_id: String,
    channel_peer_key: String,
    notify_channel_id: String,
    notify_channel_peer_key: String,
) -> ScheduleDraft {
    let text = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    ScheduleDraft {
        id: None,
        name: text("name"),
        cron: text("cron"),
        time_zone: text("timeZone"),
        utc_offset_minutes: body
            .get("utcOffsetMinutes")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .clamp(-840, 840),
        agent_id,
        prompt: text("prompt"),
        permission: {
            let value = text("permission");
            if value.is_empty() {
                "medium".to_string()
            } else {
                value
            }
        },
        output_target: text("output"),
        channel_id,
        channel_peer_key,
        notify_channel_id,
        notify_channel_peer_key,
        enabled: body.get("enabled").and_then(Value::as_bool).unwrap_or(true),
    }
}

/// Resolve the `channel`/`recipient` selectors of a bridge schedule create to
/// the stored channel id and peer key, reusing the push command's rules.
fn resolve_im_target(
    app: &AppHandle,
    channel_selector: &str,
    recipient_selector: &str,
) -> Result<(String, String), String> {
    let catalog = app
        .try_state::<CatalogState>()
        .ok_or_else(|| "catalog is not ready".to_string())?;
    let channels = catalog.with_service(|service| {
        service.store().channels().map_err(|error| error.to_wire())
    })?;
    let channel = resolve_channel(&channels, channel_selector)?;
    let peers = catalog.with_service(|service| {
        let store = service.store();
        peers::sync_allowlisted_peers(store, &channel)?;
        store
            .channel_peers(&channel.id)
            .map_err(|error| error.to_wire())
    })?;
    let peer = resolve_peer(&peers, recipient_selector)?;
    Ok((channel.id, peer.peer_key))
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
}
