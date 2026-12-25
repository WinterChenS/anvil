//! Schedules: cron-triggered sessions, and the runs they produced.
//!
//! The clock that fires a schedule lives in the host (one thread, one tick), but
//! every fact about a schedule is kept here, in the same SQLite file as the
//! conversations it starts. That matters for the page: "下次 明天 09:00" and
//! "昨天 09:00 成功 1m42s" have to come from something durable, and the run of a
//! schedule *is* a session — the occurrence row points at its session and run,
//! so the detail panel can open the exact conversation a fire produced.
//!
//! Cron is the Vixie five-field form (`minute hour day-of-month month
//! day-of-week`), with `*`, lists, ranges and steps. Day-of-month and
//! day-of-week follow the classic rule: when both are restricted, either one
//! matching is enough; when only one is restricted, that one decides.
//!
//! Time zones are stored as the UTC offset the user picked plus its label. The
//! ledger writes UTC, and an offset keeps "every day at 09:00 Asia/Shanghai"
//! exact without pulling a tz database into the binary; daylight-saving zones
//! are labelled with their offset at creation and can be edited.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::clock;
use crate::error::{Error, Result};

/// Makes ids unique when two schedules are created in the same millisecond.
static SCHEDULE_COUNTER: AtomicU64 = AtomicU64::new(0);

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS schedules (
    id                   TEXT PRIMARY KEY,
    name                 TEXT NOT NULL,
    cron                 TEXT NOT NULL,
    time_zone            TEXT NOT NULL DEFAULT '',
    utc_offset_minutes   INTEGER NOT NULL DEFAULT 0,
    agent_id             TEXT NOT NULL DEFAULT '',
    agent_name           TEXT NOT NULL DEFAULT '',
    runtime_id           TEXT NOT NULL DEFAULT '',
    model                TEXT NOT NULL DEFAULT '',
    prompt               TEXT NOT NULL,
    permission           TEXT NOT NULL DEFAULT 'medium',
    output_target        TEXT NOT NULL DEFAULT '',
    channel_id           TEXT NOT NULL DEFAULT '',
    channel_peer_key     TEXT NOT NULL DEFAULT '',
    notify_channel_id    TEXT NOT NULL DEFAULT '',
    notify_channel_peer_key TEXT NOT NULL DEFAULT '',
    enabled              INTEGER NOT NULL DEFAULT 1,
    last_run_at          TEXT NOT NULL DEFAULT '',
    last_status          TEXT NOT NULL DEFAULT '',
    last_duration_ms     INTEGER NOT NULL DEFAULT 0,
    next_run_at          TEXT NOT NULL DEFAULT '',
    consecutive_failures INTEGER NOT NULL DEFAULT 0,
    created_at           TEXT NOT NULL,
    updated_at           TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS schedule_occurrences (
    id           INTEGER PRIMARY KEY,
    schedule_id  TEXT NOT NULL,
    scheduled_at TEXT NOT NULL,
    state        TEXT NOT NULL,
    reason       TEXT NOT NULL DEFAULT '',
    session_id   TEXT NOT NULL DEFAULT '',
    run_id       TEXT NOT NULL DEFAULT '',
    started_at   TEXT NOT NULL DEFAULT '',
    finished_at  TEXT NOT NULL DEFAULT '',
    duration_ms  INTEGER NOT NULL DEFAULT 0,
    UNIQUE (schedule_id, scheduled_at)
);
CREATE INDEX IF NOT EXISTS schedule_occurrences_order
    ON schedule_occurrences (schedule_id, scheduled_at DESC);
"#;

/// Create the schedule tables on an existing ledger.
///
/// Adding tables to `store::prepare` would change the file for every read; this
/// keeps the migration scoped to the feature that needs it and safe to run on
/// every call.
pub fn ensure_schema(connection: &Connection) -> Result<()> {
    connection.execute_batch(SCHEMA)?;
    ensure_column(connection, "schedules", "channel_id", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(
        connection,
        "schedules",
        "channel_peer_key",
        "TEXT NOT NULL DEFAULT ''",
    )?;
    ensure_column(
        connection,
        "schedules",
        "notify_channel_id",
        "TEXT NOT NULL DEFAULT ''",
    )?;
    ensure_column(
        connection,
        "schedules",
        "notify_channel_peer_key",
        "TEXT NOT NULL DEFAULT ''",
    )?;
    Ok(())
}

/// Add a column to an existing table when it is missing.
fn ensure_column(
    connection: &Connection,
    table: &str,
    column: &str,
    declaration: &str,
) -> Result<()> {
    let mut statement = connection.prepare(&format!("PRAGMA table_info({table})"))?;
    let existing = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if existing.iter().any(|name| name == column) {
        return Ok(());
    }
    connection.execute_batch(&format!(
        "ALTER TABLE {table} ADD COLUMN {column} {declaration}"
    ))?;
    Ok(())
}

// ---- cron -----------------------------------------------------------------

/// A parsed five-field cron expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cron {
    minutes: Vec<u32>,
    hours: Vec<u32>,
    days: Vec<u32>,
    months: Vec<u32>,
    weekdays: Vec<u32>,
    day_restricted: bool,
    weekday_restricted: bool,
}

impl Cron {
    /// Parse `minute hour dom month dow`; `7` is accepted as Sunday.
    pub fn parse(expression: &str) -> Result<Self> {
        let fields: Vec<&str> = expression.split_whitespace().collect();
        if fields.len() != 5 {
            return Err(Error::Rejected(format!(
                "cron: expected five fields, got {}",
                fields.len()
            )));
        }
        let (minutes, _) = parse_field(fields[0], 0, 59)?;
        let (hours, _) = parse_field(fields[1], 0, 23)?;
        let (days, day_restricted) = parse_field(fields[2], 1, 31)?;
        let (months, _) = parse_field(fields[3], 1, 12)?;
        let (mut weekdays, weekday_restricted) = parse_field(fields[4], 0, 7)?;
        // Cron accepts both 0 and 7 for Sunday; normalise to 0 so matching has
        // one spelling.
        for weekday in &mut weekdays {
            if *weekday == 7 {
                *weekday = 0;
            }
        }
        weekdays.sort_unstable();
        weekdays.dedup();
        Ok(Self {
            minutes,
            hours,
            days,
            months,
            weekdays,
            day_restricted,
            weekday_restricted,
        })
    }

    fn day_matches(&self, day: u32, month: u32, weekday: u32) -> bool {
        if !self.months.contains(&month) {
            return false;
        }
        let dom = self.days.contains(&day);
        let dow = self.weekdays.contains(&weekday);
        match (self.day_restricted, self.weekday_restricted) {
            (false, false) => true,
            (true, false) => dom,
            (false, true) => dow,
            (true, true) => dom || dow,
        }
    }

    /// First minute strictly after `after_epoch`, as a UTC epoch second.
    ///
    /// `offset_minutes` is the schedule's own zone: the expression is read on
    /// that wall clock, then converted back to UTC. Returns `None` when nothing
    /// matches inside a year (e.g. `0 0 31 2 *`).
    #[must_use]
    pub fn next_after(&self, after_epoch: i64, offset_minutes: i64) -> Option<i64> {
        // Whole minutes only: firing mid-minute would make the recorded
        // `scheduled_at` depend on when the tick happened to run.
        let start = after_epoch.div_euclid(60) * 60 + 60;
        let shift = offset_minutes.saturating_mul(60);
        let horizon = 366 * 24 * 60;
        for step in 0..horizon {
            let stamp = start + step * 60;
            let local = stamp + shift;
            let days = local.div_euclid(86_400);
            let seconds = local.rem_euclid(86_400);
            let (year, month, day) = clock::civil_from_days(days);
            if year > 9999 {
                return None;
            }
            let hour = (seconds / 3_600) as u32;
            let minute = ((seconds % 3_600) / 60) as u32;
            let weekday = ((days + 4).rem_euclid(7)) as u32;
            if self.hours.contains(&hour)
                && self.minutes.contains(&minute)
                && self.day_matches(day, month, weekday)
            {
                return Some(stamp);
            }
        }
        None
    }
}

/// One field: `*`, `n`, `a-b`, a list of those, and an optional `/step`.
fn parse_field(text: &str, min: u32, max: u32) -> Result<(Vec<u32>, bool)> {
    let mut values = Vec::new();
    let mut restricted = false;
    for part in text.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(Error::Rejected(format!(
                "cron: empty field item in {text:?}"
            )));
        }
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => {
                let step: u32 = step
                    .parse()
                    .map_err(|_| Error::Rejected(format!("cron: bad step in {part:?}")))?;
                if step == 0 {
                    return Err(Error::Rejected("cron: step must be at least 1".into()));
                }
                (range, step)
            }
            None => (part, 1),
        };
        let (low, high) = if range == "*" {
            (min, max)
        } else if let Some((low, high)) = range.split_once('-') {
            let low: u32 = low
                .parse()
                .map_err(|_| Error::Rejected(format!("cron: bad range in {part:?}")))?;
            let high: u32 = high
                .parse()
                .map_err(|_| Error::Rejected(format!("cron: bad range in {part:?}")))?;
            (low, high)
        } else {
            let single: u32 = range
                .parse()
                .map_err(|_| Error::Rejected(format!("cron: bad value in {part:?}")))?;
            // `5/15` means "from 5 to the end, every 15", the same as Vixie cron.
            let high = if step > 1 { max } else { single };
            (single, high)
        };
        if low < min || high > max || low > high {
            return Err(Error::Rejected(format!(
                "cron: {part:?} is outside {min}-{max}"
            )));
        }
        if range != "*" {
            restricted = true;
        }
        let mut value = low;
        while value <= high {
            values.push(value);
            value += step;
        }
    }
    values.sort_unstable();
    values.dedup();
    if values.is_empty() {
        return Err(Error::Rejected(format!("cron: {text:?} matches nothing")));
    }
    Ok((values, restricted))
}

