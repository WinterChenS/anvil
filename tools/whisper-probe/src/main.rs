//! MT-00/MT-03 前置探针：在 Anvil 锁定的工具链与打包约束下验证 CPU Whisper。
//!
//! 只做三件事，而且都要能留下可复核的证据：
//! 1. 模型文件：大小、SHA-256、加载耗时；
//! 2. 音频输入：WAV（PCM16 / float32 / extensible），任意采样率与声道，统一成 16 kHz 单声道；
//! 3. 推理：逐段文本与时间戳、真实耗时、RTF、进程峰值工作集。
//!
//! 输出同时给人看（stdout）和给证据链看（`--json`）。探针不写会议目录、
//! 不下载模型、不联网。

mod memory;
mod vad;
mod wav;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use sha2::{Digest, Sha256};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

const TARGET_SAMPLE_RATE: u32 = 16_000;

struct Args {
    model: PathBuf,
    wavs: Vec<PathBuf>,
    language: Option<String>,
    prompt: Option<String>,
    threads: Option<i32>,
    greedy: bool,
    /// 整段推理，再用 VAD 区间丢弃落在长静音里的幻觉段。
    vad: bool,
    /// 对照实验：按 VAD 区间分段推理。每段一次 encode，代价高。
    vad_split: bool,
    json: Option<PathBuf>,
}

fn usage() -> &'static str {
    "usage: whisper-probe --model <ggml-*.bin> --wav <file.wav> [--wav ...]\n\
     \x20                    [--language auto|zh|en] [--prompt <text>]\n\
     \x20                    [--threads N] [--greedy] [--vad] [--json <out.json>]"
}

fn parse_args() -> Result<Args, String> {
    let mut model = None;
    let mut wavs = Vec::new();
    let mut language = None;
    let mut prompt = None;
    let mut threads = None;
    let mut greedy = false;
    let mut vad = false;
    let mut vad_split = false;
    let mut json = None;

    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = |name: &str| -> Result<String, String> {
            it.next().ok_or_else(|| format!("{name} needs a value"))
        };
        match arg.as_str() {
            "--model" => model = Some(PathBuf::from(value("--model")?)),
            "--wav" => wavs.push(PathBuf::from(value("--wav")?)),
            "--language" => {
                let raw = value("--language")?.to_ascii_lowercase();
                language = if raw == "auto" { None } else { Some(raw) };
            }
            "--prompt" => prompt = Some(value("--prompt")?),
            "--threads" => {
                let raw = value("--threads")?;
                let n = raw
                    .parse::<i32>()
                    .map_err(|_| format!("--threads expects an integer, got {raw}"))?;
                if n < 1 {
                    return Err("--threads must be >= 1".into());
                }
                threads = Some(n);
            }
            "--greedy" => greedy = true,
            "--vad" => vad = true,
            "--vad-split" => vad_split = true,
            "--json" => json = Some(PathBuf::from(value("--json")?)),
            "-h" | "--help" => return Err(usage().into()),
            other => return Err(format!("unknown argument {other}\n{}", usage())),
        }
    }

    let model = model.ok_or_else(|| usage().to_string())?;
    if wavs.is_empty() {
        return Err(usage().to_string());
    }
    Ok(Args {
        model,
        wavs,
        language,
        prompt,
        threads,
        greedy,
        vad,
        vad_split,
        json,
    })
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    Ok(format!("{:x}", hasher.finalize()))
}

fn build_params<'a>(args: &'a Args) -> FullParams<'a, 'a> {
    let mut params = if args.greedy {
        FullParams::new(SamplingStrategy::Greedy { best_of: 1 })
    } else {
        FullParams::new(SamplingStrategy::BeamSearch {
            beam_size: 5,
            patience: -1.0,
        })
    };
    params.set_translate(false);
    params.set_language(args.language.as_deref());
    if let Some(prompt) = &args.prompt {
        params.set_initial_prompt(prompt);
    }
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    params.set_suppress_blank(true);
    params.set_suppress_non_speech_tokens(true);
    if let Some(threads) = args.threads {
        params.set_n_threads(threads);
    }
    params
}

