//! SUPERBOT-APP: restricted application actions for the main Bot.
//!
//! The public surface is four functions:
//! * `catalog` lists the allowed actions and the honest capability matrix;
//! * `context` returns bounded relevant user memories, obeying the switches;
//! * `prepare` validates args, binds host preconditions and issues a one-time
//!   host token/preview (and `requiresApproval`);
//! * `execute` consumes the host-held prepared record, checks the local UI
//!   decision for approval-gated writes, revalidates live state and performs the
//!   real service call through the existing catalog/session/connector/schedule/channel code.

mod host;
mod pending;
mod schema;
pub(crate) use schema::redact_text;
#[cfg(test)]
mod attachments_tests;
#[cfg(test)]
mod dispatch_real_tests;
#[cfg(test)]
mod dispatch_tests;
#[cfg(test)]
mod service_tests;
#[cfg(test)]
mod tests;

use serde_json::Value;
use tauri::{AppHandle, Manager};

use crate::session::SessionState;

use host::AppExternal;

/// Single host approval TTL (5 minutes), shared with the CORE coordinator.
pub(super) const ACTION_TTL_MS: i64 = pending::ACTION_TTL_MS;

/// Actions and capabilities exposed to the main Bot. Read-only; no secrets.
pub(super) fn catalog() -> Value {
    schema::catalog_value()
}

/// Bounded relevant memories for one turn, obeying the memory switches.
pub(super) fn context(app: &AppHandle, query: &str) -> Value {
    let Some(state) = app.try_state::<SessionState>() else {
        return serde_json::json!({
            "ok": false,
            "inject": false,
            "memories": [],
            "truncated": false,
            "error": "session service is not ready",
        });
    };
    host::context_with(&state, query)
}

/// Validate an action request, bind host preconditions and return the public
/// prepared payload. The model never supplies approval or a host token.
pub(super) fn prepare(app: &AppHandle, name: &str, args: &Value) -> Result<Value, String> {
    let state = app
        .try_state::<SessionState>()
        .ok_or_else(|| "superbot actions: session service is not ready".to_string())?;
    host::prepare_with(
        &state,
        name,
        args,
        pending::now_ms(),
        pending::ACTION_TTL_MS,
    )
}

/// Execute only a prepared payload issued by this host. Revalidates every
/// precondition on live stores; an approval-gated write requires
/// `approved == true` from the local UI, while automatic actions execute
/// silently, and the prepared record is consumed exactly once.
pub(super) fn execute(app: &AppHandle, prepared: &Value, approved: bool) -> Result<Value, String> {
    let state = app
        .try_state::<SessionState>()
        .ok_or_else(|| "superbot actions: session service is not ready".to_string())?;
    let external = AppExternal { app };
    host::execute_with(&state, &external, prepared, approved, pending::now_ms())
}

/// Same as [`execute`], carrying the coordinator task id so a generic subagent
/// dispatch can be cancelled explicitly while its sync launch is in flight.
pub(super) fn execute_task(
    app: &AppHandle,
    task_id: Option<&str>,
    prepared: &Value,
    approved: bool,
) -> Result<Value, String> {
    execute_task_with_progress(app, task_id, prepared, approved, &mut |_| {})
}

/// Same as [`execute_task`], forwarding bounded progress updates (for example
/// the delegated session id) reported before a blocking session run.
pub(super) fn execute_task_with_progress(
    app: &AppHandle,
    task_id: Option<&str>,
    prepared: &Value,
    approved: bool,
    progress: &mut dyn FnMut(Value),
) -> Result<Value, String> {
    let state = app
        .try_state::<SessionState>()
        .ok_or_else(|| "superbot actions: session service is not ready".to_string())?;
    let external = AppExternal { app };
    host::execute_with_task_progress(
        &state,
        &external,
        task_id,
        prepared,
        approved,
        pending::now_ms(),
        progress,
    )
}

/// Bounded host redaction for generic subagent result text before it enters
/// the timeline queue or task detail.
pub(crate) fn redact_output(text: &str, max_chars: usize) -> String {
    schema::redact_text(text, max_chars)
}
