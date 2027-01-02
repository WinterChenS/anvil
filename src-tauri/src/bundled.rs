//! The Pi runtime that ships with Anvil (ADR 0009).
//!
//! Startup is the one place that turns the installer's resource directory into
//! the runtime every other module uses. Doing it here — and publishing the
//! result with [`anvil_catalog::runtime::bundled::set_active`] — is what makes
//! "the app runs the Pi it carries" true everywhere: the catalogue's probe, the
//! session adapter, the OAuth helper, the skills page and the sub-agent files
//! all read the same paths.
//!
//! A bundle that cannot be loaded is **not** a reason to fail startup: the
//! window has to open so it can say what is wrong and offer a reinstall. The
//! error is kept next to the state and reported by the surfaces that need pi.

use std::path::Path;
use std::sync::Arc;

use anvil_catalog::runtime::bundled::BundledPi;
use serde::Serialize;
use tauri::Manager;

/// Resource directory of this install, resolved by Tauri.
fn resource_dir(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    app.path()
        .resource_dir()
        .map_err(|error| format!("cannot locate Anvil's install resources: {error}"))
}

/// The only Pi and pi-subagents versions this Anvil build is allowed to run.
/// Pi 1.11.0 is required globally; an older bundle must fail at startup rather
/// than fall through to legacy behavior.
pub const REQUIRED_PI_VERSION: &str = "1.11.0";
pub const REQUIRED_SUBAGENTS_VERSION: &str = "0.91.0";

fn validate_bundle_versions(bundle: &BundledPi) -> Result<(), String> {
    if bundle.pi_version != REQUIRED_PI_VERSION {
        return Err(format!(
            "Anvil requires bundled Pi {REQUIRED_PI_VERSION}, but the installed bundle is {}; reinstall Anvil with the current runtime",
            bundle.pi_version
        ));
    }
    if bundle.subagents_version != REQUIRED_SUBAGENTS_VERSION {
        return Err(format!(
            "Anvil requires bundled pi-subagents {REQUIRED_SUBAGENTS_VERSION}, but the installed bundle is {}; reinstall Anvil with the current runtime",
            bundle.subagents_version
        ));
    }
    Ok(())
}

fn load_bundle(resources: &Path, data_dir: &Path) -> Result<BundledPi, String> {
    let bundle = BundledPi::load(resources, data_dir)?;
    validate_bundle_versions(&bundle)?;
    Ok(bundle)
}

/// Load and publish the bundled runtime for this process.
///
/// Returns the error instead of propagating it: a broken install still opens.
pub fn load(app: &tauri::AppHandle, data_dir: &Path) -> Result<Arc<BundledPi>, String> {
    let resources = resource_dir(app)?;
    let bundle = load_bundle(&resources, data_dir)?;
    let bundle = Arc::new(bundle);
    anvil_catalog::runtime::bundled::set_active(Arc::clone(&bundle));
    Ok(bundle)
}

/// Where the runtime lives, for a log line that has to work even when the load
/// failed (the manifest may be missing, the directory may not be).
#[must_use]
pub fn describe_location(app: &tauri::AppHandle) -> String {
    let override_dir = std::env::var_os(anvil_catalog::runtime::bundled::DIR_ENV);
    if let Some(dir) = override_dir.filter(|value| !value.is_empty()) {
        return format!(
            "{} (from {})",
            dir.to_string_lossy(),
            anvil_catalog::runtime::bundled::DIR_ENV
        );
    }
    match resource_dir(app) {
        Ok(dir) => dir
            .join(anvil_catalog::runtime::bundled::RESOURCE_SUBDIR)
            .display()
            .to_string(),
        Err(error) => error,
    }
}

/// What the settings page and the first-run wizard render about the runtime this
/// install carries.
///
/// Two states, and the second one is the whole point of the type: a tree that
/// cannot be loaded is **damaged**, not missing. "Not installed" would offer to
/// install `pi` — via npm, from the internet — which is exactly the path ADR
/// 0009 removed. The `error` string is the loader's own text, unedited, so the
/// page can show the file that is at fault and what fixes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BundledPiStatus {
    /// `bundled` when the runtime is usable, `damaged` when it is not.
    pub state: &'static str,
    /// Pi's own version, from the manifest. `None` when it could not be read.
    pub version: Option<String>,
    pub node_version: Option<String>,
    /// Directory the installer put the runtime in.
    pub install_root: String,
    /// Private Node interpreter, and the CLI it runs.
    pub node_path: String,
    pub cli_path: String,
    /// `PI_CODING_AGENT_DIR`: the Anvil data directory.
    pub agent_dir: String,
    /// User-level skill root, `<data_dir>/skill`.
    pub skill_root: String,
    /// The Anvil data directory this runtime reads and writes.
    pub data_dir: String,
    /// Why the runtime is unusable; `None` when it is fine.
    pub error: Option<String>,
}

impl BundledPiStatus {
    /// A runtime that is present and usable.
    #[must_use]
    pub fn ready(bundle: &BundledPi, data_dir: &Path) -> Self {
        Self {
            state: "bundled",
            version: Some(bundle.pi_version.clone()),
            node_version: Some(bundle.node_version.clone()),
            install_root: bundle.root.display().to_string(),
            node_path: bundle.node.display().to_string(),
            cli_path: bundle.cli.display().to_string(),
            agent_dir: bundle.agent_dir.display().to_string(),
            skill_root: bundle.skill_root.display().to_string(),
            data_dir: data_dir.display().to_string(),
            error: None,
        }
    }

