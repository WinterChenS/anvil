//! One recording, from `start` to a sealed file.
//!
//! The recorder owns the two streams, one writer thread and the live snapshot
//! the page reads. It is deliberately not a global: the host keeps at most one
//! and decides what "busy" means, while this type guarantees that a stop is
//! final and that the file on disk is valid at every point.

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;

use super::capture::{self, Block, Capture, RECORD_RATE, Track};
use super::layout::{MeetingLayout, probe_wav};
use super::model::{self, codes};
use super::wav::{WavSink, to_pcm};
use super::{Error, Result};

/// How often buffered audio is written and the snapshot moves.
///
/// 200 ms keeps the file close to the capture (at most that much is lost to a
/// hard kill) without a syscall per audio callback.
const TICK: Duration = Duration::from_millis(200);

/// Recording states, as the page sees them.
pub const STATE_RECORDING: &str = "recording";
pub const STATE_PAUSED: &str = "paused";
pub const STATE_FINALIZING: &str = "finalizing";

/// A point-in-time view of the recorder, cheap enough to poll.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub recording_id: String,
    pub meeting_id: String,
    /// `dual` | `mic`.
    pub mode: String,
    pub state: String,
    /// Effective length: paused stretches are not counted.
    pub active_ms: i64,
    pub mic_level: f32,
    pub system_level: f32,
    /// Stable codes for anything that went wrong while running.
    pub errors: Vec<String>,
    /// Increases on every change; the page drops a snapshot older than the one
    /// it already has, which is what stops a slow poll from undoing a resume.
    pub revision: u64,
}

/// The result of a finished recording.
#[derive(Debug, Clone)]
pub struct Finished {
    pub audio: std::path::PathBuf,
    pub duration_ms: i64,
}

enum Control {
    Block(Block),
    Pause,
    Resume,
    Stop,
}

struct Live {
    state: String,
    frames: u64,
    mic_level: f32,
    system_level: f32,
    errors: Vec<String>,
    revision: u64,
}

/// A recording in flight.
pub struct Recorder {
    recording_id: String,
    meeting_id: String,
    mode: String,
    live: Arc<Mutex<Live>>,
    control: Sender<Control>,
    captures: Vec<Capture>,
    writer: Option<std::thread::JoinHandle<Result<()>>>,
    layout: MeetingLayout,
}

impl Recorder {
    /// Open both devices and start writing.
    ///
    /// A dual recording only starts when *both* streams opened. A half-started
    /// recording is the failure mode this avoids: the user would see "recording"
    /// and only find out at the end that the other side was never captured.
    pub fn start(
        layout: &MeetingLayout,
        meeting_id: &str,
        mode: &str,
        input_device: &str,
        output_device: &str,
    ) -> Result<Self> {
        layout.ensure_item(meeting_id)?;
        let partial = layout.partial_audio(meeting_id)?;
        let sink = WavSink::create(&partial, 2, RECORD_RATE)?;

        let live = Arc::new(Mutex::new(Live {
            state: STATE_RECORDING.to_string(),
            frames: 0,
            mic_level: 0.0,
            system_level: 0.0,
            errors: Vec::new(),
            revision: 1,
        }));
        let (control, receiver) = channel();

        let mut captures = Vec::new();
        let record_error = {
            let live = Arc::clone(&live);
            move |message: String| {
                if let Ok(mut live) = live.lock() {
                    live.errors.push(message);
                    live.revision += 1;
                }
            }
        };

        let dual = mode == model::MODE_DUAL && super::devices::capabilities().can_capture_system;
        // The capture callback forwards into the writer's channel, so audio and
        // the pause/stop commands arrive in one ordered stream.
        let block_sink = {
            let control = control.clone();
            move |block| {
                let _ = control.send(Control::Block(block));
            }
        };
        // The microphone is the one track every mode has. If it fails, nothing
        // can be recorded and the page gets the device error.
        let mic = capture::start(
            "input",
            input_device,
            block_sink.clone(),
            record_error.clone(),
        )?;
        captures.push(mic);

        if dual {
            match capture::start(
                "output",
                output_device,
                block_sink.clone(),
                record_error.clone(),
            ) {
                Ok(system) => captures.push(system),
                Err(error) => {
                    // Drop the microphone stream before returning: the page will
                    // offer "microphone only" and must not find the device held.
                    drop(captures);
                    return Err(Error::conflict(
                        error.code(),
                        format!("system audio could not start: {error}"),
                    ));
                }
            }
        }

        let writer = spawn_writer(sink, receiver, Arc::clone(&live), dual);

        Ok(Self {
            recording_id: meeting_id.to_string(),
            meeting_id: meeting_id.to_string(),
            mode: if dual {
                model::MODE_DUAL.to_string()
            } else {
                model::MODE_MIC.to_string()
            },
            live,
            control,
            captures,
            writer: Some(writer),
            layout: layout.clone(),
        })
    }

