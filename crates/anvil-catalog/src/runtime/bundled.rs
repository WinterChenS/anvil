//! The Pi runtime that ships inside the installer (ADR 0009).
//!
//! Anvil no longer borrows whatever `pi` and `node` the machine happens to have.
//! The installer carries one Pi (the official npm package, pinned by
//! `src-tauri/runtime-pi/package-lock.json`) plus the private Node that runs it,
//! and this module is the only place that decides which files those are:
//!
//! * [`BundledPi::load`] reads `runtime/pi/manifest.json` from the Tauri resource
//!   directory, refuses a manifest built for another platform or architecture,
//!   and refuses a tree whose entry points are missing;
//! * [`BundledPi::command`] builds the one `Command` shape the rest of the host
//!   uses — `node <cli>` with `PI_CODING_AGENT_DIR` pinned to the Anvil data
//!   directory, and the inherited values that would change how Node resolves
//!   modules removed;
//! * [`agent_dir`] / [`skill_root`] answer the two questions every other module
//!   asks ("where does pi keep its config", "where do user skills live") so the
//!   catalogue, the extension installer and the skills page cannot disagree.
//!
//! The process-wide [`set_active`] is how the host tells the rest of the crate
//! that the bundle exists. Tests never rely on it: the pure functions take the
//! layout explicitly.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, RwLock};

use serde::Deserialize;

/// Subdirectory of the Tauri resource directory the installer maps to.
pub const RESOURCE_SUBDIR: &str = "runtime/pi";

/// Overrides the resource directory (dev runs, tests, a portable install).
///
/// Development builds do not have Tauri's resource copy step, so this is the
/// only way to point a `cargo run` at a staged tree without lying about where
/// the app is installed.
pub const DIR_ENV: &str = "ANVIL_BUNDLED_PI_DIR";

/// The manifest schema this build understands.
pub const SCHEMA: u32 = 2;

/// One package in the pinned `pi-subagents` runtime dependency closure.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ClosurePackage {
    pub name: String,
    pub version: String,
    pub path: String,
    pub license: String,
    pub sha256: String,
}

/// `manifest.json`, written by `anvil-devtools bundle-pi`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub schema: u32,
    pub target: String,
    pub platform: String,
    pub arch: String,
    pub node_version: String,
    pub node: String,
    pub pi_package: String,
    pub pi_version: String,
    #[serde(default)]
    pub pi_license: String,
    pub cli: String,
    pub pi_ai: String,
    pub subagent_source: String,
    pub package_dir: String,
    #[serde(default)]
    pub subagents_package: String,
    #[serde(default)]
    pub subagents_version: String,
    #[serde(default)]
    pub subagents_entry: String,
    #[serde(default)]
    pub subagents_license: String,
    #[serde(default)]
    pub subagents_license_file: String,
    #[serde(default)]
    pub subagents_closure: Vec<ClosurePackage>,
    #[serde(default)]
    pub licenses: Vec<String>,
    #[serde(default)]
    pub sha256: BTreeMap<String, String>,
}

/// One validated Pi runtime, ready to be executed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundledPi {
    /// Directory holding `manifest.json`, `node/` and `pi/`.
    pub root: PathBuf,
    /// The private Node interpreter.
    pub node: PathBuf,
    /// `dist/bundle/cli.js` — pi's entry point.
    pub cli: PathBuf,
    /// `pi-ai`'s provider bundle, which the OAuth helper imports.
    pub pi_ai: PathBuf,
    /// `examples/extensions/subagent`, which the app installs for delegation.
    pub subagent_source: PathBuf,
    /// Pi's package root (`pi/node_modules/@earendil-works/pi-coding-agent`).
    pub package_dir: PathBuf,
    /// The bundled `pi-subagents` package directory.
    pub subagents: PathBuf,
    /// `pi-subagents`'s Pi extension entry (`bundle/index.js`).
    pub subagents_entry: PathBuf,
    /// The license text shipped with `pi-subagents`.
    pub subagents_license_file: PathBuf,
    pub pi_license: String,
    pub subagents_version: String,
    pub subagents_license: String,
    /// Pi's agent directory: `PI_CODING_AGENT_DIR`, i.e. the Anvil data dir.
    pub agent_dir: PathBuf,
    /// User-level skill root: `<agent_dir>/skill`.
    pub skill_root: PathBuf,
    pub node_version: String,
    pub pi_version: String,
    /// Release target the tree was staged for (`win-x64`, …).
    pub target: String,
}

/// Platform name used in the manifest (`windows` / `macos` / `linux`).
#[must_use]
pub const fn host_platform() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

/// Architecture name used in the manifest (`x64` / `arm64`).
#[must_use]
pub const fn host_arch() -> &'static str {
    if cfg!(target_arch = "x86_64") {
        "x64"
    } else if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "unknown"
    }
}

