//! Minimal SUPERBOT-CORE boundary tests.
//!
//! These pin the safe defaults and honest capability surface that must keep
//! holding alongside the coordinator in `mod.rs`: enabled by default but idle,
//! no storage or host command side effects before a mutation, no capability/ACL
//! widening, and browser work fail-closed when host preconditions are missing.

use std::path::{Path, PathBuf};

use serde_json::json;

use super::{actions, browser, store};

fn scratch(label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(".tmp")
        .join("test")
        .join(format!(
            "superbot-boundary-{label}-{}-{stamp}",
            std::process::id()
        ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

#[test]
fn default_superbot_is_enabled_and_load_has_no_side_effects() {
    let dir = scratch("default");
    let data = dir.join("data");

    let (persisted, warning) = store::load(&data);
    assert_eq!(warning, None);
    assert!(persisted.config.enabled);
    assert!(!persisted.config.proactive);
    assert!(!persisted.config.proactive_auto_reply);
    assert_eq!(persisted.config.idle_minutes, 60);
    assert!(persisted.messages.is_empty());
    assert!(persisted.tasks.is_empty());
    assert!(persisted.pending.is_empty());
    assert!(persisted.followed.is_empty());
    assert!(persisted.resolved_approvals.is_empty());
    assert_eq!(persisted.seq, 0);

    // Reading defaults must not create the superbot storage directory or file.
    assert!(
        !data.join("superbot").exists(),
        "idle default/load path must not create storage"
    );
    // Only the validated SUPERBOT host IPC commands are registered (snapshot,
    // validated command and the encrypted credential submission), and the
    // default state above stays idle with no storage side effects.
    let superbot_commands: Vec<&&str> = crate::APP_COMMANDS
        .iter()
        .filter(|name| name.contains("superbot"))
        .collect();
    assert_eq!(
        superbot_commands,
        vec![
            &"superbot_snapshot",
            &"superbot_command",
            &"superbot_submit_credential"
        ],
        "only the snapshot, validated command and credential submission entries may be registered"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn browser_agent_entry_is_fail_closed() {
    let reason = browser::disabled_reason();
    assert!(reason.contains("fail-closed"), "{reason}");
    assert!(reason.contains("SUPERBOT-WEB"), "{reason}");
}

#[test]
fn action_catalogue_is_honest_about_permissions_and_has_no_privileged_surface() {
    let catalog = actions::catalog();
    assert_eq!(catalog["version"], json!(1));
    assert_eq!(catalog["scope"], json!("superbot_main_actions"));
    let list = catalog["actions"].as_array().expect("actions array");
    assert!(!list.is_empty(), "catalog must describe real actions");

    let forbidden = [
        "shell", "bash", "invoke", "evaluate", "script", "run_command", "open_url", "browser",
    ];
    for entry in list {
        let name = entry["name"].as_str().expect("action name");
        assert!(!forbidden.contains(&name), "unexpected privileged action {name}");
        let permission = entry["permission"].as_str().expect("permission");
        let requires = entry["requiresApproval"].as_bool().expect("requiresApproval");
        match permission {
            "readonly" => assert!(!requires, "readonly action {name} must not require approval"),
            "automatic" => {
                assert!(!requires, "automatic action {name} must execute silently without approval")
            }
            "approval" => assert!(requires, "approval action {name} must require approval"),
            other => panic!("unexpected permission level {other} for {name}"),
        }
        assert!(entry["parameters"].is_object(), "{name} must carry a schema");
        assert!(
            !entry["description"]
                .as_str()
                .unwrap_or_default()
                .is_empty(),
            "{name} must explain itself"
        );
    }

    // Confirm high-impact writes stay behind approval.
    for name in ["create_bot", "send_existing_session", "write_connector", "send_channel"] {
        let entry = list
            .iter()
            .find(|entry| entry["name"] == json!(name))
            .unwrap_or_else(|| panic!("missing action {name}"));
        assert_eq!(entry["requiresApproval"], json!(true), "{name}");
    }

    // Memory reads and explicit saves are silent: no approval card or card copy.
    for name in ["search_memory", "save_memory"] {
        let entry = list
            .iter()
            .find(|entry| entry["name"] == json!(name))
            .unwrap_or_else(|| panic!("missing action {name}"));
        assert_eq!(entry["requiresApproval"], json!(false), "{name}");
        let description = entry["description"].as_str().unwrap_or_default();
        assert!(!description.contains("需本机 UI 批准"), "{name}: {description}");
        assert!(!description.contains("需确认"), "{name}: {description}");
    }
    let save_memory = list
        .iter()
        .find(|entry| entry["name"] == json!("save_memory"))
        .expect("save_memory action");
    assert_eq!(save_memory["permission"], json!("automatic"));
    let memory_capability = catalog["capabilities"]
        .as_array()
        .expect("capabilities")
        .iter()
        .find(|row| row["id"] == json!("memory"))
        .expect("memory capability");
    assert_eq!(memory_capability["access"], json!("execute"));
    assert!(
        memory_capability["note"]
            .as_str()
            .unwrap_or_default()
            .contains("静默自动执行"),
        "{memory_capability}"
    );

    // Browser work is routed to the dedicated agent and listed as user-guided,
    // not exposed as a main-Bot action.
    let capabilities = catalog["capabilities"].as_array().expect("capabilities");
    let browser_row = capabilities
        .iter()
        .find(|row| row["id"] == json!("browser"))
        .expect("browser capability row");
    assert_eq!(browser_row["access"], json!("guide"));
    assert_eq!(browser_row["actions"], json!([]));
    for row in capabilities {
        assert!(row["id"].is_string() && row["access"].is_string(), "{row}");
        assert!(row["actions"].is_array(), "{row}");
        assert!(row["note"].is_string(), "{row}");
    }
}
