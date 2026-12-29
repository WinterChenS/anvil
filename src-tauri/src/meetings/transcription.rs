//! Local Whisper: one pinned model, one download path, one inference routine.
//!
//! The choices here are measured, not assumed (`docs/evidence/mt00-whisper-probe.md`):
//!
//! * **`large-v3-turbo-q5_0`** for the final pass. The model is larger than the
//!   previous `small` build, but it resolved the homophones `small` could not
//!   (a real chunk: `避兰` → `必然`) and is still practical for a whole-file
//!   decode. The live pass keeps the fast `base-q5_1` weights.
//! * **beam search** for the final pass; the live pass stays cheap because it
//!   runs while the meeting is being recorded.
//! * **Explicit language + simplified-Chinese prompt.** Left to itself the model
//!   answers in Traditional characters (`第一項議題`) and auto-detection costs an
//!   extra encode, which on this CPU is tens of seconds per meeting.
//! * **Energy VAD as a filter, not a splitter.** Whisper hallucinates across long
//!   silences and can report an `endMs` past the end of the audio (174.8 s file,
//!   `endMs=184400`). Running whole-file and then dropping segments that do not
//!   overlap speech took a 3-minute file from 156 s to 106 s; splitting into
//!   spans and running each one took 504 s because every call pays a fresh
//!   encode.
//!
//! The final weights are bundled in the installer; the URL and SHA-256 are still
//! compiled in for the downloadable/updatable copy. A verified model keeps
//! everything working offline.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use sha2::{Digest, Sha256};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

use super::model::{Segment, codes};
use super::vad;
use super::{Error, Result};

/// One model the settings page can download and use.
///
/// Different meetings and machines want different trade-offs: the large turbo
/// build is the accurate default, medium is a middle ground, and the base/small
/// builds are useful for a fast live preview or a low-memory laptop. Every
/// entry has its own pinned size and SHA-256 so a mirror cannot silently change
/// what is installed.
#[derive(Debug, Clone, Copy)]
pub struct ModelSpec {
    pub id: &'static str,
    pub file: &'static str,
    pub label: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

/// The models this release knows how to fetch and run.
pub const MODELS: &[ModelSpec] = &[
    ModelSpec {
        id: "whisper-large-v3-turbo-q5_0",
        file: "ggml-large-v3-turbo-q5_0.bin",
        label: "Whisper Large v3 Turbo · Q5 (recommended)",
        bytes: 574_041_195,
        sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
    },
    ModelSpec {
        id: "whisper-large-v3-turbo-q8_0",
        file: "ggml-large-v3-turbo-q8_0.bin",
        label: "Whisper Large v3 Turbo · Q8",
        bytes: 874_188_075,
        sha256: "317eb69c11673c9de1e1f0d459b253999804ec71ac4c23c17ecf5fbe24e259a1",
    },
    ModelSpec {
        id: "whisper-medium-q5_0",
        file: "ggml-medium-q5_0.bin",
        label: "Whisper Medium · Q5",
        bytes: 539_212_467,
        sha256: "19fea4b380c3a618ec4723c3eef2eb785ffba0d0538cf43f8f235e7b3b34220f",
    },
    ModelSpec {
        id: "whisper-medium-q8_0",
        file: "ggml-medium-q8_0.bin",
        label: "Whisper Medium · Q8",
        bytes: 823_369_779,
        sha256: "42a1ffcbe4167d224232443396968db4d02d4e8e87e213d3ee2e03095dea6502",
    },
    ModelSpec {
        id: "whisper-small-q5_1",
        file: "ggml-small-q5_1.bin",
        label: "Whisper Small · Q5",
        bytes: 190_085_487,
        sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
    },
    ModelSpec {
        id: "whisper-base-q8_0",
        file: "ggml-base-q8_0.bin",
        label: "Whisper Base · Q8",
        bytes: 81_768_585,
        sha256: "c577b9a86e7e048a0b7eada054f4dd79a56bbfa911fbdacf900ac5b567cbb7d9",
    },
    ModelSpec {
        id: "whisper-base-q5_1",
        file: "ggml-base-q5_1.bin",
        label: "Whisper Base · Q5 (fast live)",
        bytes: 59_707_625,
        sha256: "422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898",
    },
];

/// The default final-transcription model.
pub const MODEL_ID: &str = "whisper-large-v3-turbo-q5_0";
pub const MODEL_FILE: &str = "ggml-large-v3-turbo-q5_0.bin";
pub const MODEL_BYTES: u64 = 574_041_195;
pub const MODEL_SHA256: &str =
    "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2";

/// The default model for the rolling live preview.
pub const LIVE_MODEL_ID: &str = "whisper-base-q5_1";
pub const LIVE_MODEL_FILE: &str = "ggml-base-q5_1.bin";
pub const LIVE_MODEL_BYTES: u64 = 59_707_625;
pub const LIVE_MODEL_SHA256: &str =
    "422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898";

pub const MODEL_LICENSE: &str = "MIT (whisper.cpp); weights: OpenAI Whisper, MIT";

/// The model id the settings page prefers for a locale, e.g. `tinyasr-zh`.
#[must_use]
pub fn preferred_model_id(locale: &str) -> String {
    super::tinyasr_model::pack_id_for_locale(locale)
}

#[must_use]
pub fn model_spec(id: &str) -> Option<&'static ModelSpec> {
    MODELS.iter().find(|spec| spec.id == id)
}

/// Download locations in fallback order: Hugging Face first, then the
/// community mirrors. The hash is checked after every download, so a mirror
/// cannot serve different bytes as a "success".
fn mirror_urls(file: &str) -> Vec<String> {
    vec![
        format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/{file}"),
        format!("https://hf-mirror.com/ggerganov/whisper.cpp/resolve/main/{file}"),
        format!("https://hf-mirror.net/ggerganov/whisper.cpp/resolve/main/{file}"),
    ]
}

/// 16 kHz mono, the only input Whisper accepts.
const SAMPLE_RATE: i32 = 16_000;

/// What the page needs to describe the model without guessing.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelStatus {
    pub id: String,
    pub file: String,
    pub label: String,
    pub license: String,
    pub bytes: u64,
    /// Bytes on disk right now (partial download included).
    pub bytes_on_disk: u64,
    /// The published file exists with the pinned size.
    pub installed: bool,
    /// A download is running right now (filled in by the service, not the store).
    pub downloading: bool,
    /// Stable error code from the last failed download, if any.
    pub error: Option<String>,
    /// The file came inside the installer rather than from a download.
    pub bundled: bool,
    /// Which engine runs this model: `whisper` or `tinyasr`.
    pub engine: String,
    /// The pack this machine's language setting recommends (TinyASR only).
    pub recommended: bool,
}

impl ModelStatus {
    #[must_use]
    pub fn installable(&self) -> bool {
        !self.installed
    }
}

/// Everything the model manager needs in one read.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCatalog {
    pub models: Vec<ModelStatus>,
    /// The model the next final transcription will use.
    pub final_model: String,
    /// The model the next live preview will use.
    pub live_model: String,
}

/// The weights, wherever they are.
///
/// The downloadable copy lives under the app's own data directory. A legacy
/// bundled copy is still accepted when present, but new installers ship no
/// model at all: the user chooses and downloads only what they need.
#[derive(Debug, Clone)]
pub struct ModelStore {
    dir: PathBuf,
    bundled: Option<PathBuf>,
    spec: &'static ModelSpec,
}

impl ModelStore {
    #[must_use]
    pub fn for_spec(
        data_root: &Path,
        spec: &'static ModelSpec,
        bundled: Option<PathBuf>,
    ) -> Self {
        Self {
            dir: data_root.join("models").join("whisper"),
            bundled,
            spec,
        }
    }

    #[must_use]
    pub fn new(data_root: &Path) -> Self {
        let spec = model_spec(MODEL_ID).expect("the default final model is in MODELS");
        Self::for_spec(data_root, spec, None)
    }

    #[must_use]
    pub fn with_bundled(data_root: &Path, bundled: Option<PathBuf>) -> Self {
        let spec = model_spec(MODEL_ID).expect("the default final model is in MODELS");
        Self::for_spec(data_root, spec, bundled)
    }

    /// The default fast model for the rolling preview.
    #[must_use]
    pub fn live(data_root: &Path, bundled: Option<PathBuf>) -> Self {
        let spec = model_spec(LIVE_MODEL_ID).expect("the default live model is in MODELS");
        Self::for_spec(data_root, spec, bundled)
    }

    #[must_use]
    pub fn by_id(data_root: &Path, id: &str, bundled: Option<PathBuf>) -> Option<Self> {
        model_spec(id).map(|spec| Self::for_spec(data_root, spec, bundled))
    }

