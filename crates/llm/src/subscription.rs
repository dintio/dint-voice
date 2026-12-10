//! Subscription login (Claude Pro/Max, ChatGPT Plus/Pro) without a proxy.
//!
//! Same flow CLIProxyAPI and the official CLIs use: OAuth 2 authorization
//! code + PKCE. [`start_login`] builds the login URL; the user signs in in the
//! browser, which then redirects to `http://localhost:<port>/...?code=..&state=..`.
//! Nothing listens there: the user copies that URL (or the code) back into the
//! app and [`finish_login`] exchanges it for tokens. [`SubscriptionAuth`]
//! refreshes the access token when it is about to expire and writes rotated
//! tokens back through a [`TokenStore`].
//!
//! Experimental: using a consumer subscription outside the vendor's own apps
//! may violate the provider's terms.

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use dint_net::{NetClient, NetConfig, Profile};
use dint_plugin::{
    CompletionRequest, CompletionResponse, ContentPart, LlmProvider, ModelInfo, PluginError, Result, Role,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::anthropic::{ANTHROPIC_BASE, messages_body, parse_messages};
use crate::{client, net_err};

/// Refresh this many seconds before the access token expires.
const REFRESH_SKEW_SECS: u64 = 300;
/// One lock per subscription around refresh, sign-in and sign-out: refresh
/// tokens rotate, so two parallel refreshes (or a refresh racing a sign-out)
/// would lose the login.
static LOGIN_LOCKS: [Mutex<()>; 2] = [Mutex::new(()), Mutex::new(())];

const CLAUDE_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const CLAUDE_AUTHORIZE_URL: &str = "https://claude.ai/oauth/authorize";
const CLAUDE_TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
const CLAUDE_REDIRECT_URI: &str = "http://localhost:54545/callback";
const CLAUDE_SCOPE: &str = "org:create_api_key user:profile user:inference user:sessions:claude_code user:mcp_servers user:file_upload";
const CLAUDE_REFRESH_SCOPE: &str =
    "user:profile user:inference user:sessions:claude_code user:mcp_servers user:file_upload";
const CLAUDE_CLI_VERSION: &str = "2.1.322";
const CLAUDE_IDENTITY: &str = "You are Claude Code, Anthropic's official CLI for Claude.";

const CODEX_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const CODEX_AUTHORIZE_URL: &str = "https://auth.openai.com/oauth/authorize";
const CODEX_TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
const CODEX_REDIRECT_URI: &str = "http://localhost:1455/auth/callback";
const CODEX_SCOPE: &str = "openid profile email offline_access";
const CODEX_BASE: &str = "https://chatgpt.com/backend-api/codex";
const CODEX_JWT_CLAIM: &str = "https://api.openai.com/auth";
/// The ChatGPT backend has no public model list; these are the Codex models.
const CODEX_MODELS: &[&str] = &[
    "gpt-6.2-sol",
    "gpt-6.2-astra",
    "gpt-6.1-sol",
    "gpt-6.1-terra",
    "gpt-6-sol",
    "gpt-6-astra",
    "gpt-6-luna",
    "gpt-5.6-sol",
    "gpt-5.6-terra",
    "gpt-5.6-luna",
    "gpt-5.5",
];

/// Subscriptions you can sign in to directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum Subscription {
    /// Claude Pro / Max.
    Claude,
    /// ChatGPT Plus / Pro (Codex).
    Codex,
}

impl Subscription {
    pub const ALL: [Subscription; 2] = [Self::Claude, Self::Codex];

    /// Provider kind used in settings and the key store.
    pub fn provider_id(self) -> &'static str {
        match self {
            Self::Claude => "claude-subscription",
            Self::Codex => "codex-subscription",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude subscription (Pro/Max)",
            Self::Codex => "ChatGPT subscription (Plus/Pro)",
        }
    }

    pub fn from_provider_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.provider_id() == id)
    }

    /// Where the browser lands after login (the URL the user copies back).
    pub fn redirect_uri(self) -> &'static str {
        match self {
            Self::Claude => CLAUDE_REDIRECT_URI,
            Self::Codex => CODEX_REDIRECT_URI,
        }
    }

    fn token_url(self) -> &'static str {
        match self {
            Self::Claude => CLAUDE_TOKEN_URL,
            Self::Codex => CODEX_TOKEN_URL,
        }
    }

    /// Run `f` while holding this subscription's login lock. Use it for anything
    /// that writes the stored login (sign-in, sign-out) so it cannot interleave
    /// with a token refresh.
    pub fn with_login_lock<R>(self, f: impl FnOnce() -> R) -> R {
        let _guard = LOGIN_LOCKS[self as usize].lock().unwrap_or_else(|e| e.into_inner());
        f()
    }
}

/// Stored login. Serialised as JSON into the key store; never logged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthTokens {
    pub access: String,
    pub refresh: String,
    /// Unix seconds.
    pub expires_at: u64,
    /// ChatGPT account (sent as `chatgpt-account-id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// Unix seconds after which to refresh (0: five minutes before `expires_at`).
    #[serde(default)]
    pub refresh_at: u64,
}

impl std::fmt::Debug for OAuthTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthTokens")
            .field("expires_at", &self.expires_at)
            .field("email", &self.email)
            .finish_non_exhaustive()
    }
}

impl OAuthTokens {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("tokens serialise")
    }

    pub fn from_json(s: &str) -> Option<Self> {
        serde_json::from_str(s).ok()
    }

    fn fresh(&self, now: u64) -> bool {
        let refresh_at = if self.refresh_at > 0 {
            self.refresh_at
        } else {
            self.expires_at.saturating_sub(REFRESH_SKEW_SECS)
        };
        now < refresh_at
    }
}

