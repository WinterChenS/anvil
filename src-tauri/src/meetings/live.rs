//! The rolling transcript: what the floating window shows while a meeting is
//! still being recorded.
//!
//! The final transcript is a whole-file pass after the audio is sealed, which is
//! the right trade for accuracy but tells the user nothing during the meeting.
//! This module runs a second, deliberately cheap pass while the recorder is
//! writing: every completed window of the in-flight file is mixed to mono,
//! transcribed on its own, and appended to a short ring of lines with absolute
//! timestamps.
//!
//! Three decisions worth knowing:
//!
//! * **Speech, not the clock.** whisper.cpp has no incremental mode that keeps
//!   its context across calls, so a "live" transcript is a series of passes over
//!   finished utterances. Cutting on a fixed window means the text for a
//!   sentence that ended at second 3 waits until second 20 — so the cut is on
//!   silence, decided by Silero VAD with the reference implementation's engine
//!   and thresholds: a segment closes when the speaker pauses, and only then is
//!   it sent. A sentence is in the transcript a second or two after it is
//!   spoken, instead of up to a window later.
//! * **Best effort.** A pass that fails, or that the user's CPU cannot keep up
//!   with, must never affect the recording or the final transcript. Every error
//!   is swallowed into `last_error`.
//! * **One engine at a time.** whisper-rs refuses a second concurrent run, so
//!   the pass holds its model while it runs and the recorder joins it before
//!   queueing the final transcription.
//!
//! Two engines can run this pass. Whisper still decodes one VAD-closed sentence
//! at a time; TinyASR keeps one streaming `Session` over the same growing
//! `audio.wav.partial` and maps its `Commit`/`Partial`/`Replace` events onto the
//! view, so the preview text arrives as words are spoken instead of per
//! sentence. Both read the file the same way (`slice`/`TAIL_MS`/`MAX_READ_MS`/
//! `TICK`), both mark a decode in progress for crash detection, and neither
//! may affect the recording or the final transcript when it fails.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;

use super::capture::RECORD_RATE;
use super::silero;
use super::layout::{MeetingLayout, probe_wav};
use super::model::{Segment, codes};
use super::tinyasr_engine;
use super::tinyasr_model::{TinyAsrPackSpec, TinyAsrPlan, TinyAsrStore};
use super::wav::HEADER_BYTES;

/// The end of the file is not trusted: the last moments may be the start of a
/// word whose tail has not been written yet, and the VAD has to see the pause
/// that closes a sentence in any case.
const TAIL_MS: u64 = 700;

/// How far the text may fall behind the audio before the page says so.
const LAG_MS: u64 = 12_000;

/// The reference's rule, and now this one's: a VAD segment is decoded the moment
/// it closes. Nothing is batched, nothing is pre-empted, because that is what
/// makes the text arrive while the meeting is still being listened to.
/// Never read more than this in one go; the buffer is a tail, not the file.
const MAX_READ_MS: u64 = 25_000;

/// Written before a decode and removed after one.
///
/// If the process is gone and this file is still there, the last run died inside
/// a decode — a native crash there leaves no Rust panic to catch. The next run
/// then leaves the live pass off and says why, instead of crash-looping the app
/// on a machine where the model cannot run.
const CRASH_MARK: &str = "live-decode.running";

/// Lines the ring keeps. The floating window shows the last two.
const RING: usize = 8;

/// How often the writer is asked whether a new window is complete.
const TICK: std::time::Duration = std::time::Duration::from_millis(500);

/// One transcribed line, with its absolute position in the meeting.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Line {
    pub at_ms: i64,
    pub text: String,
}

/// What the floating window reads.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveView {
    /// Most recent lines last.
    pub lines: Vec<Line>,
    /// Audio covered so far, in milliseconds of the meeting.
    pub covered_ms: i64,
    /// Set when the last pass failed; the page shows it instead of pretending
    /// the transcript is simply quiet.
    pub error: Option<String>,
    /// The pass is behind: the user should know the text lags.
    pub lagging: bool,
    /// Unconfirmed text still being re-decoded (TinyASR `Partial`). It is
    /// replacement semantics, not a line: it never enters `lines`, and a
    /// commit or finish clears or replaces it.
    #[serde(default)]
    pub partial: String,
}

/// Shared between the pass thread and the commands that read it.
#[derive(Default)]
pub struct Live {
    view: Mutex<LiveView>,
    stop: AtomicBool,
}

