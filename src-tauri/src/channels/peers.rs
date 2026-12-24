//! Project a channel's configured allowlist into placeholder peer rows.
//!
//! DingTalk proactive pushes address a staffId or conversationId directly, so a
//! recipient is usable before the user has ever messaged the bot. The peers
//! table only held inbound conversations, which made the recipient picker look
//! empty until the first message arrived. These helpers mirror the configured
//! allowlist into placeholder rows (`session_id == ""`) without ever touching
//! an existing peer, and prune placeholders that left the allowlist.

use std::collections::HashSet;

use anvil_catalog::Store;
use anvil_catalog::channel::{ChannelPeerRecord, ChannelRecord, KIND_DINGTALK_BOT};

/// Ensure every allowlisted staffId/group conversationId has a peer row.
///
/// Idempotent: an existing row (placeholder or real conversation) is left
/// untouched, so `created_at`, `peer_name` and `session_id` never change here.
/// When a key appears in both lists, the direct staff entry wins. Placeholder
/// rows that are no longer allowlisted are removed; rows with a real session
/// are always kept.
pub(crate) fn sync_allowlisted_peers(
    store: &Store,
    channel: &ChannelRecord,
) -> Result<(), String> {
    if !channel.kind.eq_ignore_ascii_case(KIND_DINGTALK_BOT) {
        return Ok(());
    }
    let now = anvil_catalog::clock::now_rfc3339();
    let mut keep = HashSet::new();
    let members = channel
        .allowed_staff_ids()
        .into_iter()
        .map(|key| (key, "direct"))
        .chain(
            channel
                .allowed_group_ids()
                .into_iter()
                .map(|key| (key, "group")),
        );
    for (key, kind) in members {
        if !keep.insert(key.clone()) {
            continue;
        }
        let existing = store
            .channel_peer(&channel.id, &key)
            .map_err(|error| error.to_wire())?;
        if existing.is_some() {
            continue;
        }
        let record = ChannelPeerRecord {
            channel_id: channel.id.clone(),
            peer_key: key,
            peer_kind: kind.to_string(),
            peer_name: String::new(),
            session_id: String::new(),
            last_active_at: String::new(),
            created_at: now.clone(),
        };
        store
            .upsert_channel_peer(&record)
            .map_err(|error| error.to_wire())?;
    }
    let peers = store
        .channel_peers(&channel.id)
        .map_err(|error| error.to_wire())?;
    for peer in peers {
        if peer.session_id.trim().is_empty() && !keep.contains(&peer.peer_key) {
            store
                .delete_channel_peer(&channel.id, &peer.peer_key)
                .map_err(|error| error.to_wire())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use anvil_catalog::Store;
    use anvil_catalog::channel::{ChannelPeerRecord, ChannelRecord, KIND_DINGTALK_BOT};
    use serde_json::{Map, json};

    use super::*;

    fn temp_store(prefix: &str) -> (Store, PathBuf) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "anvil-peers-{prefix}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let store = Store::open(&root.join("catalog.sqlite")).unwrap();
        (store, root)
    }

    fn channel(id: &str, staff: &str, groups: &str) -> ChannelRecord {
        let mut config = Map::new();
        config.insert("appKey".into(), json!("ding-app-key"));
        config.insert("appSecret".into(), json!("top-secret-value"));
        config.insert("robotCode".into(), json!("robot-code"));
        config.insert("allowedStaffIds".into(), json!(staff));
        config.insert("allowedGroupIds".into(), json!(groups));
        config.insert("permission".into(), json!("readonly"));
        ChannelRecord {
            id: id.to_string(),
            kind: KIND_DINGTALK_BOT.to_string(),
            name: "值班渠道".to_string(),
            agent_id: "agent-1".to_string(),
            config,
            enabled: true,
            status: "running".to_string(),
            last_error: None,
            last_connected_at: None,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-01T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn projects_direct_and_group_allowlists_idempotently() {
        let (store, root) = temp_store("project");
        let row = channel("ch_1", "staff-1, staff-2\nstaff-1", "cid-1,cid-2");
        store.save_channel(&row).unwrap();

        sync_allowlisted_peers(&store, &row).unwrap();
        let first = store.channel_peers("ch_1").unwrap();
        assert_eq!(first.len(), 4);
        let direct: Vec<_> = first
            .iter()
            .filter(|peer| peer.peer_kind == "direct")
            .map(|peer| peer.peer_key.as_str())
            .collect();
        let group: Vec<_> = first
            .iter()
            .filter(|peer| peer.peer_kind == "group")
            .map(|peer| peer.peer_key.as_str())
            .collect();
        assert_eq!(direct, vec!["staff-1", "staff-2"]);
        assert_eq!(group, vec!["cid-1", "cid-2"]);
        for peer in &first {
            assert_eq!(peer.peer_name, "");
            assert_eq!(peer.session_id, "");
            assert_eq!(peer.last_active_at, "");
            assert!(!peer.created_at.is_empty());
        }
        let stamps: Vec<_> = first
            .iter()
            .map(|peer| (peer.peer_key.clone(), peer.created_at.clone()))
            .collect();

        // Second run changes nothing, including created_at.
        sync_allowlisted_peers(&store, &row).unwrap();
        let second = store.channel_peers("ch_1").unwrap();
        assert_eq!(second.len(), first.len());
        let second_stamps: Vec<_> = second
            .iter()
            .map(|peer| (peer.peer_key.clone(), peer.created_at.clone()))
            .collect();
        let mut sorted_first = stamps.clone();
        let mut sorted_second = second_stamps;
        sorted_first.sort();
        sorted_second.sort();
        assert_eq!(sorted_first, sorted_second);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn never_overwrites_a_real_peer_or_keeps_stale_placeholders_for_real_rows() {
        let (store, root) = temp_store("preserve");
        let row = channel("ch_1", "staff-1,staff-2", "cid-1");
        store.save_channel(&row).unwrap();
        let real = ChannelPeerRecord {
            channel_id: "ch_1".to_string(),
            peer_key: "staff-1".to_string(),
            peer_kind: "direct".to_string(),
            peer_name: "张三".to_string(),
            session_id: "session-1".to_string(),
            last_active_at: "2026-02-01T00:00:00Z".to_string(),
            created_at: "2026-01-15T00:00:00Z".to_string(),
        };
        store.upsert_channel_peer(&real).unwrap();

        sync_allowlisted_peers(&store, &row).unwrap();
        let loaded = store.channel_peer("ch_1", "staff-1").unwrap().unwrap();
        assert_eq!(loaded, real);

        // Removing staff-2 from the allowlist prunes its placeholder.
        let updated = channel("ch_1", "staff-1", "cid-1");
        sync_allowlisted_peers(&store, &updated).unwrap();
        let rows = store.channel_peers("ch_1").unwrap();
        assert!(rows.iter().all(|peer| peer.peer_key != "staff-2"));
        assert!(rows.iter().any(|peer| peer.peer_key == "cid-1"));

        // A real conversation for a removed id is never deleted.
        let mut removed_value = real.clone();
        removed_value.peer_key = "staff-9".to_string();
        store.upsert_channel_peer(&removed_value).unwrap();
        sync_allowlisted_peers(&store, &updated).unwrap();
        assert!(store.channel_peer("ch_1", "staff-9").unwrap().is_some());

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn duplicate_between_staff_and_group_stays_a_single_direct_peer() {
        let (store, root) = temp_store("dupe");
        let row = channel("ch_1", "same-id", "same-id");
        store.save_channel(&row).unwrap();
        sync_allowlisted_peers(&store, &row).unwrap();
        let rows = store.channel_peers("ch_1").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].peer_key, "same-id");
        assert_eq!(rows[0].peer_kind, "direct");
        let _ = std::fs::remove_dir_all(root);
    }
}
