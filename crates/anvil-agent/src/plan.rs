//! Persistent plan and task contracts.
//!
//! A plan is durable state, not prompt text: the main agent edits it through
//! `plan.get` / `plan.update`, the UI renders it, and every change is mirrored
//! as a `plan_updated` / `task_status` event. All text fields are bounded,
//! every collection has a hard cap and constructors sanitize input so a model
//! cannot write unbounded state.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::{Error, Result};
use crate::events::{AgentEvent, AgentId, EventDraft, EventKind};
use crate::redact::{self, MAX_ID_BYTES, MAX_SUMMARY_BYTES, MAX_TEXT_BYTES, MAX_TITLE_BYTES};

/// Maximum steps in one plan.
pub const MAX_PLAN_STEPS: usize = 50;
/// Maximum bytes for a plan goal.
pub const MAX_PLAN_GOAL_BYTES: usize = 4 * 1024;
/// Maximum bytes for a step note.
pub const MAX_STEP_NOTE_BYTES: usize = 2 * 1024;
/// Maximum tasks in one task list.
pub const MAX_TASKS: usize = 200;
/// Maximum bytes for optional task correlation strings.
pub const MAX_TASK_OPTION_BYTES: usize = 256;

/// Plan lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    #[default]
    Active,
    Done,
    Blocked,
    Paused,
}

impl PlanStatus {
    /// Wire label.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Done => "done",
            Self::Blocked => "blocked",
            Self::Paused => "paused",
        }
    }
}

/// Status of one plan step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    #[default]
    Todo,
    Doing,
    Done,
    Blocked,
    Skipped,
}

impl StepStatus {
    /// Wire label.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::Doing => "doing",
            Self::Done => "done",
            Self::Blocked => "blocked",
            Self::Skipped => "skipped",
        }
    }
}

/// Status of one task record. `waiting_agent` is the collaborative state where
/// the main agent is blocked on a subagent/operator message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    #[default]
    Queued,
    Running,
    WaitingUser,
    WaitingAgent,
    Handoff,
    Completed,
    Failed,
    Stopped,
}

impl TaskStatus {
    /// Wire label.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::WaitingUser => "waiting_user",
            Self::WaitingAgent => "waiting_agent",
            Self::Handoff => "handoff",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }

    /// Whether this status is terminal.
    #[must_use]
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Stopped)
    }
}

fn valid_segment_id(label: &str, raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_ID_BYTES {
        return Err(Error::Invalid(format!(
            "{label} must be 1..={MAX_ID_BYTES} bytes"
        )));
    }
    if !trimmed.chars().all(|character| {
        character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.' | ':')
    }) {
        return Err(Error::Invalid(format!(
            "{label} may contain only ASCII letters, digits, '-', '_', '.' and ':'"
        )));
    }
    Ok(trimmed.to_owned())
}

fn check_text(
    label: &str,
    text: &str,
    max_bytes: usize,
    multiline: bool,
    allow_empty: bool,
) -> Result<()> {
    if text.len() > max_bytes {
        return Err(Error::Bounded(format!("{label} exceeds {max_bytes} bytes")));
    }
    let control_ok = text.chars().all(|character| {
        if multiline {
            matches!(character, '\n' | '\t') || !character.is_control()
        } else {
            !character.is_control()
        }
    });
    if !control_ok {
        return Err(Error::Invalid(format!(
            "{label} contains disallowed control characters"
        )));
    }
    if !allow_empty && text.trim().is_empty() {
        return Err(Error::Invalid(format!("{label} must not be empty")));
    }
    Ok(())
}

/// One plan step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanStep {
    pub id: String,
    pub title: String,
    pub status: StepStatus,
    #[serde(default)]
    pub note: String,
    pub updated_at: u64,
}

impl PlanStep {
    /// Build a `todo` step with bounded, control-free text.
    pub fn new(id: &str, title: &str, now_ms: u64) -> Result<Self> {
        let id = valid_segment_id("step id", id)?;
        let title = redact::sanitize_inline(title, MAX_TITLE_BYTES);
        check_text("step title", &title, MAX_TITLE_BYTES, false, false)?;
        Ok(Self {
            id,
            title,
            status: StepStatus::Todo,
            note: String::new(),
            updated_at: now_ms,
        })
    }

