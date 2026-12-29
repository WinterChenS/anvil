//! PI-SUBAGENT-08 host-action boundary tests for `dispatch_subagent`.
//!
//! These tests exercise schema/catalogue honesty, explicit mode/model/thinking
//! validation before spawn, fresh-brief/approval binding, gate-closed refusal
//! and the exact dispatch-policy source. They never launch a process: a fake
//! bundled tree plus native temp policy satisfy the preflight path while the
//! real runtime suite covers actual bundled Pi sync/async dispatch.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anvil_catalog::Store as CatalogStore;
use anvil_catalog::model::ModelRecord;
use anvil_catalog::runtime::bundled::BundledPi;
use anvil_session::native_subagents::{SubagentRuntimeMode, write_mode};
use serde_json::{Value, json};

use super::host::{self, External};
use super::pending::ACTION_TTL_MS;
use super::{pending, schema};
use crate::session::SessionState;
use crate::superbot::subagent;

struct NoExternal;

impl External for NoExternal {
    fn call_connector(&self, _connector_id: &str, _tool: &str, _params: &Value) -> Value {
        json!({ "ok": false, "error": "test external must not be called" })
    }

    fn push_channel(&self, _channel_id: &str, _peer_key: &str, _text: &str) -> Result<usize, String> {
        Err("test external must not be called".to_string())
    }
}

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
            "pi-subagent-08-unit-{label}-{}-{stamp}",
            std::process::id()
        ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn fake_bundle(dir: &Path) -> Arc<BundledPi> {
    let root = dir.join("bundle");
    let package = root.join("pi/node_modules/@earendil-works/pi-coding-agent");
    let subagents = root.join("pi/node_modules/pi-subagents");
    std::fs::create_dir_all(subagents.join("bundle")).expect("subagents bundle dir");
    std::fs::create_dir_all(&package).expect("package dir");
    let node = root.join("node");
    let cli = root.join("cli.js");
    let entry = subagents.join("bundle/index.js");
    let ceiling = subagents.join("bundle/capability-ceiling.js");
    let license = subagents.join("LICENSE");
    for file in [&node, &cli, &entry, &ceiling, &license] {
        std::fs::write(file, b"// test fixture\n").expect("write fixture file");
    }
    Arc::new(BundledPi {
        root: root.clone(),
        node,
        cli,
        pi_ai: root.join("pi-ai.mjs"),
        subagent_source: root.join("subagent"),
        package_dir: package,
        subagents: subagents.clone(),
        subagents_entry: entry,
        subagents_license_file: license,
        pi_license: "MIT".to_string(),
        subagents_version: "0.91.0".to_string(),
        subagents_license: "MIT".to_string(),
        agent_dir: dir.join("pi-agent"),
        skill_root: dir.join("pi-agent").join("skill"),
        node_version: "24.16.0".to_string(),
        pi_version: "1.11.0".to_string(),
        target: "test".to_string(),
    })
}

fn seed_catalog(catalog: &Path, models: &[(&str, &[&str])]) {
    let mut store = CatalogStore::open(catalog).expect("open catalog");
    let stamp = "2026-01-01T00:00:00Z";
    let rows: Vec<ModelRecord> = models
        .iter()
        .map(|(model_id, levels)| ModelRecord {
            runtime_id: "pi".to_string(),
            model_id: (*model_id).to_string(),
            display_name: format!("Model {model_id}"),
            origin: "discovered".to_string(),
            protocol: Some("openai".to_string()),
            endpoint: Some("http://127.0.0.1:1/v1".to_string()),
            verified: true,
            verified_at: Some(stamp.to_string()),
            is_default: false,
            enabled: true,
            updated_at: stamp.to_string(),
            has_credential: false,
            context_window: Some(128_000),
            max_tokens: Some(4096),
            thinking_levels: levels.iter().map(|level| (*level).to_string()).collect(),
        })
        .collect();
    store.replace_models("pi", &rows, stamp).expect("replace models");
}

