//! Notifications, diagnostics and system probe (plan 04).
//!
//! * Notifications go through [`dint_notify::Notifier`] (per-kind switches, text
//!   redaction, dedupe, rate limits, quiet hours) with a `tauri-plugin-notification`
//!   sink. Everything also lands in the in-app history (Settings → Notifications).
//! * Diagnostics: redacted log bundle ([`dint_diag::DiagnosticBundle`]) saved through a
//!   native save dialog, never uploaded; logs folder; log level.
//! * System info: [`dint_probe::probe`] + derived feature support + model advice.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use dint_notify::{
    Lang, Notification, NotificationKind, NotificationSettings, Notifier, NotifyError, NotifySink, QuietHours,
};
use dint_store::{DataDirs, Store, keys};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter as _, Manager as _, State};
use time::format_description::well_known::Rfc3339;

use crate::commands::{CmdError, CmdResult};
use crate::dictation::{DictationState, DictationStatus};
use crate::state::AppState;

module_commands!(
    get_notification_settings,
    set_notification_settings,
    notification_history,
    clear_notification_history,
    diagnostics_preview,
    diagnostics_bundle,
    open_logs_folder,
    system_info,
    get_diagnostics_settings,
    set_diagnostics_settings,
    notify_update_available,
);

/// Emitted when the in-app notification list changed.
pub const NOTIFICATIONS_EVENT: &str = "notifications-changed";

const LOG_LEVELS: [&str; 5] = ["error", "warn", "info", "debug", "trace"];

/// Start file logging (redacted, rolling) and the crash hook.
pub fn init_logging(dirs: &DataDirs) -> dint_diag::DiagGuard {
    dint_diag::install_panic_hook(dirs.logs(), env!("CARGO_PKG_VERSION"));
    // `diagnostics.log_level` (read-only peek; the store is opened properly later).
    let level =
        Store::open_read_only(&dirs.database()).ok().and_then(|s| s.get(&keys::DIAGNOSTICS_LOG_LEVEL).ok());
    let cfg = dint_diag::LogConfig { default_filter: log_filter(level.as_deref()), ..Default::default() };
    dint_diag::init(&dirs.logs(), cfg)
}

/// Filter for a `diagnostics.log_level` value (`DINT_LOG`/`RUST_LOG` still win).
pub fn log_filter(level: Option<&str>) -> String {
    match level {
        Some(l @ ("error" | "warn")) => l.to_owned(),
        Some("debug") => "debug".into(),
        Some("trace") => "trace".into(),
        _ => "info,dint=debug".into(),
    }
}

// --- notifications -----------------------------------------------------------

/// Desktop banners through `tauri-plugin-notification`. Banners are passive.
pub struct TauriSink {
    app: AppHandle,
}

impl NotifySink for TauriSink {
    fn show(&self, _id: dint_notify::NotificationId, n: &Notification) -> Result<(), NotifyError> {
        use tauri_plugin_notification::NotificationExt as _;
        let mut b = self.app.notification().builder().title(&n.title);
        if !n.body.is_empty() {
            b = b.body(&n.body);
        }
        b.show().map_err(|e| NotifyError::Backend(e.to_string()))
    }
}

struct Ops {
    notifier: Notifier<TauriSink>,
    last_dictation: Mutex<DictationState>,
}

/// Notification settings from the store (key defaults for anything unset).
pub fn settings_from(store: &Store) -> NotificationSettings {
    let mut s = NotificationSettings::default();
    for key in NotificationKind::KEYS {
        let k = keys::notification_enabled(key);
        if store.is_stored(&k).unwrap_or(false) {
            s.set_enabled(key, store.get_or_default(&k));
        }
    }
    s.show_text = store.get_or_default(&keys::NOTIFICATIONS_SHOW_TEXT);
    s.respect_quiet = store.get_or_default(&keys::NOTIFICATIONS_RESPECT_QUIET);
    s.dictation_banners = store.get_or_default(&keys::NOTIFICATIONS_DICTATION_BANNERS);
    s.quiet_hours = store.get_or_default(&keys::NOTIFICATIONS_QUIET_HOURS).and_then(|q| {
        (q.start_minute < 1440 && q.end_minute < 1440)
            .then_some(QuietHours { start_minute: q.start_minute, end_minute: q.end_minute })
    });
    s
}

fn load_settings(state: &AppState) -> NotificationSettings {
    settings_from(&state.store())
}

/// Re-read `notifications.*` into the running notifier (settings dispatcher).
pub fn apply_notification_settings(app: &AppHandle) {
    if let Some(ops) = app.try_state::<Ops>() {
        ops.notifier.set_settings(load_settings(&app.state::<AppState>()));
    }
}

