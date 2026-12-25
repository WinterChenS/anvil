//! What a meeting is, as the host stores it and the page renders it.
//!
//! The vocabulary here is deliberately flat text rather than Rust enums on the
//! wire: a row written by a newer build must stay readable instead of failing to
//! deserialize and taking the whole list down. The host validates every value it
//! *writes*; reading accepts what the file has.

use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

/// Audio captured by Anvil itself.
pub const SOURCE_RECORDED: &str = "recorded";
/// Audio copied in from a file the user picked.
pub const SOURCE_IMPORTED: &str = "imported";

/// Capture is in flight. A row left in this state is what start-up recovery
/// looks for: the process died before it could finalize.
pub const AUDIO_RECORDING: &str = "recording";
/// The file is complete and playable. The only state that can be transcribed.
pub const AUDIO_READY: &str = "ready";
/// Capture stopped abnormally (device unplugged, sleep, crash) but the sealed
/// portion is playable. Same handling as `ready`, different message.
pub const AUDIO_INTERRUPTED: &str = "interrupted";
/// The file was published but failed verification; kept so the user can retry
/// or delete it deliberately.
pub const AUDIO_RECOVERABLE: &str = "recoverable";
/// The row exists but its file does not. Nothing can be played.
pub const AUDIO_MISSING: &str = "missing";
/// Import rejected the file, or the write failed outright.
pub const AUDIO_FAILED: &str = "failed";

/// Microphone plus system output.
pub const MODE_DUAL: &str = "dual";
/// Microphone only, the explicit fallback when system capture is unavailable.
pub const MODE_MIC: &str = "mic";

/// A transcription job waiting for its turn.
pub const JOB_QUEUED: &str = "queued";
/// A job the host is running right now.
pub const JOB_RUNNING: &str = "running";
/// A published transcript exists for this job.
pub const JOB_SUCCEEDED: &str = "succeeded";
/// The engine returned an error.
pub const JOB_FAILED: &str = "failed";
/// The user cancelled it.
pub const JOB_CANCELED: &str = "canceled";
/// The app exited while it ran; the user retries from the page.
pub const JOB_INTERRUPTED: &str = "interrupted";

/// Error codes the page maps to a sentence. Kept stable: they are part of the
/// IPC contract, unlike the human-readable message.
pub mod codes {
    pub const UNSUPPORTED_PLATFORM: &str = "unsupported_platform";
    pub const RECORDING_BUSY: &str = "recording_busy";
    pub const STALE_RECORDING: &str = "stale_recording";
    pub const PERMISSION_DENIED: &str = "permission_denied";
    /// The build could not reach the platform's permission gate at all.
    pub const PERMISSION_UNAVAILABLE: &str = "permission_unavailable";
    pub const DEVICE_UNAVAILABLE: &str = "device_unavailable";
    pub const STORAGE_UNAVAILABLE: &str = "storage_unavailable";
    pub const UNSUPPORTED_AUDIO: &str = "unsupported_audio";
    pub const INVALID_AUDIO: &str = "invalid_audio";
    pub const MODEL_MISSING: &str = "model_missing";
    /// The weights exist but do not match the pinned size or SHA-256.
    pub const MODEL_INVALID: &str = "model_invalid";
    /// The download could not be completed (network, range, disk).
    pub const MODEL_DOWNLOAD: &str = "model_download_failed";
    /// The user stopped a download or a transcription.
    pub const CANCELED: &str = "canceled";
    pub const JOB_BUSY: &str = "job_busy";
    pub const MEETING_NOT_FOUND: &str = "meeting_not_found";
    pub const INVALID_ID: &str = "invalid_id";
    pub const BUSY: &str = "meeting_busy";
    /// The work ran off the IPC runtime and the thread never came back.
    pub const INTERNAL: &str = "internal";
}

/// One meeting row.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Meeting {
    pub id: String,
    pub title: String,
    /// `recorded` | `imported`.
    pub source: String,
    pub created_at: String,
    pub updated_at: String,
    /// Sealed audio length. During capture this is the elapsed recording time.
    pub duration_ms: i64,
    /// One of the `AUDIO_*` values.
    pub audio_state: String,
    /// File name inside `items/<id>/`, never an absolute path. The playback
    /// command resolves it against the meeting root, so no IPC parameter can
    /// name a file anywhere else on disk.
    pub audio_rel_path: String,
    /// `0` when no transcript has ever been published.
    pub active_transcript_version: i64,
    pub last_error_code: String,
    /// `""` for imported audio, `dual` or `mic` for a recording.
    pub recording_mode: String,
    pub input_device: String,
    pub output_device: String,
}

impl Meeting {
    /// Whether the page may offer playback and transcription.
    #[must_use]
    pub fn is_playable(&self) -> bool {
        matches!(
            self.audio_state.as_str(),
            AUDIO_READY | AUDIO_INTERRUPTED | AUDIO_RECOVERABLE
        )
    }

    /// Whether the audio is still being written.
    #[must_use]
    pub fn is_capturing(&self) -> bool {
        self.audio_state == AUDIO_RECORDING
    }
}

/// Fields a new row is created with.
#[derive(Debug, Clone, Default)]
pub struct NewMeeting<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub source: &'a str,
    pub duration_ms: i64,
    pub audio_state: &'a str,
    pub recording_mode: &'a str,
    pub input_device: &'a str,
    pub output_device: &'a str,
    pub at: &'a str,
}

