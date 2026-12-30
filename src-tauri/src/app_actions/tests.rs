//! Isolated tests for the shared app-action dispatcher.
//!
//! Every test uses temporary catalog/session/meeting roots. Nothing touches the
//! real `~/.anvil`, `~/.pi`, user accounts, credentials or external services.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anvil_catalog::Store;
use anvil_catalog::model::ModelRecord;
use anvil_catalog::mcp;
use anvil_agent::policy::RiskClass;
use serde_json::{Value, json};

use super::*;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let seq = NEXT_TEMP.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "anvil-app-actions-{label}-{}-{stamp}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn dispatch(
    catalog: Option<&CatalogState>,
    session: Option<&SessionState>,
    meetings: Option<&MeetingService>,
    action: &str,
    params: Value,
    mode: AppActionMode,
) -> Value {
    dispatch_with_states(None, catalog, session, meetings, action, &params, mode)
}

fn assert_no_secret(value: &Value, secret: &str, label: &str) {
    let text = serde_json::to_string(value).expect("json");
    assert!(!text.contains(secret), "{label} leaked secret: {text}");
}

fn seed_model(db: &Path, runtime_id: &str, model_id: &str) {
    let mut store = Store::open(db).expect("open catalog store");
    let models: Vec<ModelRecord> = serde_json::from_value(json!([{
        "runtimeId": runtime_id,
        "modelId": model_id,
        "displayName": "Test Model",
        "origin": "custom",
        "protocol": null,
        "endpoint": null,
        "verified": true,
        "verifiedAt": null,
        "isDefault": true,
        "enabled": true,
        "updatedAt": "2026-01-01T00:00:00Z",
        "hasCredential": false,
        "contextWindow": null,
        "maxTokens": null,
        "thinkingLevels": []
    }]))
    .expect("model record");
    store
        .replace_models(runtime_id, &models, "2026-01-01T00:00:00Z")
        .expect("replace models");
}

fn temp_catalog(temp: &TempDir) -> (CatalogState, PathBuf) {
    let home = temp.join("home");
    std::fs::create_dir_all(&home).expect("home");
    let catalog = CatalogState::new(temp.join("catalog.db"), home.clone());
    (catalog, home)
}

#[test]
fn capabilities_and_whitelist_modes_are_enforced() {
    let capabilities = dispatch(
        None,
        None,
        None,
        "app.capabilities",
        json!({}),
        AppActionMode::Read,
    );
    assert_eq!(capabilities["ok"], json!(true));
    let actions = capabilities["actions"].as_array().expect("actions");
    assert_eq!(actions.len(), ACTIONS.len());
    for expected in [
        "mcp.list",
        "mcp.add",
        "mcp.test",
        "mcp.probe",
        "mcp.remove",
        "connector.types",
        "connector.list",
        "connector.presets",
        "connector.save",
        "connector.import_openapi",
        "connector.toggle",
        "connector.probe",
        "connector.delete",
        "connector.call",
        "bot.list",
        "bot.get",
        "bot.save",
        "bot.delete",
        "skill.list",
        "skill.detail",
        "skill.create",
        "skill.save_file",
        "skill.import",
        "skill.remove",
        "schedule.overview",
        "schedule.list",
        "schedule.save",
        "schedule.toggle",
        "schedule.run_now",
        "schedule.delete",
        "schedule.calendar",
        "channel.overview",
        "channel.list",
        "channel.save",
        "channel.toggle",
        "channel.restart",
        "channel.delete",
        "channel.peers",
        "channel.send",
        "meeting.list",
        "meeting.detail",
        "meeting.start",
        "meeting.stop",
        "meeting.pause",
        "meeting.resume",
        "meeting.rename",
        "meeting.delete",
        "memory.overview",
        "memory.search",
        "memory.save",
        "memory.update",
        "memory.delete",
        "memory.switches",
        "library.overview",
        "library.import",
        "library.export",
        "session.list",
        "session.search",
        "session.detail",
        "session.rename",
        "session.archive",
        "session.pin",
        "session.delete",
        "session.fork",
        "session.compact",
        "session.set_model",
    ] {
        assert!(
            actions.iter().any(|item| item["name"] == json!(expected)),
            "capabilities missing {expected}"
        );
    }

    let unknown = dispatch(None, None, None, "nope.action", json!({}), AppActionMode::Read);
    assert_eq!(unknown["ok"], json!(false));
    assert_eq!(unknown["code"], json!("unknown_action"));

    let write_as_read = dispatch(
        None,
        None,
        None,
        "mcp.add",
        json!({}),
        AppActionMode::Read,
    );
    assert_eq!(write_as_read["ok"], json!(false));
    assert_eq!(write_as_read["code"], json!("write_action_requires_approval"));

    let read_as_write = dispatch(
        None,
        None,
        None,
        "mcp.list",
        json!({}),
        AppActionMode::Write,
    );
    assert_eq!(read_as_write["ok"], json!(false));
    assert_eq!(read_as_write["code"], json!("read_only_action"));

    let dangerous = dispatch(
        None,
        None,
        None,
        "app.capabilities",
        json!({ "__proto__": { "x": 1 } }),
        AppActionMode::Read,
    );
    assert_eq!(dangerous["ok"], json!(false));
    assert_eq!(dangerous["code"], json!("invalid_params"));

    let oversized = json!({ "pad": "x".repeat(MAX_PARAMS_BYTES + 16) });
    let too_big = dispatch(
        None,
        None,
        None,
        "app.capabilities",
        oversized,
        AppActionMode::Read,
    );
    assert_eq!(too_big["ok"], json!(false));
    assert!(too_big["error"].as_str().unwrap_or_default().contains("exceeds"));

    let non_object = dispatch(
        None,
        None,
        None,
        "app.capabilities",
        json!(["not", "an", "object"]),
        AppActionMode::Read,
    );
    assert_eq!(non_object["code"], json!("invalid_params"));

    assert_eq!(
        resolve_risk("connector.call", &json!({ "tool": "mail_list" })),
        Some(RiskClass::Read)
    );
    assert_eq!(
        resolve_risk("connector.call", &json!({ "tool": "mail_send" })),
        Some(RiskClass::SensitiveWrite)
    );
    assert_eq!(
        resolve_risk("connector.call", &json!({ "tool": "notion_create_page" })),
        Some(RiskClass::SensitiveWrite)
    );
    assert_eq!(resolve_risk("mcp.add", &json!({})), Some(RiskClass::Write));
    assert_eq!(resolve_risk("unknown", &json!({})), None);
}

