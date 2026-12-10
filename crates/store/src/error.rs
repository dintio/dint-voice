#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("migration error: {0}")]
    Migration(#[from] rusqlite_migration::Error),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid stored value in {column}: {value}")]
    InvalidValue { column: &'static str, value: String },
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("no platform data directory found")]
    NoDataDir,
    #[error("row not found in {0}")]
    NotFound(&'static str),
    #[error("a recording is already active on this device ({active})")]
    AlreadyRecording { active: uuid::Uuid },
    #[error("refusing to store a secret-looking value in setting {key}; use the keychain")]
    SecretInSettings { key: String },
    #[error("invalid value for setting {key}: {message}")]
    InvalidSetting { key: String, message: String },
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
