//! PI-SUBAGENT-07: explicit opt-in advanced orchestration capability switches.
//!
//! Every advanced capability is off by default and read from the host-owned
//! `<data_dir>/pi-subagents/capabilities.json`. Absent file means all switches
//! are disabled with conservative host limits; malformed JSON, unknown keys,
//! wrong types, unknown schema or an unsupported workflow switch fail closed.
//! The file is written only by the host/test harness, never by a model, child
//! result, prompt or web page.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;

/// File name under `<data_dir>/pi-subagents/`.
pub const ADVANCED_CAPABILITIES_FILE: &str = "capabilities.json";
/// Current capability schema version.
pub const ADVANCED_CAPABILITIES_SCHEMA: u32 = 1;
/// Maximum accepted size of `capabilities.json`.
const MAX_CAPABILITIES_BYTES: u64 = 64 * 1024;

/// Capability switch names in their stable wire spelling.
pub const CAPABILITY_SWITCHES: [&str; 6] = [
    "streamingProgress",
    "steer",
    "targetedStop",
    "explicitResume",
    "boundedFanout",
    "workflowScripts",
];

/// Capabilities that stay banned until each has its own design and explicit
/// user approval; they are not reachable through `capabilities.json` (unknown
/// keys fail closed).
pub const BANNED_CAPABILITIES: [&str; 8] = [
    "forkFullContextCrossModel",
    "worktreeCreateCleanup",
    "externalCliRemotesOrcaHerdr",
    "scheduleMissions",
    "sessionSharing",
    "watchdog",
    "commandGateAutomation",
    "contactSupervisorUiApprovalBridge",
];

pub const DEFAULT_STREAMING_MAX_CHILDREN: u32 = 8;
pub const MAX_STREAMING_MAX_CHILDREN: u32 = 16;
pub const DEFAULT_STREAMING_MAX_RECENT_TOOLS: u32 = 8;
pub const MAX_STREAMING_MAX_RECENT_TOOLS: u32 = 16;
pub const DEFAULT_STEER_MAX_MESSAGE_BYTES: u32 = 16 * 1024;
pub const MAX_STEER_MAX_MESSAGE_BYTES: u32 = 128 * 1024;
pub const DEFAULT_STEER_RECEIPT_TIMEOUT_MS: u32 = 3_000;
pub const MAX_STEER_RECEIPT_TIMEOUT_MS: u32 = 10_000;
pub const DEFAULT_STEER_MAX_PENDING_PER_RUN: u32 = 4;
pub const MAX_STEER_MAX_PENDING_PER_RUN: u32 = 8;
pub const DEFAULT_CONTROL_GRACE_MS: u32 = 1_500;
pub const MAX_CONTROL_GRACE_MS: u32 = 5_000;
pub const DEFAULT_RESUME_MAX_MESSAGE_BYTES: u32 = 16 * 1024;
pub const MAX_RESUME_MAX_MESSAGE_BYTES: u32 = 64 * 1024;
pub const DEFAULT_RESUME_BRIDGE_TIMEOUT_MS: u32 = 15_000;
pub const MAX_RESUME_BRIDGE_TIMEOUT_MS: u32 = 60_000;
pub const DEFAULT_RESUME_MAX_ATTEMPTS_PER_RUN: u32 = 1;
pub const MAX_RESUME_MAX_ATTEMPTS_PER_RUN: u32 = 4;
pub const DEFAULT_FANOUT_MAX_DEPTH: u32 = 1;
pub const MAX_FANOUT_MAX_DEPTH: u32 = 1;
pub const DEFAULT_FANOUT_MAX_SPAWNS_PER_RUN: u32 = 16;
pub const MAX_FANOUT_MAX_SPAWNS_PER_RUN: u32 = 16;
pub const DEFAULT_FANOUT_MAX_SPAWNS_PER_SESSION: u32 = 32;
pub const MAX_FANOUT_MAX_SPAWNS_PER_SESSION: u32 = 32;
pub const DEFAULT_FANOUT_MAX_CONCURRENCY: u32 = 4;
pub const MAX_FANOUT_MAX_CONCURRENCY: u32 = 4;