const DEFAULT_MODELS: &[(&str, &[&str])] = &[
    ("fixture/deterministic-1", &[]),
    ("fixture/family/model-a", &["off", "low", "high"]),
    ("fixture/family/model-b", &["off", "low", "high"]),
    ("alpha/shared/model", &["low"]),
    ("beta/shared/model", &["low"]),
];

/// Isolated state with the explicit native switch and fake bundle so the
/// gate-open test seam reaches `lifecycle_gate` without spawning anything.
fn gate_open_state(dir: &Path) -> (SessionState, PathBuf) {
    let data = dir.join("data");
    std::fs::create_dir_all(&data).expect("data dir");
    let catalog = dir.join("catalog.sqlite");
    seed_catalog(&catalog, DEFAULT_MODELS);
    let state = SessionState::new(data.join("sessions.sqlite"), data.join("state"), catalog);
    state.set_pi(&Ok(fake_bundle(dir)));
    write_mode(&data, SubagentRuntimeMode::Native).expect("native switch");
    (state, data)
}

fn valid_args() -> Value {
    json!({
        "mode": "sync",
        "agent": "reviewer",
        "brief": "  Review the bounded fixture diff and report findings.  ",
        "model": "fixture/family/model-a",
        "thinking": "low",
        "label": "fixture-unit",
        "timeoutMs": 5000
    })
}

fn prepare_gate_open(state: &SessionState, args: &Value, now: i64) -> Result<Value, String> {
    host::prepare_with_gate(
        state,
        "dispatch_subagent",
        args,
        now,
        ACTION_TTL_MS,
        true,
    )
}

fn assert_binding_dir_absent(data: &Path) {
    assert!(
        !data.join("pi-subagents").join("lifecycle").exists(),
        "no native binding may be created before spawn/approval"
    );
}

#[test]
fn dispatch_schema_and_catalogue_are_explicit_and_honest() {
    let def = schema::action("dispatch_subagent").expect("dispatch_subagent action");
    assert_eq!(def.permission, "approval");
    assert!(def.requires_approval);
    for key in ["mode", "agent", "brief", "model", "thinking", "label", "timeoutMs"] {
        assert!(def.allowed_keys.contains(&key), "missing allowed key {key}");
    }
    for forbidden in [
        "cwd",
        "path",
        "command",
        "shell",
        "url",
        "script",
        "approved",
        "token",
        "worktree",
        "context",
        "extensionBindings",
        "options",
        "async",
    ] {
        assert!(
            !def.allowed_keys.contains(&forbidden),
            "dispatch_subagent must not accept {forbidden}"
        );
    }

    let catalog = schema::catalog_value();
    let entry = catalog["actions"]
        .as_array()
        .expect("actions")
        .iter()
        .find(|entry| entry["name"] == json!("dispatch_subagent"))
        .expect("catalog entry");
    assert_eq!(entry["requiresApproval"], json!(true));
    assert_eq!(entry["permission"], json!("approval"));
    let props = entry["parameters"]["properties"].as_object().expect("properties");
    assert_eq!(
        props["mode"]["enum"],
        json!(["sync", "async"]),
        "mode must be explicit sync/async with no default"
    );
    assert_eq!(props["agent"]["enum"], json!(["scout", "reviewer"]));
    assert!(entry["parameters"]["required"]
        .as_array()
        .unwrap()
        .contains(&json!("mode")));
    assert!(entry["parameters"]["required"]
        .as_array()
        .unwrap()
        .contains(&json!("brief")));
    assert!(entry["parameters"]["required"]
        .as_array()
        .unwrap()
        .contains(&json!("model")));
    assert!(entry["parameters"]["required"]
        .as_array()
        .unwrap()
        .contains(&json!("thinking")));

    let row = catalog["capabilities"]
        .as_array()
        .expect("capabilities")
        .iter()
        .find(|row| row["id"] == json!("subagents"))
        .expect("subagents capability row");
    assert_eq!(row["access"], json!("confirm"));
    assert_eq!(row["actions"], json!(["dispatch_subagent"]));
    assert!(
        row["note"].as_str().unwrap_or_default().contains("原生")
            || row["note"].as_str().unwrap_or_default().contains("native"),
        "subagents capability note must be honest about the native gate: {row}"
    );

    let browser = catalog["capabilities"]
        .as_array()
        .expect("capabilities")
        .iter()
        .find(|row| row["id"] == json!("browser"))
        .expect("browser row");
    assert_eq!(browser["access"], json!("guide"));
    assert_eq!(browser["actions"], json!([]));
}

