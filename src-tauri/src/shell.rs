//! The shell pi uses for its `bash` tool.
//!
//! Pi picks `bash.exe` from PATH on Windows, which on a machine without a WSL
//! distribution is `C:\Windows\System32\bash.exe`: every command then fails with
//! `WSL_E_DEFAULT_DISTRO_NOT_FOUND`, including the browser helper the chat pane
//! drives. Settings carries `shellPath`, so Anvil chooses an interpreter that
//! actually exists and writes that path into pi's own settings file.

use std::path::{Path, PathBuf};

use serde::Serialize;

use anvil_catalog::runtime::bundled::BundledPi;

/// One shell the reader can choose in Settings → Runtime.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ShellOption {
    /// Stable id used by the UI. Path for custom shells.
    pub id: String,
    pub label: String,
    /// The literal `shellPath` written to pi's settings.json.
    pub path: String,
    pub available: bool,
    /// Preferred when no explicit choice was made.
    pub recommended: bool,
    /// Why this shell is not offered, when unavailable.
    pub detail: Option<String>,
}

/// The current effective value, as stored in pi's settings.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ShellState {
    /// Empty means "auto" — pi picks its own default.
    pub path: String,
    pub options: Vec<ShellOption>,
}

#[cfg(windows)]
fn no_window(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000);
}

#[cfg(not(windows))]
fn no_window(_command: &mut std::process::Command) {}

fn exists(path: &Path) -> bool {
    path.is_file()
}

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from)
}

/// WSL's `bash.exe` is only usable when a distribution is actually installed.
#[cfg(windows)]
fn wsl_has_distro() -> bool {
    let mut command = std::process::Command::new("wsl.exe");
    command.arg("--list").arg("--quiet");
    no_window(&mut command);
    match command.output() {
        Ok(output) => output.status.success()
            && String::from_utf8_lossy(&output.stdout)
                .lines()
                .any(|line| !line.trim().is_empty()),
        Err(_) => false,
    }
}

#[cfg(not(windows))]
fn wsl_has_distro() -> bool {
    false
}

/// Paths from PATH, without spawning a shell pi could mistake for its own.
fn path_executables(names: &[&str]) -> Vec<PathBuf> {
    let Some(raw) = std::env::var_os("PATH") else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for dir in std::env::split_paths(&raw) {
        for name in names {
            let candidate = dir.join(name);
            if exists(&candidate) && !found.contains(&candidate) {
                found.push(candidate);
            }
        }
    }
    found
}

/// Candidates in the order they should be preferred.
fn candidates() -> Vec<ShellOption> {
    let mut out = Vec::new();

    if cfg!(windows) {
        // Git Bash speaks the `bash -c` pi expects. WSL's shim is listed only
        // when a distro answers, and never preferred over a real bash.
        for (id, label, path) in [
            (
                "git-bash-pf",
                "Git Bash",
                env_dir("ProgramFiles")
                    .map(|p| p.join("Git/bin/bash.exe"))
                    .or_else(|| Some(PathBuf::from(r"C://Program Files//Git//bin//bash.exe"))),
            ),
            (
                "git-bash-pf86",
                "Git Bash (x86)",
                env_dir("ProgramFiles(x86)")
                    .map(|p| p.join("Git/bin/bash.exe"))
                    .or_else(|| Some(PathBuf::from(r"C://Program Files (x86)//Git//bin//bash.exe"))),
            ),
            (
                "git-bash-local",
                "Git Bash (user)",
                env_dir("LOCALAPPDATA").map(|p| p.join("Programs/Git/bin/bash.exe")),
            ),
        ] {
            if let Some(path) = path {
                push(&mut out, id, label, path, true);
            }
        }
        let wsl = PathBuf::from(r"C:\Windows\System32\bash.exe");
        let wsl_ready = wsl_has_distro() && exists(&wsl);
        out.push(ShellOption {
            id: "wsl".to_string(),
            label: "WSL Bash".to_string(),
            path: wsl.to_string_lossy().to_string(),
            available: wsl_ready,
            recommended: false,
            detail: if wsl_ready {
                None
            } else {
                Some("no WSL distribution is installed".to_string())
            },
        });
        // A Cygwin/MSYS bash elsewhere on PATH is usable; System32's WSL shim
        // is not (already listed above, and only when it has a distro).
        for path in path_executables(&["bash.exe"]) {
            if path.to_string_lossy().to_lowercase().contains("system32") {
                continue;
            }
            if out.iter().any(|option| same_path(&option.path, &path)) {
                continue;
            }
            push(&mut out, "bash", "Bash on PATH", path, false);
        }
    } else {
        for (id, label, path) in [
            ("bash", "Bash", PathBuf::from("/bin/bash")),
            ("zsh", "Zsh", PathBuf::from("/bin/zsh")),
            ("sh", "sh", PathBuf::from("/bin/sh")),
        ] {
            push(&mut out, id, label, path, id == "bash");
        }
        for path in path_executables(&["bash", "zsh"]) {
            if out.iter().any(|option| same_path(&option.path, &path)) {
                continue;
            }
            let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
            push(&mut out, &name, &name, path, false);
        }
    }
    out
}

