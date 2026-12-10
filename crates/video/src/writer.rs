//! [`VideoTrackWriter`]: a video track for `dint_capture::RecordingSession`.
//!
//! Capture frames go into a [`FramePacer`]; a pump thread ticks the pacer on
//! the shared recording clock and pushes constant-rate frames to an
//! [`EncodeSession`]. Implements [`dint_capture::TrackWriter`], so the session
//! syncs, pauses, resumes and finalizes it like an audio track.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use dint_capture::{FileFactory, FinishedTrack, SourceEvent, TrackWriter, part_path};
use dint_core::{RecordingClock, TrackKind};

use crate::encode::{Backpressure, EncodeJob, EncodeSession, EncodedTrack, Encoder};
use crate::error::{VideoError, VideoResult};
use crate::frame::VideoFrame;
use crate::pacer::{FramePacer, PacerStats};
use crate::source::FrameSink;

struct Inner {
    pacer: FramePacer,
    encoder: Option<Box<dyn EncodeSession>>,
    dropped: u64,
    error: Option<VideoError>,
}

impl Inner {
    fn pump(&mut self, now_ns: u64) {
        if self.error.is_some() {
            return;
        }
        let frames = self.pacer.tick(now_ns);
        let Some(enc) = self.encoder.as_mut() else { return };
        for f in frames {
            match enc.push(&f.frame) {
                Ok(Backpressure::Queued) => {}
                Ok(Backpressure::Dropped) => self.dropped += 1,
                Err(e) => {
                    tracing::error!(code = e.code(), "video encoder failed: {e}");
                    self.error = Some(e);
                    return;
                }
            }
        }
    }
}

/// Status snapshot for the UI and the session manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoTrackStats {
    pub pacer: PacerStats,
    /// Frames the encoder could not take (queue full).
    pub dropped_frames: u64,
    pub bytes: u64,
    pub error: Option<String>,
}

fn stats_of(i: &Inner) -> VideoTrackStats {
    VideoTrackStats {
        pacer: i.pacer.stats(),
        dropped_frames: i.dropped,
        bytes: i.encoder.as_ref().map_or(0, |e| e.bytes_written()),
        error: i.error.as_ref().map(ToString::to_string),
    }
}

/// See [`VideoTrackWriter::stats_handle`].
#[derive(Clone)]
pub struct VideoStatsHandle(Arc<Mutex<Inner>>);

impl VideoStatsHandle {
    pub fn stats(&self) -> VideoTrackStats {
        stats_of(&self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

pub struct VideoTrackWriter {
    kind: TrackKind,
    final_path: PathBuf,
    part: PathBuf,
    clock: Arc<dyn RecordingClock>,
    inner: Arc<Mutex<Inner>>,
    pump_stop: Arc<AtomicBool>,
    pump: Option<JoinHandle<()>>,
}

impl VideoTrackWriter {
    /// Create `<final_path>.part` and start the encoder. Frames are accepted
    /// right away; the timeline starts with [`Self::start`].
    pub fn create(
        kind: TrackKind,
        final_path: impl Into<PathBuf>,
        job: &EncodeJob,
        encoder: &dyn Encoder,
        files: &FileFactory,
        clock: Arc<dyn RecordingClock>,
    ) -> VideoResult<Self> {
        if kind.is_audio() {
            return Err(VideoError::Config(format!("{kind} is not a video track")));
        }
        job.validate()?;
        let final_path = final_path.into();
        let part = part_path(&final_path);
        let file = files(&part)?;
        let session = encoder.start(job, file)?;
        Ok(Self {
            kind,
            final_path,
            part,
            clock,
            inner: Arc::new(Mutex::new(Inner {
                pacer: FramePacer::new(job.fps, job.width, job.height),
                encoder: Some(session),
                dropped: 0,
                error: None,
            })),
            pump_stop: Arc::new(AtomicBool::new(false)),
            pump: None,
        })
    }

    /// Sink to pass to [`crate::VideoSource::start`]. Never blocks for long:
    /// it only stores the newest frame.
    pub fn frame_sink(&self) -> FrameSink {
        let (a, b) = (self.inner.clone(), self.inner.clone());
        FrameSink::new(move |f: VideoFrame| a.lock().unwrap().pacer.offer(f)).with_events(
            move |e: SourceEvent| {
                let mut i = b.lock().unwrap();
                match e {
                    SourceEvent::Recovered => i.pacer.set_source_lost(false),
                    e if e.is_fatal() => i.pacer.set_source_lost(true),
                    _ => {}
                }
            },
        )
    }

    /// Start the timeline at the session's t0.
    pub fn start(&self, t0_ns: u64) {
        self.inner.lock().unwrap().pacer.start(t0_ns);
    }

    /// Emit all frames due now. Called by the pump thread, or manually in tests.
    pub fn pump(&self) {
        let now = self.clock.now_ns();
        self.inner.lock().unwrap().pump(now);
    }

    /// Run [`Self::pump`] on a background thread at the frame rate.
    pub fn spawn_pump(&mut self) -> io::Result<()> {
        if self.pump.is_some() {
            return Ok(());
        }
        let (inner, clock, stop) = (self.inner.clone(), self.clock.clone(), self.pump_stop.clone());
        let period = Duration::from_nanos(inner.lock().unwrap().pacer.fps().frame_ns().max(1_000_000));
        self.pump = Some(std::thread::Builder::new().name("dint-video-pump".into()).spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let wait = {
                    let mut i = inner.lock().unwrap();
                    let now = clock.now_ns();
                    i.pump(now);
                    i.pacer.next_due_ns().map_or(period, |d| Duration::from_nanos(d.saturating_sub(now)))
                };
                std::thread::sleep(wait.clamp(Duration::from_millis(1), period));
            }
        })?);
        Ok(())
    }