/// One timestamped line of a transcript.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    /// Stable within its transcript version; the page uses it as the row key and
    /// as the seek target.
    pub segment_id: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
}

/// Header of a published transcript, without its segments.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptHeader {
    pub meeting_id: String,
    pub version: i64,
    pub model: String,
    pub language: String,
    pub created_at: String,
}

/// A transcription job row.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptJob {
    pub job_id: String,
    pub meeting_id: String,
    pub model_id: String,
    pub model_revision: String,
    /// `auto` | `zh` | `en`.
    pub language: String,
    pub status: String,
    /// `0..=100`, or `-1` while the engine cannot say.
    pub progress: i64,
    pub error_code: String,
    /// Version this job is producing; `0` until it publishes.
    pub version: i64,
    pub created_at: String,
    pub updated_at: String,
}

impl TranscriptJob {
    #[must_use]
    pub fn is_active(&self) -> bool {
        matches!(self.status.as_str(), JOB_QUEUED | JOB_RUNNING)
    }
}

/// Bytes of a WAV header. Anything smaller cannot be a decodable file, which is
/// how a zero-byte leftover is told apart from a real (if short) recording.
pub const MIN_AUDIO_BYTES: u64 = 44;

/// Meeting ids are minted here, never taken from a title or a file name: the id
/// becomes a directory name, and a name the user controls must not decide a
/// path.
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Mint a meeting id: millisecond stamp plus a per-process counter, so two
/// meetings created in the same millisecond stay distinct.
#[must_use]
pub fn new_id() -> String {
    let millis = anvil_session::clock::unix_millis();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("mtg-{millis:013}-{n:04}")
}

/// Whether an id is one this host could have minted.
///
/// Checked before the id is used as a directory component: `../`, a drive
/// letter, a UNC path or a name with a separator all fail here, so a forged IPC
/// argument cannot reach outside `items/`.
#[must_use]
pub fn valid_id(id: &str) -> bool {
    if !(8..=64).contains(&id.len()) {
        return false;
    }
    id.starts_with("mtg-")
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Mint a job id with the same shape and the same guarantees.
#[must_use]
pub fn new_job_id() -> String {
    let millis = anvil_session::clock::unix_millis();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("job-{millis:013}-{n:04}")
}

/// Whether a job id is one this host could have minted.
#[must_use]
pub fn valid_job_id(id: &str) -> bool {
    if !(8..=64).contains(&id.len()) {
        return false;
    }
    id.starts_with("job-")
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Normalise a language tag to the three values the engine accepts.
///
/// Unknown input becomes `auto` rather than an error: a stale page or a typo
/// should not block a transcription the user already asked for.
#[must_use]
pub fn normalize_language(value: &str) -> &'static str {
    match value.trim().to_ascii_lowercase().as_str() {
        "zh" | "zh-cn" | "zh-hans" | "chinese" | "中文" => "zh",
        "en" | "en-us" | "english" | "英文" => "en",
        _ => "auto",
    }
}

/// A title the page can show without letting it decide a path.
///
/// Control characters are removed because the title is rendered in one line and
/// written into the Markdown snapshot handed to a chat.
#[must_use]
/// A title nobody chose, in any UI language this product has shipped.
#[must_use]
pub fn unnamed_title(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.is_empty()
        || matches!(
            trimmed,
            "未命名" | "未命名会议" | "Untitled" | "Untitled meeting"
        )
}

pub fn clean_title(value: &str, fallback: &str) -> String {
    let cleaned: String = value
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_string();
    if cleaned.is_empty() {
        fallback.to_string()
    } else {
        cleaned.chars().take(120).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minted_ids_pass_their_own_check() {
        let id = new_id();
        assert!(valid_id(&id), "{id}");
        assert!(valid_job_id(&new_job_id()));
    }

    #[test]
    fn forged_ids_are_refused() {
        for bad in [
            "",
            "mtg",
            "mtg-1",
            "../mtg-12345678",
            "mtg-../../etc",
            "MTG-1234567890",
            "mtg-12345678/..",
            r"mtg-C:\Windows",
            "mtg-1234 5678",
        ] {
            assert!(!valid_id(bad), "{bad} must be refused");
        }
    }

    #[test]
    fn languages_fall_back_to_auto() {
        assert_eq!(normalize_language(" ZH "), "zh");
        assert_eq!(normalize_language("en-US"), "en");
        assert_eq!(normalize_language("auto"), "auto");
        assert_eq!(normalize_language("klingon"), "auto");
    }

    #[test]
    fn titles_lose_control_characters_but_keep_a_fallback() {
        assert_eq!(clean_title("  周会\n纪要  ", "会议"), "周会纪要");
        assert_eq!(clean_title("\u{7}\u{1}", "会议"), "会议");
    }

    #[test]
    fn legacy_untitled_placeholders_count_as_unnamed() {
        for title in ["", "  ", "未命名", "未命名会议", "Untitled", "Untitled meeting"] {
            assert!(unnamed_title(title), "{title:?} should be unnamed");
        }
        for title in ["产品周会", "Untitled draft review", "未命名方案"] {
            assert!(!unnamed_title(title), "{title:?} is a real name");
        }
    }
}
