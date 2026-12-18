//! Dictation wiring: settings → [`dint_dictation::Dictator`] + global
//! shortcut, status events for the UI, history, models and permissions.
//!
//! All platform work happens in the built-in plugins (microphone, speech
//! engine, shortcuts, insertion). This module only connects them and keeps
//! the UI informed through the [`STATUS_EVENT`] event.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use dint_dictation::{DictationConfig, Dictator, ShortcutController, ShortcutMode, Status};
use dint_store::keys;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::commands::{CmdError, CmdResult, DictationDto};
use crate::state::AppState;

module_commands!(
    dictation_status,
    start_dictation,
    stop_dictation,
    cancel_dictation,
    apply_dictation_settings,
    dictation_setup,
    request_accessibility,
    download_model,
    cancel_download,
);

/// Event name the UI listens to.
pub const STATUS_EVENT: &str = "dictation-status";
/// Event with model download progress.
pub const DOWNLOAD_EVENT: &str = "model-download";
/// Event (no payload) after a dictation was stored, edited or deleted.
pub const DICTATIONS_CHANGED_EVENT: &str = "dictations-changed";

/// Whether a change to `key` needs [`Runtime::apply`] (settings dispatcher).
pub fn affects_runtime(key: &str) -> bool {
    let watched: [&dyn dint_store::AnySettingKey; 6] = [
        &keys::DICTATION_MODEL,
        &keys::DICTATION_LIVE,
        &keys::DICTATION_LANGUAGES,
        &keys::DICTATION_SHORTCUT,
        &keys::DICTATION_SHORTCUT_MODE,
        &keys::RECORDING_MIC_DEVICE,
    ];
    watched.iter().any(|k| k.key() == key)
}

/// Effective local speech model: `dictation.model`, else the engine default.
pub fn model_id(store: &dint_store::Store) -> String {
    dint_meetings::local_model_id(store)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[derive(ts_rs::TS)]
pub enum DictationState {
    #[default]
    Idle,
    Recording,
    Transcribing,
    Inserted,
    Failed,
}

/// Payload of the `dictation-status` event.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub struct DictationStatus {
    pub state: DictationState,
    /// Input level 0.0..=1.0 while recording.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub level: Option<f32>,
    /// The stored dictation, once inserted (or, with `failed`, recognized
    /// and saved but not inserted).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub dictation: Option<DictationDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message: Option<String>,
}

impl DictationStatus {
    fn failed(message: impl Into<String>) -> Self {
        Self { state: DictationState::Failed, message: Some(message.into()), ..Default::default() }
    }
}

/// Last status sent, so a freshly opened window can ask for it.
#[derive(Default)]
pub struct StatusCell(pub Mutex<DictationStatus>);

/// Remember and broadcast a status change.
pub fn emit_status(app: &AppHandle, status: DictationStatus) {
    let prev = app.try_state::<StatusCell>().map(|cell| {
        std::mem::replace(&mut *cell.0.lock().unwrap_or_else(|e| e.into_inner()), status.clone())
    });
    crate::windows::on_dictation_status(app, &status);
    crate::ops::on_dictation_status(app, &status);
    // Level meter updates arrive many times a second; the recording control
    // only cares about phase changes.
    if !is_level_update(prev.as_ref(), &status) {
        crate::recording::notify(app);
    }
    if let Err(e) = app.emit(STATUS_EVENT, status) {
        tracing::warn!(%e, "emitting dictation status failed");
    }
}

/// Whether `next` only moves the level meter of the phase `prev` already announced.
fn is_level_update(prev: Option<&DictationStatus>, next: &DictationStatus) -> bool {
    next.level.is_some()
        && next.dictation.is_none()
        && next.message.is_none()
        && prev.is_some_and(|p| p.state == next.state)
}

/// Dictator + shortcut listener, held in Tauri managed state.
pub struct Runtime {
    pub dictator: Arc<Dictator>,
    shortcut: Mutex<Option<ShortcutController>>,
    /// Shortcut problem shown in Settings (e.g. missing permission).
    shortcut_error: Mutex<Option<String>>,
    download: Mutex<Option<ActiveDownload>>,
    /// Serialises shortcut (re)starts: `apply()` and the permission retry
    /// can run at the same time (settings save, download done, window focus).
    shortcut_op: Mutex<()>,
    /// Serializes [`Runtime::apply`] (settings dispatcher and the
    /// `apply_dictation_settings` command can run at the same time) and
    /// remembers what it applied last, so a repeated apply is a no-op.
    applying: Mutex<Option<Applied>>,
    /// Set by `start_dictation(history_only)` for the session it starts;
    /// taken by the session hook ([`Runtime::take_history_only`]).
    history_only_next: AtomicBool,
}

