//! Host seam for Anvi workspace subagents (`agent.spawn/send/wait/stop`, ANVI-ARCH-05).
//!
//! The main agent tool loop never fabricates subagent state or results.
//! Production binds [`NativeAgentService`] over the existing Pi native
//! subagent dispatch pipeline (`superbot::subagent::dispatch_anvi` /
//! `tick_anvi` / `cancel_anvi`) with a host-selected model resolved from the
//! bundled Pi defaults (`resolve_anvi_agent_model`); the native platform,
//! lifecycle, policy, bundle and owner-session gates stay in force. Tests
//! inject a scripted fake through `Superbot::set_agent_service`, and the
//! default [`UnavailableAgentService`] fails closed with a structured error.

use tauri::{AppHandle, Manager};

use crate::session::SessionState;

/// Bounded non-sensitive host label for one Anvi subagent dispatch.
pub(crate) const ANVI_AGENT_LABEL: &str = "anvi:agent";

/// One validated host request to start a subagent. Role mapping (including
/// the `browser` refusal and the read-only `worker` mapping) happens in the
/// host hub before this seam is called; `native_role` is always one of the
/// host-readonly native roles (`scout` / `reviewer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentDispatchRequest {
    pub agent_id: String,
    pub role: String,
    pub native_role: String,
    pub brief: String,
    pub timeout_ms: u64,
}

/// Result of one dispatch. Async native dispatch returns `state == "running"`
/// with the real run id; a terminal outcome is only reported when the
/// dispatcher itself returned one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentDispatchOutcome {
    pub run_id: String,
    pub state: String,
    pub text: String,
    pub error: Option<String>,
}

/// One observer tick for a running subagent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AgentTickOutcome {
    pub terminal: bool,
    pub delivered: bool,
    pub ok: bool,
    pub detail: String,
    /// Native terminal state (`completed`/`failed`/`stopped`/`interrupted`)
    /// when the observer could read it from the binding or delivery report.
    pub state: Option<String>,
}

/// Host-side subagent dispatch/observer seam.
pub(crate) trait AgentService: Send + Sync {
    /// `agent.spawn`: start one native subagent run.
    fn dispatch(&self, request: &AgentDispatchRequest) -> Result<AgentDispatchOutcome, String>;
    /// `agent.wait`: one host observer tick for a run (never invents state).
    fn tick(&self, agent_id: &str, run_id: &str) -> Result<AgentTickOutcome, String>;
    /// `agent.stop`: stop/cancel one owned run; never signals an unowned pid.
    fn cancel(&self, agent_id: &str, run_id: Option<&str>, reason: &str) -> Result<(), String>;
}

/// Fail-closed default until the host injects a real multi-agent service.
#[derive(Debug, Default)]
pub(crate) struct UnavailableAgentService;

impl AgentService for UnavailableAgentService {
    fn dispatch(&self, _request: &AgentDispatchRequest) -> Result<AgentDispatchOutcome, String> {
        Err(unavailable_error("agent.spawn"))
    }

    fn tick(&self, _agent_id: &str, _run_id: &str) -> Result<AgentTickOutcome, String> {
        Err(unavailable_error("agent.wait"))
    }

    fn cancel(&self, _agent_id: &str, _run_id: Option<&str>, _reason: &str) -> Result<(), String> {
        Err(unavailable_error("agent.stop"))
    }
}

fn unavailable_error(tool: &str) -> String {
    format!(
        "多 Agent 服务尚未接入：{tool} 没有可用的 AgentService 实现（宿主没有启动、观察或停止任何子代理）"
    )
}

/// Production implementation over the existing Pi native subagent pipeline.
/// It resolves the host session lazily from the managed `SessionState` on
/// every call so it never holds a stale session handle.
pub(crate) struct NativeAgentService {
    app: AppHandle,
}

impl NativeAgentService {
    pub(crate) fn new(app: AppHandle) -> Self {
        Self { app }
    }

    fn session(&self) -> Result<tauri::State<'_, SessionState>, String> {
        self.app
            .try_state::<SessionState>()
            .ok_or_else(|| "多 Agent 服务不可用：session service is not ready".to_string())
    }
}

impl AgentService for NativeAgentService {
    fn dispatch(&self, request: &AgentDispatchRequest) -> Result<AgentDispatchOutcome, String> {
        if !super::subagent::ANVI_AGENT_ROLES.contains(&request.native_role.as_str()) {
            return Err(format!(
                "agent.spawn 拒绝原生角色 {}：只允许宿主只读角色 scout/reviewer（原生 worker 写权限已禁用）",
                request.native_role
            ));
        }
        let state = self.session()?;
        let (model, thinking) =
            super::browser::native::resolve_anvi_agent_model(&state)?;
        let (provider, model_id) = model
            .split_once('/')
            .ok_or_else(|| "agent.spawn 无法解析宿主默认模型（缺少 provider/id）".to_string())?;
        let dispatch_request = super::subagent::DispatchRequest {
            mode: super::subagent::DispatchMode::Async,
            agent: request.native_role.clone(),
            brief: request.brief.clone(),
            model: model.clone(),
            provider: provider.to_string(),
            model_id: model_id.to_string(),
            thinking: thinking.clone(),
            label: Some(ANVI_AGENT_LABEL.to_string()),
            timeout_ms: request.timeout_ms,
            gate_open: false,
        };
        let outcome = super::subagent::dispatch_anvi(
            &state,
            &dispatch_request,
            Some(&request.agent_id),
        )?;
        let state_name = match outcome.state.as_str() {
            "started" => "running".to_string(),
            other => other.to_string(),
        };
        let error = outcome
            .error
            .map(|value| bounded_redacted(&value, 400));
        let text = bounded_redacted(&outcome.text, 2_000);
        Ok(AgentDispatchOutcome {
            run_id: outcome.run_id,
            state: state_name,
            text,
            error,
        })
    }

