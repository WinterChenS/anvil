//! Host seam for Anvi workspace schedules (`schedule.create/list/cancel`,
//! ANVI-ARCH-05).
//!
//! Schedules reuse the existing persisted `anvil_session::schedule` ledger
//! (`schedules`/`schedule_occurrences`) instead of a second store. The tool
//! handler validates title/cron/at/prompt once (bounded, redacted, no shell or
//! external commands), then delegates create/list/cancel to the injected
//! [`ScheduleService`] seam: production binds [`SessionScheduleService`] over
//! the live `SessionState` SQLite ledger; tests inject a scripted fake; the
//! default [`UnavailableScheduleService`] fails closed.
//!
//! Anvi-targeted rows use `output_target = "anvi"` (recurring) or
//! `"anvi-once"` (the `at` one-shot; disabled after its single fire) and a
//! host-owned `agent_id = "anvi"` target. The scheduler tick in
//! `src-tauri/src/schedules.rs` routes those rows to `Superbot::trigger_schedule`,
//! which appends a bounded `schedule_triggered` workspace event and wakes the
//! main model; the host never composes the user-visible reply. Rows for other
//! agents/targets keep their existing path untouched.

use anvil_session::schedule::{
    self, Cron, ScheduleDraft, ScheduleRecord, ScheduleTarget,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Manager};

use crate::session::SessionState;

use super::work_tools::HandlerOutput;
use super::{actions, store, Superbot};

/// Bound on `title`/record name accepted from the model (schema maxLength).
pub(crate) const MAX_SCHEDULE_TITLE_CHARS: usize = 256;
/// Bound on the schedule prompt instruction (schema maxLength).
pub(crate) const MAX_SCHEDULE_PROMPT_CHARS: usize = 4_096;
/// Bound on a cron expression string (schema maxLength).
pub(crate) const MAX_SCHEDULE_CRON_CHARS: usize = 128;
/// Bound on the redacted prompt summary stored in views/events/results.
pub(crate) const MAX_SCHEDULE_PROMPT_SUMMARY_CHARS: usize = 120;
/// Bound on listed schedules returned to the model.
pub(crate) const MAX_LISTED_SCHEDULES: usize = 20;
/// Bound on the one-shot `at` horizon (365 days, inside the 366-day scan
/// horizon of `Cron::next_after` so a derived one-shot cron always resolves).
const MAX_AT_HORIZON_MS: i64 = 365 * 24 * 60 * 60 * 1_000;
/// Minimum lead time for a one-shot `at` (60 seconds so the next tick can see it).
const MIN_AT_LEAD_MS: i64 = 60 * 1_000;
/// Output target marker for recurring Anvi workspace schedules.
pub(crate) const ANVI_OUTPUT_TARGET: &str = "anvi";
/// Output target marker for one-shot Anvi workspace schedules.
pub(crate) const ANVI_ONCE_OUTPUT_TARGET: &str = "anvi-once";

/// True when one ledger row targets the Anvi workspace wake path.
pub(crate) fn is_anvi_target(row: &ScheduleRecord) -> bool {
    matches!(
        row.output_target.trim().to_ascii_lowercase().as_str(),
        ANVI_OUTPUT_TARGET | ANVI_ONCE_OUTPUT_TARGET
    )
}

/// True for a one-shot Anvi schedule (`at`).
pub(crate) fn is_anvi_once(row: &ScheduleRecord) -> bool {
    row.output_target.trim().eq_ignore_ascii_case(ANVI_ONCE_OUTPUT_TARGET)
}

/// Validated, bounded create request shared by the real and fake services.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScheduleCreateRequest {
    pub title: String,
    pub cron: String,
    pub prompt: String,
    pub one_shot: bool,
    pub utc_offset_minutes: i64,
    /// RFC 3339 computed by the host from `now` + the validated trigger.
    pub next_run_at: String,
}

/// Bounded, redacted view of one Anvi schedule returned to the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AnviScheduleView {
    pub schedule_id: String,
    pub title: String,
    pub cron: String,
    pub prompt_summary: String,
    pub enabled: bool,
    pub one_shot: bool,
    pub next_run_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScheduleCancelOutcome {
    pub schedule_id: String,
    pub removed: bool,
}