/// What [`Runtime::apply`] applied last.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Applied {
    binding: String,
    mode: ShortcutMode,
    model: String,
    model_installed: bool,
}

/// What an apply has to do besides `set_config` (pure; tested).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ApplyPlan {
    /// Restart the global shortcut listener. Restarting drops a running
    /// Hold-mode press (its Released event), so only on a binding / mode
    /// change or when no listener runs (first apply, earlier failure).
    restart_shortcut: bool,
    /// Load the speech model in the background (new model, or it just got installed).
    preload: bool,
}

fn apply_plan(prev: Option<&Applied>, next: &Applied, listening: bool) -> ApplyPlan {
    let restart_shortcut =
        !listening || prev.is_none_or(|p| p.binding != next.binding || p.mode != next.mode);
    let preload = next.model_installed && prev.is_none_or(|p| p.model != next.model || !p.model_installed);
    ApplyPlan { restart_shortcut, preload }
}

impl Runtime {
    /// (Re)start the dictation shortcut listener and record any error.
    fn start_shortcut(&self, state: &AppState, p: &Prefs) {
        let _op = lock(&self.shortcut_op);
        self.start_shortcut_locked(state, p);
    }

    /// Caller holds `shortcut_op`.
    fn start_shortcut_locked(&self, state: &AppState, p: &Prefs) {
        if let Some(old) = lock(&self.shortcut).take() {
            old.stop();
        }
        let result =
            ShortcutController::start(state.registry.clone(), &p.binding, p.mode, self.dictator.clone());
        let error = match result {
            Ok(c) => {
                tracing::info!(binding = %p.binding, mode = ?p.mode, "dictation shortcut active");
                *lock(&self.shortcut) = Some(c);
                None
            }
            Err(e) => {
                tracing::warn!(binding = %p.binding, %e, "dictation shortcut not available");
                Some(e.to_string())
            }
        };
        *lock(&self.shortcut_error) = error;
    }

    /// Retry a failed shortcut once the OS permission is there (e.g. the user
    /// granted Accessibility after launch), so it works without a restart.
    /// A working shortcut is left alone.
    pub fn retry_shortcut_if_failed(&self, app: &AppHandle) {
        let _op = lock(&self.shortcut_op);
        if lock(&self.shortcut_error).is_none() || !dint_shortcuts::has_permission() {
            return;
        }
        let state = app.state::<AppState>();
        let p = prefs(&state);
        self.start_shortcut_locked(&state, &p);
    }
}

/// The running model download (one at a time).
struct ActiveDownload {
    model: String,
    cancel: Arc<AtomicBool>,
}

/// Whether an app id (bundle id) is Dint Voice itself (prod or Dev variant).
pub fn is_own_app(id: &str) -> bool {
    id.starts_with("io.dint.voice")
}

/// Insert `text` into `target` outside a dictation (paste from history,
/// quick actions): the dictation's insert-with-fallback (panic guard, per-app
/// preference). Refuses to insert into our own windows.
pub fn insert_text(
    app: &AppHandle,
    target: dint_plugin::TargetApp,
    text: &str,
) -> Result<&'static str, String> {
    if is_own_app(&target.id) {
        return Err("Switch to the app you want to paste into first".into());
    }
    let method = match app.try_state::<Runtime>() {
        Some(runtime) => runtime.dictator.insert_text(target, text),
        None => dint_dictation::Inserter::new(
            app.state::<AppState>().registry.clone(),
            Some(target),
            Default::default(),
        )
        .insert(text),
    }?;
    Ok(method.as_str())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone)]
struct Prefs {
    config: DictationConfig,
    binding: String,
    mode: ShortcutMode,
}

