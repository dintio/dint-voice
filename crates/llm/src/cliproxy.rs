//! CLIProxyAPI sidecar: subscription login exposed as an OpenAI-compatible
//! API on localhost (PLAN §8.2). Experimental and off by default.

use std::sync::Arc;

use dint_net::{NetClient, NetConfig, Profile};
use dint_plugin::{LlmProvider, PluginError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::openai::OpenAiInner;
use crate::{Capabilities, OpenAiCompatible, client, net_err, trim_base};

/// Management API prefix of the pinned CLIProxyAPI major version.
pub const MANAGEMENT_PREFIX: &str = "/v8/management";

/// LLM provider talking to the local proxy (`http://127.0.0.1:<port>/v1`).
pub struct CliProxy;

impl CliProxy {
    /// Build the provider plugin. The proxy is only ever reached on loopback.
    pub fn provider_plugin(base_url: &str, access_key: String, net: &NetConfig) -> Result<OpenAiCompatible> {
        let base = trim_base(base_url);
        let http = client(Profile::CliProxy, &NetConfig { local_only: true, ..net.clone() });
        http.check_url(&base).map_err(|e| net_err("CLIProxyAPI", e))?;
        let inner = OpenAiInner {
            name: "CLIProxyAPI (subscription)".into(),
            base,
            key: Some(access_key),
            caps: Capabilities { audio_in: false, vision: true, streaming: true, json_schema: true },
            extra_headers: vec![],
            http,
        };
        Ok(OpenAiCompatible::from_inner("io.dint.llm.cliproxy", "CLIProxyAPI (subscription)", inner))
    }
}

/// Providers the proxy can log in to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LoginProvider {
    Claude,
    Codex,
    Gemini,
    Antigravity,
    Copilot,
    Xai,
    Kimi,
}

