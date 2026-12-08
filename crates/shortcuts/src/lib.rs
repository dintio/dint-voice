//! Global keyboard shortcuts for Dint Voice (built-in shortcut-source plugin).
//!
//! STUB: to be implemented.

use dint_plugin::{Permission, Plugin, PluginManifest, Registrar, Result};

pub const PLUGIN_ID: &str = "io.dint.shortcuts";

pub struct GlobalShortcuts {
    manifest: PluginManifest,
}

impl Default for GlobalShortcuts {
    fn default() -> Self {
        Self { manifest: PluginManifest::builtin(PLUGIN_ID, "Global shortcuts", &[Permission::Shortcuts]) }
    }
}

impl Plugin for GlobalShortcuts {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }
    fn register(&self, _r: &mut Registrar<'_>) -> Result<()> {
        let _ = Permission::ReadTranscripts;
        Ok(())
    }
}
