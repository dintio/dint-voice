//! Tauri commands for the UI. All payloads are camelCase JSON.
//!
//! Commands are `async` so Tauri runs them off the main (UI) thread; the
//! store and registry calls inside are synchronous and short.

use std::collections::BTreeMap;

use dint_core::{Dictation, Id, Meeting, SearchHit};
use dint_plugin::{PluginInfo, PluginManifest};
use serde::Serialize;
use serde_json::Value;
use tauri::State;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use dint_store::keys;

use crate::plugins::{NOT_ENABLED, Skipped};
use crate::state::AppState;

module_commands!(
    app_info,
    list_dictations,
    search,
    delete_dictation,
    list_meetings,
    list_plugins,
    set_plugin_enabled,
    get_settings,
    set_setting,
    history_page,
    dictation_versions,
    update_dictation_text,
    copy_dictation,
    paste_dictation,
    improve_dictation,
    export_dictations,
    list_vocabulary,
    save_dictionary_entry,
    delete_dictionary_entry,
    delete_snippet,
    save_snippet,
    import_vocabulary_csv,
    export_vocabulary_csv,
);

/// Settings written through their own validated command, never through the
/// generic `set_setting` (key or key prefix ending in `.`).
const DEDICATED_SETTINGS: &[(&str, &str)] = &[
    ("plugins.", "set_plugin_enabled"),
    ("llm.", "ai_settings_set"),
    ("stt.", "ai_settings_set"),
    ("privacy.local_only", "ai_settings_set"),
    ("sync.", "set_sync_settings"),
    ("notifications.", "set_notification_settings"),
    ("diagnostics.", "set_diagnostics_settings"),
    ("ipc.", "set_diagnostics_settings"),
    ("autostart.enabled", "set_autostart"),
    ("onboarding.", "the onboarding commands"),
    ("ui.language", "onboarding_set_language"),
    ("modes.default", "set_default_mode"),
    ("window.", "the window manager"),
];

/// The command that owns `key`, when it may not be set generically.
fn dedicated_command(key: &str) -> Option<&'static str> {
    if crate::windows::SHELL_SETTINGS.contains(&key) {
        return Some("set_shell_setting");
    }
    DEDICATED_SETTINGS
        .iter()
        .find(|(k, _)| if k.ends_with('.') { key.starts_with(k) } else { key == *k })
        .map(|(_, cmd)| *cmd)
}

/// Error sent to the UI as a plain string.
#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct CmdError(String);

impl<E: std::fmt::Display> From<E> for CmdError {
    fn from(e: E) -> Self {
        Self(e.to_string())
    }
}

pub type CmdResult<T> = Result<T, CmdError>;

/// Run a callback-style native dialog and await its answer without blocking
/// an async worker thread (the `blocking_*` dialog functions park the
/// calling thread until the user closes the dialog).
///
/// `start` receives the completion callback and must hand it to the dialog
/// (e.g. `|done| app.dialog().file().save_file(done)`). Returns `None` when
/// the callback is dropped without being called.
pub async fn dialog_answer<T: Send + 'static>(start: impl FnOnce(Box<dyn FnOnce(T) + Send>)) -> Option<T> {
    let (tx, mut rx) = tauri::async_runtime::channel::<T>(1);
    start(Box::new(move |answer| {
        // Capacity 1 and a single send: never blocks the (main) dialog thread.
        let _ = tx.try_send(answer);
    }));
    rx.recv().await
}

/// Await a file/folder dialog: `None` when cancelled or not a local path.
pub async fn dialog_path(
    start: impl FnOnce(Box<dyn FnOnce(Option<tauri_plugin_dialog::FilePath>) + Send>),
) -> Option<std::path::PathBuf> {
    dialog_answer(start).await.flatten().and_then(|p| p.into_path().ok())
}

pub fn iso(t: OffsetDateTime) -> String {
    t.format(&Rfc3339).unwrap_or_default()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "Dictation")]
pub struct DictationDto {
    pub id: String,
    pub created_at: String,
    pub raw_text: String,
    pub final_text: String,
    pub language: Option<String>,
    pub target_app: Option<String>,
    pub insert_method: Option<&'static str>,
    pub duration_ms: u32,
    pub model: Option<String>,
}

impl From<Dictation> for DictationDto {
    fn from(d: Dictation) -> Self {
        Self {
            id: d.id.to_string(),
            created_at: iso(d.created_at),
            raw_text: d.raw_text,
            final_text: d.final_text,
            language: d.language,
            target_app: d.target_app,
            insert_method: d.insert_method.map(|m| m.as_str()),
            duration_ms: d.duration_ms,
            model: d.model,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "Meeting")]
pub struct MeetingDto {
    pub id: String,
    pub title: String,
    pub started_at: String,
    pub ended_at: Option<String>,
    #[ts(type = "\"recording\" | \"processing\" | \"ready\" | \"interrupted\" | \"failed\"")]
    pub status: &'static str,
    #[ts(type = "\"desktop\" | \"phone\" | \"import\"")]
    pub source: &'static str,
}

impl From<Meeting> for MeetingDto {
    fn from(m: Meeting) -> Self {
        Self {
            id: m.id.to_string(),
            title: m.title,
            started_at: iso(m.started_at),
            ended_at: m.ended_at.map(iso),
            status: m.status.as_str(),
            source: m.source.as_str(),
        }
    }
}

/// One search hit. `snippet` marks matches with `[` and `]`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "SearchHit")]
pub enum SearchHitDto {
    Dictation { id: String, snippet: String, created_at: Option<String>, target_app: Option<String> },
    Segment { meeting_id: String, meeting_title: Option<String>, start_ms: u64, snippet: String },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "Plugin")]
pub struct PluginDto {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub authors: Vec<String>,
    pub homepage: Option<String>,
    pub builtin: bool,
    pub enabled: bool,
    pub capabilities: Vec<String>,
    pub permissions: Vec<&'static str>,
}

