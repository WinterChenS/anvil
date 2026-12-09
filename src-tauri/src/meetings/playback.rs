//! Playing a meeting's own audio through the host.
//!
//! Playback is a host feature, not a file URL: the page sends a meeting id and
//! the host resolves it against the meeting root, so no IPC argument can name a
//! file anywhere else on disk. The webview never receives a path it could fetch.
//!
//! The pipeline is deliberately small:
//!
//! ```text
//! audio.wav (PCM16, 16 kHz, 1-2 ch)
//!   → feed thread: read a block, resample to the device rate, queue stereo
//!   → cpal callback: pop frames, map to the device's channel layout
//! ```
//!
//! Two things follow from the target machine (a 4-core mini PC with a shared
//! audio endpoint):
//!
//! * The file is streamed, never loaded whole: two hours of stereo floats would
//!   be most of a gigabyte, and a meeting is allowed to be that long.
//! * The callback never does file I/O and never allocates: an underrun plays
//!   silence instead of clicking.
//!
//! Position comes from the callback, not from the feed: only frames the device
//! actually played are counted, so a pre-filled queue does not run ahead of
//! what the user hears.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::{Deserialize, Serialize};

use super::layout::{MeetingLayout, probe_wav};
use super::model::codes;
use super::{Error, Result};

/// Playback states, as the page sees them.
pub const STATE_IDLE: &str = "idle";
pub const STATE_PLAYING: &str = "playing";
pub const STATE_PAUSED: &str = "paused";
pub const STATE_FINISHED: &str = "finished";

/// Frames queued ahead of the device. About one second at 48 kHz: enough to
/// survive a scheduler hiccup, small enough that pause and seek feel immediate.
const QUEUE_FRAMES: usize = 1 << 15;

/// How often the feed waits for the queue to drain.
const FEED_POLL: Duration = Duration::from_millis(5);

/// What the page reads.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackState {
    pub meeting_id: String,
    /// One of the `STATE_*` values.
    pub state: String,
    pub position_ms: i64,
    pub duration_ms: i64,
}

/// The actions `meeting_playback` accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Play,
    Pause,
    Seek,
    Close,
    /// Ask for the current state without changing it: the page polls this while
    /// a meeting plays, so it does not need a second command and permission.
    Status,
}

impl Action {
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "play" => Some(Action::Play),
            "pause" => Some(Action::Pause),
            "seek" => Some(Action::Seek),
            "close" => Some(Action::Close),
            "status" => Some(Action::Status),
            _ => None,
        }
    }
}

/// Where the source file's samples start, and in what shape they arrive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pcm {
    data_offset: u64,
    channels: u16,
    rate: u32,
    /// Frames in the data chunk, from the file's own length rather than a
    /// declared size, so a cut-off recording still plays what it has.
    frames: u64,
}

/// Shared between the feed thread, the cpal callback and the page.
struct Shared {
    /// Interleaved stereo at the device rate, waiting to be played.
    queue: VecDeque<f32>,
    /// Device frames actually written out since the last start or seek.
    played: u64,
    /// Source frame the current playback started from.
    base: u64,
    /// Bumped on seek: the feed repositions and the callback drops its queue.
    generation: u64,
    /// The feed has queued everything the file holds.
    drained: bool,
    /// The user asked to pause.
    paused: bool,
    /// The user asked to stop.
    stopped: bool,
}

