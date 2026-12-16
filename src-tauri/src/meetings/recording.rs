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

/// How long a track may go quiet before the missing audio is treated as a gap
/// and filled with silence, instead of holding the other track back.
const STARVE_GRACE: Duration = Duration::from_millis(500);

/// Two minutes of audio per track. Past this the writer is not keeping up with
/// the device, and growing the queue would trade a visible gap for an
/// out-of-memory crash later.
const MAX_QUEUED_FRAMES: usize = RECORD_RATE as usize * 120;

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
    /// Gaps detected on either track: audio the device never delivered, filled
    /// with silence so the timeline stays true.
    pub gaps: u32,
    /// Total length of those gaps, in milliseconds.
    pub gap_ms: i64,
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
    gaps: u32,
    gap_ms: i64,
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
        // Ask the system before anything is created: on macOS an input the app
        // may not use still opens and still delivers audio — of zeros. Checking
        // here is the difference between a prompt at the moment the user pressed
        // record and a ten-minute recording that turns out to be silence.
        super::permission::ensure_microphone()?;
        layout.ensure_item(meeting_id)?;
        let partial = layout.partial_audio(meeting_id)?;
        let sink = WavSink::create(&partial, 2, RECORD_RATE)?;

        let live = Arc::new(Mutex::new(Live {
            state: STATE_RECORDING.to_string(),
            frames: 0,
            mic_level: 0.0,
            system_level: 0.0,
            errors: Vec::new(),
            gaps: 0,
            gap_ms: 0,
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
        //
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
            gaps: live.6,
            gap_ms: live.7,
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

    /// Stop and drop the audio capture streams without sealing the file yet.
    ///
    /// The service calls this before waiting on the rolling preview pass. That
    /// pass may still be finishing its last whisper window; holding the
    /// microphone until it returns leaves the OS recording indicator on after
    /// the user has already ended the meeting. Calling it again is a no-op.
    pub fn release_captures(&mut self) {
        for capture in &mut self.captures {
            capture.stop();
        }
        self.captures.clear();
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
        self.release_captures();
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
        self.release_captures();
        let _ = self.control.send(Control::Stop);
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

fn live_state(live: &Live) -> (String, i64, f32, f32, Vec<String>, u64, u32, i64) {
    let active_ms = (live.frames as i64) * 1000 / i64::from(RECORD_RATE);
    (
        live.state.clone(),
        active_ms,
        live.mic_level,
        live.system_level,
        live.errors.clone(),
        live.revision,
        live.gaps,
        live.gap_ms,
    )
}

/// The writer loop: place both tracks on one timeline, write, seal on a
/// schedule.
///
/// The timeline is the recorder's own monotonic clock, not the arrival order of
/// the blocks. Each block carries the instant the device delivered it, so a
/// track that is late is written late rather than shifted into the other
/// track's speech. When a device stops delivering for longer than
/// [`STARVE_GRACE`], the missing span is filled with silence and counted as a
/// gap: the file stays the same length as the meeting, and the user can see
/// that something was lost instead of hearing the tracks slide apart.
fn spawn_writer(
    sink: WavSink,
    receiver: Receiver<Control>,
    live: Arc<Mutex<Live>>,
    dual: bool,
) -> std::thread::JoinHandle<Result<()>> {
    let writer = Writer {
        sink,
        mic: VecDeque::new(),
        system: VecDeque::new(),
        live,
        dual,
        origin: None,
        written: 0,
        last_block: [None, None],
        in_gap: [false, false],
        last_heartbeat: None,
    };
    std::thread::Builder::new()
        .name("meeting-writer".to_string())
        .spawn(move || writer.run(receiver))
        .expect("spawn the meeting writer")
}

/// The writer's state, so the loop below stays readable.
struct Writer {
    /// When the last heartbeat was logged.
    last_heartbeat: Option<Instant>,
    sink: WavSink,
    mic: VecDeque<f32>,
    system: VecDeque<f32>,
    live: Arc<Mutex<Live>>,
    dual: bool,
    /// Start of the recording's timeline. Moved forward by a pause, so the
    /// paused stretch is in neither the file nor the clock.
    origin: Option<Instant>,
    /// Frames already written, which is also the position on the timeline.
    written: u64,
    /// When each track last delivered a block.
    last_block: [Option<Instant>; 2],
    /// Whether a gap is already being counted, so one gap is one event.
    in_gap: [bool; 2],
}

impl Writer {
    fn run(mut self, receiver: Receiver<Control>) -> Result<()> {
        let mut paused = false;
        let mut paused_at: Option<Instant> = None;
        loop {
            match receiver.recv_timeout(TICK) {
                Ok(Control::Block(block)) => {
                    let index = match block.track {
                        Track::Microphone => 0,
                        Track::System => 1,
                    };
                    self.last_block[index] = Some(block.at);
                    if paused {
                        // Captured after the pause boundary: not part of this
                        // recording.
                        continue;
                    }
                    let queue = if index == 0 { &mut self.mic } else { &mut self.system };
                    if queue.len() + block.samples.len() > MAX_QUEUED_FRAMES {
                        // The writer is behind the device. Dropping the newest
                        // block and recording a gap is honest; growing without
                        // bound trades a visible gap for an out-of-memory crash.
                        self.note_error(format!("{}: audio queue overflow", self.track_name(index)));
                        self.in_gap[index] = false;
                        continue;
                    }
                    queue.extend(block.samples);
                    self.in_gap[index] = false;
                }
                Ok(Control::Pause) => {
                    // Everything already captured belongs to the recording;
                    // flush it before the boundary moves.
                    self.flush(Instant::now(), true)?;
                    paused = true;
                    paused_at = Some(Instant::now());
                    self.mic.clear();
                    self.system.clear();
                }
                Ok(Control::Resume) => {
                    if let (Some(at), Some(origin)) = (paused_at.take(), self.origin) {
                        // The pause is in neither the file nor the clock.
                        self.origin = Some(origin + at.elapsed());
                    }
                    let now = Instant::now();
                    self.last_block = [Some(now), Some(now)];
                    self.in_gap = [false, false];
                    paused = false;
                }
                Ok(Control::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
            if paused {
                continue;
            }
            self.flush(Instant::now(), false)?;
        }

        if !paused {
            // Whatever is still buffered belongs to the recording.
            self.flush(Instant::now(), true)?;
        }
        self.sink.seal()?;
        Ok(())
    }

    fn track_name(&self, index: usize) -> &'static str {
        if index == 0 { "microphone" } else { "system audio" }
    }

    fn len(&self, index: usize) -> usize {
        if index == 0 { self.mic.len() } else { self.system.len() }
    }

    /// Whether this track has been quiet long enough for a shortage to be a
    /// real gap rather than a block still in flight.
    fn starved(&self, index: usize, now: Instant) -> bool {
        match self.last_block[index] {
            Some(at) => now.saturating_duration_since(at) >= STARVE_GRACE,
            None => true,
        }
    }

    fn note_error(&self, message: String) {
        if let Ok(mut live) = self.live.lock() {
            live.errors.push(message);
            live.revision += 1;
        }
    }

    /// Frames the timeline says should exist by `now`.
    fn target(&self, now: Instant) -> u64 {
        let Some(origin) = self.origin else {
            return 0;
        };
        (now.saturating_duration_since(origin).as_secs_f64() * f64::from(RECORD_RATE)) as u64
    }

    /// Log what the recorder is holding, once a minute.
    ///
    /// A crash after a long recording is usually memory or a writer that fell
    /// behind; both show up here as queue depth and backlog growing between
    /// heartbeats. Cheap enough to leave on.
    fn heartbeat(&mut self, now: Instant) {
        let last = self.last_heartbeat.get_or_insert(now);
        if now.saturating_duration_since(*last) < std::time::Duration::from_secs(60) {
            return;
        }
        *last = now;
        let buffered = self.mic.len().max(if self.dual { self.system.len() } else { 0 });
        let lag_ms = self.target(now).saturating_sub(self.written) * 1000 / u64::from(RECORD_RATE);
        crate::log::info(format!(
            "meetings: recording heartbeat: written {} frames, mic queue {}, system queue {}, writer {} ms behind",
            self.written,
            self.mic.len(),
            self.system.len(),
            lag_ms
        ));
    }

    /// Write the frames that are due. `force` drains everything buffered, which
    /// is what pause and stop need so no captured audio is lost.
    fn flush(&mut self, now: Instant, force: bool) -> Result<()> {
        self.heartbeat(now);
        if self.origin.is_none() {
            if self.mic.is_empty() && self.system.is_empty() {
                return self.sink.seal_if_due().map(|_| ());
            }
            // The timeline starts with the first audio we actually hold, not
            // with the moment the recorder was created.
            self.origin = Some(now);
        }
        let mut frames = self.target(now).saturating_sub(self.written);
        if force {
            // A pause or a stop ends the recording where the audio ends: pad
            // only to the longer track so the two stay interleaved.
            let buffered = self.mic.len().max(if self.dual { self.system.len() } else { 0 });
            frames = buffered as u64;
        } else {
            // One second per tick is the ceiling: after a stall the backlog is
            // written over several ticks instead of in one spike.
            frames = frames.min(u64::from(RECORD_RATE));
            // A track that is behind holds the write back, but only until its
            // silence becomes a gap.
            for index in 0..2 {
                if index == 1 && !self.dual {
                    continue;
                }
                let available = self.len(index) as u64;
                if available < frames && !self.starved(index, now) {
                    frames = available;
                }
            }
        }
        if frames == 0 {
            return self.sink.seal_if_due().map(|_| ());
        }

        // A shortage that has outlived the grace period is a gap: fill it with
        // silence and count it once.
        for index in 0..2 {
            if index == 1 && !self.dual {
                continue;
            }
            let available = self.len(index) as u64;
            if available < frames && (force || self.starved(index, now)) {
                let missing = frames - available;
                if !self.in_gap[index] {
                    self.in_gap[index] = true;
                    if let Ok(mut live) = self.live.lock() {
                        live.gaps += 1;
                    }
                }
                if let Ok(mut live) = self.live.lock() {
                    live.gap_ms += (missing as i64) * 1000 / i64::from(RECORD_RATE);
                    live.revision += 1;
                }
            }
        }

        let mut samples = Vec::with_capacity(frames as usize * 2);
        let mut mic_energy = 0.0_f32;
        let mut system_energy = 0.0_f32;
        for _ in 0..frames {
            let mic = self.mic.pop_front().unwrap_or(0.0);
            let system = if self.dual {
                self.system.pop_front().unwrap_or(0.0)
            } else {
                0.0
            };
            // A microphone is one channel. Writing it to the left only and a
            // silent right is a file that plays out of one speaker — which is
            // what a mic-only recording did. With no second source it goes to
            // both, centred; with loopback the two sides stay separate, because
            // there the difference between them is the meeting.
            let (left, right) = if self.dual { (mic, system) } else { (mic, mic) };
            mic_energy += mic * mic;
            system_energy += system * system;
            samples.push(to_pcm(left));
            samples.push(to_pcm(right));
        }
        self.sink.write(&samples)?;
        self.sink.seal_if_due()?;
        self.written += frames;
        if let Ok(mut live) = self.live.lock() {
            live.frames = self.written;
            live.mic_level = (mic_energy / frames as f32).sqrt();
            live.system_level = (system_energy / frames as f32).sqrt();
            live.revision += 1;
        }
        Ok(())
    }
}

/// A tiny source of synthetic blocks, used by the tests and by the recorder's
/// own "is the writer alive" check.
#[cfg(test)]
fn synthetic(track: Track, count: usize, value: f32) -> Block {
    Block {
        track,
        samples: vec![value; count],
        at: Instant::now(),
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
            gaps: 0,
            gap_ms: 0,
            revision: 0,
        }));
        let (tx, rx) = channel();
        let writer = spawn_writer(sink, rx, Arc::clone(&live), true);

        // Microphone on the left, system on the right: the two must not be
        // summed, or "both sources are present" would be unverifiable. Both
        // devices deliver continuously, as real streams do; a one-shot block per
        // track would be a device that started late, which is a different case.
        for _ in 0..10 {
            tx.send(Control::Block(synthetic(Track::Microphone, 1_600, 0.5)))
                .expect("mic");
            tx.send(Control::Block(synthetic(Track::System, 1_600, -0.5)))
                .expect("system");
            std::thread::sleep(TICK / 2);
        }
        std::thread::sleep(TICK * 2);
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
            gaps: 0,
            gap_ms: 0,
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
    fn a_mic_only_recording_is_heard_in_both_channels() {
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
            gaps: 0,
            gap_ms: 0,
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
        // One microphone, no second source: the same sample on both sides, so a
        // recording of one person is heard from both speakers. Writing it to
        // the left and silence to the right made every mic-only meeting play
        // out of one ear.
        for frame in samples.chunks_exact(2) {
            assert!(frame[0] > 10_000);
            assert_eq!(frame[1], frame[0]);
        }
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_track_that_goes_quiet_becomes_a_counted_gap_not_a_shift() {
        let root = temp_root("gap");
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
            gaps: 0,
            gap_ms: 0,
            revision: 0,
        }));
        let (tx, rx) = channel();
        let writer = spawn_writer(sink, rx, Arc::clone(&live), true);

        // The microphone keeps talking while the system device goes silent for
        // well past the grace period, then comes back.
        for _ in 0..5 {
            tx.send(Control::Block(synthetic(Track::Microphone, 1_600, 0.4)))
                .expect("mic");
            tx.send(Control::Block(synthetic(Track::System, 1_600, -0.4)))
                .expect("system");
            std::thread::sleep(TICK / 2);
        }
        std::thread::sleep(STARVE_GRACE * 2);
        for _ in 0..5 {
            tx.send(Control::Block(synthetic(Track::Microphone, 1_600, 0.4)))
                .expect("mic");
            tx.send(Control::Block(synthetic(Track::System, 1_600, -0.4)))
                .expect("system");
            std::thread::sleep(TICK / 2);
        }
        std::thread::sleep(TICK * 2);
        tx.send(Control::Stop).expect("stop");
        writer.join().expect("join").expect("writer");

        let (gaps, gap_ms) = {
            let live = live.lock().unwrap();
            (live.gaps, live.gap_ms)
        };
        assert!(gaps >= 1, "the silence must be counted, not silently joined");
        assert!(gap_ms >= 300, "gap of {gap_ms} ms");

        // The file still spans the meeting: the silence was filled, so the
        // system audio after the gap did not slide into earlier speech.
        let probe = probe_wav(&layout.partial_audio(&id).expect("partial")).expect("probe");
        assert!(probe.duration_ms >= 1_000, "{}", probe.duration_ms);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn an_oversized_block_is_refused_instead_of_growing_the_queue() {
        let root = temp_root("overflow");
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
            gaps: 0,
            gap_ms: 0,
            revision: 0,
        }));
        let (tx, rx) = channel();
        let writer = spawn_writer(sink, rx, Arc::clone(&live), false);

        // Two minutes is the ceiling; a single block past it cannot come from a
        // device, and holding it would be an unbounded queue by another name.
        tx.send(Control::Block(synthetic(
            Track::Microphone,
            MAX_QUEUED_FRAMES + 1,
            0.1,
        )))
        .expect("huge");
        std::thread::sleep(TICK * 2);
        tx.send(Control::Stop).expect("stop");
        writer.join().expect("join").expect("writer");

        let errors = live.lock().unwrap().errors.clone();
        assert!(
            errors.iter().any(|error| error.contains("overflow")),
            "{errors:?}"
        );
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
            gaps: 0,
            gap_ms: 0,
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
        // At least what was captured: the writer pads a starved track up to the
        // clock, so a loaded machine seals a longer file, never a shorter one.
        assert!(
            probe.duration_ms >= 250,
            "sealed {} ms, less than the 250 ms that was sent",
            probe.duration_ms
        );
        std::fs::remove_dir_all(&root).ok();
    }
}