/// What the UI and the pages need to say about the bundled runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleReport {
    pub bundled: bool,
    pub version: Option<String>,
    pub node_version: Option<String>,
    pub target: Option<String>,
    /// Where it is installed, or why it could not be loaded.
    pub root: String,
    pub error: Option<String>,
}

impl BundleReport {
    /// A runtime that is present and usable.
    #[must_use]
    pub fn ready(bundle: &BundledPi) -> Self {
        Self {
            bundled: true,
            version: Some(bundle.pi_version.clone()),
            node_version: Some(bundle.node_version.clone()),
            target: Some(bundle.target.clone()),
            root: bundle.root.display().to_string(),
            error: None,
        }
    }

    /// A runtime that should be there and is not: the reason is shown verbatim.
    #[must_use]
    pub fn broken(root: &Path, error: String) -> Self {
        Self {
            bundled: true,
            version: None,
            node_version: None,
            target: None,
            root: root.display().to_string(),
            error: Some(error),
        }
    }
}

impl BundledPi {
    /// Resolve and validate the bundle for this install.
    ///
    /// `resource_dir` is Tauri's resource directory; [`DIR_ENV`] wins when set,
    /// which is how a development build or a test points at a staged tree.
    pub fn load(resource_dir: &Path, data_dir: &Path) -> Result<Self, String> {
        let root = match std::env::var_os(DIR_ENV) {
            Some(value) if !value.is_empty() => PathBuf::from(value),
            _ => resource_dir.join(RESOURCE_SUBDIR),
        };
        Self::from_dir(&root, data_dir)
    }

    /// Validate a specific directory. Every failure names the file at fault: the
    /// page shows this string to a user whose install is broken.
    pub fn from_dir(root: &Path, data_dir: &Path) -> Result<Self, String> {
        let manifest_path = root.join("manifest.json");
        let text = std::fs::read_to_string(&manifest_path).map_err(|error| {
            format!(
                "the bundled Pi runtime is missing ({}): {error}",
                manifest_path.display()
            )
        })?;
        let manifest: Manifest = serde_json::from_str(&text).map_err(|error| {
            format!(
                "the bundled Pi manifest {} cannot be read: {error}",
                manifest_path.display()
            )
        })?;
        if manifest.schema != SCHEMA {
            return Err(format!(
                "the bundled Pi runtime is version {} but this build understands {}; reinstall Anvil",
                manifest.schema, SCHEMA
            ));
        }
        if manifest.platform != host_platform() || manifest.arch != host_arch() {
            return Err(format!(
                "the bundled Pi runtime is built for {}/{} but this app runs on {}/{}; reinstall Anvil",
                manifest.platform,
                manifest.arch,
                host_platform(),
                host_arch()
            ));
        }
        let root = plain(root);
        let node = resolve(&root, &manifest.node)?;
        let cli = resolve(&root, &manifest.cli)?;
        let pi_ai = resolve(&root, &manifest.pi_ai)?;
        let subagent_source = resolve(&root, &manifest.subagent_source)?;
        let package_dir = resolve(&root, &manifest.package_dir)?;
        let subagents = resolve(&root, &manifest.subagents_package)?;
        let subagents_entry = resolve(&root, &manifest.subagents_entry)?;
        let subagents_license_file = resolve(&root, &manifest.subagents_license_file)?;
        if manifest.pi_license.trim().is_empty() {
            return Err(format!(
                "the bundled Pi manifest {} records no license for {}",
                manifest_path.display(),
                manifest.pi_package
            ));
        }
        if manifest.subagents_license.trim().is_empty() {
            return Err(format!(
                "the bundled Pi manifest {} records no license for pi-subagents",
                manifest_path.display()
            ));
        }
        if manifest.subagents_closure.is_empty() {
            return Err(format!(
                "the bundled Pi manifest {} contains no pi-subagents dependency closure",
                manifest_path.display()
            ));
        }
        for package in &manifest.subagents_closure {
            let path = resolve(&root, &package.path)?;
            if !path.is_dir() {
                return Err(format!(
                    "the bundled Pi runtime is incomplete: {} is not a directory",
                    path.display()
                ));
            }
            if package.name.trim().is_empty()
                || package.version.trim().is_empty()
                || package.license.trim().is_empty()
                || package.sha256.trim().is_empty()
            {
                return Err(format!(
                    "the bundled Pi manifest {} has an incomplete closure record for {:?}",
                    manifest_path.display(),
                    package.path
                ));
            }
        }
        let subagents_meta = std::fs::read_to_string(subagents.join("package.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
        let Some(subagents_meta) = subagents_meta else {
            return Err(format!(
                "the bundled Pi runtime is incomplete: {}/package.json cannot be read; reinstall Anvil",
                subagents.display()
            ));
        };
        let name = subagents_meta.get("name").and_then(serde_json::Value::as_str);
        let version = subagents_meta
            .get("version")
            .and_then(serde_json::Value::as_str);
        let license = subagents_meta
            .get("license")
            .and_then(serde_json::Value::as_str);
        if name != Some("pi-subagents")
            || version != Some(manifest.subagents_version.as_str())
            || license != Some(manifest.subagents_license.as_str())
        {
            return Err(format!(
                "the bundled pi-subagents manifest disagrees with {}: expected {} {}, found {:?}/{:?}/{:?}; reinstall Anvil",
                subagents.join("package.json").display(),
                manifest.subagents_version,
                manifest.subagents_license,
                name,
                version,
                license
            ));
        }
        Ok(Self {
            root,
            node,
            cli,
            pi_ai,
            subagent_source,
            package_dir,
            subagents,
            subagents_entry,
            subagents_license_file,
            pi_license: manifest.pi_license,
            subagents_version: manifest.subagents_version,
            subagents_license: manifest.subagents_license,
            agent_dir: plain(data_dir),
            skill_root: plain(data_dir).join("skill"),
            node_version: manifest.node_version,
            pi_version: manifest.pi_version,
            target: manifest.target,
        })
    }

    /// The command prefix every pi spawn starts from: `node <cli>`.
    ///
    /// Callers append their own arguments (and their own `cwd`), which is what
    /// keeps the version probe, the RPC session and the OAuth helper on the same
    /// interpreter and the same agent directory.
    #[must_use]
    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.node);
        command.arg(&self.cli);
        command.env("PI_CODING_AGENT_DIR", &self.agent_dir);
        // The agent installs skills by writing directories, so it needs one
        // stable spelling of the place the skills page reads. Without it a
        // model guesses `~/.pi/skills` or `.pi/skills`, and the skill exists on
        // disk but never appears in the app.
        command.env("ANVIL_SKILL_ROOT", &self.skill_root);
        for (key, value) in self.environment() {
            command.env(key, value);
        }
        // The bundle is the only pi this build runs: a machine-wide value that
        // pointed Node (or pi) at another installation must not win.
        for key in ["PI_PACKAGE_DIR", "NODE_PATH", "NODE_OPTIONS"] {
            command.env_remove(key);
        }
        crate::runtime::process::hide_console(&mut command);
        command
    }