impl From<&PluginInfo> for PluginDto {
    fn from(i: &PluginInfo) -> Self {
        let m = &i.manifest;
        Self {
            id: m.id.clone(),
            name: m.name.clone(),
            version: m.version.to_string(),
            description: m.description.clone(),
            authors: m.authors.clone(),
            homepage: m.homepage.clone(),
            builtin: i.builtin,
            enabled: i.enabled,
            capabilities: i.capabilities.iter().map(|c| c.to_string()).collect(),
            permissions: permissions(m),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "SkippedPlugin")]
pub struct SkippedDto {
    pub path: String,
    pub id: Option<String>,
    pub name: String,
    pub version: Option<String>,
    pub description: String,
    pub permissions: Vec<&'static str>,
    pub reason: String,
    /// True when the manifest is valid, so the user can (re)try enabling it.
    pub can_enable: bool,
}

impl From<&Skipped> for SkippedDto {
    fn from(s: &Skipped) -> Self {
        let m = s.manifest.as_ref();
        Self {
            path: s.path.display().to_string(),
            id: m.map(|m| m.id.clone()),
            name: m.map(|m| m.name.clone()).unwrap_or_else(|| {
                s.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
            }),
            version: m.map(|m| m.version.to_string()),
            description: m.map(|m| m.description.clone()).unwrap_or_default(),
            permissions: m.map(permissions).unwrap_or_default(),
            reason: s.reason.clone(),
            can_enable: m.is_some(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "Plugins")]
pub struct PluginsDto {
    pub loaded: Vec<PluginDto>,
    pub skipped: Vec<SkippedDto>,
    pub plugins_dir: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub struct AppInfo {
    pub name: &'static str,
    pub version: &'static str,
    pub data_dir: String,
    pub database: String,
    pub audio_dir: String,
    pub plugins_dir: String,
    pub schema_version: Option<usize>,
    pub os: &'static str,
    pub arch: &'static str,
    pub debug: bool,
    /// Whether the UI may check for updates (off in debug builds unless
    /// `DINT_VOICE_FORCE_UPDATE_CHECK=1`).
    pub update_check_allowed: bool,
}

fn permissions(m: &PluginManifest) -> Vec<&'static str> {
    m.permissions.iter().map(|p| p.as_str()).collect()
}

fn parse_id<T>(id: &str) -> CmdResult<Id<T>> {
    id.parse().map_err(|_| CmdError(format!("invalid id: {id}")))
}

pub fn update_check_allowed() -> bool {
    // The Dev variant never self-updates: the update feed carries the normal app.
    if dint_core::variant::IS_DEV {
        return false;
    }
    !cfg!(debug_assertions) || std::env::var("DINT_VOICE_FORCE_UPDATE_CHECK").is_ok_and(|v| v == "1")
}

#[tauri::command]
pub async fn app_info(state: State<'_, AppState>) -> CmdResult<AppInfo> {
    let d = &state.dirs;
    Ok(AppInfo {
        name: dint_core::variant::APP_NAME,
        version: env!("CARGO_PKG_VERSION"),
        data_dir: d.root().display().to_string(),
        database: d.database().display().to_string(),
        audio_dir: d.audio().display().to_string(),
        plugins_dir: d.plugins().display().to_string(),
        schema_version: state.store().schema_version().ok(),
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        debug: cfg!(debug_assertions),
        update_check_allowed: update_check_allowed(),
    })
}

#[tauri::command]
pub async fn list_dictations(state: State<'_, AppState>, limit: Option<u32>) -> CmdResult<Vec<DictationDto>> {
    let list = state.store().recent_dictations(limit.unwrap_or(200).min(1000))?;
    tracing::debug!(count = list.len(), "list_dictations");
    Ok(list.into_iter().map(Into::into).collect())
}

/// Full-text search over dictations and meeting segments (diacritics folded
/// by the store, so "cafe" finds "café").
#[tauri::command]
pub async fn search(state: State<'_, AppState>, query: String) -> CmdResult<Vec<SearchHitDto>> {
    let store = state.store();
    let hits = store.search(&query, 50)?;
    tracing::debug!(count = hits.len(), "search");
    let mut meeting_titles = BTreeMap::new();
    Ok(hits
        .into_iter()
        .map(|h| match h {
            SearchHit::Dictation { id, snippet } => {
                let d = store.dictation(id).ok().flatten();
                SearchHitDto::Dictation {
                    id: id.to_string(),
                    snippet,
                    created_at: d.as_ref().map(|d| iso(d.created_at)),
                    target_app: d.and_then(|d| d.target_app),
                }
            }
            SearchHit::Segment { meeting, start_ms, snippet } => {
                let title = meeting_titles
                    .entry(meeting)
                    .or_insert_with(|| store.meeting(meeting).ok().flatten().map(|m| m.title))
                    .clone();
                SearchHitDto::Segment {
                    meeting_id: meeting.to_string(),
                    meeting_title: title,
                    start_ms,
                    snippet,
                }
            }
        })
        .collect())
}

#[tauri::command]
pub async fn delete_dictation(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    state.store().delete_dictation(parse_id(&id)?)?;
    tracing::info!(%id, "dictation deleted");
    Ok(())
}

#[tauri::command]
pub async fn list_meetings(state: State<'_, AppState>) -> CmdResult<Vec<MeetingDto>> {
    let list = state.store().recent_meetings(100)?;
    tracing::debug!(count = list.len(), "list_meetings");
    Ok(list.into_iter().map(Into::into).collect())
}

fn plugins_dto(state: &AppState) -> PluginsDto {
    PluginsDto {
        loaded: state.registry().plugins().map(Into::into).collect(),
        skipped: state.skipped().iter().map(Into::into).collect(),
        plugins_dir: state.dirs.plugins().display().to_string(),
    }
}

#[tauri::command]
pub async fn list_plugins(state: State<'_, AppState>) -> CmdResult<PluginsDto> {
    Ok(plugins_dto(&state))
}

/// Toggle a plugin and persist the choice.
///
/// * Built-in plugins are switched on/off in place (`plugins.disabled_builtin`).
/// * Third-party plugins are started and loaded when enabled, and unloaded
///   (process stopped) when disabled; approval is kept in `plugins.enabled`.
#[tauri::command]
pub async fn set_plugin_enabled(app: tauri::AppHandle, id: String, enabled: bool) -> CmdResult<PluginsDto> {
    // Enabling may start a plugin process (up to its timeout): run it on a
    // blocking thread, not on an async worker.
    tauri::async_runtime::spawn_blocking(move || {
        let state = tauri::Manager::state::<AppState>(&app);
        set_plugin_enabled_impl(&state, &id, enabled)?;
        Ok(plugins_dto(&state))
    })
    .await
    .map_err(CmdError::from)?
}

/// Start a third-party plugin without holding any app lock: the process is
/// spawned and initialized (via a load into a throw-away registry, which
/// runs `Plugin::register` and thereby `initialize`). Loading the returned
/// plugin into the real registry afterwards is fast because the process is
/// already running.
fn start_third_party(
    state: &AppState,
    path: &std::path::Path,
    manifest: &PluginManifest,
) -> dint_plugin::Result<std::sync::Arc<dyn dint_plugin::Plugin>> {
    use dint_plugin::process::ProcessPlugin;
    match manifest.runtime {
        dint_plugin::Runtime::Process { .. } => {
            let data_dir = state.dirs.plugin_data(&manifest.id);
            let plugin: std::sync::Arc<dyn dint_plugin::Plugin> = std::sync::Arc::new(ProcessPlugin::new(
                path,
                manifest.clone(),
                std::collections::HashMap::new(),
                data_dir,
            )?);
            // The scratch registry only borrows the plugin; dropping it does
            // not stop the process (that happens on `shutdown`/drop of the
            // plugin itself).
            dint_plugin::Registry::new().load(plugin.clone())?;
            Ok(plugin)
        }
        dint_plugin::Runtime::Builtin => {
            Err(dint_plugin::PluginError::Manifest("builtin runtime on disk".into()))
        }
    }
}

pub fn set_plugin_enabled_impl(state: &AppState, id: &str, enabled: bool) -> CmdResult<()> {
    let loaded = state.registry().plugins().find(|i| i.manifest.id == id).map(|i| i.builtin);
    match loaded {
        Some(true) => {
            state.registry_mut().set_enabled(id, enabled);
            update_list(state, &keys::PLUGINS_DISABLED_BUILTIN, id, !enabled)?;
        }
        Some(false) => {
            update_list(state, &keys::PLUGINS_ENABLED, id, enabled)?;
            if !enabled {
                // Detach under the write lock, stop the process after it is
                // released (shutdown waits up to ~2 s for the plugin).
                let removed = state.registry_mut().take(id);
                if let Some(plugin) = removed {
                    plugin.shutdown();
                }
                let found = dint_plugin::discover(&state.dirs.plugins())
                    .into_iter()
                    .find(|(_, m)| m.as_ref().is_ok_and(|m| m.id == id));
                if let Some((path, Ok(manifest))) = found {
                    push_skipped(
                        &mut state.skipped(),
                        Skipped { path, manifest: Some(manifest), reason: NOT_ENABLED.into() },
                    );
                }
            }
        }
        None => {
            let entry = {
                let skipped = state.skipped();
                skipped
                    .iter()
                    .find(|s| s.manifest.as_ref().is_some_and(|m| m.id == id))
                    .map(|s| (s.path.clone(), s.manifest.clone().expect("checked by find")))
            };
            let Some((path, manifest)) = entry else {
                return Err(CmdError(format!("unknown plugin: {id}")));
            };
            update_list(state, &keys::PLUGINS_ENABLED, id, enabled)?;
            let find = |skipped: &[Skipped]| {
                skipped.iter().position(|s| s.manifest.as_ref().is_some_and(|m| m.id == id))
            };
            if !enabled {
                let mut skipped = state.skipped();
                if let Some(pos) = find(&skipped) {
                    skipped[pos].reason = NOT_ENABLED.into();
                }
                return Ok(());
            }
            // Re-read the manifest so edits on disk are picked up.
            let manifest = PluginManifest::load(&path.join("plugin.toml")).unwrap_or(manifest);
            // Slow part (process spawn + initialize) without the registry
            // write lock or the skipped-list lock; only the insert below
            // takes the write lock.
            let result = start_third_party(state, &path, &manifest)
                .and_then(|plugin| state.registry_mut().load(plugin));
            let mut skipped = state.skipped();
            match result {
                // A concurrent enable of the same plugin won the race: it is
                // loaded, so this is a success (our duplicate process was
                // stopped when its `Arc` dropped).
                Ok(()) | Err(dint_plugin::PluginError::Duplicate(_)) => {
                    if let Some(pos) = find(&skipped) {
                        skipped.remove(pos);
                    }
                    tracing::info!(plugin = %id, "third-party plugin enabled");
                }
                Err(e) => {
                    tracing::warn!(plugin = %id, %e, "plugin failed to load");
                    if let Some(pos) = find(&skipped) {
                        skipped[pos].manifest = Some(manifest);
                        skipped[pos].reason = e.to_string();
                    }
                }
            }
        }
    }
    Ok(())
}

/// Add a skipped entry, replacing any entry for the same plugin id or path
/// (concurrent toggles must not leave duplicates).
fn push_skipped(list: &mut Vec<Skipped>, entry: Skipped) {
    let id = entry.manifest.as_ref().map(|m| m.id.clone());
    list.retain(|s| {
        s.path != entry.path && (id.is_none() || s.manifest.as_ref().map(|m| &m.id) != id.as_ref())
    });
    list.push(entry);
}

/// Add (`present = true`) or remove `id` in the string list under `key`.
fn update_list(
    state: &AppState,
    key: &dint_store::SettingKey<Vec<String>>,
    id: &str,
    present: bool,
) -> CmdResult<()> {
    let store = state.store();
    let mut list = store.get(key)?;
    list.retain(|x| x != id);
    if present {
        list.push(id.to_owned());
    }
    store.set(key, &list)?;
    Ok(())
}

/// Read settings (stored value, else the key's default). Without `keys`,
/// returns every key of the registry (`dint_store::keys::ALL`). Unknown keys
/// read as `null`.
#[tauri::command]
pub async fn get_settings(
    state: State<'_, AppState>,
    keys: Option<Vec<String>>,
) -> CmdResult<BTreeMap<String, Value>> {
    get_settings_impl(&state, keys)
}

pub fn get_settings_impl(state: &AppState, keys: Option<Vec<String>>) -> CmdResult<BTreeMap<String, Value>> {
    let wanted = keys.unwrap_or_else(|| keys::ALL.iter().map(|k| k.key().to_owned()).collect());
    let store = state.store();
    let mut out = BTreeMap::new();
    for key in wanted {
        let value = match keys::find(&key) {
            Some(k) => store.get_json(k)?,
            None => Value::Null,
        };
        out.insert(key, value);
    }
    Ok(out)
}

/// Store a registry setting. Refuses unknown keys, values of the wrong type,
/// secrets, and keys owned by a dedicated, validated command (plugins, AI,
/// sync, shell settings, ...). The settings dispatcher applies the change.
#[tauri::command]
pub async fn set_setting(state: State<'_, AppState>, key: String, value: Value) -> CmdResult<()> {
    set_setting_impl(&state, &key, &value)
}

pub fn set_setting_impl(state: &AppState, key: &str, value: &Value) -> CmdResult<()> {
    if let Some(cmd) = dedicated_command(key) {
        return Err(CmdError(format!("setting {key:?} cannot be changed here (use {cmd})")));
    }
    let Some(setting) = keys::find(key) else {
        return Err(CmdError(format!("unknown setting {key:?}")));
    };
    let value = if key == keys::DICTATION_SHORTCUT.key() {
        let b = value.as_str().map(str::trim).unwrap_or_default();
        dint_shortcuts::parse_binding(b).map_err(|e| CmdError(format!("invalid shortcut: {e}")))?;
        let stored = |w: crate::windows::ShellShortcut| state.store().get_json(w.setting()).ok();
        if let Some(e) = crate::windows::dictation_shortcut_conflict(b, stored) {
            return Err(CmdError(e));
        }
        Value::from(b)
    } else {
        value.clone()
    };
    state.store().set_json(setting, value)?;
    Ok(())
}

// ---------- history ----------

/// Filter from the UI. Dates are ISO 8601 (`2026-12-09` or full RFC 3339).
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[derive(ts_rs::TS)]
#[ts(rename = "HistoryFilter")]
#[ts(optional_fields)]
pub struct HistoryFilterDto {
    pub search: Option<String>,
    pub voice_mode: Option<String>,
    pub app: Option<String>,
    pub language: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub limit: Option<u32>,
    pub offset: Option<u32>,
}

fn parse_date(s: &str, end_of_day: bool) -> CmdResult<OffsetDateTime> {
    if let Ok(t) = OffsetDateTime::parse(s, &Rfc3339) {
        return Ok(t);
    }
    let fmt = time::macros::format_description!("[year]-[month]-[day]");
    let d = time::Date::parse(s, &fmt).map_err(|_| CmdError(format!("invalid date: {s}")))?;
    let d = if end_of_day { d.next_day().unwrap_or(d) } else { d };
    let offset = time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC);
    Ok(d.midnight().assume_offset(offset))
}

impl HistoryFilterDto {
    pub fn to_filter(&self) -> CmdResult<dint_store::HistoryFilter> {
        let opt = |s: &Option<String>| s.as_ref().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        Ok(dint_store::HistoryFilter {
            search: opt(&self.search),
            voice_mode: opt(&self.voice_mode),
            app: opt(&self.app),
            language: opt(&self.language),
            from: opt(&self.from).map(|s| parse_date(&s, false)).transpose()?,
            to: opt(&self.to).map(|s| parse_date(&s, true)).transpose()?,
            limit: self.limit.unwrap_or(50).clamp(1, 500),
            offset: self.offset.unwrap_or(0),
        })
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "HistoryItem")]
pub struct HistoryItemDto {
    #[serde(flatten)]
    pub dictation: DictationDto,
    pub voice_mode: Option<String>,
    pub engine: Option<String>,
    /// Search snippet with `[`/`]` around matches (only when searching).
    pub snippet: Option<String>,
    pub versions: u32,
}

impl From<dint_store::HistoryItem> for HistoryItemDto {
    fn from(i: dint_store::HistoryItem) -> Self {
        Self {
            dictation: i.dictation.into(),
            voice_mode: i.voice_mode,
            engine: i.engine,
            snippet: i.snippet,
            versions: i.versions,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "HistoryPage")]
pub struct HistoryPageDto {
    pub items: Vec<HistoryItemDto>,
    pub total: u64,
    pub next_offset: Option<u32>,
    /// Apps seen in the history (filter dropdown).
    pub apps: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "TextVersion")]
pub struct TextVersionDto {
    pub seq: i64,
    pub text: String,
    #[ts(type = "\"original\" | \"edit\" | \"llm\" | \"retranscribe\" | \"sync\"")]
    pub source: &'static str,
    pub created_at: String,
}

impl From<dint_store::TextVersion> for TextVersionDto {
    fn from(v: dint_store::TextVersion) -> Self {
        Self { seq: v.seq, text: v.text, source: v.source.as_str(), created_at: iso(v.created_at) }
    }
}

/// Filtered, paged history.
#[tauri::command]
pub async fn history_page(state: State<'_, AppState>, filter: HistoryFilterDto) -> CmdResult<HistoryPageDto> {
    let f = filter.to_filter()?;
    let store = state.store();
    let page = store.history_page(&f)?;
    let mut apps: Vec<String> =
        store.recent_dictations(1000)?.into_iter().filter_map(|d| d.target_app).collect();
    apps.sort();
    apps.dedup();
    Ok(HistoryPageDto {
        items: page.items.into_iter().map(Into::into).collect(),
        total: page.total,
        next_offset: page.next_offset,
        apps,
    })
}

#[tauri::command]
pub async fn dictation_versions(state: State<'_, AppState>, id: String) -> CmdResult<Vec<TextVersionDto>> {
    Ok(state.store().text_versions(parse_id(&id)?)?.into_iter().map(Into::into).collect())
}

fn dictation_or_err(state: &AppState, id: &str) -> CmdResult<Dictation> {
    state.store().dictation(parse_id(id)?)?.ok_or_else(|| CmdError("Dictation not found".into()))
}

/// Edit the text; the previous text stays as a version.
#[tauri::command]
pub async fn update_dictation_text(
    state: State<'_, AppState>,
    id: String,
    text: String,
) -> CmdResult<DictationDto> {
    if text.trim().is_empty() {
        return Err(CmdError("The text is empty".into()));
    }
    state.store().update_dictation_text(parse_id(&id)?, &text)?;
    Ok(dictation_or_err(&state, &id)?.into())
}

/// Deliberate copy (stays on the clipboard).
#[tauri::command]
pub async fn copy_dictation(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    let d = dictation_or_err(&state, &id)?;
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let cb = dint_clipboard::ClipboardService::system().map_err(|e| e.to_string())?;
        cb.copy_text(&d.final_text).map_err(|e| e.to_string())
    })
    .await
    .map_err(CmdError::from)?
    .map_err(CmdError::from)
}

