//! [`SyntheticSource`]: test-pattern video source (no hardware, no permissions).
//!
//! Each frame shows colour bars, a moving white bar and the frame number in
//! binary along the top edge, so tests can read back which frame they got.
//! `flash_every` turns a frame fully white on a fixed schedule (A/V sync checks).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use dint_capture::SourceEvent;
use dint_core::RecordingClock;

use crate::error::{VideoError, VideoResult};
use crate::frame::VideoFrame;
use crate::region::DisplayGeometry;
use crate::source::{CaptureOptions, FrameSink, TargetKind, VideoSource, VideoStream, VideoTarget};

/// Bits of the frame counter drawn on the top row.
pub const COUNTER_BITS: u32 = 24;

const BARS: [[u8; 4]; 8] = [
    [255, 255, 255, 255], // white (BGRA)
    [0, 255, 255, 255],   // yellow
    [255, 255, 0, 255],   // cyan
    [0, 255, 0, 255],     // green
    [255, 0, 255, 255],   // magenta
    [0, 0, 255, 255],     // red
    [255, 0, 0, 255],     // blue
    [0, 0, 0, 255],       // black
];

/// Draw test pattern number `n`.
pub fn test_pattern(n: u64, width: u32, height: u32, pts_ns: u64, flash: bool) -> VideoFrame {
    let (w, h) = (width as usize, height as usize);
    let mut data = vec![0u8; w * h * 4];
    let cell = (w / COUNTER_BITS as usize).max(1);
    let counter_rows = (h / 8).clamp(1, 16);
    let moving = (n as usize * 4) % w.max(1);
    for y in 0..h {
        for x in 0..w {
            let px = if flash {
                [255, 255, 255, 255]
            } else if y < counter_rows {
                let bit = x / cell;
                if bit < COUNTER_BITS as usize && (n >> bit) & 1 == 1 {
                    [255, 255, 255, 255]
                } else {
                    [0, 0, 0, 255]
                }
            } else if x.abs_diff(moving) < 2 {
                [255, 255, 255, 255]
            } else {
                BARS[x * BARS.len() / w]
            };
            let i = (y * w + x) * 4;
            data[i..i + 4].copy_from_slice(&px);
        }
    }
    VideoFrame {
        pts_ns,
        width,
        height,
        stride: w * 4,
        format: crate::frame::PixelFormat::Bgra,
        data: data.into(),
    }
}

/// Read the frame number back from a pattern (tolerates codec noise).
pub fn read_counter(frame: &VideoFrame) -> u64 {
    let cell = (frame.width / COUNTER_BITS).max(1);
    let y = (frame.height / 8).clamp(1, 16) / 2;
    (0..COUNTER_BITS)
        .filter(|&b| (b + 1) * cell <= frame.width)
        .map(|b| {
            let p = frame.pixel(b * cell + cell / 2, y);
            let luma = (u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2])) / 3;
            u64::from(luma > 128) << b
        })
        .sum()
}

/// Synthetic display.
#[derive(Clone)]
pub struct SyntheticSource {
    width: u32,
    height: u32,
    clock: Arc<dyn RecordingClock>,
    flash_every: Option<u64>,
    /// Stop after this many frames (simulates a dying source).
    die_after: Option<u64>,
    started: Arc<Mutex<u32>>,
}

impl SyntheticSource {
    pub const NAME: &'static str = "io.dint.screen-synthetic";
    pub const TARGET_ID: &'static str = "synthetic:0";

    pub fn new(width: u32, height: u32, clock: Arc<dyn RecordingClock>) -> Self {
        Self { width, height, clock, flash_every: None, die_after: None, started: Arc::default() }
    }

    pub fn with_flash_every(mut self, frames: u64) -> Self {
        self.flash_every = Some(frames.max(1));
        self
    }

    pub fn die_after(mut self, frames: u64) -> Self {
        self.die_after = Some(frames);
        self
    }

    /// Number of times `start` was called.
    pub fn starts(&self) -> u32 {
        *self.started.lock().unwrap()
    }

    /// Frame `n` exactly as the running source would deliver it.
    pub fn frame(&self, n: u64) -> VideoFrame {
        let flash = self.flash_every.is_some_and(|k| n.is_multiple_of(k));
        test_pattern(n, self.width, self.height, self.clock.now_ns(), flash)
    }

    /// Deliver `count` frames synchronously (deterministic tests, no thread).
    pub fn emit(&self, sink: &mut FrameSink, first: u64, count: u64) {
        for n in first..first + count {
            sink.frame(self.frame(n));
        }
    }
}

