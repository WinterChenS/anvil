//! Pi adapter.
//!
//! Pi keeps its state under `~/.pi`: `agent/models.json` (providers and their
//! models), `agent/mcp.json`, `agent/auth.json` and a `skills/` root. The
//! CLI entry point is an npm shim in `%LOCALAPPDATA%\pi-node\current`, which is
//! also on `PATH`.

use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::model::{
    Capabilities, CapabilityState, InstallSource, InventoryKind, McpRecord, ModelRecord,
    RuntimeCandidate, RuntimeRegistration, RuntimeStatus, declared_thinking_levels,
    effective_number, merged_declaration,
};
use crate::runtime::bundled::BundledPi;
use crate::runtime::adapter::{
    DiscoveryContext, Inventory, ModelVerification, ProbeContext, ProbeReport, RuntimeAdapter,
};
use crate::runtime::adapters::common;
use crate::runtime::verify;
use crate::runtime::version::Version;
use crate::{mcp, skills};

/// Minimum Pi version this build supports.
const MIN_VERSION: Version = Version {
    major: 1,
    minor: 0,
    patch: 0,
};

/// Pi adapter.
///
/// Three shapes, and the differences matter (ADR 0009): a [`PiAdapter::system`]
/// discovers whatever `pi` the machine has, which is what tests and the
/// development host use; a [`PiAdapter::with_bundle`] drives the runtime that
/// ships inside the installer, and then there is exactly one install — the
/// bundled one — with its agent directory pinned to the Anvil data directory;
/// and a [`PiAdapter::unavailable`] reports that the bundled runtime could not
/// be loaded, which offers *nothing*, not the machine's copy.
pub struct PiAdapter {
    bundled: Option<std::sync::Arc<BundledPi>>,
    /// Set when startup found a bundled runtime and could not use it.
    blocked: Option<String>,
}

impl PiAdapter {
    /// Discover a pi installed on this machine (development and tests).
    #[must_use]
    pub fn system() -> Self {
        Self {
            bundled: None,
            blocked: None,
        }
    }

    /// Drive the runtime that ships with the app.
    #[must_use]
    pub fn with_bundle(bundle: std::sync::Arc<BundledPi>) -> Self {
        Self {
            bundled: Some(bundle),
            blocked: None,
        }
    }

    /// The bundled runtime is broken: offer no install at all.
    ///
    /// A damaged copy inside the install directory is **not** an invitation to
    /// look for `pi` on `PATH`. Doing that is how the app used to end up running
    /// the user's own copy while claiming to run the one it shipped (ADR 0009),
    /// and it makes a broken install look like a working one. Discovery returns
    /// nothing, the catalogue reports the reason, and the fix is reinstalling
    /// Anvil — the same conclusion `BundledPi::load` states.
    #[must_use]
    pub fn unavailable(reason: String) -> Self {
        Self {
            bundled: None,
            blocked: Some(reason),
        }
    }

    fn bundle(&self) -> Option<&BundledPi> {
        self.bundled.as_deref()
    }

    /// Pi's agent directory for this adapter.
    ///
    /// Bundled: the Anvil data directory. System: `PI_CODING_AGENT_DIR` or
    /// `~/.pi/agent`, the same rule the providers module applies.
    fn agent_dir(&self, home: &Path) -> PathBuf {
        match self.bundle() {
            Some(bundle) => bundle.agent_dir.clone(),
            None => crate::providers::config_dir(home),
        }
    }

    fn skills_root_for(&self, home: &Path) -> PathBuf {
        match self.bundle() {
            Some(bundle) => bundle.skill_root.clone(),
            None => home.join(".pi").join("skills"),
        }
    }

