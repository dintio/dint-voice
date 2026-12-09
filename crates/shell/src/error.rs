//! Error type shared by all shell services.

use std::path::PathBuf;

/// Errors returned by the shell services.
#[derive(Debug, thiserror::Error)]
pub enum ShellError {
    /// The feature is not available on this platform (or in this build).
    #[error("not supported on this platform: {0}")]
    Unsupported(&'static str),

    /// A filesystem operation failed.
    #[error("i/o error on {path}: {source}")]
    Io {
        /// Path that was being read or written.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },

    /// An external command (e.g. `reg.exe`, `caffeinate`) failed.
    #[error("command `{program}` failed: {message}")]
    Command {
        /// Program that was run.
        program: String,
        /// Exit status or stderr summary.
        message: String,
    },

    /// (De)serialising persisted state failed.
    #[error("invalid stored state: {0}")]
    Serde(#[from] serde_json::Error),

    /// A required environment value (such as `HOME`) is missing.
    #[error("missing environment: {0}")]
    MissingEnv(&'static str),

    /// A shutdown was requested while one is already running.
    #[error("shutdown already in progress")]
    ShutdownInProgress,
}

impl ShellError {
    /// Builds an [`ShellError::Io`] for `path`.
    pub fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io { path: path.into(), source }
    }
}

/// Result alias for shell services.
pub type Result<T, E = ShellError> = std::result::Result<T, E>;
