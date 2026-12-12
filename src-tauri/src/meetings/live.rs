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
//!   the pass holds the engine while it runs and the recorder joins it before
//!   queueing the final transcription.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;

use super::capture::RECORD_RATE;
use super::silero;
use super::layout::{MeetingLayout, probe_wav};
use super::model::Segment;
use super::wav::HEADER_BYTES;

/// The end of the file is not trusted: the last moments may be the start of a
/// word whose tail has not been written yet, and the VAD has to see the pause
/// that closes a sentence in any case.
const TAIL_MS: u64 = 700;

/// How far the text may fall behind the audio before the page says so.
const LAG_MS: u64 = 12_000;

/// Shortest chunk worth a decode.
///
/// `whisper.cpp` pads every input to a 30-second encoder window, so decoding a
/// two-second utterance costs the same as decoding thirty — and on a laptop that
/// is slower than realtime, which is what made the live text fall behind. Utterances
/// are therefore gathered until there is about this much speech, and the timestamps
/// are still the moment each part began.
const MIN_CHUNK_MS: u64 = 8_000;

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

    /// Ask the pass to stop. The thread finishes the window it is on — whisper
    /// cannot be interrupted mid-decode — so the caller joins it.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// A live pass running alongside one recording.
pub struct Pass {
    live: Arc<Live>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Pass {
    /// Start transcribing `partial` as it grows, until [`Pass::finish`].
    pub fn start(
        layout: MeetingLayout,
        meeting_id: &str,
        model: PathBuf,
        language: &str,
    ) -> Self {
        let live = Arc::new(Live::default());
        let thread_live = Arc::clone(&live);
        let id = meeting_id.to_string();
        let language = language.to_string();
        let thread = std::thread::Builder::new()
            .name("meeting-live".to_string())
            .spawn(move || run(&layout, &id, &model, &language, &thread_live))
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
    /// whisper-rs refuses to run two jobs at once. A pass stuck on a slow window
    /// must not turn the final transcript into `job_busy`.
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

/// The loop: read what the recorder has written, let the VAD close sentences,
/// send each finished one to the engine, append the text.
fn run(
    layout: &MeetingLayout,
    meeting_id: &str,
    model: &Path,
    language: &str,
    live: &Live,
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
    // Loaded once for the whole recording: reloading the weights per sentence
    // costs more than the decode and puts the text a minute behind the meeting.
    // The same thread count the final pass uses: one step short of the core
    // count, so the page stays interactive. A single thread falls behind a
    // conversation within a minute.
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
    let mut segmenter = match silero::Segmenter::new(silero::Purpose::Live) {
        Ok(segmenter) => segmenter,
        Err(error) => {
            crate::log::error(format!(
                "meetings: the live transcript cannot start: it needs the voice-activity model ({error})"
            ));
            live.fail(&error);
            return;
        }
    };
    // Audio is fed in order and nothing is skipped, so the session's own clock is
    // the meeting's clock: the VAD reports positions that need no correction.
    let mut fed_ms: u64 = 0;
    /// Utterances waiting for a group large enough to be worth a decode.
    let mut pending: Vec<silero::Utterance> = Vec::new();
    /// Utterances waiting for a group large enough to be worth a decode.
    let mut pending: Vec<silero::Utterance> = Vec::new();

    loop {
        if live.stop.load(Ordering::Relaxed) {
            return;
        }
        std::thread::sleep(TICK);
        if live.stop.load(Ordering::Relaxed) {
            return;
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
                live.fail(&error);
                return;
            }
        };
        // Gather utterances before decoding: `whisper.cpp` pads every input to a
        // 30-second encoder window, so a two-second sentence costs the same as a
        // thirty-second one. Decoding each short utterance put the live text
        // minutes behind on a laptop; decoding a group of them does not.
        pending.extend(utterances);
        let pending_ms: u64 = pending
            .iter()
            .map(|utterance| (utterance.samples.len() as u64) * 1000 / u64::from(RECORD_RATE))
            .sum();
        if pending_ms < MIN_CHUNK_MS {
            continue;
        }

        let start_ms = pending.first().map(|utterance| utterance.start_ms).unwrap_or(0);
        let end_ms = pending
            .last()
            .map(|utterance| utterance.end_ms)
            .unwrap_or(start_ms);
        let mut joined: Vec<f32> = Vec::new();
        for utterance in pending.drain(..) {
            joined.extend_from_slice(&utterance.samples);
        }

        // The model hands back the audio it accepted, padding included, so the
        // piece is exactly what was spoken; no re-slicing the file, no WAV.
        // A decode that starts and never finishes is what a native crash in the
        // engine looks like from here, so both ends are written.
        crate::log::info(format!(
            "meetings: live decode started at {start_ms} ms ({} samples)",
            joined.len()
        ));
        // The mark goes down before the decode and comes up after it: a process
        // that dies here leaves it behind for the next run to find.
        let _ = std::fs::write(&mark, b"1");
        let started = std::time::Instant::now();
        match engine.transcribe(&joined) {
            Ok(segments) => {
                let _ = std::fs::remove_file(&mark);
                crate::log::info(format!(
                    "meetings: live decode finished in {:?}, {} line(s)",
                    started.elapsed(),
                    segments.len()
                ));
                let base = start_ms as i64;
                let placed: Vec<Segment> = segments
                    .iter()
                    .map(|segment| Segment {
                        // The engine's timestamps are relative to the piece, not
                        // to the meeting; the piece began at `base`.
                        start_ms: 0,
                        ..segment.clone()
                    })
                    .collect();
                live.push(&placed, base, end_ms as i64);
            }
            Err(error) => {
                let _ = std::fs::remove_file(&mark);
                // One group failing is not fatal: say so and keep listening.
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
            (left + right).clamp(-1.0, 1.0)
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
            super::super::transcription::LiveEngine::load(Path::new(&model), "zh", 2).expect("load");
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

        for utterance in utterances.iter().take(3) {
            println!("decode: {} samples", utterance.samples.len());
            match engine.transcribe(&utterance.samples) {
                Ok(segments) => println!("decode: {} line(s)", segments.len()),
                Err(error) => println!("decode: error {}", error.code()),
            }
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
}