    /// Every directory that may hold this runtime's skills.
    ///
    /// The registered root is what Anvil writes to (`<dataDir>/skill` for the
    /// bundled runtime). pi's own default is `<agentDir>/skills`, and an agent
    /// asked to "install a skill" writes there unless it was told otherwise —
    /// that mismatch is why an installed skill could exist on disk and still be
    /// missing from the skills page.
    ///
    /// Only directories this runtime actually reads are listed. The system pi's
    /// own folders are deliberately absent: under the bundled runtime
    /// `PI_CODING_AGENT_DIR` moves pi away from them, and scanning them anyway
    /// listed the same openspec skills twice.
    fn skill_roots(&self, home: &Path, runtime_id: &str) -> Vec<skills::SkillRoot> {
        let paths = [
            self.skills_root_for(home),
            self.agent_dir(home).join("skills"),
        ];

        let mut seen: Vec<String> = Vec::new();
        let mut roots = Vec::new();
        for path in paths {
            let key = std::fs::canonicalize(&path)
                .unwrap_or_else(|_| path.clone())
                .to_string_lossy()
                .to_ascii_lowercase();
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            roots.push(skills::SkillRoot::new(runtime_id, "pi", path));
        }
        roots
    }

    fn models_file(agent_dir: &Path) -> PathBuf {
        agent_dir.join("models.json")
    }

    fn mcp_file(agent_dir: &Path) -> PathBuf {
        agent_dir.join("mcp.json")
    }

    fn settings_file(agent_dir: &Path) -> PathBuf {
        agent_dir.join("settings.json")
    }