fn push(out: &mut Vec<ShellOption>, id: &str, label: &str, path: PathBuf, recommended: bool) {
    let available = exists(&path);
    out.push(ShellOption {
        id: id.to_string(),
        label: label.to_string(),
        path: path.to_string_lossy().to_string(),
        available,
        recommended: recommended && available,
        detail: if available {
            None
        } else {
            Some(format!("{} not found", path.display()))
        },
    });
}

fn same_path(left: &str, right: &Path) -> bool {
    let right = right.to_string_lossy();
    if cfg!(windows) {
        left.eq_ignore_ascii_case(&right)
    } else {
        left == right
    }
}

fn settings_path(bundle: &BundledPi) -> PathBuf {
    bundle.agent_dir.join("settings.json")
}

fn read_settings(bundle: &BundledPi) -> Result<serde_json::Value, String> {
    let path = settings_path(bundle);
    let body = match std::fs::read_to_string(&path) {
        Ok(body) if !body.trim().is_empty() => body,
        Ok(_) => return Ok(serde_json::json!({})),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(serde_json::json!({}))
        }
        Err(error) => return Err(format!("read {}: {error}", path.display())),
    };
    serde_json::from_str(&body).map_err(|error| format!("{} does not parse: {error}", path.display()))
}

/// Read the configured `shellPath`; empty means pi's own default.
pub fn current(bundle: Option<&BundledPi>) -> ShellState {
    let path = bundle
        .and_then(|bundle| read_settings(bundle).ok())
        .and_then(|settings| settings.get("shellPath").and_then(|value| value.as_str()).map(str::to_string))
        .unwrap_or_default();
    ShellState {
        path,
        options: candidates(),
    }
}

/// `None` clears `shellPath` and hands the choice back to pi (auto).
pub fn apply(bundle: &BundledPi, shell_path: Option<&str>) -> Result<(), String> {
    if let Some(path) = shell_path {
        let is_known = candidates().iter().any(|option| option.available && option.path == path);
        if !is_known && !Path::new(path).is_file() {
            return Err(format!("shell {path:?} does not exist on this machine"));
        }
    }
    let path = settings_path(bundle);
    let mut settings = read_settings(bundle)?;
    if !settings.is_object() {
        return Err(format!("{} is not a JSON object", path.display()));
    }
    match shell_path {
        Some(value) => {
            settings["shellPath"] = serde_json::Value::String(value.to_string());
        }
        None => {
            settings.as_object_mut().expect("checked above").remove("shellPath");
        }
    }
    let body = format!("{}\n", serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, body).map_err(|error| format!("write {}: {error}", temporary.display()))?;
    std::fs::rename(&temporary, &path).map_err(|error| format!("replace {}: {error}", path.display()))
}

/// Choose a working shell on first launch, so a machine with no WSL distro
/// never reaches pi with the broken System32 shim. An explicit choice wins.
pub fn auto_apply(bundle: &BundledPi) -> Result<Option<String>, String> {
    let settings = read_settings(bundle)?;
    if settings.get("shellPath").and_then(|value| value.as_str()).is_some() {
        return Ok(None);
    }
    let best = candidates()
        .into_iter()
        .find(|option| option.available && option.recommended)
        .or_else(|| candidates().into_iter().find(|option| option.available));
    let Some(best) = best else {
        return Ok(None);
    };
    apply(bundle, Some(&best.path))?;
    Ok(Some(best.path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wsl_shim_is_not_preferred() {
        for option in candidates() {
            if option.id == "wsl" {
                assert!(!option.recommended, "WSL must never be the automatic choice");
            }
        }
    }

    #[test]
    fn git_bash_is_preferred_when_present() {
        let best = candidates().into_iter().find(|option| option.recommended);
        if let Some(best) = best {
            assert!(best.available);
            assert_ne!(best.id, "wsl");
        }
    }
}

/// Settings page reads the available interpreters and the current choice.
#[tauri::command]
pub fn shell_state(app: tauri::AppHandle) -> ShellState {
    use tauri::Manager;
    let bundle = app.state::<crate::catalog::CatalogState>().bundled_pi();
    current(bundle.as_deref())
}

/// A `null` path restores automatic selection.
#[tauri::command]
pub fn shell_set(app: tauri::AppHandle, path: Option<String>) -> Result<ShellState, String> {
    use tauri::Manager;
    let bundle = app
        .state::<crate::catalog::CatalogState>()
        .bundled_pi()
        .ok_or_else(|| "the bundled Pi runtime is not ready".to_string())?;
    apply(&bundle, path.as_deref())?;
    Ok(current(Some(&bundle)))
}
