//! Built-in AI providers for Dint Voice.
//!
//! * [`OpenAiCompatible`] for OpenAI, OpenRouter, Groq, Ollama, LM Studio,
//!   LiteLLM or any other `/v1/chat/completions` server.
//! * [`Anthropic`] for the `/v1/messages` API.
//! * [`CliProxy`] for the optional CLIProxyAPI sidecar (subscription login),
//!   plus [`CliProxyManagement`] for OAuth login and account management.
//! * [`SubscriptionProvider`] for signing in with a Claude or ChatGPT
//!   subscription directly (OAuth + PKCE, paste the redirect URL back).
//! * [`OpenAiStt`] for cloud speech-to-text via `/v1/audio/transcriptions`
//!   (OpenAI, Groq, a self-hosted faster-whisper server, ...).
//!
//! STT and LLM are separate on purpose: never assume an LLM accepts audio.
//! API keys are passed in by the host (it reads them from `dint-secrets`);
//! this crate never stores them anywhere.
//!
//! Every provider is a regular [`dint_plugin::Plugin`] with the `network`
//! permission, so it goes through the same registry as third-party plugins.

mod anthropic;
mod cliproxy;
mod openai;
pub mod prompts;
mod stt;
mod subscription;
mod wav;

use std::sync::Arc;

pub use anthropic::Anthropic;
pub use cliproxy::{AuthFile, AuthStart, AuthStatus, CliProxy, CliProxyManagement, LoginProvider};
pub use openai::OpenAiCompatible;
pub use stt::{OpenAiStt, STT_ENGINE_ID, STT_PLUGIN_PREFIX, cloud_engine_id, is_cloud_engine, stt_plugin_id};
pub use subscription::{
    OAuthTokens, PendingLogin, Subscription, SubscriptionAuth, SubscriptionProvider, TokenStore,
    finish_login, parse_redirect, refresh_tokens, start_login,
};
pub use wav::encode_wav_16;

use dint_net::{NetClient, NetConfig, NetError, Profile};
use dint_plugin::PluginError;

/// What a provider/model can do. The UI hides options a provider lacks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Capabilities {
    /// Accepts audio input in chat (rare; never assumed).
    pub audio_in: bool,
    /// Accepts images (screen context, §6).
    pub vision: bool,
    pub streaming: bool,
    /// Native JSON-schema structured output.
    pub json_schema: bool,
}

/// Known OpenAI-compatible endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Preset {
    OpenAi,
    OpenRouter,
    Groq,
    Ollama,
    LmStudio,
    LiteLlm,
    Custom,
}

impl Preset {
    pub const ALL: [Preset; 7] = [
        Self::OpenAi,
        Self::OpenRouter,
        Self::Groq,
        Self::Ollama,
        Self::LmStudio,
        Self::LiteLlm,
        Self::Custom,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::OpenRouter => "openrouter",
            Self::Groq => "groq",
            Self::Ollama => "ollama",
            Self::LmStudio => "lmstudio",
            Self::LiteLlm => "litellm",
            Self::Custom => "custom",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::OpenAi => "OpenAI",
            Self::OpenRouter => "OpenRouter",
            Self::Groq => "Groq",
            Self::Ollama => "Ollama (local)",
            Self::LmStudio => "LM Studio (local)",
            Self::LiteLlm => "LiteLLM gateway",
            Self::Custom => "OpenAI-compatible",
        }
    }

    /// Default base URL, ending in `/v1`.
    pub fn base_url(self) -> &'static str {
        match self {
            Self::OpenAi => "https://api.openai.com/v1",
            Self::OpenRouter => "https://openrouter.ai/api/v1",
            Self::Groq => "https://api.groq.com/openai/v1",
            Self::Ollama => "http://127.0.0.1:11434/v1",
            Self::LmStudio => "http://127.0.0.1:1234/v1",
            Self::LiteLlm => "http://127.0.0.1:4000/v1",
            Self::Custom => "",
        }
    }

    /// Local presets work in local-only mode and need no key.
    pub fn is_local(self) -> bool {
        matches!(self, Self::Ollama | Self::LmStudio)
    }

    pub fn needs_key(self) -> bool {
        matches!(self, Self::OpenAi | Self::OpenRouter | Self::Groq)
    }

    pub fn capabilities(self) -> Capabilities {
        match self {
            Self::OpenAi => {
                Capabilities { audio_in: false, vision: true, streaming: true, json_schema: true }
            }
            Self::OpenRouter | Self::LiteLlm => {
                Capabilities { audio_in: false, vision: true, streaming: true, json_schema: true }
            }
            Self::Groq => {
                Capabilities { audio_in: false, vision: false, streaming: true, json_schema: false }
            }
            Self::Ollama | Self::LmStudio | Self::Custom => {
                Capabilities { audio_in: false, vision: false, streaming: true, json_schema: true }
            }
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id() == s)
    }
}

/// Map a network error to a plugin error with a user-facing message.
pub(crate) fn net_err(provider: &str, e: NetError) -> PluginError {
    let msg = match &e {
        NetError::Http { status: 401 | 403, .. } => format!("{provider}: API key rejected ({e})"),
        NetError::Http { status: 404, .. } => format!("{provider}: model or endpoint not found ({e})"),
        NetError::Http { status: 429, .. } => format!("{provider}: rate limited, try again later"),
        NetError::Blocked(h) => format!("{provider}: {h} blocked by local-only mode"),
        NetError::Transport(_) => format!("{provider}: cannot reach server ({e})"),
        _ => format!("{provider}: {e}"),
    };
    PluginError::Failed(msg)
}

pub(crate) fn client(profile: Profile, cfg: &NetConfig) -> Arc<NetClient> {
    Arc::new(NetClient::new(profile, cfg.clone()).expect("http client config is valid"))
}

pub(crate) fn trim_base(url: &str) -> String {
    url.trim_end_matches('/').to_owned()
}

/// Extract the first JSON object/array from model output (models sometimes
/// wrap JSON in prose or ``` fences).
pub fn extract_json(text: &str) -> Option<serde_json::Value> {
    let t = text.trim();
    if let Ok(v) = serde_json::from_str(t) {
        return Some(v);
    }
    let start = t.find(['{', '['])?;
    let open = t.as_bytes()[start];
    let close = if open == b'{' { '}' } else { ']' };
    let end = t.rfind(close)?;
    serde_json::from_str(&t[start..=end]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_roundtrip() {
        for p in Preset::ALL {
            assert_eq!(Preset::parse(p.id()), Some(p));
            assert!(!p.capabilities().audio_in, "never assume audio for {p:?}");
        }
        assert!(Preset::Ollama.is_local());
        assert!(Preset::OpenAi.needs_key());
    }

    #[test]
    fn json_extraction() {
        assert_eq!(extract_json(r#"{"a":1}"#).unwrap()["a"], 1);
        assert_eq!(extract_json("Sure!\n```json\n{\"a\": [1,2]}\n```").unwrap()["a"][1], 2);
        assert!(extract_json("no json").is_none());
    }
}