    /// The model pi itself would use for a new session.
    ///
    /// `settings.json` carries `defaultProvider` + `defaultModel`; that is the
    /// only statement of intent the runtime makes. Discovery reports it so the
    /// app can adopt it instead of presenting an empty, all-disabled picker.
    fn configured_default(agent_dir: &Path) -> Option<(Option<String>, String)> {
        let settings = common::read_json(&Self::settings_file(agent_dir), 1 << 20)?;
        let model = settings
            .get("defaultModel")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())?;
        let provider = settings
            .get("defaultProvider")
            .and_then(|value| value.as_str())
            .map(str::to_string);
        Some((provider, model.to_string()))
    }

    /// Whether any provider carries a usable credential.
    ///
    /// Two places can hold one: a provider login recorded in `auth.json`, or an
    /// `apiKey` written next to a custom provider in `models.json`. Checking
    /// only the first reported a working setup as "未认证" and hid it from the
    /// pickers. The providers module owns both rules, so the models page and
    /// this probe cannot disagree about what "configured" means.
    fn has_provider_credential(agent_dir: &Path) -> bool {
        !crate::providers::signed_in_at(agent_dir).is_empty()
    }

    fn install_candidates() -> Vec<PathBuf> {
        let mut paths = Vec::new();
        if let Some(prefix) = common::shared_prefix() {
            paths.push(common::shared_shim(&prefix, "pi"));
        }
        paths
    }

    fn read_models(agent_dir: &Path) -> Result<Vec<ModelRecord>> {
        let now = crate::clock::now_rfc3339();
        let mut models: Vec<ModelRecord> = Vec::new();
        // Providers with a credential, from both stores pi accepts: `auth.json`
        // (a key or a sign-in) and an `apiKey` beside a custom provider. The
        // models page shows a row per provider, so a model worth offering has to
        // say whether the account behind it exists.
        let signed = crate::providers::signed_in_at(agent_dir);
        // `models.json` only holds hand-written providers, and a pi signed in to
        // a built-in one may not have the file at all. Its absence is not "no
        // models": the runtime still knows which model it starts with, and that
        // answer is handled below.
        let configured = Self::configured_default(agent_dir);
        let providers = common::read_json(&Self::models_file(agent_dir), 8 << 20)
            .and_then(|value| {
                value
                    .get("providers")
                    .and_then(|value| value.as_object())
                    .cloned()
            })
            .unwrap_or_default();
        for (provider_name, provider) in &providers {
            let provider_api = provider.get("api").and_then(|value| value.as_str());
            // Without the endpoint nothing can check whether a model answers,
            // and an unchecked catalog seeds whatever sorts first (`auto/
            // deepseek-v4.1-flash` here, whose upstream returns 502).
            let provider_endpoint = provider
                .get("baseUrl")
                .and_then(|value| value.as_str())
                .map(str::to_string);
            let Some(items) = provider.get("models").and_then(|value| value.as_array()) else {
                continue;
            };
            // The corrections the limits editor writes. pi composes them on top
            // of the entry, so they are what the model really runs under.
            let corrections = provider
                .get("modelOverrides")
                .and_then(|value| value.as_object());
            for item in items {
                let Some(model_id) = item.get("id").and_then(|value| value.as_str()) else {
                    continue;
                };
                if models.iter().any(|model| model.model_id == model_id) {
                    continue;
                }
                let correction = corrections.and_then(|map| map.get(model_id));
                let display_name = item
                    .get("name")
                    .and_then(|value| value.as_str())
                    .unwrap_or(model_id);
                let protocol = item
                    .get("api")
                    .and_then(|value| value.as_str())
                    .or(provider_api)
                    .map(str::to_string);
                let provider_has_key = provider
                    .get("apiKey")
                    .or_else(|| provider.get("api_key"))
                    .and_then(|value| value.as_str())
                    .is_some_and(|key| !key.trim().is_empty())
                    || signed.iter().any(|id| id == provider_name);
                models.push(ModelRecord {
                    enabled: false,
                    runtime_id: "pi".to_string(),
                    model_id: model_id.to_string(),
                    display_name: display_name.to_string(),
                    origin: "discovered".to_string(),
                    protocol,
                    endpoint: provider_endpoint.clone(),
                    verified: false,
                    verified_at: None,
                    is_default: false,
                    updated_at: now.clone(),
                    has_credential: provider_has_key,
                    // Unknown stays `None` on purpose: 128k is pi's fallback and
                    // a guessed 400k here would make the gauge and the compaction
                    // threshold disagree with the run.
                    context_window: effective_number(Some(item), correction, "contextWindow"),
                    max_tokens: effective_number(Some(item), correction, "maxTokens"),
                    thinking_levels: declared_thinking_levels(&merged_declaration(
                        Some(item),
                        correction,
                    )),
                });
            }
            let _ = provider_name;
        }
        // The runtime names the model it would start with. Marking it is what
        // lets the catalog adopt it, so a configured pi never lands the reader
        // on "未启用模型（设置 → 模型 里启用）". When `settings.json` names
        // something outside `models.json` (a built-in provider), the first
        // discovered model stands in — an empty picker helps nobody.
        if let Some((provider, default_model)) = configured {
            let exact = models
                .iter()
                .position(|model| model.model_id == default_model)
                .or_else(|| {
                    models.iter().position(|model| {
                        model.model_id.eq_ignore_ascii_case(&default_model)
                            || default_model.ends_with(&format!("/{}", model.model_id))
                    })
                });
            match exact {
                Some(index) => {
                    models[index].is_default = true;
                    models[index].enabled = true;
                }
                None => {
                    // A built-in provider: `models.json` holds only hand-written
                    // providers, so its model list is not where pi's own models
                    // live. The runtime still said which model it starts with,
                    // and that one row is what opens a working picker — without
                    // it a signed-in pi with no custom provider showed zero
                    // models and 「未启用模型」, which reads as "installed but
                    // unusable".
                    let has_credential = provider
                        .as_deref()
                        .is_some_and(|id| signed.iter().any(|signed| signed == id));
                    models.push(ModelRecord {
                        enabled: true,
                        runtime_id: "pi".to_string(),
                        model_id: default_model.clone(),
                        display_name: default_model,
                        origin: "runtime".to_string(),
                        protocol: None,
                        endpoint: None,
                        verified: false,
                        verified_at: None,
                        is_default: true,
                        updated_at: now.clone(),
                        has_credential,
                        // Nothing declares this one: `settings.json` only names
                        // it, so it arrives with no restriction on its levels —
                        // and with no numbers, because a window nobody wrote
                        // down is not a window this build may invent.
                        context_window: None,
                        max_tokens: None,
                        thinking_levels: Vec::new(),
                    });
                }
            }
        }
        if !models.iter().any(|model| model.is_default) {
            if let Some(first) = models.first_mut() {
                first.is_default = true;
                first.enabled = true;
            }
        }
        Ok(models)
    }

    fn read_mcp(agent_dir: &Path) -> Result<Vec<McpRecord>> {
        let path = Self::mcp_file(agent_dir);
        let Some(text) = common::read_text(&path, 4 << 20) else {
            return Ok(Vec::new());
        };
        // Name the file that was read: under the bundled runtime it lives in
        // the Anvil data directory, so `~/.pi/agent/mcp.json` would be a lie.
        mcp::from_pi_json("pi", &text, &path.display().to_string())
    }
}