impl Live {
    #[must_use]
    pub fn snapshot(&self) -> LiveView {
        self.view
            .lock()
            .map(|view| view.clone())
            .unwrap_or_default()
    }

    fn push(&self, lines: &[Segment], base_ms: i64, covered_ms: i64) {
        if let Ok(mut view) = self.view.lock() {
            for segment in lines {
                view.lines.push(Line {
                    at_ms: base_ms + segment.start_ms,
                    text: segment.text.clone(),
                });
            }
            if view.lines.len() > RING {
                let excess = view.lines.len() - RING;
                view.lines.drain(0..excess);
            }
            view.covered_ms = covered_ms;
            view.error = None;
        }
    }

    /// Append final lines (TinyASR `Commit`) to the ring and drop the open
    /// preview: committed words are final, so showing them twice would read as
    /// a stutter.
    pub fn commit(&self, lines: &[Line]) {
        if let Ok(mut view) = self.view.lock() {
            view.lines.extend(lines.iter().cloned());
            if view.lines.len() > RING {
                let excess = view.lines.len() - RING;
                view.lines.drain(0..excess);
            }
            view.partial.clear();
            view.error = None;
        }
    }

    /// Swap the visible lines for the engine's replacement (TinyASR `Replace`,
    /// emitted at `finish` with the paragraph model bound). This is a preview
    /// only: the final transcript is a separate whole-file pass.
    pub fn replace(&self, lines: &[Line]) {
        if let Ok(mut view) = self.view.lock() {
            let start = lines.len().saturating_sub(RING);
            view.lines = lines[start..].to_vec();
            view.partial.clear();
        }
    }

    /// Set the unconfirmed preview text, replacing whatever was there:
    /// TinyASR's `Partial` is a full replacement, never an append.
    pub fn set_partial(&self, partial: String) {
        if let Ok(mut view) = self.view.lock() {
            view.partial = partial;
        }
    }

    pub fn clear_partial(&self) {
        if let Ok(mut view) = self.view.lock() {
            view.partial.clear();
        }
    }

    pub fn set_covered(&self, covered_ms: i64) {
        if let Ok(mut view) = self.view.lock() {
            view.covered_ms = covered_ms;
        }
    }

    #[must_use]
    pub fn covered_ms(&self) -> i64 {
        self.view.lock().map(|view| view.covered_ms).unwrap_or(0)
    }

    fn set_lagging(&self, lagging: bool) {
        if let Ok(mut view) = self.view.lock() {
            view.lagging = lagging;
        }
    }

    fn fail(&self, code: &str) {
        if let Ok(mut view) = self.view.lock() {
            view.error = Some(code.to_string());
        }
    }