/// Insert a dictation into the app that was active before Dint Voice: hide
/// our window, then use the insertion plugins (the paste fallback snapshots
/// and restores the clipboard).
#[tauri::command]
pub async fn paste_dictation(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> CmdResult<&'static str> {
    let d = dictation_or_err(&state, &id)?;
    #[cfg(target_os = "macos")]
    let _ = app.hide();
    #[cfg(not(target_os = "macos"))]
    if let Some(w) = tauri::Manager::get_webview_window(&app, crate::windows::MAIN) {
        let _ = w.minimize();
    }
    let handle = app.clone();
    let r = tauri::async_runtime::spawn_blocking(move || -> Result<&'static str, String> {
        std::thread::sleep(std::time::Duration::from_millis(350));
        let target = dint_insertion::focused_target().unwrap_or_default();
        crate::dictation::insert_text(&handle, target, &d.final_text)
    })
    .await
    .map_err(CmdError::from)?;
    if r.is_err() {
        crate::windows::show_main(&app);
    }
    r.map_err(CmdError::from)
}

/// Rewrite with AI (the dictation's voice mode prompt if it has one, else
/// the generic cleanup) and store it as a new `llm` version.
#[tauri::command]
pub async fn improve_dictation(state: State<'_, AppState>, id: String) -> CmdResult<DictationDto> {
    let d = dictation_or_err(&state, &id)?;
    let mode = {
        let store = state.store();
        let id = store.dictation_voice_mode(d.id)?;
        id.and_then(|m| dint_modes::mode_or_default(&store, &m).ok()).filter(|m| m.llm.is_some())
    };
    let shared = state.ai.clone();
    let text = d.final_text.clone();
    let improved = tauri::async_runtime::spawn_blocking(move || {
        crate::ai::improve_text(&shared, "cleanup", &text, mode.as_ref())
    })
    .await
    .map_err(CmdError::from)?
    .map_err(CmdError::from)?;
    state.store().update_dictation_text_from(d.id, &improved, dint_store::TextSource::Llm)?;
    Ok(dictation_or_err(&state, &id)?.into())
}

