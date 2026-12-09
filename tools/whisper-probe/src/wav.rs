//! WAV 输入：探针只接受 WAV，但接受真实的多样性——PCM 8/16/24/32 位、
//! IEEE float 32/64、WAVE_FORMAT_EXTENSIBLE、任意采样率、单/双声道。
//! 输出统一为 16 kHz 单声道，因为那是 Whisper 的固定输入格式。
//!
//! 不用 hound：0.3.0 在 rustc 1.95 上已经编译不过（`io::Result<Self>` 缺
//! `Self: Sized`）。这里的解析只覆盖 RIFF/WAVE 的必要分支，约一百行，且
//! 失败路径都能给出具体原因。

use std::path::Path;

const FORMAT_PCM: u16 = 1;
const FORMAT_FLOAT: u16 = 3;
const FORMAT_EXTENSIBLE: u16 = 0xFFFE;

struct Format {
    code: u16,
    channels: u16,
    sample_rate: u32,
    bits: u16,
}

fn u16_at(bytes: &[u8], at: usize) -> Result<u16, String> {
    bytes
        .get(at..at + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or_else(|| "truncated wav header".to_string())
}

fn u32_at(bytes: &[u8], at: usize) -> Result<u32, String> {
    bytes
        .get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| "truncated wav header".to_string())
}

fn parse_format(chunk: &[u8]) -> Result<Format, String> {
    if chunk.len() < 16 {
        return Err("fmt chunk shorter than 16 bytes".into());
    }
    let mut code = u16_at(chunk, 0)?;
    let channels = u16_at(chunk, 2)?;
    let sample_rate = u32_at(chunk, 4)?;
    let bits = u16_at(chunk, 14)?;

    if code == FORMAT_EXTENSIBLE {
        if chunk.len() < 40 {
            return Err("extensible fmt chunk shorter than 40 bytes".into());
        }
        // SubFormat GUID 的前两个字节就是实际格式码。
        code = u16_at(chunk, 24)?;
    }

    if channels == 0 {
        return Err("wav declares zero channels".into());
    }
    if sample_rate == 0 {
        return Err("wav declares zero sample rate".into());
    }
    Ok(Format {
        code,
        channels,
        sample_rate,
        bits,
    })
}

pub fn load_mono_16k(path: &Path) -> Result<Vec<f32>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a RIFF/WAVE file".into());
    }

    let mut format: Option<Format> = None;
    let mut data: Option<&[u8]> = None;
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = u32_at(&bytes, at + 4)? as usize;
        let body_start = at + 8;
        let body_end = body_start
            .checked_add(size)
            .filter(|end| *end <= bytes.len())
            .ok_or_else(|| format!("chunk {:?} claims {size} bytes past end of file", id))?;
        let body = &bytes[body_start..body_end];

        if id == b"fmt " {
            format = Some(parse_format(body)?);
        } else if id == b"data" {
            data = Some(body);
        }

        // chunk 按偶数字节对齐，奇数长度补一个 padding 字节。
        at = body_end + (size & 1);
    }

    let format = format.ok_or_else(|| "wav has no fmt chunk".to_string())?;
    let data = data.ok_or_else(|| "wav has no data chunk".to_string())?;
    if data.is_empty() {
        return Err("wav data chunk is empty".into());
    }

    let bytes_per_sample = usize::from(format.bits).div_ceil(8);
    if bytes_per_sample == 0 {
        return Err("wav declares zero bits per sample".into());
    }
    let frame_size = bytes_per_sample * usize::from(format.channels);
    if frame_size == 0 || frame_size > 64 {
        return Err(format!("unsupported frame size {frame_size}"));
    }

    let mut mono = Vec::with_capacity(data.len() / frame_size);
    for frame in data.chunks_exact(frame_size) {
        let mut sum = 0.0f32;
        for channel in 0..usize::from(format.channels) {
            let start = channel * bytes_per_sample;
            sum += sample_to_f32(&frame[start..start + bytes_per_sample], &format)?;
        }
        mono.push(sum / f32::from(format.channels));
    }

    if format.sample_rate == 16_000 {
        return Ok(mono);
    }
    Ok(resample_linear(&mono, format.sample_rate, 16_000))
}

fn sample_to_f32(raw: &[u8], format: &Format) -> Result<f32, String> {
    match (format.code, format.bits) {
        (FORMAT_PCM, 8) => Ok((f32::from(raw[0]) - 128.0) / 128.0),
        (FORMAT_PCM, 16) => Ok(f32::from(i16::from_le_bytes([raw[0], raw[1]])) / 32768.0),
        (FORMAT_PCM, 24) => {
            let value = i32::from_le_bytes([0, raw[0], raw[1], raw[2]]) >> 8;
            Ok(value as f32 / 8_388_608.0)
        }
        (FORMAT_PCM, 32) => Ok(
            f64::from(i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]])) as f32
                / 2_147_483_648.0,
        ),
        (FORMAT_FLOAT, 32) => Ok(f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]])),
        (FORMAT_FLOAT, 64) => Ok(f64::from_le_bytes([
            raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
        ]) as f32),
        (code, bits) => Err(format!(
            "unsupported wav encoding: format {code}, {bits} bits"
        )),
    }
}

/// 线性插值重采样。探针只需要稳定可复现，不需要最高音质。
fn resample_linear(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if input.is_empty() || from == 0 {
        return Vec::new();
    }
    let ratio = f64::from(from) / f64::from(to);
    let out_len = ((input.len() as f64) / ratio).floor() as usize;
    let mut output = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let position = i as f64 * ratio;
        let index = position.floor() as usize;
        let frac = (position - index as f64) as f32;
        let current = input[index.min(input.len() - 1)];
        let next = input[(index + 1).min(input.len() - 1)];
        output.push(current + (next - current) * frac);
    }
    output
}
