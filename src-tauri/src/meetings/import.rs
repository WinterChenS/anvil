//! Importing audio the user recorded somewhere else.
//!
//! The importer produces exactly what the recorder produces: PCM16, 16 kHz,
//! one file per meeting at `items/<id>/audio.wav`. Everything downstream —
//! playback, transcription, re-transcription — then works on imported audio
//! without a second code path.
//!
//! Three rules decide the shape of this module:
//!
//! * **Content, not extension.** The container is identified by probing the
//!   bytes, so a `.wav` that is really an MP3 still imports, and a renamed text
//!   file fails with a code the page can explain.
//! * **The source is read-only.** Nothing is written next to, or over, the file
//!   the user picked: a failed import must not damage the original.
//! * **Bounded memory.** Packets are decoded, downmixed and resampled one at a
//!   time and appended to the partial file, so a two-hour recording does not
//!   have to fit in RAM.
//!
//! The decode itself is Symphonia (pure Rust, no ffmpeg sidecar): MP3, AAC in
//! M4A, FLAC and WAV.

use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error as DecodeError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use super::capture::{RECORD_RATE, resample};
use super::layout::{AUDIO_FILE, MeetingLayout, probe_wav};
use super::model::{self, codes};
use super::wav::{WavSink, to_pcm};
use super::{Error, Result};

/// What one import produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Imported {
    /// Length of the published audio, in milliseconds.
    pub duration_ms: i64,
    /// Frames written at [`RECORD_RATE`].
    pub frames: u64,
}

/// Extensions the picker offers.
///
/// Only a filter for the dialog: [`import`] accepts whatever the probe can
/// identify, so a file the user renamed is still handled correctly.
pub const PICKER_EXTENSIONS: [&str; 4] = ["wav", "mp3", "m4a", "flac"];

/// The title a freshly imported meeting gets, from the file name it came from.
///
/// The stem is user text, so it is cleaned the same way a typed title is, and a
/// missing or empty stem falls back to a neutral word rather than the word for
/// "untitled" in one language.
#[must_use]
pub fn title_for(source: &Path) -> String {
    let stem = source
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    // A leading dot is a hidden file, not a title: `.m4a` would make a meeting
    // called `.m4a`.
    let stem = if stem.starts_with('.') {
        String::new()
    } else {
        stem
    };
    model::clean_title(&stem, "导入的会议")
}

/// Decode `source` into the meeting's audio file and publish it.
///
/// Returns only after the audio is a visible, playable file: the caller creates
/// the database row afterwards, so a failure anywhere leaves no half-imported
/// meeting behind. On failure the caller removes the item directory; on
/// cancellation the partial file is already gone.
pub fn import(
    layout: &MeetingLayout,
    id: &str,
    source: &Path,
    cancel: &AtomicBool,
) -> Result<Imported> {
    layout.ensure_item(id)?;
    let partial = layout.partial_audio(id)?;
    let mut sink = WavSink::create(&partial, 1, RECORD_RATE)?;

    let dropped = |error: Error| -> Error {
        let _ = std::fs::remove_file(&partial);
        error
    };

    match copy_as_mono(source, &mut sink, cancel) {
        Ok(frames) => {
            if frames == 0 {
                return Err(dropped(Error::conflict(
                    codes::INVALID_AUDIO,
                    "the file has no audio",
                )));
            }
            // Seal and close before the header is trusted: a partial write that
            // failed half way must not become a meeting.
            sink.finish().map_err(dropped)?;
        }
        Err(error) => return Err(dropped(error)),
    }

    // Verify what is actually on disk before it can be published: this is the
    // same probe playback and transcription rely on.
    let probe = probe_wav(&partial).map_err(dropped)?;
    if !probe.is_pcm() || probe.sample_rate != RECORD_RATE || probe.channels != 1 {
        return Err(dropped(Error::conflict(
            codes::STORAGE_UNAVAILABLE,
            format!(
                "the imported audio is not mono {RECORD_RATE} Hz PCM ({}ch {}Hz)",
                probe.channels, probe.sample_rate
            ),
        )));
    }
    layout.publish_audio(id).map_err(dropped)?;
    Ok(Imported {
        duration_ms: probe.duration_ms,
        frames: probe.duration_ms as u64 * u64::from(RECORD_RATE) / 1000,
    })
}

/// The file name a published import always has, for tests and for the page.
#[must_use]
pub fn published_name() -> &'static str {
    AUDIO_FILE
}

