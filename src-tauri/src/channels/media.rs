//! Safe media file naming, persistence and workspace-bounded reads.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Maximum size of a single media attachment.
pub const MAX_MEDIA_BYTES: usize = 20 * 1024 * 1024;
/// Maximum number of media attachments in one message or outbound batch.
pub const MAX_MEDIA_COUNT: usize = 4;

const MAX_NAME_CHARS: usize = 80;
const IMAGE_EXTENSIONS: [&str; 9] = [
    "png", "jpg", "jpeg", "gif", "bmp", "webp", "heic", "tif", "tiff",
];
const WINDOWS_RESERVED_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

fn extension_of(name: &str) -> String {
    let base = name
        .rsplit(|c| c == '/' || c == '\\')
        .next()
        .unwrap_or(name)
        .trim();
    match base.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => ext.to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// Whether a file name has an image extension recognized by the channel.
pub fn is_image_name(name: &str) -> bool {
    let extension = extension_of(name);
    IMAGE_EXTENSIONS.contains(&extension.as_str())
}

fn is_windows_reserved(stem: &str) -> bool {
    let upper = stem.trim().trim_end_matches(' ').to_ascii_uppercase();
    WINDOWS_RESERVED_NAMES.contains(&upper.as_str())
}

fn truncate_name(name: &str, max_chars: usize) -> String {
    if name.chars().count() <= max_chars {
        return name.to_string();
    }
    if let Some(dot) = name.rfind('.') {
        let stem = &name[..dot];
        let ext = &name[dot..];
        let ext_len = ext.chars().count();
        if !stem.is_empty() && ext_len > 1 && ext_len < max_chars {
            let available = max_chars - ext_len;
            let stem_truncated: String = stem.chars().take(available).collect();
            let stem_trimmed = stem_truncated.trim_end_matches(|c| c == ' ' || c == '.');
            if !stem_trimmed.is_empty() {
                return format!("{stem_trimmed}{ext}");
            }
        }
    }
    name.chars()
        .take(max_chars)
        .collect::<String>()
        .trim_end_matches([' ', '.'])
        .to_string()
}

/// Sanitize an untrusted upload name for use inside the uploads directory.
pub fn safe_upload_name(name: &str) -> String {
    let raw = name.trim();
    let last = raw
        .rsplit(|c| c == '/' || c == '\\')
        .next()
        .unwrap_or("")
        .trim();
    let mut cleaned: String = last
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*')
            {
                '_'
            } else {
                ch
            }
        })
        .collect();
    cleaned = cleaned.trim_end_matches([' ', '.']).to_string();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return "file".to_string();
    }

    let (stem, rest) = match cleaned.split_once('.') {
        Some((stem, rest)) => (stem, Some(rest)),
        None => (cleaned.as_str(), None),
    };
    if is_windows_reserved(stem) {
        cleaned = match rest {
            Some(rest) => format!("{stem}-.{rest}"),
            None => format!("{stem}-"),
        };
    }
    truncate_name(&cleaned, MAX_NAME_CHARS)
}

fn add_suffix(name: &str, suffix: u32) -> String {
    let tag = format!("-{suffix}");
    if let Some(dot) = name.rfind('.') {
        let stem = &name[..dot];
        let ext = &name[dot..];
        if !stem.is_empty() && ext.chars().count() > 1 {
            let available = MAX_NAME_CHARS
                .saturating_sub(ext.chars().count() + tag.chars().count())
                .max(1);
            let stem_truncated: String = stem.chars().take(available).collect();
            let stem_trimmed = stem_truncated.trim_end_matches([' ', '.']);
            let base = if stem_trimmed.is_empty() {
                "file"
            } else {
                stem_trimmed
            };
            return format!("{base}{tag}{ext}");
        }
    }
    let available = MAX_NAME_CHARS.saturating_sub(tag.chars().count()).max(1);
    let stem_truncated: String = name.chars().take(available).collect();
    let stem_trimmed = stem_truncated.trim_end_matches([' ', '.']);
    let base = if stem_trimmed.is_empty() {
        "file"
    } else {
        stem_trimmed
    };
    format!("{base}{tag}")
}