    /// Ask the pass to stop. The thread finishes the block it is on — neither
    /// engine can be interrupted mid-decode — so the caller joins it.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The stable code at the front of an engine message (`vad_unavailable: ...`).
///
/// The page translates codes into sentences; anything after the colon is detail
/// for the log, not for the panel.
fn engine_code(message: &str) -> &str {
    message
        .split_once(':')
        .map_or(message, |(code, _)| code)
        .trim()
}

/// Which engine the rolling preview runs.
///
/// Owned values only: the pass runs on its own thread, and the models are
/// loaded there (never shared with the final job) so a crash inside native
/// inference leaves a crash mark rather than a poisoned shared handle.
pub enum LiveSpec {
    Whisper {
        model: PathBuf,
        language: String,
    },
    TinyAsr {
        store: TinyAsrStore,
        spec: &'static TinyAsrPackSpec,
        plan: TinyAsrPlan,
    },
}

/// A live pass running alongside one recording.
pub struct Pass {
    live: Arc<Live>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Pass {
    /// Start transcribing `partial` as it grows, until [`Pass::finish`].
    pub fn start(layout: MeetingLayout, meeting_id: &str, spec: LiveSpec) -> Self {
        let live = Arc::new(Live::default());
        let thread_live = Arc::clone(&live);
        let id = meeting_id.to_string();
        let thread = std::thread::Builder::new()
            .name("meeting-live".to_string())
            .spawn(move || run(&layout, &id, spec, thread_live))
            .ok();
        Self { live, thread }
    }

    #[must_use]
    pub fn live(&self) -> Arc<Live> {
        Arc::clone(&self.live)
    }

    /// Stop and wait for the engine to be free again.
    ///
    /// Waiting matters: the final transcription is queued right after this, and
    /// whisper-rs refuses to run two jobs at once while TinyASR would load a
    /// second copy of the pack. A pass stuck on a slow block must not turn the
    /// final transcript into `job_busy`.
    pub fn finish(mut self) {
        self.live.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Pass {
    fn drop(&mut self) {
        self.live.stop();
    }
}

/// The loop: pick the engine and run its pass until [`Pass::finish`].
fn run(layout: &MeetingLayout, meeting_id: &str, spec: LiveSpec, live: Arc<Live>) {
    match spec {
        LiveSpec::Whisper { model, language } => {
            run_whisper(layout, meeting_id, &model, &language, live);
        }
        LiveSpec::TinyAsr { store, spec, plan } => {
            run_tinyasr(layout, meeting_id, &store, spec, plan, live);
        }
    }
}

/// The Whisper loop: read what the recorder has written, let the VAD close
/// sentences, send each finished one to the engine, append the text.
fn run_whisper(
    layout: &MeetingLayout,
    meeting_id: &str,
    model: &Path,
    language: &str,
    live: Arc<Live>,
) {
    let Ok(partial) = layout.partial_audio(meeting_id) else {
        return;
    };
    // Last time this machine tried, it died mid-decode. Recording without a live
    // preview is bad; killing the app over it is worse.
    let mark = layout.live_mark();
    if mark.exists() {
        crate::log::error(
            "meetings: the previous run died inside a live decode; the live transcript is              disabled for this recording (the final transcript is unaffected)",
        );
        let _ = std::fs::remove_file(&mark);
        return;
    }
    // Reading and decoding are separate threads, the way the reference pipeline
    // is built: VAD segments go over a queue and the decoder takes them one at a
    // time. On one thread a four-second decode stopped the reader for four
    // seconds, so the text fell behind the audio by every decode's length.
    let (queue, work) = std::sync::mpsc::channel::<silero::Utterance>();
    let decode_mark = mark.clone();
    let decode_model = model.to_path_buf();
    let decode_language = language.to_string();
    let decode_live = Arc::clone(&live);
    let decoder = std::thread::Builder::new()
        .name("meeting-live-decode".to_string())
        .spawn(move || {
            decode_loop(
                work,
                &decode_model,
                &decode_language,
                &decode_live,
                &decode_mark,
            )
        })
        .ok();

    let mut segmenter = match silero::Segmenter::new(silero::Purpose::Live) {
        Ok(segmenter) => segmenter,
        Err(error) => {
            // The page reads `view.error` as a stable code (that is what it
            // translates), so the code goes there and the detail goes to the
            // log. Before this, the thread simply died and the panel waited on
            // a live view nothing would ever update.
            crate::log::error(format!(
                "meetings: the live transcript cannot start: it needs the voice-activity model ({error})"
            ));
            live.fail(engine_code(&error));
            return;
        }
    };
    // Audio is fed in order and nothing is skipped, so the session's own clock is
    // the meeting's clock: the VAD reports positions that need no correction.
    let mut fed_ms: u64 = 0;

    loop {
        if live.stop.load(Ordering::Relaxed) {
            break;
        }
        std::thread::sleep(TICK);
        if live.stop.load(Ordering::Relaxed) {
            break;
        }

        let Ok(probe) = probe_wav(&partial) else {
            continue;
        };
        if probe.duration_ms <= 0 {
            continue;
        }
        let available = probe.duration_ms as u64;
        if available <= fed_ms + TAIL_MS {
            continue;
        }

        let want = (available - fed_ms).min(MAX_READ_MS);
        let samples = match slice(partial.as_path(), fed_ms, want) {
            Ok(samples) => samples,
            Err(error) => {
                live.fail(error);
                continue;
            }
        };
        if samples.is_empty() {
            continue;
        }
        fed_ms += (samples.len() as u64 * 1000) / u64::from(RECORD_RATE);
        // More than a handful of seconds of audio waiting is a backlog worth
        // admitting: on a slow machine the text trails the speaker.
        live.set_lagging(fed_ms.saturating_sub(live.covered_ms().max(0) as u64) > LAG_MS);

        let utterances = match segmenter.push(&samples) {
            Ok(utterances) => utterances,
            Err(error) => {
                crate::log::error(format!("meetings: the live transcript stopped: {error}"));
                live.fail(engine_code(&error));
                break;
            }
        };
        for utterance in utterances {
            if queue.send(utterance).is_err() {
                break;
            }
        }
    }

    // Closing the queue is what tells the decoder to finish; the final
    // transcription runs after this returns, so the join keeps the engine free.
    drop(queue);
    if let Some(decoder) = decoder {
        let _ = decoder.join();
    }
}

/// The TinyASR loop: read the growing `audio.wav.partial` in chunks and push
/// them straight into one streaming `Session`.
///
/// Unlike Whisper, TinyASR keeps its own VAD and context across pushes, so no
/// Segmenter or decoder queue sits in between: one loop, one thread, one
/// session. The models and the session live in this same stack frame because
/// `Session` borrows `Models` — storing them in a struct would need a
/// self-reference to keep both alive.
fn run_tinyasr(
    layout: &MeetingLayout,
    meeting_id: &str,
    store: &TinyAsrStore,
    spec: &'static TinyAsrPackSpec,
    plan: TinyAsrPlan,
    live: Arc<Live>,
) {
    let Ok(partial) = layout.partial_audio(meeting_id) else {
        return;
    };
    // A previous process died inside native inference: recording without a
    // preview is bad, crash-looping the app over it is worse.
    let mark = layout.live_mark();
    if mark.exists() {
        crate::log::error(
            "meetings: the previous run died inside a live decode; the live transcript is disabled for this recording (the final transcript is unaffected)",
        );
        let _ = std::fs::remove_file(&mark);
        return;
    }
    let mut models = match tinyasr::Models::load_file(store.pack_tzf(), store.shared_vad()) {
        Ok(models) => models,
        Err(error) => {
            crate::log::error(format!(
                "meetings: the live transcript cannot load the TinyASR model ({error})"
            ));
            live.fail(codes::MODEL_INVALID);
            return;
        }
    };
    // The paragraph model is optional for streaming; when it is installed,
    // `finish` emits `Replace` with paragraph-formatted lines.
    let para = store.shared_tinypar();
    if para.is_file()
        && let Err(error) = models.set_para_file(Some(para.as_path()))
    {
        crate::log::warn(format!(
            "meetings: the live transcript cannot use the TinyASR paragraph model ({error}); continuing without it"
        ));
    }
    models.set_threads(super::transcription::inference_threads().max(1) as usize);
    // Live never waits for language identification: `auto` starts in the
    // plan's default language so text arrives as the speaker talks; the final
    // pass is the one that runs tinylid (the plan's `detect` is ignored here).
    let mut session = match tinyasr::Session::new(&models, plan.language, tinyasr::Options::default())
    {
        Ok(session) => session,
        Err(error) => {
            crate::log::error(format!(
                "meetings: the live transcript cannot recognise {:?} with {} ({error})",
                plan.language, spec.file
            ));
            live.fail(codes::MODEL_INVALID);
            return;
        }
    };

    let mut fed_ms: u64 = 0;
    loop {
        if live.stop.load(Ordering::Relaxed) {
            break;
        }
        std::thread::sleep(TICK);
        if live.stop.load(Ordering::Relaxed) {
            break;
        }

        let Ok(probe) = probe_wav(&partial) else {
            continue;
        };
        if probe.duration_ms <= 0 {
            continue;
        }
        let available = probe.duration_ms as u64;
        if available <= fed_ms + TAIL_MS {
            continue;
        }

        let want = (available - fed_ms).min(MAX_READ_MS);
        let samples = match slice(partial.as_path(), fed_ms, want) {
            Ok(samples) => samples,
            Err(error) => {
                live.fail(error);
                continue;
            }
        };
        if samples.is_empty() {
            continue;
        }
        fed_ms += (samples.len() as u64 * 1000) / u64::from(RECORD_RATE);

        // The mark goes down before the push and comes up after it: a process
        // that dies inside native inference leaves it behind for the next run.
        let _ = std::fs::write(&mark, b"1");
        let events = session.push(&samples);
        let _ = std::fs::remove_file(&mark);
        apply_events(&live, events);
        live.set_covered(fed_ms as i64);
    }

    // Freeze what was heard. The last `Partial` becomes a `Commit` here, and
    // with the paragraph model bound a `Replace` may reformat the preview.
    let _ = std::fs::write(&mark, b"1");
    let events = session.finish();
    let _ = std::fs::remove_file(&mark);
    apply_events(&live, events);
    live.clear_partial();
}

/// Feed TinyASR's streaming events into the view the floating window reads.
///
/// `Commit` words are final and appended as lines; `Partial` is replacement
/// text for the open tail and never enters the line ring; `Eou` is a diagnostic
/// with no text of its own; `Replace` (only at `finish` with `tinypar`) swaps
/// the preview lines. None of this reaches the final transcript.
fn apply_events(live: &Live, events: Vec<tinyasr::Event>) {
    for event in events {
        match event {
            tinyasr::Event::Commit(words) => {
                let lines = lines_from_words(&words);
                live.commit(&lines);
            }
            tinyasr::Event::Partial { open, tail } => {
                let text = tinyasr_engine::join_words(open.iter().chain(tail.iter()));
                live.set_partial(text.trim().to_string());
            }
            tinyasr::Event::Eou { .. } => {}
            tinyasr::Event::Replace(words) => {
                live.replace(&lines_from_words(&words));
            }
        }
    }
}

/// One piece of words as preview lines: one line per `tinypar` break, with
/// times converted from the engine's seconds to the meeting's milliseconds.
fn lines_from_words(words: &[tinyasr::Word]) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    let mut current = String::new();
    let mut start_ms: Option<i64> = None;
    let flush = |lines: &mut Vec<Line>, current: &mut String, start_ms: &mut Option<i64>| {
        let text = current.trim();
        if !text.is_empty() {
            lines.push(Line {
                at_ms: start_ms.unwrap_or(0).max(0),
                text: text.to_string(),
            });
        }
        current.clear();
        *start_ms = None;
    };
    for word in words {
        if word.text.chars().all(|ch| ch == '\n') {
            flush(&mut lines, &mut current, &mut start_ms);
            continue;
        }
        for (index, piece) in word.text.split('\n').enumerate() {
            if index > 0 {
                flush(&mut lines, &mut current, &mut start_ms);
            }
            if piece.is_empty() {
                continue;
            }
            if start_ms.is_none() {
                start_ms = Some((word.start * 1000.0).round() as i64);
            }
            if !current.is_empty() && !word.join {
                let last = current.chars().last();
                let first = piece.chars().next();
                let adjacent = last.is_some_and(char::is_whitespace)
                    || first.is_some_and(char::is_whitespace);
                if !adjacent {
                    current.push(' ');
                }
            }
            current.push_str(piece);
        }
    }
    flush(&mut lines, &mut current, &mut start_ms);
    lines
}

/// The decoder: one engine, one sentence at a time, in the order they were said.
///
/// This is the reference's worker, minus the pool — their `NUM_WORKERS` is 1 too.
fn decode_loop(
    work: std::sync::mpsc::Receiver<silero::Utterance>,
    model: &Path,
    language: &str,
    live: &Live,
    mark: &Path,
) {
    if mark.exists() {
        // Left behind by a process that died inside a decode. The live pass is
        // off for this recording; the final transcript is unaffected.
        crate::log::error(
            "meetings: the previous run died inside a live decode; the live transcript is disabled for this recording (the final transcript is unaffected)",
        );
        let _ = std::fs::remove_file(mark);
        return;
    }
    let threads = super::transcription::inference_threads();
    let mut engine = match super::transcription::LiveEngine::load(model, language, threads) {
        Ok(engine) => engine,
        Err(error) => {
            crate::log::error(format!(
                "meetings: the live transcript cannot load the model: {} ({})",
                error.code(),
                error
            ));
            live.fail(error.code());
            return;
        }
    };

    while let Ok(utterance) = work.recv() {
        if live.stop.load(Ordering::Relaxed) {
            return;
        }
        crate::log::info(format!(
            "meetings: live decode started at {} ms ({} samples)",
            utterance.start_ms,
            utterance.samples.len()
        ));
        // The mark goes down before the decode and comes up after it: a process
        // that dies here leaves it behind for the next run to find.
        let _ = std::fs::write(mark, b"1");
        let started = std::time::Instant::now();
        match engine.transcribe(&utterance.samples) {
            Ok(segments) => {
                let _ = std::fs::remove_file(mark);
                crate::log::info(format!(
                    "meetings: live decode finished in {:?}, {} line(s)",
                    started.elapsed(),
                    segments.len()
                ));
                // One utterance is one line: the engine's timestamps are relative
                // to the piece, not to the meeting.
                let placed: Vec<Segment> = segments
                    .iter()
                    .map(|segment| Segment {
                        start_ms: 0,
                        ..segment.clone()
                    })
                    .collect();
                live.push(&placed, utterance.start_ms as i64, utterance.end_ms as i64);
            }
            Err(error) => {
                let _ = std::fs::remove_file(mark);
                // One sentence failing is not fatal: say so and keep listening.
                crate::log::warn(format!(
                    "meetings: a live sentence failed to decode: {} ({})",
                    error.code(),
                    error
                ));
                live.fail(error.code());
            }
        }
    }
}

/// Read `ms` of the in-flight file from `start_ms`, mixed to mono.
///
/// The file is still being written, so its header may lag behind the bytes: the
/// slice is measured from the data chunk start, not from a declared size.
fn slice(path: &Path, start_ms: u64, ms: u64) -> Result<Vec<f32>, &'static str> {
    let mut file = std::fs::File::open(path).map_err(|_| "storage_unavailable")?;
    let length = file.metadata().map_err(|_| "storage_unavailable")?.len();
    if length <= HEADER_BYTES {
        return Ok(Vec::new());
    }
    let frames_available = (length - HEADER_BYTES) / 4; // stereo PCM16
    let start_frame = (start_ms * u64::from(RECORD_RATE)) / 1000;
    if start_frame >= frames_available {
        return Ok(Vec::new());
    }
    let frames = ((ms * u64::from(RECORD_RATE)) / 1000).min(frames_available - start_frame);
    let bytes = frames * 4;
    let offset = HEADER_BYTES + start_frame * 4;
    file.seek(SeekFrom::Start(offset)).map_err(|_| "storage_unavailable")?;
    let mut raw = vec![0_u8; bytes as usize];
    file.read_exact(&mut raw).map_err(|_| "storage_unavailable")?;

    Ok(raw
        .chunks_exact(4)
        .map(|frame| {
            let left = f32::from(i16::from_le_bytes([frame[0], frame[1]])) / 32_768.0;
            let right = f32::from(i16::from_le_bytes([frame[2], frame[3]])) / 32_768.0;
            // Mic-only writes the same source twice; summing would double it.
            if left == right {
                left
            } else {
                (left + right).clamp(-1.0, 1.0)
            }
        })
        .collect())
}

#[cfg(test)]
mod probe {
    //! The live thread's exact order, as a test: VAD session first, then the
    //! decoder, then audio through both. If this dies, the app's crash is here
    //! and not in the UI.

