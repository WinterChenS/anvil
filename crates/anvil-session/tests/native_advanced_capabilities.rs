//! PI-SUBAGENT-07: explicit opt-in advanced orchestration capabilities.
//! Default policy keeps every switch disabled; tests opt in through the
//! host-owned `pi-subagents/capabilities.json` file only.

use anvil_session::native_capabilities::{
    advanced_capabilities, effective_fanout_bounds, write_advanced_capabilities,
    AdvancedCapabilitiesConfig, ADVANCED_CAPABILITIES_FILE,
};
use anvil_session::native_subagents::{
    build_config, prepare_native_state, write_mode, SubagentRuntimeMode,
};
use serde_json::json;
use std::path::{Path, PathBuf};

fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join(".tmp")
        .join("test")
        .join("pi-subagent-07-unit")
        .join(format!("{tag}-{}-{nanos}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("scratch");
    root
}

#[test]
fn advanced_capabilities_default_off_and_fail_closed_on_invalid_values() {
    let root = scratch("defaults");
    let data = root.join("data");
    std::fs::create_dir_all(&data).expect("data");
    let defaults = advanced_capabilities(&data).expect("absent file defaults off");
    assert_eq!(defaults, AdvancedCapabilitiesConfig::default());
    assert!(!defaults.streaming_progress);
    assert!(!defaults.steer);
    assert!(!defaults.targeted_stop);
    assert!(!defaults.explicit_resume);
    assert!(!defaults.bounded_fanout);
    assert!(!defaults.workflow_scripts);

    write_mode(&data, SubagentRuntimeMode::Native).expect("native");
    let state = prepare_native_state(&data).expect("policy");
    let advanced = &state.policy["advancedCapabilities"];
    assert_eq!(advanced["schema"], json!(1));
    assert_eq!(advanced["defaultsDisabled"], json!(true));
    assert_eq!(advanced["workflowScriptsSupported"], json!(false));
    assert_eq!(
        advanced["switches"],
        json!([
            "streamingProgress",
            "steer",
            "targetedStop",
            "explicitResume",
            "boundedFanout",
            "workflowScripts"
        ])
    );
    let banned = advanced["banned"].as_array().expect("banned list");
    for name in [
        "forkFullContextCrossModel",
        "worktreeCreateCleanup",
        "externalCliRemotesOrcaHerdr",
        "scheduleMissions",
        "sessionSharing",
        "watchdog",
        "commandGateAutomation",
        "contactSupervisorUiApprovalBridge",
    ] {
        assert!(banned.iter().any(|value| value.as_str() == Some(name)), "banned {name}");
    }

    // Unknown keys, wrong types, wrong schema and unsupported workflow switch fail closed.
    for (name, body) in [
        ("unknown", json!({"schema":1,"steer":true,"surprise":true})),
        ("type", json!({"schema":1,"steer":"yes"})),
        ("schema", json!({"schema":2,"steer":true})),
        ("workflow", json!({"schema":1,"workflowScripts":true})),
        ("banned", json!({"schema":1,"forkContext":true})),
    ] {
        std::fs::write(data.join("pi-subagents").join(ADVANCED_CAPABILITIES_FILE), body.to_string())
            .expect("write invalid");
        let error = advanced_capabilities(&data).expect_err(name);
        assert!(!error.is_empty(), "{name}");
    }
    std::fs::remove_file(data.join("pi-subagents").join(ADVANCED_CAPABILITIES_FILE)).expect("rm");

    let mut enabled = AdvancedCapabilitiesConfig::default();
    enabled.steer = true;
    write_advanced_capabilities(&data, &enabled).expect("write enabled");
    let loaded = advanced_capabilities(&data).expect("load enabled");
    assert!(loaded.steer);
    assert!(!loaded.bounded_fanout);
    let _ = std::fs::remove_dir_all(&root);
}


#[test]
fn capability_limits_are_strictly_bounded_and_never_exceed_host_ceilings() {
    let root = scratch("limits");
    let data = root.join("data");
    std::fs::create_dir_all(&data).expect("data");
    write_mode(&data, SubagentRuntimeMode::Native).expect("native");
    prepare_native_state(&data).expect("policy");
    let mut config = AdvancedCapabilitiesConfig::default();
    config.limits.fanout_max_spawns_per_run = 17;
    write_advanced_capabilities(&data, &config).expect_err("over host ceiling");
    config = AdvancedCapabilitiesConfig::default();
    config.limits.streaming_max_children = 0;
    write_advanced_capabilities(&data, &config).expect_err("zero children");
    config = AdvancedCapabilitiesConfig::default();
    config.limits.steer_receipt_timeout_ms = 10_001;
    write_advanced_capabilities(&data, &config).expect_err("over steer timeout");
    config = AdvancedCapabilitiesConfig::default();
    config.limits.control_grace_ms = 50;
    write_advanced_capabilities(&data, &config).expect_err("under grace");
    config = AdvancedCapabilitiesConfig::default();
    config.limits.resume_bridge_timeout_ms = 999;
    write_advanced_capabilities(&data, &config).expect_err("under resume timeout");

    // Effective fanout bounds take the strictest of host ceilings, capability
    // limits and the validated pi-subagents config.
    let pi_config = build_config(&data).expect("config");
    let defaults = effective_fanout_bounds(&AdvancedCapabilitiesConfig::default(), &pi_config)
        .expect("default bounds");
    assert_eq!(defaults.max_depth, 1);
    assert_eq!(defaults.max_spawns_per_run, 16);
    assert_eq!(defaults.max_spawns_per_session, 32);
    assert_eq!(defaults.max_concurrency, 4);
    assert_eq!(defaults.max_active_async_runs, 2);
    let mut tight = AdvancedCapabilitiesConfig::default();
    tight.limits.fanout_max_spawns_per_run = 3;
    tight.limits.fanout_max_spawns_per_session = 5;
    tight.limits.fanout_max_concurrency = 2;
    tight.limits.fanout_max_depth = 0;
    let bounds = effective_fanout_bounds(&tight, &pi_config).expect("tight bounds");
    assert_eq!(bounds.max_spawns_per_run, 3);
    assert_eq!(bounds.max_spawns_per_session, 5);
    assert_eq!(bounds.max_concurrency, 2);
    assert_eq!(bounds.max_depth, 0);
    let _ = std::fs::remove_dir_all(&root);
}
