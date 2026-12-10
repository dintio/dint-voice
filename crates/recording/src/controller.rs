//! [`RecordingController`]: the one lifecycle for meeting, screen and camera
//! recordings.
//!
//! The controller owns a single active slot (one recording per app), the
//! `Starting` reservation that guards it while a start does slow work (open
//! capture, spawn ffmpeg, arm the session), the `RecordingSession` ticker,
//! the status loop, the `recordings` row state and the stop tail
//! (Done/Failed mapping, `finish_recording` with the stop reason, the
//! post-processing thread). Kinds plug in as small adapters:
//!
//! - [`KindAdapter`] builds the session (tracks, attached writers) during
//!   the reservation;
//! - [`ActiveKind`] lives in the slot while recording: status payload,
//!   notices, extra rows, and the post-finish work (mux, insert rows,
//!   transcription).
//!
//! Lock order: slot → (released) → adapter → session. The slot mutex is
//! never held across slow work or while a session/adapter lock is taken,
//! and no lock is held while events go to the sink. [`RecordingController::view`]
//! (start guard, `RecordingControl::notify` from the dictation audio
//! thread, tray) only takes the slot mutex, so it never waits on the status
//! thread, which holds the adapter and session locks while it polls.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use dint_capture::{
    CaptureError, DiskGuardConfig, FinishedRecording, RecordingSession, SessionConfig, SessionNotice,
    SharedSession, Ticker, spawn_ticker,
};
use dint_core::{Id, RecordingClock, RecordingState as CoreState, StopReason};
use dint_store::{Recording, RecordingKind, RecordingState, Store};
use serde_json::Value;

use crate::error::{ErrorKind, RecordingError};

/// Kind of a controller recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Microphone + system audio (`meetings` row, transcription).
    Meeting,
    /// Screen video + microphone.
    Screen,
    /// Webcam video (ffmpeg) + microphone.
    Camera,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Meeting => "meeting",
            Self::Screen => "screen",
            Self::Camera => "camera",
        }
    }

    /// `recordings.kind` of this kind.
    pub fn store_kind(self) -> RecordingKind {
        match self {
            Self::Meeting => RecordingKind::Meeting,
            Self::Screen => RecordingKind::Screen,
            Self::Camera => RecordingKind::Camera,
        }
    }

    /// Video kinds use the video disk guard and min-free setting.
    pub fn is_video(self) -> bool {
        !matches!(self, Self::Meeting)
    }

    /// User-facing text when this kind blocks another start.
    pub fn busy_message(self, requested: Kind) -> String {
        if self == requested {
            match self {
                Self::Meeting => "A meeting is already recording".into(),
                Self::Screen => "A screen recording is already running".into(),
                Self::Camera => "A camera recording is already running".into(),
            }
        } else {
            match self {
                Self::Meeting => "A meeting is recording; stop it first".into(),
                Self::Screen => "A screen recording is running; stop it first".into(),
                Self::Camera => "A camera recording is running; stop it first".into(),
            }
        }
    }
}

/// Coarse phase of the slot, published through [`SessionEvent::Changed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phase {
    /// Reserved: capture opening, session not armed yet.
    Starting,
    /// Session started, waiting for the first audio.
    Arming,
    Recording,
    Paused,
    /// Stopped; the slot is free, post-processing runs in the background.
    Processing,
    /// The slot is free.
    Idle,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Starting | Self::Arming => "arming",
            Self::Recording => "recording",
            Self::Paused => "paused",
            Self::Processing => "processing",
            Self::Idle => "idle",
        }
    }

    fn of(state: CoreState) -> Self {
        match state {
            CoreState::Arming => Self::Arming,
            CoreState::Paused => Self::Paused,
            CoreState::Idle | CoreState::Done | CoreState::Failed | CoreState::Interrupted => Self::Idle,
            CoreState::Recording | CoreState::Finalizing => Self::Recording,
        }
    }
}

/// What the controller tells its host (instead of `app.emit`). `P` is the
/// status payload type, chosen by the host (the app uses its typed status
/// DTOs; tests use JSON).
#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent<P = Value> {
    /// Status payload for the kind's status event (`meeting-status`, …),
    /// built by the kind ([`ActiveKind::status`] / [`ActiveKind::phase_status`]).
    Status { kind: Kind, payload: P },
    /// The slot changed phase (tray, overlay, keep-awake, RecordingControl).
    Changed { kind: Kind, phase: Phase },
    /// Post-processing of a stopped recording finished.
    PostDone { kind: Kind },
}

/// Event sink, like `dint_dictation::StatusCallback`.
pub type EventCallback<P = Value> = Arc<dyn Fn(SessionEvent<P>) + Send + Sync>;

/// Work after a successful stop, run on a background thread (mux, insert
/// rows, transcription). Returns an optional final status payload.
pub type PostWork<P = Value> = Box<dyn FnOnce() -> Option<P> + Send>;