    use super::*;

    #[test]
    #[ignore = "needs ANVIL_WHISPER_MODEL and ANVIL_WHISPER_WAV"]
    fn a_vad_session_and_a_decoder_in_one_thread() {
        let model = std::env::var("ANVIL_WHISPER_MODEL").expect("ANVIL_WHISPER_MODEL");
        let wav = std::env::var("ANVIL_WHISPER_WAV").expect("ANVIL_WHISPER_WAV");
        let samples = super::super::transcription::read_audio(Path::new(&wav)).expect("audio");

        let mut segmenter = silero::Segmenter::new(silero::Purpose::Live).expect("vad");
        println!("vad: up");

        let mut engine =
            super::super::transcription::LiveEngine::load(
                Path::new(&model),
                "zh",
                super::super::transcription::inference_threads(),
            )
            .expect("load");
        println!("whisper: up");

        // Audio through the VAD first, the way the loop does it.
        let mut utterances = Vec::new();
        for block in samples.chunks(16_000) {
            match segmenter.push(block) {
                Ok(found) => utterances.extend(found),
                Err(error) => println!("vad: {error}"),
            }
        }
        println!("vad: {} utterance(s)", utterances.len());

        // Every utterance, with its wall time: this is the number that decides
        // whether the live text keeps up. One decode per sentence, in order, no
        // batching — the same shape the reference pipeline has.
        let mut audio_ms = 0_u64;
        let mut decode_ms = 0_u128;
        for utterance in &utterances {
            let started = std::time::Instant::now();
            match engine.transcribe(&utterance.samples) {
                Ok(segments) => {
                    let text: String = segments.iter().map(|s| s.text.clone()).collect();
                    println!(
                        "decode: {:>5} ms audio -> {:>5} ms wall  {}",
                        utterance.samples.len() as u64 * 1000 / 16_000,
                        started.elapsed().as_millis(),
                        text.trim()
                    );
                    audio_ms += utterance.samples.len() as u64 * 1000 / 16_000;
                    decode_ms += started.elapsed().as_millis();
                }
                Err(error) => println!("decode: error {}", error.code()),
            }
        }
        if audio_ms > 0 {
            println!(
                "decode: {} utterance(s), {} ms audio in {} ms wall ({:.2}x realtime)",
                utterances.len(),
                audio_ms,
                decode_ms,
                audio_ms as f64 / decode_ms.max(1) as f64
            );
        }
        println!("survived");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meetings::model;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "anvil-live-{tag}-{}-{}",
            std::process::id(),
            model::new_id()
        ));
        std::fs::create_dir_all(&root).expect("temp root");
        root
    }

