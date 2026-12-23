//! [`RecordingControl`]: the one place that decides what a start / stop /
//! toggle / pause request does, for every entry point (UI commands, tray,
//! overlay, quick panel, global shortcuts, control socket, deep links).
//!
//! It sits over two small ports, the dictation ([`DictationPort`]) and the
//! recording sessions ([`SessionPort`], implemented by
//! [`crate::RecordingController`] plus the app's meeting adapter), keeps
//! dictation and recordings mutually exclusive, and notifies subscribers
//! when the combined [`ControlSnapshot`] changes.

use std::sync::{Arc, Mutex};

use crate::controller::{Kind, Phase, SessionView};
use crate::error::{ErrorKind, RecordingError};

/// Coarse dictation state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum DictationPhase {
    #[default]
    Idle,
    /// A start is in progress (audio device opening); about to record.
    Starting,
    /// Audio is being recorded.
    Recording,
    /// Recording stopped; transcribing / inserting.
    Processing,
}

impl DictationPhase {
    /// Starting or recording: the dictation has (or is opening) the
    /// microphone, so no recording may start.
    pub fn holds_microphone(self) -> bool {
        matches!(self, Self::Starting | Self::Recording)
    }
}

/// The dictation as seen by [`RecordingControl`].
pub trait DictationPort: Send + Sync {
    fn phase(&self) -> DictationPhase;
    /// Start recording (`Busy` while a dictation runs or finishes).
    fn start(&self) -> Result<(), RecordingError>;
    /// Stop recording and finish in the background.
    fn stop(&self);
    /// Abort and insert nothing.
    fn cancel(&self);
}

/// The recording sessions as seen by [`RecordingControl`].
pub trait SessionPort: Send + Sync {
    fn view(&self) -> Option<SessionView>;
    /// Start a recording that needs no parameters (the meeting); returns its
    /// id. `precheck` must run once the slot is reserved
    /// ([`crate::RecordingController::start_with`]).
    fn start(
        &self,
        kind: Kind,
        precheck: &dyn Fn() -> Result<(), RecordingError>,
    ) -> Result<String, RecordingError>;
    fn stop(&self, kind: Option<Kind>) -> Result<Kind, RecordingError>;
    fn pause(&self, kind: Option<Kind>, paused: bool) -> Result<(), RecordingError>;
}

/// What `start(mode)` starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    Dictation,
    Recording(Kind),
}

/// Mode family of a snapshot (for status mapping).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModeKind {
    Dictation,
    Recording(Kind),
}

/// Combined state of dictation and recordings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ControlSnapshot {
    pub dictation: DictationPhase,
    /// The active (or starting) recording.
    pub recording: Option<Kind>,
    /// Phase of that recording.
    pub phase: Option<Phase>,
    pub paused: bool,
}

impl ControlSnapshot {
    pub fn of(dictation: DictationPhase, view: Option<SessionView>) -> Self {
        Self {
            dictation,
            recording: view.map(|v| v.kind),
            phase: view.map(|v| v.phase),
            paused: view.is_some_and(|v| v.paused()),
        }
    }

    /// Meeting is recording (or starting).
    pub fn meeting(&self) -> bool {
        self.recording == Some(Kind::Meeting)
    }

    /// What is running, recordings first (they block dictation).
    pub fn mode(&self) -> Option<ModeKind> {
        if let Some(k) = self.recording {
            return Some(ModeKind::Recording(k));
        }
        (self.dictation != DictationPhase::Idle).then_some(ModeKind::Dictation)
    }

    /// Something holds the microphone, or a dictation still finishes.
    pub fn is_busy(&self) -> bool {
        self.mode().is_some()
    }
}

/// Which toggle was pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToggleTarget {
    /// The generic toggle (`dint toggle`): stop whatever runs, else start dictation.
    Any,
    Dictation,
    Recording(Kind),
}

/// Decision of a toggle (pure; tested).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToggleAction {
    StopRecording(Kind),
    StopDictation,
    Start(Mode),
    Busy(String),
}

const DICTATION_BUSY: &str = "A dictation is still finishing; try again in a moment";
const DICTATION_RUNNING: &str = "A dictation is running; stop it first";
const DICTATION_STARTING: &str = "A dictation is starting; try again in a moment";
const STARTING: &str = "A recording is starting; try again in a moment";