struct SyntheticStream {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl VideoStream for SyntheticStream {
    fn stop(mut self: Box<Self>) -> VideoResult<()> {
        self.halt();
        Ok(())
    }
}

impl SyntheticStream {
    fn halt(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for SyntheticStream {
    fn drop(&mut self) {
        self.halt();
    }
}

impl VideoSource for SyntheticSource {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn list_targets(&self) -> VideoResult<Vec<VideoTarget>> {
        Ok(vec![VideoTarget {
            id: Self::TARGET_ID.into(),
            kind: TargetKind::Display,
            name: format!("Synthetic {}x{}", self.width, self.height),
            geometry: Some(DisplayGeometry::new(f64::from(self.width), f64::from(self.height), 1.0)),
            app: None,
        }])
    }

    fn start(
        &self,
        target: &VideoTarget,
        opts: &CaptureOptions,
        mut sink: FrameSink,
    ) -> VideoResult<Box<dyn VideoStream>> {
        if target.id != Self::TARGET_ID {
            return Err(VideoError::TargetNotFound(target.id.clone()));
        }
        *self.started.lock().unwrap() += 1;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let me = self.clone();
        let period = Duration::from_nanos(opts.fps.frame_ns().max(1));
        let thread = std::thread::Builder::new().name("dint-synthetic-video".into()).spawn(move || {
            let mut n = 0u64;
            while !flag.load(Ordering::SeqCst) {
                if me.die_after.is_some_and(|d| n >= d) {
                    sink.event(SourceEvent::DeviceLost { reason: "synthetic source died".into() });
                    return;
                }
                sink.frame(me.frame(n));
                n += 1;
                std::thread::sleep(period);
            }
        })?;
        Ok(Box::new(SyntheticStream { stop, thread: Some(thread) }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dint_core::FakeClock;

    #[test]
    fn counter_roundtrip() {
        for n in [0, 1, 2, 3, 255, 1000, (1 << COUNTER_BITS) - 1] {
            let f = test_pattern(n, 96, 32, 0, false);
            assert_eq!(read_counter(&f), n, "{n}");
        }
        let f = test_pattern(7, 96, 32, 0, true);
        assert_eq!(f.pixel(50, 20), [255, 255, 255, 255]);
        let f = test_pattern(7, 96, 32, 0, false);
        assert_eq!(f.pixel(95, 31), [0, 0, 0, 255], "last bar is black");
    }

    #[test]
    fn emits_frames_and_flashes() {
        let clock = FakeClock::new(42);
        let src = SyntheticSource::new(48, 16, Arc::new(clock.clone())).with_flash_every(3);
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        let mut sink = FrameSink::new(move |f| g.lock().unwrap().push(f));
        src.emit(&mut sink, 0, 4);
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 4);
        assert_eq!(got[0].pixel(0, 10), [255, 255, 255, 255], "frame 0 flashes");
        assert_eq!(read_counter(&got[1]), 1);
        assert_eq!(read_counter(&got[2]), 2);
        assert_eq!(got[2].pts_ns, 42);
    }

    #[test]
    fn threaded_stream_and_death() {
        let clock: Arc<dyn RecordingClock> = Arc::new(dint_core::MonotonicClock::new());
        let src = SyntheticSource::new(48, 16, clock).die_after(3);
        let targets = src.list_targets().unwrap();
        assert_eq!(targets.len(), 1);
        let (frames, events) = (Arc::new(Mutex::new(0u32)), Arc::new(Mutex::new(Vec::new())));
        let (f2, e2) = (frames.clone(), events.clone());
        let sink = FrameSink::new(move |_| *f2.lock().unwrap() += 1)
            .with_events(move |e| e2.lock().unwrap().push(e));
        let opts = CaptureOptions { fps: crate::Fps::new(200), ..Default::default() };
        let stream = src.start(&targets[0], &opts, sink).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while events.lock().unwrap().is_empty() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        stream.stop().unwrap();
        assert_eq!(*frames.lock().unwrap(), 3);
        assert!(matches!(events.lock().unwrap()[0], SourceEvent::DeviceLost { .. }));
        let bad = VideoTarget { id: "x".into(), ..targets[0].clone() };
        assert!(matches!(src.start(&bad, &opts, FrameSink::new(|_| {})), Err(VideoError::TargetNotFound(_))));
        assert_eq!(src.starts(), 1);
    }
}
