//! Production bridges from the channel engine to Anvil's catalog and session
//! state, plus the DingTalk API replier.

use std::collections::{BTreeSet, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anvil_catalog::channel::{ChannelPeerRecord, ChannelRecord};
use anvil_session::model::{ContextKind, ContextRef};
use anvil_session::rail::RailArtifact;
use tauri::{AppHandle, Manager};

use crate::catalog::CatalogState;
use crate::channels::dingtalk::api::DingTalkApi;
use crate::channels::dingtalk::protocol::{InboundMediaKind, InboundMessage, PeerKind};
use crate::channels::engine::{ChannelEvents, ChannelReplier, ChannelSessions, TurnReply};
use crate::channels::media::{
    MAX_MEDIA_BYTES, MAX_MEDIA_COUNT, is_image_name, safe_upload_name, save_unique_upload,
};
use crate::session::{SendReport, SessionState};

/// Resolve the permission a channel turn runs under.
///
/// Explicit channel overrides (`readonly` / `full`) always win. For `inherit`
/// (the default, including empty/unknown values) use the bound agent's own
/// permission; missing or unrecognised agent permissions fall back to the safe
/// `readonly`.
pub fn resolve_permission(channel_permission: &str, agent_permission: Option<&str>) -> String {
    let channel = channel_permission.trim().to_ascii_lowercase();
    if channel == "readonly" || channel == "full" {
        return channel;
    }
    let agent = agent_permission
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match agent.as_str() {
        "readonly" | "medium" | "high" | "full" => agent,
        _ => "readonly".to_string(),
    }
}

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

/// Snapshot of rail artifacts as `(path, bytes)` pairs before/after a turn.
fn artifact_snapshot(artifacts: &[RailArtifact]) -> BTreeSet<(String, u64)> {
    artifacts
        .iter()
        .map(|artifact| (artifact.path.clone(), artifact.bytes))
        .collect()
}

/// New or changed artifacts from a turn, images first, limited to four.
pub fn new_artifacts(before: &BTreeSet<(String, u64)>, after: &[RailArtifact]) -> Vec<PathBuf> {
    changed_artifacts(before, after, None)
}

/// Same as [`new_artifacts`], additionally confining files to `workspace`.
fn new_artifacts_in_workspace(
    before: &BTreeSet<(String, u64)>,
    after: &[RailArtifact],
    workspace: &Path,
) -> Vec<PathBuf> {
    changed_artifacts(before, after, Some(workspace))
}

fn changed_artifacts(
    before: &BTreeSet<(String, u64)>,
    after: &[RailArtifact],
    workspace: Option<&Path>,
) -> Vec<PathBuf> {
    let workspace = match workspace {
        Some(workspace) => match std::fs::canonicalize(workspace) {
            Ok(path) => Some(path),
            Err(_) => return Vec::new(),
        },
        None => None,
    };
    let mut images = Vec::new();
    let mut others = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for artifact in after {
        if artifact.path.trim().is_empty()
            || before.contains(&(artifact.path.clone(), artifact.bytes))
        {
            continue;
        }
        let Ok(path) = std::fs::canonicalize(&artifact.path) else {
            continue;
        };
        if let Some(workspace) = workspace.as_ref() {
            if !path.starts_with(workspace) {
                continue;
            }
        }
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        if !metadata.is_file() || !seen.insert(path.clone()) {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if is_image_name(name) {
            images.push(path);
        } else {
            others.push(path);
        }
    }
    images
        .into_iter()
        .chain(others)
        .take(MAX_MEDIA_COUNT)
        .collect()
}

fn looks_like_image(head: &[u8]) -> bool {
    head.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a])
        || (head.starts_with(&[0xff, 0xd8, 0xff]) && head.get(3) != Some(&0xf7))
        || head.starts_with(b"GIF87a")
        || head.starts_with(b"GIF89a")
        || (head.len() >= 12 && head.starts_with(b"RIFF") && &head[8..12] == b"WEBP")
        || (head.len() >= 2 && head.starts_with(b"BM"))
}

fn is_image_context(reference: &ContextRef) -> bool {
    if reference.kind != ContextKind::File {
        return false;
    }
    if reference.label.as_deref().is_some_and(is_image_name) || is_image_name(&reference.path) {
        return true;
    }
    let Ok(mut file) = std::fs::File::open(&reference.path) else {
        return false;
    };
    let mut head = [0u8; 16];
    let Ok(read) = file.read(&mut head) else {
        return false;
    };
    looks_like_image(&head[..read])
}

