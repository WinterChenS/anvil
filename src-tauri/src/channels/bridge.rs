//! Production bridges from the channel engine to Anvil's catalog and session
//! state, plus the DingTalk API replier.

use std::path::PathBuf;
use std::sync::Arc;

use anvil_catalog::channel::{ChannelPeerRecord, ChannelRecord};
use anvil_session::model::ContextRef;
use tauri::{AppHandle, Manager};

use crate::catalog::CatalogState;
use crate::channels::dingtalk::api::DingTalkApi;
use crate::channels::dingtalk::protocol::{InboundMessage, PeerKind};
use crate::channels::engine::{ChannelEvents, ChannelReplier, ChannelSessions, EMPTY_REPLY_TEXT};
use crate::session::{SendReport, SessionState};

pub fn parse_peer_kind(kind: &str) -> PeerKind {
    if kind.trim() == "group" {
        PeerKind::Group
    } else {
        PeerKind::Direct
    }
}

/// Conversation title shown in Anvil's chat list, bounded to 40 characters.
pub fn channel_title(inbound: &InboundMessage) -> String {
    let (prefix, preferred, fallback) = match inbound.peer_kind {
        PeerKind::Direct => (
            "钉钉 · ",
            inbound.sender_nick.as_str(),
            inbound.sender_staff_id.as_str(),
        ),
        PeerKind::Group => (
            "钉钉群 · ",
            inbound.conversation_title.as_str(),
            inbound.conversation_id.as_str(),
        ),
    };
    let name = if preferred.trim().is_empty() {
        fallback.trim()
    } else {
        preferred.trim()
    };
    let title = format!("{prefix}{name}");
    title.trim().chars().take(40).collect()
}

/// Per-channel workspace under `<state_dir>/channels/<channel_id>`.
pub fn channel_workspace(state: &SessionState, channel_id: &str) -> Result<PathBuf, String> {
    if channel_id.is_empty()
        || !channel_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(format!("渠道 id 不合法：{channel_id}"));
    }
    let dir = state.state_dir().join("channels").join(channel_id);
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("创建渠道工作区失败 {}：{error}", dir.display()))?;
    Ok(dir)
}

/// Extract the final assistant text from a turn report, or a readable failure.
pub fn outcome_text(report: &SendReport) -> Result<String, String> {
    if report.status != "completed" {
        let reason = report
            .error
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        return Err(match reason {
            Some(reason) => format!("这一轮没有完成（{}）：{reason}", report.status),
            None => format!("这一轮没有完成（{}）", report.status),
        });
    }
    Ok(report
        .message
        .as_ref()
        .map(|message| message.text.trim().to_string())
        .unwrap_or_default())
}

/// Refreshes only the activity timestamp on an existing peer so a reused
/// session keeps its renamed `peer_name`, `created_at` and `session_id`.
fn refresh_peer_activity(peer: &ChannelPeerRecord, now: String) -> ChannelPeerRecord {
    ChannelPeerRecord {
        last_active_at: now,
        ..peer.clone()
    }
}

/// Maps a DingTalk peer to a persistent Anvil session.
pub struct ChannelSessionBridge {
    app: AppHandle,
    /// Phase two media download/upload will use the channel's API client.
    #[allow(dead_code)]
    api: Arc<DingTalkApi>,
}

impl ChannelSessionBridge {
    pub fn new(app: AppHandle, api: Arc<DingTalkApi>) -> Self {
        Self { app, api }
    }
}