#[test]
fn dispatch_prepare_binds_exact_mode_agent_model_thinking_and_fresh_brief() {
    let dir = scratch("prepare-binding");
    let (state, _data) = gate_open_state(&dir);
    let now = pending::now_ms();
    let args = valid_args();
    let prepared = prepare_gate_open(&state, &args, now).expect("gate-open prepare");
    assert_eq!(prepared["name"], json!("dispatch_subagent"));
    assert_eq!(prepared["requiresApproval"], json!(true));
    assert_eq!(prepared["permission"], json!("approval"));
    assert_eq!(prepared["expiresAt"], json!(now + ACTION_TTL_MS));
    let token = prepared["token"].as_str().expect("host token");
    assert!(token.starts_with("sbp-"), "{token}");
    let args = prepared["args"].as_object().expect("public args");
    assert_eq!(args["mode"], json!("sync"));
    assert_eq!(args["agent"], json!("reviewer"));
    assert_eq!(args["model"], json!("fixture/family/model-a"));
    assert_eq!(args["thinking"], json!("low"));
    assert_eq!(args["label"], json!("fixture-unit"));
    assert_eq!(args["timeoutMs"], json!(5000));
    // The exact brief is preserved with its whitespace; nothing implicit is added.
    assert_eq!(
        args["brief"],
        json!("  Review the bounded fixture diff and report findings.  ")
    );
    let pre = prepared["preconditions"].as_object().expect("preconditions");
    assert_eq!(pre["action"], json!("dispatch_subagent"));
    assert_eq!(pre["ownerSession"], json!(subagent::OWNER_SESSION));
    assert_eq!(pre["mode"], json!("sync"));
    assert_eq!(pre["agent"], json!("reviewer"));
    assert_eq!(pre["model"], json!("fixture/family/model-a"));
    assert_eq!(pre["modelProvider"], json!("fixture"));
    assert_eq!(pre["modelId"], json!("family/model-a"));
    assert_eq!(pre["thinking"], json!("low"));
    assert_eq!(pre["label"], json!("fixture-unit"));
    assert_eq!(pre["timeoutMs"], json!(5000));
    assert_eq!(pre["freshContext"], json!(true));
    assert_eq!(
        pre["briefDigest"],
        json!(subagent::sha256_hex(
            "  Review the bounded fixture diff and report findings.  ".as_bytes()
        ))
    );
    let preview = prepared["preview"].as_str().expect("preview");
    assert!(preview.contains("子代理"), "{preview}");
    assert!(preview.contains("fixture/family/model-a"), "{preview}");
    assert!(preview.contains("sync"), "{preview}");
    assert!(preview.contains("low"), "{preview}");
    assert!(
        preview.contains("fresh") || preview.contains("全新"),
        "preview must state fresh context: {preview}"
    );

    // Defaults that remain safe are explicit in the result; mode/model/thinking
    // never silently default. Omitting agent selects the readonly scout role.
    let prepared = prepare_gate_open(
        &state,
        &json!({
            "mode": "async",
            "brief": "Only inspect the fixture.",
            "model": "fixture/family/model-b",
            "thinking": "high"
        }),
        now,
    )
    .expect("agent default");
    assert_eq!(prepared["args"]["agent"], json!("scout"));
    assert_eq!(prepared["args"]["timeoutMs"], json!(subagent::DEFAULT_TIMEOUT_MS));
    assert_eq!(prepared["preconditions"]["mode"], json!("async"));
    assert_eq!(prepared["preconditions"]["thinking"], json!("high"));

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dispatch_prepare_rejects_invalid_or_unverifiable_requests_before_spawn() {
    let dir = scratch("prepare-validation");
    let (state, _data) = gate_open_state(&dir);
    let now = pending::now_ms();
    let mut cases: Vec<(String, Value)> = Vec::new();
    fn push_case(cases: &mut Vec<(String, Value)>, label: &str, key: &str, value: Value) {
        let mut args = valid_args();
        args[key] = value;
        cases.push((label.to_string(), args));
    }
    // Explicit mode required; no silent sync/async switch.
    let mut args = valid_args();
    args.as_object_mut().unwrap().remove("mode");
    cases.push(("missing mode".to_string(), args));
    push_case(&mut cases, "invalid mode", "mode", json!("background"));
    // Explicit model/thinking required; no silent inherit/default/fallback.
    for key in ["model", "thinking", "brief"] {
        let mut args = valid_args();
        args.as_object_mut().unwrap().remove(key);
        cases.push((match key {
            "model" => "missing model",
            "thinking" => "missing thinking",
            _ => "missing brief",
        }.to_string(), args));
    }
    push_case(&mut cases, "inherit model", "model", json!("inherit"));
    push_case(&mut cases, "bare model id", "model", json!("deterministic-1"));
    push_case(&mut cases, "unavailable model", "model", json!("fixture/missing/model"));
    push_case(&mut cases, "ambiguous model", "model", json!("shared/model"));
    push_case(&mut cases, "model with thinking suffix", "model", json!("fixture/family/model-a:low"));
    push_case(&mut cases, "invalid thinking", "thinking", json!("turbo"));
    push_case(&mut cases, "unsupported thinking", "thinking", json!("medium"));
    push_case(&mut cases, "empty brief", "brief", json!("   "));
    push_case(&mut cases, "oversize brief", "brief", json!("x".repeat(subagent::MAX_BRIEF_CHARS + 1)));
    push_case(&mut cases, "worker role", "agent", json!("worker"));
    push_case(&mut cases, "unknown role", "agent", json!("oracle"));
    push_case(&mut cases, "control label", "label", json!("bad\nlabel"));
    push_case(&mut cases, "oversize label", "label", json!("l".repeat(subagent::MAX_LABEL_CHARS + 1)));
    push_case(&mut cases, "zero timeout", "timeoutMs", json!(0));
    push_case(&mut cases, "undersize timeout", "timeoutMs", json!(999));
    push_case(&mut cases, "oversize timeout", "timeoutMs", json!(subagent::MAX_TIMEOUT_MS + 1));
    push_case(&mut cases, "non-integer timeout", "timeoutMs", json!("5000"));
    for forbidden in [
        "approved",
        "token",
        "cwd",
        "path",
        "command",
        "url",
        "script",
        "worktree",
        "context",
        "extensionBindings",
        "options",
    ] {
        push_case(&mut cases, &format!("forbidden {forbidden}"), forbidden, json!("x"));
    }
    for (label, args) in cases {
        let error = prepare_gate_open(&state, &args, now)
            .expect_err(&format!("case {label} must fail closed: {args}"));
        assert!(!error.is_empty(), "case {label}");
    }
    assert!(
        !_data.join("pi-subagents").join("lifecycle").exists(),
        "validation failures must not create lifecycle state"
    );
    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dispatch_prepare_fails_closed_when_switch_policy_or_bundle_is_unavailable() {
    let dir = scratch("gate-closed");
    let (state, data) = gate_open_state(&dir);
    let now = pending::now_ms();

    // An explicit persisted legacy switch is respected and refuses the native
    // generic dispatcher before a token, approval card or process exists.
    write_mode(&data, SubagentRuntimeMode::Legacy).expect("legacy switch");
    let error = host::prepare_with(&state, "dispatch_subagent", &valid_args(), now, ACTION_TTL_MS)
        .expect_err("legacy switch must fail closed");
    assert!(
        error.contains("native") && error.contains("legacy"),
        "legacy refusal must carry the honest host reason: {error}"
    );
    assert!(!error.contains("sbp-"), "no host token may be minted: {error}");
    assert_binding_dir_absent(&data);

    // A corrupt switch fails closed to legacy (never enables native).
    std::fs::write(
        anvil_session::native_subagents::switch_path(&data),
        "{not json",
    )
    .expect("corrupt switch");
    let error = host::prepare_with(&state, "dispatch_subagent", &valid_args(), now, ACTION_TTL_MS)
        .expect_err("corrupt switch must fail closed");
    assert!(error.contains("legacy"), "corrupt switch refusal: {error}");
    assert_binding_dir_absent(&data);

    // A tampered native policy fails closed instead of being overwritten.
    write_mode(&data, SubagentRuntimeMode::Native).expect("native switch");
    anvil_session::native_subagents::prepare_native_state(&data).expect("native state");
    std::fs::write(
        data.join("pi-subagents/config.json"),
        b"{\"autoResume\":true}\n",
    )
    .expect("tamper config");
    let error = host::prepare_with(&state, "dispatch_subagent", &valid_args(), now, ACTION_TTL_MS)
        .expect_err("tampered policy must fail closed");
    assert!(
        error.contains("refusing to overwrite") || error.contains("autoResume"),
        "tampered policy refusal: {error}"
    );
    assert!(!error.contains("sbp-"), "no host token may be minted: {error}");
    assert_binding_dir_absent(&data);

    // Missing bundled runtime fails closed on the supported platform.
    let dir2 = scratch("gate-no-bundle");
    let data2 = dir2.join("data");
    std::fs::create_dir_all(&data2).expect("data dir");
    let catalog2 = dir2.join("catalog.sqlite");
    seed_catalog(&catalog2, DEFAULT_MODELS);
    let state2 = SessionState::new(
        data2.join("sessions.sqlite"),
        data2.join("state"),
        catalog2,
    );
    write_mode(&data2, SubagentRuntimeMode::Native).expect("native switch");
    let error = host::prepare_with(&state2, "dispatch_subagent", &valid_args(), now, ACTION_TTL_MS)
        .expect_err("missing bundle must fail closed");
    assert!(
        error.contains("bundled Pi") || error.contains("native Pi subagents"),
        "missing bundle refusal: {error}"
    );
    assert_binding_dir_absent(&data2);
    state2.shutdown();

    // The gate seam validates platform, switch and policy; production is now
    // enabled, so the seam no longer flips a closed constant.
    let dir3 = scratch("gate-seam");
    let (state3, data3) = gate_open_state(&dir3);
    let open = subagent::ensure_gate(&state3, true).expect("open temp policy");
    assert_eq!(open.pi_version, "1.11.0");
    let open_production = subagent::ensure_gate(&state3, false).expect("production enabled");
    assert_eq!(open_production.pi_version, "1.11.0");
    write_mode(&data3, SubagentRuntimeMode::Legacy).expect("legacy switch");
    let legacy = subagent::ensure_gate(&state3, false).expect_err("legacy seam fails closed");
    assert!(legacy.contains("legacy"), "{legacy}");
    state3.shutdown();

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&dir2);
    let _ = std::fs::remove_dir_all(&dir3);
}

#[test]
fn dispatch_execute_requires_one_time_approval_and_revalidates_live_state() {
    let dir = scratch("execute-binding");
    let (state, data) = gate_open_state(&dir);
    let now = pending::now_ms();
    let prepared = prepare_gate_open(&state, &valid_args(), now).expect("prepare");

    // No approval -> refused before any launch, token consumed, no replay.
    let error = host::execute_with_task(&state, &NoExternal, None, &prepared, false, now)
        .expect_err("requires approval");
    assert!(error.contains("explicit approval"), "{error}");
    let error = host::execute_with_task(&state, &NoExternal, None, &prepared, true, now)
        .expect_err("one-time token consumed");
    assert!(error.contains("forged") || error.contains("already used"), "{error}");
    assert_binding_dir_absent(&data);

    // Forged token is refused.
    let forged = json!({
        "token": "sbp-forged",
        "name": "dispatch_subagent",
        "args": prepared["args"],
    });
    assert!(host::execute_with_task(&state, &NoExternal, None, &forged, true, now).is_err());
    assert_binding_dir_absent(&data);

    // Tampered brief breaks the host-bound payload and consumes the token.
    let prepared = prepare_gate_open(&state, &valid_args(), now).expect("prepare");
    let mut tampered = prepared.clone();
    tampered["args"]["brief"] = json!("FIXTURE_CHILD_TASK: different task");
    let error = host::execute_with_task(&state, &NoExternal, None, &tampered, true, now)
        .expect_err("tampered payload");
    assert!(error.contains("does not match"), "{error}");
    assert!(
        host::execute_with_task(&state, &NoExternal, None, &prepared, true, now).is_err(),
        "token is consumed even on mismatch"
    );
    assert_binding_dir_absent(&data);

    // A payload naming a different action (forged execute/cross-action reuse)
    // is refused and consumes the token.
    let prepared = prepare_gate_open(&state, &valid_args(), now).expect("prepare");
    let mut cross = prepared.clone();
    cross["name"] = json!("send_existing_session");
    let error = host::execute_with_task(&state, &NoExternal, None, &cross, true, now)
        .expect_err("cross-action payload mismatch");
    assert!(error.contains("does not match"), "{error}");
    assert!(
        host::execute_with_task(&state, &NoExternal, None, &prepared, true, now).is_err(),
        "mismatch consumes the token"
    );
    assert_binding_dir_absent(&data);

    // Expired prepared action executes nothing.
    let prepared = prepare_gate_open(&state, &valid_args(), now).expect("prepare");
    let error = host::execute_with_task(
        &state,
        &NoExternal,
        None,
        &prepared,
        true,
        now + ACTION_TTL_MS + 1,
    )
    .expect_err("expired");
    assert!(error.contains("expired"), "{error}");
    assert_binding_dir_absent(&data);

    // Model became unavailable after preparation: execute revalidates against
    // the live host catalog before any process is started.
    let prepared = prepare_gate_open(&state, &valid_args(), now).expect("prepare");
    let catalog = dir.join("catalog.sqlite");
    seed_catalog(&catalog, &[("fixture/family/model-b", &["off", "low", "high"])]);
    let error = host::execute_with_task(&state, &NoExternal, None, &prepared, true, now)
        .expect_err("removed model must fail closed");
    assert!(
        error.contains("unavailable") || error.contains("catalog"),
        "{error}"
    );
    assert_binding_dir_absent(&data);

    // Thinking support changed after preparation: stale binding is refused.
    seed_catalog(&catalog, DEFAULT_MODELS);
    let prepared = prepare_gate_open(&state, &valid_args(), now).expect("prepare");
    seed_catalog(&catalog, &[("fixture/family/model-a", &["off", "high"])]);
    let error = host::execute_with_task(&state, &NoExternal, None, &prepared, true, now)
        .expect_err("stale thinking support must fail closed");
    assert!(
        error.contains("thinking level") || error.contains("not supported"),
        "{error}"
    );
    assert_binding_dir_absent(&data);

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dispatch_policy_source_stays_narrow_and_native_state_keeps_extension_controls() {
    let dir = scratch("policy-surface");
    let (_state, data) = gate_open_state(&dir);
    anvil_session::native_subagents::prepare_native_state(&data).expect("native state");
    let (roots, _root) = anvil_session::native_subagents::roots(&data).expect("roots");

    // Native config/policy: fresh context, ambient extensions denied, all
    // dangerous features and extension bindings disabled, no extensionBindings
    // launch option, and no generic browser/connector/bridge/worker parent tool
    // surface. ADR 0010 adds browser-operator only as a restricted native
    // capability-ceiling role with the single browser tool; the generic Super
    // Bot dispatcher allowlist stays scout/reviewer.
    let config_text = std::fs::read_to_string(PathBuf::from(&roots.native_root).join("config.json"))
        .expect("config.json");
    let mut config: Value = serde_json::from_str(&config_text).expect("config json");
    // Path fields legitimately reflect the worktree location; mask them so the
    // surface assertion only inspects policy/config names and values.
    for pointer in [
        "/defaultSessionDir",
        "/singleRunOutputBaseDir",
        "/scheduledRuns/storeRoot",
        "/missions/directory",
    ] {
        if let Some(slot) = config.pointer_mut(pointer) {
            *slot = Value::String("<path>".into());
        }
    }
    let config_text = serde_json::to_string(&config).expect("config surface");
    assert_eq!(config["autoResume"], json!(false));
    assert_eq!(config["defaultSubagentContext"], json!("fresh"));
    assert_eq!(config["asyncByDefault"], json!(false));
    assert_eq!(config["intercomBridge"]["mode"], json!("off"));
    assert_eq!(config["worktree"], json!(false));
    assert!(!config_text.contains("extensionBindings"), "{config_text}");
    assert!(!config_text.contains("browser"));
    assert!(!config_text.contains("connector"));
    let disabled = config["disabledFeatures"].as_array().expect("disabledFeatures");
    for feature in [
        "extension-bindings",
        "workflow-scripts",
        "external-machines",
        "missions",
        "panes",
        "session-sharing",
    ] {
        assert!(
            disabled.iter().any(|item| item == &json!(feature)),
            "disabledFeatures must contain {feature}: {disabled:?}"
        );
    }
    let policy_text = std::fs::read_to_string(PathBuf::from(&roots.native_root).join("policy.json"))
        .expect("policy.json");
    let policy: Value = serde_json::from_str(&policy_text).expect("policy json");
    assert_eq!(policy["executionEnabled"], json!(true));
    assert_eq!(policy["blockedBy"], json!([]));
    assert_eq!(policy["defaultSubagentContext"], json!("fresh"));
    assert_eq!(policy["ambientExtensions"], json!("deny"));
    assert_eq!(policy["capabilityCeiling"]["denyExtensions"], json!(false));
    assert_eq!(policy["denyExtensions"], json!(false));
    assert!(
        policy["capabilityCeiling"]["allowedAgents"]
            .as_array()
            .is_some_and(|agents| agents.iter().any(|agent| agent == "browser-operator")),
        "ADR 0010 browser-operator role must be in the ceiling: {policy}"
    );
    assert!(
        policy["capabilityCeiling"]["allowedTools"]
            .as_array()
            .is_some_and(|tools| tools.iter().any(|tool| tool == "browser")),
        "ADR 0010 browser tool must be in the ceiling: {policy}"
    );
    assert!(
        policy["disabledFeatures"]
            .as_array()
            .is_some_and(|features| features.iter().any(|feature| feature == "extension-bindings")),
        "extension-bindings must stay disabled: {policy}"
    );
    assert_eq!(policy["autoResume"], json!(false));
    assert_eq!(policy["worktree"], json!("disabled"));
    assert_eq!(policy["nestedSubagents"], json!("disabled"));
    assert_eq!(policy["projectTrust"], json!("untrusted"));
    assert_eq!(policy["approvalPolicy"], json!("trusted-ui-user-only"));
    assert!(!policy_text.contains("extensionBindings"));
    assert!(!policy_text.contains("subagentOnlyExtensions"));

    // The generated native extension args keep all isolation flags and never
    // load ambient extensions/MCP/skills/project trust/session.
    let bundle = fake_bundle(&dir);
    let args = anvil_session::native_subagents::native_extension_args(&bundle, &data)
        .expect("native args");
    for flag in [
        "--no-extensions",
        "--no-skills",
        "--no-prompt-templates",
        "--no-context-files",
        "--no-mcp",
        "--no-approve",
        "--offline",
    ] {
        assert!(args.iter().any(|arg| arg == flag), "missing {flag}: {args:?}");
    }
    assert!(!args.iter().any(|arg| arg.contains("anvil-background")));
    assert!(!args.iter().any(|arg| arg.contains("examples/extensions/subagent")));

    // Child environment sanitization: isolated HOME/agent/temp/roots, no
    // ANVIL_*/MYAGENT_* host channels, no user ~/.pi path, no ambient creds.
    let parent_env = vec![
        ("HOME".to_string(), "/Users/someone".to_string()),
        ("ANVIL_WORKER_DIR".to_string(), "/should/not/leak".to_string()),
        ("OPENAI_API_KEY".to_string(), "should-not-leak".to_string()),
        ("LANG".to_string(), "C.UTF-8".to_string()),
    ];
    let env = anvil_session::native_subagents::native_child_environment(
        &bundle,
        &data,
        &parent_env,
        &[],
    )
    .expect("native child env");
    for key in env.keys() {
        assert!(!key.starts_with("ANVIL_"), "leaked {key}");
        assert!(!key.starts_with("MYAGENT_"), "leaked {key}");
        assert_ne!(key, "OPENAI_API_KEY");
        assert_ne!(key, "ANVIL_WORKER_DIR");
    }
    assert_eq!(
        env.get("HOME").map(String::as_str),
        Some(PathBuf::from(&roots.home_dir).to_string_lossy().as_ref())
    );
    assert_eq!(
        env.get("PI_CODING_AGENT_DIR").map(String::as_str),
        Some(PathBuf::from(&roots.agent_dir).to_string_lossy().as_ref())
    );
    assert!(
        !env.values().any(|value| value.contains("/Users/someone")),
        "parent HOME must not leak: {env:?}"
    );

    // The per-dispatch policy extension embeds only the exact bound request
    // (digest, never brief text); it allows only the host-bound subagent call.
    let request = subagent::DispatchRequest {
        mode: subagent::DispatchMode::Sync,
        agent: "scout".to_string(),
        brief: "SECRET_BRIEF_TEXT_MUST_NOT_APPEAR_IN_POLICY".to_string(),
        model: "fixture/family/model-a".to_string(),
        provider: "fixture".to_string(),
        model_id: "family/model-a".to_string(),
        thinking: "low".to_string(),
        label: Some("fixture-label".to_string()),
        timeout_ms: 15_000,
        gate_open: true,
    };
    let source = subagent::policy_extension_source(&request).expect("dispatch policy source");
    assert!(source.contains("subagent"), "{source}");
    assert!(source.contains("fresh"), "{source}");
    assert!(source.contains("fixture/family/model-a:low"), "{source}");
    assert!(source.contains(&subagent::sha256_hex(request.brief.as_bytes())), "{source}");
    assert!(!source.contains("SECRET_BRIEF_TEXT_MUST_NOT_APPEAR_IN_POLICY"));
    assert!(!source.contains("extensionBindings"));
    for forbidden_tool in [
        "browser",
        "connector",
        "bridge",
        "background_worker",
        "anvil-shell",
        "mcp",
        "worktree",
    ] {
        assert!(
            !source.contains(forbidden_tool),
            "dispatch policy must not expose {forbidden_tool}: {source}"
        );
    }
    assert!(
        !subagent::ALLOWED_DISPATCH_AGENTS.contains(&"worker")
            && !subagent::ALLOWED_DISPATCH_AGENTS.contains(&"browser-operator"),
        "worker/browser-operator stay disabled for the generic Super Bot dispatcher"
    );
    assert_eq!(subagent::ALLOWED_DISPATCH_AGENTS, ["scout", "reviewer"]);

    let _ = std::fs::remove_dir_all(&dir);
}
