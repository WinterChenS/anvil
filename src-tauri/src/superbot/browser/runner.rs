//! Dedicated browser sub-agent loop.
//!
//! One task drives one owned isolated tab through one long-lived Pi planner.
//! The host (`Host`) validates the owned tab and visibility, executes every
//! bridge step, and observes a compact snapshot; the planner returns bounded
//! structured JSON only. Control messages are consumed before every step and
//! while the planner is running. Any ambiguity, takeover, tab change, hidden
//! panel, sensitive action or exhausted budget pauses safely instead of
//! retrying or claiming success. Cleanup always runs through `run_agent`:
//! `planner.shutdown()` reaps the child and `host.cleanup` closes only the
//! owned tab (kept open for a user handoff).

use std::sync::mpsc::Receiver;
use std::time::Instant;

use serde_json::{Map, Value, json};

use super::control::{Control, ControlEvent};
use super::host::{Host, TabState, preflight_step};
use super::observation::Observation;
use super::plan::{self, FailureAction, PlanRequest, Planner, PlannerError, Step};
use super::Limits;

#[derive(Debug, Clone, Default)]
struct Metrics {
    decisions: u64,
    browser_calls: u64,
    observations: u64,
    steps: u64,
    failures: u64,
    handoffs: u64,
    steers: u64,
    process_starts: u64,
    duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LoopOutcome {
    Completed { summary: String },
    Handoff {
        reason: String,
        credential_request: Option<Value>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BatchEnd {
    Done,
    Replan { note: String },
    ReobserveFailed { reason: String },
    Steering,
    Handoff(String),
    Stopped(String),
}

/// Run one browser sub-agent task. Every return path reaps the planner child
/// and cleans up only the owned tab.
pub(super) fn run_agent<H: Host, P: Planner>(
    host: &mut H,
    planner: &mut P,
    goal: &str,
    control: &Receiver<Value>,
    progress: &mut dyn FnMut(Value),
    limits: &Limits,
) -> Result<Value, String> {
    let started = Instant::now();
    let deadline = started + limits.budget;
    let tab_id = host.tab_id().to_string();
    let mut state = LoopState::new(goal, &tab_id, control, limits, deadline);
    state.report(progress, "running", "已打开专属隔离标签", Some(0));
    let outcome = state.run(host, planner, progress);
    state.metrics.duration_ms =
        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    state.metrics.process_starts = planner.process_starts();
    planner.shutdown();
    let keep_open = matches!(&outcome, Ok(LoopOutcome::Handoff { .. }));
    host.cleanup(&tab_id, keep_open);
    match outcome {
        Ok(LoopOutcome::Completed { summary }) => Ok(json!({
            "summary": summary,
            "metrics": metrics_value(&state.metrics),
            "plan": state.plan,
            "tabId": tab_id,
        })),
        Ok(LoopOutcome::Handoff {
            reason,
            credential_request,
        }) => {
            let mut value = json!({
                "handoff": true,
                "summary": reason,
                "metrics": metrics_value(&state.metrics),
                "plan": state.plan,
                "tabId": tab_id,
            });
            if let Some(request) = credential_request {
                value["credentialRequest"] = request;
            }
            Ok(value)
        }
        Err(error) => Err(error),
    }
}

fn metrics_value(metrics: &Metrics) -> Value {
    json!({
        "decisions": metrics.decisions,
        "steps": metrics.steps,
        "browserCalls": metrics.browser_calls,
        "observations": metrics.observations,
        "failures": metrics.failures,
        "handoffs": metrics.handoffs,
        "steers": metrics.steers,
        "processStarts": metrics.process_starts,
        "durationMs": metrics.duration_ms,
    })
}

fn clean_detail(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    for ch in raw.trim().chars() {
        if count >= max_chars {
            break;
        }
        if ch.is_control() {
            if !ch.is_whitespace() {
                continue;
            }
            if out.ends_with(' ') {
                continue;
            }
            out.push(' ');
        } else {
            out.push(ch);
        }
        count += 1;
    }
    out.trim().to_string()
}

fn progress_value(
    status: &str,
    detail: &str,
    plan: Option<&[String]>,
    step: Option<u64>,
    tab_id: &str,
) -> Value {
    let status = clean_detail(status, 40);
    let detail = match clean_detail(detail, 400) {
        empty if empty.is_empty() => "（无详情）".to_string(),
        cleaned => cleaned,
    };
    let mut object = Map::new();
    object.insert("status".to_string(), json!(status));
    object.insert("detail".to_string(), json!(detail));
    if let Some(plan) = plan {
        let items: Vec<String> = plan
            .iter()
            .map(|entry| clean_detail(entry, 240))
            .filter(|entry| !entry.is_empty())
            .collect();
        if !items.is_empty() {
            object.insert("plan".to_string(), json!(items));
        }
    }
    if let Some(step) = step {
        object.insert("step".to_string(), json!(step));
    }
    object.insert("tabId".to_string(), json!(tab_id));
    Value::Object(object)
}

/// Control queue wrapper shared by the loop and planner poll callback.
struct ControlPump<'a> {
    control: &'a Receiver<Value>,
    pending: Vec<String>,
    terminal: Option<ControlEvent>,
    max_steering: usize,
}

impl<'a> ControlPump<'a> {
    fn new(control: &'a Receiver<Value>, max_steering: usize) -> Self {
        Self {
            control,
            pending: Vec::new(),
            terminal: None,
            max_steering: max_steering.max(1),
        }
    }

    fn poll_raw(&mut self) -> ControlEvent {
        if let Some(terminal) = self.terminal.clone() {
            return terminal;
        }
        let event = Control::new(self.control).poll_one();
        match event {
            ControlEvent::None => ControlEvent::None,
            ControlEvent::Steer(text) => {
                self.record_steer(&text);
                ControlEvent::Steer(text)
            }
            other => {
                self.terminal = Some(other.clone());
                other
            }
        }
    }

    fn record_steer(&mut self, raw: &str) {
        let text = clean_detail(raw, 2000);
        if text.is_empty() || self.pending.iter().any(|existing| existing == &text) {
            return;
        }
        if self.pending.len() >= self.max_steering {
            self.pending.remove(0);
        }
        self.pending.push(text);
    }

    fn poll_for_planner(&mut self) -> ControlEvent {
        self.poll_raw()
    }

    /// Drain all queued messages. Steering is accumulated in `pending`; the
    /// first terminal control event is returned, or `None` when only steering
    /// (or nothing) arrived.
    fn drain_interrupts(&mut self) -> Option<ControlEvent> {
        loop {
            match self.poll_raw() {
                ControlEvent::None => return None,
                ControlEvent::Steer(_) => continue,
                terminal => return Some(terminal),
            }
        }
    }

    fn has_pending_steering(&self) -> bool {
        !self.pending.is_empty()
    }

    fn take_steering(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending)
    }
}

struct LoopState<'a> {
    goal: String,
    tab_id: String,
    limits: &'a Limits,
    deadline: Instant,
    pump: ControlPump<'a>,
    metrics: Metrics,
    plan: Vec<String>,
    observation: Option<Observation>,
    needs_observation: bool,
    invalid_outputs: usize,
    last_failure_fingerprint: Option<u64>,
    same_state_failures: u32,
    pending_reobserve_reason: Option<String>,
    note: Option<String>,
    credential_request: Option<Value>,
}

