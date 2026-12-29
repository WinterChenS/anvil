//! Minimal streaming WAV reader for the probe.
//!
//! TinyASR takes 16 kHz mono f32 samples. The probe deliberately accepts only
//! 16 kHz mono PCM16 WAV (what `say` + `afconvert -d LEI16@16000 -c 1` writes)
//! and streams the data chunk in caller-sized chunks, so a long recording does
//! not have to be loaded into memory at once.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const FORMAT_PCM: u16 = 1;
const FORMAT_EXTENSIBLE: u16 = 0xFFFE;
const EXPECTED_RATE: u32 = 16_000;

#[derive(Clone)]
pub struct WavInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits: u16,
    pub total_frames: usize,
    pub duration_ms: i64,
}

pub struct WavReader {
    file: File,
    data_len: u64,
    data_offset: u64,
    remaining_frames: usize,
    input_frames: usize,
    info: WavInfo,
    path: PathBuf,
}

fn read_u16_at(bytes: &[u8], at: usize) -> Result<u16, String> {
    bytes
        .get(at..at + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or_else(|| "truncated WAV header".to_string())
}

fn read_u32_at(bytes: &[u8], at: usize) -> Result<u32, String> {
    bytes
        .get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| "truncated WAV header".to_string())
}

struct Format {
    code: u16,
    channels: u16,
    sample_rate: u32,
    bits: u16,
}

fn parse_fmt(chunk: &[u8]) -> Result<Format, String> {
    if chunk.len() < 16 {
        return Err("fmt chunk is shorter than 16 bytes".into());
    }
    let mut code = read_u16_at(chunk, 0)?;
    let channels = read_u16_at(chunk, 2)?;
    let sample_rate = read_u32_at(chunk, 4)?;
    let bits = read_u16_at(chunk, 14)?;
    if code == FORMAT_EXTENSIBLE {
        if chunk.len() < 40 {
            return Err("WAVE_FORMAT_EXTENSIBLE fmt chunk is shorter than 40 bytes".into());
        }
        code = read_u16_at(chunk, 24)?;
    }
    Ok(Format {
        code,
        channels,
        sample_rate,
        bits,
    })
}

impl WavReader {
    pub fn open(path: &Path) -> Result<Self, String> {
        let mut file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
        let file_len = file
            .metadata()
            .map_err(|e| format!("metadata {}: {e}", path.display()))?
            .len();

        let mut riff = [0u8; 12];
        file.read_exact(&mut riff)
            .map_err(|e| format!("read WAV header {}: {e}", path.display()))?;
        if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
            return Err("not a RIFF/WAVE file".into());
        }

        let mut format: Option<Format> = None;
        let mut data: Option<(u64, u64)> = None;

        loop {
            let mut header = [0u8; 8];
            match file.read_exact(&mut header) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(format!("read WAV chunk header: {e}")),
            }
            let id = &header[0..4];
            let size = u64::from(read_u32_at(&header, 4)?);
            let body_offset = file
                .stream_position()
                .map_err(|e| format!("seek WAV: {e}"))?;

            if id == b"fmt " {
                if size > 4096 {
                    return Err(format!("fmt chunk is implausibly large ({size} bytes)"));
                }
                let mut body = vec![0u8; size as usize];
                file.read_exact(&mut body)
                    .map_err(|e| format!("read fmt chunk: {e}"))?;
                format = Some(parse_fmt(&body)?);
                if size & 1 == 1 {
                    let mut pad = [0u8; 1];
                    file.read_exact(&mut pad)
                        .map_err(|e| format!("read fmt padding: {e}"))?;
                }
            } else if id == b"data" {
                let available = file_len.saturating_sub(body_offset);
                let actual = if size == u64::from(u32::MAX) {
                    available
                } else if size > available {
                    return Err(format!(
                        "data chunk claims {size} bytes but only {available} remain"
                    ));
                } else {
                    size
                };
                data = Some((body_offset, actual));
                let next = body_offset + size + (size & 1);
                file.seek(SeekFrom::Start(next))
                    .map_err(|e| format!("seek past data chunk: {e}"))?;
            } else {
                let next = body_offset + size + (size & 1);
                file.seek(SeekFrom::Start(next))
                    .map_err(|e| format!("seek past WAV chunk: {e}"))?;
            }
        }

        let format = format.ok_or_else(|| "WAV has no fmt chunk".to_string())?;
        let (data_offset, data_len) = data.ok_or_else(|| "WAV has no data chunk".to_string())?;

        if format.code != FORMAT_PCM {
            return Err(format!(
                "expected PCM16 WAV, got format tag {}",
                format.code
            ));
        }
        if format.channels != 1 {
            return Err(format!(
                "expected mono WAV, got {} channels",
                format.channels
            ));
        }
        if format.sample_rate != EXPECTED_RATE {
            return Err(format!(
                "expected 16000 Hz WAV, got {} Hz",
                format.sample_rate
            ));
        }
        if format.bits != 16 {
            return Err(format!("expected 16-bit PCM WAV, got {} bits", format.bits));
        }

        let total_frames = (data_len / 2) as usize;
        let duration_ms =
            ((total_frames as f64) * 1000.0 / f64::from(EXPECTED_RATE)).round() as i64;
        file.seek(SeekFrom::Start(data_offset))
            .map_err(|e| format!("seek to data chunk: {e}"))?;

        Ok(Self {
            file,
            data_len,
            data_offset,
            remaining_frames: total_frames,
            input_frames: total_frames,
            info: WavInfo {
                sample_rate: format.sample_rate,
                channels: format.channels,
                bits: format.bits,
                total_frames,
                duration_ms,
            },
            path: path.to_path_buf(),
        })
    }

    pub fn info(&self) -> &WavInfo {
        &self.info
    }

    /// Read up to `max_frames` mono samples as f32 in [-1, 1].
    pub fn read_frames(&mut self, max_frames: usize, out: &mut Vec<f32>) -> Result<usize, String> {
        let n = max_frames.min(self.remaining_frames);
        if n == 0 {
            return Ok(0);
        }
        let byte_len = n * 2;
        if self.data_offset
            + (self.input_frames - self.remaining_frames) as u64 * 2
            + byte_len as u64
            > self.data_offset + self.data_len
        {
            return Err("WAV data chunk short read".into());
        }
        let mut bytes = vec![0u8; byte_len];
        self.file.read_exact(&mut bytes).map_err(|e| {
            format!(
                "read {} at frame {}: {e}",
                self.path.display(),
                self.input_frames - self.remaining_frames
            )
        })?;
        out.reserve(n);
        for sample in bytes.chunks_exact(2) {
            out.push(f32::from(i16::from_le_bytes([sample[0], sample[1]])) / 32768.0);
        }
        self.remaining_frames -= n;
        Ok(n)
    }
}