pub fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let settings = load_settings(&app.state::<AppState>());
    let notifier = Notifier::new(TauriSink { app: app.clone() }, settings);
    app.manage(Ops { notifier, last_dictation: Mutex::new(DictationState::Idle) });
    Ok(())
}

/// Show a notification through the policy (rate limits, privacy, quiet hours).
pub fn notify(app: &AppHandle, n: Notification) {
    let Some(ops) = app.try_state::<Ops>() else {
        tracing::debug!("notification before ops setup; dropped");
        return;
    };
    if ops.notifier.notify(n).id().is_some() {
        let _ = app.emit(NOTIFICATIONS_EVENT, ());
    }
}

/// Notification for a dictation status change, if any. `prev` is the previous state.
pub fn dictation_notification(prev: DictationState, status: &DictationStatus) -> Option<Notification> {
    if prev == status.state {
        return None;
    }
    let lang = Lang::En;
    match status.state {
        // Recognized but not inserted: the text is in the history (never in the banner).
        DictationState::Failed if status.dictation.is_some() => Some(Notification::new(
            NotificationKind::Error { code: "E_NOT_INSERTED".into() },
            "Dictation not inserted",
            "The text could not be inserted. It is saved in Dictations.",
        )),
        DictationState::Failed => {
            let detail = status.message.as_deref().map(dint_diag::redact_text).unwrap_or_default();
            let detail: String = detail.chars().take(dint_notify::MAX_TEXT_CHARS).collect();
            let body =
                if detail.is_empty() { "The dictation could not be completed.".to_owned() } else { detail };
            Some(Notification::new(
                NotificationKind::Error { code: "E_DICTATION".into() },
                "Dictation failed",
                body,
            ))
        }
        DictationState::Recording => {
            Some(Notification::localized(NotificationKind::RecordingStarted { meeting: false }, lang))
        }
        DictationState::Inserted => {
            let n = Notification::localized(NotificationKind::RecordingStopped { meeting: false }, lang);
            // Text only reaches the banner with `notifications.show_text` (policy strips it otherwise).
            Some(
                match status
                    .dictation
                    .as_ref()
                    .map(|d| d.final_text.as_str())
                    .filter(|t| !t.trim().is_empty())
                {
                    Some(text) => n.with_text(text),
                    None => n,
                },
            )
        }
        DictationState::Idle | DictationState::Transcribing => None,
    }
}

/// Called on every dictation status change (error / corrected notifications).
pub fn on_dictation_status(app: &AppHandle, status: &DictationStatus) {
    let Some(ops) = app.try_state::<Ops>() else { return };
    let prev =
        std::mem::replace(&mut *ops.last_dictation.lock().unwrap_or_else(|e| e.into_inner()), status.state);
    if let Some(n) = dictation_notification(prev, status) {
        notify(app, n);
    }
}

/// `{startMinute, endMinute}`, the stored shape of `notifications.quiet_hours`.
pub use dint_store::keys::QuietHours as QuietHoursDto;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "NotificationSettings")]
pub struct NotificationSettingsDto {
    /// Per kind key (`recording_started`, `error`, …).
    pub enabled: BTreeMap<String, bool>,
    pub show_text: bool,
    pub respect_quiet: bool,
    pub dictation_banners: bool,
    pub quiet_hours: Option<QuietHoursDto>,
}

impl From<&NotificationSettings> for NotificationSettingsDto {
    fn from(s: &NotificationSettings) -> Self {
        let enabled = NotificationKind::KEYS
            .iter()
            .map(|k| (k.to_string(), s.enabled.get(*k).copied().unwrap_or(true)))
            .collect();
        Self {
            enabled,
            show_text: s.show_text,
            respect_quiet: s.respect_quiet,
            dictation_banners: s.dictation_banners,
            quiet_hours: s
                .quiet_hours
                .map(|q| QuietHoursDto { start_minute: q.start_minute, end_minute: q.end_minute }),
        }
    }
}

#[tauri::command]
pub async fn get_notification_settings(state: State<'_, AppState>) -> CmdResult<NotificationSettingsDto> {
    Ok((&load_settings(&state)).into())
}

