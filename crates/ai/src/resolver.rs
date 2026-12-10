//! One place that turns "task + overrides" into provider + model + kind,
//! for LLM tasks, voice modes and cloud speech-to-text.
//!
//! Inputs are a settings snapshot ([`AiSettings`]) and the secret store; the
//! network configuration comes from the settings. Built providers are cached
//! per (kind, base URL, key, local-only), so a voice mode with its own
//! provider does not build a new client for every dictation.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

use dint_modes::VoiceMode;
use dint_net::NetConfig;
use dint_plugin::LlmProvider;
use dint_secrets::SecretStore;

use crate::settings::{AiSettings, TASKS, build_provider, build_subscription, read_key};

/// A provider + model resolved for one task.
#[derive(Clone)]
pub struct Resolved {
    pub provider: Arc<dyn LlmProvider>,
    /// Provider kind (`openai`, `anthropic`, `custom`, ...).
    pub kind: String,
    pub model: String,
}

impl std::fmt::Debug for Resolved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Resolved").field("kind", &self.kind).field("model", &self.model).finish()
    }
}

/// What a caller wants instead of the task's configured choice. Empty
/// strings count as "not set".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overrides {
    pub provider: Option<String>,
    pub model: Option<String>,
    /// Explicit base URL (Settings "Test" before saving); otherwise
    /// [`AiSettings::base_url_for`] decides.
    pub base_url: Option<String>,
}

impl Overrides {
    /// Provider/model of a voice mode's AI step.
    pub fn from_mode(mode: &VoiceMode) -> Self {
        let llm = mode.llm.as_ref();
        Self {
            provider: llm.and_then(|l| l.provider.clone()),
            model: llm.and_then(|l| l.model.clone()),
            base_url: None,
        }
    }
}

fn set(v: &Option<String>) -> Option<&str> {
    v.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

/// Builds a provider (injectable for tests).
pub type BuildFn = dyn Fn(&str, Option<&str>, Option<String>, &NetConfig) -> Result<Arc<dyn LlmProvider>, String>
    + Send
    + Sync;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    kind: String,
    base_url: Option<String>,
    /// Hash of the API key, so the cache never holds another plain copy.
    key: Option<u64>,
    local_only: bool,
}

/// Resolves and caches providers. Cheap to share behind an `Arc`.
pub struct Resolver {
    build: Box<BuildFn>,
    cache: Mutex<HashMap<CacheKey, Arc<dyn LlmProvider>>>,
}

impl Default for Resolver {
    fn default() -> Self {
        Self::new()
    }
}

impl Resolver {
    pub fn new() -> Self {
        Self::with_builder(build_provider)
    }

    /// Use another provider factory (tests).
    pub fn with_builder(
        build: impl Fn(&str, Option<&str>, Option<String>, &NetConfig) -> Result<Arc<dyn LlmProvider>, String>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self { build: Box::new(build), cache: Mutex::new(HashMap::new()) }
    }

    /// Drop cached providers (after settings or keys change).
    pub fn clear(&self) {
        self.lock().clear();
    }