/// Decode the source and append it to `sink` as mono 16 kHz PCM.
fn copy_as_mono(source: &Path, sink: &mut WavSink, cancel: &AtomicBool) -> Result<u64> {
    let file = File::open(source)?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());

    // The hint is an optimisation, never the decision: the probe still has to
    // recognise the bytes, which is what keeps a renamed file honest.
    let mut hint = Hint::new();
    if let Some(extension) = source.extension().and_then(|value| value.to_str()) {
        hint.with_extension(extension);
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|error| {
            Error::conflict(
                codes::UNSUPPORTED_AUDIO,
                format!("this file is not audio Anvil can read: {error}"),
            )
        })?;
    let mut format = probed.format;

    let track = format
        .tracks()
        .iter()
        .find(|track| {
            track.codec_params.codec != CODEC_TYPE_NULL && track.codec_params.sample_rate.is_some()
        })
        .ok_or_else(|| {
            Error::conflict(
                codes::INVALID_AUDIO,
                "the file has no audio track Anvil can decode",
            )
        })?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|error| {
            Error::conflict(
                codes::UNSUPPORTED_AUDIO,
                format!("no decoder for this codec: {error}"),
            )
        })?;

    let mut frames = 0_u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::conflict(codes::CANCELED, "import cancelled"));
        }
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            // A file whose last packet is short is normal; the decoder has
            // already handed us everything it had.
            Err(DecodeError::IoError(error))
                if error.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(DecodeError::ResetRequired) => break,
            Err(error) => {
                return Err(Error::conflict(
                    codes::INVALID_AUDIO,
                    format!("the audio could not be read to its end: {error}"),
                ));
            }
        };
        if packet.track_id() != track_id {
            continue;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            // One damaged packet in the middle of a long file should cost that
            // packet, not the whole import.
            Err(DecodeError::DecodeError(_)) if frames > 0 => continue,
            Err(error) => {
                return Err(Error::conflict(
                    codes::INVALID_AUDIO,
                    format!("the audio could not be decoded: {error}"),
                ));
            }
        };

        let spec = *decoded.spec();
        let rate = spec.rate;
        let channels = spec.channels.count().max(1);
        let mut buffer = SampleBuffer::<f32>::new(u64::from(decoded.capacity() as u32), spec);
        buffer.copy_interleaved_ref(decoded);

        let interleaved = buffer.samples();
        let mono: Vec<f32> = if channels == 1 {
            interleaved.to_vec()
        } else {
            interleaved
                .chunks_exact(channels)
                .map(|frame| frame.iter().copied().sum::<f32>() / channels as f32)
                .collect()
        };
        let resampled = resample(&mono, rate, RECORD_RATE);
        if resampled.is_empty() {
            continue;
        }
        let pcm: Vec<i16> = resampled.iter().copied().map(to_pcm).collect();
        sink.write(&pcm)?;
        frames += pcm.len() as u64;
    }

    Ok(frames)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Arc;

    /// Fixtures are generated tone files, committed with the tests: they are
    /// the only way to prove a real MP3/M4A/FLAC decodes without a device.
    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("audio")
            .join(name)
    }

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "anvil-import-{tag}-{}-{}",
            std::process::id(),
            model::new_id()
        ));
        std::fs::create_dir_all(&root).expect("temp root");
        root
    }

    fn id() -> String {
        model::new_id()
    }

    fn import_fixture(tag: &str, name: &str) -> (PathBuf, MeetingLayout, String, Imported) {
        let root = temp_root(tag);
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let id = id();
        let imported =
            import(&layout, &id, &fixture(name), &AtomicBool::new(false)).expect("import");
        (root, layout, id, imported)
    }

    /// The length of the published file, read back through the same probe
    /// playback and transcription use.
    fn published_ms(layout: &MeetingLayout, id: &str) -> i64 {
        probe_wav(&layout.audio(id).expect("audio"))
            .expect("probe")
            .duration_ms
    }

    #[test]
    fn a_wav_is_published_as_mono_16k_pcm() {
        let (root, layout, id, imported) = import_fixture("wav", "tone-16k-mono.wav");
        assert!((550..=650).contains(&imported.duration_ms), "{imported:?}");
        let probe = probe_wav(&layout.audio(&id).expect("audio")).expect("probe");
        assert_eq!(probe.channels, 1);
        assert_eq!(probe.sample_rate, RECORD_RATE);
        assert_eq!(probe.bits_per_sample, 16);
        assert!(!layout.partial_audio(&id).expect("partial").exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn every_format_the_picker_offers_is_decoded() {
        for name in ["tone.mp3", "tone.m4a", "tone.flac"] {
            let (root, layout, id, imported) = import_fixture(name, name);
            // Lossy encoders pad, so the bound is loose; what matters is that a
            // real file decodes and lands on the recording's timeline.
            assert!(
                (500..=750).contains(&imported.duration_ms),
                "{name}: {imported:?}"
            );
            assert_eq!(imported.duration_ms, published_ms(&layout, &id), "{name}");
            std::fs::remove_dir_all(&root).ok();
        }
    }

    #[test]
    fn a_stereo_file_at_another_rate_is_downmixed_and_resampled() {
        let (root, layout, id, imported) = import_fixture("stereo", "tone-44k-stereo.wav");
        // 44.1 kHz stereo in, 16 kHz mono out: 0.6 s either way.
        assert!((550..=650).contains(&imported.duration_ms), "{imported:?}");
        let probe = probe_wav(&layout.audio(&id).expect("audio")).expect("probe");
        assert_eq!(probe.channels, 1);
        assert_eq!(probe.sample_rate, RECORD_RATE);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_text_file_wearing_an_audio_extension_is_refused() {
        let root = temp_root("fake");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let source = root.join("looks-like-a-meeting.m4a");
        std::fs::write(&source, b"this is not audio, it is a note about audio").expect("write");

        let id = id();
        let error = import(&layout, &id, &source, &AtomicBool::new(false)).expect_err("refused");
        assert!(matches!(
            error,
            Error::Conflict { ref code, .. }
                if code == codes::UNSUPPORTED_AUDIO || code == codes::INVALID_AUDIO
        ));
        // Nothing half-written is left to be mistaken for a meeting.
        assert!(!layout.audio(&id).expect("audio").exists());
        assert!(!layout.partial_audio(&id).expect("partial").exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn an_empty_file_is_refused() {
        let root = temp_root("empty");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let source = root.join("empty.wav");
        std::fs::write(&source, b"").expect("write");
        let error = import(&layout, &id(), &source, &AtomicBool::new(false)).expect_err("refused");
        assert!(matches!(error, Error::Conflict { .. }));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_container_without_an_audio_track_is_refused() {
        let root = temp_root("noaudio");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let error = import(
            &layout,
            &id(),
            &fixture("no-audio.mp4"),
            &AtomicBool::new(false),
        )
        .expect_err("refused");
        assert!(matches!(
            error,
            Error::Conflict { ref code, .. }
                if code == codes::UNSUPPORTED_AUDIO || code == codes::INVALID_AUDIO
        ));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_truncated_file_imports_only_what_is_readable() {
        let root = temp_root("truncated");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let whole = std::fs::read(fixture("tone.m4a")).expect("read fixture");
        let source = root.join("cut-off.m4a");
        std::fs::write(&source, &whole[..whole.len() / 2]).expect("write");

        // A truncated MP4 either decodes what survived or fails cleanly; it must
        // never publish a file the probe cannot read.
        let id = id();
        match import(&layout, &id, &source, &AtomicBool::new(false)) {
            Ok(imported) => {
                assert!(imported.duration_ms > 0);
                assert!(layout.audio(&id).expect("audio").exists());
            }
            Err(error) => {
                assert!(matches!(error, Error::Conflict { .. }), "{error}");
                assert!(!layout.audio(&id).expect("audio").exists());
            }
        }
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_long_recording_imports_end_to_end() {
        // Ten minutes at 16 kHz: long enough to prove the loop streams rather
        // than special-casing short files, short enough for a unit test.
        let root = temp_root("long");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let source = root.join("ten-minutes.wav");
        let frames = RECORD_RATE * 600;
        let mut sink = WavSink::create(&source, 1, RECORD_RATE).expect("wav");
        let block = vec![1_000_i16; RECORD_RATE as usize];
        for _ in 0..600 {
            sink.write(&block).expect("write");
        }
        sink.finish().expect("finish");

        let imported = import(&layout, &id(), &source, &AtomicBool::new(false)).expect("import");
        assert!(
            (599_000..=601_000).contains(&imported.duration_ms),
            "{imported:?}"
        );
        assert_eq!(imported.frames, u64::from(frames));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn the_source_file_is_left_exactly_as_it_was() {
        let root = temp_root("readonly");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let source = root.join("原样保留.m4a");
        std::fs::copy(fixture("tone.m4a"), &source).expect("copy");
        let before = (
            std::fs::read(&source).expect("read"),
            source_modified(&source),
        );

        import(&layout, &id(), &source, &AtomicBool::new(false)).expect("import");

        let after = (
            std::fs::read(&source).expect("read"),
            source_modified(&source),
        );
        assert_eq!(before, after, "the picked file must not be touched");
        std::fs::remove_dir_all(&root).ok();
    }

    fn source_modified(path: &Path) -> std::time::SystemTime {
        std::fs::metadata(path)
            .expect("metadata")
            .modified()
            .expect("mtime")
    }

    #[test]
    fn a_cancelled_import_publishes_nothing() {
        let root = temp_root("cancel");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let cancel = Arc::new(AtomicBool::new(true));
        let id = id();
        let error = import(&layout, &id, &fixture("tone.flac"), &cancel).expect_err("cancelled");
        assert!(matches!(
            error,
            Error::Conflict { ref code, .. } if code == codes::CANCELED
        ));
        assert!(!layout.audio(&id).expect("audio").exists());
        assert!(!layout.partial_audio(&id).expect("partial").exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_missing_source_is_a_storage_error_not_a_panic() {
        let root = temp_root("missing");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let error = import(
            &layout,
            &id(),
            &root.join("nothing-here.wav"),
            &AtomicBool::new(false),
        )
        .expect_err("missing");
        assert!(matches!(error, Error::Io(_)), "{error}");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_title_comes_from_the_file_name_but_is_cleaned() {
        assert_eq!(
            title_for(Path::new("D:/录音/产品周会 12-09.m4a")),
            "产品周会 12-09"
        );
        assert_eq!(title_for(Path::new("D:/录音/.m4a")), "导入的会议");
        assert_eq!(published_name(), AUDIO_FILE);
    }
}
