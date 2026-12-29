//! T4 probe for the TinyASR meeting integration.
//!
//! Runs the vendored TinyASR crate against real `.tzf` / Silero VAD / optional
//! `tinylid` / `tinypar` assets and a 16 kHz mono PCM16 WAV, in two modes:
//!
//! - `file`: chunked `Transcription` (the final-recording path), producing
//!   timestamped segments and timing/RTF.
//! - `stream`: `Session` event stream (the live path), summarising
//!   `Partial` / `Commit` / `Eou` / `Replace` semantics.
//!
//! The probe prints one JSON document to stdout and never touches application
//! state.

mod memory;
mod wav;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use serde_json::{Map, Value, json};
use tinyasr::{Event, Models, Options, Session, Transcription, Word};
use wav::WavReader;

const SAMPLE_RATE: usize = 16_000;
const LID_FRAMES: usize = 30 * SAMPLE_RATE;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    File,
    Stream,
}

struct Args {
    asr: PathBuf,
    vad: PathBuf,
    par: Option<PathBuf>,
    lid: Option<PathBuf>,
    wav: PathBuf,
    mode: Mode,
    lang: Option<String>,
    detect: bool,
    beam: usize,
    threads: usize,
    chunk_frames: usize,
}

fn usage() -> &'static str {
    "usage: tinyasr-probe --asr <model.tzf> --vad <silero_vad.onnx> --wav <16k-mono.wav>\n\
     \x20                     [--par <tinypar.tpar>] [--lid <tinylid.bin>]\n\
     \x20                     [--lang <code>] [--detect]\n\
     \x20                     [--mode file|stream] [--beam N] [--threads N]\n\
     \x20                     [--chunk-ms N]\n\
     \n\
     Runs TinyASR against a 16 kHz mono PCM16 WAV and prints one JSON result.\n\
     --lang is required unless --detect is given; --detect requires --lid.\n\
     --mode defaults to file; --chunk-ms defaults to 1000; --beam defaults to 4."
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut asr = None;
    let mut vad = None;
    let mut par = None;
    let mut lid = None;
    let mut wav = None;
    let mut mode = Mode::File;
    let mut lang = None;
    let mut detect = false;
    let mut beam = tinyasr::DEFAULT_BEAM;
    let mut threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let mut chunk_ms = 1000_u32;

    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = |name: &str| -> Result<String, String> {
            it.next().ok_or_else(|| format!("{name} needs a value"))
        };
        match arg.as_str() {
            "--asr" => asr = Some(PathBuf::from(value("--asr")?)),
            "--vad" => vad = Some(PathBuf::from(value("--vad")?)),
            "--par" => par = Some(PathBuf::from(value("--par")?)),
            "--lid" => lid = Some(PathBuf::from(value("--lid")?)),
            "--wav" => wav = Some(PathBuf::from(value("--wav")?)),
            "--lang" => lang = Some(value("--lang")?),
            "--detect" => detect = true,
            "--mode" => {
                let raw = value("--mode")?;
                mode = match raw.as_str() {
                    "file" => Mode::File,
                    "stream" => Mode::Stream,
                    other => return Err(format!("--mode expects file or stream, got {other}")),
                };
            }
            "--beam" => {
                let raw = value("--beam")?;
                beam = raw
                    .parse()
                    .map_err(|_| format!("--beam expects an integer, got {raw}"))?;
                if beam == 0 {
                    return Err("--beam must be >= 1".into());
                }
            }
            "--threads" => {
                let raw = value("--threads")?;
                threads = raw
                    .parse()
                    .map_err(|_| format!("--threads expects an integer, got {raw}"))?;
                if threads == 0 {
                    return Err("--threads must be >= 1".into());
                }
            }
            "--chunk-ms" => {
                let raw = value("--chunk-ms")?;
                chunk_ms = raw
                    .parse()
                    .map_err(|_| format!("--chunk-ms expects an integer, got {raw}"))?;
                if chunk_ms < 20 {
                    return Err("--chunk-ms must be >= 20".into());
                }
            }
            "-h" | "--help" => return Ok(None),
            other => return Err(format!("unknown argument {other}\n{}", usage())),
        }
    }

    let asr = asr.ok_or_else(|| usage().to_string())?;
    let vad = vad.ok_or_else(|| usage().to_string())?;
    let wav = wav.ok_or_else(|| usage().to_string())?;
    if !detect && lang.is_none() {
        return Err("--lang is required unless --detect is used".into());
    }
    if detect && lid.is_none() {
        return Err("--detect requires --lid <tinylid.bin>".into());
    }

    Ok(Some(Args {
        asr,
        vad,
        par,
        lid,
        wav,
        mode,
        lang,
        detect,
        beam,
        threads,
        chunk_frames: (chunk_ms as usize) * (SAMPLE_RATE / 1000),
    }))
}

