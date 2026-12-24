//! Proactive push to IM channel peers, shared by the loopback bridge, the
//! `channel_push` Tauri command and (later) scheduled deliveries.

use std::collections::BTreeMap;
use std::path::Path;

use anvil_catalog::channel::{
    ChannelPeerRecord, ChannelRecord, KIND_DINGTALK_BOT, STATUS_RUNNING,
};
use serde_json::{Value, json};
use tauri::{AppHandle, Manager};

use crate::catalog::CatalogState;
use crate::channels::bridge::{channel_workspace, parse_peer_kind};
use crate::channels::dingtalk::api::{DingTalkApi, DingTalkConfig};
use crate::channels::dingtalk::protocol::PeerKind;
use crate::channels::media::read_media_files;
use crate::channels::peers;
use crate::channels::split::{DEFAULT_MAX_CHARS, split_text};
use crate::session::SessionState;

/// Transport used by [`push_text_with`], injectable so tests never touch the
/// network.
pub trait PushTransport: Send + Sync {
    fn send_text(&self, peer_kind: PeerKind, peer_key: &str, text: &str) -> Result<(), String>;
    fn send_media(
        &self,
        peer_kind: PeerKind,
        peer_key: &str,
        file_name: &str,
        bytes: &[u8],
    ) -> Result<(), String>;
}

fn matches_channel(row: &ChannelRecord, needle: &str) -> bool {
    row.id.trim().eq_ignore_ascii_case(needle)
        || row.name.trim().eq_ignore_ascii_case(needle)
}

/// Resolve a channel selector (id or name, trimmed, case-insensitive) among
/// enabled, running channels of a supported kind. Ambiguous, missing, disabled,
/// stopped and unsupported channels are errors.
pub fn resolve_channel(
    channels: &[ChannelRecord],
    selector: &str,
) -> Result<ChannelRecord, String> {
    let needle = selector.trim();
    if needle.is_empty() {
        return Err("请指定渠道".to_string());
    }
    let matching: Vec<&ChannelRecord> = channels
        .iter()
        .filter(|row| matches_channel(row, needle))
        .collect();
    let enabled: Vec<&ChannelRecord> = matching
        .iter()
        .copied()
        .filter(|row| row.enabled)
        .collect();
    match enabled.len() {
        1 => {
            let channel = enabled[0].clone();
            if !channel.status.trim().eq_ignore_ascii_case(STATUS_RUNNING) {
                let status = channel.status.trim();
                let status = if status.is_empty() { "未知" } else { status };
                return Err(format!("渠道未运行：{status}（{needle}）"));
            }
            if !channel.kind.eq_ignore_ascii_case(KIND_DINGTALK_BOT) {
                return Err(format!("暂不支持该渠道类型：{}", channel.kind));
            }
            Ok(channel)
        }
        count if count > 1 => Err(format!("渠道不唯一：{needle}")),
        _ => {
            if matching.iter().any(|row| !row.enabled) {
                Err(format!("渠道已停用：{needle}"))
            } else {
                Err(format!("找不到渠道：{needle}"))
            }
        }
    }
}

/// Resolve a peer selector (peerKey or display name, trimmed, case-insensitive)
/// inside one channel. Multiple matches are refused.
pub fn resolve_peer(
    peers: &[ChannelPeerRecord],
    selector: &str,
) -> Result<ChannelPeerRecord, String> {
    let needle = selector.trim();
    if needle.is_empty() {
        return Err("请指定会话".to_string());
    }
    let matches: Vec<&ChannelPeerRecord> = peers
        .iter()
        .filter(|peer| {
            peer.peer_key.trim().eq_ignore_ascii_case(needle)
                || peer.peer_name.trim().eq_ignore_ascii_case(needle)
        })
        .collect();
    match matches.len() {
        1 => Ok(matches[0].clone()),
        count if count > 1 => Err(format!("会话不唯一：{needle}")),
        _ => Err(format!("该渠道下没有这个会话：{needle}")),
    }
}