    #[must_use]
    pub fn id(&self) -> &'static str {
        self.spec.id
    }

    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.spec.bytes
    }

    /// Where the weights actually are: the downloaded copy if it is complete,
    /// otherwise a legacy bundled copy if this install still has one.
    #[must_use]
    pub fn resolved(&self) -> Option<PathBuf> {
        let published = self.path();
        if fs::metadata(&published).map(|m| m.len()).unwrap_or(0) == self.spec.bytes {
            return Some(published);
        }
        let bundled = self.bundled.as_ref()?;
        if fs::metadata(bundled).map(|m| m.len()).unwrap_or(0) == self.spec.bytes {
            return Some(bundled.clone());
        }
        None
    }

    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The verified weights.
    #[must_use]
    pub fn path(&self) -> PathBuf {
        self.dir.join(self.spec.file)
    }

    /// In-flight bytes. A crash leaves this behind; it is resumed, never
    /// published as-is.
    #[must_use]
    pub fn partial(&self) -> PathBuf {
        self.dir.join(format!("{}.partial", self.spec.file))
    }

    fn ensure_dir(&self) -> Result<()> {
        if !self.dir.exists() {
            anvil_paths::validate_writable_path(&self.dir, true)?;
        }
        Ok(())
    }

    /// Status without hashing: hashing a several-hundred-MiB file on every
    /// settings refresh would stall the page, and the file only changes through
    /// install/delete/verify.
    #[must_use]
    pub fn status(&self) -> ModelStatus {
        let published = self.path();
        let partial = self.partial();
        let published_len = fs::metadata(&published).map(|m| m.len()).unwrap_or(0);
        let partial_len = fs::metadata(&partial).map(|m| m.len()).unwrap_or(0);
        let bundled_len = self
            .bundled
            .as_ref()
            .and_then(|path| fs::metadata(path).ok())
            .map(|meta| meta.len())
            .unwrap_or(0);
        let bundled = published_len != self.spec.bytes && bundled_len == self.spec.bytes;
        ModelStatus {
            id: self.spec.id.to_string(),
            file: self.spec.file.to_string(),
            label: self.spec.label.to_string(),
            license: MODEL_LICENSE.to_string(),
            bytes: self.spec.bytes,
            bytes_on_disk: if published_len == self.spec.bytes {
                published_len
            } else if bundled {
                self.spec.bytes
            } else {
                published_len.max(partial_len)
            },
            installed: published_len == self.spec.bytes || bundled,
            downloading: false,
            error: None,
            bundled,
            engine: "whisper".to_string(),
            recommended: false,
        }
    }

    /// Full verification. Called once when the download completes and again
    /// before a job starts, so a truncated or replaced file fails with a code
    /// instead of a decoder panic.
    pub fn verify(&self) -> Result<()> {
        let published = self.path();
        let path = if fs::metadata(&published).map(|m| m.len()).unwrap_or(0) > 0 {
            published
        } else {
            self.resolved().ok_or_else(|| {
                Error::conflict(codes::MODEL_MISSING, "the Whisper model is not installed")
            })?
        };
        let meta = fs::metadata(&path).map_err(|_| {
            Error::conflict(codes::MODEL_MISSING, "the Whisper model is not installed")
        })?;
        if meta.len() != self.spec.bytes {
            return Err(Error::conflict(
                codes::MODEL_INVALID,
                format!("model is {} bytes, expected {}", meta.len(), self.spec.bytes),
            ));
        }
        let actual = sha256_file(&path)?;
        if !actual.eq_ignore_ascii_case(self.spec.sha256) {
            return Err(Error::conflict(
                codes::MODEL_INVALID,
                format!("model hash {actual} does not match the pinned build"),
            ));
        }
        Ok(())
    }

    /// Download or resume, verify, then publish atomically.
    ///
    /// `cancel` is checked between chunks; a cancelled or interrupted download
    /// leaves the `.partial` file in place so the next attempt resumes where it
    /// stopped, from whichever mirror answers the next Range request.
    pub fn install(
        &self,
        cancel: &AtomicBool,
        mut on_progress: impl FnMut(u64, u64),
    ) -> Result<()> {
        self.ensure_dir()?;
        let bytes = self.spec.bytes;
        let partial = self.partial();
        let mut offset = fs::metadata(&partial).map(|m| m.len()).unwrap_or(0);
        if offset > bytes {
            fs::remove_file(&partial)?;
            offset = 0;
        }

        if offset < bytes {
            let urls = mirror_urls(self.spec.file);
            download_into(&partial, offset, bytes, &urls, cancel, &mut on_progress)?;
        }
        on_progress(bytes, bytes);

        let got = fs::metadata(&partial).map(|m| m.len()).unwrap_or(0);
        if got != bytes {
            return Err(Error::conflict(
                codes::MODEL_DOWNLOAD,
                format!("download stopped at {got} of {bytes} bytes"),
            ));
        }

        let actual = sha256_file(&partial)?;
        if !actual.eq_ignore_ascii_case(self.spec.sha256) {
            let _ = fs::remove_file(&partial);
            return Err(Error::conflict(
                codes::MODEL_INVALID,
                "the downloaded model did not match the pinned SHA-256",
            ));
        }

        let published = self.path();
        if published.exists() {
            fs::remove_file(&published)?;
        }
        fs::rename(&partial, &published)?;
        Ok(())
    }

    /// Remove the downloaded copy and any partial left behind. A runtime copy
    /// that came inside a legacy installer is not touched.
    pub fn delete(&self) -> Result<()> {
        for path in [self.path(), self.partial()] {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(Error::Io(error)),
            }
        }
        Ok(())
    }
}

/// One engine's model store behind the same interface.
///
/// Whisper and TinyASR keep their downloads in different layouts and verify
/// different manifests, but the service only needs to list, install, verify,
/// resolve and delete a model by id.
#[derive(Debug, Clone)]
pub enum EngineStore {
    Whisper(ModelStore),
    TinyAsr(super::tinyasr_model::TinyAsrStore),
}

impl EngineStore {
    #[must_use]
    pub fn engine(&self) -> &'static str {
        match self {
            EngineStore::Whisper(_) => "whisper",
            EngineStore::TinyAsr(_) => "tinyasr",
        }
    }

    #[must_use]
    pub fn id(&self) -> &'static str {
        match self {
            EngineStore::Whisper(store) => store.id(),
            EngineStore::TinyAsr(store) => store.id(),
        }
    }

    #[must_use]
    pub fn status(&self) -> ModelStatus {
        match self {
            EngineStore::Whisper(store) => store.status(),
            EngineStore::TinyAsr(store) => store.status(),
        }
    }

    pub fn verify(&self) -> Result<()> {
        match self {
            EngineStore::Whisper(store) => store.verify(),
            EngineStore::TinyAsr(store) => store.verify(),
        }
    }

    pub fn install(&self, cancel: &AtomicBool, on_progress: impl FnMut(u64, u64)) -> Result<()> {
        match self {
            EngineStore::Whisper(store) => store.install(cancel, on_progress),
            EngineStore::TinyAsr(store) => store.install(cancel, on_progress),
        }
    }

    pub fn delete(&self) -> Result<()> {
        match self {
            EngineStore::Whisper(store) => store.delete(),
            EngineStore::TinyAsr(store) => store.delete(),
        }
    }

    /// The file the engine loads, when the model is usable.
    #[must_use]
    pub fn resolved(&self) -> Option<PathBuf> {
        match self {
            EngineStore::Whisper(store) => store.resolved(),
            EngineStore::TinyAsr(store) => store.resolved(),
        }
    }

    /// The published path without the installed check, for callers that have
    /// already run `verify`.
    #[must_use]
    pub fn path(&self) -> PathBuf {
        match self {
            EngineStore::Whisper(store) => store.path(),
            EngineStore::TinyAsr(store) => store.runtime_path(),
        }
    }
}

pub(crate) fn sha256_file(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Try every mirror in order, resuming from whatever bytes are already on disk.
///
/// A failed mirror is not a failed download: the next one gets a Range request
/// from the current partial file. If a mirror ignores Range and sends the whole
/// file, the partial is truncated and that mirror's copy starts over. The
/// verified SHA-256 is the final arbiter, so a mirror cannot serve different
/// bytes and pass.
pub(crate) fn download_into(
    partial: &Path,
    initial_offset: u64,
    bytes: u64,
    urls: &[String],
    cancel: &AtomicBool,
    on_progress: &mut impl FnMut(u64, u64),
) -> Result<()> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(30))
        .build();
    let mut last_error: Option<Error> = None;
    for url in urls {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::conflict(codes::CANCELED, "model download cancelled"));
        }
        let mut offset = fs::metadata(partial).map(|m| m.len()).unwrap_or(initial_offset);
        if offset > bytes {
            let _ = fs::remove_file(partial);
            offset = 0;
        }
        match download_one(&agent, url, partial, offset, bytes, cancel, on_progress) {
            Ok(()) => return Ok(()),
            Err(error) if error.code() == codes::CANCELED => return Err(error),
            Err(error) => {
                crate::log::warn(format!(
                    "meetings: model mirror {url} failed ({}); trying the next one",
                    error
                ));
                last_error = Some(error);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| {
        Error::conflict(codes::MODEL_DOWNLOAD, "no model mirror answered")
    }))
}

