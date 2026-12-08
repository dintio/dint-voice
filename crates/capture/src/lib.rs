//! Microphone capture for Dint Voice (built-in audio-source plugin).
//!
//! STUB: to be implemented.

use dint_plugin::{Permission, Plugin, PluginManifest, Registrar, Result};

pub const PLUGIN_ID: &str = "io.dint.microphone";

pub struct Microphone {
    manifest: PluginManifest,
}

impl Default for Microphone {
    fn default() -> Self {
        Self { manifest: PluginManifest::builtin(PLUGIN_ID, "Microphone", &[Permission::Microphone]) }
    }
}

impl Plugin for Microphone {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }
    fn register(&self, _r: &mut Registrar<'_>) -> Result<()> {
        let _ = Permission::ReadTranscripts;
        Ok(())
    }
}