/// A login in progress: keep it until the user pastes the redirect URL.
#[derive(Clone, PartialEq, Eq)]
pub struct PendingLogin {
    pub subscription: Subscription,
    /// Open this in the browser.
    pub url: String,
    pub state: String,
    verifier: String,
    token_url: String,
}

impl std::fmt::Debug for PendingLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingLogin")
            .field("subscription", &self.subscription)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// Build the login URL (PKCE S256, random state).
pub fn start_login(subscription: Subscription) -> Result<PendingLogin> {
    let verifier = b64url_encode(&random::<32>()?);
    let challenge = b64url_encode(&sha256(verifier.as_bytes()));
    let state = b64url_encode(&random::<24>()?);
    let mut params: Vec<(&str, &str)> = vec![
        ("response_type", "code"),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("state", &state),
        ("redirect_uri", subscription.redirect_uri()),
    ];
    let base = match subscription {
        Subscription::Claude => {
            params.extend([("code", "true"), ("client_id", CLAUDE_CLIENT_ID), ("scope", CLAUDE_SCOPE)]);
            CLAUDE_AUTHORIZE_URL
        }
        Subscription::Codex => {
            params.extend([
                ("client_id", CODEX_CLIENT_ID),
                ("scope", CODEX_SCOPE),
                ("prompt", "login"),
                ("id_token_add_organizations", "true"),
                ("codex_cli_simplified_flow", "true"),
            ]);
            CODEX_AUTHORIZE_URL
        }
    };
    let url = url::Url::parse_with_params(base, &params)
        .map_err(|e| PluginError::Failed(format!("login url: {e}")))?
        .to_string();
    Ok(PendingLogin { subscription, url, state, verifier, token_url: subscription.token_url().to_owned() })
}

impl PendingLogin {
    /// Exchange the code at another token endpoint (tests).
    pub fn with_token_url(mut self, url: &str) -> Self {
        self.token_url = url.to_owned();
        self
    }
}

/// Pull `code` (and `state`, if present) out of what the user pasted: the full
/// redirect URL, a `code=..&state=..` query, `code#state`, or the bare code.
pub fn parse_redirect(input: &str) -> (Option<String>, Option<String>) {
    let v = input.trim();
    if v.is_empty() {
        return (None, None);
    }
    let from_pairs = |q: &str| {
        let mut code = None;
        let mut state = None;
        for (k, val) in url::form_urlencoded::parse(q.as_bytes()) {
            match k.as_ref() {
                "code" => code = Some(val.into_owned()),
                "state" => state = Some(val.into_owned()),
                _ => {}
            }
        }
        (code, state)
    };
    if let Ok(u) = url::Url::parse(v)
        && u.has_host()
    {
        return from_pairs(u.query().unwrap_or(""));
    }
    // `localhost:1455/auth/callback?code=…` (no scheme) or a bare `?code=…&state=…`.
    if let Some((_, query)) = v.split_once('?') {
        return from_pairs(query.split('#').next().unwrap_or(""));
    }
    if v.contains("code=") {
        return from_pairs(v);
    }
    if let Some((code, state)) = v.split_once('#') {
        return (Some(code.to_owned()), Some(state.to_owned()).filter(|s| !s.is_empty()));
    }
    (Some(v.to_owned()), None)
}

/// Exchange the pasted redirect URL / code for tokens.
pub fn finish_login(pending: &PendingLogin, pasted: &str, net: &NetConfig) -> Result<OAuthTokens> {
    let (code, state) = parse_redirect(pasted);
    if let Some(err) = pasted_error(pasted) {
        return Err(PluginError::Failed(format!("Login was not completed: {err}")));
    }
    let code = code.filter(|c| !c.is_empty()).ok_or_else(|| {
        PluginError::Failed(
            "No authorization code found. Paste the full URL from the browser address bar.".into(),
        )
    })?;
    // A pasted URL must carry our state; only a bare code (no URL) may omit it.
    let looks_like_url = pasted.contains("code=");
    if state.as_deref() != Some(pending.state.as_str()) && (looks_like_url || state.is_some()) {
        return Err(PluginError::Failed(
            "This URL belongs to another login attempt. Start the login again.".into(),
        ));
    }
    let http = client(Profile::Llm, net);
    match pending.subscription {
        Subscription::Claude => {
            let body = json!({
                "grant_type": "authorization_code",
                "code": code,
                "redirect_uri": CLAUDE_REDIRECT_URI,
                "client_id": CLAUDE_CLIENT_ID,
                "code_verifier": pending.verifier,
                "state": pending.state,
            });
            let v: Value = http
                .post_json(&pending.token_url, &[("Accept", "application/json")], &body)
                .map_err(|e| login_err("Claude", e))?;
            claude_tokens(&v, None)
        }
        Subscription::Codex => {
            let form = [
                ("grant_type", "authorization_code"),
                ("client_id", CODEX_CLIENT_ID),
                ("code", &code),
                ("code_verifier", &pending.verifier),
                ("redirect_uri", CODEX_REDIRECT_URI),
            ];
            let v = post_form(&http, &pending.token_url, &form).map_err(|e| login_err("ChatGPT", e))?;
            codex_tokens(&v, None)
        }
    }
}

fn pasted_error(pasted: &str) -> Option<String> {
    let u = url::Url::parse(pasted.trim()).ok()?;
    let mut err = None;
    let mut desc = None;
    for (k, v) in u.query_pairs() {
        match k.as_ref() {
            "error" => err = Some(v.into_owned()),
            "error_description" => desc = Some(v.into_owned()),
            _ => {}
        }
    }
    err.map(|e| desc.map(|d| format!("{e}: {d}")).unwrap_or(e))
}

