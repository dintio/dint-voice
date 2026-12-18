//! Dictation session orchestration: shortcut → audio → speech → text
//! pipeline → insertion → history event.
//!
//! GPUI-free and platform-free: every platform piece (microphone, speech
//! engine, inserters, global shortcuts) is reached through the plugin
//! [`Registry`](dint_plugin::Registry), so the whole flow can be tested with
//! fake plugins.
//!
//! * [`Dictator`] runs one dictation at a time. With `live` enabled and a
//!   streaming engine, committed text is inserted while the user speaks
//!   (A2); otherwise the full recording is transcribed and inserted after
//!   release (A3).
//! * Text goes through one [`dint_ai::TextJob`] (pipeline, then the voice
//!   mode's LLM cleanup via the host's [`dint_ai::TextEnv`]); the LLM call
//!   never runs while the registry lock is held.
//! * [`ShortcutController`] maps a global shortcut (hold or toggle, A1) to
//!   [`Dictator::start`] / [`Dictator::stop`].
//! * [`Inserter`] is insert-with-fallback over the registered text
//!   inserters (panic guard, per-app preference); [`Dictator::insert_text`]
//!   uses it for insertions outside a dictation.

mod dictator;
mod insert;
mod live;
mod shortcut;

use std::fmt;
use std::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard};

pub use dictator::{Dictator, SessionHook, StartGuard, StatusCallback, TargetFn};
pub use insert::{InsertPreferences, Inserter};
pub use shortcut::{MIN_HOLD, ShortcutController, ShortcutMode};

/// Settings for a dictation. Changes apply to the next session.
#[derive(Debug, Clone, PartialEq)]
pub struct DictationConfig {
    /// Registry id of the speech engine (`plugin/id`); `None` = first registered.
    pub engine: Option<String>,
    /// Model id passed to the engine.
    pub model: String,
    /// Languages to expect; empty means auto-detect.
    pub languages: Vec<String>,
    /// Insert committed text while speaking (needs a streaming engine).
    pub live: bool,
    /// Sample rate requested from the audio source.
    pub sample_rate: u32,
    /// Audio device id; `None` = system default.
    pub audio_device: Option<String>,
    /// Insert the result into the focused app. `false` keeps it in the
    /// history only (voice mode `insert = none` / `clipboard`).
    pub insert: bool,
    /// Voice mode of the session (set by the session hook). Selects the text
    /// processors and the LLM cleanup prompt; its id is stored with the dictation.
    pub voice_mode: Option<dint_modes::VoiceMode>,
    /// Hands-free: stop by itself after silence (`None` = stop only on request).
    pub auto_stop: Option<AutoStop>,
}

/// Hands-free end of a dictation (e.g. "listen for a reply").
///
/// Once speech was heard and `silence_ms` of silence followed, the session
/// stops like [`Dictator::stop`] (transcribe + insert). When no speech is
/// heard within `no_speech_ms` of the start, it is cancelled like
/// [`Dictator::cancel`] (nothing inserted).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutoStop {
    /// Silence after speech that ends the session.
    pub silence_ms: u32,
    /// Give up (cancel) when nothing was said within this time.
    pub no_speech_ms: u32,
    /// Linear RMS of an audio chunk at or above which it counts as speech.
    pub threshold: f32,
    /// Longest session: then it stops (or cancels when nothing was said),
    /// even when steady background noise never reads as silence.
    pub max_ms: u32,
}

impl Default for AutoStop {
    fn default() -> Self {
        Self { silence_ms: 1500, no_speech_ms: 6000, threshold: 0.01, max_ms: 60_000 }
    }
}

/// Called once with the final status of one session ([`StartOptions::on_done`]).
pub type OnDone = Box<dyn FnOnce(&Status) + Send>;

/// Per-session options for [`Dictator::start_with`]. They belong to the session
/// that call starts, never to another one (no shared "next session" state).
#[derive(Default)]
pub struct StartOptions {
    /// Hands-free end for this session (overrides [`DictationConfig::auto_stop`]).
    pub auto_stop: Option<AutoStop>,
    /// Runs after the status callback with this session's final status
    /// (`Idle`, `Inserted`, `NotInserted` or `Failed`), on a background thread.
    pub on_done: Option<OnDone>,
}

impl Default for DictationConfig {
    fn default() -> Self {
        Self {
            engine: None,
            model: String::new(),
            languages: Vec::new(),
            live: true,
            sample_rate: 16_000,
            audio_device: None,
            insert: true,
            voice_mode: None,
            auto_stop: None,
        }
    }
}

/// Progress of the current dictation, reported through the status callback.
///
/// Serializes with an internal `state` tag for the web UI, e.g.
/// `{"state":"recording","level":0.2}`, `{"state":"inserted","dictation":{..}}`,
/// `{"state":"failed","message":".."}` (plus `"dictation"` when the text was
/// recognized but not inserted).
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Idle,
    /// Recording; `level` is the RMS of the latest audio (0.0..=1.0), throttled.
    Recording {
        level: f32,
    },
    /// Recording stopped; final transcription / insertion running.
    Transcribing,
    /// Text was inserted (live or after release).
    Inserted {
        dictation: dint_core::Dictation,
    },
    /// Text was recognized but could not be inserted (e.g. no text field
    /// focused). The dictation is complete and should still be kept.
    NotInserted {
        dictation: dint_core::Dictation,
        message: String,
    },
    /// Something went wrong; a human readable message.
    Failed(String),
}