fn prefs(state: &AppState) -> Prefs {
    let store = state.store();
    let config = DictationConfig {
        engine: Some(dint_engine::local_engine_id()),
        model: model_id(&store),
        languages: store.get_or_default(&keys::DICTATION_LANGUAGES),
        live: store.get_or_default(&keys::DICTATION_LIVE),
        sample_rate: dint_engine::SAMPLE_RATE,
        audio_device: store.get_or_default(&keys::RECORDING_MIC_DEVICE),
        insert: true,
        voice_mode: None,
        auto_stop: None,
    };
    let binding = store.get_or_default(&keys::DICTATION_SHORTCUT);
    let mode = match store.get_or_default(&keys::DICTATION_SHORTCUT_MODE) {
        keys::ShortcutMode::Hold => ShortcutMode::Hold,
        keys::ShortcutMode::Toggle => ShortcutMode::Toggle,
    };
    Prefs { config, binding, mode }
}

/// Map the orchestrator status to the UI shape; store finished dictations.
fn on_status(app: &AppHandle, status: Status) {
    let ui = match status {
        Status::Idle => DictationStatus::default(),
        Status::Recording { level } => {
            DictationStatus { state: DictationState::Recording, level: Some(level), ..Default::default() }
        }
        Status::Transcribing => DictationStatus { state: DictationState::Transcribing, ..Default::default() },
        Status::Inserted { dictation } => {
            save_dictation(app, &dictation);
            DictationStatus {
                state: DictationState::Inserted,
                dictation: Some(dictation.into()),
                ..Default::default()
            }
        }
        // Recognized but not inserted (no text field focused): keep it in the
        // history and hand the text to the overlay so it can be copied.
        Status::NotInserted { dictation, message } => {
            save_dictation(app, &dictation);
            DictationStatus { dictation: Some(dictation.into()), ..DictationStatus::failed(message) }
        }
        Status::Failed(message) => DictationStatus::failed(message),
    };
    emit_status(app, ui);
}

fn save_dictation(app: &AppHandle, dictation: &dint_core::Dictation) {
    if let Err(e) = app.state::<AppState>().store().insert_dictation(dictation) {
        tracing::error!(%e, "saving dictation failed");
    }
    crate::ai::on_dictation_saved(app, dictation);
    let _ = app.emit(DICTATIONS_CHANGED_EVENT, ());
}

impl Runtime {
    pub fn new(app: &AppHandle) -> Self {
        let state = app.state::<AppState>();
        let p = prefs(&state);
        let handle = app.clone();
        let dictator = Arc::new(Dictator::new(
            state.registry.clone(),
            p.config,
            Arc::new(move |s| on_status(&handle, s)),
            Box::new(dint_insertion::focused_target),
        ));
        crate::ai::install_session_hook(app, &dictator);
        Self {
            dictator,
            shortcut: Mutex::new(None),
            shortcut_error: Mutex::new(None),
            download: Mutex::new(None),
            shortcut_op: Mutex::new(()),
            applying: Mutex::new(None),
            history_only_next: AtomicBool::new(false),
        }
    }

    /// Whether the session being opened should only be saved to history (one-shot).
    pub fn take_history_only(&self) -> bool {
        self.history_only_next.swap(false, Ordering::SeqCst)
    }

    /// A model download (speech or diarization; one at a time) is running.
    pub fn is_downloading(&self) -> bool {
        lock(&self.download).is_some()
    }

    /// Id of the model being downloaded, if any.
    pub fn downloading_model(&self) -> Option<String> {
        lock(&self.download).as_ref().map(|d| d.model.clone())
    }

    /// (Re)apply settings: dictation config, and only when they changed the
    /// global shortcut and the model preload. Idempotent: the settings
    /// dispatcher and `apply_dictation_settings` may both call it for one save.
    pub fn apply(&self, app: &AppHandle) {
        let mut applied = lock(&self.applying);
        let state = app.state::<AppState>();
        let p = prefs(&state);
        let models_dir = state.dirs.models();
        let next = Applied {
            binding: p.binding.clone(),
            mode: p.mode,
            model: p.config.model.clone(),
            model_installed: dint_engine::is_installed(&models_dir, &p.config.model),
        };
        let listening = lock(&self.shortcut).is_some();
        let plan = apply_plan(applied.as_ref(), &next, listening);
        self.dictator.set_config(p.config.clone());
        if plan.restart_shortcut {
            self.start_shortcut(&state, &p);
        }
        *applied = Some(next);
        drop(applied);

        // Load the model in the background so the first dictation is fast.
        if plan.preload {
            let model = p.config.model;
            let registry = state.registry.clone();
            std::thread::spawn(move || {
                let engine = registry
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .speech_engine(&dint_engine::local_engine_id());
                if let Some(engine) = engine {
                    let started = std::time::Instant::now();
                    let silence = dint_plugin::AudioChunk {
                        sample_rate: dint_engine::SAMPLE_RATE,
                        samples: vec![0.0; 1600],
                    };
                    match engine.transcribe(&model, &silence, &Default::default()) {
                        Ok(_) => {
                            tracing::info!(%model, ms = started.elapsed().as_millis() as u64, "speech model ready")
                        }
                        Err(e) => tracing::warn!(%model, %e, "preloading speech model failed"),
                    }
                }
            });
        }
    }

