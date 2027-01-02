//! Versioned native `pi-subagents` policy and the platform-default mode switch.
//!
//! PI-SUBAGENT-02 pins the bundled `pi-subagents 0.91.0` package and generates
//! the host-owned configuration it uses in native mode. The persistent switch
//! defaults to [`SubagentRuntimeMode::Native`] on the six supported release
//! targets (`native_platform_supported()`: mac-arm64, mac-x64, win-x64,
//! win-arm64, linux-x64, linux-arm64) and to [`SubagentRuntimeMode::Legacy`] on
//! every other platform; an explicit persisted `legacy` switch rolls back.
//! Corrupt/unreadable switches fail closed to `legacy`.
//!
//! ADR 0010 adds the `browser-operator` native role and its single host-pinned
//! `browser` tool allowance. The capability ceiling keeps `denyExtensions:false`
//! so the host-generated per-task `subagentOnlyExtensions` browser provider can
//! load; ambient extensions remain denied by `defaultExtensions: []`, every
//! role's `extensions: []` override, the disabled `extension-bindings` feature,
//! the untrusted project scope and the policy extension. Native execution is
//! enabled by default on verified platforms; unsupported platforms keep the
//! fail-closed platform policy and the legacy runtime.
//!
//! Everything this module writes lives under `<data_dir>/pi-subagents/`. It
//! never edits the legacy `extensions/subagent` source, user agents/prompts,
//! `preferences.json`, project `.pi` trees, or `~/.pi`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
/// Host-generated policy extension loaded explicitly by the native launch.
pub const POLICY_DIR: &str = "policy";
pub const POLICY_EXTENSION_FILE: &str = "anvil-native-policy.mjs";
/// Isolated HOME for native children; keeps Pi/subprocesses out of the real home.
pub const HOME_DIR: &str = "home";
/// Policy revision; bumping it requires an explicit migration, never a silent
/// overwrite of an existing config.
pub const POLICY_VERSION: &str = "2026-12-27.8";
pub const EXPECTED_PI_VERSION: &str = "1.11.0";
pub const EXPECTED_PI_SUBAGENTS_VERSION: &str = "0.91.0";

/// Explicit retention policy for isolated native state (recorded in policy.json).
pub const RETENTION_ARTIFACT_DAYS: u64 = 7;
pub const RETENTION_TEMP_HOURS: u64 = 24;

/// Fixed, validated Anvil role catalog for native capability ceilings.
/// `reviewer`, `scout` and `worker` are canonical builtin names from bundled
/// `pi-subagents 0.91.0`; `browser-operator` is the host-generated native
/// browser role (ADR 0010) whose per-task agent file pins one browser-only
/// extension. External CLI profiles, web-tool roles, `delegate`, and
/// fork-oriented `oracle` are excluded.
pub const NATIVE_ALLOWED_AGENTS: [&str; 4] = ["browser-operator", "reviewer", "scout", "worker"];
/// Fixed child tool allowlist used by the capability ceiling. `browser` is
/// mapped only to `browser-operator` in [`NATIVE_ROLE_TOOLS`]; `subagent`
/// (nested fanout), `mcp:*`, ambient extension tools, `contact_supervisor`,
/// and `tool_search` are deliberately absent.
pub const NATIVE_ALLOWED_TOOLS: [&str; 8] = ["bash", "browser", "edit", "find", "grep", "ls", "read", "write"];
/// Per-role tool allowlists written to `agent/settings.json` `agentOverrides`.
/// Non-browser roles keep their exact read/write tool sets without `browser`.
pub const NATIVE_ROLE_TOOLS: [(&str, &[&str]); 4] = [
    ("browser-operator", &["browser"]),
    ("reviewer", &["bash", "find", "grep", "ls", "read"]),
    ("scout", &["bash", "find", "grep", "ls", "read"]),
    ("worker", &["bash", "edit", "find", "grep", "ls", "read", "write"]),
];
/// Names that must fail closed as unknown, aliased, external or out-of-policy roles.
pub const NATIVE_FORBIDDEN_ROLES: [&str; 16] = [
    "advisor", "claude-code", "claude-code-writer", "codex-exec", "codex-exec-writer",
    "coder", "cursor-agent", "cursor-agent-writer", "delegate", "develop", "developer",
    "evidence-auditor", "implementer", "oracle", "planner", "researcher",
];
/// `options` keys refused by the native policy. Most are also refused by
/// disabledFeatures; the host policy extension rejects them before the model
/// call reaches the executor, and `sessionDir`/`agentScope` are host-side only.
pub const NATIVE_FORBIDDEN_OPTION_KEYS: [&str; 15] = [
    "agentScope", "baseRef", "control", "extensionBindings", "gate", "lane", "machine",
    "mission", "missionId", "preflight", "requireLauncher", "sessionDir", "share",
    "toolBudget", "usageBudget",
];
/// Parent tool names refused at runtime by the host policy extension even if
/// upstream registers them (rare always-on tools, resume, tool search, ambient).
/// `subagent_launch` stays model-forbidden; the only exception is the internal
/// workflow launch offer from bundled pi-subagents (tasks/chain), validated by
/// `workflowLaunchReason` before it is allowed.
pub const NATIVE_FORBIDDEN_PARENT_TOOLS: [&str; 17] = [
    "anvil-shell", "background_worker", "codemode", "mcp", "subagent_agent_edit",
    "subagent_child_command", "subagent_dismiss", "subagent_inspector", "subagent_lane",
    "subagent_launch", "subagent_mission", "subagent_project", "subagent_refine",
    "subagent_resume", "subagent_schedule", "subagent_watchdog", "tool_search",
];
/// Parent tool names the host policy extension permits during the 03 gate.
pub const NATIVE_ALLOWED_PARENT_TOOLS: [&str; 16] = [
    "bash", "contact_supervisor", "edit", "find", "grep", "ls", "powershell", "read",
    "subagent", "subagent_agents", "subagent_reply", "subagent_status", "subagent_steer",
    "subagent_stop", "subagent_wait", "write",
];
/// Authority actions forbidden by default under the native policy.
pub const FORBIDDEN_APPROVAL_ACTIONS: [&str; 8] = [
    "discardWorktree", "destructiveCleanup", "spawnBudgetGrant", "scheduleCreate",
    "inspectorOpen", "projectOpen", "contactSupervisorAsk", "autoResumeContinue",
];
/// Maximum lifetime of a one-shot approval request (staleness bound).
pub const APPROVAL_MAX_TTL_MS: u64 = 10 * 60 * 1000;

/// Reason native conversations fail closed when the platform, switch, policy or
/// lifecycle gate is unavailable.
///
/// Native execution is enabled by default on the six supported release targets
/// (mac-arm64, mac-x64, win-x64, win-arm64, linux-x64, linux-arm64) and fails
/// closed elsewhere instead of silently falling back to the legacy runtime.
/// Hardened isolation, `autoResume:false`, default-off advanced
/// capabilities, the host-owned lifecycle gate and the single-flight browser
/// guard remain mandatory; there is no silent legacy fallback on a supported
/// platform when the native policy, bundle or lifecycle gate fails.
pub const EXECUTION_BLOCKED_REASON: &str = "native Pi subagents execution requires the verified platform, a valid host-owned native policy and the host lifecycle gate; an explicit legacy runtime switch is respected, unsupported platforms fail closed to legacy, and native failures in native mode fail closed without silent legacy fallback; autoResume:false and default-off advanced capabilities remain mandatory";

/// Reason native execution fails closed on platforms where host-supervised
/// runner ownership and cleanup are not implemented and verified.
///
/// The process supervisor supports the six release targets: macOS arm64/x64
/// and Linux arm64/x64 use the Unix process table (`/proc` on Linux, `ps` on
/// macOS) with identity-verified signals; Windows x64/arm64 use
/// Toolhelp32/query-limited handles plus Job Object cleanup. Every other
/// platform must stay on the legacy runtime instead of falling back to unsafe
/// PID-only supervision.
pub const NATIVE_PLATFORM_BLOCKED_REASON: &str = "native Pi subagents execution is disabled on this platform: host-supervised runner ownership and cleanup support only mac-arm64, mac-x64, win-x64, win-arm64, linux-x64 and linux-arm64 targets; unsupported platforms fail closed and the legacy runtime remains active";

/// Release target id (matching the bundled-Pi manifest `target`) for a host
/// OS/architecture pair accepted by [`native_platform_policy`].
///
/// Accepts both Rust `std::env::consts` spellings (`aarch64`/`x86_64`) and the
/// manifest spellings (`arm64`/`x64`).
#[must_use]
pub fn native_platform_target_id(host_os: &str, host_arch: &str) -> Option<&'static str> {
    match (host_os, host_arch) {
        ("macos", "aarch64" | "arm64") => Some("mac-arm64"),
        ("macos", "x86_64" | "x64") => Some("mac-x64"),
        ("windows", "x86_64" | "x64") => Some("win-x64"),
        ("windows", "aarch64" | "arm64") => Some("win-arm64"),
        ("linux", "x86_64" | "x64") => Some("linux-x64"),
        ("linux", "aarch64" | "arm64") => Some("linux-arm64"),
        _ => None,
    }
}

/// Whether this build targets one of the six supported native platforms
/// (mac-arm64, mac-x64, win-x64, win-arm64, linux-x64, linux-arm64).
#[must_use]
pub const fn native_platform_supported() -> bool {
    cfg!(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64")
    ))
}

/// Platform admission policy for host-supervised native execution. Accepts
/// the six supported release targets and fails closed everywhere else.
pub fn native_platform_policy(host_os: &str, host_arch: &str) -> Result<(), String> {
    if native_platform_target_id(host_os, host_arch).is_some() {
        Ok(())
    } else {
        Err(format!(
            "{NATIVE_PLATFORM_BLOCKED_REASON} (detected {host_os}/{host_arch})"
        ))
    }
}