impl RuntimeAdapter for PiAdapter {
    fn id(&self) -> &'static str {
        "pi"
    }

    fn display_name(&self) -> &'static str {
        "Pi Agent"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            models: CapabilityState::Supported,
            custom_models: CapabilityState::Supported,
            skills: CapabilityState::Supported,
            tools: CapabilityState::Unverified,
            mcp: CapabilityState::Supported,
            sessions: CapabilityState::Supported,
        }
    }

    fn discover(&self, _context: &DiscoveryContext) -> Result<Vec<RuntimeCandidate>> {
        if self.blocked.is_some() {
            // Nothing to offer, and nothing to fall back to: see
            // [`PiAdapter::unavailable`].
            return Ok(Vec::new());
        }
        if let Some(bundle) = self.bundle() {
            // One install: the one this build carries. A machine that also has
            // pi on PATH gets no second row — this app has no way to run it.
            return Ok(vec![RuntimeCandidate {
                runtime_id: "pi".to_string(),
                executable: bundle.cli.clone(),
                source: InstallSource::Bundled,
                instance: None,
            }]);
        }
        Ok(common::discover_installs(
            "pi",
            "pi",
            &Self::install_candidates(),
        ))
    }

    fn probe(&self, context: &ProbeContext, candidate: &RuntimeCandidate) -> Result<ProbeReport> {
        // Discovery offered no candidate for a blocked adapter, so this is only
        // reachable through an explicit "probe this path" call. Say the same
        // thing the registry says.
        if let Some(reason) = &self.blocked {
            return Err(crate::error::Error::Rejected(reason.clone()));
        }
        // A bundled runtime is asked through the command a session would use:
        // `node <cli>` with the agent directory pinned. Probing the bundled CLI
        // by path would try to execute a JavaScript file.
        let (probe, label) = match self.bundle() {
            Some(bundle) => {
                let mut command = bundle.command();
                command.arg("--version");
                (
                    common::version_probe_prepared(command, context.timeout)?,
                    bundle.cli.clone(),
                )
            }
            None => (
                common::version_probe(&candidate.executable, context.timeout)?,
                candidate.executable.clone(),
            ),
        };
        let agent_dir = self.agent_dir(&context.home);
        let models_file = Self::models_file(&agent_dir);
        let config_path = if models_file.is_file() {
            Some(models_file)
        } else if agent_dir.is_dir() {
            Some(agent_dir.clone())
        } else {
            None
        };
        // Two ways a pi install is authenticated: a provider login recorded in
        // `auth.json`, or an `apiKey` written next to a custom provider in
        // `models.json`. Checking only the first reported a working setup as
        // "未认证" and hid it from the pickers.
        let has_credential = Self::has_provider_credential(&agent_dir);
        let status = match probe.version {
            None => RuntimeStatus::ProbeFailed,
            Some(version) if !version.at_least(MIN_VERSION) => RuntimeStatus::VersionUnsupported,
            Some(_) if !has_credential => RuntimeStatus::Unauthenticated,
            Some(_) => RuntimeStatus::Available,
        };
        let detail = match status {
            RuntimeStatus::VersionUnsupported => Some(format!(
                "version {} is below the supported {}.{}.{}",
                probe.version.expect("version"),
                MIN_VERSION.major,
                MIN_VERSION.minor,
                MIN_VERSION.patch
            )),
            RuntimeStatus::Unauthenticated => Some(format!(
                "no credential found yet: sign in from 设置 → 模型, or add a provider key in {}",
                Self::models_file(&agent_dir).display()
            )),
            // Name the file, its exit status and what it printed. The generic
            // "would not start" hint cannot tell a missing Node from a blocked
            // directory, which is the one thing the reader has to know.
            RuntimeStatus::ProbeFailed => {
                let mut note = probe.failure_note(&label, context.timeout);
                if self.bundle().is_some() {
                    note.push_str(
                        " — the bundled runtime did not start; reinstall Anvil if this repeats",
                    );
                }
                Some(note)
            }
            _ => None,
        };
        Ok(ProbeReport {
            version: probe.version.map(|value| value.to_string()),
            status,
            config_path,
            detail,
            latency_ms: probe.elapsed_ms,
        })
    }

    fn sync(
        &self,
        context: &ProbeContext,
        registration: &RuntimeRegistration,
        kind: InventoryKind,
    ) -> Option<Result<Inventory>> {
        // A blocked adapter reads no files. Its own agent directory is unknown
        // (the bundle never loaded), and falling back to the system location
        // would import `~/.pi` into a catalog that cannot run it anyway.
        if self.blocked.is_some() {
            return Some(Ok(match kind {
                InventoryKind::Models => Inventory::Models(Vec::new()),
                InventoryKind::Skills => Inventory::Skills(Vec::new()),
                InventoryKind::Tools => Inventory::Tools(Vec::new()),
                InventoryKind::Mcp => Inventory::Mcp(Vec::new()),
            }));
        }
        let agent_dir = self.agent_dir(&context.home);
        match kind {
            InventoryKind::Models => Some(Self::read_models(&agent_dir).map(Inventory::Models)),
            InventoryKind::Skills => {
                let roots = self.skill_roots(&context.home, &registration.runtime_id);
                Some(skills::scan(&roots, &crate::clock::now_rfc3339()).map(Inventory::Skills))
            }
            InventoryKind::Mcp => Some(Self::read_mcp(&agent_dir).map(Inventory::Mcp)),
            InventoryKind::Tools => None,
        }
    }

    fn verify_model(
        &self,
        context: &ProbeContext,
        _registration: &RuntimeRegistration,
        model: &ModelRecord,
        credential: Option<&str>,
    ) -> Option<Result<ModelVerification>> {
        let endpoint = model.endpoint.clone()?;
        // The protocol decides what a one-token request looks like. Treating
        // every endpoint as OpenAI-compatible is what reported an
        // Anthropic-style gateway as "credential rejected": the key was fine,
        // the request was not something that endpoint speaks.
        Some(match model.protocol.as_deref().unwrap_or_default() {
            "anthropic-messages" => verify::anthropic_messages(
                &endpoint,
                &model.model_id,
                credential,
                context.timeout,
            ),
            "openai-responses" => verify::openai_responses(
                &endpoint,
                &model.model_id,
                credential,
                context.timeout,
            ),
            "google-generative-ai" | "google-vertex" => verify::google_generate(
                &endpoint,
                &model.model_id,
                credential,
                context.timeout,
            ),
            _ => verify::openai_chat(
                &endpoint,
                &model.model_id,
                credential,
                context.timeout,
            ),
        })
    }

    fn unavailable_reason(&self) -> Option<&str> {
        self.blocked.as_deref()
    }
}

