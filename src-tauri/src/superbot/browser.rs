//! SUPERBOT-WEB parent module: bounded limits and the browser sub-agent entry.
//!
//! This checkpoint only restores the module boundary and the pure planning,
//! observation and host-gating helpers. The long-lived Pi sub-agent loop that
//! drives a dedicated tab end to end belongs to the next SUPERBOT-WEB /
//! SUPERBOT-WEB-GUARD tasks and is explicitly disabled (fail-closed) here: the
//! entry never reports success, never opens a tab and never starts a process.

mod control;
mod host;
mod observation;
mod pi;
mod plan;

use std::sync::mpsc::Receiver;

use tauri::AppHandle;

use serde_json::Value;

/// Bounds shared by planning, observation and the host adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Limits {
    /// Maximum refs carried into one observation / prompt.
    pub max_refs: usize,
    /// Maximum entries the model may plan.
    pub max_plan_steps: usize,
    /// Maximum steps the host executes in one validated batch.
    pub max_batch_steps: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_refs: 30,
            max_plan_steps: 12,
            max_batch_steps: 4,
        }
    }
}

/// Reason the dedicated browser agent entry is closed in this checkpoint.
///
/// Kept as a function so the fail-closed state is testable without a Tauri app.
pub(super) fn disabled_reason() -> String {
    "superbot browser: 浏览器专用子代理在此检查点尚未启用（fail-closed）；需要 SUPERBOT-WEB/WEB-GUARD 完成主循环、标签归属与可见性接线".to_string()
}

/// Browser sub-agent entry promised by the module interface.
///
/// Fail-closed until SUPERBOT-WEB/WEB-GUARD lands: returns an explicit error
/// without creating a tab, spawning Pi, calling the bridge or reporting a
/// synthetic success.
pub(super) fn run(
    _app: &AppHandle,
    _goal: &str,
    _control: &Receiver<Value>,
    _progress: &mut dyn FnMut(Value),
) -> Result<Value, String> {
    Err(disabled_reason())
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
    }

    #[test]
    fn browser_entry_is_explicitly_disabled_fail_closed() {
        let reason = disabled_reason();
        assert!(reason.contains("fail-closed"), "{reason}");
        assert!(reason.contains("SUPERBOT-WEB"), "{reason}");
    }
}
