//! IM channel domain (DingTalk bot first).

pub mod bridge;
pub mod commands;
pub mod dingtalk;
pub mod engine;
pub mod media;
pub(crate) mod peers;
pub mod push;
pub mod runtime;
pub mod split;

/// Event emitted when channel runtime status changes.
pub const CHANNELS_EVENT: &str = "anvil://channels";
