//! AI settings (no secrets), provider construction and the resolved,
//! shared configuration used by the cleanup processor and `ai::complete`.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, RwLock};

use dint_llm::{
    Anthropic, CliProxy, OAuthTokens, OpenAiCompatible, OpenAiStt, PendingLogin, Preset, Subscription,
    SubscriptionAuth, SubscriptionProvider, TokenStore,
};
use dint_modes::VoiceMode;
use dint_net::NetConfig;
use dint_plugin::LlmProvider;
use dint_plugin::builtin::VocabularyData;
use dint_secrets::{SecretRef, SecretStore, SecretString};
use dint_store::Store;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// LLM providers the UI offers.
pub const LLM_PROVIDERS: &[&str] = &[
    "none",
    "openai",
    "openrouter",
    "groq",
    "ollama",
    "lmstudio",
    "litellm",
    "custom",
    "anthropic",
    "cliproxy",
    "claude-subscription",
    "codex-subscription",
];
/// Cloud STT providers.
pub const STT_PROVIDERS: &[&str] = &["openai", "groq", "custom"];
/// Tasks with their own provider/model override (C3).
pub const TASKS: &[&str] = &["cleanup", "autocorrect", "summary"];
/// Extra secret accounts that are not an LLM provider.
pub const CLIPROXY_MANAGEMENT: &str = "cliproxy-management";
pub const CLIPROXY_DEFAULT_BASE: &str = "http://127.0.0.1:8317";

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

/// Per-task override; empty provider = the global provider.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskOverride {
    pub provider: String,
    pub model: String,
}

/// Everything in Settings → AI. Never contains secrets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AiSettings {
    pub provider: String,
    pub base_url: String,
    pub model: String,
    pub tasks: BTreeMap<String, TaskOverride>,
    /// `local` or `cloud`.
    pub stt_engine: String,
    pub stt_cloud: String,
    pub stt_cloud_model: String,
    pub stt_base_url: String,
    /// The user agreed that audio is sent to the cloud STT provider.
    pub stt_consent: bool,
    pub local_only: bool,
    pub cleanup_budget_ms: u32,
    pub max_length_change: f64,
    pub cliproxy_enabled: bool,
    pub cliproxy_base_url: String,
}

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            provider: "none".into(),
            base_url: String::new(),
            model: String::new(),
            tasks: BTreeMap::new(),
            stt_engine: "local".into(),
            stt_cloud: "openai".into(),
            stt_cloud_model: "whisper-1".into(),
            stt_base_url: String::new(),
            stt_consent: false,
            local_only: false,
            cleanup_budget_ms: 2500,
            max_length_change: 0.4,
            cliproxy_enabled: false,
            cliproxy_base_url: CLIPROXY_DEFAULT_BASE.into(),
        }
    }
}

impl AiSettings {
    pub fn load(store: &Store) -> Self {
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
            cliproxy_base_url: s(keys::CLIPROXY_BASE, CLIPROXY_DEFAULT_BASE),
        }
    }

    /// Validate and persist. Values that look like API keys are refused.
    pub fn save(&self, store: &Store) -> Result<(), String> {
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

    /// Effective provider/model for a task.
    pub fn task_choice(&self, task: &str) -> (String, String) {
        match self.tasks.get(task) {
            Some(o) if !o.provider.is_empty() => {
                let model = if o.model.is_empty() && o.provider == self.provider {
                    self.model.clone()
                } else {
                    o.model.clone()
                };
                (o.provider.clone(), model)
            }
            Some(o) if !o.model.is_empty() => (self.provider.clone(), o.model.clone()),
            _ => (self.provider.clone(), self.model.clone()),
        }
    }

    /// Base URL for a provider kind: the configured one for the global provider.
    pub fn base_url_for(&self, kind: &str) -> Option<String> {
        if kind == "cliproxy" {
            return Some(format!("{}/v1", self.cliproxy_base_url.trim_end_matches('/')));
        }
        (kind == self.provider && !self.base_url.trim().is_empty()).then(|| self.base_url.trim().to_owned())
    }

    pub fn net(&self) -> NetConfig {
        NetConfig { local_only: self.local_only, ..NetConfig::default() }
    }
}

/// `llm.<provider>` / `stt.<provider>`.
pub fn secret_ref(scope: &str, provider: &str) -> Result<SecretRef, String> {
    let ok = match scope {
        "llm" => (LLM_PROVIDERS.contains(&provider) && provider != "none") || provider == CLIPROXY_MANAGEMENT,
        "stt" => STT_PROVIDERS.contains(&provider),
        _ => false,
    };
    if !ok {
        return Err(format!("unknown key {scope}.{provider}"));
    }
    Ok(SecretRef::app(format!("{scope}.{provider}")))
}

