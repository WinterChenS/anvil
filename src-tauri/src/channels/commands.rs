//! Tauri commands for managing IM channels.
//!
//! The catalogue owns validation/redaction (`anvil_catalog::channel`); this
//! module turns a save draft into a stored row, asks the supervisor to reload
//! or stop the channel, and returns the page's masked overview.

use std::sync::atomic::{AtomicU64, Ordering};

use anvil_catalog::channel::{
    self, ChannelPeerRecord, ChannelRecord, ChannelType, KIND_DINGTALK_BOT, STATUS_STOPPED,
};
use anvil_catalog::model::AgentRecord;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tauri::{AppHandle, Emitter, State};

use crate::catalog::CatalogState;
use crate::channels::CHANNELS_EVENT;
use crate::channels::peers;
use crate::channels::runtime;

/// Everything the channels page renders: available types, stored channels
/// with secrets masked, and the agents a channel can bind to.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelOverview {
    pub types: Vec<ChannelType>,
    pub channels: Vec<ChannelView>,
    pub agents: Vec<ChannelAgentView>,
}

/// One channel as the page lists it. `config` is the public/redacted form.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelView {
    pub id: String,
    pub kind: String,
    pub kind_name: String,
    pub name: String,
    pub agent_id: String,
    pub agent_name: String,
    pub enabled: bool,
    pub status: String,
    pub last_error: Option<String>,
    pub last_connected_at: Option<String>,
    pub config: Map<String, Value>,
    pub secrets_set: Vec<String>,
    pub peer_count: u64,
    pub created_at: String,
    pub updated_at: String,
}

/// One catalog agent a channel may bind to.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelAgentView {
    pub id: String,
    pub name: String,
    pub runtime_id: String,
    pub model_id: String,
    pub permission: String,
    pub enabled: bool,
}

/// One peer (direct sender or group) mapped to an Anvil session.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelPeerView {
    pub peer_key: String,
    pub peer_kind: String,
    pub peer_name: String,
    pub session_id: String,
    pub last_active_at: String,
}

/// What the add / edit dialog sends.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelDraft {
    pub id: Option<String>,
    pub kind: String,
    pub name: String,
    pub agent_id: String,
    pub enabled: bool,
    #[serde(default)]
    pub config: Map<String, Value>,
}

/// Assemble the page payload. Pure so the masking/agent/peer-count contract
/// can be tested without Tauri or the store.
pub fn build_overview(
    rows: Vec<ChannelRecord>,
    agents: Vec<AgentRecord>,
    peers: Vec<ChannelPeerRecord>,
) -> ChannelOverview {
    let mut peer_counts = std::collections::BTreeMap::<String, u64>::new();
    for peer in peers {
        *peer_counts.entry(peer.channel_id).or_default() += 1;
    }

    let mut channels = Vec::with_capacity(rows.len());
    for row in rows {
        let (kind_name, config, secrets_set) = match channel::descriptor(&row.kind) {
            Some(kind) => {
                let (config, secrets_set) = kind.public_config(&row.config);
                (kind.name.to_string(), config, secrets_set)
            }
            // Unknown kind rows stay visible so the user can delete them.
            None => (row.kind.clone(), Map::new(), Vec::new()),
        };
        let agent_name = agents
            .iter()
            .find(|agent| agent.id == row.agent_id)
            .map(|agent| agent.name.clone())
            .unwrap_or_default();
        channels.push(ChannelView {
            peer_count: peer_counts.get(&row.id).copied().unwrap_or(0),
            id: row.id,
            kind: row.kind,
            kind_name,
            name: row.name,
            agent_id: row.agent_id,
            agent_name,
            enabled: row.enabled,
            status: row.status,
            last_error: row.last_error,
            last_connected_at: row.last_connected_at,
            config,
            secrets_set,
            created_at: row.created_at,
            updated_at: row.updated_at,
        });
    }

    let agents = agents
        .into_iter()
        .map(|agent| ChannelAgentView {
            id: agent.id,
            name: agent.name,
            runtime_id: agent.runtime_id,
            model_id: agent.model_id,
            permission: agent.permission,
            enabled: agent.enabled,
        })
        .collect();

    ChannelOverview {
        types: channel::types(),
        channels,
        agents,
    }
}

fn peer_views(rows: Vec<ChannelPeerRecord>) -> Vec<ChannelPeerView> {
    rows.into_iter()
        .map(|row| ChannelPeerView {
            peer_key: row.peer_key,
            peer_kind: row.peer_kind,
            peer_name: row.peer_name,
            session_id: row.session_id,
            last_active_at: row.last_active_at,
        })
        .collect()
}