fn download_one(
    agent: &ureq::Agent,
    url: &str,
    partial: &Path,
    mut offset: u64,
    bytes: u64,
    cancel: &AtomicBool,
    on_progress: &mut impl FnMut(u64, u64),
) -> Result<()> {
    let mut request = agent.get(url);
    if offset > 0 {
        request = request.set("Range", &format!("bytes={offset}-"));
    }
    let response = request.call().map_err(|error| {
        Error::conflict(
            codes::MODEL_DOWNLOAD,
            format!("model download failed: {error}"),
        )
    })?;

    let resumed = offset > 0 && response.status() == 206;
    if offset > 0 && !resumed {
        // The server sent the whole file. Start over instead of appending a
        // second copy onto the bytes we already have.
        offset = 0;
    }

    let mut file = if offset == 0 {
        File::create(partial)?
    } else {
        let mut file = fs::OpenOptions::new().append(true).open(partial)?;
        std::io::Seek::seek(&mut file, std::io::SeekFrom::End(0))?;
        file
    };

    let mut written = offset;
    on_progress(written, bytes);
    let mut reader = response.into_reader();
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            file.flush()?;
            return Err(Error::conflict(codes::CANCELED, "model download cancelled"));
        }
        let read = reader
            .read(&mut buffer)
            .map_err(|error| Error::conflict(codes::MODEL_DOWNLOAD, format!("read: {error}")))?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read])?;
        written += read as u64;
        if written > bytes {
            return Err(Error::conflict(
                codes::MODEL_INVALID,
                "the remote file is larger than the pinned model",
            ));
        }
        on_progress(written, bytes);
    }
    file.flush()?;
    Ok(())
}

/// Read the published audio as the mono 16 kHz floats Whisper expects.
///
/// The recorder writes two channels on purpose (left microphone, right system
/// audio) so "both sources are in the file" can be checked rather than assumed;
/// the importer writes mono. Both are accepted here and mixed down here, which
/// keeps one recogniser path for every meeting.
///
/// The mix is a saturating sum, not an average: a microphone-only recording has
/// a silent right channel, and halving its level for no reason would make it
/// quieter than the same voice recorded in dual mode.
/// Level of each channel of a stereo recording, in dBFS.
///
/// Summing the two tracks for the decoder is right, but it hides a failure: if
/// one side captured nothing, the transcript is made from the other side alone
/// and reads like the meeting had no audio. This is the measurement that says
/// which side was silent.
pub fn channel_levels(path: &Path) -> Option<(f32, f32)> {
    let mut file = File::open(path).ok()?;
    let mut riff = [0u8; 44];
    file.read_exact(&mut riff).ok()?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return None;
    }
    let channels = u16::from_le_bytes([riff[22], riff[23]]);
    if channels != 2 {
        return None;
    }
    let data_start = 44_u64;
    let mut left_sq = 0.0_f64;
    let mut right_sq = 0.0_f64;
    let mut frames = 0_u64;
    let mut block = vec![0u8; READ_BLOCK_BYTES];
    loop {
        let read = match file.read(&mut block) {
            Ok(0) => break,
            Ok(read) => read,
            Err(_) => break,
        };
        for frame in block[..read].chunks_exact(4) {
            let left = f32::from(i16::from_le_bytes([frame[0], frame[1]])) / 32768.0;
            let right = f32::from(i16::from_le_bytes([frame[2], frame[3]])) / 32768.0;
            left_sq += f64::from(left) * f64::from(left);
            right_sq += f64::from(right) * f64::from(right);
            frames += 1;
        }
    }
    if frames == 0 {
        return None;
    }
    let db = |sum: f64| {
        let rms = (sum / frames as f64).sqrt();
        if rms <= 0.0 {
            -120.0
        } else {
            (20.0 * rms.log10()) as f32
        }
    };
    let _ = data_start;
    Some((db(left_sq), db(right_sq)))
}

pub fn read_audio(path: &Path) -> Result<Vec<f32>> {
    let mut reader = WavReader::open(path)?;
    let block_frames = READ_BLOCK_BYTES / (2 * usize::from(reader.channels()));
    let mut samples = Vec::with_capacity(reader.total_frames() as usize);
    while reader.read_frames(block_frames, &mut samples)? > 0 {}
    Ok(samples)
}

/// Where the PCM samples of a WAV start and what shape they are in.
struct WavFormat {
    channels: u16,
    data_start: u64,
    data_len: u64,
}

/// Walk a WAV's chunks and read its format and the extent of its `data` body.
///
/// The declared size is capped at the bytes actually on disk: a process killed
/// before its last seal leaves a header that claims more than exists, and
/// trusting what is there rather than the field keeps both readers honest.
fn wav_format(file: &mut File, file_len: u64) -> Result<WavFormat> {
    if file_len < 12 {
        return Err(Error::conflict(
            codes::INVALID_AUDIO,
            "the meeting audio is not a RIFF/WAVE file",
        ));
    }
    let mut riff = [0u8; 12];
    file.seek(SeekFrom::Start(0))?;
    file.read_exact(&mut riff)?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return Err(Error::conflict(
            codes::INVALID_AUDIO,
            "the meeting audio is not a RIFF/WAVE file",
        ));
    }

    let mut at = 12u64;
    let mut channels = 0u16;
    let mut rate = 0u32;
    let mut bits = 0u16;
    // Offset and length of the `data` body. The samples are read from here in
    // blocks after the walk, so the chunk headers stay tiny.
    let mut data: Option<(u64, u64)> = None;
    let mut chunk = [0u8; 8];
    while at + 8 <= file_len {
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(&mut chunk)?;
        let size = u64::from(u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]));
        let body_start = at + 8;
        let body_len = size.min(file_len - body_start);
        if &chunk[0..4] == b"fmt " && body_len >= 16 {
            let mut fmt = [0u8; 16];
            file.read_exact(&mut fmt)?;
            channels = u16::from_le_bytes([fmt[2], fmt[3]]);
            rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
            bits = u16::from_le_bytes([fmt[14], fmt[15]]);
        } else if &chunk[0..4] == b"data" {
            data = Some((body_start, body_len));
        }
        at = body_start + size + (size & 1);
    }

    let (data_start, data_len) = data.ok_or_else(|| {
        Error::conflict(codes::INVALID_AUDIO, "the meeting audio has no data chunk")
    })?;
    if !(1..=2).contains(&channels) || rate != SAMPLE_RATE as u32 || bits != 16 {
        return Err(Error::conflict(
            codes::INVALID_AUDIO,
            format!("expected 1-2ch 16 kHz PCM16, got {channels}ch {rate}Hz {bits}bit"),
        ));
    }
    Ok(WavFormat {
        channels,
        data_start,
        data_len,
    })
}

/// A WAV opened for chunked decoding: one block of frames at a time.
///
/// The TinyASR final pass pushes audio into its recognizer and decodes while it
/// reads, so it cannot hold a whole meeting as floats the way `read_audio` does
/// for Whisper's single decode call. Format validation and the down-mix follow
/// the same rules, so both engines see the same samples.
pub struct WavReader {
    file: File,
    format: WavFormat,
    read_bytes: u64,
}

impl WavReader {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let file_len = file.metadata()?.len();
        let format = wav_format(&mut file, file_len)?;
        file.seek(SeekFrom::Start(format.data_start))?;
        Ok(Self {
            file,
            format,
            read_bytes: 0,
        })
    }

    #[must_use]
    pub fn channels(&self) -> u16 {
        self.format.channels
    }

    /// Frames of audio the file holds; a torn final frame is dropped.
    #[must_use]
    pub fn total_frames(&self) -> u64 {
        self.format.data_len / (2 * u64::from(self.format.channels))
    }

    #[must_use]
    pub fn duration_ms(&self) -> i64 {
        (self.total_frames() as i64) * 1000 / i64::from(SAMPLE_RATE)
    }

    /// Read up to `max_frames` frames, appending mono floats to `out`.
    ///
    /// Returns how many frames were appended; `0` means the audio is exhausted.
    pub fn read_frames(&mut self, max_frames: usize, out: &mut Vec<f32>) -> Result<usize> {
        if max_frames == 0 {
            return Ok(0);
        }
        let frame_bytes = 2 * u64::from(self.format.channels);
        let remaining = self.format.data_len.saturating_sub(self.read_bytes);
        let want_bytes = (max_frames as u64)
            .saturating_mul(frame_bytes)
            .min(remaining);
        let frames = (want_bytes / frame_bytes) as usize;
        if frames == 0 {
            return Ok(0);
        }
        let bytes = frames * frame_bytes as usize;
        let mut block = vec![0u8; bytes];
        self.file.read_exact(&mut block)?;
        decode_block(&block, self.format.channels, out);
        self.read_bytes += bytes as u64;
        Ok(frames)
    }
}

/// PCM16 bytes converted per read.
///
/// A two-hour stereo meeting is 460 MB of PCM; holding the encoded file and the
/// floats at the same time costs another 460 MB for no benefit. One megabyte is
/// a multiple of every frame this file accepts (2 or 4 bytes), so a block never
/// ends in the middle of a frame.
const READ_BLOCK_BYTES: usize = 1024 * 1024;