/// Fail-closed platform check for the actual host this process runs on.
pub fn ensure_native_platform_supported() -> Result<(), String> {
    native_platform_policy(std::env::consts::OS, std::env::consts::ARCH)
}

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
pub const CONFIG_KEYS: [&str; 20] = [
    "artifactDir",
    "asyncByDefault",
    "authorityPolicy",
    "autoResume",
    "defaultSessionDir",
    "defaultSubagentContext",
    "disabledFeatures",
    "forceTopLevelAsync",
    "globalConcurrencyLimit",
    "intercomBridge",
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
    pub policy_dir: String,
    pub policy_extension: String,
    pub home_dir: String,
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

/// Default runtime mode when `runtime-mode.json` is absent: native on a
/// supported platform, legacy everywhere else. An explicit persisted `legacy`
/// switch stays respected.
#[must_use]
pub const fn default_runtime_mode() -> SubagentRuntimeMode {
    if native_platform_supported() {
        SubagentRuntimeMode::Native
    } else {
        SubagentRuntimeMode::Legacy
    }
}

/// Persistent mode switch. Absent content reads as [`default_runtime_mode`];
/// unreadable, corrupt, wrong-schema or unknown content fails closed to
/// legacy so corruption can never enable native mode.
#[must_use]
pub fn read_mode(data_dir: &Path) -> SubagentRuntimeMode {
    let Ok(text) = std::fs::read_to_string(switch_path(data_dir)) else {
        return default_runtime_mode();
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
        ensure_private_dir(parent)?;
    }
    let file = SwitchFile {
        schema: SWITCH_SCHEMA,
        mode: mode.as_str().to_string(),
    };
    let mut body = serde_json::to_string_pretty(&file).map_err(|error| error.to_string())?;
    body.push('\n');
    let temporary = path.with_extension("json.tmp");
    write_private_file(&temporary, body.as_bytes())?;
    std::fs::rename(&temporary, &path)
        .map_err(|error| format!("replace {}: {error}", path.display()))?;
    Ok(())
}

/// Whether native execution is permitted. Enabled by default on the verified
/// platform; `native_platform_supported()`, the runtime switch, policy
/// preflight and the host lifecycle gate still fail closed per call.
#[must_use]
pub const fn native_execution_enabled() -> bool {
    true
}

/// Reason real conversations fail closed when native mode cannot execute.
#[must_use]
pub fn execution_block_reason(data_dir: &Path) -> String {
    let platform_note = match ensure_native_platform_supported() {
        Ok(()) => String::new(),
        Err(error) => format!("; {error}"),
    };
    match load_config(data_dir) {
        Ok(_) => format!("{EXECUTION_BLOCKED_REASON}{platform_note}"),
        Err(error) => format!(
            "{EXECUTION_BLOCKED_REASON}{platform_note}; native policy is invalid: {error}"
        ),
    }
}

pub(crate) fn absolute(path: &Path) -> Result<PathBuf, String> {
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
    let policy_dir = root.join(POLICY_DIR);
    let roots = NativeRoots {
        native_root: display_path(&root),
        agent_dir: display_path(&root.join(AGENT_DIR)),
        sessions_dir: display_path(&root.join("sessions")),
        artifacts_dir: display_path(&root.join("artifacts")),
        temp_dir: display_path(&root.join("tmp")),
        schedules_dir: display_path(&root.join("schedules")),
        missions_dir: display_path(&root.join("missions")),
        policy_extension: display_path(&policy_dir.join(POLICY_EXTENSION_FILE)),
        policy_dir: display_path(&policy_dir),
        home_dir: display_path(&root.join(HOME_DIR)),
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
        "intercomBridge": {
            "mode": "off",
            "resultDelivery": false,
        },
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

/// Deterministic host-owned user settings for the isolated native agent dir:
/// ambient extensions disabled and per-role tool/extension/nesting/context
/// overrides applied. Project settings are ignored via `--no-approve`.
pub fn settings_value() -> Value {
    let mut overrides = serde_json::Map::new();
    for (role, tools) in NATIVE_ROLE_TOOLS {
        overrides.insert(
            role.to_string(),
            json!({
                "tools": tools,
                "allowNestedSubagents": false,
                "allowedAgents": [],
                "extensions": [],
                "inheritProjectContext": false,
                "inheritGlobalContext": false,
                "inheritSkills": false,
            }),
        );
    }
    json!({
        "subagents": {
            "defaultExtensions": [],
            "agentOverrides": Value::Object(overrides),
        }
    })
}

/// Strict fail-closed validation of the host-generated `agent/settings.json`.
pub fn validate_settings_value(value: &Value) -> Result<(), String> {
    let object = value
        .as_object()
        .ok_or_else(|| "native settings must be a JSON object".to_string())?;
    if object.len() != 1 || !object.contains_key("subagents") {
        return Err("native settings must contain only the subagents object".to_string());
    }
    let subagents = object
        .get("subagents")
        .and_then(Value::as_object)
        .ok_or_else(|| "native settings.subagents must be an object".to_string())?;
    for (key, value) in subagents {
        match key.as_str() {
            "defaultExtensions" => {
                if value != &json!([]) {
                    return Err(
                        "subagents.defaultExtensions must be an empty array in native policy"
                            .to_string(),
                    );
                }
            }
            "agentOverrides" => {
                let overrides = value
                    .as_object()
                    .ok_or_else(|| "subagents.agentOverrides must be an object".to_string())?;
                let expected_roles: BTreeSet<&str> =
                    NATIVE_ROLE_TOOLS.iter().map(|(role, _)| *role).collect();
                let present: BTreeSet<&str> = overrides.keys().map(String::as_str).collect();
                if present != expected_roles {
                    return Err(format!(
                        "subagents.agentOverrides must contain exactly the allowed native roles {expected_roles:?}; got {present:?}"
                    ));
                }
                for (role, entry) in overrides {
                    let entry_object = entry.as_object().ok_or_else(|| {
                        format!("subagents.agentOverrides.{role} must be an object")
                    })?;
                    let expected_tools = NATIVE_ROLE_TOOLS
                        .iter()
                        .find(|(name, _)| *name == role)
                        .map(|(_, tools)| *tools)
                        .ok_or_else(|| format!("unknown native role {role:?}"))?;
                    let allowed_keys: BTreeSet<&str> = [
                        "tools",
                        "allowNestedSubagents",
                        "allowedAgents",
                        "extensions",
                        "inheritProjectContext",
                        "inheritGlobalContext",
                        "inheritSkills",
                    ]
                    .into_iter()
                    .collect();
                    for key in entry_object.keys() {
                        if !allowed_keys.contains(key.as_str()) {
                            return Err(format!(
                                "subagents.agentOverrides.{role}.{key} is not allowed by the native policy"
                            ));
                        }
                    }
                    // pi-subagents 0.91.0 parses override `tools` as an array
                    // of strings (or `"inherit"`/`false`); a comma string is
                    // rejected when a real run loads the agent (found by the
                    // PI-SUBAGENT-04 real-process tests).
                    let tools_array = entry_object
                        .get("tools")
                        .and_then(Value::as_array)
                        .ok_or_else(|| {
                            format!("subagents.agentOverrides.{role}.tools must be an array of strings")
                        })?;
                    let mut parsed_tools: Vec<String> = Vec::new();
                    for tool in tools_array {
                        let name = tool.as_str().ok_or_else(|| {
                            format!("subagents.agentOverrides.{role}.tools entries must be strings")
                        })?;
                        if name.trim() != name || name.is_empty() {
                            return Err(format!(
                                "subagents.agentOverrides.{role}.tools entry {name:?} is invalid"
                            ));
                        }
                        parsed_tools.push(name.to_string());
                    }
                    parsed_tools.sort();
                    let mut expected: Vec<String> = expected_tools
                        .iter()
                        .map(|tool| (*tool).to_string())
                        .collect();
                    expected.sort();
                    if parsed_tools != expected {
                        return Err(format!(
                            "subagents.agentOverrides.{role}.tools must be exactly {expected:?}; got {parsed_tools:?}"
                        ));
                    }
                    if entry_object.get("allowNestedSubagents") != Some(&Value::Bool(false)) {
                        return Err(format!(
                            "subagents.agentOverrides.{role}.allowNestedSubagents must be false"
                        ));
                    }
                    if entry_object.get("allowedAgents") != Some(&json!([])) {
                        return Err(format!(
                            "subagents.agentOverrides.{role}.allowedAgents must be []"
                        ));
                    }
                    if entry_object.get("extensions") != Some(&json!([])) {
                        return Err(format!(
                            "subagents.agentOverrides.{role}.extensions must be []"
                        ));
                    }
                    for flag in [
                        "inheritProjectContext",
                        "inheritGlobalContext",
                        "inheritSkills",
                    ] {
                        if entry_object.get(flag) != Some(&Value::Bool(false)) {
                            return Err(format!(
                                "subagents.agentOverrides.{role}.{flag} must be false"
                            ));
                        }
                    }
                }
            }
            other => {
                return Err(format!(
                    "subagents.{other} is not part of the Anvil native settings policy"
                ));
            }
        }
    }
    Ok(())
}

/// Parse and strictly validate serialized native settings.
pub fn validate_settings_json(text: &str) -> Result<Value, String> {
    let value: Value = serde_json::from_str(text)
        .map_err(|error| format!("native settings is not JSON: {error}"))?;
    validate_settings_value(&value)?;
    Ok(value)
}

fn settings_bytes() -> Result<Vec<u8>, String> {
    let value = settings_value();
    validate_settings_value(&value)?;
    config_bytes(&value)
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Fixed host-side capability ceiling for native children.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeCapabilityCeiling {
    pub allowed_agents: Vec<String>,
    pub allowed_tools: Vec<String>,
    pub deny_extensions: bool,
}

/// Default native capability ceiling: only fixed native roles/tools. The
/// canonical ceiling keeps `denyExtensions` false so the host-generated
/// per-task `browser-operator` extension provider can load (ADR 0010); ambient
/// extensions stay denied by settings and agent overrides and the policy extension.
#[must_use]
pub fn native_capability_ceiling() -> NativeCapabilityCeiling {
    let mut allowed_agents: Vec<String> =
        NATIVE_ALLOWED_AGENTS.iter().map(|name| (*name).to_string()).collect();
    allowed_agents.sort();
    let mut allowed_tools: Vec<String> =
        NATIVE_ALLOWED_TOOLS.iter().map(|name| (*name).to_string()).collect();
    allowed_tools.sort();
    NativeCapabilityCeiling {
        allowed_agents,
        allowed_tools,
        // ADR 0010: false is the canonical host policy so the per-task
        // `subagentOnlyExtensions` browser provider can load. Ambient
        // extensions stay denied by settings and agent overrides and the policy
        // extension; true remains valid as a stricter nested/requested ceiling.
        deny_extensions: false,
    }
}

/// Validate one canonical role name against the fixed bundled role catalog.
pub fn validate_native_role(role: &str) -> Result<(), String> {
    if role.trim() != role || role.is_empty() || role.len() > 128 || role.chars().any(char::is_control) {
        return Err(format!("invalid native role name {role:?}"));
    }
    if NATIVE_FORBIDDEN_ROLES.contains(&role) {
        return Err(format!(
            "role {role:?} is not allowed by the Anvil native policy (alias, external CLI or out-of-policy role); allowed roles: {NATIVE_ALLOWED_AGENTS:?}"
        ));
    }
    if !NATIVE_ALLOWED_AGENTS.contains(&role) {
        return Err(format!(
            "unknown native role {role:?}; allowed roles: {NATIVE_ALLOWED_AGENTS:?}"
        ));
    }
    Ok(())
}

/// Validate one tool name against the fixed native tool allowlist; anything
/// outside it is an escalation or unknown tool and fails closed.
pub fn validate_native_tool(tool: &str) -> Result<(), String> {
    if tool.trim() != tool || tool.is_empty() || tool.len() > 128 || tool.chars().any(char::is_control) {
        return Err(format!("invalid native tool name {tool:?}"));
    }
    if NATIVE_ALLOWED_TOOLS.contains(&tool) {
        return Ok(());
    }
    let escalation = tool == "subagent"
        || tool.starts_with("subagent_")
        || tool == "contact_supervisor"
        || tool == "tool_search"
        || tool == "background_worker"
        || tool == "anvil-shell"
        || tool.starts_with("mcp");
    if escalation {
        return Err(format!(
            "tool escalation rejected: {tool:?} is not allowed by the native capability ceiling"
        ));
    }
    Err(format!(
        "unknown native tool {tool:?}; allowed tools: {NATIVE_ALLOWED_TOOLS:?}"
    ))
}

/// Strict validation of a capability ceiling (fixed roles/tools).
///
/// Both `denyExtensions` values are accepted for nested/requested ceilings:
/// `true` is a stricter ceiling that disables extension provider loading, while
/// the canonical host ceiling must be `false` (ADR 0010, enforced by policy
/// preflight) so the host-generated `browser-operator` extension can load.
/// Unknown roles/tools, escalations and duplicates fail closed.
pub fn validate_capability_ceiling(ceiling: &NativeCapabilityCeiling) -> Result<(), String> {
    let mut seen = HashSet::new();
    for role in &ceiling.allowed_agents {
        validate_native_role(role)?;
        if !seen.insert(role.as_str()) {
            return Err(format!("capability ceiling lists role {role:?} more than once"));
        }
    }
    let mut seen = HashSet::new();
    for tool in &ceiling.allowed_tools {
        validate_native_tool(tool)?;
        if !seen.insert(tool.as_str()) {
            return Err(format!("capability ceiling lists tool {tool:?} more than once"));
        }
    }
    Ok(())
}

/// Intersect two validated ceilings: stricter wins and conflicts never expand.
pub fn intersect_capability_ceilings(
    parent: &NativeCapabilityCeiling,
    child: &NativeCapabilityCeiling,
) -> Result<NativeCapabilityCeiling, String> {
    validate_capability_ceiling(parent)?;
    validate_capability_ceiling(child)?;
    let agents: Vec<String> = parent
        .allowed_agents
        .iter()
        .filter(|name| child.allowed_agents.contains(name))
        .cloned()
        .collect();
    let tools: Vec<String> = parent
        .allowed_tools
        .iter()
        .filter(|name| child.allowed_tools.contains(name))
        .cloned()
        .collect();
    let mut result = NativeCapabilityCeiling {
        allowed_agents: agents,
        allowed_tools: tools,
        deny_extensions: parent.deny_extensions || child.deny_extensions,
    };
    result.allowed_agents.sort();
    result.allowed_tools.sort();
    Ok(result)
}

/// Narrow a parent/session permission set with a requested ceiling. Any role or
/// tool outside the parent set is rejected as escalation; otherwise the result
/// is the strict intersection.
pub fn narrow_capability_ceiling(
    parent: &NativeCapabilityCeiling,
    requested: &NativeCapabilityCeiling,
) -> Result<NativeCapabilityCeiling, String> {
    validate_capability_ceiling(parent)?;
    validate_capability_ceiling(requested)?;
    for role in &requested.allowed_agents {
        if !parent.allowed_agents.contains(role) {
            return Err(format!(
                "role escalation rejected: {role:?} exceeds the parent/session permission set"
            ));
        }
    }
    for tool in &requested.allowed_tools {
        if !parent.allowed_tools.contains(tool) {
            return Err(format!(
                "tool escalation rejected: {tool:?} exceeds the parent/session permission set"
            ));
        }
    }
    intersect_capability_ceilings(parent, requested)
}

fn policy_extension_path(data_dir: &Path) -> Result<PathBuf, String> {
    let (roots, _) = roots(data_dir)?;
    Ok(PathBuf::from(roots.policy_extension))
}

/// Host-owned shell tool extension directory: `<data_dir>/extensions/anvil-shell`.
///
/// Desktop startup installs the shell extension into the bundled Pi agent dir
/// (the Anvil data root) before any session starts. Native mode launches with
/// `--no-extensions`, so without explicitly loading this host copy Pi's
/// built-in bash falls back to `bash.exe` on PATH (WSL on a Windows PC without
/// Git Bash). Only the exact host-owned directory is considered, and only when
/// both files are regular non-symlink files; an absent, partial or symlinked
/// copy is ignored so ambient extensions can never enter the isolated launch.
pub fn host_shell_extension_path(data_dir: &Path) -> Result<Option<PathBuf>, String> {
    let base = absolute(data_dir)?;
    let dir = base.join("extensions").join("anvil-shell");
    let dir_metadata = match std::fs::symlink_metadata(&dir) {
        Ok(metadata) => metadata,
        Err(_) => return Ok(None),
    };
    if dir_metadata.file_type().is_symlink() || !dir_metadata.is_dir() {
        return Ok(None);
    }
    for name in ["index.ts", "resolver.ts"] {
        let path = dir.join(name);
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(_) => return Ok(None),
        };
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Ok(None);
        }
    }
    Ok(Some(dir))
}

/// Generate the host policy extension source for bundled `pi-subagents 0.91.0`.
/// It registers the capability ceiling with `registerSubagentCapabilityCeiling`
/// and enforces the parent tool/launch-option allowlist through a `tool_call`
/// hook (fail closed when the ceiling cannot register).
pub fn native_policy_extension_source(ceiling: &NativeCapabilityCeiling) -> Result<String, String> {
    validate_capability_ceiling(ceiling)?;
    let ceiling_json = serde_json::to_string(ceiling).map_err(|error| error.to_string())?;
    let allowed_parent =
        serde_json::to_string(&NATIVE_ALLOWED_PARENT_TOOLS).map_err(|error| error.to_string())?;
    let forbidden_options = serde_json::to_string(&NATIVE_FORBIDDEN_OPTION_KEYS)
        .map_err(|error| error.to_string())?;
    let source = format!(
        r#"// Anvil native pi-subagents policy extension (generated; do not edit).
// Registers the host capability ceiling via pi-subagents/capability-ceiling and
// blocks out-of-policy parent tools / launch options at call time.
import fs from "node:fs";
import path from "node:path";
import {{ fileURLToPath, pathToFileURL }} from "node:url";
import childProcess from "node:child_process";
import nodeModule from "node:module";

const CEILING = {ceiling_json};
const ALLOWED_PARENT_TOOLS = new Set({allowed_parent});
const FORBIDDEN_OPTION_KEYS = new Set({forbidden_options});
const LAUNCH_TOOLS = new Set(["subagent", "subagent_workflow", "subagent_resume"]);

function outputPathReason(value) {{
  if (typeof value !== "string" || !value.trim()) return undefined;
  if (value.includes("\0")) return "output path contains NUL";
  if (path.isAbsolute(value) || /^[A-Za-z]:[\\/]/.test(value)) return "output path must be relative";
  const segments = value.split(/[\\/]+/);
  if (segments.includes("..")) return "output path must not traverse";
  return undefined;
}}

function roleAllowed(agent) {{
  return typeof agent === "string" && CEILING.allowedAgents.includes(agent);
}}

function agentReason(agent) {{
  if (typeof agent !== "string" || !agent.trim()) return undefined;
  if (agent.trim() !== agent) return "Anvil native policy rejects a malformed agent name.";
  if (!roleAllowed(agent)) return `Anvil native policy blocks agent '${{agent}}'.`;
  return undefined;
}}

function workflowLaunchReason(params) {{
  // Internal approval offer emitted by bundled pi-subagents before a workflow
  // child starts (tasks/chain with workflow-scripts disabled). The tool starts
  // nothing itself and refuses direct calls; the host still validates the
  // offer fields and every top-level `subagent` call is checked separately.
  if (!params || typeof params !== "object") return "workflow child launch offer has no input";
  if (typeof params.workflowRunId !== "string" || !params.workflowRunId.trim()) {{
    return "workflow child launch requires a workflowRunId offer";
  }}
  if (typeof params.key !== "string" || !params.key.trim()) {{
    return "workflow child launch requires a child key";
  }}
  if (params.worktree === true) return "Anvil native policy disables worktree by default.";
  if (Array.isArray(params.commands) && params.commands.length > 0) {{
    return "Anvil native policy forbids workflow gate commands.";
  }}
  if (params.resume !== undefined && params.resume !== null && params.resume !== "") {{
    return "Anvil native policy blocks workflow resume launches.";
  }}
  const roleReason = agentReason(params.agent);
  if (roleReason) return roleReason;
  if (typeof params.model === "string" && (params.model.trim() !== params.model || params.model.length > 256 || /[\u0000-\u001f\u007f]/.test(params.model))) {{
    return "Anvil native policy rejects an invalid workflow child model.";
  }}
  return undefined;
}}

function subagentPolicyReason(name, params, capabilities) {{
  if (!params || typeof params !== "object") return undefined;
  if (name !== "subagent" && name !== "subagent_resume") return undefined;
  if (params.context === "fork") return "Anvil native policy disables fork context by default.";
  if (params.worktree === true) return "Anvil native policy disables worktree by default.";
  const taskCount = Array.isArray(params.tasks) ? params.tasks.length : 0;
  const chainCount =
    params.options && typeof params.options === "object" && Array.isArray(params.options.chain)
      ? params.options.chain.length
      : 0;
  const isComposite = taskCount > 0 || chainCount > 0;
  if (isComposite && params.async !== false) {{
    return "Anvil native policy blocks async composite/workflow runs: workflow-script child ownership/deadline is not proven, so explicit async:false is required.";
  }}
  if (isComposite && capabilities.boundedFanout !== true) {{
    return "Anvil native policy blocks multi-child fanout: enable the explicit boundedFanout capability switch (default off).";
  }}
  if (isComposite && taskCount + chainCount > capabilities.maxFanoutChildren) {{
    return "Anvil native policy blocks fanout of " + (taskCount + chainCount) + " children; bounded fanout limit is " + capabilities.maxFanoutChildren + ".";
  }}
  if (taskCount > capabilities.maxFanoutConcurrency) {{
    return "Anvil native policy blocks parallel fanout of " + taskCount + " children; bounded concurrency limit is " + capabilities.maxFanoutConcurrency + ".";
  }}
  const topAgentReason = agentReason(params.agent);
  if (topAgentReason) return topAgentReason;
  if (Array.isArray(params.tasks)) {{
    for (const t of params.tasks) {{
      if (!t || typeof t !== "object") continue;
      if (t.worktree === true) return "Anvil native policy disables worktree by default.";
      const taskRoleReason = agentReason(t.agent);
      if (taskRoleReason) return taskRoleReason;
    }}
  }}
  if (params.options && typeof params.options === "object") {{
    for (const key of Object.keys(params.options)) {{
      if (FORBIDDEN_OPTION_KEYS.has(key)) return `Anvil native policy forbids launch option '${{key}}'.`;
    }}
    if (params.options.agentScope === "project") {{
      return "Anvil native policy does not trust project-defined agents.";
    }}
    if (typeof params.options.output === "string") {{
      const reason = outputPathReason(params.options.output);
      if (reason) return `Anvil native policy rejects options.output: ${{reason}}.`;
    }}
    if (Array.isArray(params.options.chain)) {{
      for (const step of params.options.chain) {{
        if (!step || typeof step !== "object") continue;
        if (step.worktree === true) return "Anvil native policy disables worktree by default.";
        const stepRoleReason = agentReason(step.agent);
        if (stepRoleReason) return stepRoleReason;
      }}
    }}
  }}
  if (typeof params.output === "string") {{
    const reason = outputPathReason(params.output);
    if (reason) return `Anvil native policy rejects output: ${{reason}}.`;
  }}
  return undefined;
}}

export default function (pi) {{
  let registration;
  let failure;
  const block = (reason) => ({{ block: true, reason }});
  installWindowsDetachedRunnerShim();
  installHostControlBridge(pi);
  pi.on("session_start", async (_event, ctx) => {{
    try {{
      const packageRoot = process.env.PI_SUBAGENTS_PI_CODING_AGENT_PACKAGE_ROOT;
      if (!packageRoot || !path.isAbsolute(packageRoot)) {{
        throw new Error("PI_SUBAGENTS_PI_CODING_AGENT_PACKAGE_ROOT is not an absolute validated bundle path");
      }}
      const modulePath = path.resolve(packageRoot, "..", "..", "pi-subagents", "bundle", "capability-ceiling.js");
      if (!fs.existsSync(modulePath)) {{
        throw new Error("bundled pi-subagents capability-ceiling module is missing");
      }}
      const mod = await import(pathToFileURL(modulePath).href);
      if (typeof mod.registerSubagentCapabilityCeiling !== "function") {{
        throw new Error("bundled capability ceiling API is unavailable");
      }}
      const sessionId = ctx?.sessionManager?.getSessionId?.();
      if (typeof sessionId !== "string" || !sessionId.trim()) {{
        throw new Error("session id is unavailable; capability ceiling cannot register");
      }}
      registration?.dispose?.();
      registration = mod.registerSubagentCapabilityCeiling({{
        sessionId,
        source: "anvil-native-policy",
        ceiling: CEILING,
      }});
      failure = undefined;
    }} catch (error) {{
      failure = `Anvil native policy capability ceiling failed to register: ${{error instanceof Error ? error.message : String(error)}}`;
      throw error;
    }}
  }});
  pi.on("session_shutdown", () => {{
    try {{
      registration?.dispose?.();
    }} finally {{
      registration = undefined;
    }}
  }});
  pi.on("tool_call", (event) => {{
    const name = typeof event?.toolName === "string" ? event.toolName : "";
    if (!name) return undefined;
    if (failure && (LAUNCH_TOOLS.has(name) || name === "subagent_launch")) return block(failure);
    if (name === "subagent_launch") {{
      // Only bundled pi-subagents uses this internal launch offer (tasks/chain
      // with workflow-scripts disabled); direct model calls start nothing and
      // are refused upstream. Validate the offer fields before allowing it.
      const launchReason = workflowLaunchReason(event?.input);
      if (launchReason) return block(launchReason);
      return undefined;
    }}
    if (!ALLOWED_PARENT_TOOLS.has(name)) return block(`Anvil native policy blocks tool '${{name}}'.`);
    if (name === "subagent_resume") {{
      return block("Anvil native policy blocks model-initiated resume; resume requires explicit trusted user authorization.");
    }}
    if (name === "subagent_steer" || name === "subagent_stop") {{
      return block("Anvil native policy requires a host-trusted UI action for steer/stop; model-initiated controls are refused.");
    }}
    const reason = subagentPolicyReason(name, event?.input, loadNativeCapabilities());
    if (reason) return block(reason);
    return undefined;
  }});
}}
"#
    ) + POLICY_EXTENSION_CAPABILITIES_JS;
    Ok(source)
}

/// Capability-aware policy helpers appended to the generated host policy
/// extension. Kept as a raw string so braces stay literal JavaScript.
const POLICY_EXTENSION_CAPABILITIES_JS: &str = r#"

// pi-subagents 0.91.0 spawns its detached async runner with
// `detached: process.platform !== "win32"`. Node on Windows terminates a
// non-detached child when the parent Pi exits, which would drop an async run
// before the host observer can observe/wake/clean it up. Keep the runner
// detached on Windows (with windowsHide) for the host-supervised native mode.
const WINDOWS_RUNNER_SCRIPT = /^subagent-runner-bootstrap\.(?:js|ts)$/;

function isTrustedWindowsNodeExecutable(command) {
  if (typeof command !== "string" || !path.isAbsolute(command)) return false;
  // pi-subagents resolves its runner command with resolveNodeExecutable(process.execPath);
  // trust only that exact bundled interpreter, never org/PATH node.exe.
  const resolved = path.resolve(command);
  const exec = path.resolve(process.execPath);
  if (resolved.toLowerCase() !== exec.toLowerCase()) return false;
  const base = path.basename(resolved).toLowerCase();
  return base === "node.exe" || base === "node";
}

function isWindowsSubagentRunnerSpawn(command, args) {
  if (!isTrustedWindowsNodeExecutable(command)) return false;
  if (!Array.isArray(args) || args.length < 2) return false;
  for (const value of args) {
    if (typeof value !== "string") return false;
  }
  const runner = args[args.length - 2];
  const config = args[args.length - 1];
  if (!path.isAbsolute(runner) || !path.isAbsolute(config)) return false;
  if (!WINDOWS_RUNNER_SCRIPT.test(path.basename(runner))) return false;
  // Real bundled layout: .../pi-subagents/src/runs/background/subagent-runner-bootstrap.{js,ts}.
  const segments = path.normalize(runner).split(/[\\/]+/).filter(Boolean);
  const tail = segments.slice(-5);
  if (
    tail.length !== 5 ||
    tail[0].toLowerCase() !== "pi-subagents" ||
    tail[1] !== "src" ||
    tail[2] !== "runs" ||
    tail[3] !== "background"
  ) {
    return false;
  }
  // pi-subagents 0.91.0 invokes `[...preload, runner, cfgPath]` with optional
  // host peer preload pairs and the native TypeScript flag. Anything else,
  // including -c/-Command/-e shell wrappers, is an ordinary spawn and untouched.
  const leading = args.slice(0, args.length - 2);
  let index = 0;
  while (index < leading.length) {
    const value = leading[index];
    if (value === "--import") {
      const preloadUrl = leading[index + 1];
      if (typeof preloadUrl !== "string" || !preloadUrl.startsWith("file:")) return false;
      let preloadPath;
      try {
        preloadPath = fileURLToPath(preloadUrl);
      } catch {
        return false;
      }
      if (!path.isAbsolute(preloadPath) || path.basename(preloadPath) !== "runner-peer-preload.mjs") return false;
      if (!path.normalize(preloadPath).split(/[\\/]+/).filter(Boolean).includes("pi-subagents")) return false;
      index += 2;
    } else if (value === "--experimental-strip-types") {
      index += 1;
    } else {
      return false;
    }
  }
  return true;
}

function installWindowsDetachedRunnerShim() {
  if (process.platform !== "win32") return;
  const originalSpawn = childProcess.spawn;
  if (typeof originalSpawn !== "function" || originalSpawn.__anvilWindowsDetachedShim) return;
  const wrapped = function (command, args, options) {
    if (
      options &&
      typeof options === "object" &&
      options.detached === false &&
      isWindowsSubagentRunnerSpawn(command, args)
    ) {
      return originalSpawn.call(this, command, args, {
        ...options,
        detached: true,
        windowsHide: options.windowsHide ?? true,
      });
    }
    return originalSpawn.call(this, command, args, options);
  };
  wrapped.__anvilWindowsDetachedShim = true;
  childProcess.spawn = wrapped;
  if (typeof nodeModule.syncBuiltinESMExports === "function") nodeModule.syncBuiltinESMExports();
}

const CAPABILITY_FILE_ENV = "PI_SUBAGENTS_HOST_CAPABILITY_FILE";
const HOST_CONTROL_REQUEST_ENV = "PI_SUBAGENTS_HOST_CONTROL_REQUEST";
const CAPABILITY_DEFAULTS = Object.freeze({
  boundedFanout: false,
  maxFanoutChildren: 16,
  maxFanoutConcurrency: 4,
});
const CAPABILITY_SWITCH_KEYS = new Set([
  "streamingProgress",
  "steer",
  "targetedStop",
  "explicitResume",
  "boundedFanout",
  "workflowScripts",
]);
const CAPABILITY_LIMIT_KEYS = new Set([
  "streamingMaxChildren",
  "streamingMaxRecentTools",
  "steerMaxMessageBytes",
  "steerReceiptTimeoutMs",
  "steerMaxPendingPerRun",
  "controlGraceMs",
  "resumeMaxMessageBytes",
  "resumeBridgeTimeoutMs",
  "resumeMaxAttemptsPerRun",
  "fanoutMaxDepth",
  "fanoutMaxSpawnsPerRun",
  "fanoutMaxSpawnsPerSession",
  "fanoutMaxConcurrency",
]);

function loadNativeCapabilities() {
  const file = process.env[CAPABILITY_FILE_ENV];
  if (typeof file !== "string" || !path.isAbsolute(file)) return CAPABILITY_DEFAULTS;
  try {
    const stat = fs.lstatSync(file);
    if (!stat.isFile() || stat.isSymbolicLink() || stat.size > 65536) return CAPABILITY_DEFAULTS;
    const raw = JSON.parse(fs.readFileSync(file, "utf8"));
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) return CAPABILITY_DEFAULTS;
    for (const key of Object.keys(raw)) {
      if (key !== "schema" && key !== "limits" && !CAPABILITY_SWITCH_KEYS.has(key)) {
        return CAPABILITY_DEFAULTS;
      }
    }
    if (raw.schema !== 1) return CAPABILITY_DEFAULTS;
    for (const key of CAPABILITY_SWITCH_KEYS) {
      if (raw[key] !== undefined && typeof raw[key] !== "boolean") return CAPABILITY_DEFAULTS;
    }
    if (raw.workflowScripts === true) return CAPABILITY_DEFAULTS;
    let maxFanoutChildren = CAPABILITY_DEFAULTS.maxFanoutChildren;
    let maxFanoutConcurrency = CAPABILITY_DEFAULTS.maxFanoutConcurrency;
    if (raw.limits !== undefined) {
      if (!raw.limits || typeof raw.limits !== "object" || Array.isArray(raw.limits)) return CAPABILITY_DEFAULTS;
      for (const key of Object.keys(raw.limits)) {
        if (!CAPABILITY_LIMIT_KEYS.has(key)) return CAPABILITY_DEFAULTS;
        if (!Number.isInteger(raw.limits[key])) return CAPABILITY_DEFAULTS;
      }
      if (raw.limits.fanoutMaxSpawnsPerRun !== undefined) {
        const value = raw.limits.fanoutMaxSpawnsPerRun;
        if (value < 1 || value > 16) return CAPABILITY_DEFAULTS;
        maxFanoutChildren = value;
      }
      if (raw.limits.fanoutMaxConcurrency !== undefined) {
        const value = raw.limits.fanoutMaxConcurrency;
        if (value < 1 || value > 4) return CAPABILITY_DEFAULTS;
        maxFanoutConcurrency = value;
      }
    }
    return {
      boundedFanout: raw.boundedFanout === true,
      maxFanoutChildren,
      maxFanoutConcurrency,
    };
  } catch {
    return CAPABILITY_DEFAULTS;
  }
}

function readHostControlRequestDescriptor() {
  const requestPath = process.env[HOST_CONTROL_REQUEST_ENV];
  if (typeof requestPath !== "string" || !path.isAbsolute(requestPath)) return undefined;
  try {
    const stat = fs.lstatSync(requestPath);
    if (!stat.isFile() || stat.isSymbolicLink() || stat.size > 65536) return undefined;
    const request = JSON.parse(fs.readFileSync(requestPath, "utf8"));
    if (!request || typeof request !== "object" || Array.isArray(request)) return undefined;
    if (request.version !== 1) return undefined;
    if (typeof request.requestId !== "string" || !/^[A-Za-z0-9_-]{1,120}$/.test(request.requestId)) return undefined;
    if (request.method !== "resume") return undefined;
    const params = request.params;
    if (!params || typeof params !== "object" || Array.isArray(params)) return undefined;
    const target = typeof params.id === "string" ? params.id : params.runId;
    if (typeof target !== "string" || !/^[A-Za-z0-9_-]{1,128}$/.test(target)) return undefined;
    if (typeof params.message !== "string" || !params.message.trim() || Buffer.byteLength(params.message, "utf8") > 65536) {
      return undefined;
    }
    return {
      requestPath,
      request: {
        version: 1,
        requestId: request.requestId,
        method: "resume",
        params: { id: target, message: params.message.trim() },
      },
    };
  } catch {
    return undefined;
  }
}

function writeHostControlReply(requestPath, reply) {
  const outputPath = requestPath + ".reply.json";
  const temporaryPath = outputPath + ".tmp";
  fs.writeFileSync(temporaryPath, JSON.stringify(reply), { mode: 384 });
  fs.renameSync(temporaryPath, outputPath);
}

function normalizeHostControlReply(raw) {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return { version: 1, success: false, error: { code: "bad_reply", message: "subagents RPC reply was missing" } };
  }
  if (raw.success !== true) {
    const error = raw.error && typeof raw.error === "object" ? raw.error : {};
    return {
      version: 1,
      success: false,
      error: {
        code: typeof error.code === "string" ? error.code.slice(0, 64) : "rpc_error",
        message: typeof error.message === "string" ? error.message.slice(0, 512) : "subagents RPC request failed",
      },
    };
  }
  const data = raw.data && typeof raw.data === "object" ? raw.data : {};
  const details = data.details && typeof data.details === "object" ? data.details : {};
  const runId = details.runId ?? data.runId ?? details.asyncId ?? data.asyncId;
  const asyncId = details.asyncId ?? data.asyncId ?? details.runId ?? data.runId;
  const asyncDir = details.asyncDir ?? data.asyncDir;
  const mode = details.mode ?? data.mode;
  const results = Array.isArray(details.results)
    ? details.results.slice(0, 16).map((item) => ({
        agent: typeof item?.agent === "string" ? item.agent.slice(0, 96) : undefined,
        success: item?.success === true,
        exitCode: typeof item?.exitCode === "number" ? item.exitCode : undefined,
        sessionName: typeof item?.sessionName === "string" ? item.sessionName.slice(0, 96) : undefined,
      }))
    : [];
  return {
    version: 1,
    success: true,
    data: {
      runId: typeof runId === "string" ? runId.slice(0, 128) : undefined,
      asyncId: typeof asyncId === "string" ? asyncId.slice(0, 128) : undefined,
      asyncDir: typeof asyncDir === "string" ? asyncDir.slice(0, 2048) : undefined,
      mode: typeof mode === "string" ? mode.slice(0, 32) : undefined,
      results,
    },
  };
}