/// Render dictations as plain text or Markdown.
pub fn render_export(items: &[dint_store::HistoryItem], markdown: bool) -> String {
    let mut out = String::new();
    if markdown {
        out.push_str("# Dictations\n\n");
    }
    for i in items {
        let d = &i.dictation;
        let when = d.created_at.format(&Rfc3339).unwrap_or_default();
        let app = d.target_app.as_deref().unwrap_or("-");
        if markdown {
            out.push_str(&format!("## {when}\n\n*{app}*",));
            if let Some(m) = &i.voice_mode {
                out.push_str(&format!(" · *{m}*"));
            }
            out.push_str(&format!("\n\n{}\n\n", d.final_text.trim()));
        } else {
            out.push_str(&format!("[{when}] {app}\n{}\n\n", d.final_text.trim()));
        }
    }
    out
}

/// Export the dictations matching `filter` (all pages) to a file the user picks.
/// Returns the written path, or `None` when cancelled.
#[tauri::command]
pub async fn export_dictations(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    filter: HistoryFilterDto,
    format: String,
) -> CmdResult<Option<String>> {
    let markdown = match format.as_str() {
        "md" => true,
        "txt" => false,
        _ => return Err(CmdError(format!("unknown format {format:?}"))),
    };
    let mut f = filter.to_filter()?;
    f.limit = 500;
    f.offset = 0;
    let mut items = Vec::new();
    {
        let store = state.store();
        loop {
            let page = store.history_page(&f)?;
            items.extend(page.items);
            match page.next_offset {
                Some(o) if items.len() < 100_000 => f.offset = o,
                _ => break,
            }
        }
    }
    let text = render_export(&items, markdown);
    use tauri_plugin_dialog::DialogExt;
    let ext = if markdown { "md" } else { "txt" };
    let dialog = app
        .dialog()
        .file()
        .add_filter(if markdown { "Markdown" } else { "Text" }, &[ext])
        .set_file_name(format!("dictations.{ext}"));
    let Some(path) = dialog_path(|done| dialog.save_file(done)).await else { return Ok(None) };
    std::fs::write(&path, text)?;
    Ok(Some(path.display().to_string()))
}

