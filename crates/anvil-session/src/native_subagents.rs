//! Versioned native `pi-subagents` policy and the default-off mode switch.
//!
//! PI-SUBAGENT-02 pins the bundled `pi-subagents 0.91.0` package and generates
//! the host-owned configuration it will use when native mode is eventually
//! approved. The switch is persistent and defaults to [`SubagentRuntimeMode::Legacy`];
//! native execution stays blocked until PI-SUBAGENT-03 (permission hardening)
//! and PI-SUBAGENT-04 (host-owned lifecycle) pass their gates.
//!
//! Everything this module writes lives under `<data_dir>/pi-subagents/`. It
//! never edits the legacy `extensions/subagent` source, user agents/prompts,
//! `preferences.json`, project `.pi` trees, or `~/.pi`.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use anvil_catalog::runtime::bundled::BundledPi;

/// Directory created inside the Anvil data root for native-mode state.
pub const NATIVE_ROOT: &str = "pi-subagents";
/// Persistent mode switch file (`{"schema":1,"mode":"legacy"|"native"}`).
pub const SWITCH_FILE: &str = "runtime-mode.json";
/// Canonical host-generated `pi-subagents` config (upstream schema).
pub const CONFIG_FILE: &str = "config.json";
/// Host policy metadata stamped with the config digest and package versions.
pub const POLICY_FILE: &str = "policy.json";
/// Isolated Pi agent directory used only if native mode is ever enabled.
pub const AGENT_DIR: &str = "agent";
/// Policy revision; bumping it requires an explicit migration, never a silent
/// overwrite of an existing config.
pub const POLICY_VERSION: &str = "2026-12-26.1";
pub const EXPECTED_PI_VERSION: &str = "1.11.0";
pub const EXPECTED_PI_SUBAGENTS_VERSION: &str = "0.91.0";

/// Reason real conversations fail closed when the native switch is selected.
pub const EXECUTION_BLOCKED_REASON: &str = "native Pi subagents mode is unavailable until PI-SUBAGENT-03 (permission hardening) and PI-SUBAGENT-04 (host lifecycle) pass; keep the runtime switch at legacy";

/// All feature groups `pi-subagents 0.91.0` accepts that this policy disables.
pub const DISABLED_FEATURES: [&str; 16] = [
    "agent-management",
    "control-overrides",
    "external-machines",
    "extension-bindings",
    "gates",
    "lane-management",
    "lane-metadata",
    "missions",
    "panes",
    "preflight",
    "session-sharing",
    "spawn-budget-grants",
    "tool-budgets",
    "usage-budgets",
    "watchdog",
    "workflow-scripts",
];

/// Top-level keys the generated config is allowed to contain. Extra keys are
/// rejected so a stray credential or removed setting cannot slip in.
pub const CONFIG_KEYS: [&str; 19] = [
    "artifactDir",
    "asyncByDefault",
    "authorityPolicy",
    "autoResume",
    "defaultSessionDir",
    "defaultSubagentContext",
    "disabledFeatures",
    "forceTopLevelAsync",
    "globalConcurrencyLimit",
    "maxActiveAsyncRunsPerSession",
    "maxSubagentDepth",
    "maxSubagentSpawnsPerRun",
    "maxSubagentSpawnsPerSession",
    "missions",
    "scheduledRuns",
    "singleRunOutputBaseDir",
    "timeoutMs",
    "toolTimeoutMs",
    "worktree",
];

/// Keys `pi-subagents 0.91.0` removed; seeing one is always a configuration
/// error (the upstream loader fails closed for these, and so do we).
pub const REMOVED_CONFIG_KEYS: [&str; 3] = ["toolActivation", "toolDescriptionMode", "waitTool"];

/// Tool surface expected from the loaded native policy: 14 declared tools,
/// exactly one `subagent`, no legacy loader `subagents_enable`, no ambient
/// `background_worker`/`anvil-shell` leakage and no `subagent_workflow`
/// (workflow-scripts is disabled).
pub const EXPECTED_NATIVE_TOOLS: [&str; 14] = [
    "bash",
    "contact_supervisor",
    "edit",
    "read",
    "subagent",
    "subagent_agents",
    "subagent_reply",
    "subagent_resume",
    "subagent_status",
    "subagent_steer",
    "subagent_stop",
    "subagent_wait",
    "tool_search",
    "write",
];

/// The 12 top-level fields of the `pi-subagents 0.91.0` `subagent` schema.
pub const EXPECTED_SUBAGENT_FIELDS: [&str; 12] = [
    "agent", "async", "context", "cwd", "label", "model", "options", "output", "task", "tasks",
    "timeoutMs", "worktree",
];

/// Extension slash commands registered by `pi-subagents 0.91.0` in isolation.
pub const EXPECTED_NATIVE_COMMANDS: [&str; 19] = [
    "prompt-workflow",
    "run",
    "subagent-cost",
    "subagents",
    "subagents-check-profile",
    "subagents-detach",
    "subagents-doctor",
    "subagents-fleet",
    "subagents-generate-profiles",
    "subagents-guide",
    "subagents-inspect-rpc",
    "subagents-load-profile",
    "subagents-models",
    "subagents-profiles",
    "subagents-refine",
    "subagents-refresh-provider-models",
    "subagents-steer",
    "subagents-stop",
    "subagents-watchdog",
];

/// Legacy (current, unchanged) or native (bundled `pi-subagents`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SubagentRuntimeMode {
    #[default]
    Legacy,
    Native,
}

impl SubagentRuntimeMode {
    /// Stable machine spelling used in the switch file.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Legacy => "legacy",
            Self::Native => "native",
        }
    }

    /// Case-insensitive parse; unknown values are rejected.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "legacy" => Some(Self::Legacy),
            "native" => Some(Self::Native),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SwitchFile {
    schema: u32,
    mode: String,
}

const SWITCH_SCHEMA: u32 = 1;