/// Where a recording failed (passed to [`ActiveKind::fail`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailStage {
    /// `RecordingSession::start` failed: nothing recorded, no row exists.
    Start,
    /// Saving the rows failed (session cancelled; the row is marked failed if it exists).
    Persist,
    /// The ticker thread could not start (session cancelled, row failed `E_TICKER`).
    Ticker,
    /// The session aborted while arming (`E_ARM_TIMEOUT`, …) or was aborted by the host.
    Arming,
    /// `RecordingSession::stop` failed.
    Stop,
}

/// Recording settings read from the store at start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSettings {
    pub min_free_mb: u64,
    pub pause_keep_s: u32,
    pub all_lost_s: u32,
    /// `recording.mic_device` (`None` = system default).
    pub mic_device: Option<String>,
}

impl SessionSettings {
    /// Read the recording keys (`video` selects the video min-free key).
    pub fn read(store: &Store, video: bool) -> Self {
        use dint_store::keys;
        let min_free = if video {
            store.get_or_default(&keys::RECORDING_MIN_FREE_MB_VIDEO)
        } else {
            store.get_or_default(&keys::RECORDING_MIN_FREE_MB_AUDIO)
        };
        Self {
            min_free_mb: min_free,
            pause_keep_s: store.get_or_default(&keys::RECORDING_PAUSE_KEEP_SOURCES_S),
            all_lost_s: store.get_or_default(&keys::RECORDING_ALL_SOURCES_LOST_S),
            mic_device: store.get_or_default(&keys::RECORDING_MIC_DEVICE),
        }
    }
}

/// The store operations the controller needs (implemented for
/// `Mutex<Store>`; the app wraps its `AppState`).
pub trait SessionStore: Send + Sync {
    fn settings(&self, video: bool) -> SessionSettings;
    fn start_recording(&self, rec: &Recording) -> Result<(), RecordingError>;
    fn set_recording_state(&self, id: Id<Recording>, state: RecordingState) -> Result<(), String>;
    fn finish_recording(
        &self,
        id: Id<Recording>,
        state: RecordingState,
        reason: Option<StopReason>,
        duration_ms: u64,
        error_code: Option<&str>,
    ) -> Result<(), String>;
}

/// Map a `Store::start_recording` error (`AlreadyRecording` = Busy).
pub fn store_start_error(e: dint_store::Error) -> RecordingError {
    match e {
        dint_store::Error::AlreadyRecording { .. } => {
            RecordingError::busy("Another recording is still active; stop it first")
        }
        other => RecordingError::failed(format!("saving recording: {other}")),
    }
}

/// Access to a real [`Store`]; everything implementing it is a
/// [`SessionStore`] (the app wraps its `AppState`).
pub trait WithStore: Send + Sync {
    fn with_store<R>(&self, f: impl FnOnce(&Store) -> R) -> R;
}

impl WithStore for Mutex<Store> {
    fn with_store<R>(&self, f: impl FnOnce(&Store) -> R) -> R {
        f(&lock(self))
    }
}

impl<T: WithStore> SessionStore for T {
    fn settings(&self, video: bool) -> SessionSettings {
        self.with_store(|s| SessionSettings::read(s, video))
    }
    fn start_recording(&self, rec: &Recording) -> Result<(), RecordingError> {
        self.with_store(|s| s.start_recording(rec).map(|_| ()).map_err(store_start_error))
    }
    fn set_recording_state(&self, id: Id<Recording>, state: RecordingState) -> Result<(), String> {
        self.with_store(|s| s.set_recording_state(id, state).map_err(|e| e.to_string()))
    }
    fn finish_recording(
        &self,
        id: Id<Recording>,
        state: RecordingState,
        reason: Option<StopReason>,
        duration_ms: u64,
        error_code: Option<&str>,
    ) -> Result<(), String> {
        self.with_store(|s| {
            s.finish_recording(id, state, reason, duration_ms, error_code).map_err(|e| e.to_string())
        })
    }
}

/// Static controller settings.
#[derive(Clone)]
pub struct ControllerConfig {
    /// `recordings.device_id` (one active session per device).
    pub device_id: String,
    /// The cross-process `recording.lock`.
    pub lock_path: PathBuf,
    pub tick_every: Duration,
    pub status_every: Duration,
    /// Clock for new sessions (tests pass a `FakeClock`).
    pub clock: Arc<dyn RecordingClock>,
}

impl ControllerConfig {
    pub fn new(device_id: impl Into<String>, lock_path: PathBuf, clock: Arc<dyn RecordingClock>) -> Self {
        Self {
            device_id: device_id.into(),
            lock_path,
            tick_every: Duration::from_millis(100),
            status_every: Duration::from_millis(200),
            clock,
        }
    }
}