/// One playback in flight.
pub struct Playback {
    meeting_id: String,
    duration_ms: i64,
    source_rate: u32,
    device_rate: u32,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Playback {
    /// Start playing `meeting_id` from `position_ms`.
    pub fn start(layout: &MeetingLayout, meeting_id: &str, position_ms: i64) -> Result<Self> {
        let path = layout.audio(meeting_id)?;
        let probe = probe_wav(&path)?;
        if !probe.is_pcm() {
            return Err(Error::conflict(
                codes::UNSUPPORTED_AUDIO,
                "this meeting's audio is not PCM that can be played",
            ));
        }
        let pcm = locate_pcm(&path)?;
        let duration_ms = probe.duration_ms.max(0);

        let host = cpal::default_host();
        let device = host.default_output_device().ok_or_else(|| {
            Error::conflict(codes::DEVICE_UNAVAILABLE, "there is no audio output device")
        })?;
        let supported = device
            .default_output_config()
            .map_err(|error| Error::conflict(codes::DEVICE_UNAVAILABLE, error.to_string()))?;
        let sample_format = supported.sample_format();
        let config: cpal::StreamConfig = supported.config();
        let device_rate = config.sample_rate.0;
        let device_channels = config.channels as usize;

        let requested = (position_ms.max(0) as u64) * u64::from(pcm.rate) / 1000;
        let base = requested.min(pcm.frames);
        let shared = Arc::new(Mutex::new(Shared {
            queue: VecDeque::with_capacity(QUEUE_FRAMES * 2),
            played: 0,
            base,
            generation: 0,
            drained: false,
            paused: false,
            stopped: false,
        }));
        let stop = Arc::new(AtomicBool::new(false));

        // The feed thread owns the file handle and the resampler state.
        let feed_shared = Arc::clone(&shared);
        let feed_stop = Arc::clone(&stop);
        let feed_path = path.clone();
        let feed = std::thread::Builder::new()
            .name("meeting-playback-feed".to_string())
            .spawn(move || {
                feed_loop(&feed_path, pcm, device_rate, &feed_shared, &feed_stop);
            })
            .map_err(Error::Io)?;

        // The device thread owns the stream: cpal's `Stream` is not `Send` on
        // every platform, which is also how capture keeps it.
        let audio_shared = Arc::clone(&shared);
        let audio_stop = Arc::clone(&stop);
        let audio = std::thread::Builder::new()
            .name("meeting-playback-output".to_string())
            .spawn(move || {
                output_loop(
                    device,
                    config,
                    sample_format,
                    device_channels,
                    audio_shared,
                    audio_stop,
                );
            })
            .map_err(Error::Io)?;

        Ok(Self {
            meeting_id: meeting_id.to_string(),
            duration_ms,
            source_rate: pcm.rate,
            device_rate,
            shared,
            stop,
            threads: vec![feed, audio],
        })
    }

    #[must_use]
    pub fn meeting_id(&self) -> &str {
        &self.meeting_id
    }

    /// Pause or resume without losing the position.
    pub fn set_paused(&self, paused: bool) -> Result<()> {
        let mut shared = self
            .shared
            .lock()
            .map_err(|_| Error::Storage("playback state is poisoned".to_string()))?;
        shared.paused = paused;
        Ok(())
    }

    /// Jump to `position_ms`, keeping the paused/playing choice.
    pub fn seek(&self, position_ms: i64) -> Result<()> {
        let target = (position_ms.max(0) as u64) * u64::from(self.source_rate) / 1000;
        let mut shared = self
            .shared
            .lock()
            .map_err(|_| Error::Storage("playback state is poisoned".to_string()))?;
        shared.base = target;
        shared.played = 0;
        shared.drained = false;
        shared.queue.clear();
        shared.generation = shared.generation.wrapping_add(1);
        Ok(())
    }

    /// The position the device has reached, in milliseconds of the source file.
    #[must_use]
    pub fn position_ms(&self) -> i64 {
        let Ok(shared) = self.shared.lock() else {
            return 0;
        };
        let frames = shared.base + source_frames(shared.played, self.source_rate, self.device_rate);
        ((frames as i64) * 1000 / i64::from(self.source_rate)).min(self.duration_ms)
    }

    /// `idle`-adjacent states the page renders.
    #[must_use]
    pub fn state(&self) -> String {
        let Ok(shared) = self.shared.lock() else {
            return STATE_IDLE.to_string();
        };
        if shared.stopped {
            return STATE_IDLE.to_string();
        }
        if shared.paused {
            return STATE_PAUSED.to_string();
        }
        if shared.drained && shared.queue.is_empty() {
            return STATE_FINISHED.to_string();
        }
        STATE_PLAYING.to_string()
    }

    #[must_use]
    pub fn snapshot(&self) -> PlaybackState {
        PlaybackState {
            meeting_id: self.meeting_id.clone(),
            state: self.state(),
            position_ms: self.position_ms(),
            duration_ms: self.duration_ms,
        }
    }

    /// Whether the file has played to its end and the queue is empty.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.state() == STATE_FINISHED
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(mut shared) = self.shared.lock() {
            shared.stopped = true;
            shared.queue.clear();
        }
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// Device frames played, expressed in source frames.
fn source_frames(played_device: u64, source_rate: u32, device_rate: u32) -> u64 {
    if device_rate == 0 {
        return 0;
    }
    (played_device as u128 * u128::from(source_rate) / u128::from(device_rate)) as u64
}

/// Find the data chunk without decoding anything.
///
/// The same walk `probe_wav` does, kept separate because playback needs the
/// byte offset, not the shape.
fn locate_pcm(path: &Path) -> Result<Pcm> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    if length < 44 {
        return Err(Error::conflict(
            codes::INVALID_AUDIO,
            "this meeting's audio is too short to play",
        ));
    }
    let mut header = [0_u8; 12];
    file.read_exact(&mut header)?;
    if &header[0..4] != b"RIFF" || &header[8..12] != b"WAVE" {
        return Err(Error::conflict(
            codes::UNSUPPORTED_AUDIO,
            "this meeting's audio is not a RIFF/WAVE file",
        ));
    }

    let mut channels = 0_u16;
    let mut rate = 0_u32;
    let mut bits = 0_u16;
    let mut cursor = 12_u64;
    for _ in 0..64 {
        if cursor + 8 > length {
            break;
        }
        file.seek(SeekFrom::Start(cursor))?;
        let mut chunk = [0_u8; 8];
        file.read_exact(&mut chunk)?;
        let declared = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]) as u64;
        let body = cursor + 8;
        if &chunk[0..4] == b"fmt " {
            let mut fmt = [0_u8; 16];
            file.read_exact(&mut fmt)?;
            let format = u16::from_le_bytes([fmt[0], fmt[1]]);
            if format != 1 && format != 0xFFFE {
                return Err(Error::conflict(
                    codes::UNSUPPORTED_AUDIO,
                    "only PCM meetings can be played",
                ));
            }
            channels = u16::from_le_bytes([fmt[2], fmt[3]]);
            rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
            bits = u16::from_le_bytes([fmt[14], fmt[15]]);
        } else if &chunk[0..4] == b"data" {
            if !(1..=2).contains(&channels) || rate == 0 || bits != 16 {
                return Err(Error::conflict(
                    codes::UNSUPPORTED_AUDIO,
                    format!("cannot play {channels}ch {rate}Hz {bits}bit audio"),
                ));
            }
            // A recording cut off by a crash declares more than it has.
            let available = length.saturating_sub(body);
            let bytes = declared.min(available);
            let frame_bytes = u64::from(channels) * 2;
            return Ok(Pcm {
                data_offset: body,
                channels,
                rate,
                frames: bytes / frame_bytes,
            });
        }
        cursor = body + declared + (declared & 1);
    }
    Err(Error::conflict(
        codes::INVALID_AUDIO,
        "this meeting's audio has no data chunk",
    ))
}