    pub fn shutdown(&self) {
        self.dictator.cancel();
        if let Some(c) = lock(&self.shortcut).take() {
            c.stop();
        }
    }
}

#[tauri::command]
pub fn dictation_status(cell: State<'_, StatusCell>) -> DictationStatus {
    lock(&cell.0).clone()
}

/// Start from the UI. `history_only` (Dictations page button): save the
/// result to the history without typing it anywhere; the focused field is our
/// own button. Onboarding omits it to type into its test field.
#[tauri::command]
pub fn start_dictation(app: AppHandle, history_only: Option<bool>) -> CmdResult<()> {
    let runtime = app.try_state::<Runtime>();
    if let Some(r) = &runtime {
        r.history_only_next.store(history_only.unwrap_or(false), Ordering::SeqCst);
    }
    // The session hook runs inside `start` and takes the flag; clear it in
    // case the start was refused before the hook ran.
    let result = crate::recording::control(&app).start(dint_recording::Mode::Dictation);
    if let Some(r) = &runtime {
        r.history_only_next.store(false, Ordering::SeqCst);
    }
    result.map(|_| ()).map_err(|e| CmdError::from(e.message))
}

#[tauri::command]
pub fn stop_dictation(app: AppHandle) -> CmdResult<()> {
    crate::recording::control(&app).stop_dictation();
    Ok(())
}

#[tauri::command]
pub fn cancel_dictation(app: AppHandle) -> CmdResult<()> {
    crate::recording::control(&app).cancel_dictation();
    Ok(())
}

/// Re-read dictation settings (call after changing `dictation.*`).
#[tauri::command]
pub async fn apply_dictation_settings(app: AppHandle) -> CmdResult<DictationSetup> {
    app.state::<Runtime>().apply(&app);
    Ok(setup(&app))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "SpeechModel")]
pub struct ModelDto {
    pub id: &'static str,
    pub name: &'static str,
    pub size_bytes: u64,
    pub languages: Vec<&'static str>,
    pub streaming: bool,
    pub installed: bool,
    pub default: bool,
    /// Published accuracy (word error rate), when known.
    pub rating: Option<SpeechRatingDto>,
}

/// Word error rate of a speech model from a public benchmark (lower is better).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "SpeechRating")]
pub struct SpeechRatingDto {
    /// Average WER (%) on five English test sets ([`dint_engine::ratings::ENGLISH_SETS`]).
    pub english_wer: f32,
    pub dutch_wer: Option<f32>,
    /// Place on the Open ASR Leaderboard and the number of models on it.
    pub rank: Option<u32>,
    pub of: Option<u32>,
    pub source: &'static str,
    pub source_url: &'static str,
    pub as_of: &'static str,
    pub english_sets: &'static str,
}