    fn tick(&self, _agent_id: &str, run_id: &str) -> Result<AgentTickOutcome, String> {
        let state = self.session()?;
        let outcome = super::subagent::tick_anvi(&state, run_id)?;
        Ok(AgentTickOutcome {
            terminal: outcome.terminal,
            delivered: outcome.delivered,
            ok: outcome.ok,
            detail: outcome.detail,
            state: outcome.state,
        })
    }

    fn cancel(&self, agent_id: &str, run_id: Option<&str>, _reason: &str) -> Result<(), String> {
        let state = self.session()?;
        super::subagent::cancel_anvi(&state, Some(agent_id), run_id)
    }
}

fn bounded_redacted(text: &str, max_chars: usize) -> String {
    let cleaned = super::store::clean_text(text.trim(), max_chars);
    super::actions::redact_output(&cleaned, max_chars)
}

/// Scripted multi-agent seam for tests: records every dispatch/tick/cancel call
/// and pops scripted outcomes so the host hub (idempotency, concurrency,
/// records, events, message bus, wait cursor) is exercised without any Pi.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct FakeAgentService {
    dispatches: std::sync::Mutex<Vec<(AgentDispatchRequest, usize)>>,
    dispatch_results:
        std::sync::Mutex<std::collections::VecDeque<Result<AgentDispatchOutcome, String>>>,
    ticks: std::sync::Mutex<std::collections::HashMap<String, std::collections::VecDeque<AgentTickOutcome>>>,
    tick_errors: std::sync::Mutex<std::collections::HashMap<String, std::collections::VecDeque<String>>>,
    cancels: std::sync::Mutex<Vec<(String, Option<String>, String)>>,
    cancel_results: std::sync::Mutex<std::collections::VecDeque<Result<(), String>>>,
    tick_calls: std::sync::atomic::AtomicUsize,
}

#[cfg(test)]
impl FakeAgentService {
    pub(crate) fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self::default())
    }

    pub(crate) fn push_dispatch(&self, result: Result<AgentDispatchOutcome, String>) {
        self.dispatch_results.lock().unwrap().push_back(result);
    }

    pub(crate) fn push_tick(&self, run_id: &str, outcome: AgentTickOutcome) {
        self.ticks
            .lock()
            .unwrap()
            .entry(run_id.to_string())
            .or_default()
            .push_back(outcome);
    }

    pub(crate) fn push_tick_error(&self, run_id: &str, error: &str) {
        self.tick_errors
            .lock()
            .unwrap()
            .entry(run_id.to_string())
            .or_default()
            .push_back(error.to_string());
    }

    pub(crate) fn push_cancel(&self, result: Result<(), String>) {
        self.cancel_results.lock().unwrap().push_back(result);
    }

    pub(crate) fn dispatched(&self) -> Vec<(AgentDispatchRequest, usize)> {
        self.dispatches.lock().unwrap().clone()
    }

    pub(crate) fn cancels(&self) -> Vec<(String, Option<String>, String)> {
        self.cancels.lock().unwrap().clone()
    }

    pub(crate) fn tick_call_count(&self) -> usize {
        self.tick_calls.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(test)]
impl AgentService for FakeAgentService {
    fn dispatch(&self, request: &AgentDispatchRequest) -> Result<AgentDispatchOutcome, String> {
        let active = self.cancels.lock().unwrap().len();
        self.dispatches
            .lock()
            .unwrap()
            .push((request.clone(), active));
        self.dispatch_results
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| {
                Ok(AgentDispatchOutcome {
                    run_id: format!("run-{}", request.agent_id),
                    state: "running".to_string(),
                    text: String::new(),
                    error: None,
                })
            })
    }

    fn tick(&self, _agent_id: &str, run_id: &str) -> Result<AgentTickOutcome, String> {
        self.tick_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(error) = self
            .tick_errors
            .lock()
            .unwrap()
            .get_mut(run_id)
            .and_then(|queue| queue.pop_front())
        {
            return Err(error);
        }
        Ok(self
            .ticks
            .lock()
            .unwrap()
            .get_mut(run_id)
            .and_then(|queue| queue.pop_front())
            .unwrap_or_default())
    }

    fn cancel(&self, agent_id: &str, run_id: Option<&str>, reason: &str) -> Result<(), String> {
        self.cancels.lock().unwrap().push((
            agent_id.to_string(),
            run_id.map(str::to_string),
            reason.to_string(),
        ));
        self.cancel_results
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Ok(()))
    }
}