// ---- records --------------------------------------------------------------

/// One saved schedule, as the page renders it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRecord {
    pub id: String,
    pub name: String,
    pub cron: String,
    pub time_zone: String,
    pub utc_offset_minutes: i64,
    pub agent_id: String,
    pub agent_name: String,
    pub runtime_id: String,
    pub model: String,
    pub prompt: String,
    pub permission: String,
    pub output_target: String,
    #[serde(default)]
    pub channel_id: String,
    #[serde(default)]
    pub channel_peer_key: String,
    #[serde(default)]
    pub notify_channel_id: String,
    #[serde(default)]
    pub notify_channel_peer_key: String,
    pub enabled: bool,
    pub last_run_at: String,
    pub last_status: String,
    pub last_duration_ms: u64,
    pub next_run_at: String,
    pub consecutive_failures: u32,
    pub created_at: String,
    pub updated_at: String,
}

/// One fire of a schedule. `state` is `running`, `success`, `failed`,
/// `skipped` (the run was aborted) or `unknown` (the app died mid-run).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRun {
    pub schedule_id: String,
    pub scheduled_at: String,
    pub state: String,
    pub reason: String,
    pub session_id: String,
    pub run_id: String,
    pub started_at: String,
    pub finished_at: String,
    pub duration_ms: u64,
}

/// What the form sends. The agent's name, runtime and model are resolved by the
/// host from the catalog, so a renamed agent cannot leave a stale label here.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleDraft {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    pub cron: String,
    #[serde(default)]
    pub time_zone: String,
    #[serde(default)]
    pub utc_offset_minutes: i64,
    #[serde(default)]
    pub agent_id: String,
    pub prompt: String,
    #[serde(default)]
    pub permission: String,
    #[serde(default)]
    pub output_target: String,
    #[serde(default)]
    pub channel_id: String,
    #[serde(default)]
    pub channel_peer_key: String,
    #[serde(default)]
    pub notify_channel_id: String,
    #[serde(default)]
    pub notify_channel_peer_key: String,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_enabled() -> bool {
    true
}

/// The persona a draft runs as, read from the catalog by the caller.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScheduleTarget {
    pub agent_id: String,
    pub agent_name: String,
    pub runtime_id: String,
    pub model: String,
}

/// The page's whole payload.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleView {
    pub schedules: Vec<ScheduleRecord>,
    /// Five most recent runs per schedule, newest first.
    pub runs: Vec<ScheduleRun>,
    pub stats: ScheduleStats,
    /// Seven local days, oldest first.
    pub trend: Vec<ScheduleTrendPoint>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleStats {
    pub total: u64,
    pub enabled: u64,
    pub running: u64,
    pub today_runs: u64,
    pub week_runs: u64,
    pub week_failed: u64,
    /// `None` when no run finished in the window: "—", not "0%".
    pub success_rate: Option<f64>,
    pub avg_duration_ms: Option<u64>,
    pub next_run_at: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleTrendPoint {
    pub date: String,
    pub runs: u64,
    pub failed: u64,
}

/// One local day in the monthly calendar. Only days with at least one run are
/// listed; the page fills the rest of the month with zeros.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleDaySummary {
    pub date: String,
    pub total: u64,
    pub success: u64,
    pub failed: u64,
    pub skipped: u64,
    pub running: u64,
}

/// One run of any schedule on the selected day, including the schedule's name
/// so the timeline can label cross-task entries.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleCalendarRun {
    pub schedule_id: String,
    pub schedule_name: String,
    pub scheduled_at: String,
    pub state: String,
    pub reason: String,
    pub session_id: String,
    pub run_id: String,
    pub started_at: String,
    pub finished_at: String,
    pub duration_ms: u64,
}

/// The month grid plus the selected day's timeline.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleCalendar {
    pub month: String,
    pub day: String,
    pub days: Vec<ScheduleDaySummary>,
    pub runs: Vec<ScheduleCalendarRun>,
}

// ---- reads ----------------------------------------------------------------

const COLUMNS: &str = "id, name, cron, time_zone, utc_offset_minutes, agent_id, agent_name, \
     runtime_id, model, prompt, permission, output_target, channel_id, channel_peer_key, \
     notify_channel_id, notify_channel_peer_key, \
     enabled, last_run_at, last_status, last_duration_ms, next_run_at, consecutive_failures, \
     created_at, updated_at";

fn read_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduleRecord> {
    Ok(ScheduleRecord {
        id: row.get(0)?,
        name: row.get(1)?,
        cron: row.get(2)?,
        time_zone: row.get(3)?,
        utc_offset_minutes: row.get(4)?,
        agent_id: row.get(5)?,
        agent_name: row.get(6)?,
        runtime_id: row.get(7)?,
        model: row.get(8)?,
        prompt: row.get(9)?,
        permission: row.get(10)?,
        output_target: row.get(11)?,
        channel_id: row.get(12)?,
        channel_peer_key: row.get(13)?,
        notify_channel_id: row.get(14)?,
        notify_channel_peer_key: row.get(15)?,
        enabled: row.get::<_, i64>(16)? != 0,
        last_run_at: row.get(17)?,
        last_status: row.get(18)?,
        last_duration_ms: row.get::<_, i64>(19)?.max(0) as u64,
        next_run_at: row.get(20)?,
        consecutive_failures: row.get::<_, i64>(21)?.max(0) as u32,
        created_at: row.get(22)?,
        updated_at: row.get(23)?,
    })
}

/// A filesystem-safe folder name for a schedule.
///
/// A scheduled task is one task run many times, so every fire shares one folder
/// and that folder is named after the task — "每日站会纪要" rather than a fresh
/// session id per run. Names are user text, so this only removes what a folder
/// name cannot hold (`\ / : * ? " < > |`, control characters, a trailing dot or
/// space) and keeps everything else, including CJK. Windows device names are
/// escaped, and a name that sanitises to nothing falls back to `schedule`.
#[must_use]
pub fn directory_name(name: &str) -> String {
    const MAX_CHARS: usize = 60;
    let mut cleaned = String::with_capacity(name.len());
    let mut last_dash = false;
    for ch in name.trim().chars() {
        let safe = !(ch.is_control()
            || matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'));
        if safe && !ch.is_whitespace() {
            cleaned.push(ch);
            last_dash = false;
            continue;
        }
        // Whitespace and rejected characters both become one dash, so
        // "站会 纪要" and "站会:纪要" do not produce two different folders.
        if !last_dash && !cleaned.is_empty() {
            cleaned.push('-');
            last_dash = true;
        }
    }
    let trimmed = cleaned.trim_matches(|c| c == '-' || c == '.' || c == ' ');
    let mut out: String = trimmed.chars().take(MAX_CHARS).collect();
    // A trailing dot makes a folder Windows cannot create.
    out = out.trim_end_matches(|c| c == '.' || c == ' ').to_string();
    if out.is_empty() {
        out = "schedule".to_string();
    }
    // `CON`, `NUL`, `COM1`… are device names, not folders. Deviating the name
    // keeps the schedule usable instead of failing every fire.
    let stem = out
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        out.push_str("-task");
    }
    out
}