/// Per-capability deadlines/budgets/concurrency/depth limits. Defaults are
/// pinned host constants and never inherited from upstream upgrades.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdvancedCapabilityLimits {
    #[serde(default = "default_streaming_max_children")]
    pub streaming_max_children: u32,
    #[serde(default = "default_streaming_max_recent_tools")]
    pub streaming_max_recent_tools: u32,
    #[serde(default = "default_steer_max_message_bytes")]
    pub steer_max_message_bytes: u32,
    #[serde(default = "default_steer_receipt_timeout_ms")]
    pub steer_receipt_timeout_ms: u32,
    #[serde(default = "default_steer_max_pending_per_run")]
    pub steer_max_pending_per_run: u32,
    #[serde(default = "default_control_grace_ms")]
    pub control_grace_ms: u32,
    #[serde(default = "default_resume_max_message_bytes")]
    pub resume_max_message_bytes: u32,
    #[serde(default = "default_resume_bridge_timeout_ms")]
    pub resume_bridge_timeout_ms: u32,
    #[serde(default = "default_resume_max_attempts_per_run")]
    pub resume_max_attempts_per_run: u32,
    #[serde(default = "default_fanout_max_depth")]
    pub fanout_max_depth: u32,
    #[serde(default = "default_fanout_max_spawns_per_run")]
    pub fanout_max_spawns_per_run: u32,
    #[serde(default = "default_fanout_max_spawns_per_session")]
    pub fanout_max_spawns_per_session: u32,
    #[serde(default = "default_fanout_max_concurrency")]
    pub fanout_max_concurrency: u32,
}

fn default_streaming_max_children() -> u32 {
    DEFAULT_STREAMING_MAX_CHILDREN
}
fn default_streaming_max_recent_tools() -> u32 {
    DEFAULT_STREAMING_MAX_RECENT_TOOLS
}
fn default_steer_max_message_bytes() -> u32 {
    DEFAULT_STEER_MAX_MESSAGE_BYTES
}
fn default_steer_receipt_timeout_ms() -> u32 {
    DEFAULT_STEER_RECEIPT_TIMEOUT_MS
}
fn default_steer_max_pending_per_run() -> u32 {
    DEFAULT_STEER_MAX_PENDING_PER_RUN
}
fn default_control_grace_ms() -> u32 {
    DEFAULT_CONTROL_GRACE_MS
}
fn default_resume_max_message_bytes() -> u32 {
    DEFAULT_RESUME_MAX_MESSAGE_BYTES
}
fn default_resume_bridge_timeout_ms() -> u32 {
    DEFAULT_RESUME_BRIDGE_TIMEOUT_MS
}
fn default_resume_max_attempts_per_run() -> u32 {
    DEFAULT_RESUME_MAX_ATTEMPTS_PER_RUN
}
fn default_fanout_max_depth() -> u32 {
    DEFAULT_FANOUT_MAX_DEPTH
}
fn default_fanout_max_spawns_per_run() -> u32 {
    DEFAULT_FANOUT_MAX_SPAWNS_PER_RUN
}
fn default_fanout_max_spawns_per_session() -> u32 {
    DEFAULT_FANOUT_MAX_SPAWNS_PER_SESSION
}
fn default_fanout_max_concurrency() -> u32 {
    DEFAULT_FANOUT_MAX_CONCURRENCY
}

impl Default for AdvancedCapabilityLimits {
    fn default() -> Self {
        Self {
            streaming_max_children: DEFAULT_STREAMING_MAX_CHILDREN,
            streaming_max_recent_tools: DEFAULT_STREAMING_MAX_RECENT_TOOLS,
            steer_max_message_bytes: DEFAULT_STEER_MAX_MESSAGE_BYTES,
            steer_receipt_timeout_ms: DEFAULT_STEER_RECEIPT_TIMEOUT_MS,
            steer_max_pending_per_run: DEFAULT_STEER_MAX_PENDING_PER_RUN,
            control_grace_ms: DEFAULT_CONTROL_GRACE_MS,
            resume_max_message_bytes: DEFAULT_RESUME_MAX_MESSAGE_BYTES,
            resume_bridge_timeout_ms: DEFAULT_RESUME_BRIDGE_TIMEOUT_MS,
            resume_max_attempts_per_run: DEFAULT_RESUME_MAX_ATTEMPTS_PER_RUN,
            fanout_max_depth: DEFAULT_FANOUT_MAX_DEPTH,
            fanout_max_spawns_per_run: DEFAULT_FANOUT_MAX_SPAWNS_PER_RUN,
            fanout_max_spawns_per_session: DEFAULT_FANOUT_MAX_SPAWNS_PER_SESSION,
            fanout_max_concurrency: DEFAULT_FANOUT_MAX_CONCURRENCY,
        }
    }
}

/// Explicit capability switches. All default to `false`; the host never
/// inherits defaults from upstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdvancedCapabilitiesConfig {
    pub schema: u32,
    #[serde(default)]
    pub streaming_progress: bool,
    #[serde(default)]
    pub steer: bool,
    #[serde(default)]
    pub targeted_stop: bool,
    #[serde(default)]
    pub explicit_resume: bool,
    #[serde(default)]
    pub bounded_fanout: bool,
    #[serde(default)]
    pub workflow_scripts: bool,
    #[serde(default)]
    pub limits: AdvancedCapabilityLimits,
}