/// `GET /channels` payload: enabled channels, their peers and no credentials.
pub fn agent_payload(
    channels: Vec<ChannelRecord>,
    peers: &BTreeMap<String, Vec<ChannelPeerRecord>>,
) -> Value {
    let list: Vec<Value> = channels
        .into_iter()
        .filter(|row| row.enabled)
        .map(|row| {
            let rows = peers.get(&row.id).map(Vec::as_slice).unwrap_or(&[]);
            let peer_list: Vec<Value> = rows
                .iter()
                .map(|peer| {
                    json!({
                        "peerKey": peer.peer_key,
                        "peerKind": peer.peer_kind,
                        "peerName": peer.peer_name,
                        "sessionId": peer.session_id,
                    })
                })
                .collect();
            json!({
                "id": row.id,
                "name": row.name,
                "kind": row.kind,
                "status": row.status,
                "enabled": row.enabled,
                "peers": peer_list,
            })
        })
        .collect();
    json!({ "ok": true, "channels": list })
}

/// Parse `POST /channel/send` body: `{channel, peer, text, paths?}`.
pub fn parse_send_request(body: &str) -> Result<(String, String, String, Vec<String>), String> {
    let parsed: Value =
        serde_json::from_str(body).map_err(|error| format!("bad json: {error}"))?;
    let channel = parsed
        .get("channel")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "channel is required".to_string())?
        .to_string();
    let peer = parsed
        .get("peer")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "peer is required".to_string())?
        .to_string();
    let text = parsed
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "text is required".to_string())?
        .to_string();
    let paths = match parsed.get("paths") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let path = item
                    .as_str()
                    .map(str::trim)
                    .ok_or_else(|| "paths must be an array of strings".to_string())?;
                out.push(path.to_string());
            }
            out
        }
        Some(_) => return Err("paths must be an array of strings".to_string()),
    };
    Ok((channel, peer, text, paths))
}

fn push_failure(sent: usize, reason: &str) -> String {
    if sent == 0 {
        format!("推送失败：{reason}")
    } else {
        format!("推送失败（已发送 {sent} 条）：{reason}")
    }
}

/// Split text, verify workspace paths, then send text parts followed by media.
/// Returns the total number of text parts plus files sent.
pub fn push_text_with(
    transport: &dyn PushTransport,
    _channel: &ChannelRecord,
    peer: &ChannelPeerRecord,
    text: &str,
    paths: &[String],
    workspace: &Path,
) -> Result<usize, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("推送内容不能为空".to_string());
    }
    let parts = split_text(trimmed, DEFAULT_MAX_CHARS);
    if parts.is_empty() {
        return Err("推送内容不能为空".to_string());
    }
    let resolved_paths: Vec<String> = paths
        .iter()
        .map(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                trimmed.to_string()
            } else if Path::new(trimmed).is_absolute() {
                trimmed.to_string()
            } else {
                workspace.join(trimmed).to_string_lossy().to_string()
            }
        })
        .collect();
    let files = read_media_files(&resolved_paths, workspace)?;
    let peer_kind = parse_peer_kind(&peer.peer_kind);
    let mut sent = 0usize;
    for part in parts {
        match transport.send_text(peer_kind, &peer.peer_key, &part) {
            Ok(()) => sent += 1,
            Err(error) => return Err(push_failure(sent, &error)),
        }
    }
    for (_path, file_name, bytes) in files {
        match transport.send_media(peer_kind, &peer.peer_key, &file_name, &bytes) {
            Ok(()) => sent += 1,
            Err(error) => return Err(push_failure(sent, &error)),
        }
    }
    Ok(sent)
}

/// Production transport backed by the DingTalk OpenAPI client.
struct DingTalkPushTransport {
    api: DingTalkApi,
}

impl PushTransport for DingTalkPushTransport {
    fn send_text(&self, peer_kind: PeerKind, peer_key: &str, text: &str) -> Result<(), String> {
        self.api.send_text(peer_kind, peer_key, text)
    }

    fn send_media(
        &self,
        peer_kind: PeerKind,
        peer_key: &str,
        file_name: &str,
        bytes: &[u8],
    ) -> Result<(), String> {
        self.api.send_media(peer_kind, peer_key, file_name, bytes)
    }
}

