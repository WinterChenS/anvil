//! Incremental WAV writing.
//!
//! The recorder cannot wait for `finalize` to write a header: if the process
//! dies mid-meeting, the file has to be readable as it stands. So the header is
//! written up front and rewritten every few seconds, and the duration is derived
//! from the bytes actually on disk.
//!
//! Format is fixed: 16-bit PCM, the recorder's rate, one channel per track
//! (left = microphone, right = system). Keeping the tracks apart is what makes
//! "both sources are in the file" checkable instead of a guess.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::{Error, Result};

/// Fixed PCM header: RIFF/WAVE + `fmt ` + `data`.
pub const HEADER_BYTES: u64 = 44;

/// Largest `data` chunk a canonical RIFF/WAVE file can describe.
///
/// The size fields are 32-bit; past this a WAV cannot represent the audio, and
/// silently saturating (which the header writer used to do) produces a file
/// whose declared length is a lie. Two hours of 16 kHz stereo is 230 MB, so this
/// only matters for pathological sessions — but it must stop, not corrupt.
pub const MAX_DATA_BYTES: u64 = u32::MAX as u64 - 36;

/// How often the header is refreshed while recording.
///
/// Five seconds is the task's floor for a recoverable boundary: at most that
/// much audio can be missing a correct header after a power cut, and the bytes
/// themselves are already on disk.
pub const SEAL_INTERVAL: Duration = Duration::from_secs(5);

/// A WAV file being appended to.
pub struct WavSink {
    file: File,
    path: PathBuf,
    channels: u16,
    rate: u32,
    data_bytes: u64,
    last_seal: Instant,
}

impl WavSink {
    /// Create the file and write a zero-length header.
    pub fn create(path: &Path, channels: u16, rate: u32) -> Result<Self> {
        if channels == 0 || rate == 0 {
            return Err(Error::Storage(
                "a WAV needs at least one channel and a sample rate".to_string(),
            ));
        }
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .read(true)
            .open(path)?;
        file.write_all(&header(channels, rate, 0))?;
        file.sync_all()?;
        Ok(Self {
            file,
            path: path.to_path_buf(),
            channels,
            rate,
            data_bytes: 0,
            last_seal: Instant::now(),
        })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Append interleaved 16-bit samples.
    pub fn write(&mut self, samples: &[i16]) -> Result<()> {
        if samples.is_empty() {
            return Ok(());
        }
        let bytes = (samples.len() as u64) * 2;
        if self.data_bytes + bytes > MAX_DATA_BYTES {
            return Err(Error::conflict(
                super::model::codes::STORAGE_UNAVAILABLE,
                "the recording reached the largest length a WAV file can describe",
            ));
        }
        let mut bytes = Vec::with_capacity(samples.len() * 2);
        for sample in samples {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        // The handle stays at the end between writes, so this is a plain append
        // rather than a seek per block.
        self.file
            .seek(SeekFrom::Start(HEADER_BYTES + self.data_bytes))?;
        self.file.write_all(&bytes)?;
        self.data_bytes += bytes.len() as u64;
        Ok(())
    }

    /// Rewrite the header so the file is valid as it stands.
    pub fn seal(&mut self) -> Result<()> {
        self.file.seek(SeekFrom::Start(0))?;
        self.file
            .write_all(&header(self.channels, self.rate, self.data_bytes))?;
        self.file.flush()?;
        self.file.sync_data()?;
        self.last_seal = Instant::now();
        Ok(())
    }

    /// Seal when the interval has passed; returns whether it did.
    pub fn seal_if_due(&mut self) -> Result<bool> {
        if self.last_seal.elapsed() < SEAL_INTERVAL {
            return Ok(false);
        }
        self.seal()?;
        Ok(true)
    }

    /// Length of the audio written so far.
    #[must_use]
    pub fn duration_ms(&self) -> i64 {
        let frame_bytes = u64::from(self.channels) * 2;
        if frame_bytes == 0 {
            return 0;
        }
        let frames = self.data_bytes / frame_bytes;
        (frames as i64) * 1000 / i64::from(self.rate)
    }

    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.data_bytes
    }

    /// Rewrite a WAV's size fields from the bytes actually on disk.
    ///
    /// A process killed mid-recording leaves the header as it was at the last
    /// seal, which may claim zero bytes while gigabytes are behind it. Recovery
    /// reads the real length instead of trusting the header, and this is what
    /// makes the file playable again.
    pub fn repair(path: &Path) -> Result<u64> {
        let mut file = OpenOptions::new().read(true).write(true).open(path)?;
        let length = file.metadata()?.len();
        if length < HEADER_BYTES {
            return Err(Error::conflict(
                super::model::codes::INVALID_AUDIO,
                "the partial recording is shorter than a WAV header",
            ));
        }
        let mut head = [0_u8; HEADER_BYTES as usize];
        file.read_exact(&mut head)?;
        if &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
            return Err(Error::conflict(
                super::model::codes::INVALID_AUDIO,
                "the partial recording is not a WAV file",
            ));
        }
        let channels = u16::from_le_bytes([head[22], head[23]]).max(1);
        let rate = u32::from_le_bytes([head[24], head[25], head[26], head[27]]);
        if rate == 0 {
            return Err(Error::conflict(
                super::model::codes::INVALID_AUDIO,
                "the partial recording has no sample rate",
            ));
        }
        // Drop a torn final frame rather than declaring half of it.
        let frame_bytes = u64::from(channels) * 2;
        let data_bytes = ((length - HEADER_BYTES) / frame_bytes) * frame_bytes;
        if data_bytes > MAX_DATA_BYTES {
            // Clamping would write a header that describes less audio than the
            // file holds; refusing keeps the bytes and reports the truth.
            return Err(Error::conflict(
                super::model::codes::STORAGE_UNAVAILABLE,
                "the partial recording is longer than a WAV file can describe",
            ));
        }
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&header(channels, rate, data_bytes))?;
        file.flush()?;
        file.sync_all()?;
        Ok(data_bytes)
    }

    /// Seal and close. The caller publishes the file afterwards.
    pub fn finish(mut self) -> Result<PathBuf> {
        self.seal()?;
        Ok(self.path)
    }
}