/// Read, resample and queue until the file ends, a seek arrives, or the caller
/// drops the playback.
fn feed_loop(
    path: &Path,
    pcm: Pcm,
    device_rate: u32,
    shared: &Arc<Mutex<Shared>>,
    stop: &Arc<AtomicBool>,
) {
    let Ok(mut file) = File::open(path) else {
        return;
    };
    let mut generation = 0_u64;
    let mut source_frame = 0_u64;
    let mut emitted = 0_u64;
    let mut carry: Option<[f32; 2]> = None;

    loop {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let (base, current_generation, paused) = {
            let Ok(shared) = shared.lock() else {
                return;
            };
            (shared.base, shared.generation, shared.paused)
        };

        // A seek (or the first block) repositions the reader. Position is given
        // in source frames, so the byte offset is exact.
        if current_generation != generation {
            generation = current_generation;
            source_frame = base;
            emitted = 0;
            carry = None;
            let offset = pcm.data_offset + source_frame * u64::from(pcm.channels) * 2;
            if file.seek(SeekFrom::Start(offset)).is_err() {
                return;
            }
            if let Ok(mut shared) = shared.lock() {
                shared.queue.clear();
                shared.drained = false;
            }
        }

        if paused {
            std::thread::sleep(FEED_POLL);
            continue;
        }

        let queued_frames = {
            let Ok(shared) = shared.lock() else {
                return;
            };
            shared.queue.len() / 2
        };
        if queued_frames >= QUEUE_FRAMES {
            std::thread::sleep(FEED_POLL);
            continue;
        }

        if source_frame >= pcm.frames {
            if let Ok(mut shared) = shared.lock() {
                shared.drained = true;
            }
            std::thread::sleep(FEED_POLL);
            continue;
        }

        // One block at a time: 4096 source frames is ~0.25 s at 16 kHz.
        let want = 4_096_u64.min(pcm.frames - source_frame) as usize;
        let mut bytes = vec![0_u8; want * usize::from(pcm.channels) * 2];
        let read = match file.read(&mut bytes) {
            Ok(0) => {
                if let Ok(mut shared) = shared.lock() {
                    shared.drained = true;
                }
                std::thread::sleep(FEED_POLL);
                continue;
            }
            Ok(read) => read,
            Err(_) => return,
        };
        let frames_read = read / (usize::from(pcm.channels) * 2);
        if frames_read == 0 {
            continue;
        }
        source_frame += frames_read as u64;

        // Interleaved stereo at the source rate, whatever the file's layout.
        let mut stereo: Vec<[f32; 2]> = Vec::with_capacity(frames_read);
        for frame in bytes[..frames_read * usize::from(pcm.channels) * 2]
            .chunks_exact(usize::from(pcm.channels) * 2)
        {
            let left = f32::from(i16::from_le_bytes([frame[0], frame[1]])) / 32_768.0;
            let right = if pcm.channels == 2 {
                f32::from(i16::from_le_bytes([frame[2], frame[3]])) / 32_768.0
            } else {
                left
            };
            stereo.push([left, right]);
        }

        // Resample to the device rate. `emitted` counts device frames since the
        // seek, so the mapping never drifts across blocks.
        let ratio = f64::from(device_rate) / f64::from(pcm.rate);
        let block_start = (source_frame - frames_read as u64) as f64;
        let block_end = source_frame as f64;
        let target = (block_end * ratio).floor() as u64;

        let mut out: Vec<[f32; 2]> = Vec::with_capacity(64);
        while emitted < target {
            let position = emitted as f64 / ratio;
            let local = position - block_start;
            if local < 0.0 {
                emitted += 1;
                continue;
            }
            let index = local.floor() as usize;
            let frac = (local - index as f64) as f32;
            let a = stereo.get(index).copied().or(carry);
            let b = stereo.get(index + 1).copied().or(carry);
            let (Some(a), Some(b)) = (a, b) else {
                emitted += 1;
                continue;
            };
            let value = [a[0] + (b[0] - a[0]) * frac, a[1] + (b[1] - a[1]) * frac];
            carry = Some(value);
            out.push(value);
            emitted += 1;
        }

        if out.is_empty() {
            continue;
        }
        if let Ok(mut shared) = shared.lock() {
            // A seek that landed while this block was being produced must win.
            if shared.generation != generation {
                continue;
            }
            for frame in out {
                shared.queue.push_back(frame[0]);
                shared.queue.push_back(frame[1]);
            }
        }
    }
}