/// The directory this schedule's most recent fire ran in.
///
/// Read from the ledger instead of derived from the name every time, so
/// renaming a schedule keeps its files where they are instead of scattering
/// them across two folders. `None` means "never ran" (or a ledger without the
/// session tables yet).
pub fn last_workspace(connection: &Connection, schedule_id: &str) -> Result<Option<String>> {
    ensure_schema(connection)?;
    let prepared = connection.prepare(
        "SELECT s.project_path FROM schedule_occurrences o
           JOIN sessions s ON s.id = o.session_id
          WHERE o.schedule_id = ?1 AND o.session_id <> '' AND s.project_path <> ''
          ORDER BY o.scheduled_at DESC LIMIT 1",
    );
    // A ledger created before any session existed has no `sessions` table; that
    // is "nothing to reuse", not a failure of the fire.
    let Ok(mut statement) = prepared else {
        return Ok(None);
    };
    let found = statement
        .query_row(params![schedule_id], |row| row.get::<_, String>(0))
        .optional()?;
    Ok(found.filter(|path| !path.trim().is_empty()))
}

/// Every schedule, enabled ones first and by the time they will next run.
pub fn list(connection: &Connection) -> Result<Vec<ScheduleRecord>> {
    ensure_schema(connection)?;
    let mut statement = connection.prepare(&format!(
        "SELECT {COLUMNS} FROM schedules
         ORDER BY enabled DESC, next_run_at = '', next_run_at, name"
    ))?;
    let rows = statement.query_map([], read_record)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn get(connection: &Connection, id: &str) -> Result<Option<ScheduleRecord>> {
    let mut statement =
        connection.prepare(&format!("SELECT {COLUMNS} FROM schedules WHERE id = ?1"))?;
    Ok(statement.query_row(params![id], read_record).optional()?)
}

/// Occurrences of one schedule, newest first.
pub fn runs_for(
    connection: &Connection,
    schedule_id: &str,
    limit: usize,
) -> Result<Vec<ScheduleRun>> {
    ensure_schema(connection)?;
    let mut statement = connection.prepare(
        "SELECT schedule_id, scheduled_at, state, reason, session_id, run_id,
                started_at, finished_at, duration_ms
         FROM schedule_occurrences WHERE schedule_id = ?1
         ORDER BY scheduled_at DESC LIMIT ?2",
    )?;
    let rows = statement.query_map(params![schedule_id, limit as i64], |row| {
        Ok(ScheduleRun {
            schedule_id: row.get(0)?,
            scheduled_at: row.get(1)?,
            state: row.get(2)?,
            reason: row.get(3)?,
            session_id: row.get(4)?,
            run_id: row.get(5)?,
            started_at: row.get(6)?,
            finished_at: row.get(7)?,
            duration_ms: row.get::<_, i64>(8)?.max(0) as u64,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

// ---- writes ---------------------------------------------------------------

fn validate(draft: &ScheduleDraft) -> Result<Cron> {
    if draft.name.trim().is_empty() {
        return Err(Error::Rejected("schedule: name is required".into()));
    }
    if draft.prompt.trim().is_empty() {
        return Err(Error::Rejected("schedule: prompt is required".into()));
    }
    if draft.agent_id.trim().is_empty() {
        return Err(Error::Rejected("schedule: an agent is required".into()));
    }
    let permission = draft.permission.trim().to_ascii_lowercase();
    if !matches!(
        permission.as_str(),
        "" | "readonly" | "medium" | "high" | "full"
    ) {
        return Err(Error::Rejected(format!(
            "schedule: unknown permission {permission:?}"
        )));
    }
    if draft.output_target.trim().eq_ignore_ascii_case("im")
        && (draft.channel_id.trim().is_empty() || draft.channel_peer_key.trim().is_empty())
    {
        return Err(Error::Rejected(
            "output_target=im requires channel_id and channel_peer_key".into(),
        ));
    }
    let notify_channel = !draft.notify_channel_id.trim().is_empty();
    let notify_peer = !draft.notify_channel_peer_key.trim().is_empty();
    if notify_channel != notify_peer {
        return Err(Error::Rejected(
            "notify_channel_id and notify_channel_peer_key must be set together".into(),
        ));
    }
    Cron::parse(&draft.cron)
}

fn next_stamp(cron: &Cron, offset_minutes: i64, enabled: bool) -> Option<String> {
    if !enabled {
        return None;
    }
    cron.next_after(clock::unix_now(), offset_minutes)
        .map(clock::rfc3339)
}

/// Insert or update one schedule, returning the stored row.
pub fn save(
    connection: &Connection,
    draft: &ScheduleDraft,
    target: &ScheduleTarget,
) -> Result<ScheduleRecord> {
    ensure_schema(connection)?;
    let cron = validate(draft)?;
    let offset = draft.utc_offset_minutes.clamp(-840, 840);
    let now = clock::now_rfc3339();
    let id = match draft.id.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        Some(id) => {
            get(connection, id)?.ok_or_else(|| Error::NotFound(format!("schedule {id}")))?;
            id.to_string()
        }
        None => {
            let counter = SCHEDULE_COUNTER.fetch_add(1, Ordering::Relaxed);
            format!(
                "sch-{}-{}-{counter}",
                clock::unix_millis(),
                std::process::id()
            )
        }
    };
    let enabled = draft.enabled;
    let next = next_stamp(&cron, offset, enabled).unwrap_or_default();
    let permission = {
        let value = draft.permission.trim().to_ascii_lowercase();
        if value.is_empty() {
            "medium".to_string()
        } else {
            value
        }
    };
    connection.execute(
        "INSERT INTO schedules (
            id, name, cron, time_zone, utc_offset_minutes, agent_id, agent_name,
            runtime_id, model, prompt, permission, output_target, channel_id,
            channel_peer_key, notify_channel_id, notify_channel_peer_key,
            enabled, next_run_at, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?19)
         ON CONFLICT(id) DO UPDATE SET
            name = excluded.name,
            cron = excluded.cron,
            time_zone = excluded.time_zone,
            utc_offset_minutes = excluded.utc_offset_minutes,
            agent_id = excluded.agent_id,
            agent_name = excluded.agent_name,
            runtime_id = excluded.runtime_id,
            model = excluded.model,
            prompt = excluded.prompt,
            permission = excluded.permission,
            output_target = excluded.output_target,
            channel_id = excluded.channel_id,
            channel_peer_key = excluded.channel_peer_key,
            notify_channel_id = excluded.notify_channel_id,
            notify_channel_peer_key = excluded.notify_channel_peer_key,
            enabled = excluded.enabled,
            next_run_at = excluded.next_run_at,
            updated_at = excluded.updated_at",
        params![
            id,
            draft.name.trim(),
            draft.cron.trim(),
            draft.time_zone.trim(),
            offset,
            target.agent_id,
            target.agent_name,
            target.runtime_id,
            target.model,
            draft.prompt.trim(),
            permission,
            draft.output_target.trim(),
            draft.channel_id.trim(),
            draft.channel_peer_key.trim(),
            draft.notify_channel_id.trim(),
            draft.notify_channel_peer_key.trim(),
            i64::from(enabled),
            next,
            now,
        ],
    )?;
    get(connection, &id)?.ok_or_else(|| Error::Io("schedule: row vanished after write".into()))
}

/// Turn a schedule off or on; enabling recomputes the next fire from now.
pub fn set_enabled(connection: &Connection, id: &str, enabled: bool) -> Result<ScheduleRecord> {
    ensure_schema(connection)?;
    let record = get(connection, id)?.ok_or_else(|| Error::NotFound(format!("schedule {id}")))?;
    let cron = Cron::parse(&record.cron)?;
    let next = next_stamp(&cron, record.utc_offset_minutes, enabled).unwrap_or_default();
    connection.execute(
        "UPDATE schedules SET enabled = ?2, next_run_at = ?3, updated_at = ?4 WHERE id = ?1",
        params![id, i64::from(enabled), next, clock::now_rfc3339()],
    )?;
    get(connection, id)?.ok_or_else(|| Error::Io("schedule: row vanished after write".into()))
}

/// Remove one schedule and its occurrences.
pub fn remove(connection: &Connection, id: &str) -> Result<()> {
    ensure_schema(connection)?;
    let removed = connection.execute("DELETE FROM schedules WHERE id = ?1", params![id])?;
    if removed == 0 {
        return Err(Error::NotFound(format!("schedule {id}")));
    }
    connection.execute(
        "DELETE FROM schedule_occurrences WHERE schedule_id = ?1",
        params![id],
    )?;
    Ok(())
}

// ---- firing ---------------------------------------------------------------

/// Schedules whose next fire is due, oldest first.
pub fn due(connection: &Connection, now: &str) -> Result<Vec<ScheduleRecord>> {
    ensure_schema(connection)?;
    let mut statement = connection.prepare(&format!(
        "SELECT {COLUMNS} FROM schedules
         WHERE enabled = 1 AND next_run_at <> '' AND next_run_at <= ?1
         ORDER BY next_run_at LIMIT 8"
    ))?;
    let rows = statement.query_map(params![now], read_record)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Claim one scheduled instant for this process.
///
/// The occurrence's `(schedule_id, scheduled_at)` is unique, so a second tick —
/// or a second window — cannot start the same fire twice. On success the
/// schedule's next fire is moved forward in the same transaction, which is what
/// keeps a crash from producing an infinite catch-up loop.
pub fn claim(connection: &Connection, record: &ScheduleRecord, scheduled_at: &str) -> Result<bool> {
    ensure_schema(connection)?;
    let now = clock::now_rfc3339();
    let inserted = connection.execute(
        "INSERT INTO schedule_occurrences (schedule_id, scheduled_at, state, started_at)
         VALUES (?1, ?2, 'running', ?3)
         ON CONFLICT (schedule_id, scheduled_at) DO NOTHING",
        params![record.id, scheduled_at, now],
    )?;
    if inserted == 0 {
        // Already claimed. Still push the next fire forward, otherwise every
        // tick would keep retrying the same instant.
        advance(connection, record, scheduled_at)?;
        return Ok(false);
    }
    advance(connection, record, scheduled_at)?;
    Ok(true)
}

fn advance(connection: &Connection, record: &ScheduleRecord, scheduled_at: &str) -> Result<()> {
    let cron = Cron::parse(&record.cron)?;
    // `scheduled_at` is the instant being fired; the next one is computed from
    // its end so a long run cannot produce a burst of catch-up fires.
    let from = parse_stamp(scheduled_at).unwrap_or_else(clock::unix_now);
    let next = cron
        .next_after(from.max(clock::unix_now()), record.utc_offset_minutes)
        .map(clock::rfc3339)
        .unwrap_or_default();
    connection.execute(
        "UPDATE schedules SET next_run_at = ?2, last_run_at = ?3, updated_at = ?4 WHERE id = ?1",
        params![record.id, next, scheduled_at, clock::now_rfc3339()],
    )?;
    Ok(())
}

/// Record the end of one fire.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OccurrenceOutcome {
    pub state: String,
    pub reason: String,
    pub session_id: String,
    pub run_id: String,
    pub duration_ms: u64,
}

pub fn finish(
    connection: &Connection,
    schedule_id: &str,
    scheduled_at: &str,
    outcome: &OccurrenceOutcome,
) -> Result<()> {
    ensure_schema(connection)?;
    let now = clock::now_rfc3339();
    connection.execute(
        "UPDATE schedule_occurrences SET state = ?3, reason = ?4, session_id = ?5,
            run_id = ?6, finished_at = ?7, duration_ms = ?8
         WHERE schedule_id = ?1 AND scheduled_at = ?2",
        params![
            schedule_id,
            scheduled_at,
            outcome.state,
            outcome.reason,
            outcome.session_id,
            outcome.run_id,
            now,
            outcome.duration_ms as i64,
        ],
    )?;
    let failed = matches!(outcome.state.as_str(), "failed" | "unknown");
    connection.execute(
        "UPDATE schedules SET last_status = ?2, last_duration_ms = ?3,
            consecutive_failures = CASE WHEN ?4 THEN consecutive_failures + 1 ELSE 0 END,
            updated_at = ?5
         WHERE id = ?1",
        params![
            schedule_id,
            outcome.state,
            outcome.duration_ms as i64,
            i64::from(failed),
            now
        ],
    )?;
    Ok(())
}

/// A run that was `running` when the app last stopped has no known outcome.
pub fn reset_interrupted(connection: &Connection) -> Result<usize> {
    ensure_schema(connection)?;
    let changed = connection.execute(
        "UPDATE schedule_occurrences SET state = 'unknown', reason = 'the app stopped during this run',
            finished_at = ?1 WHERE state = 'running'",
        params![clock::now_rfc3339()],
    )?;
    Ok(changed)
}

/// Whether a fire of this schedule is still marked running.
pub fn is_running(connection: &Connection, schedule_id: &str) -> Result<bool> {
    ensure_schema(connection)?;
    let count: i64 = connection.query_row(
        "SELECT COUNT(*) FROM schedule_occurrences WHERE schedule_id = ?1 AND state = 'running'",
        params![schedule_id],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

fn parse_stamp(stamp: &str) -> Option<i64> {
    let (year, month, day) = clock::parse_ymd(stamp)?;
    let hour: i64 = stamp.get(11..13)?.parse().ok()?;
    let minute: i64 = stamp.get(14..16)?.parse().ok()?;
    let second: i64 = stamp.get(17..19)?.parse().ok()?;
    Some(clock::days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second)
}

fn parse_month(month: &str) -> Result<(i64, u32)> {
    let bytes = month.as_bytes();
    let valid_shape = bytes.len() == 7
        && bytes[4] == b'-'
        && bytes[..4].iter().all(|byte| byte.is_ascii_digit())
        && bytes[5..].iter().all(|byte| byte.is_ascii_digit());
    if !valid_shape {
        return Err(Error::Rejected(
            "schedule calendar: month must be YYYY-MM".into(),
        ));
    }
    let year: i64 = month[..4]
        .parse()
        .map_err(|_| Error::Rejected("schedule calendar: month must be YYYY-MM".into()))?;
    let month_number: u32 = month[5..]
        .parse()
        .map_err(|_| Error::Rejected("schedule calendar: month must be YYYY-MM".into()))?;
    if !(1..=12).contains(&month_number) {
        return Err(Error::Rejected(
            "schedule calendar: month must be YYYY-MM".into(),
        ));
    }
    Ok((year, month_number))
}

fn parse_calendar_day(day: &str) -> Option<(i64, u32, u32)> {
    let bytes = day.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes[..4].iter().all(|byte| byte.is_ascii_digit())
        || !bytes[5..7].iter().all(|byte| byte.is_ascii_digit())
        || !bytes[8..].iter().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let year: i64 = day[..4].parse().ok()?;
    let month: u32 = day[5..7].parse().ok()?;
    let day_of_month: u32 = day[8..].parse().ok()?;
    if !(1..=12).contains(&month)
        || day_of_month < 1
        || i64::from(day_of_month) > days_in_month(year, month)
    {
        return None;
    }
    Some((year, month, day_of_month))
}

fn days_in_month(year: i64, month: u32) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => 30,
    }
}

fn normalize_calendar_day(
    year: i64,
    month_number: u32,
    day: Option<&str>,
    offset_minutes: i64,
) -> String {
    if let Some(requested) = day {
        if let Some((requested_year, requested_month, _)) = parse_calendar_day(requested) {
            if requested_year == year && requested_month == month_number {
                return requested.to_string();
            }
        }
    }
    let today = clock::local_today(offset_minutes);
    if let Some((today_year, today_month, _)) = parse_calendar_day(&today) {
        if today_year == year && today_month == month_number {
            return today;
        }
    }
    format!("{year:04}-{month_number:02}-01")
}

// ---- the page's payload ---------------------------------------------------

/// Everything `/schedules` draws: rows, recent runs, stats and the 7-day trend.
pub fn view(connection: &Connection, utc_offset_minutes: i64) -> Result<ScheduleView> {
    let offset = utc_offset_minutes.clamp(-840, 840);
    let schedules = list(connection)?;
    let mut runs = Vec::new();
    for record in &schedules {
        runs.extend(runs_for(connection, &record.id, 5)?);
    }
    let today = clock::local_today(offset);
    let week_start = clock::shift_date(&today, -6).unwrap_or_else(|| today.clone());

    // Only the window is read; a year of history would be paged, not charted.
    let (start_year, start_month, start_day) =
        clock::parse_ymd(&week_start).unwrap_or((1970, 1, 1));
    let cutoff = clock::days_from_civil(start_year, start_month, start_day) * 86_400 - offset * 60;
    let mut statement = connection.prepare(
        "SELECT scheduled_at, state, started_at, duration_ms FROM schedule_occurrences
         WHERE started_at >= ?1",
    )?;
    let rows = statement.query_map(params![clock::rfc3339(cutoff)], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
        ))
    })?;

    let mut trend: Vec<ScheduleTrendPoint> = (0..7)
        .map(|index| ScheduleTrendPoint {
            date: clock::shift_date(&week_start, index).unwrap_or_default(),
            runs: 0,
            failed: 0,
        })
        .collect();
    let mut week_runs = 0u64;
    let mut week_failed = 0u64;
    let mut finished = 0u64;
    let mut completed = 0u64;
    let mut duration_total = 0u64;
    let mut duration_count = 0u64;
    for row in rows {
        let (scheduled_at, state, started_at, duration_ms) = row?;
        let date = clock::local_date(&started_at, offset)
            .or_else(|| clock::local_date(&scheduled_at, offset))
            .unwrap_or_default();
        if let Some(point) = trend.iter_mut().find(|point| point.date == date) {
            point.runs += 1;
            if matches!(state.as_str(), "failed" | "unknown") {
                point.failed += 1;
            }
        }
        week_runs += 1;
        if matches!(state.as_str(), "failed" | "unknown") {
            week_failed += 1;
        }
        if matches!(state.as_str(), "success" | "failed" | "unknown" | "skipped") {
            finished += 1;
        }
        if state == "success" {
            completed += 1;
            if duration_ms > 0 {
                duration_total += duration_ms.max(0) as u64;
                duration_count += 1;
            }
        }
    }

    let today_runs = trend
        .iter()
        .find(|point| point.date == today)
        .map(|point| point.runs)
        .unwrap_or(0);
    let stats = ScheduleStats {
        total: schedules.len() as u64,
        enabled: schedules.iter().filter(|row| row.enabled).count() as u64,
        running: schedules
            .iter()
            .filter(|row| row.last_status == "running")
            .count() as u64,
        today_runs,
        week_runs,
        week_failed,
        success_rate: (finished > 0)
            .then(|| (completed as f64) * 1000.0 / (finished as f64) / 10.0),
        avg_duration_ms: (duration_count > 0).then(|| duration_total / duration_count),
        next_run_at: schedules
            .iter()
            .filter(|row| row.enabled && !row.next_run_at.is_empty())
            .map(|row| row.next_run_at.clone())
            .min(),
    };
    Ok(ScheduleView {
        schedules,
        runs,
        stats,
        trend,
    })
}

/// The monthly calendar and the selected local day's runs.
///
/// Timestamps are filtered with a half-open UTC window derived from the
/// viewer's offset, then grouped by local date so a run just before midnight
/// UTC lands on the next local day. The selected day falls back to today when
/// the month contains it, otherwise the first of the month.
pub fn calendar(
    connection: &Connection,
    month: &str,
    day: Option<&str>,
    utc_offset_minutes: i64,
) -> Result<ScheduleCalendar> {
    let (year, month_number) = parse_month(month)?;
    ensure_schema(connection)?;
    let offset = utc_offset_minutes.clamp(-840, 840);
    let month = format!("{year:04}-{month_number:02}");
    let selected_day = normalize_calendar_day(year, month_number, day, offset);

    let month_start = clock::days_from_civil(year, i64::from(month_number), 1);
    let month_end = month_start + days_in_month(year, month_number);
    let offset_seconds = offset * 60;
    let lower = clock::rfc3339(month_start * 86_400 - offset_seconds);
    let upper = clock::rfc3339(month_end * 86_400 - offset_seconds);

    let mut statement = connection.prepare(
        "SELECT o.schedule_id, COALESCE(s.name, o.schedule_id), o.scheduled_at,
                o.state, o.reason, o.session_id, o.run_id, o.started_at,
                o.finished_at, o.duration_ms
         FROM schedule_occurrences o
         LEFT JOIN schedules s ON s.id = o.schedule_id
         WHERE COALESCE(NULLIF(o.started_at, ''), o.scheduled_at) >= ?1
           AND COALESCE(NULLIF(o.started_at, ''), o.scheduled_at) < ?2",
    )?;
    let rows = statement.query_map(params![lower, upper], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, String>(6)?,
            row.get::<_, String>(7)?,
            row.get::<_, String>(8)?,
            row.get::<_, i64>(9)?,
        ))
    })?;

    let mut summaries: BTreeMap<String, ScheduleDaySummary> = BTreeMap::new();
    let mut selected_runs: Vec<(String, ScheduleCalendarRun)> = Vec::new();
    for row in rows {
        let (
            schedule_id,
            schedule_name,
            scheduled_at,
            state,
            reason,
            session_id,
            run_id,
            started_at,
            finished_at,
            duration_ms,
        ) = row?;
        let stamp = if started_at.is_empty() {
            scheduled_at.as_str()
        } else {
            started_at.as_str()
        };
        let Some(date) = clock::local_date(stamp, offset) else {
            continue;
        };
        if date.len() != 10 || date.get(..7) != Some(month.as_str()) {
            continue;
        }
        let summary = summaries
            .entry(date.clone())
            .or_insert_with(|| ScheduleDaySummary {
                date: date.clone(),
                ..ScheduleDaySummary::default()
            });
        summary.total += 1;
        match state.as_str() {
            "success" => summary.success += 1,
            "failed" | "unknown" => summary.failed += 1,
            "skipped" => summary.skipped += 1,
            "running" => summary.running += 1,
            _ => {}
        }
        if date == selected_day {
            selected_runs.push((
                stamp.to_string(),
                ScheduleCalendarRun {
                    schedule_id,
                    schedule_name,
                    scheduled_at,
                    state,
                    reason,
                    session_id,
                    run_id,
                    started_at,
                    finished_at,
                    duration_ms: duration_ms.max(0) as u64,
                },
            ));
        }
    }

    selected_runs.sort_by(|(left_stamp, left), (right_stamp, right)| {
        right_stamp
            .cmp(left_stamp)
            .then_with(|| right.scheduled_at.cmp(&left.scheduled_at))
            .then_with(|| right.schedule_id.cmp(&left.schedule_id))
    });
    let runs = selected_runs
        .into_iter()
        .take(200)
        .map(|(_, run)| run)
        .collect();
    let days = summaries.into_values().collect();
    Ok(ScheduleCalendar {
        month,
        day: selected_day,
        days,
        runs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ledger() -> Connection {
        let connection = Connection::open_in_memory().expect("open");
        ensure_schema(&connection).expect("schema");
        connection
    }

    fn target() -> ScheduleTarget {
        ScheduleTarget {
            agent_id: "agent-1".into(),
            agent_name: "文档助手".into(),
            runtime_id: "pi".into(),
            model: "claude-haiku-4.5".into(),
        }
    }

    fn draft(id: Option<&str>, cron: &str) -> ScheduleDraft {
        ScheduleDraft {
            id: id.map(str::to_string),
            name: "每日站会纪要".into(),
            cron: cron.into(),
            time_zone: "Asia/Shanghai".into(),
            utc_offset_minutes: 480,
            agent_id: "agent-1".into(),
            prompt: "汇总今天的会议记录".into(),
            permission: "medium".into(),
            output_target: "library".into(),
            channel_id: String::new(),
            channel_peer_key: String::new(),
            notify_channel_id: String::new(),
            notify_channel_peer_key: String::new(),
            enabled: true,
        }
    }

    #[test]
    fn parses_lists_ranges_and_steps() {
        let cron = Cron::parse("0,30 9-18/3 * * 1-5").expect("parse");
        assert_eq!(cron.minutes, vec![0, 30]);
        assert_eq!(cron.hours, vec![9, 12, 15, 18]);
        assert_eq!(cron.weekdays, vec![1, 2, 3, 4, 5]);
        assert!(cron.day_restricted == false);
        assert!(cron.weekday_restricted);
    }

    #[test]
    fn rejects_expressions_it_cannot_honour() {
        assert!(Cron::parse("0 9 * *").is_err());
        assert!(Cron::parse("60 9 * * *").is_err());
        assert!(Cron::parse("0 9 * * 9").is_err());
        assert!(Cron::parse("*/0 9 * * *").is_err());
    }

    #[test]
    fn next_fire_lands_on_the_local_wall_clock() {
        // Friday 2026-11-20 00:30 UTC = 08:30 in +08:00. `0 9 * * 1-5` is the
        // next weekday at 09:00 local = 2026-11-20T01:00:00Z.
        let cron = Cron::parse("0 9 * * 1-5").expect("parse");
        let after = parse_stamp("2026-11-20T00:30:00Z").expect("stamp");
        let next = cron.next_after(after, 480).expect("next");
        assert_eq!(clock::rfc3339(next), "2026-11-20T01:00:00Z");
    }

    #[test]
    fn weekend_expression_skips_to_monday() {
        // Saturday 2026-11-21 10:00 local; weekdays only, so Monday 09:00.
        let cron = Cron::parse("0 9 * * 1-5").expect("parse");
        let after = parse_stamp("2026-11-21T02:00:00Z").expect("stamp");
        let next = cron.next_after(after, 480).expect("next");
        assert_eq!(clock::rfc3339(next), "2026-11-23T01:00:00Z");
    }

    #[test]
    fn sunday_may_be_written_as_seven() {
        let five = Cron::parse("0 10 * * 0").expect("parse");
        let seven = Cron::parse("0 10 * * 7").expect("parse");
        assert_eq!(five.weekdays, seven.weekdays);
    }

    #[test]
    fn day_and_weekday_are_either_when_both_restricted() {
        // `0 0 1 * 1` = the 1st of the month OR any Monday.
        let cron = Cron::parse("0 0 1 * 1").expect("parse");
        let monday = parse_stamp("2026-11-23T00:00:00Z").expect("stamp"); // Monday
        assert!(cron.next_after(monday, 0).is_some());
    }

    #[test]
    fn saves_updates_and_toggles() {
        let connection = ledger();
        let saved = save(&connection, &draft(None, "0 9 * * *"), &target()).expect("save");
        assert!(saved.id.starts_with("sch-"));
        assert_eq!(saved.agent_name, "文档助手");
        assert!(!saved.next_run_at.is_empty());

        let mut update = draft(Some(&saved.id), "30 18 * * 1-5");
        update.name = "竞品巡检".into();
        let updated = save(&connection, &update, &target()).expect("update");
        assert_eq!(updated.name, "竞品巡检");
        assert_eq!(updated.cron, "30 18 * * 1-5");
        assert_eq!(list(&connection).expect("list").len(), 1);

        let paused = set_enabled(&connection, &saved.id, false).expect("pause");
        assert!(!paused.enabled);
        assert!(paused.next_run_at.is_empty());

        remove(&connection, &saved.id).expect("remove");
        assert!(list(&connection).expect("list").is_empty());
    }

    #[test]
    fn saves_and_lists_notify_and_channel_targets() {
        let connection = ledger();
        let mut row = draft(None, "0 9 * * *");
        row.output_target = "im".into();
        row.channel_id = "ch_result".into();
        row.channel_peer_key = "staff-result".into();
        row.notify_channel_id = "ch_notify".into();
        row.notify_channel_peer_key = "staff-notify".into();
        let saved = save(&connection, &row, &target()).expect("save");
        assert_eq!(saved.output_target, "im");
        assert_eq!(saved.channel_id, "ch_result");
        assert_eq!(saved.channel_peer_key, "staff-result");
        assert_eq!(saved.notify_channel_id, "ch_notify");
        assert_eq!(saved.notify_channel_peer_key, "staff-notify");

        let rows = list(&connection).expect("list");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].output_target, "im");
        assert_eq!(rows[0].channel_id, "ch_result");
        assert_eq!(rows[0].channel_peer_key, "staff-result");
        assert_eq!(rows[0].notify_channel_id, "ch_notify");
        assert_eq!(rows[0].notify_channel_peer_key, "staff-notify");
    }

    #[test]
    fn a_folder_name_keeps_the_task_name_and_drops_what_a_path_cannot_hold() {
        // The task's own name is the folder, CJK included.
        assert_eq!(directory_name("每日站会纪要"), "每日站会纪要");
        assert_eq!(directory_name("站会 纪要"), "站会-纪要");
        assert_eq!(directory_name("notes/report: v2?"), "notes-report-v2");
        // Nothing usable left: still a folder name, never an empty path.
        assert_eq!(directory_name("  "), "schedule");
        assert_eq!(directory_name("***"), "schedule");
        // Windows device names are not folders.
        assert_eq!(directory_name("CON"), "CON-task");
        assert_eq!(directory_name("com1"), "com1-task");
        assert_eq!(directory_name("console"), "console");
        // A trailing dot or space makes a folder Windows refuses to create.
        assert_eq!(directory_name("trailing."), "trailing");
        assert_eq!(directory_name(&"长".repeat(80)).chars().count(), 60);
    }

    #[test]
    fn the_folder_of_a_schedule_is_the_folder_its_last_fire_used() {
        let connection = ledger();
        let saved = save(&connection, &draft(None, "0 9 * * *"), &target()).expect("save");
        // Never fired, and the session tables are not part of this fixture yet:
        // "nothing to reuse" rather than a failed fire.
        assert_eq!(last_workspace(&connection, &saved.id).expect("lookup"), None);

        connection
            .execute_batch(
                "CREATE TABLE sessions (id TEXT PRIMARY KEY, project_path TEXT NOT NULL DEFAULT '')",
            )
            .expect("sessions table");
        connection
            .execute(
                "INSERT INTO sessions (id, project_path) VALUES ('sess-1', 'D:/workspace/schedules/每日站会纪要')",
                [],
            )
            .expect("session row");
        let at = saved.next_run_at.clone();
        assert!(claim(&connection, &saved, &at).expect("claim"));
        finish(
            &connection,
            &saved.id,
            &at,
            &OccurrenceOutcome {
                state: "success".into(),
                reason: String::new(),
                session_id: "sess-1".into(),
                run_id: "run-1".into(),
                duration_ms: 10,
            },
        )
        .expect("finish");
        // The next fire reuses this, so a renamed schedule keeps its history.
        assert_eq!(
            last_workspace(&connection, &saved.id).expect("lookup").as_deref(),
            Some("D:/workspace/schedules/每日站会纪要")
        );
    }

    #[test]
    fn im_target_roundtrips_channel_and_peer_fields() {
        let connection = ledger();
        let mut row = draft(None, "0 9 * * *");
        row.output_target = "im".into();
        row.channel_id = " ch-1 ".into();
        row.channel_peer_key = " staff-1 ".into();
        let saved = save(&connection, &row, &target()).expect("save im schedule");
        assert_eq!(saved.output_target, "im");
        assert_eq!(saved.channel_id, "ch-1");
        assert_eq!(saved.channel_peer_key, "staff-1");
        let listed = list(&connection).expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].channel_id, "ch-1");
        assert_eq!(listed[0].channel_peer_key, "staff-1");
        let view = view(&connection, 480).expect("view");
        assert_eq!(view.schedules[0].channel_id, "ch-1");
        assert_eq!(view.schedules[0].channel_peer_key, "staff-1");

        let mut update = row.clone();
        update.id = Some(saved.id.clone());
        update.channel_id = "ch-2".into();
        update.channel_peer_key = "cid-2".into();
        let updated = save(&connection, &update, &target()).expect("update im schedule");
        assert_eq!(updated.channel_id, "ch-2");
        assert_eq!(updated.channel_peer_key, "cid-2");
        let wire = serde_json::to_value(&updated).expect("wire");
        assert_eq!(wire["channelId"], "ch-2");
        assert_eq!(wire["channelPeerKey"], "cid-2");
    }

    #[test]
    fn im_target_requires_channel_and_peer_while_other_targets_stay_unchanged() {
        let connection = ledger();
        for (index, target_name) in ["library", "inline", "mail"].into_iter().enumerate() {
            let mut row = draft(None, "0 9 * * *");
            row.name = format!("任务-{index}");
            row.output_target = target_name.into();
            assert!(
                save(&connection, &row, &target()).is_ok(),
                "non-im target {target_name} should not require channel fields"
            );
        }

        let mut missing_channel = draft(None, "0 9 * * *");
        missing_channel.output_target = "im".into();
        missing_channel.channel_peer_key = "staff-1".into();
        let error = save(&connection, &missing_channel, &target()).expect_err("missing channel");
        assert_eq!(error.code(), "rejected");
        assert!(error.to_string().contains("channel_id"), "{error}");

        let mut missing_peer = draft(None, "0 9 * * *");
        missing_peer.output_target = "im".into();
        missing_peer.channel_id = "ch-1".into();
        let error = save(&connection, &missing_peer, &target()).expect_err("missing peer");
        assert_eq!(error.code(), "rejected");
        assert!(error.to_string().contains("channel_peer_key"), "{error}");

        let mut blank_peer = missing_peer.clone();
        blank_peer.channel_peer_key = "   ".into();
        let error = save(&connection, &blank_peer, &target()).expect_err("blank peer");
        assert!(error.to_string().contains("channel_peer_key"), "{error}");

        let mut uppercase = draft(None, "0 9 * * *");
        uppercase.output_target = "IM".into();
        uppercase.channel_id = "ch-1".into();
        let error = save(&connection, &uppercase, &target()).expect_err("uppercase IM missing peer");
        assert_eq!(error.code(), "rejected");
    }

    #[test]
    fn old_ledger_is_migrated_with_channel_columns() {
        let connection = Connection::open_in_memory().expect("open");
        connection
            .execute_batch(
                "CREATE TABLE schedules (
                    id                   TEXT PRIMARY KEY,
                    name                 TEXT NOT NULL,
                    cron                 TEXT NOT NULL,
                    time_zone            TEXT NOT NULL DEFAULT '',
                    utc_offset_minutes   INTEGER NOT NULL DEFAULT 0,
                    agent_id             TEXT NOT NULL DEFAULT '',
                    agent_name           TEXT NOT NULL DEFAULT '',
                    runtime_id           TEXT NOT NULL DEFAULT '',
                    model                TEXT NOT NULL DEFAULT '',
                    prompt               TEXT NOT NULL,
                    permission           TEXT NOT NULL DEFAULT 'medium',
                    output_target        TEXT NOT NULL DEFAULT '',
                    enabled              INTEGER NOT NULL DEFAULT 1,
                    last_run_at          TEXT NOT NULL DEFAULT '',
                    last_status          TEXT NOT NULL DEFAULT '',
                    last_duration_ms     INTEGER NOT NULL DEFAULT 0,
                    next_run_at          TEXT NOT NULL DEFAULT '',
                    consecutive_failures INTEGER NOT NULL DEFAULT 0,
                    created_at           TEXT NOT NULL,
                    updated_at           TEXT NOT NULL
                );
                INSERT INTO schedules (id, name, cron, prompt, output_target, created_at, updated_at)
                VALUES ('sch-old', '旧任务', '0 9 * * *', '旧指令', 'library',
                        '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');",
            )
            .expect("old schema");
        ensure_schema(&connection).expect("migrate");
        ensure_schema(&connection).expect("migrate is idempotent");
        let rows = list(&connection).expect("list old rows");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "sch-old");
        assert_eq!(rows[0].output_target, "library");
        assert_eq!(rows[0].channel_id, "");
        assert_eq!(rows[0].channel_peer_key, "");
        assert_eq!(rows[0].notify_channel_id, "");
        assert_eq!(rows[0].notify_channel_peer_key, "");

        let mut update = draft(Some("sch-old"), "0 9 * * *");
        update.name = "旧任务".into();
        update.output_target = "im".into();
        update.channel_id = "ch-1".into();
        update.channel_peer_key = "staff-1".into();
        update.notify_channel_id = "ch-notify".into();
        update.notify_channel_peer_key = "peer-notify".into();
        let updated = save(&connection, &update, &target()).expect("update migrated row");
        assert_eq!(updated.channel_id, "ch-1");
        assert_eq!(updated.channel_peer_key, "staff-1");
        assert_eq!(updated.notify_channel_id, "ch-notify");
        assert_eq!(updated.notify_channel_peer_key, "peer-notify");
    }

    #[test]
    fn notify_target_roundtrips_and_must_be_paired() {
        let connection = ledger();
        let mut row = draft(None, "0 9 * * *");
        row.output_target = "library".into();
        row.notify_channel_id = " ch-notify ".into();
        row.notify_channel_peer_key = " staff-9 ".into();
        let saved = save(&connection, &row, &target()).expect("save notify schedule");
        assert_eq!(saved.output_target, "library");
        assert_eq!(saved.channel_id, "");
        assert_eq!(saved.notify_channel_id, "ch-notify");
        assert_eq!(saved.notify_channel_peer_key, "staff-9");
        let wire = serde_json::to_value(&saved).expect("wire");
        assert_eq!(wire["notifyChannelId"], "ch-notify");
        assert_eq!(wire["notifyChannelPeerKey"], "staff-9");

        let listed = list(&connection).expect("list");
        assert_eq!(listed[0].notify_channel_id, "ch-notify");
        assert_eq!(listed[0].notify_channel_peer_key, "staff-9");

        let mut update = row.clone();
        update.id = Some(saved.id.clone());
        update.notify_channel_id = "ch-next".into();
        update.notify_channel_peer_key = "cid-next".into();
        let updated = save(&connection, &update, &target()).expect("update notify schedule");
        assert_eq!(updated.notify_channel_id, "ch-next");
        assert_eq!(updated.notify_channel_peer_key, "cid-next");

        let mut only_channel = draft(None, "0 9 * * *");
        only_channel.notify_channel_id = "ch-only".into();
        let error = save(&connection, &only_channel, &target()).expect_err("missing notify peer");
        assert_eq!(error.code(), "rejected");
        assert!(error.to_string().contains("notify_channel"), "{error}");

        let mut only_peer = draft(None, "0 9 * * *");
        only_peer.notify_channel_peer_key = "peer-only".into();
        let error = save(&connection, &only_peer, &target()).expect_err("missing notify channel");
        assert_eq!(error.code(), "rejected");
        assert!(error.to_string().contains("notify_channel"), "{error}");

        let mut whitespace_peer = draft(None, "0 9 * * *");
        whitespace_peer.notify_channel_id = "ch-only".into();
        whitespace_peer.notify_channel_peer_key = "   ".into();
        let error = save(&connection, &whitespace_peer, &target()).expect_err("blank notify peer");
        assert_eq!(error.code(), "rejected");
    }

    #[test]
    fn rejects_an_empty_name_or_prompt() {
        let connection = ledger();
        let mut bad = draft(None, "0 9 * * *");
        bad.name = "  ".into();
        assert!(save(&connection, &bad, &target()).is_err());
        let mut bad = draft(None, "0 9 * * *");
        bad.prompt = String::new();
        assert!(save(&connection, &bad, &target()).is_err());
        assert!(list(&connection).expect("list").is_empty());
    }

    #[test]
    fn claim_is_idempotent_and_advances_the_next_fire() {
        let connection = ledger();
        let saved = save(&connection, &draft(None, "0 9 * * *"), &target()).expect("save");
        let at = saved.next_run_at.clone();
        assert!(claim(&connection, &saved, &at).expect("claim"));
        assert!(!claim(&connection, &saved, &at).expect("second claim"));
        let after = get(&connection, &saved.id).expect("get").expect("row");
        assert!(after.next_run_at > at);
        assert_eq!(after.last_run_at, at);
        assert_eq!(runs_for(&connection, &saved.id, 5).expect("runs").len(), 1);
    }

    #[test]
    fn finishing_records_the_run_and_the_failure_streak() {
        let connection = ledger();
        let saved = save(&connection, &draft(None, "0 9 * * *"), &target()).expect("save");
        let at = saved.next_run_at.clone();
        assert!(claim(&connection, &saved, &at).expect("claim"));
        finish(
            &connection,
            &saved.id,
            &at,
            &OccurrenceOutcome {
                state: "failed".into(),
                reason: "model refused".into(),
                session_id: "sess-1".into(),
                run_id: "run-1".into(),
                duration_ms: 4_200,
            },
        )
        .expect("finish");
        let after = get(&connection, &saved.id).expect("get").expect("row");
        assert_eq!(after.last_status, "failed");
        assert_eq!(after.last_duration_ms, 4_200);
        assert_eq!(after.consecutive_failures, 1);
        let runs = runs_for(&connection, &saved.id, 5).expect("runs");
        assert_eq!(runs[0].session_id, "sess-1");
        assert_eq!(runs[0].state, "failed");
        assert!(!is_running(&connection, &saved.id).expect("running"));
    }

    #[test]
    fn interrupted_runs_become_unknown_instead_of_running_forever() {
        let connection = ledger();
        let saved = save(&connection, &draft(None, "0 9 * * *"), &target()).expect("save");
        let at = saved.next_run_at.clone();
        assert!(claim(&connection, &saved, &at).expect("claim"));
        assert_eq!(reset_interrupted(&connection).expect("reset"), 1);
        let runs = runs_for(&connection, &saved.id, 5).expect("runs");
        assert_eq!(runs[0].state, "unknown");
    }

    #[test]
    fn view_counts_today_and_keeps_the_success_rate_honest() {
        let connection = ledger();
        let saved = save(&connection, &draft(None, "0 9 * * *"), &target()).expect("save");
        let today = clock::local_today(480);
        let stamp = format!("{today}T01:00:00Z");
        connection
            .execute(
                "INSERT INTO schedule_occurrences
                 (schedule_id, scheduled_at, state, started_at, finished_at, duration_ms)
                 VALUES (?1, ?2, 'success', ?2, ?2, 90000)",
                params![saved.id, stamp],
            )
            .expect("insert");
        let view = view(&connection, 480).expect("view");
        assert_eq!(view.schedules.len(), 1);
        assert_eq!(view.stats.today_runs, 1);
        assert_eq!(view.stats.success_rate, Some(100.0));
        assert_eq!(view.stats.avg_duration_ms, Some(90_000));
        assert_eq!(view.trend.len(), 7);
        assert_eq!(view.trend.last().expect("today").runs, 1);
        assert!(view.stats.next_run_at.is_some());
    }

    #[test]
    fn view_reports_no_rate_when_nothing_finished() {
        let connection = ledger();
        save(&connection, &draft(None, "0 9 * * *"), &target()).expect("save");
        let view = view(&connection, 480).expect("view");
        assert_eq!(view.schedules.len(), 1);
        assert_eq!(view.stats.success_rate, None);
        assert_eq!(view.stats.avg_duration_ms, None);
        assert_eq!(view.stats.today_runs, 0);
    }

    fn insert_occurrence(
        connection: &Connection,
        schedule_id: &str,
        scheduled_at: &str,
        state: &str,
    ) {
        connection
            .execute(
                "INSERT INTO schedule_occurrences
                 (schedule_id, scheduled_at, state, reason, session_id, run_id,
                  started_at, finished_at, duration_ms)
                 VALUES (?1, ?2, ?3, 'reason', 'sess', 'run', ?2, ?2, 1200)",
                params![schedule_id, scheduled_at, state],
            )
            .expect("insert occurrence");
    }

    #[test]
    fn calendar_is_empty_without_runs_and_normalizes_the_day() {
        let connection = ledger();
        let empty = calendar(&connection, "1999-02", None, 480).expect("empty calendar");
        assert_eq!(empty.month, "1999-02");
        assert_eq!(empty.day, "1999-02-01");
        assert!(empty.days.is_empty());
        assert!(empty.runs.is_empty());

        let explicit =
            calendar(&connection, "1999-02", Some("1999-02-15"), 480).expect("explicit day");
        assert_eq!(explicit.day, "1999-02-15");

        let today = clock::local_today(480);
        let current_month = today[..7].to_string();
        let current =
            calendar(&connection, &current_month, Some("not-a-day"), 480).expect("current month");
        assert_eq!(current.day, today);
    }

    #[test]
    fn calendar_uses_local_dates_and_a_half_open_month_window() {
        let connection = ledger();
        insert_occurrence(&connection, "sch-a", "2026-10-31T15:59:59Z", "success");
        insert_occurrence(&connection, "sch-a", "2026-10-31T16:00:00Z", "success");
        insert_occurrence(&connection, "sch-a", "2026-11-21T16:30:00Z", "success");
        insert_occurrence(&connection, "sch-a", "2026-11-30T15:59:59Z", "success");
        insert_occurrence(&connection, "sch-a", "2026-11-30T16:00:00Z", "success");

        let october = calendar(&connection, "2026-10", Some("2026-10-31"), 480)
            .expect("october");
        assert_eq!(october.days.len(), 1);
        assert_eq!(october.days[0].date, "2026-10-31");
        assert_eq!(october.days[0].total, 1);

        let november = calendar(&connection, "2026-11", Some("2026-11-22"), 480)
            .expect("november");
        let dates: Vec<&str> = november.days.iter().map(|day| day.date.as_str()).collect();
        assert_eq!(dates, vec!["2026-11-01", "2026-11-22", "2026-11-30"]);
        assert!(november.days.iter().all(|day| day.total == 1));
        assert!(november.days.iter().all(|day| day.date.starts_with("2026-11-")));
        assert_eq!(november.runs.len(), 1);
        assert_eq!(november.runs[0].scheduled_at, "2026-11-21T16:30:00Z");
    }

    #[test]
    fn calendar_counts_each_state_and_folds_unknown_into_failed() {
        let connection = ledger();
        insert_occurrence(&connection, "sch-a", "2026-11-10T01:00:00Z", "success");
        insert_occurrence(&connection, "sch-a", "2026-11-10T02:00:00Z", "failed");
        insert_occurrence(&connection, "sch-a", "2026-11-10T03:00:00Z", "unknown");
        insert_occurrence(&connection, "sch-a", "2026-11-10T04:00:00Z", "skipped");
        connection
            .execute(
                "INSERT INTO schedule_occurrences
                 (schedule_id, scheduled_at, state, started_at)
                 VALUES ('sch-a', '2026-11-10T05:00:00Z', 'running', '')",
                [],
            )
            .expect("insert running occurrence without started_at");

        let result = calendar(&connection, "2026-11", Some("2026-11-10"), 480).expect("calendar");
        assert_eq!(result.days.len(), 1);
        let day = &result.days[0];
        assert_eq!(day.date, "2026-11-10");
        assert_eq!(day.total, 5);
        assert_eq!(day.success, 1);
        assert_eq!(day.failed, 2);
        assert_eq!(day.skipped, 1);
        assert_eq!(day.running, 1);
    }

    #[test]
    fn calendar_selected_day_lists_cross_schedule_runs_newest_first_with_limit() {
        let connection = ledger();
        let mut first = draft(None, "0 9 * * *");
        first.name = "任务甲".into();
        let first = save(&connection, &first, &target()).expect("save first");
        let mut second = draft(None, "0 9 * * *");
        second.name = "任务乙".into();
        let second = save(&connection, &second, &target()).expect("save second");

        for index in 0..205 {
            let hour = index / 60;
            let minute = index % 60;
            let stamp = format!("2026-11-22T{hour:02}:{minute:02}:00Z");
            let schedule_id = if index % 2 == 0 {
                &first.id
            } else {
                &second.id
            };
            if index == 204 {
                connection
                    .execute(
                        "INSERT INTO schedule_occurrences
                         (schedule_id, scheduled_at, state, reason, session_id, run_id,
                          started_at, finished_at, duration_ms)
                         VALUES (?1, ?2, 'failed', 'boom', 'sess', 'run', ?2, ?2, 900)",
                        params![schedule_id, stamp],
                    )
                    .expect("insert failed run");
            } else {
                insert_occurrence(&connection, schedule_id, &stamp, "success");
            }
        }

        let result = calendar(&connection, "2026-11", Some("2026-11-22"), 0).expect("calendar");
        assert_eq!(result.runs.len(), 200);
        assert_eq!(result.runs[0].scheduled_at, "2026-11-22T03:24:00Z");
        assert_eq!(result.runs[0].state, "failed");
        assert_eq!(result.runs[0].reason, "boom");
        assert_eq!(result.runs[0].duration_ms, 900);
        assert_eq!(result.runs[0].schedule_id, first.id);
        assert_eq!(result.runs[0].schedule_name, "任务甲");
        assert!(result
            .runs
            .windows(2)
            .all(|pair| pair[0].scheduled_at >= pair[1].scheduled_at));
        let names: std::collections::BTreeSet<&str> = result
            .runs
            .iter()
            .map(|run| run.schedule_name.as_str())
            .collect();
        assert_eq!(
            names.into_iter().collect::<Vec<_>>(),
            vec!["任务乙", "任务甲"]
        );
        let day = result.days.iter().find(|day| day.date == "2026-11-22").expect("day");
        assert_eq!(day.total, 205);
        assert_eq!(day.failed, 1);
        assert_eq!(day.success, 204);
    }

    #[test]
    fn calendar_rejects_bad_months_and_keeps_the_selected_day_in_that_month() {
        let connection = ledger();
        for month in ["2026-13", "2026-00", "2026-1", "26-11", "abcd-ef", ""] {
            let error = calendar(&connection, month, None, 0).expect_err("bad month");
            assert_eq!(error.code(), "rejected");
            assert!(
                error.to_string().contains("schedule calendar: month must be YYYY-MM"),
                "{error}"
            );
        }

        let other_day =
            calendar(&connection, "1999-02", Some("1999-03-01"), 0).expect("other month day");
        assert_eq!(other_day.day, "1999-02-01");

        let impossible_day =
            calendar(&connection, "1999-02", Some("1999-02-30"), 0).expect("impossible day");
        assert_eq!(impossible_day.day, "1999-02-01");

        let same_month =
            calendar(&connection, "1999-02", Some("1999-02-15"), 0).expect("same month day");
        assert_eq!(same_month.day, "1999-02-15");
    }
}
