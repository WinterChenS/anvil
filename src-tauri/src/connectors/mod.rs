//! Connectors: services with credentials and their own API (mail, Notion,
//! DingTalk docs), as opposed to MCP servers, which are tool hosts a runtime
//! speaks JSON-RPC to.
//!
//! The catalogue (types, fields, secrets) lives in `anvil_catalog::connector`;
//! this module owns the parts that need a process: the network probe, the tool
//! calls an agent makes, and the commands the page drives.
//!
//! Every tool call is written to `connector_calls`, so the page's "本周调用"
//! numbers are recorded facts rather than a guess from a transcript.

mod declarative;
mod dingtalk;
mod http;
mod mail;
mod notion;
mod openapi;
pub(crate) use openapi::OpenApiOverrides;
pub(crate) use openapi::MAX_OPENAPI_DOCUMENT_BYTES;

use std::collections::BTreeMap;
use std::time::Instant;

use anvil_catalog::channel::{ChannelPeerRecord, ChannelRecord, KIND_DINGTALK_BOT};
use anvil_catalog::connector::{
    self, ConnectorCallStat, ConnectorField, ConnectorRow, ConnectorType, FieldKind, FieldOption,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Manager, State};

use crate::catalog::CatalogState;

/// A connector's stored settings, read through typed accessors.
pub struct Config<'a> {
    inner: &'a serde_json::Map<String, Value>,
}

impl<'a> Config<'a> {
    pub fn new(inner: &'a serde_json::Map<String, Value>) -> Self {
        Self { inner }
    }

    pub fn get(&self, key: &str) -> String {
        self.inner
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    }

    pub fn number(&self, key: &str, fallback: u64) -> u64 {
        self.get(key).trim().parse().unwrap_or(fallback)
    }

    /// Only an explicit `false` disables a guard; an empty field keeps the
    /// permissive default the reference implementation used.
    pub fn flag(&self, key: &str, fallback: bool) -> bool {
        match self.get(key).trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => true,
            "false" | "0" | "no" => false,
            _ => fallback,
        }
    }

    #[cfg(test)]
    pub fn from_pairs(pairs: &[(&str, &str)]) -> Config<'static> {
        let mut map = serde_json::Map::new();
        for (key, value) in pairs {
            map.insert((*key).to_string(), Value::String((*value).to_string()));
        }
        Config::new(Box::leak(Box::new(map)))
    }
}

/// The result of a connectivity test.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeOutcome {
    pub ok: bool,
    pub message: String,
    pub steps: Vec<String>,
}

impl ProbeOutcome {
    pub fn ok(message: &str, steps: Vec<String>) -> Self {
        Self {
            ok: true,
            message: message.to_string(),
            steps,
        }
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: message.into(),
            steps: Vec::new(),
        }
    }
}

/// One tool, as the page lists it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolView {
    pub name: String,
    pub description: String,
    /// Writes or sends: the page marks these so the user knows what they allow.
    pub write: bool,
    pub calls: u64,
    pub failures: u64,
}

/// One type, as the add dialog renders it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TypeView {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub capabilities: &'static [&'static str],
    pub fields: &'static [ConnectorField],
    pub tools: Vec<ToolView>,
    /// How many connectors of this type exist.
    pub count: u64,
}