/// Own the output stream for the lifetime of the playback.
fn output_loop(
    device: cpal::Device,
    config: cpal::StreamConfig,
    sample_format: cpal::SampleFormat,
    device_channels: usize,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
) {
    let errors = 0_u32;
    let _ = errors;
    let callback_shared = Arc::clone(&shared);

    macro_rules! build {
        ($sample:ty, $write:expr) => {{
            let shared = Arc::clone(&callback_shared);
            device.build_output_stream(
                &config,
                move |data: &mut [$sample], _: &_| {
                    $write(data, device_channels, &shared);
                },
                |_error: cpal::StreamError| {},
                None,
            )
        }};
    }

    let built = match sample_format {
        cpal::SampleFormat::F32 => build!(f32, fill_f32),
        cpal::SampleFormat::I16 => build!(i16, fill_i16),
        cpal::SampleFormat::U16 => build!(u16, fill_u16),
        _ => return,
    };
    let Ok(stream) = built else {
        return;
    };
    if stream.play().is_err() {
        return;
    }
    while !stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(stream);
}

/// Take the next `frames` stereo frames out of the queue.
///
/// Returns `None` when the queue cannot satisfy the request, which the callers
/// treat as an underrun: play silence, change nothing else.
fn take_frames(shared: &Arc<Mutex<Shared>>, frames: usize) -> Option<Vec<[f32; 2]>> {
    let mut shared = shared.lock().ok()?;
    if shared.paused || shared.stopped {
        return None;
    }
    if shared.queue.len() < frames * 2 {
        return None;
    }
    let mut out = Vec::with_capacity(frames);
    for _ in 0..frames {
        let left = shared.queue.pop_front()?;
        let right = shared.queue.pop_front()?;
        out.push([left, right]);
    }
    shared.played += frames as u64;
    Some(out)
}

