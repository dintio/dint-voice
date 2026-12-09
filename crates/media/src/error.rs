use std::path::PathBuf;

/// Errors from every `dint-media` service.
#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("wav error: {0}")]
    Wav(String),
    #[error("invalid data: {0}")]
    InvalidData(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("codec error: {0}")]
    Codec(String),
    #[error("resampling failed: {0}")]
    Resample(String),
    #[error("path is outside the media root: {}", .0.display())]
    PathOutsideRoot(PathBuf),
    #[error("not enough disk space: {available_bytes} bytes free, {required_bytes} required")]
    LowDiskSpace { available_bytes: u64, required_bytes: u64 },
    #[error("verification failed: {0}")]
    Verification(String),
    #[error("playback error: {0}")]
    Playback(String),
    #[error("parse error on line {line}: {message}")]
    Parse { line: usize, message: String },
}

impl From<hound::Error> for MediaError {
    fn from(e: hound::Error) -> Self {
        match e {
            hound::Error::IoError(e) => Self::Io(e),
            other => Self::Wav(other.to_string()),
        }
    }
}

pub type Result<T> = std::result::Result<T, MediaError>;
