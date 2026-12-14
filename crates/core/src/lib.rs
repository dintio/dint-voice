//! Domain model shared by the desktop app, the (future) server and the mobile core.
//!
//! This crate has no I/O. It only defines identifiers, value types and the
//! small amount of logic that must behave identically everywhere.

mod id;
mod model;
mod recording;
mod transcript;

pub use id::Id;
pub use model::*;
pub use recording::{
    FakeClock, MonotonicClock, RecordingAction, RecordingClock, RecordingEvent, RecordingKind,
    RecordingState, StopReason, TrackEventKind, TrackKind, TransitionError, transition,
    transition_with_actions,
};
pub use transcript::{Segment, SegmentState, Transcript};

/// Default push-to-talk binding for this platform (`dint_shortcuts` syntax).
/// Lives here so the settings registry (`dint-store`) and the shortcut
/// plugin (`dint-shortcuts`) share one value.
pub const DEFAULT_DICTATION_SHORTCUT: &str =
    if cfg!(target_os = "macos") { "right_option" } else { "ctrl+alt+space" };

/// Which app variant this build is: the normal app, or the side-by-side "Dint Voice Dev" app.
///
/// Chosen at compile time with `DINT_VOICE_VARIANT=dev` (`script/dev.sh`, `script/build.sh --dev`).
/// The dev variant has its own bundle id, data directory, keychain service and login item, so
/// it can be installed and run next to the normal app without sharing state.
pub mod variant {
    /// `true` when built with `DINT_VOICE_VARIANT=dev`.
    pub const IS_DEV: bool = is_dev(option_env!("DINT_VOICE_VARIANT"));

    /// Bundle identifier, LaunchAgent label and macOS data directory name.
    pub const APP_ID: &str = if IS_DEV { "io.dint.voice.dev" } else { "io.dint.voice" };

    /// Display name (window titles, Run key, `.desktop` entry).
    pub const APP_NAME: &str = if IS_DEV { "Dint Voice Dev" } else { "Dint Voice" };

    /// Short name used for Linux data / autostart file names.
    pub const SLUG: &str = if IS_DEV { "dint-voice-dev" } else { "dint-voice" };

    const fn is_dev(v: Option<&str>) -> bool {
        match v {
            Some(s) => {
                let b = s.as_bytes();
                b.len() == 3 && b[0] == b'd' && b[1] == b'e' && b[2] == b'v'
            }
            None => false,
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn parses_variant() {
            assert!(super::is_dev(Some("dev")));
            assert!(!super::is_dev(Some("prod")));
            assert!(!super::is_dev(Some("")));
            assert!(!super::is_dev(None));
        }
    }
}

/// Current time in UTC. Kept here so every crate stamps rows the same way.
pub fn now() -> time::OffsetDateTime {
    time::OffsetDateTime::now_utc()
}
