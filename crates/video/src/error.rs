use std::io;

/// Errors of the video pipeline. [`VideoError::code`] gives stable codes for the UI.
#[derive(Debug, thiserror::Error)]
pub enum VideoError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("ffmpeg not found ({0})")]
    FfmpegNotFound(String),
    #[error("no usable {codec} encoder (ffmpeg has: {available})")]
    NoEncoder { codec: &'static str, available: String },
    #[error("encoder stopped (exit {exit:?}): {stderr}")]
    EncoderDied { exit: Option<i32>, stderr: String },
    #[error("frame is {got_w}x{got_h}, encoder expects {want_w}x{want_h}")]
    FrameSize { got_w: u32, got_h: u32, want_w: u32, want_h: u32 },
    #[error("invalid region: {0}")]
    InvalidRegion(String),
    #[error("invalid frame: {0}")]
    InvalidFrame(String),
    #[error("capture target not found: {0}")]
    TargetNotFound(String),
    #[error("screen recording permission denied")]
    PermissionDenied,
    #[error("camera permission denied")]
    CameraPermissionDenied,
    #[error("capture source: {0}")]
    Source(String),
    #[error("invalid configuration: {0}")]
    Config(String),
    #[error("not a fragmented MP4: {0}")]
    NotFragmented(String),
}

impl VideoError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Io(e) if dint_capture::is_disk_full(e) => "E_DISK_FULL",
            Self::Io(_) => "E_IO",
            Self::FfmpegNotFound(_) => "E_FFMPEG_MISSING",
            Self::NoEncoder { .. } => "E_NO_ENCODER",
            Self::EncoderDied { .. } => "E_ENCODER",
            Self::FrameSize { .. } | Self::InvalidFrame(_) => "E_FRAME",
            Self::InvalidRegion(_) => "E_REGION",
            Self::TargetNotFound(_) => "E_TARGET",
            Self::PermissionDenied => "E_PERMISSION",
            Self::CameraPermissionDenied => "E_CAMERA_PERMISSION",
            Self::Source(_) => "E_SOURCE",
            Self::Config(_) => "E_CONFIG",
            Self::NotFragmented(_) => "E_MP4",
        }
    }
}

pub type VideoResult<T> = Result<T, VideoError>;

impl From<VideoError> for io::Error {
    fn from(e: VideoError) -> Self {
        match e {
            VideoError::Io(e) => e,
            other => io::Error::other(other),
        }
    }
}