fn login_err(who: &str, e: dint_net::NetError) -> PluginError {
    match e.status() {
        Some(400 | 401 | 403) => PluginError::Failed(format!(
            "{who}: the login code was rejected (expired or already used). Start the login again."
        )),
        _ => net_err(who, e),
    }
}

fn post_form(http: &NetClient, url: &str, form: &[(&str, &str)]) -> dint_net::Result<Value> {
    let resp = http.send(dint_net::Method::POST, url, |b| {
        b.header("Accept", "application/json")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(url::form_urlencoded::Serializer::new(String::new()).extend_pairs(form).finish())
    })?;
    dint_net::decode(resp)
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn str_field(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// (access, refresh, expires_at, refresh_at)
fn token_fields(v: &Value, who: &str, old_refresh: Option<&str>) -> Result<(String, String, u64, u64)> {
    let access = str_field(v, "access_token")
        .ok_or_else(|| PluginError::Failed(format!("{who}: token response without access_token")))?;
    let refresh = str_field(v, "refresh_token")
        .or_else(|| old_refresh.map(str::to_owned))
        .ok_or_else(|| PluginError::Failed(format!("{who}: token response without refresh_token")))?;
    let expires_in = v.get("expires_in").and_then(Value::as_u64).unwrap_or(3600);
    Ok((access, refresh, now() + expires_in, now() + expires_in - REFRESH_SKEW_SECS.min(expires_in / 2)))
}

fn claude_tokens(v: &Value, old: Option<&OAuthTokens>) -> Result<OAuthTokens> {
    let (access, refresh, expires_at, refresh_at) =
        token_fields(v, "Claude", old.map(|o| o.refresh.as_str()))?;
    let email = v
        .get("account")
        .and_then(|a| str_field(a, "email_address"))
        .or_else(|| old.and_then(|o| o.email.clone()));
    Ok(OAuthTokens { access, refresh, expires_at, account_id: None, email, refresh_at })
}

fn codex_tokens(v: &Value, old: Option<&OAuthTokens>) -> Result<OAuthTokens> {
    let (access, refresh, expires_at, refresh_at) =
        token_fields(v, "ChatGPT", old.map(|o| o.refresh.as_str()))?;
    let claims = jwt_claims(&access);
    let account_id = claims
        .as_ref()
        .and_then(|c| c.get(CODEX_JWT_CLAIM))
        .and_then(|a| str_field(a, "chatgpt_account_id"))
        .or_else(|| old.and_then(|o| o.account_id.clone()))
        .ok_or_else(|| PluginError::Failed("ChatGPT: no ChatGPT account in the login token".into()))?;
    let email = str_field(v, "id_token")
        .and_then(|t| jwt_claims(&t))
        .and_then(|c| str_field(&c, "email"))
        .or_else(|| old.and_then(|o| o.email.clone()));
    Ok(OAuthTokens { access, refresh, expires_at, account_id: Some(account_id), email, refresh_at })
}

/// Use the refresh token at `token_url` (normally the vendor's).
fn refresh_at(
    subscription: Subscription,
    old: &OAuthTokens,
    token_url: &str,
    net: &NetConfig,
) -> Result<OAuthTokens> {
    let http = client(Profile::Llm, net);
    match subscription {
        Subscription::Claude => {
            let body = json!({
                "grant_type": "refresh_token",
                "client_id": CLAUDE_CLIENT_ID,
                "refresh_token": old.refresh,
                "scope": CLAUDE_REFRESH_SCOPE,
            });
            let v: Value = http
                .post_json(token_url, &[("Accept", "application/json")], &body)
                .map_err(|e| refresh_err("Claude", e))?;
            claude_tokens(&v, Some(old))
        }
        Subscription::Codex => {
            let form = [
                ("grant_type", "refresh_token"),
                ("client_id", CODEX_CLIENT_ID),
                ("refresh_token", &old.refresh),
                ("scope", "openid profile email"),
            ];
            let v = post_form(&http, token_url, &form).map_err(|e| refresh_err("ChatGPT", e))?;
            codex_tokens(&v, Some(old))
        }
    }
}

/// Use the refresh token to get a new access token.
pub fn refresh_tokens(subscription: Subscription, old: &OAuthTokens, net: &NetConfig) -> Result<OAuthTokens> {
    refresh_at(subscription, old, subscription.token_url(), net)
}

fn refresh_err(who: &str, e: dint_net::NetError) -> PluginError {
    match e.status() {
        Some(400 | 401 | 403) => {
            PluginError::Failed(format!("{who}: the login expired. Sign in again in Settings → AI."))
        }
        _ => net_err(who, e),
    }
}

/// Where a login is kept (the app uses the keychain).
pub trait TokenStore: Send + Sync {
    fn load(&self) -> Option<OAuthTokens>;
    /// Must persist or fail: a rotated refresh token that is not saved is lost.
    fn save(&self, tokens: &OAuthTokens) -> std::result::Result<(), String>;
}

/// Keeps the access token fresh. Cheap to share between providers.
pub struct SubscriptionAuth {
    subscription: Subscription,
    store: Arc<dyn TokenStore>,
    cached: Mutex<Option<OAuthTokens>>,
    net: NetConfig,
    token_url: String,
}

impl SubscriptionAuth {
    pub fn new(subscription: Subscription, store: Arc<dyn TokenStore>, net: &NetConfig) -> Self {
        Self {
            subscription,
            store,
            cached: Mutex::new(None),
            net: net.clone(),
            token_url: subscription.token_url().to_owned(),
        }
    }

    /// Refresh at another token endpoint (tests).
    pub fn with_token_url(mut self, url: &str) -> Self {
        self.token_url = url.to_owned();
        self
    }

    /// Valid tokens, refreshed (and saved) when they are about to expire.
    pub fn tokens(&self) -> Result<OAuthTokens> {
        self.get(None)
    }

    fn not_signed_in(&self) -> PluginError {
        PluginError::Failed(format!(
            "{}: not signed in. Sign in under Settings → AI.",
            self.subscription.display_name()
        ))
    }

    /// `rejected`: an access token the API just refused; refresh unless the
    /// stored one is already different (someone else refreshed meanwhile).
    fn get(&self, rejected: Option<&str>) -> Result<OAuthTokens> {
        if rejected.is_none()
            && let Some(t) =
                self.cached.lock().unwrap_or_else(|e| e.into_inner()).clone().filter(|t| t.fresh(now()))
        {
            return Ok(t);
        }
        let t = self.subscription.with_login_lock(|| -> Result<OAuthTokens> {
            // Always start from the store: another provider may have rotated the
            // refresh token, or the user signed out.
            let stored = self.store.load().ok_or_else(|| self.not_signed_in())?;
            if stored.fresh(now()) && rejected != Some(stored.access.as_str()) {
                return Ok(stored);
            }
            let next = refresh_at(self.subscription, &stored, &self.token_url, &self.net)?;
            if let Err(e) = self.store.save(&next) {
                // The old refresh token is spent: keep the new one in memory at least.
                *self.cached.lock().unwrap_or_else(|e| e.into_inner()) = Some(next.clone());
                return Err(PluginError::Failed(format!(
                    "Saving the refreshed {} login failed: {e}",
                    self.subscription.display_name()
                )));
            }
            tracing::info!(subscription = ?self.subscription, "subscription token refreshed");
            Ok(next)
        })?;
        *self.cached.lock().unwrap_or_else(|e| e.into_inner()) = Some(t.clone());
        Ok(t)
    }
}

/// LLM provider that talks to the vendor with the subscription login.
pub struct SubscriptionProvider {
    auth: Arc<SubscriptionAuth>,
    http: Arc<NetClient>,
    base: String,
}

impl SubscriptionProvider {
    pub fn new(auth: Arc<SubscriptionAuth>, net: &NetConfig) -> Self {
        let base = match auth.subscription {
            Subscription::Claude => ANTHROPIC_BASE.to_owned(),
            Subscription::Codex => CODEX_BASE.to_owned(),
        };
        Self { auth, http: client(Profile::Llm, net), base }
    }

    /// Same as [`Self::new`] with another API base (tests).
    pub fn with_base(auth: Arc<SubscriptionAuth>, base: &str, net: &NetConfig) -> Self {
        Self { auth, http: client(Profile::Llm, net), base: crate::trim_base(base) }
    }

    pub fn provider(self) -> Arc<dyn LlmProvider> {
        Arc::new(self)
    }

    fn who(&self) -> &'static str {
        match self.auth.subscription {
            Subscription::Claude => "Claude subscription",
            Subscription::Codex => "ChatGPT subscription",
        }
    }

    fn claude_headers(t: &OAuthTokens) -> Vec<(&'static str, String)> {
        vec![
            ("Authorization", format!("Bearer {}", t.access)),
            ("anthropic-version", "2023-06-01".into()),
            ("anthropic-beta", "claude-code-20250219,oauth-2025-04-20".into()),
            ("anthropic-dangerous-direct-browser-access", "true".into()),
            ("x-app", "cli".into()),
            ("User-Agent", format!("claude-cli/{CLAUDE_CLI_VERSION} (external, cli)")),
        ]
    }

    fn codex_headers(t: &OAuthTokens) -> Vec<(&'static str, String)> {
        let mut h = vec![
            ("Authorization", format!("Bearer {}", t.access)),
            ("OpenAI-Beta", "responses=experimental".into()),
            ("originator", "codex_cli_rs".into()),
            ("Accept", "text/event-stream".into()),
        ];
        if let Some(a) = &t.account_id {
            h.push(("chatgpt-account-id", a.clone()));
        }
        h
    }

    /// Run `f` with fresh tokens; on 401 refresh once and retry.
    fn with_tokens<T>(&self, f: impl Fn(&OAuthTokens) -> dint_net::Result<T>) -> Result<T> {
        let t = self.auth.tokens()?;
        match f(&t) {
            Err(e) if e.status() == Some(401) => {
                let t = self.auth.get(Some(&t.access))?;
                f(&t).map_err(|e| self.err(e))
            }
            r => r.map_err(|e| self.err(e)),
        }
    }

    fn err(&self, e: dint_net::NetError) -> PluginError {
        match e.status() {
            Some(401) => PluginError::Failed(format!(
                "{}: the login was rejected ({e}). Sign in again under Settings → AI.",
                self.who()
            )),
            _ => net_err(self.who(), e),
        }
    }

    fn claude_complete(&self, req: &CompletionRequest) -> Result<CompletionResponse> {
        let mut body = messages_body(req);
        let mut system = vec![json!({"type": "text", "text": CLAUDE_IDENTITY})];
        if let Some(s) = body.get("system").and_then(Value::as_str) {
            system.push(json!({"type": "text", "text": s}));
        }
        body["system"] = Value::Array(system);
        let url = format!("{}/messages", self.base);
        let v: Value = self.with_tokens(|t| {
            let h = Self::claude_headers(t);
            let hs: Vec<(&str, &str)> = h.iter().map(|(k, v)| (*k, v.as_str())).collect();
            self.http.post_json(&url, &hs, &body)
        })?;
        parse_messages(&v, &req.model)
            .ok_or_else(|| PluginError::Failed("Claude subscription: unexpected response".into()))
    }

    fn codex_complete(&self, req: &CompletionRequest) -> Result<CompletionResponse> {
        let body = responses_body(req);
        let url = format!("{}/responses", self.base);
        let text = self.with_tokens(|t| {
            let h = Self::codex_headers(t);
            let resp = self.http.send(dint_net::Method::POST, &url, |b| {
                let b = h.iter().fold(b, |b, (k, v)| b.header(*k, v.as_str()));
                b.json(&body)
            })?;
            resp.text().map_err(|e| dint_net::NetError::Transport(e.to_string()))
        })?;
        parse_responses_sse(&text, &req.model)
    }
}

impl LlmProvider for SubscriptionProvider {
    fn name(&self) -> &str {
        self.auth.subscription.display_name()
    }

    fn models(&self) -> Result<Vec<ModelInfo>> {
        let info = |id: &str, name: &str| ModelInfo {
            id: id.to_owned(),
            name: name.to_owned(),
            vision: true,
            languages: vec![],
            streaming: true,
        };
        match self.auth.subscription {
            Subscription::Codex => {
                self.auth.tokens()?;
                Ok(CODEX_MODELS.iter().map(|m| info(m, m)).collect())
            }
            Subscription::Claude => {
                let url = format!("{}/models", self.base);
                let v: Value = self.with_tokens(|t| {
                    let h = Self::claude_headers(t);
                    let hs: Vec<(&str, &str)> = h.iter().map(|(k, v)| (*k, v.as_str())).collect();
                    self.http.get_json(&url, &hs)
                })?;
                let list = v.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
                Ok(list
                    .iter()
                    .filter_map(|m| {
                        let id = m.get("id")?.as_str()?;
                        Some(info(id, m.get("display_name").and_then(Value::as_str).unwrap_or(id)))
                    })
                    .collect())
            }
        }
    }

    fn complete(&self, req: &CompletionRequest) -> Result<CompletionResponse> {
        match self.auth.subscription {
            Subscription::Claude => self.claude_complete(req),
            Subscription::Codex => self.codex_complete(req),
        }
    }
}

/// OpenAI Responses body for the ChatGPT Codex backend (`store: false`, streamed).
fn responses_body(req: &CompletionRequest) -> Value {
    let mut instructions = Vec::new();
    let mut input = Vec::new();
    for m in &req.messages {
        let (role, text_type) = match m.role {
            Role::System => {
                for p in &m.content {
                    if let ContentPart::Text { text } = p {
                        instructions.push(text.clone());
                    }
                }
                continue;
            }
            Role::User => ("user", "input_text"),
            Role::Assistant => ("assistant", "output_text"),
        };
        let content: Vec<Value> = m
            .content
            .iter()
            .map(|p| match p {
                ContentPart::Text { text } => json!({"type": text_type, "text": text}),
                ContentPart::ImagePng { data } => {
                    json!({"type": "input_image", "image_url": format!("data:image/png;base64,{data}")})
                }
            })
            .collect();
        input.push(json!({"type": "message", "role": role, "content": content}));
    }
    if let Some(schema) = &req.json_schema {
        instructions
            .push(format!("Answer with only a JSON value matching this JSON schema, no prose:\n{schema}"));
    }
    if instructions.is_empty() {
        instructions.push("You are a helpful assistant.".into());
    }
    json!({
        "model": req.model,
        "instructions": instructions.join("\n\n"),
        "input": input,
        "store": false,
        "stream": true,
    })
}

/// Collect the text from a Responses server-sent-event stream.
fn parse_responses_sse(body: &str, fallback_model: &str) -> Result<CompletionResponse> {
    let mut text = String::new();
    let mut model = fallback_model.to_owned();
    let mut done_text = None;
    for line in body.lines() {
        let Some(data) = line.strip_prefix("data:").map(str::trim) else { continue };
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(ev) = serde_json::from_str::<Value>(data) else { continue };
        match ev.get("type").and_then(Value::as_str).unwrap_or("") {
            "response.output_text.delta" => {
                if let Some(d) = ev.get("delta").and_then(Value::as_str) {
                    text.push_str(d);
                }
            }
            "response.incomplete" => {
                let reason = ev
                    .pointer("/response/incomplete_details/reason")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown reason");
                return Err(PluginError::Failed(format!(
                    "ChatGPT subscription: answer was cut off ({reason})"
                )));
            }
            "response.completed" | "response.done" => {
                let r = ev.get("response").unwrap_or(&Value::Null);
                if let Some(m) = r.get("model").and_then(Value::as_str) {
                    model = m.to_owned();
                }
                let out: String = r
                    .get("output")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .flat_map(|o| o.get("content").and_then(Value::as_array).cloned().unwrap_or_default())
                    .filter(|c| c.get("type").and_then(Value::as_str) == Some("output_text"))
                    .filter_map(|c| c.get("text").and_then(Value::as_str).map(str::to_owned))
                    .collect();
                done_text = Some(out);
            }
            "response.failed" | "error" => {
                let msg = ev
                    .pointer("/response/error/message")
                    .or_else(|| ev.pointer("/error/message"))
                    .or_else(|| ev.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("request failed");
                return Err(PluginError::Failed(format!("ChatGPT subscription: {msg}")));
            }
            _ => {}
        }
    }
    if text.is_empty()
        && let Some(t) = done_text
    {
        text = t;
    }
    if text.is_empty() && !body.contains("\"response.completed\"") && !body.contains("\"response.done\"") {
        return Err(PluginError::Failed("ChatGPT subscription: unexpected response".into()));
    }
    Ok(CompletionResponse { text, model })
}

// ---------- small helpers (no extra crates) ----------

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).map_err(|e| PluginError::Failed(format!("OS random generator failed: {e}")))?;
    Ok(buf)
}

