//! `bundle-pi`: stage the Pi runtime Anvil ships inside its installers.
//!
//! ADR 0009 moves Pi from "host dependency the app discovers" to "asset the
//! installer carries". This command is the only thing that produces that asset,
//! and it is deliberately strict: a wrong-architecture Node, a missing CLI, or a
//! missing sub-agent example all make it exit non-zero, so a release job stops
//! before uploading an installer that can be installed but never run.
//!
//! What it writes under `<out>` (the directory Tauri maps to `runtime/pi/`):
//!
//! ```text
//! node/node.exe            Windows; `node/bin/node` on macOS and Linux
//! node/LICENSE             Node's own licence, as distributed
//! pi/package.json          the pinned dependency input (Pi 1.11.0 + pi-subagents 0.91.0)
//! pi/package-lock.json     ditto — `npm ci` only ever sees these two
//! pi/THIRD_PARTY_NOTICES.txt  licence/notice records for the bundled runtime
//! pi/node_modules/…        `npm ci --omit=dev --ignore-scripts` output
//! manifest.json            what is inside, with hashes, for the host to check
//! ```
//!
//! The dependency closure is validated package by package: Pi 1.11.0, the
//! bundled `pi-subagents 0.91.0` extension, its complete runtime dependency
//! closure (including the nested `yaml 2.8.3` distinct from Pi's `yaml 2.9.0`),
//! peer resolution from the staged Pi packages, official registry URLs, license
//! declarations/files and the absence of duplicate or unexpected copies.
//!
//! Nothing here talks to the network except the two documented reads: the
//! official Node archive (verified against a pinned SHA-256) and the npm
//! registry the lockfile names.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::gate::{EXIT_ASSERTION, EXIT_INCOMPLETE, EXIT_PASS};

/// Node release the installers carry. Matches `engines.node` in
/// `src-tauri/runtime-pi/package.json` — Pi 1.11.0 needs `>=22.19.0`, and a
/// single pinned build keeps every platform on the same interpreter.
pub const NODE_VERSION: &str = "24.16.0";

/// Private npm project whose lockfile decides the Pi tree.
pub const NPM_PROJECT: &str = "src-tauri/runtime-pi";

/// Where the staged tree lives unless `--out` says otherwise.
pub const DEFAULT_OUT: &str = "src-tauri/bundle-runtime/pi";

/// Directory name inside the Tauri install resources (`bundle.resources` in
/// `src-tauri/tauri.bundle.conf.json` maps this tree to `runtime/pi/`).
pub const RESOURCE_DIR: &str = "runtime/pi";

pub const PI_PACKAGE_NAME: &str = "@earendil-works/pi-coding-agent";
pub const PI_SUBAGENTS_PACKAGE: &str = "pi-subagents";
const PI_SUBAGENTS_ENTRY_TAIL: &str = "bundle/index.js";
const THIRD_PARTY_NOTICES: &str = "THIRD_PARTY_NOTICES.txt";
const OFFICIAL_REGISTRY: &str = "https://registry.npmjs.org/";

const PI_CLI_TAIL: &str = "dist/bundle/cli.js";
const PI_AI_TAIL: &str = "dist/providers/all.js";
const PI_MCP_TAIL: &str = "dist/index.js";
const SUBAGENT_TAIL: &str = "examples/extensions/subagent";

/// One release target: the repo's target id, the Node archive for it, and the
/// SHA-256 that archive must hash to.
///
/// The hashes are Node's published `SHASUMS256.txt` entries for v24.16.0,
/// copied in rather than fetched: a build that trusts whatever the network
/// hands it has no integrity check at all.
pub struct Target {
    pub id: &'static str,
    pub platform: &'static str,
    pub arch: &'static str,
    pub archive: &'static str,
    pub sha256: &'static str,
}

pub const TARGETS: [Target; 6] = [
    Target {
        id: "win-x64",
        platform: "windows",
        arch: "x64",
        archive: "node-v24.16.0-win-x64.zip",
        sha256: "edaca9bd58ec8e92037dac4e877d52f6b8f430b81c18b57e264b4e2fb111cd56",
    },
    Target {
        id: "win-arm64",
        platform: "windows",
        arch: "arm64",
        archive: "node-v24.16.0-win-arm64.zip",
        sha256: "14834611d4c6b3c06054e7007732b90474c16e0b32f395e05b55a571ef71c6d2",
    },
    Target {
        id: "mac-x64",
        platform: "macos",
        arch: "x64",
        archive: "node-v24.16.0-darwin-x64.tar.gz",
        sha256: "298b4c7b3cb80765c8703e42b90324a4ece3b6634947b89e769c3c980ab55185",
    },
    Target {
        id: "mac-arm64",
        platform: "macos",
        arch: "arm64",
        archive: "node-v24.16.0-darwin-arm64.tar.gz",
        sha256: "39189dab4eeb15706c424af0ac08a3044c9e48f7db12a7d77f6b7aafc7dd5df6",
    },
    Target {
        id: "linux-x64",
        platform: "linux",
        arch: "x64",
        archive: "node-v24.16.0-linux-x64.tar.gz",
        sha256: "2faf6a387e9b62b888e21c54f01249fb27537ffecf1842f29f4c919d0a59a0ff",
    },
    Target {
        id: "linux-arm64",
        platform: "linux",
        arch: "arm64",
        archive: "node-v24.16.0-linux-arm64.tar.gz",
        sha256: "589f5b6dd4fcfee4dfda73013903c966abaa8abd93dbc9d436544e472b4f0e74",
    },
];

/// The target with this id, if the build claims to support it.
#[must_use]
pub fn target(id: &str) -> Option<&'static Target> {
    TARGETS.iter().find(|entry| entry.id == id)
}

/// Machine type read out of a binary header.
///
/// Cross-builds cannot execute the Node they stage (a macOS Intel archive on an
/// arm64 runner, a Windows one on Linux CI), so "does it start and say 24.16.0"
/// is only answerable on the build host for its own platform. The header is
/// answerable anywhere, and it is exactly the failure that matters: a Node built
/// for the wrong architecture installs fine and dies with "cannot execute
/// binary file" on the user's machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X64,
    Arm64,
    Other(u16),
}

impl Arch {
    fn matches(self, arch: &str) -> bool {
        matches!((self, arch), (Arch::X64, "x64") | (Arch::Arm64, "arm64"))
    }

    fn name(self) -> String {
        match self {
            Arch::X64 => "x64".to_string(),
            Arch::Arm64 => "arm64".to_string(),
            Arch::Other(value) => format!("machine 0x{value:04x}"),
        }
    }
}

/// Read the architecture out of a PE, Mach-O or ELF header.
pub fn binary_arch(path: &Path) -> Result<Arch, String> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file =
        std::fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut head = [0u8; 64];
    let read = file
        .read(&mut head)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if read < 4 {
        return Err(format!("{}: not a binary (too short)", path.display()));
    }
    // PE: "MZ" then, at e_lfanew, "PE\0\0" + machine.
    if &head[..2] == b"MZ" {
        let offset = u32::from_le_bytes([head[0x3c], head[0x3d], head[0x3e], head[0x3f]]) as u64;
        file.seek(SeekFrom::Start(offset))
            .map_err(|error| error.to_string())?;
        let mut pe = [0u8; 6];
        file.read_exact(&mut pe)
            .map_err(|error| format!("{}: truncated PE header: {error}", path.display()))?;
        if &pe[..4] != b"PE\0\0" {
            return Err(format!("{}: MZ without a PE header", path.display()));
        }
        let machine = u16::from_le_bytes([pe[4], pe[5]]);
        return Ok(match machine {
            0x8664 => Arch::X64,
            0xaa64 => Arch::Arm64,
            other => Arch::Other(other),
        });
    }
    // Mach-O: the four magic bytes say both "Mach-O" and which way the fields
    // are written. Node ships thin little-endian 64-bit binaries; a universal
    // binary is refused because it cannot answer "which architecture".
    let magic = [head[0], head[1], head[2], head[3]];
    let little = match magic {
        [0xce, 0xfa, 0xed, 0xfe] | [0xcf, 0xfa, 0xed, 0xfe] => Some(true),
        [0xfe, 0xed, 0xfa, 0xce] | [0xfe, 0xed, 0xfa, 0xcf] => Some(false),
        [0xca, 0xfe, 0xba, 0xbe] | [0xbe, 0xba, 0xfe, 0xca] => {
            return Err(format!(
                "{}: universal (fat) Mach-O; stage a single-architecture Node",
                path.display()
            ));
        }
        _ => None,
    };
    if let Some(little) = little {
        let raw = [head[4], head[5], head[6], head[7]];
        let cpu = if little {
            u32::from_le_bytes(raw)
        } else {
            u32::from_be_bytes(raw)
        };
        return Ok(macho_arch(cpu));
    }
    // ELF: e_machine at offset 18, endianness from EI_DATA.
    if &head[..4] == b"\x7fELF" {
        let little = head[5] == 1;
        let raw = [head[18], head[19]];
        let machine = if little {
            u16::from_le_bytes(raw)
        } else {
            u16::from_be_bytes(raw)
        };
        return Ok(match machine {
            0x3e => Arch::X64,
            0xb7 => Arch::Arm64,
            other => Arch::Other(other),
        });
    }
    Err(format!(
        "{}: unrecognised executable format (PE / Mach-O / ELF expected)",
        path.display()
    ))
}

