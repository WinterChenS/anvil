//! SUPERBOT-CORE host coordinator: one timeline, host-bound approvals, bounded
//! browser/action tasks and proactive follow-ups.
//!
//! The coordinator owns the state machine and persistence for the super Bot.
//! Models only propose structured operations; the host validates them, binds
//! prepared actions, and asks the trusted UI for approval. Everything is
//! disabled by default: until the user enables it, no Pi process starts, no
//! scheduler ticks run and no storage file is created.

pub mod host;

pub(crate) mod actions;
pub(crate) mod browser;
mod pi;
mod store;
pub(super) mod subagent;

#[cfg(test)]
mod boundary_tests;
#[cfg(test)]
mod gate_tests;
#[cfg(test)]
mod subagent_tests;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anvil_catalog::runtime::bundled::BundledPi;
use serde_json::{Map, Value, json};

use pi::Operation;
use store::{Config, Followed, Message, Pending, Persisted, Task};

/// Single approval lifetime, kept equal to the action layer's host TTL
/// (`actions/pending.rs::ACTION_TTL_MS`): five minutes. The IPC contract was
/// reconciled to this one value in SUPERBOT-GATE; when the host-issued prepared
/// payload carries `expiresAt`, the coordinator uses that value first.
pub(crate) const APPROVAL_TTL_MS: i64 = actions::ACTION_TTL_MS;

const MAX_QUEUED_USER: usize = 32;
const MAX_QUEUED_RESULTS: usize = 32;
const MAX_PROMPT_CHARS: usize = 36_000;
const MAX_TASK_DETAIL_CHARS: usize = 4_000;

/// Host side effects the coordinator drives. Production binds this to the
/// existing services; unit tests use a recorder and never touch a real
/// service, process or credential.
pub(crate) trait Backend: Send + Sync {
    fn catalog(&self) -> Value;
    fn context(&self, query: &str) -> Value;
    fn prepare(&self, name: &str, args: &Value) -> Result<Value, String>;
    fn execute(&self, prepared: &Value, approved: bool) -> Result<Value, String>;
    /// Execute one prepared action for a coordinator task; defaults to
    /// [`Backend::execute`] so existing backends keep their exact semantics.
    fn perform(&self, _task_id: &str, prepared: &Value, approved: bool) -> Result<Value, String> {
        self.execute(prepared, approved)
    }
    /// One host observation/wake tick for a generic subagent run.
    fn tick_subagent(&self, _task_id: &str, _run_id: &str) -> Result<SubagentTick, String> {
        Err("superbot: generic subagent observer is unavailable".to_string())
    }
    /// Explicit host cancel for one generic subagent task (stop/disable/exit).
    fn cancel_subagent(&self, _task_id: &str, _run_id: Option<&str>) -> Result<(), String> {
        Ok(())
    }
    fn browser_run(
        &self,
        goal: &str,
        control: &Receiver<Value>,
        progress: &mut dyn FnMut(Value),
    ) -> Result<Value, String>;
    fn emit_changed(&self);
    fn bundled_pi(&self) -> Result<Arc<BundledPi>, String>;
    fn any_chat_running(&self) -> bool;
    fn log(&self, line: &str);
}

/// One structured reasoning request.
#[derive(Debug, Clone)]
pub(crate) struct ReasonRequest {
    pub(crate) system: String,
    pub(crate) prompt: String,
}

/// Structured reasoning. Production runs the bundled Pi; tests script replies.
pub(crate) trait Reasoner: Send + Sync {
    fn reason(&self, request: &ReasonRequest) -> Result<String, String>;
}

/// One host observation result for a Super Bot generic subagent run.
#[derive(Debug, Clone)]
pub(crate) struct SubagentTick {
    pub terminal: bool,
    /// True only when the observer claimed the single host-wake ledger entry.
    pub delivered: bool,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone)]
struct QueuedInput {
    text: String,
    at: i64,
}

#[derive(Debug, Clone)]
struct ApprovalRecord {
    id: String,
    task_id: String,
    title: String,
    preview: String,
    expires_at: i64,
    prepared: Value,
}

struct Inner {
    config: Config,
    messages: Vec<Message>,
    tasks: Vec<Task>,
    pending: Vec<Pending>,
    followed: Vec<Followed>,
    last_followup_day: Option<String>,
    resolved_approvals: Vec<String>,
    seq: u64,
    // Runtime-only state; never persisted.
    approvals: Vec<ApprovalRecord>,
    browser_controls: HashMap<String, Sender<Value>>,
    queue_user: VecDeque<QueuedInput>,
    queue_result: VecDeque<QueuedInput>,
    in_reasoning: bool,
    executions_in_flight: usize,
    last_activity_ms: i64,
    last_observed_ms: i64,
}

impl Inner {
    fn from_persisted(persisted: Persisted, now: i64) -> Self {
        Self {
            config: persisted.config,
            messages: persisted.messages,
            tasks: persisted.tasks,
            pending: persisted.pending,
            followed: persisted.followed,
            last_followup_day: persisted.last_followup_day,
            resolved_approvals: persisted.resolved_approvals,
            seq: persisted.seq,
            approvals: Vec::new(),
            browser_controls: HashMap::new(),
            queue_user: VecDeque::new(),
            queue_result: VecDeque::new(),
            in_reasoning: false,
            executions_in_flight: 0,
            last_activity_ms: now,
            last_observed_ms: now,
        }
    }

    fn to_persisted(&self) -> Persisted {
        Persisted {
            config: self.config.clone(),
            messages: self.messages.clone(),
            tasks: self.tasks.clone(),
            pending: self.pending.clone(),
            followed: self.followed.clone(),
            last_followup_day: self.last_followup_day.clone(),
            resolved_approvals: self.resolved_approvals.clone(),
            seq: self.seq,
        }
    }

    fn bound(&mut self) {
        if self.messages.len() > store::MAX_MESSAGES {
            let drain = self.messages.len() - store::MAX_MESSAGES;
            self.messages.drain(0..drain);
        }
        if self.tasks.len() > store::MAX_TASKS {
            let drain = self.tasks.len() - store::MAX_TASKS;
            self.tasks.drain(0..drain);
        }
        if self.pending.len() > store::MAX_PENDING {
            let drain = self.pending.len() - store::MAX_PENDING;
            self.pending.drain(0..drain);
        }
        if self.followed.len() > store::MAX_FOLLOWED {
            self.followed.sort_by_key(|entry| entry.at);
            let drain = self.followed.len() - store::MAX_FOLLOWED;
            self.followed.drain(0..drain);
        }
        if self.resolved_approvals.len() > store::MAX_RESOLVED_APPROVALS {
            let drain = self.resolved_approvals.len() - store::MAX_RESOLVED_APPROVALS;
            self.resolved_approvals.drain(0..drain);
        }
        for message in &mut self.messages {
            message.text = store::truncate_chars(&message.text, store::MAX_TEXT_CHARS);
        }
    }

    fn next_id(&mut self, prefix: &str) -> String {
        self.seq = self.seq.saturating_add(1);
        format!("{prefix}-{}", self.seq)
    }

    fn busy(&self) -> bool {
        self.in_reasoning
            || !self.queue_user.is_empty()
            || !self.queue_result.is_empty()
            || self.executions_in_flight > 0
            || self
                .tasks
                .iter()
                .any(|task| matches!(task.status.as_str(), "queued" | "running"))
    }
}

struct PendingLaunch {
    task_id: String,
    goal: String,
    receiver: Receiver<Value>,
}