/// One configured connector.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorView {
    pub id: String,
    pub kind: String,
    pub kind_name: String,
    pub name: String,
    pub enabled: bool,
    pub state: String,
    pub probed_at: Option<String>,
    pub last_error: Option<String>,
    /// Secrets blanked; `secrets_set` says which are stored.
    pub config: serde_json::Map<String, Value>,
    pub secrets_set: Vec<String>,
    pub capabilities: &'static [&'static str],
    pub tools: Vec<ToolView>,
    pub calls: u64,
    pub failures: u64,
    pub last_call_at: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorStats {
    pub total: u64,
    pub connected: u64,
    pub unverified: u64,
    pub failed: u64,
    pub calls: u64,
    pub failures: u64,
    pub tools: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityRow {
    pub connector_id: String,
    pub name: String,
    pub kind_name: String,
    pub tool: String,
    pub ok: bool,
    pub at: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorOverview {
    pub types: Vec<TypeView>,
    pub connectors: Vec<ConnectorView>,
    pub stats: ConnectorStats,
    pub activity: Vec<ActivityRow>,
    pub updated_at: String,
}

/// A fresh connector id.
///
/// Timestamp alone is not enough: two saves in the same millisecond — a person
/// clicking save, a script importing a list — would overwrite each other. The
/// sequence suffix makes the id unique inside this process, and the existence
/// check covers ids created by an earlier run.
fn next_id(store: &anvil_catalog::Store) -> String {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_millis())
        .unwrap_or_default();
    loop {
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let candidate = format!("cn-{millis}-{seq}");
        if store.connector(&candidate).ok().flatten().is_none() {
            return candidate;
        }
    }
}

/// A write only counts as one when the tool name says so.
pub(crate) fn is_write_tool(name: &str) -> bool {
    name.contains("create") || name.contains("send") || name.contains("append")
}

/// One tool exposed by a configured connector row. Static kinds use their
/// catalogue descriptor; the declarative `HTTP` kind reads its own JSON array.
#[derive(Debug, Clone)]
pub(crate) struct RowTool {
    pub name: String,
    pub description: String,
    pub write: bool,
}

pub(crate) fn tools_for_row(row: &ConnectorRow) -> Vec<RowTool> {
    if row.kind.eq_ignore_ascii_case("HTTP") {
        let raw = config_text(&row.config, "tools");
        return anvil_catalog::http_connector::parse_tools(&raw)
            .map(|tools| {
                tools
                    .into_iter()
                    .map(|tool| RowTool {
                        name: tool.name,
                        description: tool.description,
                        write: !tool.read_only,
                    })
                    .collect()
            })
            .unwrap_or_default();
    }
    let Some(kind) = connector::descriptor(&row.kind) else {
        return Vec::new();
    };
    kind.tools
        .iter()
        .map(|(name, description)| RowTool {
            name: (*name).to_string(),
            description: (*description).to_string(),
            write: is_write_tool(name),
        })
        .collect()
}

/// `Some(true)` for a declared write tool, `Some(false)` for a declared
/// read-only tool, `None` when the row does not declare that tool.
pub(crate) fn tool_write_flag(row: &ConnectorRow, tool: &str) -> Option<bool> {
    tools_for_row(row)
        .into_iter()
        .find(|entry| entry.name == tool)
        .map(|entry| entry.write)
}

/// Write classification for one stored connector tool, used by the app-action
/// result view. Falls back to the static name heuristic for unknown rows/tools.
pub(crate) fn call_tool_write_flag(state: &CatalogState, connector_id: &str, tool: &str) -> bool {
    let row = state
        .with_service(|service| {
            service
                .store()
                .connector(connector_id)
                .map_err(|error| error.to_wire())
        })
        .ok()
        .flatten();
    row.and_then(|row| tool_write_flag(&row, tool))
        .unwrap_or_else(|| is_write_tool(tool))
}

fn config_text(config: &serde_json::Map<String, Value>, key: &str) -> String {
    config
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

fn set_if_empty(config: &mut serde_json::Map<String, Value>, key: &str, value: &str) {
    if !value.trim().is_empty() && config_text(config, key).is_empty() {
        config.insert(key.to_string(), Value::String(value.trim().to_string()));
    }
}

/// Pick the enabled DingTalk bot channel that should back the doc connector:
/// the most recently updated one with complete app credentials, otherwise the
/// most recently updated enabled one (useful when credentials were filled in
/// manually but the operator still comes from its recent direct peer).
fn pick_dingtalk_channel(channels: &[ChannelRecord]) -> Option<&ChannelRecord> {
    let enabled = || {
        channels
            .iter()
            .filter(|row| row.kind.eq_ignore_ascii_case(KIND_DINGTALK_BOT) && row.enabled)
    };
    enabled()
        .filter(|row| {
            !row.config_string("appKey").is_empty() && !row.config_string("appSecret").is_empty()
        })
        .max_by(|left, right| {
            (&left.updated_at, &left.created_at, &left.id).cmp(&(
                &right.updated_at,
                &right.created_at,
                &right.id,
            ))
        })
        .or_else(|| {
            enabled().max_by(|left, right| {
                (&left.updated_at, &left.created_at, &left.id).cmp(&(
                    &right.updated_at,
                    &right.created_at,
                    &right.id,
                ))
            })
        })
}

/// Most recently active direct peer's `peer_key` — DingTalk direct peers use
/// `senderStaffId`, which is exactly the staffId the doc API needs converted
/// to a unionId.
fn latest_direct_peer(peers: &[ChannelPeerRecord]) -> Option<&ChannelPeerRecord> {
    peers
        .iter()
        .filter(|peer| {
            peer.peer_kind.eq_ignore_ascii_case("direct") && !peer.peer_key.trim().is_empty()
        })
        .max_by(|left, right| {
            (&left.last_active_at, &left.created_at, &left.peer_key).cmp(&(
                &right.last_active_at,
                &right.created_at,
                &right.peer_key,
            ))
        })
}

/// Fill blank DingTalk doc connector fields from the enabled bot channel.
/// Manual connector values always win; the channel config is already
/// decrypted in memory by `Store::channels`, and no secret is logged/returned.
fn apply_dingtalk_channel_fallback(
    config: &mut serde_json::Map<String, Value>,
    channel: &ChannelRecord,
    peers: &[ChannelPeerRecord],
) {
    set_if_empty(config, "appKey", &channel.config_string("appKey"));
    set_if_empty(config, "appSecret", &channel.config_string("appSecret"));
    if let Some(peer) = latest_direct_peer(peers) {
        set_if_empty(config, "operatorId", &peer.peer_key);
    }
}

/// Effective config for a DINGTALK_DOC connector. Other kinds pass through.
fn resolve_dingtalk_config(
    store: &anvil_catalog::Store,
    kind: &str,
    config: &serde_json::Map<String, Value>,
) -> Result<serde_json::Map<String, Value>, String> {
    if !kind.eq_ignore_ascii_case("DINGTALK_DOC") {
        return Ok(config.clone());
    }
    let mut effective = config.clone();
    let channels = store
        .channels()
        .map_err(|error| format!("读取已启用的钉钉机器人渠道失败：{}", error.to_wire()))?;
    let Some(channel) = pick_dingtalk_channel(&channels) else {
        return Ok(effective);
    };
    let peers = if config_text(&effective, "operatorId").is_empty() {
        store
            .channel_peers(&channel.id)
            .map_err(|error| format!("读取钉钉机器人渠道最近直聊用户失败：{}", error.to_wire()))?
    } else {
        Vec::new()
    };
    apply_dingtalk_channel_fallback(&mut effective, channel, &peers);
    Ok(effective)
}

fn since_days(utc_offset_minutes: i64, days: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
        + utc_offset_minutes * 60;
    let stamp = now - days * 86_400;
    anvil_catalog::clock::rfc3339(stamp)
}

/// Build the page's view from the store. Pure apart from reading rows.
fn build_overview(
    rows: Vec<ConnectorRow>,
    stats: Vec<ConnectorCallStat>,
    since: &str,
) -> ConnectorOverview {
    let mut calls: BTreeMap<(String, String), (u64, u64, String)> = BTreeMap::new();
    for row in &stats {
        calls.insert(
            (row.connector_id.clone(), row.tool.clone()),
            (row.calls, row.failures, row.last_at.clone()),
        );
    }
    let mut per_type: BTreeMap<&str, u64> = BTreeMap::new();
    for row in &rows {
        *per_type.entry(row.kind.as_str()).or_default() += 1;
    }

    let row_tools: BTreeMap<String, Vec<RowTool>> = rows
        .iter()
        .map(|row| (row.id.clone(), tools_for_row(row)))
        .collect();

    let types: Vec<TypeView> = connector::types()
        .into_iter()
        .map(|kind| TypeView {
            id: kind.id,
            name: kind.name,
            description: kind.description,
            capabilities: kind.capabilities,
            fields: kind.fields,
            tools: if kind.id == "HTTP" {
                let mut merged: BTreeMap<String, ToolView> = BTreeMap::new();
                for row in rows
                    .iter()
                    .filter(|row| row.kind.eq_ignore_ascii_case("HTTP"))
                {
                    for tool in row_tools.get(&row.id).into_iter().flatten() {
                        let record = calls.get(&(row.id.clone(), tool.name.clone()));
                        let entry = merged
                            .entry(tool.name.clone())
                            .or_insert_with(|| ToolView {
                                name: tool.name.clone(),
                                description: tool.description.clone(),
                                write: tool.write,
                                calls: 0,
                                failures: 0,
                            });
                        entry.calls += record.map_or(0, |entry| entry.0);
                        entry.failures += record.map_or(0, |entry| entry.1);
                    }
                }
                merged.into_values().collect()
            } else {
                kind.tools
                    .iter()
                    .map(|(name, description)| {
                        let record = rows
                            .iter()
                            .find(|row| row.kind.eq_ignore_ascii_case(kind.id))
                            .and_then(|row| calls.get(&(row.id.clone(), (*name).to_string())));
                        ToolView {
                            name: (*name).to_string(),
                            description: (*description).to_string(),
                            write: is_write_tool(name),
                            calls: record.map_or(0, |entry| entry.0),
                            failures: record.map_or(0, |entry| entry.1),
                        }
                    })
                    .collect()
            },
            count: per_type.get(kind.id).copied().unwrap_or(0),
        })
        .collect();

    let mut view = Vec::new();
    for row in rows {
        let Some(kind) = connector::descriptor(&row.kind) else {
            // A row whose type this build does not know is still listed, so the
            // user can delete it instead of being stuck with an invisible one.
            view.push(ConnectorView {
                id: row.id,
                kind: row.kind.clone(),
                kind_name: row.kind.clone(),
                name: row.name,
                enabled: row.enabled,
                state: row.state,
                probed_at: row.probed_at,
                last_error: row.last_error,
                config: serde_json::Map::new(),
                secrets_set: Vec::new(),
                capabilities: &[],
                tools: Vec::new(),
                calls: 0,
                failures: 0,
                last_call_at: None,
            });
            continue;
        };
        let (config, secrets_set) = kind.public_config(&row.config);
        let tools: Vec<ToolView> = row_tools
            .get(&row.id)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|tool| {
                let record = calls.get(&(row.id.clone(), tool.name.clone()));
                ToolView {
                    name: tool.name,
                    description: tool.description,
                    write: tool.write,
                    calls: record.map_or(0, |entry| entry.0),
                    failures: record.map_or(0, |entry| entry.1),
                }
            })
            .collect();
        let total_calls: u64 = tools.iter().map(|tool| tool.calls).sum();
        let total_failures: u64 = tools.iter().map(|tool| tool.failures).sum();
        let last_call = tools
            .iter()
            .filter_map(|tool| calls.get(&(row.id.clone(), tool.name.to_string())))
            .map(|entry| entry.2.clone())
            .max();
        view.push(ConnectorView {
            id: row.id,
            kind: row.kind.clone(),
            kind_name: kind.name.to_string(),
            name: row.name,
            enabled: row.enabled,
            state: row.state,
            probed_at: row.probed_at,
            last_error: row.last_error,
            config,
            secrets_set,
            capabilities: kind.capabilities,
            tools,
            calls: total_calls,
            failures: total_failures,
            last_call_at: last_call,
        });
    }

    let stats = ConnectorStats {
        total: view.len() as u64,
        connected: view.iter().filter(|row| row.state == "connected").count() as u64,
        unverified: view.iter().filter(|row| row.state == "declared").count() as u64,
        failed: view.iter().filter(|row| row.state == "failed").count() as u64,
        calls: stats.iter().map(|row| row.calls).sum(),
        failures: stats.iter().map(|row| row.failures).sum(),
        tools: types.iter().flat_map(|kind| kind.tools.iter()).count() as u64,
    };
    ConnectorOverview {
        types,
        connectors: view,
        stats,
        activity: Vec::new(),
        updated_at: since.to_string(),
    }
}

/// One redacted overview from the live catalog state. Shared by the Tauri
/// command and the app-action dispatcher so both apply the same masking.
pub(crate) fn overview_for_state(
    state: &CatalogState,
    utc_offset_minutes: Option<i64>,
) -> Result<ConnectorOverview, String> {
    let since = since_days(utc_offset_minutes.unwrap_or(480), 7);
    let (rows, calls, recent) = state.with_service(|service| {
        let store = service.store();
        Ok((
            store.connectors().map_err(|error| error.to_wire())?,
            store
                .connector_call_stats(&since)
                .map_err(|error| error.to_wire())?,
            store
                .recent_connector_calls(8)
                .map_err(|error| error.to_wire())?,
        ))
    })?;
    let mut overview = build_overview(rows, calls, &since);
    let names: BTreeMap<String, (String, String)> = overview
        .connectors
        .iter()
        .map(|row| (row.id.clone(), (row.name.clone(), row.kind_name.clone())))
        .collect();
    overview.activity = recent
        .into_iter()
        .map(|call| {
            let (name, kind_name) = names
                .get(&call.connector_id)
                .cloned()
                .unwrap_or_else(|| (call.connector_id.clone(), String::new()));
            ActivityRow {
                connector_id: call.connector_id,
                name,
                kind_name,
                tool: call.tool,
                ok: call.ok,
                at: call.at,
                detail: call.detail,
            }
        })
        .collect();
    Ok(overview)
}

#[tauri::command]
pub async fn connectors_overview(
    state: State<'_, CatalogState>,
    utc_offset_minutes: Option<i64>,
) -> Result<ConnectorOverview, String> {
    overview_for_state(&state, utc_offset_minutes)
}

/// What the add / edit dialog sends.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorDraft {
    pub id: Option<String>,
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub config: serde_json::Map<String, Value>,
}