fn macho_arch(cpu: u32) -> Arch {
    // CPU_ARCH_ABI64 (0x0100_0000) marks a 64-bit image; the low byte names the
    // architecture. Node ships 64-bit builds for both macOS targets.
    match (cpu & 0x0100_0000 != 0, cpu & 0x00ff_ffff) {
        (true, 7) => Arch::X64,
        (true, 12) => Arch::Arm64,
        _ => Arch::Other(cpu as u16),
    }
}

/// One package in the pinned `pi-subagents` runtime dependency closure.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ClosurePackage {
    pub name: String,
    pub version: String,
    /// Package directory relative to the bundle root (`pi/node_modules/...`).
    pub path: String,
    pub license: String,
    /// SHA-256 of the installed package.json. The lockfile carries each
    /// package's tarball `integrity`; `docs/evidence/pi-subagent-02/supply/`
    /// carries the tarball SHA-256 records.
    pub sha256: String,
}

/// What `manifest.json` records, and what the host reads at runtime to build
/// its one and only `Command` for Pi.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    /// Bumped when a field changes meaning, so an old installer is rejected
    /// instead of half-understood.
    pub schema: u32,
    pub target: String,
    pub platform: String,
    pub arch: String,
    pub node_version: String,
    pub node: String,
    pub pi_package: String,
    pub pi_version: String,
    pub pi_license: String,
    pub cli: String,
    pub pi_ai: String,
    pub pi_mcp: String,
    /// Legacy `examples/extensions/subagent` copy the default (legacy) mode uses.
    pub subagent_source: String,
    pub package_dir: String,
    /// Bundled `pi-subagents` package, its entry point and license records.
    pub subagents_package: String,
    pub subagents_version: String,
    pub subagents_entry: String,
    pub subagents_license: String,
    pub subagents_license_file: String,
    pub subagents_closure: Vec<ClosurePackage>,
    pub licenses: Vec<String>,
    pub generated_at: String,
    /// Hashes of the files whose corruption turns into a "cannot start pi"
    /// dialog, so a truncated install can be named instead of guessed at.
    pub sha256: std::collections::BTreeMap<String, String>,
}

pub const SCHEMA: u32 = 2;

impl Manifest {
    /// Whether two manifests describe the same tree.
    ///
    /// `generated_at` is a build stamp, not a property of the contents: a
    /// release job that re-checks its own staging must not fail because time
    /// passed between the two runs.
    #[must_use]
    pub fn matches_tree(&self, other: &Self) -> bool {
        let mut left = self.clone();
        let mut right = other.clone();
        left.generated_at.clear();
        right.generated_at.clear();
        left == right
    }
}

/// Relative paths for one target, all inside the staged tree.
pub struct Layout {
    pub node: PathBuf,
    pub node_license: PathBuf,
    pub npm_project: PathBuf,
    pub notices: PathBuf,
    pub package_dir: PathBuf,
    pub cli: PathBuf,
    pub pi_ai: PathBuf,
    pub pi_mcp: PathBuf,
    pub subagent: PathBuf,
    pub subagents: PathBuf,
    pub subagents_entry: PathBuf,
    pub subagents_license_file: PathBuf,
}

impl Layout {
    #[must_use]
    pub fn for_target(target: &Target) -> Self {
        let npm_project = PathBuf::from("pi");
        let package_dir = npm_project
            .join("node_modules")
            .join("@earendil-works")
            .join("pi-coding-agent");
        // npm hoists when it can and nests on a version conflict, and which one
        // happens depends on the resolver's mood; both layouts are checked at
        // run time by the host, so the manifest records what is actually here.
        let flat_ai = npm_project
            .join("node_modules")
            .join("@earendil-works")
            .join("pi-ai")
            .join(PI_AI_TAIL);
        let nested_ai = package_dir
            .join("node_modules")
            .join("@earendil-works")
            .join("pi-ai")
            .join(PI_AI_TAIL);
        let pi_ai = if nested_ai.is_file() && !flat_ai.is_file() {
            nested_ai
        } else {
            flat_ai
        };
        let flat_mcp = npm_project
            .join("node_modules")
            .join("@earendil-works")
            .join("pi-mcp")
            .join(PI_MCP_TAIL);
        let nested_mcp = package_dir
            .join("node_modules")
            .join("@earendil-works")
            .join("pi-mcp")
            .join(PI_MCP_TAIL);
        let pi_mcp = if nested_mcp.is_file() && !flat_mcp.is_file() {
            nested_mcp
        } else {
            flat_mcp
        };
        let subagents = npm_project
            .join("node_modules")
            .join("pi-subagents");
        Self {
            node: if target.platform == "windows" {
                PathBuf::from("node").join("node.exe")
            } else {
                PathBuf::from("node").join("bin").join("node")
            },
            node_license: PathBuf::from("node").join("LICENSE"),
            notices: npm_project.join(THIRD_PARTY_NOTICES),
            npm_project,
            package_dir: package_dir.clone(),
            cli: package_dir.join(PI_CLI_TAIL),
            pi_ai,
            pi_mcp,
            subagent: package_dir.join(SUBAGENT_TAIL),
            subagents_entry: subagents.join(PI_SUBAGENTS_ENTRY_TAIL),
            subagents_license_file: subagents.join("LICENSE"),
            subagents,
        }
    }
}

/// Files the sub-agent example needs but does not copy itself: the extension
/// entry, its agent loader and the two resource directories it renders from.
const SUBAGENT_FILES: [&str; 2] = ["index.ts", "agents.ts"];
const SUBAGENT_DIRS: [&str; 2] = ["agents", "prompts"];

/// One package the lockfile says must exist for `pi-subagents` to run.
#[derive(Debug, Clone)]
struct ClosureExpectation {
    /// Lockfile/package path relative to the npm project root (`node_modules/...`).
    path: String,
    name: String,
    version: String,
    license: String,
}

#[derive(Debug, Clone)]
struct PeerExpectation {
    name: String,
    range: String,
    path: String,
    version: String,
}

struct SubagentsExpectations {
    closure: Vec<ClosureExpectation>,
    peers: Vec<PeerExpectation>,
    nested_allowed: std::collections::BTreeSet<String>,
}