    #[must_use]
    pub fn meeting_id(&self) -> &str {
        &self.meeting_id
    }

    #[must_use]
    pub fn mode(&self) -> &str {
        &self.mode
    }

    pub fn snapshot(&self) -> Snapshot {
        let live = self
            .live
            .lock()
            .map(|live| live_state(&live))
            .unwrap_or_default();
        Snapshot {
            recording_id: self.recording_id.clone(),
            meeting_id: self.meeting_id.clone(),
            mode: self.mode.clone(),
            state: live.0,
            active_ms: live.1,
            mic_level: live.2,
            system_level: live.3,
            errors: live.4,
            revision: live.5,
        }
    }

    /// Stop writing new audio; the file keeps what was captured so far.
    pub fn pause(&self) -> Result<Snapshot> {
        self.set_state(STATE_PAUSED)?;
        let _ = self.control.send(Control::Pause);
        Ok(self.snapshot())
    }

    /// Continue at the same position; the paused stretch is not in the file or
    /// in the timestamps.
    pub fn resume(&self) -> Result<Snapshot> {
        self.set_state(STATE_RECORDING)?;
        let _ = self.control.send(Control::Resume);
        Ok(self.snapshot())
    }

    fn set_state(&self, state: &str) -> Result<()> {
        let mut live = self
            .live
            .lock()
            .map_err(|_| Error::Storage("recorder state is poisoned".to_string()))?;
        if live.state == STATE_FINALIZING {
            return Err(Error::conflict(
                codes::STALE_RECORDING,
                "this recording is already being saved",
            ));
        }
        live.state = state.to_string();
        live.revision += 1;
        Ok(())
    }