impl Default for AdvancedCapabilitiesConfig {
    fn default() -> Self {
        Self {
            schema: ADVANCED_CAPABILITIES_SCHEMA,
            streaming_progress: false,
            steer: false,
            targeted_stop: false,
            explicit_resume: false,
            bounded_fanout: false,
            workflow_scripts: false,
            limits: AdvancedCapabilityLimits::default(),
        }
    }
}

impl AdvancedCapabilitiesConfig {
    #[must_use]
    pub fn all_disabled(&self) -> bool {
        !self.streaming_progress
            && !self.steer
            && !self.targeted_stop
            && !self.explicit_resume
            && !self.bounded_fanout
            && !self.workflow_scripts
    }
}

fn check_bound(name: &str, value: u32, min: u32, max: u32) -> Result<(), String> {
    if value < min || value > max {
        return Err(format!(
            "capability limit {name}={value} is outside the bounded range {min}..={max}"
        ));
    }
    Ok(())
}

/// Validate one capability config; unknown/unsupported values fail closed.
pub fn validate_advanced_capabilities(
    config: &AdvancedCapabilitiesConfig,
) -> Result<(), String> {
    if config.schema != ADVANCED_CAPABILITIES_SCHEMA {
        return Err(format!(
            "advanced capabilities schema {} is not supported (expected {ADVANCED_CAPABILITIES_SCHEMA})",
            config.schema
        ));
    }
    if config.workflow_scripts {
        return Err(
            "workflowScripts capability is refused in this build: bundled pi-subagents 0.91.0 runs async composite/workflow scripts inside the parent Pi process (workflow-script-process.cjs) without a unique per-run runner token, status.pid points at the parent Pi and the top-level async deadline defaults to unbounded; enabling it requires a separate design and explicit user approval (PI-SUBAGENT-07 ownership/deadline gap)"
                .to_string(),
        );
    }
    let limits = &config.limits;
    check_bound(
        "streamingMaxChildren",
        limits.streaming_max_children,
        1,
        MAX_STREAMING_MAX_CHILDREN,
    )?;
    check_bound(
        "streamingMaxRecentTools",
        limits.streaming_max_recent_tools,
        0,
        MAX_STREAMING_MAX_RECENT_TOOLS,
    )?;
    check_bound(
        "steerMaxMessageBytes",
        limits.steer_max_message_bytes,
        1,
        MAX_STEER_MAX_MESSAGE_BYTES,
    )?;
    check_bound(
        "steerReceiptTimeoutMs",
        limits.steer_receipt_timeout_ms,
        0,
        MAX_STEER_RECEIPT_TIMEOUT_MS,
    )?;
    check_bound(
        "steerMaxPendingPerRun",
        limits.steer_max_pending_per_run,
        1,
        MAX_STEER_MAX_PENDING_PER_RUN,
    )?;
    check_bound(
        "controlGraceMs",
        limits.control_grace_ms,
        100,
        MAX_CONTROL_GRACE_MS,
    )?;
    check_bound(
        "resumeMaxMessageBytes",
        limits.resume_max_message_bytes,
        1,
        MAX_RESUME_MAX_MESSAGE_BYTES,
    )?;
    check_bound(
        "resumeBridgeTimeoutMs",
        limits.resume_bridge_timeout_ms,
        1_000,
        MAX_RESUME_BRIDGE_TIMEOUT_MS,
    )?;
    check_bound(
        "resumeMaxAttemptsPerRun",
        limits.resume_max_attempts_per_run,
        0,
        MAX_RESUME_MAX_ATTEMPTS_PER_RUN,
    )?;
    check_bound(
        "fanoutMaxDepth",
        limits.fanout_max_depth,
        0,
        MAX_FANOUT_MAX_DEPTH,
    )?;
    check_bound(
        "fanoutMaxSpawnsPerRun",
        limits.fanout_max_spawns_per_run,
        1,
        MAX_FANOUT_MAX_SPAWNS_PER_RUN,
    )?;
    check_bound(
        "fanoutMaxSpawnsPerSession",
        limits.fanout_max_spawns_per_session,
        1,
        MAX_FANOUT_MAX_SPAWNS_PER_SESSION,
    )?;
    check_bound(
        "fanoutMaxConcurrency",
        limits.fanout_max_concurrency,
        1,
        MAX_FANOUT_MAX_CONCURRENCY,
    )?;
    Ok(())
}

/// Path of `<data_dir>/pi-subagents/capabilities.json`.
#[must_use]
pub fn capabilities_path(data_dir: &Path) -> std::path::PathBuf {
    data_dir
        .join(crate::native_subagents::NATIVE_ROOT)
        .join(ADVANCED_CAPABILITIES_FILE)
}