fn elapsed_ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

fn round_to(value: f64, digits: i32) -> f64 {
    let scale = 10_f64.powi(digits);
    (value * scale).round() / scale
}

fn frames_to_ms(frames: usize) -> i64 {
    ((frames as f64) * 1000.0 / f64::from(SAMPLE_RATE as u32)).round() as i64
}

fn is_no_space_char(c: char) -> bool {
    c == '\n'
        || c == '\r'
        || matches!(
            c as u32,
            0x3000..=0x303f | 0x3040..=0x30ff | 0x3400..=0x4dbf
                | 0x4e00..=0x9fff | 0xf900..=0xfaff | 0xff00..=0xffef
        )
}

/// Join words following TinyASR's `Word::join` flag: a join word attaches to
/// the previous one without a space; other words get a space unless adjacent
/// to CJK text, a line break, or punctuation produced as its own word.
fn join_words<'a>(words: impl IntoIterator<Item = &'a Word>) -> String {
    let mut text = String::new();
    for word in words {
        if !text.is_empty() && !word.join {
            let last = text.chars().last();
            let first = word.text.chars().next();
            let adjacent =
                last.is_some_and(is_no_space_char) || first.is_some_and(is_no_space_char);
            if !adjacent {
                text.push(' ');
            }
        }
        text.push_str(&word.text);
    }
    text
}

fn word_span(words: &[Word], audio_ms: i64) -> (i64, i64) {
    let Some(first) = words.first() else {
        return (0, 0);
    };
    let Some(last) = words.last() else {
        return (0, 0);
    };
    let start_ms = ((first.start * 1000.0).round() as i64).clamp(0, audio_ms);
    let end_ms = ((last.end * 1000.0).round() as i64)
        .clamp(0, audio_ms)
        .max(start_ms);
    (start_ms, end_ms)
}

struct Piece {
    start_ms: i64,
    end_ms: i64,
    text: String,
    word_count: usize,
}

fn words_to_piece(words: &[Word], audio_ms: i64) -> Option<Piece> {
    let (start_ms, end_ms) = word_span(words, audio_ms);
    let text = join_words(words.iter()).trim().to_string();
    if text.is_empty() || !text.chars().any(char::is_alphanumeric) {
        return None;
    }
    Some(Piece {
        start_ms,
        end_ms,
        text,
        word_count: words.len(),
    })
}

fn drain_pieces(transcription: &mut Transcription<'_>, segments: &mut Vec<Value>, audio_ms: i64) {
    while let Some(words) = transcription.next() {
        if let Some(piece) = words_to_piece(&words, audio_ms) {
            let index = segments.len() + 1;
            segments.push(json!({
                "id": format!("seg-{index:05}"),
                "startMs": piece.start_ms,
                "endMs": piece.end_ms,
                "text": piece.text,
                "wordCount": piece.word_count,
            }));
        }
    }
}

