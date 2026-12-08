//! Builds the plugin registry at startup: built-in plugins first, then
//! third-party plugins from the plugins folder that the user enabled.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use dint_plugin::builtin::{BasicCommands, Normalize, Vocabulary, VocabularyData};
use dint_plugin::process::ProcessPlugin;
use dint_plugin::{PluginManifest, Registry, Runtime};
use dint_store::{DataDirs, Store};

/// Settings key holding the ids of third-party plugins the user approved.
pub const ENABLED_KEY: &str = "plugins.enabled";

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
    #[allow(dead_code)] // used once the dictionary editor lands
    pub vocabulary: Arc<RwLock<VocabularyData>>,
    pub skipped: Vec<Skipped>,
}

pub fn load(dirs: &DataDirs, store: &Store) -> Plugins {
    let mut registry = Registry::new();
    let vocabulary = Arc::new(RwLock::new(VocabularyData {
        dictionary: store.dictionary().unwrap_or_default(),
        snippets: store.snippets().unwrap_or_default(),
    }));

    let builtins: Vec<Arc<dyn dint_plugin::Plugin>> = vec![
        Arc::new(Normalize::default()),
        Arc::new(Vocabulary::new(vocabulary.clone())),
        Arc::new(BasicCommands::default()),
    ];
    for p in builtins {
        if let Err(e) = registry.load(p) {
            tracing::error!(%e, "built-in plugin failed to load");
        }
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
            skipped.push(Skipped { path, manifest: Some(manifest), reason: "Not enabled".into() });
            continue;
        }
        let result = match manifest.runtime {
            Runtime::Process { .. } => {
                // Plugin settings UI and keychain secrets come later; start with defaults.
                let data_dir = dirs.plugin_data(&manifest.id);
                ProcessPlugin::new(&path, manifest.clone(), HashMap::new(), data_dir)
                    .and_then(|p| registry.load(Arc::new(p)))
            }
            Runtime::Builtin => Err(dint_plugin::PluginError::Manifest("builtin runtime on disk".into())),
        };
        if let Err(e) = result {
            tracing::warn!(plugin = %manifest.id, %e, "plugin failed to load");
            skipped.push(Skipped { path, manifest: Some(manifest), reason: e.to_string() });
        }
    }

    Plugins { registry, vocabulary, skipped }
}
