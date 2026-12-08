//! Live typing into the focused field (built-in text-inserter plugin).
//!
//! STUB: to be implemented.

use dint_plugin::{Permission, Plugin, PluginManifest, Registrar, Result};

pub const PLUGIN_ID: &str = "io.dint.insertion";

pub struct Insertion {
    manifest: PluginManifest,
}

impl Default for Insertion {
    fn default() -> Self {
        Self { manifest: PluginManifest::builtin(PLUGIN_ID, "Text insertion", &[Permission::InsertText]) }
    }
}

impl Plugin for Insertion {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }
    fn register(&self, _r: &mut Registrar<'_>) -> Result<()> {
        let _ = Permission::ReadTranscripts;
        Ok(())
    }
}
