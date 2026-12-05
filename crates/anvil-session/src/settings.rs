//! Retiring the old `shellPath` setting.
//!
//! Kept in the session crate, next to the extension installer, so the migration
//! and its tests run wherever the session contract is tested.
//!
//! Anvil used to pick a shell at startup and write its path into pi's
//! `settings.json`. That path could stop being true — an interpreter moved, an
//! install was removed, or on Windows the Microsoft Store `bash.exe` alias was
//! chosen, which starts WSL and fails before the command runs. The shell is now
//! resolved by the `anvil-shell` extension at the moment a command runs, so the
//! setting has no reader left.
//!
//! Removing it is a one-time migration of an existing profile, not a settings
//! write: the rest of the file is the user's (skills, theme, pins) and must come
//! out byte-identical, including key order and indentation. `serde_json` cannot
//! promise that (without the order-preserving feature it re-orders keys), so the
//! member is cut out of the original text and the result is parsed again as a
//! check before anything touches the disk.

use std::io::Write;
use std::path::Path;

const RETIRED_KEY: &str = "shellPath";

/// `Ok(true)` when a `shellPath` was found and removed; `Ok(false)` when there
/// was nothing to do.
///
/// The file is rewritten through a temporary file in the same directory and a
/// rename, so a crash cannot leave a half-written settings file behind.
pub fn retire_shell_path(path: &Path) -> Result<bool, String> {
    let body = match std::fs::read_to_string(path) {
        Ok(body) => body,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(format!("read {}: {error}", path.display())),
    };
    if body.trim().is_empty() {
        return Ok(false);
    }
    let parsed: serde_json::Value = serde_json::from_str(&body)
        .map_err(|error| format!("{} does not parse: {error}", path.display()))?;
    let Some(object) = parsed.as_object() else {
        return Err(format!("{} is not a JSON object", path.display()));
    };
    if !object.contains_key(RETIRED_KEY) {
        return Ok(false);
    }

    let mut rewritten = body.clone();
    // A duplicate key is invalid input that JSON parsers accept; remove every
    // occurrence rather than leaving the setting half-retired.
    for _ in 0..8 {
        let Some(next) = remove_member(&rewritten, RETIRED_KEY) else {
            break;
        };
        rewritten = next;
        let check: serde_json::Value = serde_json::from_str(&rewritten)
            .map_err(|error| format!("{} would not parse after the edit: {error}", path.display()))?;
        if !check.as_object().is_some_and(|object| object.contains_key(RETIRED_KEY)) {
            break;
        }
    }
    let check: serde_json::Value = serde_json::from_str(&rewritten)
        .map_err(|error| format!("{} would not parse after the edit: {error}", path.display()))?;
    if check.get(RETIRED_KEY).is_some() {
        return Err(format!("could not remove {RETIRED_KEY} from {}", path.display()));
    }

    write_atomic(path, &rewritten)?;
    Ok(true)
}

fn write_atomic(path: &Path, body: &str) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
    std::fs::create_dir_all(parent).map_err(|error| format!("create {}: {error}", parent.display()))?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "settings.json".to_string());
    let temporary = parent.join(format!(".{name}.{}.tmp", std::process::id()));
    let write = || -> Result<(), String> {
        let mut file = std::fs::File::create(&temporary)
            .map_err(|error| format!("create {}: {error}", temporary.display()))?;
        file.write_all(body.as_bytes())
            .map_err(|error| format!("write {}: {error}", temporary.display()))?;
        file.sync_all()
            .map_err(|error| format!("flush {}: {error}", temporary.display()))
    };
    if let Err(error) = write() {
        let _ = std::fs::remove_file(&temporary);
        return Err(error);
    }
    std::fs::rename(&temporary, path).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        format!("replace {}: {error}", path.display())
    })
}

struct Member {
    key: String,
    key_start: usize,
    value_end: usize,
    /// Index of the comma before this member, when it is not the first.
    comma_before: Option<usize>,
    /// Index of the comma after this member, when it is not the last.
    comma_after: Option<usize>,
}

fn skip_ws(bytes: &[u8], mut index: usize) -> usize {
    while bytes
        .get(index)
        .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r'))
    {
        index += 1;
    }
    index
}

fn scan_string(bytes: &[u8], mut index: usize) -> Option<usize> {
    if bytes.get(index) != Some(&b'"') {
        return None;
    }
    index += 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'"' => return Some(index + 1),
            _ => index += 1,
        }
    }
    None
}

fn scan_value(bytes: &[u8], index: usize) -> Option<usize> {
    let mut index = skip_ws(bytes, index);
    match *bytes.get(index)? {
        b'"' => scan_string(bytes, index),
        open @ (b'{' | b'[') => {
            let close = if open == b'{' { b'}' } else { b']' };
            let mut depth = 0usize;
            while index < bytes.len() {
                match bytes[index] {
                    b'"' => {
                        index = scan_string(bytes, index)?;
                        continue;
                    }
                    byte if byte == open => depth += 1,
                    byte if byte == close => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(index + 1);
                        }
                    }
                    _ => {}
                }
                index += 1;
            }
            None
        }
        _ => {
            while let Some(byte) = bytes.get(index) {
                if matches!(*byte, b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r') {
                    break;
                }
                index += 1;
            }
            Some(index)
        }
    }
}

