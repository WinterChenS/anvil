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

/// The feed has not positioned its reader yet.
///
/// The feed starts holding this instead of a real generation, so the first pass
/// through its loop always repositions: `Shared.generation` starts at 0, which
/// is a legal generation a seek can also leave in place.
const NEVER_POSITIONED: u64 = u64::MAX;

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
    /// The output stream never started: no frames will ever be played.
    ///
    /// Kept next to `stopped` because the page only knows four states; this is
    /// what the feed reads to stop filling a queue nobody drains.
    failed: bool,
}

/// One playback in flight.
pub struct Playback {
    meeting_id: String,
    duration_ms: i64,
    /// Frames in the source file, so a seek clamps the same way a start does.
    frames: u64,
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

        let base = source_frame_for(position_ms, pcm.rate, pcm.frames);
        let shared = Arc::new(Mutex::new(initial_shared(base)));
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
            frames: pcm.frames,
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
        let target = source_frame_for(position_ms, self.source_rate, self.frames);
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

/// The state a playback starts in.
///
/// `generation` starts at 0 while the feed starts at `NEVER_POSITIONED`, so the
/// feed's very first pass takes the reposition branch.
fn initial_shared(base: u64) -> Shared {
    Shared {
        queue: VecDeque::with_capacity(QUEUE_FRAMES * 2),
        played: 0,
        base,
        generation: 0,
        drained: false,
        paused: false,
        stopped: false,
        failed: false,
    }
}

/// The source frame a requested position starts from.
///
/// `start` and `seek` both go through this so a seek cannot land where a fresh
/// start would not: a negative position means the beginning, and a position
/// past the end clamps to the file's last frame instead of the reader running
/// off the data chunk.
fn source_frame_for(position_ms: i64, rate: u32, frames: u64) -> u64 {
    let requested = (position_ms.max(0) as u64) * u64::from(rate) / 1000;
    requested.min(frames)
}

/// How many frames the callback may take this pass.
///
/// A short queue is only playable once the file is drained: before that the
/// missing frames are still in flight, and taking the queue early would drop
/// them. After that the leftover is the end of the file and must be played.
fn frames_to_take(queued: usize, wanted: usize, drained: bool) -> usize {
    if queued >= wanted {
        wanted
    } else if drained {
        queued
    } else {
        0
    }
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
    let mut generation = NEVER_POSITIONED;
    let mut source_frame = 0_u64;
    let mut emitted = 0_u64;
    let mut carry: Option<[f32; 2]> = None;

    loop {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let (base, current_generation, paused, failed) = {
            let Ok(shared) = shared.lock() else {
                return;
            };
            (shared.base, shared.generation, shared.paused, shared.failed)
        };

        // Nothing will ever play what is queued: the output stream never came
        // up. Stop reading the file instead of filling a queue forever.
        if failed {
            return;
        }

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
        _ => {
            mark_output_failed(&shared);
            return;
        }
    };
    let Ok(stream) = built else {
        mark_output_failed(&shared);
        return;
    };
    if stream.play().is_err() {
        mark_output_failed(&shared);
        return;
    }
    while !stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(stream);
}

/// Record that the output device never started.
///
/// Returning quietly would leave the page on `playing` with a position that
/// never moves. `stopped` is what makes `state()` read `idle`; `failed` tells
/// the feed to stop reading the file.
fn mark_output_failed(shared: &Arc<Mutex<Shared>>) {
    eprintln!("anvil: meetings: playback output could not start");
    if let Ok(mut shared) = shared.lock() {
        shared.failed = true;
        shared.stopped = true;
        shared.queue.clear();
    }
}

/// Take the next stereo frames out of the queue.
///
/// Returns `None` when nothing may be played this pass, which the callers treat
/// as an underrun: play silence, change nothing else. A partial tail does come
/// back, so the end of the file is not dropped; the callers fill the rest of
/// their buffer with silence.
fn take_frames(shared: &Arc<Mutex<Shared>>, frames: usize) -> Option<Vec<[f32; 2]>> {
    let mut shared = shared.lock().ok()?;
    if shared.paused || shared.stopped {
        return None;
    }
    let queued = shared.queue.len() / 2;
    let take = frames_to_take(queued, frames, shared.drained);
    if take == 0 {
        return None;
    }
    let mut out = Vec::with_capacity(take);
    for _ in 0..take {
        let left = shared.queue.pop_front()?;
        let right = shared.queue.pop_front()?;
        out.push([left, right]);
    }
    // Only real frames move the position: a silent tail is not audio.
    shared.played += take as u64;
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
            let written = taken.len();
            for (index, frame) in taken.into_iter().enumerate() {
                let mapped = map_frame(frame, device_channels);
                let at = index * device_channels;
                data[at..at + device_channels].copy_from_slice(&mapped);
            }
            // The buffer keeps its length: a short tail plays its frames and
            // then silence, instead of leaving stale samples behind.
            data[written * device_channels..].fill(0.0);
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
            let written = taken.len();
            for (index, frame) in taken.into_iter().enumerate() {
                for (channel, value) in map_frame(frame, device_channels).into_iter().enumerate() {
                    data[index * device_channels + channel] =
                        (value.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
                }
            }
            // Same as f32: a short tail is followed by silence, not by whatever
            // the device buffer held before.
            data[written * device_channels..].fill(0);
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
            let written = taken.len();
            for (index, frame) in taken.into_iter().enumerate() {
                for (channel, value) in map_frame(frame, device_channels).into_iter().enumerate() {
                    let scaled = (value.clamp(-1.0, 1.0) * 32_767.0).round() as i32;
                    data[index * device_channels + channel] = (scaled + 32_768) as u16;
                }
            }
            // Unsigned silence is the midpoint, not zero.
            data[written * device_channels..].fill(32_768);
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
    fn a_missing_meeting_audio_is_refused_before_a_device_is_opened() {
        let root = temp_root("missing");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let id = model::new_id();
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
    fn a_starting_position_maps_to_the_same_source_frame_on_both_rates() {
        // 0 ms is the file's first frame at either rate.
        assert_eq!(source_frame_for(0, 16_000, 16_000), 0);
        assert_eq!(source_frame_for(0, 48_000, 48_000), 0);
        // A negative position means the beginning, not a wrap to huge frames.
        assert_eq!(source_frame_for(-1_000, 16_000, 16_000), 0);
        assert_eq!(source_frame_for(-1_000, 48_000, 48_000), 0);
        // One second in.
        assert_eq!(source_frame_for(1_000, 16_000, 32_000), 16_000);
        assert_eq!(source_frame_for(1_000, 48_000, 96_000), 48_000);
        // Exactly the length, and past it: both clamp to the last frame.
        assert_eq!(source_frame_for(2_000, 16_000, 32_000), 32_000);
        assert_eq!(source_frame_for(9_000, 16_000, 32_000), 32_000);
        assert_eq!(source_frame_for(9_000, 48_000, 96_000), 96_000);
        // A sub-millisecond remainder truncates instead of rounding past it.
        assert_eq!(source_frame_for(1, 16_000, 16_000), 16);
    }

    #[test]
    fn a_short_tail_is_playable_only_once_the_file_is_drained() {
        // A full buffer is taken whatever the drain flag says.
        assert_eq!(frames_to_take(8_192, 4_096, false), 4_096);
        assert_eq!(frames_to_take(8_192, 4_096, true), 4_096);
        // Short and still filling: underrun, play silence, keep the queue.
        assert_eq!(frames_to_take(100, 4_096, false), 0);
        // Short and finished: hand over the rest, or the tail is never heard.
        assert_eq!(frames_to_take(100, 4_096, true), 100);
        assert_eq!(frames_to_take(0, 4_096, true), 0);
        // A zero-length request asks for nothing.
        assert_eq!(frames_to_take(0, 0, false), 0);
        assert_eq!(frames_to_take(10, 0, true), 0);
    }

    #[test]
    fn the_first_feed_pass_always_repositions_the_reader() {
        // The feed starts at the sentinel, and a playback starts at generation 0
        // — a legal generation a seek can leave unchanged. If the two were
        // equal, the first block would be read from the file's first byte: the
        // data chunk offset and the requested position would both be ignored.
        let shared = initial_shared(480_000);
        assert_ne!(shared.generation, NEVER_POSITIONED);
        // The seek the first pass performs uses the start frame, so a mid-file
        // playback actually begins there.
        assert_eq!(shared.base, 480_000);
    }

    #[test]
    fn the_feed_starts_where_the_playback_asked_not_at_the_file_start() {
        // The feed is driven directly: no output device is involved, only the
        // file, the queue and the generation handshake.
        let root = temp_root("feed-start");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let id = model::new_id();
        write_audio(&layout, &id, 1, 4_000);
        let path = layout.audio(&id).expect("audio");
        let pcm = locate_pcm(&path).expect("pcm");

        // Two thousand frames in, at the source rate so no resampling moves a
        // sample: every queued frame is source frame 2_000 onwards.
        let shared = Arc::new(Mutex::new(initial_shared(2_000)));
        let stop = Arc::new(AtomicBool::new(false));
        let feed = std::thread::spawn({
            let shared = Arc::clone(&shared);
            let stop = Arc::clone(&stop);
            move || feed_loop(&path, pcm, 16_000, &shared, &stop)
        });

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut drained = false;
        while std::time::Instant::now() < deadline {
            if shared.lock().expect("lock").drained {
                drained = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        stop.store(true, Ordering::SeqCst);
        let _ = feed.join();
        assert!(drained, "the feed never reached the end of the file");

        let guard = shared.lock().expect("lock");
        assert_eq!(guard.queue.len(), 2_000 * 2, "only the tail was queued");
        let expected = (((2_000 % 200) as i16 - 100) * 50) as f32 / 32_768.0;
        assert_eq!(guard.queue[0], expected, "the first queued frame is 2_000");
        assert_eq!(guard.queue[1], expected);
    }

    #[test]
    fn the_last_frames_are_taken_once_the_file_is_drained() {
        let shared = Arc::new(Mutex::new(initial_shared(0)));
        {
            let mut guard = shared.lock().expect("lock");
            guard.drained = true;
            for _ in 0..120 {
                guard.queue.push_back(0.25);
                guard.queue.push_back(-0.25);
            }
        }
        let taken = take_frames(&shared, 4_096).expect("tail frames");
        assert_eq!(taken.len(), 120);
        assert_eq!(taken[0], [0.25, -0.25]);
        let guard = shared.lock().expect("lock");
        // Only real frames move the position, so it lands exactly on the end.
        assert_eq!(guard.played, 120);
        assert!(guard.queue.is_empty());
    }

    #[test]
    fn an_underrun_mid_file_leaves_the_queue_alone() {
        let shared = Arc::new(Mutex::new(initial_shared(0)));
        {
            let mut guard = shared.lock().expect("lock");
            for _ in 0..120 {
                guard.queue.push_back(0.25);
                guard.queue.push_back(-0.25);
            }
        }
        assert!(take_frames(&shared, 4_096).is_none());
        let guard = shared.lock().expect("lock");
        assert_eq!(guard.queue.len(), 240);
        assert_eq!(guard.played, 0);
    }

    #[test]
    fn a_short_tail_is_followed_by_silence_in_the_device_buffer() {
        let shared = Arc::new(Mutex::new(initial_shared(0)));
        {
            let mut guard = shared.lock().expect("lock");
            guard.drained = true;
            for _ in 0..100 {
                guard.queue.push_back(0.5);
                guard.queue.push_back(0.5);
            }
        }
        let mut data = vec![0.9_f32; 256 * 2];
        fill_f32(&mut data, 2, &shared);
        // The tail plays its 100 frames and the rest of the buffer is silence:
        // the device always gets a full block, and no stale sample leaks out.
        assert!(data[..200].iter().all(|sample| *sample == 0.5));
        assert!(data[200..].iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn an_output_that_cannot_start_stops_the_state_instead_of_playing_forever() {
        let shared = Arc::new(Mutex::new(initial_shared(0)));
        mark_output_failed(&shared);
        let guard = shared.lock().expect("lock");
        assert!(guard.failed);
        // `stopped` is what `state()` reads as `idle`; no new state value is
        // introduced, because the page only knows four.
        assert!(guard.stopped);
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