/// Save one connector draft from the page or an app action. Returns the saved
/// id plus the redacted overview.
pub(crate) fn save_for_state(
    state: &CatalogState,
    draft: ConnectorDraft,
) -> Result<(String, ConnectorOverview), String> {
    let kind = connector::descriptor(&draft.kind)
        .ok_or_else(|| format!("不支持的连接器类型：{}", draft.kind))?;
    let name = draft.name.trim().to_string();
    if name.is_empty() {
        return Err("请给这个连接起个名字".to_string());
    }
    let now = anvil_catalog::clock::now_rfc3339();
    let id = state.with_service(|service| {
        let store = service.store();
        let existing = match &draft.id {
            Some(id) => store.connector(id).map_err(|error| error.to_wire())?,
            None => None,
        };
        // Editing keeps the type it was created with: a Notion row cannot turn
        // into a mail row and keep its stored secrets.
        if let Some(existing) = &existing {
            if !existing.kind.eq_ignore_ascii_case(kind.id) {
                return Err("连接器类型不能修改；请新建一个再删除旧的".to_string());
            }
        }
        let saved_config = existing.as_ref().map(|row| &row.config);
        kind.validate(&draft.config, saved_config)
            .map_err(|error| error.to_wire())?;
        let config = kind.normalize(&draft.config, saved_config);
        let id = draft.id.clone().unwrap_or_else(|| next_id(store));
        let previous_state = existing
            .as_ref()
            .map_or_else(|| "declared".to_string(), |row| row.state.clone());
        let row = ConnectorRow {
            id: id.clone(),
            kind: kind.id.to_string(),
            name,
            config,
            enabled: existing.as_ref().map_or(true, |row| row.enabled),
            // A changed credential must be verified again; unchanged settings
            // keep the state the last probe earned.
            state: previous_state,
            probed_at: existing.as_ref().and_then(|row| row.probed_at.clone()),
            last_error: existing.as_ref().and_then(|row| row.last_error.clone()),
            created_at: existing
                .as_ref()
                .map_or_else(|| now.clone(), |row| row.created_at.clone()),
            updated_at: now.clone(),
        };
        let changed_secret = existing.as_ref().is_some_and(|old| {
            kind.fields
                .iter()
                .filter(|field| field.secret)
                .any(|field| old.config.get(field.key) != row.config.get(field.key))
        });
        store
            .save_connector(&row)
            .map_err(|error| error.to_wire())?;
        if changed_secret || existing.is_none() {
            store
                .set_connector_state(&row.id, "declared", None, None)
                .map_err(|error| error.to_wire())?;
        }
        Ok(id)
    })?;
    let overview = overview_for_state(state, None)?;
    Ok((id, overview))
}

#[tauri::command]
pub async fn connector_save(
    state: State<'_, CatalogState>,
    draft: ConnectorDraft,
) -> Result<ConnectorOverview, String> {
    let (_, overview) = save_for_state(&state, draft)?;
    Ok(overview)
}

pub(crate) fn delete_for_state(
    state: &CatalogState,
    id: &str,
) -> Result<ConnectorOverview, String> {
    state.with_service(|service| {
        service
            .store()
            .delete_connector(id)
            .map_err(|error| error.to_wire())
    })?;
    overview_for_state(state, None)
}

#[tauri::command]
pub async fn connector_delete(
    state: State<'_, CatalogState>,
    id: String,
) -> Result<ConnectorOverview, String> {
    delete_for_state(&state, &id)
}

pub(crate) fn toggle_for_state(
    state: &CatalogState,
    id: &str,
    enabled: bool,
) -> Result<ConnectorOverview, String> {
    let now = anvil_catalog::clock::now_rfc3339();
    state.with_service(|service| {
        service
            .store()
            .set_connector_enabled(id, enabled, &now)
            .map_err(|error| error.to_wire())
    })?;
    overview_for_state(state, None)
}

#[tauri::command]
pub async fn connector_toggle(
    state: State<'_, CatalogState>,
    id: String,
    enabled: bool,
) -> Result<ConnectorOverview, String> {
    toggle_for_state(&state, &id, enabled)
}

/// Probe one connector for real: credentials are used, not just checked for
/// being non-empty. Sync (network) so callers off the UI thread can share it.
pub(crate) fn probe_for_state(
    state: &CatalogState,
    id: &str,
) -> Result<ProbeOutcome, String> {
    let row = state.with_service(|service| {
        service
            .store()
            .connector(id)
            .map_err(|error| error.to_wire())
    })?;
    let Some(row) = row else {
        return Err(format!("没有这个连接器：{id}"));
    };
    let kind = connector::descriptor(&row.kind)
        .ok_or_else(|| format!("不支持的连接器类型：{}", row.kind))?;
    let effective = state
        .with_service(|service| resolve_dingtalk_config(service.store(), &row.kind, &row.config))?;
    let config = Config::new(&effective);
    let outcome = match kind.id {
        "MAIL" => mail::probe(&config),
        "NOTION" => notion::probe(&config),
        "DINGTALK_DOC" => dingtalk::probe(&config),
        "HTTP" => declarative::probe(&config),
        other => ProbeOutcome::failed(format!("这个版本还不能测试 {other}")),
    };
    let now = anvil_catalog::clock::now_rfc3339();
    state.with_service(|service| {
        service
            .store()
            .set_connector_state(
                id,
                if outcome.ok { "connected" } else { "failed" },
                Some(&now),
                if outcome.ok {
                    None
                } else {
                    Some(outcome.message.as_str())
                },
            )
            .map_err(|error| error.to_wire())
    })?;
    Ok(outcome)
}

#[tauri::command]
pub async fn connector_probe(
    app: AppHandle,
    state: State<'_, CatalogState>,
    id: String,
) -> Result<ProbeOutcome, String> {
    let _ = &state;
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<CatalogState>();
        probe_for_state(&state, &id)
    })
    .await
    .map_err(|error| format!("测试任务失败：{error}"))?
}

