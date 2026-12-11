//! Silencing a stretch of a recording.
//!
//! Deleting a line of transcript means two things: the text goes, and the audio
//! it came from does too — otherwise playing the meeting back still says what
//! the reader removed. The file keeps its length and its position on the
//! timeline; only the samples in the range become zero. Nothing is re-encoded,
//! so every transcript timestamp and the playback position stay valid.

use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

use super::capture::RECORD_RATE;
use super::wav::HEADER_BYTES;

/// Zero the samples between two points of a 16 kHz stereo PCM16 file.
///
/// Returns how many milliseconds were actually silenced — a range that runs past
/// the end of the file is clipped rather than refused, because a transcript can
/// legitimately end a little after the last frame.
pub fn mute_range(path: &Path, start_ms: i64, end_ms: i64) -> Result<i64, String> {
    if end_ms <= start_ms || start_ms < 0 {
        return Ok(0);
    }
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|error| format!("audio: {error}"))?;
    let length = file
        .metadata()
        .map_err(|error| format!("audio: {error}"))?
        .len();
    if length <= HEADER_BYTES {
        return Ok(0);
    }
    // 16 kHz, two channels, two bytes a sample.
    let frame_bytes = 4_u64;
    let frames = (length - HEADER_BYTES) / frame_bytes;
    let rate = u64::from(RECORD_RATE);
    let start = ((start_ms as u64) * rate / 1000).min(frames);
    let end = ((end_ms as u64) * rate / 1000).min(frames);
    if end <= start {
        return Ok(0);
    }

    let offset = HEADER_BYTES + start * frame_bytes;
    file.seek(SeekFrom::Start(offset))
        .map_err(|error| format!("audio: {error}"))?;
    // Written in blocks: a ten-minute range is 9.6 MB of zeros and should not
    // become one allocation.
    let mut remaining = (end - start) * frame_bytes;
    let zeros = [0_u8; 16 * 1024];
    while remaining > 0 {
        let take = remaining.min(zeros.len() as u64) as usize;
        file.write_all(&zeros[..take])
            .map_err(|error| format!("audio: {error}"))?;
        remaining -= take as u64;
    }
    file.flush().map_err(|error| format!("audio: {error}"))?;
    Ok(((end - start) * 1000 / rate) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meetings::wav::WavSink;
    use std::path::PathBuf;

    fn temp_file(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "anvil-mute-{tag}-{}-{}",
            std::process::id(),
            crate::meetings::model::new_id()
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        dir.join("audio.wav")
    }

    fn write_tone(path: &Path, seconds: u64) {
        let mut sink = WavSink::create(path, 2, RECORD_RATE).expect("wav");
        let mut block = Vec::with_capacity(RECORD_RATE as usize * 4 * seconds as usize);
        for _ in 0..(RECORD_RATE as u64 * seconds) {
            block.push(1000_i16);
            block.push(-1000_i16);
        }
        sink.write(&block).expect("write");
        sink.finish().expect("finish");
    }

    fn read(path: &Path) -> Vec<i16> {
        let mut reader = hound::WavReader::open(path).expect("read");
        reader.samples::<i16>().map(|s| s.unwrap()).collect()
    }

    #[test]
    fn the_range_becomes_silence_and_nothing_else_moves() {
        let path = temp_file("range");
        write_tone(&path, 2);
        let before = read(&path);

        let muted = mute_range(&path, 500, 1_000).expect("mute");
        assert_eq!(muted, 500);
        let after = read(&path);

        // Same length: the timeline is not rearranged.
        assert_eq!(before.len(), after.len());
        let frame = 2; // stereo
        let start = (RECORD_RATE as usize / 2) * frame; // 500 ms
        let end = RECORD_RATE as usize * frame; // 1 s
        assert!(after[start..end].iter().all(|sample| *sample == 0));
        // Before and after the range the audio is untouched.
        assert_eq!(before[..start], after[..start]);
        assert_eq!(before[end..], after[end..]);
        std::fs::remove_dir_all(path.parent().expect("dir")).ok();
    }

    #[test]
    fn a_range_past_the_end_is_clipped_not_refused() {
        let path = temp_file("clip");
        write_tone(&path, 1);
        let muted = mute_range(&path, 800, 5_000).expect("mute");
        assert_eq!(muted, 200);
        std::fs::remove_dir_all(path.parent().expect("dir")).ok();
    }

    #[test]
    fn an_empty_or_backwards_range_changes_nothing() {
        let path = temp_file("empty");
        write_tone(&path, 1);
        let before = read(&path);
        assert_eq!(mute_range(&path, 1_000, 1_000).expect("mute"), 0);
        assert_eq!(mute_range(&path, 900, 100).expect("mute"), 0);
        assert_eq!(before, read(&path));
        std::fs::remove_dir_all(path.parent().expect("dir")).ok();
    }
}
