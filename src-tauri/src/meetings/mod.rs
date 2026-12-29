//! Meetings: capture, import, local transcription and playback.
//!
//! The host owns everything that outlives a page: the recorder, the files, the
//! queue and the player. The page only renders a snapshot and sends intents, so
//! leaving `/meetings` cannot stop a recording and reloading the webview cannot
//! lose one.
//!
//! Layout under the data root:
//!
//! ```text
//! meetings/
//!   meetings.sqlite3          one database, own schema version
//!   items/<meeting-id>/
//!     audio.wav               published audio (recording or imported)
//!     audio.wav.partial       in-flight write, never visible as a meeting
//!     transcripts/<n>.md      snapshot handed to a chat, one per version
//! ```

pub mod artifacts;
pub mod capture;
pub mod deletions;
pub mod commands;
pub mod devices;
pub mod handoff;
pub mod import;
pub mod jobs;
pub mod language;
pub mod layout;
pub mod live;
pub mod model;
pub mod notes;
pub mod mute;
pub mod overlay;
pub mod permission;
pub mod playback;
pub mod recording;
pub mod service;
pub mod store;
pub mod transcription;
pub mod silero;
pub mod tinyasr_engine;
pub mod tinyasr_model;
pub mod vad;
pub mod wav;

use std::fmt;

/// What went wrong, in the vocabulary the page understands.
#[derive(Debug)]
pub enum Error {
    /// The database refused a statement.
    Sql(rusqlite::Error),
    /// A file operation failed.
    Io(std::io::Error),
    /// No row with that id.
    NotFound(String),
    /// An id that this host could not have minted.
    InvalidId(String),
    /// A path outside the managed meeting root, or a directory that cannot be
    /// used for storage.
    Storage(String),
    /// The request conflicts with the current state (busy, stale id, ...).
    Conflict { code: String, message: String },
}

impl Error {
    /// The stable code the IPC layer reports.
    #[must_use]
    pub fn code(&self) -> &str {
        match self {
            Error::Sql(_) | Error::Io(_) => model::codes::STORAGE_UNAVAILABLE,
            Error::NotFound(_) => model::codes::MEETING_NOT_FOUND,
            Error::InvalidId(_) => model::codes::INVALID_ID,
            Error::Storage(_) => model::codes::STORAGE_UNAVAILABLE,
            Error::Conflict { code, .. } => code,
        }
    }

    /// Build a conflict with one of the stable codes.
    #[must_use]
    pub fn conflict(code: &str, message: impl Into<String>) -> Self {
        Error::Conflict {
            code: code.to_string(),
            message: message.into(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Sql(error) => write!(f, "{error}"),
            Error::Io(error) => write!(f, "{error}"),
            Error::NotFound(id) => write!(f, "no meeting {id}"),
            Error::InvalidId(id) => write!(f, "not a meeting id: {id}"),
            Error::Storage(message) => write!(f, "{message}"),
            Error::Conflict { message, .. } => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Error::Sql(error)
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Error::Io(error)
    }
}

impl From<anvil_paths::PathError> for Error {
    fn from(error: anvil_paths::PathError) -> Self {
        Error::Storage(error.to_string())
    }
}

/// Result alias for this module.
pub type Result<T> = std::result::Result<T, Error>;