fn sha256(data: &[u8]) -> Vec<u8> {
    use sha2::Digest;
    sha2::Sha256::digest(data).to_vec()
}

const B64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn b64url_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..=chunk.len() {
            out.push(B64URL[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes().filter(|c| *c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Claims of a JWT (signature not checked: only used to read our own account id).
fn jwt_claims(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    serde_json::from_slice(&b64_decode(payload)?).ok()
}

#[cfg(test)]
mod tests {
    use dint_net::testing::{MockServer, Reply};
    use dint_plugin::Message;

    use super::*;

    struct Mem(Mutex<Option<OAuthTokens>>);
    impl TokenStore for Mem {
        fn load(&self) -> Option<OAuthTokens> {
            self.0.lock().unwrap().clone()
        }
        fn save(&self, t: &OAuthTokens) -> std::result::Result<(), String> {
            *self.0.lock().unwrap() = Some(t.clone());
            Ok(())
        }
    }

    fn mem(t: Option<OAuthTokens>) -> Arc<Mem> {
        Arc::new(Mem(Mutex::new(t)))
    }

    fn jwt(claims: Value) -> String {
        format!("x.{}.y", b64url_encode(claims.to_string().as_bytes()))
    }

    fn tokens(account: Option<&str>) -> OAuthTokens {
        OAuthTokens {
            access: "acc".into(),
            refresh: "ref".into(),
            expires_at: now() + 3600,
            account_id: account.map(str::to_owned),
            email: None,
            refresh_at: 0,
        }
    }

    fn req() -> CompletionRequest {
        CompletionRequest {
            model: "m".into(),
            messages: vec![Message::text(Role::System, "sys"), Message::text(Role::User, "hallo")],
            max_tokens: Some(50),
            temperature: Some(0.2),
            json_schema: None,
        }
    }

    #[test]
    fn base64url_roundtrip() {
        for n in 0..40u8 {
            let data: Vec<u8> = (0..n).map(|i| i.wrapping_mul(37)).collect();
            assert_eq!(b64_decode(&b64url_encode(&data)).unwrap(), data);
        }
        // RFC 7636 appendix B
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            b64url_encode(&sha256(verifier.as_bytes())),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn login_url_has_pkce_and_redirect() {
        for s in Subscription::ALL {
            let p = start_login(s).unwrap();
            let u = url::Url::parse(&p.url).unwrap();
            let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
            assert_eq!(q["code_challenge_method"], "S256");
            assert_eq!(q["code_challenge"], b64url_encode(&sha256(p.verifier.as_bytes())));
            assert_eq!(q["state"], p.state);
            assert_eq!(q["redirect_uri"], s.redirect_uri());
            assert!(p.url.starts_with("https://"));
            assert_ne!(start_login(s).unwrap().state, p.state, "state is random");
            assert_eq!(Subscription::from_provider_id(s.provider_id()), Some(s));
        }
    }

    #[test]
    fn parses_pasted_redirects() {
        let (c, s) = parse_redirect("http://localhost:1455/auth/callback?code=abc&scope=x&state=st1");
        assert_eq!((c.as_deref(), s.as_deref()), (Some("abc"), Some("st1")));
        let (c, s) = parse_redirect("  code=abc%2Fd&state=st ");
        assert_eq!((c.as_deref(), s.as_deref()), (Some("abc/d"), Some("st")));
        let (c, s) = parse_redirect("localhost:1455/auth/callback?code=abc&state=st2");
        assert_eq!((c.as_deref(), s.as_deref()), (Some("abc"), Some("st2")));
        let (c, s) = parse_redirect("abc#st");
        assert_eq!((c.as_deref(), s.as_deref()), (Some("abc"), Some("st")));
        assert_eq!(parse_redirect("abc"), (Some("abc".into()), None));
        assert_eq!(parse_redirect(""), (None, None));
        let p = start_login(Subscription::Claude).unwrap();
        let other = "http://localhost:54545/callback?code=abc&state=nope";
        assert!(finish_login(&p, other, &NetConfig::default()).unwrap_err().to_string().contains("another"));
        let denied = "http://localhost:54545/callback?error=access_denied";
        assert!(
            finish_login(&p, denied, &NetConfig::default())
                .unwrap_err()
                .to_string()
                .contains("access_denied")
        );
        let no_state = "http://localhost:54545/callback?code=abc";
        assert!(
            finish_login(&p, no_state, &NetConfig::default()).unwrap_err().to_string().contains("another")
        );
    }

    #[test]
    fn codex_tokens_read_account_and_email_from_jwts() {
        let access = jwt(json!({CODEX_JWT_CLAIM: {"chatgpt_account_id": "acct-1"}}));
        let id = jwt(json!({"email": "a@b.c"}));
        let t = codex_tokens(
            &json!({"access_token": access, "refresh_token": "r", "id_token": id, "expires_in": 60}),
            None,
        )
        .unwrap();
        assert_eq!(t.account_id.as_deref(), Some("acct-1"));
        assert_eq!(t.email.as_deref(), Some("a@b.c"));
        let dbg = format!("{t:?}");
        assert!(!dbg.contains(&t.access) && !dbg.contains("refresh:"), "{dbg}");
        assert_eq!(OAuthTokens::from_json(&t.to_json()), Some(t));
    }

    #[test]
    fn claude_request_uses_oauth_identity() {
        let srv = MockServer::start(vec![Reply::json(
            200,
            r#"{"model":"claude-x","content":[{"type":"text","text":"Hoi"}]}"#,
        )]);
        let store = Arc::new(Mem(Mutex::new(Some(tokens(None)))));
        let auth = Arc::new(SubscriptionAuth::new(Subscription::Claude, store, &NetConfig::default()));
        let p = SubscriptionProvider::with_base(auth, &format!("{}/v1", srv.base()), &NetConfig::default());
        assert_eq!(p.provider().complete(&req()).unwrap().text, "Hoi");
        let r = &srv.requests()[0];
        assert_eq!(r.path, "/v1/messages");
        assert_eq!(r.header("authorization").as_deref(), Some("Bearer acc"));
        assert!(r.header("anthropic-beta").unwrap().contains("oauth-2025-04-20"));
        assert!(r.header("x-api-key").is_none());
        let b = r.json();
        assert_eq!(b["system"][0]["text"], CLAUDE_IDENTITY);
        assert_eq!(b["system"][1]["text"], "sys");
    }

    #[test]
    fn codex_request_streams_responses() {
        let sse = "event: response.created\ndata: {\"type\":\"response.created\"}\n\n\
                   data: {\"type\":\"response.output_text.delta\",\"delta\":\"Ho\"}\n\n\
                   data: {\"type\":\"response.output_text.delta\",\"delta\":\"i\"}\n\n\
                   data: {\"type\":\"response.completed\",\"response\":{\"model\":\"gpt-x\",\"output\":[]}}\n\n";
        let srv = MockServer::start(vec![Reply::new(200, sse).header("content-type", "text/event-stream")]);
        let store = Arc::new(Mem(Mutex::new(Some(tokens(Some("acct-1"))))));
        let auth = Arc::new(SubscriptionAuth::new(Subscription::Codex, store, &NetConfig::default()));
        let p = SubscriptionProvider::with_base(auth, &srv.base(), &NetConfig::default());
        let r = p.provider().complete(&req()).unwrap();
        assert_eq!((r.text.as_str(), r.model.as_str()), ("Hoi", "gpt-x"));
        let rec = &srv.requests()[0];
        assert_eq!(rec.path, "/responses");
        assert_eq!(rec.header("chatgpt-account-id").as_deref(), Some("acct-1"));
        let b = rec.json();
        assert_eq!(b["instructions"], "sys");
        assert_eq!(b["store"], false);
        assert_eq!(b["stream"], true);
        assert_eq!(b["input"][0]["content"][0]["type"], "input_text");
        assert!(b.get("temperature").is_none(), "the ChatGPT backend rejects temperature");
    }

    #[test]
    fn sse_errors_and_completed_fallback() {
        let failed =
            "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"message\":\"usage limit\"}}}\n";
        assert!(parse_responses_sse(failed, "m").unwrap_err().to_string().contains("usage limit"));
        let done = "data: {\"type\":\"response.completed\",\"response\":{\"output\":[{\"content\":[{\"type\":\"output_text\",\"text\":\"ok\"}]}]}}\n";
        assert_eq!(parse_responses_sse(done, "m").unwrap().text, "ok");
        assert!(parse_responses_sse("garbage", "m").is_err());
    }

    #[test]
    fn not_signed_in_is_reported() {
        let auth = SubscriptionAuth::new(
            Subscription::Claude,
            Arc::new(Mem(Mutex::new(None))),
            &NetConfig::default(),
        );
        assert!(auth.tokens().unwrap_err().to_string().contains("not signed in"));
    }

    #[test]
    fn claude_code_exchange_sends_verifier() {
        let srv = MockServer::start(vec![Reply::json(
            200,
            r#"{"access_token":"sk-ant-oat-1","refresh_token":"rt-1","expires_in":28800,"account":{"email_address":"me@x.y"}}"#,
        )]);
        let p = start_login(Subscription::Claude).unwrap().with_token_url(&srv.url("/token"));
        let pasted = format!("{CLAUDE_REDIRECT_URI}?code=the-code&state={}", p.state);
        let t = finish_login(&p, &pasted, &NetConfig::default()).unwrap();
        assert_eq!((t.access.as_str(), t.refresh.as_str()), ("sk-ant-oat-1", "rt-1"));
        assert_eq!(t.email.as_deref(), Some("me@x.y"));
        assert!(t.fresh(now()) && !t.fresh(t.expires_at - 60));
        let b = srv.requests()[0].json();
        assert_eq!(b["grant_type"], "authorization_code");
        assert_eq!(b["code"], "the-code");
        assert_eq!(b["code_verifier"], p.verifier);
        assert_eq!(b["redirect_uri"], CLAUDE_REDIRECT_URI);
        assert_eq!(b["client_id"], CLAUDE_CLIENT_ID);
    }

    #[test]
    fn codex_code_exchange_is_form_encoded() {
        let access = jwt(json!({CODEX_JWT_CLAIM: {"chatgpt_account_id": "acct-9"}}));
        let srv = MockServer::start(vec![Reply::json(
            200,
            &json!({"access_token": access, "refresh_token": "rt", "expires_in": 100}).to_string(),
        )]);
        let p = start_login(Subscription::Codex).unwrap().with_token_url(&srv.url("/token"));
        let t = finish_login(&p, &format!("code=c1&state={}", p.state), &NetConfig::default()).unwrap();
        assert_eq!(t.account_id.as_deref(), Some("acct-9"));
        assert!(t.refresh_at < t.expires_at && t.refresh_at > now(), "short tokens refresh at half-life");
        let r = &srv.requests()[0];
        assert_eq!(r.header("content-type").as_deref(), Some("application/x-www-form-urlencoded"));
        let form: std::collections::HashMap<_, _> =
            url::form_urlencoded::parse(r.body_str().as_bytes()).into_owned().collect();
        assert_eq!(form["grant_type"], "authorization_code");
        assert_eq!(form["code"], "c1");
        assert_eq!(form["code_verifier"], p.verifier);
        assert_eq!(form["redirect_uri"], CODEX_REDIRECT_URI);
    }

    #[test]
    fn expired_token_is_refreshed_and_rotation_saved() {
        let srv = MockServer::start(vec![Reply::json(
            200,
            r#"{"access_token":"acc-2","refresh_token":"ref-2","expires_in":3600}"#,
        )]);
        let mut old = tokens(None);
        old.expires_at = now() + 10;
        old.email = Some("me@x.y".into());
        let store = mem(Some(old));
        let auth = SubscriptionAuth::new(Subscription::Claude, store.clone(), &NetConfig::default())
            .with_token_url(&srv.url("/token"));
        let t = auth.tokens().unwrap();
        assert_eq!((t.access.as_str(), t.refresh.as_str()), ("acc-2", "ref-2"));
        assert_eq!(store.load().unwrap(), t, "rotated tokens are saved");
        assert_eq!(t.email.as_deref(), Some("me@x.y"), "email kept");
        let b = srv.requests()[0].json();
        assert_eq!(b["grant_type"], "refresh_token");
        assert_eq!(b["refresh_token"], "ref");
        auth.tokens().unwrap();
        assert_eq!(srv.requests().len(), 1, "fresh token is cached");
    }

    #[test]
    fn rejected_refresh_asks_to_sign_in_again_and_keeps_store() {
        let srv = MockServer::start(vec![Reply::json(400, r#"{"error":"invalid_grant"}"#)]);
        let mut old = tokens(None);
        old.expires_at = 0;
        let store = mem(Some(old.clone()));
        let auth = SubscriptionAuth::new(Subscription::Claude, store.clone(), &NetConfig::default())
            .with_token_url(&srv.url("/token"));
        assert!(auth.tokens().unwrap_err().to_string().contains("Sign in again"));
        assert_eq!(store.load(), Some(old));
    }

    #[test]
    fn unauthorized_refreshes_once_then_retries() {
        let api = MockServer::start(vec![
            Reply::json(401, r#"{"error":{"message":"expired"}}"#),
            Reply::json(200, r#"{"model":"c","content":[{"type":"text","text":"ok"}]}"#),
        ]);
        let tok = MockServer::start(vec![Reply::json(
            200,
            r#"{"access_token":"acc-2","refresh_token":"ref-2","expires_in":3600}"#,
        )]);
        let store = mem(Some(tokens(None)));
        let auth = Arc::new(
            SubscriptionAuth::new(Subscription::Claude, store.clone(), &NetConfig::default())
                .with_token_url(&tok.url("/token")),
        );
        let p = SubscriptionProvider::with_base(auth, &api.base(), &NetConfig::default());
        assert_eq!(p.complete(&req()).unwrap().text, "ok");
        let reqs = api.requests();
        assert_eq!(reqs[0].header("authorization").as_deref(), Some("Bearer acc"));
        assert_eq!(reqs[1].header("authorization").as_deref(), Some("Bearer acc-2"));
        assert_eq!(tok.requests().len(), 1);
        assert_eq!(store.load().unwrap().refresh, "ref-2");
    }

    #[test]
    fn unauthorized_uses_token_refreshed_elsewhere_and_stops_after_one_retry() {
        let api = MockServer::start(vec![Reply::json(401, "{}"), Reply::json(401, "{}")]);
        let store = mem(Some(tokens(None)));
        let auth = Arc::new(
            SubscriptionAuth::new(Subscription::Claude, store.clone(), &NetConfig::default())
                .with_token_url("http://127.0.0.1:9/never"),
        );
        auth.tokens().unwrap();
        // Another instance rotated the login meanwhile: use it, no refresh call.
        let mut newer = tokens(None);
        newer.access = "acc-new".into();
        newer.refresh = "ref-new".into();
        store.save(&newer).unwrap();
        let p = SubscriptionProvider::with_base(auth, &api.base(), &NetConfig::default());
        let err = p.complete(&req()).unwrap_err().to_string();
        assert!(err.contains("Sign in again"), "{err}");
        assert_eq!(api.requests()[1].header("authorization").as_deref(), Some("Bearer acc-new"));
        assert_eq!(api.requests().len(), 2);
        assert_eq!(store.load().unwrap(), newer, "stored login untouched");
    }

    #[test]
    fn signed_out_login_is_not_brought_back() {
        let store = mem(Some(tokens(None)));
        let auth = SubscriptionAuth::new(Subscription::Claude, store.clone(), &NetConfig::default());
        auth.tokens().unwrap();
        *store.0.lock().unwrap() = None;
        assert!(auth.get(Some("acc")).unwrap_err().to_string().contains("not signed in"));
        assert!(store.load().is_none());
    }

    #[test]
    fn incomplete_answer_is_an_error() {
        let sse = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Ha\"}\n\
                   data: {\"type\":\"response.incomplete\",\"response\":{\"incomplete_details\":{\"reason\":\"max_output_tokens\"}}}\n";
        assert!(parse_responses_sse(sse, "m").unwrap_err().to_string().contains("max_output_tokens"));
    }
}