/// A fresh channel id: `ch_<millis>_<seq>`, unique inside this process and
/// checked against rows written by earlier runs.
fn next_id(store: &anvil_catalog::Store) -> Result<String, String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_millis())
        .unwrap_or_default();
    loop {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = format!("ch_{millis}_{seq}");
        if store
            .channel(&candidate)
            .map_err(|error| error.to_wire())?
            .is_none()
        {
            return Ok(candidate);
        }
    }
}

pub(crate) fn load_overview(state: &CatalogState) -> Result<ChannelOverview, String> {
    state.with_service(|service| {
        let store = service.store();
        let rows = store.channels().map_err(|error| error.to_wire())?;
        let agents = store.agents().map_err(|error| error.to_wire())?;
        let mut peer_rows = Vec::new();
        for row in &rows {
            peers::sync_allowlisted_peers(store, row)?;
            peer_rows.extend(
                store
                    .channel_peers(&row.id)
                    .map_err(|error| error.to_wire())?,
            );
        }
        Ok(build_overview(rows, agents, peer_rows))
    })
}

#[tauri::command]
pub async fn channels_overview(state: State<'_, CatalogState>) -> Result<ChannelOverview, String> {
    load_overview(&state)
}

pub(crate) fn save_for_state(
    state: &CatalogState,
    draft: ChannelDraft,
) -> Result<(String, bool, ChannelOverview), String> {
    let kind = channel::descriptor(&draft.kind)
        .ok_or_else(|| format!("不支持的渠道类型：{}", draft.kind))?;
    if kind.id != KIND_DINGTALK_BOT {
        return Err(format!("不支持的渠道类型：{}", kind.id));
    }
    let name = draft.name.trim().to_string();
    if name.is_empty() {
        return Err("请给这个渠道起个名字".to_string());
    }
    let agent_id = draft.agent_id.trim().to_string();
    if agent_id.is_empty() {
        return Err("请选择绑定的 Agent".to_string());
    }
    let now = anvil_catalog::clock::now_rfc3339();
    let (id, enabled) = state.with_service(|service| {
        let store = service.store();
        let existing = match &draft.id {
            Some(id) => match store.channel(id).map_err(|error| error.to_wire())? {
                Some(row) => Some(row),
                None => return Err(format!("没有这个渠道：{id}")),
            },
            None => None,
        };
        // Editing keeps the type it was created with: a channel cannot change
        // kind and keep its stored secrets.
        if let Some(row) = &existing {
            if !row.kind.eq_ignore_ascii_case(kind.id) {
                return Err("渠道类型不能修改；请新建一个再删除旧的".to_string());
            }
        }
        let agent = store
            .agent(&agent_id)
            .map_err(|error| error.to_wire())?
            .ok_or_else(|| format!("没有这个 Agent：{agent_id}"))?;
        if !agent.enabled {
            return Err(format!("Agent {} 已停用，不能绑定渠道", agent.name));
        }
        let saved_config = existing.as_ref().map(|row| &row.config);
        kind.validate(&draft.config, saved_config)
            .map_err(|error| error.to_wire())?;
        let config = kind.normalize(&draft.config, saved_config);
        let id = match &existing {
            Some(row) => row.id.clone(),
            None => next_id(store)?,
        };
        let (created_at, status, last_error, last_connected_at) = match &existing {
            Some(row) => (
                row.created_at.clone(),
                row.status.clone(),
                row.last_error.clone(),
                row.last_connected_at.clone(),
            ),
            None => (now.clone(), STATUS_STOPPED.to_string(), None, None),
        };
        let row = ChannelRecord {
            id: id.clone(),
            kind: kind.id.to_string(),
            name: name.clone(),
            agent_id: agent_id.clone(),
            config,
            enabled: draft.enabled,
            status,
            last_error,
            last_connected_at,
            created_at,
            updated_at: now.clone(),
        };
        store.save_channel(&row).map_err(|error| error.to_wire())?;
        peers::sync_allowlisted_peers(store, &row)?;
        Ok((id, draft.enabled))
    })?;
    let overview = load_overview(state)?;
    Ok((id, enabled, overview))
}

#[tauri::command]
pub async fn channel_save(
    app: AppHandle,
    state: State<'_, CatalogState>,
    draft: ChannelDraft,
) -> Result<ChannelOverview, String> {
    let (id, enabled, overview) = save_for_state(&state, draft)?;
    if enabled {
        runtime::reload(&app, &id);
    } else {
        runtime::stop_channel(&app, &id);
    }
    Ok(overview)
}

pub(crate) fn delete_for_state(state: &CatalogState, id: &str) -> Result<ChannelOverview, String> {
    state.with_service(|service| {
        service
            .store()
            .delete_channel(id)
            .map_err(|error| error.to_wire())
    })?;
    load_overview(state)
}

