//! SUPERBOT host-side boundary (main Bot actions and dedicated browser agent).
//!
//! Recovery checkpoint: this module restores the minimal compilable boundary
//! for the paused work-in-progress modules. The CORE coordinator (state
//! machine, host IPC, command registration, scheduler) is not implemented in
//! this checkpoint, and the paused `tests.rs` that specifies it is deliberately
//! left untouched and undeclared until the next SUPERBOT-CORE task wires the
//! coordinator. Unfinished capabilities stay fail-closed.

pub(crate) mod actions;
pub(crate) mod browser;
mod pi;
mod store;

#[cfg(test)]
mod boundary_tests;
