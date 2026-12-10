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
//! * **Windows, not streaming.** whisper.cpp has no incremental mode that keeps
//!   its context across calls, so a "live" transcript is really a series of
//!   short passes. 20 seconds is long enough for the model to see a full
//!   sentence and short enough that the lag stays tolerable.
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
use super::layout::{MeetingLayout, probe_wav};
use super::model::Segment;
use super::wav::HEADER_BYTES;

/// Audio per pass. Long enough for a sentence, short enough to stay behind the
/// meeting by less than a minute on the reference CPU.
pub const WINDOW_MS: u64 = 20_000;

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

/// The loop: wait for the writer to add a window, transcribe it, append.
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
    let window = (WINDOW_MS * u64::from(RECORD_RATE) / 1000) as usize;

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
        // How many mono frames have been transcribed already. The pass never
        // rewrites a window: overlapping windows would duplicate sentences.
        let covered = live.snapshot().covered_ms.max(0) as u64;
        let available = (probe.duration_ms as u64).saturating_sub(covered);
        if available < WINDOW_MS {
            continue;
        }

        let start_ms = covered;
        let span = match slice(partial.as_path(), start_ms, WINDOW_MS) {
            Ok(samples) if samples.len() >= window / 2 => samples,
            Ok(_) => continue,
            Err(error) => {
                live.fail(&error);
                continue;
            }
        };

        match write_window(layout, meeting_id, covered, &span) {
            Ok(path) => {
                let outcome = super::transcription::transcribe_with_model(
                    model,
                    &path,
                    language,
                    Arc::new(AtomicBool::new(false)),
                    |_| {},
                    // One worker for the live pass: the machine is also running
                    // the meeting and the rest of Anvil.
                    1,
                );
                let _ = std::fs::remove_file(&path);
                match outcome {
                    Ok((segments, audio_ms)) => {
                        live.push(&segments, start_ms as i64, (start_ms + audio_ms as u64) as i64);
                    }
                    Err(error) => live.fail(error.code()),
                }
            }
            Err(error) => live.fail(&error),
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

/// Write one slice as a mono 16 kHz WAV the engine accepts.
fn write_window(
    layout: &MeetingLayout,
    meeting_id: &str,
    start_ms: u64,
    samples: &[f32],
) -> Result<PathBuf, &'static str> {
    let dir = layout.item_dir(meeting_id).map_err(|_| "storage_unavailable")?;
    let path = dir.join(format!("live-{start_ms}.wav"));
    let mut sink = super::wav::WavSink::create(&path, 1, RECORD_RATE)
        .map_err(|_| "storage_unavailable")?;
    let pcm: Vec<i16> = samples.iter().copied().map(super::wav::to_pcm).collect();
    sink.write(&pcm).map_err(|_| "storage_unavailable")?;
    sink.finish().map_err(|_| "storage_unavailable")?;
    Ok(path)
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
