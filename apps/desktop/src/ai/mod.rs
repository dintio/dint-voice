//! AI: providers + keys (keychain), voice modes, the text job host side,
//! cloud speech-to-text and the experimental CLIProxyAPI login.
//!
//! Provider resolution and the text job are framework-neutral and live in
//! [`dint_ai`]; this module persists settings, holds [`AiShared`] and
//! exposes the Tauri commands.
//!
//! Secrets only live in the [`dint_secrets`] store; settings hold
//! provider/model/URL choices. The webview never talks to a provider: every
//! call goes through a command here.

pub mod config;
pub mod modes;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use dint_ai::{CleanupOutcome, CleanupStep, Overrides, Pipeline, TextJob};
use dint_dictation::Dictator;
use dint_llm::{AuthStatus, CliProxyManagement, LoginProvider, Preset, Subscription};
use dint_modes::{AppRule, VoiceMode};
use dint_plugin::{CompletionRequest, CompletionResponse, Message, Role};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};

use crate::commands::{CmdError, CmdResult};
use crate::state::AppState;
use config::{AiConfig, AiSettings, AiShared, CLIPROXY_MANAGEMENT, LLM_PROVIDERS, STT_PROVIDERS};

module_commands!(
    ai_settings_get,
    ai_settings_set,
    set_api_key,
    has_api_key,
    delete_api_key,
    list_models,
    test_provider,
    ai_complete,
    cliproxy_login_start,
    cliproxy_login_status,
    cliproxy_accounts,
    cliproxy_remove,
    subscription_login_start,
    subscription_login_finish,
    subscription_login_open,
    subscription_accounts,
    subscription_logout,
    list_modes,
    save_mode,
    delete_mode,
    list_rules,
    save_rules,
    import_modes,
    import_modes_text,
    export_modes,
    set_default_mode,
    set_mode_override,
    test_mode,
);

/// Emitted after AI settings, keys or modes change.
pub const AI_CHANGED_EVENT: &str = "ai-changed";

pub fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let state = app.state::<AppState>();
    if let Err(e) = dint_modes::ensure_builtins(&state.store()) {
        tracing::warn!(%e, "adding built-in voice modes failed");
    }
    // Opening the keychain can be slow (probe); do it off the startup path.
    let handle = app.clone();
    std::thread::Builder::new().name("dint-ai-setup".into()).spawn(move || {
        let state = handle.state::<AppState>();
        match dint_secrets::open_default(state.dirs.root()) {
            Ok(s) => {
                tracing::info!(backend = ?s.backend(), "secret store ready");
                state.ai.set_secrets(Arc::from(s));
            }
            Err(e) => tracing::error!(%e, "secret store unavailable; AI keys cannot be used"),
        }
        refresh(&state);
    })?;
    Ok(())
}

/// Rebuild providers and (un)register the cloud STT engine.
pub fn refresh(state: &AppState) -> AiConfig {
    let mut cfg = state.ai.refresh(&state.store());
    let secrets = state.ai.secrets();
    let stt = dint_ai::resolve_stt(&cfg.settings, secrets.as_deref());
    {
        let mut reg = state.registry_mut();
        let old: Vec<String> = reg
            .plugins()
            .filter(|p| dint_llm::is_cloud_engine(&p.manifest.id))
            .map(|p| p.manifest.id.clone())
            .collect();
        for id in old {
            reg.unload(&id);
        }
        match stt {
            Ok(Some(p)) => {
                if let Err(e) = reg.load(Arc::new(p)) {
                    cfg.errors.insert("stt".into(), e.to_string());
                }
            }
            Ok(None) => {}
            Err(e) => {
                cfg.errors.insert("stt".into(), e);
            }
        }
    }
    *state.ai.config.write().unwrap_or_else(|e| e.into_inner()) = cfg.clone();
    cfg
}

/// Run an LLM task (`"cleanup"`, `"autocorrect"`, `"summary"`) with the
/// provider and model the user configured for that task. `req.model` may be
/// empty: the configured model is used then. Blocking.
#[allow(dead_code)] // contract for meetings (summaries) and other modules
pub fn complete(app: &AppHandle, task: &str, req: CompletionRequest) -> Result<CompletionResponse, String> {
    complete_with(&app.state::<AppState>().ai, task, req)
}

fn complete_with(
    shared: &AiShared,
    task: &str,
    mut req: CompletionRequest,
) -> Result<CompletionResponse, String> {
    let r = shared.resolve(task, &Overrides::default())?;
    if req.model.is_empty() {
        req.model = r.model.clone();
    }
    r.provider.complete(&req).map_err(|e| e.to_string())
}