/// A 44-byte canonical PCM header for `data` bytes.
fn header(channels: u16, rate: u32, data_bytes: u64) -> [u8; HEADER_BYTES as usize] {
    let channels = channels.max(1);
    let block_align = channels * 2;
    let byte_rate = rate * u32::from(block_align);
    let data = u32::try_from(data_bytes).unwrap_or(u32::MAX);
    let riff = 36_u32.saturating_add(data);

    let mut out = [0_u8; HEADER_BYTES as usize];
    out[0..4].copy_from_slice(b"RIFF");
    out[4..8].copy_from_slice(&riff.to_le_bytes());
    out[8..12].copy_from_slice(b"WAVE");
    out[12..16].copy_from_slice(b"fmt ");
    out[16..20].copy_from_slice(&16_u32.to_le_bytes());
    out[20..22].copy_from_slice(&1_u16.to_le_bytes()); // PCM
    out[22..24].copy_from_slice(&channels.to_le_bytes());
    out[24..28].copy_from_slice(&rate.to_le_bytes());
    out[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    out[32..34].copy_from_slice(&block_align.to_le_bytes());
    out[34..36].copy_from_slice(&16_u16.to_le_bytes());
    out[36..40].copy_from_slice(b"data");
    out[40..44].copy_from_slice(&data.to_le_bytes());
    out
}

/// Convert one float sample to PCM, clamping instead of wrapping.
///
/// A wrapped sample is a loud click; a clamped one is inaudible.
#[must_use]
pub fn to_pcm(sample: f32) -> i16 {
    let scaled = (sample.clamp(-1.0, 1.0) * 32_767.0).round();
    scaled as i16
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meetings::layout::probe_wav;
    use crate::meetings::model;

    fn temp_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "anvil-wav-{tag}-{}-{}.wav",
            std::process::id(),
            model::new_id()
        ))
    }

    #[test]
    fn writing_a_second_of_audio_reports_a_second() {
        let path = temp_path("second");
        let mut sink = WavSink::create(&path, 2, 16_000).expect("create");
        // One second of stereo frames: 16 000 frames, 2 samples each.
        let samples: Vec<i16> = vec![0; 32_000];
        sink.write(&samples).expect("write");
        assert_eq!(sink.duration_ms(), 1_000);
        let finished = sink.finish().expect("finish");

        let probe = probe_wav(&finished).expect("probe");
        assert_eq!(probe.duration_ms, 1_000);
        assert_eq!(probe.sample_rate, 16_000);
        assert_eq!(probe.channels, 2);
        std::fs::remove_file(&finished).ok();
    }

    #[test]
    fn a_sealed_file_is_readable_before_the_recording_ends() {
        let path = temp_path("sealed");
        let mut sink = WavSink::create(&path, 2, 16_000).expect("create");
        sink.write(&vec![1_i16; 32_000]).expect("write");
        sink.seal().expect("seal");
        // This is the crash case: no `finish`, only what reached the disk.
        let probe = probe_wav(&path).expect("probe");
        assert_eq!(probe.duration_ms, 1_000);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn the_header_follows_the_bytes_actually_written() {
        let path = temp_path("grow");
        let mut sink = WavSink::create(&path, 1, 16_000).expect("create");
        for _ in 0..3 {
            sink.write(&vec![0_i16; 16_000]).expect("write");
            sink.seal().expect("seal");
            let probe = probe_wav(&path).expect("probe");
            assert_eq!(probe.duration_ms, sink.duration_ms());
        }
        assert_eq!(sink.duration_ms(), 3_000);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn samples_are_clamped_not_wrapped() {
        assert_eq!(to_pcm(2.0), 32_767);
        assert_eq!(to_pcm(-2.0), -32_767);
        assert_eq!(to_pcm(0.0), 0);
    }

    #[test]
    fn a_track_that_was_silent_is_still_in_the_timeline() {
        let path = temp_path("silence");
        let mut sink = WavSink::create(&path, 2, 16_000).expect("create");
        // Left has a tone, right is silent: the frame count must not shrink.
        let mut samples = Vec::new();
        for i in 0..16_000 {
            samples.push(if i % 2 == 0 { 1_000 } else { 0 });
            samples.push(0);
        }
        sink.write(&samples).expect("write");
        assert_eq!(sink.duration_ms(), 1_000);
        std::fs::remove_file(sink.path()).ok();
    }
}
