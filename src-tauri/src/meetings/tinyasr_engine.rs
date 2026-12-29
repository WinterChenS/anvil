//! TinyASR final transcription: one frozen language pack, one chunked pass.
//!
//! The recognizer is streamed rather than decoded in one call, for two reasons:
//! a two-hour meeting is hundreds of megabytes of floats if read whole, and
//! `Transcription` reports its pieces as it goes, which is where progress and
//! cancellation come from. Each chunk is pushed with the same 16 kHz mono rules
//! the Whisper path uses (`WavReader`), and TinyASR's own Silero VAD decides
//! where speech is — the app's separate `silero::spans` pass is not used here.
//!
//! Shared assets (VAD, paragraph model, language detector) live once under
//! `<data_root>/models/tinyasr/shared/`; the store resolves their paths. They
//! are required: a missing one is `MODEL_MISSING`, an unreadable or malformed
//! one is `MODEL_INVALID`, never a decoder crash.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::model::{Segment, codes};
use super::tinyasr_model::{TinyAsrPackSpec, TinyAsrPlan, TinyAsrStore};
use super::transcription::{WavReader, conform_script, inference_threads};
use super::{Error, Result};

/// Audio pushed per iteration: one second. It is the cancel and progress
/// granularity (the worst-case response to a cancel is one chunk plus the piece
/// being decoded), and it is large enough that the recognizer's per-call
/// bookkeeping disappears next to the decode.
const CHUNK_FRAMES: usize = 16_000;

/// How much audio `tinylid` looks at: its first 30 seconds, which is all the
/// detector needs and all it uses.
const LID_FRAMES: usize = 30 * 16_000;

/// Transcribe a finished recording in one frozen TinyASR language pack.
///
/// `store` resolves the pack and shared assets, `spec` names the pack and
/// `plan` fixes the language (and whether `tinylid` should detect it from the
/// first 30 s). Returns the segments and the audio length the timestamps were
/// clamped to, the same contract as `transcription::transcribe_with_model`.
pub fn transcribe_tinyasr(
    store: &TinyAsrStore,
    spec: &'static TinyAsrPackSpec,
    plan: &TinyAsrPlan,
    audio: &Path,
    cancel: Arc<AtomicBool>,
    mut on_progress: impl FnMut(i32) + Send + 'static,
) -> Result<(Vec<Segment>, i64)> {
    if cancel.load(Ordering::Relaxed) {
        return Err(cancelled());
    }
    let mut reader = WavReader::open(audio)?;
    let audio_ms = reader.duration_ms();
    if reader.total_frames() == 0 {
        return Err(Error::conflict(
            codes::INVALID_AUDIO,
            "the recording contains no audio",
        ));
    }

    let pack = store.pack_tzf();
    let vad = store.shared_vad();
    let para = store.shared_tinypar();
    let lid = store.shared_tinylid();
    require_file(&pack, "the TinyASR language pack")?;
    require_file(&vad, "the TinyASR voice-activity model")?;
    require_file(&para, "the TinyASR paragraph model")?;
    if plan.detect {
        require_file(&lid, "the TinyASR language detector")?;
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(cancelled());
    }

    let mut models = tinyasr::Models::load_file(&pack, &vad).map_err(|error| {
        Error::conflict(
            codes::MODEL_INVALID,
            format!("the TinyASR models could not be loaded: {error}"),
        )
    })?;
    models.set_para_file(Some(para.as_path())).map_err(|error| {
        Error::conflict(
            codes::MODEL_INVALID,
            format!("the TinyASR paragraph model could not be loaded: {error}"),
        )
    })?;
    let threads = inference_threads().max(1) as usize;
    models.set_threads(threads);

    on_progress(0);

    // Detection needs the first 30 s before the recognizer is created, because
    // `Transcription` takes its one language at construction. Those floats are
    // pushed into the recognizer right after, so they are read once.
    let mut prefix = Vec::new();
    if plan.detect {
        read_prefix(&mut reader, &mut prefix, cancel.as_ref())?;
    }
    let language = if plan.detect {
        detect_language(&lid, &vad, &prefix, &models, plan.language, threads)
    } else {
        plan.language.to_string()
    };

    let mut transcription = tinyasr::Transcription::new(&models, &language, tinyasr::DEFAULT_BEAM)
        .map_err(|error| {
            Error::conflict(
                codes::MODEL_INVALID,
                format!(
                    "TinyASR cannot recognise {language:?} with {}: {error}",
                    spec.file
                ),
            )
        })?;

    let mut segments: Vec<Segment> = Vec::new();
    let mut last_progress = 0_i32;
    if !prefix.is_empty() {
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        transcription.push(&prefix);
        drain(&mut transcription, &mut segments, audio_ms, &language);
        report_progress(&transcription, &mut last_progress, &mut on_progress);
    }

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        let mut chunk = Vec::with_capacity(CHUNK_FRAMES);
        if reader.read_frames(CHUNK_FRAMES, &mut chunk)? == 0 {
            break;
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        transcription.push(&chunk);
        drain(&mut transcription, &mut segments, audio_ms, &language);
        report_progress(&transcription, &mut last_progress, &mut on_progress);
    }

    if cancel.load(Ordering::Relaxed) {
        return Err(cancelled());
    }
    transcription.finish();
    drain(&mut transcription, &mut segments, audio_ms, &language);

    // Renumber after filtering: the page uses the id as a row key, so drops
    // must not leave a gap.
    let mut out: Vec<Segment> = Vec::with_capacity(segments.len());
    for mut segment in segments {
        segment.text = segment.text.trim().to_string();
        // A piece that is only punctuation is the model reacting to noise; it
        // carries nothing and looks broken on screen.
        if segment.text.is_empty() || !segment.text.chars().any(char::is_alphanumeric) {
            continue;
        }
        segment.segment_id = format!("seg-{:05}", out.len() + 1);
        out.push(segment);
    }
    if out.is_empty() {
        return Err(Error::conflict(
            codes::INVALID_AUDIO,
            "no speech was recognised in this audio",
        ));
    }
    on_progress(100);
    Ok((out, audio_ms))
}