/// Host-side schedule persistence seam for the Anvi workspace.
pub(crate) trait ScheduleService: Send + Sync {
    fn create(&self, request: &ScheduleCreateRequest) -> Result<AnviScheduleView, String>;
    fn list(&self) -> Result<Vec<AnviScheduleView>, String>;
    fn cancel(&self, schedule_id: &str) -> Result<ScheduleCancelOutcome, String>;
}

/// Fail-closed default until the host injects a real schedule service.
#[derive(Debug, Default)]
pub(crate) struct UnavailableScheduleService;

impl ScheduleService for UnavailableScheduleService {
    fn create(&self, _request: &ScheduleCreateRequest) -> Result<AnviScheduleView, String> {
        Err(unavailable_error("schedule.create"))
    }

    fn list(&self) -> Result<Vec<AnviScheduleView>, String> {
        Err(unavailable_error("schedule.list"))
    }

    fn cancel(&self, _schedule_id: &str) -> Result<ScheduleCancelOutcome, String> {
        Err(unavailable_error("schedule.cancel"))
    }
}

fn unavailable_error(tool: &str) -> String {
    format!(
        "Schedule 服务尚未接入：{tool} 没有可用的 ScheduleService 实现（宿主没有读取或写入任何定时记录）"
    )
}

/// Redacted, bounded prompt summary for views/events/results.
pub(crate) fn prompt_summary(prompt: &str) -> String {
    let cleaned = store::clean_text(prompt.trim(), 240);
    actions::redact_output(&cleaned, MAX_SCHEDULE_PROMPT_SUMMARY_CHARS)
}

/// Production service over the existing `SessionState` schedule ledger.
pub(crate) struct SessionScheduleService {
    app: AppHandle,
}

impl SessionScheduleService {
    pub(crate) fn new(app: AppHandle) -> Self {
        Self { app }
    }

    fn session(&self) -> Result<tauri::State<'_, SessionState>, String> {
        self.app
            .try_state::<SessionState>()
            .ok_or_else(|| "Schedule 服务不可用：session service is not ready".to_string())
    }
}

fn view_from_record(record: &ScheduleRecord) -> AnviScheduleView {
    AnviScheduleView {
        schedule_id: record.id.clone(),
        title: store::clean_text(record.name.trim(), MAX_SCHEDULE_TITLE_CHARS),
        cron: store::clean_text(record.cron.trim(), MAX_SCHEDULE_CRON_CHARS),
        prompt_summary: prompt_summary(&record.prompt),
        enabled: record.enabled,
        one_shot: is_anvi_once(record),
        next_run_at: record.next_run_at.clone(),
    }
}

impl ScheduleService for SessionScheduleService {
    fn create(&self, request: &ScheduleCreateRequest) -> Result<AnviScheduleView, String> {
        let state = self.session()?;
        create_in_state(&state, request)
    }

    fn list(&self) -> Result<Vec<AnviScheduleView>, String> {
        let state = self.session()?;
        list_in_state(&state)
    }

    fn cancel(&self, schedule_id: &str) -> Result<ScheduleCancelOutcome, String> {
        let state = self.session()?;
        cancel_in_state(&state, schedule_id)
    }
}

/// Create one real ledger row for an Anvi workspace schedule and return its
/// bounded view (real `ScheduleRecord` id + `next_run_at` from `schedule::save`).
pub(crate) fn create_in_state(
    state: &SessionState,
    request: &ScheduleCreateRequest,
) -> Result<AnviScheduleView, String> {
    let draft = ScheduleDraft {
        id: None,
        name: request.title.clone(),
        cron: request.cron.clone(),
        time_zone: "local".to_string(),
        utc_offset_minutes: request.utc_offset_minutes.clamp(-840, 840),
        agent_id: "anvi".to_string(),
        prompt: request.prompt.clone(),
        permission: "readonly".to_string(),
        output_target: if request.one_shot {
            ANVI_ONCE_OUTPUT_TARGET
        } else {
            ANVI_OUTPUT_TARGET
        }
        .to_string(),
        channel_id: String::new(),
        channel_peer_key: String::new(),
        notify_channel_id: String::new(),
        notify_channel_peer_key: String::new(),
        enabled: true,
    };
    let target = ScheduleTarget {
        agent_id: "anvi".to_string(),
        agent_name: "Anvi".to_string(),
        runtime_id: "anvi".to_string(),
        model: String::new(),
    };
    let record = state.with_reader(|store| {
        schedule::save(store.raw(), &draft, &target)
            .map_err(|error| error.to_wire().to_string())
    })?;
    Ok(view_from_record(&record))
}

