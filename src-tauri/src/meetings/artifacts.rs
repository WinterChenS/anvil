//! What a meeting leaves behind besides its audio.
//!
//! The notes the agent writes are ordinary files in the meeting's own folder,
//! which is the point: they are visible in the file system, deleting the meeting
//! deletes them, and nothing in Anvil has to keep a second index in step. This
//! module only names them and reads one thing out of them — the `<title>` the
//! skill requires, which is how a meeting the user left unnamed gets its name.

use std::path::{Path, PathBuf};

use serde::Serialize;

use super::layout::MeetingLayout;
use super::{Error, Result};

/// One file the meeting produced.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Artifact {
    /// File name inside the notes folder. The page names files by this, never by
    /// path: the host decides what a name is allowed to resolve to.
    pub name: String,
    /// Absolute path, for a preview window or the OS opener.
    pub path: String,
    /// `html` | `png` | `file` — decides which actions the page offers.
    pub kind: String,
    pub bytes: u64,
}

/// Files the meeting produced, newest first.
pub fn list(layout: &MeetingLayout, meeting_id: &str) -> Result<Vec<Artifact>> {
    let dir = notes_dir(layout, meeting_id)?;
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        // No notes yet is not an error: most meetings never ask for them.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Ok(Vec::new()),
    };

    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        // A dotfile is the agent's scratch space, not an deliverable.
        if name.starts_with('.') {
            continue;
        }
        files.push((
            meta.modified().ok(),
            Artifact {
                name: name.to_string(),
                path: path.to_string_lossy().to_string(),
                kind: kind_of(name).to_string(),
                bytes: meta.len(),
            },
        ));
    }
    files.sort_by(|left, right| right.0.cmp(&left.0));
    Ok(files.into_iter().map(|(_, artifact)| artifact).collect())
}

/// Resolve one file by name, refusing anything that is not a plain file inside
/// this meeting's notes folder.
pub fn resolve(layout: &MeetingLayout, meeting_id: &str, name: &str) -> Result<PathBuf> {
    if name.is_empty()
        || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || name == "."
        || name == ".."
    {
        return Err(Error::InvalidId(name.to_string()));
    }
    let path = notes_dir(layout, meeting_id)?.join(name);
    if !path.is_file() {
        return Err(Error::NotFound(name.to_string()));
    }
    Ok(path)
}

/// The `<title>` of an HTML artifact, cleaned to one line.
pub fn html_title(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let lower = text.to_ascii_lowercase();
    let start = lower.find("<title>")? + "<title>".len();
    let end = lower[start..].find("</title>")? + start;
    let title = text[start..end]
        .replace(['\n', '\r', '\t'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if title.is_empty() {
        None
    } else {
        Some(title.chars().take(120).collect())
    }
}

fn notes_dir(layout: &MeetingLayout, meeting_id: &str) -> Result<PathBuf> {
    Ok(layout.item_dir(meeting_id)?.join("notes"))
}

fn kind_of(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".html") || lower.ends_with(".htm") {
        "html"
    } else if lower.ends_with(".png") {
        "png"
    } else {
        "file"
    }
}
