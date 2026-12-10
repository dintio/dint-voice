//! Host side of the recording session controller (`dint_recording`):
//! managed state, the store adapter and the event sink that turns
//! controller events into the existing Tauri events (`camera-status`, …).
//! The kinds live in `meetings` (meeting, `meetings::screen`,
//! `meetings::screen::camera`) as small `KindAdapter`s.
//!
//! [`Control`] holds the one `RecordingControl` every entry point (UI
//! commands, tray, overlay, quick panel, shortcuts, control socket, deep
//! links) goes through: dictation and recordings exclude each other, and
//! changes reach keep-awake, overlay and tray through one subscription.

use std::sync::Arc;

use dint_core::MonotonicClock;
use dint_recording::{
    ControllerConfig, DictationPhase, DictationPort, ErrorKind, Kind, RecordingControl, RecordingController,
    RecordingError, SessionEvent, SessionPort, SessionView, WithStore,
};
use dint_store::Store;
use tauri::{AppHandle, Emitter as _, Manager as _};

use crate::state::AppState;

/// Managed state: the one controller.
pub struct Recordings(pub RecordingController);

/// Managed state: the one control over dictation and recordings.
pub struct Control(pub RecordingControl);

/// The dictation (`dictation::Runtime`) as a [`DictationPort`].
struct AppDictation(AppHandle);

impl AppDictation {
    fn runtime(&self) -> Result<tauri::State<'_, crate::dictation::Runtime>, RecordingError> {
        self.0
            .try_state::<crate::dictation::Runtime>()
            .ok_or_else(|| RecordingError::new(ErrorKind::Unavailable, "Dictation is not ready"))
    }
}

impl DictationPort for AppDictation {
    fn phase(&self) -> DictationPhase {
        match self.runtime() {
            Ok(r) if r.dictator.is_recording() => DictationPhase::Recording,
            Ok(r) if r.dictator.is_starting() => DictationPhase::Starting,
            Ok(r) if r.dictator.is_busy() => DictationPhase::Processing,
            _ => DictationPhase::Idle,
        }
    }

    fn start(&self) -> Result<(), RecordingError> {
        self.runtime()?.dictator.start().map_err(dictation_error)
    }

    fn stop(&self) {
        if let Ok(r) = self.runtime() {
            r.dictator.stop();
        }
    }

    fn cancel(&self) {
        if let Ok(r) = self.runtime() {
            r.dictator.cancel();
        }
    }
}

/// Dictation start error as a [`RecordingError`].
pub fn dictation_error(e: dint_dictation::Error) -> RecordingError {
    match e {
        dint_dictation::Error::Busy => RecordingError::busy(e.to_string()),
        dint_dictation::Error::Blocked(m) => RecordingError::busy(m),
        other => RecordingError::failed(other.to_string()),
    }
}

/// The controller plus the meeting adapter as a [`SessionPort`]. Screen and
/// camera need parameters and start through `RecordingControl::start_recording`.
struct AppSessions(AppHandle);

impl SessionPort for AppSessions {
    fn view(&self) -> Option<SessionView> {
        self.0.try_state::<Recordings>().and_then(|r| r.0.view())
    }

    fn start(
        &self,
        kind: Kind,
        precheck: &dyn Fn() -> Result<(), RecordingError>,
    ) -> Result<String, RecordingError> {
        match kind {
            Kind::Meeting => crate::meetings::start_meeting_with(&self.0, precheck),
            Kind::Screen | Kind::Camera => Err(RecordingError::new(
                ErrorKind::Unsupported,
                format!("A {} recording needs a source; start it from the app", kind.as_str()),
            )),
        }
    }

    fn stop(&self, kind: Option<Kind>) -> Result<Kind, RecordingError> {
        controller(&self.0).stop(kind, dint_core::StopReason::User)
    }

    fn pause(&self, kind: Option<Kind>, paused: bool) -> Result<(), RecordingError> {
        controller(&self.0).pause(kind, paused)
    }
}

/// `AppState`'s store for the controller.
struct AppStore(AppHandle);

impl WithStore for AppStore {
    fn with_store<R>(&self, f: impl FnOnce(&Store) -> R) -> R {
        f(&self.0.state::<AppState>().store())
    }
}

/// Status event of a kind (names unchanged for the UI).
pub fn status_event(kind: Kind) -> &'static str {
    match kind {
        Kind::Meeting => crate::meetings::STATUS_EVENT,
        Kind::Screen => crate::meetings::screen::STATUS_EVENT,
        Kind::Camera => crate::meetings::screen::camera::STATUS_EVENT,
    }
}

