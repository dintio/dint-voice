//! macOS ScreenCaptureKit backend (`io.dint.screen-macos`, feature `sck`).
//!
//! Captures a display (optionally a region of it) or a single window as BGRA.
//! Frames are copied out of the `CVPixelBuffer` on SCK's queue and timestamped
//! with the session clock on arrival; SCK only sends frames when the screen
//! changes, the [`crate::FramePacer`] fills the gaps.

use std::sync::Arc;

use dint_capture::SourceEvent;
use dint_core::RecordingClock;
use screencapturekit::cm::{CMSampleBufferExt, CMSampleBufferSCExt, SCFrameStatus};
use screencapturekit::cv::CVPixelBufferLockFlags;
use screencapturekit::prelude::*;
use std::sync::Mutex;

use crate::error::{VideoError, VideoResult};
use crate::frame::VideoFrame;
use crate::region::{DisplayGeometry, scale_to_fit};
use crate::source::{CaptureOptions, FrameSink, TargetKind, VideoSource, VideoStream, VideoTarget};

pub struct SckSource {
    clock: Arc<dyn RecordingClock>,
    /// Backing scale used for region → pixel math (2.0 on Retina).
    scale: f64,
}

impl SckSource {
    pub const NAME: &'static str = "io.dint.screen-macos";

    pub fn new(clock: Arc<dyn RecordingClock>) -> Self {
        Self { clock, scale: 2.0 }
    }

    /// Override the points→pixels scale (default 2.0).
    pub fn with_scale(mut self, scale: f64) -> Self {
        self.scale = scale;
        self
    }
}

fn map_err(e: SCError) -> VideoError {
    match e {
        SCError::PermissionDenied(_) => VideoError::PermissionDenied,
        // `SCShareableContent` reports a missing Screen Recording grant as
        // "no shareable content" with a TCC message, not as PermissionDenied.
        SCError::NoShareableContent(msg) if is_tcc_denial(&msg) => VideoError::PermissionDenied,
        other => VideoError::Source(other.to_string()),
    }
}

/// Whether a ScreenCaptureKit error message means the Screen Recording
/// permission (TCC) is missing (pure; tested).
fn is_tcc_denial(msg: &str) -> bool {
    let m = msg.to_ascii_lowercase();
    m.contains("tcc") || m.contains("declined") || m.contains("not authorized")
}

fn target_id(kind: TargetKind, id: u32) -> String {
    match kind {
        TargetKind::Window => format!("window:{id}"),
        _ => format!("display:{id}"),
    }
}

impl VideoSource for SckSource {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn list_targets(&self) -> VideoResult<Vec<VideoTarget>> {
        let content = SCShareableContent::get().map_err(map_err)?;
        let mut out: Vec<VideoTarget> = content
            .displays()
            .iter()
            .enumerate()
            .map(|(i, d)| VideoTarget {
                id: target_id(TargetKind::Display, d.display_id()),
                kind: TargetKind::Display,
                name: format!("Display {}", i + 1),
                geometry: Some({
                    let f = d.frame();
                    DisplayGeometry::new(f64::from(d.width()), f64::from(d.height()), self.scale)
                        .with_origin(f.origin.x, f.origin.y)
                }),
                app: None,
            })
            .collect();
        out.extend(content.windows().iter().filter(|w| w.is_on_screen() && w.window_layer() == 0).map(|w| {
            let f = w.frame();
            VideoTarget {
                id: target_id(TargetKind::Window, w.window_id()),
                kind: TargetKind::Window,
                name: w.title().unwrap_or_default(),
                geometry: Some(DisplayGeometry::new(f.size.width, f.size.height, self.scale)),
                app: w.owning_application().map(|a| a.application_name()),
            }
        }));
        Ok(out)
    }

