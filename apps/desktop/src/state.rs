//! Shared application state, held in Tauri managed state.

use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

use dint_plugin::Registry;
use dint_plugin::builtin::VocabularyData;
use dint_store::{DataDirs, Store};

use crate::plugins::{Plugins, Skipped};

pub struct AppState {
    pub dirs: DataDirs,
    /// `rusqlite::Connection` is `!Sync`, so the store sits behind a mutex.
    pub store: Mutex<Store>,
    /// Shared with the dictation pipeline once it is wired in.
    pub registry: Arc<RwLock<Registry>>,
    /// Shared with the vocabulary plugin; refresh it after dictionary edits.
    #[allow(dead_code)] // used once the dictionary editor lands
    pub vocabulary: Arc<RwLock<VocabularyData>>,
    /// Plugins found on disk that are not loaded, with the reason.
    pub skipped: Mutex<Vec<Skipped>>,
}

impl AppState {
    pub fn new(dirs: DataDirs, store: Store, plugins: Plugins) -> Self {
        Self {
            dirs,
            store: Mutex::new(store),
            registry: Arc::new(RwLock::new(plugins.registry)),
            vocabulary: plugins.vocabulary,
            skipped: Mutex::new(plugins.skipped),
        }
    }

    /// Lock the store. A poisoned lock is recovered: the connection itself
    /// stays valid when a command panicked mid-query.
    pub fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn registry(&self) -> RwLockReadGuard<'_, Registry> {
        self.registry.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn registry_mut(&self) -> RwLockWriteGuard<'_, Registry> {
        self.registry.write().unwrap_or_else(|e| e.into_inner())
    }

    pub fn skipped(&self) -> MutexGuard<'_, Vec<Skipped>> {
        self.skipped.lock().unwrap_or_else(|e| e.into_inner())
    }
}