impl<'a> LoopState<'a> {
    fn new(
        goal: &str,
        tab_id: &str,
        control: &'a Receiver<Value>,
        limits: &'a Limits,
        deadline: Instant,
    ) -> Self {
        Self {
            goal: goal.to_string(),
            tab_id: tab_id.to_string(),
            limits,
            deadline,
            pump: ControlPump::new(control, limits.max_steering),
            metrics: Metrics::default(),
            plan: Vec::new(),
            observation: None,
            needs_observation: true,
            invalid_outputs: 0,
            last_failure_fingerprint: None,
            same_state_failures: 0,
            pending_reobserve_reason: None,
            note: None,
            credential_request: None,
        }
    }

    /// 观察刷新后同步登录凭证请求：只有当前页面出现密码输入框且地址是
    /// 合法 http/https 来源时才带上，其余接管原因不携带。
    fn sync_credential_request(&mut self, observation: &Observation) {
        self.credential_request = if observation.has_password {
            observation.credential_request("", anvil_session::clock::unix_millis())
        } else {
            None
        };
    }

    fn report(
        &self,
        progress: &mut dyn FnMut(Value),
        status: &str,
        detail: &str,
        step: Option<u64>,
    ) {
        let plan = if self.plan.is_empty() {
            None
        } else {
            Some(self.plan.as_slice())
        };
        progress(progress_value(status, detail, plan, step, &self.tab_id));
    }

