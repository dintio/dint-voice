#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    /// Network down, timeout, 5xx, 429, connection reset: retry later.
    #[error("temporary failure: {0}")]
    Transient(String),
    /// Auth refused, hash mismatch, bad request: retrying will not help.
    #[error("permanent failure: {0}")]
    Permanent(String),
    /// The target holds a different number of bytes than we assumed.
    #[error("offset mismatch: target is at {expected}")]
    OffsetMismatch { expected: u64 },
    #[error("sync of {0} is disabled by the sync policy")]
    PolicyDenied(&'static str),
    #[error("invalid target url: {0}")]
    InvalidUrl(String),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Store(#[from] dint_store::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}

impl SyncError {
    /// Whether the queue should retry with backoff.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Transient(_) | Self::OffsetMismatch { .. } => true,
            Self::Io(e) => {
                !matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied)
            }
            Self::Permanent(_)
            | Self::PolicyDenied(_)
            | Self::InvalidUrl(_)
            | Self::Store(_)
            | Self::Json(_) => false,
        }
    }
}

pub type Result<T, E = SyncError> = std::result::Result<T, E>;