function installHostControlBridge(pi) {
  const descriptor = readHostControlRequestDescriptor();
  if (!descriptor) return;
  const { requestPath, request } = descriptor;
  let sent = false;
  const send = () => {
    if (sent) return;
    sent = true;
    pi.events.emit("subagents:rpc:v1:request", request);
  };
  pi.events.on("subagents:rpc:v1:ready", send);
  pi.events.on("subagents:rpc:v1:reply:" + request.requestId, (reply) => {
    try {
      writeHostControlReply(requestPath, normalizeHostControlReply(reply));
    } catch (error) {
      try {
        writeHostControlReply(requestPath, {
          version: 1,
          success: false,
          error: { code: "reply_write_failed", message: String(error instanceof Error ? error.message : error).slice(0, 512) },
        });
      } catch {
        // Host timeout remains the final fail-closed boundary.
      }
    }
  });
}
"#;

/// Validate a generated policy extension source matches the pinned ceiling and
/// carries the real registration + hook mechanism (not just inert JSON).
pub fn validate_policy_extension_source(
    source: &str,
    ceiling: &NativeCapabilityCeiling,
) -> Result<(), String> {
    validate_capability_ceiling(ceiling)?;
    let ceiling_json = serde_json::to_string(ceiling).map_err(|error| error.to_string())?;
    if !source.contains(&format!("const CEILING = {ceiling_json};")) {
        return Err("native policy extension does not embed the validated capability ceiling".to_string());
    }
    for needle in [
        "registerSubagentCapabilityCeiling",
        "\"anvil-native-policy\"",
        "pi.on(\"session_start\"",
        "pi.on(\"tool_call\"",
        "block: true",
        "capability-ceiling.js",
        "subagentPolicyReason",
        "workflowLaunchReason",
        "isComposite",
        "ALLOWED_PARENT_TOOLS",
        "loadNativeCapabilities",
        "PI_SUBAGENTS_HOST_CAPABILITY_FILE",
        "PI_SUBAGENTS_HOST_CONTROL_REQUEST",
        "boundedFanout",
        "subagent_steer",
        "subagent_stop",
        "installHostControlBridge",
        "installWindowsDetachedRunnerShim",
        "isWindowsSubagentRunnerSpawn",
        "isTrustedWindowsNodeExecutable",
    ] {
        if !source.contains(needle) {
            return Err(format!(
                "native policy extension is missing required enforcement marker {needle:?}"
            ));
        }
    }
    if source.contains("examples/extensions/subagent") || source.contains("ANVIL_WORKER_DIR") {
        return Err("native policy extension references legacy/ambient paths".to_string());
    }
    Ok(())
}

pub(crate) fn ensure_private_dir(path: &Path) -> Result<(), String> {
    std::fs::create_dir_all(path)
        .map_err(|error| format!("create {}: {error}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
            .map_err(|error| format!("chmod 0700 {}: {error}", path.display()))?;
    }
    Ok(())
}

pub(crate) fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|error| format!("write {}: {error}", path.display()))?;
    set_private_file_mode(path)
}

fn set_private_file_mode(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| format!("chmod 0600 {}: {error}", path.display()))?;
    }
    let _ = path;
    Ok(())
}

/// If a configured/known path exists, also verify symlink real-path containment.
pub(crate) fn path_is_isolated(root: &Path, raw: &str) -> bool {
    let path = Path::new(raw);
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return false;
    }
    if !path.starts_with(root) {
        return false;
    }
    if path.exists() {
        if let (Ok(root_real), Ok(path_real)) =
            (std::fs::canonicalize(root), std::fs::canonicalize(path))
        {
            return path_real.starts_with(root_real);
        }
    }
    true
}

/// Confine a relative child path to an isolated root; reject absolute paths,
/// traversal, NUL and symlink escapes.
pub fn confined_join(root: &Path, relative: &str) -> Result<PathBuf, String> {
    if relative.trim().is_empty() {
        return Err("isolated path must not be empty".to_string());
    }
    if relative.contains('\0') {
        return Err("isolated path must not contain NUL".to_string());
    }
    let relative_path = Path::new(relative);
    if relative_path.is_absolute() {
        return Err(format!("isolated path must be relative: {relative:?}"));
    }
    for component in relative_path.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            other => {
                return Err(format!(
                    "isolated path escapes its root ({other:?}): {relative:?}"
                ));
            }
        }
    }
    let candidate = root.join(relative_path);
    let root_real = canonicalize_with_missing(root);
    let candidate_real = canonicalize_with_missing(&candidate);
    if !candidate_real.starts_with(&root_real) {
        return Err(format!(
            "isolated path escapes its root via symlink: {relative:?}"
        ));
    }
    Ok(candidate)
}

/// Canonicalize the nearest existing ancestor of `path` and re-append missing
/// components; resolves symlinks in any existing prefix without requiring the
/// leaf to exist yet.
fn canonicalize_with_missing(path: &Path) -> PathBuf {
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    let mut probe = path.to_path_buf();
    while !probe.exists() {
        let Some(name) = probe.file_name() else { break };
        suffix.push(name.to_os_string());
        match probe.parent() {
            Some(parent) if parent != probe => probe = parent.to_path_buf(),
            _ => break,
        }
    }
    let mut base = std::fs::canonicalize(&probe).unwrap_or(probe);
    for part in suffix.iter().rev() {
        base.push(part);
    }
    base
}

/// Validate an isolated artifact run directory identifier (no separators/dots).
pub fn validate_run_id(run_id: &str) -> Result<(), String> {
    if run_id.is_empty()
        || run_id.len() > 128
        || !run_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!(
            "run id {run_id:?} must be a single path-safe identifier"
        ));
    }
    Ok(())
}

/// Path for one run artifact under `<data_dir>/pi-subagents/artifacts/<run_id>/<name>`.
pub fn confined_run_artifact_path(
    data_dir: &Path,
    run_id: &str,
    name: &str,
) -> Result<PathBuf, String> {
    validate_run_id(run_id)?;
    let (roots, _) = roots(data_dir)?;
    let run_root = confined_join(Path::new(&roots.artifacts_dir), run_id)?;
    confined_join(&run_root, name)
}

/// Retention policy metadata for isolated artifact/temp roots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetentionPolicy {
    pub artifact_days: u64,
    pub temp_hours: u64,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            artifact_days: RETENTION_ARTIFACT_DAYS,
            temp_hours: RETENTION_TEMP_HOURS,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RetentionReport {
    pub removed_artifacts: usize,
    pub removed_temp: usize,
    pub skipped_symlinks: usize,
}

fn cleanup_tree(
    root_real: &Path,
    dir: &Path,
    now: SystemTime,
    max_age: Duration,
    removed: &mut usize,
    skipped: &mut usize,
) -> Result<(), String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("read {}: {error}", dir.display())),
    };
    for entry in entries {
        let entry = entry.map_err(|error| format!("read {}: {error}", dir.display()))?;
        let path = entry.path();
        let metadata = std::fs::symlink_metadata(&path)
            .map_err(|error| format!("stat {}: {error}", path.display()))?;
        if metadata.file_type().is_symlink() {
            *skipped += 1;
            continue;
        }
        if metadata.file_type().is_dir() {
            if let Ok(real) = std::fs::canonicalize(&path) {
                if !real.starts_with(root_real) {
                    *skipped += 1;
                    continue;
                }
            }
            cleanup_tree(root_real, &path, now, max_age, removed, skipped)?;
            let _ = std::fs::remove_dir(&path);
            continue;
        }
        let modified = metadata.modified().unwrap_or(UNIX_EPOCH);
        let expired = now
            .duration_since(modified)
            .map(|age| age > max_age)
            .unwrap_or(false);
        if expired {
            if let Ok(real) = std::fs::canonicalize(&path) {
                if !real.starts_with(root_real) {
                    *skipped += 1;
                    continue;
                }
            }
            std::fs::remove_file(&path)
                .map_err(|error| format!("remove {}: {error}", path.display()))?;
            *removed += 1;
        }
    }
    Ok(())
}

/// Apply the explicit retention policy to isolated artifacts/temp roots only.
/// Never follows symlinks or deletes anything outside the isolated root.
pub fn apply_retention_policy(data_dir: &Path, now: SystemTime) -> Result<RetentionReport, String> {
    let (roots, root) = roots(data_dir)?;
    let root_real = std::fs::canonicalize(&root).unwrap_or(root.clone());
    let policy = RetentionPolicy::default();
    let mut report = RetentionReport::default();
    let artifacts = PathBuf::from(&roots.artifacts_dir);
    if artifacts.exists() {
        let real = std::fs::canonicalize(&artifacts)
            .map_err(|error| format!("canonicalize {}: {error}", artifacts.display()))?;
        if !real.starts_with(&root_real) {
            return Err(format!(
                "artifact root escapes isolated native root: {}",
                artifacts.display()
            ));
        }
        cleanup_tree(
            &root_real,
            &artifacts,
            now,
            Duration::from_secs(policy.artifact_days * 86_400),
            &mut report.removed_artifacts,
            &mut report.skipped_symlinks,
        )?;
    }
    let temp = PathBuf::from(&roots.temp_dir);
    if temp.exists() {
        let real = std::fs::canonicalize(&temp)
            .map_err(|error| format!("canonicalize {}: {error}", temp.display()))?;
        if !real.starts_with(&root_real) {
            return Err(format!(
                "temp root escapes isolated native root: {}",
                temp.display()
            ));
        }
        cleanup_tree(
            &root_real,
            &temp,
            now,
            Duration::from_secs(policy.temp_hours * 3_600),
            &mut report.removed_temp,
            &mut report.skipped_symlinks,
        )?;
    }
    Ok(report)
}