    /// Environment a bundled spawn carries.
    ///
    /// `PATH` gets the private Node's own directory first, so anything pi shells
    /// out to that calls `node` by name finds the interpreter that matches the
    /// runtime instead of an older one earlier on the machine's PATH.
    #[must_use]
    pub fn environment(&self) -> Vec<(String, String)> {
        let mut environment = vec![(
            "PI_CODING_AGENT_DIR".to_string(),
            self.agent_dir.display().to_string(),
        )];
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some(parent) = self.node.parent() {
            dirs.push(parent.to_path_buf());
        }
        if let Some(existing) = std::env::var_os("PATH") {
            dirs.extend(std::env::split_paths(&existing));
        }
        if let Ok(joined) = std::env::join_paths(dirs) {
            environment.push(("PATH".to_string(), joined.to_string_lossy().into_owned()));
        }
        environment
    }

    /// `--version` output of the bundled CLI, as reported by the CLI itself.
    ///
    /// Used by the tests and by the settings page's "what is actually running"
    /// line; it spawns the same command a session would.
    pub fn probe_version(&self, timeout: std::time::Duration) -> Result<String, String> {
        let mut command = self.command();
        command.arg("--version");
        let output = crate::runtime::process::run_prepared(
            command,
            &self.cli.display().to_string(),
            timeout,
            |_| {},
        )
        .map_err(|error| error.to_string())?;
        let text = output.text();
        let first = text.lines().next().unwrap_or("").trim().to_string();
        if output.code == Some(0) && !first.is_empty() {
            Ok(first)
        } else {
            Err(format!(
                "the bundled pi did not answer --version (exit {:?}): {first}",
                output.code
            ))
        }
    }
}