    /// Validate identifiers, bounds and text safety.
    pub fn validate(&self) -> Result<()> {
        let _ = valid_segment_id("step id", &self.id)?;
        check_text("step title", &self.title, MAX_TITLE_BYTES, false, false)?;
        check_text("step note", &self.note, MAX_STEP_NOTE_BYTES, true, true)?;
        Ok(())
    }
}

/// Progress summary derived from a plan's steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanProgress {
    pub total: usize,
    pub done: usize,
    pub doing: usize,
    pub todo: usize,
    pub blocked: usize,
    pub skipped: usize,
    pub percent: u8,
}

/// A persistent plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub id: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub status: PlanStatus,
    #[serde(default)]
    pub steps: Vec<PlanStep>,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
}

impl Plan {
    /// Build a new empty active plan.
    pub fn new(id: &str, goal: &str, now_ms: u64) -> Result<Self> {
        let id = valid_segment_id("plan id", id)?;
        let goal = redact::sanitize_text(goal, MAX_PLAN_GOAL_BYTES);
        check_text("plan goal", &goal, MAX_PLAN_GOAL_BYTES, true, true)?;
        Ok(Self {
            id,
            goal,
            status: PlanStatus::Active,
            steps: Vec::new(),
            created_at: now_ms,
            updated_at: now_ms,
        })
    }

    /// Tolerant fallback used when `plan.json` is missing or corrupt.
    #[must_use]
    pub fn fallback(id: &str, now_ms: u64) -> Self {
        let id = valid_segment_id("plan id", id).unwrap_or_else(|_| "plan-1".to_owned());
        Self {
            id,
            goal: String::new(),
            status: PlanStatus::Active,
            steps: Vec::new(),
            created_at: now_ms,
            updated_at: now_ms,
        }
    }

    /// Validate bounds, unique step ids and timestamp ordering.
    pub fn validate(&self) -> Result<()> {
        let _ = valid_segment_id("plan id", &self.id)?;
        check_text("plan goal", &self.goal, MAX_PLAN_GOAL_BYTES, true, true)?;
        if self.steps.len() > MAX_PLAN_STEPS {
            return Err(Error::Bounded(format!(
                "plan has {} steps; the limit is {MAX_PLAN_STEPS}",
                self.steps.len()
            )));
        }
        if self.updated_at < self.created_at {
            return Err(Error::Invalid(
                "plan updatedAt must not precede createdAt".to_owned(),
            ));
        }
        let mut seen = HashSet::new();
        for step in &self.steps {
            step.validate()?;
            if !seen.insert(step.id.as_str()) {
                return Err(Error::Invalid(format!("duplicate step id '{}'", step.id)));
            }
            if step.updated_at > self.updated_at {
                return Err(Error::Invalid(format!(
                    "step '{}' updatedAt is newer than the plan updatedAt",
                    step.id
                )));
            }
        }
        Ok(())
    }

    /// Compute the bounded progress summary.
    #[must_use]
    pub fn progress(&self) -> PlanProgress {
        let mut progress = PlanProgress {
            total: self.steps.len(),
            done: 0,
            doing: 0,
            todo: 0,
            blocked: 0,
            skipped: 0,
            percent: 0,
        };
        for step in &self.steps {
            match step.status {
                StepStatus::Todo => progress.todo += 1,
                StepStatus::Doing => progress.doing += 1,
                StepStatus::Done => progress.done += 1,
                StepStatus::Blocked => progress.blocked += 1,
                StepStatus::Skipped => progress.skipped += 1,
            }
        }
        if let Some(percent) = progress
            .done
            .saturating_mul(100)
            .checked_div(progress.total)
        {
            progress.percent = u8::try_from(percent).unwrap_or(100);
        }
        progress
    }

    /// Look up a step by id.
    #[must_use]
    pub fn step(&self, id: &str) -> Option<&PlanStep> {
        self.steps.iter().find(|step| step.id == id)
    }

    /// Raise `updatedAt` to at least `now_ms`.
    pub fn touch(&mut self, now_ms: u64) {
        self.updated_at = self.updated_at.max(now_ms);
    }

    /// Append a step, enforcing the step cap and unique ids.
    pub fn add_step(&mut self, id: &str, title: &str, now_ms: u64) -> Result<PlanStep> {
        if self.steps.len() >= MAX_PLAN_STEPS {
            return Err(Error::Bounded(format!(
                "plan already has {MAX_PLAN_STEPS} steps"
            )));
        }
        let step = PlanStep::new(id, title, now_ms)?;
        if self.steps.iter().any(|existing| existing.id == step.id) {
            return Err(Error::Invalid(format!("duplicate step id '{}'", step.id)));
        }
        let updated_at = self.updated_at.max(step.updated_at);
        self.updated_at = updated_at;
        self.steps.push(step.clone());
        Ok(step)
    }