/// Write bytes into `dir` under a sanitized, collision-free file name.
pub fn save_unique_upload(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|error| format!("创建上传目录失败：{error}"))?;
    let safe = safe_upload_name(name);
    for attempt in 0..10_000u32 {
        let candidate_name = if attempt == 0 {
            safe.clone()
        } else {
            add_suffix(&safe, attempt)
        };
        let path = dir.join(candidate_name);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                if let Err(error) = file.write_all(bytes).and_then(|_| file.flush()) {
                    drop(file);
                    let _ = fs::remove_file(&path);
                    return Err(format!("写入上传文件失败：{error}"));
                }
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("创建上传文件失败：{error}")),
        }
    }
    Err("无法生成唯一的上传文件名".to_string())
}

/// Read regular files that canonicalize inside `workspace`, enforcing count and size limits.
pub fn read_media_files(
    paths: &[String],
    workspace: &Path,
) -> Result<Vec<(PathBuf, String, Vec<u8>)>, String> {
    if paths.len() > MAX_MEDIA_COUNT {
        return Err(format!("媒体文件数量超过上限（最多 {MAX_MEDIA_COUNT} 个）"));
    }
    let workspace =
        fs::canonicalize(workspace).map_err(|error| format!("渠道工作区不可用：{error}"))?;
    let mut files = Vec::with_capacity(paths.len());
    for raw in paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("媒体文件路径为空".to_string());
        }
        let path = fs::canonicalize(trimmed)
            .map_err(|error| format!("媒体文件不存在或无法访问：{trimmed}（{error}）"))?;
        if !path.starts_with(&workspace) {
            return Err(format!("媒体文件不在渠道工作区内：{trimmed}"));
        }
        let meta = fs::metadata(&path)
            .map_err(|error| format!("读取媒体文件信息失败：{trimmed}（{error}）"))?;
        if !meta.is_file() {
            return Err(format!("媒体路径不是常规文件：{trimmed}"));
        }
        if meta.len() > MAX_MEDIA_BYTES as u64 {
            return Err(format!(
                "媒体文件超过上限 {}MB：{trimmed}",
                MAX_MEDIA_BYTES / 1024 / 1024
            ));
        }
        let bytes =
            fs::read(&path).map_err(|error| format!("读取媒体文件失败：{trimmed}（{error}）"))?;
        if bytes.len() > MAX_MEDIA_BYTES {
            return Err(format!(
                "媒体文件超过上限 {}MB：{trimmed}",
                MAX_MEDIA_BYTES / 1024 / 1024
            ));
        }
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("file")
            .to_string();
        files.push((path, file_name, bytes));
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("anvil-media-{prefix}-{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn image_extensions_are_recognized_case_insensitively() {
        for name in [
            "a.png",
            "a.JPG",
            "a.jpeg",
            "a.gif",
            "a.bmp",
            "a.webp",
            "a.heic",
            "a.tif",
            "a.tiff",
            "dir/picture.PNG",
        ] {
            assert!(is_image_name(name), "{name}");
        }
        for name in ["a.pdf", "a.txt", "a.svg", "noext", "png", "a.png.bak"] {
            assert!(!is_image_name(name), "{name}");
        }
    }

    #[test]
    fn safe_upload_name_blocks_traversal_and_windows_devices() {
        assert_eq!(safe_upload_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_upload_name(r"C:\tmp\a.txt"), "a.txt");
        assert_eq!(safe_upload_name(".."), "file");
        assert_eq!(safe_upload_name("."), "file");
        assert_eq!(safe_upload_name("   "), "file");
        assert_eq!(safe_upload_name(""), "file");
        assert!(safe_upload_name("CON.txt").starts_with("CON-"));
        assert!(safe_upload_name("con")
            .to_ascii_uppercase()
            .starts_with("CON-"));
        assert!(safe_upload_name("LPT1.log").starts_with("LPT1-"));
        assert!(safe_upload_name(" 讲话!.txt ").ends_with(".txt"));
        assert_eq!(safe_upload_name("a\u{0000}b.txt"), "a_b.txt");
        assert_eq!(safe_upload_name("foo:bar?.txt"), "foo_bar_.txt");
    }

    #[test]
    fn safe_upload_name_truncates_to_80_chars_and_keeps_extension() {
        let long = format!("{}.txt", "a".repeat(200));
        let safe = safe_upload_name(&long);
        assert_eq!(safe.chars().count(), 80);
        assert!(safe.ends_with(".txt"));
        assert!(safe.starts_with("aaa"));
    }

    #[test]
    fn save_unique_upload_adds_suffix_and_never_escapes() {
        let dir = temp_dir("unique");
        let first = save_unique_upload(&dir, "../../a.txt", b"one").unwrap();
        let second = save_unique_upload(&dir, "a.txt", b"two").unwrap();
        let third = save_unique_upload(&dir, "a.txt", b"three").unwrap();
        assert_eq!(first.parent(), Some(dir.as_path()));
        assert_eq!(first.file_name().unwrap(), "a.txt");
        assert_eq!(second.file_name().unwrap(), "a-1.txt");
        assert_eq!(third.file_name().unwrap(), "a-2.txt");
        assert_eq!(fs::read(&first).unwrap(), b"one");
        assert_eq!(fs::read(&second).unwrap(), b"two");
        assert_eq!(fs::read(&third).unwrap(), b"three");
        assert!(!dir.parent().unwrap().join("a.txt").exists() || first.starts_with(&dir));

        let nested = dir.join("uploads");
        let saved = save_unique_upload(&nested, "pic.png", b"img").unwrap();
        assert_eq!(saved, nested.join("pic.png"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_media_files_rejects_outside_workspace_and_oversize() {
        let root = temp_dir("workspace");
        let workspace = root.join("ws");
        let outside = root.join("outside.txt");
        fs::create_dir_all(&workspace).unwrap();
        let inside = workspace.join("ok.txt");
        fs::write(&inside, b"hello").unwrap();
        fs::write(&outside, b"secret").unwrap();

        let paths = vec![inside.to_string_lossy().to_string()];
        let files = read_media_files(&paths, &workspace).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0, fs::canonicalize(&inside).unwrap());
        assert_eq!(files[0].1, "ok.txt");
        assert_eq!(files[0].2, b"hello");

        let err =
            read_media_files(&[outside.to_string_lossy().to_string()], &workspace).unwrap_err();
        assert!(err.contains("工作区"), "{err}");

        let traversal = workspace.join("..").join("outside.txt");
        let err =
            read_media_files(&[traversal.to_string_lossy().to_string()], &workspace).unwrap_err();
        assert!(err.contains("工作区"), "{err}");

        let missing = workspace.join("missing.txt");
        let err =
            read_media_files(&[missing.to_string_lossy().to_string()], &workspace).unwrap_err();
        assert!(!err.is_empty());

        let subdir = workspace.join("subdir");
        fs::create_dir_all(&subdir).unwrap();
        let err =
            read_media_files(&[subdir.to_string_lossy().to_string()], &workspace).unwrap_err();
        assert!(err.contains("常规文件"), "{err}");

        let oversize = workspace.join("big.bin");
        let big = vec![0u8; MAX_MEDIA_BYTES + 1];
        fs::write(&oversize, &big).unwrap();
        let err =
            read_media_files(&[oversize.to_string_lossy().to_string()], &workspace).unwrap_err();
        assert!(err.contains("上限"), "{err}");

        let too_many: Vec<String> = (0..=MAX_MEDIA_COUNT)
            .map(|index| {
                let path = workspace.join(format!("m{index}.txt"));
                fs::write(&path, b"x").unwrap();
                path.to_string_lossy().to_string()
            })
            .collect();
        let err = read_media_files(&too_many, &workspace).unwrap_err();
        assert!(err.contains("数量") || err.contains("上限"), "{err}");

        let _ = fs::remove_dir_all(&root);
    }
}
