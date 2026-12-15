//! What a file path in an answer can do.
//!
//! A model names the files it wrote or read as plain text. The page shows each
//! one as a chip, and the chip's menu is the reader's shortcut into the system:
//! read the file here, open it in its own application, show it in the file
//! manager, put the file or its path on the clipboard.
//!
//! Every command here takes one path and nothing else, because that path comes
//! from model output. Three rules keep it from becoming a way to run something:
//!
//! * It must be absolute. A relative path means nothing without a working
//!   directory, and this process's working directory is not the reader's.
//! * It must already exist. The menu describes a file that is on disk; a path
//!   that is not there is a mistake to report, not a thing to open.
//! * The program is fixed per platform and the path travels as a *single*
//!   argument, never inside a shell string. A path containing `&&`, `;` or a
//!   quote is then just an unusual file name.

use std::path::{Path, PathBuf};

use anvil_session::preview::FilePreview;

/// Read one file the answer named, for the preview pane.
///
/// The session's `file_preview` refuses anything outside the project; an answer
/// can name a note anywhere on the disk, so this is the unconfined read. It
/// still refuses a path that is not an existing file — the check every command
/// here makes before it touches the system.
#[tauri::command]
pub async fn path_preview(path: String) -> Result<FilePreview, String> {
    let target = existing_file(&path)?;
    tauri::async_runtime::spawn_blocking(move || {
        anvil_session::preview::read_any(&target).map_err(|error| error.to_wire().to_string())
    })
    .await
    .map_err(|error| format!("path preview: the read ended unexpectedly: {error}"))?
}

/// Open one file in whatever application the system uses for it.
#[tauri::command]
pub async fn path_open(path: String) -> Result<(), String> {
    // Absolute and existing, as everywhere in this module: the host only ever
    // launches a fixed program with this one path as an argument.
    let target = existing_file(&path)?;
    #[cfg(target_os = "windows")]
    let launched = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut command = std::process::Command::new("rundll32.exe");
        command
            .arg("url.dll,FileProtocolHandler")
            .arg(&target)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
    };
    #[cfg(target_os = "macos")]
    let launched = std::process::Command::new("open").arg(&target).spawn();
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let launched = std::process::Command::new("xdg-open").arg(&target).spawn();
    launched.map(|_| ()).map_err(|error| format!("open file: {error}"))
}

/// Show one file in the system file manager, with the file itself selected.
#[tauri::command]
pub async fn path_reveal(path: String) -> Result<(), String> {
    // Absolute and existing: a reveal of something that is not there opens a
    // folder at a guess, which reads as "the app lost my file".
    let target = existing_file(&path)?;
    #[cfg(target_os = "windows")]
    let launched = std::process::Command::new("explorer")
        // `explorer` parses this one argument itself, so the comma and the path
        // stay inside a single argv entry — no shell involved.
        .arg(format!("/select,{}", target.display()))
        .spawn();
    #[cfg(target_os = "macos")]
    let launched = std::process::Command::new("open").arg("-R").arg(&target).spawn();
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let launched = std::process::Command::new("xdg-open")
        .arg(target.parent().unwrap_or(Path::new(".")))
        .spawn();
    launched.map(|_| ()).map_err(|error| format!("reveal file: {error}"))
}

/// Put the file itself on the clipboard, so it can be pasted into a folder.
///
/// Not the same thing as copying its path: the reader who picks this wants the
/// document in a message or on the desktop. A platform with no way to do that
/// says so — reporting success while the clipboard holds something else would
/// be worse than refusing.
#[tauri::command]
pub async fn path_copy(path: String) -> Result<(), String> {
    let target = existing_file(&path)?;
    tauri::async_runtime::spawn_blocking(move || copy_file(&target))
        .await
        .map_err(|error| format!("copy file: {error}"))?
}

/// The platform's own "copy this file" step.
fn copy_file(target: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        // AppleScript is the only supported route to a *file* (not a string) on
        // the pasteboard. The path is quoted as an AppleScript literal and the
        // script is passed as its own argv entry, so no shell sees it.
        let script = format!(
            "set the clipboard to (POSIX file \"{}\")",
            applescript_literal(&target.to_string_lossy())
        );
        let output = std::process::Command::new("osascript")
            .arg("-e")
            .arg(script)
            .output()
            .map_err(|error| format!("copy file: {error}"))?;
        if output.status.success() {
            return Ok(());
        }
        return Err(format!(
            "copy file: osascript failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // `Set-Clipboard -Path` puts the file on the clipboard as a file, which
        // is what Explorer pastes. The path arrives as a positional argument in
        // `$args`, never spliced into the command text.
        let output = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Set-Clipboard -Path $args[0]",
            ])
            .arg(target)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|error| format!("copy file: {error}"))?;
        if output.status.success() {
            return Ok(());
        }
        return Err(format!(
            "copy file: Set-Clipboard failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        // X11 and Wayland have no portable file-on-the-clipboard protocol; a
        // text flavour claiming to be a file would paste as a path, which is the
        // other menu item.
        let _ = target;
        Err("unsupported: this platform cannot put a file on the clipboard".to_string())
    }
}

/// Escape one path for an AppleScript string literal.
#[cfg(target_os = "macos")]
fn applescript_literal(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

/// The path check every command in this module makes.
///
/// Absolute, so it means the same file for the host as for the reader; existing,
/// so the menu acts on a file that is really there. Both refusals name the path
/// because the chip that sent it may be one of several in the same answer.
fn existing_file(path: &str) -> Result<PathBuf, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("no path given".to_string());
    }
    let target = PathBuf::from(trimmed);
    if !target.is_absolute() {
        return Err(format!("{trimmed} is not an absolute path"));
    }
    if !target.exists() {
        return Err(format!("{trimmed} no longer exists"));
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_a_relative_path() {
        let error = existing_file("notes/a.md").expect_err("must refuse");
        assert!(error.contains("absolute"), "{error}");
    }

    #[test]
    fn refuses_an_empty_path() {
        assert!(existing_file("  ").is_err());
    }

    #[test]
    fn refuses_a_path_that_is_not_there() {
        let missing = std::env::temp_dir().join("anvil-file-actions-missing.md");
        let _ = std::fs::remove_file(&missing);
        let error = existing_file(&missing.to_string_lossy()).expect_err("must refuse");
        assert!(error.contains("no longer exists"), "{error}");
    }

    #[test]
    fn accepts_an_existing_file() {
        let file = std::env::temp_dir().join("anvil-file-actions-present.md");
        std::fs::write(&file, "x").expect("write");
        let resolved = existing_file(&file.to_string_lossy()).expect("accepted");
        assert_eq!(resolved, file);
        let _ = std::fs::remove_file(&file);
    }
}