    /// Update a step's status and/or note and bump plan/step timestamps.
    pub fn update_step(
        &mut self,
        id: &str,
        status: Option<StepStatus>,
        note: Option<&str>,
        now_ms: u64,
    ) -> Result<PlanStep> {
        let index = self
            .steps
            .iter()
            .position(|step| step.id == id)
            .ok_or_else(|| Error::NotFound(format!("step '{id}' not found")))?;
        let step = &mut self.steps[index];
        if let Some(status) = status {
            step.status = status;
        }
        if let Some(note) = note {
            let sanitized = redact::sanitize_text(note, MAX_STEP_NOTE_BYTES);
            check_text("step note", &sanitized, MAX_STEP_NOTE_BYTES, true, true)?;
            step.note = sanitized;
        }
        step.updated_at = step.updated_at.max(now_ms);
        let step_clone = step.clone();
        self.updated_at = self
            .updated_at
            .max(now_ms)
            .max(step_clone.updated_at)
            .max(self.created_at);
        Ok(step_clone)
    }

    /// Update the plan status.
    pub fn set_status(&mut self, status: PlanStatus, now_ms: u64) {
        self.status = status;
        self.touch(now_ms);
    }

    /// Event draft describing the plan summary (never the full step text).
    pub fn event_draft(&self, agent: &AgentId) -> Result<EventDraft> {
        plan_updated_event(self, agent)
    }
}

/// A task record compatible with legacy `task id/status/title/detail/tabId`
/// fields plus collaborative `agent`, `parentTaskId`, `sessionId`,
/// `idempotencyKey` and `blockedOn` correlations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRecord {
    pub id: String,
    #[serde(default)]
    pub status: TaskStatus,
    pub title: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_on: Option<String>,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
}

impl TaskRecord {
    /// Build a queued task with bounded text.
    pub fn new(id: &str, title: &str, now_ms: u64) -> Result<Self> {
        let id = valid_segment_id("task id", id)?;
        let title = redact::sanitize_inline(title, MAX_TITLE_BYTES);
        check_text("task title", &title, MAX_TITLE_BYTES, false, false)?;
        Ok(Self {
            id,
            status: TaskStatus::Queued,
            title,
            detail: String::new(),
            agent: None,
            parent_task_id: None,
            session_id: None,
            tab_id: None,
            idempotency_key: None,
            blocked_on: None,
            created_at: now_ms,
            updated_at: now_ms,
        })
    }

    fn clean_optional(label: &str, raw: &str) -> Result<String> {
        let value = redact::sanitize_inline(raw, MAX_TASK_OPTION_BYTES);
        check_text(label, &value, MAX_TASK_OPTION_BYTES, false, false)?;
        Ok(value)
    }

    /// Attach bounded detail text.
    #[must_use]
    pub fn with_detail(mut self, detail: &str) -> Self {
        self.detail = redact::sanitize_text(detail, MAX_TEXT_BYTES.min(MAX_PLAN_GOAL_BYTES));
        self
    }

    /// Set the initial status.
    #[must_use]
    pub fn with_status(mut self, status: TaskStatus) -> Self {
        self.status = status;
        self
    }

    /// Attach the responsible agent.
    #[must_use]
    pub fn with_agent(mut self, agent: AgentId) -> Self {
        self.agent = Some(agent);
        self
    }

    /// Attach the parent task id.
    #[must_use]
    pub fn with_parent_task_id(mut self, parent: &str) -> Self {
        self.parent_task_id = Some(redact::sanitize_inline(parent, MAX_ID_BYTES));
        self
    }

    /// Attach the browser session id.
    #[must_use]
    pub fn with_session_id(mut self, session: &str) -> Self {
        self.session_id = Some(redact::sanitize_inline(session, MAX_ID_BYTES));
        self
    }

    /// Attach the legacy tab id correlation.
    #[must_use]
    pub fn with_tab_id(mut self, tab: &str) -> Self {
        self.tab_id = Some(redact::sanitize_inline(tab, MAX_ID_BYTES));
        self
    }

    /// Attach the idempotency key used for duplicate-safe execution.
    #[must_use]
    pub fn with_idempotency_key(mut self, key: &str) -> Self {
        self.idempotency_key = Some(redact::sanitize_inline(key, MAX_ID_BYTES));
        self
    }