/// Skills root, exposed for tests and for the host's skills page.
///
/// The bundled runtime keeps user skills under `<data_dir>/skill`; a system
/// install keeps pi's own default (`~/.pi/skills`). One function, so "where the
/// app writes a skill" and "where the catalogue scans" cannot drift.
pub fn skills_root(home: &Path) -> PathBuf {
    PiAdapter::system().skills_root_for(home)
}

#[cfg(test)]
mod tests {
    use super::{PiAdapter, declared_thinking_levels};
    use crate::runtime::adapter::RuntimeAdapter;
    use std::fs;
    use std::path::PathBuf;

    /// The rule is pi's own `getSupportedThinkingLevels`, so the cases are the
    /// ones its ladder has: a model that says nothing keeps the picker's default
    /// ladder, an explicit `reasoning: false` is `off` only, a `null` mapping
    /// removes one rung, and `xhigh`/`max` are opt-in.
    #[test]
    fn a_models_own_declaration_decides_its_thinking_levels() {
        let plain = serde_json::json!({ "id": "plain" });
        assert!(
            declared_thinking_levels(&plain).is_empty(),
            "an entry that declares nothing is unknown, not `off`"
        );

        let switched_off = serde_json::json!({ "id": "text-only", "reasoning": false });
        assert_eq!(declared_thinking_levels(&switched_off), ["off"]);

        let thinker = serde_json::json!({ "id": "thinker", "reasoning": true });
        assert_eq!(
            declared_thinking_levels(&thinker),
            ["off", "minimal", "low", "medium", "high"],
            "xhigh and max must not appear without a mapping that names them"
        );

        let narrowed = serde_json::json!({
            "id": "narrowed",
            "reasoning": true,
            "thinkingLevelMap": { "high": null, "max": "max_tokens_64k" },
        });
        assert_eq!(
            declared_thinking_levels(&narrowed),
            ["off", "minimal", "low", "medium", "max"],
            "a null mapping removes a level; a mapped max stays"
        );

        let everything = serde_json::json!({
            "id": "everything",
            "reasoning": true,
            "thinkingLevelMap": { "xhigh": "x", "max": "y" },
        });
        assert_eq!(
            declared_thinking_levels(&everything),
            ["off", "minimal", "low", "medium", "high", "xhigh", "max"]
        );
    }