/// Isolated directories native mode would use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeRoots {
    pub native_root: String,
    pub agent_dir: String,
    pub sessions_dir: String,
    pub artifacts_dir: String,
    pub temp_dir: String,
    pub schedules_dir: String,
    pub missions_dir: String,
}

/// Prepared native policy state (paths only, no credentials).
#[derive(Debug, Clone)]
pub struct NativePolicyState {
    pub roots: NativeRoots,
    pub config: Value,
    pub policy: Value,
    pub config_sha256: String,
}

/// `<data_dir>/pi-subagents/runtime-mode.json`.
#[must_use]
pub fn switch_path(data_dir: &Path) -> PathBuf {
    data_dir.join(NATIVE_ROOT).join(SWITCH_FILE)
}

/// Persistent mode switch. Absent, unreadable or unknown content reads as
/// legacy: the default is off and corruption can never enable native mode.
#[must_use]
pub fn read_mode(data_dir: &Path) -> SubagentRuntimeMode {
    let Ok(text) = std::fs::read_to_string(switch_path(data_dir)) else {
        return SubagentRuntimeMode::Legacy;
    };
    let Ok(file) = serde_json::from_str::<SwitchFile>(&text) else {
        return SubagentRuntimeMode::Legacy;
    };
    if file.schema != SWITCH_SCHEMA {
        return SubagentRuntimeMode::Legacy;
    }
    SubagentRuntimeMode::parse(&file.mode).unwrap_or_default()
}

/// Persist the switch with tmp+rename replacement. Only the switch file is
/// written; legacy files, user agents and existing native config are untouched.
pub fn write_mode(data_dir: &Path, mode: SubagentRuntimeMode) -> Result<(), String> {
    let path = switch_path(data_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
    let file = SwitchFile {
        schema: SWITCH_SCHEMA,
        mode: mode.as_str().to_string(),
    };
    let mut body = serde_json::to_string_pretty(&file).map_err(|error| error.to_string())?;
    body.push('\n');
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, body)
        .map_err(|error| format!("write {}: {error}", temporary.display()))?;
    std::fs::rename(&temporary, &path)
        .map_err(|error| format!("replace {}: {error}", path.display()))?;
    Ok(())
}

/// Whether native execution is permitted. Always false in PI-SUBAGENT-02:
/// PI-SUBAGENT-03/04 gates have not passed, so even a valid native switch
/// must fail closed in real conversations.
#[must_use]
pub const fn native_execution_enabled() -> bool {
    false
}

/// Reason real conversations fail closed when native mode is selected.
#[must_use]
pub fn execution_block_reason(data_dir: &Path) -> String {
    match load_config(data_dir) {
        Ok(_) => EXECUTION_BLOCKED_REASON.to_string(),
        Err(error) => format!("{EXECUTION_BLOCKED_REASON}; native policy is invalid: {error}"),
    }
}

fn absolute(path: &Path) -> Result<PathBuf, String> {
    let base = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| format!("resolve {}: {error}", path.display()))?
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in base.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    Ok(normalized)
}

fn display_path(path: &Path) -> String {
    let text = path.display().to_string();
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
}

fn dir_with_separator(path: &Path) -> String {
    let mut text = display_path(path);
    if !text.ends_with(std::path::MAIN_SEPARATOR) {
        text.push(std::path::MAIN_SEPARATOR);
    }
    text
}

/// Absolute isolated roots under `<data_dir>/pi-subagents/`.
pub fn roots(data_dir: &Path) -> Result<(NativeRoots, PathBuf), String> {
    let base = absolute(data_dir)?;
    let root = base.join(NATIVE_ROOT);
    let roots = NativeRoots {
        native_root: display_path(&root),
        agent_dir: display_path(&root.join(AGENT_DIR)),
        sessions_dir: display_path(&root.join("sessions")),
        artifacts_dir: display_path(&root.join("artifacts")),
        temp_dir: display_path(&root.join("tmp")),
        schedules_dir: display_path(&root.join("schedules")),
        missions_dir: display_path(&root.join("missions")),
    };
    Ok((roots, root))
}

/// Deterministic host-owned `pi-subagents` config for `data_dir`.
pub fn build_config(data_dir: &Path) -> Result<Value, String> {
    let (roots, root) = roots(data_dir)?;
    let value = json!({
        "autoResume": false,
        "asyncByDefault": false,
        "forceTopLevelAsync": false,
        "defaultSubagentContext": "fresh",
        "disabledFeatures": DISABLED_FEATURES,
        "globalConcurrencyLimit": 4,
        "maxSubagentDepth": 1,
        "maxSubagentSpawnsPerRun": 16,
        "maxSubagentSpawnsPerSession": 32,
        "maxActiveAsyncRunsPerSession": 2,
        "timeoutMs": 1_800_000,
        "toolTimeoutMs": 600_000,
        "worktree": false,
        "artifactDir": "session",
        "defaultSessionDir": dir_with_separator(&root.join("sessions")),
        "singleRunOutputBaseDir": roots.artifacts_dir,
        "scheduledRuns": {
            "enabled": false,
            "storeRoot": roots.schedules_dir,
        },
        "missions": {
            "enabled": false,
            "globalIndex": false,
            "directory": roots.missions_dir,
        },
        "authorityPolicy": {
            "discardWorktree": "forbid",
            "destructiveCleanup": "forbid",
            "spawnBudgetGrant": "forbid",
            "scheduleCreate": "forbid",
            "stopRun": "auto",
            "steerRun": "auto",
            "inspectorOpen": "forbid",
            "projectOpen": "forbid",
        },
    });
    validate_config_value(&value, data_dir)?;
    Ok(value)
}

fn config_bytes(value: &Value) -> Result<Vec<u8>, String> {
    let mut text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    text.push('\n');
    Ok(text.into_bytes())
}

fn settings_bytes() -> Vec<u8> {
    b"{\n  \"subagents\": {\n    \"defaultExtensions\": []\n  }\n}\n".to_vec()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn path_is_isolated(root: &Path, raw: &str) -> bool {
    let path = Path::new(raw);
    if !path.is_absolute() {
        return false;
    }
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return false;
    }
    path.starts_with(root)
}