/// Check a staged (or shipped) tree, returning the manifest it should have.
///
/// Every failure is collected before returning so one run names all the
/// problems — a release job that reports one missing file per attempt is a
/// minute per fix on four platforms.
pub fn verify_tree(root: &Path, target: &Target) -> Result<Manifest, Vec<String>> {
    let layout = Layout::for_target(target);
    let mut problems: Vec<String> = Vec::new();

    if !root.is_dir() {
        return Err(vec![format!(
            "{RESOURCE_DIR}: {} does not exist",
            root.display()
        )]);
    }

    // 1. Node: present, the right architecture, and (on a matching host) the
    //    version the installer promises.
    let node = root.join(&layout.node);
    match binary_arch(&node) {
        Ok(arch) if arch.matches(target.arch) => {}
        Ok(arch) => problems.push(format!(
            "{}: built for {} but {} needs {}",
            layout.node.display(),
            arch.name(),
            target.id,
            target.arch
        )),
        Err(error) => problems.push(error),
    }
    if !root.join(&layout.node_license).is_file() {
        problems.push(format!(
            "{}: Node's LICENSE is missing",
            layout.node_license.display()
        ));
    }

    // 2. The npm project the tree was built from must be the pinned one, or the
    //    staged tree cannot be reproduced by rerunning this command.
    let npm_dir = root.join(&layout.npm_project);
    for name in ["package.json", "package-lock.json"] {
        let path = npm_dir.join(name);
        if !path.is_file() {
            problems.push(format!("{}: missing", path.display()));
        }
    }
    if !root.join(&layout.notices).is_file() {
        problems.push(format!(
            "{}: third-party license notices are missing",
            layout.notices.display()
        ));
    }
    let staged_package = read_json(&npm_dir.join("package.json"));
    let staged_lock = read_json(&npm_dir.join("package-lock.json"));
    if let Some(staged) = &staged_package {
        let needed_pi = pinned_pi_version();
        let needed_subagents = pinned_subagents_version();
        let deps = staged.get("dependencies").and_then(serde_json::Value::as_object);
        for (name, wanted) in [
            (PI_PACKAGE_NAME, needed_pi.as_deref()),
            (PI_SUBAGENTS_PACKAGE, needed_subagents.as_deref()),
        ] {
            let declared = deps
                .and_then(|map| map.get(name))
                .and_then(serde_json::Value::as_str);
            match (declared, wanted) {
                (Some(actual), Some(expected)) if actual == expected => {}
                (Some(actual), Some(expected)) => problems.push(format!(
                    "pi/package.json pins {name} {actual}, but the repository pins {expected}"
                )),
                _ => problems.push(format!(
                    "pi/package.json does not pin {name}; the staged input is not the pinned one"
                )),
            }
        }
        if let Some(repo) = pinned_package_json() {
            if staged != &repo {
                problems.push(
                    "pi/package.json differs from src-tauri/runtime-pi/package.json; rerun bundle-pi"
                        .to_string(),
                );
            }
        }
    } else {
        problems.push(format!(
            "{}: unreadable package.json — the npm input was not staged",
            npm_dir.display()
        ));
    }
    if let Some(lock) = &staged_lock {
        validate_official_registry(lock, &mut problems);
        if let Some(repo) = pinned_lock_json() {
            if lock != &repo {
                problems.push(
                    "pi/package-lock.json differs from src-tauri/runtime-pi/package-lock.json; the staged tree is not reproducible"
                        .to_string(),
                );
            }
        }
        let root_entry = lock
            .get("packages")
            .and_then(|packages| packages.get(""))
            .and_then(|entry| entry.get("dependencies"))
            .and_then(serde_json::Value::as_object);
        for (name, wanted) in [
            (PI_PACKAGE_NAME, pinned_pi_version()),
            (PI_SUBAGENTS_PACKAGE, pinned_subagents_version()),
        ] {
            let declared = root_entry
                .and_then(|map| map.get(name))
                .and_then(serde_json::Value::as_str);
            match (declared, wanted) {
                (Some(actual), Some(expected)) if actual == expected => {}
                _ => problems.push(format!(
                    "pi/package-lock.json does not lock {name} at the pinned version"
                )),
            }
        }
    } else {
        problems.push(format!(
            "{}: unreadable package-lock.json — the npm input was not staged",
            npm_dir.join("package-lock.json").display()
        ));
    }

    // 3. The Pi package itself: name, version, license.
    let pi_dir = root.join(&layout.package_dir);
    let installed = read_pi_manifest(&pi_dir);
    let pi_license = match &installed {
        Some((name, version, license)) => {
            if name != PI_PACKAGE_NAME {
                problems.push(format!("installed package is {name}, not pi-coding-agent"));
            }
            if let Some(expected) = pinned_pi_version() {
                if *version != expected {
                    problems.push(format!(
                        "installed pi is {version} but the lockfile pins {expected}"
                    ));
                }
            }
            if license.trim().is_empty() {
                problems.push("pi's package.json declares no licence".to_string());
            }
            license.clone()
        }
        None => {
            problems.push(format!(
                "{}: unreadable package.json — pi was not installed",
                layout.package_dir.display()
            ));
            String::new()
        }
    };

    // 4. The CLI. This is the file the host executes; a tree without it is the
    //    "installed but cannot start" package the plan refuses to publish.
    if !root.join(&layout.cli).is_file() {
        problems.push(format!("{}: the pi CLI is missing", layout.cli.display()));
    }

    // 5. The OAuth module the sign-in helper imports.
    if !root.join(&layout.pi_ai).is_file() {
        problems.push(format!(
            "{}: the pi-ai provider bundle is missing (app sign-in cannot work)",
            layout.pi_ai.display()
        ));
    }

    // 6. Pi's built-in MCP client, which the MCP page configures.
    if !root.join(&layout.pi_mcp).is_file() {
        problems.push(format!(
            "{}: the pi-mcp bundle is missing (MCP servers cannot connect)",
            layout.pi_mcp.display()
        ));
    }

    // 7. The legacy sub-agent extension the app manages in legacy mode.
    for name in SUBAGENT_FILES {
        let path = root.join(&layout.subagent).join(name);
        if !path.is_file() {
            problems.push(format!("{}/{name}: missing", layout.subagent.display()));
        }
    }
    for name in SUBAGENT_DIRS {
        let path = root.join(&layout.subagent).join(name);
        if !path.is_dir() {
            problems.push(format!("{}/{name}/: missing", layout.subagent.display()));
        }
    }

    // 8. The native `pi-subagents` package and its complete dependency closure.
    let subagents_dir = root.join(&layout.subagents);
    let mut subagents_license = String::new();
    let mut subagents_version = String::new();
    match read_package_json(&subagents_dir) {
        Some(value) => {
            let name = string_field(&value, "name");
            let version = string_field(&value, "version");
            let license = string_field(&value, "license");
            if name != PI_SUBAGENTS_PACKAGE {
                problems.push(format!(
                    "{}: installed package is {name}, not {PI_SUBAGENTS_PACKAGE}",
                    layout.subagents.display()
                ));
            }
            if let Some(expected) = pinned_subagents_version() {
                if version != expected {
                    problems.push(format!(
                        "installed pi-subagents is {version} but the lockfile pins {expected}"
                    ));
                }
            }
            if license.trim().is_empty() {
                problems.push(format!(
                    "{}: pi-subagents declares no licence",
                    layout.subagents.display()
                ));
            }
            let declares_entry = value
                .get("pi")
                .and_then(|pi| pi.get("extensions"))
                .and_then(serde_json::Value::as_array)
                .is_some_and(|entries| {
                    entries.iter().any(|entry| {
                        entry.as_str().is_some_and(|entry| {
                            let cleaned = entry.trim_start_matches("./");
                            cleaned == PI_SUBAGENTS_ENTRY_TAIL
                        })
                    })
                });
            if !declares_entry {
                problems.push(format!(
                    "{}: package.json does not declare {PI_SUBAGENTS_ENTRY_TAIL} as its Pi extension",
                    layout.subagents.display()
                ));
            }
            subagents_license = license;
            subagents_version = version;
        }
        None => problems.push(format!(
            "{}: unreadable package.json — pi-subagents was not installed",
            layout.subagents.display()
        )),
    }
    if !root.join(&layout.subagents_entry).is_file() {
        problems.push(format!(
            "{}: the pi-subagents extension entry point is missing",
            layout.subagents_entry.display()
        ));
    }
    if !root.join(&layout.subagents_license_file).is_file() {
        problems.push(format!(
            "{}: pi-subagents LICENSE file is missing",
            layout.subagents_license_file.display()
        ));
    }
    let fallback_lock = pinned_lock_json();
    if let Some(lock) = staged_lock.as_ref().or(fallback_lock.as_ref()) {
        let mut closure_records: Vec<ClosurePackage> = Vec::new();
        let mut closure_licenses: Vec<String> = Vec::new();
        if let Some(expectations) = subagents_expectations(lock, &mut problems) {
            // Extra locked packages under the extension's nested node_modules
            // are either duplicates or unpinned additions.
            if let Some(packages) = lock.get("packages").and_then(serde_json::Value::as_object) {
                let prefix = "node_modules/pi-subagents/node_modules/";
                let mut extras: Vec<&String> = packages
                    .keys()
                    .filter(|key| key.starts_with(prefix) && !expectations.nested_allowed.contains(*key))
                    .collect();
                extras.sort();
                for extra in extras {
                    problems.push(format!(
                        "{extra}: unexpected nested package under pi-subagents (not part of the pinned closure)"
                    ));
                }
            }
            for expected in &expectations.closure {
                let relative = Path::new("pi").join(&expected.path);
                let dir = root.join(&relative);
                match read_package_json(&dir) {
                    Some(value) => {
                        let name = string_field(&value, "name");
                        let version = string_field(&value, "version");
                        let license = string_field(&value, "license");
                        if name != expected.name {
                            problems.push(format!(
                                "{}: expected package {name} to be {}, found {name}",
                                relative.display(),
                                expected.name
                            ));
                        }
                        if version != expected.version {
                            problems.push(format!(
                                "{}: installed version {version} does not match locked version {}",
                                relative.display(),
                                expected.version
                            ));
                        }
                        if license.trim().is_empty() {
                            problems.push(format!(
                                "{}: declared license is empty",
                                relative.display()
                            ));
                        }
                        if license != expected.license {
                            problems.push(format!(
                                "{}: declared license {license:?} differs from the lockfile's {:?}",
                                relative.display(),
                                expected.license
                            ));
                        }
                        match sha256_file(&dir.join("package.json")) {
                            Ok(hash) => closure_records.push(ClosurePackage {
                                name: expected.name.clone(),
                                version: expected.version.clone(),
                                path: path_string(&relative),
                                license: expected.license.clone(),
                                sha256: hash,
                            }),
                            Err(error) => problems.push(error),
                        }
                        closure_licenses.extend(license_files_under(root, &relative));
                    }
                    None => problems.push(format!(
                        "{}: missing from the pi-subagents dependency closure",
                        relative.display()
                    )),
                }
            }
            for peer in &expectations.peers {
                let relative = Path::new("pi").join(&peer.path);
                let nested = subagents_dir
                    .join("node_modules")
                    .join(&peer.name);
                if nested.exists() {
                    problems.push(format!(
                        "pi-subagents carries a nested copy of peer {} at {}; peers must resolve from the staged Pi packages",
                        peer.name,
                        nested.display()
                    ));
                }
                match read_package_json(&root.join(&relative)) {
                    Some(value) => {
                        let version = string_field(&value, "version");
                        if !version_satisfies(&version, &peer.range) {
                            problems.push(format!(
                                "pi-subagents peer {} resolves to {version}, which does not satisfy {} (locked at {})",
                                peer.name, peer.range, peer.version
                            ));
                        }
                    }
                    None => problems.push(format!(
                        "{}: pi-subagents peer {} is missing from the staged Pi packages",
                        relative.display(),
                        peer.name
                    )),
                }
            }
            // Physical nested packages that are not in the lockfile closure are
            // stray copies (for example a duplicated pi-coding-agent tree).
            if let Ok(entries) = std::fs::read_dir(subagents_dir.join("node_modules")) {
                let mut candidates: Vec<(String, PathBuf)> = Vec::new();
                for entry in entries.filter_map(std::result::Result::ok) {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name == ".bin" {
                        continue;
                    }
                    if name.starts_with('@') {
                        if let Ok(scoped) = std::fs::read_dir(entry.path()) {
                            for child in scoped.filter_map(std::result::Result::ok) {
                                let full = format!("{name}/{}", child.file_name().to_string_lossy());
                                candidates.push((full, child.path()));
                            }
                        }
                    } else {
                        candidates.push((name, entry.path()));
                    }
                }
                for (name, path) in candidates {
                    if !path.is_dir() {
                        continue;
                    }
                    let lock_path = format!("node_modules/pi-subagents/node_modules/{name}");
                    if !expectations.nested_allowed.contains(&lock_path) {
                        problems.push(format!(
                            "pi-subagents/node_modules/{name}: unexpected nested package (duplicate or unpinned)"
                        ));
                    }
                }
            }
        }
        if !problems.is_empty() {
            return Err(problems);
        }
        let (_, version, _) = installed.clone().expect("checked above");
        let mut sha256 = std::collections::BTreeMap::new();
        let mut hashed_paths: Vec<PathBuf> = vec![
            layout.node.clone(),
            layout.cli.clone(),
            layout.notices.clone(),
            layout.subagents_entry.clone(),
            layout.subagents_license_file.clone(),
        ];
        for record in &closure_records {
            hashed_paths.push(PathBuf::from(&record.path).join("package.json"));
        }
        for relative in hashed_paths {
            let path = if relative.starts_with("pi/") || relative.starts_with("node/") {
                root.join(&relative)
            } else {
                root.join(&layout.npm_project).join(&relative)
            };
            sha256.insert(
                path_string(&relative),
                sha256_file(&path).map_err(|error| vec![error])?,
            );
        }
        let mut licenses = vec![
            path_string(&layout.node_license),
            path_string(&layout.notices),
        ];
        licenses.extend(pi_license_files(root, &layout.package_dir));
        licenses.push(path_string(&layout.subagents_license_file));
        licenses.extend(closure_licenses);
        licenses.sort();
        licenses.dedup();

        return Ok(Manifest {
            schema: SCHEMA,
            target: target.id.to_string(),
            platform: target.platform.to_string(),
            arch: target.arch.to_string(),
            node_version: NODE_VERSION.to_string(),
            node: path_string(&layout.node),
            pi_package: PI_PACKAGE_NAME.to_string(),
            pi_version: version,
            pi_license,
            cli: path_string(&layout.cli),
            pi_ai: path_string(&layout.pi_ai),
            pi_mcp: path_string(&layout.pi_mcp),
            subagent_source: path_string(&layout.subagent),
            package_dir: path_string(&layout.package_dir),
            subagents_package: path_string(&layout.subagents),
            subagents_version,
            subagents_entry: path_string(&layout.subagents_entry),
            subagents_license,
            subagents_license_file: path_string(&layout.subagents_license_file),
            subagents_closure: closure_records,
            licenses,
            generated_at: String::new(),
            sha256,
        });
    }

    if !problems.is_empty() {
        return Err(problems);
    }
    Err(vec![
        "pi/package-lock.json: unavailable, cannot verify the pi-subagents closure".to_string(),
    ])
}