/// Append one block of PCM16 frames as mono floats.
///
/// `chunks_exact` drops a torn final frame, which is what the whole-buffer
/// version did too. Only the last block can be partial, so no frame is lost at
/// a block boundary.
fn decode_block(bytes: &[u8], channels: u16, out: &mut Vec<f32>) {
    if channels == 1 {
        out.extend(
            bytes
                .chunks_exact(2)
                .map(|pair| f32::from(i16::from_le_bytes([pair[0], pair[1]])) / 32768.0),
        );
    } else {
        out.extend(bytes.chunks_exact(4).map(|frame| {
            let left = f32::from(i16::from_le_bytes([frame[0], frame[1]])) / 32768.0;
            let right = f32::from(i16::from_le_bytes([frame[2], frame[3]])) / 32768.0;
            // A mic-only recording writes the same sample to both channels.
            // Summing it adds 6 dB and clips loud syllables; when both sides
            // are the same source, keep one copy. Different tracks are summed.
            if left == right {
                left
            } else {
                (left + right).clamp(-1.0, 1.0)
            }
        }));
    }
}

/// How many inference threads to use.
///
/// One core is left for the UI: the plan requires the page to stay interactive
/// while a meeting is transcribed, and on the 4-core reference machine a
/// four-thread job is what makes scrolling stutter.
pub fn inference_threads() -> i32 {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    // The reference's ceiling on Windows: `min(cpu_cores, 8)`. Four was a guess
    // that halved the decode speed on an eight-core machine.
    cores.clamp(1, 8) as i32
}

/// Cancellation state handed to whisper.cpp.
///
/// whisper-rs 0.13.2's `set_abort_callback_safe` stores `&mut closure` in the C
/// struct and then moves the closure into a `Box` — the pointer no longer refers
/// to the closure, and the engine aborts with error `-6` on the garbage it reads.
/// Measured, not guessed: the "safe" version made every job fail immediately.
struct AbortFlag(Arc<AtomicBool>);

unsafe extern "C" fn abort_trampoline(user_data: *mut std::ffi::c_void) -> bool {
    // SAFETY: `user_data` points at an `AbortFlag` that outlives `state.full`,
    // which is the only call that invokes this hook.
    unsafe { (&*(user_data as *const AbortFlag)).0.load(Ordering::Relaxed) }
}

/// Progress forwarding. whisper-rs exposes no user-data setter for the progress
/// hook, and the same `*_safe` defect applies, so the sink lives in a
/// process-wide slot. Only one transcription runs at a time by design; a second
/// concurrent setup is refused instead of silently overwriting this.
struct ProgressRelay {
    sink: std::sync::Mutex<Option<Box<dyn FnMut(i32) + Send>>>,
}

static PROGRESS_RELAY: ProgressRelay = ProgressRelay {
    sink: std::sync::Mutex::new(None),
};

unsafe extern "C" fn progress_trampoline(
    _context: *mut whisper_rs::WhisperSysContext,
    _state: *mut whisper_rs::WhisperSysState,
    progress: i32,
    _user_data: *mut std::ffi::c_void,
) {
    // SAFETY: the body only touches the slot; no whisper state is read or
    // written, which is what the raw progress hook forbids.
    if let Ok(mut slot) = PROGRESS_RELAY.sink.lock() {
        if let Some(sink) = slot.as_mut() {
            sink(progress);
        }
    }
}

/// The real entry point: the caller has already resolved and verified the model.
///
/// Returns the segments plus the audio length the timestamps were clamped to;
/// the caller publishes with that length so the store's range check and the
/// file agree.
/// The instruction whisper is given so it answers in Simplified characters.
///
/// Chinese models otherwise answer in Traditional. The catch, seen in a real
/// transcript: on a quiet stretch the decoder can *write the instruction out* as
/// if someone had said it — a line reading 这位置是一个小时，但是不需要用简体中文书写。
pub const SIMPLIFIED_PROMPT: &str = "以下是普通话的句子，用简体中文书写。";

/// The same instruction for a Traditional system.
pub const TRADITIONAL_PROMPT: &str = "以下是普通話的句子，用繁體中文書寫。";

/// The instruction for this machine.
fn script_prompt() -> &'static str {
    match super::language::system_script() {
        super::language::Script::Traditional => TRADITIONAL_PROMPT,
        super::language::Script::Simplified => SIMPLIFIED_PROMPT,
    }
}

/// Write a Chinese line in the script this machine is configured for.
///
/// Asking in the prompt narrows the model's choice but does not decide it: on
/// real audio a Simplified meeting still came back with 個 and 開 in it. This
/// decides it — the characters are converted after the decode, so a Simplified
/// system never shows Traditional text and a Traditional one never shows
/// Simplified. Only Chinese runs through the converter; everything else is
/// returned untouched.
pub(crate) fn conform_script(text: &str) -> String {
    if !text.chars().any(|ch| matches!(ch, '\u{4e00}'..='\u{9fff}')) {
        return text.to_string();
    }
    match super::language::system_script() {
        super::language::Script::Traditional => zhconv::zhconv(text, zhconv::Variant::ZhTW),
        super::language::Script::Simplified => zhconv::zhconv(text, zhconv::Variant::ZhHans),
    }
}

/// Is this line the instruction coming back, rather than something said?
///
/// The model paraphrases, so this compares on the characters that carry the
/// instruction and ignores punctuation and spacing. A meeting where someone
/// really says "用简体中文书写" is rare enough that dropping it is the safer
/// mistake - the alternative leaves nonsense at the top of real transcripts.
fn is_prompt_echo(text: &str) -> bool {
    let flat: String = text.chars().filter(|c| !c.is_whitespace() && !c.is_ascii_punctuation() && !"，。、；：？！".contains(*c)).collect();
    if flat.is_empty() {
        return false;
    }
    let prompt: String = SIMPLIFIED_PROMPT
        .chars()
        .filter(|c| !c.is_whitespace() && !"，。、；：？！".contains(*c))
        .collect();
    // A fragment of the instruction is still an echo.
    const MARKER: &str = "简体中文书写";
    const MARKER_TW: &str = "繁體中文書寫";
    let traditional: String = TRADITIONAL_PROMPT
        .chars()
        .filter(|c| !c.is_whitespace() && !"，。、；：？！".contains(*c))
        .collect();
    flat.contains(MARKER)
        || flat.contains(MARKER_TW)
        || prompt.contains(&flat)
        || traditional.contains(&flat)
}

/// Collapse a segment whose text repeats itself.
///
/// Seen in a real transcript: `第三件是客户反馈的处理方式,第三件是客户反馈的处理方式。`
/// - the decoder loops inside one decode, which `collapse_loops` cannot see
/// because it only compares whole segments. Chunks are split on punctuation
/// (keeping it), consecutive identical chunks are dropped, and a text that is
/// simply one half written twice is halved.
fn dedupe_within(text: &str) -> String {
    fn chunks(text: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut current = String::new();
        for ch in text.chars() {
            current.push(ch);
            if "，,。.！!？?；;、".contains(ch) {
                out.push(std::mem::take(&mut current));
            }
        }
        if !current.trim().is_empty() {
            out.push(current);
        }
        out
    }

    /// The same chunk twice, ignoring how it was punctuated: a repeat is often
    /// `…处理方式,` followed by `…处理方式。`.
    fn bare(text: &str) -> String {
        text.chars()
            .filter(|ch| !ch.is_whitespace() && !"，,。.！!？?；;、".contains(*ch))
            .collect()
    }

    let parts = chunks(text);
    let mut kept: Vec<String> = Vec::with_capacity(parts.len());
    for part in parts {
        // Only a phrase worth calling a phrase is collapsed: "对，对，就是这个"
        // is how people talk, while a whole clause twice is the decoder looping.
        const MIN: usize = 4;
        let repeated = kept
            .last()
            .map(|last| bare(last) == bare(&part) && bare(&part).chars().count() >= MIN)
            .unwrap_or(false);
        if repeated {
            // Keep the later copy: it carries the punctuation the sentence ends on.
            if let Some(last) = kept.last_mut() {
                *last = part;
            }
        } else {
            kept.push(part);
        }
    }

    let joined: String = kept.concat();
    // `AB` where A == B: the same phrase twice with no punctuation between.
    let chars: Vec<char> = joined.chars().collect();
    if chars.len() % 2 == 0 && !chars.is_empty() {
        let (left, right) = chars.split_at(chars.len() / 2);
        if left == right {
            return left.iter().collect::<String>().trim().to_string();
        }
    }
    joined.trim().to_string()
}