/// Strict fail-closed validation of a `pi-subagents` config value.
///
/// The upstream loader only warns when `autoResume` is not a boolean and falls
/// back to its default (`true`). This host validator rejects that instead:
/// the key must be present and exactly `false`.
pub fn validate_config_value(value: &Value, data_dir: &Path) -> Result<(), String> {
    let object = value
        .as_object()
        .ok_or_else(|| "pi-subagents config must be a JSON object".to_string())?;
    for removed in REMOVED_CONFIG_KEYS {
        if object.contains_key(removed) {
            return Err(format!(
                "pi-subagents config key {removed:?} was removed in 0.91.0 and is refused"
            ));
        }
    }
    let allowed: std::collections::BTreeSet<&str> = CONFIG_KEYS.into_iter().collect();
    let present: std::collections::BTreeSet<&str> =
        object.keys().map(String::as_str).collect();
    if let Some(extra) = present.difference(&allowed).next() {
        return Err(format!(
            "pi-subagents config key {extra:?} is not part of the Anvil native policy"
        ));
    }
    if let Some(missing) = allowed.difference(&present).next() {
        return Err(format!(
            "pi-subagents config is missing required policy key {missing:?}"
        ));
    }
    match object.get("autoResume") {
        Some(Value::Bool(false)) => {}
        Some(other) => {
            return Err(format!(
                "autoResume must be the boolean false; got {other} (non-boolean values must never fall back to default true)"
            ));
        }
        None => return Err("autoResume must be present and exactly false".to_string()),
    }
    for key in ["asyncByDefault", "forceTopLevelAsync"] {
        if object.get(key) != Some(&Value::Bool(false)) {
            return Err(format!("{key} must be the boolean false in native policy"));
        }
    }
    if object.get("defaultSubagentContext").and_then(Value::as_str) != Some("fresh") {
        return Err("defaultSubagentContext must be \"fresh\"".to_string());
    }
    let disabled = object
        .get("disabledFeatures")
        .and_then(Value::as_array)
        .ok_or_else(|| "disabledFeatures must be an array".to_string())?;
    let mut seen: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for entry in disabled {
        let name = entry
            .as_str()
            .ok_or_else(|| "disabledFeatures entries must be strings".to_string())?;
        if !DISABLED_FEATURES.contains(&name) {
            return Err(format!(
                "disabledFeatures entry {name:?} is not a known pi-subagents 0.91.0 feature"
            ));
        }
        if !seen.insert(name) {
            return Err(format!("disabledFeatures lists {name:?} more than once"));
        }
    }
    for required in DISABLED_FEATURES {
        if !seen.contains(required) {
            return Err(format!(
                "disabledFeatures must include {required:?} for the Anvil native policy"
            ));
        }
    }
    if object.get("worktree") != Some(&Value::Bool(false)) {
        return Err("worktree must be false in native policy".to_string());
    }
    let artifact = object
        .get("artifactDir")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if artifact != "session" && artifact != "temp" {
        return Err("artifactDir must be \"session\" or \"temp\" (never project)".to_string());
    }
    let (_, root) = roots(data_dir)?;

    let bounded = |key: &str, min: u64, max: u64| -> Result<u64, String> {
        let number = object
            .get(key)
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("{key} must be a positive integer"))?;
        if number < min || number > max {
            return Err(format!(
                "{key}={number} is outside the bounded range {min}..={max}"
            ));
        }
        Ok(number)
    };
    bounded("globalConcurrencyLimit", 1, 16)?;
    bounded("maxSubagentDepth", 0, 1)?;
    bounded("maxSubagentSpawnsPerRun", 1, 64)?;
    bounded("maxSubagentSpawnsPerSession", 1, 100)?;
    bounded("maxActiveAsyncRunsPerSession", 1, 4)?;
    let timeout = bounded("timeoutMs", 1, 86_400_000)?;
    let tool_timeout = bounded("toolTimeoutMs", 1, 86_400_000)?;
    if tool_timeout > timeout {
        return Err("toolTimeoutMs must not exceed timeoutMs".to_string());
    }

    for key in ["defaultSessionDir", "singleRunOutputBaseDir"] {
        let raw = object
            .get(key)
            .and_then(Value::as_str)
            .ok_or_else(|| format!("{key} must be a string"))?;
        if !path_is_isolated(&root, raw) {
            return Err(format!(
                "{key} must stay inside the isolated {} root; got {raw:?}",
                root.display()
            ));
        }
    }
    let scheduled = object
        .get("scheduledRuns")
        .and_then(Value::as_object)
        .ok_or_else(|| "scheduledRuns must be an object".to_string())?;
    if scheduled.get("enabled") != Some(&Value::Bool(false)) {
        return Err("scheduledRuns.enabled must be false".to_string());
    }
    if scheduled.keys().any(|key| key != "enabled" && key != "storeRoot")
        || !scheduled.contains_key("storeRoot")
    {
        return Err("scheduledRuns must contain only enabled=false and storeRoot".to_string());
    }
    let store_root = scheduled
        .get("storeRoot")
        .and_then(Value::as_str)
        .ok_or_else(|| "scheduledRuns.storeRoot must be a string".to_string())?;
    if !path_is_isolated(&root, store_root) {
        return Err(format!(
            "scheduledRuns.storeRoot must stay inside {}; got {store_root:?}",
            root.display()
        ));
    }
    let missions = object
        .get("missions")
        .and_then(Value::as_object)
        .ok_or_else(|| "missions must be an object".to_string())?;
    if missions.get("enabled") != Some(&Value::Bool(false))
        || missions.get("globalIndex") != Some(&Value::Bool(false))
    {
        return Err("missions.enabled and missions.globalIndex must be false".to_string());
    }
    if missions.keys().any(|key| {
        key != "enabled" && key != "globalIndex" && key != "directory"
    }) || !missions.contains_key("directory")
    {
        return Err(
            "missions must contain only enabled=false, globalIndex=false and directory"
                .to_string(),
        );
    }
    let mission_dir = missions
        .get("directory")
        .and_then(Value::as_str)
        .ok_or_else(|| "missions.directory must be a string".to_string())?;
    if !path_is_isolated(&root, mission_dir) {
        return Err(format!(
            "missions.directory must stay inside {}; got {mission_dir:?}",
            root.display()
        ));
    }
    let authority = object
        .get("authorityPolicy")
        .and_then(Value::as_object)
        .ok_or_else(|| "authorityPolicy must be an object".to_string())?;
    for (action, decision) in authority {
        let text = decision
            .as_str()
            .ok_or_else(|| format!("authorityPolicy.{action} must be a string"))?;
        if !matches!(text, "auto" | "confirm" | "forbid") {
            return Err(format!(
                "authorityPolicy.{action} must be auto, confirm or forbid; got {text:?}"
            ));
        }
    }
    for action in [
        "discardWorktree",
        "destructiveCleanup",
        "spawnBudgetGrant",
        "scheduleCreate",
        "inspectorOpen",
        "projectOpen",
    ] {
        match authority.get(action).and_then(Value::as_str) {
            Some("confirm" | "forbid") => {}
            _ => {
                return Err(format!(
                    "authorityPolicy.{action} must be confirm or forbid in native policy"
                ));
            }
        }
    }
    Ok(())
}