/// Per-session hook: pick the voice mode for the focused app and shape the
/// config (the mode travels in `DictationConfig::voice_mode`). Also gives the
/// dictator LLM access for the mode's cleanup.
pub fn install_session_hook(app: &AppHandle, dictator: &Dictator) {
    dictator.set_text_env(Some(app.state::<AppState>().ai.clone()));
    let handle = app.clone();
    dictator.set_session_hook(Some(Arc::new(move |cfg, target| {
        let state = handle.state::<AppState>();
        let shared = &state.ai;
        let mode = {
            let store = state.store();
            modes::select_for_target(&store, target, shared.mode_override().as_deref())
        };
        let settings = shared.config().settings;
        {
            let reg = state.registry();
            modes::apply_mode(cfg, &mode, &settings, &|id| reg.speech_engine(id).is_some());
        }
        let requested =
            handle.try_state::<crate::dictation::Runtime>().is_some_and(|r| r.take_history_only());
        history_only_session(cfg, target, requested);
        tracing::info!(mode = %mode.id, engine = ?cfg.engine, live = cfg.live, "dictation session");
        crate::local_ai::warm_for_dictation(&handle, &mode);
        cfg.voice_mode = Some(mode);
    })));
}

/// Keep the dictation in the history only (no typing) when the Start dictation
/// button asked for it (`requested`; works on every OS) or when Dint Voice
/// itself is focused (macOS: insertion refuses our own windows). It then ends
/// as a normal saved dictation instead of "not inserted".
fn history_only_session(
    cfg: &mut dint_dictation::DictationConfig,
    target: Option<&dint_plugin::TargetApp>,
    requested: bool,
) {
    if requested || target.is_some_and(|t| crate::dictation::is_own_app(&t.id)) {
        cfg.insert = false;
        cfg.live = false;
    }
}

/// Record mode + engine of a stored dictation (history filters). Both come
/// with the dictation itself (no shared "active mode").
pub fn on_dictation_saved(app: &AppHandle, dictation: &dint_core::Dictation) {
    let state = app.state::<AppState>();
    let (mode, engine) = (dictation.voice_mode.as_deref(), dictation.engine.as_deref());
    if let Err(e) = state.store().set_dictation_meta(dictation.id, mode, engine) {
        tracing::warn!(%e, "saving dictation mode failed");
    }
}

fn changed(app: &AppHandle) {
    use tauri::Emitter;
    let _ = app.emit(AI_CHANGED_EVENT, ());
}

async fn run_blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())?
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> CmdResult<T> {
    run_blocking(f).await.map_err(CmdError::from)
}

// ---------- settings & keys ----------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "Provider")]
pub struct ProviderDto {
    pub id: &'static str,
    pub name: &'static str,
    pub default_base_url: &'static str,
    pub needs_key: bool,
    pub local: bool,
    pub experimental: bool,
}

fn provider_dtos() -> Vec<ProviderDto> {
    LLM_PROVIDERS
        .iter()
        .map(|&id| match Preset::parse(id) {
            Some(p) => ProviderDto {
                id,
                name: p.display_name(),
                default_base_url: p.base_url(),
                needs_key: p.needs_key(),
                local: p.is_local(),
                experimental: false,
            },
            None => match id {
                dint_localai::PROVIDER_ID => ProviderDto {
                    id,
                    name: dint_localai::DISPLAY_NAME,
                    default_base_url: "",
                    needs_key: false,
                    local: true,
                    experimental: false,
                },
                "anthropic" => ProviderDto {
                    id,
                    name: "Anthropic",
                    default_base_url: "https://api.anthropic.com/v1",
                    needs_key: true,
                    local: false,
                    experimental: false,
                },
                "claude-subscription" | "codex-subscription" => ProviderDto {
                    id,
                    name: Subscription::from_provider_id(id).map(Subscription::display_name).unwrap_or(id),
                    default_base_url: "",
                    needs_key: false,
                    local: false,
                    experimental: true,
                },
                "cliproxy" => ProviderDto {
                    id,
                    name: "CLIProxyAPI (subscription)",
                    default_base_url: "http://127.0.0.1:8317/v1",
                    needs_key: false,
                    local: true,
                    experimental: true,
                },
                _ => ProviderDto {
                    id,
                    name: "None (no AI)",
                    default_base_url: "",
                    needs_key: false,
                    local: true,
                    experimental: false,
                },
            },
        })
        .collect()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "AiState")]
pub struct AiSettingsDto {
    pub settings: AiSettings,
    pub providers: Vec<ProviderDto>,
    pub stt_providers: Vec<&'static str>,
    /// `llm.openai` → key stored. Never the key itself.
    pub keys: BTreeMap<String, bool>,
    /// Task (`cleanup`, `stt`, ...) → why it is not available.
    pub errors: BTreeMap<String, String>,
    pub secret_backend: Option<String>,
}

fn settings_dto(state: &AppState) -> AiSettingsDto {
    settings_dto_for(state, state.ai.config())
}

/// What the stored settings resolve to, without installing it (providers,
/// cloud STT and `ai-changed` are the settings dispatcher's job).
fn preview(state: &AppState) -> AiConfig {
    let secrets = state.ai.secrets();
    // A throwaway resolver: no stale cached provider, the shared cache untouched.
    let resolver = dint_ai::Resolver::new();
    let mut cfg = AiConfig::build(&resolver, AiSettings::load(&state.store()), secrets.as_ref());
    if let Err(e) = dint_ai::resolve_stt(&cfg.settings, secrets.as_deref()) {
        cfg.errors.insert("stt".into(), e);
    }
    cfg
}