    fn handoff(
        &mut self,
        progress: &mut dyn FnMut(Value),
        reason: String,
    ) -> Result<LoopOutcome, String> {
        self.metrics.handoffs = self.metrics.handoffs.saturating_add(1);
        let reason = match clean_detail(&reason, 400) {
            empty if empty.is_empty() => "浏览器子代理已交由用户接管".to_string(),
            cleaned => cleaned,
        };
        self.report(progress, "handoff", &reason, Some(self.metrics.steps));
        Ok(LoopOutcome::Handoff {
            reason,
            credential_request: self.credential_request.clone(),
        })
    }

    fn stopped(
        &mut self,
        progress: &mut dyn FnMut(Value),
        reason: String,
    ) -> Result<LoopOutcome, String> {
        let reason = clean_detail(&reason, 400);
        self.report(progress, "stopped", &reason, Some(self.metrics.steps));
        Err(reason)
    }

    fn failed(
        &mut self,
        progress: &mut dyn FnMut(Value),
        reason: String,
    ) -> Result<LoopOutcome, String> {
        let reason = clean_detail(&reason, 400);
        self.report(progress, "failed", &reason, Some(self.metrics.steps));
        Err(reason)
    }

    fn terminal_event(
        &mut self,
        event: ControlEvent,
        progress: &mut dyn FnMut(Value),
    ) -> Option<Result<LoopOutcome, String>> {
        match event {
            ControlEvent::None | ControlEvent::Steer(_) => None,
            ControlEvent::Stop => Some(self.stopped(progress, "浏览器子代理已停止（用户停止）".to_string())),
            ControlEvent::Handoff(reason) => Some(self.handoff(
                progress,
                reason.unwrap_or_else(|| "用户要求接管浏览器任务".to_string()),
            )),
            ControlEvent::Hidden => Some(self.handoff(
                progress,
                "应用窗口不可见或浏览器面板已隐藏，已暂停网页动作".to_string(),
            )),
            ControlEvent::Disconnect => Some(self.stopped(
                progress,
                "控制通道已断开，浏览器子代理停止".to_string(),
            )),
        }
    }

    fn planner_stopped(
        &mut self,
        tag: &str,
        progress: &mut dyn FnMut(Value),
    ) -> Result<LoopOutcome, String> {
        if tag == "budget" {
            return self.handoff(progress, "超出规划时间预算，已安全暂停".to_string());
        }
        if tag == "handoff" || tag.starts_with("handoff:") {
            let reason = tag.strip_prefix("handoff:").unwrap_or("").trim();
            let reason = if reason.is_empty() {
                "用户要求接管浏览器任务".to_string()
            } else {
                clean_detail(reason, 400)
            };
            return self.handoff(progress, reason);
        }
        match tag {
            "stop" => self.stopped(progress, "浏览器子代理已停止（用户停止）".to_string()),
            "hidden" => self.handoff(
                progress,
                "应用窗口不可见或浏览器面板已隐藏，已暂停网页动作".to_string(),
            ),
            "disconnect" => {
                self.stopped(progress, "控制通道已断开，浏览器子代理停止".to_string())
            }
            other => self.handoff(
                progress,
                format!("浏览器子代理已安全暂停（{}）", clean_detail(other, 120)),
            ),
        }
    }

    fn gate_host<H: Host>(
        &mut self,
        host: &mut H,
        progress: &mut dyn FnMut(Value),
    ) -> Option<Result<LoopOutcome, String>> {
        match host.check(&self.tab_id) {
            TabState::Ready => None,
            TabState::Lost(reason) => Some(self.handoff(progress, reason)),
            TabState::Hidden(reason) => {
                Some(self.handoff(progress, format!("{reason}，已暂停网页动作")))
            }
        }
    }

