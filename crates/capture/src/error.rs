use dint_core::{TrackKind, TransitionError};
use dint_plugin::PluginError;

/// Errors of the recording layer. Stable codes for logs and UI via [`CaptureError::code`].
#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Plugin(#[from] PluginError),
    #[error(transparent)]
    Transition(#[from] TransitionError),
    #[error("invalid session manifest: {0}")]
    Manifest(#[from] serde_json::Error),
    /// Another recording holds the lock (this or another process).
    #[error("a recording is already running{}", holder.as_deref().map(|h| format!(" ({h})")).unwrap_or_default())]
    AlreadyRecording { holder: Option<String> },
    #[error("not enough disk space: {free_bytes} bytes free, need at least {needed_bytes}")]
    DiskFull { free_bytes: u64, needed_bytes: u64 },
    #[error("required sources delivered no audio in time: {0:?}")]
    ArmTimeout(Vec<TrackKind>),
    #[error("invalid session configuration: {0}")]
    Config(String),
    #[error("not a valid WAV file: {0}")]
    InvalidWav(String),
}

impl CaptureError {
    /// Stable error code (`E_...`) shown in logs, UI and notifications.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Io(e) if is_disk_full(e) => "E_DISK_FULL",
            Self::Io(_) => "E_IO",
            Self::Plugin(_) => "E_SOURCE",
            Self::Transition(_) => "E_STATE",
            Self::Manifest(_) => "E_MANIFEST",
            Self::AlreadyRecording { .. } => "E_ALREADY_RECORDING",
            Self::DiskFull { .. } => "E_DISK_LOW",
            Self::ArmTimeout(_) => "E_ARM_TIMEOUT",
            Self::Config(_) => "E_CONFIG",
            Self::InvalidWav(_) => "E_INVALID_WAV",
        }
    }
}

pub type CaptureResult<T> = std::result::Result<T, CaptureError>;

/// True for "no space left on device" style errors.
pub fn is_disk_full(e: &std::io::Error) -> bool {
    // ENOSPC = 28 on Linux/macOS; ERROR_DISK_FULL = 112, ERROR_HANDLE_DISK_FULL = 39 on Windows.
    matches!(e.kind(), std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded)
        || matches!(e.raw_os_error(), Some(28) if cfg!(unix))
        || matches!(e.raw_os_error(), Some(39 | 112) if cfg!(windows))
}
