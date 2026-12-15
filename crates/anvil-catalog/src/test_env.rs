//! One lock for the process-wide state two test modules share.
//!
//! `providers::config_dir` honours `PI_CODING_AGENT_DIR`, and both the MCP tests
//! and the provider-store tests point that variable at a scratch agent directory
//! of their own. The variable is process-wide while libtest runs tests in
//! parallel, so the two suites raced: a provider write landed in the MCP fixture
//! (or the reverse), and the loser failed with "No such file or directory" in a
//! file it had just created. Running either module on its own was green, which
//! is exactly why this hid for so long.
//!
//! The fix is a lock, not more clever isolation: a test that moves that variable
//! holds it for its whole body. Nothing in production takes it.

use std::sync::{Mutex, MutexGuard, OnceLock};

/// Serialises every test that reads or writes `PI_CODING_AGENT_DIR`.
pub(crate) fn agent_dir() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        // A test that panicked mid-body must not turn every later test into a
        // panic of its own: the variable it moved is restored on unwind.
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