#[test]
fn mcp_add_list_test_probe_remove_uses_isolated_config_and_never_leaks_secrets() {
    let temp = TempDir::new("mcp");
    let (catalog, home) = temp_catalog(&temp);
    let env_secret = "mcp-env-secret-5201";
    let header_secret = "mcp-header-secret-9931";
    let url_secret = "mcp-url-secret-7712";
    let arg_secret = "{{SECRET_t3v4d5u6}}";

    assert_eq!(
        dispatch(
            Some(&catalog),
            None,
            None,
            "mcp.list",
            json!({}),
            AppActionMode::Read
        )["count"],
        json!(0)
    );

    // Remote server with header values + sensitive query token.
    let added_remote = dispatch(
        Some(&catalog),
        None,
        None,
        "mcp.add",
        json!({
            "runtimeId": "claude",
            "name": "remote-demo",
            "transport": "http",
            "url": format!("https://mcp.example.test/mcp?token={url_secret}"),
            "headers": {
                "Authorization": format!("Bearer {header_secret}"),
                "X-Tenant": "acme"
            }
        }),
        AppActionMode::Write,
    );
    assert_eq!(added_remote["ok"], json!(true), "{added_remote}");
    assert_eq!(added_remote["name"], json!("remote-demo"));
    assert_eq!(added_remote["headerKeys"], json!(["Authorization", "X-Tenant"]));
    assert_no_secret(&added_remote, header_secret, "mcp.add result");
    assert_no_secret(&added_remote, url_secret, "mcp.add result");

    // Stdio server with env values.
    let added_local = dispatch(
        Some(&catalog),
        None,
        None,
        "mcp.add",
        json!({
            "runtimeId": "claude",
            "name": "local-demo",
            "transport": "stdio",
            "command": "node",
            "args": ["server.mjs", "--stdio", format!("--api-key={arg_secret}")],
            "env": { "API_TOKEN": env_secret, "REGION": "eu" }
        }),
        AppActionMode::Write,
    );
    assert_eq!(added_local["ok"], json!(true), "{added_local}");
    assert_eq!(added_local["envKeys"], json!(["API_TOKEN", "REGION"]));
    assert_no_secret(&added_local, env_secret, "mcp.add result");

    let config_path = home.join(".claude.json");
    let config_text = std::fs::read_to_string(&config_path).expect("config written");
    assert!(config_text.contains("remote-demo"), "{config_text}");
    assert!(config_text.contains("local-demo"), "{config_text}");
    assert!(config_text.contains(&format!("Bearer {header_secret}")), "header must be stored in runtime config");
    assert!(config_text.contains(env_secret), "env must be stored in runtime config");

    // Import the written declarations into the catalog the same way a rescan
    // would, then verify mcp.list exposes names/summaries only.
    let records = mcp::from_claude_json("claude", &config_text, "test").expect("parse config");
    catalog
        .with_service(|service| {
            service
                .store_mut()
                .replace_mcp("claude", &records, "2026-01-01T00:00:00Z")
                .map_err(|error| error.to_wire())
        })
        .expect("seed mcp rows");

    let listed = dispatch(
        Some(&catalog),
        None,
        None,
        "mcp.list",
        json!({}),
        AppActionMode::Read,
    );
    assert_eq!(listed["ok"], json!(true));
    assert_eq!(listed["count"], json!(2));
    let servers = listed["servers"].as_array().expect("servers");
    let remote = servers
        .iter()
        .find(|row| row["name"] == json!("remote-demo"))
        .expect("remote row");
    assert_eq!(remote["transport"], json!("http"));
    assert_eq!(remote["headerKeys"], json!(["Authorization", "X-Tenant"]));
    assert_eq!(remote["envKeys"], json!([]));
    assert_eq!(remote["toolCount"], json!(0));
    let url = remote["url"].as_str().expect("url");
    assert!(!url.contains(url_secret), "url query secret must be redacted: {url}");
    assert!(url.contains("[redacted]") || url.contains("token="), "{url}");
    assert_no_secret(&listed, header_secret, "mcp.list");
    assert_no_secret(&listed, env_secret, "mcp.list");
    let local = servers
        .iter()
        .find(|row| row["name"] == json!("local-demo"))
        .expect("local row");
    assert_eq!(local["command"], json!("node"));
    assert_eq!(local["args"], json!(["server.mjs", "--stdio", "--api-key=[redacted]"]));
    assert_eq!(local["envKeys"], json!(["API_TOKEN", "REGION"]));
    assert_no_secret(&listed, arg_secret, "mcp.list args");

    // Draft probe without saving: an unresolvable command becomes an honest
    // structured failure, never a panic and never a spawn of something real.
    let tested = dispatch(
        Some(&catalog),
        None,
        None,
        "mcp.test",
        json!({ "transport": "stdio", "command": "definitely-not-a-real-command-anvil-test" }),
        AppActionMode::Write,
    );
    assert_eq!(tested["ok"], json!(false), "{tested}");
    assert_eq!(tested["state"], json!("failed"));
    assert!(tested["error"].as_str().is_some_and(|text| !text.is_empty()), "{tested}");

    // Invalid draft inputs are rejected before any probe.
    let bad_url = dispatch(
        Some(&catalog),
        None,
        None,
        "mcp.add",
        json!({ "runtimeId": "claude", "name": "bad", "transport": "http", "url": "ftp://x" }),
        AppActionMode::Write,
    );
    assert_eq!(bad_url["ok"], json!(false));
    let bad_command = dispatch(
        Some(&catalog),
        None,
        None,
        "mcp.add",
        json!({ "runtimeId": "claude", "name": "bad", "transport": "stdio", "command": "../evil" }),
        AppActionMode::Write,
    );
    assert_eq!(bad_command["ok"], json!(false));
    let bad_remote = dispatch(
        Some(&catalog),
        None,
        None,
        "mcp.add",
        json!({ "runtimeId": "claude", "name": "bad", "transport": "http", "url": "https://x.test", "command": "node" }),
        AppActionMode::Write,
    );
    assert_eq!(bad_remote["ok"], json!(false));
    let bad_transport = dispatch(
        Some(&catalog),
        None,
        None,
        "mcp.add",
        json!({ "runtimeId": "claude", "name": "bad", "transport": "carrier-pigeon", "url": "https://x.test" }),
        AppActionMode::Write,
    );
    assert_eq!(bad_transport["ok"], json!(false));

    // Probing an undeclared server is an honest error.
    let missing_probe = dispatch(
        Some(&catalog),
        None,
        None,
        "mcp.probe",
        json!({ "runtimeId": "claude", "name": "not-there" }),
        AppActionMode::Write,
    );
    assert_eq!(missing_probe["ok"], json!(false));
    assert!(missing_probe["error"].as_str().is_some_and(|text| !text.is_empty()));

    // Remove both: the runtime config is edited, keeping other entries intact.
    let removed_remote = dispatch(
        Some(&catalog),
        None,
        None,
        "mcp.remove",
        json!({ "runtimeId": "claude", "name": "remote-demo" }),
        AppActionMode::Write,
    );
    assert_eq!(removed_remote["ok"], json!(true), "{removed_remote}");
    let removed_local = dispatch(
        Some(&catalog),
        None,
        None,
        "mcp.remove",
        json!({ "runtimeId": "claude", "name": "local-demo" }),
        AppActionMode::Write,
    );
    assert_eq!(removed_local["ok"], json!(true), "{removed_local}");
    let left_text = std::fs::read_to_string(&config_path).expect("config readable");
    let left: Value = serde_json::from_str(&left_text).expect("json config");
    let servers = left["mcpServers"].as_object().expect("mcpServers");
    assert!(!servers.contains_key("remote-demo"), "{left_text}");
    assert!(!servers.contains_key("local-demo"), "{left_text}");
}