fn top_level_members(body: &str) -> Option<Vec<Member>> {
    let bytes = body.as_bytes();
    let mut index = skip_ws(bytes, 0);
    if bytes.get(index) != Some(&b'{') {
        return None;
    }
    index += 1;
    let mut members = Vec::new();
    let mut comma_before: Option<usize> = None;
    loop {
        index = skip_ws(bytes, index);
        match *bytes.get(index)? {
            b'}' => return Some(members),
            b'"' => {
                let key_start = index;
                let key_end = scan_string(bytes, index)?;
                index = skip_ws(bytes, key_end);
                if bytes.get(index) != Some(&b':') {
                    return None;
                }
                index = scan_value(bytes, index + 1)?;
                let value_end = index;
                index = skip_ws(bytes, index);
                let comma_after = (bytes.get(index) == Some(&b',')).then_some(index);
                if comma_after.is_some() {
                    index += 1;
                }
                let key = body.get(key_start + 1..key_end - 1)?.to_string();
                members.push(Member {
                    key,
                    key_start,
                    value_end,
                    comma_before,
                    comma_after,
                });
                comma_before = comma_after;
            }
            _ => return None,
        }
    }
}

/// Cut one member out of the object text, keeping every other byte in place.
fn remove_member(body: &str, key: &str) -> Option<String> {
    let members = top_level_members(body)?;
    let member = members.iter().find(|member| member.key == key)?;
    let bytes = body.as_bytes();
    let (start, end) = if let Some(comma) = member.comma_after {
        // Key through the comma and the whitespace after it; the whitespace
        // before the key (a previous member's comma and newline) stays.
        (member.key_start, skip_ws(bytes, comma + 1))
    } else if let Some(comma) = member.comma_before {
        // Last member: take the comma before it with it.
        (comma, member.value_end)
    } else {
        // The only member.
        (member.key_start, member.value_end)
    };
    let mut out = String::with_capacity(body.len());
    out.push_str(body.get(..start)?);
    out.push_str(body.get(end..)?);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    // JSON-escaped: this is interpolated into a settings body, where a single
    // backslash is an invalid escape.
    const WSL_ALIAS: &str =
        r"C:\\Users\\someone\\AppData\\Local\\Microsoft\\WindowsApps\\bash.exe";

    fn temp_settings(tag: &str, body: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("anvil-shell-retire-{tag}-{nanos}"));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("settings.json");
        std::fs::write(&path, body).expect("write settings");
        path
    }

    #[test]
    fn a_middle_member_is_cut_out_without_touching_the_rest() {
        let body = format!(
            "{{\n  \"skills\": [\n    \"C:\\\\skills\"\n  ],\n  \"shellPath\": \"{WSL_ALIAS}\",\n  \"theme\": \"dark\"\n}}\n"
        );
        let expected = "{\n  \"skills\": [\n    \"C:\\\\skills\"\n  ],\n  \"theme\": \"dark\"\n}\n";
        let path = temp_settings("middle", &body);
        assert!(retire_shell_path(&path).expect("retire"));
        assert_eq!(std::fs::read_to_string(&path).expect("read"), expected);
        // Order is part of the contract: skills still precedes theme.
        let index_skills = expected.find("skills").expect("skills");
        let index_theme = expected.find("theme").expect("theme");
        assert!(index_skills < index_theme);
    }

    #[test]
    fn the_last_member_takes_its_comma_with_it() {
        let body = format!(
            "{{\n  \"skills\": [],\n  \"shellPath\": \"{WSL_ALIAS}\"\n}}\n"
        );
        let path = temp_settings("last", &body);
        assert!(retire_shell_path(&path).expect("retire"));
        assert_eq!(
            std::fs::read_to_string(&path).expect("read"),
            "{\n  \"skills\": []\n}\n"
        );
    }

    #[test]
    fn the_first_member_leaves_the_object_valid() {
        let body = format!(
            "{{\n  \"shellPath\": \"{WSL_ALIAS}\",\n  \"skills\": []\n}}\n"
        );
        let path = temp_settings("first", &body);
        assert!(retire_shell_path(&path).expect("retire"));
        assert_eq!(
            std::fs::read_to_string(&path).expect("read"),
            "{\n  \"skills\": []\n}\n"
        );
    }

    #[test]
    fn a_profile_without_the_key_is_not_rewritten() {
        let body = "{\n  \"skills\": []\n}\n";
        let path = temp_settings("none", body);
        let before = std::fs::metadata(&path).expect("metadata").modified().expect("modified");
        assert!(!retire_shell_path(&path).expect("no-op"));
        let after = std::fs::metadata(&path).expect("metadata").modified().expect("modified");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), body);
        assert_eq!(before, after, "a no-op must not touch the file");
    }

    #[test]
    fn a_missing_file_is_a_no_op() {
        let path = std::env::temp_dir().join("anvil-shell-retire-missing/settings.json");
        assert!(!retire_shell_path(&path).expect("no-op"));
    }

    #[test]
    fn a_nested_key_with_the_same_name_is_left_alone() {
        let body = "{\n  \"other\": {\n    \"shellPath\": \"kept\"\n  }\n}\n";
        let path = temp_settings("nested", body);
        assert!(!retire_shell_path(&path).expect("no-op"));
        assert_eq!(std::fs::read_to_string(&path).expect("read"), body);
    }

    #[test]
    fn invalid_json_is_reported_and_left_on_disk() {
        let body = "{ not json";
        let path = temp_settings("invalid", body);
        assert!(retire_shell_path(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).expect("read"), body);
    }

    #[test]
    fn no_temporary_file_is_left_behind() {
        let body = format!("{{\n  \"shellPath\": \"{WSL_ALIAS}\"\n}}\n");
        let path = temp_settings("temp", &body);
        assert!(retire_shell_path(&path).expect("retire"));
        let siblings: Vec<String> = std::fs::read_dir(path.parent().expect("parent"))
            .expect("read dir")
            .filter_map(std::result::Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(siblings, vec!["settings.json".to_string()], "{siblings:?}");
    }
}