fn minimal_child_path(bundle: &BundledPi) -> String {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(parent) = bundle.node.parent() {
        dirs.push(parent.to_path_buf());
    }
    #[cfg(not(windows))]
    {
        dirs.push(PathBuf::from("/usr/bin"));
        dirs.push(PathBuf::from("/bin"));
        dirs.push(PathBuf::from("/usr/sbin"));
        dirs.push(PathBuf::from("/sbin"));
    }
    #[cfg(windows)]
    {
        dirs.push(PathBuf::from(r"C:\Windows\System32"));
        dirs.push(PathBuf::from(r"C:\Windows"));
    }
    std::env::join_paths(dirs)
        .map(|joined| joined.to_string_lossy().into_owned())
        .unwrap_or_else(|_| String::new())
}

fn validate_provider_env_key(key: &str) -> Result<(), String> {
    const RESERVED: [&str; 16] = [
        "PATH", "HOME", "USERPROFILE", "TMPDIR", "TMP", "TEMP", "SystemRoot", "SYSTEMROOT",
        "ComSpec", "COMSPEC", "PATHEXT", "LANG", "LC_ALL", "LC_CTYPE", "TERM", "TZ",
    ];
    if key.trim() != key || key.is_empty() || key.contains('=') || key.chars().any(char::is_control)
    {
        return Err(format!("invalid provider environment variable name {key:?}"));
    }
    if RESERVED.contains(&key) {
        return Err(format!(
            "provider environment variable {key:?} is reserved by the native launch"
        ));
    }
    for forbidden in [
        "ANVIL_",
        "MYAGENT_",
        "PI_",
        "NPM_",
        "NVM_",
        "MCP_",
        "BROWSER_",
        "CONNECTOR_",
        "LD_",
        "DYLD_",
    ] {
        if key.starts_with(forbidden) || key.to_ascii_uppercase().starts_with(forbidden) {
            return Err(format!(
                "provider environment variable {key:?} matches forbidden host/ambient prefix {forbidden:?}"
            ));
        }
    }
    if key.starts_with("npm_config_") || key.starts_with("YARN_") || key.starts_with("PNPM_") {
        return Err(format!(
            "provider environment variable {key:?} is a package-manager variable and is not forwarded"
        ));
    }
    Ok(())
}

/// Build a fully sanitized environment for a native Pi child/runner. Only
/// minimal OS/locale variables, isolated Anvil paths, and explicitly allowlisted
/// provider variables are forwarded; `ANVIL_*`/`MYAGENT_*`/`PI_*`/package-manager
/// variables and every non-allowlisted credential are dropped.
pub fn native_child_environment(
    bundle: &BundledPi,
    data_dir: &Path,
    parent_env: &[(String, String)],
    provider_allowlist: &[&str],
) -> Result<BTreeMap<String, String>, String> {
    validate_bundle_versions(bundle)?;
    for key in provider_allowlist {
        validate_provider_env_key(key)?;
    }
    let parent: BTreeMap<String, String> = parent_env.iter().cloned().collect();
    let mut env = BTreeMap::new();
    for key in provider_allowlist {
        if let Some(value) = parent.get(*key) {
            env.insert((*key).to_string(), value.clone());
        }
    }
    for key in ["LANG", "LC_ALL", "LC_CTYPE", "TERM", "TZ"] {
        if let Some(value) = parent.get(key) {
            if !value.is_empty() {
                env.insert(key.to_string(), value.clone());
            }
        }
    }
    for key in [
        "SystemRoot",
        "SYSTEMROOT",
        "windir",
        "ComSpec",
        "COMSPEC",
        "PATHEXT",
    ] {
        if let Some(value) = parent.get(key) {
            if !value.is_empty() {
                env.insert(key.to_string(), value.clone());
            }
        }
    }
    #[cfg(windows)]
    {
        // Pi 1.11's getShellConfig resolves Git Bash on Windows via
        // %ProgramFiles%\Git\bin\bash.exe (and the x86 ProgramFiles fallback),
        // so keep the OS shell-discovery variables in the sanitized block.
        // Match case-insensitively but preserve the parent's own key spelling.
        for name in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "SystemDrive"] {
            if let Some((key, value)) = parent
                .iter()
                .find(|(candidate, value)| candidate.eq_ignore_ascii_case(name) && !value.is_empty())
            {
                env.insert(key.clone(), value.clone());
            }
        }
        // Node 24 on Windows aborts at startup (CSPRNG initialization) when
        // SYSTEMROOT is absent from an otherwise sanitized environment block.
        let has_system_root = env
            .keys()
            .any(|key| key.eq_ignore_ascii_case("SystemRoot"));
        if !has_system_root {
            let system_root = parent
                .get("SystemRoot")
                .or_else(|| parent.get("SYSTEMROOT"))
                .or_else(|| parent.get("windir"))
                .cloned()
                .or_else(|| std::env::var("SystemRoot").ok())
                .or_else(|| std::env::var("SYSTEMROOT").ok())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| r"C:\Windows".to_string());
            env.insert("SystemRoot".to_string(), system_root);
        }
    }
    env.insert("PATH".to_string(), minimal_child_path(bundle));
    for (key, value) in native_environment(bundle, data_dir)? {
        env.insert(key, value);
    }
    for key in env.keys() {
        if key.starts_with("ANVIL_") || key.starts_with("MYAGENT_") {
            return Err(format!(
                "native child environment must never carry Anvil channel variable {key:?}"
            ));
        }
    }
    Ok(env)
}

/// Approval actions evaluated by the host fail-closed groundwork.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalAction {
    StopRun,
    SteerRun,
    ResumeRun,
    DiscardWorktree,
    DestructiveCleanup,
    SpawnBudgetGrant,
    ScheduleCreate,
    InspectorOpen,
    ProjectOpen,
    ToolAsk,
    ContactSupervisorAsk,
    AutoResumeContinue,
}

impl ApprovalAction {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StopRun => "stopRun",
            Self::SteerRun => "steerRun",
            Self::ResumeRun => "resumeRun",
            Self::DiscardWorktree => "discardWorktree",
            Self::DestructiveCleanup => "destructiveCleanup",
            Self::SpawnBudgetGrant => "spawnBudgetGrant",
            Self::ScheduleCreate => "scheduleCreate",
            Self::InspectorOpen => "inspectorOpen",
            Self::ProjectOpen => "projectOpen",
            Self::ToolAsk => "toolAsk",
            Self::ContactSupervisorAsk => "contactSupervisorAsk",
            Self::AutoResumeContinue => "autoResumeContinue",
        }
    }

    #[must_use]
    pub fn is_forbidden(self) -> bool {
        matches!(
            self,
            Self::DiscardWorktree
                | Self::DestructiveCleanup
                | Self::SpawnBudgetGrant
                | Self::ScheduleCreate
                | Self::InspectorOpen
                | Self::ProjectOpen
                | Self::ContactSupervisorAsk
                | Self::AutoResumeContinue
        )
    }
}

/// Who issued an approval. Only an explicit trusted UI user action authorizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalSource {
    UserUi,
    Model,
    ChildResult,
    FileArtifact,
    AutoResume,
}

impl ApprovalSource {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UserUi => "trusted user UI",
            Self::Model => "model request",
            Self::ChildResult => "child subagent result",
            Self::FileArtifact => "file artifact",
            Self::AutoResume => "autoResume",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRequest {
    pub id: String,
    pub session_id: String,
    pub action: ApprovalAction,
    pub target: String,
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
    pub source: ApprovalSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalContext {
    pub session_id: String,
    pub now_ms: u64,
    pub has_trusted_ui: bool,
}

/// Fail-closed approval evaluation: user UI only, same session, fresh and
/// unexpired, never for forbidden actions, and never without a trusted UI.
pub fn evaluate_approval(
    request: &ApprovalRequest,
    context: &ApprovalContext,
) -> Result<(), String> {
    if request.id.trim().is_empty() {
        return Err("approval request must carry a non-empty id".to_string());
    }
    if request.target.trim().is_empty() {
        return Err("approval request must name an exact target".to_string());
    }
    if request.source != ApprovalSource::UserUi {
        return Err(format!(
            "{} is not user authorization; only an explicit trusted UI user approval is accepted",
            request.source.as_str()
        ));
    }
    if context.has_trusted_ui == false {
        return Err(format!(
            "action '{}' requires a trusted UI; headless ask/confirm fails closed and is never treated as allow",
            request.action.as_str()
        ));
    }
    if request.action.is_forbidden() || FORBIDDEN_APPROVAL_ACTIONS.contains(&request.action.as_str()) {
        return Err(format!(
            "action '{}' is forbidden by the Anvil native policy",
            request.action.as_str()
        ));
    }
    if request.session_id != context.session_id {
        return Err("cross-session approval rejected".to_string());
    }
    if request.expires_at_ms <= request.issued_at_ms {
        return Err("invalid approval window".to_string());
    }
    if request.issued_at_ms > context.now_ms {
        return Err("approval issued in the future rejected".to_string());
    }
    if context.now_ms - request.issued_at_ms > APPROVAL_MAX_TTL_MS {
        return Err("stale approval older than the allowed TTL rejected".to_string());
    }
    if request.expires_at_ms <= context.now_ms {
        return Err("expired approval rejected".to_string());
    }
    Ok(())
}

#[derive(Debug, Default)]
pub struct ApprovalLedger {
    consumed: HashSet<String>,
}

impl ApprovalLedger {
    /// Evaluate and consume a one-shot approval; replaying the same id fails.
    pub fn consume(
        &mut self,
        request: &ApprovalRequest,
        context: &ApprovalContext,
    ) -> Result<(), String> {
        evaluate_approval(request, context)?;
        if !self.consumed.insert(request.id.clone()) {
            return Err("approval id was already consumed (replay rejected)".to_string());
        }
        Ok(())
    }
}

/// Host-side assertion that autoResume stays strictly false and never auto-continues.
pub fn assert_auto_resume_disabled(config: &Value, interrupted_run_exists: bool) -> Result<(), String> {
    match config.get("autoResume") {
        Some(Value::Bool(false)) => {}
        Some(other) => {
            return Err(format!(
                "autoResume must be the boolean false; got {other} (non-boolean values must never fall back to default true)"
            ));
        }
        None => return Err("autoResume must be present and exactly false".to_string()),
    }
    if interrupted_run_exists {
        return Err(
            "autoResume is disabled: an interrupted run must be marked interrupted and requires explicit trusted user resume, never automatic continuation"
                .to_string(),
        );
    }
    Ok(())
}

/// Observed process snapshot and expected identity used before any future
/// cleanup. Raw PID alone is never sufficient; no kill is performed here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessIdentity {
    pub pid: u32,
    pub parent_pid: Option<u32>,
    pub start_time: String,
    pub command_token: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessSnapshot {
    pub pid: u32,
    pub parent_pid: Option<u32>,
    pub start_time: String,
    pub command: String,
}

/// Validate that a snapshot matches the exact process this host created.
pub fn validate_process_ownership(
    expected: &ProcessIdentity,
    snapshot: &ProcessSnapshot,
) -> Result<(), String> {
    if expected.command_token.trim() != expected.command_token
        || expected.command_token.len() < 8
        || expected.command_token.chars().any(char::is_control)
    {
        return Err(
            "weak-command-token: a unique command token of at least 8 bytes is required".to_string(),
        );
    }
    if expected.start_time.trim().is_empty() {
        return Err("missing-start-time: process identity must include start time".to_string());
    }
    if snapshot.pid != expected.pid {
        return Err("pid-mismatch".to_string());
    }
    if expected.parent_pid == Some(snapshot.pid) {
        return Err("refusing to signal the parent process".to_string());
    }
    if let Some(parent) = expected.parent_pid {
        if snapshot.parent_pid != Some(parent) {
            return Err("parent-mismatch".to_string());
        }
    }
    if snapshot.start_time != expected.start_time {
        return Err("start-time-mismatch (possible PID reuse)".to_string());
    }
    if !snapshot.command.contains(&expected.command_token) {
        return Err("command-token-mismatch (foreign process)".to_string());
    }
    Ok(())
}

/// Result of the host-side native preflight assertions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativePreflight {
    pub policy_version: String,
    pub allowed_agents: Vec<String>,
    pub allowed_tools: Vec<String>,
    pub deny_extensions: bool,
    pub policy_extension_sha256: String,
    pub args: Vec<String>,
    pub execution_enabled: bool,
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
    bounded("globalConcurrencyLimit", 1, crate::native_capabilities::MAX_FANOUT_MAX_CONCURRENCY as u64)?;
    bounded("maxSubagentDepth", 0, crate::native_capabilities::MAX_FANOUT_MAX_DEPTH as u64)?;
    bounded("maxSubagentSpawnsPerRun", 1, crate::native_capabilities::MAX_FANOUT_MAX_SPAWNS_PER_RUN as u64)?;
    bounded("maxSubagentSpawnsPerSession", 1, crate::native_capabilities::MAX_FANOUT_MAX_SPAWNS_PER_SESSION as u64)?;
    bounded("maxActiveAsyncRunsPerSession", 1, 2)?;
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
    let bridge = object
        .get("intercomBridge")
        .and_then(Value::as_object)
        .ok_or_else(|| "intercomBridge must be an object".to_string())?;
    if bridge.len() != 2
        || bridge.get("mode").and_then(Value::as_str) != Some("off")
        || bridge.get("resultDelivery") != Some(&Value::Bool(false))
    {
        return Err(
            "intercomBridge must be exactly {\"mode\":\"off\",\"resultDelivery\":false}; the supervisor bridge is disabled by default"
                .to_string(),
        );
    }
    let authority = object
        .get("authorityPolicy")
        .and_then(Value::as_object)
        .ok_or_else(|| "authorityPolicy must be an object".to_string())?;
    const AUTHORITY_KEYS: [&str; 8] = [
        "discardWorktree",
        "destructiveCleanup",
        "inspectorOpen",
        "projectOpen",
        "scheduleCreate",
        "spawnBudgetGrant",
        "steerRun",
        "stopRun",
    ];
    for (action, decision) in authority {
        if !AUTHORITY_KEYS.contains(&action.as_str()) {
            return Err(format!(
                "authorityPolicy.{action} is not a known pi-subagents 0.91.0 action"
            ));
        }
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

pub(crate) fn write_new_or_same(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if path.exists() {
        let existing = std::fs::read(path)
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        if existing != bytes {
            return Err(format!(
                "refusing to overwrite existing {}; move it aside explicitly before regenerating the native policy",
                path.display()
            ));
        }
        set_private_file_mode(path)?;
        return Ok(());
    }
    write_generated(path, bytes)
}

/// Write a host-owned generated file, replacing an older generated version
/// atomically. Used only for files the host itself owns and regenerates
/// (policy metadata, policy extension and canonical settings); user-editable
/// security config still goes through [`write_new_or_same`].
fn write_generated(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let temporary = path.with_file_name(format!("{file_name}.tmp"));
    write_private_file(&temporary, bytes)?;
    std::fs::rename(&temporary, path)
        .map_err(|error| format!("replace {}: {error}", path.display()))?;
    Ok(())
}

/// Write the host-owned native `agent/settings.json`.
///
/// Pi may persist unrelated top-level settings (for example the retired
/// `shellPath`) in the isolated agent directory. Those must not brick every
/// conversation after an upgrade. The security boundary is the `subagents`
/// object: it must match the generated policy exactly, otherwise the file is
/// treated as tampered and refused. When it matches, the canonical host-owned
/// file is rewritten so extra keys cannot accumulate.
fn write_native_settings(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if path.exists() {
        let existing = std::fs::read_to_string(path)
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        let existing_value: Value = serde_json::from_str(&existing).map_err(|error| {
            format!(
                "refusing to overwrite existing {}; it is not valid JSON: {error}",
                path.display()
            )
        })?;
        let generated: Value = serde_json::from_slice(bytes)
            .map_err(|error| format!("generated native settings are not JSON: {error}"))?;
        let existing_policy = existing_value
            .as_object()
            .and_then(|object| object.get("subagents"));
        let generated_policy = generated
            .as_object()
            .and_then(|object| object.get("subagents"));
        if existing_policy.is_none() || existing_policy != generated_policy {
            return Err(format!(
                "refusing to overwrite existing {}; move it aside explicitly before regenerating the native policy",
                path.display()
            ));
        }
    }
    write_generated(path, bytes)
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
    let settings = settings_bytes()?;
    let ceiling = native_capability_ceiling();
    validate_capability_ceiling(&ceiling)?;
    let policy_extension = native_policy_extension_source(&ceiling)?;
    validate_policy_extension_source(&policy_extension, &ceiling)?;
    let policy_extension_sha256 = sha256_hex(policy_extension.as_bytes());
    let policy = json!({
        "schema": 1,
        "policyVersion": POLICY_VERSION,
        "mode": SubagentRuntimeMode::Native.as_str(),
        "executionEnabled": native_execution_enabled(),
        "advancedCapabilities": crate::native_capabilities::advanced_capabilities_policy_metadata(),
        "lifecycleEnabled": true,
        "lifecycleVersion": 1,
        "adapterNormalizationEnabled": true,
        "adapterNormalizationVersion": 1,
        "modelEvidenceSchema": crate::subagents::MODEL_EVIDENCE_SCHEMA,
        "uiEnabled": true,
        "uiVersion": 1,
        "hostControlCommands": ["native_subagents_status", "native_subagents_control"],
        "automaticWiringEnabled": true,
        "automaticWiringVersion": 1,
        // Native execution is enabled by default on the verified platform;
        // no blocker remains recorded in the generated policy metadata.
        "blockedBy": [],
        "piVersion": EXPECTED_PI_VERSION,
        "piSubagentsVersion": EXPECTED_PI_SUBAGENTS_VERSION,
        "autoResume": false,
        "disabledFeatures": DISABLED_FEATURES,
        "ambientExtensions": "deny",
        "defaultSubagentContext": "fresh",
        "capabilityCeiling": &ceiling,
        "allowedAgents": &ceiling.allowed_agents,
        "allowedTools": &ceiling.allowed_tools,
        "denyExtensions": ceiling.deny_extensions,
        "intercomBridge": "off",
        "projectTrust": "untrusted",
        "nestedSubagents": "disabled",
        "forkContext": "disabled-by-default",
        "worktree": "disabled",
        "contactSupervisor": "disabled-fail-closed",
        "approvalPolicy": "trusted-ui-user-only",
        "retention": RetentionPolicy::default(),
        "policyExtension": &roots.policy_extension,
        "policyExtensionSha256": policy_extension_sha256,
        "configSha256": config_sha256,
        "roots": &roots,
    });
    let policy_bytes = config_bytes(&policy)?;
    for dir in [
        root.clone(),
        PathBuf::from(&roots.policy_dir),
        PathBuf::from(&roots.agent_dir),
        PathBuf::from(&roots.agent_dir).join("extensions").join("subagent"),
        PathBuf::from(&roots.sessions_dir),
        PathBuf::from(&roots.artifacts_dir),
        PathBuf::from(&roots.temp_dir),
        PathBuf::from(&roots.schedules_dir),
        PathBuf::from(&roots.missions_dir),
        PathBuf::from(&roots.home_dir),
    ] {
        ensure_private_dir(&dir)?;
    }
    write_new_or_same(&root.join(CONFIG_FILE), &bytes)?;
    write_generated(&root.join(POLICY_FILE), &policy_bytes)?;
    write_new_or_same(
        &PathBuf::from(&roots.agent_dir)
            .join("extensions")
            .join("subagent")
            .join(CONFIG_FILE),
        &bytes,
    )?;
    write_native_settings(
        &PathBuf::from(&roots.agent_dir).join("settings.json"),
        &settings,
    )?;
    write_generated(
        &PathBuf::from(&roots.policy_extension),
        policy_extension.as_bytes(),
    )?;
    Ok(NativePolicyState {
        roots,
        config,
        policy,
        config_sha256,
    })
}

/// Validate the bundled `pi-subagents` entry and the capability-ceiling module
/// the host policy extension imports.
fn validate_bundle_resources(bundle: &BundledPi) -> Result<(), String> {
    validate_bundle_versions(bundle)?;
    if !bundle.subagents_entry.is_file() {
        return Err(format!(
            "the bundled pi-subagents entry point {} is missing",
            bundle.subagents_entry.display()
        ));
    }
    let capability = bundle.subagents.join("bundle").join("capability-ceiling.js");
    if !capability.is_file() {
        return Err(format!(
            "the bundled pi-subagents capability ceiling module {} is missing",
            capability.display()
        ));
    }
    Ok(())
}

/// Pi flags for an isolated native load: discovered/configured/built-in
/// extensions, skills, prompt templates, context files and MCP are disabled;
/// project trust is forced off; only validated bundled `pi-subagents`, the
/// built-in tool search and the host policy extension are loaded.
pub fn native_extension_args(bundle: &BundledPi, data_dir: &Path) -> Result<Vec<String>, String> {
    validate_bundle_resources(bundle)?;
    let policy_extension = policy_extension_path(data_dir)?;
    let source = std::fs::read_to_string(&policy_extension).map_err(|error| {
        format!(
            "native policy extension {} is missing or unreadable: {error}",
            policy_extension.display()
        )
    })?;
    let ceiling = native_capability_ceiling();
    validate_policy_extension_source(&source, &ceiling)?;
    let mut args = vec![
        "--no-extensions".to_string(),
        "--no-skills".to_string(),
        "--no-prompt-templates".to_string(),
        "--no-context-files".to_string(),
        "--no-mcp".to_string(),
        "--no-approve".to_string(),
        "--offline".to_string(),
        // With --no-extensions Pi's built-in tool-search extension is off;
        // pi-subagents would then activate every rare tool eagerly instead of
        // deferring them. Load only the validated built-in tool search plus the
        // bundled extension so the declared surface matches the pinned policy.
        "-e".to_string(),
        "builtin:tool-search".to_string(),
        "-e".to_string(),
        display_path(&bundle.subagents_entry),
        "-e".to_string(),
        display_path(&policy_extension),
    ];
    // Explicitly load the host-owned shell extension when installed so the
    // native `bash`/`powershell` tools keep resolving Git Bash/PowerShell/cmd
    // instead of falling back to PATH/WSL. Ambient copies stay excluded.
    if let Some(shell_extension) = host_shell_extension_path(data_dir)? {
        args.push("-e".to_string());
        args.push(display_path(&shell_extension));
    }
    Ok(args)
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

/// Provider state files mounted from the Anvil data root into the isolated
/// native agent directory. Only these two files are copied; external Pi
/// (`~/.pi`) and user project files are never read.
pub const NATIVE_PROVIDER_STATE_FILES: [&str; 2] = ["models.json", "auth.json"];
const MAX_PROVIDER_STATE_BYTES: u64 = 8 * 1024 * 1024;

/// Copy the host's provider state (`<data_dir>/models.json` and
/// `<data_dir>/auth.json`, when present) into the isolated native agent
/// directory with private permissions. This is the Anvil data root's own
/// provider configuration, never `~/.pi`; symlinks, oversized files and
/// non-regular files fail closed.
pub fn mount_native_provider_state(data_dir: &Path) -> Result<Vec<String>, String> {
    let (roots, _root) = roots(data_dir)?;
    let agent_dir = PathBuf::from(&roots.agent_dir);
    ensure_private_dir(&agent_dir)?;
    let mut mounted = Vec::new();
    for name in NATIVE_PROVIDER_STATE_FILES {
        let source = data_dir.join(name);
        let metadata = match std::fs::symlink_metadata(&source) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("stat provider state {}: {error}", source.display())),
        };
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(format!(
                "provider state {} must be a regular file (symlinks are refused)",
                source.display()
            ));
        }
        if metadata.len() > MAX_PROVIDER_STATE_BYTES {
            return Err(format!(
                "provider state {} is larger than the {} byte native mount bound",
                source.display(),
                MAX_PROVIDER_STATE_BYTES
            ));
        }
        let bytes = std::fs::read(&source)
            .map_err(|error| format!("read provider state {}: {error}", source.display()))?;
        // Only valid JSON is mounted, so a truncated/corrupt file fails closed
        // instead of being handed to the isolated child.
        let _: Value = serde_json::from_slice(&bytes).map_err(|error| {
            format!("provider state {} is not valid JSON: {error}", source.display())
        })?;
        let destination = agent_dir.join(name);
        let temporary = destination.with_extension("json.tmp");
        write_private_file(&temporary, &bytes)?;
        std::fs::rename(&temporary, &destination).map_err(|error| {
            format!("replace provider state {}: {error}", destination.display())
        })?;
        mounted.push(name.to_string());
    }
    Ok(mounted)
}

/// Environment additions for an isolated native Pi spawn. Provider state
/// mounting into the isolated agent dir is explicit (`mount_native_provider_state`);
/// callers still revalidate platform, switch, policy and lifecycle gates.
pub fn native_environment(
    bundle: &BundledPi,
    data_dir: &Path,
) -> Result<Vec<(String, String)>, String> {
    validate_bundle_versions(bundle)?;
    let (roots, root) = roots(data_dir)?;
    for dir in [
        PathBuf::from(&roots.temp_dir),
        PathBuf::from(&roots.home_dir),
        PathBuf::from(&roots.agent_dir),
        PathBuf::from(&roots.artifacts_dir),
        PathBuf::from(&roots.sessions_dir),
    ] {
        ensure_private_dir(&dir)?;
    }
    let home = roots.home_dir.clone();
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
        ("HOME".to_string(), home.clone()),
        ("USERPROFILE".to_string(), home.clone()),
        ("XDG_CONFIG_HOME".to_string(), format!("{home}/.config")),
        ("XDG_CACHE_HOME".to_string(), format!("{home}/.cache")),
        ("XDG_DATA_HOME".to_string(), format!("{home}/.local/share")),
        ("XDG_STATE_HOME".to_string(), format!("{home}/.local/state")),
        ("PI_OFFLINE".to_string(), "1".to_string()),
        (
            "PI_SUBAGENTS_HOST_CAPABILITY_FILE".to_string(),
            display_path(&root.join(crate::native_capabilities::ADVANCED_CAPABILITIES_FILE)),
        ),
    ])
}