// ---------- vocabulary ----------

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "DictionaryEntry")]
pub struct DictionaryEntryDto {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub id: Option<String>,
    pub term: String,
    #[serde(default)]
    pub variants: Vec<String>,
    #[serde(default)]
    #[ts(as = "Option<_>", optional)]
    pub learned: bool,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "Snippet")]
pub struct SnippetDto {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub id: Option<String>,
    pub trigger: String,
    pub expansion: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "Vocabulary")]
pub struct VocabularyDto {
    pub dictionary: Vec<DictionaryEntryDto>,
    pub snippets: Vec<SnippetDto>,
}

fn vocabulary_dto(state: &AppState) -> CmdResult<VocabularyDto> {
    let store = state.store();
    Ok(VocabularyDto {
        dictionary: store
            .dictionary()?
            .into_iter()
            .map(|e| DictionaryEntryDto {
                id: Some(e.id.to_string()),
                term: e.term,
                variants: e.variants,
                learned: e.learned,
            })
            .collect(),
        snippets: store
            .snippets()?
            .into_iter()
            .map(|s| SnippetDto { id: Some(s.id.to_string()), trigger: s.trigger, expansion: s.expansion })
            .collect(),
    })
}

fn vocab_changed(state: &AppState) -> CmdResult<VocabularyDto> {
    state.refresh_vocabulary()?;
    vocabulary_dto(state)
}

#[tauri::command]
pub async fn list_vocabulary(state: State<'_, AppState>) -> CmdResult<VocabularyDto> {
    vocabulary_dto(&state)
}

fn clean_list(v: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for x in v.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if !out.iter().any(|o| o.eq_ignore_ascii_case(x)) {
            out.push(x.to_owned());
        }
    }
    out
}

pub fn save_entry(store: &dint_store::Store, e: &DictionaryEntryDto) -> CmdResult<()> {
    let term = e.term.trim();
    if term.is_empty() {
        return Err(CmdError("The term is empty".into()));
    }
    let id = match &e.id {
        Some(id) => {
            let id: Id<dint_core::DictionaryEntry> = parse_id(id)?;
            // A renamed term would hit the unique term index with the old id still present.
            if store.dictionary()?.iter().any(|x| x.id == id && x.term != term) {
                store.delete_dictionary_entry(id)?;
            }
            id
        }
        None => store
            .dictionary()?
            .into_iter()
            .find(|x| x.term.eq_ignore_ascii_case(term))
            .map(|x| x.id)
            .unwrap_or_else(Id::new),
    };
    let variants: Vec<String> =
        clean_list(&e.variants).into_iter().filter(|v| !v.eq_ignore_ascii_case(term)).collect();
    store.upsert_dictionary_entry(&dint_core::DictionaryEntry {
        id,
        term: term.to_owned(),
        variants,
        learned: e.learned,
        updated_at: dint_core::now(),
    })?;
    Ok(())
}

pub fn save_snippet_row(store: &dint_store::Store, s: &SnippetDto) -> CmdResult<()> {
    let trigger = s.trigger.trim();
    if trigger.is_empty() || s.expansion.trim().is_empty() {
        return Err(CmdError("Trigger and text are required".into()));
    }
    let id = match &s.id {
        Some(id) => parse_id(id)?,
        None => store
            .snippets()?
            .into_iter()
            .find(|x| x.trigger.eq_ignore_ascii_case(trigger))
            .map(|x| x.id)
            .unwrap_or_else(Id::new),
    };
    store.upsert_snippet(&dint_core::Snippet {
        id,
        trigger: trigger.to_owned(),
        expansion: s.expansion.clone(),
        updated_at: dint_core::now(),
    })?;
    Ok(())
}

#[tauri::command]
pub async fn save_dictionary_entry(
    state: State<'_, AppState>,
    entry: DictionaryEntryDto,
) -> CmdResult<VocabularyDto> {
    save_entry(&state.store(), &entry)?;
    vocab_changed(&state)
}

#[tauri::command]
pub async fn delete_dictionary_entry(state: State<'_, AppState>, id: String) -> CmdResult<VocabularyDto> {
    state.store().delete_dictionary_entry(parse_id(&id)?)?;
    vocab_changed(&state)
}

#[tauri::command]
pub async fn delete_snippet(state: State<'_, AppState>, id: String) -> CmdResult<VocabularyDto> {
    state.store().delete_snippet(parse_id(&id)?)?;
    vocab_changed(&state)
}

#[tauri::command]
pub async fn save_snippet(state: State<'_, AppState>, snippet: SnippetDto) -> CmdResult<VocabularyDto> {
    save_snippet_row(&state.store(), &snippet)?;
    vocab_changed(&state)
}

/// Parse one CSV line (RFC 4180 quoting, no embedded newlines).
fn csv_fields(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            ('"', true) => quoted = false,
            ('"', false) if cur.is_empty() => quoted = true,
            (',', false) => out.push(std::mem::take(&mut cur)),
            (c, _) => cur.push(c),
        }
    }
    out.push(cur);
    out
}

fn csv_quote(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) || s.starts_with(['=', '+', '-', '@']) {
        format!("\"{}\"", s.replace('"', "\"\"").replace(['\n', '\r'], " "))
    } else {
        s.to_owned()
    }
}