fn cancelled() -> Error {
    Error::conflict(codes::CANCELED, "transcription cancelled")
}

fn require_file(path: &Path, what: &str) -> Result<()> {
    if path.is_file() {
        Ok(())
    } else {
        Err(Error::conflict(
            codes::MODEL_MISSING,
            format!("{what} is not installed ({})", path.display()),
        ))
    }
}

/// Pull every finished piece out of the recognizer.
///
/// `Transcription` is an iterator: each `Some(words)` is one piece, formatted
/// by `tinypar` when it is bound (which can reorder the paragraph breaks but
/// never drops text), in the order the audio was spoken.
fn drain(
    transcription: &mut tinyasr::Transcription<'_>,
    out: &mut Vec<Segment>,
    audio_ms: i64,
    language: &str,
) {
    while let Some(words) = transcription.next() {
        if let Some(segment) = words_to_segment(&words, audio_ms, language) {
            out.push(segment);
        }
    }
}

/// Progress from the recognizer's own cursor: where the next piece starts over
/// how much audio it has been given. Capped below 100 because only the caller
/// knows the pass is over and nothing after `finish` can still fail.
fn report_progress(
    transcription: &tinyasr::Transcription<'_>,
    last: &mut i32,
    on_progress: &mut impl FnMut(i32),
) {
    let duration = transcription.duration();
    if duration <= 0.0 {
        return;
    }
    let fraction = (transcription.position() / duration).clamp(0.0, 1.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let percent = ((fraction * 100.0).floor() as i32).clamp(0, 99);
    if percent > *last {
        *last = percent;
        on_progress(percent);
    }
}

/// Collect the first 30 seconds for `tinylid` without reading the whole file.
fn read_prefix(reader: &mut WavReader, out: &mut Vec<f32>, cancel: &AtomicBool) -> Result<()> {
    while out.len() < LID_FRAMES {
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        let want = (LID_FRAMES - out.len()).min(CHUNK_FRAMES);
        if reader.read_frames(want, out)? == 0 {
            break;
        }
    }
    Ok(())
}

/// The language the recognizer should run in.
///
/// `tinylid` is asked among the pack's own languages (`Models::langs`); any
/// failure — a detector that cannot be loaded, a clip with no speech in it, an
/// answer outside the pack — falls back to the plan's language, because a
/// silent preview is worse than the default language.
fn detect_language(
    lid_path: &Path,
    vad_path: &Path,
    prefix: &[f32],
    models: &tinyasr::Models,
    fallback: &'static str,
    threads: usize,
) -> String {
    if prefix.is_empty() {
        return fallback.to_string();
    }
    let mut lid = match tinyasr::lid::Model::from_file(lid_path) {
        Ok(model) => model,
        Err(error) => {
            crate::log::warn(format!(
                "meetings: the TinyASR language detector could not be loaded ({error}); using {fallback}"
            ));
            return fallback.to_string();
        }
    };
    match fs::read(vad_path) {
        Ok(bytes) => {
            if let Err(error) = lid.set_vad(&bytes) {
                crate::log::warn(format!(
                    "meetings: tinylid cannot use the voice-activity model ({error}); detecting on the raw audio"
                ));
            }
        }
        Err(error) => crate::log::warn(format!(
            "meetings: the voice-activity model could not be read for tinylid ({error}); detecting on the raw audio"
        )),
    }
    lid.set_threads(threads);
    // `detect` is handed the pack's own language codes and only ever answers
    // with one of them (or nothing), so its answer needs no second check.
    let candidates = models.langs();
    match lid.detect(prefix, &candidates) {
        Some((detected, _confidence)) => detected,
        None => fallback.to_string(),
    }
}

/// Join recognized words into text: a `join` word (Chinese characters, Khmer
/// syllables, attached punctuation) is written without a space before it, and
/// every other word gets one. `tinypar` line breaks are words of their own and
/// never take a leading space.
pub(crate) fn join_words<'a>(words: impl IntoIterator<Item = &'a tinyasr::Word>) -> String {
    let mut text = String::new();
    for word in words {
        if !text.is_empty() && !word.join {
            let last = text.chars().last();
            let first = word.text.chars().next();
            let adjacent = last.is_some_and(char::is_whitespace)
                || first.is_some_and(char::is_whitespace);
            if !adjacent {
                text.push(' ');
            }
        }
        text.push_str(&word.text);
    }
    text
}