fn settings_dto_for(state: &AppState, cfg: AiConfig) -> AiSettingsDto {
    let secrets = state.ai.secrets();
    let mut keys = BTreeMap::new();
    let accounts = LLM_PROVIDERS
        .iter()
        .filter(|p| **p != "none")
        .map(|p| ("llm", *p))
        .chain([("llm", CLIPROXY_MANAGEMENT)])
        .chain(STT_PROVIDERS.iter().map(|p| ("stt", *p)));
    for (scope, p) in accounts {
        let has = match (&secrets, config::secret_ref(scope, p)) {
            (Some(s), Ok(r)) => s.exists(&r).unwrap_or(false),
            _ => false,
        };
        keys.insert(format!("{scope}.{p}"), has);
    }
    AiSettingsDto {
        settings: cfg.settings,
        providers: provider_dtos(),
        stt_providers: STT_PROVIDERS.to_vec(),
        keys,
        errors: cfg.errors,
        secret_backend: secrets.map(|s| format!("{:?}", s.backend()).to_lowercase()),
    }
}

#[tauri::command]
pub async fn ai_settings_get(state: State<'_, AppState>) -> CmdResult<AiSettingsDto> {
    Ok(settings_dto(&state))
}

#[tauri::command]
pub async fn ai_settings_set(state: State<'_, AppState>, settings: AiSettings) -> CmdResult<AiSettingsDto> {
    // The writes reach the settings dispatcher (`settings_sync`), which
    // refreshes the providers and emits `ai-changed` once for the save.
    settings.save(&state.store()).map_err(CmdError::from)?;
    Ok(settings_dto_for(&state, preview(&state)))
}

fn secrets(state: &AppState) -> CmdResult<Arc<dyn dint_secrets::SecretStore>> {
    state.ai.secrets().ok_or_else(|| CmdError::from("The secure key store is not available"))
}

/// Store a key in the keychain. `scope` is `llm` or `stt`.
#[tauri::command]
pub async fn set_api_key(
    app: AppHandle,
    state: State<'_, AppState>,
    scope: String,
    provider: String,
    key: String,
) -> CmdResult<()> {
    if Subscription::from_provider_id(&provider).is_some() {
        return Err(CmdError::from("Sign in to a subscription with “Sign in”, not with a key"));
    }
    config::write_key(secrets(&state)?.as_ref(), &scope, &provider, &key).map_err(CmdError::from)?;
    tracing::info!(account = %format!("{scope}.{provider}"), "API key stored");
    refresh(&state);
    changed(&app);
    Ok(())
}

#[tauri::command]
pub async fn has_api_key(state: State<'_, AppState>, scope: String, provider: String) -> CmdResult<bool> {
    let r = config::secret_ref(&scope, &provider).map_err(CmdError::from)?;
    Ok(secrets(&state)?.exists(&r)?)
}

#[tauri::command]
pub async fn delete_api_key(
    app: AppHandle,
    state: State<'_, AppState>,
    scope: String,
    provider: String,
) -> CmdResult<bool> {
    let r = config::secret_ref(&scope, &provider).map_err(CmdError::from)?;
    let removed = secrets(&state)?.delete(&r)?;
    refresh(&state);
    changed(&app);
    Ok(removed)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "ModelInfo")]
pub struct ModelDto {
    pub id: String,
    pub name: String,
}

/// Provider from the current settings, optionally with another kind / base URL
/// (the UI asks before saving).
fn provider_for(
    shared: &AiShared,
    kind: Option<String>,
    base_url: Option<String>,
) -> Result<(Arc<dyn dint_plugin::LlmProvider>, String), String> {
    let settings = shared.config().settings;
    let kind = kind.filter(|k| !k.trim().is_empty()).unwrap_or(settings.provider.clone());
    let secrets = shared.secrets();
    let p = shared.resolver.provider(&settings, secrets.as_ref(), &kind, base_url.as_deref())?;
    Ok((p, kind))
}