    /// A runtime that should be there and is not.
    ///
    /// The paths are the ones the app would have used, and the version fields are
    /// empty: there is no runtime to ask, and reporting the version the manifest
    /// promised would be a claim about a file that is gone.
    #[must_use]
    pub fn damaged(error: &str, install_root: &str, data_dir: &Path) -> Self {
        Self {
            state: "damaged",
            version: None,
            node_version: None,
            install_root: install_root.to_string(),
            node_path: String::new(),
            cli_path: String::new(),
            agent_dir: data_dir.display().to_string(),
            skill_root: data_dir.join("skill").display().to_string(),
            data_dir: data_dir.display().to_string(),
            error: Some(error.to_string()),
        }
    }
}

/// The runtime this install carries, as the settings page needs it.
///
/// Answers in both states, and never with "pi is not installed": the only two
/// answers are "here is the one that ships with Anvil" and "the one that ships
/// with Anvil is broken, and here is why".
#[tauri::command]
pub fn pi_runtime_status(
    app: tauri::AppHandle,
    host: tauri::State<'_, crate::state::HostState>,
) -> BundledPiStatus {
    let data_dir = host.config.data_dir.clone();
    match host.loaded_pi() {
        Some(bundle) => BundledPiStatus::ready(&bundle, &data_dir),
        None => BundledPiStatus::damaged(
            &host
                .pi_error()
                .unwrap_or_else(|| "the bundled Pi runtime was not loaded at startup".to_string()),
            &describe_location(&app),
            &data_dir,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn fixture(pi_version: &str, subagents_version: &str) -> BundledPi {
        BundledPi {
            root: PathBuf::from("root"),
            node: PathBuf::from("root/node"),
            cli: PathBuf::from("root/cli.js"),
            pi_ai: PathBuf::from("root/pi-ai.js"),
            subagent_source: PathBuf::from("root/subagent"),
            package_dir: PathBuf::from("root/pi"),
            subagents: PathBuf::from("root/pi-subagents"),
            subagents_entry: PathBuf::from("root/pi-subagents/index.js"),
            subagents_license_file: PathBuf::from("root/pi-subagents/LICENSE"),
            pi_license: "MIT".into(),
            subagents_version: subagents_version.into(),
            subagents_license: "MIT".into(),
            agent_dir: PathBuf::from("data"),
            skill_root: PathBuf::from("data/skill"),
            node_version: "24.16.0".into(),
            pi_version: pi_version.into(),
            target: "win-x64".into(),
        }
    }

    #[test]
    fn load_boundary_requires_pi_1_11_and_subagents_0_91() {
        validate_bundle_versions(&fixture("1.11.0", "0.91.0")).expect("exact versions accepted");

        let error = validate_bundle_versions(&fixture("1.10.0", "0.91.0"))
            .expect_err("old Pi must be refused");
        assert!(error.contains("1.11.0") && error.contains("1.10.0"), "{error}");

        let error = validate_bundle_versions(&fixture("1.11.0", "0.90.0"))
            .expect_err("old pi-subagents must be refused");
        assert!(error.contains("0.91.0") && error.contains("0.90.0"), "{error}");
    }

    /// Exercise the real loader path used by `load`: a staged manifest with the
    /// wrong Pi version must fail before any runtime is published.
    #[test]
    fn load_bundle_rejects_a_legacy_pi_version_from_the_manifest() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .join(".tmp")
            .join("test")
            .join("bundled-load-version")
            .join(format!("{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let stage = root.join("resources").join(anvil_catalog::runtime::bundled::RESOURCE_SUBDIR);
        let data = root.join("data");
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
            ("pi/node_modules/pi-subagents/bundle/index.js", "// extension"),
            ("pi/node_modules/pi-subagents/LICENSE", "MIT\n"),
        ] {
            let path = stage.join(relative);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(path, bytes).expect("write");
        }
        let platform = anvil_catalog::runtime::bundled::host_platform();
        let arch = anvil_catalog::runtime::bundled::host_arch();
        let manifest = format!(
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
    {{"name":"pi-subagents","version":"0.91.0","path":"pi/node_modules/pi-subagents","license":"MIT","sha256":"00"}}
  ],
  "licenses": ["node/LICENSE", "pi/node_modules/pi-subagents/LICENSE"]
}}"#
        );
        std::fs::write(stage.join("manifest.json"), &manifest).expect("manifest");

        let error = load_bundle(&root.join("resources"), &data)
            .expect_err("1.6.0 bundle must be refused at the app load boundary");
        assert!(error.contains("1.11.0"), "{error}");
        assert!(error.contains("1.6.0"), "{error}");

        // With the required version the same staged tree loads.
        let good = manifest.replace("\"piVersion\": \"1.6.0\"", "\"piVersion\": \"1.11.0\"");
        std::fs::write(stage.join("manifest.json"), good).expect("manifest");
        let bundle = load_bundle(&root.join("resources"), &data).expect("1.11.0 bundle loads");
        assert_eq!(bundle.pi_version, "1.11.0");
        let _ = std::fs::remove_dir_all(&root);
    }
}
