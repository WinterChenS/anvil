//! Error type shared by every module in this crate.
//!
//! `code()` is stable so the host and the UI can branch on the class of a
//! failure; messages never carry credential values or raw external payloads.

use std::fmt::{Display, Formatter};

use serde_json::Value;

/// Crate-wide result alias.
pub type Result<T> = std::result::Result<T, Error>;

/// Failure classes produced by `anvil-agent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Filesystem, lock or persistence failure.
    Io(String),
    /// A named workspace file, tool, task, approval or grant does not exist.
    NotFound(String),
    /// The input violates a structural contract (bad path, bad JSON shape,
    /// malformed identifier, non-object payload).
    Invalid(String),
    /// The caller asked for something the contract forbids (path traversal,
    /// symlink, self-approval, unsafe grant kind).
    Rejected(String),
    /// A configured hard bound was exceeded (file size, list size, payload
    /// size, queue depth).
    Bounded(String),
}

impl Error {
    /// Stable wire code.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Io(_) => "io",
            Self::NotFound(_) => "not_found",
            Self::Invalid(_) => "invalid",
            Self::Rejected(_) => "rejected",
            Self::Bounded(_) => "bounded",
        }
    }

    /// Human-readable detail. Callers keep this free of secrets before
    /// constructing an error.
    #[must_use]
    pub fn detail(&self) -> &str {
        match self {
            Self::Io(detail)
            | Self::NotFound(detail)
            | Self::Invalid(detail)
            | Self::Rejected(detail)
            | Self::Bounded(detail) => detail,
        }
    }

    /// Shape the host sends to the UI.
    #[must_use]
    pub fn to_wire(&self) -> Value {
        serde_json::json!({ "code": self.code(), "message": self.detail() })
    }
}

impl Display for Error {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code(), self.detail())
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Io(format!("io: {error}"))
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Invalid(format!("json: {error}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_stable() {
        assert_eq!(Error::Io(String::new()).code(), "io");
        assert_eq!(Error::NotFound(String::new()).code(), "not_found");
        assert_eq!(Error::Invalid(String::new()).code(), "invalid");
        assert_eq!(Error::Rejected(String::new()).code(), "rejected");
        assert_eq!(Error::Bounded(String::new()).code(), "bounded");
    }

    #[test]
    fn wire_shape_carries_code_and_message() {
        let wire = Error::Bounded("too large".into()).to_wire();
        assert_eq!(wire["code"], "bounded");
        assert_eq!(wire["message"], "too large");
    }
}
