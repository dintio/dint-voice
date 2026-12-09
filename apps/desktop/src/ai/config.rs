//! Settings → AI persistence and the state shared by the AI commands, the
//! dictation text job and `ai::complete`. Settings types, provider
//! construction and resolution live in the [`dint_ai`] crate.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use dint_ai::{Overrides, Resolved, Resolver, TextEnv};
use dint_modes::VoiceMode;
use dint_plugin::builtin::VocabularyData;
use dint_secrets::SecretStore;
use dint_store::Store;
use serde_json::{Value, json};

pub use dint_ai::{
    AiSettings, CLIPROXY_MANAGEMENT, LLM_PROVIDERS, STT_PROVIDERS, TASKS, TaskOverride, secret_ref, write_key,
};

pub mod keys {
    pub const PROVIDER: &str = "llm.provider";
    pub const BASE_URL: &str = "llm.base_url";
    pub const MODEL: &str = "llm.model";
    pub const STT_ENGINE: &str = "stt.engine";
    pub const STT_CLOUD: &str = "stt.cloud";
    pub const STT_CLOUD_MODEL: &str = "stt.cloud_model";
    pub const STT_BASE_URL: &str = "stt.base_url";
    pub const STT_CONSENT: &str = "stt.cloud_consent";
    pub const LOCAL_ONLY: &str = "privacy.local_only";
    pub const BUDGET: &str = "llm.cleanup.budget_ms";
    pub const MAX_CHANGE: &str = "llm.cleanup.max_length_change";
    pub const CLIPROXY_BASE: &str = "llm.cliproxy.base_url";
    pub const CLIPROXY_ENABLED: &str = "llm.cliproxy.enabled";
    pub fn task(task: &str) -> String {
        format!("llm.tasks.{task}")
    }
}

/// Load/save [`AiSettings`] from/to the settings table.
pub trait AiSettingsStore: Sized {
    fn load(store: &Store) -> Self;
    /// Validate and persist. Values that look like API keys are refused.
    fn save(&self, store: &Store) -> Result<(), String>;
}

impl AiSettingsStore for AiSettings {
    fn load(store: &Store) -> Self {
        let d = Self::default();
        let get = |k: &str| store.setting::<Value>(k).ok().flatten();
        let s = |k: &str, def: &str| get(k).and_then(|v| v.as_str().map(str::to_owned)).unwrap_or(def.into());
        let b = |k: &str, def: bool| get(k).and_then(|v| v.as_bool()).unwrap_or(def);
        let mut tasks = BTreeMap::new();
        for t in TASKS {
            if let Some(v) = get(&keys::task(t)) {
                let o = TaskOverride {
                    provider: v.get("provider").and_then(Value::as_str).unwrap_or_default().into(),
                    model: v.get("model").and_then(Value::as_str).unwrap_or_default().into(),
                };
                if o != TaskOverride::default() {
                    tasks.insert((*t).to_owned(), o);
                }
            }
        }
        Self {
            provider: s(keys::PROVIDER, &d.provider),
            base_url: s(keys::BASE_URL, ""),
            model: s(keys::MODEL, ""),
            tasks,
            stt_engine: if s(keys::STT_ENGINE, "local") == "cloud" { "cloud".into() } else { "local".into() },
            stt_cloud: s(keys::STT_CLOUD, &d.stt_cloud),
            stt_cloud_model: s(keys::STT_CLOUD_MODEL, &d.stt_cloud_model),
            stt_base_url: s(keys::STT_BASE_URL, ""),
            stt_consent: b(keys::STT_CONSENT, false),
            local_only: b(keys::LOCAL_ONLY, false),
            cleanup_budget_ms: get(keys::BUDGET).and_then(|v| v.as_u64()).map(|v| v as u32).unwrap_or(2500),
            max_length_change: get(keys::MAX_CHANGE).and_then(|v| v.as_f64()).unwrap_or(0.4),
            cliproxy_enabled: b(keys::CLIPROXY_ENABLED, false),
            cliproxy_base_url: s(keys::CLIPROXY_BASE, &d.cliproxy_base_url),
        }
    }

