//! One-time host-held prepared actions.
//!
//! `prepare` records the exact action, normalised args, host-bound
//! preconditions and expiry in this process, and returns an unguessable token
//! with the public preview. `execute` only accepts a token that was issued
//! here, consumes it on first use, and revalidates every precondition against
//! the live stores. A model cannot fabricate approval or replay a confirmed
//! action.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

/// How long a prepared action (especially an approval card) stays valid.
///
/// The single host value is 5 minutes; the IPC contract
/// (`docs/superpowers/specs/2026-12-25-superbot-ipc.md`) was reconciled to it
/// in SUPERBOT-GATE and CORE's `APPROVAL_TTL_MS` points at this constant.
pub(super) const ACTION_TTL_MS: i64 = 5 * 60 * 1000;

/// One prepared action held by the host.
#[derive(Debug, Clone)]
pub(super) struct Pending {
    pub name: String,
    /// Authoritative normalised arguments used for execution.
    pub args: Value,
    /// Redacted copy returned to the host/UI as the action payload.
    pub public_args: Value,
    pub preconditions: Value,
    pub requires_approval: bool,
    pub preview: String,
    pub expires_at_ms: i64,
    /// Explicit gate-open seam provenance for `dispatch_subagent`. Production
    /// prepare always records false; only tests pass true with a temp policy.
    pub dispatch_gate_open: bool,
}

fn table() -> &'static Mutex<HashMap<String, Pending>> {
    static PENDING: OnceLock<Mutex<HashMap<String, Pending>>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_token() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or_default();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("sbp-{}-{}-{seq}", std::process::id(), now)
}

/// Record one prepared action and return its one-time token.
pub(super) fn insert(pending: Pending) -> Result<String, String> {
    let token = next_token();
    let mut guard = table()
        .lock()
        .map_err(|_| "superbot actions: pending lock poisoned".to_string())?;
    // Keep the table bounded even if a page prepares actions and never
    // answers: expired entries have no effect and can be dropped.
    let now = now_ms();
    guard.retain(|_, item| item.expires_at_ms >= now);
    if guard.len() >= 512 {
        return Err("superbot actions: too many pending approvals; finish or expire older ones first".to_string());
    }
    guard.insert(token.clone(), pending);
    Ok(token)
}

/// Consume one prepared action. Any attempt consumes it, so a rejected or
/// conflicted confirmation requires a new prepare and a fresh user decision.
pub(super) fn take(token: &str, now_ms: i64) -> Result<Pending, String> {
    if token.trim().is_empty() {
        return Err("superbot actions: prepared action is missing its host token".to_string());
    }
    let mut guard = table()
        .lock()
        .map_err(|_| "superbot actions: pending lock poisoned".to_string())?;
    let Some(pending) = guard.remove(token) else {
        return Err("superbot actions: unknown, forged or already used prepared action; call prepare again".to_string());
    };
    if now_ms > pending.expires_at_ms {
        return Err("superbot actions: prepared action expired; call prepare again".to_string());
    }
    Ok(pending)
}

/// Current wall clock in milliseconds; tests inject their own time instead.
pub(super) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_millis() as i64)
        .unwrap_or_default()
}
