//! The meeting directory: one folder per meeting, and nothing outside it.
//!
//! Every path the host writes is built here from a minted id. No title, no file
//! name from a picker, and no IPC argument ever reaches a path unmodified: the
//! id is validated, and the root is checked against the D:-only contract once at
//! start-up.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use super::model;
use super::{Error, Result};

/// The published audio file inside a meeting folder.
pub const AUDIO_FILE: &str = "audio.wav";
/// The in-flight file. A crash can leave this behind; it is never listed as a
/// playable meeting on its own.
pub const PARTIAL_AUDIO_FILE: &str = "audio.wav.partial";

/// Root of the meeting store plus the paths derived from it.
#[derive(Debug, Clone)]
pub struct MeetingLayout {
    root: PathBuf,
}

/// Name of the marker the live pass writes while it is decoding.
const CRASH_MARK: &str = "live-decode.running";

impl MeetingLayout {
    /// Bind to `<data>/meetings`. The directory is created and volume-checked by
    /// [`MeetingLayout::ensure`].
    #[must_use]
    pub fn new(data_root: &Path) -> Self {
        Self {
            root: data_root.join("meetings"),
        }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn database(&self) -> PathBuf {
        self.root.join("meetings.sqlite3")
    }

    #[must_use]
    pub fn items(&self) -> PathBuf {
        self.root.join("items")
    }

    /// Create the root and prove it is writable.
    ///
    /// Called once when the service starts. Deliberately not a drive check: the
    /// host keeps its data in the user's profile (`~/.anvil`) on an installed
    /// machine, and the D:-only rule belongs to the development and acceptance
    /// scripts that pin `ANVIL_DATA_DIR`. Requiring a specific drive here made
    /// every installed app report "storage unavailable" on the meetings page.
    ///
    /// What still matters is that the directory is real and writable, and that
    /// the meeting folders stay inside it — that is `assert_inside`'s job.
    pub fn ensure(&self) -> Result<()> {
        anvil_paths::validate_writable_path(&self.root, true)?;
        anvil_paths::validate_writable_path(&self.items(), true)?;
        Ok(())
    }

    /// The folder for one meeting. Validates the id first, so a forged id can
    /// never become a path.
    /// Where the live pass leaves a mark while it is inside a decode.
    ///
    /// Next to the meetings, not inside one: the flag is about this machine's
    /// ability to run the model, and it must be readable before a meeting exists.
    #[must_use]
    pub fn live_mark(&self) -> PathBuf {
        self.root().join(CRASH_MARK)
    }

    pub fn item_dir(&self, id: &str) -> Result<PathBuf> {
        if !model::valid_id(id) {
            return Err(Error::InvalidId(id.to_string()));
        }
        Ok(self.items().join(id))
    }

    /// The folder for one meeting, created if needed.
    ///
    /// The folder is re-checked after creation: `ensure` proves the root once at
    /// start-up, but a directory junction dropped in `items/` later would send
    /// every write somewhere else. Canonical containment catches that per item,
    /// on any drive, without re-resolving the volume on every write.
    pub fn ensure_item(&self, id: &str) -> Result<PathBuf> {
        let dir = self.item_dir(id)?;
        std::fs::create_dir_all(&dir)?;
        self.assert_inside(&dir)?;
        Ok(dir)
    }

    /// Whether `path`, once resolved, is still under the meeting root.
    fn assert_inside(&self, path: &Path) -> Result<()> {
        let root = std::fs::canonicalize(self.root()).map_err(|error| {
            Error::Storage(format!("the meeting root cannot be resolved: {error}"))
        })?;
        let resolved = std::fs::canonicalize(path)
            .map_err(|error| Error::Storage(format!("the meeting folder cannot be resolved: {error}")))?;
        if !resolved.starts_with(&root) {
            return Err(Error::Storage(format!(
                "{} is outside the meeting root {}",
                resolved.display(),
                root.display()
            )));
        }
        Ok(())
    }

    /// Where the finished audio lives.
    pub fn audio(&self, id: &str) -> Result<PathBuf> {
        Ok(self.item_dir(id)?.join(AUDIO_FILE))
    }

    /// Where audio is written while it is still being captured or copied.
    pub fn partial_audio(&self, id: &str) -> Result<PathBuf> {
        Ok(self.item_dir(id)?.join(PARTIAL_AUDIO_FILE))
    }

    /// Folder holding the Markdown snapshots handed to chats.
    pub fn transcripts(&self, id: &str) -> Result<PathBuf> {
        Ok(self.item_dir(id)?.join("transcripts"))
    }

    /// Markdown snapshot for one transcript version.
    pub fn snapshot(&self, id: &str, version: i64) -> Result<PathBuf> {
        Ok(self.transcripts(id)?.join(format!("v{version}.md")))
    }

    /// Publish the partial file as the meeting's audio.
    ///
    /// A rename on the same volume is atomic: a reader either sees the old state
    /// (no audio) or the finished file, never a half-written one. The data is
    /// flushed first, because a rename does not wait for the bytes to reach the
    /// disk and a power cut right after it would leave an empty file behind a
    /// row that says `ready`.
    pub fn publish_audio(&self, id: &str) -> Result<PathBuf> {
        let partial = self.partial_audio(id)?;
        let audio = self.audio(id)?;
        if audio.exists() {
            return Err(Error::conflict(
                model::codes::BUSY,
                "this meeting already has audio",
            ));
        }
        // A rename does not wait for the bytes: without this the row can say
        // `ready` while the tail of the file is still in the page cache.
        // Windows needs write access to flush a file's buffers.
        let handle = std::fs::OpenOptions::new().write(true).open(&partial)?;
        handle.sync_all()?;
        drop(handle);
        std::fs::rename(&partial, &audio)?;
        Ok(audio)
    }

    /// Delete everything this host wrote for one meeting.
    ///
    /// The row is removed by the caller only after this returns, so a failed
    /// delete leaves a retryable entry instead of a row pointing at files that
    /// are still there.
    pub fn remove_item(&self, id: &str) -> Result<()> {
        let dir = self.item_dir(id)?;
        // A junction here would make `remove_dir_all` delete someone else's
        // directory; refuse rather than trust the path.
        if dir.exists() {
            self.assert_inside(&dir)?;
        }
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(Error::Io(error)),
        }
    }