fn blocks_dictation(k: Kind) -> &'static str {
    match k {
        Kind::Meeting => "A meeting is recording; stop it before dictating",
        Kind::Screen => "A screen recording is running; stop it before dictating",
        Kind::Camera => "A camera recording is running; stop it before dictating",
    }
}

/// What a toggle does in `snap` (pure; tested).
pub fn toggle_action(target: ToggleTarget, snap: &ControlSnapshot) -> ToggleAction {
    let starting = snap.phase == Some(Phase::Starting);
    match target {
        ToggleTarget::Any => match (snap.recording, snap.dictation) {
            (Some(_), _) if starting => ToggleAction::Busy(STARTING.into()),
            (Some(k), _) => ToggleAction::StopRecording(k),
            (None, DictationPhase::Recording) => ToggleAction::StopDictation,
            (None, DictationPhase::Starting) => ToggleAction::Busy(DICTATION_STARTING.into()),
            (None, DictationPhase::Processing) => ToggleAction::Busy(DICTATION_BUSY.into()),
            (None, DictationPhase::Idle) => ToggleAction::Start(Mode::Dictation),
        },
        ToggleTarget::Dictation => match (snap.recording, snap.dictation) {
            (_, DictationPhase::Recording) => ToggleAction::StopDictation,
            (_, DictationPhase::Starting) => ToggleAction::Busy(DICTATION_STARTING.into()),
            (Some(k), _) => ToggleAction::Busy(blocks_dictation(k).into()),
            (None, DictationPhase::Processing) => ToggleAction::Busy(DICTATION_BUSY.into()),
            (None, DictationPhase::Idle) => ToggleAction::Start(Mode::Dictation),
        },
        ToggleTarget::Recording(kind) => match snap.recording {
            Some(_) if starting => ToggleAction::Busy(STARTING.into()),
            Some(k) if k == kind => ToggleAction::StopRecording(k),
            Some(k) => ToggleAction::Busy(k.busy_message(kind)),
            None if snap.dictation.holds_microphone() => ToggleAction::Busy(DICTATION_RUNNING.into()),
            None => ToggleAction::Start(Mode::Recording(kind)),
        },
    }
}

type Listener = Arc<dyn Fn(ControlSnapshot) + Send + Sync>;

struct Inner {
    dictation: Arc<dyn DictationPort>,
    sessions: Arc<dyn SessionPort>,
    /// Serializes the check-then-start of every start.
    start_lock: Mutex<()>,
    listeners: Mutex<Vec<Listener>>,
    last: Mutex<Option<ControlSnapshot>>,
}