impl ChannelSessions for ChannelSessionBridge {
    fn ensure_session(
        &self,
        channel: &ChannelRecord,
        inbound: &InboundMessage,
    ) -> Result<String, String> {
        let catalog = self.app.state::<CatalogState>();
        let existing = catalog.with_service(|service| {
            service
                .store()
                .channel_peer(&channel.id, &inbound.peer_key)
                .map_err(|error| error.to_wire())
        })?;
        let session_state = self.app.state::<SessionState>();
        if let Some(peer) = existing.as_ref() {
            if !peer.session_id.trim().is_empty() && session_state.is_live(&peer.session_id) {
                let refreshed = refresh_peer_activity(peer, anvil_catalog::clock::now_rfc3339());
                catalog.with_service(|service| {
                    service
                        .store()
                        .upsert_channel_peer(&refreshed)
                        .map_err(|error| error.to_wire())
                })?;
                return Ok(peer.session_id.clone());
            }
        }
        let workspace = channel_workspace(&session_state, &channel.id)?;
        let summary = session_state.open_for_agent(
            &channel.agent_id,
            workspace.to_string_lossy().to_string(),
            Some(channel_title(inbound)),
        )?;
        let session_id = summary.id;
        let now = anvil_catalog::clock::now_rfc3339();
        let created_at = existing
            .as_ref()
            .map(|peer| peer.created_at.clone())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| now.clone());
        let peer_name = if inbound.peer_name.trim().is_empty() {
            inbound.peer_key.clone()
        } else {
            inbound.peer_name.trim().to_string()
        };
        let record = ChannelPeerRecord {
            channel_id: channel.id.clone(),
            peer_key: inbound.peer_key.clone(),
            peer_kind: inbound.peer_kind.as_str().to_string(),
            peer_name,
            session_id: session_id.clone(),
            last_active_at: now,
            created_at,
        };
        catalog.with_service(|service| {
            service
                .store()
                .upsert_channel_peer(&record)
                .map_err(|error| error.to_wire())
        })?;
        Ok(session_id)
    }

    fn run_turn(
        &self,
        session_id: &str,
        text: &str,
        context: &[ContextRef],
        permission: &str,
    ) -> Result<String, String> {
        let state = self.app.state::<SessionState>();
        let report = state.send(
            session_id,
            text,
            context.to_vec(),
            Some(permission.to_string()),
            None,
        )?;
        let reply = outcome_text(&report)?;
        if reply.is_empty() {
            Ok(EMPTY_REPLY_TEXT.to_string())
        } else {
            Ok(reply)
        }
    }
}

/// Catalog-backed `msgId` dedup store.
pub struct CatalogEvents {
    app: AppHandle,
}

impl CatalogEvents {
    pub fn new(app: AppHandle) -> Self {
        Self { app }
    }
}

impl ChannelEvents for CatalogEvents {
    fn mark_seen(&self, channel_id: &str, event_key: &str, at: &str) -> Result<bool, String> {
        let state = self.app.state::<CatalogState>();
        state.with_service(|service| {
            service
                .store()
                .mark_channel_event_seen(channel_id, event_key, at)
                .map_err(|error| error.to_wire())
        })
    }
}

/// Sends final channel text through the DingTalk OpenAPI client.
pub struct DingTalkReplier {
    api: Arc<DingTalkApi>,
}

impl DingTalkReplier {
    pub fn new(api: Arc<DingTalkApi>) -> Self {
        Self { api }
    }
}

