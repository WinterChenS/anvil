//! SUPERBOT-WEB parent module: bounded limits, single-flight guard and the
//! dedicated browser sub-agent entry.
//!
//! `run` opens one dedicated isolated tab through `host::AppHost`, starts one
//! long-lived bundled Pi planner (`pi::PiPlanner`), and drives the bounded loop
//! in `runner`. The module-level guard enforces the design rule that only one
//! browser sub-agent may hold the browser at a time; unavailable host
//! preconditions fail closed instead of falling back to any external Pi,
//! shared tab or synthetic success.

#[allow(dead_code)]
pub(crate) mod collab;
#[cfg(test)]
mod collab_tests;
mod control;
pub(crate) mod host;
pub(crate) mod native;
pub(crate) mod observation;
// B2 host-bound `browser-operator` tool session (loopback tool server,
// generated agent/extension/binding). Covered here by fake-host and loopback
// tests; the production caller arrives with the B3 native browser dispatch,
// so the not-yet-wired surface is allowed dead code until then.
#[allow(dead_code)]
pub(crate) mod operator;
#[allow(dead_code)]
pub(crate) mod operator_credentials;
#[allow(dead_code)]
mod operator_extension;
#[allow(dead_code)]
pub(crate) mod operator_server;
mod pi;
pub(crate) mod plan;
mod runner;

#[cfg(test)]
mod guard_tests;
#[cfg(test)]
mod loop_tests;
#[cfg(test)]
mod native_tests;
#[cfg(test)]
mod operator_credentials_tests;
#[cfg(test)]
mod operator_tests;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anvil_catalog::runtime::bundled::BundledPi;
use serde_json::Value;
use tauri::{AppHandle, Manager};

use crate::session::SessionState;
use crate::state::HostState;

use host::AppHost;
use host::Host as _;

/// Maximum user goal length accepted for one browser task.
pub(super) const MAX_GOAL_CHARS: usize = 4000;

/// Bounds shared by planning, observation and the host adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Limits {
    /// Maximum refs carried into one observation / prompt.
    pub(crate) max_refs: usize,
    /// Maximum entries the model may plan.
    pub max_plan_steps: usize,
    /// Maximum steps the host executes in one validated batch.
    pub max_batch_steps: usize,
    /// Maximum browser actions executed across the whole task.
    pub max_steps: usize,
    /// Maximum planner turns across the whole task.
    pub max_decisions: usize,
    /// Bounded retries for invalid planner output.
    pub max_plan_retries: usize,
    /// Bounded replans after repeated failures on the same page state.
    pub max_state_retries: usize,
    /// Maximum queued steering messages carried into one plan request.
    pub max_steering: usize,
    /// Maximum characters of compact observation sent to the planner.
    pub max_observation_chars: usize,
    /// Wall-clock budget for the whole browser task.
    pub budget: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_refs: 30,
            max_plan_steps: 12,
            max_batch_steps: 4,
            max_steps: 32,
            max_decisions: 16,
            max_plan_retries: 2,
            max_state_retries: 1,
            max_steering: 8,
            max_observation_chars: 4096,
            budget: Duration::from_secs(180),
        }
    }
}

/// Reason the dedicated browser agent fails closed when its host preconditions
/// are missing or another task already holds the browser.
///
/// Kept as a function so the fail-closed state is testable without a Tauri app.
pub(super) fn disabled_reason() -> String {
    "superbot browser: 宿主前置条件不满足时 fail-closed（无 bundled Pi、浏览器运行时未就绪、无法确认专属标签或已有任务在运行）；SUPERBOT-WEB 主循环需要专属标签与可见性门禁全部通过".to_string()
}

/// Module-level single-flight guard: only one browser sub-agent may own the
/// dedicated browser path at a time. A second concurrent entry fails closed.
static BROWSER_TASK_ACTIVE: AtomicBool = AtomicBool::new(false);

pub(crate) struct BrowserTaskGuard;

impl BrowserTaskGuard {
    pub(crate) fn acquire() -> Result<Self, String> {
        if BROWSER_TASK_ACTIVE
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            Ok(Self)
        } else {
            Err(
                "superbot browser: 已有浏览器子代理任务在运行（同一时刻仅允许一个，fail-closed）"
                    .to_string(),
            )
        }
    }
}

impl Drop for BrowserTaskGuard {
    fn drop(&mut self) {
        BROWSER_TASK_ACTIVE.store(false, Ordering::SeqCst);
    }
}

pub(super) fn validate_goal(goal: &str) -> Result<String, String> {
    let trimmed = goal.trim();
    if trimmed.is_empty() {
        return Err("superbot browser: 浏览器目标不能为空".to_string());
    }
    if trimmed.chars().count() > MAX_GOAL_CHARS {
        return Err(format!(
            "superbot browser: 浏览器目标超过 {MAX_GOAL_CHARS} 字符上限"
        ));
    }
    Ok(trimmed.to_string())
}

fn bundled_pi(app: &AppHandle) -> Result<Arc<BundledPi>, String> {
    let Some(state) = app.try_state::<SessionState>() else {
        return Err(disabled_reason());
    };
    if let Some(bundle) = state.bundled_pi() {
        return Ok(bundle);
    }
    if let Some(reason) = state.pi_failure() {
        return Err(format!("superbot browser: 本机 bundled Pi 不可用：{reason}"));
    }
    Err("superbot browser: 本机 bundled Pi 尚未就绪".to_string())
}

