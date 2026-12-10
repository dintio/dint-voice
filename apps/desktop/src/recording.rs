//! Host side of the recording session controller (`dint_recording`):
//! managed state, the store adapter and the event sink that turns
//! controller events into the existing Tauri events (`camera-status`, …).
//! The kinds live in `meetings` (meeting, `meetings::screen`,
//! `meetings::screen::camera`) as small `KindAdapter`s.

use std::sync::Arc;

use dint_core::MonotonicClock;
use dint_recording::{ControllerConfig, Kind, RecordingController, RecordingError, SessionEvent, WithStore};
use dint_store::Store;
use tauri::{AppHandle, Emitter as _, Manager as _};

use crate::state::AppState;

/// Managed state: the one controller.
pub struct Recordings(pub RecordingController);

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
    Ok(())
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
        }
        SessionEvent::PostDone { .. } => {}
    }
}

/// The controller (cheap clone). Panics before `setup`, like `app.state`.
pub fn controller(app: &AppHandle) -> RecordingController {
    app.state::<Recordings>().0.clone()
}

/// True while any controller recording runs or is starting.
pub fn is_active(app: &AppHandle) -> bool {
    app.try_state::<Recordings>().is_some_and(|r| r.0.is_active())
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

/// Shutdown participant: stop whatever records with `StopReason::Shutdown`
/// and wait (bounded) for its post-processing.
pub fn shutdown(app: &AppHandle) {
    let Some(r) = app.try_state::<Recordings>() else { return };
    let report = r.0.shutdown(SHUTDOWN_WAIT);
    if report.stopped.is_some() || !report.drained {
        tracing::info!(?report, "recordings stopped at shutdown");
    }
    if !report.drained {
        tracing::warn!("recording post-processing did not finish within {SHUTDOWN_WAIT:?}");
    }
}

/// Command error text for a controller error.
pub fn message(e: RecordingError) -> String {
    e.message
}