#[tauri::command]
pub async fn list_models(
    state: State<'_, AppState>,
    provider: Option<String>,
    base_url: Option<String>,
) -> CmdResult<Vec<ModelDto>> {
    let shared = state.ai.clone();
    blocking(move || {
        let (p, _) = provider_for(&shared, provider, base_url)?;
        let models = p.models().map_err(|e| e.to_string())?;
        Ok(models.into_iter().map(|m| ModelDto { id: m.id, name: m.name }).collect())
    })
    .await
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub struct TestResult {
    pub ok: bool,
    pub message: String,
}

/// Check a provider: list models, and with a model also run a tiny completion.
#[tauri::command]
pub async fn test_provider(
    state: State<'_, AppState>,
    provider: Option<String>,
    base_url: Option<String>,
    model: Option<String>,
) -> CmdResult<TestResult> {
    let shared = state.ai.clone();
    let r = run_blocking(move || {
        let (p, _) = provider_for(&shared, provider, base_url)?;
        let models = p.models().map(|m| m.len());
        match model.filter(|m| !m.is_empty()) {
            Some(model) => {
                let req = CompletionRequest {
                    model: model.clone(),
                    messages: vec![Message::text(Role::User, "Reply with the single word OK.")],
                    max_tokens: Some(8),
                    temperature: Some(0.0),
                    json_schema: None,
                };
                let started = std::time::Instant::now();
                let resp = p.complete(&req).map_err(|e| e.to_string())?;
                Ok(format!(
                    "{} answered in {} ms ({:?})",
                    resp.model,
                    started.elapsed().as_millis(),
                    resp.text.chars().take(40).collect::<String>()
                ))
            }
            None => models.map(|n| format!("Connected: {n} models available")).map_err(|e| e.to_string()),
        }
    })
    .await;
    Ok(match r {
        Ok(message) => TestResult { ok: true, message },
        Err(message) => TestResult { ok: false, message },
    })
}

/// Run a task on `text` (history "Improve with AI", mode tests). Blocking thread.
#[tauri::command]
pub async fn ai_complete(state: State<'_, AppState>, task: String, text: String) -> CmdResult<String> {
    let shared = state.ai.clone();
    blocking(move || improve_text(&shared, &task, &text, None)).await
}

/// Time budget of user-requested AI rewrites ("Improve with AI", mode tests).
const EXPLICIT_BUDGET: Duration = Duration::from_secs(30);
/// User-requested rewrites may change the length a lot.
const EXPLICIT_MAX_CHANGE: f64 = 10.0;

/// Clean up `text` with `mode`'s prompt (or the generic cleanup prompt), as a
/// [`TextJob`] without registry pipeline.
pub fn improve_text(
    shared: &AiShared,
    task: &str,
    text: &str,
    mode: Option<&VoiceMode>,
) -> Result<String, String> {
    if text.trim().is_empty() {
        return Err("Nothing to improve".into());
    }
    let vocab = shared.vocabulary_terms();
    let job = TextJob {
        mode: mode.filter(|m| m.llm.is_some()),
        task,
        pipeline: Pipeline::Skip,
        cleanup: CleanupStep::Explicit,
        budget: EXPLICIT_BUDGET,
        max_change: EXPLICIT_MAX_CHANGE,
        vocabulary: &vocab,
        ..TextJob::new(text)
    };
    explicit_result(job.run(None, Some(shared)))
}

fn explicit_result(out: dint_ai::TextOutput) -> Result<String, String> {
    match out.cleanup {
        CleanupOutcome::Applied { .. } => Ok(out.text),
        CleanupOutcome::Unavailable(e) | CleanupOutcome::Failed(e) => Err(e),
        CleanupOutcome::NotRun => Err("Nothing to improve".into()),
    }
}

// ---------- CLIProxyAPI (experimental) ----------

fn management(shared: &AiShared) -> Result<CliProxyManagement, String> {
    let secrets = shared.secrets();
    dint_ai::cliproxy_management(&shared.config().settings, secrets.as_deref())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "LoginStart")]
pub struct LoginStartDto {
    pub state: String,
    pub url: String,
}

/// Start an OAuth login in the proxy and open the login page in the browser.
#[tauri::command]
pub async fn cliproxy_login_start(
    app: AppHandle,
    state: State<'_, AppState>,
    provider: LoginProvider,
) -> CmdResult<LoginStartDto> {
    let shared = state.ai.clone();
    let start =
        blocking(move || management(&shared)?.start_login(provider).map_err(|e| e.to_string())).await?;
    if !(start.url.starts_with("https://") || start.url.starts_with("http://")) {
        return Err(CmdError::from("CLIProxyAPI returned an invalid login URL"));
    }
    use tauri_plugin_opener::OpenerExt;
    app.opener().open_url(&start.url, None::<&str>).map_err(CmdError::from)?;
    Ok(LoginStartDto { state: start.state, url: start.url })
}

#[tauri::command]
pub async fn cliproxy_login_status(state: State<'_, AppState>, login: String) -> CmdResult<AuthStatus> {
    let shared = state.ai.clone();
    blocking(move || management(&shared)?.status(&login).map_err(|e| e.to_string())).await
}

#[tauri::command]
pub async fn cliproxy_accounts(state: State<'_, AppState>) -> CmdResult<Vec<dint_llm::AuthFile>> {
    let shared = state.ai.clone();
    blocking(move || management(&shared)?.auth_files().map_err(|e| e.to_string())).await
}

#[tauri::command]
pub async fn cliproxy_remove(state: State<'_, AppState>, name: String) -> CmdResult<()> {
    let shared = state.ai.clone();
    blocking(move || management(&shared)?.delete_auth_file(&name).map_err(|e| e.to_string())).await
}

// ---------- subscription login (direct OAuth, experimental) ----------

/// Pending logins expire after this long.
const LOGIN_TTL: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "SubscriptionLogin")]
pub struct SubscriptionLoginDto {
    pub state: String,
    pub url: String,
    /// What the browser address bar starts with after login.
    pub redirect_prefix: String,
}

