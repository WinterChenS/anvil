//! Reading one file so the page can show it.
//!
//! The chat page previews what a turn wrote: pictures, text, markdown, HTML,
//! tables, Word documents. The page cannot read the disk, so the host reads the
//! file and hands over either its text or its bytes.
//!
//! Two rules, both about not lying:
//!
//! * The path must be inside the session's project. An artifact is only ever a
//!   file the turn wrote there; a preview must not become a way to read
//!   something else.
//! * Both budgets are finite. A 200 MB log would freeze the window, so the
//!   text is cut and the reply says so instead of pretending it is complete.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// Text kept verbatim. Longer files are cut at a line boundary.
const TEXT_BUDGET: u64 = 400 * 1024;
/// Bytes handed to the page as base64 (pictures, PDFs, spreadsheets, docx).
const BINARY_BUDGET: u64 = 24 * 1024 * 1024;
/// Largest image a hover preview will encode.
pub const HOVER_BUDGET: u64 = 8 * 1024 * 1024;

/// One file, ready for the preview pane.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilePreview {
    /// Absolute path, symlinks resolved.
    pub path: String,
    /// The file name, for the pane's header.
    pub name: String,
    /// `image`, `markdown`, `html`, `table`, `word`, `pdf`, `text` or `binary`.
    pub kind: String,
    /// Size on disk.
    pub bytes: u64,
    /// UTF-8 content, for every kind whose preview is text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Base64 of the raw bytes, for the kinds the page renders itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    /// The text was cut to fit the budget.
    pub truncated: bool,
    /// The file is too large to hand over at all.
    pub too_large: bool,
}

/// Why a file cannot be previewed at all.
fn extension(path: &Path) -> String {
    path.extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// The MIME type a data URL needs, by extension.
fn image_mime(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

/// Which family the page should use to draw this file.
pub fn kind_of(path: &Path) -> &'static str {
    match extension(path).as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "avif" | "svg" => "image",
        "md" | "markdown" | "mdx" => "markdown",
        "html" | "htm" => "html",
        "csv" | "tsv" | "xlsx" | "xls" | "xlsm" => "table",
        "docx" => "word",
        "pdf" => "pdf",
        _ => "text",
    }
}

/// Read one file for the page.
///
/// `root` is the project the session runs in; anything outside it is refused,
/// because a preview is a convenience, not a permission.
pub fn read(root: &Path, requested: &Path) -> Result<FilePreview> {
    let path = canonical(requested)?;
    let root = canonical(root)?;
    if !path.starts_with(&root) {
        return Err(Error::Rejected(format!(
            "{} is outside the project",
            path.display()
        )));
    }
    read_file(&path)
}

/// Read one file the caller already chose, with no project to confine it to.
///
/// The chat page shows an answer's own words, and a model names files the
/// session never wrote: a note it read, a report left in the reader's home
/// folder. Confining those to the project made the chip open nothing. The path
/// is still not a license: it must resolve, and it must be a file — a folder
/// says so instead of being read as bytes.
pub fn read_any(requested: &Path) -> Result<FilePreview> {
    read_file(&canonical(requested)?)
}

