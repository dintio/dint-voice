//! Settings → AI persistence and the state shared by the AI commands, the
//! dictation text job and `ai::complete`. Settings types, provider
//! construction and resolution live in the [`dint_ai`] crate.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use dint_ai::{Overrides, Resolved, Resolver, TextEnv};
use dint_llm::PendingLogin;
use dint_modes::VoiceMode;
use dint_plugin::builtin::VocabularyData;
use dint_secrets::SecretStore;
use dint_store::Store;

pub use dint_ai::{
    AiSettings, CLIPROXY_MANAGEMENT, LLM_PROVIDERS, STT_PROVIDERS, TASKS, save_subscription, secret_ref,
    subscription_tokens, write_key,
};

/// Settings plus the providers resolved from them (refreshed on every change).
#[derive(Clone, Default)]
pub struct AiConfig {
    pub settings: AiSettings,
    pub tasks: BTreeMap<String, Resolved>,
    /// Why a task has no provider (shown in Settings).
    pub errors: BTreeMap<String, String>,
}

impl AiConfig {
    pub fn build(resolver: &Resolver, settings: AiSettings, secrets: Option<&Arc<dyn SecretStore>>) -> Self {
        let mut tasks = BTreeMap::new();
        let mut errors = BTreeMap::new();
        for t in TASKS {
            match resolver.resolve(&settings, secrets, t, &Overrides::default()) {
                Ok(r) => {
                    tasks.insert((*t).to_owned(), r);
                }
                Err(e) => {
                    errors.insert((*t).to_owned(), e);
                }
            }
        }
        Self { settings, tasks, errors }
    }

    pub fn task(&self, task: &str) -> Result<&Resolved, String> {
        self.tasks.get(task).ok_or_else(|| {
            self.errors.get(task).cloned().unwrap_or_else(|| "No AI provider configured".to_owned())
        })
    }
}

/// State shared by the AI commands, the dictation text job and `ai::complete`.
/// Holds no per-dictation state: the voice mode travels with the dictation.
pub struct AiShared {
    pub config: RwLock<AiConfig>,
    pub resolver: Resolver,
    /// Picked by hand; wins over rules until cleared.
    pub mode_override: Mutex<Option<String>>,
    pub vocabulary: Arc<RwLock<VocabularyData>>,
    pub secrets: RwLock<Option<Arc<dyn SecretStore>>>,
    /// Subscription logins waiting for the pasted redirect URL, by OAuth state.
    pub pending_logins: Mutex<HashMap<String, (PendingLogin, std::time::Instant)>>,
}

impl AiShared {
    pub fn new(vocabulary: Arc<RwLock<VocabularyData>>) -> Self {
        Self {
            config: RwLock::new(AiConfig::default()),
            resolver: Resolver::new(),
            mode_override: Mutex::new(None),
            vocabulary,
            secrets: RwLock::new(None),
            pending_logins: Mutex::new(HashMap::new()),
        }
    }

    pub fn config(&self) -> AiConfig {
        self.config.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn secrets(&self) -> Option<Arc<dyn SecretStore>> {
        self.secrets.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_secrets(&self, s: Arc<dyn SecretStore>) {
        *self.secrets.write().unwrap_or_else(|e| e.into_inner()) = Some(s);
    }

    /// Rebuild providers from the stored settings and keys.
    pub fn refresh(&self, store: &Store) -> AiConfig {
        self.resolver.clear();
        let secrets = self.secrets();
        let cfg = AiConfig::build(&self.resolver, AiSettings::load(store), secrets.as_ref());
        *self.config.write().unwrap_or_else(|e| e.into_inner()) = cfg.clone();
        cfg
    }

    /// Provider + model for `task`, with `overrides` (see [`Resolver::resolve`]).
    /// Without overrides the task's provider resolved at the last refresh is
    /// used (no keychain read per call).
    pub fn resolve(&self, task: &str, overrides: &Overrides) -> Result<Resolved, String> {
        let cfg = self.config();
        if *overrides == Overrides::default() {
            let task = if TASKS.contains(&task) { task } else { "cleanup" };
            return cfg.task(task).cloned();
        }
        let settings = cfg.settings;
        let secrets = self.secrets();
        self.resolver.resolve(&settings, secrets.as_ref(), task, overrides)
    }

    pub fn mode_override(&self) -> Option<String> {
        self.mode_override.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_mode_override(&self, m: Option<String>) {
        *self.mode_override.lock().unwrap_or_else(|e| e.into_inner()) = m;
    }

    pub fn vocabulary_terms(&self) -> Vec<String> {
        let v = self.vocabulary.read().unwrap_or_else(|e| e.into_inner());
        v.dictionary.iter().map(|d| d.term.clone()).take(100).collect()
    }
}

impl TextEnv for AiShared {
    fn resolve(&self, task: &str, mode: Option<&VoiceMode>) -> Result<Resolved, String> {
        let o = mode.map(Overrides::from_mode).unwrap_or_default();
        AiShared::resolve(self, task, &o)
    }
    fn vocabulary(&self) -> Vec<String> {
        self.vocabulary_terms()
    }
    fn limits(&self) -> (Duration, f64) {
        let s = self.config().settings;
        (Duration::from_millis(u64::from(s.cleanup_budget_ms)), s.max_length_change)
    }
}