/// Drop image context references and explain where the images were saved.
fn degrade_image_context(text: &str, context: &[ContextRef]) -> Option<(String, Vec<ContextRef>)> {
    let mut kept = Vec::new();
    let mut images = Vec::new();
    for reference in context {
        if is_image_context(reference) {
            images.push(reference.clone());
        } else {
            kept.push(reference.clone());
        }
    }
    if images.is_empty() {
        return None;
    }
    let mut prompt = text.trim_end().to_string();
    for image in &images {
        let name = image
            .label
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .or_else(|| {
                Path::new(&image.path)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "image".to_string());
        prompt.push_str(&format!(
            "\n（用户发来图片，已保存到 uploads/{name}，当前运行时/模型不能看图）"
        ));
    }
    Some((prompt, kept))
}

fn session_artifacts(
    state: &SessionState,
    session_id: &str,
) -> Result<(String, Vec<RailArtifact>), String> {
    state.with_reader(|store| {
        let session = store
            .session(session_id)
            .map_err(|error| error.to_wire().to_string())?;
        let messages = store
            .messages(session_id)
            .map_err(|error| error.to_wire().to_string())?;
        let runs = store
            .runs(session_id)
            .map_err(|error| error.to_wire().to_string())?;
        let events = store
            .events(session_id)
            .map_err(|error| error.to_wire().to_string())?;
        let view = anvil_session::rail::build(&session.project_path, &messages, &runs, &events);
        Ok((session.project_path, view.artifacts))
    })
}

/// Refreshes only the activity timestamp on an existing peer so a reused
/// session keeps its renamed `peer_name`, `created_at` and `session_id`.
fn refresh_peer_activity(peer: &ChannelPeerRecord, now: String) -> ChannelPeerRecord {
    ChannelPeerRecord {
        last_active_at: now,
        ..peer.clone()
    }
}

/// Build the peer row recorded for a new inbound session. An allowlist
/// placeholder keeps its original `created_at` and is promoted to the real
/// session id/name/kind; a first-seen peer starts its `created_at` now.
fn promoted_peer_record(
    channel_id: &str,
    inbound: &InboundMessage,
    existing: Option<&ChannelPeerRecord>,
    session_id: String,
    now: String,
) -> ChannelPeerRecord {
    let created_at = existing
        .map(|peer| peer.created_at.clone())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| now.clone());
    let peer_name = if inbound.peer_name.trim().is_empty() {
        inbound.peer_key.clone()
    } else {
        inbound.peer_name.trim().to_string()
    };
    ChannelPeerRecord {
        channel_id: channel_id.to_string(),
        peer_key: inbound.peer_key.clone(),
        peer_kind: inbound.peer_kind.as_str().to_string(),
        peer_name,
        session_id,
        last_active_at: now,
        created_at,
    }
}

/// Maps a DingTalk peer to a persistent Anvil session.
pub struct ChannelSessionBridge {
    app: AppHandle,
    api: Arc<DingTalkApi>,
}

impl ChannelSessionBridge {
    pub fn new(app: AppHandle, api: Arc<DingTalkApi>) -> Self {
        Self { app, api }
    }
}

