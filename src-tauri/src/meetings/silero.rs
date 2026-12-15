//! Silero VAD: where one person stops and the next begins.
//!
//! This is the reference implementation's engine and the reference
//! implementation's numbers — the same ONNX model, the same thresholds, the
//! same padding. It replaces an energy gate that could not tell a fan from a
//! voice: a meeting recorded in a room with an air conditioner produced
//! "speech" for the length of the meeting and no sentence boundaries at all.
//!
//! The session runs on 30 ms frames at 16 kHz and reports transitions. This
//! module turns them into finished utterances with absolute positions, which is
//! what the live transcript needs: a segment is closed when the speaker pauses,
//! not when a timer expires.
//!
//! Numbers, all of them from the reference (`audio/vad.rs`):
//!
//! * `positive_speech_threshold` 0.50, `negative_speech_threshold` 0.35 —
//!   Silero's own defaults; stricter values fragment continuous speech.
//! * `redemption_time` 500 ms for the live path (2000 ms for batch passes, where
//!   a pause inside a sentence is worth waiting for).
//! * `pre_speech_pad` 300 ms, `post_speech_pad` 400 ms — without the first, the
//!   first consonant is clipped; without the second, the last one is.
//! * `min_speech_time` 250 ms — below this it is a cough, and Whisper rejects
//!   anything shorter than 100 ms anyway.

use std::time::Duration;

use silero_rs::{VadConfig, VadSession};

/// Silero only operates at 16 kHz; everything here is expressed in it.
pub const VAD_RATE: u32 = 16_000;

/// The session is fed 30 ms frames, as the model was trained.
const FRAME_SAMPLES: usize = (VAD_RATE as usize) * 30 / 1000;

/// One finished utterance: the model hands back the audio it accepted,
/// padding included, so the caller does not have to slice the recording again.
#[derive(Debug, Clone)]
pub struct Utterance {
    pub start_ms: u64,
    pub end_ms: u64,
    pub samples: Vec<f32>,
}

/// How the reference configures the model, per use.
#[derive(Debug, Clone, Copy)]
pub enum Purpose {
    /// A meeting being recorded: latency matters more than a pause mid-sentence.
    Live,
    /// A file on disk: a pause inside a sentence is worth waiting for.
    Batch,
}

impl Purpose {
    fn redemption_ms(self) -> u64 {
        match self {
            Purpose::Live => 500,
            Purpose::Batch => 2000,
        }
    }
}

/// Builds a session with the reference configuration.
///
/// # Why this cannot simply return the engine's error
///
/// `ort` loads the ONNX Runtime library on first use, and when it cannot find
/// it, it **panics** — the builder API has no error path for a missing library.
/// That panic used to travel up whichever thread asked first:
///
/// * the batch pass died with the job row still `running`, and the page polls
///   that row, so the transcript sat on "loading" for ever;
/// * the live pass died before it could report anything, so the floating window
///   showed an empty transcript as if the meeting were silent.
///
/// Neither is a crash the user can act on. Catching the panic turns "this build
/// has no voice-activity runtime" into a code the page prints, and lets the
/// caller fall back (the batch pass to the energy gate, the live pass to a
/// message). It costs nothing when the runtime is there: the panic only exists
/// on the missing-runtime path, and the session is built once per pass.
pub fn session(purpose: Purpose) -> Result<VadSession, String> {
    let mut config = VadConfig::default();
    config.sample_rate = VAD_RATE as usize;
    config.positive_speech_threshold = 0.50;
    config.negative_speech_threshold = 0.35;
    config.redemption_time = Duration::from_millis(purpose.redemption_ms());
    config.pre_speech_pad = Duration::from_millis(300);
    config.post_speech_pad = Duration::from_millis(400);
    config.min_speech_time = Duration::from_millis(250);
    // The closure takes no reference that outlives it, and a panic here leaves
    // nothing half-initialised on our side: `ort`'s failed load is its own
    // global, and both callers treat `Err` as "no VAD on this machine".
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| VadSession::new(config))) {
        Ok(Ok(session)) => Ok(session),
        Ok(Err(error)) => Err(format!("vad_unavailable: {error:?}")),
        Err(_) => {
            crate::log::error(
                "meetings: the voice-activity runtime (onnxruntime) could not be loaded; falling back",
            );
            Err("vad_unavailable: the ONNX runtime could not be loaded".to_string())
        }
    }
}