    /// Number of cached providers.
    pub fn cached(&self) -> usize {
        self.lock().len()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<CacheKey, Arc<dyn LlmProvider>>> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Provider of `kind` (empty = the global provider). `base_url` wins over
    /// the configured URL rule ([`AiSettings::base_url_for`]). Subscription
    /// kinds (`claude-subscription`, ...) use the login in `secrets`.
    pub fn provider(
        &self,
        settings: &AiSettings,
        secrets: Option<&Arc<dyn SecretStore>>,
        kind: &str,
        base_url: Option<&str>,
    ) -> Result<Arc<dyn LlmProvider>, String> {
        let kind = if kind.trim().is_empty() { settings.provider.as_str() } else { kind.trim() };
        let base = base_url
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .map(str::to_owned)
            .or_else(|| settings.base_url_for(kind));
        let net = settings.net();
        if let Some(sub) = dint_llm::Subscription::from_provider_id(kind) {
            // Not cached by key: the provider re-reads (and rotates) the login itself.
            let ck =
                CacheKey { kind: kind.to_owned(), base_url: None, key: None, local_only: net.local_only };
            if let Some(p) = self.lock().get(&ck) {
                return Ok(p.clone());
            }
            let p = build_subscription(sub, secrets, &net)?;
            self.lock().insert(ck, p.clone());
            return Ok(p);
        }
        let key = if kind == "none" || kind == dint_localai::PROVIDER_ID {
            None
        } else {
            read_key(secrets.map(|s| s.as_ref()), "llm", kind)
        };
        let ck = CacheKey {
            kind: kind.to_owned(),
            base_url: base.clone(),
            key: key.as_ref().map(|k| {
                let mut h = DefaultHasher::new();
                k.hash(&mut h);
                h.finish()
            }),
            local_only: net.local_only,
        };
        if let Some(p) = self.lock().get(&ck) {
            return Ok(p.clone());
        }
        let p = (self.build)(kind, base.as_deref(), key, &net)?;
        self.lock().insert(ck, p.clone());
        Ok(p)
    }

    /// Provider + model for `task` (`cleanup`, `autocorrect`, `summary`;
    /// unknown tasks use `cleanup`), with `overrides` applied:
    ///
    /// * provider: override, else the task's provider, else the global one;
    /// * model: override, else the task's model when the provider is the
    ///   task's, else the global model when it is the global provider;
    /// * base URL: override, else [`AiSettings::base_url_for`].
    pub fn resolve(
        &self,
        settings: &AiSettings,
        secrets: Option<&Arc<dyn SecretStore>>,
        task: &str,
        overrides: &Overrides,
    ) -> Result<Resolved, String> {
        let task = if TASKS.contains(&task) { task } else { "cleanup" };
        let (task_kind, task_model) = settings.task_choice(task);
        let kind = set(&overrides.provider).map(str::to_owned).unwrap_or(task_kind.clone());
        let model = match set(&overrides.model) {
            Some(m) => m.to_owned(),
            None if kind == task_kind => task_model,
            None if kind == settings.provider => settings.model.clone(),
            None => String::new(),
        };
        let provider = self.provider(settings, secrets, &kind, set(&overrides.base_url))?;
        if model.trim().is_empty() {
            return Err(format!("No model chosen for {task} in Settings → AI"));
        }
        Ok(Resolved { provider, kind, model })
    }

    /// The `cleanup` provider for a voice mode: the mode's own provider/model
    /// when set, else the `cleanup` task's choice.
    pub fn resolve_for_mode(
        &self,
        settings: &AiSettings,
        secrets: Option<&Arc<dyn SecretStore>>,
        mode: Option<&VoiceMode>,
    ) -> Result<Resolved, String> {
        let o = mode.map(Overrides::from_mode).unwrap_or_default();
        self.resolve(settings, secrets, "cleanup", &o)
    }
}

/// Speech engine + model chosen in Settings → AI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SttChoice {
    pub engine: String,
    pub model: String,
}

/// The cloud STT engine to use instead of the local one, when cloud
/// transcription is on, consented and its engine is registered
/// (`has_engine`). `None` = the local engine. Dictation and meetings both
/// use this, so they always agree.
pub fn stt_choice(settings: &AiSettings, has_engine: &dyn Fn(&str) -> bool) -> Option<SttChoice> {
    let engine = dint_llm::cloud_engine_id(&settings.stt_cloud);
    (settings.wants_cloud_stt() && has_engine(&engine))
        .then(|| SttChoice { engine, model: settings.stt_cloud_model.trim().to_owned() })
}

/// The cloud STT plugin to register, if configured (see [`crate::build_stt`]).
pub fn resolve_stt(
    settings: &AiSettings,
    secrets: Option<&dyn SecretStore>,
) -> Result<Option<dint_llm::OpenAiStt>, String> {
    crate::settings::build_stt(settings, secrets)
}