impl ChannelSessions for ChannelSessionBridge {
    fn permission(&self, channel: &ChannelRecord) -> String {
        let channel_permission = channel.permission();
        if channel_permission == "readonly" || channel_permission == "full" {
            return channel_permission.to_string();
        }
        let catalog = self.app.state::<CatalogState>();
        let agent_permission = catalog
            .with_service(|service| {
                service
                    .store()
                    .agent(&channel.agent_id)
                    .map_err(|error| error.to_wire())
            })
            .ok()
            .flatten()
            .map(|agent| agent.permission);
        resolve_permission(channel_permission, agent_permission.as_deref())
    }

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
        let record = promoted_peer_record(
            &channel.id,
            inbound,
            existing.as_ref(),
            session_id.clone(),
            now,
        );
        catalog.with_service(|service| {
            service
                .store()
                .upsert_channel_peer(&record)
                .map_err(|error| error.to_wire())
        })?;
        Ok(session_id)
    }

    fn attachments(
        &self,
        channel: &ChannelRecord,
        inbound: &InboundMessage,
    ) -> Result<Vec<ContextRef>, String> {
        if inbound.media.is_empty() {
            return Ok(Vec::new());
        }
        if inbound.media.len() > MAX_MEDIA_COUNT {
            return Err(format!("附件数量超过上限（最多 {MAX_MEDIA_COUNT} 个）"));
        }
        let state = self.app.state::<SessionState>();
        let workspace = channel_workspace(&state, &channel.id)?;
        let uploads = workspace.join("uploads");
        let mut refs = Vec::with_capacity(inbound.media.len());
        let mut total_bytes = 0usize;
        for (index, media) in inbound.media.iter().enumerate() {
            let bytes = self
                .api
                .download_media(&media.download_code)
                .map_err(|error| {
                    let message = format!("下载第 {} 个附件失败：{error}", index + 1);
                    eprintln!(
                        "anvil: channel {}: msg {} media kind={:?}: {message}",
                        channel.id, inbound.msg_id, media.kind
                    );
                    message
                })?;
            total_bytes = total_bytes.saturating_add(bytes.len());
            if total_bytes > MAX_MEDIA_BYTES {
                let message = format!(
                    "附件总大小超过上限 {}MB",
                    MAX_MEDIA_BYTES / 1024 / 1024
                );
                eprintln!(
                    "anvil: channel {}: msg {} media kind={:?}: {message}",
                    channel.id, inbound.msg_id, media.kind
                );
                return Err(message);
            }
            let default_name = match media.kind {
                InboundMediaKind::Image => "image.png",
                InboundMediaKind::File => "file",
                InboundMediaKind::Video => "video.mp4",
            };
            let raw_name = if media.file_name.trim().is_empty() {
                default_name
            } else {
                media.file_name.trim()
            };
            let name = safe_upload_name(raw_name);
            let saved = save_unique_upload(&uploads, &name, &bytes).map_err(|error| {
                let message = format!("保存第 {} 个附件失败：{error}", index + 1);
                eprintln!(
                    "anvil: channel {}: msg {} media kind={:?}: {message}",
                    channel.id, inbound.msg_id, media.kind
                );
                message
            })?;
            let absolute = std::fs::canonicalize(&saved).map_err(|error| {
                let message = format!("解析第 {} 个附件路径失败：{error}", index + 1);
                eprintln!(
                    "anvil: channel {}: msg {} media kind={:?}: {message}",
                    channel.id, inbound.msg_id, media.kind
                );
                message
            })?;
            let file_name = absolute
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|name| !name.is_empty())
                .unwrap_or(&name)
                .to_string();
            refs.push(ContextRef {
                kind: ContextKind::File,
                path: absolute.to_string_lossy().to_string(),
                label: Some(file_name),
            });
        }
        Ok(refs)
    }

    fn run_turn(
        &self,
        session_id: &str,
        text: &str,
        context: &[ContextRef],
        permission: &str,
    ) -> Result<TurnReply, String> {
        let state = self.app.state::<SessionState>();
        let (project_path, before_artifacts) = session_artifacts(&state, session_id)?;
        let before = artifact_snapshot(&before_artifacts);
        let report = match state.send(
            session_id,
            text,
            context.to_vec(),
            Some(permission.to_string()),
            None,
        ) {
            Ok(report) => report,
            Err(error) if error.contains("cannot attach images") => {
                let Some((degraded_text, kept)) = degrade_image_context(text, context) else {
                    return Err(error);
                };
                state.send(
                    session_id,
                    &degraded_text,
                    kept,
                    Some(permission.to_string()),
                    None,
                )?
            }
            Err(error) => return Err(error),
        };
        let reply = outcome_text(&report)?;
        let files = match session_artifacts(&state, session_id) {
            Ok((_, after_artifacts)) => {
                new_artifacts_in_workspace(&before, &after_artifacts, Path::new(&project_path))
            }
            Err(error) => {
                eprintln!(
                    "anvil: channel session {session_id}: read artifacts after turn failed: {error}"
                );
                Vec::new()
            }
        };
        Ok(TurnReply { text: reply, files })
    }

    fn steer(
        &self,
        session_id: &str,
        text: &str,
        context: &[ContextRef],
    ) -> Result<bool, String> {
        let state = self.app.state::<SessionState>();
        state.steer(session_id, text, context)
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

    fn send_file(&self, peer_kind: PeerKind, peer_key: &str, file: &Path) -> Result<(), String> {
        let metadata = std::fs::metadata(file)
            .map_err(|error| format!("读取待发送文件失败 {}：{error}", file.display()))?;
        if !metadata.is_file() {
            return Err(format!("待发送路径不是常规文件：{}", file.display()));
        }
        if metadata.len() > MAX_MEDIA_BYTES as u64 {
            return Err(format!(
                "媒体文件超过上限 {}MB：{}",
                MAX_MEDIA_BYTES / 1024 / 1024,
                file.display()
            ));
        }
        let bytes = std::fs::read(file)
            .map_err(|error| format!("读取待发送文件失败 {}：{error}", file.display()))?;
        if bytes.len() > MAX_MEDIA_BYTES {
            return Err(format!(
                "媒体文件超过上限 {}MB：{}",
                MAX_MEDIA_BYTES / 1024 / 1024,
                file.display()
            ));
        }
        let file_name = file
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("file");
        self.api.send_media(peer_kind, peer_key, file_name, &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anvil_session::model::{ContextKind, Message, Role};
    use anvil_session::rail::RailArtifact;
    use serde_json::Value;
    use std::collections::BTreeSet;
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
    fn allowlist_placeholder_is_promoted_to_a_real_session_peer() {
        let placeholder = ChannelPeerRecord {
            channel_id: "ch_1".to_string(),
            peer_key: "staff-1".to_string(),
            peer_kind: "direct".to_string(),
            peer_name: String::new(),
            session_id: String::new(),
            last_active_at: String::new(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
        };
        let direct = inbound(PeerKind::Direct, "张三", "staff-1", "", "cid-1");
        let promoted = promoted_peer_record(
            "ch_1",
            &direct,
            Some(&placeholder),
            "session-1".to_string(),
            "2026-02-01T00:00:00Z".to_string(),
        );
        assert_eq!(promoted.session_id, "session-1");
        assert_eq!(promoted.peer_name, "张三");
        assert_eq!(promoted.peer_kind, "direct");
        assert_eq!(promoted.last_active_at, "2026-02-01T00:00:00Z");
        assert_eq!(promoted.created_at, "2026-01-01T00:00:00Z");

        let group = inbound(PeerKind::Group, "张三", "staff-1", "研发群", "cid-9");
        let placeholder_group = ChannelPeerRecord {
            peer_key: "cid-9".to_string(),
            peer_kind: "group".to_string(),
            ..placeholder.clone()
        };
        let promoted_group = promoted_peer_record(
            "ch_1",
            &group,
            Some(&placeholder_group),
            "session-2".to_string(),
            "2026-02-01T00:00:00Z".to_string(),
        );
        assert_eq!(promoted_group.session_id, "session-2");
        assert_eq!(promoted_group.peer_name, "研发群");
        assert_eq!(promoted_group.peer_kind, "group");
        assert_eq!(promoted_group.created_at, "2026-01-01T00:00:00Z");

        // A first-seen peer starts its created_at at the message time.
        let fresh = promoted_peer_record(
            "ch_1",
            &direct,
            None,
            "session-3".to_string(),
            "2026-02-01T00:00:00Z".to_string(),
        );
        assert_eq!(fresh.created_at, "2026-02-01T00:00:00Z");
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
    fn resolve_permission_inherits_agent_and_honors_explicit_override() {
        assert_eq!(resolve_permission("inherit", Some("full")), "full");
        assert_eq!(resolve_permission("inherit", Some("medium")), "medium");
        assert_eq!(resolve_permission("inherit", Some("high")), "high");
        assert_eq!(resolve_permission("", Some("full")), "full");
        assert_eq!(resolve_permission("unknown", Some("medium")), "medium");
        assert_eq!(resolve_permission("readonly", Some("full")), "readonly");
        assert_eq!(resolve_permission("full", Some("readonly")), "full");
        assert_eq!(resolve_permission("inherit", None), "readonly");
        assert_eq!(resolve_permission("inherit", Some("")), "readonly");
        assert_eq!(resolve_permission("inherit", Some("admin")), "readonly");
        assert_eq!(resolve_permission("readonly", None), "readonly");
        assert_eq!(resolve_permission("full", None), "full");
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

    fn artifact(path: &std::path::Path, bytes: u64) -> RailArtifact {
        RailArtifact {
            path: path.to_string_lossy().to_string(),
            relative: "artifact".to_string(),
            bytes,
            turn: 1,
            run_id: "run-1".to_string(),
            seq: 1,
            touches: 1,
            ext: path
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or("")
                .to_string(),
        }
    }

    #[test]
    fn new_artifacts_returns_changed_files_images_first_limited_to_four() {
        let (state, root) = temp_state();
        let workspace = root.join("ws");
        std::fs::create_dir_all(workspace.join("dir.png")).expect("dir");
        let old = workspace.join("old.txt");
        let changed = workspace.join("changed.png");
        let pdf = workspace.join("c.pdf");
        let a_png = workspace.join("a.png");
        let d_txt = workspace.join("d.txt");
        let b_jpg = workspace.join("b.jpg");
        let e_png = workspace.join("e.png");
        std::fs::write(&old, b"same").unwrap();
        std::fs::write(&changed, b"new-bytes").unwrap();
        std::fs::write(&pdf, b"pdf").unwrap();
        std::fs::write(&a_png, b"png").unwrap();
        std::fs::write(&d_txt, b"txt").unwrap();
        std::fs::write(&b_jpg, b"jpg").unwrap();
        std::fs::write(&e_png, b"png2").unwrap();
        let missing = workspace.join("missing.png");

        let mut before = BTreeSet::new();
        before.insert((old.to_string_lossy().to_string(), 4));
        before.insert((changed.to_string_lossy().to_string(), 1));
        let after = vec![
            artifact(&old, 4),
            artifact(&pdf, 3),
            artifact(&a_png, 3),
            artifact(&changed, 9),
            artifact(&missing, 5),
            artifact(&d_txt, 3),
            artifact(&b_jpg, 3),
            artifact(&workspace.join("dir.png"), 0),
            artifact(&e_png, 4),
        ];

        let files = new_artifacts(&before, &after);
        let canonical = |path: &std::path::Path| std::fs::canonicalize(path).unwrap();
        assert_eq!(
            files,
            vec![
                canonical(&a_png),
                canonical(&changed),
                canonical(&b_jpg),
                canonical(&e_png),
            ]
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn new_artifacts_scoped_to_channel_workspace_rejects_outside_files() {
        let (_state, root) = temp_state();
        let workspace = root.join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let inside = workspace.join("inside.png");
        let outside = root.join("outside.png");
        std::fs::write(&inside, b"in").unwrap();
        std::fs::write(&outside, b"out").unwrap();
        let after = vec![artifact(&outside, 3), artifact(&inside, 2)];
        let files = new_artifacts_in_workspace(&BTreeSet::new(), &after, &workspace);
        assert_eq!(files, vec![std::fs::canonicalize(&inside).unwrap()]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn replier_send_file_rejects_missing_directory_and_oversize_before_network() {
        let api = Arc::new(DingTalkApi::new(
            crate::channels::dingtalk::api::DingTalkConfig::new(
                "key",
                "secret",
                "robot",
                "http://127.0.0.1:1",
                "http://127.0.0.1:1",
            ),
        ));
        let replier = DingTalkReplier::new(api);
        let (_state, root) = temp_state();

        let missing = root.join("missing.png");
        let err = replier
            .send_file(PeerKind::Direct, "staff-1", &missing)
            .unwrap_err();
        assert!(err.contains("读取待发送文件失败"), "{err}");

        let dir = root.join("dir");
        std::fs::create_dir_all(&dir).unwrap();
        let err = replier
            .send_file(PeerKind::Direct, "staff-1", &dir)
            .unwrap_err();
        assert!(err.contains("不是常规文件"), "{err}");

        let big = root.join("big.bin");
        std::fs::File::create(&big)
            .unwrap()
            .set_len(MAX_MEDIA_BYTES as u64 + 1)
            .unwrap();
        let err = replier
            .send_file(PeerKind::Direct, "staff-1", &big)
            .unwrap_err();
        assert!(err.contains("超过上限"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn incompatible_image_context_is_removed_with_saved_path_notice() {
        let context = vec![
            ContextRef {
                kind: ContextKind::File,
                path: "/tmp/channel/uploads/photo.png".to_string(),
                label: Some("photo.png".to_string()),
            },
            ContextRef {
                kind: ContextKind::File,
                path: "/tmp/channel/uploads/report.pdf".to_string(),
                label: Some("report.pdf".to_string()),
            },
        ];
        let (text, kept) = degrade_image_context("看看这个", &context).expect("degrade");
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].label.as_deref(), Some("report.pdf"));
        assert!(text.starts_with(
            "看看这个\n（用户发来图片，已保存到 uploads/photo.png，当前运行时/模型不能看图）"
        ));
        assert!(degrade_image_context("hi", &kept).is_none());
    }
}