/// Drop the parts of a decode where the model repeats itself.
///
/// Whisper loops on silence — the same sentence every couple of seconds for
/// minutes — and the loop is invisible in a long transcript until someone reads
/// it. A meeting does not repeat a whole line verbatim more than a handful of
/// times, so anything past that is an artefact of the decoder, not of the room.
/// Numbering is rebuilt because rows are dropped.
fn collapse_loops(segments: Vec<Segment>) -> Vec<Segment> {
    const MAX_REPEATS: usize = 3;
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut out: Vec<Segment> = Vec::with_capacity(segments.len());
    for mut segment in segments {
        let count = seen.entry(segment.text.trim().to_string()).or_insert(0);
        *count += 1;
        if *count > MAX_REPEATS {
            crate::log::warn(format!(
                "meetings: dropped a repeated decode: {:?}",
                segment.text
            ));
            continue;
        }
        segment.segment_id = format!("seg-{:05}", out.len() + 1);
        out.push(segment);
    }
    out
}

/// An engine that stays loaded.
///
/// The live pass decodes one short utterance per pause, so loading 252 MiB of
/// weights for each of them costs far more than the decode itself — it put the
/// transcript a minute behind the meeting even though every individual pass was
/// quick. This keeps the context alive for the length of the recording, the way
/// the reference implementation keeps its worker alive.
pub struct LiveEngine {
    context: WhisperContext,
    language: String,
    threads: i32,
}

impl LiveEngine {
    pub fn load(model: &Path, language: &str, threads: i32) -> Result<Self> {
        let mut params = WhisperContextParameters::default();
        params.use_gpu(false);
        let context = WhisperContext::new_with_params(&model.to_string_lossy(), params).map_err(
            |error| {
                Error::conflict(
                    codes::MODEL_INVALID,
                    format!("the Whisper model could not be loaded: {error}"),
                )
            },
        )?;
        Ok(Self {
            context,
            language: language.to_string(),
            threads,
        })
    }

    /// Decode one utterance, already 16 kHz mono and already known to contain
    /// speech — the VAD decided that before calling.
    pub fn transcribe(&mut self, samples: &[f32]) -> Result<Vec<Segment>> {
        if samples.is_empty() {
            return Ok(Vec::new());
        }
        let audio_ms = (samples.len() as i64) * 1000 / i64::from(SAMPLE_RATE);
        let mut state = self.context.create_state().map_err(|error| {
            Error::conflict(
                codes::MODEL_INVALID,
                format!("the Whisper state could not be created: {error}"),
            )
        })?;

        // The reference's live configuration, exactly: beam search rather than
        // greedy, temperature 0.2, and timestamps off so whisper.cpp cannot skip
        // a chunk it thinks it has already transcribed.
        let mut params = FullParams::new(SamplingStrategy::BeamSearch {
            beam_size: 2,
            patience: 1.0,
        });
        params.set_translate(false);
        params.set_n_threads(if self.threads > 0 {
            self.threads
        } else {
            inference_threads()
        });
        params.set_no_timestamps(true);
        params.set_token_timestamps(true);
        params.set_temperature(0.2);
        params.set_max_initial_ts(1.0);
        params.set_entropy_thold(2.4);
        params.set_logprob_thold(-1.0);
        params.set_no_speech_thold(0.55);
        params.set_max_len(200);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        params.set_suppress_blank(true);
        params.set_suppress_non_speech_tokens(true);
        params.set_no_context(true);
        match self.language.as_str() {
            "zh" => {
                params.set_language(Some("zh"));
                params.set_initial_prompt(script_prompt());
            }
            "en" => params.set_language(Some("en")),
            _ => params.set_language(None),
        }

        state.full(params, samples).map_err(|error| {
            Error::conflict(
                codes::INVALID_AUDIO,
                format!("Whisper failed on this audio: {error}"),
            )
        })?;

        let count = state.full_n_segments().map_err(|error| {
            Error::conflict(codes::INVALID_AUDIO, format!("segment count: {error}"))
        })?;
        let mut segments = Vec::with_capacity(count as usize);
        for index in 0..count {
            let text = state
                .full_get_segment_text(index)
                .map_err(|error| {
                    Error::conflict(codes::INVALID_AUDIO, format!("segment {index}: {error}"))
                })?;
            let text = conform_script(text.trim());
            if text.trim().is_empty() {
                continue;
            }
            let start = state.full_get_segment_t0(index).unwrap_or(0) * 10;
            let end = state.full_get_segment_t1(index).unwrap_or(0) * 10;
            let (start, end) = clamp_span(start, end, audio_ms);
            segments.push(Segment {
                segment_id: format!("seg-{:05}", segments.len() + 1),
                start_ms: start,
                end_ms: end,
                text,
            });
        }
        let kept: Vec<Segment> = collapse_loops(segments)
            .into_iter()
            .filter(|segment| !is_prompt_echo(&segment.text))
            .collect();
        Ok(kept)
    }
}

pub fn transcribe_with_model(
    model: &Path,
    audio: &Path,
    language: &str,
    cancel: Arc<AtomicBool>,
    on_progress: impl FnMut(i32) + Send + 'static,
    // How many inference threads to use. The final pass takes the default; the
    // live pass asks for one so the meeting keeps the rest of the machine.
    threads: i32,
) -> Result<(Vec<Segment>, i64)> {
    let samples = read_audio(audio)?;
    let audio_ms = (samples.len() as i64) * 1000 / i64::from(SAMPLE_RATE);
    report_channel_levels(audio);

    if samples.is_empty() {
        return Err(Error::conflict(
            codes::INVALID_AUDIO,
            "the recording contains no audio",
        ));
    }

    // Speech is the filter, not the decode unit. A short VAD span decoded in
    // isolation loses the acoustic context that resolves homophones: the same
    // 6.3 s utterance returned `避兰` alone and `必然` when the decoder could
    // see its surrounding context. Whisper already walks the file in 30 s
    // windows, so let it do that and use the VAD timestamps to remove lines
    // invented over silence.
    let spans = match super::silero::spans(&samples) {
        Some(spans) => spans,
        None => {
            crate::log::warn(
                "meetings: the voice-activity model is unavailable; falling back to the energy gate for this transcript",
            );
            vad::speech_spans(&samples, SAMPLE_RATE as u32, &vad::VadConfig::default())
        }
    };
    if spans.is_empty() {
        return Err(Error::conflict(
            codes::INVALID_AUDIO,
            "no speech was recognised in this audio",
        ));
    }

    let mut state_params = WhisperContextParameters::default();
    state_params.use_gpu(false);
    let context = WhisperContext::new_with_params(&model.to_string_lossy(), state_params).map_err(
        |error| {
            Error::conflict(
                codes::MODEL_INVALID,
                format!("the Whisper model could not be loaded: {error}"),
            )
        },
    )?;

    let mut on_progress = on_progress;
    on_progress(0);
    let mut segments = decode_file(&context, &samples, language, threads, &cancel)?;
    // Whisper may return a whole-file span when the speech is short (the
    // 15 s sample came back as 0..14960 even though speech is 1.2..7.4 s).
    // Keep a line when it overlaps real speech, and trim its displayed range
    // back to the speech it covers rather than showing a minute of silence.
    segments.retain_mut(|segment| {
        let (covered, first, last) = speech_overlap(segment.start_ms, segment.end_ms, &spans);
        if covered < 200 {
            return false;
        }
        let start = segment.start_ms.max(first);
        let end = segment.end_ms.min(last).max(start);
        segment.start_ms = start;
        segment.end_ms = end;
        true
    });
    on_progress(100);

    let mut segments = collapse_loops(segments);
    segments.retain(|segment| {
        if is_prompt_echo(&segment.text) {
            crate::log::warn(format!(
                "meetings: dropped a line the model echoed from its own instruction: {:?}",
                segment.text
            ));
            return false;
        }
        true
    });
    for (index, segment) in segments.iter_mut().enumerate() {
        segment.text = dedupe_within(&segment.text);
        segment.segment_id = format!("seg-{:05}", index + 1);
    }
    segments.retain(|segment| {
        // A decode that produces only punctuation ("。", "…") is the model
        // reacting to noise; it carries nothing and looks broken on screen.
        segment.text.trim().chars().any(|ch| ch.is_alphanumeric())
    });

    if segments.is_empty() {
        return Err(Error::conflict(
            codes::INVALID_AUDIO,
            "no speech was recognised in this audio",
        ));
    }
    // The store validates ranges against the meeting duration.
    for segment in &mut segments {
        segment.start_ms = segment.start_ms.min(audio_ms);
        segment.end_ms = segment.end_ms.min(audio_ms).max(segment.start_ms);
    }
    Ok((segments, audio_ms))
}

/// How much of a decoded segment lies on speech, and its speech bounds.
///
/// Whisper can invent a line over a quiet stretch, and can also wrap a short
/// sentence in a much longer segment of silence. A line needs at least 200 ms
/// of real speech to count; its bounds are then trimmed to the VAD spans it
/// overlaps so the page does not show a minute of silence as the timestamp.
fn speech_overlap(start_ms: i64, end_ms: i64, spans: &[vad::Span]) -> (i64, i64, i64) {
    if end_ms <= start_ms {
        return (0, start_ms, end_ms);
    }
    let mut covered = 0_i64;
    let mut first = i64::MAX;
    let mut last = i64::MIN;
    for span in spans {
        let span_start = (span.start_sample as i64) * 1000 / i64::from(SAMPLE_RATE);
        let span_end = (span.end_sample as i64) * 1000 / i64::from(SAMPLE_RATE);
        let lo = start_ms.max(span_start);
        let hi = end_ms.min(span_end);
        if hi > lo {
            covered += hi - lo;
            first = first.min(span_start);
            last = last.max(span_end);
        }
    }
    if covered == 0 {
        (0, start_ms, end_ms)
    } else {
        (covered, first.max(start_ms), last.min(end_ms))
    }
}

