//! [`RecordingSession`]: runs the recording state machine from `dint-core`
//! over several tracks with one shared [`RecordingClock`].
//!
//! The session is driven by [`RecordingSession::tick`] (the host calls it
//! every ~100 ms, see [`spawn_ticker`]); audio callbacks only append to a
//! per-track buffer. Every decision (watchdog, retries, disk checks, level
//! warnings, timeouts) is made in `tick` against the clock, so tests with a
//! [`dint_core::FakeClock`] are fully deterministic.
//!
//! Guarantees:
//! - Audio is never dropped while recording; a lost source becomes a gap of
//!   silence so all tracks keep the length of the clock.
//! - Pauses are cut out of the files (continuous timeline) and logged as events.
//! - Files are `.part` + periodic header flush while recording; a
//!   `session.json` sidecar describes everything for crash recovery.
//! - One recording at a time (`fs4` lock file).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dint_core::{
    RecordingClock, RecordingEvent, RecordingKind, RecordingState, StopReason, TrackEventKind, TrackKind,
};
use dint_plugin::{AudioDevice, AudioStream};
use serde_json::json;

use crate::disk::{DiskGuard, DiskGuardConfig, DiskStatus, FreeSpaceFn, system_free_space};
use crate::error::{CaptureError, CaptureResult, is_disk_full};
use crate::level::{LevelConfig, LevelMonitor, LevelReading, LevelWarning};
use crate::lock::{LockHolder, RecordingLock};
use crate::manifest::{MANIFEST_VERSION, ManifestTrack, SessionManifest, TrackEvent, TrackStatus, now_ms};
use crate::source::{SessionSource, SourceEvent, choose_device};
use crate::watcher::DeviceWatcher;
use crate::wav::{
    AudioTrackWriter, FileFactory, FinishedTrack, FlushPolicy, TrackWriter, WavFormat, WavTrackWriter,
    part_path, real_files,
};

/// What to do after the machine wakes up from sleep during a recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AfterWake {
    /// Stay paused and let the user choose; finalize after `wake_answer_timeout`.
    #[default]
    Ask,
    Resume,
    Finalize,
}

/// Power events (from `dint-shell::power` on the host).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerEvent {
    WillSleep,
    DidWake,
}

/// One audio track to record.
#[derive(Clone)]
pub struct TrackSpec {
    pub kind: TrackKind,
    pub source: Arc<dyn SessionSource>,
    /// Capability id stored with the track, e.g. `io.dint.microphone/default`.
    pub source_id: String,
    /// Preferred device (by id, then by name); `None` = system default.
    pub device_id: Option<String>,
    pub device_name: Option<String>,
    /// Arming fails when a required track delivers no audio in time.
    pub required: bool,
    pub level: LevelConfig,
    /// How a pause in the callbacks is handled while recording.
    pub idle: IdlePolicy,
}

/// What the session does when a track's source stops calling back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdlePolicy {
    /// No callback for [`SessionConfig::stall_after`] means the source hung:
    /// the track is marked lost and re-opened (microphones).
    Watchdog,
    /// Sources that legitimately deliver nothing while there is nothing to
    /// hear (WASAPI loopback and possibly ScreenCaptureKit while the output is
    /// silent). No callback for `after` is *not* an error: the session writes
    /// silence up to the clock so the file stays time-aligned with the other
    /// tracks, and keeps the stream open. Real failures still arrive as
    /// `DeviceLost`/`StreamError` events.
    FillSilence { after: Duration },
}

impl IdlePolicy {
    /// Default gap after which a silent system-audio source is padded.
    pub const SYSTEM_FILL_AFTER: Duration = Duration::from_millis(200);
}

impl TrackSpec {
    pub fn new(kind: TrackKind, source_id: impl Into<String>, source: Arc<dyn SessionSource>) -> Self {
        let level =
            if kind == TrackKind::System { LevelConfig::system_audio() } else { LevelConfig::default() };
        Self {
            kind,
            source,
            source_id: source_id.into(),
            device_id: None,
            device_name: None,
            required: true,
            level,
            idle: if kind == TrackKind::System {
                IdlePolicy::FillSilence { after: IdlePolicy::SYSTEM_FILL_AFTER }
            } else {
                IdlePolicy::Watchdog
            },
        }
    }

    /// Treat missing callbacks as silence instead of a hung source
    /// (see [`IdlePolicy::FillSilence`]). Default for [`TrackKind::System`].
    pub fn fill_silence_when_idle(mut self, after: Duration) -> Self {
        self.idle = IdlePolicy::FillSilence { after };
        self
    }

    /// Use the stall watchdog (default except for [`TrackKind::System`]).
    pub fn stall_watchdog(mut self) -> Self {
        self.idle = IdlePolicy::Watchdog;
        self
    }

    pub fn device(mut self, id: Option<String>, name: Option<String>) -> Self {
        self.device_id = id;
        self.device_name = name;
        self
    }

    pub fn optional(mut self) -> Self {
        self.required = false;
        self
    }
}

#[derive(Clone)]
pub struct SessionConfig {
    pub recording_id: String,
    /// Idempotency key of the start request (UUIDv7).
    pub request_id: Option<String>,
    pub kind: RecordingKind,
    /// Directory for track files and `<id>.session.json`.
    pub media_dir: PathBuf,
    /// `<datamap>/run/recording.lock`
    pub lock_path: PathBuf,
    pub sample_rate: u32,
    pub wav_format: WavFormat,
    pub flush: FlushPolicy,
    pub files: FileFactory,
    pub disk: DiskGuardConfig,
    pub free_space: FreeSpaceFn,
    /// Extra write rate of external (video) tracks for the disk estimate.
    pub extra_bytes_per_sec: u64,
    pub arm_timeout: Duration,
    /// Watchdog: no callback for this long counts as `Stalled`.
    pub stall_after: Duration,
    /// Re-open attempts on the same device before switching.
    pub retry_delays: Vec<Duration>,
    pub all_sources_lost_after: Duration,
    pub device_poll_every: Duration,
    pub sync_point_every: Duration,
    /// Close sources after being paused this long (OS mic indicator goes off).
    pub pause_keep_sources: Duration,
    pub after_wake: AfterWake,
    pub wake_answer_timeout: Duration,
}