    /// Attach the condition the task is waiting on.
    #[must_use]
    pub fn with_blocked_on(mut self, reason: &str) -> Self {
        self.blocked_on = Some(redact::sanitize_inline(reason, MAX_TASK_OPTION_BYTES));
        self
    }

    /// Validate identifiers, bounds, text safety and timestamp ordering.
    pub fn validate(&self) -> Result<()> {
        let _ = valid_segment_id("task id", &self.id)?;
        check_text("task title", &self.title, MAX_TITLE_BYTES, false, false)?;
        check_text(
            "task detail",
            &self.detail,
            MAX_TEXT_BYTES.min(MAX_PLAN_GOAL_BYTES),
            true,
            true,
        )?;
        if let Some(parent) = &self.parent_task_id {
            let _ = Self::clean_optional("parentTaskId", parent)?;
        }
        if let Some(session) = &self.session_id {
            let _ = Self::clean_optional("sessionId", session)?;
        }
        if let Some(tab) = &self.tab_id {
            let _ = Self::clean_optional("tabId", tab)?;
        }
        if let Some(key) = &self.idempotency_key {
            let _ = Self::clean_optional("idempotencyKey", key)?;
        }
        if let Some(blocked) = &self.blocked_on {
            let _ = Self::clean_optional("blockedOn", blocked)?;
        }
        if self.updated_at < self.created_at {
            return Err(Error::Invalid(
                "task updatedAt must not precede createdAt".to_owned(),
            ));
        }
        Ok(())
    }

    /// Change status and bump `updatedAt`.
    pub fn set_status(&mut self, status: TaskStatus, now_ms: u64) {
        self.status = status;
        self.updated_at = self.updated_at.max(now_ms);
    }

    /// Event draft describing the task status transition.
    pub fn event_draft(&self, agent: &AgentId) -> Result<EventDraft> {
        task_status_event(self, agent)
    }
}

/// Bounded, ordered task board.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskList {
    #[serde(default)]
    pub tasks: Vec<TaskRecord>,
}

impl TaskList {
    /// Empty task board.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Validate count, unique ids and each record.
    pub fn validate(&self) -> Result<()> {
        if self.tasks.len() > MAX_TASKS {
            return Err(Error::Bounded(format!(
                "task list has {} tasks; the limit is {MAX_TASKS}",
                self.tasks.len()
            )));
        }
        let mut seen = HashSet::new();
        for task in &self.tasks {
            task.validate()?;
            if !seen.insert(task.id.as_str()) {
                return Err(Error::Invalid(format!("duplicate task id '{}'", task.id)));
            }
        }
        Ok(())
    }

    /// Look up a task by id.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&TaskRecord> {
        self.tasks.iter().find(|task| task.id == id)
    }

    /// Mutable lookup for host-side updates (call `validate` before persist).
    pub fn get_mut(&mut self, id: &str) -> Option<&mut TaskRecord> {
        self.tasks.iter_mut().find(|task| task.id == id)
    }

    /// Borrow all tasks in insertion order.
    #[must_use]
    pub fn list(&self) -> &[TaskRecord] {
        &self.tasks
    }

    /// Number of tasks.
    #[must_use]
    pub fn len(&self) -> usize {
        self.tasks.len()
    }

    /// True when there are no tasks.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    /// Insert a new task or replace an existing record with the same id.
    pub fn upsert(&mut self, task: TaskRecord) -> Result<()> {
        task.validate()?;
        if let Some(existing) = self.tasks.iter_mut().find(|item| item.id == task.id) {
            *existing = task;
            return Ok(());
        }
        if self.tasks.len() >= MAX_TASKS {
            return Err(Error::Bounded(format!(
                "task list already has {MAX_TASKS} tasks"
            )));
        }
        self.tasks.push(task);
        Ok(())
    }

    /// Update one task's status and timestamp.
    pub fn set_status(&mut self, id: &str, status: TaskStatus, now_ms: u64) -> Result<TaskRecord> {
        let task = self
            .tasks
            .iter_mut()
            .find(|task| task.id == id)
            .ok_or_else(|| Error::NotFound(format!("task '{id}' not found")))?;
        task.set_status(status, now_ms);
        Ok(task.clone())
    }

    /// Remove a task by id.
    pub fn remove(&mut self, id: &str) -> Option<TaskRecord> {
        let index = self.tasks.iter().position(|task| task.id == id)?;
        Some(self.tasks.remove(index))
    }
}

