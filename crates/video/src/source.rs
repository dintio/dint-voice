//! The `VideoSource` trait (screen, window, region, webcam backends).

use std::fmt;

use dint_capture::{SourceEvent, SourceEventSink};
use serde::{Deserialize, Serialize};

use crate::error::VideoResult;
use crate::frame::{Fps, VideoFrame};
use crate::region::{DisplayGeometry, Region};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    Display,
    Window,
    Webcam,
}

/// Something that can be captured.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VideoTarget {
    /// Stable within a session (display id, window id, camera unique id).
    pub id: String,
    pub kind: TargetKind,
    pub name: String,
    /// Display size and scale (displays; windows report their own size in points).
    pub geometry: Option<DisplayGeometry>,
    /// Owning application (windows).
    pub app: Option<String>,
}

/// Capture options for [`VideoSource::start`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaptureOptions {
    pub fps: Fps,
    pub show_cursor: bool,
    /// Capture only this part of a display (points).
    pub region: Option<Region>,
    /// Upper bound for the delivered size in pixels (aspect kept).
    pub max_size: Option<(u32, u32)>,
    /// Frames the backend may queue internally.
    pub queue_depth: u32,
}

impl Default for CaptureOptions {
    fn default() -> Self {
        Self { fps: Fps::new(30), show_cursor: true, region: None, max_size: None, queue_depth: 5 }
    }
}

/// Receives frames and health events from a running source. Called from the
/// backend's capture thread; must not block.
pub struct FrameSink {
    frames: Box<dyn FnMut(VideoFrame) + Send>,
    events: Option<SourceEventSink>,
}

impl fmt::Debug for FrameSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrameSink").field("events", &self.events.is_some()).finish_non_exhaustive()
    }
}

impl FrameSink {
    pub fn new(frames: impl FnMut(VideoFrame) + Send + 'static) -> Self {
        Self { frames: Box::new(frames), events: None }
    }

    pub fn with_events(mut self, events: impl FnMut(SourceEvent) + Send + 'static) -> Self {
        self.events = Some(Box::new(events));
        self
    }

    pub fn frame(&mut self, frame: VideoFrame) {
        (self.frames)(frame);
    }

    pub fn event(&mut self, event: SourceEvent) {
        if let Some(e) = self.events.as_mut() {
            e(event);
        }
    }
}

/// A running capture. Dropping it must also stop the capture.
pub trait VideoStream: Send {
    fn stop(self: Box<Self>) -> VideoResult<()>;
}

/// Screen/window/webcam capture backend.
pub trait VideoSource: Send + Sync {
    /// Capability id, e.g. `io.dint.screen-macos`.
    fn name(&self) -> &str;
    fn list_targets(&self) -> VideoResult<Vec<VideoTarget>>;
    /// Start delivering frames (pts on the session clock) to `sink`.
    fn start(
        &self,
        target: &VideoTarget,
        opts: &CaptureOptions,
        sink: FrameSink,
    ) -> VideoResult<Box<dyn VideoStream>>;
}