    fn save(&self, store: &Store) -> Result<(), String> {
        let check = |what: &str, v: &str| -> Result<(), String> {
            if dint_store::looks_like_secret(v) {
                return Err(format!("{what} looks like an API key; use the key field instead"));
            }
            Ok(())
        };
        if !LLM_PROVIDERS.contains(&self.provider.as_str()) {
            return Err(format!("unknown provider {:?}", self.provider));
        }
        if !STT_PROVIDERS.contains(&self.stt_cloud.as_str()) {
            return Err(format!("unknown speech provider {:?}", self.stt_cloud));
        }
        for (what, v) in [
            ("Base URL", &self.base_url),
            ("Model", &self.model),
            ("Speech model", &self.stt_cloud_model),
            ("Speech base URL", &self.stt_base_url),
            ("CLIProxyAPI URL", &self.cliproxy_base_url),
        ] {
            check(what, v)?;
        }
        for url in [&self.base_url, &self.stt_base_url, &self.cliproxy_base_url] {
            if !url.is_empty() && !(url.starts_with("http://") || url.starts_with("https://")) {
                return Err(format!("{url:?} is not an http(s) URL"));
            }
        }
        let mut pairs: Vec<(String, Value)> = vec![
            (keys::PROVIDER.into(), json!(self.provider)),
            (keys::BASE_URL.into(), json!(self.base_url.trim())),
            (keys::MODEL.into(), json!(self.model.trim())),
            (keys::STT_ENGINE.into(), json!(if self.stt_engine == "cloud" { "cloud" } else { "local" })),
            (keys::STT_CLOUD.into(), json!(self.stt_cloud)),
            (keys::STT_CLOUD_MODEL.into(), json!(self.stt_cloud_model.trim())),
            (keys::STT_BASE_URL.into(), json!(self.stt_base_url.trim())),
            (keys::STT_CONSENT.into(), json!(self.stt_consent)),
            (keys::LOCAL_ONLY.into(), json!(self.local_only)),
            (keys::BUDGET.into(), json!(self.cleanup_budget_ms.clamp(300, 30_000))),
            (keys::MAX_CHANGE.into(), json!(self.max_length_change.clamp(0.05, 5.0))),
            (keys::CLIPROXY_ENABLED.into(), json!(self.cliproxy_enabled)),
            (keys::CLIPROXY_BASE.into(), json!(self.cliproxy_base_url.trim())),
        ];
        for t in TASKS {
            let o = self.tasks.get(*t).cloned().unwrap_or_default();
            if !o.provider.is_empty() && !LLM_PROVIDERS.contains(&o.provider.as_str()) {
                return Err(format!("unknown provider {:?} for {t}", o.provider));
            }
            check("Model", &o.model)?;
            pairs.push((keys::task(t), json!({ "provider": o.provider, "model": o.model, "fallback": [] })));
        }
        for (k, v) in pairs {
            store.set_setting(&k, &v).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

/// Settings plus the providers resolved from them (refreshed on every change).
#[derive(Clone, Default)]
pub struct AiConfig {
    pub settings: AiSettings,
    pub tasks: BTreeMap<String, Resolved>,
    /// Why a task has no provider (shown in Settings).
    pub errors: BTreeMap<String, String>,
}

impl AiConfig {
    pub fn build(resolver: &Resolver, settings: AiSettings, secrets: Option<&dyn SecretStore>) -> Self {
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
}

impl AiShared {
    pub fn new(vocabulary: Arc<RwLock<VocabularyData>>) -> Self {
        Self {
            config: RwLock::new(AiConfig::default()),
            resolver: Resolver::new(),
            mode_override: Mutex::new(None),
            vocabulary,
            secrets: RwLock::new(None),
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
        let cfg = AiConfig::build(&self.resolver, AiSettings::load(store), secrets.as_deref());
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
        self.resolver.resolve(&settings, secrets.as_deref(), task, overrides)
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