/// Build a `plan_updated` event draft carrying only the bounded plan summary.
pub fn plan_updated_event(plan: &Plan, agent: &AgentId) -> Result<EventDraft> {
    plan.validate()?;
    let payload = json!({
        "planId": plan.id,
        "goal": redact::truncate_utf8(&plan.goal, MAX_SUMMARY_BYTES),
        "status": plan.status,
        "progress": plan.progress(),
        "stepCount": plan.steps.len(),
        "updatedAt": plan.updated_at,
    });
    EventDraft::new(EventKind::PlanUpdated, agent.clone(), payload)
}

/// Build a `task_status` event draft for one task.
pub fn task_status_event(task: &TaskRecord, agent: &AgentId) -> Result<EventDraft> {
    task.validate()?;
    let payload = json!({
        "taskId": task.id,
        "status": task.status,
        "title": task.title,
        "agent": task.agent,
        "parentTaskId": task.parent_task_id,
        "sessionId": task.session_id,
        "blockedOn": task.blocked_on,
        "updatedAt": task.updated_at,
    });
    EventDraft::new(EventKind::TaskStatus, agent.clone(), payload)
}

/// Convenience: append a `plan_updated` event to an event log.
pub fn append_plan_updated(
    log: &mut crate::events::EventLog,
    plan: &Plan,
    agent: &AgentId,
) -> Result<AgentEvent> {
    let draft = plan_updated_event(plan, agent)?;
    log.append(draft)
}