pub fn read_key(secrets: Option<&dyn SecretStore>, scope: &str, provider: &str) -> Option<String> {
    let r = secret_ref(scope, provider).ok()?;
    match secrets?.get(&r) {
        Ok(v) => v.map(|s| s.expose().to_owned()).filter(|s| !s.is_empty()),
        Err(e) => {
            tracing::warn!(%e, account = %r.account, "reading key failed");
            None
        }
    }
}

pub fn write_key(secrets: &dyn SecretStore, scope: &str, provider: &str, key: &str) -> Result<(), String> {
    let r = secret_ref(scope, provider)?;
    let key = key.trim();
    if key.is_empty() {
        return Err("The key is empty".into());
    }
    secrets.set(&r, &SecretString::new(key.to_owned())).map_err(|e| e.to_string())
}

pub fn is_loopback(url: &str) -> bool {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let host = rest.split(['/', '?']).next().unwrap_or("");
    let host = if host.starts_with('[') {
        host.split(']').next().unwrap_or("").trim_start_matches('[')
    } else {
        host.rsplit_once(':').map(|(h, _)| h).unwrap_or(host)
    };
    matches!(host, "localhost" | "127.0.0.1" | "::1") || host.starts_with("127.")
}

/// Whether a provider runs on this machine (allowed in local-only mode).
pub fn is_local(kind: &str, base_url: Option<&str>) -> bool {
    match kind {
        "cliproxy" => true,
        "anthropic" => base_url.is_some_and(is_loopback),
        k => match Preset::parse(k) {
            Some(p) => match base_url {
                Some(u) => is_loopback(u),
                None => p.is_local(),
            },
            None => false,
        },
    }
}

/// Build an LLM provider from settings + key.
pub fn build_provider(
    kind: &str,
    base_url: Option<&str>,
    key: Option<String>,
    net: &NetConfig,
) -> Result<Arc<dyn LlmProvider>, String> {
    if net.local_only && !is_local(kind, base_url) {
        return Err("Local-only mode is on: this provider is not on this computer".into());
    }
    match kind {
        "" | "none" => Err("No AI provider configured".into()),
        "anthropic" => {
            let key = key.ok_or("Anthropic: API key missing")?;
            Ok(Anthropic::new(key, base_url, net).provider())
        }
        "cliproxy" => {
            let base = base_url.map(str::to_owned).unwrap_or_else(|| format!("{CLIPROXY_DEFAULT_BASE}/v1"));
            Ok(CliProxy::provider_plugin(&base, key.unwrap_or_default(), net)
                .map_err(|e| e.to_string())?
                .provider())
        }
        k => {
            let preset = Preset::parse(k).ok_or_else(|| format!("unknown provider {k:?}"))?;
            if preset == Preset::Custom && base_url.is_none() {
                return Err("OpenAI-compatible: base URL missing".into());
            }
            if preset.needs_key() && key.is_none() {
                return Err(format!("{}: API key missing", preset.display_name()));
            }
            Ok(OpenAiCompatible::new(preset, base_url, key, net).provider())
        }
    }
}

/// Subscription login kept in the key store (`llm.<kind>`), rotated on refresh.
struct KeychainTokens {
    secrets: Arc<dyn SecretStore>,
    kind: &'static str,
}

impl TokenStore for KeychainTokens {
    fn load(&self) -> Option<OAuthTokens> {
        read_key(Some(self.secrets.as_ref()), "llm", self.kind).and_then(|s| OAuthTokens::from_json(&s))
    }
    fn save(&self, tokens: &OAuthTokens) {
        if let Err(e) = write_key(self.secrets.as_ref(), "llm", self.kind, &tokens.to_json()) {
            tracing::warn!(%e, kind = self.kind, "saving refreshed subscription login failed");
        }
    }
}

/// Stored subscription login (for the account shown in Settings).
pub fn subscription_tokens(secrets: Option<&dyn SecretStore>, sub: Subscription) -> Option<OAuthTokens> {
    read_key(secrets, "llm", sub.provider_id()).and_then(|s| OAuthTokens::from_json(&s))
}

pub fn save_subscription(
    secrets: &dyn SecretStore,
    sub: Subscription,
    t: &OAuthTokens,
) -> Result<(), String> {
    write_key(secrets, "llm", sub.provider_id(), &t.to_json())
}