    /// A partial file shaped like the recorder's: stereo, header still saying
    /// zero bytes because the last seal has not landed.
    fn write_partial(layout: &MeetingLayout, id: &str, seconds: u64) {
        std::fs::create_dir_all(layout.item_dir(id).expect("dir")).expect("mkdir");
        let frames = u64::from(RECORD_RATE) * seconds;
        let mut sink = super::super::wav::WavSink::create(
            &layout.partial_audio(id).expect("partial"),
            2,
            RECORD_RATE,
        )
        .expect("wav");
        let mut block = Vec::new();
        for index in 0..frames {
            let value = ((index % 200) as i16 - 100) * 100;
            block.push(value); // microphone
            block.push(value / 2); // system
        }
        sink.write(&block).expect("write");
        // Deliberately no `finish`: the header keeps saying 0, like a crash.
    }

    #[test]
    fn a_slice_reads_the_window_it_was_asked_for() {
        let root = temp_root("slice");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let id = model::new_id();
        write_partial(&layout, &id, 5);

        let partial = layout.partial_audio(&id).expect("partial");
        let samples = slice(&partial, 0, 1_000).expect("slice");
        assert_eq!(samples.len(), RECORD_RATE as usize, "one second of mono");
        // The two tracks are summed, not averaged: -100*100/32768 * 1.5.
        assert!(samples[0] < 0.0);

        // A window past the end yields nothing rather than an error: the pass
        // simply waits for more audio.
        assert!(slice(&partial, 10_000, 20_000).expect("past end").is_empty());
    }