    /// Move an unreadable audio file aside instead of deleting it, so a support
    /// session can still look at what was captured.
    pub fn quarantine_audio(&self, id: &str, at: &str) -> Result<PathBuf> {
        let audio = self.audio(id)?;
        let stamp: String = at
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(14)
            .collect();
        let target = self.item_dir(id)?.join(format!("audio.bad-{stamp}.wav"));
        std::fs::rename(&audio, &target)?;
        Ok(target)
    }
}

/// What a WAV header says about a file, without decoding it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WavProbe {
    /// Length of the audio in milliseconds, from the data chunk and byte rate.
    pub duration_ms: i64,
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
}

impl WavProbe {
    /// Whether the file is a WAV this host can play and transcribe.
    ///
    /// PCM only: the recorder writes PCM, the importer decodes to PCM, and a
    /// compressed WAV would need a decoder the player does not have.
    #[must_use]
    pub fn is_pcm(&self) -> bool {
        self.sample_rate > 0 && self.channels > 0 && self.bits_per_sample > 0
    }
}

/// Read a WAV header.
///
/// Never trusts the declared chunk sizes beyond locating them: a capture cut off
/// by a crash has a `data` size larger than the bytes on disk, so the duration
/// uses the smaller of the two.
pub fn probe_wav(path: &Path) -> Result<WavProbe> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    if length < model::MIN_AUDIO_BYTES {
        return Err(Error::conflict(
            model::codes::INVALID_AUDIO,
            "the file is too short to be audio",
        ));
    }
    let mut header = [0_u8; 12];
    file.read_exact(&mut header)?;
    if &header[0..4] != b"RIFF" || &header[8..12] != b"WAVE" {
        return Err(Error::conflict(
            model::codes::UNSUPPORTED_AUDIO,
            "not a RIFF/WAVE file",
        ));
    }

    let mut probe = WavProbe::default();
    let mut byte_rate = 0_u32;
    let mut cursor = 12_u64;
    // The header of a PCM file is a few hundred bytes; a cap stops a malformed
    // file from making this loop scan gigabytes looking for chunks.
    for _ in 0..64 {
        if cursor + 8 > length {
            break;
        }
        file.seek(SeekFrom::Start(cursor))?;
        let mut chunk = [0_u8; 8];
        file.read_exact(&mut chunk)?;
        let id = &chunk[0..4];
        let declared = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]) as u64;

        if id == b"fmt " {
            let mut fmt = [0_u8; 16];
            file.read_exact(&mut fmt)?;
            let format = u16::from_le_bytes([fmt[0], fmt[1]]);
            if format != 1 && format != 0xFFFE {
                return Err(Error::conflict(
                    model::codes::UNSUPPORTED_AUDIO,
                    "the WAV is not PCM",
                ));
            }
            probe.channels = u16::from_le_bytes([fmt[2], fmt[3]]);
            probe.sample_rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
            byte_rate = u32::from_le_bytes([fmt[8], fmt[9], fmt[10], fmt[11]]);
            probe.bits_per_sample = u16::from_le_bytes([fmt[14], fmt[15]]);
        } else if id == b"data" {
            let available = length.saturating_sub(cursor + 8);
            let bytes = declared.min(available);
            if byte_rate > 0 {
                probe.duration_ms = (bytes as i64).saturating_mul(1000) / i64::from(byte_rate);
            }
            return Ok(probe);
        }
        // Chunks are word-aligned: an odd size is followed by a pad byte.
        cursor += 8 + declared + (declared & 1);
    }
    Err(Error::conflict(
        model::codes::INVALID_AUDIO,
        "the WAV has no data chunk",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A 1 second, 16 kHz mono 16-bit PCM file.
    fn wav(samples: u32) -> Vec<u8> {
        let data_len = samples * 2;
        let byte_rate = 16_000_u32 * 2;
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16_u32.to_le_bytes());
        out.extend_from_slice(&1_u16.to_le_bytes());
        out.extend_from_slice(&1_u16.to_le_bytes());
        out.extend_from_slice(&16_000_u32.to_le_bytes());
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&2_u16.to_le_bytes());
        out.extend_from_slice(&16_u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        out.extend(std::iter::repeat_n(0_u8, data_len as usize));
        out
    }

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "anvil-meetings-{tag}-{}-{}",
            std::process::id(),
            model::new_id()
        ));
        std::fs::create_dir_all(&root).expect("temp root");
        root
    }

    #[test]
    fn a_minted_id_becomes_a_folder_under_items() {
        let root = temp_root("layout");
        let layout = MeetingLayout::new(&root);
        let id = model::new_id();
        let dir = layout.ensure_item(&id).expect("item dir");
        assert!(dir.starts_with(root.join("meetings").join("items")));
        assert_eq!(dir.file_name().and_then(|n| n.to_str()), Some(id.as_str()));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_forged_id_never_becomes_a_path() {
        let root = temp_root("forged");
        let layout = MeetingLayout::new(&root);
        assert!(matches!(
            layout.item_dir("../escape"),
            Err(Error::InvalidId(_))
        ));
        assert!(matches!(layout.audio(""), Err(Error::InvalidId(_))));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn publishing_is_a_rename_not_a_copy() {
        let root = temp_root("publish");
        let layout = MeetingLayout::new(&root);
        let id = model::new_id();
        std::fs::create_dir_all(layout.item_dir(&id).expect("dir")).expect("mkdir");
        let mut file = File::create(layout.partial_audio(&id).expect("partial")).expect("create");
        file.write_all(&wav(16_000)).expect("write");
        drop(file);

        let audio = layout.publish_audio(&id).expect("publish");
        assert!(audio.exists());
        assert!(!layout.partial_audio(&id).expect("partial").exists());
        // Publishing twice would silently replace a file the user may already
        // have transcribed; it is refused instead.
        assert!(matches!(
            layout.publish_audio(&id),
            Err(Error::Conflict { .. })
        ));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_wav_reports_its_real_length() {
        let root = temp_root("probe");
        let layout = MeetingLayout::new(&root);
        let id = model::new_id();
        std::fs::create_dir_all(layout.item_dir(&id).expect("dir")).expect("mkdir");
        std::fs::write(layout.audio(&id).expect("audio"), wav(8_000)).expect("write");

        let probe = probe_wav(&layout.audio(&id).expect("audio")).expect("probe");
        assert_eq!(probe.duration_ms, 500);
        assert_eq!(probe.sample_rate, 16_000);
        assert!(probe.is_pcm());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_truncated_file_is_measured_by_the_bytes_it_has() {
        let root = temp_root("truncated");
        let layout = MeetingLayout::new(&root);
        let id = model::new_id();
        std::fs::create_dir_all(layout.item_dir(&id).expect("dir")).expect("mkdir");
        // Header claims one second, only half the samples are on disk: a crash
        // during capture looks exactly like this.
        let mut bytes = wav(16_000);
        bytes.truncate(44 + 8_000);
        std::fs::write(layout.audio(&id).expect("audio"), &bytes).expect("write");

        let probe = probe_wav(&layout.audio(&id).expect("audio")).expect("probe");
        assert_eq!(probe.duration_ms, 250);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_file_that_is_not_audio_is_refused() {
        let root = temp_root("bad");
        let layout = MeetingLayout::new(&root);
        let id = model::new_id();
        std::fs::create_dir_all(layout.item_dir(&id).expect("dir")).expect("mkdir");
        let path = layout.audio(&id).expect("audio");
        std::fs::write(&path, b"ID3 this is not a wav file at all").expect("write");
        let refused = probe_wav(&path);
        assert!(
            matches!(refused, Err(Error::Conflict { ref code, .. }) if code == model::codes::UNSUPPORTED_AUDIO
                || code == model::codes::INVALID_AUDIO)
        );
        std::fs::remove_dir_all(&root).ok();
    }
}