/// The one read path both entry points share: size, kind, budget, bytes.
fn read_file(path: &Path) -> Result<FilePreview> {
    let meta = std::fs::metadata(path)
        .map_err(|error| Error::Rejected(format!("{}: {error}", path.display())))?;
    if meta.is_dir() {
        return Err(Error::Rejected(format!("{} is a folder", path.display())));
    }
    let bytes = meta.len();
    let kind = kind_of(path);
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string());

    // Pictures, PDFs, workbooks and docx are rendered by the page itself, so
    // they travel as bytes. CSV and TSV are text: the page parses them, and
    // they read fine as text in any case.
    let ext = extension(path);
    let wants_bytes = matches!(kind, "image" | "pdf" | "word")
        || (kind == "table" && matches!(ext.as_str(), "xlsx" | "xls" | "xlsm"));
    if wants_bytes {
        if bytes > BINARY_BUDGET {
            return Ok(FilePreview {
                path: path.display().to_string(),
                name,
                kind: kind.to_string(),
                bytes,
                text: None,
                data: None,
                truncated: false,
                too_large: true,
            });
        }
        let raw = std::fs::read(path)
            .map_err(|error| Error::Rejected(format!("{}: {error}", path.display())))?;
        let mime = if kind == "image" {
            image_mime(&ext)
        } else if kind == "pdf" {
            "application/pdf"
        } else if kind == "table" && matches!(ext.as_str(), "xlsx" | "xls" | "xlsm") {
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
        } else if kind == "word" {
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        } else {
            "text/plain; charset=utf-8"
        };
        return Ok(FilePreview {
            path: path.display().to_string(),
            name,
            kind: kind.to_string(),
            bytes,
            text: None,
            data: Some(format!("data:{mime};base64,{}", base64(&raw))),
            truncated: false,
            too_large: false,
        });
    }

    // Everything else is read as text, within the budget.
    let budget = bytes.min(TEXT_BUDGET) as usize;
    let raw = read_prefix(path, budget)?;
    let truncated = bytes > TEXT_BUDGET as u64;
    let text = match String::from_utf8(raw) {
        Ok(text) => text,
        Err(error) => {
            // Not UTF-8: hand back what decodes cleanly rather than a wall of
            // replacement characters. A binary file is still worth saying so.
            let valid = error.utf8_error().valid_up_to();
            if valid == 0 {
                return Ok(FilePreview {
                    path: path.display().to_string(),
                    name,
                    kind: "binary".to_string(),
                    bytes,
                    text: None,
                    data: None,
                    truncated,
                    too_large: false,
                });
            }
            String::from_utf8_lossy(&error.into_bytes()[..valid]).to_string()
        }
    };
    Ok(FilePreview {
        path: path.display().to_string(),
        name,
        kind: kind.to_string(),
        bytes,
        text: Some(text),
        data: None,
        truncated,
        too_large: false,
    })
}

/// A data URL for one image the reader picked, for a hover preview.
///
/// Unlike [`read`], there is no project root to confine to: the file dialog is
/// the permission, and the chip this decorates already names the path. Only
/// images are encoded, and only up to [`HOVER_BUDGET`] — a preview that pushed
/// a 40 MB photo through the IPC bridge would stall the window it decorates.
pub fn image_data_url(path: &Path) -> Result<String> {
    let ext = extension(path);
    if kind_of(path) != "image" {
        return Err(Error::Rejected(format!(
            "{} is not an image",
            path.display()
        )));
    }
    let meta = std::fs::metadata(path)
        .map_err(|error| Error::Rejected(format!("{}: {error}", path.display())))?;
    if !meta.is_file() {
        return Err(Error::Rejected(format!("{} is not a file", path.display())));
    }
    if meta.len() > HOVER_BUDGET {
        return Err(Error::Rejected(format!(
            "{} is larger than {HOVER_BUDGET} bytes; no preview",
            path.display()
        )));
    }
    let raw = std::fs::read(path)
        .map_err(|error| Error::Rejected(format!("{}: {error}", path.display())))?;
    Ok(format!("data:{};base64,{}", image_mime(&ext), base64(&raw)))
}

/// Write a picture the reader pasted into the composer, and return its path.
///
/// A picked file already has a path; a pasted one does not, and the composer
/// refers to attachments by path because the turn reads the file itself. The
/// bytes therefore land on disk once, in a folder of their own under the app's
/// data directory — not in the workspace, because a screenshot is not an
/// artifact of the project and must not appear in a diff.
///
/// The image arrives as a data URL: a webview clipboard hands over pixels, not a
/// file handle. Only the families the preview pane already draws are accepted,
/// and only up to [`HOVER_BUDGET`], for the same reason the hover read has that
/// budget.
pub fn save_pasted_image(dir: &Path, name: &str, data_url: &str) -> Result<PathBuf> {
    let (ext, bytes) = decode_image_data_url(data_url)?;
    std::fs::create_dir_all(dir)
        .map_err(|error| Error::Rejected(format!("{}: {error}", dir.display())))?;
    let stem = paste_stem(name);
    let mut path = dir.join(format!("{stem}.{ext}"));
    let mut n = 1;
    // Two pastes in the same millisecond must not overwrite each other: the
    // first chip would then preview the second picture.
    while path.exists() {
        n += 1;
        path = dir.join(format!("{stem}-{n}.{ext}"));
    }
    std::fs::write(&path, &bytes)
        .map_err(|error| Error::Rejected(format!("{}: {error}", path.display())))?;
    Ok(path)
}

