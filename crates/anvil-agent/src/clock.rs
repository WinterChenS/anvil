//! Time and identifier allocation without external dependencies.
//!
//! The crate deliberately uses `u64` milliseconds since the Unix epoch and
//! process-local monotonic counters instead of `chrono`/`uuid`. Tests inject a
//! [`ManualClock`] so expiry and timestamp assertions are deterministic.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Wall clock used by stores, logs and the policy engine.
pub trait Clock: Send + Sync {
    /// Milliseconds since the Unix epoch, saturating instead of panicking.
    fn now_ms(&self) -> u64;
}

/// Real system clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        unix_ms()
    }
}

/// Current Unix time in milliseconds, saturating at `0` before 1970 and at
/// `u64::MAX` for absurd clocks.
#[must_use]
pub fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

/// Deterministic clock for tests and replay harnesses.
#[derive(Debug, Clone)]
pub struct ManualClock {
    now: std::sync::Arc<Mutex<u64>>,
}

impl ManualClock {
    /// Start at `now_ms`.
    #[must_use]
    pub fn new(now_ms: u64) -> Self {
        Self {
            now: std::sync::Arc::new(Mutex::new(now_ms)),
        }
    }

    /// Add `delta_ms` to the clock (saturating).
    pub fn advance(&self, delta_ms: u64) {
        let mut guard = self
            .now
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = guard.saturating_add(delta_ms);
    }

    /// Move the clock to an exact value.
    pub fn set(&self, now_ms: u64) {
        let mut guard = self
            .now
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = now_ms;
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> u64 {
        *self
            .now
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Allocate a collision-resistant identifier with a human-readable prefix.
///
/// The value combines the current millisecond, the process id and a
/// process-local counter, so identifiers stay unique across restarts without a
/// persisted sequence. `prefix` is expected to be a short static label such as
/// `approval`, `grant` or `audit`.
#[must_use]
pub fn next_id(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let serial = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!(
        "{prefix}-{:x}-{:x}-{serial:x}",
        unix_ms(),
        std::process::id()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_clock_tracks_advance_and_set() {
        let clock = ManualClock::new(1_000);
        assert_eq!(clock.now_ms(), 1_000);
        clock.advance(250);
        assert_eq!(clock.now_ms(), 1_250);
        clock.set(42);
        assert_eq!(clock.now_ms(), 42);
    }

    #[test]
    fn manual_clock_saturates() {
        let clock = ManualClock::new(u64::MAX - 5);
        clock.advance(100);
        assert_eq!(clock.now_ms(), u64::MAX);
    }

    #[test]
    fn identifiers_are_unique_and_prefixed() {
        let first = next_id("approval");
        let second = next_id("approval");
        assert!(first.starts_with("approval-"));
        assert_ne!(first, second);
    }

    #[test]
    fn system_clock_is_non_zero() {
        assert!(SystemClock.now_ms() > 0);
    }
}
