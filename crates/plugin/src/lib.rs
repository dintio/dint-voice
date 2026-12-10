//! Plugin system for Dint Voice.
//!
//! Every feature of the app is reached through an *extension point*
//! (a capability trait). Built-in features are plugins too: they register
//! through the same [`Registrar`] as third-party plugins, so anything the
//! app does out of the box can be replaced or extended.
//!
//! | Extension point | Trait | Built-in | Process plugin |
//! |---|---|---|---|
//! | Speech recognition | [`SpeechEngine`] | yes | later (WASM/sidecar) |
//! | Audio input | [`AudioSource`] | yes | no |
//! | Text insertion | [`TextInserter`] | yes | no |
//! | Global shortcuts | [`ShortcutSource`] | yes | no |
//! | Screen / app context | [`ContextProvider`] | yes | no |
//! | Text pipeline (cleanup, dictionary, style, correction) | [`TextProcessor`] | yes | **yes** |
//! | LLM provider | [`LlmProvider`] | yes | **yes** |
//! | Voice commands | [`VoiceCommand`] | yes | **yes** |
//! | Meeting export / integrations | [`Exporter`] | yes | **yes** |
//! | Events (hooks) | [`EventSubscriber`] | yes | **yes** |
//!
//! Latency-critical, platform-bound points (audio, insertion, context,
//! speech) are Rust-only for now. Everything that works on text or
//! finished data is open to plugins in any language via the
//! [process protocol](process).
//!
//! Plugins declare permissions in their manifest. The registry refuses to
//! register a capability whose permission was not declared, and the host
//! only starts a third-party plugin after the user approved it.

mod capability;
mod error;
mod events;
mod manifest;
mod pipeline;
mod registry;
mod types;

pub mod builtin;
pub mod process;

pub use capability::*;
pub use error::{PluginError, Result};
pub use events::{Event, EventKind};
pub use manifest::{Capability, Permission, PluginManifest, Runtime, SettingField, SettingKind, discover};
pub use pipeline::{PipelineOutput, Stage};
pub use registry::{Plugin, PluginInfo, ProcessorRef, Registrar, Registry};
pub use types::*;

/// Version of the plugin API. Manifests declare a semver requirement
/// against it (`api = "^0.1"`).
pub const API_VERSION: semver::Version = semver::Version::new(0, 1, 0);

/// Run a plugin call so a panic inside the plugin cannot take down the app.
pub(crate) fn guarded<T>(plugin: &str, f: impl FnOnce() -> Result<T>) -> Result<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(_) => {
            tracing::error!(plugin, "plugin panicked");
            Err(PluginError::Panicked(plugin.to_owned()))
        }
    }
}
