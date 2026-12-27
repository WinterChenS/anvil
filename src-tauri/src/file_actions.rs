//! What a file path in an answer can do.
//!
//! A model names the files it wrote or read as plain text. The page shows each
//! one as a chip, and the chip's menu is the reader's shortcut into the system:
//! read the file here, open it in its own application, show it in the file
//! manager, put the file or its path on the clipboard, or save a copy to the
//! user's Downloads folder.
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

use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::io;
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

/// Copy one existing file into the user's Downloads folder without overwriting.
///
/// A download is a real copy, not a move or an open: the original file keeps
/// its place, and an existing Downloads file with the same name is never
/// replaced. The returned path is the file actually written, so the UI can tell
/// the reader where it landed.
#[tauri::command]
pub async fn path_download(path: String) -> Result<String, String> {
    let target = regular_file(&path)?;
    let downloads = downloads_dir()?;
    tauri::async_runtime::spawn_blocking(move || copy_into_downloads(&target, &downloads))
        .await
        .map_err(|error| format!("download file: the copy ended unexpectedly: {error}"))?
}

/// The user's Downloads folder, never a caller-chosen destination.
fn downloads_dir() -> Result<PathBuf, String> {
    #[cfg(target_os = "windows")]
    let home = std::env::var_os("USERPROFILE");
    #[cfg(not(target_os = "windows"))]
    let home = std::env::var_os("HOME");
    downloads_dir_from(home)
}

fn downloads_dir_from(home: Option<OsString>) -> Result<PathBuf, String> {
    let home = home.filter(|value| !value.is_empty()).ok_or_else(|| {
        "download file: cannot locate the user home directory (HOME is not set)".to_string()
    })?;
    Ok(PathBuf::from(home).join("Downloads"))
}

/// The next free `name`, `name (1).ext`, `name (2).ext`, ... candidate.
fn download_candidate_name(file_name: &OsStr, attempt: u32) -> OsString {
    if attempt == 0 {
        return file_name.to_os_string();
    }
    let path = Path::new(file_name);
    let mut candidate = path.file_stem().unwrap_or(file_name).to_os_string();
    candidate.push(format!(" ({attempt})"));
    if let Some(extension) = path.extension() {
        candidate.push(".");
        candidate.push(extension);
    }
    candidate
}

/// Copy `source` into `downloads` under a unique name and return the saved path.
///
/// Kept free of host/process state so tests exercise the real copy rules in an
/// isolated temporary directory instead of the reader's Downloads folder.
fn copy_into_downloads(source: &Path, downloads: &Path) -> Result<String, String> {
    fs::create_dir_all(downloads).map_err(|error| {
        format!(
            "download file: cannot create {}: {error}",
            downloads.display()
        )
    })?;
    let name = source
        .file_name()
        .ok_or_else(|| format!("{} has no file name", source.display()))?;
    let mut input = fs::File::open(source)
        .map_err(|error| format!("download file: cannot open {}: {error}", source.display()))?;
    for attempt in 0..10_000u32 {
        let candidate = downloads.join(download_candidate_name(name, attempt));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut output) => {
                if let Err(error) = io::copy(&mut input, &mut output) {
                    drop(output);
                    let _ = fs::remove_file(&candidate);
                    return Err(format!(
                        "download file: cannot write {}: {error}",
                        candidate.display()
                    ));
                }
                return Ok(candidate.display().to_string());
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!(
                    "download file: cannot create {}: {error}",
                    candidate.display()
                ));
            }
        }
    }
    Err("download file: could not choose a free file name".to_string())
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

/// A path that is an existing regular file, not a directory or a link to one.
fn regular_file(path: &str) -> Result<PathBuf, String> {
    let target = existing_file(path)?;
    let metadata = fs::metadata(&target)
        .map_err(|error| format!("{} cannot be read: {error}", target.display()))?;
    if !metadata.is_file() {
        return Err(format!("{} is not a regular file", target.display()));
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

    fn scratch(label: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "anvil-file-actions-{label}-{}-{stamp}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create scratch");
        dir
    }

    #[test]
    fn download_copies_with_unique_names_and_never_overwrites() {
        let root = scratch("download-copy");
        let source_dir = root.join("source");
        let downloads = root.join("Downloads");
        fs::create_dir_all(&source_dir).expect("create source dir");
        let source = source_dir.join("report.pdf");
        fs::write(&source, "first copy").expect("write source");

        let first = copy_into_downloads(&source, &downloads).expect("first copy");
        assert_eq!(PathBuf::from(&first), downloads.join("report.pdf"));
        assert_eq!(fs::read_to_string(&first).expect("read first"), "first copy");

        let second = copy_into_downloads(&source, &downloads).expect("second copy");
        assert_eq!(PathBuf::from(&second), downloads.join("report (1).pdf"));
        assert_eq!(fs::read_to_string(&second).expect("read second"), "first copy");
        assert_eq!(fs::read_to_string(downloads.join("report.pdf")).expect("kept"), "first copy");

        fs::write(downloads.join("report (1).pdf"), "existing").expect("seed existing");
        let third = copy_into_downloads(&source, &downloads).expect("third copy");
        assert_eq!(PathBuf::from(&third), downloads.join("report (2).pdf"));
        assert_eq!(
            fs::read_to_string(downloads.join("report (1).pdf")).expect("kept existing"),
            "existing"
        );
        assert_eq!(fs::read_to_string(&source).expect("source kept"), "first copy");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn download_creates_the_downloads_folder_and_handles_extensionless_names() {
        let root = scratch("download-folder");
        let source_dir = root.join("source");
        fs::create_dir_all(&source_dir).expect("create source dir");
        let source = source_dir.join("notes");
        fs::write(&source, "note").expect("write source");
        let downloads = root.join("nested").join("Downloads");
        assert!(!downloads.exists());

        let first = copy_into_downloads(&source, &downloads).expect("first copy");
        assert!(downloads.is_dir());
        assert_eq!(PathBuf::from(&first), downloads.join("notes"));
        let second = copy_into_downloads(&source, &downloads).expect("second copy");
        assert_eq!(PathBuf::from(&second), downloads.join("notes (1)"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn download_refuses_missing_relative_and_directory_paths() {
        let root = scratch("download-refuse");
        let directory = root.join("folder");
        fs::create_dir_all(&directory).expect("create dir");

        let relative = regular_file("notes/report.pdf").expect_err("relative refused");
        assert!(relative.contains("absolute"), "{relative}");
        let missing_path = root.join("missing.pdf");
        let missing = regular_file(&missing_path.to_string_lossy()).expect_err("missing refused");
        assert!(missing.contains("no longer exists"), "{missing}");
        let dir = regular_file(&directory.to_string_lossy()).expect_err("dir refused");
        assert!(dir.contains("not a regular file"), "{dir}");

        #[cfg(unix)]
        {
            let link = root.join("dir-link");
            std::os::unix::fs::symlink(&directory, &link).expect("symlink dir");
            let linked = regular_file(&link.to_string_lossy()).expect_err("symlink dir refused");
            assert!(linked.contains("not a regular file"), "{linked}");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn download_reports_a_missing_or_empty_home_directory() {
        for home in [None, Some(OsString::new())] {
            let error = downloads_dir_from(home).expect_err("missing home refused");
            assert!(error.contains("home directory"), "{error}");
        }
        let resolved = downloads_dir_from(Some(OsString::from("C:/Users/reader")))
            .expect("home resolves");
        assert_eq!(resolved, PathBuf::from("C:/Users/reader").join("Downloads"));
    }
}