/// Base session config (pure; tested): 48 kHz 16-bit mic, the min-free
/// setting (at least 50 MB) and the pause/all-sources-lost timeouts (at
/// least 5 s). Video kinds get the video disk guard (at least 100 MB).
pub fn session_config(
    recording_id: &str,
    media_dir: PathBuf,
    lock_path: PathBuf,
    settings: &SessionSettings,
    video: bool,
) -> SessionConfig {
    let mut cfg = SessionConfig::new(recording_id, media_dir, lock_path);
    cfg.kind = dint_core::RecordingKind::Audio;
    cfg.sample_rate = 48_000;
    cfg.wav_format = dint_capture::WavFormat::I16;
    cfg.disk.min_free_bytes = settings.min_free_mb.max(50) * 1024 * 1024;
    if video {
        cfg.disk = DiskGuardConfig {
            min_free_bytes: settings.min_free_mb.max(100) * 1024 * 1024,
            ..DiskGuardConfig::video()
        };
    }
    cfg.pause_keep_sources = Duration::from_secs(u64::from(settings.pause_keep_s));
    cfg.all_sources_lost_after = Duration::from_secs(u64::from(settings.all_lost_s.max(5)));
    cfg
}

/// What [`KindAdapter::prepare`] gets.
pub struct PrepareCtx {
    pub recording: Id<Recording>,
    /// `recording.uuid()` as text (file names, session id).
    pub recording_id: String,
    pub settings: SessionSettings,
    pub lock_path: PathBuf,
    pub clock: Arc<dyn RecordingClock>,
    video: bool,
}

impl PrepareCtx {
    /// [`session_config`] for this recording.
    pub fn session_config(&self, media_dir: PathBuf) -> SessionConfig {
        session_config(&self.recording_id, media_dir, self.lock_path.clone(), &self.settings, self.video)
    }
}

/// Result of [`KindAdapter::prepare`]: a built (not started) session and the
/// kind's live part.
pub struct Prepared<P = Value> {
    pub session: RecordingSession,
    pub active: Box<dyn ActiveKind<P>>,
}

/// Builds one recording of a kind. Runs during the `Starting` reservation,
/// so it may do slow work.
pub trait KindAdapter<P = Value>: Send {
    fn kind(&self) -> Kind;
    /// Amend the new `recordings` row (e.g. the meeting link).
    fn row(&self, _rec: &mut Recording) {}
    /// Build the session: tracks, attached writers, capture streams. On
    /// error the adapter cleans up what it opened (drop).
    fn prepare(self: Box<Self>, ctx: &PrepareCtx) -> Result<Prepared<P>, RecordingError>;
}

/// The live part of a kind while it records.
pub trait ActiveKind<P = Value>: Send {
    /// Rows written before the `recordings` row (e.g. the `meetings` row it references).
    fn persist_before(&mut self, _rec: &Recording, _s: &RecordingSession) -> Result<(), String> {
        Ok(())
    }
    /// Rows written after the `recordings` row (e.g. track rows).
    fn persist_after(&mut self, _rec: &Recording, _s: &RecordingSession) -> Result<(), String> {
        Ok(())
    }
    /// The recording is live (ticker and status loop run): start extras,
    /// notify. Runs outside every controller lock.
    fn on_started(&mut self, _s: &SharedSession) {}
    /// Notices taken by the status loop (warnings, disk notifications).
    fn on_notices(&mut self, _notices: &[SessionNotice]) {}
    /// Checked every status tick: `Some(reason)` stops the recording (e.g. ffmpeg died).
    fn poll(&mut self, _s: &RecordingSession) -> Option<StopReason> {
        None
    }
    /// Status payload of a running session.
    fn status(&self, s: &RecordingSession) -> P;
    /// Status payload for a phase without a running session
    /// (`arming`, `processing`, `idle`), optionally with an error.
    fn phase_status(&self, phase: Phase, error: Option<&str>) -> P;
    /// `Err(message)` when this kind cannot pause.
    fn check_pause(&self) -> Result<(), String> {
        Ok(())
    }
    /// Called first on stop, before the session stops (stop capture streams,
    /// signal workers).
    fn before_stop(&mut self) {}
    /// Synchronous part after a successful stop (rows that must exist before
    /// the command returns); the returned work runs on a background thread.
    /// `t0_ns` is the session t0 on the recording clock (A/V offsets).
    fn finish(self: Box<Self>, f: &FinishedRecording, t0_ns: Option<u64>) -> Result<PostWork<P>, String>;
    /// The recording failed at `stage` (row already marked failed): clean up
    /// what the kind owns, mark extra rows, tell the user.
    fn fail(self: Box<Self>, stage: FailStage, code: &str, message: &str);
}

/// Returned by a successful start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartInfo {
    pub kind: Kind,
    pub recording: Id<Recording>,
}

/// Snapshot of the slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionView {
    pub kind: Kind,
    pub phase: Phase,
    pub recording: Option<Id<Recording>>,
}

impl SessionView {
    pub fn paused(&self) -> bool {
        self.phase == Phase::Paused
    }
}

/// Result of [`RecordingController::shutdown`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShutdownReport {
    /// The kind that was stopped with [`StopReason::Shutdown`].
    pub stopped: Option<Kind>,
    /// All post-processing finished within the timeout.
    pub drained: bool,
}