    fn start(
        &self,
        target: &VideoTarget,
        opts: &CaptureOptions,
        sink: FrameSink,
    ) -> VideoResult<Box<dyn VideoStream>> {
        let content = SCShareableContent::get().map_err(map_err)?;
        let (filter, geometry) = match target.kind {
            TargetKind::Display => {
                let d = content
                    .displays()
                    .into_iter()
                    .find(|d| target_id(TargetKind::Display, d.display_id()) == target.id)
                    .ok_or_else(|| VideoError::TargetNotFound(target.id.clone()))?;
                let g = DisplayGeometry::new(f64::from(d.width()), f64::from(d.height()), self.scale);
                (
                    SCContentFilter::create()
                        .with_display(&d)
                        .with_excluding_windows(&[])
                        .build()
                        .map_err(map_err)?,
                    g,
                )
            }
            TargetKind::Window => {
                let w = content
                    .windows()
                    .into_iter()
                    .find(|w| target_id(TargetKind::Window, w.window_id()) == target.id)
                    .ok_or_else(|| VideoError::TargetNotFound(target.id.clone()))?;
                let f = w.frame();
                let g = DisplayGeometry::new(f.size.width, f.size.height, self.scale);
                (SCContentFilter::create().with_window(&w).build().map_err(map_err)?, g)
            }
            TargetKind::Webcam => return Err(VideoError::TargetNotFound(target.id.clone())),
        };
        let (mut w, mut h) = geometry.pixel_size();
        let mut config = SCStreamConfiguration::new()
            .with_pixel_format(PixelFormat::BGRA)
            .with_shows_cursor(opts.show_cursor)
            .with_queue_depth(opts.queue_depth.clamp(3, 8))
            .with_minimum_frame_interval(&CMTime::new(i64::from(opts.fps.den), opts.fps.num as i32));
        if let Some(region) = opts.region {
            let px = region.pixel_rect_on(&geometry, 16)?;
            let pts = px.to_points(geometry.scale);
            config = config.with_source_rect(CGRect::new(pts.x, pts.y, pts.width, pts.height));
            (w, h) = (px.width, px.height);
        }
        if let Some((mw, mh)) = opts.max_size {
            (w, h) = scale_to_fit(w, h, mw, mh);
        }
        let config = config.with_width(w).with_height(h);

        let sink = Arc::new(Mutex::new(sink));
        let err_sink = sink.clone();
        let delegate = ErrorHandler::new(move |e: SCError| {
            let ev = match e {
                SCError::PermissionDenied(_) => SourceEvent::PermissionRevoked,
                other => SourceEvent::StreamError { message: other.to_string() },
            };
            err_sink.lock().unwrap().event(ev);
        });
        let mut stream = SCStream::new_with_delegate(&filter, &config, delegate).map_err(map_err)?;
        let clock = self.clock.clone();
        stream
            .add_output_handler(
                move |sample: CMSampleBuffer, of_type: SCStreamOutputType| {
                    if !matches!(of_type, SCStreamOutputType::Screen) {
                        return;
                    }
                    if !matches!(sample.frame_status(), Some(SCFrameStatus::Complete) | None) {
                        return; // idle/blank frames: the pacer repeats the last one
                    }
                    let pts = clock.now_ns();
                    let Some(pb) = sample.pixel_buffer() else { return };
                    let Ok(guard) = pb.lock(CVPixelBufferLockFlags::READ_ONLY) else { return };
                    // SAFETY: the buffer stays locked read-only for the lifetime of
                    // `guard`, and we copy the bytes out before it is dropped.
                    let Some(bytes) = (unsafe { guard.as_slice() }) else { return };
                    let (fw, fh, stride) =
                        (guard.width() as u32, guard.height() as u32, guard.bytes_per_row());
                    if let Ok(frame) = VideoFrame::bgra_with_stride(pts, fw, fh, stride, bytes.to_vec()) {
                        sink.lock().unwrap().frame(frame);
                    }
                },
                SCStreamOutputType::Screen,
            )
            .map_err(map_err)?;
        stream.start_capture().map_err(map_err)?;
        Ok(Box::new(SckStream { stream: Some(stream) }))
    }
}

struct SckStream {
    stream: Option<SCStream>,
}

impl VideoStream for SckStream {
    fn stop(mut self: Box<Self>) -> VideoResult<()> {
        match self.stream.take() {
            Some(s) => s.stop_capture().map_err(map_err),
            None => Ok(()),
        }
    }
}

impl Drop for SckStream {
    fn drop(&mut self) {
        if let Some(s) = self.stream.take() {
            let _ = s.stop_capture();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tcc_denial_maps_to_permission_denied() {
        let msg = "Content unavailable: The user declined TCCs for application, window, display capture";
        assert!(matches!(map_err(SCError::NoShareableContent(msg.into())), VideoError::PermissionDenied));
        assert!(matches!(map_err(SCError::NoShareableContent("timeout".into())), VideoError::Source(_)));
    }

    #[test]
    #[ignore = "needs a display and the Screen Recording permission"]
    fn captures_real_frames() {
        let clock: Arc<dyn RecordingClock> = Arc::new(dint_core::MonotonicClock::new());
        let src = SckSource::new(clock);
        let targets = src.list_targets().unwrap();
        let display = targets.iter().find(|t| t.kind == TargetKind::Display).expect("a display");
        let frames = Arc::new(Mutex::new(Vec::new()));
        let f = frames.clone();
        let opts = CaptureOptions { max_size: Some((640, 360)), ..Default::default() };
        let stream = src.start(display, &opts, FrameSink::new(move |fr| f.lock().unwrap().push(fr))).unwrap();
        std::thread::sleep(std::time::Duration::from_secs(2));
        stream.stop().unwrap();
        let frames = frames.lock().unwrap();
        assert!(!frames.is_empty(), "no frames (permission?)");
        assert!(frames[0].width <= 640 && frames[0].height <= 360);
    }
}
