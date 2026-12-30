//! Installing and authoring skills.
//!
//! The skill list itself is the catalog's inventory: it scans the runtimes' own
//! directories, so "installed" means "on disk where the runtime looks" rather
//! than "marked installed in a table". These commands therefore do the only two
//! things that make sense — write a directory into that root (import), or write a
//! new `SKILL.md` there (create) — and then re-scan, so the page shows the file
//! that exists a second later.
//!
//! Copies never follow a symlink or junction and never overwrite an existing
//! skill; a name that is already taken gets a `-2` suffix, the same rule the
//! library import uses.

use std::path::{Component, Path, PathBuf};

use serde::Serialize;
use tauri::State;

use crate::catalog::CatalogState;

/// The directory the pi runtime reads.
///
/// With the bundled runtime that is `<dataDir>/skill` (ADR 0009); a development
/// host falls back to the adapter's own rule for an external install. The same
/// function the catalogue scans with, so a created skill is discovered without
/// any bookkeeping. Shared with the meetings installer, which must write to the
/// same folder the page lists.
pub(crate) fn skills_root() -> PathBuf {
    if let Some(root) = anvil_catalog::runtime::bundled::skill_root() {
        return root;
    }
    let home = anvil_catalog::runtime::adapters::common::home();
    anvil_catalog::runtime::adapters::pi::skills_root(&home)
}

/// A folder name that is safe on every filesystem and readable in a list.
fn slug(text: &str) -> String {
    let mut slug = String::new();
    for character in text.trim().chars() {
        if character.is_alphanumeric() {
            for lower in character.to_lowercase() {
                slug.push(lower);
            }
        } else if character.is_whitespace() || matches!(character, '-' | '_' | '·' | '/' | '\\') {
            if !slug.ends_with('-') && !slug.is_empty() {
                slug.push('-');
            }
        }
    }
    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        "skill".to_string()
    } else {
        slug.chars().take(48).collect()
    }
}

fn unique_dir(root: &Path, base: &str) -> PathBuf {
    let candidate = root.join(base);
    if !candidate.exists() {
        return candidate;
    }
    for index in 2..1000 {
        let next = root.join(format!("{base}-{index}"));
        if !next.exists() {
            return next;
        }
    }
    candidate
}

/// Make sure pi is told about the skill root before the page rescans.
///
/// A skill written into a directory pi does not load would show up in the
/// catalogue and never reach a conversation. Startup registers the root too;
/// this covers the case where the user removed the entry (or the file) since.
fn register_root() {
    if let Some(bundle) = anvil_catalog::runtime::bundled::active()
        && let Err(error) = anvil_catalog::runtime::bundled::ensure_skill_root(&bundle)
    {
        eprintln!("[skills] could not register the skill root: {error}");
    }
}

/// Rescan just the skill inventory so the page reflects the disk now.
pub(crate) fn rescan(state: &CatalogState) -> Result<(), String> {
    register_root();
    state.with_service(|service| {
        service
            .sync_inventory()
            .map(|_| ())
            .map_err(|error| error.to_wire())
    })
}


/// Upper bound on a skill file the editor will show or write. Skills are text
/// instructions and small helper scripts, not media bundles.
const MAX_SKILL_FILE_BYTES: u64 = 512 * 1024;
const MAX_SKILL_FILES: usize = 500;
const MAX_SKILL_DEPTH: usize = 8;

/// One file inside an installed skill folder.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillFile {
    /// Relative to the skill folder, always with `/` separators.
    pub path: String,
    pub size: u64,
}

/// A skill as the editor opens it: the manifest plus every file in its folder.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillDetail {
    pub path: String,
    pub root: String,
    pub name: String,
    pub description: String,
    pub state: String,
    pub reason: Option<String>,
    /// Raw `SKILL.md`, so the editor has its main tab before another round trip.
    pub text: String,
    pub files: Vec<SkillFile>,
}

/// One text file read from a skill folder.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillFileContent {
    pub path: String,
    pub content: String,
    pub size: u64,
}