    /// Stop both streams, seal the file and publish it.
    ///
    /// Order matters: the streams stop first (no new samples), then the writer
    /// drains what it has and seals, and only then is the file renamed. A
    /// failure at any step leaves the partial file in place, which start-up
    /// recovery can still seal.
    pub fn stop(mut self) -> Result<Finished> {
        if let Ok(mut live) = self.live.lock() {
            live.state = STATE_FINALIZING.to_string();
            live.revision += 1;
        }
        for capture in &mut self.captures {
            capture.stop();
        }
        self.captures.clear();
        let _ = self.control.send(Control::Stop);
        if let Some(writer) = self.writer.take() {
            match writer.join() {
                Ok(Ok(())) => {}
                Ok(Err(error)) => return Err(error),
                Err(_) => {
                    return Err(Error::Storage(
                        "the recording writer stopped unexpectedly".to_string(),
                    ));
                }
            }
        }

        let partial = self.layout.partial_audio(&self.meeting_id)?;
        let probe = probe_wav(&partial)?;
        let audio = self.layout.publish_audio(&self.meeting_id)?;
        Ok(Finished {
            audio,
            duration_ms: probe.duration_ms,
        })
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        // A recorder dropped without `stop` (a panic, an early return) must not
        // leave a stream open or a writer thread running.
        for capture in &mut self.captures {
            capture.stop();
        }
        let _ = self.control.send(Control::Stop);
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

fn live_state(live: &Live) -> (String, i64, f32, f32, Vec<String>, u64) {
    let active_ms = (live.frames as i64) * 1000 / i64::from(RECORD_RATE);
    (
        live.state.clone(),
        active_ms,
        live.mic_level,
        live.system_level,
        live.errors.clone(),
        live.revision,
    )
}

/// The writer loop: pair the two tracks, write, seal on a schedule.
fn spawn_writer(
    mut sink: WavSink,
    receiver: Receiver<Control>,
    live: Arc<Mutex<Live>>,
    dual: bool,
) -> std::thread::JoinHandle<Result<()>> {
    std::thread::Builder::new()
        .name("meeting-writer".to_string())
        .spawn(move || {
            let mut mic: VecDeque<f32> = VecDeque::new();
            let mut system: VecDeque<f32> = VecDeque::new();
            let mut paused = false;
            // How long one track may be behind before it is treated as silent.
            // Without this wait, a block from one device arriving a tick late
            // would shift that track by a whole block and the two channels would
            // no longer line up.
            const WAIT_FOR_OTHER: Duration = Duration::from_secs(1);
            let mut starved: Option<Instant> = None;

            let flush = |sink: &mut WavSink,
                         mic: &mut VecDeque<f32>,
                         system: &mut VecDeque<f32>,
                         live: &Arc<Mutex<Live>>|
             -> Result<()> {
                // One tick is at most a second of audio; more than that means a
                // stalled stream and writing it all at once would spike memory.
                let frames = if dual {
                    mic.len().max(system.len())
                } else {
                    mic.len()
                }
                .min(RECORD_RATE as usize);
                if frames == 0 {
                    return sink.seal_if_due().map(|_| ());
                }
                let mut samples = Vec::with_capacity(frames * 2);
                let mut mic_energy = 0.0_f32;
                let mut system_energy = 0.0_f32;
                for _ in 0..frames {
                    let left = mic.pop_front().unwrap_or(0.0);
                    let right = if dual {
                        system.pop_front().unwrap_or(0.0)
                    } else {
                        0.0
                    };
                    mic_energy += left * left;
                    system_energy += right * right;
                    samples.push(to_pcm(left));
                    samples.push(to_pcm(right));
                }
                sink.write(&samples)?;
                sink.seal_if_due()?;
                if let Ok(mut live) = live.lock() {
                    live.frames += frames as u64;
                    live.mic_level = (mic_energy / frames as f32).sqrt();
                    live.system_level = (system_energy / frames as f32).sqrt();
                    live.revision += 1;
                }
                Ok(())
            };

            loop {
                match receiver.recv_timeout(TICK) {
                    Ok(Control::Block(block)) => {
                        if paused {
                            continue;
                        }
                        match block.track {
                            Track::Microphone => mic.extend(block.samples),
                            Track::System => {
                                if dual {
                                    system.extend(block.samples);
                                }
                            }
                        }
                    }
                    Ok(Control::Pause) => {
                        paused = true;
                        // Audio captured between "pause" being asked for and the
                        // writer seeing it belongs to the paused stretch.
                        mic.clear();
                        system.clear();
                    }
                    Ok(Control::Resume) => paused = false,
                    Ok(Control::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) => {}
                }
                if paused {
                    continue;
                }
                if dual && (mic.is_empty() || system.is_empty()) {
                    let since = *starved.get_or_insert_with(Instant::now);
                    if since.elapsed() < WAIT_FOR_OTHER {
                        // Hold the track we do have until the other one speaks
                        // or the wait expires; keep sealing meanwhile.
                        sink.seal_if_due()?;
                        continue;
                    }
                } else {
                    starved = None;
                }
                flush(&mut sink, &mut mic, &mut system, &live)?;
            }

            // Whatever is still buffered belongs to the recording.
            if !paused {
                flush(&mut sink, &mut mic, &mut system, &live)?;
            }
            sink.seal()?;
            Ok(())
        })
        .expect("spawn the meeting writer")
}

/// A tiny source of synthetic blocks, used by the tests and by the recorder's
/// own "is the writer alive" check.
#[cfg(test)]
fn synthetic(track: Track, count: usize, value: f32) -> Block {
    Block {
        track,
        samples: vec![value; count],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meetings::layout::MeetingLayout;

    fn temp_root(tag: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "anvil-recording-{tag}-{}-{}",
            std::process::id(),
            model::new_id()
        ));
        std::fs::create_dir_all(&root).expect("temp root");
        root
    }

    #[test]
    fn both_tracks_land_in_one_stereo_file() {
        let root = temp_root("stereo");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let id = model::new_id();
        layout.ensure_item(&id).expect("item");
        let sink = WavSink::create(&layout.partial_audio(&id).expect("partial"), 2, RECORD_RATE)
            .expect("sink");
        let live = Arc::new(Mutex::new(Live {
            state: STATE_RECORDING.to_string(),
            frames: 0,
            mic_level: 0.0,
            system_level: 0.0,
            errors: Vec::new(),
            revision: 0,
        }));
        let (tx, rx) = channel();
        let writer = spawn_writer(sink, rx, Arc::clone(&live), true);

        // Microphone on the left, system on the right: the two must not be
        // summed, or "both sources are present" would be unverifiable.
        tx.send(Control::Block(synthetic(Track::Microphone, 16_000, 0.5)))
            .expect("mic");
        std::thread::sleep(TICK * 2);
        tx.send(Control::Block(synthetic(Track::System, 16_000, -0.5)))
            .expect("system");
        std::thread::sleep(TICK * 4);
        tx.send(Control::Stop).expect("stop");
        writer.join().expect("join").expect("writer");

        let partial = layout.partial_audio(&id).expect("partial");
        let probe = probe_wav(&partial).expect("probe");
        assert!(probe.duration_ms >= 1_000, "{}", probe.duration_ms);

        let mut reader = hound::WavReader::open(&partial).expect("read");
        assert_eq!(reader.spec().channels, 2);
        let samples: Vec<i16> = reader.samples::<i16>().map(|s| s.unwrap()).collect();
        assert!(samples[0] > 10_000, "left should be the microphone");
        assert!(samples[1] < -10_000, "right should be the system track");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_paused_stretch_is_not_written_and_not_counted() {
        let root = temp_root("pause");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let id = model::new_id();
        layout.ensure_item(&id).expect("item");
        let sink = WavSink::create(&layout.partial_audio(&id).expect("partial"), 2, RECORD_RATE)
            .expect("sink");
        let live = Arc::new(Mutex::new(Live {
            state: STATE_RECORDING.to_string(),
            frames: 0,
            mic_level: 0.0,
            system_level: 0.0,
            errors: Vec::new(),
            revision: 0,
        }));
        let (tx, rx) = channel();
        let writer = spawn_writer(sink, rx, Arc::clone(&live), false);

        tx.send(Control::Block(synthetic(Track::Microphone, 8_000, 0.2)))
            .expect("first");
        std::thread::sleep(TICK * 2);
        tx.send(Control::Pause).expect("pause");
        std::thread::sleep(TICK);
        // Everything sent while paused must be dropped.
        tx.send(Control::Block(synthetic(Track::Microphone, 16_000, 0.9)))
            .expect("paused");
        std::thread::sleep(TICK * 2);
        tx.send(Control::Resume).expect("resume");
        tx.send(Control::Block(synthetic(Track::Microphone, 8_000, 0.2)))
            .expect("second");
        std::thread::sleep(TICK * 2);
        tx.send(Control::Stop).expect("stop");
        writer.join().expect("join").expect("writer");

        let probe = probe_wav(&layout.partial_audio(&id).expect("partial")).expect("probe");
        // 8 000 samples before the pause plus 8 000 after it: one second, not
        // the two seconds that were sent.
        assert_eq!(probe.duration_ms, 1_000);
        let frames = live.lock().unwrap().frames;
        assert_eq!(frames, 16_000);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_mic_only_recording_leaves_the_right_channel_silent() {
        let root = temp_root("mic");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let id = model::new_id();
        layout.ensure_item(&id).expect("item");
        let sink = WavSink::create(&layout.partial_audio(&id).expect("partial"), 2, RECORD_RATE)
            .expect("sink");
        let live = Arc::new(Mutex::new(Live {
            state: STATE_RECORDING.to_string(),
            frames: 0,
            mic_level: 0.0,
            system_level: 0.0,
            errors: Vec::new(),
            revision: 0,
        }));
        let (tx, rx) = channel();
        let writer = spawn_writer(sink, rx, Arc::clone(&live), false);
        tx.send(Control::Block(synthetic(Track::Microphone, 4_000, 0.5)))
            .expect("mic");
        std::thread::sleep(TICK * 2);
        tx.send(Control::Stop).expect("stop");
        writer.join().expect("join").expect("writer");

        let mut reader =
            hound::WavReader::open(layout.partial_audio(&id).expect("partial")).expect("read");
        let samples: Vec<i16> = reader.samples::<i16>().map(|s| s.unwrap()).collect();
        for frame in samples.chunks_exact(2) {
            assert!(frame[0] > 10_000);
            assert_eq!(frame[1], 0);
        }
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_dropped_recorder_still_seals_its_file() {
        let root = temp_root("drop");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let id = model::new_id();
        layout.ensure_item(&id).expect("item");
        let sink = WavSink::create(&layout.partial_audio(&id).expect("partial"), 2, RECORD_RATE)
            .expect("sink");
        let live = Arc::new(Mutex::new(Live {
            state: STATE_RECORDING.to_string(),
            frames: 0,
            mic_level: 0.0,
            system_level: 0.0,
            errors: Vec::new(),
            revision: 0,
        }));
        let (tx, rx) = channel();
        let writer = spawn_writer(sink, rx, Arc::clone(&live), false);
        tx.send(Control::Block(synthetic(Track::Microphone, 4_000, 0.2)))
            .expect("mic");
        std::thread::sleep(TICK * 2);
        // Simulate the Drop path: the sender goes away without a Stop.
        drop(tx);
        writer.join().expect("join").expect("writer");
        let probe = probe_wav(&layout.partial_audio(&id).expect("partial")).expect("probe");
        assert_eq!(probe.duration_ms, 250);
        std::fs::remove_dir_all(&root).ok();
    }
}