/// See the module docs. Cheap to clone.
#[derive(Clone)]
pub struct RecordingControl {
    inner: Arc<Inner>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl RecordingControl {
    pub fn new(dictation: Arc<dyn DictationPort>, sessions: Arc<dyn SessionPort>) -> Self {
        Self {
            inner: Arc::new(Inner {
                dictation,
                sessions,
                start_lock: Mutex::new(()),
                listeners: Mutex::new(Vec::new()),
                last: Mutex::new(None),
            }),
        }
    }

    pub fn snapshot(&self) -> ControlSnapshot {
        ControlSnapshot::of(self.inner.dictation.phase(), self.inner.sessions.view())
    }

    /// Call `f` with every changed snapshot (from the thread that reported
    /// the change; must return quickly and must not call [`Self::notify`]).
    /// Deliveries are serialized, so a stale snapshot never overtakes a newer one.
    pub fn subscribe(&self, f: impl Fn(ControlSnapshot) + Send + Sync + 'static) {
        lock(&self.inner.listeners).push(Arc::new(f));
    }

    /// Re-read the state and notify subscribers if it changed. The app calls
    /// this from the dictation status callback and the controller sink.
    pub fn notify(&self) {
        // Held across read and delivery: concurrent notifies run in order.
        let mut last = lock(&self.inner.last);
        let snap = self.snapshot();
        if *last == Some(snap) {
            return;
        }
        *last = Some(snap);
        let listeners = lock(&self.inner.listeners).clone();
        for l in listeners {
            l(snap);
        }
    }

    /// Why a dictation may not start now (`None` = it may). Used as the
    /// dictator's start guard so shortcut-driven starts obey it too.
    pub fn dictation_blocked(&self) -> Option<RecordingError> {
        self.inner.sessions.view().map(|v| RecordingError::busy(blocks_dictation(v.kind)))
    }

    /// Start `mode`. `Busy` while anything else runs.
    pub fn start(&self, mode: Mode) -> Result<String, RecordingError> {
        match mode {
            Mode::Dictation => {
                let _g = lock(&self.inner.start_lock);
                if let Some(e) = self.dictation_blocked() {
                    return Err(e);
                }
                self.inner.dictation.start()?;
                Ok("started".into())
            }
            Mode::Recording(kind) => {
                self.start_recording(kind, |precheck| self.inner.sessions.start(kind, precheck))
            }
        }
    }

    /// Start a dictation through `start` instead of [`DictationPort::start`]
    /// (a caller with per-session options, e.g. a hands-free reply), under the
    /// same start lock and recording check as [`Self::start`].
    pub fn start_dictation_with(
        &self,
        start: impl FnOnce() -> Result<(), RecordingError>,
    ) -> Result<(), RecordingError> {
        let _g = lock(&self.inner.start_lock);
        if let Some(e) = self.dictation_blocked() {
            return Err(e);
        }
        start()?;
        self.notify();
        Ok(())
    }

    /// Start a recording through `start` (screen and camera bring their own
    /// parameters). `start` gets the dictation check to pass on to
    /// [`crate::RecordingController::start_with`].
    pub fn start_recording(
        &self,
        kind: Kind,
        start: impl FnOnce(&dyn Fn() -> Result<(), RecordingError>) -> Result<String, RecordingError>,
    ) -> Result<String, RecordingError> {
        let _g = lock(&self.inner.start_lock);
        if let Some(k) = self.inner.sessions.view().map(|v| v.kind) {
            return Err(RecordingError::busy(k.busy_message(kind)));
        }
        let dictation = self.inner.dictation.clone();
        let precheck = move || {
            // Pairs with the fence in `Dictator::start`: the slot reservation
            // (before this) and the dictation's `starting` flag (before its
            // guard) cannot both be missed.
            std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
            if dictation.phase().holds_microphone() {
                Err(RecordingError::busy(DICTATION_RUNNING))
            } else {
                Ok(())
            }
        };
        start(&precheck)
    }

    /// Run a toggle; returns the action taken and the start id (if any).
    pub fn toggle(&self, target: ToggleTarget) -> Result<(ToggleAction, Option<String>), RecordingError> {
        let action = toggle_action(target, &self.snapshot());
        let id = match &action {
            ToggleAction::StopRecording(k) => {
                self.inner.sessions.stop(Some(*k))?;
                None
            }
            ToggleAction::StopDictation => {
                self.inner.dictation.stop();
                None
            }
            ToggleAction::Start(mode) => Some(self.start(*mode)?),
            ToggleAction::Busy(msg) => return Err(RecordingError::busy(msg.clone())),
        };
        Ok((action, id))
    }

    /// Stop whatever runs (`kind` limits it to one recording kind). Stopping
    /// with nothing running is a no-op for the generic stop.
    pub fn stop(&self, kind: Option<Kind>) -> Result<(), RecordingError> {
        if kind.is_some() || self.inner.sessions.view().is_some() {
            self.inner.sessions.stop(kind)?;
            return Ok(());
        }
        self.inner.dictation.stop();
        Ok(())
    }

    /// Discard the dictation. Recordings cannot be discarded this way.
    pub fn cancel(&self) -> Result<(), RecordingError> {
        if self.inner.sessions.view().is_some() {
            return Err(RecordingError::new(
                ErrorKind::Unsupported,
                "a recording cannot be discarded this way; use stop",
            ));
        }
        self.inner.dictation.cancel();
        Ok(())
    }

    /// Cancel the dictation only (overlay ✕); never touches recordings.
    pub fn cancel_dictation(&self) {
        self.inner.dictation.cancel();
    }

    /// Stop the dictation only (overlay stop); never touches recordings.
    pub fn stop_dictation(&self) {
        self.inner.dictation.stop();
    }

    pub fn pause(&self, kind: Option<Kind>, paused: bool) -> Result<(), RecordingError> {
        self.inner.sessions.pause(kind, paused)?;
        self.notify();
        Ok(())
    }
}

#[cfg(test)]
mod tests;