#[tauri::command]
pub async fn channel_delete(
    app: AppHandle,
    state: State<'_, CatalogState>,
    id: String,
) -> Result<ChannelOverview, String> {
    runtime::stop_channel(&app, &id);
    delete_for_state(&state, &id)
}

pub(crate) fn toggle_for_state(
    state: &CatalogState,
    id: &str,
    enabled: bool,
) -> Result<ChannelOverview, String> {
    let now = anvil_catalog::clock::now_rfc3339();
    state.with_service(|service| {
        service
            .store()
            .set_channel_enabled(id, enabled, &now)
            .map_err(|error| error.to_wire())
    })?;
    load_overview(state)
}

#[tauri::command]
pub async fn channel_toggle(
    app: AppHandle,
    state: State<'_, CatalogState>,
    id: String,
    enabled: bool,
) -> Result<ChannelOverview, String> {
    let overview = toggle_for_state(&state, &id, enabled)?;
    if enabled {
        runtime::reload(&app, &id);
    } else {
        runtime::stop_channel(&app, &id);
    }
    Ok(overview)
}

#[tauri::command]
pub async fn channel_restart(
    app: AppHandle,
    state: State<'_, CatalogState>,
    id: String,
) -> Result<ChannelOverview, String> {
    runtime::reload(&app, &id);
    channels_overview(state).await
}

pub(crate) fn peers_for_state(
    state: &CatalogState,
    id: &str,
) -> Result<Vec<ChannelPeerView>, String> {
    state.with_service(|service| {
        let store = service.store();
        let channel = store
            .channel(id)
            .map_err(|error| error.to_wire())?
            .ok_or_else(|| format!("没有这个渠道：{id}"))?;
        peers::sync_allowlisted_peers(store, &channel)?;
        let rows = store.channel_peers(id).map_err(|error| error.to_wire())?;
        Ok(peer_views(rows))
    })
}

#[tauri::command]
pub async fn channel_peers(
    state: State<'_, CatalogState>,
    id: String,
) -> Result<Vec<ChannelPeerView>, String> {
    peers_for_state(&state, &id)
}

#[tauri::command]
pub async fn channel_rename_peer(
    app: AppHandle,
    state: State<'_, CatalogState>,
    id: String,
    peer_key: String,
    name: String,
) -> Result<Vec<ChannelPeerView>, String> {
    let trimmed = name.trim().to_string();
    let length = trimmed.chars().count();
    if length == 0 {
        return Err("会话名称不能为空".to_string());
    }
    if length > 128 {
        return Err("会话名称不能超过 128 个字符".to_string());
    }
    let peers = state.with_service(|service| {
        let store = service.store();
        if store
            .channel(&id)
            .map_err(|error| error.to_wire())?
            .is_none()
        {
            return Err(format!("没有这个渠道：{id}"));
        }
        if store
            .channel_peer(&id, &peer_key)
            .map_err(|error| error.to_wire())?
            .is_none()
        {
            return Err(format!("该渠道下没有这个会话：{peer_key}"));
        }
        store
            .rename_channel_peer(&id, &peer_key, &trimmed)
            .map_err(|error| error.to_wire())?;
        let rows = store.channel_peers(&id).map_err(|error| error.to_wire())?;
        Ok(peer_views(rows))
    })?;
    if let Err(error) = app.emit(CHANNELS_EVENT, json!({ "channelId": id })) {
        eprintln!("anvil: channel {id}: emit peer rename failed: {error}");
    }
    Ok(peers)
}

/// Push a test message from the channels page to one existing peer.
///
/// Shares [`crate::channels::push::push_text`] with the loopback bridge: the
/// channel must be enabled, the peer must exist and empty text is rejected.
#[tauri::command]
pub async fn channel_push(
    app: AppHandle,
    state: State<'_, CatalogState>,
    id: String,
    peer_key: String,
    text: String,
) -> Result<usize, String> {
    let _ = &state;
    if text.trim().is_empty() {
        return Err("推送内容不能为空".to_string());
    }
    crate::channels::push::push_text(&app, &id, &peer_key, &text, &[])
}

#[cfg(test)]
mod tests {
    use anvil_catalog::channel::{
        ChannelPeerRecord, ChannelRecord, KIND_DINGTALK_BOT, STATUS_RUNNING,
    };
    use anvil_catalog::model::AgentRecord;
    use serde_json::{Map, json};

    use super::*;