/// Join a manifest-relative path, refusing anything that escapes the bundle.
///
/// A manifest is data on disk; a tampered one must not be able to point the host
/// at an executable somewhere else on the machine.
/// Strip the Windows verbatim prefix Tauri hands out with `resource_dir()`.
///
/// Tauri canonicalizes the install directory, so every resource arrives as
/// `\\?\D:\...`. Passing that form to `node <script>` looks equivalent to
/// Windows but not to the script: Pi resolves its own package files from the
/// script path, and a verbatim path makes that resolution fail — it then reports
/// Node's version instead of its own (24.16.0 where 1.6.0 was meant), which is
/// what the catalogue stored before this existed. The paths are still the same
/// files; only the spelling changes.
#[cfg_attr(not(windows), allow(dead_code))]
fn plain(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.as_os_str().to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

fn resolve(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let candidate = Path::new(relative);
    if candidate.is_absolute()
        || candidate
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err(format!(
            "the bundled Pi manifest names {relative:?}, which is outside the runtime directory"
        ));
    }
    let path = root.join(candidate);
    // The entry points are files; the sub-agent *example* is a directory. Both
    // have to exist for the host to do its job.
    if !path.exists() {
        return Err(format!(
            "the bundled Pi runtime is incomplete: {} is missing; reinstall Anvil",
            path.display()
        ));
    }
    Ok(path)
}

/// Register `<data_dir>/skill` with pi as a skill directory.
///
/// Pi discovers user skills from `settings.json`'s `skills` list. The bundled
/// runtime's skill root is `<agent_dir>/skill`, which pi knows nothing about, so
/// the app has to say it — otherwise the skills page writes folders pi never
/// loads, which looks exactly like "the feature does not work".
///
/// Read-modify-write, and idempotent: a `skills` list that already names this
/// directory is left byte-for-byte alone, an existing list keeps every entry it
/// had, and a value of the wrong shape is reported instead of replaced. Called
/// on every startup and after a skill is added, so "run twice" is the normal
/// case, not an edge case.
///
/// Returns `Ok(true)` when the file changed.
pub fn ensure_skill_root(bundle: &BundledPi) -> Result<bool, String> {
    let settings_path = bundle.agent_dir.join("settings.json");
    let mut root = bundle.skill_root.clone();
    std::fs::create_dir_all(&root)
        .map_err(|error| format!("create {}: {error}", root.display()))?;
    // Compare on the path pi would compute, not on the spelling we have.
    root = std::fs::canonicalize(&root).unwrap_or(root);
    let root_text = root.display().to_string();

    let existing = std::fs::read_to_string(&settings_path).ok();
    let mut settings: serde_json::Value = match &existing {
        Some(text) if !text.trim().is_empty() => serde_json::from_str(text).map_err(|error| {
            format!(
                "{} does not parse ({error}); fix or move it before Anvil can register its skill                  directory",
                settings_path.display()
            )
        })?,
        _ => serde_json::json!({}),
    };
    if !settings.is_object() {
        return Err(format!(
            "{} is not a JSON object; Anvil will not rewrite it",
            settings_path.display()
        ));
    }
    let already = settings
        .get("skills")
        .and_then(|value| value.as_array())
        .is_some_and(|entries| {
            entries.iter().any(|entry| {
                entry.as_str().is_some_and(|value| {
                    let value = std::fs::canonicalize(value)
                        .map(|path| path.display().to_string())
                        .unwrap_or_else(|_| value.to_string());
                    same_path(&value, &root_text)
                })
            })
        });
    if already {
        return Ok(false);
    }
    match settings.get_mut("skills") {
        Some(serde_json::Value::Array(entries)) => {
            entries.push(serde_json::Value::String(root_text))
        }
        Some(_) => {
            return Err(format!(
                "{} has a `skills` value Anvil cannot extend; leave it alone or make it a list",
                settings_path.display()
            ));
        }
        None => {
            settings["skills"] =
                serde_json::Value::Array(vec![serde_json::Value::String(root_text)]);
        }
    }
    let body = serde_json::to_string_pretty(&settings).map_err(|error| error.to_string())?;
    if let Some(parent) = settings_path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    // Write through a temporary file: a crash mid-write must not leave pi with a
    // truncated settings.json (the same rule the host uses for preferences).
    let temporary = settings_path.with_extension("json.tmp");
    std::fs::write(
        &temporary,
        format!(
            "{body}
"
        ),
    )
    .map_err(|error| format!("write {}: {error}", temporary.display()))?;
    std::fs::rename(&temporary, &settings_path)
        .map_err(|error| format!("replace {}: {error}", settings_path.display()))?;
    Ok(true)
}

fn same_path(left: &str, right: &str) -> bool {
    if cfg!(windows) {
        left.eq_ignore_ascii_case(right)
    } else {
        left == right
    }
}