/// Read and strictly validate the capability switches. Absent file means the
/// default (everything disabled); malformed/unknown values return an error.
pub fn advanced_capabilities(
    data_dir: &Path,
) -> Result<AdvancedCapabilitiesConfig, String> {
    let path = capabilities_path(data_dir);
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(AdvancedCapabilitiesConfig::default());
        }
        Err(error) => return Err(format!("stat {}: {error}", path.display())),
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(format!(
            "capability switches {} must be a regular file (symlinks are refused)",
            path.display()
        ));
    }
    if metadata.len() > MAX_CAPABILITIES_BYTES {
        return Err(format!(
            "capability switches {} exceed the bounded read limit of {MAX_CAPABILITIES_BYTES} bytes",
            path.display()
        ));
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    let config: AdvancedCapabilitiesConfig = serde_json::from_str(&text)
        .map_err(|error| format!("capability switches {} are invalid: {error}", path.display()))?;
    validate_advanced_capabilities(&config)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(config)
}

/// Explicitly persist opt-in capability switches with private permissions.
/// Validation runs first so an unsupported switch can never be written.
pub fn write_advanced_capabilities(
    data_dir: &Path,
    config: &AdvancedCapabilitiesConfig,
) -> Result<(), String> {
    validate_advanced_capabilities(config)?;
    let path = capabilities_path(data_dir);
    if let Some(parent) = path.parent() {
        crate::native_subagents::ensure_private_dir(parent)?;
    }
    let mut body = serde_json::to_string_pretty(config).map_err(|error| error.to_string())?;
    body.push('\n');
    let temporary = path.with_extension("json.tmp");
    crate::native_subagents::write_private_file(&temporary, body.as_bytes())?;
    std::fs::rename(&temporary, &path)
        .map_err(|error| format!("replace {}: {error}", path.display()))?;
    Ok(())
}

/// Static policy metadata recorded in `policy.json`. It never reflects the
/// current user switches; it records the fixed schema, default-off posture,
/// pinned default limits and the banned capability list.
#[must_use]
pub fn advanced_capabilities_policy_metadata() -> Value {
    json!({
        "schema": ADVANCED_CAPABILITIES_SCHEMA,
        "defaultsDisabled": true,
        "switches": CAPABILITY_SWITCHES,
        "workflowScriptsSupported": false,
        "banned": BANNED_CAPABILITIES,
        "limits": AdvancedCapabilityLimits::default(),
        "source": ADVANCED_CAPABILITIES_FILE,
    })
}

/// Effective host-enforced fanout bounds: the strictest of the host ceilings,
/// the capability limits and the validated `pi-subagents` config. Never grows
/// automatically with an upstream upgrade.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FanoutBounds {
    pub max_depth: u32,
    pub max_spawns_per_run: u32,
    pub max_spawns_per_session: u32,
    pub max_concurrency: u32,
    pub max_active_async_runs: u32,
}

/// Resolve the effective fanout bounds for one capability config and validated
/// upstream config value.
pub fn effective_fanout_bounds(
    config: &AdvancedCapabilitiesConfig,
    pi_config: &Value,
) -> Result<FanoutBounds, String> {
    validate_advanced_capabilities(config)?;
    let read = |key: &str| -> Result<u32, String> {
        pi_config
            .get(key)
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(|| format!("pi-subagents config {key} is missing or out of range"))
    };
    let limits = &config.limits;
    let max_depth = read("maxSubagentDepth")?;

    let max_active_async_runs = read("maxActiveAsyncRunsPerSession")?.min(2);
    let bounds = FanoutBounds {
        max_depth: max_depth.min(limits.fanout_max_depth),
        max_spawns_per_run: read("maxSubagentSpawnsPerRun")?
            .min(limits.fanout_max_spawns_per_run),
        max_spawns_per_session: read("maxSubagentSpawnsPerSession")?
            .min(limits.fanout_max_spawns_per_session),
        max_concurrency: read("globalConcurrencyLimit")?.min(limits.fanout_max_concurrency),
        max_active_async_runs,
    };
    if bounds.max_depth > MAX_FANOUT_MAX_DEPTH
        || bounds.max_spawns_per_run > MAX_FANOUT_MAX_SPAWNS_PER_RUN
        || bounds.max_spawns_per_session > MAX_FANOUT_MAX_SPAWNS_PER_SESSION
        || bounds.max_concurrency > MAX_FANOUT_MAX_CONCURRENCY
        || bounds.max_active_async_runs > 2
    {
        return Err("effective fanout bounds exceed the fixed host ceilings".to_string());
    }
    Ok(bounds)
}

/// Short capability gate: returns an explicit refusal when a switch is off.
pub fn require_switch(switch: &str, enabled: bool, feature: &str) -> Result<(), String> {
    if enabled {
        return Ok(());
    }
    Err(format!(
        "{feature} is disabled by the anvil advanced capability policy ({switch}=false by default; opt in explicitly in {ADVANCED_CAPABILITIES_FILE})"
    ))
}