#[test]
fn connector_crud_probe_and_call_share_the_host_store_and_redact_secrets() {
    let temp = TempDir::new("connector");
    let (catalog, _home) = temp_catalog(&temp);
    let secret = "mail-auth-code-secret-4411";

    let types = dispatch(
        Some(&catalog),
        None,
        None,
        "connector.types",
        json!({}),
        AppActionMode::Read,
    );
    assert_eq!(types["ok"], json!(true));
    let type_list = types["types"].as_array().expect("types");
    assert_eq!(type_list.len(), 4);
    assert!(type_list.iter().any(|item| item["id"] == json!("MAIL")));
    assert!(type_list.iter().any(|item| item["id"] == json!("HTTP")));

    let saved = dispatch(
        Some(&catalog),
        None,
        None,
        "connector.save",
        json!({
            "kind": "MAIL",
            "name": "工作邮箱",
            "config": {
                "email": "me@example.test",
                "imapHost": "127.0.0.1",
                "imapPort": "9",
                "imapSsl": "false",
                "smtpHost": "127.0.0.1",
                "smtpPort": "9",
                "smtpSsl": "false",
                "username": "me@example.test",
                "password": secret
            }
        }),
        AppActionMode::Write,
    );
    assert_eq!(saved["ok"], json!(true), "{saved}");
    let id = saved["id"].as_str().expect("connector id").to_string();
    assert!(id.starts_with("cn-"), "{id}");
    assert_eq!(saved["connector"]["secretsSet"], json!(["password"]));
    assert_eq!(saved["connector"]["config"]["password"], json!(""));
    assert_no_secret(&saved, secret, "connector.save result");

    let listed = dispatch(
        Some(&catalog),
        None,
        None,
        "connector.list",
        json!({}),
        AppActionMode::Read,
    );
    assert_eq!(listed["ok"], json!(true));
    assert_eq!(listed["connectors"].as_array().map(Vec::len), Some(1));
    assert_eq!(listed["connectors"][0]["id"], json!(id));
    assert_eq!(listed["connectors"][0]["secretsSet"], json!(["password"]));
    assert_no_secret(&listed, secret, "connector.list");

    // Unknown config key is rejected before it can reach the store.
    let bad_field = dispatch(
        Some(&catalog),
        None,
        None,
        "connector.save",
        json!({
            "kind": "MAIL",
            "name": "bad",
            "config": { "email": "a@b.test", "password": "x", "apiKey": "y" }
        }),
        AppActionMode::Write,
    );
    assert_eq!(bad_field["ok"], json!(false));
    assert!(bad_field["error"].as_str().unwrap_or_default().contains("apiKey"));

    let toggled = dispatch(
        Some(&catalog),
        None,
        None,
        "connector.toggle",
        json!({ "id": id, "enabled": false }),
        AppActionMode::Write,
    );
    assert_eq!(toggled["ok"], json!(true));
    assert_eq!(toggled["connector"]["enabled"], json!(false));

    // Disabled connector call fails before any network work, and the error
    // never contains the stored secret.
    let call = dispatch(
        Some(&catalog),
        None,
        None,
        "connector.call",
        json!({ "connector": id, "tool": "mail_list", "params": { "count": 5 } }),
        AppActionMode::Read,
    );
    assert_eq!(call["ok"], json!(false));
    assert!(call["error"].as_str().unwrap_or_default().contains("停用"));
    assert_no_secret(&call, secret, "connector.call disabled error");

    // Re-enable and verify unknown tool rejection without network.
    let toggled = dispatch(
        Some(&catalog),
        None,
        None,
        "connector.toggle",
        json!({ "id": id, "enabled": true }),
        AppActionMode::Write,
    );
    assert_eq!(toggled["ok"], json!(true));
    let unknown_tool = dispatch(
        Some(&catalog),
        None,
        None,
        "connector.call",
        json!({ "connector": id, "tool": "mail_nope" }),
        AppActionMode::Read,
    );
    assert_eq!(unknown_tool["ok"], json!(false));
    assert!(unknown_tool["error"].as_str().unwrap_or_default().contains("mail_nope"));
    assert_no_secret(&unknown_tool, secret, "connector.call unknown tool");

    // Probe against localhost:9 (closed) fails honestly without external
    // network access and reports no secret.
    let probed = dispatch(
        Some(&catalog),
        None,
        None,
        "connector.probe",
        json!({ "id": id }),
        AppActionMode::Write,
    );
    assert_eq!(probed["ok"], json!(false), "{probed}");
    assert!(probed["error"].as_str().is_some_and(|text| !text.is_empty()));
    assert_no_secret(&probed, secret, "connector.probe");

    let missing = dispatch(
        Some(&catalog),
        None,
        None,
        "connector.probe",
        json!({ "id": "cn-missing" }),
        AppActionMode::Write,
    );
    assert_eq!(missing["ok"], json!(false));

    let deleted = dispatch(
        Some(&catalog),
        None,
        None,
        "connector.delete",
        json!({ "id": id }),
        AppActionMode::Write,
    );
    assert_eq!(deleted["ok"], json!(true));
    let after = dispatch(
        Some(&catalog),
        None,
        None,
        "connector.list",
        json!({}),
        AppActionMode::Read,
    );
    assert_eq!(after["connectors"].as_array().map(Vec::len), Some(0));
}