/// The UUID this installation presents to providers that ask for one.
///
/// OpenAI's ChatGPT sign-in refuses to start without a device id
/// (`ext_agent_host_id: urn:uuid:…`), and pi's own CLI reads it from
/// `settings.json` under `deviceId`. Anvil hands pi its own data directory, so
/// the same key is the right home here: one installation, one id, and the pi
/// CLI would reuse it if it were ever pointed at this directory.
///
/// Read-modify-write like [`ensure_skill_root`]: an existing valid id is
/// returned untouched, other settings are preserved, and a file Anvil cannot
/// understand is reported instead of replaced.
pub fn ensure_device_id(bundle: &BundledPi) -> Result<String, String> {
    let settings_path = bundle.agent_dir.join("settings.json");
    let existing = std::fs::read_to_string(&settings_path).ok();
    let mut settings: serde_json::Value = match &existing {
        Some(text) if !text.trim().is_empty() => serde_json::from_str(text).map_err(|error| {
            format!(
                "{} does not parse ({error}); fix or move it before Anvil can sign in",
                settings_path.display()
            )
        })?,
        _ => serde_json::json!({}),
    };
    if !settings.is_object() {
        return Err(format!(
            "{} is not a JSON object; Anvil will not rewrite it",
            settings_path.display()
        ));
    }
    if let Some(id) = settings.get("deviceId").and_then(serde_json::Value::as_str) {
        if is_uuid(id) {
            return Ok(id.to_string());
        }
    }
    // A malformed value is replaced: pi's own getOrCreateDeviceId does the same,
    // and a login that cannot start is worse than a new installation id.
    let id = uuid::Uuid::new_v4().to_string();
    settings["deviceId"] = serde_json::Value::String(id.clone());
    let body = serde_json::to_string_pretty(&settings).map_err(|error| error.to_string())?;
    if let Some(parent) = settings_path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let temporary = settings_path.with_extension("json.tmp");
    std::fs::write(&temporary, format!("{body}\n"))
        .map_err(|error| format!("write {}: {error}", temporary.display()))?;
    std::fs::rename(&temporary, &settings_path)
        .map_err(|error| format!("replace {}: {error}", settings_path.display()))?;
    Ok(id)
}

fn is_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}


static ACTIVE: RwLock<Option<Arc<BundledPi>>> = RwLock::new(None);

/// Install the bundle as this process's pi runtime.
///
/// Called once during desktop startup. Everything that used to resolve `pi`
/// from the environment asks [`agent_dir`] / [`skill_root`] instead, so the
/// switch happens in one place.
pub fn set_active(bundle: Arc<BundledPi>) {
    if let Ok(mut slot) = ACTIVE.write() {
        *slot = Some(bundle);
    }
}

/// The bundle this process runs, if startup loaded one.
#[must_use]
pub fn active() -> Option<Arc<BundledPi>> {
    ACTIVE.read().ok().and_then(|slot| slot.clone())
}

/// Pi's agent directory: the bundle's data root when one is active, otherwise
/// `PI_CODING_AGENT_DIR` and finally `~/.pi/agent`.
#[must_use]
pub fn agent_dir() -> Option<PathBuf> {
    if let Some(bundle) = active() {
        return Some(bundle.agent_dir.clone());
    }
    if let Some(dir) = std::env::var_os("PI_CODING_AGENT_DIR")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    home().map(|home| home.join(".pi").join("agent"))
}

/// User-level skill root: `<agent_dir>/skill` for the bundle, `~/.pi/skills` for
/// an external install (the location pi itself uses).
#[must_use]
pub fn skill_root() -> Option<PathBuf> {
    if let Some(bundle) = active() {
        return Some(bundle.skill_root.clone());
    }
    home().map(|home| home.join(".pi").join("skills"))
}