/// List bounded Anvi-targeted ledger rows (never other agents' schedules).
pub(crate) fn list_in_state(state: &SessionState) -> Result<Vec<AnviScheduleView>, String> {
    let rows = state.with_reader(|store| {
        schedule::list(store.raw()).map_err(|error| error.to_wire().to_string())
    })?;
    Ok(rows
        .iter()
        .filter(|row| is_anvi_target(row))
        .take(MAX_LISTED_SCHEDULES)
        .map(view_from_record)
        .collect())
}

/// Cancel one Anvi-targeted ledger row; refuses other targets and reports a
/// missing id explicitly.
pub(crate) fn cancel_in_state(
    state: &SessionState,
    schedule_id: &str,
) -> Result<ScheduleCancelOutcome, String> {
    let existing = state.with_reader(|store| {
        schedule::list(store.raw()).map_err(|error| error.to_wire().to_string())
    })?;
    let Some(record) = existing.into_iter().find(|row| row.id == schedule_id) else {
        return Err(format!("未找到定时触发 {schedule_id}"));
    };
    if !is_anvi_target(&record) {
        return Err(format!(
            "schedule.cancel 只取消 Anvi 工作区定时触发；{schedule_id} 属于其他目标，已拒绝"
        ));
    }
    state.with_reader(|store| {
        schedule::remove(store.raw(), schedule_id)
            .map_err(|error| error.to_wire().to_string())
    })?;
    Ok(ScheduleCancelOutcome {
        schedule_id: schedule_id.to_string(),
        removed: true,
    })
}

// ───────────────────────── Host tool handlers ─────────────────────────

fn local_offset_minutes() -> i64 {
    if let Ok(raw) = std::env::var("ANVIL_UTC_OFFSET")
        && let Ok(value) = raw.parse::<i64>()
    {
        return value.clamp(-840, 840);
    }
    480
}

fn required_text<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("缺少字符串参数 {key}"))
}

fn optional_text<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(format!("参数 {key} 必须是字符串")),
    }
}

/// Derive the exact-minute cron expression for a one-shot `at` timestamp
/// (Unix epoch milliseconds) on the given local offset. Returns the expression,
/// the floored minute epoch seconds and the RFC 3339 next-run stamp.
fn cron_for_at(at_ms: i64, now_ms: i64, offset_minutes: i64) -> Result<(String, i64, String), String> {
    if at_ms < now_ms.saturating_add(MIN_AT_LEAD_MS) {
        return Err(format!(
            "schedule.create 的 at 必须在当前时间之后至少 {} 秒（给出 Unix 毫秒时间戳）",
            MIN_AT_LEAD_MS / 1_000
        ));
    }
    if at_ms > now_ms.saturating_add(MAX_AT_HORIZON_MS) {
        return Err("schedule.create 的 at 超出范围（最多未来 365 天；周期任务请用 cron）"
            .to_string());
    }
    let at_sec = at_ms.div_euclid(1_000);
    let minute_start = at_sec.div_euclid(60) * 60;
    let now_sec = now_ms.div_euclid(1_000);
    if minute_start <= now_sec {
        return Err("schedule.create 的 at 取整到分钟后已过期；请给出更晚的时间".to_string());
    }
    let local = minute_start + offset_minutes.saturating_mul(60);
    let days = local.div_euclid(86_400);
    let seconds = local.rem_euclid(86_400);
    let (_, month, day) = anvil_session::clock::civil_from_days(days);
    let hour = seconds / 3_600;
    let minute = (seconds % 3_600) / 60;
    let expression = format!("{minute} {hour} {day} {month} *");
    let cron = Cron::parse(&expression)
        .map_err(|error| format!("按 at 推导的 cron 无效：{error}"))?;
    match cron.next_after(now_sec, offset_minutes) {
        Some(stamp) if stamp == minute_start => Ok((expression, minute_start, anvil_session::clock::rfc3339(minute_start))),
        _ => Err("at 无法映射为合法的一次性触发（该日期在一年内不再触发）；请改用 cron".to_string()),
    }
}