struct ExecuteJob {
    task_id: String,
    prepared: Value,
    at: i64,
}

/// Coordinator state shared by the worker, the IPC commands and the scheduler.
pub struct Superbot {
    data_dir: PathBuf,
    backend: Arc<dyn Backend>,
    reasoner: Arc<dyn Reasoner>,
    inner: Mutex<Inner>,
    wake_worker: Condvar,
    shutdown: AtomicBool,
    worker: Mutex<Option<JoinHandle<()>>>,
    executor: Mutex<Option<JoinHandle<()>>>,
    execute_tx: Mutex<Option<Sender<ExecuteJob>>>,
    browser_threads: Mutex<Vec<JoinHandle<()>>>,
    subagent_threads: Mutex<Vec<JoinHandle<()>>>,
}

impl Superbot {
    /// Build a coordinator from the isolated data directory. A missing, damaged
    /// or unwritable state file yields defaults and never stops the host.
    /// Restart marks every unfinished task failed and never replays it; pending
    /// approvals are memory-only and therefore gone after a restart.
    pub(crate) fn new(
        data_dir: PathBuf,
        backend: Arc<dyn Backend>,
        reasoner: Arc<dyn Reasoner>,
        now: i64,
    ) -> Arc<Self> {
        let (mut persisted, warning) = store::load(&data_dir);
        if let Some(warning) = warning {
            backend.log(&warning);
        }
        let mut interrupted = false;
        for task in &mut persisted.tasks {
            if !matches!(
                task.status.as_str(),
                "completed" | "failed" | "stopped" | "handoff"
            ) {
                task.status = "failed".to_string();
                task.detail = "interrupted by restart".to_string();
                interrupted = true;
            }
        }
        let inner = Inner::from_persisted(persisted, now);
        let superbot = Arc::new(Self {
            data_dir,
            backend,
            reasoner,
            inner: Mutex::new(inner),
            wake_worker: Condvar::new(),
            shutdown: AtomicBool::new(false),
            worker: Mutex::new(None),
            executor: Mutex::new(None),
            execute_tx: Mutex::new(None),
            browser_threads: Mutex::new(Vec::new()),
            subagent_threads: Mutex::new(Vec::new()),
        });
        if interrupted {
            let inner = superbot.lock();
            superbot.persist(&inner);
        }
        superbot.start_threads();
        superbot
    }

    fn start_threads(self: &Arc<Self>) {
        let (tx, rx) = mpsc::channel::<ExecuteJob>();
        *self
            .execute_tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(tx);
        let executor = Arc::clone(self);
        if let Ok(handle) = thread::Builder::new()
            .name("anvil-superbot-executor".to_string())
            .spawn(move || executor.executor_loop(rx))
        {
            *self
                .executor
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handle);
        }
        let worker = Arc::clone(self);
        if let Ok(handle) = thread::Builder::new()
            .name("anvil-superbot-worker".to_string())
            .spawn(move || worker.worker_loop())
        {
            *self
                .worker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handle);
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn persist(&self, inner: &Inner) {
        if let Err(error) = store::save(&self.data_dir, &inner.to_persisted()) {
            self.backend.log(&error);
        }
    }

    fn emit(&self) {
        self.backend.emit_changed();
    }

    // -----------------------------------------------------------------------
    // Public coordinator surface
    // -----------------------------------------------------------------------

    /// Current snapshot for the trusted UI. Never starts work or writes state.
    pub(crate) fn snapshot(&self, now: i64) -> Result<Value, String> {
        let (enabled, proactive, idle_minutes, busy, messages, tasks, approvals) = {
            let mut inner = self.lock();
            inner.approvals.retain(|approval| approval.expires_at > now);
            let approvals: Vec<Value> = inner
                .approvals
                .iter()
                .map(|approval| {
                    json!({
                        "id": approval.id,
                        "title": approval.title,
                        "preview": approval.preview,
                        "expiresAt": approval.expires_at,
                    })
                })
                .collect();
            (
                inner.config.enabled,
                inner.config.proactive,
                inner.config.idle_minutes,
                inner.busy(),
                inner.messages.clone(),
                inner.tasks.clone(),
                approvals,
            )
        };
        Ok(json!({
            "enabled": enabled,
            "proactive": proactive,
            "idleMinutes": idle_minutes,
            "busy": busy,
            "messages": messages,
            "tasks": tasks,
            "approvals": approvals,
            "capabilities": self.backend.catalog(),
        }))
    }