    fn run<H: Host, P: Planner>(
        &mut self,
        host: &mut H,
        planner: &mut P,
        progress: &mut dyn FnMut(Value),
    ) -> Result<LoopOutcome, String> {
        loop {
            if let Some(event) = self.pump.drain_interrupts()
                && let Some(outcome) = self.terminal_event(event, progress)
            {
                return outcome;
            }
            if Instant::now() >= self.deadline {
                return self.handoff(progress, "超出总时间预算，已安全暂停".to_string());
            }
            if self.metrics.decisions >= self.limits.max_decisions as u64 {
                return self.handoff(
                    progress,
                    format!(
                        "超出规划决策预算（{} 次），已安全暂停",
                        self.limits.max_decisions
                    ),
                );
            }
            if let Some(outcome) = self.gate_host(host, progress) {
                return outcome;
            }

            if self.needs_observation {
                if Instant::now() >= self.deadline {
                    return self.handoff(progress, "超出总时间预算，已安全暂停".to_string());
                }
                match host.observe(&self.tab_id, self.limits) {
                    Ok(observation) => {
                        self.metrics.browser_calls = self.metrics.browser_calls.saturating_add(1);
                        self.metrics.observations = self.metrics.observations.saturating_add(1);
                        if let Some(outcome) = self.gate_host(host, progress) {
                            return outcome;
                        }
                        self.sync_credential_request(&observation);
                        if let Some(reason) = observation.requires_handoff() {
                            return self.handoff(progress, reason);
                        }
                        let fingerprint = observation.fingerprint();
                        if let Some(failure) = self.pending_reobserve_reason.take() {
                            if self.last_failure_fingerprint == Some(fingerprint) {
                                self.same_state_failures =
                                    self.same_state_failures.saturating_add(1);
                            } else {
                                self.last_failure_fingerprint = Some(fingerprint);
                                self.same_state_failures = 1;
                            }
                            if self.same_state_failures > self.limits.max_state_retries as u32 {
                                return self.handoff(
                                    progress,
                                    format!(
                                        "同一页面状态重复失败（{}），已停止重试并交还用户",
                                        clean_detail(&failure, 160)
                                    ),
                                );
                            }
                            self.note = Some(format!(
                                "{}；请基于最新观察调整计划，不要重复同一失败动作",
                                clean_detail(&failure, 200)
                            ));
                        }
                        self.observation = Some(observation);
                        self.needs_observation = false;
                    }
                    Err(error) => {
                        self.metrics.browser_calls = self.metrics.browser_calls.saturating_add(1);
                        self.metrics.failures = self.metrics.failures.saturating_add(1);
                        if let Some(outcome) = self.gate_host(host, progress) {
                            return outcome;
                        }
                        return self.handoff(
                            progress,
                            format!(
                                "无法观察专属标签页面（{}），已安全暂停",
                                clean_detail(&error, 160)
                            ),
                        );
                    }
                }
            }

            if let Some(event) = self.pump.drain_interrupts()
                && let Some(outcome) = self.terminal_event(event, progress)
            {
                return outcome;
            }

            let steering = self.pump.take_steering();
            if !steering.is_empty() {
                self.metrics.steers =
                    self.metrics.steers.saturating_add(steering.len() as u64);
                self.report(
                    progress,
                    "running",
                    "补充要求已生效，已纳入本轮规划",
                    Some(self.metrics.steps),
                );
            }
            let request = PlanRequest {
                goal: self.goal.clone(),
                tab_id: self.tab_id.clone(),
                plan: self.plan.clone(),
                step: Some(self.metrics.steps),
                observation: self
                    .observation
                    .as_ref()
                    .map(|observation| observation.compact_json(self.limits.max_observation_chars)),
                observation_summary: self
                    .observation
                    .as_ref()
                    .map(Observation::summary_line),
                steering,
                note: self.note.take(),
                max_batch_steps: self.limits.max_batch_steps,
                max_plan_steps: self.limits.max_plan_steps,
                deadline: self.deadline,
            };

            if Instant::now() >= self.deadline {
                return self.handoff(progress, "超出总时间预算，已安全暂停".to_string());
            }
            self.metrics.decisions = self.metrics.decisions.saturating_add(1);
            let decide_result = {
                let mut poll = || self.pump.poll_for_planner();
                planner.decide(&request, &mut poll)
            };
            let raw = match decide_result {
                Ok(raw) => raw,
                Err(PlannerError::Failed(error)) => {
                    self.metrics.failures = self.metrics.failures.saturating_add(1);
                    return self.failed(
                        progress,
                        format!("浏览器子代理 Pi 失败：{}", clean_detail(&error, 300)),
                    );
                }
                Err(PlannerError::Stopped(tag)) => return self.planner_stopped(&tag, progress),
            };

            if let Some(event) = self.pump.drain_interrupts()
                && let Some(outcome) = self.terminal_event(event, progress)
            {
                return outcome;
            }
            if self.pump.has_pending_steering() {
                self.report(
                    progress,
                    "running",
                    "已接收补充要求，旧计划作废并将在下一步重新规划",
                    Some(self.metrics.steps),
                );
                self.note = Some("用户补充要求已到达，请更新计划后再给出步骤".to_string());
                continue;
            }

            let output = match plan::parse_plan_output(&raw, &self.tab_id, self.limits) {
                Ok(output) => {
                    self.invalid_outputs = 0;
                    output
                }
                Err(error) => {
                    self.invalid_outputs = self.invalid_outputs.saturating_add(1);
                    self.metrics.failures = self.metrics.failures.saturating_add(1);
                    if self.invalid_outputs > self.limits.max_plan_retries {
                        return self.failed(
                            progress,
                            format!(
                                "浏览器子代理规划输出无效（已重试 {} 次）：{}",
                                self.limits.max_plan_retries,
                                clean_detail(&error, 300)
                            ),
                        );
                    }
                    self.note = Some(format!(
                        "上一次规划输出无效（{}）。请只输出符合协议的单个 JSON 对象。",
                        clean_detail(&error, 200)
                    ));
                    continue;
                }
            };

            if !output.plan.is_empty() && output.plan != self.plan {
                self.plan = output.plan.clone();
                self.report(
                    progress,
                    "running",
                    &format!("浏览器计划已更新（{} 步）", self.plan.len()),
                    Some(self.metrics.steps),
                );
            }

            if let Some(reason) = output.handoff {
                return self.handoff(progress, reason);
            }
            if output.done {
                if let Some(outcome) = self.gate_host(host, progress) {
                    return outcome;
                }
                let summary = match output.summary {
                    Some(summary) if !summary.trim().is_empty() => summary,
                    _ => "浏览器子代理报告目标已完成".to_string(),
                };
                self.report(progress, "completed", &summary, Some(self.metrics.steps));
                return Ok(LoopOutcome::Completed { summary });
            }
            if output.steps.is_empty() {
                if !output.plan.is_empty() {
                    self.note = Some(
                        "计划已记录。请给出可执行的 steps，或输出 done/handoff。".to_string(),
                    );
                    continue;
                }
                self.invalid_outputs = self.invalid_outputs.saturating_add(1);
                self.metrics.failures = self.metrics.failures.saturating_add(1);
                if self.invalid_outputs > self.limits.max_plan_retries {
                    return self.failed(
                        progress,
                        "浏览器子代理未给出可执行步骤、完成结果或接管理由".to_string(),
                    );
                }
                self.note = Some(
                    "输出没有 steps，也没有 done/handoff。请给出下一步步骤，或输出 done/handoff。"
                        .to_string(),
                );
                continue;
            }

            match self.execute_batch(&output.steps, host, progress) {
                BatchEnd::Done => {
                    self.needs_observation = true;
                    self.last_failure_fingerprint = None;
                    self.same_state_failures = 0;
                    continue;
                }
                BatchEnd::Replan { note } => {
                    self.needs_observation = true;
                    self.note = Some(note);
                    continue;
                }
                BatchEnd::ReobserveFailed { reason } => {
                    self.needs_observation = true;
                    self.pending_reobserve_reason = Some(reason);
                    continue;
                }
                BatchEnd::Steering => {
                    self.needs_observation = true;
                    continue;
                }
                BatchEnd::Handoff(reason) => return self.handoff(progress, reason),
                BatchEnd::Stopped(reason) => return self.stopped(progress, reason),
            }
        }
    }

