//! One recording session controller for meeting, screen and camera
//! recordings ([`RecordingController`]) and the [`RecordingControl`] that
//! every start/stop entry point (UI, tray, shortcuts, overlay, CLI, deep
//! links) goes through. Framework neutral: no Tauri, no `AppHandle`. The
//! desktop app supplies small per-kind adapters ([`KindAdapter`] /
//! [`ActiveKind`]) and listens through callbacks instead of `app.emit`.

mod control;
mod controller;
mod error;

pub use control::{
    ControlSnapshot, DictationPhase, DictationPort, Mode, ModeKind, RecordingControl, SessionPort,
    ToggleAction, ToggleTarget, toggle_action,
};
pub use controller::{
    ActiveKind, ControllerConfig, EventCallback, FailStage, Kind, KindAdapter, Phase, PostWork, PrepareCtx,
    Prepared, RecordingController, SessionEnd, SessionEvent, SessionSettings, SessionStore, SessionView,
    ShutdownReport, StartInfo, WithStore, session_config, session_end, store_start_error,
};
pub use error::{ErrorKind, RecordingError};

/// Setting: microphone device for recordings and dictation (`None` = system default).
pub const MIC_DEVICE_KEY: &str = "recording.mic_device";