/// The file name a pasted picture gets, kept to characters a path can carry.
fn paste_stem(name: &str) -> String {
    let stem = Path::new(name.trim())
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_default();
    let cleaned: String = stem
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches(['-', '.']).to_string();
    if cleaned.is_empty() {
        "pasted".to_string()
    } else {
        cleaned.chars().take(64).collect()
    }
}

/// Split one image data URL into the extension to write and the bytes.
fn decode_image_data_url(data_url: &str) -> Result<(&'static str, Vec<u8>)> {
    let rest = data_url
        .trim()
        .strip_prefix("data:")
        .ok_or_else(|| Error::Rejected("a pasted picture must arrive as a data URL".into()))?;
    let (header, payload) = rest
        .split_once(',')
        .ok_or_else(|| Error::Rejected("the pasted data URL carries no bytes".into()))?;
    let mime = header
        .strip_suffix(";base64")
        .ok_or_else(|| Error::Rejected("the pasted picture must be base64".into()))?
        .trim()
        .to_ascii_lowercase();
    let ext = match mime.as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        other => {
            return Err(Error::Rejected(format!(
                "{other} is not a picture the composer accepts"
            )));
        }
    };
    // Base64 is 4 bytes of text per 3 bytes of data: refuse the oversized paste
    // before allocating for it.
    if payload.len() as u64 > HOVER_BUDGET.div_ceil(3) * 4 + 8 {
        return Err(Error::Rejected(format!(
            "the pasted picture is larger than {HOVER_BUDGET} bytes"
        )));
    }
    let bytes = base64_bytes(payload)?;
    if bytes.is_empty() {
        return Err(Error::Rejected("the pasted picture is empty".into()));
    }
    if bytes.len() as u64 > HOVER_BUDGET {
        return Err(Error::Rejected(format!(
            "the pasted picture is larger than {HOVER_BUDGET} bytes"
        )));
    }
    Ok((ext, bytes))
}

/// The inverse of [`base64`], for the pictures that arrive from the page.
fn base64_bytes(input: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() / 4 * 3 + 3);
    let mut acc: u32 = 0;
    let mut bits = 0u32;
    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => {
                return Err(Error::Rejected(
                    "the pasted picture is not base64".into(),
                ));
            }
        };
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}

fn canonical(path: &Path) -> Result<PathBuf> {
    std::fs::canonicalize(path)
        .map_err(|error| Error::Rejected(format!("{}: {error}", path.display())))
}

fn read_prefix(path: &Path, bytes: usize) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)
        .map_err(|error| Error::Rejected(format!("{}: {error}", path.display())))?;
    let mut buffer = vec![0u8; bytes];
    let mut read = 0usize;
    while read < bytes {
        match file.read(&mut buffer[read..]) {
            Ok(0) => break,
            Ok(count) => read += count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => {
                return Err(Error::Rejected(format!("{}: {error}", path.display())));
            }
        }
    }
    buffer.truncate(read);
    Ok(buffer)
}