    /// Apply one UI command and return the latest snapshot.
    pub(crate) fn command(&self, request: Value, now: i64) -> Result<Value, String> {
        let object = request
            .as_object()
            .ok_or_else(|| "superbot: command 必须是 JSON 对象".to_string())?;
        let kind = object
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| "superbot: command 缺少字符串字段 type".to_string())?
            .to_string();
        match kind.as_str() {
            "configure" => self.command_configure(object, now),
            "send" => self.command_send(object, now),
            "steer" => self.command_steer(object, now),
            "stop" => self.command_stop(object, now),
            "handoff" => self.command_handoff(object, now),
            "decide" => self.command_decide(object, now),
            "activity" => self.command_activity(now),
            "visible" => self.command_visible(object, now),
            other => Err(format!("superbot: 未知 command 类型 {other}")),
        }
    }

    /// Proactive follow-up tick, driven by the host scheduler (or tests with a
    /// controlled clock). Returns the new `followup` message when it fired.
    pub(crate) fn tick(&self, now: i64, offset_minutes: i32) -> Result<Option<Value>, String> {
        {
            let mut inner = self.lock();
            if !inner.config.enabled || !inner.config.proactive {
                return Ok(None);
            }
            if now < inner.last_observed_ms {
                // Clock rollback: adopt the new time, do not burst reminders.
                inner.last_observed_ms = now;
                inner.last_activity_ms = now;
                return Ok(None);
            }
            inner.last_observed_ms = now;
            if now < inner.last_activity_ms {
                inner.last_activity_ms = now;
                return Ok(None);
            }
            if inner.busy() {
                return Ok(None);
            }
            let local_ms = now.saturating_add(i64::from(offset_minutes).saturating_mul(60_000));
            let local_hour = local_ms.rem_euclid(86_400_000) / 3_600_000;
            if !(8..22).contains(&local_hour) {
                return Ok(None);
            }
            let idle_ms = i64::from(inner.config.idle_minutes).saturating_mul(60_000);
            if now.saturating_sub(inner.last_activity_ms) < idle_ms {
                return Ok(None);
            }
            let local_days = local_ms.div_euclid(86_400_000);
            let (year, month, day) = anvil_session::clock::civil_from_days(local_days);
            let today = format!("{year:04}-{month:02}-{day:02}");
            if inner.last_followup_day.as_deref() == Some(today.as_str()) {
                return Ok(None);
            }
        }
        // The ordinary chat check opens the ledger reader; do it without the
        // coordinator lock, then revalidate the rest before generating.
        if self.backend.any_chat_running() {
            return Ok(None);
        }
        let message = {
            let mut inner = self.lock();
            if !inner.config.enabled || !inner.config.proactive || inner.busy() {
                return Ok(None);
            }
            let idle_ms = i64::from(inner.config.idle_minutes).saturating_mul(60_000);
            if now.saturating_sub(inner.last_activity_ms) < idle_ms {
                return Ok(None);
            }
            let local_ms = now.saturating_add(i64::from(offset_minutes).saturating_mul(60_000));
            let local_hour = local_ms.rem_euclid(86_400_000) / 3_600_000;
            if !(8..22).contains(&local_hour) {
                return Ok(None);
            }
            let local_days = local_ms.div_euclid(86_400_000);
            let (year, month, day) = anvil_session::clock::civil_from_days(local_days);
            let today = format!("{year:04}-{month:02}-{day:02}");
            if inner.last_followup_day.as_deref() == Some(today.as_str()) {
                return Ok(None);
            }
            let candidate = inner
                .pending
                .iter()
                .find(|item| {
                    !inner
                        .followed
                        .iter()
                        .any(|entry| entry.key == item.key)
                })
                .cloned();
            let Some(candidate) = candidate else {
                return Ok(None);
            };
            let id = inner.next_id("msg");
            let message = Message {
                id,
                role: "followup".to_string(),
                text: store::truncate_chars(&followup_text(&candidate), store::MAX_TEXT_CHARS),
                at: now,
            };
            inner.messages.push(message.clone());
            inner.followed.push(Followed {
                key: candidate.key.clone(),
                at: now,
            });
            inner.last_followup_day = Some(today);
            inner.bound();
            self.persist(&inner);
            message
        };
        self.emit();
        Ok(Some(serde_json::to_value(&message).unwrap_or_else(|_| json!({}))))
    }

    /// Stop all work and background threads. Called on host exit.
    pub fn shutdown(&self) {
        if self.shutdown.swap(true, Ordering::SeqCst) {
            return;
        }
        let subagent_cancels = {
            let mut inner = self.lock();
            let cancels = live_subagent_targets(&inner);
            if cancel_all_work(&mut inner) {
                self.persist(&inner);
            }
            cancels
        };
        for (task_id, run_id) in subagent_cancels {
            let _ = self.backend.cancel_subagent(&task_id, run_id.as_deref());
        }
        self.wake_worker.notify_all();
        let worker = self
            .worker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(worker) = worker {
            let _ = worker.join();
        }
        let execute_tx = self
            .execute_tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        drop(execute_tx);
        let executor = self
            .executor
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(executor) = executor {
            let _ = executor.join();
        }
        {
            let mut inner = self.lock();
            if cancel_browser_tasks(&mut inner) {
                self.persist(&inner);
            }
        }
        let browsers: Vec<JoinHandle<()>> = {
            let mut handles = self
                .browser_threads
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *handles)
        };
        for handle in browsers {
            let _ = handle.join();
        }
        let subagents: Vec<JoinHandle<()>> = {
            let mut handles = self
                .subagent_threads
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *handles)
        };
        for handle in subagents {
            let _ = handle.join();
        }
    }

    /// Whether the proactive scheduler has anything to do. Kept cheap so the
    /// host tick thread stays dormant while the feature is disabled.
    pub(crate) fn enabled_and_proactive(&self) -> bool {
        let inner = self.lock();
        inner.config.enabled && inner.config.proactive
    }

    // -----------------------------------------------------------------------
    // Commands
    // -----------------------------------------------------------------------

    fn command_configure(
        &self,
        object: &Map<String, Value>,
        now: i64,
    ) -> Result<Value, String> {
        let enabled = match object.get("enabled") {
            None => None,
            Some(value) => Some(
                value
                    .as_bool()
                    .ok_or_else(|| "superbot: enabled 必须是布尔值".to_string())?,
            ),
        };
        let proactive = match object.get("proactive") {
            None => None,
            Some(value) => Some(
                value
                    .as_bool()
                    .ok_or_else(|| "superbot: proactive 必须是布尔值".to_string())?,
            ),
        };
        let idle_minutes = match object.get("idleMinutes") {
            None => None,
            Some(value) => {
                let number = value
                    .as_u64()
                    .ok_or_else(|| "superbot: idleMinutes 必须是整数".to_string())?;
                if !(1..=1440).contains(&number) {
                    return Err("superbot: idleMinutes 必须在 1..=1440 之间".to_string());
                }
                Some(number as u32)
            }
        };
        let supplied = enabled.is_some() || proactive.is_some() || idle_minutes.is_some();
        let mut subagent_cancels: Vec<(String, Option<String>)> = Vec::new();
        {
            let mut inner = self.lock();
            if let Some(value) = enabled {
                inner.config.enabled = value;
            }
            if let Some(value) = proactive {
                inner.config.proactive = value;
            }
            if let Some(value) = idle_minutes {
                inner.config.idle_minutes = value;
            }
            inner.last_activity_ms = now;
            inner.last_observed_ms = now;
            if !inner.config.enabled {
                subagent_cancels = live_subagent_targets(&inner);
                cancel_all_work(&mut inner);
            }
            inner.bound();
            if supplied {
                self.persist(&inner);
            }
        }
        for (task_id, run_id) in subagent_cancels {
            let _ = self.backend.cancel_subagent(&task_id, run_id.as_deref());
        }
        if supplied {
            self.wake_worker.notify_all();
            self.emit();
        }
        self.snapshot(now)
    }

    fn command_send(&self, object: &Map<String, Value>, now: i64) -> Result<Value, String> {
        let raw = object
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| "superbot: send 缺少字符串字段 text".to_string())?;
        let text = store::clean_text(raw, store::MAX_TEXT_CHARS);
        if text.is_empty() {
            return Err("superbot: send 的 text 不能为空".to_string());
        }
        {
            let mut inner = self.lock();
            if !inner.config.enabled {
                return Err("superbot: 超级 Bot 未启用".to_string());
            }
            if inner.queue_user.len() >= MAX_QUEUED_USER {
                return Err("superbot: 待处理消息队列已满".to_string());
            }
            let id = inner.next_id("msg");
            inner.messages.push(Message {
                id,
                role: "user".to_string(),
                text: text.clone(),
                at: now,
            });
            inner.bound();
            inner.last_activity_ms = now;
            inner.last_observed_ms = now;
            inner.queue_user.push_back(QueuedInput { text, at: now });
            self.persist(&inner);
        }
        self.wake_worker.notify_all();
        self.emit();
        self.snapshot(now)
    }

    fn command_steer(&self, object: &Map<String, Value>, now: i64) -> Result<Value, String> {
        let task_id = required_string(object, "taskId")?;
        let text = store::clean_text(&required_string(object, "text")?, store::MAX_TEXT_CHARS);
        if text.is_empty() {
            return Err("superbot: steer 的 text 不能为空".to_string());
        }
        self.steer_task(&task_id, &text)?;
        self.emit();
        self.snapshot(now)
    }

    fn command_stop(&self, object: &Map<String, Value>, now: i64) -> Result<Value, String> {
        let task_id = match object.get("taskId") {
            None | Some(Value::Null) => None,
            Some(Value::String(value)) => {
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    return Err("superbot: stop 的 taskId 不能为空".to_string());
                }
                Some(trimmed.to_string())
            }
            Some(_) => return Err("superbot: stop 的 taskId 必须是字符串".to_string()),
        };
        self.stop_task(task_id.as_deref())?;
        self.snapshot(now)
    }

    fn command_handoff(&self, object: &Map<String, Value>, now: i64) -> Result<Value, String> {
        let task_id = required_string(object, "taskId")?;
        self.handoff_task(&task_id)?;
        self.snapshot(now)
    }

    fn command_decide(&self, object: &Map<String, Value>, now: i64) -> Result<Value, String> {
        let id = required_string(object, "id")?;
        let approve = object
            .get("approve")
            .and_then(Value::as_bool)
            .ok_or_else(|| "superbot: decide 缺少布尔字段 approve".to_string())?;
        let mut job: Option<ExecuteJob> = None;
        let mut outcome: Result<(), String> = Ok(());
        {
            let mut inner = self.lock();
            let Some(position) = inner.approvals.iter().position(|item| item.id == id) else {
                return Err(format!("superbot: 审批 {id} 不存在或已处理"));
            };
            let record = inner.approvals.remove(position);
            inner.resolved_approvals.push(record.id.clone());
            let task_status = inner
                .tasks
                .iter()
                .find(|task| task.id == record.task_id)
                .map(|task| task.status.clone());
            if now >= record.expires_at {
                if let Some(status) = task_status.as_deref()
                    && status == "awaiting_approval"
                    && let Some(task) =
                        inner.tasks.iter_mut().find(|task| task.id == record.task_id)
                {
                    task.status = "stopped".to_string();
                    task.detail = "审批已过期".to_string();
                }
                outcome = Err("superbot: 审批已过期".to_string());
            } else if task_status.as_deref() == Some("stopped") {
                outcome = Err("superbot: 任务已停止，审批失效".to_string());
            } else if !approve {
                if let Some(task) = inner.tasks.iter_mut().find(|task| task.id == record.task_id) {
                    if task.status == "awaiting_approval" {
                        task.status = "stopped".to_string();
                        task.detail = "用户拒绝".to_string();
                    }
                }
            } else {
                if let Some(task) = inner.tasks.iter_mut().find(|task| task.id == record.task_id) {
                    task.status = "running".to_string();
                    task.detail = "执行中".to_string();
                }
                inner.executions_in_flight = inner.executions_in_flight.saturating_add(1);
                job = Some(ExecuteJob {
                    task_id: record.task_id,
                    prepared: record.prepared,
                    at: now,
                });
            }
            inner.bound();
            self.persist(&inner);
        }
        if let Some(job) = job {
            let task_id = job.task_id.clone();
            let sender = self
                .execute_tx
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            let sent = match sender {
                Some(sender) => sender.send(job).is_ok(),
                None => false,
            };
            if !sent {
                let mut inner = self.lock();
                inner.executions_in_flight = inner.executions_in_flight.saturating_sub(1);
                if let Some(task) = inner.tasks.iter_mut().find(|task| task.id == task_id) {
                    task.status = "failed".to_string();
                    task.detail = "审批执行队列不可用".to_string();
                }
                self.persist(&inner);
                return Err("superbot: 审批执行队列不可用".to_string());
            }
        }
        self.emit();
        if let Err(error) = outcome {
            return Err(error);
        }
        self.snapshot(now)
    }

    fn command_activity(&self, now: i64) -> Result<Value, String> {
        {
            let mut inner = self.lock();
            if inner.config.enabled && inner.config.proactive {
                inner.last_activity_ms = now;
                inner.last_observed_ms = now;
            }
        }
        self.snapshot(now)
    }

    fn command_visible(&self, object: &Map<String, Value>, now: i64) -> Result<Value, String> {
        let visible = object
            .get("visible")
            .and_then(Value::as_bool)
            .ok_or_else(|| "superbot: visible 缺少布尔字段 visible".to_string())?;
        if !visible {
            let changed;
            {
                let mut inner = self.lock();
                changed = cancel_browser_tasks(&mut inner);
                if changed {
                    inner.bound();
                    self.persist(&inner);
                }
            }
            if changed {
                self.emit();
            }
        }
        self.snapshot(now)
    }

    // -----------------------------------------------------------------------
    // Worker, reasoning and plan application
    // -----------------------------------------------------------------------

    fn worker_loop(self: Arc<Self>) {
        loop {
            let input = {
                let mut inner = self.lock();
                loop {
                    if self.shutdown.load(Ordering::SeqCst) {
                        return;
                    }
                    if let Some(input) = inner.queue_user.pop_front() {
                        inner.in_reasoning = true;
                        break input;
                    }
                    if let Some(input) = inner.queue_result.pop_front() {
                        inner.in_reasoning = true;
                        break input;
                    }
                    inner = self
                        .wake_worker
                        .wait(inner)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
            };
            self.run_turn(&input);
            {
                let mut inner = self.lock();
                inner.in_reasoning = false;
            }
            self.wake_worker.notify_all();
            self.emit();
        }
    }

    fn executor_loop(self: Arc<Self>, receiver: Receiver<ExecuteJob>) {
        while let Ok(job) = receiver.recv() {
            let result = self.backend.perform(&job.task_id, &job.prepared, true);
            let subagent_result = result
                .as_ref()
                .ok()
                .filter(|value| {
                    value.get("kind").and_then(Value::as_str) == Some("subagent")
                })
                .cloned();
            if let Some(value) = subagent_result {
                self.finish_subagent_execution(&job.task_id, &value, job.at);
                self.wake_worker.notify_all();
                continue;
            }
            let (ok, detail) = match result {
                Ok(value) => (
                    true,
                    value
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or("已完成")
                        .to_string(),
                ),
                Err(error) => (false, error),
            };
            {
                let mut inner = self.lock();
                inner.executions_in_flight = inner.executions_in_flight.saturating_sub(1);
                if let Some(task) = inner.tasks.iter_mut().find(|task| task.id == job.task_id) {
                    if task.status != "stopped" {
                        task.status = if ok { "completed" } else { "failed" }.to_string();
                        task.detail =
                            store::truncate_chars(&detail, MAX_TASK_DETAIL_CHARS);
                    }
                }
                inner.bound();
                self.persist(&inner);
            }
            if !ok {
                self.append_message(
                    "system",
                    format!("superbot: 动作执行失败：{detail}"),
                    job.at,
                );
            }
            self.emit();
            self.wake_worker.notify_all();
        }
    }

    fn finish_subagent_execution(self: &Arc<Self>, task_id: &str, value: &Value, at: i64) {
        let mode = value.get("mode").and_then(Value::as_str).unwrap_or("");
        let state = value.get("state").and_then(Value::as_str).unwrap_or("");
        let ok = value.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let run_id = value
            .get("runId")
            .and_then(Value::as_str)
            .map(str::to_string);
        if mode == "async" && state == "started" {
            let Some(run_id) = run_id else {
                self.finish_subagent_task(
                    task_id,
                    false,
                    "generic subagent async start lacked a host run id".to_string(),
                    at,
                );
                return;
            };
            let (stopped, detail) = {
                let mut inner = self.lock();
                inner.executions_in_flight = inner.executions_in_flight.saturating_sub(1);
                let Some(task) = inner.tasks.iter_mut().find(|task| task.id == task_id) else {
                    inner.bound();
                    self.persist(&inner);
                    return;
                };
                if task.status == "stopped" {
                    (true, String::new())
                } else {
                    task.status = "running".to_string();
                    task.run_id = Some(run_id.clone());
                    task.detail = store::truncate_chars(
                        &format!(
                            "子代理运行中（{} {} {}，runId={run_id}）",
                            value.get("agent").and_then(Value::as_str).unwrap_or(""),
                            value.get("model").and_then(Value::as_str).unwrap_or(""),
                            value.get("thinking").and_then(Value::as_str).unwrap_or("")
                        ),
                        MAX_TASK_DETAIL_CHARS,
                    );
                    (false, task.detail.clone())
                }
            };
            {
                let mut inner = self.lock();
                inner.bound();
                self.persist(&inner);
            }
            let _ = detail;
            self.emit();
            if stopped {
                let _ = self.backend.cancel_subagent(task_id, Some(run_id.as_str()));
            } else {
                self.spawn_subagent_observer(task_id.to_string(), run_id);
            }
            return;
        }
        // Sync terminal result (also any unexpected non-started async reply).
        let text = value
            .get("text")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| value.get("error").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_default();
        let detail = value
            .get("summary")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| if ok { "已完成".to_string() } else { "失败".to_string() });
        let queued = if ok {
            if text.trim().is_empty() {
                detail.clone()
            } else {
                text.clone()
            }
        } else if text.trim().is_empty() {
            format!("失败：{detail}")
        } else {
            format!("失败：{text}")
        };
        let (stopped, title) = {
            let mut inner = self.lock();
            inner.executions_in_flight = inner.executions_in_flight.saturating_sub(1);
            let Some(task) = inner.tasks.iter_mut().find(|task| task.id == task_id) else {
                inner.bound();
                self.persist(&inner);
                return;
            };
            let title = task.title.clone();
            if task.status == "stopped" {
                inner.bound();
                self.persist(&inner);
                (true, title)
            } else {
                task.status = if ok { "completed" } else { "failed" }.to_string();
                task.detail = store::truncate_chars(&detail, MAX_TASK_DETAIL_CHARS);
                inner.bound();
                self.persist(&inner);
                (false, title)
            }
        };
        if !stopped {
            let mut inner = self.lock();
            if inner.queue_result.len() >= MAX_QUEUED_RESULTS {
                inner.queue_result.pop_front();
            }
            let payload = store::truncate_chars(
                &format!("子代理结果（{title}）：{queued}"),
                MAX_TASK_DETAIL_CHARS,
            );
            inner.queue_result.push_back(QueuedInput {
                text: payload,
                at,
            });
            inner.bound();
            self.persist(&inner);
        }
        self.emit();
        self.wake_worker.notify_all();
    }

    fn finish_subagent_task(&self, task_id: &str, ok: bool, detail: String, at: i64) {
        let queued = {
            let mut inner = self.lock();
            let title = {
                let Some(task) = inner.tasks.iter_mut().find(|task| task.id == task_id) else {
                    return;
                };
                if task.status == "stopped" {
                    return;
                }
                task.status = if ok { "completed" } else { "failed" }.to_string();
                task.detail = store::truncate_chars(&detail, MAX_TASK_DETAIL_CHARS);
                task.title.clone()
            };
            let body = if ok {
                if detail.trim().is_empty() {
                    "已完成".to_string()
                } else {
                    detail.clone()
                }
            } else if detail.trim().is_empty() {
                "子代理执行失败".to_string()
            } else {
                format!("失败：{detail}")
            };
            if inner.queue_result.len() >= MAX_QUEUED_RESULTS {
                inner.queue_result.pop_front();
            }
            let payload =
                store::truncate_chars(&format!("子代理结果（{title}）：{body}"), MAX_TASK_DETAIL_CHARS);
            inner.queue_result.push_back(QueuedInput {
                text: payload,
                at,
            });
            inner.bound();
            self.persist(&inner);
            true
        };
        let _ = queued;
        self.emit();
        self.wake_worker.notify_all();
    }

    fn spawn_subagent_observer(self: &Arc<Self>, task_id: String, run_id: String) {
        let backend = Arc::clone(&self.backend);
        let superbot = Arc::clone(self);
        let thread_task = task_id.clone();
        let thread_run = run_id.clone();
        let spawned = thread::Builder::new()
            .name(format!("anvil-superbot-subagent-{task_id}"))
            .spawn(move || {
                let mut errors = 0u32;
                loop {
                    if superbot.shutdown.load(Ordering::SeqCst) {
                        break;
                    }
                    {
                        let inner = superbot.lock();
                        if !inner.config.enabled {
                            break;
                        }
                        let Some(task) = inner.tasks.iter().find(|task| task.id == thread_task) else {
                            break;
                        };
                        if task.status != "running" {
                            break;
                        }
                    }
                    match backend.tick_subagent(&thread_task, &thread_run) {
                        Ok(tick) if tick.terminal => {
                            if tick.delivered {
                                superbot.finish_subagent_task(
                                    &thread_task,
                                    tick.ok,
                                    tick.detail,
                                    anvil_session::clock::unix_millis(),
                                );
                            }
                            break;
                        }
                        Ok(_) => {}
                        Err(error) => {
                            errors = errors.saturating_add(1);
                            if errors >= 3 {
                                superbot.finish_subagent_task(
                                    &thread_task,
                                    false,
                                    format!(
                                        "observer failed: {}",
                                        store::truncate_chars(&error, 300)
                                    ),
                                    anvil_session::clock::unix_millis(),
                                );
                                let _ = backend.cancel_subagent(&thread_task, Some(&thread_run));
                                break;
                            }
                        }
                    }
                    thread::sleep(Duration::from_millis(120));
                }
            });
        match spawned {
            Ok(handle) => {
                let mut handles = self
                    .subagent_threads
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                handles.retain(|handle| !handle.is_finished());
                handles.push(handle);
            }
            Err(error) => {
                self.finish_subagent_task(
                    &task_id,
                    false,
                    format!("observer failed to start: {error}"),
                    anvil_session::clock::unix_millis(),
                );
            }
        }
    }

    fn run_turn(self: &Arc<Self>, input: &QueuedInput) {
        let prompt = self.build_prompt(input);
        let request = ReasonRequest {
            system: pi::SYSTEM_PROMPT.to_string(),
            prompt,
        };
        match self.reasoner.reason(&request) {
            Ok(text) => self.apply_plan_text(&text, input.at),
            Err(error) => self.append_message(
                "system",
                format!("superbot: 模型推理失败：{error}"),
                input.at,
            ),
        }
    }

    fn build_prompt(&self, input: &QueuedInput) -> String {
        let (history, pending) = {
            let inner = self.lock();
            let history: Vec<Message> = inner
                .messages
                .iter()
                .rev()
                .take(12)
                .cloned()
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            (history, inner.pending.clone())
        };
        let context = self.backend.context(&input.text);
        let catalog = self.backend.catalog();
        let mut prompt = String::new();
        prompt.push_str("【当前输入】\n");
        prompt.push_str(&input.text);
        prompt.push_str("\n\n【最近时间线】\n");
        for message in &history {
            let label = match message.role.as_str() {
                "user" => "用户",
                "assistant" => "主 Bot",
                "followup" => "主动跟进",
                "system" => "系统",
                _ => "记录",
            };
            prompt.push_str(label);
            prompt.push('：');
            prompt.push_str(&store::truncate_chars(&message.text, 800));
            prompt.push('\n');
        }
        if !pending.is_empty() {
            prompt.push_str("\n【未决事项】\n");
            for item in &pending {
                prompt.push_str(&format!(
                    "- {}（id: {}）：{} {}\n",
                    item.title,
                    item.id,
                    store::truncate_chars(&item.background, 400),
                    store::truncate_chars(&item.next, 200)
                ));
            }
        }
        prompt.push_str("\n【可用能力】\n");
        prompt.push_str(&store::truncate_chars(
            &serde_json::to_string(&catalog).unwrap_or_default(),
            8_000,
        ));
        prompt.push_str("\n\n【相关记忆】\n");
        prompt.push_str(&store::truncate_chars(
            &serde_json::to_string(&context).unwrap_or_default(),
            4_000,
        ));
        store::truncate_chars(&prompt, MAX_PROMPT_CHARS)
    }

    fn apply_plan_text(self: &Arc<Self>, text: &str, at: i64) {
        {
            let inner = self.lock();
            if self.shutdown.load(Ordering::SeqCst) || !inner.config.enabled {
                return;
            }
        }
        let body = pi::strip_code_fence(text.trim());
        let value: Value = match serde_json::from_str(body) {
            Ok(value) => value,
            Err(error) => {
                self.append_message("system", format!("superbot: 模型输出无效：{error}"), at);
                return;
            }
        };
        let Some(object) = value.as_object() else {
            self.append_message("system", "superbot: 模型输出必须是 JSON 对象".to_string(), at);
            return;
        };
        let reply = match object.get("reply") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(text)) => store::clean_text(text, pi::MAX_REPLY_CHARS),
            Some(_) => {
                self.append_message("system", "superbot: reply 必须是字符串".to_string(), at);
                return;
            }
        };
        let operation_items: Vec<Value> = match object.get("operations") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => {
                if items.len() > pi::MAX_OPERATIONS {
                    self.append_message(
                        "system",
                        format!("superbot: operations 超过上限 {}", pi::MAX_OPERATIONS),
                        at,
                    );
                    return;
                }
                items.clone()
            }
            Some(_) => {
                self.append_message(
                    "system",
                    "superbot: operations 必须是数组".to_string(),
                    at,
                );
                return;
            }
        };
        if !reply.is_empty() {
            self.append_message("assistant", reply, at);
        }
        let mut operations: Vec<Operation> = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        for item in &operation_items {
            match pi::parse_operation(item) {
                Ok(operation) => operations.push(operation),
                Err(error) => errors.push(error),
            }
        }
        for error in errors {
            self.append_message("system", format!("superbot: 已忽略无效操作：{error}"), at);
        }
        self.apply_operations(operations, at);
    }

    fn apply_operations(self: &Arc<Self>, operations: Vec<Operation>, at: i64) {
        let mut launches: Vec<PendingLaunch> = Vec::new();
        for operation in operations {
            match operation {
                Operation::Action { name, args } => self.apply_action(&name, &args, at),
                Operation::Browser { title, goal } => {
                    let launch = self.create_browser_task(&title, &goal);
                    launches.push(launch);
                }
                Operation::Steer { task_id, text } => {
                    if let Err(error) = self.steer_task(&task_id, &text) {
                        self.append_message(
                            "system",
                            format!("superbot: 无法补充任务：{error}"),
                            at,
                        );
                    }
                }
                Operation::Stop { task_id } => {
                    if let Err(error) = self.stop_task(Some(&task_id)) {
                        self.append_message(
                            "system",
                            format!("superbot: 无法停止任务：{error}"),
                            at,
                        );
                    }
                }
                Operation::Pending {
                    title,
                    background,
                    options,
                    next,
                } => self.add_pending(title, background, options, next, at),
                Operation::ClearPending { id } => self.clear_pending(&id),
            }
        }
        for launch in launches {
            self.spawn_browser(launch);
        }
    }

    /// Lifetime of one approval card: prefer the host-issued `expiresAt` from
    /// `actions::prepare` (actual preparation wall clock) and fall back to the
    /// input timestamp for backends that do not report one.
    fn approval_expiry(prepared: &Value, at: i64) -> i64 {
        prepared
            .get("expiresAt")
            .and_then(Value::as_i64)
            .unwrap_or_else(|| at.saturating_add(APPROVAL_TTL_MS))
    }

    fn apply_action(&self, name: &str, args: &Value, at: i64) {
        if name == "dispatch_subagent" {
            let active = {
                let inner = self.lock();
                inner.tasks.iter().any(|task| {
                    task.kind == "subagent"
                        && matches!(task.status.as_str(), "queued" | "running" | "awaiting_approval")
                })
            };
            if active {
                self.append_message(
                    "system",
                    "superbot: 已有一个子代理任务在运行或等待确认，请先停止或等待它完成".to_string(),
                    at,
                );
                return;
            }
        }
        let prepared = match self.backend.prepare(name, args) {
            Ok(prepared) => prepared,
            Err(error) => {
                self.append_message(
                    "system",
                    format!("superbot: 动作 {name} 准备失败：{error}"),
                    at,
                );
                return;
            }
        };
        let requires_approval = prepared
            .get("requiresApproval")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let preview = prepared
            .get("preview")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let kind = if name == "dispatch_subagent" {
            "subagent"
        } else {
            "action"
        };
        let title = if name == "dispatch_subagent" {
            let args = prepared.get("args").and_then(Value::as_object);
            let agent = args
                .and_then(|map| map.get("agent"))
                .and_then(Value::as_str)
                .unwrap_or("scout");
            let mode = args
                .and_then(|map| map.get("mode"))
                .and_then(Value::as_str)
                .unwrap_or("");
            match args.and_then(|map| map.get("label")).and_then(Value::as_str) {
                Some(label) if !label.trim().is_empty() => {
                    format!("子代理：{}（{agent}/{mode}）", store::truncate_chars(label, 80))
                }
                _ => format!("子代理：{agent}（{mode}）"),
            }
        } else {
            format!("动作 {name}")
        };
        if requires_approval {
            let (task_id, approval_id) = {
                let mut inner = self.lock();
                let task_id = inner.next_id("task");
                inner.tasks.push(Task {
                    id: task_id.clone(),
                    kind: kind.to_string(),
                    title: title.clone(),
                    status: "awaiting_approval".to_string(),
                    detail: "等待用户确认".to_string(),
                    plan: None,
                    step: None,
                    tab_id: None,
                    run_id: None,
                });
                let approval_id = inner.next_id("ap");
                inner.approvals.push(ApprovalRecord {
                    id: approval_id.clone(),
                    task_id: task_id.clone(),
                    title: format!("确认动作：{name}"),
                    preview,
                    expires_at: Self::approval_expiry(&prepared, at),
                    prepared,
                });
                inner.bound();
                self.persist(&inner);
                (task_id, approval_id)
            };
            let _ = (task_id, approval_id);
            self.emit();
        } else {
            let task_id = {
                let mut inner = self.lock();
                let task_id = inner.next_id("task");
                inner.tasks.push(Task {
                    id: task_id.clone(),
                    kind: kind.to_string(),
                    title: title.clone(),
                    status: "running".to_string(),
                    detail: String::new(),
                    plan: None,
                    step: None,
                    tab_id: None,
                    run_id: None,
                });
                inner.bound();
                self.persist(&inner);
                task_id
            };
            self.emit();
            let result = self.backend.perform(&task_id, &prepared, false);
            self.finish_action_task(&task_id, result, at);
        }
    }

    fn finish_action_task(&self, task_id: &str, result: Result<Value, String>, at: i64) {
        let (ok, detail) = match result {
            Ok(value) => (
                true,
                value
                    .get("summary")
                    .and_then(Value::as_str)
                    .unwrap_or("已完成")
                    .to_string(),
            ),
            Err(error) => (false, error),
        };
        {
            let mut inner = self.lock();
            if let Some(task) = inner.tasks.iter_mut().find(|task| task.id == task_id) {
                if task.status != "stopped" {
                    task.status = if ok { "completed" } else { "failed" }.to_string();
                    task.detail = store::truncate_chars(&detail, MAX_TASK_DETAIL_CHARS);
                }
            }
            inner.bound();
            self.persist(&inner);
        }
        if !ok {
            self.append_message("system", format!("superbot: 动作执行失败：{detail}"), at);
        }
        self.emit();
    }

    fn add_pending(
        &self,
        title: String,
        background: String,
        options: Vec<String>,
        next: String,
        at: i64,
    ) {
        let changed = {
            let mut inner = self.lock();
            let key = store::pending_key(&title, &background);
            if let Some(existing) = inner.pending.iter_mut().find(|item| item.key == key) {
                existing.title = title;
                existing.background = background;
                existing.options = options;
                existing.next = next;
                existing.at = at;
            } else {
                let id = inner.next_id("pending");
                inner.pending.push(Pending {
                    id,
                    key,
                    title,
                    background,
                    options,
                    next,
                    at,
                });
            }
            inner.bound();
            self.persist(&inner);
            true
        };
        if changed {
            self.emit();
        }
    }

    fn clear_pending(&self, id: &str) {
        let changed = {
            let mut inner = self.lock();
            let before = inner.pending.len();
            inner.pending.retain(|item| item.id != id);
            let changed = inner.pending.len() != before;
            if changed {
                inner.bound();
                self.persist(&inner);
            }
            changed
        };
        if changed {
            self.emit();
        }
    }

    // -----------------------------------------------------------------------
    // Task control
    // -----------------------------------------------------------------------

    fn create_browser_task(&self, title: &str, goal: &str) -> PendingLaunch {
        let (sender, receiver) = mpsc::channel::<Value>();
        let task_id = {
            let mut inner = self.lock();
            let task_id = inner.next_id("task");
            inner.tasks.push(Task {
                id: task_id.clone(),
                kind: "browser".to_string(),
                title: title.to_string(),
                status: "queued".to_string(),
                detail: String::new(),
                plan: None,
                step: None,
                tab_id: None,
                run_id: None,
            });
            inner.browser_controls.insert(task_id.clone(), sender);
            inner.bound();
            self.persist(&inner);
            task_id
        };
        self.emit();
        PendingLaunch {
            task_id,
            goal: goal.to_string(),
            receiver,
        }
    }

    fn spawn_browser(self: &Arc<Self>, launch: PendingLaunch) {
        let backend = Arc::clone(&self.backend);
        let superbot = Arc::clone(self);
        let task_id = launch.task_id.clone();
        let goal = launch.goal.clone();
        let receiver = launch.receiver;
        let thread_task = task_id.clone();
        let spawned = thread::Builder::new()
            .name(format!("anvil-superbot-browser-{task_id}"))
            .spawn(move || {
                superbot.mark_browser_running(&thread_task);
                let result = {
                    let mut progress = |value: Value| {
                        superbot.apply_browser_progress(&thread_task, &value);
                    };
                    backend.browser_run(&goal, &receiver, &mut progress)
                };
                superbot.finish_browser_task(&thread_task, result);
            });
        match spawned {
            Ok(handle) => {
                let mut handles = self
                    .browser_threads
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                handles.retain(|handle| !handle.is_finished());
                handles.push(handle);
            }
            Err(error) => {
                let mut inner = self.lock();
                if let Some(task) = inner.tasks.iter_mut().find(|task| task.id == task_id) {
                    task.status = "failed".to_string();
                    task.detail = format!("browser worker failed to start: {error}");
                }
                inner.browser_controls.remove(&task_id);
                self.persist(&inner);
                drop(inner);
                self.emit();
            }
        }
    }

    fn mark_browser_running(&self, task_id: &str) {
        let changed = {
            let mut inner = self.lock();
            let mut changed = false;
            if let Some(task) = inner.tasks.iter_mut().find(|task| task.id == task_id) {
                if task.status == "queued" {
                    task.status = "running".to_string();
                    changed = true;
                }
            }
            if changed {
                self.persist(&inner);
            }
            changed
        };
        if changed {
            self.emit();
        }
    }

    fn apply_browser_progress(&self, task_id: &str, update: &Value) {
        let changed = {
            let mut inner = self.lock();
            let Some(task) = inner.tasks.iter_mut().find(|task| task.id == task_id) else {
                return;
            };
            if task.kind != "browser" || task.status == "stopped" {
                return;
            }
            if let Some(status) = update.get("status").and_then(Value::as_str) {
                if !status.trim().is_empty() {
                    task.status = store::clean_text(status, 40);
                }
            }
            if let Some(detail) = update.get("detail").and_then(Value::as_str) {
                task.detail = store::truncate_chars(detail, MAX_TASK_DETAIL_CHARS);
            }
            if let Some(plan) = update.get("plan").and_then(Value::as_array) {
                task.plan = Some(
                    plan.iter()
                        .filter_map(Value::as_str)
                        .map(|step| store::truncate_chars(step.trim(), 400))
                        .filter(|step| !step.is_empty())
                        .take(24)
                        .collect(),
                );
            }
            if let Some(step) = update.get("step").and_then(Value::as_u64) {
                task.step = Some(step.min(u32::MAX as u64) as u32);
            }
            if let Some(tab_id) = update.get("tabId").and_then(Value::as_str) {
                task.tab_id = Some(store::truncate_chars(tab_id, 200));
            }
            self.persist(&inner);
            true
        };
        if changed {
            self.emit();
        }
    }

    fn finish_browser_task(&self, task_id: &str, result: Result<Value, String>) {
        let mut wake = false;
        {
            let mut inner = self.lock();
            inner.browser_controls.remove(task_id);
            let Some(index) = inner.tasks.iter().position(|task| task.id == task_id) else {
                return;
            };
            if inner.tasks[index].status == "stopped" {
                // A stopped run is never resurrected and its late result never
                // reaches the main Bot.
                return;
            }
            let title = inner.tasks[index].title.clone();
            let mut queued_text: Option<String> = None;
            match result {
                Ok(value) => {
                    let handoff = value.get("handoff").and_then(Value::as_bool) == Some(true);
                    let summary = value
                        .get("summary")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or_default();
                    if handoff {
                        inner.tasks[index].status = "handoff".to_string();
                        inner.tasks[index].detail = if summary.is_empty() {
                            "已交由用户接管".to_string()
                        } else {
                            store::truncate_chars(summary, MAX_TASK_DETAIL_CHARS)
                        };
                    } else {
                        let summary_text = if summary.is_empty() {
                            "已完成".to_string()
                        } else {
                            summary.to_string()
                        };
                        inner.tasks[index].status = "completed".to_string();
                        inner.tasks[index].detail =
                            store::truncate_chars(&summary_text, MAX_TASK_DETAIL_CHARS);
                        queued_text = Some(format!("子任务结果（{title}）：{summary_text}"));
                    }
                }
                Err(error) => {
                    inner.tasks[index].status = "failed".to_string();
                    inner.tasks[index].detail =
                        store::truncate_chars(&error, MAX_TASK_DETAIL_CHARS);
                }
            }
            if let Some(text) = queued_text {
                if inner.queue_result.len() >= MAX_QUEUED_RESULTS {
                    inner.queue_result.pop_front();
                }
                let at = inner.last_observed_ms;
                inner.queue_result.push_back(QueuedInput { text, at });
                wake = true;
            }
            inner.bound();
            self.persist(&inner);
        }
        self.emit();
        if wake {
            self.wake_worker.notify_all();
        }
    }

    fn steer_task(&self, task_id: &str, text: &str) -> Result<(), String> {
        let sender = {
            let inner = self.lock();
            validate_live_browser(&inner, task_id)?;
            inner
                .browser_controls
                .get(task_id)
                .cloned()
                .ok_or_else(|| format!("superbot: 任务 {task_id} 的控制通道不可用"))?
        };
        sender
            .send(json!({ "type": "steer", "text": text }))
            .map_err(|_| format!("superbot: 任务 {task_id} 已结束"))
    }

    fn handoff_task(&self, task_id: &str) -> Result<(), String> {
        let sender = {
            let inner = self.lock();
            validate_live_browser(&inner, task_id)?;
            inner
                .browser_controls
                .get(task_id)
                .cloned()
                .ok_or_else(|| format!("superbot: 任务 {task_id} 的控制通道不可用"))?
        };
        sender
            .send(json!({ "type": "handoff" }))
            .map_err(|_| format!("superbot: 任务 {task_id} 已结束"))
    }

    fn stop_task(&self, task_id: Option<&str>) -> Result<(), String> {
        let mut changed = false;
        let mut subagent_cancels: Vec<(String, Option<String>)> = Vec::new();
        {
            let mut inner = self.lock();
            match task_id {
                Some(id) => {
                    let Some(position) = inner.tasks.iter().position(|task| task.id == id)
                    else {
                        return Err(format!("superbot: 任务 {id} 不存在"));
                    };
                    let status = inner.tasks[position].status.clone();
                    let kind = inner.tasks[position].kind.clone();
                    let live = if kind == "browser" {
                        matches!(status.as_str(), "queued" | "running")
                    } else {
                        matches!(status.as_str(), "queued" | "running" | "awaiting_approval")
                    };
                    if !live {
                        return Err(format!("superbot: 任务 {id} 已结束（{status}）"));
                    }
                    let run_id = inner.tasks[position].run_id.clone();
                    inner.tasks[position].status = "stopped".to_string();
                    inner.tasks[position].detail = "已停止".to_string();
                    if kind == "browser" {
                        if let Some(sender) = inner.browser_controls.remove(id) {
                            let _ = sender.send(json!({ "type": "stop" }));
                        }
                    }
                    if kind == "subagent" {
                        subagent_cancels.push((id.to_string(), run_id));
                    }
                    inner.approvals.retain(|approval| approval.task_id != id);
                    inner.bound();
                    self.persist(&inner);
                    changed = true;
                }
                None => {
                    let mut browser_stops: Vec<String> = Vec::new();
                    let mut stopped_ids: Vec<String> = Vec::new();
                    for task in &mut inner.tasks {
                        let live = if task.kind == "browser" {
                            matches!(task.status.as_str(), "queued" | "running")
                        } else {
                            matches!(
                                task.status.as_str(),
                                "queued" | "running" | "awaiting_approval"
                            )
                        };
                        if live {
                            task.status = "stopped".to_string();
                            task.detail = "已停止".to_string();
                            stopped_ids.push(task.id.clone());
                            if task.kind == "browser" {
                                browser_stops.push(task.id.clone());
                            }
                            if task.kind == "subagent" {
                                subagent_cancels.push((task.id.clone(), task.run_id.clone()));
                            }
                            changed = true;
                        }
                    }
                    for id in browser_stops {
                        if let Some(sender) = inner.browser_controls.remove(&id) {
                            let _ = sender.send(json!({ "type": "stop" }));
                        }
                    }
                    if !stopped_ids.is_empty() {
                        inner
                            .approvals
                            .retain(|approval| !stopped_ids.contains(&approval.task_id));
                        inner.bound();
                        self.persist(&inner);
                    }
                }
            }
        }
        for (task_id, run_id) in subagent_cancels {
            let _ = self.backend.cancel_subagent(&task_id, run_id.as_deref());
        }
        if changed {
            self.emit();
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Helpers
    // -----------------------------------------------------------------------

    fn append_message(&self, role: &str, text: String, at: i64) {
        {
            let mut inner = self.lock();
            let id = inner.next_id("msg");
            inner.messages.push(Message {
                id,
                role: role.to_string(),
                text: store::truncate_chars(&text, store::MAX_TEXT_CHARS),
                at,
            });
            inner.bound();
            self.persist(&inner);
        }
        self.emit();
    }
}

fn required_string(object: &Map<String, Value>, key: &str) -> Result<String, String> {
    let value = object
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("superbot: 缺少字符串字段 {key}"))?;
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("superbot: {key} 不能为空"));
    }
    Ok(trimmed.to_string())
}