/// Browser task execution backend. Production selects the native
/// `browser-operator` path when native execution is enabled on the verified
/// platform and the runtime switch is native (the default there). Unsupported
/// platforms and an explicit persisted legacy switch keep the legacy planner;
/// native failures fail closed with no silent legacy fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BrowserBackend {
    Legacy,
    Native,
}

/// Pure native-vs-legacy decision helper so backend selection is testable
/// without a Tauri app or process.
#[must_use]
pub(super) fn browser_backend(
    native_enabled: bool,
    platform_supported: bool,
    mode: anvil_session::native_subagents::SubagentRuntimeMode,
) -> BrowserBackend {
    if native_enabled
        && platform_supported
        && mode == anvil_session::native_subagents::SubagentRuntimeMode::Native
    {
        BrowserBackend::Native
    } else {
        BrowserBackend::Legacy
    }
}

fn task_dir(app: &AppHandle) -> PathBuf {
    let base = app
        .try_state::<HostState>()
        .map(|state| state.config.data_dir.clone())
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| std::env::temp_dir().join("anvil-superbot"));
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    base.join("superbot")
        .join("browser")
        .join(format!("task-{}-{stamp}", std::process::id()))
}

/// Browser sub-agent entry promised by the module interface.
///
/// On the verified platform with the default (or explicit) native runtime
/// switch, the task runs through the host-controlled native `browser-operator`
/// lifecycle; unsupported platforms and an explicit persisted `legacy` switch
/// keep the legacy planner fallback. Any gate/policy/platform/bundle failure
/// on the native path fails closed rather than silently falling back to the
/// legacy planner.
///
/// Both paths hold one `BrowserTaskGuard`; the native path owns its dedicated
/// tab/tool server/generated files/runner cleanup, while the legacy path keeps
/// the exact previous behaviour.
#[allow(dead_code)]
pub(super) fn run(
    app: &AppHandle,
    goal: &str,
    control: &Receiver<Value>,
    progress: &mut dyn FnMut(Value),
) -> Result<Value, String> {
    run_with_previous(app, goal, control, progress, None)
}

/// Like [`run`], but carries the last Super Bot-owned isolated tab id into the
/// native path so a follow-up task continues that exact tab when it is still
/// usable. The legacy planner path ignores it and keeps opening a fresh
/// dedicated tab; ordinary-agent browser behavior is untouched.
pub(super) fn run_with_previous(
    app: &AppHandle,
    goal: &str,
    control: &Receiver<Value>,
    progress: &mut dyn FnMut(Value),
    previous_tab: Option<&str>,
) -> Result<Value, String> {
    let goal = validate_goal(goal)?;
    let _guard = BrowserTaskGuard::acquire()?;
    let native_enabled = anvil_session::native_subagents::native_execution_enabled();
    let platform_supported = anvil_session::native_subagents::native_platform_supported();
    let mode = anvil_session::native_subagents::read_mode(&app_data_dir(app));
    match browser_backend(native_enabled, platform_supported, mode) {
        BrowserBackend::Legacy => run_legacy(app, &goal, control, progress),
        BrowserBackend::Native => native::run_native_with_previous(
            app,
            &goal,
            control,
            progress,
            native_enabled,
            previous_tab,
        ),
    }
}

/// Data directory used to resolve the persisted runtime-mode switch; matches
/// the native/superbot paths with a temp fallback so selection stays testable.
fn app_data_dir(app: &AppHandle) -> PathBuf {
    app.try_state::<HostState>()
        .map(|state| state.config.data_dir.clone())
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| std::env::temp_dir().join("anvil-superbot"))
}

/// Legacy planner path (unsupported platforms or explicit persisted legacy).
fn run_legacy(
    app: &AppHandle,
    goal: &str,
    control: &Receiver<Value>,
    progress: &mut dyn FnMut(Value),
) -> Result<Value, String> {
    let bundle = bundled_pi(app)?;
    let mut host = AppHost::prepare(app)?;
    let tab_id = host.tab_id().to_string();
    let dir = task_dir(app);
    let mut planner = match pi::PiPlanner::start(&bundle, &dir) {
        Ok(planner) => planner,
        Err(error) => {
            host.cleanup(&tab_id, false);
            let _ = std::fs::remove_dir_all(&dir);
            return Err(error);
        }
    };
    let limits = Limits::default();
    let result = runner::run_agent(&mut host, &mut planner, goal, control, progress, &limits);
    let _ = std::fs::remove_dir_all(&dir);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_keep_batching_and_observation_bounded() {
        let limits = Limits::default();
        assert!(limits.max_refs >= 1 && limits.max_refs <= 40);
        assert!(limits.max_plan_steps >= 1 && limits.max_plan_steps <= 24);
        assert!(limits.max_batch_steps >= 1 && limits.max_batch_steps <= 8);
        assert!(limits.max_steps >= limits.max_batch_steps);
        assert!(limits.max_decisions >= 1);
        assert!(limits.max_plan_retries <= 4);
        assert!(limits.max_state_retries <= 4);
        assert!(limits.max_steering >= 1 && limits.max_steering <= 16);
        assert!(limits.max_observation_chars >= 512 && limits.max_observation_chars <= 8192);
        assert!(limits.budget > Duration::ZERO);
    }

    #[test]
    fn browser_entry_is_explicitly_disabled_fail_closed() {
        let reason = disabled_reason();
        assert!(reason.contains("fail-closed"), "{reason}");
        assert!(reason.contains("SUPERBOT-WEB"), "{reason}");
    }
}