    /// A skill installed by the agent itself lands in pi's own directory, not
    /// in the one Anvil writes to. Both have to be scanned, or "installed" and
    /// "visible" disagree.
    #[test]
    fn both_pi_skill_locations_are_scanned() {
        let home = scratch("skill-roots");
        fs::create_dir_all(&home).expect("home");
        let adapter = PiAdapter::system();
        let roots = adapter.skill_roots(&home, "pi");
        let paths: Vec<String> = roots
            .iter()
            .map(|root| root.path.to_string_lossy().replace('\\', "/"))
            .collect();
        assert!(
            paths.iter().any(|path| path.ends_with("/.pi/skills")),
            "the registered system root: {paths:?}"
        );
        // pi's own default follows PI_CODING_AGENT_DIR, so compare against the
        // directory this adapter resolved instead of a hard-coded spelling.
        let own = adapter
            .agent_dir(&home)
            .join("skills")
            .to_string_lossy()
            .replace('\\', "/");
        assert!(
            paths.iter().any(|path| path == &own),
            "pi's own default root {own}: {paths:?}"
        );
        let unique: std::collections::HashSet<&String> = paths.iter().collect();
        assert_eq!(unique.len(), paths.len(), "no root is scanned twice: {paths:?}");
        let _ = fs::remove_dir_all(&home);
    }

    /// The tests run the system adapter, whose agent directory is
    /// `<home>/.pi/agent`.
    fn agent(home: &std::path::Path) -> PathBuf {
        home.join(".pi").join("agent")
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "anvil-pi-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(".pi/agent")).expect("scratch dir");
        dir
    }

    /// The endpoint is what lets the catalog ask a model whether it answers.
    /// Discovered rows used to carry `None`, so the first-run seed could only
    /// guess by model id and picked the alias whose upstream was down.
    #[test]
    fn discovered_models_carry_the_provider_endpoint() {
        let home = scratch("endpoint");
        let models = serde_json::json!({
            "providers": {
                "magpie": {
                    "api": "openai-completions",
                    "baseUrl": "http://127.0.0.1:3425/v1",
                    "models": [
                        { "id": "auto/gpt-5.6-sol", "name": "GPT" },
                        { "id": "auto/deepseek-v4.1-flash", "name": "DeepSeek" }
                    ]
                }
            }
        });
        fs::write(
            home.join(".pi/agent/models.json"),
            serde_json::to_vec(&models).expect("json"),
        )
        .expect("write");

        let rows = PiAdapter::read_models(&agent(&home)).expect("read models");
        assert_eq!(rows.len(), 2);
        for row in &rows {
            assert_eq!(
                row.endpoint.as_deref(),
                Some("http://127.0.0.1:3425/v1"),
                "{} lost its endpoint",
                row.model_id
            );
        }
        let _ = fs::remove_dir_all(&home);
    }

    /// A `models.json` entry that declares its ladder reaches the catalog with
    /// it, and one that says nothing about reasoning stays unknown (an empty
    /// list) so the composer keeps its default ladder instead of claiming the
    /// model can only do `off`.
    #[test]
    fn discovered_models_carry_the_levels_their_entry_declares() {
        let home = scratch("thinking-levels");
        let models = serde_json::json!({
            "providers": {
                "magpie": {
                    "api": "openai-completions",
                    "baseUrl": "http://127.0.0.1:3425/v1",
                    "models": [
                        { "id": "auto/thinker", "reasoning": true, "thinkingLevelMap": { "high": null } },
                        { "id": "auto/plain" }
                    ]
                }
            }
        });
        fs::write(
            home.join(".pi/agent/models.json"),
            serde_json::to_vec(&models).expect("json"),
        )
        .expect("write");

        let rows = PiAdapter::read_models(&agent(&home)).expect("read models");
        let levels = |id: &str| {
            rows.iter()
                .find(|row| row.model_id == id)
                .expect("the row exists")
                .thinking_levels
                .clone()
        };
        assert_eq!(levels("auto/thinker"), ["off", "minimal", "low", "medium"]);
        assert!(
            levels("auto/plain").is_empty(),
            "an entry with no reasoning key declares nothing, not `off`"
        );
        let _ = fs::remove_dir_all(&home);
    }