#[tauri::command]
pub async fn set_notification_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    settings: NotificationSettingsDto,
) -> CmdResult<NotificationSettingsDto> {
    if settings.quiet_hours.is_some_and(|q| q.start_minute >= 1440 || q.end_minute >= 1440) {
        return Err(CmdError::from("quiet hours out of range"));
    }
    {
        let store = state.store();
        for (key, on) in &settings.enabled {
            if NotificationKind::KEYS.contains(&key.as_str()) {
                store.set(&keys::notification_enabled(key), on)?;
            }
        }
        store.set(&keys::NOTIFICATIONS_SHOW_TEXT, &settings.show_text)?;
        store.set(&keys::NOTIFICATIONS_RESPECT_QUIET, &settings.respect_quiet)?;
        store.set(&keys::NOTIFICATIONS_DICTATION_BANNERS, &settings.dictation_banners)?;
        store.set(&keys::NOTIFICATIONS_QUIET_HOURS, &settings.quiet_hours)?;
    }
    let loaded = load_settings(&state);
    if let Some(ops) = app.try_state::<Ops>() {
        ops.notifier.set_settings(loaded.clone());
    }
    Ok((&loaded).into())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "NotificationEntry")]
pub struct HistoryDto {
    pub id: u64,
    pub at: String,
    pub kind: &'static str,
    pub title: String,
    pub body: String,
    pub bannered: bool,
    pub suppressed: Option<String>,
}

#[tauri::command]
pub async fn notification_history(app: AppHandle) -> CmdResult<Vec<HistoryDto>> {
    let Some(ops) = app.try_state::<Ops>() else { return Ok(Vec::new()) };
    Ok(ops
        .notifier
        .history()
        .into_iter()
        .rev()
        .map(|e| HistoryDto {
            id: e.id.0,
            at: time::OffsetDateTime::from(e.at).format(&Rfc3339).unwrap_or_default(),
            kind: e.notification.kind.key(),
            title: e.notification.title,
            body: e.notification.body,
            bannered: e.bannered,
            suppressed: e
                .suppressed
                .and_then(|r| serde_json::to_value(r).ok())
                .and_then(|v| v.as_str().map(str::to_owned)),
        })
        .collect())
}

#[tauri::command]
pub async fn clear_notification_history(app: AppHandle) -> CmdResult<()> {
    if let Some(ops) = app.try_state::<Ops>() {
        ops.notifier.clear_history();
        let _ = app.emit(NOTIFICATIONS_EVENT, ());
    }
    Ok(())
}

/// Tell the user an update is available (the UI calls this after its update check).
#[tauri::command]
pub async fn notify_update_available(app: AppHandle, version: String) -> CmdResult<()> {
    let version: String =
        version.chars().filter(|c| c.is_ascii_alphanumeric() || ".-+".contains(*c)).take(32).collect();
    if version.is_empty() {
        return Err(CmdError::from("invalid version"));
    }
    notify(&app, Notification::localized(NotificationKind::UpdateAvailable { version }, Lang::En));
    Ok(())
}

// --- diagnostics -------------------------------------------------------------

fn bundle(state: &AppState, include_plugin_output: bool) -> CmdResult<dint_diag::DiagnosticBundle> {
    let (settings, database) = {
        let store = state.store();
        let settings: serde_json::Map<String, Value> =
            store.stored_settings()?.into_iter().map(|s| (s.key, s.value)).collect();
        let database = json!({ "schema_version": store.schema_version()? });
        (Value::Object(settings), database)
    };
    let plugins: Vec<Value> = state
        .registry()
        .plugins()
        .map(|p| {
            json!({
                "id": p.manifest.id,
                "version": p.manifest.version.to_string(),
                "enabled": p.enabled,
                "builtin": p.builtin,
                "capabilities": p.capabilities,
            })
        })
        .collect();
    let opts = dint_diag::BundleOptions {
        app_version: env!("CARGO_PKG_VERSION").into(),
        build: Some(if cfg!(debug_assertions) { "debug" } else { "release" }.into()),
        include_plugin_output,
        settings: Some(settings),
        plugins: Some(Value::Array(plugins)),
        database: Some(database),
        ..Default::default()
    };
    Ok(dint_diag::DiagnosticBundle::build(&dint_diag::BundleDirs::new(state.dirs.logs()), &opts)?)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub struct BundleFile {
    pub name: String,
    pub bytes: usize,
}

/// Files that would go into the diagnostics bundle (shown before saving).
#[tauri::command]
pub async fn diagnostics_preview(
    state: State<'_, AppState>,
    include_plugin_output: Option<bool>,
) -> CmdResult<Vec<BundleFile>> {
    let b = bundle(&state, include_plugin_output.unwrap_or(false))?;
    Ok(b.entries().iter().map(|e| BundleFile { name: e.name.clone(), bytes: e.contents.len() }).collect())
}

/// Build the bundle and save it. Without `dest` a save dialog asks; `None` = cancelled.
#[tauri::command]
pub async fn diagnostics_bundle(
    app: AppHandle,
    state: State<'_, AppState>,
    dest: Option<String>,
    include_plugin_output: Option<bool>,
) -> CmdResult<Option<String>> {
    let dest: PathBuf = match dest {
        Some(d) => PathBuf::from(d),
        None => {
            use tauri_plugin_dialog::DialogExt as _;
            let dialog = app
                .dialog()
                .file()
                .set_title("Save diagnostics bundle")
                .set_file_name(dint_diag::DiagnosticBundle::default_file_name())
                .add_filter("Zip archive", &["zip"]);
            let picked = crate::commands::dialog_answer(|done| dialog.save_file(done)).await.flatten();
            match picked {
                Some(p) => p.into_path().map_err(CmdError::from)?,
                None => return Ok(None),
            }
        }
    };
    if !dest.is_absolute() {
        return Err(CmdError::from("destination must be an absolute path"));
    }
    let b = bundle(&state, include_plugin_output.unwrap_or(false))?;
    let path = b.write_zip(&dest)?;
    tracing::info!(files = b.entries().len(), bytes = b.total_bytes(), "diagnostics bundle saved");
    Ok(Some(path.display().to_string()))
}

fn newest_log(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "log"))
        .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
        .map(|e| e.path())
}