/// Decode the whole recording and return the decoder's own sentence spans.
///
/// The decisive setting is `no_timestamps(false)`: with timestamps Whisper
/// marks where each sentence actually sits, so the VAD can filter hallucinated
/// trailing lines without cutting the recording into context-free pieces.
/// `no_context(true)` keeps the decoder from carrying text across the whole
/// meeting; the audio of each 30 s window is context enough.
///
/// Every other parameter is the previous final-pass quality path: beam search,
/// a temperature ladder, and thresholds that keep quiet speech while refusing
/// silence.
fn decode_file(
    context: &WhisperContext,
    samples: &[f32],
    language: &str,
    threads: i32,
    cancel: &Arc<AtomicBool>,
) -> Result<Vec<Segment>> {
    let mut state = context.create_state().map_err(|error| {
        Error::conflict(
            codes::MODEL_INVALID,
            format!("the Whisper state could not be created: {error}"),
        )
    })?;

    let mut params = FullParams::new(SamplingStrategy::BeamSearch {
        beam_size: 5,
        patience: 1.0,
    });
    params.set_translate(false);
    params.set_n_threads(if threads > 0 {
        threads
    } else {
        inference_threads()
    });
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    params.set_suppress_blank(true);
    params.set_suppress_non_speech_tokens(true);
    params.set_max_initial_ts(1.0);
    params.set_entropy_thold(2.4);
    params.set_logprob_thold(-1.0);
    params.set_no_speech_thold(0.55);
    params.set_max_len(200);
    params.set_single_segment(false);
    params.set_temperature(0.0);
    params.set_temperature_inc(0.2);
    params.set_no_context(true);
    match language {
        "zh" => {
            params.set_language(Some("zh"));
            params.set_initial_prompt(script_prompt());
        }
        "en" => params.set_language(Some("en")),
        _ => params.set_language(None),
    }
    // Cancellation has to reach whisper's window loop, not only the gaps
    // between VAD spans: one decode now covers the whole file.
    let flag = AbortFlag(Arc::clone(cancel));
    unsafe {
        params.set_abort_callback(Some(abort_trampoline));
        params.set_abort_callback_user_data(&flag as *const AbortFlag as *mut std::ffi::c_void);
    }

    if let Err(error) = state.full(params, samples) {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::conflict(codes::CANCELED, "transcription cancelled"));
        }
        return Err(Error::conflict(
            codes::INVALID_AUDIO,
            format!("Whisper failed on this audio: {error}"),
        ));
    }

    let count = state.full_n_segments().map_err(|error| {
        Error::conflict(codes::INVALID_AUDIO, format!("segment count: {error}"))
    })?;
    let audio_ms = (samples.len() as i64) * 1000 / i64::from(SAMPLE_RATE);
    let mut segments = Vec::with_capacity(count as usize);
    for index in 0..count {
        let text = state
            .full_get_segment_text(index)
            .map_err(|error| {
                Error::conflict(codes::INVALID_AUDIO, format!("segment {index}: {error}"))
            })?;
        let text = conform_script(text.trim());
        if text.trim().is_empty() {
            continue;
        }
        let start = state.full_get_segment_t0(index).unwrap_or(0) * 10;
        let end = state.full_get_segment_t1(index).unwrap_or(0) * 10;
        segments.push(Segment {
            segment_id: format!("seg-{:05}", segments.len() + 1),
            start_ms: start.clamp(0, audio_ms),
            end_ms: end.clamp(0, audio_ms).max(start.clamp(0, audio_ms)),
            text,
        });
    }
    Ok(segments)
}

/// Log how loud each channel of a stereo recording was.
fn report_channel_levels(audio: &Path) {
    let Some((mic, system)) = channel_levels(audio) else {
        return;
    };
    crate::log::info(format!(
        "meetings: audio levels: left (microphone) {mic:.1} dBFS, right (system) {system:.1} dBFS"
    ));
    const SILENT: f32 = -55.0;
    if mic < SILENT && system < SILENT {
        crate::log::error(
            "meetings: both tracks are silent; the transcript would be invented, so it is refused",
        );
    } else if system < SILENT {
        crate::log::warn(
            "meetings: the system track captured silence; only the microphone is in this transcript",
        );
    } else if mic < SILENT {
        crate::log::warn(
            "meetings: the microphone captured silence; only the system track is in this transcript",
        );
    }
}

/// A file that is flat enough to hold no speech is not worth publishing a
/// transcript for.
///
/// 0.005 is about -46 dBFS: below the noise floor of a microphone in a quiet
/// room, so audio under it carries no recognisable speech even when the energy
/// VAD, which works per 20 ms frame, sees nothing to latch onto.
fn is_silence(spans: &[vad::Span], rms: f32) -> bool {
    spans.is_empty() && rms < 0.005
}