/// Build the login URL and open it in the browser. The user signs in, copies
/// the URL the browser lands on (a localhost page that does not load) and
/// pastes it into [`subscription_login_finish`].
#[tauri::command]
pub async fn subscription_login_start(
    app: AppHandle,
    state: State<'_, AppState>,
    subscription: Subscription,
) -> CmdResult<SubscriptionLoginDto> {
    if state.ai.config().settings.local_only {
        return Err(CmdError::from("Local-only mode is on: turn it off to sign in to a cloud subscription"));
    }
    let pending = dint_llm::start_login(subscription).map_err(|e| CmdError::from(e.to_string()))?;
    let dto = SubscriptionLoginDto {
        state: pending.state.clone(),
        url: pending.url.clone(),
        redirect_prefix: subscription.redirect_uri().to_owned(),
    };
    {
        let mut logins = state.ai.pending_logins.lock().unwrap_or_else(|e| e.into_inner());
        logins.retain(|_, (_, at)| at.elapsed() < LOGIN_TTL);
        logins.insert(pending.state.clone(), (pending, std::time::Instant::now()));
    }
    use tauri_plugin_opener::OpenerExt;
    if let Err(e) = app.opener().open_url(&dto.url, None::<&str>) {
        tracing::warn!(%e, "opening the login page failed; the user can copy the link");
    }
    Ok(dto)
}

/// Open the login page of a pending login again (system browser).
#[tauri::command]
pub async fn subscription_login_open(
    app: AppHandle,
    state: State<'_, AppState>,
    login: String,
) -> CmdResult<()> {
    let url = {
        let logins = state.ai.pending_logins.lock().unwrap_or_else(|e| e.into_inner());
        logins
            .get(&login)
            .map(|(p, _)| p.url.clone())
            .ok_or_else(|| CmdError::from("This login expired. Click “Sign in” again."))?
    };
    use tauri_plugin_opener::OpenerExt;
    app.opener().open_url(&url, None::<&str>).map_err(CmdError::from)
}

/// Exchange the pasted redirect URL (or code) for tokens and store them.
#[tauri::command]
pub async fn subscription_login_finish(
    app: AppHandle,
    state: State<'_, AppState>,
    login: String,
    pasted: String,
) -> CmdResult<SubscriptionAccountDto> {
    // Taken out before the exchange: an authorization code can be used once,
    // so a double submit must not send it twice.
    let pending = {
        let mut logins = state.ai.pending_logins.lock().unwrap_or_else(|e| e.into_inner());
        logins.remove(&login).filter(|(_, at)| at.elapsed() < LOGIN_TTL).ok_or_else(|| {
            CmdError::from("This login expired or is already being finished. Click “Sign in” again.")
        })?
    };
    let (pending, started) = pending;
    let secrets = secrets(&state)?;
    let net = state.ai.config().settings.net();
    let sub = pending.subscription;
    let result = run_blocking({
        let pending = pending.clone();
        move || dint_llm::finish_login(&pending, &pasted, &net).map_err(|e| e.to_string())
    })
    .await;
    let tokens = match result {
        Ok(t) => t,
        Err(e) => {
            // Only a code that never reached the vendor (bad paste) may be retried.
            if !e.contains("rejected") {
                state
                    .ai
                    .pending_logins
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(login, (pending, started));
            }
            return Err(CmdError::from(e));
        }
    };
    let email = tokens.email.clone();
    // Off the async thread: the lock may be held by a refresh doing network I/O.
    blocking(move || sub.with_login_lock(|| config::save_subscription(secrets.as_ref(), sub, &tokens)))
        .await?;
    tracing::info!(subscription = ?sub, "subscription signed in");
    refresh(&state);
    changed(&app);
    Ok(SubscriptionAccountDto { subscription: sub, name: sub.display_name(), email })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "SubscriptionAccount")]
pub struct SubscriptionAccountDto {
    pub subscription: Subscription,
    pub name: &'static str,
    pub email: Option<String>,
}

/// Signed-in subscriptions (never the tokens).
#[tauri::command]
pub async fn subscription_accounts(state: State<'_, AppState>) -> CmdResult<Vec<SubscriptionAccountDto>> {
    let secrets = state.ai.secrets();
    Ok(Subscription::ALL
        .into_iter()
        .filter_map(|sub| {
            let t = config::subscription_tokens(secrets.as_deref(), sub)?;
            Some(SubscriptionAccountDto { subscription: sub, name: sub.display_name(), email: t.email })
        })
        .collect())
}

#[tauri::command]
pub async fn subscription_logout(
    app: AppHandle,
    state: State<'_, AppState>,
    subscription: Subscription,
) -> CmdResult<bool> {
    let r = config::secret_ref("llm", subscription.provider_id()).map_err(CmdError::from)?;
    let store = secrets(&state)?;
    let removed =
        blocking(move || subscription.with_login_lock(|| store.delete(&r)).map_err(|e| e.to_string()))
            .await?;
    refresh(&state);
    changed(&app);
    Ok(removed)
}

// ---------- voice modes ----------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "ModesState")]
pub struct ModesDto {
    pub modes: Vec<VoiceMode>,
    pub builtin_ids: Vec<&'static str>,
    pub default_mode: String,
    pub auto_select: bool,
    pub override_mode: Option<String>,
}