#[test]
fn bots_use_catalog_service_validation_without_provider_keys() {
    let temp = TempDir::new("bots");
    let (catalog, _home) = temp_catalog(&temp);
    seed_model(&temp.join("catalog.db"), "pi", "model-1");

    let listed = dispatch(
        Some(&catalog),
        None,
        None,
        "bot.list",
        json!({}),
        AppActionMode::Read,
    );
    assert_eq!(listed["ok"], json!(true));
    assert!(listed["bots"].as_array().is_some_and(|rows| !rows.is_empty()));

    let saved = dispatch(
        Some(&catalog),
        None,
        None,
        "bot.save",
        json!({
            "name": "整理助手",
            "slug": "organizer",
            "description": "负责整理文档",
            "runtimeId": "pi",
            "modelId": "model-1",
            "permission": "readonly",
            "thinking": "low",
            "memory": true
        }),
        AppActionMode::Write,
    );
    assert_eq!(saved["ok"], json!(true), "{saved}");
    let id = saved["id"].as_str().expect("bot id").to_string();
    assert!(!id.is_empty());

    let got = dispatch(
        Some(&catalog),
        None,
        None,
        "bot.get",
        json!({ "id": "organizer" }),
        AppActionMode::Read,
    );
    assert_eq!(got["ok"], json!(true), "{got}");
    assert_eq!(got["bot"]["name"], json!("整理助手"));
    assert_eq!(got["bot"]["permission"], json!("readonly"));
    assert_eq!(got["bot"]["memory"], json!(true));

    // Unknown/forbidden fields are rejected; provider keys are not part of the
    // surface and cannot be smuggled in.
    let bad_key = dispatch(
        Some(&catalog),
        None,
        None,
        "bot.save",
        json!({ "name": "x", "runtimeId": "pi", "modelId": "model-1", "apiKey": "k" }),
        AppActionMode::Write,
    );
    assert_eq!(bad_key["ok"], json!(false));
    let bad_model = dispatch(
        Some(&catalog),
        None,
        None,
        "bot.save",
        json!({ "name": "x", "slug": "x", "runtimeId": "pi", "modelId": "missing-model" }),
        AppActionMode::Write,
    );
    assert_eq!(bad_model["ok"], json!(false));
    let bad_permission = dispatch(
        Some(&catalog),
        None,
        None,
        "bot.save",
        json!({ "name": "x", "slug": "x2", "runtimeId": "pi", "modelId": "model-1", "permission": "root" }),
        AppActionMode::Write,
    );
    assert_eq!(bad_permission["ok"], json!(false));

    let deleted = dispatch(
        Some(&catalog),
        None,
        None,
        "bot.delete",
        json!({ "id": id }),
        AppActionMode::Write,
    );
    assert_eq!(deleted["ok"], json!(true), "{deleted}");
    let missing = dispatch(
        Some(&catalog),
        None,
        None,
        "bot.get",
        json!({ "id": "organizer" }),
        AppActionMode::Read,
    );
    assert_eq!(missing["ok"], json!(false));

    // The built-in default agent cannot be removed.
    let default_delete = dispatch(
        Some(&catalog),
        None,
        None,
        "bot.delete",
        json!({ "id": "default" }),
        AppActionMode::Write,
    );
    assert_eq!(default_delete["ok"], json!(false));
}

