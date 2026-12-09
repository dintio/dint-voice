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

use crate::plugins::{self, DISABLED_BUILTIN_KEY, ENABLED_KEY, NOT_ENABLED, Skipped};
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
);

/// Settings key: check for updates automatically on startup.
pub const AUTO_CHECK_KEY: &str = "updates.auto_check";
/// Settings returned by `get_settings` without keys.
const KNOWN_SETTINGS: &[&str] = &[AUTO_CHECK_KEY];

/// Default value of a setting that was never stored.
fn default_setting(key: &str) -> Value {
    match key {
        AUTO_CHECK_KEY => Value::Bool(true),
        _ => crate::dictation::default_setting(key).unwrap_or(Value::Null),
    }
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

fn iso(t: OffsetDateTime) -> String {
    t.format(&Rfc3339).unwrap_or_default()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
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
pub struct MeetingDto {
    pub id: String,
    pub title: String,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub status: &'static str,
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
pub enum SearchHitDto {
    Dictation { id: String, snippet: String, created_at: Option<String>, target_app: Option<String> },
    Segment { meeting_id: String, meeting_title: Option<String>, start_ms: u64, snippet: String },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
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
pub struct PluginsDto {
    pub loaded: Vec<PluginDto>,
    pub skipped: Vec<SkippedDto>,
    pub plugins_dir: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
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
    !cfg!(debug_assertions) || std::env::var("DINT_VOICE_FORCE_UPDATE_CHECK").is_ok_and(|v| v == "1")
}

#[tauri::command]
pub async fn app_info(state: State<'_, AppState>) -> CmdResult<AppInfo> {
    let d = &state.dirs;
    Ok(AppInfo {
        name: "Dint Voice",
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
pub async fn set_plugin_enabled(
    state: State<'_, AppState>,
    id: String,
    enabled: bool,
) -> CmdResult<PluginsDto> {
    set_plugin_enabled_impl(&state, &id, enabled)?;
    Ok(plugins_dto(&state))
}

pub fn set_plugin_enabled_impl(state: &AppState, id: &str, enabled: bool) -> CmdResult<()> {
    let loaded = state.registry().plugins().find(|i| i.manifest.id == id).map(|i| i.builtin);
    match loaded {
        Some(true) => {
            state.registry_mut().set_enabled(id, enabled);
            update_list(state, DISABLED_BUILTIN_KEY, id, !enabled)?;
        }
        Some(false) => {
            update_list(state, ENABLED_KEY, id, enabled)?;
            if !enabled {
                state.registry_mut().unload(id);
                let found = dint_plugin::discover(&state.dirs.plugins())
                    .into_iter()
                    .find(|(_, m)| m.as_ref().is_ok_and(|m| m.id == id));
                if let Some((path, Ok(manifest))) = found {
                    state.skipped().push(Skipped {
                        path,
                        manifest: Some(manifest),
                        reason: NOT_ENABLED.into(),
                    });
                }
            }
        }
        None => {
            let mut skipped = state.skipped();
            let Some(pos) = skipped.iter().position(|s| s.manifest.as_ref().is_some_and(|m| m.id == id))
            else {
                return Err(CmdError(format!("unknown plugin: {id}")));
            };
            update_list(state, ENABLED_KEY, id, enabled)?;
            if enabled {
                let entry = &mut skipped[pos];
                let manifest = entry.manifest.clone().expect("checked above");
                // Re-read the manifest so edits on disk are picked up.
                let manifest = PluginManifest::load(&entry.path.join("plugin.toml")).unwrap_or(manifest);
                let result =
                    plugins::load_third_party(&state.dirs, &mut state.registry_mut(), &entry.path, &manifest);
                match result {
                    Ok(()) => {
                        skipped.remove(pos);
                        tracing::info!(plugin = %id, "third-party plugin enabled");
                    }
                    Err(e) => {
                        tracing::warn!(plugin = %id, %e, "plugin failed to load");
                        entry.manifest = Some(manifest);
                        entry.reason = e.to_string();
                    }
                }
            } else {
                skipped[pos].reason = NOT_ENABLED.into();
            }
        }
    }
    Ok(())
}

/// Add (`present = true`) or remove `id` in the string list under `key`.
fn update_list(state: &AppState, key: &str, id: &str, present: bool) -> CmdResult<()> {
    let store = state.store();
    let mut list: Vec<String> = store.setting(key)?.unwrap_or_default();
    list.retain(|x| x != id);
    if present {
        list.push(id.to_owned());
    }
    store.set_setting(key, &list)?;
    Ok(())
}

/// Read settings. Without `keys`, returns every known setting (with defaults).
#[tauri::command]
pub async fn get_settings(
    state: State<'_, AppState>,
    keys: Option<Vec<String>>,
) -> CmdResult<BTreeMap<String, Value>> {
    get_settings_impl(&state, keys)
}

pub fn get_settings_impl(state: &AppState, keys: Option<Vec<String>>) -> CmdResult<BTreeMap<String, Value>> {
    let keys = keys.unwrap_or_else(|| {
        KNOWN_SETTINGS.iter().chain(crate::dictation::SETTINGS).map(|k| k.to_string()).collect()
    });
    let store = state.store();
    let mut out = BTreeMap::new();
    for key in keys {
        let value = match store.setting::<Value>(&key)? {
            Some(v) => v,
            None => default_setting(&key),
        };
        out.insert(key, value);
    }
    Ok(out)
}

/// Store a setting as JSON. Plugin approval goes through `set_plugin_enabled`.
#[tauri::command]
pub async fn set_setting(state: State<'_, AppState>, key: String, value: Value) -> CmdResult<()> {
    set_setting_impl(&state, &key, &value)
}

pub fn set_setting_impl(state: &AppState, key: &str, value: &Value) -> CmdResult<()> {
    if key.is_empty() || key.starts_with("plugins.") {
        return Err(CmdError(format!("setting {key:?} cannot be changed here")));
    }
    state.store().set_setting(key, value)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let saved: Vec<String> = s.store().setting(DISABLED_BUILTIN_KEY).unwrap().unwrap();
        assert_eq!(saved, [dint_capture::PLUGIN_ID]);

        // A fresh registry built from the same store keeps it disabled.
        let reloaded = plugins::load(&s.dirs, &s.store());
        assert!(
            !reloaded.registry.plugins().find(|p| p.manifest.id == dint_capture::PLUGIN_ID).unwrap().enabled
        );

        set_plugin_enabled_impl(&s, dint_capture::PLUGIN_ID, true).unwrap();
        let saved: Vec<String> = s.store().setting(DISABLED_BUILTIN_KEY).unwrap().unwrap();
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
        let saved: Vec<String> = s.store().setting(ENABLED_KEY).unwrap().unwrap();
        assert_eq!(saved, ["com.example.broken"]);

        set_plugin_enabled_impl(&s, "com.example.broken", false).unwrap();
        assert_eq!(plugins_dto(&s).skipped[0].reason, NOT_ENABLED);
        let saved: Vec<String> = s.store().setting(ENABLED_KEY).unwrap().unwrap();
        assert!(saved.is_empty());

        assert!(set_plugin_enabled_impl(&s, "com.example.unknown", true).is_err());
    }

    #[test]
    fn settings_have_defaults_and_protect_plugin_keys() {
        let (_tmp, s) = state();
        let all = get_settings_impl(&s, None).unwrap();
        assert_eq!(all[AUTO_CHECK_KEY], Value::Bool(true));
        set_setting_impl(&s, AUTO_CHECK_KEY, &Value::Bool(false)).unwrap();
        let all = get_settings_impl(&s, Some(vec![AUTO_CHECK_KEY.into(), "nope".into()])).unwrap();
        assert_eq!(all[AUTO_CHECK_KEY], Value::Bool(false));
        assert_eq!(all["nope"], Value::Null);
        assert!(set_setting_impl(&s, ENABLED_KEY, &serde_json::json!(["x"])).is_err());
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
}