/// One piece of words as a transcript line: the caller's clock, clamped to the
/// audio, with the same punctuation filter the Whisper path applies. Chinese
/// text is converted to the script this machine is set to, the same rule the
/// Whisper path uses (`conform_script`).
fn words_to_segment(words: &[tinyasr::Word], audio_ms: i64, language: &str) -> Option<Segment> {
    let first = words.first()?;
    let last = words.last()?;
    let text = join_words(words.iter());
    let text = if language.to_ascii_lowercase().starts_with("zh") {
        conform_script(&text)
    } else {
        text
    };
    let text = text.trim().to_string();
    if !text.chars().any(char::is_alphanumeric) {
        return None;
    }
    let start_ms = ((first.start * 1000.0).round() as i64).clamp(0, audio_ms);
    let end_ms = ((last.end * 1000.0).round() as i64)
        .clamp(0, audio_ms)
        .max(start_ms);
    Some(Segment {
        segment_id: String::new(),
        start_ms,
        end_ms,
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meetings::model;
    use crate::meetings::tinyasr_model;

    fn temp_root(tag: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "anvil-tinyasr-engine-{tag}-{}-{}",
            std::process::id(),
            model::new_id()
        ));
        std::fs::create_dir_all(&root).expect("temp root");
        root
    }

    fn word(text: &str, start: f32, end: f32, join: bool) -> tinyasr::Word {
        tinyasr::Word {
            text: text.to_string(),
            start,
            end,
            join,
        }
    }

    fn write_wav(path: &Path, channels: u16, samples: &[i16]) {
        let data_len = (samples.len() * 2) as u32;
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&16_000u32.to_le_bytes());
        out.extend_from_slice(&(16_000 * u32::from(channels) * 2).to_le_bytes());
        out.extend_from_slice(&(channels * 2).to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for sample in samples {
            out.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(path, out).expect("write wav");
    }

    fn sample_plan() -> &'static TinyAsrPackSpec {
        tinyasr_model::pack_spec("tinyasr-en-es-it-pt").expect("english pack")
    }

    #[test]
    fn words_join_by_their_flag_and_become_a_clamped_segment() {
        // Chinese characters carry `join`, so they are written without spaces;
        // English words do not.
        let words = vec![
            word("你", 0.2, 0.3, true),
            word("好", 0.3, 0.4, true),
            word("world", 1.5, 1.7, false),
        ];
        let segment = words_to_segment(&words, 2_000, "en").expect("segment");
        assert_eq!(segment.text, "你好 world");
        assert_eq!(segment.start_ms, 200);
        assert_eq!(segment.end_ms, 1_700);
        assert!(segment.segment_id.is_empty(), "ids are assigned on renumbering");

        // A word whose end is past the audio is clamped to the audio, and a
        // reversed range cannot reach the store.
        let late = vec![word("late", 4.5, 9.0, false)];
        let segment = words_to_segment(&late, 5_000, "en").expect("segment");
        assert_eq!(segment.start_ms, 4_500);
        assert_eq!(segment.end_ms, 5_000);

        let reversed = vec![word("odd", 2.0, 1.0, false)];
        let segment = words_to_segment(&reversed, 5_000, "en").expect("segment");
        assert!(segment.end_ms >= segment.start_ms);
    }

    #[test]
    fn empty_and_punctuation_only_pieces_are_dropped() {
        assert!(words_to_segment(&[], 1_000, "en").is_none());
        assert!(words_to_segment(&[word("...", 0.0, 0.1, false)], 1_000, "en").is_none());
        assert!(words_to_segment(&[word("。", 0.0, 0.1, true)], 1_000, "zh-Hans").is_none());
        assert!(words_to_segment(&[word("hi", 0.0, 0.1, false)], 1_000, "en").is_some());
    }

    #[test]
    fn a_tinypar_line_break_does_not_add_a_space_before_it() {
        let words = vec![
            word("first", 0.0, 0.2, false),
            word("\n", 0.2, 0.2, false),
            word("second", 0.2, 0.4, false),
        ];
        assert_eq!(join_words(words.iter()), "first\nsecond");
    }

    #[test]
    fn an_empty_recording_is_invalid_audio() {
        // Before any model is touched: a recording with no samples can never
        // produce a transcript, whatever is installed.
        let root = temp_root("empty");
        let audio = root.join("audio.wav");
        write_wav(&audio, 1, &[]);
        let store = TinyAsrStore::new(&root, sample_plan());
        let plan = tinyasr_model::plan_for_setting("en", "en-US");
        let error = transcribe_tinyasr(
            &store,
            store.spec(),
            &plan,
            &audio,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .expect_err("no audio");
        assert!(matches!(
            error,
            Error::Conflict { ref code, .. } if code == codes::INVALID_AUDIO
        ));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn missing_assets_are_reported_as_model_missing() {
        let root = temp_root("missing");
        let audio = root.join("audio.wav");
        write_wav(&audio, 1, &[0; 160]);
        let store = TinyAsrStore::new(&root, sample_plan());
        let mut plan = tinyasr_model::plan_for_setting("en", "en-US");
        plan.detect = true;
        let error = transcribe_tinyasr(
            &store,
            store.spec(),
            &plan,
            &audio,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .expect_err("no models installed");
        assert!(matches!(
            error,
            Error::Conflict { ref code, .. } if code == codes::MODEL_MISSING
        ));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_cancelled_job_stops_before_loading_the_model() {
        let root = temp_root("cancel");
        let audio = root.join("audio.wav");
        write_wav(&audio, 1, &[0; 160]);
        let store = TinyAsrStore::new(&root, sample_plan());
        let plan = tinyasr_model::plan_for_setting("en", "en-US");
        let error = transcribe_tinyasr(
            &store,
            store.spec(),
            &plan,
            &audio,
            Arc::new(AtomicBool::new(true)),
            |_| {},
        )
        .expect_err("cancelled");
        assert!(matches!(
            error,
            Error::Conflict { ref code, .. } if code == codes::CANCELED
        ));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    #[ignore = "needs ANVIL_TINYASR_DATA_ROOT (a data root with a TinyASR pack installed) and ANVIL_TINYASR_WAV; optional ANVIL_TINYASR_SETTING / ANVIL_TINYASR_LOCALE"]
    fn a_real_tinyasr_transcript_covers_the_audio() {
        let root = std::env::var("ANVIL_TINYASR_DATA_ROOT").expect("ANVIL_TINYASR_DATA_ROOT");
        let wav = std::env::var("ANVIL_TINYASR_WAV").expect("ANVIL_TINYASR_WAV");
        let locale = std::env::var("ANVIL_TINYASR_LOCALE").unwrap_or_else(|_| "zh-CN".to_string());
        let spec = tinyasr_model::pack_for_locale(&locale);
        let store = TinyAsrStore::new(Path::new(&root), spec);
        store.verify().expect("installed pack verifies");
        let setting = std::env::var("ANVIL_TINYASR_SETTING").unwrap_or_else(|_| "system".to_string());
        let plan = tinyasr_model::plan_for_setting(&setting, &locale);
        let (segments, audio_ms) = transcribe_tinyasr(
            &store,
            spec,
            &plan,
            Path::new(&wav),
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .expect("transcribed");
        println!("tinyasr: {audio_ms} ms, {} segment(s)", segments.len());
        for segment in &segments {
            println!(
                "tinyasr: {:>6}..{:>6} {}",
                segment.start_ms, segment.end_ms, segment.text
            );
        }
        assert!(!segments.is_empty());
        for (index, segment) in segments.iter().enumerate() {
            assert!(segment.start_ms >= 0 && segment.end_ms <= audio_ms);
            assert!(segment.end_ms >= segment.start_ms);
            assert_eq!(segment.segment_id, format!("seg-{:05}", index + 1));
        }
    }
}