#[tauri::command]
pub async fn open_logs_folder(app: AppHandle, state: State<'_, AppState>) -> CmdResult<()> {
    use tauri_plugin_opener::OpenerExt as _;
    let logs = state.dirs.logs();
    std::fs::create_dir_all(&logs)?;
    match newest_log(&logs) {
        Some(file) => app.opener().reveal_item_in_dir(file)?,
        None => app.opener().open_path(logs.display().to_string(), None::<&str>)?,
    }
    Ok(())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub struct SystemInfo {
    pub profile: dint_probe::SystemProfile,
    pub features: dint_probe::FeatureSupport,
    pub models: dint_probe::ModelRecommendation,
    pub logs_dir: String,
}

#[tauri::command]
pub async fn system_info(state: State<'_, AppState>) -> CmdResult<SystemInfo> {
    let profile = tauri::async_runtime::spawn_blocking(dint_probe::probe).await?;
    Ok(SystemInfo {
        features: profile.features(),
        models: dint_probe::recommend_models(&profile),
        profile,
        logs_dir: state.dirs.logs().display().to_string(),
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub struct DiagnosticsSettings {
    /// `diagnostics.log_level` (applies after restart).
    #[ts(type = "\"error\" | \"warn\" | \"info\" | \"debug\" | \"trace\"")]
    pub log_level: String,
    /// `ipc.control.enabled`: toggle/start/stop/status from the `dint` CLI.
    pub ipc_control: bool,
    /// `ipc.content_access.enabled`: search/export from scripts.
    pub ipc_content_access: bool,
}

fn diagnostics_settings(store: &Store) -> CmdResult<DiagnosticsSettings> {
    let mut log_level = store.get(&keys::DIAGNOSTICS_LOG_LEVEL)?;
    if !LOG_LEVELS.contains(&log_level.as_str()) {
        log_level = keys::DIAGNOSTICS_LOG_LEVEL.default_value();
    }
    Ok(DiagnosticsSettings {
        log_level,
        ipc_control: store.get(&keys::IPC_CONTROL_ENABLED)?,
        ipc_content_access: store.get(&keys::IPC_CONTENT_ACCESS_ENABLED)?,
    })
}

#[tauri::command]
pub async fn get_diagnostics_settings(state: State<'_, AppState>) -> CmdResult<DiagnosticsSettings> {
    diagnostics_settings(&state.store())
}

#[tauri::command]
pub async fn set_diagnostics_settings(
    state: State<'_, AppState>,
    settings: DiagnosticsSettings,
) -> CmdResult<DiagnosticsSettings> {
    if !LOG_LEVELS.contains(&settings.log_level.as_str()) {
        return Err(CmdError::from("unknown log level"));
    }
    let store = state.store();
    store.set(&keys::DIAGNOSTICS_LOG_LEVEL, &settings.log_level)?;
    store.set(&keys::IPC_CONTROL_ENABLED, &settings.ipc_control)?;
    store.set(&keys::IPC_CONTENT_ACCESS_ENABLED, &settings.ipc_content_access)?;
    diagnostics_settings(&store)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Settings read back from a store holding `pairs` (written through the
    /// generic typed path, like `set_setting`).
    fn from_map(pairs: &[(&str, Value)]) -> NotificationSettings {
        let store = Store::open_in_memory().unwrap();
        for (k, v) in pairs {
            if let Some(key) = keys::find(k) {
                store.set_json(key, v.clone()).unwrap();
            } else if let Some(kind) =
                k.strip_prefix("notifications.").and_then(|k| k.strip_suffix(".enabled"))
            {
                store.set(&keys::notification_enabled(kind), &v.as_bool().unwrap()).unwrap();
            }
        }
        settings_from(&store)
    }

    #[test]
    fn notification_kinds_match_the_registry() {
        assert_eq!(NotificationKind::KEYS, keys::NOTIFICATION_KINDS);
    }

    #[test]
    fn notification_settings_parse_with_defaults() {
        let s = from_map(&[]);
        assert_eq!(s, NotificationSettings::default());
        let s = from_map(&[
            ("notifications.error.enabled", json!(false)),
            ("notifications.sync_done.enabled", json!(true)),
            ("notifications.bogus.enabled", json!(false)),
            ("notifications.show_text", json!(true)),
            ("notifications.dictation_banners", json!(true)),
            ("notifications.quiet_hours", json!({"startMinute": 1320, "endMinute": 420})),
        ]);
        assert!(!s.is_enabled(&NotificationKind::Error { code: "E".into() }));
        assert!(s.is_enabled(&NotificationKind::SyncDone { count: 1 }));
        assert!(!s.enabled.contains_key("bogus"));
        assert!(s.show_text && s.respect_quiet && s.dictation_banners);
        assert_eq!(s.quiet_hours, Some(QuietHours::new((22, 0), (7, 0))));
        let s = from_map(&[("notifications.quiet_hours", json!({"startMinute": 5000, "endMinute": 1}))]);
        assert_eq!(s.quiet_hours, None);
        let dto = NotificationSettingsDto::from(&from_map(&[("notifications.error.enabled", json!(false))]));
        assert_eq!(dto.enabled.len(), NotificationKind::KEYS.len());
        assert!(!dto.enabled["error"]);
        assert!(dto.enabled["transcript_ready"]);
    }

    #[test]
    fn not_inserted_notifies_without_transcript() {
        let kept = DictationStatus {
            state: DictationState::Failed,
            message: Some("No way to insert text into this app is available".into()),
            dictation: Some(crate::commands::DictationDto {
                id: "1".into(),
                created_at: String::new(),
                raw_text: "canary".into(),
                final_text: "canary text".into(),
                language: None,
                target_app: None,
                insert_method: Some("none"),
                duration_ms: 0,
                model: None,
            }),
            ..Default::default()
        };
        let n = dictation_notification(DictationState::Transcribing, &kept).unwrap();
        assert_eq!(n.kind, NotificationKind::Error { code: "E_NOT_INSERTED".into() });
        assert!(n.text.is_none());
        assert_eq!(n.privacy, dint_notify::Privacy::Metadata);
        assert!(!n.title.contains("canary") && !n.body.contains("canary"));
    }

    #[test]
    fn dictation_failure_notifies_without_transcript() {
        let failed = DictationStatus {
            state: DictationState::Failed,
            message: Some("microphone denied".into()),
            ..Default::default()
        };
        let n = dictation_notification(DictationState::Recording, &failed).unwrap();
        assert_eq!(n.kind.key(), "error");
        assert!(n.text.is_none());
        assert_eq!(n.privacy, dint_notify::Privacy::Metadata);
        // Same state again: no repeat.
        assert!(dictation_notification(DictationState::Failed, &failed).is_none());
        let rec =
            DictationStatus { state: DictationState::Recording, level: Some(0.3), ..Default::default() };
        assert!(dictation_notification(DictationState::Recording, &rec).is_none());
        assert!(dictation_notification(DictationState::Idle, &rec).is_some());
    }

    #[test]
    fn canary_text_is_dropped_by_default_policy() {
        let sink = std::sync::Arc::new(dint_notify::MemorySink::default());
        let s = NotificationSettings { dictation_banners: true, ..Default::default() };
        let notifier = Notifier::new(sink.clone(), s);
        let n = Notification::localized(NotificationKind::RecordingStopped { meeting: false }, Lang::En)
            .with_text("KANARIE-7f3a");
        notifier.notify(n);
        for (_, shown) in sink.shown() {
            assert!(!shown.body.contains("KANARIE") && shown.text.is_none());
        }
    }

    #[test]
    fn log_levels_map_to_filters() {
        assert_eq!(log_filter(None), "info,dint=debug");
        assert_eq!(log_filter(Some("info")), "info,dint=debug");
        assert_eq!(log_filter(Some("warn")), "warn");
        assert_eq!(log_filter(Some("trace")), "trace");
        assert_eq!(log_filter(Some("rm -rf")), "info,dint=debug");
    }
}