fn read_json(path: &Path) -> Option<serde_json::Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn read_package_json(dir: &Path) -> Option<serde_json::Value> {
    read_json(&dir.join("package.json"))
}

fn string_field(value: &serde_json::Value, name: &str) -> String {
    value
        .get(name)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn read_pi_manifest(dir: &Path) -> Option<(String, String, String)> {
    let value = read_package_json(dir)?;
    let name = value.get("name")?.as_str()?.to_string();
    let version = value.get("version")?.as_str()?.to_string();
    let license = value
        .get("license")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_string();
    Some((name, version, license))
}

/// Licence files the package actually ships, relative to the bundle root.
///
/// npm publishes a package's root LICENSE/COPYING when it has one. Pi's tarball
/// does not (its repository licence lives outside the package directory), so
/// "no file" is a fact to record rather than a failure — the declared SPDX id in
/// `package.json` is what ships with the code.
fn pi_license_files(root: &Path, package_dir: &Path) -> Vec<String> {
    license_files_under(root, package_dir)
}

fn license_files_under(root: &Path, relative_dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root.join(relative_dir)) else {
        return Vec::new();
    };
    let mut found: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            let upper = name.to_ascii_uppercase();
            upper.starts_with("LICENSE") || upper.starts_with("COPYING") || upper.starts_with("NOTICE")
        })
        .map(|name| path_string(&relative_dir.join(name)))
        .collect();
    found.sort();
    found
}

fn validate_official_registry(lock: &serde_json::Value, problems: &mut Vec<String>) {
    let Some(packages) = lock.get("packages").and_then(serde_json::Value::as_object) else {
        problems.push("pi/package-lock.json has no packages map".to_string());
        return;
    };
    for (path, entry) in packages {
        if path.is_empty() {
            continue;
        }
        if entry.get("link").is_some() {
            continue;
        }
        match entry.get("resolved").and_then(serde_json::Value::as_str) {
            Some(url) if url.starts_with(OFFICIAL_REGISTRY) => {}
            Some(url) => problems.push(format!(
                "pi/package-lock.json {path}: resolved URL {url:?} is not from {OFFICIAL_REGISTRY}"
            )),
            None => problems.push(format!(
                "pi/package-lock.json {path}: missing resolved registry URL"
            )),
        }
    }
}

fn package_name_from_lock_path(path: &str) -> String {
    if path == "node_modules/pi-subagents" {
        return PI_SUBAGENTS_PACKAGE.to_string();
    }
    if let Some((_, suffix)) = path.rsplit_once("/node_modules/") {
        return suffix.to_string();
    }
    path.strip_prefix("node_modules/")
        .unwrap_or(path)
        .to_string()
}

fn parent_module_path(path: &str) -> Option<String> {
    let segments: Vec<&str> = path.split('/').collect();
    let index = segments.iter().rposition(|segment| *segment == "node_modules")?;
    if index == 0 {
        return Some(String::new());
    }
    Some(segments[..index].join("/"))
}

fn resolve_lock_dependency(
    packages: &serde_json::Map<String, serde_json::Value>,
    from: &str,
    dependency: &str,
) -> Option<String> {
    let mut base = Some(from.to_string());
    loop {
        let current = match base.as_deref() {
            Some(path) if !path.is_empty() => path,
            _ => "",
        };
        let candidate = if current.is_empty() {
            format!("node_modules/{dependency}")
        } else {
            format!("{current}/node_modules/{dependency}")
        };
        if packages.contains_key(&candidate) {
            return Some(candidate);
        }
        if current.is_empty() {
            return None;
        }
        base = parent_module_path(current);
    }
}

