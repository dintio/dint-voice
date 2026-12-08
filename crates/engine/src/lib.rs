//! Speech recognition with transcribe-cpp and model management (built-in speech-engine plugin).
//!
//! STUB: to be implemented.

use dint_plugin::{Permission, Plugin, PluginManifest, Registrar, Result};

pub const PLUGIN_ID: &str = "io.dint.transcribe-cpp";

pub struct TranscribeCpp {
    manifest: PluginManifest,
}

impl Default for TranscribeCpp {
    fn default() -> Self {
        Self { manifest: PluginManifest::builtin(PLUGIN_ID, "Speech recognition (transcribe-cpp)", &[]) }
    }
}

impl Plugin for TranscribeCpp {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }
    fn register(&self, _r: &mut Registrar<'_>) -> Result<()> {
        let _ = Permission::ReadTranscripts;
        Ok(())
    }
}