#[test]
fn memory_and_library_actions_reuse_the_session_ledger_in_temp_state() {
    let temp = TempDir::new("session");
    let catalog_db = temp.join("catalog.db");
    seed_model(&catalog_db, "pi", "model-1");
    let state = SessionState::new(temp.join("session.db"), temp.join("state"), catalog_db);

    let saved = dispatch(
        None,
        Some(&state),
        None,
        "memory.save",
        json!({ "text": "回答先给结论", "kind": "preference", "pinned": true }),
        AppActionMode::Write,
    );
    assert_eq!(saved["ok"], json!(true), "{saved}");
    let memory_id = saved["memory"]["id"].as_str().expect("memory id").to_string();

    let overview = dispatch(None, Some(&state), None, "memory.overview", json!({}), AppActionMode::Read);
    assert_eq!(overview["ok"], json!(true), "{overview}");
    assert_eq!(overview["counts"]["user"], json!(1));

    let search = dispatch(
        None,
        Some(&state),
        None,
        "memory.search",
        json!({ "query": "结论", "limit": 5 }),
        AppActionMode::Read,
    );
    assert_eq!(search["ok"], json!(true));
    assert_eq!(search["user"].as_array().map(Vec::len), Some(1));

    let updated = dispatch(
        None,
        Some(&state),
        None,
        "memory.update",
        json!({ "id": memory_id, "text": "回答先给结论再解释", "pinned": false }),
        AppActionMode::Write,
    );
    assert_eq!(updated["ok"], json!(true), "{updated}");
    assert_eq!(updated["memory"]["text"], json!("回答先给结论再解释"));

    let switches = dispatch(
        None,
        Some(&state),
        None,
        "memory.switches",
        json!({ "inject": false, "recordSessions": false }),
        AppActionMode::Write,
    );
    assert_eq!(switches["ok"], json!(true));
    assert_eq!(switches["settings"]["inject"], json!(false));
    assert_eq!(switches["settings"]["recordSessions"], json!(false));

    let deleted = dispatch(
        None,
        Some(&state),
        None,
        "memory.delete",
        json!({ "id": memory_id }),
        AppActionMode::Write,
    );
    assert_eq!(deleted["ok"], json!(true));
    let after = dispatch(None, Some(&state), None, "memory.overview", json!({}), AppActionMode::Read);
    assert_eq!(after["counts"]["user"], json!(0));

    // Library import/export works inside the temporary data root.
    let source = temp.join("source.txt");
    std::fs::write(&source, "hello library").expect("write source");
    let source_text = source.to_string_lossy().to_string();
    let imported = dispatch(
        None,
        Some(&state),
        None,
        "library.import",
        json!({ "paths": [source_text] }),
        AppActionMode::Write,
    );
    assert_eq!(imported["ok"], json!(true), "{imported}");
    assert_eq!(imported["imported"].as_array().map(Vec::len), Some(1));
    let imported_path = imported["imported"][0]["path"]
        .as_str()
        .expect("imported path")
        .to_string();
    assert!(imported_path.contains("library"), "{imported_path}");

    let library = dispatch(None, Some(&state), None, "library.overview", json!({}), AppActionMode::Read);
    assert_eq!(library["ok"], json!(true), "{library}");
    assert!(library["stats"]["assets"].as_u64().unwrap_or(0) >= 1);
    assert!(
        library["assets"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["source"] == json!("library")))
    );

    let exported = dispatch(
        None,
        Some(&state),
        None,
        "library.export",
        json!({ "paths": [imported_path] }),
        AppActionMode::Write,
    );
    assert_eq!(exported["ok"], json!(true), "{exported}");
    assert!(exported["directory"].as_str().is_some_and(|path| path.contains("exports")));

    // Path traversal is rejected before touching the filesystem.
    let traversal = dispatch(
        None,
        Some(&state),
        None,
        "library.import",
        json!({ "paths": ["../outside.txt"] }),
        AppActionMode::Write,
    );
    assert_eq!(traversal["ok"], json!(false));
    assert!(traversal["error"].as_str().unwrap_or_default().contains(".."));
}