/// User home, as the rest of the crate resolves it.
#[must_use]
pub fn home() -> Option<PathBuf> {
    for key in ["USERPROFILE", "HOME"] {
        if let Some(value) = std::env::var_os(key)
            && !value.is_empty()
        {
            return Some(PathBuf::from(value));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join(".tmp")
            .join("test")
            .join("bundled-pi")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch");
        dir
    }

    fn write_manifest(root: &Path, manifest: &str) {
        std::fs::write(root.join("manifest.json"), manifest).expect("write manifest");
    }

    fn good_manifest() -> String {
        let arch = host_arch();
        let platform = host_platform();
        format!(
            r#"{{
  "schema": 2,
  "target": "{platform}-{arch}",
  "platform": "{platform}",
  "arch": "{arch}",
  "nodeVersion": "24.16.0",
  "node": "node/bin/node",
  "piPackage": "@earendil-works/pi-coding-agent",
  "piVersion": "1.6.0",
  "piLicense": "MIT",
  "cli": "pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js",
  "piAi": "pi/node_modules/@earendil-works/pi-ai/dist/providers/all.js",
  "subagentSource": "pi/node_modules/@earendil-works/pi-coding-agent/examples/extensions/subagent",
  "packageDir": "pi/node_modules/@earendil-works/pi-coding-agent",
  "subagentsPackage": "pi/node_modules/pi-subagents",
  "subagentsVersion": "0.91.0",
  "subagentsEntry": "pi/node_modules/pi-subagents/bundle/index.js",
  "subagentsLicense": "MIT",
  "subagentsLicenseFile": "pi/node_modules/pi-subagents/LICENSE",
  "subagentsClosure": [
    {{
      "name": "pi-subagents",
      "version": "0.91.0",
      "path": "pi/node_modules/pi-subagents",
      "license": "MIT",
      "sha256": "00"
    }}
  ],
  "licenses": ["node/LICENSE", "pi/node_modules/pi-subagents/LICENSE"]
}}"#
        )
    }

    fn stage(root: &Path) {
        for (relative, bytes) in [
            ("node/bin/node", "#!/bin/sh\n"),
            (
                "pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js",
                "// cli",
            ),
            (
                "pi/node_modules/@earendil-works/pi-ai/dist/providers/all.js",
                "export {}",
            ),
            (
                "pi/node_modules/@earendil-works/pi-coding-agent/examples/extensions/subagent/index.ts",
                "//",
            ),
            (
                "pi/node_modules/pi-subagents/package.json",
                r#"{"name":"pi-subagents","version":"0.91.0","license":"MIT","pi":{"extensions":["./bundle/index.js"]}}"#,
            ),
            (
                "pi/node_modules/pi-subagents/bundle/index.js",
                "// extension",
            ),
            ("pi/node_modules/pi-subagents/LICENSE", "MIT\n"),
        ] {
            let path = root.join(relative);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(path, bytes).expect("write");
        }
    }

    #[test]
    fn a_staged_bundle_loads_with_the_data_root_as_its_agent_dir() {
        let root = scratch("load");
        stage(&root);
        write_manifest(&root, &good_manifest());
        let data = root.join("data");
        let bundle = BundledPi::from_dir(&root, &data).expect("valid bundle");
        assert_eq!(bundle.agent_dir, data);
        assert_eq!(bundle.skill_root, data.join("skill"));
        assert_eq!(bundle.pi_version, "1.6.0");
        assert_eq!(bundle.node_version, "24.16.0");
        assert!(bundle.cli.ends_with("dist/bundle/cli.js"));
    }

    /// Tauri's `resource_dir()` canonicalizes into a `\\?\` path. That spelling
    /// breaks Pi's own package resolution (it then reports Node's version), so
    /// the loaded bundle must carry ordinary paths even when it was handed a
    /// verbatim root.
    #[cfg(windows)]
    #[test]
    fn a_verbatim_install_path_is_spelled_plainly() {
        let root = scratch("verbatim");
        stage(&root);
        write_manifest(&root, &good_manifest());
        // `canonicalize` is what hands Tauri its verbatim spelling.
        let verbatim = root.canonicalize().expect("canonical root");
        assert!(verbatim.to_string_lossy().starts_with(r"\\?\"));
        let bundle = BundledPi::from_dir(&verbatim, &root.join("data")).expect("valid bundle");
        for path in [&bundle.root, &bundle.node, &bundle.cli, &bundle.pi_ai] {
            assert!(
                !path.to_string_lossy().starts_with(r"\\?\"),
                "{} still carries the verbatim prefix",
                path.display()
            );
        }
        assert!(bundle.cli.ends_with("dist/bundle/cli.js"));
    }

    /// The failure the installer check exists to prevent: a tree that is missing
    /// the one file the host executes.
    #[test]
    fn a_bundle_without_the_cli_is_refused_and_names_the_file() {
        let root = scratch("no-cli");
        stage(&root);
        write_manifest(&root, &good_manifest());
        std::fs::remove_file(
            root.join("pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js"),
        )
        .expect("remove cli");
        let error = BundledPi::from_dir(&root, &root.join("data")).expect_err("must fail");
        assert!(error.contains("cli.js"), "{error}");
        assert!(error.contains("incomplete"), "{error}");
    }

    /// A bundle staged for another platform would install cleanly and then fail
    /// with an unhelpful "not a valid Win32 application" on the user's machine.
    #[test]
    fn a_bundle_for_another_platform_is_refused() {
        let root = scratch("wrong-platform");
        stage(&root);
        let manifest = good_manifest().replace(
            &format!("\"platform\": \"{}\"", host_platform()),
            "\"platform\": \"plan9\"",
        );
        write_manifest(&root, &manifest);
        let error = BundledPi::from_dir(&root, &root.join("data")).expect_err("must fail");
        assert!(error.contains("plan9"), "{error}");
        assert!(error.contains(host_platform()), "{error}");
    }

    #[test]
    fn a_manifest_from_the_old_schema_is_refused() {
        let root = scratch("old-schema");
        stage(&root);
        write_manifest(&root, &good_manifest().replace("\"schema\": 2", "\"schema\": 1"));
        let error = BundledPi::from_dir(&root, &root.join("data")).expect_err("old schema must fail");
        assert!(error.contains("version 1"), "{error}");
        assert!(error.contains("understands 2"), "{error}");
        assert!(error.contains("reinstall Anvil"), "{error}");
    }

    #[test]
    fn a_manifest_that_points_outside_the_bundle_is_refused() {
        let root = scratch("escape");
        stage(&root);
        let manifest =
            good_manifest().replace("\"node\": \"node/bin/node\"", "\"node\": \"../node\"");
        write_manifest(&root, &manifest);
        let error = BundledPi::from_dir(&root, &root.join("data")).expect_err("must fail");
        assert!(error.contains("outside the runtime directory"), "{error}");
    }

    #[test]
    fn a_missing_manifest_says_so_instead_of_starting_nothing() {
        let root = scratch("no-manifest");
        let error = BundledPi::from_dir(&root, &root.join("data")).expect_err("must fail");
        assert!(error.contains("bundled Pi runtime is missing"), "{error}");
    }

    /// The command is the contract every spawn shares: node, then the CLI, then
    /// whatever the caller adds, with the data directory pinned.
    #[test]
    fn the_command_pins_node_the_cli_and_the_agent_directory() {
        let root = scratch("command");
        stage(&root);
        write_manifest(&root, &good_manifest());
        let data = root.join("data");
        let bundle = BundledPi::from_dir(&root, &data).expect("valid bundle");
        let mut command = bundle.command();
        command.arg("--mode").arg("rpc");
        assert_eq!(command.get_program(), bundle.node.as_os_str());
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            vec![
                bundle.cli.to_string_lossy().into_owned(),
                "--mode".to_string(),
                "rpc".to_string()
            ]
        );
        let env: Vec<String> = command
            .get_envs()
            .map(|(key, value)| {
                format!(
                    "{}={}",
                    key.to_string_lossy(),
                    value.unwrap_or_default().to_string_lossy()
                )
            })
            .collect();
        assert!(
            env.iter()
                .any(|entry| entry == &format!("PI_CODING_AGENT_DIR={}", data.display())),
            "{env:?}"
        );
        // Present and empty is how a `Command` records a removal.
        for removed in ["PI_PACKAGE_DIR", "NODE_PATH", "NODE_OPTIONS"] {
            assert!(
                command
                    .get_envs()
                    .any(|(key, value)| key.eq_ignore_ascii_case(removed) && value.is_none()),
                "{removed} must be cleared, got {env:?}"
            );
        }
        let node_dir = bundle
            .node
            .parent()
            .expect("node dir")
            .to_string_lossy()
            .into_owned();
        assert!(
            env.iter()
                .any(|entry| entry.starts_with("PATH=") && entry.contains(&node_dir)),
            "the private node must come first on PATH: {env:?}"
        );
    }

    /// Pi only loads skill directories listed in `settings.json`. Registering
    /// ours has to be idempotent and has to leave the user's own entries alone:
    /// it runs on every startup.
    #[test]
    fn the_skill_root_is_registered_once_and_keeps_existing_entries() {
        let root = scratch("skill-root");
        stage(&root);
        write_manifest(&root, &good_manifest());
        let data = root.join("data");
        let bundle = BundledPi::from_dir(&root, &data).expect("valid bundle");
        std::fs::create_dir_all(&data).expect("data dir");
        std::fs::write(
            data.join("settings.json"),
            br#"{"defaultModel":"m","skills":["C:/somewhere/else"]}"#,
        )
        .expect("settings");

        assert!(
            ensure_skill_root(&bundle).expect("register"),
            "first run changes the file"
        );
        let text = std::fs::read_to_string(data.join("settings.json")).expect("read");
        let value: serde_json::Value = serde_json::from_str(&text).expect("parse");
        let skills = value["skills"].as_array().expect("skills list");
        assert_eq!(skills.len(), 2, "{text}");
        assert_eq!(skills[0], "C:/somewhere/else", "the user's entry is kept");
        assert_eq!(value["defaultModel"], "m", "other settings are untouched");

        assert!(
            !ensure_skill_root(&bundle).expect("second run"),
            "a second startup must not rewrite the file"
        );
        assert_eq!(
            std::fs::read_to_string(data.join("settings.json")).expect("read"),
            text
        );
    }

    #[test]
    fn the_skill_root_is_created_on_a_blank_install() {
        let root = scratch("skill-root-blank");
        stage(&root);
        write_manifest(&root, &good_manifest());
        let data = root.join("data");
        let bundle = BundledPi::from_dir(&root, &data).expect("valid bundle");
        assert!(ensure_skill_root(&bundle).expect("register"));
        assert!(data.join("skill").is_dir(), "the skill root has to exist");
        let text = std::fs::read_to_string(data.join("settings.json")).expect("read");
        assert!(text.contains("skills"), "{text}");
    }

    /// A settings file Anvil cannot understand is reported, never replaced: it
    /// may hold the user's own configuration.
    #[test]
    fn an_unreadable_settings_file_is_reported_not_overwritten() {
        let root = scratch("skill-root-broken");
        stage(&root);
        write_manifest(&root, &good_manifest());
        let data = root.join("data");
        let bundle = BundledPi::from_dir(&root, &data).expect("valid bundle");
        std::fs::create_dir_all(&data).expect("data dir");
        std::fs::write(data.join("settings.json"), b"{not json").expect("settings");
        let error = ensure_skill_root(&bundle).expect_err("must refuse");
        assert!(error.contains("does not parse"), "{error}");
        assert_eq!(
            std::fs::read_to_string(data.join("settings.json")).expect("read"),
            "{not json"
        );
    }

    /// ChatGPT's sign-in needs a device id before it can build the authorization
    /// URL. It has to be created once, kept, and reused — a new id every login
    /// would register a new installation with OpenAI each time.
    #[test]
    fn the_device_id_is_created_once_and_reused() {
        let root = scratch("device-id");
        stage(&root);
        write_manifest(&root, &good_manifest());
        let data = root.join("data");
        let bundle = BundledPi::from_dir(&root, &data).expect("valid bundle");

        let first = ensure_device_id(&bundle).expect("create");
        assert!(is_uuid(&first), "{first}");
        let text = std::fs::read_to_string(data.join("settings.json")).expect("read");
        let value: serde_json::Value = serde_json::from_str(&text).expect("parse");
        assert_eq!(value["deviceId"], first);

        assert_eq!(ensure_device_id(&bundle).expect("reuse"), first);
        assert_eq!(
            std::fs::read_to_string(data.join("settings.json")).expect("read"),
            text,
            "a second login must not rewrite the file"
        );
    }

    /// An id pi already wrote, and every other setting, must come back
    /// untouched: the file belongs to the runtime, not to this one feature.
    #[test]
    fn an_existing_device_id_is_used_as_it_is() {
        let root = scratch("device-id-existing");
        stage(&root);
        write_manifest(&root, &good_manifest());
        let data = root.join("data");
        let bundle = BundledPi::from_dir(&root, &data).expect("valid bundle");
        std::fs::create_dir_all(&data).expect("data dir");
        let original = r#"{"deviceId":"3f0c4a52-7d1e-4a3a-9d1f-6a2b9c8d5e10","defaultModel":"m","skills":[]}"#;
        std::fs::write(data.join("settings.json"), original).expect("settings");

        assert_eq!(
            ensure_device_id(&bundle).expect("read"),
            "3f0c4a52-7d1e-4a3a-9d1f-6a2b9c8d5e10"
        );
        assert_eq!(
            std::fs::read_to_string(data.join("settings.json")).expect("read"),
            original
        );
    }

    /// A value that is not a UUID would make OpenAI reject the login, so it is
    /// replaced — but the rest of the file still survives.
    #[test]
    fn a_malformed_device_id_is_replaced_without_losing_settings() {
        let root = scratch("device-id-broken");
        stage(&root);
        write_manifest(&root, &good_manifest());
        let data = root.join("data");
        let bundle = BundledPi::from_dir(&root, &data).expect("valid bundle");
        std::fs::create_dir_all(&data).expect("data dir");
        std::fs::write(
            data.join("settings.json"),
            br#"{"deviceId":"not-a-uuid","defaultModel":"m"}"#,
        )
        .expect("settings");

        let id = ensure_device_id(&bundle).expect("replace");
        assert!(is_uuid(&id), "{id}");
        let text = std::fs::read_to_string(data.join("settings.json")).expect("read");
        let value: serde_json::Value = serde_json::from_str(&text).expect("parse");
        assert_eq!(value["defaultModel"], "m", "other settings are kept");
        assert_eq!(value["deviceId"], id);
    }

    #[test]
    fn a_path_with_spaces_and_unicode_survives_the_command() {
        let root = scratch("路径 with space");
        stage(&root);
        write_manifest(&root, &good_manifest());
        let data = root.join("数据 根");
        let bundle = BundledPi::from_dir(&root, &data).expect("valid bundle");
        let command = bundle.command();
        assert_eq!(command.get_program(), bundle.node.as_os_str());
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, vec![bundle.cli.to_string_lossy().into_owned()]);
        assert!(bundle.agent_dir.ends_with("数据 根"));
    }
}