fn modes_dto(state: &AppState) -> CmdResult<ModesDto> {
    let store = state.store();
    Ok(ModesDto {
        modes: dint_modes::load_modes(&store)?,
        builtin_ids: dint_modes::BUILTIN_IDS.to_vec(),
        default_mode: dint_modes::default_mode_id(&store)?,
        auto_select: store.get(&dint_store::keys::MODES_AUTO_SELECT)?,
        override_mode: state.ai.mode_override(),
    })
}

#[tauri::command]
pub async fn list_modes(state: State<'_, AppState>) -> CmdResult<ModesDto> {
    modes_dto(&state)
}

#[tauri::command]
pub async fn save_mode(app: AppHandle, state: State<'_, AppState>, mode: VoiceMode) -> CmdResult<ModesDto> {
    if let Some(llm) = &mode.llm
        && (dint_store::looks_like_secret(&llm.prompt)
            || llm.model.as_deref().is_some_and(dint_store::looks_like_secret))
    {
        return Err(CmdError::from("The mode contains something that looks like an API key"));
    }
    dint_modes::save_mode(&state.store(), &mode)?;
    changed(&app);
    modes_dto(&state)
}

#[tauri::command]
pub async fn delete_mode(app: AppHandle, state: State<'_, AppState>, id: String) -> CmdResult<ModesDto> {
    {
        let store = state.store();
        if dint_modes::default_mode_id(&store)? == id {
            return Err(CmdError::from("This is the default mode; pick another default first"));
        }
        store.delete_voice_mode(&id)?;
        let mut rules = dint_modes::load_rules(&store)?;
        rules.retain(|r| r.mode != id);
        dint_modes::save_rules(&store, &rules)?;
    }
    if state.ai.mode_override().as_deref() == Some(id.as_str()) {
        state.ai.set_mode_override(None);
    }
    changed(&app);
    modes_dto(&state)
}

#[tauri::command]
pub async fn list_rules(state: State<'_, AppState>) -> CmdResult<Vec<AppRule>> {
    Ok(dint_modes::load_rules(&state.store())?)
}

#[tauri::command]
pub async fn save_rules(state: State<'_, AppState>, rules: Vec<AppRule>) -> CmdResult<Vec<AppRule>> {
    let store = state.store();
    let known: Vec<String> = dint_modes::load_modes(&store)?.into_iter().map(|m| m.id).collect();
    if let Some(r) = rules.iter().find(|r| !known.contains(&r.mode)) {
        return Err(CmdError::from(format!("rule points to unknown mode {:?}", r.mode)));
    }
    dint_modes::save_rules(&store, &rules)?;
    Ok(rules)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub struct ImportResult {
    pub modes: usize,
    pub rules: usize,
}

fn import_text(state: &AppState, text: &str) -> CmdResult<ImportResult> {
    let bundle = dint_modes::import(text)?;
    let store = state.store();
    for m in &bundle.modes {
        dint_modes::save_mode(&store, m)?;
    }
    if !bundle.rules.is_empty() {
        let mut rules = dint_modes::load_rules(&store)?;
        for r in &bundle.rules {
            rules.retain(|x| x.when != r.when);
            rules.push(r.clone());
        }
        dint_modes::save_rules(&store, &rules)?;
    }
    Ok(ImportResult { modes: bundle.modes.len(), rules: bundle.rules.len() })
}

/// Import TOML pasted in the UI.
#[tauri::command]
pub async fn import_modes_text(
    app: AppHandle,
    state: State<'_, AppState>,
    text: String,
) -> CmdResult<ImportResult> {
    let r = import_text(&state, &text)?;
    changed(&app);
    Ok(r)
}

/// Pick a TOML file and import it. `None` when the user cancelled.
#[tauri::command]
pub async fn import_modes(app: AppHandle, state: State<'_, AppState>) -> CmdResult<Option<ImportResult>> {
    use tauri_plugin_dialog::DialogExt;
    let dialog = app.dialog().file().add_filter("Voice modes", &["toml"]);
    let Some(path) = crate::commands::dialog_path(|done| dialog.pick_file(done)).await else {
        return Ok(None);
    };
    let text = std::fs::read_to_string(&path)?;
    let r = import_text(&state, &text)?;
    changed(&app);
    Ok(Some(r))
}

/// Export modes (all, or `ids`) plus rules to a TOML file the user picks.
/// Returns the TOML; `path` is the written file, if any.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub struct ExportResult {
    pub toml: String,
    pub path: Option<String>,
}

#[tauri::command]
pub async fn export_modes(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Option<Vec<String>>,
    save: bool,
) -> CmdResult<ExportResult> {
    let toml = {
        let store = state.store();
        let mut modes = dint_modes::load_modes(&store)?;
        let mut rules = dint_modes::load_rules(&store)?;
        if let Some(ids) = &ids {
            modes.retain(|m| ids.contains(&m.id));
            rules.retain(|r| ids.contains(&r.mode));
        }
        dint_modes::export_bundle(&modes, &rules)?
    };
    let mut path = None;
    if save {
        use tauri_plugin_dialog::DialogExt;
        let dialog =
            app.dialog().file().add_filter("Voice modes", &["toml"]).set_file_name("dint-voice-modes.toml");
        if let Some(p) = crate::commands::dialog_path(|done| dialog.save_file(done)).await {
            std::fs::write(&p, &toml)?;
            path = Some(p.display().to_string());
        }
    }
    Ok(ExportResult { toml, path })
}