#[test]
fn schedule_actions_save_list_toggle_calendar_and_delete() {
    let temp = TempDir::new("schedule");
    let (catalog, _home) = temp_catalog(&temp);
    seed_model(&temp.join("catalog.db"), "pi", "model-1");
    let state = SessionState::new(
        temp.join("session.db"),
        temp.join("state"),
        temp.join("catalog.db"),
    );

    let saved = dispatch(
        Some(&catalog),
        Some(&state),
        None,
        "schedule.save",
        json!({
            "name": "每日站会纪要",
            "cron": "0 9 * * 1-5",
            "agentId": "default",
            "prompt": "汇总今天的会议记录",
            "timeZone": "Asia/Shanghai",
            "utcOffsetMinutes": 480
        }),
        AppActionMode::Write,
    );
    assert_eq!(saved["ok"], json!(true), "{saved}");
    let id = saved["schedule"]["id"].as_str().expect("schedule id").to_string();
    assert!(id.starts_with("sch-"), "{id}");

    let listed = dispatch(
        Some(&catalog),
        Some(&state),
        None,
        "schedule.list",
        json!({}),
        AppActionMode::Read,
    );
    assert_eq!(listed["ok"], json!(true));
    assert_eq!(listed["schedules"].as_array().map(Vec::len), Some(1));
    assert_eq!(listed["schedules"][0]["id"], json!(id));

    let overview = dispatch(
        Some(&catalog),
        Some(&state),
        None,
        "schedule.overview",
        json!({ "utcOffsetMinutes": 480 }),
        AppActionMode::Read,
    );
    assert_eq!(overview["ok"], json!(true), "{overview}");
    assert_eq!(overview["stats"]["total"], json!(1));

    let month = anvil_session::clock::today().chars().take(7).collect::<String>();
    let calendar = dispatch(
        Some(&catalog),
        Some(&state),
        None,
        "schedule.calendar",
        json!({ "month": month, "utcOffsetMinutes": 480 }),
        AppActionMode::Read,
    );
    assert_eq!(calendar["ok"], json!(true), "{calendar}");
    assert_eq!(calendar["month"], json!(month));

    let toggled = dispatch(
        Some(&catalog),
        Some(&state),
        None,
        "schedule.toggle",
        json!({ "id": id, "enabled": false }),
        AppActionMode::Write,
    );
    assert_eq!(toggled["ok"], json!(true), "{toggled}");
    assert_eq!(toggled["schedule"]["enabled"], json!(false));

    // Invalid cron is rejected by the schedule service.
    let bad_cron = dispatch(
        Some(&catalog),
        Some(&state),
        None,
        "schedule.save",
        json!({ "name": "bad", "cron": "not a cron", "agentId": "default", "prompt": "x" }),
        AppActionMode::Write,
    );
    assert_eq!(bad_cron["ok"], json!(false));

    let deleted = dispatch(
        Some(&catalog),
        Some(&state),
        None,
        "schedule.delete",
        json!({ "id": id }),
        AppActionMode::Write,
    );
    assert_eq!(deleted["ok"], json!(true));
    let after = dispatch(
        Some(&catalog),
        Some(&state),
        None,
        "schedule.list",
        json!({}),
        AppActionMode::Read,
    );
    assert_eq!(after["schedules"].as_array().map(Vec::len), Some(0));
}

#[test]
fn session_and_meeting_actions_report_honest_state_without_side_effects() {
    let temp = TempDir::new("session-meeting");
    let catalog_db = temp.join("catalog.db");
    seed_model(&catalog_db, "pi", "model-1");
    let state = SessionState::new(temp.join("session.db"), temp.join("state"), catalog_db);
    let meetings = MeetingService::new(temp.join("meetings"));

    let listed = dispatch(
        None,
        Some(&state),
        Some(&meetings),
        "session.list",
        json!({}),
        AppActionMode::Read,
    );
    assert_eq!(listed["ok"], json!(true), "{listed}");
    assert_eq!(listed["sessions"].as_array().map(Vec::len), Some(0));

    let search = dispatch(
        None,
        Some(&state),
        Some(&meetings),
        "session.search",
        json!({ "query": "nothing" }),
        AppActionMode::Read,
    );
    assert_eq!(search["ok"], json!(true));

    let missing = dispatch(
        None,
        Some(&state),
        Some(&meetings),
        "session.rename",
        json!({ "sessionId": "sess-missing", "title": "x" }),
        AppActionMode::Write,
    );
    assert_eq!(missing["ok"], json!(false));

    let meeting_list = dispatch(
        None,
        Some(&state),
        Some(&meetings),
        "meeting.list",
        json!({ "limit": 10 }),
        AppActionMode::Read,
    );
    assert_eq!(meeting_list["ok"], json!(true), "{meeting_list}");
    assert_eq!(meeting_list["items"].as_array().map(Vec::len), Some(0));

    let capabilities = dispatch(
        None,
        Some(&state),
        Some(&meetings),
        "meeting.capabilities",
        json!({}),
        AppActionMode::Read,
    );
    assert_eq!(capabilities["ok"], json!(true));
    assert!(capabilities["capabilities"]["platform"].is_string());

    let missing_meeting = dispatch(
        None,
        Some(&state),
        Some(&meetings),
        "meeting.detail",
        json!({ "meetingId": "mt-missing" }),
        AppActionMode::Read,
    );
    assert_eq!(missing_meeting["ok"], json!(false));

    let pause_none = dispatch(
        None,
        Some(&state),
        Some(&meetings),
        "meeting.pause",
        json!({ "recordingId": "rec-missing" }),
        AppActionMode::Write,
    );
    assert_eq!(pause_none["ok"], json!(false));
    assert!(
        pause_none["error"]
            .as_str()
            .unwrap_or_default()
            .to_lowercase()
            .contains("recording")
            || pause_none["error"].as_str().unwrap_or_default().contains("录音")
    );

    // Missing services produce honest unavailable errors, not panics.
    let no_catalog = dispatch(
        None,
        Some(&state),
        Some(&meetings),
        "mcp.list",
        json!({}),
        AppActionMode::Read,
    );
    assert_eq!(no_catalog["ok"], json!(false));
    let no_session = dispatch(None, None, None, "session.list", json!({}), AppActionMode::Read);
    assert_eq!(no_session["ok"], json!(false));
    let no_host = dispatch(
        None,
        None,
        None,
        "schedule.run_now",
        json!({ "id": "sch-1" }),
        AppActionMode::Write,
    );
    assert_eq!(no_host["ok"], json!(false));
}