/// How a started session is doing, for the status loop (pure; tested).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEnd {
    Running,
    /// Finished on its own (disk full, all sources lost): run the stop path.
    Finished(StopReason),
    /// Back to Idle/Failed without finishing (arming failed): nothing to save.
    Aborted {
        code: &'static str,
        message: String,
    },
}

pub fn session_end(s: &RecordingSession) -> SessionEnd {
    if let Some(f) = s.finished() {
        return SessionEnd::Finished(f.stop_reason);
    }
    if let Some(a) = s.aborted() {
        return SessionEnd::Aborted { code: a.code, message: a.message.clone() };
    }
    match s.state() {
        CoreState::Idle | CoreState::Failed => SessionEnd::Aborted {
            code: "E_STATE",
            message: format!("the recording session ended unexpectedly ({})", s.state().as_str()),
        },
        _ => SessionEnd::Running,
    }
}

/// User-facing message for a failed `session.start()`.
fn start_error(e: &CaptureError) -> RecordingError {
    match e {
        CaptureError::AlreadyRecording { .. } => {
            RecordingError::busy("Another recording (meeting, camera or screen) is running; stop it first")
        }
        _ => RecordingError::failed(format!("{e} ({})", e.code())),
    }
}

/// Row error code of a start that finished after the controller closed.
const E_SHUTDOWN: &str = "E_SHUTDOWN";

type SharedActive<P> = Arc<Mutex<Option<Box<dyn ActiveKind<P>>>>>;

struct Live<P> {
    generation: u64,
    recording: Id<Recording>,
    session: SharedSession,
    active: SharedActive<P>,
    ticker: Option<Ticker>,
    stop_status: Arc<AtomicBool>,
    phase: Phase,
}

enum Slot<P> {
    Starting,
    Active(Box<Live<P>>),
}

struct Entry<P> {
    kind: Kind,
    slot: Slot<P>,
}

struct State<P> {
    entry: Option<Entry<P>>,
    generation: u64,
    pending_posts: usize,
    closed: bool,
}

impl<P> Default for State<P> {
    fn default() -> Self {
        Self { entry: None, generation: 0, pending_posts: 0, closed: false }
    }
}

struct Inner<P> {
    cfg: ControllerConfig,
    store: Arc<dyn SessionStore>,
    state: Mutex<State<P>>,
    changed: Condvar,
    sink: Mutex<Option<EventCallback<P>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The one recording session controller. Cheap to clone. `P` is the
/// status payload type (see [`SessionEvent`]).
pub struct RecordingController<P = Value> {
    inner: Arc<Inner<P>>,
}

impl<P> Clone for RecordingController<P> {
    fn clone(&self) -> Self {
        Self { inner: self.inner.clone() }
    }
}

/// Clears the `Starting` reservation when a start returns early.
struct Reservation<'a, P> {
    inner: &'a Inner<P>,
    kind: Kind,
    armed: bool,
}

impl<P> Drop for Reservation<'_, P> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        {
            let mut st = lock(&self.inner.state);
            if matches!(st.entry, Some(Entry { slot: Slot::Starting, .. })) {
                st.entry = None;
            }
        }
        self.inner.changed.notify_all();
        self.inner.emit(SessionEvent::Changed { kind: self.kind, phase: Phase::Idle });
    }
}

impl<P> Inner<P> {
    fn emit(&self, event: SessionEvent<P>) {
        let sink = lock(&self.sink).clone();
        if let Some(sink) = sink {
            sink(event);
        }
    }

    fn fail_row(&self, id: Id<Recording>, code: &str) {
        if let Err(e) =
            self.store.finish_recording(id, RecordingState::Failed, Some(StopReason::Error), 0, Some(code))
        {
            tracing::warn!(code, "finish_recording: {e}");
        }
    }
}

