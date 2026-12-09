//! System audio ("what the other side says") as a session source.
//!
//! TODO(scaffold): platform backends. Contract used by the app:
//! [`system_audio_source`] returns `None` where system audio capture is not
//! available; [`system_audio_status`] explains why for the UI.

use std::sync::Arc;

use crate::SessionSource;

/// Source id of the system-audio track in recording manifests.
pub const SYSTEM_SOURCE_ID: &str = "io.dint.system-audio";

/// Whether system audio can be captured here, and why not.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SystemAudioStatus {
    Available,
    /// Needs a permission the user has not granted yet.
    NeedsPermission { message: String },
    Unsupported { message: String },
}

/// The platform's system-audio source, if any.
pub fn system_audio_source() -> Option<Arc<dyn SessionSource>> {
    None
}

/// Availability for the UI.
pub fn system_audio_status() -> SystemAudioStatus {
    SystemAudioStatus::Unsupported { message: "System audio capture is not available on this platform yet".into() }
}