impl serde::Serialize for Status {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        #[derive(serde::Serialize)]
        #[serde(tag = "state", rename_all = "snake_case")]
        enum Wire<'a> {
            Idle,
            Recording {
                level: f32,
            },
            Transcribing,
            Inserted {
                dictation: &'a dint_core::Dictation,
            },
            Failed {
                message: &'a str,
                #[serde(skip_serializing_if = "Option::is_none")]
                dictation: Option<&'a dint_core::Dictation>,
            },
        }
        match self {
            Self::Idle => Wire::Idle,
            Self::Recording { level } => Wire::Recording { level: *level },
            Self::Transcribing => Wire::Transcribing,
            Self::Inserted { dictation } => Wire::Inserted { dictation },
            Self::NotInserted { dictation, message } => Wire::Failed { message, dictation: Some(dictation) },
            Self::Failed(message) => Wire::Failed { message, dictation: None },
        }
        .serialize(serializer)
    }
}

/// Why a dictation could not start.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// A dictation is already recording or still finishing.
    Busy,
    /// No (enabled) speech engine, or the configured one is missing.
    NoSpeechEngine(Option<String>),
    /// No (enabled) audio source.
    NoAudioSource,
    /// The audio source failed to open.
    Audio(String),
    /// The global shortcut could not be registered (human readable).
    Shortcut(String),
    /// The start guard refused (e.g. a meeting records); human readable.
    Blocked(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("A dictation is already running"),
            Self::NoSpeechEngine(Some(id)) => write!(f, "Speech engine \"{id}\" is not available"),
            Self::NoSpeechEngine(None) => f.write_str("No speech engine is installed"),
            Self::NoAudioSource => f.write_str("No microphone is available"),
            Self::Audio(e) => write!(f, "Could not open the microphone: {e}"),
            Self::Shortcut(e) | Self::Blocked(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Run plugin code so a panic cannot take down the caller.
pub(crate) fn guard<T>(what: &str, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(_) => {
            tracing::error!(what, "plugin panicked");
            Err(format!("{what} crashed"))
        }
    }
}

/// Lock a mutex, recovering from poisoning (a panicking plugin must not
/// wedge the dictator).
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Read-lock the registry, recovering from poisoning. Keep the guard short.
pub(crate) fn read<T>(l: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(|p| p.into_inner())
}

/// `next` with a leading space when it must be separated from `prev`.
/// Same rules as [`dint_core::Transcript`].
pub(crate) fn join_words(prev: &str, next: &str) -> String {
    let next = next.trim_matches(' ');
    if next.is_empty() {
        return String::new();
    }
    let needs_space = !prev.is_empty()
        && !prev.ends_with(char::is_whitespace)
        && !next.starts_with(char::is_whitespace)
        && !next.starts_with(['.', ',', '!', '?', ':', ';', ')']);
    if needs_space { format!(" {next}") } else { next.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::{Status, join_words};

    #[test]
    fn status_serializes_with_state_tag() {
        let json = |s: &Status| serde_json::to_string(s).unwrap();
        assert_eq!(json(&Status::Idle), r#"{"state":"idle"}"#);
        assert_eq!(json(&Status::Recording { level: 0.5 }), r#"{"state":"recording","level":0.5}"#);
        assert_eq!(json(&Status::Failed("x".into())), r#"{"state":"failed","message":"x"}"#);
    }

    #[test]
    fn not_inserted_serializes_as_failed_with_dictation() {
        let dictation = dint_core::Dictation {
            id: dint_core::Id::new(),
            created_at: dint_core::now(),
            raw_text: "hallo".into(),
            final_text: "Hallo.".into(),
            language: None,
            target_app: None,
            insert_method: Some(dint_core::InsertMethod::None),
            duration_ms: 0,
            model: None,
            audio: None,
            voice_mode: None,
            engine: None,
        };
        let v = serde_json::to_value(Status::NotInserted { dictation, message: "no field".into() }).unwrap();
        assert_eq!(v["state"], "failed");
        assert_eq!(v["message"], "no field");
        assert_eq!(v["dictation"]["final_text"], "Hallo.");
    }

    #[test]
    fn joins_with_spaces() {
        assert_eq!(join_words("", "Hallo"), "Hallo");
        assert_eq!(join_words("Hallo", "wereld"), " wereld");
        assert_eq!(join_words("Hallo", "."), ".");
        assert_eq!(join_words("Hallo ", "wereld"), "wereld");
        assert_eq!(join_words("Hallo", "\n"), "\n");
        assert_eq!(join_words("Hallo", "  "), "");
    }
}