fn skill_dir_for(skill_path: &str) -> Result<(PathBuf, PathBuf), String> {
    let root = std::fs::canonicalize(skills_root()).map_err(|error| format!("skill: {error}"))?;
    let target = std::fs::canonicalize(skill_path).map_err(|error| format!("skill: {error}"))?;
    let dir = if target.is_dir() {
        target.clone()
    } else if target.file_name().and_then(|name| name.to_str()) == Some("SKILL.md") {
        target
            .parent()
            .ok_or_else(|| "skill: the path has no parent folder".to_string())?
            .to_path_buf()
    } else {
        return Err("skill: select the skill's SKILL.md".to_string());
    };
    if !dir.starts_with(&root) || dir == root {
        return Err("skill: that path is outside the skill root".to_string());
    }
    Ok((root, dir))
}

/// Resolve a relative file path inside one skill folder, refusing traversal
/// and links that leave the folder.
fn resolve_skill_file(dir: &Path, file: &str) -> Result<PathBuf, String> {
    let relative = Path::new(file);
    if relative.as_os_str().is_empty() || relative.is_absolute() {
        return Err("skill: the file path must be relative".to_string());
    }
    let mut normal = PathBuf::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => normal.push(part),
            _ => return Err("skill: the file path leaves the skill folder".to_string()),
        }
    }
    let target = std::fs::canonicalize(dir.join(&normal)).map_err(|error| format!("skill: {error}"))?;
    if !target.starts_with(dir) || !target.is_file() {
        return Err("skill: the file is outside the skill folder".to_string());
    }
    Ok(target)
}