    #[test]
    fn the_ring_keeps_the_last_lines_and_reports_coverage() {
        let live = Live::default();
        for batch in 0..4 {
            let segments: Vec<Segment> = (0..3)
                .map(|index| Segment {
                    segment_id: format!("s{batch}{index}"),
                    start_ms: index * 100,
                    end_ms: index * 100 + 90,
                    text: format!("line {batch}-{index}"),
                })
                .collect();
            live.push(&segments, batch * 20_000, (batch as i64 + 1) * 20_000);
        }
        let view = live.snapshot();
        assert_eq!(view.lines.len(), RING, "the ring is bounded");
        assert_eq!(view.lines.last().expect("last").text, "line 3-2");
        assert_eq!(view.covered_ms, 80_000);
        assert!(view.error.is_none());
    }

    #[test]
    fn a_failure_is_reported_without_losing_what_was_transcribed() {
        let live = Live::default();
        live.push(
            &[Segment {
                segment_id: "s1".into(),
                start_ms: 0,
                end_ms: 10,
                text: "hello".into(),
            }],
            0,
            1_000,
        );
        live.fail("invalid_audio");
        let view = live.snapshot();
        assert_eq!(view.error.as_deref(), Some("invalid_audio"));
        assert_eq!(view.lines.len(), 1, "the lines stay readable");
    }