#[test]
fn redaction_handles_secret_keys_and_secret_value_scrubbing() {
    let secrets = vec!["embedded-secret-value".to_string()];
    let redacted = redact_value_with_secrets(
        &json!({
            "apiKey": "plain-key",
            "token": "plain-token",
            "secret": "plain-secret",
            "safe": "embedded-secret-value",
            "emptySecret": "",
            "nested": { "password": "p" }
        }),
        &secrets,
        0,
    );
    assert_eq!(redacted["apiKey"], json!("[redacted]"));
    assert_eq!(redacted["token"], json!("[redacted]"));
    assert_eq!(redacted["secret"], json!("[redacted]"));
    assert_eq!(redacted["safe"], json!("[redacted]"));
    assert_eq!(redacted["emptySecret"], json!(""));
    assert_eq!(redacted["nested"]["password"], json!("[redacted]"));
}

#[test]
fn connector_presets_and_import_openapi_persist_and_classify_dynamic_tools() {
    let temp = TempDir::new("http-import");
    let (catalog, _home) = temp_catalog(&temp);
    let secret = "openapi-bearer-secret-77";

    let presets = dispatch(
        Some(&catalog),
        None,
        None,
        "connector.presets",
        json!({}),
        AppActionMode::Read,
    );
    assert_eq!(presets["ok"], json!(true), "{presets}");
    let notion = presets["presets"]
        .as_array()
        .expect("presets")
        .iter()
        .find(|preset| preset["id"] == json!("notion-http"))
        .expect("notion-http preset");
    assert_eq!(notion["kind"], json!("HTTP"));
    let preset_config = notion["config"].as_object().expect("preset config");
    assert_eq!(preset_config["baseUrl"], json!("https://api.notion.com"));
    assert_eq!(preset_config["authType"], json!("bearer"));
    let preset_tools = anvil_catalog::http_connector::parse_tools(
        preset_config["tools"].as_str().expect("preset tools"),
    )
    .expect("preset tools parse");
    assert_eq!(preset_tools.len(), 3);

    // Saving the preset template (with a caller token and local baseUrl) goes
    // through the same connector.save path as every other connector.
    let mut saved_preset_config = preset_config.clone();
    saved_preset_config.insert("baseUrl".into(), json!("http://127.0.0.1:9"));
    saved_preset_config.insert("token".into(), json!(secret));
    let saved_preset = dispatch(
        Some(&catalog),
        None,
        None,
        "connector.save",
        json!({ "kind": "HTTP", "name": "Notion copy", "config": saved_preset_config }),
        AppActionMode::Write,
    );
    assert_eq!(saved_preset["ok"], json!(true), "{saved_preset}");
    assert_eq!(saved_preset["connector"]["tools"].as_array().map(Vec::len), Some(3));
    assert_no_secret(&saved_preset, secret, "preset connector.save");

    let spec = json!({
        "openapi": "3.0.0",
        "servers": [{ "url": "https://api.example.test" }],
        "components": {
            "securitySchemes": { "bearer": { "type": "http", "scheme": "bearer" } }
        },
        "paths": {
            "/reports": {
                "get": {
                    "operationId": "create_report",
                    "summary": "列出报表",
                    "parameters": [
                        { "name": "limit", "in": "query", "required": true, "schema": { "type": "integer" } }
                    ]
                }
            },
            "/sync": {
                "post": {
                    "operationId": "sync",
                    "requestBody": {
                        "content": {
                            "application/json": {
                                "schema": {
                                    "type": "object",
                                    "properties": { "since": { "type": "string" } }
                                }
                            }
                        }
                    }
                }
            }
        }
    });
    let document = serde_json::to_string(&spec).expect("spec json");

    // Import is a write action: app.read rejects it before dispatch.
    let read_only_import = dispatch(
        Some(&catalog),
        None,
        None,
        "connector.import_openapi",
        json!({ "name": "blocked", "document": document }),
        AppActionMode::Read,
    );
    assert_eq!(read_only_import["ok"], json!(false));
    assert_eq!(read_only_import["code"], json!("write_action_requires_approval"));

    let imported = dispatch(
        Some(&catalog),
        None,
        None,
        "connector.import_openapi",
        json!({
            "name": "Reports API",
            "document": document,
            "baseUrl": "http://127.0.0.1:9",
            "token": secret
        }),
        AppActionMode::Write,
    );
    assert_eq!(imported["ok"], json!(true), "{imported}");
    let id = imported["id"].as_str().expect("imported id");
    assert_eq!(imported["kind"], json!("HTTP"));
    assert_eq!(imported["toolCount"], json!(2));
    assert_eq!(imported["tools"][0]["name"], json!("create_report"));
    assert_eq!(imported["tools"][0]["write"], json!(false));
    assert_eq!(imported["tools"][1]["name"], json!("sync"));
    assert_eq!(imported["tools"][1]["write"], json!(true));
    assert_eq!(imported["connector"]["secretsSet"], json!(["token"]));
    assert_eq!(imported["connector"]["config"]["token"], json!(""));
    assert_no_secret(&imported, secret, "connector.import_openapi result");

    // The row is persisted and listed redacted.
    let listed = dispatch(
        Some(&catalog),
        None,
        None,
        "connector.list",
        json!({}),
        AppActionMode::Read,
    );
    assert!(listed["connectors"].as_array().expect("connectors").iter().any(|row| row["id"] == json!(id)));
    assert_no_secret(&listed, secret, "connector.list after import");

    // Dynamic risk classification follows the declared readOnly flag, not the
    // tool name: the heuristic would call `create_report` a write and `sync` a read.
    let call_read = json!({ "connector": id, "tool": "create_report" });
    let call_write = json!({ "connector": id, "tool": "sync" });
    assert_eq!(
        resolve_risk_for(Some(&catalog), "connector.call", &call_read),
        Some(RiskClass::Read)
    );
    assert_eq!(
        resolve_risk_for(Some(&catalog), "connector.call", &call_write),
        Some(RiskClass::SensitiveWrite)
    );
    assert_eq!(resolve_risk("connector.call", &call_read), Some(RiskClass::SensitiveWrite));
    assert_eq!(resolve_risk("connector.call", &call_write), Some(RiskClass::Read));

    // A write tool cannot go through app.read; the read-only tool passes the
    // mode gate and fails later on its missing required parameter (no network).
    let denied_write = dispatch(
        Some(&catalog),
        None,
        None,
        "connector.call",
        json!({ "connector": id, "tool": "sync", "params": { "since": "x" } }),
        AppActionMode::Read,
    );
    assert_eq!(denied_write["ok"], json!(false));
    assert_eq!(denied_write["code"], json!("write_action_requires_approval"));
    let missing_param = dispatch(
        Some(&catalog),
        None,
        None,
        "connector.call",
        json!({ "connector": id, "tool": "create_report", "params": {} }),
        AppActionMode::Read,
    );
    assert_eq!(missing_param["ok"], json!(false));
    assert!(
        missing_param["error"]
            .as_str()
            .unwrap_or_default()
            .contains("缺少参数：limit"),
        "{missing_param}"
    );
    assert_no_secret(&missing_param, secret, "connector.call failure");

    // Custom-header auth secrets are accepted only as write-only fields and
    // scrubbed from every returned view.
    let header_secret = "hdr-secret-value-42";
    let header_import = dispatch(
        Some(&catalog),
        None,
        None,
        "connector.import_openapi",
        json!({
            "name": "Header API",
            "document": document,
            "baseUrl": "http://127.0.0.1:9",
            "authType": "header",
            "headerName": "X-API-Key",
            "headerValue": header_secret
        }),
        AppActionMode::Write,
    );
    assert_eq!(header_import["ok"], json!(true), "{header_import}");
    assert_eq!(header_import["connector"]["secretsSet"], json!(["headerValue"]));
    assert_eq!(header_import["connector"]["config"]["headerValue"], json!(""));
    assert_no_secret(&header_import, header_secret, "header import");

    // OpenAPI import rejects malformed documents and oversized payloads.
    for bad in [
        json!({ "name": "bad", "document": "not json" }),
        json!({ "name": "bad", "document": { "openapi": "3.0.0", "paths": {} } }),
        json!({ "name": "bad", "document": { "openapi": "2.0", "paths": {} } }),
        json!({ "name": "bad", "document": "x".repeat(512 * 1024 + 10) }),
    ] {
        let rejected = dispatch(
            Some(&catalog),
            None,
            None,
            "connector.import_openapi",
            bad,
            AppActionMode::Write,
        );
        assert_eq!(rejected["ok"], json!(false), "{rejected}");
    }

    // connector.save accepts a full 16 KiB-bounded tools declaration for HTTP.
    let many_tools: Vec<Value> = (0..20)
        .map(|index| {
            json!({
                "name": format!("tool_{index}"),
                "description": "说明".repeat(90),
                "method": "GET",
                "path": format!("/items/{index}"),
                "readOnly": true
            })
        })
        .collect();
    let large_tools = serde_json::to_string(&many_tools).expect("tools json");
    assert!(large_tools.len() > 4_096 && large_tools.len() < 16 * 1024);
    let mut large_config = Map::new();
    large_config.insert("baseUrl".into(), json!("http://127.0.0.1:9"));
    large_config.insert("authType".into(), json!("none"));
    large_config.insert("tools".into(), json!(large_tools));
    let saved_large = dispatch(
        Some(&catalog),
        None,
        None,
        "connector.save",
        json!({ "kind": "HTTP", "name": "Large tools", "config": large_config }),
        AppActionMode::Write,
    );
    assert_eq!(saved_large["ok"], json!(true), "{saved_large}");
    assert_eq!(saved_large["connector"]["tools"].as_array().map(Vec::len), Some(20));
}