/// A stream of audio in, finished utterances out.
///
/// The session is stateful and must see every frame in order: it is the same
/// object the model keeps its recurrent state in. Blocks are buffered so callers
/// can hand over whatever size their capture produced.
pub struct Segmenter {
    session: VadSession,
    pending: Vec<f32>,
}

impl Segmenter {
    pub fn new(purpose: Purpose) -> Result<Self, String> {
        Ok(Self {
            session: session(purpose)?,
            pending: Vec::with_capacity(FRAME_SAMPLES * 4),
        })
    }

    /// Feed a block of 16 kHz mono audio; returns the utterances it completed.
    pub fn push(&mut self, samples: &[f32]) -> Result<Vec<Utterance>, String> {
        self.pending.extend_from_slice(samples);
        let mut done = Vec::new();
        while self.pending.len() >= FRAME_SAMPLES {
            let frame: Vec<f32> = self.pending.drain(..FRAME_SAMPLES).collect();
            let transitions = self
                .session
                .process(&frame)
                .map_err(|error| format!("vad_failed: {error:?}"))?;
            for transition in transitions {
                // Only the end carries a finished sentence; the start is already
                // inside the samples the end hands back.
                if let silero_rs::VadTransition::SpeechEnd {
                    start_timestamp_ms,
                    end_timestamp_ms,
                    samples,
                } = transition
                {
                    done.push(Utterance {
                        start_ms: start_timestamp_ms as u64,
                        end_ms: end_timestamp_ms as u64,
                        samples,
                    });
                }
            }
        }
        Ok(done)
    }
}

/// Where speech is, for a pass over a finished file.
///
/// The energy gate this replaces could not tell quiet speech from silence: a
/// stretch of the recording at -43 dBFS was dropped whole, and with it the
/// sentences in it. Silero answers the same question with a model.
///
/// Returns `None` when the model cannot run — the caller then falls back, since
/// a slightly wrong span list is better than no transcript.
pub fn spans(samples: &[f32]) -> Option<Vec<super::vad::Span>> {
    let mut segmenter = Segmenter::new(Purpose::Batch).ok()?;
    let utterances = segmenter.push(samples).ok()?;
    let rate = VAD_RATE as u64;
    let spans: Vec<super::vad::Span> = utterances
        .into_iter()
        .map(|utterance| super::vad::Span {
            start_sample: (utterance.start_ms * rate / 1000) as usize,
            end_sample: (utterance.end_ms * rate / 1000) as usize,
        })
        .filter(|span| span.end_sample > span.start_sample)
        .collect();
    if spans.is_empty() { None } else { Some(spans) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn silence(ms: u64) -> Vec<f32> {
        vec![0.0; (VAD_RATE as u64 * ms / 1000) as usize]
    }

    /// The VAD either answers or says it is not available — never a panic.
    ///
    /// A checkout without the ONNX runtime is a real machine (a Linux or macOS
    /// build only has one when it was staged, and `ort-sys` can only download
    /// one where the build had network); the second arm is what the callers
    /// rely on: the batch pass gets `None` and falls back to the energy gate.
    ///
    /// # Why the macOS run is opt-in
    ///
    /// Loading the ONNX Runtime makes the *process* abort on macOS when it
    /// exits: the library's own C++ static destructors run after libc++'s and
    /// one of them throws (`std::__1::system_error: mutex lock failed:
    /// Invalid argument`), which libtest reports as a failed run even though
    /// every test passed. `main` sidesteps that for the app by leaving through
    /// `_exit` (see `src/main.rs`); a test harness has no such exit. Set
    /// `ANVIL_VAD_TEST=1` to include this one and accept the SIGABRT afterwards:
    ///
    /// ```text
    /// ANVIL_VAD_TEST=1 cargo test -p anvil --lib -- meetings::silero
    /// ```
    #[test]
    fn silence_produces_no_utterance_or_a_reported_missing_runtime() {
        #[cfg(target_os = "macos")]
        if std::env::var_os("ANVIL_VAD_TEST").is_none() {
            eprintln!("skipped: set ANVIL_VAD_TEST=1 to load the ONNX runtime on macOS");
            return;
        }
        match Segmenter::new(Purpose::Live) {
            Ok(mut segmenter) => {
                let done = segmenter.push(&silence(3_000)).expect("push");
                assert!(done.is_empty(), "{} utterances", done.len());
            }
            Err(error) => {
                assert!(error.contains("vad_unavailable"), "unexpected: {error}");
                assert!(
                    spans(&silence(1_000)).is_none(),
                    "a missing runtime must reach the caller as None, not a panic"
                );
            }
        }
    }
}