fn subagents_expectations(
    lock: &serde_json::Value,
    problems: &mut Vec<String>,
) -> Option<SubagentsExpectations> {
    let packages = lock
        .get("packages")
        .and_then(serde_json::Value::as_object)?;
    let root_path = "node_modules/pi-subagents";
    let root_entry = packages.get(root_path)?;
    let mut closure: Vec<ClosureExpectation> = Vec::new();
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut queue: std::collections::VecDeque<String> = std::collections::VecDeque::new();
    queue.push_back(root_path.to_string());
    while let Some(current) = queue.pop_front() {
        if !seen.insert(current.clone()) {
            continue;
        }
        let Some(entry) = packages.get(&current) else {
            problems.push(format!(
                "pi/package-lock.json: {current} is referenced but missing from the lockfile"
            ));
            continue;
        };
        let name = package_name_from_lock_path(&current);
        let version = string_field(entry, "version");
        let license = string_field(entry, "license");
        if version.is_empty() {
            problems.push(format!(
                "pi/package-lock.json {current}: missing version"
            ));
        }
        if license.trim().is_empty() {
            problems.push(format!(
                "pi/package-lock.json {current}: missing license declaration"
            ));
        }
        closure.push(ClosureExpectation {
            path: current.clone(),
            name,
            version,
            license,
        });
        if let Some(dependencies) = entry
            .get("dependencies")
            .and_then(serde_json::Value::as_object)
        {
            for (dependency, range_value) in dependencies {
                let range = range_value.as_str().unwrap_or("*");
                match resolve_lock_dependency(packages, &current, dependency) {
                    Some(path) => {
                        let dep = &packages[&path];
                        let version = string_field(dep, "version");
                        if !version_satisfies(&version, range) {
                            problems.push(format!(
                                "pi/package-lock.json {path}: version {version} does not satisfy {dependency}@{range} required by {current}"
                            ));
                        }
                        queue.push_back(path);
                    }
                    None => problems.push(format!(
                        "pi/package-lock.json: dependency {dependency}@{range} of {current} is missing"
                    )),
                }
            }
        }
    }
    let mut peers: Vec<PeerExpectation> = Vec::new();
    if let Some(peer_dependencies) = root_entry
        .get("peerDependencies")
        .and_then(serde_json::Value::as_object)
    {
        for (peer, range_value) in peer_dependencies {
            let range = range_value.as_str().unwrap_or("*").to_string();
            let expected_root = format!("node_modules/{peer}");
            match resolve_lock_dependency(packages, root_path, peer) {
                Some(path) if path == expected_root => {
                    let entry = &packages[&path];
                    peers.push(PeerExpectation {
                        name: peer.clone(),
                        range,
                        path,
                        version: string_field(entry, "version"),
                    });
                }
                Some(path) => problems.push(format!(
                    "pi-subagents peer {peer} resolves to {path}, not the bundled top-level {expected_root}; duplicate or nested peer copies are not allowed"
                )),
                None => problems.push(format!(
                    "pi-subagents peer {peer} is missing from the locked Pi packages"
                )),
            }
        }
    }
    let nested_prefix = "node_modules/pi-subagents/node_modules/";
    let nested_allowed: std::collections::BTreeSet<String> = closure
        .iter()
        .map(|entry| entry.path.clone())
        .filter(|path| path.starts_with(nested_prefix))
        .collect();
    Some(SubagentsExpectations {
        closure,
        peers,
        nested_allowed,
    })
}

fn parse_version(version: &str) -> Option<(u64, u64, u64)> {
    let core = version.split('-').next().unwrap_or(version);
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().unwrap_or(0);
    let patch = parts
        .next()
        .unwrap_or("0")
        .split('+')
        .next()
        .unwrap_or("0")
        .parse()
        .unwrap_or(0);
    Some((major, minor, patch))
}

fn version_satisfies(version: &str, range: &str) -> bool {
    range.split("||").any(|part| satisfies_one(version, part.trim()))
}

fn satisfies_one(version: &str, range: &str) -> bool {
    if range.is_empty() || range == "*" {
        return true;
    }
    let Some(current) = parse_version(version) else {
        return false;
    };
    for token in range.split_whitespace() {
        let (operator, raw) = if let Some(rest) = token.strip_prefix(">=") {
            (">=", rest)
        } else if let Some(rest) = token.strip_prefix("<=") {
            ("<=", rest)
        } else if let Some(rest) = token.strip_prefix('>') {
            (">", rest)
        } else if let Some(rest) = token.strip_prefix('<') {
            ("<", rest)
        } else if let Some(rest) = token.strip_prefix('^') {
            ("^", rest)
        } else if let Some(rest) = token.strip_prefix('~') {
            ("~", rest)
        } else if let Some(rest) = token.strip_prefix('=') {
            ("=", rest)
        } else {
            ("=", token)
        };
        let Some(target) = parse_version(raw) else {
            return false;
        };
        let matches = match operator {
            "=" => current == target,
            ">=" => current >= target,
            "<=" => current <= target,
            ">" => current > target,
            "<" => current < target,
            "^" => {
                if target.0 > 0 {
                    current >= target && current < (target.0 + 1, 0, 0)
                } else if target.1 > 0 {
                    current >= target && current < (0, target.1 + 1, 0)
                } else {
                    current >= target && current < (0, 0, target.2 + 1)
                }
            }
            "~" => current >= target && current < (target.0, target.1 + 1, 0),
            _ => false,
        };
        if !matches {
            return false;
        }
    }
    true
}

/// Version the lockfile pins, read from the checked-in npm project.
#[must_use]
pub fn pinned_pi_version() -> Option<String> {
    pinned_lock_dependency(PI_PACKAGE_NAME)
}

/// Version the lockfile pins for the bundled `pi-subagents` extension.
#[must_use]
pub fn pinned_subagents_version() -> Option<String> {
    pinned_lock_dependency(PI_SUBAGENTS_PACKAGE)
}

fn pinned_lock_dependency(name: &str) -> Option<String> {
    let lock = pinned_lock_json()?;
    lock.get("packages")?
        .get(format!("node_modules/{name}"))?
        .get("version")?
        .as_str()
        .map(str::to_string)
}

fn pinned_lock_json() -> Option<serde_json::Value> {
    let root = repo_root().ok()?;
    read_json(&root.join(NPM_PROJECT).join("package-lock.json"))
}

fn pinned_package_json() -> Option<serde_json::Value> {
    let root = repo_root().ok()?;
    read_json(&root.join(NPM_PROJECT).join("package.json"))
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    use std::io::Read;

    let mut file =
        std::fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn repo_root() -> Result<PathBuf, String> {
    // The binary lives at `<repo>/target/<profile>/anvil-devtools`; the manifest
    // dir is the one place cargo guarantees is inside the repo.
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest
        .ancestors()
        .nth(2)
        .map(Path::to_path_buf)
        .ok_or_else(|| "cannot find the repository root from tools/devtools".to_string())
}

/// Options for one `bundle-pi` run.
struct Options {
    target: String,
    out: PathBuf,
    cache: PathBuf,
    node_archive: Option<PathBuf>,
    check_only: bool,
}

fn parse(args: &[String]) -> Result<Options, String> {
    let mut target = String::new();
    let mut out = None;
    let mut cache = None;
    let mut node_archive = None;
    let mut check_only = false;
    for arg in args {
        let (key, value) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(key, value)| (key, Some(value)));
        match key {
            "--target" => {
                target = value
                    .ok_or_else(|| "--target needs a value".to_string())?
                    .to_string()
            }
            "--out" => out = value.map(PathBuf::from),
            "--cache" => cache = value.map(PathBuf::from),
            "--node-archive" => node_archive = value.map(PathBuf::from),
            "--check-only" => check_only = true,
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    let repo = repo_root()?;
    Ok(Options {
        target,
        out: out.unwrap_or_else(|| repo.join(DEFAULT_OUT)),
        cache: cache.unwrap_or_else(|| repo.join(".tmp").join("bundle-cache")),
        node_archive,
        check_only,
    })
}

/// Entry point. Returns the process exit code.
#[must_use]
pub fn run(args: &[String]) -> i32 {
    let options = match parse(args) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("bundle-pi: {error}");
            return EXIT_INCOMPLETE;
        }
    };
    let Some(target) = target(&options.target) else {
        eprintln!(
            "bundle-pi: unknown target {:?} (known: {})",
            options.target,
            TARGETS
                .iter()
                .map(|entry| entry.id)
                .collect::<Vec<_>>()
                .join(", ")
        );
        return EXIT_INCOMPLETE;
    };

    if options.check_only {
        return match verify_tree(&options.out, target) {
            Ok(manifest) => match read_manifest(&options.out) {
                Some(on_disk) if on_disk.matches_tree(&manifest) => {
                    println!(
                        "bundle-pi check: {} is complete ({}, pi {}, pi-subagents {}, {} closure package(s))",
                        options.out.display(),
                        manifest.target,
                        manifest.pi_version,
                        manifest.subagents_version,
                        manifest.subagents_closure.len()
                    );
                    EXIT_PASS
                }
                Some(on_disk) => {
                    eprintln!(
                        "bundle-pi: manifest.json does not match the tree (on disk pi {}, expected pi {})",
                        on_disk.pi_version, manifest.pi_version
                    );
                    EXIT_ASSERTION
                }
                None => {
                    eprintln!(
                        "bundle-pi: manifest.json is missing from {}",
                        options.out.display()
                    );
                    EXIT_ASSERTION
                }
            },
            Err(problems) => {
                for problem in problems {
                    eprintln!("bundle-pi: {problem}");
                }
                EXIT_ASSERTION
            }
        };
    }

    match prepare(&options, target) {
        Ok(manifest) => {
            println!(
                "bundle-pi: staged {} for {} (node {}, pi {}, pi-subagents {})",
                options.out.display(),
                manifest.target,
                manifest.node_version,
                manifest.pi_version,
                manifest.subagents_version
            );
            for (file, hash) in &manifest.sha256 {
                println!("  {hash}  {file}");
            }
            EXIT_PASS
        }
        Err(error) => {
            eprintln!("bundle-pi: {error}");
            EXIT_ASSERTION
        }
    }
}

