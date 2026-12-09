//! 能量门限 VAD：把长音频切成语音段，跳过长静音，再按段调用 Whisper。
//!
//! 为什么需要它：whisper 在长静音上会持续生成幻觉文本，甚至给出超过音频总长的
//! 时间戳（实测 174.8s 的音频最后一段 endMs=184400）。计划 §4 要求的"分块舍弃
//! 非语音时维护映射到原音频的时间偏移"就是这个事情。
//!
//! 这里只做探针级的门限判断，不引入模型：20ms 帧、RMS dBFS、间隔合并、
//! 前后 padding。产品实现可以换成 silero VAD，但时间偏移的算法相同。

pub struct Span {
    pub start_sample: usize,
    pub end_sample: usize,
}

const FRAME_MS: u32 = 20;

pub struct VadConfig {
    /// 低于该电平视为非语音。SAPI 样本是数字静音，真实会议有底噪，-45 dBFS
    /// 对两者都留了余量。
    pub threshold_db: f32,
    /// 语音之间的短停顿合并进同一段，避免把一句话切碎。
    pub min_silence_ms: u32,
    /// 段两端留白，防止切掉字头字尾。
    pub pad_ms: u32,
    /// 短于此长度的段不送推理（多半是咳嗽、键盘声）。
    pub min_speech_ms: u32,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            threshold_db: -45.0,
            min_silence_ms: 400,
            pad_ms: 200,
            min_speech_ms: 300,
        }
    }
}

fn frame_db(frame: &[f32]) -> f32 {
    let mean_square =
        frame.iter().map(|s| f64::from(*s) * f64::from(*s)).sum::<f64>() / frame.len() as f64;
    if mean_square <= 0.0 {
        return f32::NEG_INFINITY;
    }
    10.0 * (mean_square.log10() as f32)
}

pub fn speech_spans(samples: &[f32], sample_rate: u32, config: &VadConfig) -> Vec<Span> {
    let frame_len = (sample_rate / 1000 * FRAME_MS) as usize;
    if frame_len == 0 || samples.is_empty() {
        return Vec::new();
    }

    let frames = samples.len().div_ceil(frame_len);
    let mut voiced = Vec::with_capacity(frames);
    for index in 0..frames {
        let start = index * frame_len;
        let end = (start + frame_len).min(samples.len());
        voiced.push(frame_db(&samples[start..end]) >= config.threshold_db);
    }

    let min_gap_frames = (config.min_silence_ms / FRAME_MS) as usize;
    let mut spans = Vec::new();
    let mut cursor = 0;
    while cursor < voiced.len() {
        if !voiced[cursor] {
            cursor += 1;
            continue;
        }
        let mut end = cursor;
        let mut probe = cursor;
        // 向后扫：遇到语音就延展；遇到足够长的静音就收尾。
        while probe < voiced.len() {
            if voiced[probe] {
                end = probe;
                probe += 1;
                continue;
            }
            let mut quiet = 0;
            while probe < voiced.len() && !voiced[probe] {
                quiet += 1;
                probe += 1;
            }
            if quiet >= min_gap_frames {
                break;
            }
        }
        spans.push(Span {
            start_sample: cursor * frame_len,
            end_sample: ((end + 1) * frame_len).min(samples.len()),
        });
        cursor = probe.max(cursor + 1);
    }

    let pad = (sample_rate / 1000 * config.pad_ms) as usize;
    let min_len = (sample_rate / 1000 * config.min_speech_ms) as usize;
    spans
        .into_iter()
        .filter_map(|span| {
            let start = span.start_sample.saturating_sub(pad);
            let end = (span.end_sample + pad).min(samples.len());
            (end.saturating_sub(start) >= min_len).then_some(Span {
                start_sample: start,
                end_sample: end,
            })
        })
        .collect()
}