fn validate_live_browser(inner: &Inner, task_id: &str) -> Result<(), String> {
    let Some(task) = inner.tasks.iter().find(|task| task.id == task_id) else {
        return Err(format!("superbot: 任务 {task_id} 不存在"));
    };
    if task.kind != "browser" {
        return Err(format!("superbot: 任务 {task_id} 不是浏览器任务"));
    }
    if !matches!(task.status.as_str(), "queued" | "running") {
        return Err(format!("superbot: 任务 {task_id} 已结束（{}）", task.status));
    }
    Ok(())
}

/// Mark every active browser task stopped and signal its worker. Never drops
/// the task records.
fn cancel_browser_tasks(inner: &mut Inner) -> bool {
    let mut changed = false;
    let mut stops: Vec<String> = Vec::new();
    for task in &mut inner.tasks {
        if task.kind == "browser" && matches!(task.status.as_str(), "queued" | "running") {
            task.status = "stopped".to_string();
            task.detail = "已停止".to_string();
            stops.push(task.id.clone());
            changed = true;
        }
    }
    for id in stops {
        if let Some(sender) = inner.browser_controls.remove(&id) {
            let _ = sender.send(json!({ "type": "stop" }));
        }
    }
    changed
}

/// Live generic subagent tasks with their host run ids (if known).
fn live_subagent_targets(inner: &Inner) -> Vec<(String, Option<String>)> {
    inner
        .tasks
        .iter()
        .filter(|task| {
            task.kind == "subagent"
                && matches!(task.status.as_str(), "queued" | "running" | "awaiting_approval")
        })
        .map(|task| (task.id.clone(), task.run_id.clone()))
        .collect()
}