/// Validate `schedule.create` arguments once for real and fake services.
pub(crate) fn parse_create_request(args: &Value, now_ms: i64) -> Result<ScheduleCreateRequest, String> {
    let title_raw = required_text(args, "title")?;
    if title_raw.trim().is_empty() {
        return Err("schedule.create 的 title 不能为空".to_string());
    }
    if title_raw.trim().chars().count() > MAX_SCHEDULE_TITLE_CHARS {
        return Err(format!(
            "schedule.create 的 title 超过 {MAX_SCHEDULE_TITLE_CHARS} 字符上限"
        ));
    }
    let title = store::clean_text(title_raw.trim(), MAX_SCHEDULE_TITLE_CHARS);
    if title.is_empty() {
        return Err("schedule.create 的 title 清洗后为空".to_string());
    }
    let prompt = match optional_text(args, "prompt")? {
        Some(raw) if !raw.trim().is_empty() => {
            if raw.trim().chars().count() > MAX_SCHEDULE_PROMPT_CHARS {
                return Err(format!(
                    "schedule.create 的 prompt 超过 {MAX_SCHEDULE_PROMPT_CHARS} 字符上限"
                ));
            }
            store::clean_text(raw.trim(), MAX_SCHEDULE_PROMPT_CHARS)
        }
        _ => title.clone(),
    };
    let cron = optional_text(args, "cron")?
        .map(|raw| raw.trim().to_string())
        .filter(|raw| !raw.is_empty());
    let at = match args.get("at") {
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) => Some(
            number
                .as_i64()
                .ok_or_else(|| "schedule.create 的 at 必须是整数（Unix 毫秒）".to_string())?,
        ),
        Some(_) => return Err("schedule.create 的 at 必须是整数（Unix 毫秒）".to_string()),
    };
    if cron.is_none() && at.is_none() {
        return Err("schedule.create 至少需要 cron 或 at 之一".to_string());
    }
    if cron.is_some() && at.is_some() {
        return Err("schedule.create 的 cron 与 at 只能给一个（周期用 cron，一次用 at）".to_string());
    }
    let offset = local_offset_minutes();
    let now_sec = now_ms.div_euclid(1_000);
    if let Some(cron_raw) = cron {
        if cron_raw.chars().count() > MAX_SCHEDULE_CRON_CHARS {
            return Err(format!(
                "schedule.create 的 cron 超过 {MAX_SCHEDULE_CRON_CHARS} 字符上限"
            ));
        }
        if cron_raw.chars().any(char::is_control) {
            return Err("schedule.create 的 cron 含控制字符".to_string());
        }
        let parsed = Cron::parse(&cron_raw)
            .map_err(|error| format!("schedule.create 的 cron 表达式无效：{error}"))?;
        let next = parsed.next_after(now_sec, offset).ok_or_else(|| {
            "schedule.create 的 cron 表达式在未来一年内不会触发".to_string()
        })?;
        return Ok(ScheduleCreateRequest {
            title,
            cron: cron_raw,
            prompt,
            one_shot: false,
            utc_offset_minutes: offset,
            next_run_at: anvil_session::clock::rfc3339(next),
        });
    }
    let at_ms = at.ok_or_else(|| "schedule.create 需要 cron 或 at".to_string())?;
    let (expression, _, next_run_at) = cron_for_at(at_ms, now_ms, offset)?;
    Ok(ScheduleCreateRequest {
        title,
        cron: expression,
        prompt,
        one_shot: true,
        utc_offset_minutes: offset,
        next_run_at,
    })
}