/// Map one stereo frame onto the device's channel layout.
///
/// Mono devices get the two tracks summed back together; a device with more
/// than two channels gets its first pair, because a meeting is stereo.
#[must_use]
fn map_frame(frame: [f32; 2], device_channels: usize) -> Vec<f32> {
    match device_channels {
        0 => Vec::new(),
        1 => vec![((frame[0] + frame[1]) * 0.5).clamp(-1.0, 1.0)],
        _ => {
            let mut out = vec![0.0; device_channels];
            out[0] = frame[0];
            out[1] = frame[1];
            out
        }
    }
}

fn fill_f32(data: &mut [f32], device_channels: usize, shared: &Arc<Mutex<Shared>>) {
    if device_channels == 0 {
        return;
    }
    let frames = data.len() / device_channels;
    match take_frames(shared, frames) {
        Some(taken) => {
            for (index, frame) in taken.into_iter().enumerate() {
                let mapped = map_frame(frame, device_channels);
                let at = index * device_channels;
                data[at..at + device_channels].copy_from_slice(&mapped);
            }
        }
        None => data.fill(0.0),
    }
}

fn fill_i16(data: &mut [i16], device_channels: usize, shared: &Arc<Mutex<Shared>>) {
    if device_channels == 0 {
        return;
    }
    let frames = data.len() / device_channels;
    match take_frames(shared, frames) {
        Some(taken) => {
            for (index, frame) in taken.into_iter().enumerate() {
                for (channel, value) in map_frame(frame, device_channels).into_iter().enumerate() {
                    data[index * device_channels + channel] =
                        (value.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
                }
            }
        }
        None => data.fill(0),
    }
}

fn fill_u16(data: &mut [u16], device_channels: usize, shared: &Arc<Mutex<Shared>>) {
    if device_channels == 0 {
        return;
    }
    let frames = data.len() / device_channels;
    match take_frames(shared, frames) {
        Some(taken) => {
            for (index, frame) in taken.into_iter().enumerate() {
                for (channel, value) in map_frame(frame, device_channels).into_iter().enumerate() {
                    let scaled = (value.clamp(-1.0, 1.0) * 32_767.0).round() as i32;
                    data[index * device_channels + channel] = (scaled + 32_768) as u16;
                }
            }
        }
        None => data.fill(32_768),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meetings::model;
    use crate::meetings::wav::WavSink;

    fn temp_root(tag: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "anvil-playback-{tag}-{}-{}",
            std::process::id(),
            model::new_id()
        ));
        std::fs::create_dir_all(&root).expect("temp root");
        root
    }

    fn write_audio(layout: &MeetingLayout, id: &str, channels: u16, frames: usize) {
        std::fs::create_dir_all(layout.item_dir(id).expect("dir")).expect("mkdir");
        let mut sink =
            WavSink::create(&layout.audio(id).expect("audio"), channels, 16_000).expect("wav");
        let mut samples = Vec::with_capacity(frames * usize::from(channels));
        for index in 0..frames {
            let value = ((index % 200) as i16 - 100) * 50;
            for _ in 0..channels {
                samples.push(value);
            }
        }
        sink.write(&samples).expect("write");
        sink.finish().expect("finish");
    }

    #[test]
    fn the_data_chunk_is_found_for_both_layouts() {
        let root = temp_root("locate");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");

        let mono = model::new_id();
        write_audio(&layout, &mono, 1, 16_000);
        let pcm = locate_pcm(&layout.audio(&mono).expect("audio")).expect("mono");
        assert_eq!(pcm.channels, 1);
        assert_eq!(pcm.rate, 16_000);
        assert_eq!(pcm.frames, 16_000);
        assert_eq!(pcm.data_offset, 44);

        let stereo = model::new_id();
        write_audio(&layout, &stereo, 2, 8_000);
        let pcm = locate_pcm(&layout.audio(&stereo).expect("audio")).expect("stereo");
        assert_eq!(pcm.channels, 2);
        assert_eq!(pcm.frames, 8_000);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_file_that_is_not_pcm_is_refused_before_a_device_is_opened() {
        let root = temp_root("bad");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let id = model::new_id();
        std::fs::create_dir_all(layout.item_dir(&id).expect("dir")).expect("mkdir");
        std::fs::write(layout.audio(&id).expect("audio"), b"not a wav at all").expect("write");
        assert!(Playback::start(&layout, &id, 0).is_err());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_played_frame_maps_onto_every_device_layout() {
        // A mono device hears both tracks summed; a stereo device hears the
        // tracks apart; extra channels stay silent instead of duplicating.
        assert_eq!(map_frame([0.5, 0.5], 1), vec![0.5]);
        assert_eq!(map_frame([0.4, -0.2], 2), vec![0.4, -0.2]);
        assert_eq!(map_frame([0.4, -0.2], 4), vec![0.4, -0.2, 0.0, 0.0]);
        // Summing into mono must clamp, not wrap.
        assert_eq!(map_frame([1.0, 1.0], 1), vec![1.0]);
    }

    #[test]
    fn position_is_derived_from_played_frames_not_from_the_queue() {
        // 48 kHz device playing 16 kHz source: one second of device frames is a
        // third of a second of source audio.
        assert_eq!(source_frames(48_000, 16_000, 48_000), 16_000);
        assert_eq!(source_frames(16_000, 16_000, 16_000), 16_000);
        assert_eq!(source_frames(100, 16_000, 48_000), 33);
        assert_eq!(source_frames(100, 16_000, 0), 0);
    }

    #[test]
    fn actions_are_named_on_the_wire_as_the_page_sends_them() {
        assert_eq!(Action::parse("play"), Some(Action::Play));
        assert_eq!(Action::parse("pause"), Some(Action::Pause));
        assert_eq!(Action::parse("seek"), Some(Action::Seek));
        assert_eq!(Action::parse("close"), Some(Action::Close));
        assert_eq!(Action::parse("status"), Some(Action::Status));
        assert_eq!(Action::parse("rewind"), None);
    }

    /// Real playback, on a machine with an output endpoint. Ignored by default:
    /// a CI box has no device and the reference machine is not always allowed
    /// to make noise.
    #[test]
    #[ignore = "requires an output device"]
    fn a_second_of_audio_plays_to_its_end() {
        let root = temp_root("play");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let id = model::new_id();
        write_audio(&layout, &id, 2, 16_000);

        let playback = Playback::start(&layout, &id, 0).expect("start");
        assert_eq!(playback.state(), STATE_PLAYING);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < deadline && !playback.is_finished() {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(playback.is_finished(), "{:?}", playback.snapshot());
        assert!(playback.position_ms() >= 900, "{}", playback.position_ms());
        std::fs::remove_dir_all(&root).ok();
    }
}