impl LoginProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
            Self::Antigravity => "antigravity",
            Self::Copilot => "copilot",
            Self::Xai => "xai",
            Self::Kimi => "kimi",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthStart {
    pub url: String,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum AuthStatus {
    Pending,
    Ok,
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AuthFile {
    pub name: String,
    pub provider: Option<String>,
    pub email: Option<String>,
    pub disabled: bool,
}

/// Client for the proxy's management API (loopback only).
pub struct CliProxyManagement {
    base: String,
    secret: String,
    http: Arc<NetClient>,
}

impl CliProxyManagement {
    /// `base_url` is the proxy root, e.g. `http://127.0.0.1:8317`.
    pub fn new(base_url: &str, secret_key: String, net: &NetConfig) -> Result<Self> {
        let http = client(Profile::CliProxy, &NetConfig { local_only: true, ..net.clone() });
        let base = trim_base(base_url);
        http.check_url(&base).map_err(|e| net_err("CLIProxyAPI", e))?;
        Ok(Self { base, secret: secret_key, http })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{MANAGEMENT_PREFIX}{path}", self.base)
    }

    fn auth(&self) -> String {
        format!("Bearer {}", self.secret)
    }

    /// Start an OAuth login. Open `url` in the default browser, then poll [`Self::status`].
    pub fn start_login(&self, provider: LoginProvider) -> Result<AuthStart> {
        let a = self.auth();
        let v: Value = self
            .http
            .get_json(
                &self.url(&format!("/oauth/auth-url?provider={}", provider.as_str())),
                &[("Authorization", &a)],
            )
            .map_err(|e| net_err("CLIProxyAPI", e))?;
        let url = v.get("url").and_then(Value::as_str);
        let state = v.get("state").and_then(Value::as_str);
        match (url, state) {
            (Some(u), Some(s)) if u.starts_with("https://") => {
                Ok(AuthStart { url: u.into(), state: s.into() })
            }
            (Some(_), Some(_)) => {
                Err(PluginError::Failed("CLIProxyAPI: refusing non-https login url".into()))
            }
            _ => Err(PluginError::Failed("CLIProxyAPI: unexpected auth-url response".into())),
        }
    }

    /// Poll login status for `state`.
    pub fn status(&self, state: &str) -> Result<AuthStatus> {
        if !state.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(PluginError::Failed("CLIProxyAPI: invalid state".into()));
        }
        let a = self.auth();
        let v: Value = self
            .http
            .get_json(&self.url(&format!("/oauth/status?state={state}")), &[("Authorization", &a)])
            .map_err(|e| net_err("CLIProxyAPI", e))?;
        Ok(match v.get("status").and_then(Value::as_str) {
            Some("ok") => AuthStatus::Ok,
            Some("error") => {
                AuthStatus::Error(v.get("error").and_then(Value::as_str).unwrap_or("login failed").to_owned())
            }
            _ => AuthStatus::Pending,
        })
    }

    /// Linked accounts.
    pub fn auth_files(&self) -> Result<Vec<AuthFile>> {
        let a = self.auth();
        let v: Value = self
            .http
            .get_json(&self.url("/auth-files"), &[("Authorization", &a)])
            .map_err(|e| net_err("CLIProxyAPI", e))?;
        let list = v.get("files").and_then(Value::as_array).cloned().unwrap_or_default();
        Ok(list
            .iter()
            .filter_map(|f| {
                Some(AuthFile {
                    name: f.get("name")?.as_str()?.to_owned(),
                    provider: f
                        .get("provider")
                        .or_else(|| f.get("type"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    email: f.get("email").and_then(Value::as_str).map(str::to_owned),
                    disabled: f.get("disabled").and_then(Value::as_bool).unwrap_or(false),
                })
            })
            .collect())
    }

    /// Remove a linked account.
    pub fn delete_auth_file(&self, name: &str) -> Result<()> {
        if name.contains(['/', '\\']) || name.contains("..") || name.is_empty() {
            return Err(PluginError::Failed("CLIProxyAPI: invalid account name".into()));
        }
        let a = self.auth();
        self.http
            .send(dint_net::Method::DELETE, &self.url(&format!("/auth-files?name={name}")), |b| {
                b.header("Authorization", &a)
            })
            .map_err(|e| net_err("CLIProxyAPI", e))?;
        Ok(())
    }

    /// Models served by the proxy (via the OpenAI-compatible endpoint).
    pub fn provider(&self, access_key: String) -> Result<Arc<dyn LlmProvider>> {
        Ok(CliProxy::provider_plugin(&format!("{}/v1", self.base), access_key, &NetConfig::default())?
            .provider())
    }
}

#[cfg(test)]
mod tests {
    use dint_net::testing::{MockServer, Reply};
    use dint_plugin::{CompletionRequest, Message, Role};

    use super::*;

    #[test]
    fn refuses_remote_proxy() {
        assert!(
            CliProxy::provider_plugin("https://example.com/v1", "k".into(), &NetConfig::default()).is_err()
        );
        assert!(CliProxyManagement::new("http://10.0.0.1:8317", "s".into(), &NetConfig::default()).is_err());
    }

    #[test]
    fn login_flow() {
        let srv = MockServer::start(vec![
            Reply::json(200, r#"{"url":"https://claude.ai/oauth?x","state":"abc123"}"#),
            Reply::json(200, r#"{"status":"wait"}"#),
            Reply::json(200, r#"{"status":"ok"}"#),
            Reply::json(200, r#"{"files":[{"name":"claude-a.json","type":"claude","email":"a@b.c"}]}"#),
            Reply::json(200, r#"{}"#),
        ]);
        let m = CliProxyManagement::new(&srv.base(), "secret".into(), &NetConfig::default()).unwrap();
        let s = m.start_login(LoginProvider::Claude).unwrap();
        assert_eq!(s.state, "abc123");
        assert_eq!(m.status(&s.state).unwrap(), AuthStatus::Pending);
        assert_eq!(m.status(&s.state).unwrap(), AuthStatus::Ok);
        let files = m.auth_files().unwrap();
        assert_eq!(files[0].provider.as_deref(), Some("claude"));
        m.delete_auth_file("claude-a.json").unwrap();
        assert!(m.delete_auth_file("../x").is_err());
        assert!(m.status("a&b").is_err());
        let reqs = srv.requests();
        assert_eq!(reqs[0].path, "/v8/management/oauth/auth-url?provider=claude");
        assert_eq!(reqs[0].header("authorization").as_deref(), Some("Bearer secret"));
        assert_eq!(reqs[4].method, "DELETE");
    }

    #[test]
    fn rejects_non_https_login_url() {
        let srv = MockServer::start(vec![Reply::json(200, r#"{"url":"javascript:alert(1)","state":"s"}"#)]);
        let m = CliProxyManagement::new(&srv.base(), "s".into(), &NetConfig::default()).unwrap();
        assert!(m.start_login(LoginProvider::Codex).is_err());
    }

    #[test]
    fn proxy_chat() {
        let srv = MockServer::start(vec![Reply::json(200, r#"{"choices":[{"message":{"content":"ok"}}]}"#)]);
        let p = CliProxy::provider_plugin(&format!("{}/v1", srv.base()), "acc".into(), &NetConfig::default())
            .unwrap();
        let r = p
            .provider()
            .complete(&CompletionRequest {
                model: "m".into(),
                messages: vec![Message::text(Role::User, "x")],
                max_tokens: None,
                temperature: None,
                json_schema: None,
            })
            .unwrap();
        assert_eq!(r.text, "ok");
        assert_eq!(srv.requests()[0].header("authorization").as_deref(), Some("Bearer acc"));
    }
}
