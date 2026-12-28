//! Small bounded filesystem primitives shared by the workspace store, the
//! event log and the file-backed audit log.
//!
//! Writes go to a sibling temporary file and are renamed into place, so a
//! reader never observes a half-written JSON document. Reads are bounded both
//! by an explicit byte budget and by reading one byte past the budget.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{Error, Result};

static TEMP_SERIAL: AtomicU64 = AtomicU64::new(1);

fn open_error(path: &Path, error: &std::io::Error) -> Error {
    if error.kind() == std::io::ErrorKind::NotFound {
        Error::NotFound(path.display().to_string())
    } else {
        Error::Io(format!("open {}: {error}", path.display()))
    }
}

/// Write `bytes` atomically: create parent directories, write a sibling temp
/// file, fsync it and rename it over `path`.
pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::Invalid("target path has no parent".to_owned()))?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| Error::Invalid("target path has no file name".to_owned()))?;
    fs::create_dir_all(parent)
        .map_err(|error| Error::Io(format!("create {}: {error}", parent.display())))?;
    let serial = TEMP_SERIAL.fetch_add(1, Ordering::Relaxed);
    let temp_path = parent.join(format!(".{file_name}.tmp-{}-{serial}", std::process::id()));
    let write_result = (|| -> std::io::Result<()> {
        let mut file = File::create(&temp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(Error::Io(format!("write {}: {error}", path.display())));
    }
    if let Err(error) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(Error::Io(format!("rename {}: {error}", path.display())));
    }
    Ok(())
}

/// Append bytes to `path`, creating the file (and parent directory) when it
/// does not exist yet. Used for append-only JSONL logs.
pub(crate) fn append_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| Error::Io(format!("create {}: {error}", parent.display())))?;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|error| Error::Io(format!("append {}: {error}", path.display())))?;
    file.write_all(bytes)
        .map_err(|error| Error::Io(format!("append {}: {error}", path.display())))?;
    file.flush()
        .map_err(|error| Error::Io(format!("flush {}: {error}", path.display())))
}

/// Read at most `max_bytes` from `path`, failing with [`Error::Bounded`] when
/// the file is larger. Missing files map to [`Error::NotFound`].
pub(crate) fn read_bounded(path: &Path, max_bytes: usize) -> Result<Vec<u8>> {
    let file = File::open(path).map_err(|error| open_error(path, &error))?;
    let mut limited = file.take(
        u64::try_from(max_bytes)
            .unwrap_or(u64::MAX)
            .saturating_add(1),
    );
    let mut bytes = Vec::new();
    limited
        .read_to_end(&mut bytes)
        .map_err(|error| Error::Io(format!("read {}: {error}", path.display())))?;
    if bytes.len() > max_bytes {
        return Err(Error::Bounded(format!(
            "{} exceeds the {max_bytes}-byte limit",
            path.display()
        )));
    }
    Ok(bytes)
}

/// Read the last `max_bytes` of `path`, discarding any leading partial line so
/// the first returned line is complete whenever the file contains a newline.
pub(crate) fn read_tail(path: &Path, max_bytes: usize) -> Result<Vec<u8>> {
    let mut file = File::open(path).map_err(|error| open_error(path, &error))?;
    let length = file
        .metadata()
        .map_err(|error| Error::Io(format!("stat {}: {error}", path.display())))?
        .len();
    let mut bytes = Vec::new();
    let budget = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    if length <= budget {
        file.read_to_end(&mut bytes)
            .map_err(|error| Error::Io(format!("read {}: {error}", path.display())))?;
        return Ok(bytes);
    }
    file.seek(SeekFrom::Start(length - budget))
        .map_err(|error| Error::Io(format!("seek {}: {error}", path.display())))?;
    file.read_to_end(&mut bytes)
        .map_err(|error| Error::Io(format!("read {}: {error}", path.display())))?;
    match bytes.iter().position(|byte| *byte == b'\n') {
        Some(position) => {
            bytes.drain(..=position);
            Ok(bytes)
        }
        None => Ok(Vec::new()),
    }
}