    fn word(text: &str, start: f32, end: f32, join: bool) -> tinyasr::Word {
        tinyasr::Word {
            text: text.to_string(),
            start,
            end,
            join,
        }
    }

    /// `Partial` is replacement text: it never enters the line ring, a new
    /// partial overwrites the old one, and a commit clears it so committed
    /// words are not shown twice.
    #[test]
    fn a_partial_replaces_itself_and_clears_on_commit() {
        let live = Live::default();
        apply_events(
            &live,
            vec![tinyasr::Event::Partial {
                open: vec![word("hello", 0.0, 0.4, false)],
                tail: vec![word("wor", 0.4, 0.6, false)],
            }],
        );
        let view = live.snapshot();
        assert_eq!(view.partial, "hello wor");
        assert!(view.lines.is_empty(), "partial is not a committed line");

        apply_events(
            &live,
            vec![tinyasr::Event::Partial {
                open: vec![word("hello", 0.0, 0.4, false)],
                tail: vec![word("world", 0.4, 0.8, false)],
            }],
        );
        assert_eq!(live.snapshot().partial, "hello world", "replaced, not appended");

        apply_events(
            &live,
            vec![tinyasr::Event::Commit(vec![
                word("hello", 0.0, 0.4, false),
                word("world", 0.4, 0.8, false),
            ])],
        );
        let view = live.snapshot();
        assert_eq!(view.lines.len(), 1);
        assert_eq!(view.lines[0].text, "hello world");
        assert_eq!(view.lines[0].at_ms, 0);
        assert!(view.partial.is_empty(), "the commit takes over the preview");
    }