/// `GET /channels`: enabled channels and their peers without credentials.
pub fn list_for_agent(app: &AppHandle) -> Value {
    let Some(state) = app.try_state::<CatalogState>() else {
        return json!({ "ok": false, "error": "catalog is not ready" });
    };
    match state.with_service(|service| {
        let store = service.store();
        let channels = store.channels().map_err(|error| error.to_wire())?;
        let mut peers = BTreeMap::new();
        for row in &channels {
            if row.enabled {
                peers::sync_allowlisted_peers(store, row)?;
                let rows = store
                    .channel_peers(&row.id)
                    .map_err(|error| error.to_wire())?;
                peers.insert(row.id.clone(), rows);
            }
        }
        Ok(agent_payload(channels, &peers))
    }) {
        Ok(payload) => payload,
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

/// `POST /channel/send`: `{channel, peer, text, paths?}`.
pub fn send_from_bridge(app: &AppHandle, body: &str) -> Value {
    match parse_send_request(body) {
        Ok((channel, peer, text, paths)) => match push_text(app, &channel, &peer, &text, &paths) {
            Ok(sent) => json!({ "ok": true, "sent": sent }),
            Err(error) => json!({ "ok": false, "error": error }),
        },
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

/// Resolve channel/peer from the catalog, build the DingTalk transport and
/// push through the shared implementation.
pub fn push_text(
    app: &AppHandle,
    channel_selector: &str,
    peer_selector: &str,
    text: &str,
    paths: &[String],
) -> Result<usize, String> {
    if text.trim().is_empty() {
        return Err("推送内容不能为空".to_string());
    }
    let catalog = app
        .try_state::<CatalogState>()
        .ok_or_else(|| "catalog is not ready".to_string())?;
    let channels = catalog.with_service(|service| {
        service.store().channels().map_err(|error| error.to_wire())
    })?;
    let channel = resolve_channel(&channels, channel_selector)?;
    let peer_rows = catalog.with_service(|service| {
        let store = service.store();
        peers::sync_allowlisted_peers(store, &channel)?;
        store
            .channel_peers(&channel.id)
            .map_err(|error| error.to_wire())
    })?;
    let peer = resolve_peer(&peer_rows, peer_selector)?;
    let session = app
        .try_state::<SessionState>()
        .ok_or_else(|| "session service is not ready".to_string())?;
    let workspace = channel_workspace(&session, &channel.id)?;
    let config = DingTalkConfig::from_channel(&channel)?;
    let transport = DingTalkPushTransport {
        api: DingTalkApi::new(config),
    };
    push_text_with(&transport, &channel, &peer, text, paths, &workspace)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::time::{SystemTime, UNIX_EPOCH};

    use anvil_catalog::Store;
    use anvil_catalog::channel::{
        ChannelPeerRecord, ChannelRecord, KIND_DINGTALK_BOT, STATUS_RUNNING, STATUS_STOPPED,
    };
    use serde_json::{Map, Value, json};

    use super::*;
    use crate::channels::peers::sync_allowlisted_peers;
    use crate::channels::split::{DEFAULT_MAX_CHARS, split_text};

    fn temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("anvil-push-{prefix}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn channel(id: &str, name: &str, enabled: bool, status: &str) -> ChannelRecord {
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
            name: name.to_string(),
            agent_id: "agent-1".to_string(),
            config,
            enabled,
            status: status.to_string(),
            last_error: None,
            last_connected_at: None,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-01T00:00:00Z".to_string(),
        }
    }

    fn peer(channel_id: &str, key: &str, kind: &str, name: &str, session: &str) -> ChannelPeerRecord {
        ChannelPeerRecord {
            channel_id: channel_id.to_string(),
            peer_key: key.to_string(),
            peer_kind: kind.to_string(),
            peer_name: name.to_string(),
            session_id: session.to_string(),
            last_active_at: "2026-01-02T00:00:00Z".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
        }
    }

    #[derive(Default)]
    struct FakeTransport {
        calls: Mutex<Vec<String>>,
        fail_at: Option<usize>,
    }

    impl FakeTransport {
        fn failing_at(call: usize) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                fail_at: Some(call),
            }
        }

        fn record(&self, entry: String) -> Result<(), String> {
            let mut calls = self.calls.lock().unwrap();
            calls.push(entry);
            if self.fail_at == Some(calls.len()) {
                return Err("网络失败".to_string());
            }
            Ok(())
        }

        fn entries(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl PushTransport for FakeTransport {
        fn send_text(&self, peer_kind: PeerKind, peer_key: &str, text: &str) -> Result<(), String> {
            self.record(format!("text:{peer_kind:?}:{peer_key}:{text}"))
        }

        fn send_media(
            &self,
            peer_kind: PeerKind,
            peer_key: &str,
            file_name: &str,
            bytes: &[u8],
        ) -> Result<(), String> {
            self.record(format!(
                "media:{peer_kind:?}:{peer_key}:{file_name}:{}",
                bytes.len()
            ))
        }
    }

    #[test]
    fn push_resolves_channel_and_peer_and_rejects_ambiguous_or_disabled() {
        // Store-backed round trip: the rows the bridge reads are the rows the
        // catalog persists.
        let root = temp_dir("store");
        let store = Store::open(&root.join("catalog.sqlite")).expect("store");
        let active = channel("ch_1", "值班渠道", true, STATUS_RUNNING);
        store.save_channel(&active).unwrap();
        let disabled = channel("ch_2", "停用渠道", false, STATUS_STOPPED);
        store.save_channel(&disabled).unwrap();
        let p1 = peer("ch_1", "staff-1", "direct", "张三", "sess-1");
        store.upsert_channel_peer(&p1).unwrap();
        let p2 = peer("ch_1", "cid-1", "group", "值班群", "sess-2");
        store.upsert_channel_peer(&p2).unwrap();

        let rows = store.channels().unwrap();
        let resolved = resolve_channel(&rows, "  值班渠道 ").unwrap();
        assert_eq!(resolved.id, "ch_1");
        assert_eq!(resolve_channel(&rows, "CH_1").unwrap().id, "ch_1");
        let peers = store.channel_peers("ch_1").unwrap();
        assert_eq!(resolve_peer(&peers, " staff-1 ").unwrap().peer_key, "staff-1");
        assert_eq!(resolve_peer(&peers, "张三").unwrap().peer_key, "staff-1");
        assert_eq!(resolve_peer(&peers, "值班群").unwrap().peer_key, "cid-1");

        let disabled_error = resolve_channel(&rows, "停用渠道").unwrap_err();
        assert!(disabled_error.contains("停用"), "{disabled_error}");
        assert!(!disabled_error.contains("top-secret-value"));
        let missing_error = resolve_channel(&rows, "不存在").unwrap_err();
        assert!(missing_error.contains("找不到"), "{missing_error}");

        // Enabled but not running is refused with the status in the message.
        let stopped = channel("ch_4", "未启动渠道", true, STATUS_STOPPED);
        let stopped_error = resolve_channel(&[stopped.clone()], "未启动渠道").unwrap_err();
        assert!(stopped_error.contains("未运行"), "{stopped_error}");
        assert!(stopped_error.contains(STATUS_STOPPED), "{stopped_error}");

        // Unsupported channel kinds are refused by the shared resolver.
        let mut unsupported = active.clone();
        unsupported.id = "ch_5".into();
        unsupported.name = "未知渠道".into();
        unsupported.kind = "OTHER_KIND".into();
        let kind_error = resolve_channel(&[unsupported], "未知渠道").unwrap_err();
        assert!(kind_error.contains("暂不支持"), "{kind_error}");
        assert!(kind_error.contains("OTHER_KIND"), "{kind_error}");

        let mut duplicate = active.clone();
        duplicate.id = "ch_3".into();
        duplicate.created_at = "2026-01-02T00:00:00Z".into();
        let ambiguous_channels = vec![active.clone(), duplicate];
        let error = resolve_channel(&ambiguous_channels, "值班渠道").unwrap_err();
        assert!(error.contains("渠道不唯一"), "{error}");

        let other = peer("ch_1", "staff-9", "direct", "张三", "sess-9");
        let ambiguous_peers = vec![p1.clone(), other];
        let error = resolve_peer(&ambiguous_peers, "张三").unwrap_err();
        assert!(error.contains("不唯一"), "{error}");
        let error = resolve_peer(&peers, "没有这个人").unwrap_err();
        assert!(error.contains("没有这个会话"), "{error}");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn allowlist_peers_resolve_and_push_without_prior_chat_history() {
        let root = temp_dir("allowlist");
        let store = Store::open(&root.join("catalog.sqlite")).expect("store");
        let mut row = channel("ch_1", "值班渠道", true, STATUS_RUNNING);
        row.config.insert(
            "allowedStaffIds".into(),
            json!("staff-1, staff-2\nstaff-2"),
        );
        row.config.insert("allowedGroupIds".into(), json!("cid-1"));
        store.save_channel(&row).unwrap();
        sync_allowlisted_peers(&store, &row).unwrap();

        let peers = store.channel_peers("ch_1").unwrap();
        assert_eq!(peers.len(), 3);
        assert!(peers.iter().all(|peer| peer.session_id.is_empty()));
        let direct = resolve_peer(&peers, "staff-2").unwrap();
        assert_eq!(direct.peer_kind, "direct");
        let group = resolve_peer(&peers, "cid-1").unwrap();
        assert_eq!(group.peer_kind, "group");

        let workspace = root.join("ws");
        fs::create_dir_all(&workspace).unwrap();
        let transport = FakeTransport::default();
        push_text_with(&transport, &row, &direct, "直接消息", &[], &workspace).unwrap();
        push_text_with(&transport, &row, &group, "群消息", &[], &workspace).unwrap();
        assert_eq!(
            transport.entries(),
            vec![
                "text:Direct:staff-2:直接消息".to_string(),
                "text:Group:cid-1:群消息".to_string(),
            ]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn push_splits_long_text_and_validates_workspace_paths() {
        let root = temp_dir("workspace");
        let workspace = root.join("ws");
        let out = workspace.join("out");
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("result.txt"), b"result-data").unwrap();
        fs::write(out.join("pic.PNG"), b"PNGDATA").unwrap();
        fs::write(root.join("outside.txt"), b"secret").unwrap();

        let active = channel("ch_1", "值班渠道", true, STATUS_RUNNING);
        let target = peer("ch_1", "staff-1", "direct", "张三", "sess-1");

        let long = "你好".repeat(1300);
        let expected_parts = split_text(long.trim(), DEFAULT_MAX_CHARS);
        assert!(expected_parts.len() > 1);
        let relative = "out/result.txt".to_string();
        let absolute = out.join("pic.PNG").to_string_lossy().to_string();
        let transport = FakeTransport::default();
        let sent = push_text_with(
            &transport,
            &active,
            &target,
            &long,
            &[relative, absolute],
            &workspace,
        )
        .unwrap();
        assert_eq!(sent, expected_parts.len() + 2);
        let entries = transport.entries();
        for (index, part) in expected_parts.iter().enumerate() {
            assert_eq!(entries[index], format!("text:Direct:staff-1:{part}"));
        }
        assert_eq!(entries[expected_parts.len()], "media:Direct:staff-1:result.txt:11");
        assert_eq!(entries[expected_parts.len() + 1], "media:Direct:staff-1:pic.PNG:7");

        // Group peers keep their peer kind.
        let group = peer("ch_1", "cid-1", "group", "值班群", "sess-2");
        let transport = FakeTransport::default();
        assert_eq!(
            push_text_with(&transport, &active, &group, "完成", &[], &workspace).unwrap(),
            1
        );
        assert_eq!(transport.entries(), vec!["text:Group:cid-1:完成".to_string()]);

        // Outside the workspace is rejected before anything is sent.
        let transport = FakeTransport::default();
        let error = push_text_with(
            &transport,
            &active,
            &target,
            "hello",
            &[root.join("outside.txt").to_string_lossy().to_string()],
            &workspace,
        )
        .unwrap_err();
        assert!(error.contains("工作区"), "{error}");
        assert!(transport.entries().is_empty());

        // Too many / empty paths are rejected before sending.
        let too_many: Vec<String> = (0..=crate::channels::media::MAX_MEDIA_COUNT)
            .map(|index| {
                let path = out.join(format!("m{index}.txt"));
                fs::write(&path, b"x").unwrap();
                path.to_string_lossy().to_string()
            })
            .collect();
        let transport = FakeTransport::default();
        let error =
            push_text_with(&transport, &active, &target, "hello", &too_many, &workspace)
                .unwrap_err();
        assert!(error.contains("数量") || error.contains("上限"), "{error}");
        assert!(transport.entries().is_empty());

        let transport = FakeTransport::default();
        let error =
            push_text_with(&transport, &active, &target, "   ", &[], &workspace).unwrap_err();
        assert!(error.contains("不能为空"), "{error}");
        assert!(transport.entries().is_empty());

        // A mid-way failure reports how many parts already went out.
        let transport = FakeTransport::failing_at(2);
        let error =
            push_text_with(&transport, &active, &target, &long, &[], &workspace).unwrap_err();
        assert!(error.contains("已发送 1 条"), "{error}");
        assert!(error.contains("网络失败"), "{error}");
        assert!(!error.contains("top-secret-value"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn agent_payload_lists_only_enabled_channels_without_secrets() {
        let mut peers = BTreeMap::new();
        peers.insert(
            "ch_1".to_string(),
            vec![peer("ch_1", "staff-1", "direct", "张三", "sess-1")],
        );
        peers.insert(
            "ch_2".to_string(),
            vec![peer("ch_2", "staff-2", "direct", "李四", "sess-2")],
        );
        let payload = agent_payload(
            vec![
                channel("ch_1", "值班渠道", true, STATUS_RUNNING),
                channel("ch_2", "停用渠道", false, STATUS_STOPPED),
            ],
            &peers,
        );
        assert_eq!(payload["ok"], json!(true));
        let channels = payload["channels"].as_array().unwrap();
        assert_eq!(channels.len(), 1);
        let row = &channels[0];
        assert_eq!(row["id"], json!("ch_1"));
        assert_eq!(row["name"], json!("值班渠道"));
        assert_eq!(row["kind"], json!(KIND_DINGTALK_BOT));
        assert_eq!(row["status"], json!(STATUS_RUNNING));
        assert_eq!(row["enabled"], json!(true));
        assert_eq!(row["peers"][0]["peerKey"], json!("staff-1"));
        assert_eq!(row["peers"][0]["peerKind"], json!("direct"));
        assert_eq!(row["peers"][0]["peerName"], json!("张三"));
        assert_eq!(row["peers"][0]["sessionId"], json!("sess-1"));
        let text = serde_json::to_string(&payload).unwrap();
        assert!(!text.contains("top-secret-value"));
        assert!(!text.contains("ding-app-key"));
        assert!(!text.contains("停用渠道"));
    }

    #[test]
    fn bridge_send_body_validates_json_fields() {
        let parsed = parse_send_request(
            r#"{"channel":"值班渠道","peer":"张三","text":"  hello  ","paths":["out/a.txt"]}"#,
        )
        .unwrap();
        assert_eq!(parsed.0, "值班渠道");
        assert_eq!(parsed.1, "张三");
        assert_eq!(parsed.2, "hello");
        assert_eq!(parsed.3, vec!["out/a.txt".to_string()]);

        let parsed = parse_send_request(r#"{"channel":"ch_1","peer":"staff-1","text":"hi"}"#).unwrap();
        assert!(parsed.3.is_empty());

        assert!(parse_send_request("not json").unwrap_err().contains("bad json"));
        assert!(
            parse_send_request(r#"{"channel":"","peer":"p","text":"x"}"#)
                .unwrap_err()
                .contains("channel")
        );
        assert!(
            parse_send_request(r#"{"channel":"c","peer":"p","text":"   "}"#)
                .unwrap_err()
                .contains("text")
        );
        assert!(
            parse_send_request(r#"{"channel":"c","peer":"p","text":"x","paths":"nope"}"#)
                .unwrap_err()
                .contains("paths")
        );
        let value: Value = json!({"ok": false, "error": "bad json"});
        assert_eq!(value["ok"], json!(false));
    }
}