/// Disable path: stop browser work, stop pending action tasks, drop memory-only
/// approvals and queued inputs, while keeping the recorded timeline/tasks.
fn cancel_all_work(inner: &mut Inner) -> bool {
    let mut changed = cancel_browser_tasks(inner);
    let mut stopped_ids: Vec<String> = Vec::new();
    for task in &mut inner.tasks {
        let live = if task.kind == "action" || task.kind == "subagent" {
            matches!(
                task.status.as_str(),
                "queued" | "running" | "awaiting_approval"
            )
        } else {
            false
        };
        if live {
            task.status = "stopped".to_string();
            task.detail = "已停止".to_string();
            stopped_ids.push(task.id.clone());
            changed = true;
        }
    }
    if !inner.approvals.is_empty() {
        inner.approvals.clear();
        changed = true;
    }
    if !inner.queue_user.is_empty() || !inner.queue_result.is_empty() {
        inner.queue_user.clear();
        inner.queue_result.clear();
        changed = true;
    }
    let _ = stopped_ids;
    changed
}

fn followup_text(item: &Pending) -> String {
    let mut lines = vec![format!("待决策事项：{}", item.title)];
    if !item.background.trim().is_empty() {
        lines.push(format!("背景：{}", item.background));
    }
    if !item.options.is_empty() {
        lines.push(format!("选项：{}", item.options.join(" / ")));
    }
    if !item.next.trim().is_empty() {
        lines.push(format!("下一步：{}", item.next));
    }
    lines.join("\n")
}