    /// An end-of-turn diagnostic carries a probability, not text: it must not
    /// duplicate or clear what is on screen.
    #[test]
    fn an_eou_event_adds_no_text_and_leaves_the_preview_alone() {
        let live = Live::default();
        apply_events(
            &live,
            vec![tinyasr::Event::Partial {
                open: vec![word("one", 0.0, 0.3, false)],
                tail: Vec::new(),
            }],
        );
        let before = live.snapshot();
        apply_events(
            &live,
            vec![tinyasr::Event::Eou { at: 0.48, p: 0.9 }],
        );
        let after = live.snapshot();
        assert_eq!(after.partial, before.partial);
        assert_eq!(after.lines, before.lines);
    }

    /// `Replace` is the paragraph model's formatting at `finish`: it replaces
    /// the visible lines rather than appending a second copy of the text.
    #[test]
    fn a_replace_swaps_the_preview_lines() {
        let live = Live::default();
        apply_events(
            &live,
            vec![
                tinyasr::Event::Commit(vec![word("first", 0.0, 0.2, false)]),
                tinyasr::Event::Commit(vec![word("second", 0.3, 0.5, false)]),
            ],
        );
        assert_eq!(live.snapshot().lines.len(), 2);

        apply_events(
            &live,
            vec![tinyasr::Event::Replace(vec![
                word("first", 0.0, 0.2, false),
                word("\n", 0.2, 0.2, false),
                word("second", 0.3, 0.5, false),
            ])],
        );
        let view = live.snapshot();
        assert_eq!(view.lines.len(), 2);
        assert_eq!(view.lines[0].text, "first");
        assert_eq!(view.lines[1].text, "second");
        assert_eq!(view.lines[1].at_ms, 300);
        assert!(view.partial.is_empty());
    }

    #[test]
    fn commit_words_keep_their_millisecond_times_and_the_ring_bound() {
        let live = Live::default();
        for batch in 0..4 {
            let lines: Vec<Line> = (0..3)
                .map(|index| Line {
                    at_ms: (batch * 3 + index) * 1_000,
                    text: format!("line {batch}-{index}"),
                })
                .collect();
            live.commit(&lines);
        }
        let view = live.snapshot();
        assert_eq!(view.lines.len(), RING, "the ring is bounded");
        assert_eq!(view.lines.last().expect("last").text, "line 3-2");
        assert_eq!(view.lines.last().expect("last").at_ms, 11_000);

        live.set_partial("open".into());
        live.set_covered(12_000);
        let view = live.snapshot();
        assert_eq!(view.partial, "open");
        assert_eq!(view.covered_ms, 12_000);
        live.clear_partial();
        assert!(live.snapshot().partial.is_empty());
    }

    #[test]
    fn joined_words_become_one_line_without_spaces() {
        let lines = lines_from_words(&[
            word("你", 0.0, 0.1, true),
            word("好", 0.1, 0.2, true),
            word("world", 0.2, 0.3, false),
        ]);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "你好 world");
        assert_eq!(lines[0].at_ms, 0);
    }

    /// The TinyASR pass loads its model on its own thread and reports a
    /// missing one as a stable code: it must never take the recording down or
    /// leave the view without saying why the preview is quiet.
    #[test]
    fn a_tinyasr_live_pass_without_a_model_reports_a_code() {
        let root = temp_root("tinyasr-nomodel");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let id = model::new_id();
        let spec = crate::meetings::tinyasr_model::pack_spec("tinyasr-zh").expect("zh");
        let store = TinyAsrStore::new(&root, spec);
        let plan = crate::meetings::tinyasr_model::plan_for_setting("zh", "zh-CN");
        let pass = Pass::start(layout, &id, LiveSpec::TinyAsr { store, spec, plan });
        let live = pass.live();
        pass.finish();
        let view = live.snapshot();
        assert_eq!(view.error.as_deref(), Some(codes::MODEL_INVALID));
        assert!(view.lines.is_empty());
        assert!(view.partial.is_empty());
        std::fs::remove_dir_all(&root).ok();
    }
}