/// `schedule.*` entry used by `agent_loop::run_handler`.
pub(crate) fn handle_schedule_tool(
    superbot: &std::sync::Arc<Superbot>,
    name: &str,
    args: &Value,
    now_ms: i64,
) -> Result<HandlerOutput, String> {
    match name {
        "schedule.create" => {
            let request = parse_create_request(args, now_ms)?;
            let service = superbot.schedule_service();
            let view = service.create(&request)?;
            let value = schedule_view_value(&view);
            Ok(HandlerOutput::trusted(
                format!(
                    "已创建 Anvi 工作区定时触发 {}（cron={}，{}下次 {}；到点由现有 scheduler tick 触发）",
                    view.schedule_id,
                    view.cron,
                    if view.one_shot { "一次性，" } else { "" },
                    view.next_run_at
                ),
                Some(super::work_tools::bounded_json(&value, 8_000)),
            ))
        }
        "schedule.list" => {
            let service = superbot.schedule_service();
            let views: Vec<AnviScheduleView> =
                service.list()?.into_iter().take(MAX_LISTED_SCHEDULES).collect();
            let items: Vec<Value> = views.iter().map(schedule_view_value).collect();
            let value = json!({ "schedules": items, "count": items.len() });
            Ok(HandlerOutput::trusted(
                format!("Anvi 工作区定时触发 {} 个", items.len()),
                Some(super::work_tools::bounded_json(&value, 8_000)),
            ))
        }
        "schedule.cancel" => {
            let raw = required_text(args, "scheduleId")?.trim();
            if raw.is_empty()
                || raw.chars().count() > 128
                || raw.chars().any(char::is_control)
            {
                return Err("schedule.cancel 的 scheduleId 必须是 1..=128 个可打印字符"
                    .to_string());
            }
            let service = superbot.schedule_service();
            let outcome = service.cancel(raw)?;
            let value = json!({
                "scheduleId": outcome.schedule_id,
                "removed": outcome.removed,
            });
            Ok(HandlerOutput::trusted(
                format!("已取消定时触发 {}", outcome.schedule_id),
                Some(super::work_tools::bounded_json(&value, 4_000)),
            ))
        }
        other => Err(format!("未知 Schedule 工具 {other}")),
    }
}

fn schedule_view_value(view: &AnviScheduleView) -> Value {
    json!({
        "scheduleId": view.schedule_id,
        "title": view.title,
        "cron": view.cron,
        "promptSummary": view.prompt_summary,
        "enabled": view.enabled,
        "oneShot": view.one_shot,
        "nextRunAt": view.next_run_at,
    })
}

/// Scripted schedule seam for tests: records create/list/cancel calls so the
/// host loop (policy, audit, tool results, events) is exercised without any
/// Tauri/AppHandle or real session service.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct FakeScheduleService {
    created: std::sync::Mutex<Vec<ScheduleCreateRequest>>,
    rows: std::sync::Mutex<Vec<AnviScheduleView>>,
    cancelled: std::sync::Mutex<Vec<String>>,
    counter: std::sync::atomic::AtomicUsize,
}

#[cfg(test)]
impl FakeScheduleService {
    pub(crate) fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self::default())
    }

    pub(crate) fn created(&self) -> Vec<ScheduleCreateRequest> {
        self.created.lock().unwrap().clone()
    }

    pub(crate) fn cancelled(&self) -> Vec<String> {
        self.cancelled.lock().unwrap().clone()
    }

}

#[cfg(test)]
impl ScheduleService for FakeScheduleService {
    fn create(&self, request: &ScheduleCreateRequest) -> Result<AnviScheduleView, String> {
        self.created.lock().unwrap().push(request.clone());
        let id = format!(
            "sch-fake-{}",
            self.counter
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                + 1
        );
        let view = AnviScheduleView {
            schedule_id: id,
            title: request.title.clone(),
            cron: request.cron.clone(),
            prompt_summary: prompt_summary(&request.prompt),
            enabled: true,
            one_shot: request.one_shot,
            next_run_at: request.next_run_at.clone(),
        };
        self.rows.lock().unwrap().push(view.clone());
        Ok(view)
    }

    fn list(&self) -> Result<Vec<AnviScheduleView>, String> {
        Ok(self.rows.lock().unwrap().clone())
    }

    fn cancel(&self, schedule_id: &str) -> Result<ScheduleCancelOutcome, String> {
        self.cancelled.lock().unwrap().push(schedule_id.to_string());
        let mut rows = self.rows.lock().unwrap();
        if let Some(index) = rows.iter().position(|row| row.schedule_id == schedule_id) {
            rows.remove(index);
            return Ok(ScheduleCancelOutcome {
                schedule_id: schedule_id.to_string(),
                removed: true,
            });
        }
        Err(format!("未找到定时触发 {schedule_id}"))
    }
}