    fn channel(id: &str, enabled: bool, status: &str) -> ChannelRecord {
        let mut config = Map::new();
        config.insert("appKey".into(), json!("ding-app-key"));
        config.insert("appSecret".into(), json!("top-secret-value"));
        config.insert("robotCode".into(), json!("robot-code"));
        config.insert("allowedStaffIds".into(), json!("staff-1"));
        config.insert("allowedGroupIds".into(), json!(""));
        config.insert("permission".into(), json!("readonly"));
        ChannelRecord {
            id: id.to_string(),
            kind: KIND_DINGTALK_BOT.to_string(),
            name: "值班渠道".to_string(),
            agent_id: "agent-1".to_string(),
            config,
            enabled,
            status: status.to_string(),
            last_error: None,
            last_connected_at: Some("2026-01-01T00:00:00Z".into()),
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:01Z".into(),
        }
    }

    fn agent(id: &str, name: &str) -> AgentRecord {
        let mut row = AgentRecord::default_persona();
        row.id = id.to_string();
        row.name = name.to_string();
        row.runtime_id = "pi".into();
        row.model_id = "model-1".into();
        row.permission = "medium".into();
        row.enabled = true;
        row
    }

    fn peer(channel_id: &str, key: &str, kind: &str, name: &str) -> ChannelPeerRecord {
        ChannelPeerRecord {
            channel_id: channel_id.to_string(),
            peer_key: key.to_string(),
            peer_kind: kind.to_string(),
            peer_name: name.to_string(),
            session_id: format!("session-{key}"),
            last_active_at: "2026-01-02T00:00:00Z".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn allowlist_placeholders_are_counted_in_overview_peer_count() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "anvil-commands-overview-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let store = anvil_catalog::Store::open(&root.join("catalog.sqlite")).unwrap();
        let mut row = channel("ch_1_0", true, STATUS_RUNNING);
        row.config.insert(
            "allowedStaffIds".into(),
            json!("staff-1, staff-2"),
        );
        row.config.insert("allowedGroupIds".into(), json!("cid-1"));
        store.save_channel(&row).unwrap();
        crate::channels::peers::sync_allowlisted_peers(&store, &row).unwrap();
        let peer_rows = store.channel_peers("ch_1_0").unwrap();
        let overview = build_overview(vec![row], vec![agent("agent-1", "值班助手")], peer_rows);
        assert_eq!(overview.channels[0].peer_count, 3);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn build_overview_masks_secrets_and_resolves_agent_and_peer_count() {
        let overview = build_overview(
            vec![channel("ch_1_0", true, STATUS_RUNNING)],
            vec![agent("agent-1", "值班助手")],
            vec![peer("ch_1_0", "staff-1", "direct", "张三")],
        );

        assert_eq!(overview.types.len(), 1);
        assert_eq!(overview.types[0].id, KIND_DINGTALK_BOT);
        assert_eq!(overview.channels.len(), 1);
        let view = &overview.channels[0];
        assert_eq!(view.agent_name, "值班助手");
        assert_eq!(view.kind_name, "钉钉机器人");
        assert_eq!(view.config["appKey"], json!("ding-app-key"));
        assert_eq!(view.config["appSecret"], json!(""));
        assert_eq!(view.secrets_set, vec!["appSecret".to_string()]);
        assert_eq!(view.peer_count, 1);
        assert_eq!(view.status, STATUS_RUNNING);
        assert_eq!(
            view.last_connected_at.as_deref(),
            Some("2026-01-01T00:00:00Z")
        );
        assert!(
            !serde_json::to_string(&view.config)
                .unwrap()
                .contains("top-secret-value")
        );
        assert_eq!(overview.agents.len(), 1);
        assert_eq!(overview.agents[0].id, "agent-1");
        assert_eq!(overview.agents[0].name, "值班助手");
        assert_eq!(overview.agents[0].runtime_id, "pi");
        assert_eq!(overview.agents[0].model_id, "model-1");
        assert_eq!(overview.agents[0].permission, "medium");
        assert!(overview.agents[0].enabled);
    }

    #[test]
    fn build_overview_counts_peers_per_channel_and_tolerates_unknown_agent() {
        let mut missing_agent_channel = channel("ch_2_0", false, "stopped");
        missing_agent_channel.agent_id = "deleted-agent".into();
        let overview = build_overview(
            vec![
                channel("ch_1_0", true, STATUS_RUNNING),
                missing_agent_channel,
            ],
            vec![agent("agent-1", "值班助手")],
            vec![
                peer("ch_1_0", "staff-1", "direct", "张三"),
                peer("ch_1_0", "cid-1", "group", "项目群"),
                peer("ch_2_0", "staff-2", "direct", "李四"),
            ],
        );

        assert_eq!(overview.channels[0].peer_count, 2);
        assert_eq!(overview.channels[1].peer_count, 1);
        assert_eq!(overview.channels[1].agent_name, "");
    }
}