fn relative_skill_path(dir: &Path, path: &Path) -> String {
    path.strip_prefix(dir)
        .unwrap_or(path)
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn list_skill_files(dir: &Path) -> Vec<SkillFile> {
    fn walk(base: &Path, directory: &Path, depth: usize, out: &mut Vec<SkillFile>) {
        if depth > MAX_SKILL_DEPTH || out.len() >= MAX_SKILL_FILES {
            return;
        }
        let Ok(entries) = std::fs::read_dir(directory) else {
            return;
        };
        for entry in entries.flatten() {
            if out.len() >= MAX_SKILL_FILES {
                return;
            }
            let path = entry.path();
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.file_type().is_symlink() || is_reparse_point(&metadata) {
                continue;
            }
            if metadata.is_dir() {
                walk(base, &path, depth + 1, out);
            } else if metadata.is_file() {
                out.push(SkillFile {
                    path: relative_skill_path(base, &path),
                    size: metadata.len(),
                });
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, dir, 0, &mut files);
    files.sort_by(|left, right| {
        (left.path != "SKILL.md", &left.path).cmp(&(right.path != "SKILL.md", &right.path))
    });
    files
}

fn read_skill_manifest(dir: &Path) -> Result<(String, String, String, Option<String>), String> {
    let manifest = dir.join("SKILL.md");
    if !manifest.is_file() {
        return Err("skill: SKILL.md is missing".to_string());
    }
    let text = std::fs::read_to_string(&manifest).map_err(|error| format!("skill: {error}"))?;
    match anvil_catalog::skills::parse_frontmatter(&text) {
        Some(metadata) if !metadata.name.trim().is_empty() => Ok((
            metadata.name,
            metadata.description,
            "valid".to_string(),
            None,
        )),
        Some(_) => Ok((
            String::new(),
            String::new(),
            "invalid".to_string(),
            Some("SKILL.md frontmatter has no name field".to_string()),
        )),
        None => Ok((
            String::new(),
            String::new(),
            "invalid".to_string(),
            Some("SKILL.md has no YAML frontmatter".to_string()),
        )),
    }
}

/// Open one installed skill for inspection/editing.
pub(crate) fn detail_for_path(path: &str) -> Result<SkillDetail, String> {
    let (root, dir) = skill_dir_for(path)?;
    let (name, description, state, reason) = read_skill_manifest(&dir)?;
    let text = std::fs::read_to_string(dir.join("SKILL.md"))
        .map_err(|error| format!("skill: {error}"))?;
    Ok(SkillDetail {
        path: crate::workspace::display_path(&dir.join("SKILL.md")),
        root: crate::workspace::display_path(&root),
        name,
        description,
        state,
        reason,
        text,
        files: list_skill_files(&dir),
    })
}

#[tauri::command]
pub async fn skill_detail(path: String) -> Result<SkillDetail, String> {
    detail_for_path(&path)
}

/// Read one text file from inside an installed skill folder.
#[tauri::command]
pub async fn skill_read_file(path: String, file: String) -> Result<SkillFileContent, String> {
    let (_, dir) = skill_dir_for(&path)?;
    let target = resolve_skill_file(&dir, &file)?;
    let metadata = std::fs::metadata(&target).map_err(|error| format!("skill: {error}"))?;
    if metadata.len() > MAX_SKILL_FILE_BYTES {
        return Err(format!(
            "skill: {file} is {} bytes; the editor stops at {MAX_SKILL_FILE_BYTES}",
            metadata.len()
        ));
    }
    let bytes = std::fs::read(&target).map_err(|error| format!("skill: {error}"))?;
    if bytes.contains(&0) {
        return Err(format!("skill: {file} is a binary file and cannot be edited as text"));
    }
    let content =
        String::from_utf8(bytes).map_err(|_| format!("skill: {file} is not UTF-8 text"))?;
    Ok(SkillFileContent {
        path: relative_skill_path(&dir, &target),
        size: content.len() as u64,
        content,
    })
}

/// Save one text file inside an installed skill folder, then rescan so the
/// catalogue immediately reflects the new manifest.
pub(crate) fn save_file_for_state(
    state: &CatalogState,
    path: &str,
    file: &str,
    content: &str,
) -> Result<(), String> {
    if content.len() as u64 > MAX_SKILL_FILE_BYTES {
        return Err(format!(
            "skill: refusing to write more than {MAX_SKILL_FILE_BYTES} bytes"
        ));
    }
    let (_, dir) = skill_dir_for(path)?;
    let target = resolve_skill_file(&dir, file)?;
    std::fs::write(&target, content.as_bytes()).map_err(|error| format!("skill: {error}"))?;
    if file == "SKILL.md" {
        rescan(state)?;
    }
    Ok(())
}

#[tauri::command]
pub async fn skill_save_file(
    state: State<'_, CatalogState>,
    path: String,
    file: String,
    content: String,
) -> Result<(), String> {
    save_file_for_state(&state, &path, &file, &content)
}

/// Create a skill from the builder: name, one-line description, and the body.
pub(crate) fn create_for_state(
    state: &CatalogState,
    name: &str,
    description: &str,
    body: &str,
) -> Result<String, String> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err("skill: a name is required".to_string());
    }
    if name.contains('\n') {
        return Err("skill: the name must be one line".to_string());
    }
    let root = skills_root();
    std::fs::create_dir_all(&root).map_err(|error| format!("skill: {error}"))?;
    let directory = unique_dir(&root, &slug(&name));
    std::fs::create_dir_all(&directory).map_err(|error| format!("skill: {error}"))?;
    let description = description.trim().replace('\n', " ");
    let mut manifest = String::from("---\n");
    manifest.push_str(&format!("name: {name}\n"));
    if !description.is_empty() {
        manifest.push_str(&format!("description: {description}\n"));
    }
    manifest.push_str("---\n\n");
    let body = body.trim();
    if !body.is_empty() {
        manifest.push_str(body);
        manifest.push('\n');
    }
    let path = directory.join("SKILL.md");
    std::fs::write(&path, manifest).map_err(|error| format!("skill: {error}"))?;
    rescan(state)?;
    Ok(crate::workspace::display_path(&directory))
}

#[tauri::command]
pub async fn skill_create(
    state: State<'_, CatalogState>,
    name: String,
    description: String,
    body: String,
) -> Result<String, String> {
    create_for_state(&state, &name, &description, &body)
}

/// Copy a skill folder the user picked into the runtime's skill root.
pub(crate) fn import_for_state(state: &CatalogState, path: &str) -> Result<String, String> {
    let source = PathBuf::from(path);
    if !source.is_dir() {
        return Err("skill: pick a folder that contains SKILL.md".to_string());
    }
    if !source.join("SKILL.md").is_file() {
        return Err("skill: that folder has no SKILL.md".to_string());
    }
    let root = skills_root();
    std::fs::create_dir_all(&root).map_err(|error| format!("skill: {error}"))?;
    let base = source
        .file_name()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| "skill".to_string());
    let target = unique_dir(&root, &slug(&base));
    copy_tree(&source, &target, 0)?;
    rescan(state)?;
    Ok(crate::workspace::display_path(&target))
}