    /// The window discovery reports is the one pi will really run.
    ///
    /// pi composes `modelOverrides` on top of the entry, so a corrected 500 next
    /// to a declared 1000 runs at 500 — and a catalog that reported the entry's
    /// 1000 would make the chat gauge and pi's compaction threshold disagree
    /// with the turn being cut. A model nobody wrote numbers for stays unknown
    /// rather than borrowing somebody else's.
    #[test]
    fn a_corrected_window_wins_over_the_one_the_entry_declares() {
        let home = scratch("effective-window");
        let models = serde_json::json!({
            "providers": {
                "magpie": {
                    "api": "openai-completions",
                    "baseUrl": "http://127.0.0.1:3425/v1",
                    "models": [
                        { "id": "auto/wide", "contextWindow": 1000, "maxTokens": 400 },
                        { "id": "auto/bare" }
                    ],
                    "modelOverrides": {
                        "auto/wide": { "contextWindow": 500 },
                        "auto/bare": { "maxTokens": 128 }
                    }
                }
            }
        });
        fs::write(
            home.join(".pi/agent/models.json"),
            serde_json::to_vec(&models).expect("json"),
        )
        .expect("write");

        let rows = PiAdapter::read_models(&agent(&home)).expect("read models");
        let row = |id: &str| {
            rows.iter()
                .find(|row| row.model_id == id)
                .expect("the row exists")
                .clone()
        };
        assert_eq!(
            row("auto/wide").context_window,
            Some(500),
            "the override is what pi composes last"
        );
        assert_eq!(
            row("auto/wide").max_tokens,
            Some(400),
            "a number the override does not correct keeps the entry's value"
        );
        assert_eq!(row("auto/bare").context_window, None);
        assert_eq!(row("auto/bare").max_tokens, Some(128));
        let _ = fs::remove_dir_all(&home);
    }

    /// The ladder discovery reports is the one pi composes, override included.
    #[test]
    fn a_corrected_ladder_replaces_the_one_the_entry_declares() {
        let home = scratch("effective-ladder");
        let models = serde_json::json!({
            "providers": {
                "magpie": {
                    "api": "openai-completions",
                    "baseUrl": "http://127.0.0.1:3425/v1",
                    "models": [
                        { "id": "auto/narrowed", "reasoning": true },
                    ],
                    "modelOverrides": {
                        "auto/narrowed": {
                            "reasoning": true,
                            "thinkingLevelMap": { "medium": null, "high": null }
                        }
                    }
                }
            }
        });
        fs::write(
            home.join(".pi/agent/models.json"),
            serde_json::to_vec(&models).expect("json"),
        )
        .expect("write");

        let rows = PiAdapter::read_models(&agent(&home)).expect("read models");
        assert_eq!(
            rows[0].thinking_levels,
            ["off", "minimal", "low"],
            "the editor's narrowed ladder is the one pi runs"
        );
        let _ = fs::remove_dir_all(&home);
    }

    /// A configured pi must not land the reader on "未启用模型" with a full
    /// model list underneath: the runtime's own default is what gets adopted.
    #[test]
    fn the_configured_default_model_is_marked() {
        let home = scratch("default-model");
        let models = serde_json::json!({
            "providers": {
                "magpie": {
                    "api": "openai-completions",
                    "apiKey": "sk-test",
                    "baseUrl": "http://127.0.0.1:3425/v1",
                    "models": [
                        { "id": "auto/gpt-6.1-sol" },
                        { "id": "remote-magpie/auto/deepseek-v4.1-flash" }
                    ]
                }
            }
        });
        fs::write(
            home.join(".pi/agent/models.json"),
            serde_json::to_vec(&models).expect("json"),
        )
        .expect("write models");
        fs::write(
            home.join(".pi/agent/settings.json"),
            br#"{"defaultProvider":"magpie","defaultModel":"remote-magpie/auto/deepseek-v4.1-flash"}"#,
        )
        .expect("write settings");

        let rows = PiAdapter::read_models(&agent(&home)).expect("read models");
        let default = rows
            .iter()
            .find(|row| row.is_default)
            .expect("one model must be the default");
        assert_eq!(default.model_id, "remote-magpie/auto/deepseek-v4.1-flash");
        assert!(default.enabled, "the default has to be usable");
        assert!(default.has_credential, "the provider carries an apiKey");
        assert_eq!(rows.iter().filter(|row| row.is_default).count(), 1);

        let _ = fs::remove_dir_all(&home);
    }