/// Test helper: validate a create request against a fixed wall clock.
#[cfg(test)]
pub(crate) fn parse_create_request_at(
    args: &Value,
    now_ms: i64,
) -> Result<ScheduleCreateRequest, String> {
    parse_create_request(args, now_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use anvil_session::schedule as ledger;

    fn temp_session(label: &str) -> (SessionState, std::path::PathBuf) {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "anvil-superbot-schedule-service-{label}-{}-{stamp}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp dir");
        let state = SessionState::new(
            root.join("sessions.sqlite"),
            root.join("state"),
            root.join("catalog.sqlite"),
        );
        (state, root)
    }

    fn fixed_now_ms() -> i64 {
        1_700_000_000_000
    }

    #[test]
    fn real_ledger_roundtrip_create_list_cancel_and_protect_normal_schedules() {
        let (state, root) = temp_session("roundtrip");
        let args = json!({
            "title": "每日周报",
            "cron": "0 9 * * *",
            "prompt": "汇总 workspace 文件，token=synthetic-secret-abc"
        });
        let request = parse_create_request_at(&args, fixed_now_ms()).expect("valid request");
        let view = create_in_state(&state, &request).expect("create");
        assert!(view.schedule_id.starts_with("sch-"), "{view:?}");
        assert!(!view.next_run_at.is_empty(), "{view:?}");
        assert!(!view.one_shot);
        assert_eq!(view.title, "每日周报");
        assert_eq!(view.cron, "0 9 * * *");
        assert!(
            !view.prompt_summary.contains("synthetic-secret-abc"),
            "{}",
            view.prompt_summary
        );
        assert!(view.prompt_summary.contains("token=***"), "{}", view.prompt_summary);

        // The row is a real ledger ScheduleRecord targeted at the Anvi wake path.
        let rows = state
            .with_reader(|store| ledger::list(store.raw()).map_err(|error| error.to_wire().to_string()))
            .expect("list ledger");
        let row = rows
            .iter()
            .find(|row| row.id == view.schedule_id)
            .expect("ledger row");
        assert_eq!(row.agent_id, "anvi");
        assert_eq!(row.agent_name, "Anvi");
        assert_eq!(row.output_target, ANVI_OUTPUT_TARGET);
        assert_eq!(row.prompt, "汇总 workspace 文件，token=synthetic-secret-abc");
        assert_eq!(row.next_run_at, view.next_run_at);

        // A normal (non-Anvi) schedule keeps its existing target and is never
        // listed or cancellable through the Anvi tool path.
        let normal_draft = ScheduleDraft {
            id: None,
            name: "普通任务".into(),
            cron: "30 8 * * 1".into(),
            time_zone: "Asia/Shanghai".into(),
            utc_offset_minutes: 480,
            agent_id: "agent-1".into(),
            prompt: "普通 agent 的提示".into(),
            permission: "medium".into(),
            output_target: "library".into(),
            ..Default::default()
        };
        let normal_target = ScheduleTarget {
            agent_id: "agent-1".into(),
            agent_name: "文档助手".into(),
            runtime_id: "pi".into(),
            model: "model-1".into(),
        };
        let normal = state
            .with_reader(|store| {
                ledger::save(store.raw(), &normal_draft, &normal_target)
                    .map_err(|error| error.to_wire().to_string())
            })
            .expect("save normal");
        assert!(!is_anvi_target(&normal));

        let listed = list_in_state(&state).expect("list");
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(listed[0].schedule_id, view.schedule_id);

        let refused = cancel_in_state(&state, &normal.id).expect_err("must refuse normal row");
        assert!(refused.contains("只取消 Anvi"), "{refused}");
        let still = state
            .with_reader(|store| ledger::list(store.raw()).map_err(|error| error.to_wire().to_string()))
            .expect("ledger");
        assert!(still.iter().any(|row| row.id == normal.id));

        let cancelled = cancel_in_state(&state, &view.schedule_id).expect("cancel anvi");
        assert!(cancelled.removed);
        let missing = cancel_in_state(&state, &view.schedule_id).expect_err("missing id");
        assert!(missing.contains("未找到"), "{missing}");
        let after = state
            .with_reader(|store| ledger::list(store.raw()).map_err(|error| error.to_wire().to_string()))
            .expect("ledger");
        assert!(!after.iter().any(|row| row.id == view.schedule_id));
        assert!(after.iter().any(|row| row.id == normal.id));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn one_shot_at_derives_real_cron_and_one_shot_marker() {
        let now = fixed_now_ms();
        // A round minute ~200 days after `now` (inside the bounded horizon).
        let at = ((now + 200 * 24 * 3600 * 1_000) / 60_000) * 60_000;
        let args = json!({
            "title": "提醒我复盘",
            "at": at,
            "prompt": "复盘本周计划"
        });
        let request = parse_create_request_at(&args, now).expect("valid at request");
        assert!(request.one_shot);
        assert!(!request.cron.is_empty());
        assert_eq!(request.next_run_at, anvil_session::clock::rfc3339(at / 1_000));
        let far = ((now + MAX_AT_HORIZON_MS - 120_000) / 60_000) * 60_000;
        let accepted = parse_create_request_at(&json!({ "title": "远期一次", "at": far }), now)
            .expect("horizon boundary is accepted");
        assert!(accepted.one_shot);
        let parsed = Cron::parse(&request.cron).expect("derived cron valid");
        assert_eq!(
            parsed.next_after(now / 1_000, request.utc_offset_minutes),
            Some(at / 1_000)
        );
        let (state, root) = temp_session("one-shot");
        let view = create_in_state(&state, &request).expect("create once");
        assert!(view.one_shot);
        let row = state
            .with_reader(|store| ledger::list(store.raw()).map_err(|error| error.to_wire().to_string()))
            .expect("ledger")
            .into_iter()
            .find(|row| row.id == view.schedule_id)
            .expect("row");
        assert_eq!(row.output_target, ANVI_ONCE_OUTPUT_TARGET);
        assert!(is_anvi_once(&row));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn invalid_cron_at_title_and_prompt_fail_closed() {
        let now = fixed_now_ms();
        for (args, expected) in [
            (json!({ "title": "只有标题" }), "至少需要 cron 或 at"),
            (
                json!({ "title": "双触发", "cron": "0 9 * * *", "at": now + 600_000 }),
                "只能给一个",
            ),
            (
                json!({ "title": "坏 cron", "cron": "not a cron" }),
                "cron 表达式无效",
            ),
            (
                json!({ "title": "过期 at", "at": now - 1_000 }),
                "Unix 毫秒时间戳",
            ),
            (
                json!({ "title": "太远 at", "at": now + MAX_AT_HORIZON_MS + 60_000 }),
                "超出范围",
            ),
            (json!({ "title": "   " }), "title 不能为空"),
            (json!({ "title": "x".repeat(300), "cron": "0 9 * * *" }), "超过"),
            (
                json!({ "title": "ok", "cron": "0 9 * * *", "prompt": "p".repeat(5_000) }),
                "prompt 超过",
            ),
        ] {
            let error = parse_create_request_at(&args, now).expect_err("must reject");
            assert!(error.contains(expected), "{error} should mention {expected}");
        }
        let too_soon = json!({ "title": "太近", "at": now + 5_000 });
        assert!(parse_create_request_at(&too_soon, now).is_err());
        // `\0` in a cron expression is rejected before parsing.
        let control = json!({ "title": "ctrl", "cron": "0 9 * * *\u{0}" });
        assert!(parse_create_request_at(&control, now).is_err());
    }

    #[test]
    fn fake_service_drives_handlers_without_any_ledger() {
        let fake = FakeScheduleService::new();
        let request = parse_create_request_at(
            &json!({ "title": "任务", "cron": "*/5 * * * *" }),
            fixed_now_ms(),
        )
        .expect("request");
        let view = fake.create(&request).expect("create");
        assert_eq!(view.schedule_id, "sch-fake-1");
        assert!(view.next_run_at.is_empty() == false || !request.next_run_at.is_empty());
        assert_eq!(fake.created().len(), 1);
        assert_eq!(fake.list().expect("list").len(), 1);
        assert!(fake.cancel("sch-fake-1").expect("cancel").removed);
        let missing = fake.cancel("sch-fake-1").expect_err("missing");
        assert!(missing.contains("未找到"), "{missing}");
    }
}
