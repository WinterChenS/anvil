//! Capture: one microphone stream and one system-output loopback stream.
//!
//! cpal is used for both. On Windows its WASAPI backend opens an *output*
//! endpoint as an input stream with the loopback flag, which is what makes
//! "system sound" a normal device here instead of a platform-specific code
//! path. The acceptance target is Windows; other platforms keep compiling and
//! report the dual mode as unavailable.
//!
//! Every stream is owned by the thread that created it (cpal's `Stream` is not
//! `Send`), so a capture is a thread with a stop flag, not a struct the caller
//! polls.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};

use super::model::codes;
use super::{Error, Result, devices};

/// Which of the two tracks a block of samples belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Track {
    Microphone,
    System,
}

/// Mono samples at the recorder's rate, ready to be written.
#[derive(Debug, Clone)]
pub struct Block {
    pub track: Track,
    pub samples: Vec<f32>,
}

/// Rate everything is resampled to before it reaches the file.
///
/// 16 kHz is what the recogniser wants and is plenty for speech; keeping the
/// file at that rate means playback and transcription read the same bytes.
pub const RECORD_RATE: u32 = 16_000;

/// A running capture. Dropping it stops the thread and its stream.
pub struct Capture {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Capture {
    /// Ask the capture to stop and wait for its stream to be dropped.
    ///
    /// Waiting matters: the stream owns the device, and a second recording
    /// started before this returns would find the endpoint busy.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Open one capture.
///
/// `kind` is `input` (microphone) or `output` (system loopback). `device_id` is
/// the name the page got from [`devices::list_devices`]; empty means "the
/// system default of that kind".
pub fn start(
    kind: &str,
    device_id: &str,
    sink: impl Fn(Block) + Send + Sync + 'static,
    on_error: impl Fn(String) + Send + Sync + 'static,
) -> Result<Capture> {
    let host = cpal::default_host();
    let device = devices::resolve(&host, kind, device_id)?;
    let supported = if kind == "output" {
        // A loopback stream runs at the *output* format.
        device
            .default_output_config()
            .map_err(|error| Error::conflict(codes::DEVICE_UNAVAILABLE, error.to_string()))?
    } else {
        device
            .default_input_config()
            .map_err(|error| Error::conflict(codes::DEVICE_UNAVAILABLE, error.to_string()))?
    };
    let format = supported.sample_format();
    let config: StreamConfig = supported.config();
    let source_rate = config.sample_rate.0;
    let channels = config.channels as usize;
    let track = if kind == "output" {
        Track::System
    } else {
        Track::Microphone
    };

    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    let sink = Arc::new(sink);
    let on_error: Arc<dyn Fn(String) + Send + Sync> = Arc::new(on_error);
    let handle = std::thread::Builder::new()
        .name(format!("meeting-{kind}"))
        .spawn(move || {
            // One arm per sample format the backend can hand us. The conversion
            // and the resampling are shared; only the element type differs.
            macro_rules! open {
                ($sample:ty, $to_mono:expr) => {{
                    let sink = Arc::clone(&sink);
                    let errors = Arc::clone(&on_error);
                    device.build_input_stream(
                        &config,
                        move |data: &[$sample], _: &_| {
                            let mono: Vec<f32> = $to_mono(data, channels);
                            let resampled = resample(&mono, source_rate, RECORD_RATE);
                            if !resampled.is_empty() {
                                sink(Block {
                                    track,
                                    samples: resampled,
                                });
                            }
                        },
                        move |error: cpal::StreamError| errors(error.to_string()),
                        None,
                    )
                }};
            }
            let built = match format {
                SampleFormat::F32 => open!(f32, downmix),
                SampleFormat::I16 => open!(i16, downmix_i16),
                SampleFormat::U16 => open!(u16, downmix_u16),
                other => {
                    on_error(format!("unsupported sample format {other:?}"));
                    return;
                }
            };
            match built {
                Ok(stream) => {
                    if let Err(error) = stream.play() {
                        on_error(error.to_string());
                        return;
                    }
                    // The stream only lives while this thread waits; polling a
                    // flag keeps the device open without a busy loop.
                    while !thread_stop.load(Ordering::SeqCst) {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    drop(stream);
                }
                Err(error) => on_error(error.to_string()),
            }
        })
        .map_err(Error::Io)?;

    Ok(Capture {
        stop,
        thread: Some(handle),
    })
}

/// Average channels down to mono.
///
/// Averaging (rather than taking the first channel) keeps a voice panned to one
/// side audible, which is common in meeting audio.
fn downmix(data: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return data.to_vec();
    }
    data.chunks_exact(channels)
        .map(|frame| frame.iter().copied().sum::<f32>() / channels as f32)
        .collect()
}

fn downmix_i16(data: &[i16], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return data.iter().map(|s| f32::from(*s) / 32_768.0).collect();
    }
    data.chunks_exact(channels)
        .map(|frame| {
            frame.iter().map(|s| f32::from(*s)).sum::<f32>() / (channels as f32 * 32_768.0)
        })
        .collect()
}

fn downmix_u16(data: &[u16], channels: usize) -> Vec<f32> {
    let to_float = |s: u16| (f32::from(s) - 32_768.0) / 32_768.0;
    if channels <= 1 {
        return data.iter().map(|s| to_float(*s)).collect();
    }
    data.chunks_exact(channels)
        .map(|frame| frame.iter().map(|s| to_float(*s)).sum::<f32>() / channels as f32)
        .collect()
}

/// Linear resampling to the recording rate.
///
/// Speech at 16 kHz is the target and the sources are 44.1/48 kHz; a linear
/// interpolation is inaudible there and, unlike a resampler crate, has no
/// state to reset when a stream pauses. Shared with the importer, which brings
/// a file at an arbitrary rate onto the same timeline.
pub(crate) fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == 0 || input.is_empty() {
        return Vec::new();
    }
    if from == to {
        return input.to_vec();
    }
    let ratio = f64::from(from) / f64::from(to);
    let out_len = ((input.len() as f64) / ratio).floor() as usize;
    let mut out = Vec::with_capacity(out_len);
    for index in 0..out_len {
        let position = index as f64 * ratio;
        let left = position.floor() as usize;
        let frac = (position - left as f64) as f32;
        let a = input[left.min(input.len() - 1)];
        let b = input[(left + 1).min(input.len() - 1)];
        out.push(a + (b - a) * frac);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_are_averaged_not_dropped() {
        // A voice only in the right channel must survive the downmix.
        let stereo = [0.0_f32, 0.8, 0.0, 0.8];
        let mono = downmix(&stereo, 2);
        assert_eq!(mono, vec![0.4, 0.4]);
    }

    #[test]
    fn integer_samples_are_scaled_to_the_same_range() {
        let mono = downmix_i16(&[16_384, -16_384], 1);
        assert!((mono[0] - 0.5).abs() < 0.001);
        assert!((mono[1] + 0.5).abs() < 0.001);
        let unsigned = downmix_u16(&[32_768, 49_152], 1);
        assert!((unsigned[0]).abs() < 0.001);
        assert!((unsigned[1] - 0.5).abs() < 0.001);
    }

    #[test]
    fn resampling_keeps_the_duration() {
        let source: Vec<f32> = (0..4_800).map(|i| (i as f32 / 100.0).sin()).collect();
        let out = resample(&source, 48_000, 16_000);
        assert_eq!(out.len(), 1_600);
        // A pass-through rate must be bit-identical, not merely close.
        assert_eq!(resample(&source, 16_000, 16_000), source);
    }

    #[test]
    fn resampling_does_not_panic_on_tiny_inputs() {
        assert!(resample(&[0.5], 48_000, 16_000).len() <= 1);
        assert!(resample(&[], 48_000, 16_000).is_empty());
    }

    /// Real capture, on a machine with an output endpoint. The loopback path is
    /// the only one this host can prove: it has no microphone.
    #[test]
    #[ignore = "requires an output endpoint and a machine allowed to play audio"]
    fn the_default_output_can_be_captured() {
        let (tx, rx) = std::sync::mpsc::channel();
        let errors = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sink_errors = Arc::clone(&errors);
        let sink = tx.clone();
        let mut capture = start(
            "output",
            "",
            move |block| {
                let _ = sink.send(block);
            },
            move |message| sink_errors.lock().unwrap().push(message),
        )
        .expect("open loopback");

        // Silence is still samples: the assertion is that the stream runs and
        // produces frames, not that the machine was making noise.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut blocks = 0_usize;
        let mut samples = 0_usize;
        while std::time::Instant::now() < deadline && blocks < 8 {
            match rx.recv_timeout(std::time::Duration::from_millis(500)) {
                Ok(block) => {
                    assert_eq!(block.track, Track::System);
                    blocks += 1;
                    samples += block.samples.len();
                }
                Err(_) => break,
            }
        }
        capture.stop();
        assert!(
            blocks > 0,
            "no loopback blocks: {:?}",
            errors.lock().unwrap()
        );
        assert!(samples > 0);
    }
}