/// Run one connector tool. Called from the bridge, on a request thread.
pub fn call_tool(app: &AppHandle, connector_id: &str, tool: &str, params: &Value) -> Value {
    let Some(state) = app.try_state::<CatalogState>() else {
        return json!({ "ok": false, "error": "catalog is not ready" });
    };
    call_tool_in(&state, connector_id, tool, params)
}

/// Same call against an explicit catalog state (shared by tests and the app
/// action dispatcher). Credentials stay in this process.
pub(crate) fn call_tool_in(
    state: &CatalogState,
    connector_id: &str,
    tool: &str,
    params: &Value,
) -> Value {
    let row = match state.with_service(|service| {
        service
            .store()
            .connector(connector_id)
            .map_err(|error| error.to_wire())
    }) {
        Ok(Some(row)) => row,
        Ok(None) => {
            return json!({ "ok": false, "error": format!("没有这个连接器：{connector_id}") });
        }
        Err(error) => return json!({ "ok": false, "error": error }),
    };
    if !row.enabled {
        return json!({ "ok": false, "error": "这个连接器已停用" });
    }
    let Some(kind) = connector::descriptor(&row.kind) else {
        return json!({ "ok": false, "error": format!("未知类型：{}", row.kind) });
    };
    let row_tools = tools_for_row(&row);
    if !row_tools.iter().any(|entry| entry.name == tool) {
        let names: Vec<String> = row_tools.iter().map(|entry| entry.name.clone()).collect();
        return json!({
            "ok": false,
            "error": format!("{tool} 不属于这个连接器（可用：{}）", names.join(", ")),
        });
    }

    let effective = match state
        .with_service(|service| resolve_dingtalk_config(service.store(), &row.kind, &row.config))
    {
        Ok(config) => config,
        Err(error) => return json!({ "ok": false, "error": error }),
    };
    let started = Instant::now();
    let config = Config::new(&effective);
    let result = match kind.id {
        "MAIL" => mail::call(&config, tool, params),
        "NOTION" => notion::call(&config, tool, params),
        "DINGTALK_DOC" => dingtalk::call(&config, tool, params),
        "HTTP" => declarative::call(&config, tool, params),
        other => Err(format!("这个版本还不能调用 {other}")),
    };
    let elapsed = started.elapsed().as_millis() as i64;
    let now = anvil_catalog::clock::now_rfc3339();
    let (ok, detail) = match &result {
        Ok(value) => (
            true,
            value
                .get("text")
                .and_then(Value::as_str)
                .map(|text| text.chars().take(200).collect::<String>()),
        ),
        Err(error) => (false, Some(error.chars().take(200).collect::<String>())),
    };
    if let Err(error) = state.with_service(|service| {
        service
            .store()
            .record_connector_call(&row.id, tool, ok, detail.as_deref(), &now, elapsed)
            .map(|_| ())
            .map_err(|error| error.to_wire())
    }) {
        eprintln!("anvil: connector call log: {error}");
    }
    match result {
        Ok(value) => json!({ "ok": true, "value": value }),
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

/// `GET /connectors`: what an agent can call, without any credential material.
pub fn list_for_agent(app: &AppHandle) -> Value {
    let Some(state) = app.try_state::<CatalogState>() else {
        return json!({ "ok": false, "error": "catalog is not ready" });
    };
    list_for_agent_in(&state)
}

/// Same list against an explicit catalog state (shared by tests).
pub(crate) fn list_for_agent_in(state: &CatalogState) -> Value {
    match state.with_service(|service| {
        service
            .store()
            .connectors()
            .map_err(|error| error.to_wire())
    }) {
        Ok(rows) => {
            let list: Vec<Value> = rows
                .into_iter()
                .filter(|row| row.enabled)
                .filter_map(|row| {
                    let kind = connector::descriptor(&row.kind)?;
                    let tools: Vec<Value> = tools_for_row(&row)
                        .into_iter()
                        .map(|tool| {
                            json!({
                                "name": tool.name,
                                "description": tool.description,
                                "write": tool.write,
                            })
                        })
                        .collect();
                    Some(json!({
                        "id": row.id,
                        "name": row.name,
                        "type": kind.id,
                        "state": row.state,
                        "tools": tools,
                    }))
                })
                .collect();
            json!({ "ok": true, "connectors": list })
        }
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

/// A field's control type, exposed for the page's form renderer.
pub fn field_kind(field: &ConnectorField) -> &'static str {
    match field.kind {
        FieldKind::Text => "text",
        FieldKind::Password => "password",
        FieldKind::Number => "number",
        FieldKind::Select => "select",
        FieldKind::Tags => "tags",
        FieldKind::Textarea => "textarea",
    }
}

/// Built-in declarative connector presets exposed by `connector.presets`.
pub(crate) fn presets() -> Vec<Value> {
    vec![declarative::notion_http_preset()]
}

/// HTTP copy of the static Notion connector's tool declarations, for tests.
/// The static `NOTION` kind is unchanged.
#[cfg(test)]
pub(crate) fn notion_http_preset() -> Value {
    declarative::notion_http_preset()
}

/// Bounded OpenAPI document → declarative HTTP config map. Shared by the
/// `connector.import_openapi` action; saving still goes through
/// [`save_for_state`] so validation, secret keeping and the overview are the
/// same path as any other connector.
pub(crate) fn import_openapi_config(
    document: &Value,
    overrides: openapi::OpenApiOverrides,
) -> Result<serde_json::Map<String, Value>, String> {
    let size = match document {
        Value::String(text) => text.len(),
        other => serde_json::to_vec(other).map(|bytes| bytes.len()).unwrap_or(usize::MAX),
    };
    if size > openapi::MAX_OPENAPI_DOCUMENT_BYTES {
        return Err(format!(
            "OpenAPI 文档超过 {} KiB 上限",
            openapi::MAX_OPENAPI_DOCUMENT_BYTES / 1024
        ));
    }
    let parsed = match document {
        Value::String(text) => {
            serde_json::from_str::<Value>(text).map_err(|error| format!("OpenAPI 文档不是合法 JSON：{error}"))?
        }
        other => other.clone(),
    };
    openapi::convert(&parsed, &overrides)
}

/// Select options are serialised with the descriptor; this keeps the helper
/// referenced so a future field type cannot silently lose its options.
pub fn field_options(field: &ConnectorField) -> &'static [FieldOption] {
    field.options
}

/// The type descriptor, for callers that only have an id.
pub fn descriptor(id: &str) -> Option<ConnectorType> {
    connector::descriptor(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_names_mark_writes() {
        assert!(is_write_tool("notion_create_page"));
        assert!(is_write_tool("mail_send"));
        assert!(!is_write_tool("mail_list"));
    }

    #[test]
    fn overview_counts_each_state_once() {
        let rows = vec![
            ConnectorRow {
                id: "cn-1".into(),
                kind: "MAIL".into(),
                name: "work".into(),
                config: serde_json::Map::new(),
                enabled: true,
                state: "connected".into(),
                probed_at: Some("2026-11-22T00:00:00Z".into()),
                last_error: None,
                created_at: "2026-11-21T00:00:00Z".into(),
                updated_at: "2026-11-21T00:00:00Z".into(),
            },
            ConnectorRow {
                id: "cn-2".into(),
                kind: "NOTION".into(),
                name: "notes".into(),
                config: serde_json::Map::new(),
                enabled: true,
                state: "failed".into(),
                probed_at: None,
                last_error: Some("HTTP 401".into()),
                created_at: "2026-11-21T00:00:00Z".into(),
                updated_at: "2026-11-21T00:00:00Z".into(),
            },
        ];
        let stats = vec![ConnectorCallStat {
            connector_id: "cn-1".into(),
            tool: "mail_list".into(),
            calls: 3,
            failures: 1,
            last_at: "2026-11-22T01:00:00Z".into(),
        }];
        let overview = build_overview(rows, stats, "2026-11-15T00:00:00Z");
        assert_eq!(overview.stats.total, 2);
        assert_eq!(overview.stats.failed, 1);
        assert_eq!(overview.stats.calls, 3);
        assert_eq!(overview.connectors[0].calls, 3);
        assert_eq!(
            overview.connectors[0].last_call_at.as_deref(),
            Some("2026-11-22T01:00:00Z")
        );
        // A stored token never travels to the page.
        assert!(
            overview.connectors[0]
                .config
                .values()
                .all(|value| value.as_str() != Some("secret"))
        );
    }

    #[test]
    fn defaults_survive_an_empty_config() {
        let config = Config::from_pairs(&[]);
        assert_eq!(config.number("imapPort", 993), 993);
        assert!(config.flag("allowWrite", true));
    }

    fn channel_row(
        id: &str,
        enabled: bool,
        updated_at: &str,
        app_key: &str,
        app_secret: &str,
    ) -> ChannelRecord {
        let mut config = serde_json::Map::new();
        config.insert("appKey".into(), json!(app_key));
        config.insert("appSecret".into(), json!(app_secret));
        ChannelRecord {
            id: id.into(),
            kind: KIND_DINGTALK_BOT.into(),
            name: "bot".into(),
            agent_id: "agent".into(),
            config,
            enabled,
            status: "running".into(),
            last_error: None,
            last_connected_at: None,
            created_at: updated_at.into(),
            updated_at: updated_at.into(),
        }
    }

    fn direct_peer(channel_id: &str, key: &str, active: &str) -> ChannelPeerRecord {
        ChannelPeerRecord {
            channel_id: channel_id.into(),
            peer_key: key.into(),
            peer_kind: "direct".into(),
            peer_name: "p".into(),
            session_id: "s".into(),
            last_active_at: active.into(),
            created_at: active.into(),
        }
    }

    #[test]
    fn dingtalk_doc_reuses_enabled_bot_credentials_and_latest_direct_peer() {
        let enabled = channel_row(
            "ch-new",
            true,
            "2026-12-23T02:00:00Z",
            "key-new",
            "secret-new",
        );
        let old = channel_row(
            "ch-old",
            true,
            "2026-12-23T01:00:00Z",
            "key-old",
            "secret-old",
        );
        let disabled = channel_row(
            "ch-off",
            false,
            "2026-12-23T03:00:00Z",
            "key-off",
            "secret-off",
        );
        let channels = vec![old, enabled.clone(), disabled];
        let picked = pick_dingtalk_channel(&channels).expect("channel");
        assert_eq!(picked.id, "ch-new");

        let mut config = serde_json::Map::new();
        config.insert("operatorId".into(), json!(""));
        let peers = vec![
            direct_peer("ch-new", "staff-old", "2026-12-23T01:00:00Z"),
            direct_peer("ch-new", "staff-latest", "2026-12-23T03:00:00Z"),
            ChannelPeerRecord {
                peer_kind: "group".into(),
                peer_key: "group-1".into(),
                last_active_at: "2026-12-23T04:00:00Z".into(),
                ..direct_peer("ch-new", "group-1", "2026-12-23T04:00:00Z")
            },
        ];
        apply_dingtalk_channel_fallback(&mut config, picked, &peers);
        assert_eq!(config_text(&config, "appKey"), "key-new");
        assert_eq!(config_text(&config, "appSecret"), "secret-new");
        assert_eq!(config_text(&config, "operatorId"), "staff-latest");
    }

    #[test]
    fn dingtalk_doc_manual_values_win_over_channel_fallback() {
        let channel = channel_row(
            "ch-1",
            true,
            "2026-12-23T02:00:00Z",
            "key-new",
            "secret-new",
        );
        let mut config = serde_json::Map::new();
        config.insert("appKey".into(), json!("manual-key"));
        config.insert("appSecret".into(), json!("manual-secret"));
        config.insert("operatorId".into(), json!("manual-operator"));
        let peers = vec![direct_peer("ch-1", "staff-1", "2026-12-23T03:00:00Z")];
        apply_dingtalk_channel_fallback(&mut config, &channel, &peers);
        assert_eq!(config_text(&config, "appKey"), "manual-key");
        assert_eq!(config_text(&config, "appSecret"), "manual-secret");
        assert_eq!(config_text(&config, "operatorId"), "manual-operator");

        // Per-field fallback when only one credential is blank.
        config.insert("appKey".into(), json!(""));
        apply_dingtalk_channel_fallback(&mut config, &channel, &peers);
        assert_eq!(config_text(&config, "appKey"), "key-new");
        assert_eq!(config_text(&config, "appSecret"), "manual-secret");
    }

    // ───────────────── Declarative HTTP connector tests ─────────────────

    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    use super::declarative;

    static NEXT_HTTP_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    struct HttpTempDir {
        path: std::path::PathBuf,
    }

    impl HttpTempDir {
        fn new(label: &str) -> Self {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0);
            let seq = NEXT_HTTP_TEMP.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir().join(format!(
                "anvil-http-connector-{label}-{}-{stamp}-{seq}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for HttpTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn http_catalog(temp: &HttpTempDir) -> CatalogState {
        let home = temp.path.join("home");
        std::fs::create_dir_all(&home).expect("home");
        CatalogState::new(temp.path.join("catalog.db"), home)
    }

    #[derive(Debug, Clone)]
    struct RecordedRequest {
        method: String,
        target: String,
        headers: Vec<(String, String)>,
        body: String,
    }

    impl RecordedRequest {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        }
    }

    struct MockReply {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
        delay: Duration,
    }

    impl MockReply {
        fn json(status: u16, body: Value) -> Self {
            Self {
                status,
                headers: vec![("Content-Type".into(), "application/json".into())],
                body: serde_json::to_vec(&body).unwrap_or_default(),
                delay: Duration::ZERO,
            }
        }

        fn text(status: u16, body: &str) -> Self {
            Self {
                status,
                headers: vec![],
                body: body.as_bytes().to_vec(),
                delay: Duration::ZERO,
            }
        }
    }

    struct MockServer {
        port: u16,
        stop: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
        requests: Arc<Mutex<Vec<RecordedRequest>>>,
    }

    impl MockServer {
        fn url(&self) -> String {
            format!("http://127.0.0.1:{}", self.port)
        }

        fn requests(&self) -> Vec<RecordedRequest> {
            self.requests.lock().expect("requests lock").clone()
        }
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            let _ = TcpStream::connect(("127.0.0.1", self.port));
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).position(|window| window == needle)
    }

    fn read_http_request(stream: &mut TcpStream) -> Option<RecordedRequest> {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut buf: Vec<u8> = Vec::new();
        let mut temp = [0u8; 2048];
        let header_end;
        loop {
            let n = stream.read(&mut temp).ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&temp[..n]);
            if let Some(pos) = find_bytes(&buf, b"\r\n\r\n") {
                header_end = pos + 4;
                break;
            }
            if buf.len() > 64 * 1024 {
                return None;
            }
        }
        let head = String::from_utf8_lossy(&buf[..header_end - 4]).into_owned();
        let mut lines = head.split("\r\n");
        let first = lines.next()?;
        let mut parts = first.split_whitespace();
        let method = parts.next()?.to_string();
        let target = parts.next()?.to_string();
        let mut headers = Vec::new();
        let mut content_length = 0usize;
        for line in lines {
            if let Some((key, value)) = line.split_once(':') {
                let name = key.trim().to_string();
                let value = value.trim().to_string();
                if name.eq_ignore_ascii_case("content-length") {
                    content_length = value.parse().unwrap_or(0);
                }
                headers.push((name, value));
            }
        }
        while buf.len() < header_end + content_length {
            let n = stream.read(&mut temp).ok()?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&temp[..n]);
        }
        let end = (header_end + content_length).min(buf.len());
        let body = String::from_utf8_lossy(&buf[header_end..end]).into_owned();
        Some(RecordedRequest {
            method,
            target,
            headers,
            body,
        })
    }

    fn spawn_http_mock(
        handler: impl Fn(&RecordedRequest) -> MockReply + Send + Sync + 'static,
    ) -> MockServer {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock");
        let port = listener.local_addr().expect("mock addr").port();
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = requests.clone();
        let handler = Arc::new(handler);
        let handle = thread::spawn(move || {
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let handler = handler.clone();
                        let recorded = recorded.clone();
                        thread::spawn(move || {
                            let Some(request) = read_http_request(&mut stream) else {
                                return;
                            };
                            recorded.lock().expect("record").push(request.clone());
                            let reply = handler(&request);
                            if !reply.delay.is_zero() {
                                thread::sleep(reply.delay);
                            }
                            let reason = match reply.status {
                                200 => "OK",
                                201 => "Created",
                                204 => "No Content",
                                302 => "Found",
                                401 => "Unauthorized",
                                404 => "Not Found",
                                500 => "Internal Server Error",
                                _ => "Status",
                            };
                            let mut head = format!(
                                "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                                reply.status,
                                reason,
                                reply.body.len()
                            );
                            for (name, value) in &reply.headers {
                                head.push_str(&format!("{name}: {value}\r\n"));
                            }
                            head.push_str("\r\n");
                            let _ = stream.write_all(head.as_bytes());
                            let _ = stream.write_all(&reply.body);
                            let _ = stream.flush();
                        });
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        MockServer {
            port,
            stop,
            handle: Some(handle),
            requests,
        }
    }

    fn save_http(
        catalog: &CatalogState,
        name: &str,
        config: serde_json::Map<String, Value>,
    ) -> Result<String, String> {
        save_for_state(
            catalog,
            ConnectorDraft {
                id: None,
                kind: "HTTP".into(),
                name: name.into(),
                config,
            },
        )
        .map(|(id, _)| id)
    }

    fn http_config(base_url: &str, auth_type: &str, tools: Value, extra: &[(&str, &str)]) -> serde_json::Map<String, Value> {
        let mut config = serde_json::Map::new();
        config.insert("baseUrl".into(), json!(base_url));
        config.insert("authType".into(), json!(auth_type));
        config.insert("tools".into(), json!(tools.to_string()));
        for (key, value) in extra {
            config.insert((*key).into(), json!(value));
        }
        config
    }

    fn notes_tools() -> Value {
        json!([
            {
                "name": "list_notes",
                "description": "列出便签",
                "method": "GET",
                "path": "/notes",
                "query": { "limit": "{limit}" },
                "headers": { "X-Title": "{title}" },
                "responsePath": "data.items",
                "readOnly": true
            },
            {
                "name": "create_note",
                "description": "新建便签",
                "method": "POST",
                "path": "/notes",
                "body": { "name": "{name}", "meta": { "source": "{source}" } },
                "readOnly": false
            },
            {
                "name": "update_note",
                "method": "PUT",
                "path": "/notes/{id}",
                "body": { "name": "{name}" },
                "readOnly": false
            },
            {
                "name": "patch_note",
                "method": "PATCH",
                "path": "/notes/{id}",
                "body": { "tag": "{tag}" },
                "readOnly": false
            },
            {
                "name": "delete_note",
                "method": "DELETE",
                "path": "/notes/{id}",
                "readOnly": false
            },
            {
                "name": "head_notes",
                "method": "HEAD",
                "path": "/notes",
                "readOnly": true
            },
            {
                "name": "error_note",
                "method": "GET",
                "path": "/error",
                "readOnly": true
            },
            {
                "name": "missing_path",
                "method": "GET",
                "path": "/notes",
                "responsePath": "data.nope",
                "readOnly": true
            }
        ])
    }

    #[test]
    fn http_connector_saves_probes_calls_and_redacts_secrets_end_to_end() {
        let temp = HttpTempDir::new("crud");
        let catalog = http_catalog(&temp);
        let secret = "bearer-secret-12345";
        let mock = spawn_http_mock(move |request| {
            match (request.method.as_str(), request.target.split('?').next().unwrap_or("")) {
                ("GET", "/probe") => MockReply::json(200, json!({ "ok": true })),
                ("GET", "/notes") => MockReply::json(
                    200,
                    json!({ "data": { "items": [{ "id": "n1", "name": "Ada" }], "total": 1 } }),
                ),
                ("POST", "/notes") => MockReply::json(201, json!({ "data": { "id": "n2" } })),
                ("PUT", "/notes/n1") | ("PATCH", "/notes/n1") => {
                    MockReply::json(200, json!({ "data": { "updated": true } }))
                }
                ("DELETE", "/notes/n1") => MockReply::json(200, json!({ "data": { "deleted": true } })),
                ("HEAD", "/notes") => MockReply::text(200, ""),
                ("GET", "/error") => MockReply::json(
                    401,
                    json!({ "message": format!("bad token {secret}") }),
                ),
                _ => MockReply::text(404, "not found"),
            }
        });
        let config = http_config(
            &mock.url(),
            "bearer",
            notes_tools(),
            &[("token", secret), ("probePath", "/probe")],
        );
        let id = save_http(&catalog, "notes-api", config).expect("save");

        let overview = overview_for_state(&catalog, None).expect("overview");
        let serialized = serde_json::to_string(&overview).expect("json");
        assert!(!serialized.contains(secret), "overview leaked secret: {serialized}");
        assert_eq!(overview.types.len(), 4, "HTTP joins the built-in types");
        let http_type = overview.types.iter().find(|kind| kind.id == "HTTP").expect("HTTP type");
        assert!(http_type.tools.iter().any(|tool| tool.name == "list_notes" && !tool.write));
        assert!(http_type.tools.iter().any(|tool| tool.name == "create_note" && tool.write));
        let row = overview.connectors.iter().find(|row| row.id == id).expect("row");
        assert_eq!(row.kind, "HTTP");
        assert_eq!(row.secrets_set, vec!["token".to_string()]);
        assert_eq!(row.config.get("token").and_then(Value::as_str), Some(""));
        assert_eq!(row.tools.len(), 8);
        assert!(row.tools.iter().any(|tool| tool.name == "list_notes" && !tool.write));
        assert!(row.tools.iter().any(|tool| tool.name == "delete_note" && tool.write));

        let agent_view = list_for_agent_in(&catalog);
        let agent_text = agent_view.to_string();
        assert!(!agent_text.contains(secret), "agent list leaked secret");
        let listed = agent_view["connectors"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["id"] == json!(id)))
            .expect("agent connector");
        assert!(
            listed["tools"]
                .as_array()
                .expect("tools")
                .iter()
                .any(|tool| tool["name"] == json!("list_notes") && tool["write"] == json!(false))
        );

        let probe = probe_for_state(&catalog, &id).expect("probe");
        assert!(probe.ok, "{probe:?}");
        assert_eq!(probe.message, "连接正常");
        assert!(probe.steps[0].contains("HTTP 200"), "{:?}", probe.steps);

        let listed_call = call_tool_in(
            &catalog,
            &id,
            "list_notes",
            &json!({ "limit": 5, "title": "My Notes", "ignored": "x" }),
        );
        assert_eq!(listed_call["ok"], json!(true), "{listed_call}");
        assert_eq!(listed_call["value"]["status"], json!(200));
        assert_eq!(listed_call["value"]["data"][0]["id"], json!("n1"));
        let requests = mock.requests();
        let list_request = requests.last().expect("request");
        assert_eq!(list_request.method, "GET");
        assert_eq!(list_request.target, "/notes?limit=5");
        assert_eq!(list_request.header("Authorization"), Some(format!("Bearer {secret}").as_str()));
        assert_eq!(list_request.header("X-Title"), Some("My Notes"));

        let created = call_tool_in(
            &catalog,
            &id,
            "create_note",
            &json!({ "name": "Grace", "source": "test" }),
        );
        assert_eq!(created["ok"], json!(true), "{created}");
        assert_eq!(created["value"]["status"], json!(201));
        let requests = mock.requests();
        let create_request = requests.last().expect("request");
        assert_eq!(create_request.method, "POST");
        assert_eq!(create_request.target, "/notes");
        assert_eq!(create_request.header("Content-Type"), Some("application/json"));
        let sent: Value = serde_json::from_str(&create_request.body).expect("json body");
        assert_eq!(sent, json!({ "name": "Grace", "meta": { "source": "test" } }));

        let updated = call_tool_in(
            &catalog,
            &id,
            "update_note",
            &json!({ "id": "n1", "name": "Ada L." }),
        );
        assert_eq!(updated["ok"], json!(true), "{updated}");
        assert_eq!(mock.requests().last().expect("req").method, "PUT");
        assert_eq!(mock.requests().last().expect("req").target, "/notes/n1");

        let patched = call_tool_in(
            &catalog,
            &id,
            "patch_note",
            &json!({ "id": "n1", "tag": "vip" }),
        );
        assert_eq!(patched["ok"], json!(true), "{patched}");
        assert_eq!(mock.requests().last().expect("req").method, "PATCH");

        let deleted = call_tool_in(&catalog, &id, "delete_note", &json!({ "id": "n1" }));
        assert_eq!(deleted["ok"], json!(true), "{deleted}");
        assert_eq!(mock.requests().last().expect("req").method, "DELETE");
        assert!(mock.requests().last().expect("req").header("Content-Type").is_none());

        let head = call_tool_in(&catalog, &id, "head_notes", &json!({}));
        assert_eq!(head["ok"], json!(true), "{head}");
        assert_eq!(mock.requests().last().expect("req").method, "HEAD");

        // Missing params name the parameter, never a secret value.
        let missing = call_tool_in(&catalog, &id, "list_notes", &json!({}));
        assert_eq!(missing["ok"], json!(false));
        let error = missing["error"].as_str().unwrap_or_default();
        assert!(error.contains("缺少参数：limit"), "{error}");
        assert!(!error.contains(secret), "{error}");

        let unknown = call_tool_in(&catalog, &id, "not_a_tool", &json!({}));
        assert_eq!(unknown["ok"], json!(false));
        assert!(unknown["error"].as_str().unwrap_or_default().contains("not_a_tool"));

        let failed = call_tool_in(&catalog, &id, "error_note", &json!({}));
        assert_eq!(failed["ok"], json!(false));
        let error = failed["error"].as_str().unwrap_or_default();
        assert!(error.contains("HTTP 401"), "{error}");
        assert!(!error.contains(secret), "error leaked secret: {error}");

        let missing_path = call_tool_in(&catalog, &id, "missing_path", &json!({}));
        assert_eq!(missing_path["ok"], json!(false));
        assert!(missing_path["error"].as_str().unwrap_or_default().contains("响应中没有字段：data.nope"));

        // Breakdown updates after calls; toggle blocks calls before network.
        let after = overview_for_state(&catalog, None).expect("overview");
        let row = after.connectors.iter().find(|row| row.id == id).expect("row");
        assert!(row.calls > 0, "calls should be recorded: {}", row.calls);
        assert!(row.failures >= 2);
        let toggled = toggle_for_state(&catalog, &id, false).expect("toggle");
        assert_eq!(toggled.connectors[0].enabled, false);
        let blocked = call_tool_in(&catalog, &id, "list_notes", &json!({ "limit": 1, "title": "x" }));
        assert_eq!(blocked["ok"], json!(false));
        assert!(blocked["error"].as_str().unwrap_or_default().contains("停用"));
        toggle_for_state(&catalog, &id, true).expect("toggle back");
        delete_for_state(&catalog, &id).expect("delete");
        assert!(overview_for_state(&catalog, None).expect("overview").connectors.is_empty());
    }

    #[test]
    fn http_connector_auth_variants_validation_and_origin_redirect_policy() {
        let temp = HttpTempDir::new("auth");
        let catalog = http_catalog(&temp);
        let header_secret = "header-secret-9876";
        let mock = spawn_http_mock(move |request| match request.target.as_str() {
            "/ping" => MockReply::json(200, json!({ "ok": true })),
            "/redirect" => MockReply {
                status: 302,
                headers: vec![("Location".into(), "http://127.0.0.1:9/escaped".into())],
                body: Vec::new(),
                delay: Duration::ZERO,
            },
            "/text" => MockReply::text(200, "plain text ok"),
            _ => MockReply::text(404, "missing"),
        });

        // Header auth.
        let tools = json!([
            { "name": "ping", "method": "GET", "path": "/ping", "readOnly": true },
            { "name": "read_text", "method": "GET", "path": "/text", "readOnly": true },
            { "name": "follow", "method": "GET", "path": "/redirect", "readOnly": true },
            { "name": "by_id", "method": "GET", "path": "/items/{id}", "readOnly": true }
        ]);
        let config = http_config(
            &mock.url(),
            "header",
            tools,
            &[
                ("headerName", "X-API-Key"),
                ("headerValue", header_secret),
                ("probePath", "/ping"),
            ],
        );
        let id = save_http(&catalog, "header-api", config).expect("save header");
        let probe = probe_for_state(&catalog, &id).expect("probe");
        assert!(probe.ok, "{probe:?}");
        let called = call_tool_in(&catalog, &id, "ping", &json!({}));
        assert_eq!(called["ok"], json!(true), "{called}");
        assert_eq!(mock.requests().last().expect("req").header("X-API-Key"), Some(header_secret));

        // Plain text response is returned as data/text.
        let text = call_tool_in(&catalog, &id, "read_text", &json!({}));
        assert_eq!(text["ok"], json!(true), "{text}");
        assert_eq!(text["value"]["data"], json!("plain text ok"));
        assert_eq!(text["value"]["text"], json!("plain text ok"));

        // Redirects are never followed: 302 is an error and nothing else is hit.
        let redirect = call_tool_in(&catalog, &id, "follow", &json!({}));
        assert_eq!(redirect["ok"], json!(false));
        assert!(redirect["error"].as_str().unwrap_or_default().contains("HTTP 302"), "{redirect}");

        // Caller path parameters cannot escape the base path or origin.
        let escaped = call_tool_in(&catalog, &id, "by_id", &json!({ "id": "../../evil" }));
        assert_eq!(escaped["ok"], json!(false), "{escaped}");
        // Encoded slashes stay inside one path segment, so the request is sent to `/items/..%2F..%2Fevil`.
        let target = mock.requests().last().expect("req").target.clone();
        assert!(target.starts_with("/items/"), "{target}");
        assert!(!target.contains("../"));

        // Basic auth.
        let basic_config = http_config(
            &mock.url(),
            "basic",
            json!([{ "name": "ping", "method": "GET", "path": "/ping", "readOnly": true }]),
            &[("username", "alice"), ("token", "wonder")],
        );
        let basic_id = save_http(&catalog, "basic-api", basic_config).expect("save basic");
        let called = call_tool_in(&catalog, &basic_id, "ping", &json!({}));
        assert_eq!(called["ok"], json!(true), "{called}");
        assert_eq!(
            mock.requests().last().expect("req").header("Authorization"),
            Some("Basic YWxpY2U6d29uZGVy")
        );

        // No auth sends no Authorization header.
        let none_config = http_config(
            &mock.url(),
            "none",
            json!([{ "name": "ping", "method": "GET", "path": "/ping", "readOnly": true }]),
            &[],
        );
        let none_id = save_http(&catalog, "none-api", none_config).expect("save none");
        let called = call_tool_in(&catalog, &none_id, "ping", &json!({}));
        assert_eq!(called["ok"], json!(true), "{called}");
        assert!(mock.requests().last().expect("req").header("Authorization").is_none());

        // Validation rejects unsafe base URLs, paths and declarations.
        let bad_cases: Vec<(&str, serde_json::Map<String, Value>)> = vec![
            (
                "file scheme",
                http_config("file:///etc/passwd", "none", json!([{ "name": "x", "method": "GET", "path": "/x" }]), &[]),
            ),
            (
                "userinfo",
                http_config("https://user:pass@example.test", "none", json!([{ "name": "x", "method": "GET", "path": "/x" }]), &[]),
            ),
            (
                "path traversal",
                http_config(&mock.url(), "none", json!([{ "name": "x", "method": "GET", "path": "/a/../b" }]), &[]),
            ),
            (
                "absolute tool url",
                http_config(&mock.url(), "none", json!([{ "name": "x", "method": "GET", "path": "https://evil.test/x" }]), &[]),
            ),
            (
                "double slash",
                http_config(&mock.url(), "none", json!([{ "name": "x", "method": "GET", "path": "//evil.test/x" }]), &[]),
            ),
            (
                "unknown key",
                http_config(&mock.url(), "none", json!([{ "name": "x", "method": "GET", "path": "/x", "url": "http://evil" }]), &[]),
            ),
            (
                "get body",
                http_config(&mock.url(), "none", json!([{ "name": "x", "method": "GET", "path": "/x", "body": { "a": 1 } }]), &[]),
            ),
            (
                "bad tool name",
                http_config(&mock.url(), "none", json!([{ "name": "BadName", "method": "GET", "path": "/x" }]), &[]),
            ),
            (
                "unknown auth",
                http_config(&mock.url(), "oauth", json!([{ "name": "x", "method": "GET", "path": "/x" }]), &[]),
            ),
            (
                "header auth without value",
                http_config(&mock.url(), "header", json!([{ "name": "x", "method": "GET", "path": "/x" }]), &[("headerName", "X-Key")]),
            ),
        ];
        for (label, config) in bad_cases {
            assert!(save_http(&catalog, label, config).is_err(), "{label} should be rejected");
        }
        let mut too_many = Vec::new();
        for index in 0..=20 {
            too_many.push(json!({ "name": format!("tool_{index}"), "method": "GET", "path": "/x" }));
        }
        assert!(
            save_http(&catalog, "too-many", http_config(&mock.url(), "none", Value::Array(too_many), &[])).is_err()
        );
        let mut huge = String::from("x").repeat(16 * 1024 + 10);
        huge.push_str("");
        let mut huge_config = http_config(&mock.url(), "none", json!([]), &[]);
        huge_config.insert("tools".into(), json!(format!("[{{\"name\":\"big\",\"method\":\"GET\",\"path\":\"/x\",\"description\":\"{huge}\"}}]")));
        assert!(save_http(&catalog, "huge", huge_config).is_err());
    }

    #[test]
    fn notion_http_preset_copy_runs_search_read_and_create_against_local_mock() {
        let temp = HttpTempDir::new("notion");
        let catalog = http_catalog(&temp);
        let secret = "notion-secret-12345";
        let mock = spawn_http_mock(move |request| match (request.method.as_str(), request.target.as_str()) {
            ("GET", "/v1/users/me") => MockReply::json(200, json!({ "type": "bot", "name": "Test" })),
            ("POST", "/v1/search") => MockReply::json(
                200,
                json!({ "results": [{ "id": "page-1", "object": "page", "url": "https://notion.test/page-1" }] }),
            ),
            ("GET", "/v1/pages/page-1") => MockReply::json(
                200,
                json!({ "id": "page-1", "title": [{ "plain_text": "Roadmap" }] }),
            ),
            ("POST", "/v1/pages") => MockReply::json(
                200,
                json!({ "id": "page-2", "url": "https://notion.test/page-2" }),
            ),
            _ => MockReply::text(404, "not found"),
        });

        let preset = notion_http_preset();
        assert_eq!(preset["id"], json!("notion-http"));
        assert_eq!(preset["kind"], json!("HTTP"));
        let mut config = preset["config"].as_object().cloned().expect("preset config");
        config.insert("baseUrl".into(), json!(mock.url()));
        config.insert("token".into(), json!(secret));
        config.insert("probePath".into(), json!("/v1/users/me"));
        let id = save_http(&catalog, "Notion HTTP copy", config).expect("save preset copy");

        // The static NOTION connector is untouched.
        let static_notion = connector::descriptor("NOTION").expect("NOTION");
        let static_tools: Vec<&str> = static_notion.tools.iter().map(|(name, _)| *name).collect();
        assert_eq!(static_tools, vec!["notion_search", "notion_read_page", "notion_create_page"]);

        let overview = overview_for_state(&catalog, None).expect("overview");
        let row = overview.connectors.iter().find(|row| row.id == id).expect("row");
        let tools: Vec<(&str, bool)> = row.tools.iter().map(|tool| (tool.name.as_str(), tool.write)).collect();
        assert_eq!(
            tools,
            vec![
                ("notion_search", false),
                ("notion_read_page", false),
                ("notion_create_page", true),
            ]
        );
        assert_eq!(row.secrets_set, vec!["token".to_string()]);

        let probe = probe_for_state(&catalog, &id).expect("probe");
        assert!(probe.ok, "{probe:?}");

        let search = call_tool_in(&catalog, &id, "notion_search", &json!({ "query": "roadmap" }));
        assert_eq!(search["ok"], json!(true), "{search}");
        assert_eq!(search["value"]["data"]["results"][0]["id"], json!("page-1"));
        let requests = mock.requests();
        let search_request = requests.last().expect("search request");
        assert_eq!(search_request.method, "POST");
        assert_eq!(search_request.target, "/v1/search");
        assert_eq!(search_request.header("Authorization"), Some(format!("Bearer {secret}").as_str()));
        assert_eq!(search_request.header("Notion-Version"), Some("2026-03-11"));
        let search_body: Value = serde_json::from_str(&search_request.body).expect("search body");
        assert_eq!(search_body["query"], json!("roadmap"));
        assert_eq!(search_body["page_size"], json!(10));

        let read = call_tool_in(&catalog, &id, "notion_read_page", &json!({ "page_id": "page-1" }));
        assert_eq!(read["ok"], json!(true), "{read}");
        assert_eq!(read["value"]["data"]["id"], json!("page-1"));
        let read_request = mock.requests().last().expect("read request").clone();
        assert_eq!(read_request.method, "GET");
        assert_eq!(read_request.target, "/v1/pages/page-1");

        let created = call_tool_in(
            &catalog,
            &id,
            "notion_create_page",
            &json!({ "parent_id": "page-1", "title": "New page" }),
        );
        assert_eq!(created["ok"], json!(true), "{created}");
        assert_eq!(created["value"]["data"]["id"], json!("page-2"));
        let create_request = mock.requests().last().expect("create request").clone();
        assert_eq!(create_request.method, "POST");
        assert_eq!(create_request.target, "/v1/pages");
        let create_body: Value = serde_json::from_str(&create_request.body).expect("create body");
        assert_eq!(create_body["parent"]["page_id"], json!("page-1"));
        assert_eq!(
            create_body["properties"]["title"][0]["text"]["content"],
            json!("New page")
        );
    }

    #[test]
    fn http_connector_bounds_oversize_responses_and_timeouts() {
        let temp = HttpTempDir::new("limits");
        let catalog = http_catalog(&temp);
        let oversized = "x".repeat(256 * 1024 + 16);
        let mock = spawn_http_mock(move |_request| MockReply::text(200, &oversized));
        let config = http_config(
            &mock.url(),
            "none",
            json!([{ "name": "big", "method": "GET", "path": "/big", "readOnly": true }]),
            &[],
        );
        let id = save_http(&catalog, "big-api", config).expect("save");
        let result = call_tool_in(&catalog, &id, "big", &json!({}));
        assert_eq!(result["ok"], json!(false));
        assert!(
            result["error"].as_str().unwrap_or_default().contains("256 KiB"),
            "{result}"
        );

        // A slow server times out through the same bounded transport.
        let slow = spawn_http_mock(|_request| {
            let mut reply = MockReply::text(200, "late");
            reply.delay = Duration::from_millis(600);
            reply
        });
        let outgoing = declarative::Outgoing {
            method: "GET".into(),
            url: format!("{}/slow", slow.url()),
            headers: Vec::new(),
            body: None,
        };
        let error = declarative::send_with_timeout(&outgoing, Duration::from_millis(150), &[])
            .expect_err("must time out");
        assert!(error.contains("超时"), "{error}");
    }
}