fn prepare(options: &Options, target: &Target) -> Result<Manifest, String> {
    let repo = repo_root()?;
    let out = &options.out;
    // Start from an empty tree: a stale file from a previous target would ship
    // in the installer and be indistinguishable from a real one.
    if out.exists() {
        std::fs::remove_dir_all(out)
            .map_err(|error| format!("clean {}: {error}", out.display()))?;
    }
    std::fs::create_dir_all(out).map_err(|error| format!("create {}: {error}", out.display()))?;

    stage_node(options, target, out)?;
    stage_npm_project(&repo, out)?;
    run_npm_ci(out)?;

    let mut manifest = verify_tree(out, target).map_err(|problems| {
        format!(
            "the staged tree is incomplete:\n  {}",
            problems.join("\n  ")
        )
    })?;
    manifest.generated_at = now_rfc3339();
    write_manifest(out, &manifest)?;
    // Re-verify with the manifest present: `--check-only` in the release job has
    // to agree with what this run just claimed.
    verify_tree(out, target).map_err(|problems| {
        format!(
            "manifest written, but the tree re-check failed:\n  {}",
            problems.join("\n  ")
        )
    })?;
    Ok(manifest)
}

/// Fetch (or accept) the pinned Node archive and stage the interpreter only.
fn stage_node(options: &Options, target: &Target, out: &Path) -> Result<(), String> {
    let archive = match &options.node_archive {
        Some(path) => path.clone(),
        None => {
            let path = options.cache.join(target.archive);
            if path.is_file() {
                let actual = sha256_file(&path)?;
                if actual != target.sha256 {
                    // A cache hit that does not match is a corrupted download,
                    // not a reason to fail the release: fetch it again.
                    eprintln!(
                        "bundle-pi: cached {} hashes to {actual}, refetching",
                        path.display()
                    );
                    let _ = std::fs::remove_file(&path);
                }
            }
            if !path.is_file() {
                std::fs::create_dir_all(&options.cache)
                    .map_err(|error| format!("create {}: {error}", options.cache.display()))?;
                download(target, &path)?;
            }
            path
        }
    };
    let actual = sha256_file(&archive)?;
    if actual != target.sha256 {
        return Err(format!(
            "{}: SHA-256 is {actual}, but {} pins {}",
            archive.display(),
            target.id,
            target.sha256
        ));
    }

    let scratch = out.join(".unpack");
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch)
        .map_err(|error| format!("create {}: {error}", scratch.display()))?;
    let extracted = run_tool(
        "tar",
        &[
            "-xf".to_string(),
            archive.display().to_string(),
            "-C".to_string(),
            scratch.display().to_string(),
        ],
    )?;
    if extracted.code != Some(0) {
        return Err(format!(
            "extracting {} failed (exit {:?}): {}",
            archive.display(),
            extracted.code,
            extracted.stderr.trim()
        ));
    }
    // The archive unpacks into a single `node-v<version>-<platform>-<arch>/`.
    let root = std::fs::read_dir(&scratch)
        .map_err(|error| error.to_string())?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .find(|path| path.is_dir())
        .ok_or_else(|| format!("{} contained no directory", archive.display()))?;

    let layout = Layout::for_target(target);
    let source = if target.platform == "windows" {
        root.join("node.exe")
    } else {
        root.join("bin").join("node")
    };
    if !source.is_file() {
        return Err(format!(
            "{} does not contain {}",
            archive.display(),
            source.display()
        ));
    }
    let destination = out.join(&layout.node);
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::copy(&source, &destination)
        .map_err(|error| format!("copy {}: {error}", destination.display()))?;
    // The licence sits beside the staged `node/` root, not beside the binary:
    // on Windows both are the same directory, on Unix the binary is in `bin/`.
    let license = out.join(&layout.node_license);
    std::fs::copy(root.join("LICENSE"), &license)
        .map_err(|error| format!("copy Node LICENSE: {error}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&destination)
            .map_err(|error| error.to_string())?
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&destination, permissions).map_err(|error| error.to_string())?;
    }
    let _ = std::fs::remove_dir_all(&scratch);
    Ok(())
}

fn download(target: &Target, destination: &Path) -> Result<(), String> {
    // curl rather than a TLS stack in the tool: the archive is verified against
    // a pinned hash either way, and `--fail` keeps an HTML error page from
    // being written where a .zip is expected.
    let url = format!("https://nodejs.org/dist/v{NODE_VERSION}/{}", target.archive);
    println!("bundle-pi: downloading {url}");
    let output = run_tool(
        "curl",
        &[
            "--fail".to_string(),
            "--location".to_string(),
            "--silent".to_string(),
            "--show-error".to_string(),
            "--retry".to_string(),
            "3".to_string(),
            "--output".to_string(),
            destination.display().to_string(),
            url,
        ],
    )?;
    if output.code != Some(0) {
        return Err(format!(
            "downloading {} failed (exit {:?}): {}",
            target.archive,
            output.code,
            output.stderr.trim()
        ));
    }
    Ok(())
}

fn stage_npm_project(repo: &Path, out: &Path) -> Result<(), String> {
    let source = repo.join(NPM_PROJECT);
    let destination = out.join("pi");
    std::fs::create_dir_all(&destination).map_err(|error| error.to_string())?;
    for name in ["package.json", "package-lock.json", THIRD_PARTY_NOTICES] {
        let from = source.join(name);
        if !from.is_file() {
            return Err(format!("{}: missing dependency input", from.display()));
        }
        std::fs::copy(&from, destination.join(name))
            .map_err(|error| format!("copy {name}: {error}"))?;
    }
    Ok(())
}

