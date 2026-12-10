//! Screen/video recording for Dint Voice (docs/plan/07-video-reliability.md).
//!
//! - [`VideoSource`]: capture backends ([`SyntheticSource`] for tests; macOS
//!   ScreenCaptureKit as `SckSource` behind `cfg(target_os = "macos")` +
//!   feature `sck`).
//! - [`FramePacer`]: constant frame rate on the shared recording clock.
//! - [`Encoder`] / [`FfmpegEncoder`]: ffmpeg sidecar, raw BGRA over stdin,
//!   fragmented MP4 over stdout, written by Rust; [`repair_fmp4`] cuts a
//!   crashed file back to its last complete fragment.
//! - [`VideoTrackWriter`]: a `dint_capture::TrackWriter` that plugs into
//!   `dint_capture::RecordingSession`.
//! - [`camera`]: webcam recording through ffmpeg (device listing, capture
//!   command line, `TrackWriter`).
//! - Region math ([`Region`], [`DisplayGeometry`]) and A/V sync helpers ([`sync`]).

pub mod camera;
mod encode;
mod error;
mod fmp4;
mod frame;
mod pacer;
mod region;
mod source;
pub mod sync;
mod synthetic;
mod writer;

#[cfg(all(target_os = "macos", feature = "sck"))]
mod sck;

pub use camera::{CameraBackend, CameraCapture, CameraDevice, CameraRecorder, CameraTrackWriter};
pub use encode::{
    Backpressure, Codec, EncodeJob, EncodeSession, EncodedTrack, Encoder, EncoderCaps, FfmpegEncoder,
    ffmpeg_args, find_on_path, is_disk_full_error, is_hardware_encoder, parse_encoders,
};
pub use error::{VideoError, VideoResult};
pub use fmp4::{BoxScanner, Mp4Box, RepairedMp4, repair_fmp4};
pub use frame::{Fps, PixelFormat, VideoFrame};
pub use pacer::{FramePacer, PacedFrame, PacerStats};
pub use region::{DisplayGeometry, PickedRegion, PixelRect, Region, pick_to_display, scale_to_fit};
#[cfg(all(target_os = "macos", feature = "sck"))]
pub use sck::SckSource;
pub use source::{CaptureOptions, FrameSink, TargetKind, VideoSource, VideoStream, VideoTarget};
pub use sync::{DriftMeter, SyncPoint};
pub use synthetic::{COUNTER_BITS, SyntheticSource, read_counter, test_pattern};
pub use writer::{VideoStatsHandle, VideoTrackStats, VideoTrackWriter};