/// 一个 segment 是否真的落在语音上。长静音里的幻觉段会和所有语音区间都不相交。
fn covered_by_speech(start: u64, end: u64, spans: &[vad::Span]) -> bool {
    if end <= start {
        return false;
    }
    let mut covered = 0u64;
    for span in spans {
        let span_start = span.start_sample as u64 * 1000 / u64::from(TARGET_SAMPLE_RATE);
        let span_end = span.end_sample as u64 * 1000 / u64::from(TARGET_SAMPLE_RATE);
        let lo = start.max(span_start);
        let hi = end.min(span_end);
        if hi > lo {
            covered += hi - lo;
        }
    }
    // 过半覆盖才算语音，避免段边缘蹭到一点静音就保留整段幻觉。
    covered * 2 >= end - start
}

struct SpanRun<'a> {
    samples: &'a [f32],
    offset_ms: u64,
}

fn transcribe_spans(
    state: &mut whisper_rs::WhisperState,
    runs: &[SpanRun<'_>],
    args: &Args,
    audio_ms: u64,
    speech: Option<&[vad::Span]>,
) -> Result<(Vec<serde_json::Value>, String, u64), String> {
    let mut segments = Vec::new();
    let mut text = String::new();
    let mut dropped = 0u64;

    for run in runs {
        if run.samples.is_empty() {
            continue;
        }
        let params = build_params(args);
        state
            .full(params, run.samples)
            .map_err(|e| format!("whisper inference: {e}"))?;

        let segment_count = state
            .full_n_segments()
            .map_err(|e| format!("segment count: {e}"))?;
        for i in 0..segment_count {
            let segment_text = state
                .full_get_segment_text(i)
                .map_err(|e| format!("segment {i} text: {e}"))?;
            // whisper.cpp 的时间单位是 10ms。
            let raw_start =
                run.offset_ms + (state.full_get_segment_t0(i).unwrap_or(0).max(0) as u64) * 10;
            // end 必须落在音频时间轴内：实测 whisper 会给出超过总长的值。
            let raw_end = (run.offset_ms
                + (state.full_get_segment_t1(i).unwrap_or(0).max(0) as u64) * 10)
                .min(audio_ms);
            let end = raw_end.max(raw_start);
            let trimmed = segment_text.trim();

            if let Some(spans) = speech {
                if !trimmed.is_empty() && !covered_by_speech(raw_start, end, spans) {
                    dropped += 1;
                    continue;
                }
            }
            if !trimmed.is_empty() {
                text.push_str(trimmed);
                text.push('\n');
            }
            segments.push(serde_json::json!({
                "startMs": raw_start,
                "endMs": end,
                "text": trimmed,
            }));
        }
    }
    Ok((segments, text, dropped))
}

fn run_one(
    ctx: &WhisperContext,
    wav: &Path,
    args: &Args,
    model_id: &str,
) -> Result<serde_json::Value, String> {
    let clip = wav::load_mono_16k(wav)?;
    let audio_ms = (clip.len() as f64) * 1000.0 / f64::from(TARGET_SAMPLE_RATE);
    let audio_ms_u64 = audio_ms.round() as u64;

    let want_spans = args.vad || args.vad_split;
    let spans: Vec<vad::Span> = if want_spans {
        vad::speech_spans(&clip, TARGET_SAMPLE_RATE, &vad::VadConfig::default())
    } else {
        vec![vad::Span {
            start_sample: 0,
            end_sample: clip.len(),
        }]
    };
    if spans.is_empty() {
        return Err("no speech detected".into());
    }

    let mut state = ctx
        .create_state()
        .map_err(|e| format!("create whisper state: {e}"))?;

    memory::reset_peak();
    let started = Instant::now();
    let (segments, text, dropped) = if args.vad_split {
        // 对照实验：每段独立推理。每段一次 encode，N100 上实测慢 3 倍。
        let runs: Vec<SpanRun<'_>> = spans
            .iter()
            .map(|span| SpanRun {
                samples: &clip[span.start_sample..span.end_sample],
                offset_ms: span.start_sample as u64 * 1000 / u64::from(TARGET_SAMPLE_RATE),
            })
            .collect();
        transcribe_spans(&mut state, &runs, args, audio_ms_u64, None)?
    } else {
        // 默认：整段一次推理，再用语音区间过滤幻觉段。encode 成本与不滤波相同。
        let runs = [SpanRun {
            samples: &clip,
            offset_ms: 0,
        }];
        let speech = if args.vad { Some(spans.as_slice()) } else { None };
        transcribe_spans(&mut state, &runs, args, audio_ms_u64, speech)?
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    // 推理刚结束，先取一次峰值再收尾。
    let peak_working_set = memory::peak_working_set();

    let detected_language = state
        .full_lang_id_from_state()
        .ok()
        .and_then(|id| whisper_rs::get_lang_str(id).map(str::to_owned));

    let rtf = if elapsed_ms > 0 {
        audio_ms / elapsed_ms as f64
    } else {
        0.0
    };

    Ok(serde_json::json!({
        "file": wav.display().to_string(),
        "sampleRate": TARGET_SAMPLE_RATE,
        "audioMs": audio_ms.round() as u64,
        "model": model_id,
        "requestedLanguage": args.language.clone().unwrap_or_else(|| "auto".into()),
        "prompt": args.prompt,
        "detectedLanguage": detected_language,
        "sampling": if args.greedy { "greedy" } else { "beam5" },
        "threads": args.threads,
        "vad": if args.vad_split {
            "split"
        } else if args.vad {
            "filter"
        } else {
            "off"
        },
        "vadSegments": spans.len(),
        "droppedSegments": dropped,
        "speechMs": spans.iter().map(|s| s.end_sample - s.start_sample).sum::<usize>() as f64
            * 1000.0 / f64::from(TARGET_SAMPLE_RATE),
        "elapsedMs": elapsed_ms,
        "realTimeFactor": (rtf * 100.0).round() / 100.0,
        "peakWorkingSetMiB": (peak_working_set as f64 / 1024.0 / 1024.0 * 10.0).round() / 10.0,
        "segmentCount": segments.len(),
        "text": text.trim_end(),
        "segments": segments,
    }))
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };

    let model_str = args.model.to_string_lossy().to_string();
    let size = match std::fs::metadata(&args.model) {
        Ok(meta) => meta.len(),
        Err(e) => {
            eprintln!("model {}: {e}", args.model.display());
            return ExitCode::FAILURE;
        }
    };
    let hash = match sha256_file(&args.model) {
        Ok(hash) => hash,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };

    let load_started = Instant::now();
    let ctx = match WhisperContext::new_with_params(&model_str, WhisperContextParameters::default())
    {
        Ok(ctx) => ctx,
        Err(e) => {
            eprintln!("load model {}: {e}", args.model.display());
            return ExitCode::FAILURE;
        }
    };
    let load_ms = load_started.elapsed().as_millis() as u64;

    let model_id = args
        .model
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| model_str.clone());

    println!(
        "model {model_id} size={:.1}MiB sha256={hash} loadMs={load_ms}",
        size as f64 / 1024.0 / 1024.0
    );

    let mut results = Vec::new();
    let mut failed = false;
    for wav in &args.wavs {
        match run_one(&ctx, wav, &args, &model_id) {
            Ok(result) => {
                println!(
                    "--- {}\n{}",
                    wav.display(),
                    result["text"].as_str().unwrap_or_default()
                );
                println!(
                    "    audio={}ms elapsed={}ms rtf={}x peak={}MiB segments={} lang={}",
                    result["audioMs"],
                    result["elapsedMs"],
                    result["realTimeFactor"],
                    result["peakWorkingSetMiB"],
                    result["segmentCount"],
                    result["detectedLanguage"].as_str().unwrap_or("?"),
                );
                results.push(result);
            }
            Err(e) => {
                eprintln!("{}: {e}", wav.display());
                failed = true;
            }
        }
    }

    if let Some(json_path) = &args.json {
        let document = serde_json::json!({
            "schema": "anvil-whisper-probe/1",
            "toolchain": {
                "rustc": option_env!("RUSTC_VERSION").unwrap_or("unknown"),
                "target": option_env!("TARGET").unwrap_or("unknown"),
                "os": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
            },
            "model": {
                "id": model_id,
                "path": model_str,
                "bytes": size,
                "sha256": hash,
                "loadMs": load_ms,
            },
            "runs": results,
        });
        match serde_json::to_vec_pretty(&document)
            .map_err(|e| e.to_string())
            .and_then(|bytes| std::fs::write(json_path, bytes).map_err(|e| e.to_string()))
        {
            Ok(()) => println!("json written to {}", json_path.display()),
            Err(e) => {
                eprintln!("write {}: {e}", json_path.display());
                failed = true;
            }
        }
    }

    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