#[tauri::command]
pub async fn skill_import(state: State<'_, CatalogState>, path: String) -> Result<String, String> {
    import_for_state(&state, &path)
}

/// Remove one installed skill, but only from inside the runtime's own root.
pub(crate) fn remove_for_state(state: &CatalogState, path: &str) -> Result<(), String> {
    let root = std::fs::canonicalize(skills_root()).map_err(|error| format!("skill: {error}"))?;
    let target = std::fs::canonicalize(path).map_err(|error| format!("skill: {error}"))?;
    if !target.starts_with(&root) || target == root {
        return Err("skill: that path is outside the skill root".to_string());
    }
    std::fs::remove_dir_all(&target).map_err(|error| format!("skill: {error}"))?;
    rescan(state)?;
    Ok(())
}

#[tauri::command]
pub async fn skill_remove(state: State<'_, CatalogState>, path: String) -> Result<(), String> {
    remove_for_state(&state, &path)
}

/// Recursive copy without following links; depth-capped so a self-referencing
/// tree cannot spin.
fn copy_tree(source: &Path, target: &Path, depth: usize) -> Result<(), String> {
    if depth > 12 {
        return Err("skill: the folder is nested too deeply".to_string());
    }
    std::fs::create_dir_all(target).map_err(|error| format!("skill: {error}"))?;
    let entries = std::fs::read_dir(source).map_err(|error| format!("skill: {error}"))?;
    for entry in entries.flatten() {
        let from = entry.path();
        let metadata =
            std::fs::symlink_metadata(&from).map_err(|error| format!("skill: {error}"))?;
        if metadata.file_type().is_symlink() || is_reparse_point(&metadata) {
            continue;
        }
        let name = match from.file_name() {
            Some(name) => name.to_os_string(),
            None => continue,
        };
        let to = target.join(name);
        if metadata.is_dir() {
            copy_tree(&from, &to, depth + 1)?;
        } else if metadata.is_file() {
            std::fs::copy(&from, &to).map_err(|error| format!("skill: {error}"))?;
        }
    }
    Ok(())
}

#[cfg(windows)]
fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_metadata: &std::fs::Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::{list_skill_files, relative_skill_path, resolve_skill_file, slug};

    #[test]
    fn a_skill_file_cannot_escape_its_folder() {
        let root = std::env::temp_dir().join(format!("anvil-skill-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("refs")).expect("mkdir");
        std::fs::write(root.join("SKILL.md"), "---\nname: x\n---\n").expect("write");
        std::fs::write(root.join("refs").join("guide.md"), "hello").expect("write");
        let canonical = std::fs::canonicalize(&root).expect("canon");
        let guide = resolve_skill_file(&canonical, "refs/guide.md").expect("inside");
        assert_eq!(relative_skill_path(&canonical, &guide), "refs/guide.md");
        assert!(resolve_skill_file(&canonical, "../outside.txt").is_err());
        let files = list_skill_files(&canonical);
        assert_eq!(files[0].path, "SKILL.md");
        assert!(files.iter().any(|file| file.path == "refs/guide.md"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn slugs_keep_it_readable_and_safe() {
        assert_eq!(slug("每周竞品巡检"), "每周竞品巡检");
        assert_eq!(slug("Weekly Pricing Watch"), "weekly-pricing-watch");
        assert_eq!(slug("  report / writer  "), "report-writer");
        assert_eq!(slug("a__b"), "a-b");
        assert_eq!(slug(""), "skill");
    }
}