impl SessionConfig {
    /// Defaults from docs/plan/07-video-reliability.md.
    pub fn new(
        recording_id: impl Into<String>,
        media_dir: impl Into<PathBuf>,
        lock_path: impl Into<PathBuf>,
    ) -> Self {
        Self {
            recording_id: recording_id.into(),
            request_id: None,
            kind: RecordingKind::Audio,
            media_dir: media_dir.into(),
            lock_path: lock_path.into(),
            sample_rate: 16_000,
            wav_format: WavFormat::F32,
            flush: FlushPolicy::default(),
            files: real_files(),
            disk: DiskGuardConfig::audio(),
            free_space: system_free_space(),
            extra_bytes_per_sec: 0,
            arm_timeout: Duration::from_secs(5),
            stall_after: Duration::from_millis(500),
            retry_delays: vec![Duration::from_millis(250), Duration::from_secs(1), Duration::from_secs(2)],
            all_sources_lost_after: Duration::from_secs(30),
            device_poll_every: Duration::from_secs(1),
            sync_point_every: Duration::from_secs(10),
            pause_keep_sources: Duration::from_secs(300),
            after_wake: AfterWake::Ask,
            wake_answer_timeout: Duration::from_secs(600),
        }
    }

    pub fn track_path(&self, kind: TrackKind) -> PathBuf {
        self.media_dir.join(format!("{}-{}.wav", self.recording_id, kind.as_str()))
    }

    pub fn manifest_path(&self) -> PathBuf {
        SessionManifest::path_in(&self.media_dir, &self.recording_id)
    }
}

/// Things the host should show or persist (drained with [`RecordingSession::take_notices`]).
#[derive(Debug, Clone, PartialEq)]
pub enum SessionNotice {
    State {
        state: RecordingState,
        reason: Option<StopReason>,
    },
    /// Also appended to `session.json` (`track_events`).
    Event(TrackEvent),
    TrackStatus {
        track: TrackKind,
        status: TrackStatus,
        device: Option<String>,
    },
    Level {
        track: TrackKind,
        warning: LevelWarning,
    },
    DiskLow {
        free_bytes: u64,
        remaining: Duration,
    },
    Error {
        code: &'static str,
        message: String,
    },
}

/// Why a session went back to Idle without recording (arming failed or was
/// cancelled). See [`RecordingSession::aborted`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionAbort {
    /// Stable code: `E_ARM_TIMEOUT`, `E_SOURCE`, `E_IO`, ... or `E_CANCELLED`.
    pub code: &'static str,
    pub message: String,
}

/// Result of a finished session.
#[derive(Debug, Clone, PartialEq)]
pub struct FinishedRecording {
    pub state: RecordingState,
    pub stop_reason: StopReason,
    pub tracks: Vec<FinishedTrack>,
    /// Recorded time without pauses.
    pub duration: Duration,
    pub manifest_path: PathBuf,
}

#[derive(Default)]
struct Shared {
    buf: Vec<f32>,
    events: Vec<SourceEvent>,
    last_cb_ns: u64,
    generation: u64,
}

struct Lost {
    attempts: usize,
    next_try_ns: u64,
}

struct TrackRt {
    spec: TrackSpec,
    shared: Arc<Mutex<Shared>>,
    stream: Option<Box<dyn AudioStream>>,
    device: Option<AudioDevice>,
    writer: Option<Box<dyn AudioTrackWriter>>,
    level: LevelMonitor,
    status: TrackStatus,
    lost: Option<Lost>,
    got_data: bool,
    /// Silence is being filled in for an idle source ([`IdlePolicy::FillSilence`]).
    filling: bool,
    start_offset_ns: u64,
    last_sync_ns: u64,
}

pub struct RecordingSession {
    cfg: SessionConfig,
    clock: Arc<dyn RecordingClock>,
    state: RecordingState,
    tracks: Vec<TrackRt>,
    external: Vec<Box<dyn TrackWriter>>,
    lock: Option<RecordingLock>,
    disk: DiskGuard,
    watchers: Vec<DeviceWatcher>,
    manifest: SessionManifest,
    notices: Vec<SessionNotice>,
    arm_started_ns: u64,
    t0_ns: Option<u64>,
    paused_at_ns: Option<u64>,
    paused_ns: u64,
    paused_by_sleep: bool,
    wake_deadline_ns: Option<u64>,
    sources_closed_for_pause: bool,
    last_device_poll_ns: u64,
    all_lost_since_ns: Option<u64>,
    pending_stop: Option<StopReason>,
    finished: Option<FinishedRecording>,
    aborted: Option<SessionAbort>,
}