/// Build an LLM provider of `kind`, reading its key (or subscription login) from `secrets`.
pub fn build_llm(
    kind: &str,
    base_url: Option<&str>,
    secrets: Option<&Arc<dyn SecretStore>>,
    net: &NetConfig,
) -> Result<Arc<dyn LlmProvider>, String> {
    if let Some(sub) = Subscription::from_provider_id(kind) {
        if net.local_only {
            return Err("Local-only mode is on: this provider is not on this computer".into());
        }
        let secrets = secrets.ok_or("The secure key store is not available")?;
        if subscription_tokens(Some(secrets.as_ref()), sub).is_none() {
            return Err(format!("{}: not signed in", sub.display_name()));
        }
        let store = Arc::new(KeychainTokens { secrets: secrets.clone(), kind: sub.provider_id() });
        let auth = Arc::new(SubscriptionAuth::new(sub, store, net));
        return Ok(SubscriptionProvider::new(auth, net).provider());
    }
    let key = if kind == "none" { None } else { read_key(secrets.map(|s| s.as_ref()), "llm", kind) };
    build_provider(kind, base_url, key, net)
}

/// Cloud STT plugin, if enabled, consented and allowed.
pub fn build_stt(s: &AiSettings, secrets: Option<&dyn SecretStore>) -> Result<Option<OpenAiStt>, String> {
    if s.stt_engine != "cloud" {
        return Ok(None);
    }
    if !s.stt_consent {
        return Err("Cloud transcription needs your consent".into());
    }
    let base = (!s.stt_base_url.trim().is_empty()).then(|| s.stt_base_url.trim().to_owned());
    if s.local_only && !base.as_deref().is_some_and(is_loopback) {
        return Err("Local-only mode is on: cloud transcription is off".into());
    }
    let key = read_key(secrets, "stt", &s.stt_cloud);
    let net = s.net();
    let model = s.stt_cloud_model.trim().to_owned();
    let models = if model.is_empty() { vec![] } else { vec![model] };
    let stt = match (s.stt_cloud.as_str(), base) {
        ("custom", None) => return Err("Custom speech provider: base URL missing".into()),
        (id, Some(base)) => OpenAiStt::new(id, "Cloud speech-to-text", &base, key, models, &net),
        ("groq", None) => OpenAiStt::groq(key.ok_or("Groq: API key missing")?, &net),
        (_, None) => OpenAiStt::openai(key.ok_or("OpenAI: API key missing")?, &net),
    };
    Ok(Some(stt))
}

/// A provider + model resolved for one task.
#[derive(Clone)]
pub struct Resolved {
    pub provider: Arc<dyn LlmProvider>,
    pub kind: String,
    pub model: String,
}

impl std::fmt::Debug for Resolved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Resolved").field("kind", &self.kind).field("model", &self.model).finish()
    }
}

/// Settings plus providers built from them (refreshed on every change).
#[derive(Clone, Default)]
pub struct AiConfig {
    pub settings: AiSettings,
    pub tasks: BTreeMap<String, Resolved>,
    /// Why a task has no provider (shown in Settings).
    pub errors: BTreeMap<String, String>,
}

impl AiConfig {
    pub fn build(settings: AiSettings, secrets: Option<&Arc<dyn SecretStore>>) -> Self {
        let net = settings.net();
        let mut tasks = BTreeMap::new();
        let mut errors = BTreeMap::new();
        for t in TASKS {
            let (kind, model) = settings.task_choice(t);
            let base = settings.base_url_for(&kind);
            match build_llm(&kind, base.as_deref(), secrets, &net) {
                Ok(provider) => {
                    tasks.insert((*t).to_owned(), Resolved { provider, kind, model });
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

/// State shared by the AI processor, the dictation hook and the commands.
pub struct AiShared {
    pub config: RwLock<AiConfig>,
    /// Mode of the running dictation (set when it starts).
    pub active_mode: Mutex<Option<VoiceMode>>,
    /// Speech engine of the running dictation.
    pub active_engine: Mutex<Option<String>>,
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
            active_mode: Mutex::new(None),
            active_engine: Mutex::new(None),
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
        let secrets = self.secrets();
        let cfg = AiConfig::build(AiSettings::load(store), secrets.as_ref());
        *self.config.write().unwrap_or_else(|e| e.into_inner()) = cfg.clone();
        cfg
    }

    pub fn active_mode(&self) -> Option<VoiceMode> {
        self.active_mode.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_active_mode(&self, m: Option<VoiceMode>) {
        *self.active_mode.lock().unwrap_or_else(|e| e.into_inner()) = m;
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