#[tauri::command]
pub async fn set_default_mode(app: AppHandle, state: State<'_, AppState>, id: String) -> CmdResult<ModesDto> {
    {
        let store = state.store();
        if store.voice_mode(&id)?.is_none() {
            return Err(CmdError::from(format!("unknown mode {id:?}")));
        }
        store.set(&dint_store::keys::MODES_DEFAULT, &id)?;
    }
    changed(&app);
    modes_dto(&state)
}

/// Force a mode for the next dictations (`None` = automatic again).
#[tauri::command]
pub async fn set_mode_override(
    app: AppHandle,
    state: State<'_, AppState>,
    id: Option<String>,
) -> CmdResult<ModesDto> {
    let id = id.filter(|s| !s.is_empty());
    if let Some(id) = &id
        && state.store().voice_mode(id)?.is_none()
    {
        return Err(CmdError::from(format!("unknown mode {id:?}")));
    }
    state.ai.set_mode_override(id);
    changed(&app);
    modes_dto(&state)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub struct ModeTestResult {
    pub prompt: Option<String>,
    pub output: Option<String>,
    pub error: Option<String>,
}

/// Show the rendered prompt for `text` and (with `run`) the AI result.
#[tauri::command]
pub async fn test_mode(
    state: State<'_, AppState>,
    mode: VoiceMode,
    text: String,
    run: bool,
) -> CmdResult<ModeTestResult> {
    let shared = state.ai.clone();
    let vocab = shared.vocabulary_terms();
    let prompt = mode.render_prompt(&dint_modes::PromptVars {
        text: &text,
        language: mode.language.code(),
        app: None,
        vocabulary: &vocab,
    });
    if !run || mode.llm.is_none() {
        return Ok(ModeTestResult { prompt, output: None, error: None });
    }
    let r = run_blocking(move || {
        // Larger budget than dictation: the user waits for this on purpose.
        let job = TextJob {
            mode: Some(&mode),
            pipeline: Pipeline::Skip,
            cleanup: CleanupStep::Explicit,
            budget: EXPLICIT_BUDGET,
            max_change: EXPLICIT_MAX_CHANGE,
            vocabulary: &vocab,
            ..TextJob::new(&text)
        };
        explicit_result(job.run(None, Some(&*shared)))
    })
    .await;
    Ok(match r {
        Ok(out) => ModeTestResult { prompt, output: Some(out), error: None },
        Err(e) => ModeTestResult { prompt, output: None, error: Some(e) },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dint_secrets::{MemoryStore, SecretStore};
    use dint_store::Store;

    fn target(id: &str) -> dint_plugin::TargetApp {
        dint_plugin::TargetApp { id: id.into(), name: None, window_title: None, url_host: None }
    }

    #[test]
    fn dictating_into_dint_voice_keeps_the_text_in_history() {
        // Started from the app's own window (Dictations page button): nothing to
        // type into, so save without inserting instead of failing as "not inserted".
        let fresh = || dint_dictation::DictationConfig { insert: true, live: true, ..Default::default() };
        for own in ["io.dint.voice", "io.dint.voice.dev"] {
            let mut cfg = fresh();
            history_only_session(&mut cfg, Some(&target(own)), false);
            assert!(!cfg.insert && !cfg.live, "{own}");
        }
        for other in [Some(target("com.apple.mail")), Some(target("")), None] {
            let mut cfg = fresh();
            history_only_session(&mut cfg, other.as_ref(), false);
            assert!(cfg.insert && cfg.live, "{other:?}");
            // Windows/Linux report no focused app: the button's explicit request still applies.
            let mut cfg = fresh();
            history_only_session(&mut cfg, other.as_ref(), true);
            assert!(!cfg.insert && !cfg.live, "requested, {other:?}");
        }
    }

    #[test]
    fn settings_round_trip_without_secrets() {
        let store = Store::open_in_memory().unwrap();
        let secrets = MemoryStore::new();
        let mut s =
            AiSettings { provider: "openai".into(), model: "gpt-4o-mini".into(), ..Default::default() };
        s.tasks.insert(
            "summary".into(),
            dint_ai::TaskOverride { provider: "anthropic".into(), model: "claude".into() },
        );
        s.save(&store).unwrap();
        config::write_key(&secrets, "llm", "openai", "sk-test-1234567890abcdefghij").unwrap();
        assert_eq!(AiSettings::load(&store), s);

        for row in store.stored_settings().unwrap() {
            assert!(!row.value.to_string().contains("sk-test"), "{}", row.key);
        }
        let leaky = AiSettings { model: "sk-abcdefghijklmnopqrstuvwxyz".into(), ..s.clone() };
        assert!(leaky.save(&store).is_err(), "key-looking values are refused");
        assert!(AiSettings { provider: "evil".into(), ..s.clone() }.save(&store).is_err());
        assert!(AiSettings { base_url: "file:///etc".into(), ..s }.save(&store).is_err());
        assert!(secrets.exists(&dint_secrets::SecretRef::app("llm.openai")).unwrap());
        assert!(config::secret_ref("llm", "none").is_err());
        assert!(config::secret_ref("llm", "../x").is_err());
    }

    #[test]
    fn providers_are_built_from_settings_and_keys() {
        let secrets = Arc::new(MemoryStore::new());
        let store_arc: Arc<dyn SecretStore> = secrets.clone();
        let mut s =
            AiSettings { provider: "openai".into(), model: "gpt-4o-mini".into(), ..Default::default() };
        let cfg = AiConfig::build(&dint_ai::Resolver::new(), s.clone(), Some(&store_arc));
        assert!(cfg.task("cleanup").unwrap_err().contains("key missing"));

        config::write_key(secrets.as_ref(), "llm", "openai", "sk-xyz").unwrap();
        let cfg = AiConfig::build(&dint_ai::Resolver::new(), s.clone(), Some(&store_arc));
        let r = cfg.task("cleanup").unwrap();
        assert_eq!((r.kind.as_str(), r.model.as_str()), ("openai", "gpt-4o-mini"));
        assert_eq!(r.provider.name(), "OpenAI");

        s.tasks.insert(
            "summary".into(),
            dint_ai::TaskOverride { provider: "ollama".into(), model: "llama3".into() },
        );
        let cfg = AiConfig::build(&dint_ai::Resolver::new(), s.clone(), Some(&store_arc));
        assert_eq!(cfg.task("summary").unwrap().model, "llama3");
        assert_eq!(cfg.task("summary").unwrap().kind, "ollama");

        s.local_only = true;
        let cfg = AiConfig::build(&dint_ai::Resolver::new(), s.clone(), Some(&store_arc));
        assert!(cfg.task("cleanup").unwrap_err().contains("Local-only"));
        assert!(cfg.task("summary").is_ok(), "ollama is local");

        let none = AiConfig::build(&dint_ai::Resolver::new(), AiSettings::default(), Some(&store_arc));
        let sub = AiSettings {
            provider: "claude-subscription".into(),
            model: "claude-x".into(),
            ..Default::default()
        };
        let cfg = AiConfig::build(&dint_ai::Resolver::new(), sub.clone(), Some(&store_arc));
        assert!(cfg.task("cleanup").unwrap_err().contains("not signed in"));
        let tokens = dint_llm::OAuthTokens {
            access: "a".into(),
            refresh: "r".into(),
            expires_at: u64::MAX / 2,
            account_id: None,
            email: Some("me@x.y".into()),
            refresh_at: 0,
        };
        config::save_subscription(secrets.as_ref(), Subscription::Claude, &tokens).unwrap();
        let cfg = AiConfig::build(&dint_ai::Resolver::new(), sub.clone(), Some(&store_arc));
        assert_eq!(cfg.task("cleanup").unwrap().provider.name(), "Claude subscription (Pro/Max)");
        let local = AiConfig::build(
            &dint_ai::Resolver::new(),
            AiSettings { local_only: true, ..sub },
            Some(&store_arc),
        );
        assert!(local.task("cleanup").unwrap_err().contains("Local-only"));
        assert!(none.task("cleanup").is_err());
        assert!(
            dint_ai::is_loopback("http://127.0.0.1:11434/v1") && dint_ai::is_loopback("http://localhost/x")
        );
        assert!(!dint_ai::is_loopback("https://api.openai.com/v1"));
    }

    #[test]
    fn cloud_stt_needs_opt_in_and_consent() {
        let secrets = MemoryStore::new();
        let mut s = AiSettings::default();
        assert!(dint_ai::resolve_stt(&s, Some(&secrets)).unwrap().is_none(), "local by default");
        s.stt_engine = "cloud".into();
        assert!(dint_ai::resolve_stt(&s, Some(&secrets)).is_err(), "no consent");
        s.stt_consent = true;
        assert!(dint_ai::resolve_stt(&s, Some(&secrets)).is_err(), "no key");
        config::write_key(&secrets, "stt", "openai", "sk-1").unwrap();
        let stt = dint_ai::resolve_stt(&s, Some(&secrets)).unwrap().unwrap();
        use dint_plugin::Plugin;
        assert_eq!(stt.manifest().id, "io.dint.stt.openai");
        assert_eq!(dint_llm::cloud_engine_id("openai"), "io.dint.stt.openai/cloud");
        s.local_only = true;
        assert!(dint_ai::resolve_stt(&s, Some(&secrets)).is_err());
    }

    #[test]
    fn complete_uses_task_model_and_reports_missing_config() {
        let shared = AiShared::new(Default::default());
        let req = CompletionRequest {
            model: String::new(),
            messages: vec![Message::text(Role::User, "x")],
            max_tokens: None,
            temperature: None,
            json_schema: None,
        };
        assert!(complete_with(&shared, "summary", req).is_err());
        assert!(improve_text(&shared, "cleanup", "  ", None).is_err());
    }
}
