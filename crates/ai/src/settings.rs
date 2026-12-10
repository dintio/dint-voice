//! Settings → AI (no secrets) and how a provider is built from them.
//!
//! Loading/saving the settings is the host's job (it owns the store); this
//! module only holds the snapshot and the pure rules applied to it.

use std::collections::BTreeMap;
use std::sync::Arc;

use dint_llm::{Anthropic, CliProxy, CliProxyManagement, OpenAiCompatible, OpenAiStt, Preset};
use dint_net::NetConfig;
use dint_plugin::LlmProvider;
use dint_secrets::{SecretRef, SecretStore, SecretString};
use serde::{Deserialize, Serialize};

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
];
/// Cloud STT providers.
pub const STT_PROVIDERS: &[&str] = &["openai", "groq", "custom"];
/// Tasks with their own provider/model override (C3).
pub const TASKS: &[&str] = &["cleanup", "autocorrect", "summary"];
/// Extra secret accounts that are not an LLM provider.
pub const CLIPROXY_MANAGEMENT: &str = "cliproxy-management";
pub const CLIPROXY_DEFAULT_BASE: &str = "http://127.0.0.1:8317";
/// Provider kinds that are self-hosted at a user-specific address: an
/// override to one of them borrows the configured `llm.base_url`.
pub const SELF_HOSTED_KINDS: &[&str] = &["custom", "litellm"];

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

    /// Base URL for a provider kind. The rule:
    ///
    /// 1. `cliproxy` → the CLIProxyAPI URL (`llm.cliproxy.base_url` + `/v1`).
    /// 2. The global provider → the configured `llm.base_url` (if set).
    /// 3. A self-hosted kind ([`SELF_HOSTED_KINDS`]: `custom`, `litellm`) used as a
    ///    task or voice-mode override → also the configured `llm.base_url`
    ///    (there is only one URL field; these kinds have no useful public default).
    /// 4. Anything else → `None`: the provider's built-in default URL.
    pub fn base_url_for(&self, kind: &str) -> Option<String> {
        if kind == "cliproxy" {
            return Some(format!("{}/v1", self.cliproxy_base_url.trim_end_matches('/')));
        }
        let url = self.base_url.trim();
        (!url.is_empty() && (kind == self.provider || SELF_HOSTED_KINDS.contains(&kind)))
            .then(|| url.to_owned())
    }

    pub fn net(&self) -> NetConfig {
        NetConfig { local_only: self.local_only, ..NetConfig::default() }
    }

    /// Cloud speech-to-text is switched on and consented to.
    pub fn wants_cloud_stt(&self) -> bool {
        self.stt_engine == "cloud" && self.stt_consent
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

/// Build an LLM provider from settings + key. Prefer [`crate::Resolver`],
/// which caches the result.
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

/// Management client of the (experimental) CLIProxyAPI sidecar.
pub fn cliproxy_management(
    s: &AiSettings,
    secrets: Option<&dyn SecretStore>,
) -> Result<CliProxyManagement, String> {
    if !s.cliproxy_enabled {
        return Err("CLIProxyAPI is off in Settings → AI".into());
    }
    let key = read_key(secrets, "llm", CLIPROXY_MANAGEMENT).ok_or("CLIProxyAPI management key missing")?;
    CliProxyManagement::new(&s.cliproxy_base_url, key, &s.net()).map_err(|e| e.to_string())
}
