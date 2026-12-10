//! The one error type of the controller and [`crate::RecordingControl`].

use std::fmt;

/// Category of a [`RecordingError`]; maps 1:1 onto the control socket's
/// error kinds (`Busy`, `Unsupported`, `Internal`, ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// Another recording or dictation is running (or starting).
    Busy,
    /// Nothing (of the requested kind) is recording.
    NotActive,
    /// The operation is not possible for this kind/state (e.g. discard a meeting).
    Unsupported,
    /// The app is shutting down or not ready yet.
    Unavailable,
    /// Starting or stopping failed.
    Failed,
}

/// Error of a start/stop/pause request. `message` is user facing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingError {
    pub kind: ErrorKind,
    pub message: String,
}

impl RecordingError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into() }
    }

    pub fn busy(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Busy, message)
    }

    pub fn not_active(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::NotActive, message)
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Failed, message)
    }
}

impl fmt::Display for RecordingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RecordingError {}

impl From<String> for RecordingError {
    fn from(message: String) -> Self {
        Self::failed(message)
    }
}

impl From<&str> for RecordingError {
    fn from(message: &str) -> Self {
        Self::failed(message)
    }
}