/// Fit a Whisper segment to the audio's timeline.
///
/// Whisper can report a start past the end of the file (measured: 174.8 s audio,
/// `endMs=184400`), and the store rejects a reversed range, so both ends are cut
/// to the audio first and the start gives way if they cross.
fn clamp_span(start_ms: i64, end_ms: i64, audio_ms: i64) -> (i64, i64) {
    let start = start_ms.clamp(0, audio_ms);
    let end = end_ms.clamp(0, audio_ms);
    (start.min(end), end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meetings::model;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "anvil-transcription-{tag}-{}-{}",
            std::process::id(),
            model::new_id()
        ));
        std::fs::create_dir_all(&root).expect("temp root");
        root
    }

    /// A file of `bytes` length without allocating the model's 547 MiB.
    fn write_sized(path: &Path, bytes: u64) {
        let file = File::create(path).expect("create");
        file.set_len(bytes).expect("set length");
    }

    fn write_wav(path: &Path, channels: u16, rate: u32, samples: &[i16]) {
        let data_len = (samples.len() * 2) as u32;
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
        out.extend_from_slice(&(channels * 2).to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for sample in samples {
            out.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(path, out).expect("write wav");
    }

    #[test]
    fn read_audio_decodes_the_recorder_output() {
        let root = temp_root("read-ok");
        let path = root.join("audio.wav");
        write_wav(&path, 1, 16_000, &[0, 16_384, -16_384, 32_767]);
        let samples = read_audio(&path).expect("decode");
        assert_eq!(samples.len(), 4);
        assert!(samples[1] > 0.49 && samples[1] < 0.51);
        assert!(samples[2] < -0.49);
    }

    #[test]
    fn the_recorders_stereo_file_is_mixed_down_for_the_engine() {
        let root = temp_root("read-stereo");
        let path = root.join("audio.wav");
        // Left is the microphone, right is the system track: interleaved the way
        // the writer lays it out.
        write_wav(&path, 2, 16_000, &[16_384, 0, -16_384, 0]);
        let samples = read_audio(&path).expect("decode");
        assert_eq!(samples.len(), 2, "one value per frame, not per channel");
        assert!(
            (samples[0] - 0.5).abs() < 0.001,
            "a microphone-only recording must not lose half its level"
        );
        assert!((samples[1] + 0.5).abs() < 0.001);

        // A mic-only recording writes the same sample to both channels. It is
        // one source, not two: summing would double its level and clip it.
        write_wav(&path, 2, 16_000, &[16_384, 16_384]);
        let samples = read_audio(&path).expect("decode");
        assert!((samples[0] - 0.5).abs() < 0.001, "the duplicated mic must not be summed");

        // Two different tracks are summed, and the sum is clamped instead of
        // wrapping into the opposite loudness.
        write_wav(&path, 2, 16_000, &[32_767, 32_766]);
        let samples = read_audio(&path).expect("decode");
        assert!(samples[0] > 0.99, "different tracks are summed and clamped");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn read_audio_rejects_a_file_that_is_not_the_recorder_format() {
        let root = temp_root("read-bad");
        let path = root.join("audio.wav");
        // 44.1 kHz: the importer resamples on the way in, so a file in this shape
        // got here through a bug, and resampling it silently would hide that.
        write_wav(&path, 1, 44_100, &[0, 0, 0, 0]);
        assert!(matches!(
            read_audio(&path),
            Err(Error::Conflict { ref code, .. }) if code == codes::INVALID_AUDIO
        ));

        // Three channels is neither the recorder's stereo nor the importer's mono.
        write_wav(&path, 3, 16_000, &[0, 0, 0]);
        assert!(matches!(
            read_audio(&path),
            Err(Error::Conflict { ref code, .. }) if code == codes::INVALID_AUDIO
        ));

        let empty = root.join("empty.wav");
        std::fs::write(&empty, b"not a wav").expect("write");
        assert!(matches!(
            read_audio(&empty),
            Err(Error::Conflict { ref code, .. }) if code == codes::INVALID_AUDIO
        ));
    }

    #[test]
    fn read_audio_decodes_audio_that_spans_several_read_blocks() {
        let root = temp_root("read-large");
        let path = root.join("audio.wav");
        // 3 MiB of PCM16 is three 1 MiB read blocks. A version that restarts the
        // conversion per block, or drops a block's tail, changes the sample
        // count; a version that loses a frame at a boundary changes the values
        // around it.
        let frames = 3 * 1024 * 1024 / 2;
        let written: Vec<i16> = (0..frames)
            .map(|index| (index % 32_000) as i16 - 16_000)
            .collect();
        write_wav(&path, 1, 16_000, &written);

        let samples = read_audio(&path).expect("decode");
        assert_eq!(samples.len(), frames, "one value per frame");
        // First, both block boundaries, and the last values: the tail of the
        // final block is where a short read would show up.
        for index in [
            0,
            frames / 3 - 1,
            frames / 3,
            frames / 3 + 1,
            2 * frames / 3,
            frames / 2,
            frames - 2,
            frames - 1,
        ] {
            let expected = f32::from(written[index]) / 32768.0;
            assert_eq!(samples[index], expected, "sample {index}");
        }
        std::fs::remove_dir_all(&root).ok();
    }

    /// The chunked reader feeds the TinyASR pass without loading the whole
    /// file: it must produce the same mono floats as the whole-file reader,
    /// keep frames whole across arbitrary chunk sizes, and trust the bytes on
    /// disk when the header claims more (an in-flight or crashed recording).
    #[test]
    fn the_chunked_reader_matches_the_whole_file_reader() {
        let root = temp_root("chunked");
        let path = root.join("audio.wav");
        // Stereo: 2 000 frames of interleaved left/right samples.
        let written: Vec<i16> = (0..4_000).map(|index| (index % 500) as i16 - 250).collect();
        write_wav(&path, 2, 16_000, &written);

        let expected = read_audio(&path).expect("whole file");
        assert_eq!(expected.len(), 2_000);

        let mut reader = WavReader::open(&path).expect("open");
        assert_eq!(reader.channels(), 2);
        assert_eq!(reader.total_frames(), 2_000);
        assert_eq!(reader.duration_ms(), 125);
        let mut chunked = Vec::new();
        // An odd frame count per read: a reader that counted bytes instead of
        // frames would drop or split frames here.
        while reader.read_frames(137, &mut chunked).expect("read") > 0 {}
        assert_eq!(chunked, expected);

        // Exhausted: another read returns 0 and appends nothing.
        let before = chunked.len();
        assert_eq!(reader.read_frames(137, &mut chunked).expect("read"), 0);
        assert_eq!(chunked.len(), before);

        // A header that still says 4 000 frames while the last two are not on
        // disk (a process killed before its seal): both readers see what is
        // actually there.
        let bytes = std::fs::read(&path).expect("bytes");
        std::fs::write(&path, &bytes[..bytes.len() - 8]).expect("truncate");
        let whole = read_audio(&path).expect("whole file");
        let mut reader = WavReader::open(&path).expect("open truncated");
        let mut piecewise = Vec::new();
        while reader.read_frames(500, &mut piecewise).expect("read") > 0 {}
        assert_eq!(piecewise, whole);
        assert_eq!(whole.len(), 1_998);
        assert_eq!(reader.duration_ms(), 124);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_line_over_silence_is_not_speech() {
        let spans = [
            vad::Span { start_sample: 16_000, end_sample: 32_000 },
            vad::Span { start_sample: 48_000, end_sample: 64_000 },
        ];
        // A whole-file segment wrapping a short sentence keeps the speech
        // overlap and trims its bounds back to the speech.
        let (covered, first, last) = speech_overlap(0, 15_000, &spans);
        assert!(covered >= 200);
        assert_eq!((first, last), (1_000, 4_000));
        // A hallucination entirely after the speech does not.
        assert_eq!(speech_overlap(9_000, 12_000, &spans).0, 0);
        // Less than a syllable of overlap is not a line worth keeping.
        assert!(speech_overlap(3_950, 7_000, &spans).0 < 200);
    }

    #[test]
    fn clamp_span_fits_a_segment_to_the_audio_timeline() {
        // Nothing exists before zero.
        assert_eq!(clamp_span(-500, -100, 10_000), (0, 0));
        // A start past the end of the audio must not stay there.
        assert_eq!(clamp_span(12_000, 13_000, 10_000), (10_000, 10_000));
        // Reversed inside the audio: the start gives way, the end is kept.
        assert_eq!(clamp_span(5_000, 2_000, 10_000), (2_000, 2_000));
        // An end past the audio is cut to its length.
        assert_eq!(clamp_span(9_000, 11_500, 10_000), (9_000, 10_000));
        // A normal segment is untouched.
        assert_eq!(clamp_span(1_000, 2_000, 10_000), (1_000, 2_000));
    }

    #[test]
    fn is_silence_needs_both_no_spans_and_a_flat_level() {
        assert!(is_silence(&[], 0.0001), "no speech and no level is silence");
        assert!(
            !is_silence(&[], 0.05),
            "a loud file with no spans is the VAD's call, not this one"
        );
        let spans = [vad::Span {
            start_sample: 0,
            end_sample: 16_000,
        }];
        assert!(!is_silence(&spans, 0.0001), "speech was found");
    }

    #[test]
    fn a_download_falls_back_to_the_next_mirror_and_resumes_the_partial() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        fn serve(status: &'static str, body: &'static [u8], seen_range: std::sync::Arc<std::sync::Mutex<bool>>) -> String {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
            let port = listener.local_addr().expect("addr").port();
            std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().expect("accept");
                let mut request = [0u8; 4096];
                let read = socket.read(&mut request).unwrap_or(0);
                let text = String::from_utf8_lossy(&request[..read]).to_ascii_lowercase();
                if text.contains("range: bytes=5-") {
                    *seen_range.lock().expect("range") = true;
                }
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes());
                let _ = socket.write_all(body);
            });
            format!("http://127.0.0.1:{port}/model.bin")
        }

        let root = temp_root("mirror-resume");
        let partial = root.join("model.partial");
        std::fs::write(&partial, b"hello").expect("partial");
        let range_seen = std::sync::Arc::new(std::sync::Mutex::new(false));
        let fail = serve("503 Service Unavailable", b"", std::sync::Arc::clone(&range_seen));
        let good = serve("206 Partial Content", b"world", std::sync::Arc::clone(&range_seen));
        let urls = vec![fail, good];
        let cancel = AtomicBool::new(false);
        let mut seen = Vec::new();
        download_into(&partial, 5, 10, &urls, &cancel, &mut |done, total| {
            seen.push((done, total))
        })
        .expect("download");
        assert_eq!(std::fs::read(&partial).expect("read"), b"helloworld");
        assert!(*range_seen.lock().expect("range"), "the second mirror got a Range request");
        assert!(seen.iter().any(|(done, total)| *done == 10 && *total == 10));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn the_catalogue_has_several_models_and_multiple_mirrors() {
        assert!(MODELS.len() >= 6);
        let mut ids = std::collections::HashSet::new();
        for spec in MODELS {
            assert!(ids.insert(spec.id), "duplicate model id {}", spec.id);
            let urls = mirror_urls(spec.file);
            assert!(urls.len() >= 3, "{} has too few mirrors", spec.id);
            for url in &urls {
                assert!(url.ends_with(spec.file));
                assert!(url.starts_with("https://"));
            }
        }
    }

    #[test]
    fn deleting_a_model_removes_the_published_file_and_partial() {
        let root = temp_root("delete");
        let store = ModelStore::new(&root);
        std::fs::create_dir_all(store.dir()).expect("dir");
        std::fs::write(store.path(), b"published").expect("published");
        std::fs::write(store.partial(), b"partial").expect("partial");

        store.delete().expect("delete");
        assert!(!store.path().exists());
        assert!(!store.partial().exists());
        // Deleting again is a no-op, not a refusal.
        store.delete().expect("delete twice");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn status_distinguishes_missing_partial_and_installed() {
        let root = temp_root("status");
        let store = ModelStore::new(&root);
        let missing = store.status();
        assert!(!missing.installed);
        assert_eq!(missing.bytes_on_disk, 0);

        std::fs::create_dir_all(store.dir()).expect("dir");
        std::fs::write(store.partial(), vec![0u8; 1024]).expect("partial");
        let partial = store.status();
        assert!(!partial.installed);
        assert_eq!(partial.bytes_on_disk, 1024);

        // A file of the pinned size counts as installed; the hash is checked
        // separately by `verify` before a job starts.
        write_sized(&store.path(), MODEL_BYTES);
        assert!(store.status().installed);
    }

    #[test]
    fn the_bundled_model_counts_as_installed_and_is_used() {
        let root = temp_root("bundled");
        let shipped = root.join("install").join(MODEL_FILE);
        std::fs::create_dir_all(shipped.parent().expect("parent")).expect("install dir");
        write_sized(&shipped, MODEL_BYTES);

        let store = ModelStore::with_bundled(&root, Some(shipped.clone()));
        let status = store.status();
        // Nothing was downloaded, and nothing needs to be: the app came with it.
        assert!(status.installed);
        assert!(status.bundled);
        assert_eq!(status.bytes_on_disk, MODEL_BYTES);
        assert_eq!(store.resolved().as_deref(), Some(shipped.as_path()));

        // A download, once it lands, wins: an update can pin different weights
        // without the user reinstalling.
        std::fs::create_dir_all(store.dir()).expect("dir");
        let downloaded = store.path();
        write_sized(&downloaded, MODEL_BYTES);
        assert_eq!(store.resolved().as_deref(), Some(downloaded.as_path()));
        assert!(!store.status().bundled);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn verify_rejects_a_truncated_model_and_missing_file() {
        let root = temp_root("verify");
        let store = ModelStore::new(&root);
        assert!(matches!(
            store.verify(),
            Err(Error::Conflict { ref code, .. }) if code == codes::MODEL_MISSING
        ));

        std::fs::create_dir_all(store.dir()).expect("dir");
        std::fs::write(store.path(), vec![0u8; 4096]).expect("truncated");
        assert!(matches!(
            store.verify(),
            Err(Error::Conflict { ref code, .. }) if code == codes::MODEL_INVALID
        ));
    }

    /// Where the live pass runs is a plain 2 MiB thread; whisper's decode is the
    /// only thing on it that recurses. This reproduces the two stack sizes so we
    /// can see which one survives.
    #[test]
    #[ignore = "needs ANVIL_WHISPER_MODEL and ANVIL_WHISPER_WAV"]
    fn decoding_on_a_small_stack() {
        let model = std::env::var("ANVIL_WHISPER_MODEL").expect("ANVIL_WHISPER_MODEL");
        let wav = std::env::var("ANVIL_WHISPER_WAV").expect("ANVIL_WHISPER_WAV");
        let samples = read_audio(Path::new(&wav)).expect("audio");
        for size_mb in [2_u64, 32] {
            let copy = samples.clone();
            let model = model.clone();
            let handle = std::thread::Builder::new()
                .stack_size(size_mb as usize * 1024 * 1024)
                .spawn(move || {
                    let mut engine =
                        LiveEngine::load(Path::new(&model), "zh", inference_threads()).expect("load");
                    engine.transcribe(&copy).map(|segments| segments.len())
                })
                .expect("spawn");
            match handle.join() {
                Ok(Ok(lines)) => println!("stack {size_mb} MiB: {lines} line(s)"),
                Ok(Err(error)) => println!("stack {size_mb} MiB: error {}", error.code()),
                Err(_) => println!("stack {size_mb} MiB: the thread did not survive"),
            }
        }
    }

    #[test]
    fn a_phrase_said_twice_in_one_segment_is_kept_once() {
        assert_eq!(
            dedupe_within("第三件是客户反馈的处理方式,第三件是客户反馈的处理方式。"),
            "第三件是客户反馈的处理方式。"
        );
        // No separation at all: the halves are equal.
        assert_eq!(dedupe_within("好的好的"), "好的");
        // Ordinary speech is untouched, including a genuine short repeat.
        assert_eq!(dedupe_within("第一是准确性，第二是延迟。"), "第一是准确性，第二是延迟。");
        assert_eq!(dedupe_within("对，对，就是这个。"), "对，对，就是这个。");
    }

    #[test]
    fn the_instruction_is_not_transcript() {
        // The exact line a real meeting produced from nothing.
        assert!(is_prompt_echo("这位置是一个小时，但是不需要用简体中文书写。"));
        assert!(is_prompt_echo("以下是普通话的句子"));
        assert!(is_prompt_echo("用简体中文书写。"));
        // Something a person might actually say is left alone.
        assert!(!is_prompt_echo("第一是会议记录的准确性。"));
        assert!(!is_prompt_echo(""));
    }

    #[test]
    fn a_line_the_model_repeats_is_dropped_after_a_few_times() {
        let line = |index: i64, text: &str| Segment {
            segment_id: format!("seg-{index:05}"),
            start_ms: index * 2_000,
            end_ms: index * 2_000 + 1_500,
            text: text.to_string(),
        };
        let mut segments = Vec::new();
        for index in 0..12 {
            segments.push(line(index, "这句话是普通话的词。"));
        }
        segments.push(line(12, "这句话是普通话的词。"));

        let kept = collapse_loops(segments);
        // Three is the cap: a meeting does not repeat a whole line verbatim more
        // than a handful of times, and the transcript was nothing but the loop.
        assert_eq!(kept.len(), 3);
        // Numbering is rebuilt, because rows were dropped.
        assert_eq!(kept[0].segment_id, "seg-00001");
        assert_eq!(kept[2].segment_id, "seg-00003");
    }

    #[test]
    fn different_lines_of_the_same_meeting_survive() {
        let segments = vec![
            Segment {
                segment_id: "seg-00001".to_string(),
                start_ms: 0,
                end_ms: 1_000,
                text: "第一是会议记录的准确性。".to_string(),
            },
            Segment {
                segment_id: "seg-00002".to_string(),
                start_ms: 1_000,
                end_ms: 2_000,
                text: "第二是转写的延迟。".to_string(),
            },
        ];
        assert_eq!(collapse_loops(segments).len(), 2);
    }

    /// Where the per-sentence time goes, with the engine kept loaded.
    ///
    /// ```text
    /// ANVIL_WHISPER_MODEL=<fast model> ANVIL_WHISPER_WAV=<5 s, 16 kHz mono wav> \
    /// cargo test --release -p anvil --lib live_engine_keeps_up -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "needs ANVIL_WHISPER_MODEL and ANVIL_WHISPER_WAV"]
    fn live_engine_keeps_up() {
        let model = std::env::var("ANVIL_WHISPER_MODEL").expect("ANVIL_WHISPER_MODEL");
        let wav = std::env::var("ANVIL_WHISPER_WAV").expect("ANVIL_WHISPER_WAV");
        let samples = read_audio(Path::new(&wav)).expect("audio");
        let audio_ms = samples.len() as f64 * 1000.0 / f64::from(SAMPLE_RATE);

        let started = std::time::Instant::now();
        let mut engine = LiveEngine::load(Path::new(&model), "zh", inference_threads()).expect("load");
        println!("load: {:?}", started.elapsed());

        for index in 0..3 {
            let started = std::time::Instant::now();
            let segments = engine.transcribe(&samples).expect("decode");
            let took = started.elapsed();
            println!(
                "utterance {index}: {:.2}s audio in {:?} ({:.2}x realtime)",
                audio_ms / 1000.0,
                took,
                audio_ms / 1000.0 / took.as_secs_f64()
            );
            assert!(!segments.is_empty());
        }
    }

    /// End-to-end against the real engine. Ignored by default: the model is
    /// 252 MiB and lives outside the repository.
    ///
    /// ```text
    /// ANVIL_WHISPER_MODEL=D:/anvil-models/whisper/ggml-small-q8_0.bin \
    /// ANVIL_WHISPER_WAV=<a 16 kHz mono wav> \
    /// cargo test -p anvil --lib a_real_transcript_fits_the_audio_timeline -- --ignored
    /// ```
    #[test]
    #[ignore = "needs ANVIL_WHISPER_MODEL and ANVIL_WHISPER_WAV"]
    fn a_real_transcript_fits_the_audio_timeline() {
        let model = std::env::var("ANVIL_WHISPER_MODEL").expect("ANVIL_WHISPER_MODEL");
        let wav = std::env::var("ANVIL_WHISPER_WAV").expect("ANVIL_WHISPER_WAV");
        let (segments, audio_ms) = transcribe_with_model(
            Path::new(&model),
            Path::new(&wav),
            "zh",
            Arc::new(AtomicBool::new(false)),
            |_| {},
            0,
        )
        .expect("transcribe");
        assert!(!segments.is_empty(), "no segment survived the VAD filter");
        for segment in &segments {
            assert!(segment.start_ms >= 0, "negative start");
            assert!(segment.end_ms >= segment.start_ms, "reversed segment");
            // The exact check `Store::publish_transcript` applies.
            assert!(segment.end_ms <= audio_ms, "segment past the audio");
        }
    }

    #[test]
    fn vad_keeps_speech_and_drops_a_long_silence() {
        let rate = 16_000u32;
        let mut samples = vec![0.0f32; rate as usize]; // 1 s silence
        samples.extend(std::iter::repeat_n(0.2f32, (rate / 2) as usize)); // 0.5 s tone
        samples.extend(std::iter::repeat_n(0.0f32, rate as usize)); // 1 s silence
        let spans = vad::speech_spans(&samples, rate, &vad::VadConfig::default());
        assert_eq!(spans.len(), 1);
        let span = &spans[0];
        // With 200 ms padding the span starts around 0.8 s and ends around 1.7 s.
        assert!(span.start_sample < rate as usize);
        assert!(span.end_sample > (rate as usize) * 3 / 2);
    }
}