    /// Without a configured default the first discovered model stands in —
    /// an empty picker helps nobody.
    #[test]
    fn a_runtime_without_a_configured_default_still_offers_one() {
        let home = scratch("default-fallback");
        let models = serde_json::json!({
            "providers": {
                "magpie": { "api": "openai-completions", "models": [{ "id": "auto/a" }, { "id": "auto/b" }] }
            }
        });
        fs::write(
            home.join(".pi/agent/models.json"),
            serde_json::to_vec(&models).expect("json"),
        )
        .expect("write");
        let rows = PiAdapter::read_models(&agent(&home)).expect("read models");
        assert_eq!(rows.iter().filter(|row| row.is_default).count(), 1);
        assert!(rows.iter().any(|row| row.enabled));
        let _ = fs::remove_dir_all(&home);
    }

    /// A signed-in pi that never wrote a custom provider keeps its models in its
    /// own bundle, and `models.json` is either absent or empty. The model pi
    /// says it starts with is then the only row the app can name — and without
    /// it a working install showed 「未启用模型」 with nothing to pick.
    #[test]
    fn the_builtin_default_model_is_offered_when_models_json_is_empty() {
        let home = scratch("builtin-default");
        fs::write(
            home.join(".pi/agent/settings.json"),
            br#"{"defaultProvider":"deepseek","defaultModel":"deepseek-v4-pro"}"#,
        )
        .expect("write settings");

        let rows = PiAdapter::read_models(&agent(&home)).expect("read models");
        assert_eq!(rows.len(), 1, "the runtime's own default has to be offered");
        assert_eq!(rows[0].model_id, "deepseek-v4-pro");
        assert!(rows[0].is_default);
        assert!(rows[0].enabled, "a default nobody can pick is not a default");
        assert!(
            rows[0].thinking_levels.is_empty(),
            "settings.json names a model; it says nothing about its levels"
        );
        let _ = fs::remove_dir_all(&home);
    }

    /// A shim that cannot start must say why.
    ///
    /// "探测失败" with a generic hint told the reader nothing: a missing `node`
    /// and a blocked install directory look identical. The shim's own first line
    /// is the only fact that separates them, so the probe has to keep it.
    #[test]
    #[cfg(windows)]
    fn a_shim_that_will_not_start_reports_its_own_words() {
        let home = scratch("probe-failure");
        let shim = home.join("bin").join("pi.cmd");
        fs::create_dir_all(shim.parent().expect("parent")).expect("bin");
        fs::write(&shim, "@ECHO off\r\n>&2 ECHO 'node' is not recognized\r\nEXIT /b 1\r\n")
            .expect("write shim");

        let candidate = crate::model::RuntimeCandidate {
            runtime_id: "pi".to_string(),
            executable: shim.clone(),
            source: crate::model::InstallSource::KnownDir,
            instance: None,
        };
        let report = PiAdapter::system()
            .probe(
                &crate::runtime::adapter::ProbeContext {
                    home: home.clone(),
                    timeout: std::time::Duration::from_secs(5),
                },
                &candidate,
            )
            .expect("probe runs");

        assert_eq!(report.status, crate::model::RuntimeStatus::ProbeFailed);
        let detail = report.detail.expect("a failed probe explains itself");
        assert!(detail.contains("pi.cmd"), "names the file: {detail}");
        assert!(detail.contains("exited 1"), "names the exit status: {detail}");
        assert!(
            detail.contains("'node' is not recognized"),
            "keeps the shim's own message: {detail}"
        );

        let _ = fs::remove_dir_all(&home);
    }
}