fn ns(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

impl RecordingSession {
    pub fn new(
        cfg: SessionConfig,
        tracks: Vec<TrackSpec>,
        clock: Arc<dyn RecordingClock>,
    ) -> CaptureResult<Self> {
        if tracks.is_empty() {
            return Err(CaptureError::Config("a session needs at least one track".into()));
        }
        if cfg.sample_rate == 0 {
            return Err(CaptureError::Config("sample rate must be > 0".into()));
        }
        for (i, t) in tracks.iter().enumerate() {
            if !t.kind.is_audio() {
                return Err(CaptureError::Config(format!("{} is not an audio track", t.kind)));
            }
            if tracks[..i].iter().any(|o| o.kind == t.kind) {
                return Err(CaptureError::Config(format!("duplicate track {}", t.kind)));
            }
        }
        let disk = DiskGuard::new(cfg.media_dir.clone(), cfg.disk, cfg.free_space.clone());
        let manifest = SessionManifest {
            version: MANIFEST_VERSION,
            recording_id: cfg.recording_id.clone(),
            request_id: cfg.request_id.clone(),
            kind: cfg.kind,
            state: RecordingState::Idle,
            created_at_ms: now_ms(),
            updated_at_ms: now_ms(),
            t0_clock_ns: None,
            paused_ns: 0,
            stop_reason: None,
            error_code: None,
            recovered: false,
            tracks: tracks
                .iter()
                .map(|t| ManifestTrack {
                    kind: t.kind,
                    path: cfg.track_path(t.kind),
                    source: t.source_id.clone(),
                    device_id: None,
                    device_name: None,
                    status: TrackStatus::Active,
                    start_offset_ns: 0,
                    sample_rate: Some(cfg.sample_rate),
                    wav_format: Some(cfg.wav_format),
                    fps: None,
                    finalized: false,
                })
                .collect(),
            events: Vec::new(),
        };
        let tracks = tracks
            .into_iter()
            .map(|spec| TrackRt {
                level: LevelMonitor::new(cfg.sample_rate, spec.level),
                spec,
                shared: Arc::default(),
                stream: None,
                device: None,
                writer: None,
                status: TrackStatus::Active,
                lost: None,
                got_data: false,
                filling: false,
                start_offset_ns: 0,
                last_sync_ns: 0,
            })
            .collect();
        Ok(Self {
            cfg,
            clock,
            state: RecordingState::Idle,
            tracks,
            external: Vec::new(),
            lock: None,
            disk,
            watchers: Vec::new(),
            manifest,
            notices: Vec::new(),
            arm_started_ns: 0,
            t0_ns: None,
            paused_at_ns: None,
            paused_ns: 0,
            paused_by_sleep: false,
            wake_deadline_ns: None,
            sources_closed_for_pause: false,
            last_device_poll_ns: 0,
            all_lost_since_ns: None,
            pending_stop: None,
            finished: None,
            aborted: None,
        })
    }

    /// Add a non-audio track writer (video from `dint-video`). It is synced on
    /// pause/sleep and finalized with the session. Must be called before [`Self::start`].
    pub fn attach_writer(&mut self, writer: Box<dyn TrackWriter>, source_id: &str) -> CaptureResult<()> {
        if self.state != RecordingState::Idle {
            return Err(CaptureError::Config("writers must be attached before start".into()));
        }
        self.manifest.tracks.push(ManifestTrack {
            kind: writer.kind(),
            path: writer.path().with_extension(""),
            source: source_id.into(),
            device_id: None,
            device_name: None,
            status: TrackStatus::Active,
            start_offset_ns: 0,
            sample_rate: None,
            wav_format: None,
            fps: None,
            finalized: false,
        });
        self.external.push(writer);
        Ok(())
    }

    pub fn state(&self) -> RecordingState {
        self.state
    }

    pub fn recording_id(&self) -> &str {
        &self.cfg.recording_id
    }

    pub fn request_id(&self) -> Option<&str> {
        self.cfg.request_id.as_deref()
    }

    pub fn manifest(&self) -> &SessionManifest {
        &self.manifest
    }

    pub fn finished(&self) -> Option<&FinishedRecording> {
        self.finished.as_ref()
    }

    /// Set when the session returned to Idle from Arming without recording
    /// (arm timeout, source/writer failure, or [`Self::cancel`]). Sources are
    /// closed, `.part` files deleted, attached writers dropped, lock released.
    pub fn aborted(&self) -> Option<&SessionAbort> {
        self.aborted.as_ref()
    }

    /// True once the session is over for good: finished (Done/Failed/
    /// Interrupted) or aborted while arming. Hosts polling a started session
    /// should stop on this.
    pub fn has_ended(&self) -> bool {
        self.finished.is_some() || self.aborted.is_some()
    }

    /// Recorded time without pauses (0 before Recording).
    pub fn active_duration(&self) -> Duration {
        Duration::from_nanos(self.active_ns(self.clock.now_ns()))
    }

    pub fn track_status(&self, kind: TrackKind) -> Option<TrackStatus> {
        self.tracks.iter().find(|t| t.spec.kind == kind).map(|t| t.status)
    }

    pub fn track_device(&self, kind: TrackKind) -> Option<&AudioDevice> {
        self.tracks.iter().find(|t| t.spec.kind == kind).and_then(|t| t.device.as_ref())
    }

    /// Samples written so far per track.
    pub fn track_samples(&self, kind: TrackKind) -> Option<u64> {
        self.tracks.iter().find(|t| t.spec.kind == kind).and_then(|t| t.writer.as_ref()).map(|w| w.samples())
    }

    /// Meter values per track (preflight meter in Arming, live meter after).
    pub fn levels(&self) -> Vec<(TrackKind, LevelReading)> {
        self.tracks.iter().map(|t| (t.spec.kind, t.level.reading())).collect()
    }

    pub fn take_notices(&mut self) -> Vec<SessionNotice> {
        std::mem::take(&mut self.notices)
    }

    fn active_ns(&self, now: u64) -> u64 {
        let Some(t0) = self.t0_ns else { return 0 };
        let paused_now = self.paused_at_ns.map_or(0, |p| now.saturating_sub(p));
        now.saturating_sub(t0).saturating_sub(self.paused_ns).saturating_sub(paused_now)
    }

    fn rel_ns(&self, now: u64) -> u64 {
        self.t0_ns.map_or(0, |t0| now.saturating_sub(t0))
    }

    fn apply(&mut self, event: RecordingEvent) -> CaptureResult<()> {
        let next = dint_core::transition(self.state, event)?;
        self.state = next;
        self.manifest.state = next;
        let reason = match event {
            RecordingEvent::Stop(r) => Some(r),
            _ => None,
        };
        if let Some(r) = reason {
            self.manifest.stop_reason = Some(r);
        }
        self.notices.push(SessionNotice::State { state: next, reason });
        if next != RecordingState::Idle {
            self.save_manifest();
        }
        Ok(())
    }

    fn save_manifest(&mut self) {
        self.manifest.updated_at_ms = now_ms();
        self.manifest.t0_clock_ns = self.t0_ns;
        self.manifest.paused_ns = self.paused_ns;
        for t in &self.tracks {
            if let Some(m) = self.manifest.tracks.iter_mut().find(|m| m.kind == t.spec.kind) {
                m.status = t.status;
                m.start_offset_ns = t.start_offset_ns;
                if let Some(d) = &t.device {
                    m.device_id = Some(d.id.clone());
                    m.device_name = Some(d.name.clone());
                }
            }
        }
        if let Err(e) = self.manifest.save(&self.cfg.manifest_path()) {
            tracing::warn!(error = %e, "cannot write session manifest");
            self.notices.push(SessionNotice::Error { code: e.code(), message: e.to_string() });
        }
    }

    fn event(&mut self, track: Option<TrackKind>, kind: TrackEventKind, detail: serde_json::Value) {
        let now = self.clock.now_ns();
        let media_ms = track
            .and_then(|k| self.tracks.iter().find(|t| t.spec.kind == k))
            .and_then(|t| t.writer.as_ref())
            .map(|w| w.media_ns() / 1_000_000);
        let ev = TrackEvent { track, clock_ns: self.rel_ns(now), media_ms, kind, detail };
        self.manifest.events.push(ev.clone());
        self.notices.push(SessionNotice::Event(ev));
        self.save_manifest();
    }

    fn set_status(&mut self, i: usize, status: TrackStatus) {
        let t = &mut self.tracks[i];
        if t.status != status {
            t.status = status;
            self.notices.push(SessionNotice::TrackStatus {
                track: t.spec.kind,
                status,
                device: t.device.as_ref().map(|d| d.name.clone()),
            });
        }
    }

    /// Open the source of track `i` on `device` (`None` = its preferred device or default).
    fn open_track(&mut self, i: usize, device: Option<String>) -> dint_plugin::Result<()> {
        let now = self.clock.now_ns();
        let rate = self.cfg.sample_rate;
        let t = &mut self.tracks[i];
        t.stream = None;
        let generation = {
            let mut sh = t.shared.lock().unwrap();
            sh.generation += 1;
            sh.buf.clear();
            sh.events.clear();
            sh.last_cb_ns = now;
            sh.generation
        };
        let wanted = match device {
            Some(d) => Some(d),
            None => {
                let devices = t.spec.source.devices().unwrap_or_default();
                choose_device(&devices, t.spec.device_id.as_deref(), t.spec.device_name.as_deref())
                    .map(|d| d.id.clone())
                    .or_else(|| t.spec.device_id.clone())
            }
        };
        let (sh_a, sh_b) = (t.shared.clone(), t.shared.clone());
        let clock = self.clock.clone();
        let opened = t.spec.source.open(
            wanted.as_deref(),
            rate,
            Box::new(move |s: &[f32]| {
                let mut sh = sh_a.lock().unwrap();
                if sh.generation == generation {
                    sh.buf.extend_from_slice(s);
                    sh.last_cb_ns = clock.now_ns();
                }
            }),
            Box::new(move |e: SourceEvent| {
                let mut sh = sh_b.lock().unwrap();
                if sh.generation == generation {
                    sh.events.push(e);
                }
            }),
        )?;
        t.stream = Some(opened.stream);
        t.device = opened
            .device
            .or_else(|| wanted.map(|id| AudioDevice { name: id.clone(), id, is_default: false }));
        Ok(())
    }

    fn close_track(&mut self, i: usize) {
        let t = &mut self.tracks[i];
        t.shared.lock().unwrap().generation += 1;
        if let Some(s) = t.stream.take()
            && let Err(e) = s.stop()
        {
            tracing::debug!(track = %t.spec.kind, "stopping source: {e}");
        }
    }

    /// Idle → Arming: lock, disk preflight, manifest, open sources.
    pub fn start(&mut self) -> CaptureResult<()> {
        if self.state != RecordingState::Idle {
            return Err(dint_core::TransitionError { state: self.state, event: RecordingEvent::Start }.into());
        }
        std::fs::create_dir_all(&self.cfg.media_dir)?;
        let lock = RecordingLock::acquire(
            &self.cfg.lock_path,
            LockHolder {
                pid: std::process::id(),
                recording_id: self.cfg.recording_id.clone(),
                request_id: self.cfg.request_id.clone(),
                started_at_ms: now_ms(),
            },
        )?;
        let rate = self.bytes_per_sec();
        let pre = self.disk.preflight(rate)?;
        if let DiskStatus::Stop { free_bytes, needed_bytes } = pre.status {
            return Err(CaptureError::DiskFull { free_bytes, needed_bytes });
        }
        self.lock = Some(lock);
        self.arm_started_ns = self.clock.now_ns();
        self.apply(RecordingEvent::Start)?;
        self.watchers = self
            .tracks
            .iter()
            .map(|t| DeviceWatcher::new(t.spec.source.devices().unwrap_or_default()))
            .collect();
        self.last_device_poll_ns = self.arm_started_ns;
        for i in 0..self.tracks.len() {
            if let Err(e) = self.open_track(i, None) {
                if self.tracks[i].spec.required {
                    let err = CaptureError::from(e);
                    self.abort_arming(&err);
                    return Err(err);
                }
                tracing::warn!(track = %self.tracks[i].spec.kind, "optional source failed: {e}");
                self.set_status(i, TrackStatus::Failed);
                self.notices.push(SessionNotice::Error { code: "E_SOURCE", message: e.to_string() });
            }
        }
        Ok(())
    }

    fn abort_arming(&mut self, err: &CaptureError) {
        self.teardown_arming();
        let _ = self.apply(RecordingEvent::ArmFailed);
        self.discard_files();
        self.lock = None;
        let abort = SessionAbort { code: err.code(), message: err.to_string() };
        self.notices.push(SessionNotice::Error { code: abort.code, message: abort.message.clone() });
        self.aborted = Some(abort);
    }

    /// Close sources and drop attached (video) writers so nothing keeps
    /// recording into files that are about to be discarded.
    fn teardown_arming(&mut self) {
        for i in 0..self.tracks.len() {
            self.close_track(i);
            self.tracks[i].writer = None;
        }
        drop(std::mem::take(&mut self.external));
    }

    /// Cancel while arming (nothing recorded, nothing left on disk).
    pub fn cancel(&mut self) -> CaptureResult<()> {
        dint_core::transition(self.state, RecordingEvent::Cancel)?;
        self.teardown_arming();
        self.apply(RecordingEvent::Cancel)?;
        self.discard_files();
        self.lock = None;
        self.aborted = Some(SessionAbort { code: "E_CANCELLED", message: "recording cancelled".into() });
        Ok(())
    }

    fn discard_files(&mut self) {
        for t in &self.manifest.tracks {
            let _ = std::fs::remove_file(part_path(&t.path));
        }
        let _ = std::fs::remove_file(self.cfg.manifest_path());
    }

    fn bytes_per_sec(&self) -> u64 {
        let audio = u64::from(self.cfg.sample_rate) * u64::from(self.cfg.wav_format.bytes_per_sample());
        audio * self.tracks.len() as u64 + self.cfg.extra_bytes_per_sec
    }

    fn begin_recording(&mut self) -> CaptureResult<()> {
        let now = self.clock.now_ns();
        for i in 0..self.tracks.len() {
            if self.tracks[i].status == TrackStatus::Failed {
                continue;
            }
            let kind = self.tracks[i].spec.kind;
            let w = WavTrackWriter::create(
                kind,
                self.cfg.track_path(kind),
                self.cfg.sample_rate,
                self.cfg.wav_format,
                self.cfg.flush,
                &self.cfg.files,
            );
            match w {
                Ok(w) => self.tracks[i].writer = Some(Box::new(w)),
                Err(e) => {
                    let err = CaptureError::from(e);
                    self.abort_arming(&err);
                    return Err(err);
                }
            }
            let t = &mut self.tracks[i];
            t.shared.lock().unwrap().buf.clear();
            t.last_sync_ns = now;
        }
        self.t0_ns = Some(now);
        self.apply(RecordingEvent::Armed)?;
        Ok(())
    }

    /// User pause. Nothing is recorded while paused.
    pub fn pause(&mut self) -> CaptureResult<()> {
        self.pause_inner(RecordingEvent::Pause)
    }

    fn pause_inner(&mut self, ev: RecordingEvent) -> CaptureResult<()> {
        let next = dint_core::transition(self.state, ev)?;
        let was_recording = self.state == RecordingState::Recording;
        if was_recording {
            // Keep what already arrived, then stop accepting.
            self.drain_all();
            self.paused_at_ns = Some(self.clock.now_ns());
            for w in &mut self.external {
                w.pause();
            }
        }
        let sync_err = self.sync_writers().err();
        self.apply(ev)?;
        debug_assert_eq!(self.state, next);
        if was_recording {
            self.event(
                None,
                TrackEventKind::Pause,
                json!({ "reason": if ev == RecordingEvent::Sleep { "sleep" } else { "user" } }),
            );
        }
        if let Some(e) = sync_err {
            self.notices.push(SessionNotice::Error { code: "E_IO", message: format!("sync on pause: {e}") });
        }
        Ok(())
    }

    /// Resume after a pause; closed sources are re-opened (Arming check per source).
    pub fn resume(&mut self) -> CaptureResult<()> {
        dint_core::transition(self.state, RecordingEvent::Resume)?;
        let now = self.clock.now_ns();
        if let Some(p) = self.paused_at_ns.take() {
            self.paused_ns += now.saturating_sub(p);
        }
        self.paused_by_sleep = false;
        self.wake_deadline_ns = None;
        for i in 0..self.tracks.len() {
            let t = &mut self.tracks[i];
            {
                let mut sh = t.shared.lock().unwrap();
                sh.buf.clear();
                sh.last_cb_ns = now;
            }
            if t.status == TrackStatus::Failed || t.writer.is_none() {
                continue;
            }
            if t.stream.is_none() && t.lost.is_none() {
                let dev = t.device.as_ref().map(|d| d.id.clone());
                if let Err(e) = self.open_track(i, dev) {
                    tracing::warn!(track = %self.tracks[i].spec.kind, "re-open after pause failed: {e}");
                    self.mark_lost(i, &format!("re-open failed: {e}"));
                }
            }
        }
        self.sources_closed_for_pause = false;
        for w in &mut self.external {
            w.resume();
        }
        self.apply(RecordingEvent::Resume)?;
        self.event(None, TrackEventKind::Resume, json!({}));
        Ok(())
    }

    /// Sleep/wake from the host's power watcher.
    pub fn on_power(&mut self, ev: PowerEvent) -> CaptureResult<()> {
        match ev {
            PowerEvent::WillSleep => {
                if !matches!(self.state, RecordingState::Recording | RecordingState::Paused) {
                    return Ok(());
                }
                if self.state == RecordingState::Recording {
                    self.paused_by_sleep = true;
                    self.pause_inner(RecordingEvent::Sleep)?;
                } else {
                    let r = self.sync_writers();
                    self.apply(RecordingEvent::Sleep)?;
                    r?;
                }
                self.event(None, TrackEventKind::Sleep, json!({}));
            }
            PowerEvent::DidWake => {
                if self.state != RecordingState::Paused {
                    return Ok(());
                }
                self.event(None, TrackEventKind::Wake, json!({}));
                if !self.paused_by_sleep {
                    return Ok(());
                }
                match self.cfg.after_wake {
                    AfterWake::Resume => self.resume()?,
                    AfterWake::Finalize => {
                        self.stop(StopReason::Sleep)?;
                    }
                    AfterWake::Ask => {
                        self.wake_deadline_ns = Some(self.clock.now_ns() + ns(self.cfg.wake_answer_timeout));
                    }
                }
            }
        }
        Ok(())
    }

    fn sync_writers(&mut self) -> std::io::Result<()> {
        let mut first_err = None;
        for t in &mut self.tracks {
            if let Some(w) = t.writer.as_mut()
                && let Err(e) = w.sync()
            {
                first_err.get_or_insert(e);
            }
        }
        for w in &mut self.external {
            if let Err(e) = w.sync() {
                first_err.get_or_insert(e);
            }
        }
        first_err.map_or(Ok(()), Err)
    }

    /// Move buffered samples of every track into its writer.
    fn drain_all(&mut self) {
        for i in 0..self.tracks.len() {
            self.drain_track(i);
        }
    }

    fn drain_track(&mut self, i: usize) {
        let samples = std::mem::take(&mut self.tracks[i].shared.lock().unwrap().buf);
        if samples.is_empty() {
            return;
        }
        let kind = self.tracks[i].spec.kind;
        let warnings = self.tracks[i].level.push(&samples);
        for w in warnings {
            self.notices.push(SessionNotice::Level { track: kind, warning: w });
            let (k, d) = match w {
                LevelWarning::Silence { secs, rms_dbfs } => {
                    (Some(TrackEventKind::Silence), json!({ "secs": secs, "rms_dbfs": rms_dbfs }))
                }
                LevelWarning::DigitalSilence { secs } => {
                    (Some(TrackEventKind::Silence), json!({ "secs": secs, "digital_zero": true }))
                }
                LevelWarning::Clipping { fraction } => {
                    (Some(TrackEventKind::Clipping), json!({ "fraction": fraction }))
                }
                LevelWarning::SoundResumed => (None, json!({})),
            };
            if let Some(k) = k
                && self.t0_ns.is_some()
            {
                self.event(Some(kind), k, d);
            }
        }
        if self.tracks[i].writer.is_none() {
            self.tracks[i].got_data = true;
            return;
        }
        if std::mem::take(&mut self.tracks[i].filling) && self.state == RecordingState::Recording {
            // First audio after an idle stretch: it covers the time just
            // before now, so place it there (fill up to now − its length).
            let now = self.clock.now_ns();
            let len_ns = samples.len() as u64 * 1_000_000_000 / u64::from(self.cfg.sample_rate);
            let target = self.active_ns(now).saturating_sub(len_ns);
            self.pad_to(i, target);
        }
        let Some(w) = self.tracks[i].writer.as_mut() else { return };
        if let Err(e) = w.write_samples(&samples) {
            self.write_failed(i, e);
        }
    }

    fn write_failed(&mut self, i: usize, e: std::io::Error) {
        let kind = self.tracks[i].spec.kind;
        let disk_full = is_disk_full(&e);
        tracing::error!(track = %kind, error = %e, "track write failed");
        self.notices.push(SessionNotice::Error {
            code: if disk_full { "E_DISK_FULL" } else { "E_WRITE" },
            message: format!("{kind}: {e}"),
        });
        if disk_full {
            self.pending_stop = Some(StopReason::DiskFull);
        } else {
            self.close_track(i);
            self.set_status(i, TrackStatus::Failed);
            if self.tracks.iter().all(|t| t.status == TrackStatus::Failed) {
                self.pending_stop = Some(StopReason::Error);
            }
        }
    }

    fn pad_to(&mut self, i: usize, active_ns: u64) {
        let rate = u64::from(self.cfg.sample_rate);
        let t = &mut self.tracks[i];
        let Some(w) = t.writer.as_mut() else { return };
        let expected = (u128::from(active_ns.saturating_sub(t.start_offset_ns)) * u128::from(rate)
            / 1_000_000_000) as u64;
        let have = w.samples();
        if expected > have
            && let Err(e) = w.write_silence(expected - have)
        {
            self.write_failed(i, e);
        }
    }

    fn mark_lost(&mut self, i: usize, reason: &str) {
        let now = self.clock.now_ns();
        self.close_track(i);
        let delay = self.cfg.retry_delays.first().copied().unwrap_or(Duration::from_secs(1));
        self.tracks[i].lost = Some(Lost { attempts: 0, next_try_ns: now + ns(delay) });
        self.set_status(i, TrackStatus::Degraded);
        let kind = self.tracks[i].spec.kind;
        let dev = self.tracks[i].device.as_ref().map(|d| d.id.clone());
        self.event(Some(kind), TrackEventKind::GapStart, json!({ "reason": reason, "device": dev }));
    }

    fn handle_source_events(&mut self, i: usize) {
        let events = std::mem::take(&mut self.tracks[i].shared.lock().unwrap().events);
        let kind = self.tracks[i].spec.kind;
        for ev in events {
            match ev {
                SourceEvent::PermissionRevoked => {
                    self.close_track(i);
                    self.set_status(i, TrackStatus::Failed);
                    self.event(Some(kind), TrackEventKind::PermissionRevoked, json!({}));
                }
                SourceEvent::FormatChanged { from_rate, to_rate } => {
                    self.event(
                        Some(kind),
                        TrackEventKind::DeviceSwitch,
                        json!({ "format_changed": { "from_rate": from_rate, "to_rate": to_rate } }),
                    );
                }
                SourceEvent::Recovered => {}
                SourceEvent::DeviceLost { reason } | SourceEvent::StreamError { message: reason } => {
                    if self.tracks[i].lost.is_none() && self.tracks[i].status != TrackStatus::Failed {
                        self.mark_lost(i, &reason);
                    }
                }
                SourceEvent::Stalled => {
                    if self.tracks[i].lost.is_none() && self.tracks[i].status != TrackStatus::Failed {
                        self.mark_lost(i, "stalled");
                    }
                }
            }
        }
    }

    fn try_recover(&mut self, i: usize, now: u64) {
        let Some(lost) = self.tracks[i].lost.as_ref() else { return };
        if now < lost.next_try_ns {
            return;
        }
        let attempts = lost.attempts + 1;
        let retries = self.cfg.retry_delays.len();
        let last_dev = self.tracks[i].device.as_ref().map(|d| d.id.clone());
        // First the same device, then the policy: preferred (id, name) → default.
        let target = if attempts <= retries {
            last_dev.clone()
        } else {
            let devices = self.tracks[i].spec.source.devices().unwrap_or_default();
            let s = &self.tracks[i].spec;
            choose_device(&devices, s.device_id.as_deref(), s.device_name.as_deref()).map(|d| d.id.clone())
        };
        let result = match target.clone() {
            Some(d) => self.open_track(i, Some(d)),
            None => Err(dint_plugin::PluginError::Failed("no input device".into())),
        };
        match result {
            Ok(()) => {
                let active = self.active_ns(now);
                self.pad_to(i, active);
                self.tracks[i].lost = None;
                self.set_status(i, TrackStatus::Active);
                let kind = self.tracks[i].spec.kind;
                let new_dev = self.tracks[i].device.clone();
                if new_dev.as_ref().map(|d| &d.id) != last_dev.as_ref() {
                    self.event(
                        Some(kind),
                        TrackEventKind::DeviceSwitch,
                        json!({ "from": last_dev, "to": new_dev.as_ref().map(|d| &d.id), "to_name": new_dev.as_ref().map(|d| &d.name) }),
                    );
                }
                self.event(Some(kind), TrackEventKind::GapEnd, json!({ "attempts": attempts }));
            }
            Err(e) => {
                // Delay before the next attempt: the configured back-off for the
                // same device, none before the first switch, then the last delay.
                let delay = if attempts == retries {
                    Duration::ZERO
                } else {
                    self.cfg
                        .retry_delays
                        .get(attempts)
                        .or(self.cfg.retry_delays.last())
                        .copied()
                        .unwrap_or(Duration::from_secs(2))
                };
                tracing::debug!(track = %self.tracks[i].spec.kind, attempts, "re-open failed: {e}");
                if let Some(l) = self.tracks[i].lost.as_mut() {
                    l.attempts = attempts;
                    l.next_try_ns = now + ns(delay);
                }
            }
        }
    }

    fn poll_devices(&mut self, now: u64) {
        if now.saturating_sub(self.last_device_poll_ns) < ns(self.cfg.device_poll_every) {
            return;
        }
        self.last_device_poll_ns = now;
        for i in 0..self.tracks.len() {
            let Ok(list) = self.tracks[i].spec.source.devices() else { continue };
            let Some(w) = self.watchers.get_mut(i) else { continue };
            let changes = w.update(list);
            if changes.is_empty() {
                continue;
            }
            tracing::info!(track = %self.tracks[i].spec.kind, ?changes, "input devices changed");
            let t = &self.tracks[i];
            let current_gone =
                t.stream.is_some() && t.device.as_ref().is_some_and(|d| !self.watchers[i].contains(&d.id));
            if current_gone && t.lost.is_none() {
                self.mark_lost(i, "device removed");
            }
        }
    }

    /// Advance the session: move audio to disk, run the watchdog, retries,
    /// device polling, disk checks and timeouts. Call every ~100 ms.
    pub fn tick(&mut self) -> CaptureResult<()> {
        let now = self.clock.now_ns();
        match self.state {
            RecordingState::Arming => self.tick_arming(now),
            RecordingState::Recording => self.tick_recording(now),
            RecordingState::Paused => self.tick_paused(now),
            _ => Ok(()),
        }
    }

    fn tick_arming(&mut self, now: u64) -> CaptureResult<()> {
        for i in 0..self.tracks.len() {
            self.handle_source_events(i);
            // Preflight meter only: nothing is written before t0.
            self.drain_track(i);
        }
        let ready = self.tracks.iter().all(|t| !t.spec.required || t.got_data);
        if ready && self.tracks.iter().any(|t| t.got_data) {
            return self.begin_recording();
        }
        if now.saturating_sub(self.arm_started_ns) >= ns(self.cfg.arm_timeout) {
            let missing: Vec<_> =
                self.tracks.iter().filter(|t| t.spec.required && !t.got_data).map(|t| t.spec.kind).collect();
            let err = CaptureError::ArmTimeout(missing);
            self.abort_arming(&err);
            return Err(err);
        }
        Ok(())
    }

    fn tick_recording(&mut self, now: u64) -> CaptureResult<()> {
        let active = self.active_ns(now);
        let stall = ns(self.cfg.stall_after);
        for i in 0..self.tracks.len() {
            self.handle_source_events(i);
            self.drain_track(i);
            let t = &self.tracks[i];
            if t.status == TrackStatus::Failed {
                continue;
            }
            if t.stream.is_some() && t.lost.is_none() {
                let last = t.shared.lock().unwrap().last_cb_ns;
                let idle = now.saturating_sub(last);
                match t.spec.idle {
                    IdlePolicy::Watchdog if idle > stall => self.mark_lost(i, "stalled"),
                    // Nothing to hear: keep the timeline with silence so this
                    // file stays as long as the clock (and the mic track).
                    IdlePolicy::FillSilence { after } if idle > ns(after) => {
                        self.tracks[i].filling = true;
                        self.pad_to(i, active);
                    }
                    _ => {}
                }
            }
            if self.tracks[i].lost.is_some() {
                self.pad_to(i, active);
                self.try_recover(i, now);
            }
            // Sync point: (media time, clock time).
            let t = &self.tracks[i];
            if now.saturating_sub(t.last_sync_ns) >= ns(self.cfg.sync_point_every)
                && let Some(w) = t.writer.as_ref()
            {
                let (kind, media_ns) = (t.spec.kind, w.media_ns());
                self.tracks[i].last_sync_ns = now;
                self.event(
                    Some(kind),
                    TrackEventKind::Sync,
                    json!({ "media_ns": media_ns, "active_ns": active }),
                );
            }
        }
        self.poll_devices(now);

        // All sources lost for too long → finalize.
        let any_live = self.tracks.iter().any(|t| t.status == TrackStatus::Active);
        if any_live {
            self.all_lost_since_ns = None;
        } else {
            let since = *self.all_lost_since_ns.get_or_insert(now);
            if now.saturating_sub(since) >= ns(self.cfg.all_sources_lost_after) {
                self.pending_stop.get_or_insert(StopReason::AllSourcesLost);
            }
        }

        if let Some(r) = self.disk.poll(now, self.bytes_per_sec()) {
            match r {
                Ok(DiskStatus::Stop { free_bytes, needed_bytes }) => {
                    self.notices.push(SessionNotice::Error {
                        code: "E_DISK_LOW",
                        message: format!("{free_bytes} bytes free, need {needed_bytes}"),
                    });
                    self.pending_stop.get_or_insert(StopReason::DiskFull);
                }
                Ok(DiskStatus::Low { free_bytes, remaining }) => {
                    self.notices.push(SessionNotice::DiskLow { free_bytes, remaining });
                }
                Ok(DiskStatus::Ok { .. }) => {}
                Err(e) => {
                    // Volume gone (external disk unplugged) or unreadable.
                    self.notices.push(SessionNotice::Error { code: "E_DISK", message: e.to_string() });
                }
            }
        }

        if let Some(reason) = self.pending_stop.take() {
            self.stop(reason)?;
        }
        Ok(())
    }

    fn tick_paused(&mut self, now: u64) -> CaptureResult<()> {
        for t in &self.tracks {
            let mut sh = t.shared.lock().unwrap();
            sh.buf.clear();
            sh.last_cb_ns = now;
        }
        if !self.sources_closed_for_pause
            && self.paused_at_ns.is_some_and(|p| now.saturating_sub(p) >= ns(self.cfg.pause_keep_sources))
        {
            for i in 0..self.tracks.len() {
                self.close_track(i);
            }
            self.sources_closed_for_pause = true;
        }
        if self.wake_deadline_ns.is_some_and(|d| now >= d) {
            self.wake_deadline_ns = None;
            self.stop(StopReason::Sleep)?;
        }
        Ok(())
    }

    /// Recording/Paused → Finalizing → Done/Failed. Closes sources, writes the
    /// remaining audio, pads tracks to the same length and renames the files.
    /// While arming this cancels instead.
    pub fn stop(&mut self, reason: StopReason) -> CaptureResult<FinishedRecording> {
        if self.state == RecordingState::Arming {
            self.cancel()?;
            return Ok(FinishedRecording {
                state: RecordingState::Idle,
                stop_reason: reason,
                tracks: Vec::new(),
                duration: Duration::ZERO,
                manifest_path: self.cfg.manifest_path(),
            });
        }
        if let Some(f) = &self.finished
            && self.state.is_terminal()
        {
            return Ok(f.clone());
        }
        dint_core::transition(self.state, RecordingEvent::Stop(reason))?;
        let now = self.clock.now_ns();
        let was_recording = self.state == RecordingState::Recording;
        for i in 0..self.tracks.len() {
            self.close_track(i);
        }
        if was_recording {
            self.drain_all();
        }
        if let Some(p) = self.paused_at_ns.take() {
            self.paused_ns += now.saturating_sub(p);
        }
        let active = self.active_ns(now);
        if reason != StopReason::DiskFull {
            for i in 0..self.tracks.len() {
                if self.tracks[i].status != TrackStatus::Failed {
                    self.pad_to(i, active);
                }
            }
        }
        self.apply(RecordingEvent::Stop(reason))?;

        let mut finished = Vec::new();
        let mut errors = Vec::new();
        for i in 0..self.tracks.len() {
            let Some(w) = self.tracks[i].writer.take() else { continue };
            match w.finalize() {
                Ok(f) => {
                    if let Some(m) = self.manifest.tracks.iter_mut().find(|m| m.kind == f.kind) {
                        m.finalized = true;
                    }
                    if self.tracks[i].status == TrackStatus::Active {
                        self.tracks[i].status = TrackStatus::Ended;
                    }
                    finished.push(f);
                }
                Err(e) => errors.push(format!("{}: {e}", self.tracks[i].spec.kind)),
            }
        }
        for w in std::mem::take(&mut self.external) {
            let kind = w.kind();
            match w.finalize() {
                Ok(f) => {
                    if let Some(m) = self.manifest.tracks.iter_mut().find(|m| m.kind == kind) {
                        m.finalized = true;
                        m.path = f.path.clone();
                    }
                    finished.push(f);
                }
                Err(e) => errors.push(format!("{kind}: {e}")),
            }
        }
        let ok = errors.is_empty() && !finished.is_empty();
        if !ok {
            self.manifest.error_code =
                Some(if finished.is_empty() { "E_NO_TRACKS" } else { "E_FINALIZE" }.into());
            for e in &errors {
                self.notices.push(SessionNotice::Error { code: "E_FINALIZE", message: e.clone() });
            }
        }
        self.apply(if ok { RecordingEvent::Finalized } else { RecordingEvent::FinalizeFailed })?;
        self.lock = None;
        let result = FinishedRecording {
            state: self.state,
            stop_reason: reason,
            tracks: finished,
            duration: Duration::from_nanos(active),
            manifest_path: self.cfg.manifest_path(),
        };
        self.finished = Some(result.clone());
        Ok(result)
    }
}

impl Drop for RecordingSession {
    fn drop(&mut self) {
        // Sources must not outlive the session; files stay as `.part` for recovery.
        for i in 0..self.tracks.len() {
            self.close_track(i);
        }
        if self.state.is_active() {
            let _ = self.sync_writers();
        }
    }
}

/// Session that can be shared between the ticker, the UI and commands.
pub type SharedSession = Arc<Mutex<RecordingSession>>;

/// Ticks a shared session on a background thread until it is no longer
/// active or the handle is dropped.
pub struct Ticker {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Ticker {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub fn spawn_ticker(session: SharedSession, every: Duration) -> std::io::Result<Ticker> {
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = stop.clone();
    let thread = std::thread::Builder::new().name("dint-recording-tick".into()).spawn(move || {
        while !flag.load(std::sync::atomic::Ordering::SeqCst) {
            {
                let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                if let Err(e) = s.tick() {
                    tracing::warn!(code = e.code(), "recording tick: {e}");
                }
                if s.has_ended() || (!s.state().is_active() && s.state() != RecordingState::Idle) {
                    break;
                }
            }
            std::thread::sleep(every);
        }
    })?;
    Ok(Ticker { stop, thread: Some(thread) })
}

/// Outcome of [`Recorder::start`].
#[derive(Clone)]
pub enum StartOutcome {
    Started(SharedSession),
    /// Same `request_id` as the running session: the existing session.
    Existing(SharedSession),
}

impl StartOutcome {
    pub fn session(&self) -> &SharedSession {
        match self {
            Self::Started(s) | Self::Existing(s) => s,
        }
    }
}

/// At most one active session per process, idempotent on `request_id`.
/// (The lock file guards across processes.)
#[derive(Default)]
pub struct Recorder {
    current: Mutex<Option<SharedSession>>,
}

impl Recorder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn current(&self) -> Option<SharedSession> {
        self.current.lock().unwrap().clone()
    }

    /// Start a session built by `build` unless one is active. A start with the
    /// same `request_id` as the active session returns that session.
    pub fn start(
        &self,
        request_id: Option<&str>,
        build: impl FnOnce() -> CaptureResult<RecordingSession>,
    ) -> CaptureResult<StartOutcome> {
        let mut cur = self.current.lock().unwrap();
        if let Some(s) = cur.as_ref() {
            let g = s.lock().unwrap_or_else(|e| e.into_inner());
            if g.state().is_active() {
                if request_id.is_some() && g.request_id() == request_id {
                    return Ok(StartOutcome::Existing(s.clone()));
                }
                return Err(CaptureError::AlreadyRecording {
                    holder: Some(format!("recording {}", g.recording_id())),
                });
            }
        }
        let mut session = build()?;
        session.start()?;
        let shared = Arc::new(Mutex::new(session));
        *cur = Some(shared.clone());
        Ok(StartOutcome::Started(shared))
    }
}
