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
pub fn session(purpose: Purpose) -> Result<VadSession, String> {
    let mut config = VadConfig::default();
    config.sample_rate = VAD_RATE as usize;
    config.positive_speech_threshold = 0.50;
    config.negative_speech_threshold = 0.35;
    config.redemption_time = Duration::from_millis(purpose.redemption_ms());
    config.pre_speech_pad = Duration::from_millis(300);
    config.post_speech_pad = Duration::from_millis(400);
    config.min_speech_time = Duration::from_millis(250);
    VadSession::new(config).map_err(|error| format!("vad_unavailable: {error:?}"))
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

    #[test]
    fn silence_produces_no_utterance() {
        let mut segmenter = Segmenter::new(Purpose::Live).expect("session");
        let done = segmenter.push(&silence(3_000)).expect("push");
        assert!(done.is_empty(), "{} utterances", done.len());
    }
}