/// Base64 without pulling a dependency in for one function.
pub(crate) fn base64(raw: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(raw.len().div_ceil(3) * 4);
    for chunk in raw.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(triple >> 18) as usize & 0x3f] as char);
        out.push(TABLE[(triple >> 12) as usize & 0x3f] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(triple >> 6) as usize & 0x3f] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[triple as usize & 0x3f] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file outside the project is not a preview, it is a permission.
    #[test]
    fn refuses_a_path_outside_the_project() {
        let root = std::env::temp_dir().join("anvil-preview-root");
        std::fs::create_dir_all(&root).expect("root");
        let outside = std::env::temp_dir().join("anvil-preview-outside.txt");
        std::fs::write(&outside, "secret").expect("write");
        let error = read(&root, &outside).expect_err("must refuse");
        assert!(matches!(error, Error::Rejected(_)), "{error:?}");
        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A path an answer named is read as written: there is no project to be
    /// inside of, which is the whole reason `read_any` exists.
    #[test]
    fn reads_a_file_outside_any_project() {
        let dir = std::env::temp_dir().join("anvil-preview-any");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let file = dir.join("上半年AIGC短卡片盘点.md");
        std::fs::write(&file, "# 盘点\n正文").expect("write");
        let preview = read_any(&file).expect("preview");
        assert_eq!(preview.kind, "markdown");
        assert_eq!(preview.name, "上半年AIGC短卡片盘点.md");
        assert_eq!(preview.text.as_deref(), Some("# 盘点\n正文"));
        assert!(!preview.truncated);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A folder is not a document: saying so beats reading it as bytes.
    #[test]
    fn a_folder_is_not_something_to_read() {
        let dir = std::env::temp_dir().join("anvil-preview-any-folder");
        std::fs::create_dir_all(&dir).expect("dir");
        let error = read_any(&dir).expect_err("must refuse");
        assert!(matches!(error, Error::Rejected(_)), "{error:?}");
        // The message names the folder, so this pins *this* check rather than
        // whatever the open below happens to say on a given platform.
        assert!(error.to_string().contains("is a folder"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A path that no longer exists is a refusal, not an empty preview.
    #[test]
    fn a_missing_file_is_refused() {
        let missing = std::env::temp_dir().join("anvil-preview-any-missing.md");
        let _ = std::fs::remove_file(&missing);
        let error = read_any(&missing).expect_err("must refuse");
        assert!(matches!(error, Error::Rejected(_)), "{error:?}");
    }

    #[test]
    fn reads_text_and_names_the_family() {        let root = std::env::temp_dir().join("anvil-preview-text");
        std::fs::create_dir_all(&root).expect("root");
        let file = root.join("notes.md");
        std::fs::write(&file, "# 标题\n正文").expect("write");
        let preview = read(&root, &file).expect("preview");
        assert_eq!(preview.kind, "markdown");
        assert_eq!(preview.text.as_deref(), Some("# 标题\n正文"));
        assert!(!preview.truncated);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_picture_travels_as_bytes() {
        let root = std::env::temp_dir().join("anvil-preview-image");
        std::fs::create_dir_all(&root).expect("root");
        let file = root.join("shot.png");
        std::fs::write(&file, [0x89u8, b'P', b'N', b'G']).expect("write");
        let preview = read(&root, &file).expect("preview");
        assert_eq!(preview.kind, "image");
        assert!(preview.data.as_deref().unwrap_or("").starts_with("data:image/png;base64,"));
        assert!(preview.text.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_pasted_picture_is_written_once_and_keeps_its_bytes() {
        let dir = std::env::temp_dir().join("anvil-preview-paste");
        let _ = std::fs::remove_dir_all(&dir);
        let first = save_pasted_image(&dir, "Screenshot 2026-01-02 at 10.00.00.png", "data:image/png;base64,iVBORw0KGgo=")
            .expect("first");
        assert_eq!(
            first.file_name().and_then(|name| name.to_str()),
            Some("Screenshot-2026-01-02-at-10.00.00.png")
        );
        assert_eq!(
            std::fs::read(&first).expect("read"),
            [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a],
            "the bytes land as they arrived, with no re-encoding"
        );
        assert_eq!(kind_of(&first), "image");

        // A second paste of the same picture must not overwrite the first: the
        // older chip would then preview the newer picture.
        let second = save_pasted_image(&dir, "Screenshot 2026-01-02 at 10.00.00.png", "data:image/png;base64,iVBORw0KGgo=")
            .expect("second");
        assert_ne!(first, second);
        assert_eq!(kind_of(&second), "image");

        // The name is a suggestion: a path separator must not escape the folder.
        let named = save_pasted_image(&dir, "../escape", "data:image/gif;base64,R0lGODlh").expect("named");
        assert_eq!(named.parent(), Some(dir.as_path()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_paste_that_is_not_a_picture_is_refused() {
        let dir = std::env::temp_dir().join("anvil-preview-paste-bad");
        for data_url in [
            "data:text/plain;base64,aGVsbG8=",
            "data:image/png,notbase64",
            "data:image/png;base64,@@@@",
            "data:image/png;base64,",
            "aGVsbG8=",
        ] {
            assert!(
                save_pasted_image(&dir, "x", data_url).is_err(),
                "{data_url} should be refused"
            );
        }
        assert!(!dir.exists(), "nothing is created for a refused paste");
    }

    #[test]
    fn base64_matches_the_reference_encoding() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
}