    fn execute_batch<H: Host>(
        &mut self,
        steps: &[Step],
        host: &mut H,
        progress: &mut dyn FnMut(Value),
    ) -> BatchEnd {
        for (index, step) in steps.iter().enumerate() {
            if Instant::now() >= self.deadline {
                return BatchEnd::Handoff("超出总时间预算，已安全暂停".to_string());
            }
            if self.metrics.steps >= self.limits.max_steps as u64 {
                return BatchEnd::Handoff(format!(
                    "超出步骤预算（{} 步），已安全暂停",
                    self.limits.max_steps
                ));
            }
            if let Some(event) = self.pump.drain_interrupts() {
                return match event {
                    ControlEvent::Stop => {
                        BatchEnd::Stopped("浏览器子代理已停止（用户停止）".to_string())
                    }
                    ControlEvent::Handoff(reason) => BatchEnd::Handoff(
                        reason.unwrap_or_else(|| "用户要求接管浏览器任务".to_string()),
                    ),
                    ControlEvent::Hidden => {
                        BatchEnd::Handoff("应用窗口不可见或浏览器面板已隐藏，已暂停网页动作".to_string())
                    }
                    ControlEvent::Disconnect => {
                        BatchEnd::Stopped("控制通道已断开，浏览器子代理停止".to_string())
                    }
                    ControlEvent::None | ControlEvent::Steer(_) => unreachable!(),
                };
            }
            if self.pump.has_pending_steering() {
                self.report(
                    progress,
                    "running",
                    "已接收补充要求，中止本批剩余步骤并将在下一步纳入计划",
                    Some(self.metrics.steps),
                );
                return BatchEnd::Steering;
            }
            match host.check(&self.tab_id) {
                TabState::Ready => {}
                TabState::Lost(reason) => return BatchEnd::Handoff(reason),
                TabState::Hidden(reason) => {
                    return BatchEnd::Handoff(format!("{reason}，已暂停网页动作"));
                }
            }
            if let Err(reason) = preflight_step(&self.tab_id, step) {
                return BatchEnd::Handoff(reason);
            }
            if let Some(reason) = plan::step_handoff_reason(step, self.observation.as_ref()) {
                return BatchEnd::Handoff(reason);
            }
            self.report(
                progress,
                "running",
                &format!("执行 {}", step.detail()),
                Some(self.metrics.steps.saturating_add(1)),
            );
            let reply = host.execute(step);
            self.metrics.steps = self.metrics.steps.saturating_add(1);
            self.metrics.browser_calls = self.metrics.browser_calls.saturating_add(1);

            match host.check(&self.tab_id) {
                TabState::Ready => {}
                TabState::Lost(reason) => return BatchEnd::Handoff(reason),
                TabState::Hidden(reason) => {
                    return BatchEnd::Handoff(format!("{reason}，已暂停网页动作"));
                }
            }
            if let Some(event) = self.pump.drain_interrupts() {
                return match event {
                    ControlEvent::Stop => {
                        BatchEnd::Stopped("浏览器子代理已停止（用户停止）".to_string())
                    }
                    ControlEvent::Handoff(reason) => BatchEnd::Handoff(
                        reason.unwrap_or_else(|| "用户要求接管浏览器任务".to_string()),
                    ),
                    ControlEvent::Hidden => {
                        BatchEnd::Handoff("应用窗口不可见或浏览器面板已隐藏，已暂停网页动作".to_string())
                    }
                    ControlEvent::Disconnect => {
                        BatchEnd::Stopped("控制通道已断开，浏览器子代理停止".to_string())
                    }
                    ControlEvent::None | ControlEvent::Steer(_) => unreachable!(),
                };
            }
            let steering_arrived = self.pump.has_pending_steering();

            let ok = reply.get("ok").and_then(Value::as_bool) == Some(true);
            if !ok {
                self.metrics.failures = self.metrics.failures.saturating_add(1);
                return match plan::classify_failure(&reply) {
                    FailureAction::Ambiguous(reason) => BatchEnd::Handoff(reason),
                    FailureAction::Handoff(reason) => BatchEnd::Handoff(reason),
                    FailureAction::Reobserve(reason) => BatchEnd::ReobserveFailed { reason },
                };
            }

            let before_url = self
                .observation
                .as_ref()
                .map(|observation| observation.url.clone())
                .unwrap_or_default();
            let mut observation = self.observation.clone().unwrap_or_default();
            observation.apply_reply(&reply, self.limits);
            let url_changed = !before_url.is_empty()
                && !observation.url.is_empty()
                && observation.url != before_url;
            let observation_handoff = observation.requires_handoff();
            self.sync_credential_request(&observation);
            self.observation = Some(observation);
            if let Some(reason) = observation_handoff {
                return BatchEnd::Handoff(reason);
            }
            if steering_arrived {
                self.report(
                    progress,
                    "running",
                    "已接收补充要求，中止本批剩余步骤并将在下一步纳入计划",
                    Some(self.metrics.steps),
                );
                return BatchEnd::Steering;
            }
            let last = index + 1 == steps.len();
            if url_changed && !last {
                return BatchEnd::Replan {
                    note: "页面地址已变化，已中止本批剩余步骤并重新观察".to_string(),
                };
            }
        }
        BatchEnd::Done
    }
}