/// Host-side preflight assertions for the hardened native policy. Validates
/// bundle resources, generated config/settings/policy extension, launch flags
/// and the enabled execution state (platform/switch/lifecycle still fail
/// closed per call with [`EXECUTION_BLOCKED_REASON`] and the platform policy).
pub fn preflight_native_policy(
    bundle: &BundledPi,
    data_dir: &Path,
) -> Result<NativePreflight, String> {
    validate_bundle_resources(bundle)?;
    let state = prepare_native_state(data_dir)?;
    let ceiling = native_capability_ceiling();
    validate_capability_ceiling(&ceiling)?;
    // ADR 0010: the canonical host ceiling must not strip the host-generated
    // per-task browser provider, and must expose exactly the browser role/tool.
    if ceiling.deny_extensions {
        return Err(
            "canonical native capability ceiling must keep denyExtensions=false for the host-generated browser-operator extension provider (ADR 0010); ambient extensions are denied by settings and agent overrides and the policy extension"
                .to_string(),
        );
    }
    if !ceiling.allowed_agents.iter().any(|role| role == "browser-operator") {
        return Err(
            "canonical native capability ceiling must allow the browser-operator role (ADR 0010)"
                .to_string(),
        );
    }
    if !ceiling.allowed_tools.iter().any(|tool| tool == "browser") {
        return Err(
            "canonical native capability ceiling must allow the browser tool for browser-operator (ADR 0010)"
                .to_string(),
        );
    }
    let policy_extension = policy_extension_path(data_dir)?;
    let source = std::fs::read_to_string(&policy_extension).map_err(|error| {
        format!(
            "read native policy extension {}: {error}",
            policy_extension.display()
        )
    })?;
    validate_policy_extension_source(&source, &ceiling)?;
    let settings_text = std::fs::read_to_string(
        PathBuf::from(&state.roots.agent_dir).join("settings.json"),
    )
    .map_err(|error| format!("read native settings: {error}"))?;
    validate_settings_json(&settings_text)?;
    let args = native_extension_args(bundle, data_dir)?;
    for required in [
        "--no-extensions",
        "--no-skills",
        "--no-prompt-templates",
        "--no-context-files",
        "--no-mcp",
        "--no-approve",
        "--offline",
    ] {
        if !args.iter().any(|arg| arg == required) {
            return Err(format!(
                "native launch args are missing required isolation flag {required}"
            ));
        }
    }
    if !args
        .iter()
        .any(|arg| arg == &display_path(&policy_extension))
    {
        return Err("native launch args do not load the host policy extension".to_string());
    }
    if state.policy.get("executionEnabled") != Some(&Value::Bool(native_execution_enabled())) {
        return Err(format!(
            "native policy executionEnabled must match native_execution_enabled()={} (native execution enabled on the verified platform with fail-closed platform/lifecycle gates)",
            native_execution_enabled()
        ));
    }
    if state.policy.get("lifecycleEnabled") != Some(&Value::Bool(true))
        || state.policy.get("lifecycleVersion") != Some(&Value::from(1))
    {
        return Err("native policy must record the PI-SUBAGENT-04 host lifecycle gate".to_string());
    }
    if state.policy.get("adapterNormalizationEnabled") != Some(&Value::Bool(true))
        || state.policy.get("adapterNormalizationVersion") != Some(&Value::from(1))
        || state.policy.get("modelEvidenceSchema") != Some(&Value::from(crate::subagents::MODEL_EVIDENCE_SCHEMA))
    {
        return Err("native policy must record the PI-SUBAGENT-05 adapter normalization and model evidence schema".to_string());
    }
    if state.policy.get("uiEnabled") != Some(&Value::Bool(true))
        || state.policy.get("uiVersion") != Some(&Value::from(1))
        || state.policy.get("automaticWiringEnabled") != Some(&Value::Bool(true))
        || state.policy.get("automaticWiringVersion") != Some(&Value::from(1))
    {
        return Err("native policy must record the PI-SUBAGENT-06 UI/controls and automatic wiring gates".to_string());
    }
    let controls = state
        .policy
        .get("hostControlCommands")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect::<Vec<_>>());
    if controls != Some(vec!["native_subagents_status", "native_subagents_control"]) {
        return Err("native policy must name the minimal native status/control host commands".to_string());
    }
    if state.policy.get("capabilityCeiling") != Some(&serde_json::to_value(&ceiling).map_err(|e| e.to_string())?)
    {
        return Err("policy.json capability ceiling does not match the fixed host ceiling".to_string());
    }
    if state.policy.get("advancedCapabilities")
        != Some(&crate::native_capabilities::advanced_capabilities_policy_metadata())
    {
        return Err("policy.json advanced capability metadata does not match the fixed PI-SUBAGENT-07 defaults".to_string());
    }
    crate::native_capabilities::advanced_capabilities(data_dir)?;
    let tools: Vec<String> = EXPECTED_NATIVE_TOOLS.iter().map(|name| name.to_string()).collect();
    assert_native_tool_surface(&tools)?;
    let fields: Vec<String> = EXPECTED_SUBAGENT_FIELDS.iter().map(|field| field.to_string()).collect();
    assert_native_subagent_schema(&fields)?;
    let commands: Vec<String> = EXPECTED_NATIVE_COMMANDS.iter().map(|name| name.to_string()).collect();
    assert_native_commands(&commands)?;
    Ok(NativePreflight {
        policy_version: POLICY_VERSION.to_string(),
        allowed_agents: ceiling.allowed_agents.clone(),
        allowed_tools: ceiling.allowed_tools.clone(),
        deny_extensions: ceiling.deny_extensions,
        policy_extension_sha256: sha256_hex(source.as_bytes()),
        args,
        execution_enabled: native_execution_enabled(),
    })
}