fn run_npm_ci(out: &Path) -> Result<(), String> {
    let npm = which_npm().ok_or_else(|| {
        "npm was not found on PATH; the bundle is produced from a lockfile, so npm is required"
            .to_string()
    })?;
    let project = out.join("pi");
    let scratch = repo_root()?.join(".tmp");
    let cache = scratch.join("npm-cache");
    let temp = scratch.join("temp");
    let configs = scratch.join("bundle-cache");
    std::fs::create_dir_all(&cache).map_err(|error| error.to_string())?;
    std::fs::create_dir_all(&temp).map_err(|error| error.to_string())?;
    std::fs::create_dir_all(&configs).map_err(|error| error.to_string())?;
    let userconfig = configs.join("npm-userconfig");
    let globalconfig = configs.join("npm-globalconfig");
    // Keep npm inside the worktree: an inherited user/global npmrc could point
    // at another registry or cache. These files are throwaway inputs.
    std::fs::write(
        &userconfig,
        "registry=https://registry.npmjs.org/\naudit=false\nfund=false\nupdate-notifier=false\n",
    )
    .map_err(|error| format!("write {}: {error}", userconfig.display()))?;
    std::fs::write(&globalconfig, "\n")
        .map_err(|error| format!("write {}: {error}", globalconfig.display()))?;

    // npm is a Node script: its own directory has to come first so the sibling
    // Node runs it, exactly as the runtime installer does on this machine.
    let env = child_env_with(npm.parent(), &cache, &temp, &userconfig, &globalconfig);
    println!("bundle-pi: npm ci in {}", project.display());
    let output = std::process::Command::new(&npm)
        .current_dir(&project)
        .args([
            "ci",
            "--omit=dev",
            "--ignore-scripts",
            "--prefer-offline",
            "--no-audit",
            "--no-fund",
            "--loglevel=error",
        ])
        .envs(env)
        .output()
        .map_err(|error| format!("running {}: {error}", npm.display()))?;
    if output.status.code() != Some(0) {
        return Err(format!(
            "npm ci failed (exit {:?}):\n{}{}",
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(())
}

fn which_npm() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["npm.cmd", "npm.exe"]
    } else {
        &["npm"]
    };
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn child_env_with(
    npm_dir: Option<&Path>,
    cache: &Path,
    temp: &Path,
    userconfig: &Path,
    globalconfig: &Path,
) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = std::env::vars()
        .filter(|(key, _)| {
            // A preset npm cache, config or temp dir would put the build on C:
            // or let the user's registry choice leak into the release input.
            !key.to_ascii_lowercase().starts_with("npm_config_")
                && !key.eq_ignore_ascii_case("TEMP")
                && !key.eq_ignore_ascii_case("TMP")
                && !key.eq_ignore_ascii_case("TMPDIR")
        })
        .collect();
    env.push(("npm_config_cache".to_string(), cache.display().to_string()));
    env.push((
        "npm_config_userconfig".to_string(),
        userconfig.display().to_string(),
    ));
    env.push((
        "npm_config_globalconfig".to_string(),
        globalconfig.display().to_string(),
    ));
    env.push((
        "npm_config_registry".to_string(),
        "https://registry.npmjs.org/".to_string(),
    ));
    for key in ["TEMP", "TMP", "TMPDIR"] {
        env.push((key.to_string(), temp.display().to_string()));
    }
    if let Some(dir) = npm_dir {
        let mut dirs = vec![dir.to_path_buf()];
        if let Some(existing) = std::env::var_os("PATH") {
            dirs.extend(std::env::split_paths(&existing));
        }
        if let Ok(joined) = std::env::join_paths(dirs) {
            env.push(("PATH".to_string(), joined.to_string_lossy().into_owned()));
        }
    }
    env
}

struct ToolOutput {
    code: Option<i32>,
    stderr: String,
}

fn run_tool(program: &str, args: &[String]) -> Result<ToolOutput, String> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|error| format!("running {program}: {error}"))?;
    Ok(ToolOutput {
        code: output.status.code(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

pub fn manifest_path(root: &Path) -> PathBuf {
    root.join("manifest.json")
}

pub fn read_manifest(root: &Path) -> Option<Manifest> {
    let text = std::fs::read_to_string(manifest_path(root)).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_manifest(root: &Path, manifest: &Manifest) -> Result<(), String> {
    let text = serde_json::to_string_pretty(manifest).map_err(|error| error.to_string())?;
    std::fs::write(manifest_path(root), format!("{text}\n"))
        .map_err(|error| format!("write manifest.json: {error}"))
}

fn now_rfc3339() -> String {
    // No chrono in this crate; the release log only needs a stable stamp, and
    // the file's own mtime carries the same information. A fixed format keeps
    // the manifest diffable between builds.
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(elapsed) => format!("unix:{}", elapsed.as_secs()),
        Err(_) => "unix:0".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        let dir = repo_root()
            .expect("repo")
            .join(".tmp")
            .join("test")
            .join("bundle-pi")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create fixture");
        dir
    }

    /// A convincing-enough PE header for the architecture under test.
    fn write_pe(path: &Path, machine: u16) {
        let mut bytes = vec![0u8; 0x100];
        bytes[0..2].copy_from_slice(b"MZ");
        bytes[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
        bytes[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        write_file(path, &bytes);
    }

    fn write_elf(path: &Path, machine: u16) {
        let mut bytes = vec![0u8; 0x40];
        bytes[0..4].copy_from_slice(b"\x7fELF");
        bytes[5] = 1;
        bytes[18..20].copy_from_slice(&machine.to_le_bytes());
        write_file(path, &bytes);
    }

    fn write_file(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("mkdir");
        }
        std::fs::write(path, bytes).expect("write file");
    }

    /// A tree that would pass, so each test can break exactly one thing.
    ///
    /// The fixture copies the real pinned `src-tauri/runtime-pi` package.json and
    /// package-lock.json and materialises the locked packages as tiny stubs, so
    /// the closure checks below exercise the actual pinned graph rather than a
    /// hand-written approximation.
    fn complete_tree(name: &str, target: &Target) -> PathBuf {
        let root = fixture(name);
        let layout = Layout::for_target(target);
        let repo = repo_root().expect("repo");
        let source = repo.join(NPM_PROJECT);
        std::fs::create_dir_all(root.join(&layout.npm_project)).expect("create pi input dir");
        for name in ["package.json", "package-lock.json", THIRD_PARTY_NOTICES] {
            std::fs::copy(source.join(name), root.join(&layout.npm_project).join(name))
                .expect("copy pinned npm input");
        }
        let lock = read_json(&source.join("package-lock.json")).expect("pinned lock");
        let packages = lock
            .get("packages")
            .and_then(serde_json::Value::as_object)
            .expect("lock packages");
        for (path, entry) in packages {
            if path.is_empty() {
                continue;
            }
            let name = package_name_from_lock_path(path);
            let package_dir = root.join(&layout.npm_project).join(path);
            if name == PI_SUBAGENTS_PACKAGE {
                let value = serde_json::json!({
                    "name": name,
                    "version": entry.get("version").and_then(serde_json::Value::as_str).unwrap_or(""),
                    "license": entry.get("license").and_then(serde_json::Value::as_str).unwrap_or(""),
                    "pi": { "extensions": [PI_SUBAGENTS_ENTRY_TAIL] }
                });
                write_file(
                    &package_dir.join("package.json"),
                    serde_json::to_string(&value).expect("json").as_bytes(),
                );
            } else {
                let value = serde_json::json!({
                    "name": name,
                    "version": entry.get("version").and_then(serde_json::Value::as_str).unwrap_or(""),
                    "license": entry.get("license").and_then(serde_json::Value::as_str).unwrap_or("")
                });
                write_file(
                    &package_dir.join("package.json"),
                    serde_json::to_string(&value).expect("json").as_bytes(),
                );
            }
            if path == "node_modules/pi-subagents"
                || path.starts_with("node_modules/pi-subagents/node_modules/")
                || matches!(
                    path.as_str(),
                    "node_modules/@js-temporal/polyfill"
                        | "node_modules/jsbi"
                        | "node_modules/acorn"
                        | "node_modules/jiti"
                        | "node_modules/undici"
                )
            {
                write_file(&package_dir.join("LICENSE"), b"license\n");
            }
        }
        if target.platform == "windows" {
            write_pe(&root.join(&layout.node), 0x8664);
        } else {
            write_elf(&root.join(&layout.node), 0x3e);
        }
        write_file(&root.join(&layout.node_license), b"MIT");
        write_file(&root.join(&layout.cli), b"// cli");
        write_file(&root.join(&layout.pi_ai), b"export {}");
        write_file(&root.join(&layout.pi_mcp), b"export {}");
        write_file(&root.join(&layout.subagents_entry), b"// pi-subagents bundle entry");
        write_file(&root.join(&layout.subagents_license_file), b"MIT\n");
        for name in SUBAGENT_FILES {
            write_file(&root.join(&layout.subagent).join(name), b"//");
        }
        for name in SUBAGENT_DIRS {
            std::fs::create_dir_all(root.join(&layout.subagent).join(name)).expect("subagent dir");
        }
        root
    }

    fn win() -> &'static Target {
        target("win-x64").expect("win-x64 is a supported target")
    }

    #[test]
    fn every_release_target_has_a_pinned_archive_hash() {
        assert_eq!(TARGETS.len(), 6);
        for entry in &TARGETS {
            assert_eq!(entry.sha256.len(), 64, "{}", entry.id);
            assert!(entry.archive.contains(NODE_VERSION), "{}", entry.id);
            assert!(target(entry.id).is_some());
        }
        assert!(target("solaris-sparc").is_none());
    }

    #[test]
    fn a_complete_tree_passes_and_records_paths_and_hashes() {
        let root = complete_tree("complete", win());
        let manifest = verify_tree(&root, win()).expect("complete tree must pass");
        assert_eq!(manifest.target, "win-x64");
        assert_eq!(manifest.node_version, NODE_VERSION);
        assert_eq!(manifest.pi_version, "1.11.0");
        assert_eq!(manifest.pi_license, "MIT");
        assert_eq!(manifest.subagents_version, "0.91.0");
        assert_eq!(manifest.subagents_license, "MIT");
        assert_eq!(
            manifest.cli,
            "pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js"
        );
        assert_eq!(
            manifest.subagents_package,
            "pi/node_modules/pi-subagents"
        );
        assert_eq!(
            manifest.subagents_entry,
            "pi/node_modules/pi-subagents/bundle/index.js"
        );
        assert_eq!(
            manifest.subagents_closure.len(),
            7,
            "pi-subagents + six runtime dependency packages: {:?}",
            manifest.subagents_closure
        );
        assert!(manifest.subagents_closure.iter().any(|pkg| {
            pkg.name == "yaml"
                && pkg.version == "2.8.3"
                && pkg.path == "pi/node_modules/pi-subagents/node_modules/yaml"
        }));
        assert!(manifest.subagents_closure.iter().any(|pkg| {
            pkg.name == "@js-temporal/polyfill" && pkg.version == "0.5.1"
        }));
        assert!(manifest.subagents_closure.iter().any(|pkg| {
            pkg.name == "jsbi" && pkg.version == "4.3.2" && pkg.license == "Apache-2.0"
        }));
        assert!(manifest.sha256.contains_key("node/node.exe"));
        assert!(manifest.sha256.contains_key(
            "pi/node_modules/pi-subagents/bundle/index.js"
        ));
        assert!(
            manifest
                .sha256
                .contains_key("pi/node_modules/pi-subagents/LICENSE")
        );
        assert!(manifest.licenses.contains(&"node/LICENSE".to_string()));
        assert!(
            manifest
                .licenses
                .contains(&"pi/node_modules/pi-subagents/LICENSE".to_string())
        );
    }

    /// The failure this check exists for: a Node for the wrong architecture
    /// installs cleanly and then cannot start anything on the user's machine.
    #[test]
    fn a_node_for_the_wrong_architecture_is_rejected() {
        let root = complete_tree("wrong-arch", win());
        write_pe(
            &root.join(Layout::for_target(win()).node),
            0xaa64, // arm64 binary in an x64 bundle
        );
        let problems = verify_tree(&root, win()).expect_err("wrong arch must fail");
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("arm64") && problem.contains("x64")),
            "{problems:?}"
        );
    }

    #[test]
    fn a_missing_cli_is_rejected() {
        let root = complete_tree("missing-cli", win());
        std::fs::remove_file(root.join(Layout::for_target(win()).cli)).expect("remove cli");
        let problems = verify_tree(&root, win()).expect_err("missing cli must fail");
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("pi CLI is missing")),
            "{problems:?}"
        );
    }

    #[test]
    fn a_missing_pi_mcp_is_rejected() {
        let root = complete_tree("missing-pi-mcp", win());
        let layout = Layout::for_target(win());
        std::fs::remove_file(root.join(&layout.pi_mcp)).expect("remove pi-mcp");
        let problems = verify_tree(&root, win()).expect_err("missing pi-mcp must fail");
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("pi-mcp") && problem.contains("missing")),
            "{problems:?}"
        );
    }

    #[test]
    fn a_missing_subagent_example_is_rejected() {
        let root = complete_tree("missing-subagent", win());
        let layout = Layout::for_target(win());
        std::fs::remove_dir_all(root.join(&layout.subagent).join("agents")).expect("remove agents");
        let problems = verify_tree(&root, win()).expect_err("missing example must fail");
        assert!(
            problems.iter().any(|problem| problem.contains("agents/")),
            "{problems:?}"
        );
    }

    #[test]
    fn a_pi_package_at_the_wrong_version_is_rejected() {
        let root = complete_tree("wrong-version", win());
        let layout = Layout::for_target(win());
        std::fs::write(
            root.join(&layout.package_dir).join("package.json"),
            r#"{"name":"@earendil-works/pi-coding-agent","version":"1.4.0","license":"MIT"}"#,
        )
        .expect("rewrite");
        let problems = verify_tree(&root, win()).expect_err("stale pi must fail");
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("lockfile pins")),
            "{problems:?}"
        );
    }

    #[test]
    fn headers_are_read_for_all_three_formats() {
        let root = fixture("headers");
        let pe = root.join("a.exe");
        write_pe(&pe, 0x8664);
        assert_eq!(binary_arch(&pe), Ok(Arch::X64));
        let elf = root.join("b");
        write_elf(&elf, 0xb7);
        assert_eq!(binary_arch(&elf), Ok(Arch::Arm64));
        let macho = root.join("c");
        let mut bytes = vec![0u8; 32];
        // 64-bit little-endian Mach-O (`MH_MAGIC_64` byte order) + arm64 cputype.
        bytes[0..4].copy_from_slice(&[0xcf, 0xfa, 0xed, 0xfe]);
        bytes[4..8].copy_from_slice(&0x0100_000cu32.to_le_bytes());
        std::fs::write(&macho, bytes).expect("write macho");
        assert_eq!(binary_arch(&macho), Ok(Arch::Arm64));
        let text = root.join("d");
        std::fs::write(&text, "not a binary").expect("write text");
        assert!(binary_arch(&text).is_err());
    }

    #[test]
    fn the_pinned_versions_come_from_the_lockfile() {
        let pinned = pinned_pi_version().expect("lockfile must pin pi");
        assert_eq!(pinned, "1.11.0");
        let subagents = pinned_subagents_version().expect("lockfile must pin pi-subagents");
        assert_eq!(subagents, "0.91.0");
    }

    #[test]
    fn a_missing_subagents_package_or_closure_member_is_rejected() {
        let root = complete_tree("missing-subagents-closure", win());
        std::fs::remove_dir_all(root.join("pi/node_modules/@js-temporal/polyfill"))
            .expect("remove polyfill");
        let problems = verify_tree(&root, win()).expect_err("missing closure must fail");
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("@js-temporal/polyfill")
                    && problem.contains("missing")),
            "{problems:?}"
        );
    }

    #[test]
    fn a_closure_package_at_the_wrong_version_is_rejected() {
        let root = complete_tree("wrong-closure-version", win());
        std::fs::write(
            root.join("pi/node_modules/pi-subagents/node_modules/yaml/package.json"),
            br#"{"name":"yaml","version":"2.9.0","license":"ISC"}"#,
        )
        .expect("rewrite yaml");
        let problems = verify_tree(&root, win()).expect_err("wrong closure version must fail");
        assert!(
            problems.iter().any(|problem| {
                problem.contains("yaml") && problem.contains("does not match locked version 2.8.3")
            }),
            "{problems:?}"
        );
    }

    #[test]
    fn a_missing_or_wrong_subagents_license_is_rejected() {
        let root = complete_tree("missing-subagents-license", win());
        std::fs::remove_file(root.join("pi/node_modules/pi-subagents/LICENSE"))
            .expect("remove LICENSE");
        let problems = verify_tree(&root, win()).expect_err("missing license must fail");
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("LICENSE file is missing")),
            "{problems:?}"
        );

        let root = complete_tree("wrong-subagents-license", win());
        std::fs::write(
            root.join("pi/node_modules/pi-subagents/package.json"),
            br#"{"name":"pi-subagents","version":"0.91.0","license":"Apache-2.0","pi":{"extensions":["./bundle/index.js"]}}"#,
        )
        .expect("rewrite package.json");
        let problems = verify_tree(&root, win()).expect_err("wrong license must fail");
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("differs from the lockfile")),
            "{problems:?}"
        );
    }

    #[test]
    fn an_extra_nested_package_under_subagents_is_rejected() {
        let root = complete_tree("extra-nested", win());
        write_file(
            &root.join("pi/node_modules/pi-subagents/node_modules/left-pad/package.json"),
            br#"{"name":"left-pad","version":"1.0.0","license":"MIT"}"#,
        );
        let problems = verify_tree(&root, win()).expect_err("extra nested package must fail");
        assert!(
            problems.iter().any(|problem| {
                problem.contains("unexpected nested package") && problem.contains("left-pad")
            }),
            "{problems:?}"
        );
    }

    #[test]
    fn a_duplicate_pi_coding_agent_under_subagents_is_rejected() {
        let root = complete_tree("duplicate-pi", win());
        write_file(
            &root.join(
                "pi/node_modules/pi-subagents/node_modules/@earendil-works/pi-coding-agent/package.json",
            ),
            br#"{"name":"@earendil-works/pi-coding-agent","version":"1.11.0","license":"MIT"}"#,
        );
        let problems = verify_tree(&root, win()).expect_err("duplicate pi must fail");
        assert!(
            problems.iter().any(|problem| {
                problem.contains("unexpected nested package")
                    && problem.contains("@earendil-works/pi-coding-agent")
            }),
            "{problems:?}"
        );
    }

    #[test]
    fn a_peer_resolving_to_a_nested_copy_is_rejected() {
        let root = complete_tree("peer-conflict", win());
        std::fs::remove_dir_all(root.join("pi/node_modules/typebox")).expect("remove root typebox");
        write_file(
            &root.join("pi/node_modules/pi-subagents/node_modules/typebox/package.json"),
            br#"{"name":"typebox","version":"1.3.27","license":"MIT"}"#,
        );
        let problems = verify_tree(&root, win()).expect_err("peer conflict must fail");
        assert!(
            problems.iter().any(|problem| {
                problem.contains("nested copy of peer typebox")
                    || (problem.contains("unexpected nested package") && problem.contains("typebox"))
            }),
            "{problems:?}"
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("typebox") && problem.contains("missing")),
            "{problems:?}"
        );
    }

    #[test]
    fn a_non_official_registry_lockfile_is_rejected() {
        let root = complete_tree("npmmirror-lock", win());
        let lock_path = root.join("pi/package-lock.json");
        let text = std::fs::read_to_string(&lock_path).expect("read lock");
        std::fs::write(
            &lock_path,
            text.replace(
                "https://registry.npmjs.org/",
                "https://registry.npmmirror.com/",
            ),
        )
        .expect("rewrite lock");
        let problems = verify_tree(&root, win()).expect_err("npmmirror lock must fail");
        assert!(
            problems.iter().any(|problem| {
                problem.contains("is not from https://registry.npmjs.org")
            }),
            "{problems:?}"
        );
    }

    #[test]
    fn a_missing_third_party_notice_is_rejected() {
        let root = complete_tree("missing-notices", win());
        std::fs::remove_file(root.join("pi/THIRD_PARTY_NOTICES.txt"))
            .expect("remove notices");
        let problems = verify_tree(&root, win()).expect_err("missing notices must fail");
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("license notices are missing")),
            "{problems:?}"
        );
    }

    #[test]
    fn a_tampered_staged_lockfile_is_rejected() {
        let root = complete_tree("tampered-lock", win());
        let lock_path = root.join("pi/package-lock.json");
        let mut value = read_json(&lock_path).expect("lock");
        value["packages"]["node_modules/jiti"]["version"] =
            serde_json::Value::String("9.9.9".to_string());
        std::fs::write(
            &lock_path,
            serde_json::to_string_pretty(&value).expect("serialize"),
        )
        .expect("write lock");
        let problems = verify_tree(&root, win()).expect_err("tampered lock must fail");
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("differs from src-tauri/runtime-pi/package-lock.json")),
            "{problems:?}"
        );
    }

    /// A release job re-checks the tree it just staged. The build stamp moves
    /// between the two runs, so it must not count as a difference.
    #[test]
    fn the_build_stamp_is_not_a_difference() {
        let root = complete_tree("stamp", win());
        let mut manifest = verify_tree(&root, win()).expect("complete tree must pass");
        manifest.generated_at = "unix:1".to_string();
        write_manifest(&root, &manifest).expect("write manifest");
        let reread = read_manifest(&root).expect("manifest must parse");
        let fresh = verify_tree(&root, win()).expect("still complete");
        assert!(reread.matches_tree(&fresh), "{reread:?} vs {fresh:?}");
        let mut changed = reread.clone();
        changed.pi_version = "1.5.0".to_string();
        assert!(!changed.matches_tree(&fresh));
    }
}
