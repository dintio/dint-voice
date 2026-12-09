//! Builds the plugin registry at startup: built-in plugins first, then
//! third-party plugins from the plugins folder that the user enabled.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use dint_plugin::builtin::{BasicCommands, Normalize, Vocabulary, VocabularyData};
use dint_plugin::process::ProcessPlugin;
use dint_plugin::{PluginManifest, Registry, Runtime};
use dint_store::{DataDirs, Store};

/// Settings key holding the ids of third-party plugins the user approved.
pub const ENABLED_KEY: &str = "plugins.enabled";
/// Settings key holding the ids of built-in plugins the user switched off.
pub const DISABLED_BUILTIN_KEY: &str = "plugins.disabled_builtin";

/// Reason shown for a third-party plugin the user has not approved yet.
pub const NOT_ENABLED: &str = "Not enabled";

/// A plugin found on disk that is not loaded, with the reason.
#[derive(Debug, Clone)]
pub struct Skipped {
    pub path: PathBuf,
    pub manifest: Option<PluginManifest>,
    pub reason: String,
}

pub struct Plugins {
    pub registry: Registry,
    /// Shared with the vocabulary plugin; refresh it after dictionary edits.
    pub vocabulary: Arc<RwLock<VocabularyData>>,
    pub skipped: Vec<Skipped>,
    /// Shared with the AI cleanup processor.
    pub ai: Arc<crate::ai::config::AiShared>,
}

pub fn builtins(
    dirs: &DataDirs,
    vocabulary: &Arc<RwLock<VocabularyData>>,
) -> Vec<Arc<dyn dint_plugin::Plugin>> {
    vec![
        Arc::new(dint_capture::Microphone::default()),
        Arc::new(dint_engine::TranscribeCpp::new(dirs.models())),
        Arc::new(dint_shortcuts::GlobalShortcuts::default()),
        Arc::new(dint_insertion::Insertion::default()),
        Arc::new(Normalize::default()),
        Arc::new(Vocabulary::new(vocabulary.clone())),
        Arc::new(BasicCommands::default()),
    ]
}

pub fn load(dirs: &DataDirs, store: &Store) -> Plugins {
    let mut registry = Registry::new();
    let vocabulary = Arc::new(RwLock::new(VocabularyData {
        dictionary: store.dictionary().unwrap_or_default(),
        snippets: store.snippets().unwrap_or_default(),
    }));

    let ai = Arc::new(crate::ai::config::AiShared::new(vocabulary.clone()));
    let mut all = builtins(dirs, &vocabulary);
    all.push(Arc::new(crate::ai::processor::LlmCleanup::new(ai.clone())));
    for p in all {
        if let Err(e) = registry.load(p) {
            tracing::error!(%e, "built-in plugin failed to load");
        }
    }
    let disabled: Vec<String> = store.setting(DISABLED_BUILTIN_KEY).ok().flatten().unwrap_or_default();
    for id in &disabled {
        registry.set_enabled(id, false);
    }

    let enabled: Vec<String> = store.setting(ENABLED_KEY).ok().flatten().unwrap_or_default();
    let mut skipped = Vec::new();
    for (path, manifest) in dint_plugin::discover(&dirs.plugins()) {
        let manifest = match manifest {
            Ok(m) => m,
            Err(e) => {
                skipped.push(Skipped { path, manifest: None, reason: e.to_string() });
                continue;
            }
        };
        if !enabled.contains(&manifest.id) {
            skipped.push(Skipped { path, manifest: Some(manifest), reason: NOT_ENABLED.into() });
            continue;
        }
        if let Err(e) = load_third_party(dirs, &mut registry, &path, &manifest) {
            tracing::warn!(plugin = %manifest.id, %e, "plugin failed to load");
            skipped.push(Skipped { path, manifest: Some(manifest), reason: e.to_string() });
        }
    }

    Plugins { registry, vocabulary, skipped, ai }
}

/// Start and register one third-party plugin from `path`.
pub fn load_third_party(
    dirs: &DataDirs,
    registry: &mut Registry,
    path: &Path,
    manifest: &PluginManifest,
) -> dint_plugin::Result<()> {
    match manifest.runtime {
        Runtime::Process { .. } => {
            // Plugin settings UI and keychain secrets come later; start with defaults.
            let data_dir = dirs.plugin_data(&manifest.id);
            let plugin = ProcessPlugin::new(path, manifest.clone(), HashMap::new(), data_dir)?;
            registry.load(Arc::new(plugin))
        }
        Runtime::Builtin => Err(dint_plugin::PluginError::Manifest("builtin runtime on disk".into())),
    }
}