fn run_file(
    args: &Args,
    models: &Models,
    reader: &mut WavReader,
    prefix: &[f32],
    language: &str,
    audio_ms: i64,
) -> Result<(Value, f64), String> {
    let started = Instant::now();
    let mut transcription = Transcription::new(models, language, args.beam)
        .map_err(|error| format!("create transcription: {error}"))?;
    let mut segments: Vec<Value> = Vec::new();
    let mut chunks = 0_usize;

    if !prefix.is_empty() {
        for chunk in prefix.chunks(args.chunk_frames) {
            transcription.push(chunk);
            chunks += 1;
            drain_pieces(&mut transcription, &mut segments, audio_ms);
        }
    }
    loop {
        let mut chunk = Vec::with_capacity(args.chunk_frames);
        let read = reader.read_frames(args.chunk_frames, &mut chunk)?;
        if read == 0 {
            break;
        }
        transcription.push(&chunk);
        chunks += 1;
        drain_pieces(&mut transcription, &mut segments, audio_ms);
    }
    transcription.finish();
    drain_pieces(&mut transcription, &mut segments, audio_ms);

    let inference_ms = elapsed_ms(started);
    let text = segments
        .iter()
        .filter_map(|segment| segment.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    let count = segments.len();
    Ok((
        json!({
            "segments": segments,
            "segmentCount": count,
            "text": text,
            "chunks": chunks,
        }),
        inference_ms,
    ))
}

#[derive(Default)]
struct StreamSummary {
    events: Vec<Value>,
    commits: Vec<Value>,
    committed_parts: Vec<String>,
    partial_count: usize,
    commit_count: usize,
    eou_count: usize,
    replace_count: usize,
    current_partial: String,
    replace_text: Option<String>,
}

impl StreamSummary {
    fn record(&mut self, events: Vec<Event>, at_ms: i64, audio_ms: i64) {
        for event in events {
            match event {
                Event::Commit(words) => {
                    self.commit_count += 1;
                    let (start_ms, end_ms) = word_span(&words, audio_ms);
                    let text = join_words(words.iter());
                    self.committed_parts.push(text.clone());
                    self.commits.push(json!({
                        "index": self.commit_count,
                        "atMs": at_ms,
                        "startMs": start_ms,
                        "endMs": end_ms,
                        "text": text,
                        "wordCount": words.len(),
                    }));
                    self.events.push(json!({
                        "kind": "commit",
                        "atMs": at_ms,
                        "startMs": start_ms,
                        "endMs": end_ms,
                        "text": text,
                        "wordCount": words.len(),
                    }));
                }
                Event::Partial { open, tail } => {
                    self.partial_count += 1;
                    let open_text = join_words(open.iter());
                    let tail_text = join_words(tail.iter());
                    let text = join_words(open.iter().chain(tail.iter()));
                    let previous = std::mem::replace(&mut self.current_partial, text.clone());
                    self.events.push(json!({
                        "kind": "partial",
                        "atMs": at_ms,
                        "openText": open_text,
                        "tailText": tail_text,
                        "text": text,
                        "previousText": previous,
                        "replacesPrevious": true,
                        "wordCount": open.len() + tail.len(),
                    }));
                }
                Event::Eou { at, p } => {
                    self.eou_count += 1;
                    self.events.push(json!({
                        "kind": "eou",
                        "atMs": at_ms,
                        "atS": round_to(f64::from(at), 4),
                        "p": round_to(f64::from(p), 4),
                    }));
                }
                Event::Replace(words) => {
                    self.replace_count += 1;
                    let (start_ms, end_ms) = word_span(&words, audio_ms);
                    let text = join_words(words.iter());
                    self.replace_text = Some(text.clone());
                    self.events.push(json!({
                        "kind": "replace",
                        "atMs": at_ms,
                        "startMs": start_ms,
                        "endMs": end_ms,
                        "text": text,
                        "wordCount": words.len(),
                    }));
                }
            }
        }
    }

    fn into_json(self, chunks: usize) -> Value {
        let committed_text = self.committed_parts.join("\n");
        let final_text = self
            .replace_text
            .clone()
            .unwrap_or_else(|| committed_text.clone());
        json!({
            "events": self.events,
            "commits": self.commits,
            "chunks": chunks,
            "summary": {
                "eventCount": self.partial_count + self.commit_count + self.eou_count + self.replace_count,
                "partialCount": self.partial_count,
                "commitCount": self.commit_count,
                "eouCount": self.eou_count,
                "replaceCount": self.replace_count,
                "lastPartialText": self.current_partial,
                "committedText": committed_text,
                "replaceText": self.replace_text,
                "finalText": final_text,
            },
        })
    }
}

fn run_stream(
    args: &Args,
    models: &Models,
    reader: &mut WavReader,
    prefix: &[f32],
    language: &str,
    audio_ms: i64,
) -> Result<(Value, f64), String> {
    let started = Instant::now();
    let mut options = Options::default();
    options.beam = args.beam;
    let mut session = Session::new(models, language, options)
        .map_err(|error| format!("create session: {error}"))?;

    let mut summary = StreamSummary::default();
    let mut chunks = 0_usize;
    let mut fed_frames = 0_usize;

    if !prefix.is_empty() {
        for chunk in prefix.chunks(args.chunk_frames) {
            let events = session.push(chunk);
            fed_frames += chunk.len();
            chunks += 1;
            summary.record(events, frames_to_ms(fed_frames), audio_ms);
        }
    }
    loop {
        let mut chunk = Vec::with_capacity(args.chunk_frames);
        let read = reader.read_frames(args.chunk_frames, &mut chunk)?;
        if read == 0 {
            break;
        }
        let events = session.push(&chunk);
        fed_frames += read;
        chunks += 1;
        summary.record(events, frames_to_ms(fed_frames), audio_ms);
    }
    let events = session.finish();
    summary.record(events, audio_ms, audio_ms);

    let inference_ms = elapsed_ms(started);
    Ok((summary.into_json(chunks), inference_ms))
}

fn run() -> Result<(), String> {
    let program_start = Instant::now();
    memory::start_sampler();

    let Some(args) = parse_args()? else {
        println!("{}", usage());
        return Ok(());
    };

    let load_start = Instant::now();
    let mut models = Models::load_file(&args.asr, &args.vad).map_err(|error| {
        format!(
            "load models (asr={}, vad={}): {error}",
            args.asr.display(),
            args.vad.display()
        )
    })?;
    if let Some(par) = &args.par {
        models
            .set_para_file(Some(par.as_path()))
            .map_err(|error| format!("load tinypar ({}): {error}", par.display()))?;
    }
    models.set_threads(args.threads);
    let load_ms = elapsed_ms(load_start);

    let model_langs: Vec<String> = models.langs().into_iter().map(str::to_owned).collect();

    let mut reader = WavReader::open(&args.wav)?;
    let audio_info = reader.info().clone();
    let audio_ms = audio_info.duration_ms;

    let mut prefix: Vec<f32> = Vec::new();
    let mut detect_ms: Option<f64> = None;
    let mut detected: Option<(String, f64)> = None;
    if args.detect {
        let detect_start = Instant::now();
        while prefix.len() < LID_FRAMES {
            let want = (LID_FRAMES - prefix.len()).min(args.chunk_frames);
            if reader.read_frames(want, &mut prefix)? == 0 {
                break;
            }
        }
        let lid_path = args
            .lid
            .as_ref()
            .ok_or_else(|| "--detect requires --lid <tinylid.bin>".to_string())?;
        let mut lid = tinyasr::lid::Model::from_file(lid_path)
            .map_err(|error| format!("load tinylid ({}): {error}", lid_path.display()))?;
        let vad_bytes = std::fs::read(&args.vad)
            .map_err(|error| format!("read VAD for tinylid ({}): {error}", args.vad.display()))?;
        lid.set_vad(&vad_bytes)
            .map_err(|error| format!("tinylid set_vad: {error}"))?;
        lid.set_threads(args.threads);
        let candidates: Vec<&str> = model_langs.iter().map(String::as_str).collect();
        detected = lid
            .detect(&prefix, &candidates)
            .map(|(lang, confidence)| (lang, f64::from(confidence)));
        detect_ms = Some(elapsed_ms(detect_start));
    }

    let mut fallback_used = false;
    let language = match &detected {
        Some((lang, _)) => lang.clone(),
        None => {
            let fallback = args
                .lang
                .clone()
                .or_else(|| model_langs.first().cloned())
                .ok_or_else(|| "model exposes no languages".to_string())?;
            fallback_used = args.detect;
            fallback
        }
    };

    let language_info = json!({
        "requested": args.lang.clone(),
        "detect": args.detect,
        "detected": detected.as_ref().map(|(lang, _)| lang.clone()),
        "confidence": detected.as_ref().map(|(_, confidence)| round_to(*confidence, 4)),
        "used": language.clone(),
        "fallback": fallback_used,
    });

    let mode_name = match args.mode {
        Mode::File => "file",
        Mode::Stream => "stream",
    };
    let (mut mode_result, inference_ms) = match args.mode {
        Mode::File => run_file(&args, &models, &mut reader, &prefix, &language, audio_ms)?,
        Mode::Stream => run_stream(&args, &models, &mut reader, &prefix, &language, audio_ms)?,
    };

    let audio_ms_f = audio_ms as f64;
    let rtf = if audio_ms_f > 0.0 {
        inference_ms / audio_ms_f
    } else {
        0.0
    };
    let realtime_multiple = if inference_ms > 0.0 {
        audio_ms_f / inference_ms
    } else {
        0.0
    };
    let total_ms = elapsed_ms(program_start);
    let peak_rss_bytes = memory::peak_rss_bytes();

    let mut root = Map::new();
    root.insert("tool".into(), json!("tinyasr-probe"));
    root.insert("tinyasrVersion".into(), json!(tinyasr::version()));
    root.insert("mode".into(), json!(mode_name));
    root.insert(
        "inputs".into(),
        json!({
            "wav": args.wav.display().to_string(),
            "asr": args.asr.display().to_string(),
            "vad": args.vad.display().to_string(),
            "par": args.par.as_ref().map(|p| p.display().to_string()),
            "lid": args.lid.as_ref().map(|p| p.display().to_string()),
        }),
    );
    root.insert(
        "audio".into(),
        json!({
            "sampleRate": audio_info.sample_rate,
            "channels": audio_info.channels,
            "bits": audio_info.bits,
            "frames": audio_info.total_frames,
            "durationMs": audio_info.duration_ms,
        }),
    );
    root.insert("language".into(), language_info);
    root.insert("modelLangs".into(), json!(model_langs));
    root.insert("threads".into(), json!(args.threads));
    root.insert("beam".into(), json!(args.beam));
    root.insert(
        "chunkMs".into(),
        json!(args.chunk_frames * 1000 / SAMPLE_RATE),
    );
    root.insert(
        "timing".into(),
        json!({
            "loadMs": round_to(load_ms, 3),
            "detectMs": detect_ms.map(|value| round_to(value, 3)),
            "inferenceMs": round_to(inference_ms, 3),
            "totalMs": round_to(total_ms, 3),
            "audioMs": audio_ms,
            "rtf": round_to(rtf, 4),
            "realtimeMultiple": round_to(realtime_multiple, 3),
        }),
    );
    root.insert(
        "memory".into(),
        json!({
            "peakRssBytes": peak_rss_bytes,
        }),
    );
    if let Value::Object(extra) = &mut mode_result {
        for (key, value) in extra.iter() {
            root.insert(key.clone(), value.clone());
        }
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&Value::Object(root))
            .map_err(|error| format!("serialize result: {error}"))?
    );
    Ok(())
}

fn main() -> ExitCode {
    memory::start_sampler();
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("tinyasr-probe: {error}");
            ExitCode::from(1)
        }
    }
}