/// Convenience: append a `task_status` event to an event log.
pub fn append_task_status(
    log: &mut crate::events::EventLog,
    task: &TaskRecord,
    agent: &AgentId,
) -> Result<AgentEvent> {
    let draft = task_status_event(task, agent)?;
    log.append(draft)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;
    use crate::events::EventLog;
    use std::sync::Arc;

    const NOW: u64 = 1_700_000_000_000;

    #[test]
    fn plan_new_and_progress() {
        let mut plan = Plan::new("plan-1", "Observe and log in", NOW).expect("plan");
        plan.add_step("step-1", "Observe site", NOW).expect("step");
        plan.add_step("step-2", "Sign in", NOW + 1).expect("step");
        plan.update_step(
            "step-1",
            Some(StepStatus::Done),
            Some("page loaded"),
            NOW + 2,
        )
        .expect("update");
        plan.update_step(
            "step-2",
            Some(StepStatus::Blocked),
            Some("needs credentials"),
            NOW + 3,
        )
        .expect("update");
        plan.validate().expect("valid");
        let progress = plan.progress();
        assert_eq!(progress.total, 2);
        assert_eq!(progress.done, 1);
        assert_eq!(progress.blocked, 1);
        assert_eq!(progress.percent, 50);
        assert_eq!(plan.updated_at, NOW + 3);
        assert_eq!(
            plan.step("step-2").map(|step| step.status),
            Some(StepStatus::Blocked)
        );
    }

    #[test]
    fn plan_limits_steps_and_rejects_duplicates() {
        let mut plan = Plan::new("plan-1", "goal", NOW).expect("plan");
        plan.add_step("step-1", "first", NOW).expect("step");
        assert!(plan.add_step("step-1", "again", NOW).is_err());
        for index in 2..=MAX_PLAN_STEPS {
            plan.add_step(&format!("step-{index}"), "filler", NOW)
                .expect("step under limit");
        }
        assert_eq!(plan.steps.len(), MAX_PLAN_STEPS);
        let error = plan
            .add_step("step-extra", "overflow", NOW)
            .err()
            .expect("capped");
        assert_eq!(error.code(), "bounded");
    }

    #[test]
    fn plan_validation_rejects_bad_text_bounds_and_timestamps() {
        let mut plan = Plan::new("plan-1", "goal", NOW).expect("plan");
        plan.updated_at = NOW - 1;
        assert!(plan.validate().is_err());

        let mut step = PlanStep::new("step-1", "title", NOW).expect("step");
        step.updated_at = NOW + 100;
        let mut plan = Plan::new("plan-1", "goal", NOW).expect("plan");
        plan.steps.push(step);
        assert!(plan.validate().is_err());

        assert!(Plan::new("bad id", "goal", NOW).is_err());
        assert!(PlanStep::new("step-1", "", NOW).is_err());
        let mut long_step = PlanStep::new("step-1", "title", NOW).expect("step");
        long_step.note = "n".repeat(MAX_STEP_NOTE_BYTES + 1);
        assert_eq!(
            long_step.validate().err().expect("bounded").code(),
            "bounded"
        );
    }

    #[test]
    fn plan_fallback_is_valid_for_tolerant_loads() {
        let plan = Plan::fallback("bad id!", NOW);
        assert_eq!(plan.id, "plan-1");
        plan.validate().expect("fallback valid");
    }

    #[test]
    fn task_record_builders_and_validation() {
        let task = TaskRecord::new("task-1", "Inspect login page", NOW)
            .expect("task")
            .with_detail("line1\nline2")
            .with_agent(AgentId::browser_operator())
            .with_parent_task_id("task-0")
            .with_session_id("default")
            .with_tab_id("tab-7")
            .with_idempotency_key("idem-1")
            .with_blocked_on("approval:approval-1");
        task.validate().expect("valid");
        let wire = serde_json::to_value(&task).expect("wire");
        assert_eq!(wire["parentTaskId"], "task-0");
        assert_eq!(wire["sessionId"], "default");
        assert_eq!(wire["tabId"], "tab-7");
        assert_eq!(wire["idempotencyKey"], "idem-1");
        assert_eq!(wire["blockedOn"], "approval:approval-1");
        assert_eq!(wire["status"], "queued");
        assert_eq!(
            task.agent.as_ref().map(AgentId::as_str),
            Some("browser-operator")
        );
    }

    #[test]
    fn task_status_and_task_list() {
        let mut list = TaskList::new();
        list.upsert(TaskRecord::new("task-1", "One", NOW).expect("task"))
            .expect("upsert");
        list.upsert(TaskRecord::new("task-2", "Two", NOW).expect("task"))
            .expect("upsert");
        let updated = list
            .set_status("task-1", TaskStatus::WaitingAgent, NOW + 5)
            .expect("status");
        assert_eq!(updated.status, TaskStatus::WaitingAgent);
        assert_eq!(updated.updated_at, NOW + 5);
        assert!(
            list.set_status("missing", TaskStatus::Running, NOW)
                .is_err()
        );
        list.list()
            .iter()
            .for_each(|task| task.validate().expect("valid"));
        assert_eq!(list.len(), 2);

        // Upsert replaces in place.
        list.upsert(TaskRecord::new("task-1", "One revised", NOW + 10).expect("task"))
            .expect("replace");
        assert_eq!(list.len(), 2);
        assert_eq!(
            list.get("task-1").map(|task| task.title.as_str()),
            Some("One revised")
        );
        assert!(list.remove("task-2").is_some());
        assert!(!list.is_empty());
    }

    #[test]
    fn task_list_enforces_max_tasks() {
        let mut list = TaskList::new();
        for index in 0..MAX_TASKS {
            list.upsert(TaskRecord::new(&format!("task-{index}"), "t", NOW).expect("task"))
                .expect("under limit");
        }
        let error = list
            .upsert(TaskRecord::new("task-overflow", "t", NOW).expect("task"))
            .err()
            .expect("bounded");
        assert_eq!(error.code(), "bounded");
    }

    #[test]
    fn event_drafts_are_bounded_and_typed() {
        let mut plan = Plan::new("plan-1", "Goal", NOW).expect("plan");
        plan.add_step("step-1", "Step", NOW).expect("step");
        let draft = plan_updated_event(&plan, &AgentId::anvi()).expect("draft");
        assert_eq!(draft.kind, EventKind::PlanUpdated);
        assert!(draft.payload["progress"]["percent"].is_number());

        let task = TaskRecord::new("task-1", "Task", NOW).expect("task");
        let draft = task_status_event(&task, &AgentId::host()).expect("draft");
        assert_eq!(draft.kind, EventKind::TaskStatus);
        assert_eq!(draft.payload["taskId"], "task-1");
        assert_eq!(draft.payload["status"], "queued");

        let mut log = EventLog::in_memory(Arc::new(ManualClock::new(NOW)));
        let event = append_plan_updated(&mut log, &plan, &AgentId::anvi()).expect("append");
        assert_eq!(event.kind, EventKind::PlanUpdated);
        let event = append_task_status(&mut log, &task, &AgentId::host()).expect("append");
        assert_eq!(event.kind, EventKind::TaskStatus);
        assert_eq!(log.latest_seq(), 2);
    }
}