pub fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let lock_path = crate::meetings::lock_path(&app.state::<AppState>());
    let cfg = ControllerConfig::new(crate::meetings::DEVICE_ID, lock_path, Arc::new(MonotonicClock::new()));
    let controller = RecordingController::new(cfg, Arc::new(AppStore(app.clone())));
    let handle = app.clone();
    controller.set_sink(Arc::new(move |event| on_event(&handle, event)));
    app.manage(Recordings(controller));

    let control =
        RecordingControl::new(Arc::new(AppDictation(app.clone())), Arc::new(AppSessions(app.clone())));
    // Shortcut-driven dictation starts bypass `RecordingControl`: the guard
    // keeps them out while a recording runs or starts.
    if let Some(runtime) = app.try_state::<crate::dictation::Runtime>() {
        let c = control.clone();
        runtime.dictator.set_start_guard(Some(Arc::new(move || c.dictation_blocked().map(|e| e.message))));
    } else {
        tracing::warn!("dictation runtime missing: no dictation start guard");
    }
    app.manage(Control(control));
    Ok(())
}

/// The control (cheap clone). Panics before `setup`, like `app.state`.
pub fn control(app: &AppHandle) -> RecordingControl {
    app.state::<Control>().0.clone()
}

/// Re-read dictation + recording state and notify subscribers on change.
pub fn notify(app: &AppHandle) {
    if let Some(c) = app.try_state::<Control>() {
        c.0.notify();
    }
}

fn on_event(app: &AppHandle, event: SessionEvent) {
    match event {
        SessionEvent::Status { kind, payload } => {
            if let Err(e) = app.emit(status_event(kind), payload) {
                tracing::warn!(%e, "emitting recording status failed");
            }
        }
        SessionEvent::Changed { kind, phase } => {
            tracing::debug!(kind = kind.as_str(), phase = phase.as_str(), "recording phase");
            notify(app);
        }
        SessionEvent::PostDone { .. } => {}
    }
}

/// The controller (cheap clone). Panics before `setup`, like `app.state`.
pub fn controller(app: &AppHandle) -> RecordingController {
    app.state::<Recordings>().0.clone()
}

/// True when `id` is the recording row of the running recording.
pub fn is_active_recording(app: &AppHandle, id: &str) -> bool {
    app.try_state::<Recordings>()
        .and_then(|r| r.0.view())
        .and_then(|v| v.recording)
        .is_some_and(|r| r.to_string() == id)
}

/// Upper bound for the shutdown wait on mux / video rows.
const SHUTDOWN_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// Shutdown time kept for the participants after the recordings (dictation
/// engine, plugin processes: about 2 s each, plan 01 "Process").
pub const SHUTDOWN_RESERVE: std::time::Duration = std::time::Duration::from_secs(4);

/// How long the recording participant may wait (pure; tested): its own cap
/// ([`SHUTDOWN_WAIT`]) or the participant deadline minus the reserve for
/// later participants, whichever comes first (never before `now`).
pub fn shutdown_deadline(
    now: std::time::Instant,
    participant_deadline: std::time::Instant,
    reserve: std::time::Duration,
    cap: std::time::Duration,
) -> std::time::Instant {
    let budget = participant_deadline.checked_sub(reserve).unwrap_or(now).max(now);
    budget.min(now + cap)
}

/// Shutdown participant: stop whatever records with `StopReason::Shutdown`
/// and wait (bounded by `deadline` minus [`SHUTDOWN_RESERVE`], at most
/// [`SHUTDOWN_WAIT`]) for its post-processing. An unfinished mux leaves the
/// `video_files` row pointing at the playable fMP4.
pub fn shutdown(app: &AppHandle, deadline: std::time::Instant) {
    let Some(r) = app.try_state::<Recordings>() else { return };
    let now = std::time::Instant::now();
    let until = shutdown_deadline(now, deadline, SHUTDOWN_RESERVE, SHUTDOWN_WAIT);
    let report = r.0.shutdown(until);
    if report.stopped.is_some() || !report.drained {
        tracing::info!(?report, "recordings stopped at shutdown");
    }
    if !report.drained {
        tracing::warn!(
            "recording post-processing did not finish within {:?}",
            until.saturating_duration_since(now)
        );
    }
}

/// Command error text for a controller error.
pub fn message(e: RecordingError) -> String {
    e.message
}

/// Control-socket error for a controller / control error.
pub fn control_error(e: RecordingError) -> dint_ipc::ControlError {
    use dint_ipc::{ControlError, ErrorKind as Ipc};
    let kind = match e.kind {
        ErrorKind::Busy => Ipc::Busy,
        ErrorKind::NotActive | ErrorKind::Unsupported => Ipc::Unsupported,
        ErrorKind::Unavailable | ErrorKind::Failed => Ipc::Internal,
    };
    ControlError::new(kind, e.message)
}