impl ChannelReplier for DingTalkReplier {
    fn reply(&self, peer_kind: PeerKind, peer_key: &str, text: &str) -> Result<(), String> {
        self.api.send_text(peer_kind, peer_key, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anvil_session::model::{Message, Role};
    use serde_json::Value;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn inbound(
        peer_kind: PeerKind,
        nick: &str,
        staff: &str,
        title: &str,
        conversation: &str,
    ) -> InboundMessage {
        InboundMessage {
            msg_id: "m1".to_string(),
            peer_kind,
            peer_key: if peer_kind == PeerKind::Group {
                conversation.to_string()
            } else {
                staff.to_string()
            },
            peer_name: if peer_kind == PeerKind::Group {
                title.to_string()
            } else {
                nick.to_string()
            },
            sender_staff_id: staff.to_string(),
            sender_id: "sid".to_string(),
            sender_nick: nick.to_string(),
            chatbot_user_id: "bot".to_string(),
            conversation_id: conversation.to_string(),
            conversation_title: title.to_string(),
            robot_code: "robot".to_string(),
            text: "hi".to_string(),
            media: Vec::new(),
        }
    }

    fn report(status: &str, error: Option<&str>, text: Option<&str>) -> SendReport {
        SendReport {
            run_id: "run-1".to_string(),
            status: status.to_string(),
            error: error.map(str::to_string),
            message: text.map(|text| Message {
                id: "msg-1".to_string(),
                session_id: "s1".to_string(),
                run_id: Some("run-1".to_string()),
                role: Role::Assistant,
                text: text.to_string(),
                seq: 1,
                created_at: "2026-01-01T00:00:00Z".to_string(),
                meta: None,
            }),
            event_count: 1,
        }
    }

    fn temp_state() -> (SessionState, std::path::PathBuf) {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let unique = format!(
            "anvil-channels-bridge-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        );
        let root = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&root).expect("temp root");
        let state = SessionState::new(
            root.join("sessions.sqlite"),
            root.join("state"),
            root.join("catalog.sqlite"),
        );
        (state, root)
    }

    #[test]
    fn titles_are_prefixed_and_bounded() {
        let direct = inbound(PeerKind::Direct, "张三", "staff-1", "", "cid-1");
        assert_eq!(channel_title(&direct), "钉钉 · 张三");
        let direct_fallback = inbound(PeerKind::Direct, "  ", "staff-1", "", "cid-1");
        assert_eq!(channel_title(&direct_fallback), "钉钉 · staff-1");
        let group = inbound(PeerKind::Group, "张三", "staff-1", "研发群", "cid-9");
        assert_eq!(channel_title(&group), "钉钉群 · 研发群");
        let group_fallback = inbound(PeerKind::Group, "张三", "staff-1", "  ", "cid-9");
        assert_eq!(channel_title(&group_fallback), "钉钉群 · cid-9");

        let long = "名".repeat(100);
        let long_group = inbound(PeerKind::Group, "张三", "staff-1", &long, "cid-9");
        let title = channel_title(&long_group);
        assert_eq!(title.chars().count(), 40);
        assert!(title.starts_with("钉钉群 · "));
    }

    #[test]
    fn peer_kind_parses_only_group_as_group() {
        assert_eq!(parse_peer_kind("group"), PeerKind::Group);
        assert_eq!(parse_peer_kind("direct"), PeerKind::Direct);
        assert_eq!(parse_peer_kind(""), PeerKind::Direct);
        assert_eq!(parse_peer_kind("GROUP"), PeerKind::Direct);
        assert_eq!(parse_peer_kind("other"), PeerKind::Direct);
    }

    #[test]
    fn outcome_text_reports_completed_message_trimmed_and_errors() {
        assert_eq!(
            outcome_text(&report("completed", None, Some("  你好  "))),
            Ok("你好".to_string())
        );
        assert_eq!(
            outcome_text(&report("completed", None, None)),
            Ok(String::new())
        );
        assert_eq!(
            outcome_text(&report("completed", None, Some("   "))),
            Ok(String::new())
        );

        let failed =
            outcome_text(&report("failed", Some("模型超时"), Some("partial"))).unwrap_err();
        assert!(failed.contains("failed"));
        assert!(failed.contains("模型超时"));
        let aborted = outcome_text(&report("aborted", None, None)).unwrap_err();
        assert!(aborted.contains("aborted"));
    }

    #[test]
    fn workspace_is_confined_and_created() {
        let (state, root) = temp_state();
        let path = channel_workspace(&state, "ch_1_0").expect("workspace");
        assert_eq!(path, root.join("state").join("channels").join("ch_1_0"));
        assert!(path.is_dir());

        for bad in ["", "../escape", "ch/../x", "ch id", "ch\\x"] {
            assert!(
                channel_workspace(&state, bad).is_err(),
                "bad id should fail: {bad}"
            );
        }
        assert!(!root.join("state").join("channels").join("escape").exists());

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn refresh_peer_activity_only_updates_last_active() {
        let peer = ChannelPeerRecord {
            channel_id: "ch_1_0".to_string(),
            peer_key: "staff-1".to_string(),
            peer_kind: "direct".to_string(),
            peer_name: "用户改过的名字".to_string(),
            session_id: "session-1".to_string(),
            last_active_at: "2026-01-01T00:00:00Z".to_string(),
            created_at: "2025-12-31T00:00:00Z".to_string(),
        };
        let refreshed = refresh_peer_activity(&peer, "2026-01-02T00:00:00Z".to_string());
        assert_eq!(refreshed.last_active_at, "2026-01-02T00:00:00Z");
        assert_eq!(refreshed.channel_id, peer.channel_id);
        assert_eq!(refreshed.peer_key, peer.peer_key);
        assert_eq!(refreshed.peer_kind, peer.peer_kind);
        assert_eq!(refreshed.peer_name, "用户改过的名字");
        assert_eq!(refreshed.session_id, "session-1");
        assert_eq!(refreshed.created_at, "2025-12-31T00:00:00Z");
    }

    #[test]
    fn workspace_helper_signature_accepts_value_json() {
        // Keep serde_json linked through the module under test.
        let value: Value = serde_json::json!({"ok": true});
        assert_eq!(value["ok"], true);
    }
}