/// Parse and strictly validate a serialized `pi-subagents` config.
pub fn validate_config_json(text: &str, data_dir: &Path) -> Result<Value, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("pi-subagents config is not JSON: {error}"))?;
    validate_config_value(&value, data_dir)?;
    Ok(value)
}

/// Read and validate the host-generated native config; fails closed.
pub fn load_config(data_dir: &Path) -> Result<Value, String> {
    let path = data_dir.join(NATIVE_ROOT).join(CONFIG_FILE);
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    validate_config_json(&text, data_dir).map_err(|error| format!("{}: {error}", path.display()))
}

fn write_new_or_same(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if path.exists() {
        let existing = std::fs::read(path)
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        if existing != bytes {
            return Err(format!(
                "refusing to overwrite existing {}; move it aside explicitly before regenerating the native policy",
                path.display()
            ));
        }
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let temporary = path.with_file_name(format!("{file_name}.tmp"));
    std::fs::write(&temporary, bytes)
        .map_err(|error| format!("write {}: {error}", temporary.display()))?;
    std::fs::rename(&temporary, path)
        .map_err(|error| format!("replace {}: {error}", path.display()))?;
    Ok(())
}

/// Create and version the isolated native policy/config tree.
///
/// Refuses to overwrite any existing differing config/settings file. Writes
/// only under `<data_dir>/pi-subagents/`, never legacy extension sources,
/// user agents, project `.pi` or `~/.pi`.
pub fn prepare_native_state(data_dir: &Path) -> Result<NativePolicyState, String> {
    let (roots, root) = roots(data_dir)?;
    let config = build_config(data_dir)?;
    let bytes = config_bytes(&config)?;
    let config_sha256 = sha256_hex(&bytes);
    let policy = json!({
        "schema": 1,
        "policyVersion": POLICY_VERSION,
        "mode": SubagentRuntimeMode::Native.as_str(),
        "executionEnabled": native_execution_enabled(),
        "blockedBy": ["PI-SUBAGENT-03", "PI-SUBAGENT-04"],
        "piVersion": EXPECTED_PI_VERSION,
        "piSubagentsVersion": EXPECTED_PI_SUBAGENTS_VERSION,
        "autoResume": false,
        "disabledFeatures": DISABLED_FEATURES,
        "ambientExtensions": "deny",
        "defaultSubagentContext": "fresh",
        "configSha256": config_sha256,
        "roots": &roots,
    });
    let policy_bytes = config_bytes(&policy)?;
    for dir in [
        PathBuf::from(&roots.agent_dir).join("extensions").join("subagent"),
        PathBuf::from(&roots.sessions_dir),
        PathBuf::from(&roots.artifacts_dir),
        PathBuf::from(&roots.temp_dir),
        PathBuf::from(&roots.schedules_dir),
        PathBuf::from(&roots.missions_dir),
    ] {
        std::fs::create_dir_all(&dir)
            .map_err(|error| format!("create {}: {error}", dir.display()))?;
    }
    write_new_or_same(&root.join(CONFIG_FILE), &bytes)?;
    write_new_or_same(&root.join(POLICY_FILE), &policy_bytes)?;
    write_new_or_same(
        &PathBuf::from(&roots.agent_dir)
            .join("extensions")
            .join("subagent")
            .join(CONFIG_FILE),
        &bytes,
    )?;
    write_new_or_same(
        &PathBuf::from(&roots.agent_dir).join("settings.json"),
        &settings_bytes(),
    )?;
    Ok(NativePolicyState {
        roots,
        config,
        policy,
        config_sha256,
    })
}

/// Pi flags for an isolated native load: discovered/configured/built-in
/// extensions, skills, prompt templates and context files are all disabled;
/// only the validated bundled `pi-subagents` entry is loaded.
pub fn native_extension_args(bundle: &BundledPi) -> Result<Vec<String>, String> {
    validate_bundle_versions(bundle)?;
    if !bundle.subagents_entry.is_file() {
        return Err(format!(
            "the bundled pi-subagents entry point {} is missing",
            bundle.subagents_entry.display()
        ));
    }
    Ok(vec![
        "--no-extensions".to_string(),
        "--no-skills".to_string(),
        "--no-prompt-templates".to_string(),
        "--no-context-files".to_string(),
        // With --no-extensions Pi's built-in tool-search extension is off;
        // pi-subagents would then activate every rare tool eagerly instead of
        // deferring them. Load only the validated built-in tool search plus the
        // bundled extension so the declared surface matches the pinned policy.
        "-e".to_string(),
        "builtin:tool-search".to_string(),
        "-e".to_string(),
        display_path(&bundle.subagents_entry),
    ])
}

fn validate_bundle_versions(bundle: &BundledPi) -> Result<(), String> {
    if bundle.pi_version != EXPECTED_PI_VERSION {
        return Err(format!(
            "native pi-subagents policy requires bundled Pi {EXPECTED_PI_VERSION}, found {}",
            bundle.pi_version
        ));
    }
    if bundle.subagents_version != EXPECTED_PI_SUBAGENTS_VERSION {
        return Err(format!(
            "native pi-subagents policy requires pi-subagents {EXPECTED_PI_SUBAGENTS_VERSION}, found {}",
            bundle.subagents_version
        ));
    }
    Ok(())
}

/// Environment additions for an isolated native Pi spawn. Provider state
/// mounting into the isolated agent dir is deferred to PI-SUBAGENT-03/04; real
/// native execution stays blocked until then.
pub fn native_environment(
    bundle: &BundledPi,
    data_dir: &Path,
) -> Result<Vec<(String, String)>, String> {
    validate_bundle_versions(bundle)?;
    let (roots, root) = roots(data_dir)?;
    std::fs::create_dir_all(&root.join("tmp"))
        .map_err(|error| format!("create native temp dir: {error}"))?;
    Ok(vec![
        ("PI_CODING_AGENT_DIR".to_string(), roots.agent_dir),
        (
            "PI_SUBAGENTS_PI_CODING_AGENT_PACKAGE_ROOT".to_string(),
            display_path(&bundle.package_dir),
        ),
        (
            "PI_PACKAGE_DIR".to_string(),
            display_path(&bundle.package_dir),
        ),
        ("PI_SUBAGENTS_TEMP_ROOT".to_string(), roots.temp_dir.clone()),
        ("TMPDIR".to_string(), roots.temp_dir.clone()),
        ("TMP".to_string(), roots.temp_dir.clone()),
        ("TEMP".to_string(), roots.temp_dir),
    ])
}

/// Startup/load assertions for native mode (diagnostic only: real execution
/// stays blocked by [`EXECUTION_BLOCKED_REASON`]). Validates the bundled
/// versions/entry, generates the isolated policy state and checks the expected
/// tool/command surface constants.
pub fn startup_check(bundle: &BundledPi, data_dir: &Path) -> Result<String, String> {
    validate_bundle_versions(bundle)?;
    let state = prepare_native_state(data_dir)?;
    let args = native_extension_args(bundle)?;
    let _env = native_environment(bundle, data_dir)?;
    if state.policy.get("executionEnabled") != Some(&Value::Bool(false)) {
        return Err("native policy must keep executionEnabled=false until PI-SUBAGENT-03/04 pass".to_string());
    }
    let tools: Vec<String> = EXPECTED_NATIVE_TOOLS.iter().map(|name| name.to_string()).collect();
    assert_native_tool_surface(&tools)?;
    let fields: Vec<String> = EXPECTED_SUBAGENT_FIELDS.iter().map(|field| field.to_string()).collect();
    assert_native_subagent_schema(&fields)?;
    let commands: Vec<String> = EXPECTED_NATIVE_COMMANDS.iter().map(|name| name.to_string()).collect();
    assert_native_commands(&commands)?;
    Ok(format!(
        "native pi-subagents policy {} prepared (pi {}, pi-subagents {}, config sha256 {}, {} isolated root, {} arg(s))",
        POLICY_VERSION,
        EXPECTED_PI_VERSION,
        EXPECTED_PI_SUBAGENTS_VERSION,
        state.config_sha256,
        state.roots.native_root,
        args.len()
    ))
}

/// Assert the isolated native load declared exactly one expected `subagent`
/// tool surface with no legacy loader and no ambient extension leakage.
pub fn assert_native_tool_surface(tool_names: &[String]) -> Result<(), String> {
    if tool_names.iter().filter(|name| *name == "subagent").count() != 1 {
        return Err(format!(
            "native load must register exactly one subagent tool; got {:?}",
            tool_names
        ));
    }
    for forbidden in [
        "subagents_enable",
        "subagent_workflow",
        "background_worker",
        "anvil-shell",
    ] {
        if tool_names.iter().any(|name| name == forbidden) {
            return Err(format!(
                "native load must not register {forbidden:?} (legacy loader, disabled workflow or ambient extension leakage)"
            ));
        }
    }
    let mut sorted: Vec<&str> = tool_names.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    let mut expected: Vec<&str> = EXPECTED_NATIVE_TOOLS.to_vec();
    expected.sort_unstable();
    if sorted != expected {
        return Err(format!(
            "unexpected native tool surface: expected {expected:?}, got {sorted:?}"
        ));
    }
    Ok(())
}

/// Assert the `subagent` tool schema has the exact 0.91.0 top-level fields.
pub fn assert_native_subagent_schema(fields: &[String]) -> Result<(), String> {
    if fields.iter().filter(|field| *field == "agent").count() != 1 {
        return Err(format!(
            "subagent schema must declare each field once; got {fields:?}"
        ));
    }
    let mut sorted: Vec<&str> = fields.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    let mut expected: Vec<&str> = EXPECTED_SUBAGENT_FIELDS.to_vec();
    expected.sort_unstable();
    if sorted != expected {
        return Err(format!(
            "unexpected subagent schema fields: expected {expected:?}, got {sorted:?}"
        ));
    }
    Ok(())
}

/// Assert `get_commands` from an isolated native load matches the pinned
/// extension's commands and contains no legacy loader command.
pub fn assert_native_commands(commands: &[String]) -> Result<(), String> {
    if commands.iter().any(|name| name == "subagents_enable") {
        return Err("legacy subagents_enable loader command leaked into native load".to_string());
    }
    let mut sorted: Vec<&str> = commands.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    let mut expected: Vec<&str> = EXPECTED_NATIVE_COMMANDS.to_vec();
    expected.sort_unstable();
    if sorted != expected {
        return Err(format!(
            "unexpected native extension commands: expected {expected:?}, got {sorted:?}"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "anvil-native-subagents-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp root");
        root
    }

    fn fake_bundle(root: &Path) -> BundledPi {
        let package_dir = root.join("pi/node_modules/@earendil-works/pi-coding-agent");
        let subagents = root.join("pi/node_modules/pi-subagents");
        let entry = subagents.join("bundle/index.js");
        let license = subagents.join("LICENSE");
        std::fs::create_dir_all(entry.parent().expect("entry parent")).expect("mkdir");
        std::fs::write(&entry, "// extension\n").expect("entry");
        std::fs::write(&license, "MIT\n").expect("license");
        BundledPi {
            root: root.to_path_buf(),
            node: root.join("node/bin/node"),
            cli: package_dir.join("dist/bundle/cli.js"),
            pi_ai: package_dir.join("node_modules/@earendil-works/pi-ai/dist/providers/all.js"),
            subagent_source: package_dir.join("examples/extensions/subagent"),
            package_dir,
            subagents,
            subagents_entry: entry,
            subagents_license_file: license,
            pi_license: "MIT".to_string(),
            subagents_version: EXPECTED_PI_SUBAGENTS_VERSION.to_string(),
            subagents_license: "MIT".to_string(),
            agent_dir: root.join("data"),
            skill_root: root.join("data/skill"),
            node_version: "24.16.0".to_string(),
            pi_version: EXPECTED_PI_VERSION.to_string(),
            target: "test".to_string(),
        }
    }

    #[test]
    fn the_mode_switch_defaults_off_and_round_trips_with_rollback() {
        let root = scratch("switch");
        assert_eq!(read_mode(&root), SubagentRuntimeMode::Legacy);
        write_mode(&root, SubagentRuntimeMode::Native).expect("write native");
        assert_eq!(read_mode(&root), SubagentRuntimeMode::Native);
        write_mode(&root, SubagentRuntimeMode::Legacy).expect("rollback");
        assert_eq!(read_mode(&root), SubagentRuntimeMode::Legacy);
        assert_eq!(SubagentRuntimeMode::parse(" NATIVE "), Some(SubagentRuntimeMode::Native));
        assert_eq!(SubagentRuntimeMode::parse("other"), None);

        // Corrupt or wrong-schema switches must never enable native mode.
        std::fs::write(switch_path(&root), "{not json").expect("corrupt");
        assert_eq!(read_mode(&root), SubagentRuntimeMode::Legacy);
        std::fs::write(switch_path(&root), r#"{"schema":1,"mode":"experimental"}"#)
            .expect("unknown");
        assert_eq!(read_mode(&root), SubagentRuntimeMode::Legacy);
        std::fs::write(switch_path(&root), r#"{"schema":2,"mode":"native"}"#).expect("schema");
        assert_eq!(read_mode(&root), SubagentRuntimeMode::Legacy);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn native_state_is_generated_in_isolation_without_touching_legacy_or_user_files() {
        let root = scratch("prepare");
        let data = root.join("data");
        std::fs::create_dir_all(data.join("agents")).expect("agents");
        std::fs::create_dir_all(data.join("extensions/subagent")).expect("legacy");
        std::fs::create_dir_all(data.join("prompts")).expect("prompts");
        let legacy_agent = b"---\nname: custom\n---\nmy prompt\n";
        let legacy_extension = b"export default function () {}\n";
        let legacy_prompt = b"# my prompt\n";
        let old_preferences = b"{\"theme\":\"light\",\"language\":\"zh-CN\",\"closeToBackground\":false}\n";
        std::fs::write(data.join("agents/custom.md"), legacy_agent).expect("agent");
        std::fs::write(data.join("extensions/subagent/index.ts"), legacy_extension)
            .expect("extension");
        std::fs::write(data.join("prompts/custom.md"), legacy_prompt).expect("prompt");
        std::fs::write(data.join("preferences.json"), old_preferences).expect("preferences");

        write_mode(&data, SubagentRuntimeMode::Native).expect("switch");
        let state = prepare_native_state(&data).expect("prepare native state");

        assert_eq!(state.config["autoResume"], Value::Bool(false));
        assert_eq!(state.config["defaultSubagentContext"], "fresh");
        assert_eq!(state.config["artifactDir"], "session");
        assert_eq!(state.config["worktree"], Value::Bool(false));
        assert_eq!(state.config["missions"]["enabled"], Value::Bool(false));
        assert_eq!(state.config["scheduledRuns"]["enabled"], Value::Bool(false));
        assert_eq!(state.policy["executionEnabled"], Value::Bool(false));
        assert_eq!(state.policy["configSha256"], state.config_sha256.as_str());
        let config_path = data.join("pi-subagents/config.json");
        assert!(config_path.is_file());
        assert!(data
            .join("pi-subagents/agent/extensions/subagent/config.json")
            .is_file());
        let settings = std::fs::read_to_string(data.join("pi-subagents/agent/settings.json")).expect("settings");
        let settings: Value = serde_json::from_str(&settings).expect("settings json");
        assert_eq!(settings["subagents"]["defaultExtensions"], json!([]));
        assert!(
            state
                .roots
                .sessions_dir
                .starts_with(&data.join("pi-subagents").display().to_string()),
            "sessions must be isolated under pi-subagents: {}",
            state.roots.sessions_dir
        );
        assert_eq!(
            state.config["defaultSessionDir"],
            Value::String(dir_with_separator(Path::new(&state.roots.sessions_dir)))
        );
        assert_eq!(state.config["singleRunOutputBaseDir"], state.roots.artifacts_dir);
        assert_eq!(state.config["scheduledRuns"]["storeRoot"], state.roots.schedules_dir);
        assert_eq!(state.config["missions"]["directory"], state.roots.missions_dir);

        // Existing legacy/user files are byte-for-byte untouched.
        assert_eq!(std::fs::read(data.join("agents/custom.md")).expect("read"), legacy_agent);
        assert_eq!(
            std::fs::read(data.join("extensions/subagent/index.ts")).expect("read"),
            legacy_extension
        );
        assert_eq!(std::fs::read(data.join("prompts/custom.md")).expect("read"), legacy_prompt);
        assert_eq!(
            std::fs::read(data.join("preferences.json")).expect("read"),
            old_preferences
        );
        assert!(!data.join("extensions/subagent/config.json").exists());
        assert!(!data.join("agents/pi-subagents.md").exists());

        // A second run is idempotent; a user-edited native config is refused.
        prepare_native_state(&data).expect("idempotent");
        std::fs::write(&config_path, b"{\"autoResume\":true}\n").expect("edit native config");
        let error = prepare_native_state(&data).expect_err("must not overwrite");
        assert!(error.contains("refusing to overwrite"), "{error}");
        assert_eq!(
            std::fs::read(&config_path).expect("read"),
            b"{\"autoResume\":true}\n"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn auto_resume_must_be_strictly_false_and_never_falls_back_to_true() {
        let root = scratch("autoresume");
        let data = root.join("data");
        std::fs::create_dir_all(&data).expect("data");
        let base = build_config(&data).expect("config");
        validate_config_value(&base, &data).expect("generated config is valid");
        for bad in [
            json!("no"),
            json!(0),
            json!(null),
            json!(true),
            json!([false]),
            json!({"value": false}),
        ] {
            let mut mutated = base.clone();
            mutated["autoResume"] = bad.clone();
            let error = validate_config_value(&mutated, &data).expect_err("must fail closed");
            assert!(error.contains("autoResume"), "{bad}: {error}");
        }
        let mut missing = base.clone();
        missing.as_object_mut().expect("object").remove("autoResume");
        let error = validate_config_value(&missing, &data).expect_err("missing autoResume");
        assert!(error.contains("autoResume"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dangerous_features_and_removed_keys_are_rejected() {
        let root = scratch("features");
        let data = root.join("data");
        std::fs::create_dir_all(&data).expect("data");
        let base = build_config(&data).expect("config");

        for removed in REMOVED_CONFIG_KEYS {
            let mut mutated = base.clone();
            mutated[removed] = json!("eager");
            let error = validate_config_value(&mutated, &data).expect_err("removed key");
            assert!(error.contains("was removed"), "{removed}: {error}");
        }
        let mut missing_feature = base.clone();
        missing_feature["disabledFeatures"] = json!(["missions", "session-sharing"]);
        let error = validate_config_value(&missing_feature, &data).expect_err("missing features");
        assert!(error.contains("disabledFeatures must include"), "{error}");
        let mut unknown_feature = base.clone();
        unknown_feature["disabledFeatures"] = json!(
            DISABLED_FEATURES
                .into_iter()
                .chain(["not-a-feature"])
                .collect::<Vec<_>>()
        );
        let error = validate_config_value(&unknown_feature, &data).expect_err("unknown feature");
        assert!(error.contains("not a known"), "{error}");
        let mut duplicate_feature = base.clone();
        duplicate_feature["disabledFeatures"] = json!(
            DISABLED_FEATURES
                .into_iter()
                .chain(["missions"])
                .collect::<Vec<_>>()
        );
        let error = validate_config_value(&duplicate_feature, &data).expect_err("duplicate");
        assert!(error.contains("more than once"), "{error}");

        // Unknown/credential-looking keys are rejected outright.
        let mut extra = base.clone();
        extra["apiKey"] = json!("not-a-credential-placeholder");
        let error = validate_config_value(&extra, &data).expect_err("extra key");
        assert!(error.contains("not part of the Anvil native policy"), "{error}");

        // Unsafe defaults are rejected.
        for (key, value) in [
            ("defaultSubagentContext", json!("fork")),
            ("artifactDir", json!("project")),
            ("worktree", json!(true)),
            ("asyncByDefault", json!(true)),
            ("forceTopLevelAsync", json!(true)),
        ] {
            let mut mutated = base.clone();
            mutated[key] = value;
            let error = validate_config_value(&mutated, &data).expect_err("unsafe value");
            assert!(error.contains(key), "{key}: {error}");
        }

        // Unbounded/timeout/mission/schedule/authority values fail closed.
        for (key, value) in [
            ("globalConcurrencyLimit", json!(0)),
            ("globalConcurrencyLimit", json!(64)),
            ("maxSubagentDepth", json!(5)),
            ("maxSubagentSpawnsPerRun", json!(0)),
            ("maxActiveAsyncRunsPerSession", json!(20)),
            ("timeoutMs", json!(0)),
            ("timeoutMs", json!(u32::MAX as u64 + 1)),
        ] {
            let mut mutated = base.clone();
            mutated[key] = value;
            let error = validate_config_value(&mutated, &data).expect_err("bound");
            assert!(error.contains(key), "{key}: {error}");
        }
        let mut scheduled = base.clone();
        scheduled["scheduledRuns"]["enabled"] = json!(true);
        let error = validate_config_value(&scheduled, &data).expect_err("scheduled");
        assert!(error.contains("scheduledRuns.enabled"), "{error}");
        let mut missions = base.clone();
        missions["missions"]["enabled"] = json!(true);
        let error = validate_config_value(&missions, &data).expect_err("missions");
        assert!(error.contains("missions.enabled"), "{error}");
        let mut authority = base.clone();
        authority["authorityPolicy"]["discardWorktree"] = json!("auto");
        let error = validate_config_value(&authority, &data).expect_err("authority");
        assert!(error.contains("discardWorktree"), "{error}");

        // Paths escaping the isolated root are rejected (project `.pi`, homes).
        for key in [
            "defaultSessionDir",
            "singleRunOutputBaseDir",
            "scheduledRuns.storeRoot",
            "missions.directory",
        ] {
            let mut mutated = base.clone();
            let pointer = format!("/{}", key.replace('.', "/"));
            let target = mutated.pointer_mut(&pointer).expect("pointer");
            *target = json!("/tmp/outside-anvil-native-root/project/.pi");
            let error = validate_config_value(&mutated, &data).expect_err("path escape");
            assert!(error.contains("stay inside") || error.contains("must stay"), "{key}: {error}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn native_launch_is_isolated_from_legacy_and_ambient_extensions() {
        let root = scratch("launch");
        let bundle = fake_bundle(&root);
        let data = root.join("data");
        std::fs::create_dir_all(&data).expect("data");
        prepare_native_state(&data).expect("state");

        let args = native_extension_args(&bundle).expect("args");
        assert!(args.iter().any(|arg| arg == "--no-extensions"));
        assert!(args.iter().any(|arg| arg == "--no-skills"));
        assert!(args.iter().any(|arg| arg == "--no-prompt-templates"));
        assert!(args.iter().any(|arg| arg == "--no-context-files"));
        let entry = bundle.subagents_entry.to_string_lossy().into_owned();
        assert!(args.contains(&entry));
        assert!(args.contains(&"builtin:tool-search".to_string()));
        assert_eq!(args.iter().filter(|arg| *arg == "-e").count(), 2);
        assert!(
            !args.iter().any(|arg| arg.contains("examples/extensions/subagent")),
            "native load must not point at legacy extension source: {args:?}"
        );

        let env = native_environment(&bundle, &data).expect("env");
        let map: std::collections::BTreeMap<String, String> = env.into_iter().collect();
        assert_eq!(
            map.get("PI_CODING_AGENT_DIR").map(PathBuf::from),
            Some(data.join("pi-subagents/agent"))
        );
        assert_eq!(
            map.get("PI_SUBAGENTS_PI_CODING_AGENT_PACKAGE_ROOT").map(PathBuf::from),
            Some(bundle.package_dir.clone())
        );
        assert!(
            map.get("PI_SUBAGENTS_TEMP_ROOT")
                .is_some_and(|path| path.starts_with(&display_path(&data.join("pi-subagents")))),
            "{map:?}"
        );
        assert!(!map.contains_key("ANVIL_WORKER_DIR"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_native_surface_assertions_accept_only_one_expected_subagent() {
        let tools: Vec<String> = EXPECTED_NATIVE_TOOLS.iter().map(|name| name.to_string()).collect();
        assert_native_tool_surface(&tools).expect("expected surface");
        let fields: Vec<String> = EXPECTED_SUBAGENT_FIELDS
            .iter()
            .map(|field| field.to_string())
            .collect();
        assert_native_subagent_schema(&fields).expect("expected schema");
        let commands: Vec<String> = EXPECTED_NATIVE_COMMANDS
            .iter()
            .map(|name| name.to_string())
            .collect();
        assert_native_commands(&commands).expect("expected commands");

        let mut duplicate = tools.clone();
        duplicate.push("subagent".to_string());
        let error = assert_native_tool_surface(&duplicate).expect_err("duplicate");
        assert!(error.contains("exactly one subagent tool"), "{error}");

        let mut legacy_loader = tools.clone();
        legacy_loader.push("subagents_enable".to_string());
        let error = assert_native_tool_surface(&legacy_loader).expect_err("loader");
        assert!(error.contains("subagents_enable"), "{error}");

        let mut ambient = tools.clone();
        ambient.push("background_worker".to_string());
        let error = assert_native_tool_surface(&ambient).expect_err("ambient");
        assert!(error.contains("background_worker"), "{error}");

        let mut workflow = tools.clone();
        workflow.push("subagent_workflow".to_string());
        let error = assert_native_tool_surface(&workflow).expect_err("workflow");
        assert!(error.contains("subagent_workflow"), "{error}");

        let old_shape = vec![
            "agent", "action", "args", "async", "task",
        ]
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
        let error = assert_native_subagent_schema(&old_shape).expect_err("0.90 schema");
        assert!(error.contains("unexpected subagent schema fields"), "{error}");

        let mut leaked_cmd = commands.clone();
        leaked_cmd.push("subagents_enable".to_string());
        let error = assert_native_commands(&leaked_cmd).expect_err("legacy command");
        assert!(error.contains("subagents_enable"), "{error}");
    }

    #[test]
    fn native_execution_stays_blocked_even_with_a_valid_policy() {
        let root = scratch("blocked");
        let data = root.join("data");
        prepare_native_state(&data).expect("state");
        assert!(!native_execution_enabled());
        let reason = execution_block_reason(&data);
        assert!(reason.contains("PI-SUBAGENT-03"), "{reason}");
        assert!(reason.contains("PI-SUBAGENT-04"), "{reason}");
        assert!(reason.contains("legacy"), "{reason}");

        std::fs::write(data.join("pi-subagents/config.json"), b"{\"autoResume\":true}\n")
            .expect("tamper");
        let reason = execution_block_reason(&data);
        assert!(reason.contains("native policy is invalid"), "{reason}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn startup_assertions_require_the_pinned_versions_and_build_isolated_state() {
        let root = scratch("startup");
        let bundle = fake_bundle(&root);
        let data = root.join("data");
        std::fs::create_dir_all(&data).expect("data");
        let summary = startup_check(&bundle, &data).expect("startup check");
        assert!(summary.contains("pi 1.11.0"), "{summary}");
        assert!(summary.contains("pi-subagents 0.91.0"), "{summary}");
        assert!(data.join("pi-subagents/config.json").is_file());

        let mut wrong = bundle.clone();
        wrong.pi_version = "1.8.0".to_string();
        let error = startup_check(&wrong, &data).expect_err("wrong pi version");
        assert!(error.contains("requires bundled Pi 1.11.0"), "{error}");
        let mut wrong = bundle.clone();
        wrong.subagents_version = "0.90.0".to_string();
        let error = startup_check(&wrong, &data).expect_err("wrong extension version");
        assert!(error.contains("pi-subagents 0.91.0"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