/// CSV: `type,term,value` with `term,<term>,<variant|variant>` and `snippet,<trigger>,<text>`.
/// A file with just one column is read as a list of terms.
pub fn vocabulary_to_csv(v: &VocabularyDto) -> String {
    let mut out = String::from("type,term,value\n");
    for e in &v.dictionary {
        out.push_str(&format!("term,{},{}\n", csv_quote(&e.term), csv_quote(&e.variants.join("|"))));
    }
    for s in &v.snippets {
        out.push_str(&format!("snippet,{},{}\n", csv_quote(&s.trigger), csv_quote(&s.expansion)));
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub struct CsvImport {
    pub terms: usize,
    pub snippets: usize,
    pub skipped: usize,
}

pub fn import_csv(store: &dint_store::Store, text: &str) -> CsvImport {
    let mut r = CsvImport::default();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim_start_matches('\u{feff}');
        if line.trim().is_empty() {
            continue;
        }
        let f = csv_fields(line);
        let get = |i: usize| f.get(i).map(|s| s.trim().to_owned()).unwrap_or_default();
        if n == 0 && get(0).eq_ignore_ascii_case("type") {
            continue;
        }
        let ok = match (get(0).to_ascii_lowercase().as_str(), f.len()) {
            ("snippet", _) => {
                save_snippet_row(store, &SnippetDto { id: None, trigger: get(1), expansion: get(2) })
                    .map(|_| r.snippets += 1)
            }
            ("term", _) => {
                let variants = get(2).split('|').map(str::to_owned).collect::<Vec<_>>();
                save_entry(store, &DictionaryEntryDto { id: None, term: get(1), variants, learned: false })
                    .map(|_| r.terms += 1)
            }
            (_, 1) => save_entry(
                store,
                &DictionaryEntryDto { id: None, term: get(0), variants: vec![], learned: false },
            )
            .map(|_| r.terms += 1),
            _ => Err(CmdError("unknown row".into())),
        };
        if ok.is_err() {
            r.skipped += 1;
        }
    }
    r
}

/// Import CSV `text`, or pick a file when `text` is `None`. `None` = cancelled.
#[tauri::command]
pub async fn import_vocabulary_csv(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    text: Option<String>,
) -> CmdResult<Option<CsvImport>> {
    let text = match text {
        Some(t) => t,
        None => {
            use tauri_plugin_dialog::DialogExt;
            let dialog = app.dialog().file().add_filter("CSV", &["csv", "txt"]);
            let Some(path) = dialog_path(|done| dialog.pick_file(done)).await else { return Ok(None) };
            std::fs::read_to_string(path)?
        }
    };
    let r = import_csv(&state.store(), &text);
    state.refresh_vocabulary()?;
    Ok(Some(r))
}

/// Export as CSV to a file the user picks. Returns the path (None = cancelled).
#[tauri::command]
pub async fn export_vocabulary_csv(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> CmdResult<Option<String>> {
    let csv = vocabulary_to_csv(&vocabulary_dto(&state)?);
    use tauri_plugin_dialog::DialogExt;
    let dialog = app.dialog().file().add_filter("CSV", &["csv"]).set_file_name("dint-vocabulary.csv");
    let Some(path) = dialog_path(|done| dialog.save_file(done)).await else { return Ok(None) };
    std::fs::write(&path, csv)?;
    Ok(Some(path.display().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins;
    use dint_store::{DataDirs, Store};

    fn state() -> (tempfile::TempDir, AppState) {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = DataDirs::at(tmp.path());
        dirs.create_all().unwrap();
        let store = Store::open(&dirs.database()).unwrap();
        let plugins = plugins::load(&dirs, &store);
        (tmp, AppState::new(dirs, store, plugins))
    }

    #[test]
    fn dialog_callbacks_become_futures() {
        // Answer from another thread, like the native dialog does.
        let answer = tauri::async_runtime::block_on(dialog_answer(|done: Box<dyn FnOnce(u32) + Send>| {
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(20));
                done(42);
            });
        }));
        assert_eq!(answer, Some(42));
        // Answered synchronously inside `start`.
        let answer = tauri::async_runtime::block_on(dialog_answer(|done| done("now")));
        assert_eq!(answer, Some("now"));
        // Callback dropped without an answer: resolves to None instead of hanging.
        let answer =
            tauri::async_runtime::block_on(dialog_answer(|done: Box<dyn FnOnce(u8) + Send>| drop(done)));
        assert_eq!(answer, None);
        // Cancelled file dialog.
        let path = tauri::async_runtime::block_on(dialog_path(|done| done(None)));
        assert_eq!(path, None);
        let path = tauri::async_runtime::block_on(dialog_path(|done| {
            done(Some(tauri_plugin_dialog::FilePath::Path("/tmp/x.csv".into())))
        }));
        assert_eq!(path, Some(std::path::PathBuf::from("/tmp/x.csv")));
    }

    #[test]
    fn builtins_are_loaded_including_microphone() {
        let (_tmp, s) = state();
        let dto = plugins_dto(&s);
        let ids: Vec<_> = dto.loaded.iter().map(|p| p.id.as_str()).collect();
        assert!(ids.contains(&dint_capture::PLUGIN_ID), "{ids:?}");
        let mic = dto.loaded.iter().find(|p| p.id == dint_capture::PLUGIN_ID).unwrap();
        assert_eq!(mic.permissions, ["microphone"]);
        assert!(mic.builtin && mic.enabled);
        let json = serde_json::to_value(&dto).unwrap();
        assert!(json.get("pluginsDir").is_some());
        assert!(json["loaded"][0].get("capabilities").is_some());
    }

    #[test]
    fn builtin_toggle_is_persisted() {
        let (_tmp, s) = state();
        set_plugin_enabled_impl(&s, dint_capture::PLUGIN_ID, false).unwrap();
        assert!(!s.registry().plugins().find(|p| p.manifest.id == dint_capture::PLUGIN_ID).unwrap().enabled);
        let saved = s.store().get(&keys::PLUGINS_DISABLED_BUILTIN).unwrap();
        assert_eq!(saved, [dint_capture::PLUGIN_ID]);

        // A fresh registry built from the same store keeps it disabled.
        let reloaded = plugins::load(&s.dirs, &s.store());
        assert!(
            !reloaded.registry.plugins().find(|p| p.manifest.id == dint_capture::PLUGIN_ID).unwrap().enabled
        );

        set_plugin_enabled_impl(&s, dint_capture::PLUGIN_ID, true).unwrap();
        let saved = s.store().get(&keys::PLUGINS_DISABLED_BUILTIN).unwrap();
        assert!(saved.is_empty());
    }

    #[test]
    fn skipped_third_party_enable_failure_is_reported() {
        let (_tmp, s) = state();
        let dir = s.dirs.plugins().join("broken");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("plugin.toml"),
            "id = \"com.example.broken\"\nname = \"Broken\"\nversion = \"0.1.0\"\napi = \"*\"\n\
             permissions = [\"network\"]\n\
             runtime = { type = \"process\", command = \"./does-not-exist\" }\n\
             provides = [{ type = \"voice-command\" }]\n",
        )
        .unwrap();
        let plugins = plugins::load(&s.dirs, &s.store());
        *s.skipped() = plugins.skipped;
        let dto = plugins_dto(&s);
        assert_eq!(dto.skipped.len(), 1);
        assert_eq!(dto.skipped[0].reason, NOT_ENABLED);
        assert_eq!(dto.skipped[0].permissions, ["network"]);

        set_plugin_enabled_impl(&s, "com.example.broken", true).unwrap();
        let dto = plugins_dto(&s);
        assert_eq!(dto.skipped.len(), 1, "failed load stays in skipped");
        assert_ne!(dto.skipped[0].reason, NOT_ENABLED);
        let saved = s.store().get(&keys::PLUGINS_ENABLED).unwrap();
        assert_eq!(saved, ["com.example.broken"]);

        set_plugin_enabled_impl(&s, "com.example.broken", false).unwrap();
        assert_eq!(plugins_dto(&s).skipped[0].reason, NOT_ENABLED);
        let saved = s.store().get(&keys::PLUGINS_ENABLED).unwrap();
        assert!(saved.is_empty());

        assert!(set_plugin_enabled_impl(&s, "com.example.unknown", true).is_err());
    }

    #[test]
    fn skipped_entries_are_deduplicated() {
        let m = |id: &str| Some(PluginManifest::builtin(id, id, &[]));
        let mut list = vec![Skipped { path: "/p/a".into(), manifest: m("a"), reason: "x".into() }];
        push_skipped(
            &mut list,
            Skipped { path: "/p/a".into(), manifest: m("a"), reason: NOT_ENABLED.into() },
        );
        push_skipped(
            &mut list,
            Skipped { path: "/p/b".into(), manifest: m("b"), reason: NOT_ENABLED.into() },
        );
        push_skipped(&mut list, Skipped { path: "/p/a2".into(), manifest: m("a"), reason: "y".into() });
        assert_eq!(list.len(), 2);
        assert_eq!(list.iter().filter(|s| s.manifest.as_ref().unwrap().id == "a").count(), 1);
        assert_eq!(list[1].reason, "y");
    }

    #[test]
    fn settings_have_defaults_and_protect_plugin_keys() {
        use serde_json::json;
        let (_tmp, s) = state();
        let auto = keys::UPDATES_AUTO_CHECK.key();
        let all = get_settings_impl(&s, None).unwrap();
        assert_eq!(all.len(), keys::ALL.len(), "every registry key with its default");
        for k in keys::ALL {
            assert_eq!(all[k.key()], k.default_json(), "{}", k.key());
        }
        assert_eq!(all[auto], Value::Bool(true));
        assert_eq!(all["dictation.model"], Value::Null, "None = engine default");
        assert_eq!(all["dictation.shortcut"], json!(dint_shortcuts::default_binding()));
        set_setting_impl(&s, auto, &Value::Bool(false)).unwrap();
        let all = get_settings_impl(&s, Some(vec![auto.into(), "nope".into()])).unwrap();
        assert_eq!(all[auto], Value::Bool(false));
        assert_eq!(all["nope"], Value::Null);
        assert!(set_setting_impl(&s, "plugins.enabled", &json!(["x"])).is_err());
        assert!(set_setting_impl(&s, "plugins.disabled_builtin", &json!([])).is_err());
    }

    #[test]
    fn set_setting_validates() {
        use serde_json::json;
        let (_tmp, s) = state();
        // Unknown keys.
        let e = set_setting_impl(&s, "nope.nothing", &json!(1)).unwrap_err();
        assert!(e.0.contains("unknown setting"), "{}", e.0);
        assert!(set_setting_impl(&s, "", &json!(1)).is_err());
        // Wrong types.
        assert!(set_setting_impl(&s, "video.fps", &json!("fast")).is_err());
        assert!(set_setting_impl(&s, "dictation.live", &json!("yes")).is_err());
        assert!(set_setting_impl(&s, "dictation.shortcut_mode", &json!("double_tap")).is_err());
        // The dictation shortcut may not shadow the quick-action / meeting shortcut.
        let quick = s.store().get_or_default(&keys::SHORTCUTS_QUICK);
        let e = set_setting_impl(&s, "dictation.shortcut", &json!(quick)).unwrap_err();
        assert!(e.0.contains("quick actions"), "{}", e.0);
        s.store().set(&keys::SHORTCUTS_MEETING, &Some("ctrl+alt+m".to_owned())).unwrap();
        assert!(set_setting_impl(&s, "dictation.shortcut", &json!("alt+ctrl+m")).is_err());
        assert_ne!(s.store().get_or_default(&keys::DICTATION_SHORTCUT), "alt+ctrl+m");
        assert!(set_setting_impl(&s, "dictation.shortcut", &json!("not a key")).is_err());
        assert!(set_setting_impl(&s, "retention.audio_days", &json!(-3)).is_err());
        // Secrets.
        let e =
            set_setting_impl(&s, "dictation.model", &json!("sk-abcdefghijklmnopqrstuvwxyz0123")).unwrap_err();
        assert!(e.0.contains("secret"), "{}", e.0);
        // Keys with their own validated command.
        for k in [
            "llm.model",
            "stt.engine",
            "sync.url",
            "ui.theme",
            "overlay.anchor",
            "shortcuts.quick",
            "ui.language",
            "window.main",
        ] {
            let e = set_setting_impl(&s, k, &json!("x")).unwrap_err();
            assert!(e.0.contains("cannot be changed here"), "{k}: {}", e.0);
        }
        // Valid values are stored typed (and normalized).
        set_setting_impl(&s, "dictation.shortcut_mode", &json!("toggle")).unwrap();
        set_setting_impl(&s, "dictation.shortcut", &json!(" ctrl+alt+space ")).unwrap();
        set_setting_impl(&s, "retention.audio_days", &json!(null)).unwrap();
        set_setting_impl(&s, "recording.mic_device", &json!("usb-mic")).unwrap();
        let store = s.store();
        assert_eq!(store.get(&keys::DICTATION_SHORTCUT_MODE).unwrap(), keys::ShortcutMode::Toggle);
        assert_eq!(store.get(&keys::DICTATION_SHORTCUT).unwrap(), "ctrl+alt+space");
        assert_eq!(store.get(&keys::RETENTION_AUDIO_DAYS).unwrap(), None);
        assert_eq!(store.get(&keys::RECORDING_MIC_DEVICE).unwrap().as_deref(), Some("usb-mic"));
    }

    /// Every settings key the app (Rust or UI) reads or writes is in the registry.
    #[test]
    fn every_app_key_is_registered() {
        const APP_KEYS: &[&str] = &[
            "app.keep_running_in_tray",
            "autostart.enabled",
            "diagnostics.log_level",
            "dictation.languages",
            "dictation.live",
            "dictation.model",
            "dictation.shortcut",
            "dictation.shortcut_mode",
            "ipc.content_access.enabled",
            "ipc.control.enabled",
            "llm.base_url",
            "llm.cleanup.budget_ms",
            "llm.cleanup.max_length_change",
            "llm.cliproxy.base_url",
            "llm.cliproxy.enabled",
            "llm.model",
            "llm.provider",
            "meetings.diarize",
            "meetings.live_transcript",
            "modes.auto_select",
            "modes.default",
            "notifications.dictation_banners",
            "notifications.quiet_hours",
            "notifications.respect_quiet",
            "notifications.show_text",
            "onboarding.completed",
            "onboarding.completed_step",
            "overlay.anchor",
            "overlay.enabled",
            "overlay.hide_from_capture",
            "plugins.disabled_builtin",
            "plugins.enabled",
            "privacy.local_only",
            "recording.all_sources_lost_s",
            "recording.mic_device",
            "recording.min_free_mb_audio",
            "recording.min_free_mb_video",
            "recording.pause_keep_sources_s",
            "recording.system_audio",
            "retention.audio_days",
            "retention.video_days",
            "shortcuts.meeting",
            "shortcuts.quick",
            "shortcuts.system_audio",
            "stt.base_url",
            "stt.cloud",
            "stt.cloud_consent",
            "stt.cloud_model",
            "stt.engine",
            "stt.model",
            "sync.enabled",
            "sync.folder",
            "sync.target",
            "sync.url",
            "ui.language",
            "ui.theme",
            "updates.auto_check",
            "video.bitrate_kbps",
            "video.camera_bitrate_kbps",
            "video.codec",
            "video.encoder",
            "video.fps",
            "video.max_resolution",
            "video.show_cursor",
        ];
        for k in APP_KEYS {
            assert!(keys::find(k).is_some(), "{k} is missing from dint_store::keys::ALL");
        }
        for t in crate::ai::config::TASKS {
            assert!(keys::LLM_TASKS.contains(t));
        }
        for item in dint_sync::SyncItem::ALL {
            if let Some(k) = item.key() {
                assert!(keys::find(k.key()).is_some());
            }
        }
    }

    #[test]
    fn dtos_are_camel_case() {
        let d = Dictation {
            id: Id::new(),
            created_at: dint_core::now(),
            raw_text: "a".into(),
            final_text: "b".into(),
            language: None,
            target_app: Some("app".into()),
            insert_method: Some(dint_core::InsertMethod::Paste),
            duration_ms: 5,
            model: None,
            audio: None,
            voice_mode: None,
            engine: None,
        };
        let v = serde_json::to_value(DictationDto::from(d)).unwrap();
        assert_eq!(v["finalText"], "b");
        assert_eq!(v["targetApp"], "app");
        assert_eq!(v["insertMethod"], "paste");
        let h = SearchHitDto::Segment {
            meeting_id: "m".into(),
            meeting_title: None,
            start_ms: 1,
            snippet: "s".into(),
        };
        let v = serde_json::to_value(h).unwrap();
        assert_eq!(v["kind"], "segment");
        assert_eq!(v["meetingId"], "m");
        assert_eq!(v["startMs"], 1);
    }

    fn dictation(text: &str, app: &str) -> Dictation {
        Dictation {
            id: Id::new(),
            created_at: dint_core::now(),
            raw_text: text.into(),
            final_text: text.into(),
            language: Some("nl".into()),
            target_app: Some(app.into()),
            insert_method: Some(dint_core::InsertMethod::Accessibility),
            duration_ms: 1200,
            model: Some("m".into()),
            audio: None,
            voice_mode: None,
            engine: None,
        }
    }

    #[test]
    fn history_dto_mapping_and_filter() {
        let (_tmp, s) = state();
        let d = dictation("hallo wereld", "com.apple.mail");
        {
            let store = s.store();
            store.insert_dictation(&d).unwrap();
            store.insert_dictation(&dictation("andere tekst", "com.apple.Notes")).unwrap();
            store.set_dictation_meta(d.id, Some("email"), Some("io.dint.transcribe-cpp/local")).unwrap();
            store.update_dictation_text(d.id, "Hallo wereld.").unwrap();
        }
        let f = HistoryFilterDto {
            voice_mode: Some("email".into()),
            from: Some("2000-01-01".into()),
            ..Default::default()
        };
        let page = s.store().history_page(&f.to_filter().unwrap()).unwrap();
        assert_eq!(page.total, 1);
        let item = HistoryItemDto::from(page.items[0].clone());
        let v = serde_json::to_value(&item).unwrap();
        assert_eq!(v["finalText"], "Hallo wereld.");
        assert_eq!(v["rawText"], "hallo wereld");
        assert_eq!(v["voiceMode"], "email");
        assert_eq!(v["versions"], 2);
        assert_eq!(v["targetApp"], "com.apple.mail");

        let versions: Vec<TextVersionDto> =
            s.store().text_versions(d.id).unwrap().into_iter().map(Into::into).collect();
        assert_eq!(versions.iter().map(|v| v.source).collect::<Vec<_>>(), ["original", "edit"]);

        let empty = HistoryFilterDto {
            search: Some("  ".into()),
            to: Some("2000-01-01".into()),
            ..Default::default()
        };
        let f = empty.to_filter().unwrap();
        assert_eq!(f.search, None);
        assert_eq!(s.store().history_page(&f).unwrap().total, 0);
        assert!(
            HistoryFilterDto { from: Some("gisteren".into()), ..Default::default() }.to_filter().is_err()
        );

        let all = s.store().history_page(&Default::default()).unwrap();
        let md = render_export(&all.items, true);
        assert!(md.starts_with("# Dictations") && md.contains("Hallo wereld.") && md.contains("*email*"));
        assert!(render_export(&all.items, false).contains("com.apple.Notes\nandere tekst"));
    }

    #[test]
    fn vocabulary_edit_and_csv_round_trip() {
        let (_tmp, s) = state();
        let store = s.store();
        save_entry(
            &store,
            &DictionaryEntryDto {
                id: None,
                term: " Sevi ".into(),
                variants: vec!["sevvy".into(), "Sevi".into(), "".into()],
                learned: false,
            },
        )
        .unwrap();
        let e = store.dictionary().unwrap().remove(0);
        assert_eq!((e.term.as_str(), e.variants.clone()), ("Sevi", vec!["sevvy".to_owned()]));
        // Rename keeps one entry.
        save_entry(
            &store,
            &DictionaryEntryDto {
                id: Some(e.id.to_string()),
                term: "Sevi BV".into(),
                variants: vec![],
                learned: false,
            },
        )
        .unwrap();
        assert_eq!(store.dictionary().unwrap().len(), 1);
        save_snippet_row(
            &store,
            &SnippetDto { id: None, trigger: "mijn adres".into(), expansion: "Straat 1, Amsterdam".into() },
        )
        .unwrap();
        assert!(
            save_snippet_row(&store, &SnippetDto { id: None, trigger: "x".into(), expansion: " ".into() })
                .is_err()
        );
        drop(store);

        let csv = vocabulary_to_csv(&vocabulary_dto(&s).unwrap());
        assert!(csv.contains("snippet,mijn adres,\"Straat 1, Amsterdam\""), "{csv}");
        let (_tmp2, s2) = state();
        let r = import_csv(&s2.store(), &format!("{csv}bogus,a,b,c\nKubernetes\n"));
        assert_eq!(r, CsvImport { terms: 2, snippets: 1, skipped: 1 });
        s2.refresh_vocabulary().unwrap();
        assert_eq!(s2.vocabulary.read().unwrap().snippets[0].expansion, "Straat 1, Amsterdam");
        assert_eq!(csv_fields("a,\"b \"\"c\"\"\",d"), ["a", "b \"c\"", "d"]);
        assert_eq!(csv_quote("=cmd"), "\"=cmd\"");
    }

    #[test]
    fn llm_cleanup_plugin_is_builtin() {
        let (_tmp, s) = state();
        let ids: Vec<_> = plugins_dto(&s).loaded.into_iter().map(|p| p.id).collect();
        assert!(ids.contains(&dint_ai::CLEANUP_PLUGIN_ID.to_owned()), "{ids:?}");
    }
}