impl<P: Send + 'static> RecordingController<P> {
    pub fn new(cfg: ControllerConfig, store: Arc<dyn SessionStore>) -> Self {
        Self {
            inner: Arc::new(Inner {
                cfg,
                store,
                state: Mutex::new(State::default()),
                changed: Condvar::new(),
                sink: Mutex::new(None),
            }),
        }
    }

    /// Set the event sink (replaces the previous one).
    pub fn set_sink(&self, sink: EventCallback<P>) {
        *lock(&self.inner.sink) = Some(sink);
    }

    /// Slot snapshot (`None` = idle).
    pub fn view(&self) -> Option<SessionView> {
        let st = lock(&self.inner.state);
        st.entry.as_ref().map(|e| match &e.slot {
            Slot::Starting => SessionView { kind: e.kind, phase: Phase::Starting, recording: None },
            Slot::Active(l) => SessionView { kind: e.kind, phase: l.phase, recording: Some(l.recording) },
        })
    }

    /// True while any recording runs or is starting.
    pub fn is_active(&self) -> bool {
        lock(&self.inner.state).entry.is_some()
    }

    /// Kind of the running (or starting) recording.
    pub fn active_kind(&self) -> Option<Kind> {
        lock(&self.inner.state).entry.as_ref().map(|e| e.kind)
    }

    /// Recording row of the running recording of `kind`.
    pub fn active_recording(&self, kind: Kind) -> Option<Id<Recording>> {
        self.view().filter(|v| v.kind == kind).and_then(|v| v.recording)
    }

    /// Post-processing threads still running.
    pub fn pending_posts(&self) -> usize {
        lock(&self.inner.state).pending_posts
    }

    /// Status payload of `kind`: `Ok(None)` when nothing of that kind runs,
    /// `Err(phase)` while it is only reserved (`Starting`).
    pub fn status(&self, kind: Kind) -> Result<Option<P>, Phase> {
        let (session, active) = {
            let st = lock(&self.inner.state);
            match st.entry.as_ref() {
                Some(Entry { kind: k, slot: Slot::Active(l) }) if *k == kind => {
                    (l.session.clone(), l.active.clone())
                }
                Some(Entry { kind: k, slot: Slot::Starting }) if *k == kind => return Err(Phase::Starting),
                _ => return Ok(None),
            }
        };
        let a = lock(&active);
        let Some(a) = a.as_ref() else { return Ok(None) };
        let s = lock(&session);
        Ok(Some(a.status(&s)))
    }

    /// Start a recording. Refuses (Busy) while any recording runs or starts.
    pub fn start(&self, adapter: Box<dyn KindAdapter<P>>) -> Result<StartInfo, RecordingError> {
        self.start_with(adapter, &|| Ok(()))
    }

    /// [`Self::start`] with a check that runs after the slot is reserved and
    /// before any slow work (e.g. "no dictation is recording"), so the
    /// check and the reservation cannot race with the other side.
    pub fn start_with(
        &self,
        adapter: Box<dyn KindAdapter<P>>,
        precheck: &dyn Fn() -> Result<(), RecordingError>,
    ) -> Result<StartInfo, RecordingError> {
        let inner = &*self.inner;
        let kind = adapter.kind();
        let mut reservation = {
            let mut st = lock(&inner.state);
            if st.closed {
                return Err(RecordingError::new(ErrorKind::Unavailable, "Dint Voice is shutting down"));
            }
            if let Some(e) = st.entry.as_ref() {
                return Err(RecordingError::busy(e.kind.busy_message(kind)));
            }
            st.entry = Some(Entry { kind, slot: Slot::Starting });
            Reservation { inner, kind, armed: true }
        };
        precheck()?;
        inner.emit(SessionEvent::Changed { kind, phase: Phase::Starting });

        let mut rec = Recording::new(kind.store_kind(), inner.cfg.device_id.clone());
        adapter.row(&mut rec);
        if let Some(p) = inner.cfg.lock_path.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        let ctx = PrepareCtx {
            recording: rec.id,
            recording_id: rec.id.uuid().to_string(),
            settings: inner.store.settings(kind.is_video()),
            lock_path: inner.cfg.lock_path.clone(),
            clock: inner.cfg.clock.clone(),
            video: kind.is_video(),
        };
        let Prepared { mut session, mut active } = adapter.prepare(&ctx)?;

        if let Err(e) = session.start() {
            let err = start_error(&e);
            drop(session);
            active.fail(FailStage::Start, e.code(), &err.message);
            return Err(err);
        }
        let persisted = active
            .persist_before(&rec, &session)
            .map_err(RecordingError::failed)
            .and_then(|_| inner.store.start_recording(&rec).map(|_| true))
            .and_then(|row| {
                active.persist_after(&rec, &session).map_err(|e| {
                    // The row exists: release it.
                    inner.fail_row(rec.id, "E_STORE");
                    let _ = row;
                    RecordingError::failed(e)
                })
            });
        if let Err(err) = persisted {
            if let Err(c) = session.cancel() {
                tracing::warn!("cancel after store failure: {c}");
            }
            active.fail(FailStage::Persist, "E_STORE", &err.message);
            return Err(err);
        }
        let session: SharedSession = Arc::new(Mutex::new(session));
        let ticker = match spawn_ticker(session.clone(), inner.cfg.tick_every) {
            Ok(t) => t,
            Err(e) => {
                // Still arming: cancel closes the sources, deletes the `.part`
                // files and the manifest and releases the lock.
                if let Err(c) = lock(&session).cancel() {
                    tracing::warn!("cancel after ticker failure: {c}");
                }
                let msg = format!("cannot start the recording ticker: {e}");
                inner.fail_row(rec.id, "E_TICKER");
                active.fail(FailStage::Ticker, "E_TICKER", &msg);
                return Err(RecordingError::failed(msg));
            }
        };
        active.on_started(&session);
        let stop_status = Arc::new(AtomicBool::new(false));
        let active: SharedActive<P> = Arc::new(Mutex::new(Some(active)));
        let generation = {
            let mut st = lock(&inner.state);
            if st.closed {
                // `shutdown` ran (and gave up waiting) while this start was
                // slow: do not install a recording nobody will stop.
                drop(st);
                drop(ticker);
                let mut s = lock(&session);
                let r = if s.state() == CoreState::Arming {
                    s.cancel()
                } else {
                    s.stop(StopReason::Shutdown).map(|_| ())
                };
                if let Err(c) = r {
                    tracing::warn!("cancel after shutdown: {c}");
                }
                drop(s);
                let msg = "Dint Voice is shutting down";
                if let Err(e) = inner.store.finish_recording(
                    rec.id,
                    RecordingState::Failed,
                    Some(StopReason::Shutdown),
                    0,
                    Some(E_SHUTDOWN),
                ) {
                    tracing::warn!("finish_recording: {e}");
                }
                if let Some(active) = lock(&active).take() {
                    active.fail(FailStage::Arming, E_SHUTDOWN, msg);
                }
                return Err(RecordingError::new(ErrorKind::Unavailable, msg));
            }
            st.generation += 1;
            let generation = st.generation;
            st.entry = Some(Entry {
                kind,
                slot: Slot::Active(Box::new(Live {
                    generation,
                    recording: rec.id,
                    session: session.clone(),
                    active: active.clone(),
                    ticker: Some(ticker),
                    stop_status: stop_status.clone(),
                    phase: Phase::Arming,
                })),
            });
            generation
        };
        reservation.armed = false;
        inner.changed.notify_all();
        inner.emit(SessionEvent::Changed { kind, phase: Phase::Arming });
        self.spawn_status(kind, generation, rec.id, session, active, stop_status);
        tracing::info!(kind = kind.as_str(), recording = %rec.id, "recording started");
        Ok(StartInfo { kind, recording: rec.id })
    }

    fn spawn_status(
        &self,
        kind: Kind,
        generation: u64,
        recording: Id<Recording>,
        session: SharedSession,
        active: SharedActive<P>,
        stop: Arc<AtomicBool>,
    ) {
        let this = self.clone();
        let every = self.inner.cfg.status_every;
        let spawned = std::thread::Builder::new().name("dint-recording-status".into()).spawn(move || {
            let mut row_state: Option<RecordingState> = None;
            while !stop.load(Ordering::SeqCst) {
                let (payload, end, state, poll) = {
                    let mut a = lock(&active);
                    let Some(a) = a.as_mut() else { break };
                    let mut s = lock(&session);
                    let notices = s.take_notices();
                    a.on_notices(&notices);
                    let poll = a.poll(&s);
                    (a.status(&s), session_end(&s), s.state(), poll)
                };
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                this.track_state(kind, generation, recording, state, &mut row_state);
                match end {
                    SessionEnd::Running => {
                        this.inner.emit(SessionEvent::Status { kind, payload });
                        if let Some(reason) = poll {
                            tracing::warn!(
                                kind = kind.as_str(),
                                reason = reason.as_str(),
                                "recording stopped by its kind"
                            );
                            let _ = this.stop_generation(generation, reason);
                            break;
                        }
                    }
                    SessionEnd::Finished(reason) => {
                        this.inner.emit(SessionEvent::Status { kind, payload });
                        // The session stopped on its own (disk full, all sources lost).
                        tracing::warn!(
                            kind = kind.as_str(),
                            reason = reason.as_str(),
                            "recording ended by itself"
                        );
                        let _ = this.stop_generation(generation, reason);
                        break;
                    }
                    SessionEnd::Aborted { code, message } => {
                        this.abort_generation(generation, code, &message);
                        break;
                    }
                }
                std::thread::sleep(every);
            }
        });
        if let Err(e) = spawned {
            tracing::error!("cannot start the recording status thread: {e}");
            let _ = self.stop_generation(generation, StopReason::Error);
        }
    }

    /// Mirror Recording/Paused into the row (leaves `arming`) and the slot phase.
    fn track_state(
        &self,
        kind: Kind,
        generation: u64,
        recording: Id<Recording>,
        state: CoreState,
        row_state: &mut Option<RecordingState>,
    ) {
        let phase = Phase::of(state);
        if matches!(state, CoreState::Recording | CoreState::Paused) {
            let row =
                if state == CoreState::Paused { RecordingState::Paused } else { RecordingState::Recording };
            if *row_state != Some(row) {
                if let Err(e) = self.inner.store.set_recording_state(recording, row) {
                    tracing::warn!("set_recording_state: {e}");
                }
                *row_state = Some(row);
            }
        }
        if !matches!(phase, Phase::Arming | Phase::Recording | Phase::Paused) {
            return;
        }
        let changed = {
            let mut st = lock(&self.inner.state);
            match st.entry.as_mut() {
                Some(Entry { slot: Slot::Active(l), .. })
                    if l.generation == generation && l.phase != phase =>
                {
                    l.phase = phase;
                    true
                }
                _ => false,
            }
        };
        if changed {
            self.inner.changed.notify_all();
            self.inner.emit(SessionEvent::Changed { kind, phase });
        }
    }

    /// Take the live recording out of the slot (matching `kind`, or any).
    fn take(&self, pred: impl Fn(Kind, &Live<P>) -> bool) -> Option<(Kind, Box<Live<P>>)> {
        let mut st = lock(&self.inner.state);
        match st.entry.take() {
            Some(Entry { kind, slot: Slot::Active(l) }) if pred(kind, &l) => Some((kind, l)),
            other => {
                st.entry = other;
                None
            }
        }
    }

    /// Pause or resume the running recording (`kind = None`: whatever runs).
    pub fn pause(&self, kind: Option<Kind>, paused: bool) -> Result<(), RecordingError> {
        let (k, session, active, generation, recording) = {
            let st = lock(&self.inner.state);
            match st.entry.as_ref() {
                Some(Entry { kind: k, slot: Slot::Active(l) }) if kind.is_none_or(|x| x == *k) => {
                    (*k, l.session.clone(), l.active.clone(), l.generation, l.recording)
                }
                _ => return Err(not_running(kind)),
            }
        };
        if let Some(a) = lock(&active).as_ref() {
            a.check_pause().map_err(|m| RecordingError::new(ErrorKind::Unsupported, m))?;
        }
        let state = {
            let mut s = lock(&session);
            let r = if paused { s.pause() } else { s.resume() };
            r.map_err(|e| RecordingError::failed(e.to_string()))?;
            s.state()
        };
        let mut row = None;
        self.track_state(k, generation, recording, state, &mut row);
        Ok(())
    }

    /// Stop the running recording (`kind = None`: whatever runs). The files
    /// are saved; post-processing continues in the background.
    pub fn stop(&self, kind: Option<Kind>, reason: StopReason) -> Result<Kind, RecordingError> {
        let generation = {
            let st = lock(&self.inner.state);
            match st.entry.as_ref() {
                Some(Entry { kind: k, slot: Slot::Active(l) }) if kind.is_none_or(|x| x == *k) => {
                    l.generation
                }
                Some(Entry { kind: k, slot: Slot::Starting }) if kind.is_none_or(|x| x == *k) => {
                    return Err(RecordingError::busy(
                        "The recording is still starting; try again in a moment",
                    ));
                }
                _ => return Err(not_running(kind)),
            }
        };
        self.stop_generation(generation, reason)
    }

    fn stop_generation(&self, generation: u64, reason: StopReason) -> Result<Kind, RecordingError> {
        let inner = &*self.inner;
        // An arming session that already gave up is aborted, not stopped.
        // Clone the session out of the slot first: the state lock is never
        // held while a session lock is taken (the status thread holds the
        // session lock while it calls into the kind).
        let session = {
            let st = lock(&inner.state);
            match st.entry.as_ref() {
                Some(Entry { slot: Slot::Active(l), .. }) if l.generation == generation => {
                    Some(l.session.clone())
                }
                _ => None,
            }
        };
        let aborted = session.and_then(|s| lock(&s).aborted().map(|a| (a.code, a.message.clone())));
        if let Some((code, message)) = aborted {
            self.abort_generation(generation, code, &message);
            return Err(RecordingError::failed(message));
        }
        let Some((kind, mut live)) = self.take(|_, l| l.generation == generation) else {
            return Err(not_running(None));
        };
        live.stop_status.store(true, Ordering::SeqCst);
        let Some(mut active) = lock(&live.active).take() else {
            return Err(not_running(Some(kind)));
        };
        active.before_stop();
        let (finished, t0_ns) = {
            let mut s = lock(&live.session);
            let f = match s.finished().cloned() {
                Some(f) => Ok(f),
                None => s.stop(reason),
            };
            (f, s.manifest().t0_clock_ns)
        };
        drop(live.ticker.take());
        inner.changed.notify_all();
        inner.emit(SessionEvent::Status { kind, payload: active.phase_status(Phase::Processing, None) });
        inner.emit(SessionEvent::Changed { kind, phase: Phase::Processing });
        let finished = match finished {
            Ok(f) => f,
            Err(e) => {
                let msg = e.to_string();
                inner.fail_row(live.recording, e.code());
                inner.emit(SessionEvent::Status {
                    kind,
                    payload: active.phase_status(Phase::Idle, Some(&msg)),
                });
                active.fail(FailStage::Stop, e.code(), &msg);
                inner.emit(SessionEvent::Changed { kind, phase: Phase::Idle });
                return Err(RecordingError::failed(msg));
            }
        };
        let row_state =
            if finished.state == CoreState::Done { RecordingState::Done } else { RecordingState::Failed };
        let duration_ms = finished.duration.as_millis() as u64;
        if let Err(e) = inner.store.finish_recording(
            live.recording,
            row_state,
            Some(finished.stop_reason),
            duration_ms,
            None,
        ) {
            tracing::warn!("finish_recording: {e}");
        }
        tracing::info!(kind = kind.as_str(), recording = %live.recording, reason = finished.stop_reason.as_str(), "recording stopped");
        let idle = active.phase_status(Phase::Idle, None);
        let post = match active.finish(&finished, t0_ns) {
            Ok(p) => p,
            Err(msg) => {
                inner.emit(SessionEvent::Status { kind, payload: idle });
                inner.emit(SessionEvent::Changed { kind, phase: Phase::Idle });
                return Err(RecordingError::failed(msg));
            }
        };
        inner.emit(SessionEvent::Changed { kind, phase: Phase::Idle });
        self.spawn_post(kind, post);
        Ok(kind)
    }

    fn spawn_post(&self, kind: Kind, post: PostWork<P>) {
        lock(&self.inner.state).pending_posts += 1;
        let this = self.clone();
        let slot = Arc::new(Mutex::new(Some(post)));
        let s2 = slot.clone();
        let run = move |this: &RecordingController<P>| {
            if let Some(post) = lock(&s2).take() {
                let payload =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(post)).unwrap_or_else(|_| {
                        tracing::error!(kind = kind.as_str(), "recording post-processing panicked");
                        None
                    });
                if let Some(payload) = payload {
                    this.inner.emit(SessionEvent::Status { kind, payload });
                }
            }
            lock(&this.inner.state).pending_posts -= 1;
            this.inner.changed.notify_all();
            this.inner.emit(SessionEvent::PostDone { kind });
        };
        let spawned = std::thread::Builder::new().name("dint-recording-post".into()).spawn({
            let this = this.clone();
            let run = run.clone();
            move || run(&this)
        });
        if let Err(e) = spawned {
            tracing::error!("cannot start the post-processing thread, running inline: {e}");
            run(&this);
        }
    }

    /// The session gave up while arming (or the host aborts it): release
    /// the slot and mark the row failed. Only acts on `generation`.
    fn abort_generation(&self, generation: u64, code: &str, message: &str) {
        let inner = &*self.inner;
        let Some((kind, mut live)) = self.take(|_, l| l.generation == generation) else { return };
        live.stop_status.store(true, Ordering::SeqCst);
        drop(live.ticker.take());
        tracing::warn!(kind = kind.as_str(), recording = %live.recording, code, "recording aborted: {message}");
        inner.fail_row(live.recording, code);
        inner.changed.notify_all();
        // Take the kind out first: no lock is held across the sink or `fail`.
        let active = lock(&live.active).take();
        if let Some(active) = active {
            inner.emit(SessionEvent::Status {
                kind,
                payload: active.phase_status(Phase::Idle, Some(message)),
            });
            active.fail(FailStage::Arming, code, message);
        }
        inner.emit(SessionEvent::Changed { kind, phase: Phase::Idle });
    }

    /// Discard the running recording without saving it: an arming session
    /// is cancelled (nothing on disk), a recording one is stopped with
    /// `Error` and its row marked failed (`E_CANCELLED`).
    pub fn abort(&self, kind: Option<Kind>) -> Result<Kind, RecordingError> {
        let (k, generation, session) = {
            let st = lock(&self.inner.state);
            match st.entry.as_ref() {
                Some(Entry { kind: k, slot: Slot::Active(l) }) if kind.is_none_or(|x| x == *k) => {
                    (*k, l.generation, l.session.clone())
                }
                _ => return Err(not_running(kind)),
            }
        };
        {
            let mut s = lock(&session);
            if s.state() == CoreState::Arming {
                let _ = s.cancel();
            } else if s.state().is_active() && s.finished().is_none() {
                let _ = s.stop(StopReason::Error);
            }
        }
        self.abort_generation(generation, "E_CANCELLED", "recording cancelled");
        Ok(k)
    }

    /// Shutdown participant: refuse new starts, wait for a pending start,
    /// stop the running recording with [`StopReason::Shutdown`] and wait
    /// until `deadline` for post-processing (mux, row inserts). The host
    /// passes the shutdown participant's deadline (minus what later
    /// participants need), so this never overruns the shutdown budget.
    pub fn shutdown(&self, deadline: Instant) -> ShutdownReport {
        let inner = &*self.inner;
        {
            let mut st = lock(&inner.state);
            st.closed = true;
            while matches!(st.entry, Some(Entry { slot: Slot::Starting, .. })) {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                st = inner.changed.wait_timeout(st, left).unwrap_or_else(|e| e.into_inner()).0;
            }
        }
        let stopped = match self.stop(None, StopReason::Shutdown) {
            Ok(k) => Some(k),
            Err(e) if e.kind == ErrorKind::NotActive => None,
            Err(e) => {
                tracing::warn!("stopping the recording at shutdown: {e}");
                None
            }
        };
        let mut st = lock(&inner.state);
        while st.pending_posts > 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            st = inner.changed.wait_timeout(st, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        ShutdownReport { stopped, drained: st.pending_posts == 0 }
    }
}

fn not_running(kind: Option<Kind>) -> RecordingError {
    RecordingError::not_active(match kind {
        Some(Kind::Meeting) => "No meeting is recording",
        Some(Kind::Screen) => "No screen recording is running",
        Some(Kind::Camera) => "No camera recording is running",
        None => "Nothing is recording",
    })
}

#[cfg(test)]
mod tests;