impl From<dint_engine::SpeechRating> for SpeechRatingDto {
    fn from(r: dint_engine::SpeechRating) -> Self {
        Self {
            english_wer: (r.english_wer * 100.0).round() / 100.0,
            dutch_wer: r.dutch_wer,
            rank: r.leaderboard_rank.map(|x| x.0),
            of: r.leaderboard_rank.map(|x| x.1),
            source: r.source,
            source_url: r.source_url,
            as_of: r.as_of,
            english_sets: dint_engine::ratings::ENGLISH_SETS,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub struct DictationSetup {
    /// Accessibility (macOS): needed for the shortcut and for typing.
    pub accessibility: bool,
    pub model_installed: bool,
    pub model: String,
    pub shortcut: String,
    #[ts(type = "\"hold\" | \"toggle\"")]
    pub shortcut_mode: &'static str,
    pub shortcut_error: Option<String>,
    pub live: bool,
    pub models: Vec<ModelDto>,
    pub downloading: bool,
    /// Model being downloaded (speech or diarization).
    pub downloading_model: Option<String>,
}

fn setup(app: &AppHandle) -> DictationSetup {
    let state = app.state::<AppState>();
    let runtime = app.state::<Runtime>();
    let p = prefs(&state);
    let dir = state.dirs.models();
    DictationSetup {
        accessibility: dint_insertion::accessibility_trusted(false),
        model_installed: dint_engine::is_installed(&dir, &p.config.model),
        model: p.config.model,
        shortcut: p.binding,
        shortcut_mode: match p.mode {
            ShortcutMode::Hold => "hold",
            ShortcutMode::Toggle => "toggle",
        },
        shortcut_error: lock(&runtime.shortcut_error).clone(),
        live: p.config.live,
        models: dint_engine::catalog()
            .into_iter()
            .map(|m| ModelDto {
                id: m.id,
                name: m.name,
                size_bytes: m.size_bytes,
                languages: m.languages.to_vec(),
                streaming: m.streaming,
                installed: dint_engine::is_installed(&dir, m.id),
                default: m.id == dint_engine::default_model_id(),
                rating: dint_engine::speech_rating(m.id).map(SpeechRatingDto::from),
            })
            .collect(),
        downloading: runtime.is_downloading(),
        downloading_model: runtime.downloading_model(),
    }
}

#[tauri::command]
pub async fn dictation_setup(app: AppHandle) -> CmdResult<DictationSetup> {
    let handle = app.clone();
    let _ = tauri::async_runtime::spawn_blocking(move || {
        handle.state::<Runtime>().retry_shortcut_if_failed(&handle);
    })
    .await;
    Ok(setup(&app))
}

/// Show the OS permission prompt (macOS Accessibility).
#[tauri::command]
pub async fn request_accessibility() -> CmdResult<bool> {
    dint_shortcuts::request_permission();
    Ok(dint_insertion::accessibility_trusted(true))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub(crate) struct DownloadProgress {
    model: String,
    downloaded: u64,
    total: Option<u64>,
    done: bool,
    error: Option<String>,
}

/// Download a model in the background; progress via `model-download`.
/// With `select`, the model becomes the dictation model once it is installed,
/// so the download can finish while the user moves on (e.g. in onboarding).
#[tauri::command]
pub async fn download_model(app: AppHandle, model: String, select: Option<bool>) -> CmdResult<()> {
    let select = select.unwrap_or(false);
    let runtime = app.state::<Runtime>();
    let cancel = {
        let mut slot = lock(&runtime.download);
        if slot.is_some() {
            return Err(CmdError::from("A download is already running"));
        }
        let c = Arc::new(AtomicBool::new(false));
        *slot = Some(ActiveDownload { model: model.clone(), cancel: c.clone() });
        c
    };
    let dir = app.state::<AppState>().dirs.models();
    // Only select the model if the user did not pick another one meanwhile.
    let model_before = stored_model(&app.state::<AppState>());
    let handle = app.clone();
    std::thread::Builder::new()
        .name("dint-model-download".into())
        .spawn(move || {
            let mut last = std::time::Instant::now() - std::time::Duration::from_secs(1);
            let mut progress = |downloaded: u64, total: Option<u64>| {
                if last.elapsed().as_millis() >= 200 {
                    last = std::time::Instant::now();
                    let p = DownloadProgress {
                        model: model.clone(),
                        downloaded,
                        total,
                        done: false,
                        error: None,
                    };
                    let _ = handle.emit(DOWNLOAD_EVENT, p);
                }
            };
            let result = dint_engine::download(&dir, &model, &mut progress, &cancel);
            let error = match result {
                Ok(path) => {
                    tracing::info!(path = %path.display(), "model downloaded");
                    let state = handle.state::<AppState>();
                    if select && stored_model(&state) == model_before {
                        let store = state.store();
                        if let Err(e) = store.set(&keys::DICTATION_MODEL, &Some(model.clone())) {
                            tracing::warn!(%e, "selecting the downloaded model failed");
                        }
                    }
                    handle.state::<Runtime>().apply(&handle);
                    None
                }
                Err(e) if cancel.load(Ordering::SeqCst) => Some(format!("Cancelled ({e})")),
                Err(e) => Some(e.to_string()),
            };
            // Cleared after selecting, so the UI never sees "not downloading, not installed".
            *lock(&handle.state::<Runtime>().download) = None;
            let p = DownloadProgress { model, downloaded: 0, total: None, done: true, error };
            let _ = handle.emit(DOWNLOAD_EVENT, p);
        })
        .map_err(CmdError::from)?;
    Ok(())
}

/// Stored `dictation.model` (None = default).
fn stored_model(state: &AppState) -> Option<String> {
    state.store().get_or_default(&keys::DICTATION_MODEL)
}

#[tauri::command]
pub fn cancel_download(runtime: State<'_, Runtime>) -> CmdResult<()> {
    if let Some(d) = lock(&runtime.download).as_ref() {
        d.cancel.store(true, Ordering::SeqCst);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_serializes_in_ui_shape() {
        let s = DictationStatus { state: DictationState::Recording, level: Some(0.5), ..Default::default() };
        assert_eq!(
            serde_json::to_value(&s).unwrap(),
            serde_json::json!({"state": "recording", "level": 0.5})
        );
        let idle = serde_json::to_value(DictationStatus::default()).unwrap();
        assert_eq!(idle, serde_json::json!({"state": "idle"}));
    }

    #[test]
    fn level_updates_do_not_notify_the_recording_control() {
        let st = |state, level: Option<f32>| DictationStatus { state, level, ..Default::default() };
        let rec = st(DictationState::Recording, None);
        assert!(is_level_update(Some(&rec), &st(DictationState::Recording, Some(0.4))));
        // Phase change, first status, or a status without a level: notify.
        assert!(!is_level_update(
            Some(&st(DictationState::Idle, None)),
            &st(DictationState::Recording, Some(0.1))
        ));
        assert!(!is_level_update(None, &st(DictationState::Recording, Some(0.1))));
        assert!(!is_level_update(Some(&rec), &rec));
        let msg = DictationStatus { message: Some("x".into()), ..st(DictationState::Recording, Some(0.1)) };
        assert!(!is_level_update(Some(&rec), &msg));
    }

    fn applied(binding: &str, mode: ShortcutMode, model: &str, installed: bool) -> Applied {
        Applied { binding: binding.into(), mode, model: model.into(), model_installed: installed }
    }

    #[test]
    fn apply_restarts_the_shortcut_only_on_binding_or_mode_change() {
        let a = applied("Alt+Space", ShortcutMode::Hold, "m1", true);
        let first = apply_plan(None, &a, false);
        assert_eq!(first, ApplyPlan { restart_shortcut: true, preload: true });
        // Same settings again (dispatcher + UI apply for one save): nothing to do.
        assert_eq!(apply_plan(Some(&a), &a, true), ApplyPlan::default());
        // Language / live / mic changes are not part of `Applied`: no restart, no preload.
        let b = applied("Alt+Space", ShortcutMode::Toggle, "m1", true);
        assert_eq!(apply_plan(Some(&a), &b, true), ApplyPlan { restart_shortcut: true, preload: false });
        let c = applied("Ctrl+D", ShortcutMode::Hold, "m1", true);
        assert!(apply_plan(Some(&a), &c, true).restart_shortcut);
        // No listener (earlier failure): retried.
        assert!(apply_plan(Some(&a), &a, false).restart_shortcut);
    }

    #[test]
    fn apply_preloads_only_a_new_or_newly_installed_model() {
        let a = applied("Alt+Space", ShortcutMode::Hold, "m1", true);
        assert!(apply_plan(Some(&a), &applied("Alt+Space", ShortcutMode::Hold, "m2", true), true).preload);
        assert!(!apply_plan(Some(&a), &applied("Alt+Space", ShortcutMode::Hold, "m2", false), true).preload);
        let missing = applied("Alt+Space", ShortcutMode::Hold, "m1", false);
        assert!(apply_plan(Some(&missing), &a, true).preload, "download finished");
    }

    #[test]
    fn defaults_come_from_the_registry() {
        let store = dint_store::Store::open_in_memory().unwrap();
        assert_eq!(model_id(&store), dint_engine::default_model_id());
        assert_eq!(store.get(&keys::DICTATION_SHORTCUT).unwrap(), dint_shortcuts::default_binding());
        store.set(&keys::DICTATION_MODEL, &Some("x".to_owned())).unwrap();
        assert_eq!(model_id(&store), "x");
        assert!(affects_runtime("dictation.shortcut_mode"));
        assert!(affects_runtime("recording.mic_device"));
        assert!(!affects_runtime("ui.theme"));
    }
}