    fn stop_pump(&mut self) {
        self.pump_stop.store(true, Ordering::SeqCst);
        if let Some(p) = self.pump.take() {
            let _ = p.join();
        }
    }

    pub fn stats(&self) -> VideoTrackStats {
        stats_of(&self.inner.lock().unwrap())
    }

    /// Cloneable view on [`Self::stats`] that stays valid after the writer
    /// moved into a session (status polling).
    pub fn stats_handle(&self) -> VideoStatsHandle {
        VideoStatsHandle(self.inner.clone())
    }

    pub fn final_path(&self) -> &Path {
        &self.final_path
    }

    /// Stop, finish the encoder and rename. Returns the encoder summary too.
    pub fn finish(mut self) -> VideoResult<(FinishedTrack, EncodedTrack)> {
        self.stop_pump();
        let now = self.clock.now_ns();
        let mut inner = self.inner.lock().unwrap();
        inner.pump(now);
        let encoder = inner.encoder.take();
        let error = inner.error.take();
        drop(inner);
        let encoded = match (encoder, error) {
            (_, Some(e)) => return Err(e),
            (None, None) => return Err(VideoError::Config("already finished".into())),
            (Some(enc), None) => enc.finish()?,
        };
        std::fs::rename(&self.part, &self.final_path)?;
        let bytes = std::fs::metadata(&self.final_path).map(|m| m.len()).unwrap_or(encoded.bytes);
        Ok((
            FinishedTrack {
                kind: self.kind,
                path: self.final_path.clone(),
                bytes,
                duration_ms: encoded.duration_ns / 1_000_000,
            },
            encoded,
        ))
    }
}

impl TrackWriter for VideoTrackWriter {
    fn kind(&self) -> TrackKind {
        self.kind
    }

    fn path(&self) -> &Path {
        &self.part
    }

    fn bytes_written(&self) -> u64 {
        self.inner.lock().unwrap().encoder.as_ref().map_or(0, |e| e.bytes_written())
    }

    fn media_ns(&self) -> u64 {
        self.inner.lock().unwrap().pacer.media_ns()
    }

    fn sync(&mut self) -> io::Result<()> {
        let mut i = self.inner.lock().unwrap();
        match i.encoder.as_mut() {
            Some(e) => e.sync(),
            None => Ok(()),
        }
    }

    fn finalize(self: Box<Self>) -> io::Result<FinishedTrack> {
        (*self).finish().map(|(t, _)| t).map_err(io::Error::from)
    }

    /// Session t0: start the timeline and the pump thread.
    fn begin(&mut self, t0_ns: u64) {
        self.start(t0_ns);
        if let Err(e) = self.spawn_pump() {
            tracing::warn!("video pump: {e}");
        }
    }

    fn pause(&mut self) {
        let now = self.clock.now_ns();
        let mut i = self.inner.lock().unwrap();
        i.pump(now);
        i.pacer.pause(now);
    }

    fn resume(&mut self) {
        let now = self.clock.now_ns();
        self.inner.lock().unwrap().pacer.resume(now);
    }
}

impl Drop for VideoTrackWriter {
    fn drop(&mut self) {
        self.stop_pump();
    }
}