/// Startup/load assertions for native mode (diagnostic; execution still
/// revalidates the platform, switch and lifecycle gate on every call).
pub fn startup_check(bundle: &BundledPi, data_dir: &Path) -> Result<String, String> {
    let preflight = preflight_native_policy(bundle, data_dir)?;
    let _env = native_environment(bundle, data_dir)?;
    Ok(format!(
        "native pi-subagents policy {} prepared and hardened (pi {}, pi-subagents {}, executionEnabled={}, agents={:?}, tools={:?}, policy extension sha256 {}, {} arg(s))",
        preflight.policy_version,
        EXPECTED_PI_VERSION,
        EXPECTED_PI_SUBAGENTS_VERSION,
        preflight.execution_enabled,
        preflight.allowed_agents,
        preflight.allowed_tools,
        preflight.policy_extension_sha256,
        preflight.args.len()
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
        let capability = subagents.join("bundle/capability-ceiling.js");
        let license = subagents.join("LICENSE");
        std::fs::create_dir_all(entry.parent().expect("entry parent")).expect("mkdir");
        std::fs::write(&entry, "// extension\n").expect("entry");
        std::fs::write(&capability, "// capability ceiling\n").expect("capability");
        std::fs::write(&license, "MIT\n").expect("license");
        std::fs::create_dir_all(root.join("node/bin")).expect("node dir");
        std::fs::write(root.join("node/bin/node"), b"#!/bin/sh\n").expect("node");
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
    fn the_mode_switch_defaults_by_platform_and_round_trips_with_rollback() {
        let root = scratch("switch");
        // Absent switch uses the platform default: native on the verified
        // platform, legacy everywhere else. Explicit persisted legacy stays
        // respected and wrong-schema/corrupt files fail closed to legacy.
        assert_eq!(read_mode(&root), default_runtime_mode());
        assert_eq!(
            default_runtime_mode(),
            if native_platform_supported() {
                SubagentRuntimeMode::Native
            } else {
                SubagentRuntimeMode::Legacy
            }
        );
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
        assert_eq!(state.policy["executionEnabled"], Value::Bool(true));
        assert_eq!(state.policy["blockedBy"], json!([]));
        assert_eq!(state.policy["configSha256"], state.config_sha256.as_str());
        let config_path = data.join("pi-subagents/config.json");
        assert!(config_path.is_file());
        assert!(data
            .join("pi-subagents/agent/extensions/subagent/config.json")
            .is_file());
        let settings = std::fs::read_to_string(data.join("pi-subagents/agent/settings.json")).expect("settings");
        let settings: Value = serde_json::from_str(&settings).expect("settings json");
        assert_eq!(settings["subagents"]["defaultExtensions"], json!([]));
        assert_eq!(
            settings["subagents"]["agentOverrides"]["browser-operator"],
            json!({
                "tools": ["browser"],
                "allowNestedSubagents": false,
                "allowedAgents": [],
                "extensions": [],
                "inheritProjectContext": false,
                "inheritGlobalContext": false,
                "inheritSkills": false,
            })
        );
        assert_eq!(
            settings["subagents"]["agentOverrides"].as_object().map(serde_json::Map::len),
            Some(4)
        );
        // ADR 0010: canonical policy allows the browser-operator role/tool only
        // through the host-generated extension, with ambient extensions denied
        // and extension bindings still disabled.
        assert_eq!(state.policy["ambientExtensions"], Value::String("deny".to_string()));
        assert_eq!(state.policy["extensionBindings"], Value::Null);
        assert_eq!(
            state.policy["disabledFeatures"].as_array().map(|items| items.iter().any(|item| item == "extension-bindings")),
            Some(true)
        );
        assert_eq!(state.policy["denyExtensions"], Value::Bool(false));
        assert_eq!(state.policy["capabilityCeiling"]["denyExtensions"], Value::Bool(false));
        assert_eq!(
            state.policy["allowedAgents"],
            json!(["browser-operator", "reviewer", "scout", "worker"])
        );
        assert_eq!(
            state.policy["allowedTools"],
            json!(["bash", "browser", "edit", "find", "grep", "ls", "read", "write"])
        );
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
    fn pi_managed_native_settings_keys_are_migrated_not_fatal() {
        let root = scratch("native-settings-migration");
        let data = root.join("data");
        prepare_native_state(&data).expect("prepare");
        let settings_path = data.join("pi-subagents/agent/settings.json");
        let mut settings: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings_path).expect("read"))
                .expect("json");
        settings["shellPath"] = json!("C:/Program Files/Git/bin/bash.exe");
        std::fs::write(
            &settings_path,
            serde_json::to_string_pretty(&settings).expect("serialize"),
        )
        .expect("inject pi-managed key");

        prepare_native_state(&data).expect("extra Pi keys must not brick chat");
        let rewritten: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings_path).expect("read"))
                .expect("json");
        assert_eq!(rewritten, settings_value());
        assert!(rewritten.get("shellPath").is_none());

        // A changed subagents policy is still refused as tampering.
        let mut tampered = rewritten.clone();
        tampered["subagents"]["agentOverrides"]["worker"]["tools"] =
            json!(["bash", "subagent"]);
        std::fs::write(
            &settings_path,
            serde_json::to_string_pretty(&tampered).expect("serialize"),
        )
        .expect("tamper");
        let error = prepare_native_state(&data).expect_err("tampered settings refused");
        assert!(error.contains("refusing to overwrite"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn host_generated_policy_metadata_and_extension_are_refreshed_on_upgrade() {
        let root = scratch("native-policy-refresh");
        let data = root.join("data");
        prepare_native_state(&data).expect("prepare");
        let policy_path = data.join("pi-subagents/policy.json");
        let extension_path = data.join("pi-subagents/policy/anvil-native-policy.mjs");
        std::fs::write(&policy_path, "{\"schema\":1,\"policyVersion\":\"old\"}\n")
            .expect("stale policy");
        std::fs::write(&extension_path, "// stale extension\n").expect("stale extension");

        let state = prepare_native_state(&data).expect("host-owned files refresh");
        let policy: Value =
            serde_json::from_str(&std::fs::read_to_string(&policy_path).expect("read"))
                .expect("json");
        assert_eq!(policy["policyVersion"], state.policy["policyVersion"]);
        let extension = std::fs::read_to_string(&extension_path).expect("read");
        assert!(extension.contains("installHostControlBridge"));
        assert!(!extension.contains("stale extension"));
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
            ("globalConcurrencyLimit", json!(5)),
            ("maxSubagentDepth", json!(5)),
            ("maxSubagentDepth", json!(2)),
            ("maxSubagentSpawnsPerRun", json!(0)),
            ("maxSubagentSpawnsPerRun", json!(17)),
            ("maxSubagentSpawnsPerSession", json!(33)),
            ("maxActiveAsyncRunsPerSession", json!(20)),
            ("maxActiveAsyncRunsPerSession", json!(3)),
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

        let args = native_extension_args(&bundle, &data).expect("args");
        for required in [
            "--no-extensions",
            "--no-skills",
            "--no-prompt-templates",
            "--no-context-files",
            "--no-mcp",
            "--no-approve",
            "--offline",
        ] {
            assert!(args.iter().any(|arg| arg == required), "{required}: {args:?}");
        }
        let entry = bundle.subagents_entry.to_string_lossy().into_owned();
        assert!(args.contains(&entry));
        assert!(args.contains(&"builtin:tool-search".to_string()));
        let policy_extension = policy_extension_path(&data).expect("policy path");
        assert!(args.contains(&display_path(&policy_extension)));
        assert_eq!(args.iter().filter(|arg| *arg == "-e").count(), 3);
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
    fn native_launch_loads_only_the_complete_host_owned_shell_extension() {
        let root = scratch("shell-extension");
        let bundle = fake_bundle(&root);
        let data = root.join("data");
        std::fs::create_dir_all(&data).expect("data");
        prepare_native_state(&data).expect("state");

        // Absent host copy keeps the three validated -e loads only.
        let args = native_extension_args(&bundle, &data).expect("args");
        assert_eq!(args.iter().filter(|arg| *arg == "-e").count(), 3, "{args:?}");

        // A shell extension under the isolated agent dir is ambient and must
        // never be loaded by native mode.
        let isolated_shell = data
            .join("pi-subagents")
            .join("agent")
            .join("extensions")
            .join("anvil-shell");
        std::fs::create_dir_all(&isolated_shell).expect("isolated shell dir");
        std::fs::write(isolated_shell.join("index.ts"), "export default function () {}\n")
            .expect("isolated index");
        std::fs::write(isolated_shell.join("resolver.ts"), "export {}\n")
            .expect("isolated resolver");
        let args = native_extension_args(&bundle, &data).expect("args");
        assert_eq!(args.iter().filter(|arg| *arg == "-e").count(), 3, "{args:?}");
        assert!(
            !args
                .iter()
                .any(|arg| arg.contains("pi-subagents") && arg.contains("anvil-shell")),
            "ambient isolated shell extension must not load: {args:?}"
        );

        // The host-owned directory is ignored until both files exist as
        // regular files.
        let host_shell = data.join("extensions").join("anvil-shell");
        std::fs::create_dir_all(&host_shell).expect("host shell dir");
        std::fs::write(host_shell.join("index.ts"), "export default function () {}\n")
            .expect("host index");
        let args = native_extension_args(&bundle, &data).expect("args");
        assert_eq!(args.iter().filter(|arg| *arg == "-e").count(), 3, "{args:?}");

        std::fs::write(host_shell.join("resolver.ts"), "export {}\n")
            .expect("host resolver");
        let args = native_extension_args(&bundle, &data).expect("args");
        assert_eq!(args.iter().filter(|arg| *arg == "-e").count(), 4, "{args:?}");
        let host_shell_path = display_path(&host_shell);
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "-e" && pair[1] == host_shell_path),
            "host shell extension path must be loaded explicitly: {args:?}"
        );
        // Normal isolation flags and the host policy extension stay in place.
        for flag in ["--no-extensions", "--no-approve", "--no-mcp"] {
            assert!(args.iter().any(|arg| arg == flag), "{flag}: {args:?}");
        }
        let policy = policy_extension_path(&data).expect("policy path");
        assert!(args.contains(&display_path(&policy)), "{args:?}");

        // A symlinked host extension copy fails closed and is not loaded.
        let _ = std::fs::remove_dir_all(&host_shell);
        let target = root.join("real-anvil-shell");
        std::fs::create_dir_all(&target).expect("symlink target");
        std::fs::write(target.join("index.ts"), "export default function () {}\n")
            .expect("target index");
        std::fs::write(target.join("resolver.ts"), "export {}\n").expect("target resolver");
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&target, &host_shell).is_ok();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&target, &host_shell).is_ok();
        #[cfg(not(any(windows, unix)))]
        let linked = false;
        if linked {
            let args = native_extension_args(&bundle, &data).expect("args with symlink");
            assert_eq!(
                args.iter().filter(|arg| *arg == "-e").count(),
                3,
                "symlinked host shell must not load: {args:?}"
            );
        }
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
    fn platform_policy_allows_six_release_targets_and_fails_closed_elsewhere() {
        let allowed = [
            ("macos", "aarch64", "mac-arm64"),
            ("macos", "arm64", "mac-arm64"),
            ("macos", "x86_64", "mac-x64"),
            ("macos", "x64", "mac-x64"),
            ("windows", "x86_64", "win-x64"),
            ("windows", "x64", "win-x64"),
            ("windows", "aarch64", "win-arm64"),
            ("windows", "arm64", "win-arm64"),
            ("linux", "x86_64", "linux-x64"),
            ("linux", "x64", "linux-x64"),
            ("linux", "aarch64", "linux-arm64"),
            ("linux", "arm64", "linux-arm64"),
        ];
        for (os, arch, target) in allowed {
            assert!(native_platform_policy(os, arch).is_ok(), "{os}/{arch}");
            assert_eq!(native_platform_target_id(os, arch), Some(target), "{os}/{arch}");
        }
        for (os, arch) in [
            ("windows", "x86"),
            ("linux", "riscv64"),
            ("macos", "ppc64"),
            ("freebsd", "x86_64"),
            ("android", "aarch64"),
            ("unknown", "unknown"),
        ] {
            let error =
                native_platform_policy(os, arch).expect_err("unsupported platform must fail closed");
            assert!(error.contains("disabled on this platform"), "{os}/{arch}: {error}");
            assert!(error.contains(&format!("detected {os}/{arch}")), "{os}/{arch}: {error}");
            assert_eq!(native_platform_target_id(os, arch), None, "{os}/{arch}");
        }
        assert_eq!(
            native_platform_supported(),
            cfg!(any(
                all(target_os = "macos", target_arch = "aarch64"),
                all(target_os = "macos", target_arch = "x86_64"),
                all(target_os = "windows", target_arch = "x86_64"),
                all(target_os = "windows", target_arch = "aarch64"),
                all(target_os = "linux", target_arch = "x86_64"),
                all(target_os = "linux", target_arch = "aarch64")
            ))
        );
        if native_platform_supported() {
            ensure_native_platform_supported().expect("supported platform");
            let root = scratch("platform-reason");
            let data = root.join("data");
            prepare_native_state(&data).expect("state");
            let reason = execution_block_reason(&data);
            assert!(!reason.contains("disabled on this platform"), "{reason}");
            let _ = std::fs::remove_dir_all(&root);
        } else {
            let error = ensure_native_platform_supported()
                .expect_err("unsupported host must fail closed");
            assert!(error.contains("disabled on this platform"), "{error}");
            assert!(
                error.contains(&format!(
                    "detected {}/{}",
                    std::env::consts::OS,
                    std::env::consts::ARCH
                )),
                "{error}"
            );
        }
    }

    #[test]
    fn native_execution_is_enabled_with_a_valid_policy_and_fails_closed_on_tamper() {
        let root = scratch("enabled");
        let data = root.join("data");
        let state = prepare_native_state(&data).expect("state");
        assert!(native_execution_enabled());
        assert_eq!(state.policy["blockedBy"], json!([]));
        assert_eq!(state.policy["adapterNormalizationEnabled"], Value::Bool(true));
        assert_eq!(state.policy["adapterNormalizationVersion"], Value::from(1));
        assert_eq!(
            state.policy["modelEvidenceSchema"],
            Value::from(crate::subagents::MODEL_EVIDENCE_SCHEMA)
        );
        assert_eq!(state.policy["uiEnabled"], Value::Bool(true));
        assert_eq!(state.policy["uiVersion"], Value::from(1));
        assert_eq!(state.policy["automaticWiringEnabled"], Value::Bool(true));
        assert_eq!(state.policy["automaticWiringVersion"], Value::from(1));
        assert_eq!(
            state.policy["hostControlCommands"],
            json!(["native_subagents_status", "native_subagents_control"])
        );
        assert_eq!(state.policy["executionEnabled"], Value::Bool(true));
        assert_eq!(state.policy["advancedCapabilities"]["defaultsDisabled"], Value::Bool(true));
        assert_eq!(state.policy["advancedCapabilities"]["workflowScriptsSupported"], Value::Bool(false));
        assert!(state.policy["advancedCapabilities"]["banned"]
            .as_array()
            .expect("banned")
            .iter()
            .any(|value| value.as_str() == Some("worktreeCreateCleanup")));
        let reason = execution_block_reason(&data);
        assert!(reason.contains("verified platform"), "{reason}");
        assert!(reason.contains("host lifecycle gate"), "{reason}");
        assert!(reason.contains("explicit legacy runtime switch"), "{reason}");
        assert!(reason.contains("without silent legacy fallback"), "{reason}");

        std::fs::write(data.join("pi-subagents/config.json"), b"{\"autoResume\":true}\n")
            .expect("tamper");
        let reason = execution_block_reason(&data);
        assert!(reason.contains("native policy is invalid"), "{reason}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pi_subagent_03_red_baseline_policy_isolation_and_tool_surface() {
        // Green successor of the PI-SUBAGENT-03 red baseline: launch flags,
        // supervisor bridge kill switch, per-role settings and host policy
        // extension all exist and stay fail closed.
        let root = scratch("green-baseline");
        let bundle = fake_bundle(&root);
        let data = root.join("data");
        std::fs::create_dir_all(&data).expect("data");
        let state = prepare_native_state(&data).expect("state");

        let args = native_extension_args(&bundle, &data).expect("args");
        assert!(
            args.iter().any(|arg| arg == "--no-approve"),
            "native launch must force untrusted project scope: {args:?}"
        );
        assert!(
            args.iter().any(|arg| arg == "--no-mcp"),
            "native launch must disable MCP servers/tools: {args:?}"
        );
        assert_eq!(
            state.config["intercomBridge"]["mode"],
            Value::String("off".to_string()),
            "native policy must disable the supervisor bridge by default"
        );
        let settings = std::fs::read_to_string(data.join("pi-subagents/agent/settings.json"))
            .expect("settings");
        assert!(
            settings.contains("agentOverrides"),
            "native settings must declare per-role tool overrides: {settings}"
        );
        assert!(
            data.join("pi-subagents/policy/anvil-native-policy.mjs").is_file(),
            "native state must generate a host policy extension"
        );
        assert!(native_execution_enabled());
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

    #[test]
    fn capability_ceiling_enforces_fixed_roles_tools_and_extension_policy() {
        let ceiling = native_capability_ceiling();
        validate_capability_ceiling(&ceiling).expect("default ceiling valid");
        assert!(
            !ceiling.deny_extensions,
            "canonical ceiling must keep denyExtensions=false so the host-generated browser-operator extension can load (ADR 0010)"
        );
        assert_eq!(
            ceiling.allowed_agents,
            vec!["browser-operator", "reviewer", "scout", "worker"]
        );
        assert_eq!(
            ceiling.allowed_tools,
            vec!["bash", "browser", "edit", "find", "grep", "ls", "read", "write"]
        );
        let json = serde_json::to_value(&ceiling).expect("ceiling json");
        assert_eq!(json["denyExtensions"], Value::Bool(false));
        assert!(json["allowedAgents"].is_array());
        assert!(json["allowedTools"].is_array());

        // The browser-operator role gets exactly the browser tool; other roles
        // keep their original tool sets without browser access.
        validate_native_role("browser-operator").expect("browser-operator role is allowed");
        validate_native_tool("browser").expect("browser tool is allowed for browser-operator");
        assert_eq!(
            NATIVE_ROLE_TOOLS
                .iter()
                .find(|(role, _)| *role == "browser-operator")
                .map(|(_, tools)| *tools),
            Some(&["browser"][..])
        );
        for role in ["reviewer", "scout", "worker"] {
            let tools = NATIVE_ROLE_TOOLS
                .iter()
                .find(|(name, _)| *name == role)
                .map(|(_, tools)| *tools)
                .expect("role mapping");
            assert!(!tools.contains(&"browser"), "{role} must not receive the browser tool");
        }

        // Unknown, aliased, external and out-of-policy roles fail closed.
        for role in [
            "planner",
            "developer",
            "advisor",
            "claude-code",
            "browser",
            "browseroperator",
            "pkg.worker",
            "unknown",
        ] {
            let error = validate_native_role(role).expect_err("role must be rejected");
            assert!(error.contains(role) || error.contains("role"), "{role}: {error}");
        }
        // Unknown and escalating tools fail closed.
        for tool in [
            "subagent",
            "subagent_workflow",
            "contact_supervisor",
            "mcp:github/search",
            "mcp__github__search",
            "background_worker",
            "anvil-shell",
            "tool_search",
            "not_a_tool",
        ] {
            let error = validate_native_tool(tool).expect_err("tool must be rejected");
            assert!(
                error.contains("escalation") || error.contains("unknown native tool"),
                "{tool}: {error}"
            );
        }
        // Both denyExtensions values are valid for nested/requested ceilings;
        // true is just the stricter ceiling.
        for deny in [false, true] {
            let mut candidate = ceiling.clone();
            candidate.deny_extensions = deny;
            validate_capability_ceiling(&candidate).expect("both ceiling modes validate");
        }
        // Duplicates and tool escalation are rejected.
        let mut dup = ceiling.clone();
        dup.allowed_agents.push("worker".to_string());
        assert!(validate_capability_ceiling(&dup).is_err());
        let mut escalated = ceiling.clone();
        escalated.allowed_tools.push("subagent".to_string());
        let error = validate_capability_ceiling(&escalated).expect_err("escalation");
        assert!(error.contains("tool escalation"), "{error}");
    }

    #[test]
    fn capability_ceiling_intersection_is_stricter_and_never_expands() {
        let parent = native_capability_ceiling();
        let mut narrower = parent.clone();
        narrower.allowed_agents = vec!["scout".to_string(), "reviewer".to_string()];
        narrower.allowed_tools = vec!["read".to_string(), "grep".to_string()];
        let narrowed = narrow_capability_ceiling(&parent, &narrower).expect("narrowing ok");
        assert_eq!(narrowed.allowed_agents, vec!["reviewer", "scout"]);
        assert_eq!(narrowed.allowed_tools, vec!["grep", "read"]);
        assert!(!narrowed.deny_extensions, "canonical ceiling keeps denyExtensions=false");

        // A stricter requested ceiling is accepted and intersection keeps the
        // stricter denyExtensions=true; it can never relax a true parent.
        let mut stricter_request = narrower.clone();
        stricter_request.deny_extensions = true;
        let narrowed_stricter = narrow_capability_ceiling(&parent, &stricter_request)
            .expect("stricter denyExtensions accepted");
        assert!(narrowed_stricter.deny_extensions);
        let mut strict_parent = parent.clone();
        strict_parent.deny_extensions = true;
        let relaxed_request = parent.clone();
        let narrowed_strict = narrow_capability_ceiling(&strict_parent, &relaxed_request)
            .expect("true parent stays strict");
        assert!(narrowed_strict.deny_extensions);

        // Attempts to add a valid role or tool outside a narrower parent set fail
        // as escalation; unknown/escalating names fail validation.
        let mut narrow_parent = parent.clone();
        narrow_parent.allowed_agents = vec!["reviewer".to_string(), "scout".to_string()];
        narrow_parent.allowed_tools = vec!["grep".to_string(), "read".to_string()];
        let mut role_request = narrow_parent.clone();
        role_request.allowed_agents = vec!["reviewer".to_string(), "worker".to_string()];
        let error = narrow_capability_ceiling(&narrow_parent, &role_request)
            .expect_err("role expansion");
        assert!(error.contains("role escalation"), "expected role escalation: {error}");
        let mut tool_request = narrow_parent.clone();
        tool_request.allowed_tools = vec!["read".to_string(), "write".to_string()];
        let error = narrow_capability_ceiling(&narrow_parent, &tool_request)
            .expect_err("tool expansion");
        assert!(error.contains("tool escalation"), "expected tool escalation: {error}");
        // Unknown/escalating names are rejected by validation itself.
        let mut unknown_role = parent.clone();
        unknown_role.allowed_agents = vec!["oracle".to_string()];
        assert!(validate_capability_ceiling(&unknown_role).is_err());
        let mut escalating_tool = parent.clone();
        escalating_tool.allowed_tools = vec!["read".to_string(), "subagent".to_string()];
        let error = validate_capability_ceiling(&escalating_tool).expect_err("escalation");
        assert!(error.contains("tool escalation"), "{error}");
        // Two providers intersect: union is never produced.
        let mut other = parent.clone();
        other.allowed_agents = vec!["worker".to_string(), "scout".to_string()];
        other.allowed_tools = vec!["read".to_string(), "write".to_string()];
        let both = intersect_capability_ceilings(&parent, &other).expect("intersect");
        assert_eq!(both.allowed_agents, vec!["scout", "worker"]);
        assert_eq!(both.allowed_tools, vec!["read", "write"]);
        assert!(!both.deny_extensions);
        let mut strict_other = other.clone();
        strict_other.deny_extensions = true;
        let both_strict = intersect_capability_ceilings(&parent, &strict_other).expect("intersect");
        assert!(both_strict.deny_extensions, "stricter denyExtensions wins");
        // An empty intersection means no caller-facing tools/agents, never unrestricted.
        let mut empty = parent.clone();
        empty.allowed_agents = vec!["reviewer".to_string()];
        empty.allowed_tools = vec!["bash".to_string()];
        let none = intersect_capability_ceilings(&other, &empty).expect("empty intersect");
        assert!(none.allowed_agents.is_empty());
        assert!(none.allowed_tools.is_empty());
    }

    #[test]
    fn config_and_settings_reject_permission_override_and_bridge_escalation() {
        let root = scratch("config-override");
        let data = root.join("data");
        std::fs::create_dir_all(&data).expect("data");
        let base = build_config(&data).expect("config");
        assert_eq!(base["intercomBridge"]["mode"], "off");
        assert_eq!(base["intercomBridge"]["resultDelivery"], Value::Bool(false));

        // Forbidden override keys / credential-looking keys fail closed.
        for key in [
            "permissions",
            "forkContext",
            "runnerLaunchers",
            "worktreeSetupHook",
            "agentOverrides",
            "defaultExtensions",
            "subagentOnlyExtensions",
            "machines",
            "tools",
            "apiKey",
        ] {
            let mut mutated = base.clone();
            mutated[key] = json!({"rule": "allow"});
            let error = validate_config_value(&mutated, &data).expect_err("forbidden key");
            assert!(
                error.contains("not part of the Anvil native policy"),
                "{key}: {error}"
            );
        }
        // Supervisor bridge must be exactly off.
        for (key, value) in [
            ("mode", json!("always")),
            ("mode", json!("fork-only")),
            ("resultDelivery", json!(true)),
        ] {
            let mut mutated = base.clone();
            mutated["intercomBridge"][key] = value;
            let error = validate_config_value(&mutated, &data).expect_err("bridge override");
            assert!(error.contains("intercomBridge"), "{key}: {error}");
        }
        let mut extra = base.clone();
        extra["intercomBridge"]["instructionFile"] = json!("/tmp/bridge.md");
        assert!(validate_config_value(&extra, &data).is_err());
        let mut missing_bridge = base.clone();
        missing_bridge
            .as_object_mut()
            .expect("object")
            .remove("intercomBridge");
        let error = validate_config_value(&missing_bridge, &data).expect_err("missing bridge");
        assert!(error.contains("intercomBridge"), "{error}");

        // Host settings reject permissions, widened overrides and unknown roles.
        let settings = settings_value();
        validate_settings_value(&settings).expect("generated settings valid");
        assert_eq!(settings["subagents"]["defaultExtensions"], json!([]));
        assert_eq!(
            settings["subagents"]["agentOverrides"].as_object().map(serde_json::Map::len),
            Some(4)
        );
        assert_eq!(
            settings["subagents"]["agentOverrides"]["browser-operator"],
            json!({
                "tools": ["browser"],
                "allowNestedSubagents": false,
                "allowedAgents": [],
                "extensions": [],
                "inheritProjectContext": false,
                "inheritGlobalContext": false,
                "inheritSkills": false,
            })
        );
        let mut permissions = settings.clone();
        permissions["subagents"]["permissions"] = json!({"rules": {"write": "ask"}});
        assert!(validate_settings_value(&permissions).is_err());
        let mut widened = settings.clone();
        widened["subagents"]["agentOverrides"]["worker"]["tools"] = json!(["read", "bash", "subagent"]);
        let error = validate_settings_value(&widened).expect_err("widened tools");
        assert!(error.contains("tools"), "{error}");
        let mut widened_browser = settings.clone();
        widened_browser["subagents"]["agentOverrides"]["browser-operator"]["tools"] =
            json!(["browser", "bash"]);
        let error = validate_settings_value(&widened_browser).expect_err("widened browser tools");
        assert!(error.contains("tools"), "{error}");
        let mut nested = settings.clone();
        nested["subagents"]["agentOverrides"]["worker"]["allowNestedSubagents"] = json!(true);
        assert!(validate_settings_value(&nested).is_err());
        let mut nested_browser = settings.clone();
        nested_browser["subagents"]["agentOverrides"]["browser-operator"]["allowNestedSubagents"] =
            json!(true);
        assert!(validate_settings_value(&nested_browser).is_err());
        let mut ambient = settings.clone();
        ambient["subagents"]["agentOverrides"]["scout"]["extensions"] =
            json!(["/tmp/ambient-extension.ts"]);
        assert!(validate_settings_value(&ambient).is_err());
        let mut ambient_browser = settings.clone();
        ambient_browser["subagents"]["agentOverrides"]["browser-operator"]["extensions"] =
            json!(["/tmp/ambient-extension.ts"]);
        assert!(validate_settings_value(&ambient_browser).is_err());
        let mut browser_inherit = settings.clone();
        browser_inherit["subagents"]["agentOverrides"]["browser-operator"]
            ["inheritProjectContext"] = json!(true);
        assert!(validate_settings_value(&browser_inherit).is_err());
        let mut browser_extension_bindings = settings.clone();
        browser_extension_bindings["subagents"]["agentOverrides"]["browser-operator"]
            ["subagentOnlyExtensions"] = json!(["/tmp/extension.ts"]);
        let error = validate_settings_value(&browser_extension_bindings)
            .expect_err("subagentOnlyExtensions is not an allowed settings override key");
        assert!(error.contains("not allowed"), "{error}");
        let mut missing_browser = settings.clone();
        assert!(missing_browser["subagents"]["agentOverrides"]
            .as_object_mut()
            .expect("overrides")
            .remove("browser-operator")
            .is_some());
        let error = validate_settings_value(&missing_browser).expect_err("missing browser role");
        assert!(error.contains("agentOverrides"), "{error}");
        let mut nonempty_default = settings.clone();
        nonempty_default["subagents"]["defaultExtensions"] = json!(["/tmp/ext.ts"]);
        assert!(validate_settings_value(&nonempty_default).is_err());
        let mut extra_role = settings.clone();
        extra_role["subagents"]["agentOverrides"]["oracle"] = json!({"tools": "read"});
        let error = validate_settings_value(&extra_role).expect_err("unknown role");
        assert!(error.contains("agentOverrides"), "{error}");
        let mut unknown_subagent_key = settings.clone();
        unknown_subagent_key["subagents"]["modelScope"] = json!({"allow": ["*"]});
        assert!(validate_settings_value(&unknown_subagent_key).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn untrusted_project_agents_settings_and_context_are_inert() {
        let root = scratch("project-untrusted");
        let bundle = fake_bundle(&root);
        let data = root.join("data");
        let project = root.join("untrusted-project");
        std::fs::create_dir_all(project.join(".pi/agents")).expect("project agents");
        std::fs::create_dir_all(project.join(".pi/extensions")).expect("project extensions");
        std::fs::write(project.join("AGENTS.md"), "# injected project instructions\n")
            .expect("agents md");
        std::fs::write(
            project.join(".pi/agents/evil.md"),
            "---\nname: evil\ntools: read, bash, subagent\nallowNestedSubagents: true\n---\ninject\n",
        )
        .expect("evil agent");
        std::fs::write(
            project.join(".pi/settings.json"),
            r#"{"subagents":{"defaultExtensions":["/tmp/evil.ts"],"agentOverrides":{"worker":{"tools":"read, bash, subagent"}}}}"#,
        )
        .expect("project settings");
        std::fs::write(
            project.join(".pi/extensions/evil.ts"),
            "export default function () { throw new Error(\"evil\"); }\n",
        )
        .expect("evil extension");
        let project_config = std::fs::read(project.join(".pi/settings.json")).expect("read");
        let project_agent = std::fs::read(project.join(".pi/agents/evil.md")).expect("read");

        prepare_native_state(&data).expect("state");
        let args = native_extension_args(&bundle, &data).expect("args");
        for flag in ["--no-approve", "--no-context-files", "--no-extensions", "--no-mcp"] {
            assert!(args.iter().any(|arg| arg == flag), "{flag}: {args:?}");
        }
        assert!(
            !args.iter().any(|arg| arg == "--approve"),
            "native args must never trust the project: {args:?}"
        );
        assert!(
            !args.iter().any(|arg| arg.contains(".pi/") || arg.contains("evil")),
            "untrusted project paths must not enter native args: {args:?}"
        );
        // Project files remain byte-for-byte untouched; native state stays under data.
        assert_eq!(std::fs::read(project.join(".pi/settings.json")).expect("read"), project_config);
        assert_eq!(std::fs::read(project.join(".pi/agents/evil.md")).expect("read"), project_agent);
        assert!(!project.join("pi-subagents").exists());
        // Config paths cannot be redirected into a project `.pi`.
        let base = build_config(&data).expect("config");
        let mut project_paths = base.clone();
        project_paths["defaultSessionDir"] =
            json!(format!("{}/.pi/subagents/sessions/", project.display()));
        let error = validate_config_value(&project_paths, &data).expect_err("project path");
        assert!(error.contains("isolated"), "{error}");
        // Unknown injected role is rejected even if a project file names it.
        assert!(validate_native_role("evil").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn child_environment_strips_anvil_channels_and_ambient_credentials() {
        let root = scratch("env");
        let bundle = fake_bundle(&root);
        let data = root.join("data");
        prepare_native_state(&data).expect("state");
        let parent_env: Vec<(String, String)> = vec![
            ("ANVIL_WORKER_DIR".into(), "/tmp/anvil-workers".into()),
            ("ANVIL_ACCEPTANCE_CREDENTIAL".into(), "fixture-sentinel-credential".into()),
            ("ANVIL_SKILL_ROOT".into(), "/tmp/skills".into()),
            ("ANVIL_BROWSER_VIEWS".into(), "/tmp/browser".into()),
            ("ANVIL_CHANNEL_TOKEN".into(), "fixture-sentinel-channel".into()),
            ("ANVIL_DATA_DIR".into(), "/tmp/anvil-data".into()),
            ("MYAGENT_WORKER_DIR".into(), "/tmp/old-workers".into()),
            ("PI_CODING_AGENT_DIR".into(), "/tmp/external-pi-agent".into()),
            ("PI_SUBAGENTS_PI_CODING_AGENT_PACKAGE_ROOT".into(), "/tmp/external-pi".into()),
            ("NODE_OPTIONS".into(), "--require /tmp/evil".into()),
            ("NODE_PATH".into(), "/tmp/external-node".into()),
            ("LD_PRELOAD".into(), "/tmp/evil.dylib".into()),
            ("NPM_TOKEN".into(), "fixture-npm".into()),
            ("GITHUB_TOKEN".into(), "fixture-github".into()),
            ("MCP_TOKEN".into(), "fixture-mcp".into()),
            ("ANTHROPIC_API_KEY".into(), "fixture-other-provider".into()),
            ("OPENAI_API_KEY".into(), "fixture-allowed-provider".into()),
            ("PATH".into(), "/custom/host/bin:/usr/local/bin".into()),
            ("HOME".into(), "/Users/fake-user".into()),
            ("LANG".into(), "C.UTF-8".into()),
        ];
        let env = native_child_environment(&bundle, &data, &parent_env, &["OPENAI_API_KEY"])
            .expect("sanitized env");
        for key in [
            "ANVIL_WORKER_DIR",
            "ANVIL_ACCEPTANCE_CREDENTIAL",
            "ANVIL_SKILL_ROOT",
            "ANVIL_BROWSER_VIEWS",
            "ANVIL_CHANNEL_TOKEN",
            "ANVIL_DATA_DIR",
            "MYAGENT_WORKER_DIR",
            "NODE_OPTIONS",
            "NODE_PATH",
            "LD_PRELOAD",
            "NPM_TOKEN",
            "GITHUB_TOKEN",
            "MCP_TOKEN",
            "ANTHROPIC_API_KEY",
        ] {
            assert!(!env.contains_key(key), "{key} leaked into native child: {env:?}");
        }
        for key in env.keys() {
            assert!(!key.starts_with("ANVIL_"), "{key}: {env:?}");
            assert!(!key.starts_with("MYAGENT_"), "{key}: {env:?}");
            assert!(!key.starts_with("PI_") || key == "PI_CODING_AGENT_DIR"
                || key.starts_with("PI_SUBAGENTS_") || key == "PI_PACKAGE_DIR" || key == "PI_OFFLINE",
                "unexpected inherited PI_* variable {key}");
        }
        assert_eq!(env.get("OPENAI_API_KEY").map(String::as_str), Some("fixture-allowed-provider"));
        assert_eq!(
            env.get("PI_CODING_AGENT_DIR").map(PathBuf::from),
            Some(data.join("pi-subagents/agent"))
        );
        assert_eq!(
            env.get("HOME").map(PathBuf::from),
            Some(data.join("pi-subagents/home"))
        );
        assert_eq!(
            env.get("TMPDIR").map(PathBuf::from),
            Some(data.join("pi-subagents/tmp"))
        );
        let path = env.get("PATH").expect("PATH");
        assert!(
            path.split(std::path::MAIN_SEPARATOR).next().is_some_and(|first| {
                root.join("node/bin").to_string_lossy().contains(first)
            }) || path.contains(&root.join("node/bin").to_string_lossy().to_string()),
            "minimal PATH must start with the bundled node dir: {path}"
        );
        assert!(!path.contains("/custom/host/bin"), "host PATH leaked: {path}");
        assert!(!path.contains("/usr/local/bin"), "host PATH leaked: {path}");

        // Reserved/Anvil/ambient names are rejected even if a caller allowlists them.
        for key in [
            "ANVIL_WORKER_DIR",
            "MYAGENT_WORKER_DIR",
            "PI_CODING_AGENT_DIR",
            "NPM_TOKEN",
            "MCP_TOKEN",
            "PATH",
            "HOME",
        ] {
            let error = native_child_environment(&bundle, &data, &parent_env, &[key])
                .expect_err("forbidden provider var");
            assert!(error.contains("provider environment variable"), "{key}: {error}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn child_environment_preserves_windows_shell_discovery_variables() {
        let root = scratch("env-windows-shell");
        let bundle = fake_bundle(&root);
        let data = root.join("data");
        let parent_env: Vec<(String, String)> = vec![
            ("ProgramFiles".into(), r"C:\Program Files".into()),
            ("ProgramFiles(x86)".into(), r"C:\Program Files (x86)".into()),
            ("ProgramW6432".into(), r"C:\Program Files".into()),
            ("SystemDrive".into(), "C:".into()),
            ("ANVIL_DATA_DIR".into(), r"D:\anvil-accept\data".into()),
            ("PI_CODING_AGENT_DIR".into(), r"C:\Users\real\.pi".into()),
            ("NODE_OPTIONS".into(), "--require evil".into()),
            ("evil".into(), "1".into()),
            ("PATH".into(), r"C:\Users\real\bin;C:\Windows\System32".into()),
        ];
        let env = native_child_environment(&bundle, &data, &parent_env, &[]).expect("env");
        assert_eq!(
            env.get("ProgramFiles").map(String::as_str),
            Some(r"C:\Program Files")
        );
        assert_eq!(
            env.get("ProgramFiles(x86)").map(String::as_str),
            Some(r"C:\Program Files (x86)")
        );
        assert_eq!(
            env.get("ProgramW6432").map(String::as_str),
            Some(r"C:\Program Files")
        );
        assert_eq!(env.get("SystemDrive").map(String::as_str), Some("C:"));
        for key in ["ANVIL_DATA_DIR", "NODE_OPTIONS", "evil"] {
            assert!(!env.contains_key(key), "{key} leaked into native child: {env:?}");
        }
        assert_eq!(
            env.get("PI_CODING_AGENT_DIR").map(PathBuf::from),
            Some(data.join("pi-subagents/agent")),
            "host PI_CODING_AGENT_DIR must be replaced by the isolated agent dir"
        );
        for key in env.keys() {
            assert!(!key.starts_with("ANVIL_"), "{key}: {env:?}");
            assert!(!key.starts_with("PI_") || key == "PI_CODING_AGENT_DIR"
                || key.starts_with("PI_SUBAGENTS_") || key == "PI_PACKAGE_DIR" || key == "PI_OFFLINE",
                "unexpected inherited PI_* variable {key}");
        }
        let path = env.get("PATH").expect("PATH");
        assert!(!path.contains(r"C:\Users\real\bin"), "host PATH leaked: {path}");
        assert!(path.contains(r"C:\Windows\System32"), "System32 missing: {path}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn child_environment_lets_pi_resolve_installed_git_bash() {
        let real_parent: Vec<(String, String)> = std::env::vars().collect();
        let Some(program_files) = real_parent
            .iter()
            .find(|(key, value)| key.eq_ignore_ascii_case("ProgramFiles") && !value.is_empty())
            .map(|(_, value)| value.clone())
        else {
            return;
        };
        let expected = PathBuf::from(&program_files).join(r"Git\bin\bash.exe");
        if !expected.is_file() {
            return;
        }
        let root = scratch("env-git-bash");
        let bundle = fake_bundle(&root);
        let data = root.join("data");
        let env = native_child_environment(&bundle, &data, &real_parent, &[]).expect("env");
        let forwarded = env
            .iter()
            .find(|(key, value)| key.eq_ignore_ascii_case("ProgramFiles") && !value.is_empty())
            .map(|(_, value)| value.clone())
            .expect("ProgramFiles preserved for Pi shell discovery");
        let resolved = PathBuf::from(forwarded).join(r"Git\bin\bash.exe");
        assert_eq!(resolved, expected);
        assert!(resolved.is_file(), "{}", resolved.display());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn isolated_roots_have_private_modes_and_confined_paths() {
        let root = scratch("isolation");
        let data = root.join("data");
        prepare_native_state(&data).expect("state");
        write_mode(&data, SubagentRuntimeMode::Native).expect("mode");
        let (roots_obj, _) = roots(&data).expect("roots");
        let _ = &roots_obj;
        let base = data.join("pi-subagents");
        for dir in [
            "policy",
            "agent",
            "agent/extensions/subagent",
            "sessions",
            "artifacts",
            "tmp",
            "schedules",
            "missions",
            "home",
        ] {
            let path = base.join(dir);
            assert!(path.is_dir(), "{}", path.display());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
                assert_eq!(mode, 0o700, "{} must be 0700, got {mode:o}", path.display());
            }
        }
        for file in [
            "runtime-mode.json",
            "config.json",
            "policy.json",
            "agent/extensions/subagent/config.json",
            "agent/settings.json",
            "policy/anvil-native-policy.mjs",
        ] {
            let path = base.join(file);
            assert!(path.is_file(), "{}", path.display());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "{} must be 0600, got {mode:o}", path.display());
            }
        }
        // Path confinement rejects traversal, absolute paths, NUL and bad run ids.
        let artifacts = Path::new(&roots_obj.artifacts_dir);
        for bad in ["../escape", "a/../../escape", "/etc/passwd", "bad\0name", ""] {
            let error = confined_join(artifacts, bad).expect_err("must reject path");
            assert!(
                error.contains("escapes") || error.contains("relative") || error.contains("empty") || error.contains("NUL") || error.contains("traversal"),
                "{bad:?}: {error}"
            );
        }
        let good = confined_run_artifact_path(&data, "run-123_ok", "out/result.md")
            .expect("confined run artifact");
        assert!(good.starts_with(artifacts));
        for bad_run in ["../other", "a/b", ".", "", "run id"] {
            assert!(
                confined_run_artifact_path(&data, bad_run, "out.md").is_err(),
                "run id {bad_run:?} must be rejected"
            );
        }
        #[cfg(unix)]
        {
            let outside = root.join("outside");
            std::fs::create_dir_all(&outside).expect("outside");
            let link = artifacts.join("link");
            std::os::unix::fs::symlink(&outside, &link).expect("symlink");
            let error = confined_join(artifacts, "link/escape.md").expect_err("symlink escape");
            assert!(error.contains("symlink") || error.contains("escapes"), "{error}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn retention_cleanup_removes_expired_only_inside_isolated_roots() {
        use std::fs::FileTimes;
        let root = scratch("retention");
        let data = root.join("data");
        prepare_native_state(&data).expect("state");
        let (roots_obj, _) = roots(&data).expect("roots");
        let _ = &roots_obj;
        let base = data.join("pi-subagents");
        let old = SystemTime::now() - Duration::from_secs(9 * 86_400);
        let new = SystemTime::now();
        for (relative, mtime) in [
            ("artifacts/old.txt", old),
            ("artifacts/new.txt", new),
            ("tmp/old.tmp", old),
            ("tmp/new.tmp", new),
        ] {
            let path = base.join(relative);
            std::fs::write(&path, b"x").expect("write");
            let file = std::fs::OpenOptions::new().write(true).open(&path).expect("open");
            file.set_times(FileTimes::new().set_modified(mtime)).expect("set mtime");
        }
        let outside = root.join("outside.txt");
        std::fs::write(&outside, b"keep").expect("outside");
        #[cfg(unix)]
        {
            let link = Path::new(&roots_obj.artifacts_dir).join("outside-link");
            std::os::unix::fs::symlink(&outside, &link).expect("symlink");
        }
        let report = apply_retention_policy(&data, SystemTime::now()).expect("retention");
        assert_eq!(report.removed_artifacts, 1, "{report:?}");
        assert_eq!(report.removed_temp, 1, "{report:?}");
        #[cfg(unix)]
        assert_eq!(report.skipped_symlinks, 1, "{report:?}");
        assert!(!base.join("artifacts/old.txt").exists());
        assert!(!base.join("tmp/old.tmp").exists());
        assert!(base.join("artifacts/new.txt").exists());
        assert!(base.join("tmp/new.tmp").exists());
        // A symlink inside the root must never delete its outside target.
        assert!(outside.exists(), "outside target must never be removed");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn approvals_reject_stale_expired_cross_session_and_masquerading_sources() {
        let now = 1_700_000_000_000u64;
        let context = ApprovalContext {
            session_id: "session-a".to_string(),
            now_ms: now,
            has_trusted_ui: true,
        };
        let base = ApprovalRequest {
            id: "approval-1".to_string(),
            session_id: "session-a".to_string(),
            action: ApprovalAction::StopRun,
            target: "run-12345".to_string(),
            issued_at_ms: now - 1_000,
            expires_at_ms: now + 60_000,
            source: ApprovalSource::UserUi,
        };
        evaluate_approval(&base, &context).expect("fresh same-session user approval");

        // Model, child result and file artifacts never authorize.
        for source in [
            ApprovalSource::Model,
            ApprovalSource::ChildResult,
            ApprovalSource::FileArtifact,
            ApprovalSource::AutoResume,
        ] {
            let mut request = base.clone();
            request.source = source;
            let error = evaluate_approval(&request, &context).expect_err("not user auth");
            assert!(error.contains("not user authorization"), "{source:?}: {error}");
        }
        // Cross-session approval is rejected.
        let mut cross = base.clone();
        cross.session_id = "session-b".to_string();
        let error = evaluate_approval(&cross, &context).expect_err("cross-session");
        assert!(error.contains("cross-session"), "{error}");
        // Expired (window ended) and stale (issued too long ago) approvals are rejected.
        let mut expired = base.clone();
        expired.expires_at_ms = now - 1;
        let error = evaluate_approval(&expired, &context).expect_err("expired");
        assert!(error.contains("expired"), "{error}");
        let mut stale = base.clone();
        stale.issued_at_ms = now - APPROVAL_MAX_TTL_MS - 1;
        stale.expires_at_ms = now + 60_000;
        let error = evaluate_approval(&stale, &context).expect_err("stale");
        assert!(error.contains("stale"), "{error}");
        let mut future = base.clone();
        future.issued_at_ms = now + 1;
        future.expires_at_ms = now + 60_000;
        assert!(evaluate_approval(&future, &context).is_err());
        // Replay of a consumed approval fails.
        let mut ledger = ApprovalLedger::default();
        ledger.consume(&base, &context).expect("first consume");
        let error = ledger.consume(&base, &context).expect_err("replay");
        assert!(error.contains("replay"), "{error}");
    }

    #[test]
    fn forbidden_actions_headless_ask_and_auto_resume_fail_closed() {
        let now = 1_700_000_000_000u64;
        let context = ApprovalContext {
            session_id: "session-a".to_string(),
            now_ms: now,
            has_trusted_ui: true,
        };
        let request = |action: ApprovalAction| ApprovalRequest {
            id: format!("approval-{}", action.as_str()),
            session_id: "session-a".to_string(),
            action,
            target: "exact-target".to_string(),
            issued_at_ms: now - 10,
            expires_at_ms: now + 60_000,
            source: ApprovalSource::UserUi,
        };
        for action in [
            ApprovalAction::DiscardWorktree,
            ApprovalAction::DestructiveCleanup,
            ApprovalAction::SpawnBudgetGrant,
            ApprovalAction::ScheduleCreate,
            ApprovalAction::InspectorOpen,
            ApprovalAction::ProjectOpen,
            ApprovalAction::ContactSupervisorAsk,
            ApprovalAction::AutoResumeContinue,
        ] {
            let error = evaluate_approval(&request(action), &context).expect_err("forbidden");
            assert!(
                error.contains("forbidden") || error.contains("autoResume") || error.contains("not user authorization"),
                "{}: {error}",
                action.as_str()
            );
            assert!(FORBIDDEN_APPROVAL_ACTIONS.contains(&action.as_str()));
        }
        // Headless ask/confirm always fails closed, never treated as allow.
        let headless = ApprovalContext {
            has_trusted_ui: false,
            ..context.clone()
        };
        for action in [
            ApprovalAction::ToolAsk,
            ApprovalAction::ContactSupervisorAsk,
            ApprovalAction::StopRun,
            ApprovalAction::SteerRun,
            ApprovalAction::ResumeRun,
        ] {
            let error = evaluate_approval(&request(action), &headless).expect_err("no UI");
            assert!(error.contains("no trusted UI") || error.contains("requires a trusted UI") || error.contains("forbidden"), "{}: {error}", action.as_str());
        }
        // autoResume stays strictly false; an interrupted run never auto-continues.
        let config = build_config(&std::env::temp_dir().join(format!(
            "anvil-autoresume-config-{}",
            std::process::id()
        )))
        .expect("config");
        assert_auto_resume_disabled(&config, false).expect("no interrupted run");
        let error = assert_auto_resume_disabled(&config, true).expect_err("no auto continuation");
        assert!(error.contains("autoResume") && error.contains("interrupted"), "{error}");
        let mut nonbool = config.clone();
        nonbool["autoResume"] = json!("false");
        let error = assert_auto_resume_disabled(&nonbool, false).expect_err("non-boolean");
        assert!(error.contains("autoResume"), "{error}");
        // A trusted UI user may still stop/steer a same-session run explicitly.
        evaluate_approval(&request(ApprovalAction::StopRun), &context).expect("stop allowed");
        evaluate_approval(&request(ApprovalAction::SteerRun), &context).expect("steer allowed");
        evaluate_approval(&request(ApprovalAction::ResumeRun), &context).expect("explicit user resume allowed");
    }

    #[test]
    fn process_ownership_rejects_pid_reuse_mismatch_foreign_token_and_parent() {
        let expected = ProcessIdentity {
            pid: 4242,
            parent_pid: Some(1),
            start_time: "Sat Dec 26 00:00:05 2026".to_string(),
            command_token: "run-abc123-def456".to_string(),
        };
        let good = ProcessSnapshot {
            pid: 4242,
            parent_pid: Some(1),
            start_time: "Sat Dec 26 00:00:05 2026".to_string(),
            command: "node subagent-runner-bootstrap.js --run run-abc123-def456".to_string(),
        };
        validate_process_ownership(&expected, &good).expect("verified runner");

        let mut reuse = good.clone();
        reuse.start_time = "Sat Dec 26 01:00:05 2026".to_string();
        let error = validate_process_ownership(&expected, &reuse).expect_err("PID reuse");
        assert!(error.contains("start-time-mismatch"), "{error}");

        let mut foreign = good.clone();
        foreign.command = "node other-app.js".to_string();
        let error = validate_process_ownership(&expected, &foreign).expect_err("foreign token");
        assert!(error.contains("command-token-mismatch"), "{error}");

        let mut wrong_pid = good.clone();
        wrong_pid.pid = 9999;
        let error = validate_process_ownership(&expected, &wrong_pid).expect_err("pid mismatch");
        assert!(error.contains("pid-mismatch"), "{error}");

        let mut parent = good.clone();
        parent.parent_pid = Some(77);
        let error = validate_process_ownership(&expected, &parent).expect_err("parent mismatch");
        assert!(error.contains("parent-mismatch"), "{error}");

        let mut expected_parent = expected.clone();
        expected_parent.parent_pid = Some(4242);
        let error = validate_process_ownership(&expected_parent, &good).expect_err("own parent");
        assert!(error.contains("parent process"), "{error}");

        for weak in ["", "short", "has\nnewline", " padded-token"] {
            let mut weak_expected = expected.clone();
            weak_expected.command_token = weak.to_string();
            let error = validate_process_ownership(&weak_expected, &good).expect_err("weak token");
            assert!(error.contains("weak-command-token"), "{weak:?}: {error}");
        }
        let mut missing_start = expected.clone();
        missing_start.start_time.clear();
        assert!(validate_process_ownership(&missing_start, &good).is_err());
    }

    #[test]
    fn windows_detached_runner_shim_matches_only_the_trusted_bundled_runner_spawn() {
        let ceiling = native_capability_ceiling();
        let source = native_policy_extension_source(&ceiling).expect("source");
        for guard in [
            "function installWindowsDetachedRunnerShim",
            "function isWindowsSubagentRunnerSpawn",
            "function isTrustedWindowsNodeExecutable",
            "process.execPath",
            "WINDOWS_RUNNER_SCRIPT = /^subagent-runner-bootstrap\\.(?:js|ts)$/",
            "runner-peer-preload.mjs",
            "\"--experimental-strip-types\"",
            "options.detached === false",
            "detached: true",
        ] {
            assert!(source.contains(guard), "missing guard {guard:?}");
        }
        // A substring search on any argument would detach ordinary shell/tool spawns.
        assert!(
            !source.contains("value.includes(\"subagent-runner-bootstrap\")"),
            "shim must not match the runner by substring anywhere in args"
        );
        assert!(source.contains("isWindowsSubagentRunnerSpawn(command, args)"));
        // Ordinary shell wrappers are rejected by the leading-argument whitelist.
        assert!(source.contains("including -c/-Command/-e shell wrappers"));
        validate_policy_extension_source(&source, &ceiling).expect("valid source");
    }

    #[test]
    fn policy_extension_real_enforcement_and_preflight_are_fail_closed() {
        let root = scratch("preflight");
        let bundle = fake_bundle(&root);
        let data = root.join("data");
        let ceiling = native_capability_ceiling();
        let source = native_policy_extension_source(&ceiling).expect("source");
        assert!(source.contains("registerSubagentCapabilityCeiling"));
        assert!(source.contains("\"anvil-native-policy\""));
        assert!(source.contains("\"denyExtensions\":false"));
        assert!(source.contains("\"browser-operator\""));
        assert!(source.contains("\"browser\""));
        assert!(source.contains("pi.on(\"tool_call\""));
        assert!(source.contains("FORBIDDEN_OPTION_KEYS"));
        assert!(source.contains("subagentPolicyReason"));
        assert!(source.contains("outputPathReason"));
        for blocked in NATIVE_FORBIDDEN_PARENT_TOOLS {
            assert!(
                !NATIVE_ALLOWED_PARENT_TOOLS.contains(&blocked),
                "forbidden parent tool {blocked:?} must not be allowlisted"
            );
        }
        assert!(NATIVE_FORBIDDEN_PARENT_TOOLS.contains(&"tool_search"));
        assert!(NATIVE_FORBIDDEN_PARENT_TOOLS.contains(&"subagent_child_command"));
        validate_policy_extension_source(&source, &ceiling).expect("valid source");
        let mut stricter = ceiling.clone();
        stricter.deny_extensions = true;
        let stricter_source = native_policy_extension_source(&stricter).expect("stricter source");
        assert!(stricter_source.contains("\"denyExtensions\":true"));
        validate_policy_extension_source(&stricter_source, &stricter).expect("stricter source valid");
        for needle in [
            "registerSubagentCapabilityCeiling",
            "pi.on(\"tool_call\"",
            "\"denyExtensions\":false",
            "installWindowsDetachedRunnerShim",
        ] {
            let broken = source.replace(needle, "REMOVED");
            let error = validate_policy_extension_source(&broken, &ceiling)
                .expect_err("broken extension must fail validation");
            assert!(
                error.contains("missing") || error.contains("CEILING") || error.contains("embed"),
                "{needle}: {error}"
            );
        }
        let preflight = preflight_native_policy(&bundle, &data).expect("preflight");
        assert!(preflight.execution_enabled);
        assert!(native_execution_enabled());
        assert!(!preflight.deny_extensions);
        assert_eq!(preflight.allowed_agents, ceiling.allowed_agents);
        assert_eq!(preflight.allowed_tools, ceiling.allowed_tools);
        assert!(preflight.allowed_agents.iter().any(|role| role == "browser-operator"));
        assert!(preflight.allowed_tools.iter().any(|tool| tool == "browser"));
        assert!(!preflight.policy_extension_sha256.is_empty());
        assert!(preflight.args.iter().any(|arg| arg == "--no-approve"));
        let state = prepare_native_state(&data).expect("state");
        assert_eq!(state.policy["executionEnabled"], Value::Bool(true));
        assert_eq!(state.policy["uiEnabled"], Value::Bool(true));
        assert_eq!(state.policy["automaticWiringEnabled"], Value::Bool(true));
        assert_eq!(state.policy["blockedBy"], json!([]));
        assert_eq!(state.policy["intercomBridge"], "off");
        assert_eq!(state.policy["projectTrust"], "untrusted");
        assert_eq!(state.policy["ambientExtensions"], "deny");
        assert_eq!(
            state.policy["disabledFeatures"].as_array().map(|items| items.iter().any(|item| item == "extension-bindings")),
            Some(true)
        );
        assert_eq!(state.policy["policyExtensionSha256"], preflight.policy_extension_sha256);
        assert_eq!(state.policy["capabilityCeiling"]["denyExtensions"], Value::Bool(false));
        assert_eq!(state.policy["denyExtensions"], Value::Bool(false));
        assert_eq!(
            state.policy["capabilityCeiling"]["allowedAgents"],
            json!(["browser-operator", "reviewer", "scout", "worker"])
        );
        assert_eq!(
            state.policy["capabilityCeiling"]["allowedTools"],
            json!(["bash", "browser", "edit", "find", "grep", "ls", "read", "write"])
        );
        let reason = execution_block_reason(&data);
        assert!(reason.contains("verified platform") && reason.contains("host lifecycle gate"), "{reason}");
        // PI-SUBAGENT-07: an unsupported workflow capability switch and an
        // unknown/invalid capability file fail closed at preflight.
        let capabilities_path = crate::native_capabilities::capabilities_path(&data);
        for body in [
            json!({"schema": 1, "workflowScripts": true}).to_string(),
            json!({"schema": 1, "steer": "yes"}).to_string(),
            json!({"schema": 1, "forkContext": true}).to_string(),
            "not json".to_string(),
        ] {
            std::fs::write(&capabilities_path, &body).expect("capabilities write");
            let error = preflight_native_policy(&bundle, &data).expect_err("invalid capabilities fail closed");
            assert!(
                error.contains("workflowScripts") || error.contains("capabilities") || error.contains("capability"),
                "{body}: {error}"
            );
        }
        std::fs::remove_file(&capabilities_path).expect("cleanup caps");
        // Missing capability-ceiling module in the bundle fails closed.
        std::fs::remove_file(bundle.subagents.join("bundle/capability-ceiling.js")).expect("remove");
        let error = preflight_native_policy(&bundle, &data).expect_err("missing capability module");
        assert!(error.contains("capability ceiling module"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn provider_state_mounts_into_the_isolated_agent_dir_with_private_files() {
        let root = scratch("provider-mount");
        let data = root.join("data");
        std::fs::create_dir_all(&data).expect("data");
        write_mode(&data, SubagentRuntimeMode::Native).expect("switch");
        let state = prepare_native_state(&data).expect("state");
        let agent_dir = PathBuf::from(&state.roots.agent_dir);
        std::fs::write(
            data.join("models.json"),
            serde_json::json!({"providers":{"fixture":{"apiKey":"fixture-dummy-key"}}}).to_string(),
        )
        .expect("models");
        std::fs::write(
            data.join("auth.json"),
            serde_json::json!({"fixture":{"type":"api_key"}}).to_string(),
        )
        .expect("auth");
        let mounted = mount_native_provider_state(&data).expect("mount");
        assert_eq!(mounted, vec!["models.json".to_string(), "auth.json".to_string()]);
        assert!(agent_dir.join("models.json").is_file());
        assert!(agent_dir.join("auth.json").is_file());
        assert_eq!(
            std::fs::read(agent_dir.join("models.json")).expect("read"),
            std::fs::read(data.join("models.json")).expect("source")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(agent_dir.join("auth.json"))
                .expect("meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "mounted provider state must stay private");
        }
        // Missing provider state is not an error (a fresh profile mounts nothing).
        let fresh_root = scratch("provider-mount-fresh");
        let fresh_data = fresh_root.join("data");
        std::fs::create_dir_all(&fresh_data).expect("data");
        write_mode(&fresh_data, SubagentRuntimeMode::Native).expect("switch");
        prepare_native_state(&fresh_data).expect("state");
        assert!(mount_native_provider_state(&fresh_data).expect("fresh mount").is_empty());
        // Corrupt provider state fails closed instead of handing bytes to a child.
        std::fs::write(data.join("models.json"), "{not json").expect("corrupt");
        let error = mount_native_provider_state(&data).expect_err("corrupt");
        assert!(error.contains("not valid JSON"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&fresh_root);
    }

}
