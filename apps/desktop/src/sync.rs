//! Sync to the user's OWN storage (plan 03 § Upload): a folder kept in sync by
//! Nextcloud/Dropbox/iCloud, or an HTTP(S) server speaking the tus-like protocol of
//! [`dint_sync::HttpTarget`]. There is no default target: nothing leaves the device
//! until the user enables sync and configures one.
//!
//! A background worker owns its own store connection (uploads never hold the UI's store
//! lock), runs [`UploadQueue::run_due`] every 60 s and on `sync_now`, and stages
//! dictations/meetings as JSON when `dictations-changed` / `meeting-finished` fire.
//! The server token lives in the keychain (`dint-secrets`), never in settings or logs.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dint_secrets::{SecretRef, SecretStore, SecretString};
use dint_store::{Store, UploadEntry, keys};
use dint_sync::{DirTarget, HttpTarget, RunReport, SyncItem, SyncPolicy, SyncTarget, UploadQueue};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter as _, Listener as _, Manager as _};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::commands::{CmdError, CmdResult};
use crate::state::AppState;

module_commands!(
    get_sync_settings,
    set_sync_settings,
    pick_sync_folder,
    set_sync_token,
    sync_status,
    sync_now,
    test_connection,
);

/// Emitted with a [`SyncStatusDto`] after every run and settings change.
pub const STATUS_EVENT: &str = "sync-status";

const TOKEN_ACCOUNT: &str = "sync.token";
const INTERVAL: Duration = Duration::from_secs(60);
/// Dictations staged per `dictations-changed` (newest first; older ones were staged before).
const DICTATION_BATCH: u32 = 50;

// --- target from settings ----------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetSpec {
    Folder(PathBuf),
    Http(String),
}

/// Whether an `http://` URL points to this machine or the LAN (Ollama-style rule).
fn local_host(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host == "localhost" || host.ends_with(".local") {
        return true;
    }
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback(),
        Err(_) => false,
    }
}

/// Validate a server URL: `https://`, or `http://` to loopback/LAN only; no credentials.
pub fn validate_url(raw: &str) -> Result<String, String> {
    let url = tauri::Url::parse(raw.trim()).map_err(|_| "invalid server URL".to_owned())?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("put the token in the token field, not in the URL".into());
    }
    let host = url.host_str().ok_or("server URL has no host")?;
    match url.scheme() {
        "https" => {}
        "http" if local_host(host) => {}
        "http" => return Err("use https:// (plain http is only allowed on this machine or the LAN)".into()),
        _ => return Err("server URL must start with https://".into()),
    }
    Ok(url.to_string())
}

/// The `sync.*` target settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TargetSettings {
    pub enabled: bool,
    pub target: Option<String>,
    pub folder: Option<String>,
    pub url: Option<String>,
}

impl TargetSettings {
    pub fn load(store: &Store) -> Self {
        Self {
            enabled: store.get_or_default(&keys::SYNC_ENABLED),
            target: store.get_or_default(&keys::SYNC_TARGET),
            folder: store.get_or_default(&keys::SYNC_FOLDER),
            url: store.get_or_default(&keys::SYNC_URL),
        }
    }
}

/// Sync target from settings. `Ok(None)` = sync off or no target.
pub fn target_spec(s: &TargetSettings) -> Result<Option<TargetSpec>, String> {
    if !s.enabled {
        return Ok(None);
    }
    let text = |v: &Option<String>| v.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let target = text(&s.target);
    match target.as_deref() {
        None => Ok(None),
        Some("folder") => match text(&s.folder) {
            Some(f) if Path::new(&f).is_absolute() => Ok(Some(TargetSpec::Folder(PathBuf::from(f)))),
            Some(_) => Err("the sync folder must be an absolute path".into()),
            None => Ok(None),
        },
        Some("http") => match text(&s.url) {
            Some(u) => validate_url(&u).map(|u| Some(TargetSpec::Http(u))),
            None => Ok(None),
        },
        // Legacy single-value form of `sync.target`: `dir:/path` or a URL.
        Some(other) => match other.strip_prefix("dir:") {
            Some(dir) if Path::new(dir).is_absolute() => Ok(Some(TargetSpec::Folder(PathBuf::from(dir)))),
            Some(_) => Err("the sync folder must be an absolute path".into()),
            None => validate_url(other).map(|u| Some(TargetSpec::Http(u))),
        },
    }
}

fn build_target(spec: &TargetSpec, token: Option<String>) -> Result<Box<dyn SyncTarget>, String> {
    match spec {
        TargetSpec::Folder(dir) => Ok(Box::new(DirTarget::new(dir).map_err(|e| e.to_string())?)),
        TargetSpec::Http(url) => Ok(Box::new(HttpTarget::new(url, token).map_err(|e| e.to_string())?)),
    }
}

// --- state and worker ----------------------------------------------------------

enum Msg {
    Run,
    Enqueue { path: PathBuf, item: SyncItem, relative: Option<String> },
    Dictations,
    Meeting(String),
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "SyncReport")]
pub struct ReportDto {
    pub uploaded: usize,
    pub deduplicated: usize,
    pub retrying: usize,
    pub failed: usize,
    pub bytes_sent: u64,
}

impl From<&RunReport> for ReportDto {
    fn from(r: &RunReport) -> Self {
        Self {
            uploaded: r.uploaded,
            deduplicated: r.deduplicated,
            retrying: r.retrying,
            failed: r.failed,
            bytes_sent: r.bytes_sent,
        }
    }
}

#[derive(Default)]
struct Progress {
    running: bool,
    last_run: Option<OffsetDateTime>,
    last_report: Option<ReportDto>,
    last_error: Option<String>,
}

struct SyncState {
    tx: Mutex<Sender<Msg>>,
    progress: Mutex<Progress>,
    secrets: Mutex<Option<Arc<dyn SecretStore>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl SyncState {
    fn send(&self, msg: Msg) {
        let _ = lock(&self.tx).send(msg);
    }

    fn secrets(&self, data_dir: &Path) -> Result<Arc<dyn SecretStore>, String> {
        let mut slot = lock(&self.secrets);
        if let Some(s) = slot.as_ref() {
            return Ok(Arc::clone(s));
        }
        let s: Arc<dyn SecretStore> =
            Arc::from(dint_secrets::open_default(data_dir).map_err(|e| e.to_string())?);
        *slot = Some(Arc::clone(&s));
        Ok(s)
    }

    fn token(&self, data_dir: &Path) -> Option<String> {
        let secrets = self.secrets(data_dir).ok()?;
        secrets.get(&SecretRef::app(TOKEN_ACCOUNT)).ok().flatten().map(|s| s.expose().to_owned())
    }
}

pub fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let (tx, rx) = mpsc::channel::<Msg>();
    app.manage(SyncState { tx: Mutex::new(tx), progress: Mutex::default(), secrets: Mutex::new(None) });

    let worker = app.clone();
    std::thread::Builder::new().name("dint-sync".into()).spawn(move || {
        let mut store: Option<Store> = None;
        loop {
            let msg = match rx.recv_timeout(INTERVAL) {
                Ok(m) => m,
                Err(RecvTimeoutError::Timeout) => Msg::Run,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            if store.is_none() {
                match Store::open(&worker.state::<AppState>().dirs.database()) {
                    Ok(s) => store = Some(s),
                    Err(e) => {
                        tracing::warn!(error = %e, "sync: opening store failed");
                        continue;
                    }
                }
            }
            let Some(s) = store.as_ref() else { continue };
            handle(&worker, s, msg);
            // Drain queued messages, then upload once.
            while let Ok(m) = rx.try_recv() {
                handle(&worker, s, m);
            }
        }
    })?;

    let a = app.clone();
    app.listen_any("dictations-changed", move |_| {
        if let Some(st) = a.try_state::<SyncState>() {
            st.send(Msg::Dictations);
        }
    });
    let a = app.clone();
    app.listen_any("meeting-finished", move |e| {
        let Some(id) = meeting_id_from_payload(e.payload()) else { return };
        if let Some(st) = a.try_state::<SyncState>() {
            st.send(Msg::Meeting(id));
        }
    });
    // First run shortly after start (pending uploads from the last session).
    if let Some(st) = app.try_state::<SyncState>() {
        st.send(Msg::Run);
    }
    Ok(())
}

/// Meeting id from a `meeting-finished` payload: `"<id>"` or `{"id"|"meetingId": "<id>"}`.
pub fn meeting_id_from_payload(payload: &str) -> Option<String> {
    let v: Value = serde_json::from_str(payload).ok()?;
    let id = match &v {
        Value::String(s) => s.as_str(),
        // Progress (`state`) and failure (`error`) payloads are not finished meetings.
        Value::Object(o) if o.contains_key("state") || o.contains_key("error") => return None,
        Value::Object(o) => o.get("id").or_else(|| o.get("meetingId")).and_then(Value::as_str)?,
        _ => return None,
    };
    uuid::Uuid::try_parse(id).ok().map(|u| u.to_string())
}

/// Queue a file for sync (called by other modules, e.g. after a recording is closed).
/// Ignored when sync is off; the policy decides whether `kind` may sync.
#[allow(dead_code)] // public API for meetings/media
pub fn enqueue_path(app: &AppHandle, path: &Path, kind: SyncItem) {
    let Some(st) = app.try_state::<SyncState>() else { return };
    let relative = path.file_name().map(|n| format!("{}/{}", kind.as_str(), n.to_string_lossy()));
    st.send(Msg::Enqueue { path: path.to_path_buf(), item: kind, relative });
}

fn outbox(app: &AppHandle) -> PathBuf {
    app.state::<AppState>().dirs.root().join("sync").join("outbox")
}

fn stage(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(name);
    if std::fs::read(&path).ok().as_deref() != Some(bytes) {
        let tmp = path.with_extension("part");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &path)?;
    }
    Ok(path)
}

fn handle(app: &AppHandle, store: &Store, msg: Msg) {
    let Some(st) = app.try_state::<SyncState>() else { return };
    let spec = match target_spec(&TargetSettings::load(store)) {
        Ok(Some(spec)) => spec,
        Ok(None) => return,
        Err(e) => {
            lock(&st.progress).last_error = Some(e);
            return;
        }
    };
    let token =
        matches!(spec, TargetSpec::Http(_)).then(|| st.token(app.state::<AppState>().dirs.root())).flatten();
    let target = match build_target(&spec, token) {
        Ok(t) => t,
        Err(e) => {
            lock(&st.progress).last_error = Some(e);
            emit_status(app);
            return;
        }
    };
    let queue = match UploadQueue::from_settings(store) {
        Ok(q) => q,
        Err(e) => {
            tracing::warn!(error = %e, "sync: reading policy failed");
            UploadQueue::new(store).with_policy(SyncPolicy::none())
        }
    };
    let enqueue = |path: &Path, item: SyncItem, rel: Option<String>| match queue.enqueue(
        path,
        item,
        target.as_ref(),
        rel,
        Value::Null,
    ) {
        Ok(_) => {}
        Err(dint_sync::SyncError::PolicyDenied(_)) => {}
        Err(e) => tracing::warn!(error = %e, item = item.as_str(), "sync: enqueue failed"),
    };
    match msg {
        Msg::Run => {}
        Msg::Enqueue { path, item, relative } => enqueue(&path, item, relative),
        Msg::Dictations => {
            if !queue.policy().allows(SyncItem::Dictations) {
                return;
            }
            let dir = outbox(app).join("dictations");
            for d in store.recent_dictations(DICTATION_BATCH).unwrap_or_default() {
                let name = format!("{}.json", d.id);
                match serde_json::to_vec_pretty(&d)
                    .map_err(std::io::Error::other)
                    .and_then(|b| stage(&dir, &name, &b))
                {
                    Ok(p) => enqueue(&p, SyncItem::Dictations, Some(format!("dictations/{name}"))),
                    Err(e) => tracing::warn!(error = %e, "sync: staging dictation failed"),
                }
            }
        }
        Msg::Meeting(id) => {
            if queue.policy().allows(SyncItem::Meetings) {
                match dint_meetings::export(store, &id, dint_meetings::Format::Json) {
                    Ok(json) => {
                        let name = format!("{id}.json");
                        match stage(&outbox(app).join("meetings"), &name, json.as_bytes()) {
                            Ok(p) => enqueue(&p, SyncItem::Meetings, Some(format!("meetings/{name}"))),
                            Err(e) => tracing::warn!(error = %e, "sync: staging meeting failed"),
                        }
                    }
                    Err(e) => tracing::warn!(error = %e, "sync: meeting export failed"),
                }
            }
            if queue.policy().allows(SyncItem::MeetingAudio)
                && let Ok(uuid) = uuid::Uuid::try_parse(&id)
            {
                let audio_dir = app.state::<AppState>().dirs.audio();
                for a in store.audio_files(dint_core::Id::from_uuid(uuid)).unwrap_or_default() {
                    let path = audio_dir.join(&a.relative_path);
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    enqueue(&path, SyncItem::MeetingAudio, Some(format!("meetings/{id}/{name}")));
                }
            }
        }
    }
    run(app, &st, &queue, target.as_ref());
}

fn run(app: &AppHandle, st: &SyncState, queue: &UploadQueue<'_>, target: &dyn SyncTarget) {
    lock(&st.progress).running = true;
    emit_status(app);
    let result = queue.run_due(target, OffsetDateTime::now_utc());
    {
        let mut p = lock(&st.progress);
        p.running = false;
        p.last_run = Some(OffsetDateTime::now_utc());
        match &result {
            Ok(r) => {
                p.last_report = Some(r.into());
                p.last_error = None;
            }
            Err(e) => p.last_error = Some(e.to_string()),
        }
    }
    match result {
        Ok(r) => {
            let done = r.uploaded + r.deduplicated;
            if r.uploaded > 0 || r.failed > 0 {
                tracing::info!(
                    uploaded = r.uploaded,
                    dedup = r.deduplicated,
                    failed = r.failed,
                    bytes = r.bytes_sent,
                    "sync run"
                );
            }
            if r.uploaded > 0 {
                let count = u32::try_from(done).unwrap_or(u32::MAX);
                crate::ops::notify(
                    app,
                    dint_notify::Notification::localized(
                        dint_notify::NotificationKind::SyncDone { count },
                        dint_notify::Lang::En,
                    ),
                );
            }
            if r.failed > 0 {
                crate::ops::notify(
                    app,
                    dint_notify::Notification::new(
                        dint_notify::NotificationKind::Error { code: "E_SYNC".into() },
                        "Sync failed",
                        format!("{} file(s) could not be uploaded. See Settings → Sync.", r.failed),
                    ),
                );
            }
        }
        Err(e) => tracing::warn!(error = %e, "sync run failed"),
    }
    emit_status(app);
}

// --- status ------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "SyncEntry")]
pub struct EntryDto {
    pub id: String,
    /// File name only (no full paths in the UI list).
    pub name: String,
    pub size: u64,
    pub offset: u64,
    #[ts(type = "\"pending\" | \"uploading\" | \"done\" | \"failed\" | \"cancelled\"")]
    pub status: &'static str,
    pub attempts: u32,
    pub last_error: Option<String>,
}

impl From<UploadEntry> for EntryDto {
    fn from(e: UploadEntry) -> Self {
        Self {
            id: e.id.to_string(),
            name: Path::new(&e.path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            size: e.size,
            offset: e.offset,
            status: e.status.as_str(),
            attempts: e.attempts,
            last_error: e.last_error,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "SyncStatus")]
pub struct SyncStatusDto {
    pub enabled: bool,
    pub configured: bool,
    pub running: bool,
    pub last_run: Option<String>,
    pub last_report: Option<ReportDto>,
    pub last_error: Option<String>,
    pub open: Vec<EntryDto>,
}

fn status(app: &AppHandle) -> SyncStatusDto {
    let state = app.state::<AppState>();
    let (enabled, spec, open) = {
        let store = state.store();
        let settings = TargetSettings::load(&store);
        let enabled = settings.enabled;
        let spec = target_spec(&settings);
        (enabled, spec, store.open_uploads().unwrap_or_default())
    };
    let (running, last_run, last_report, mut last_error) = match app.try_state::<SyncState>() {
        Some(st) => {
            let p = lock(&st.progress);
            (p.running, p.last_run, p.last_report.clone(), p.last_error.clone())
        }
        None => (false, None, None, None),
    };
    if let Err(e) = &spec {
        last_error = Some(e.clone());
    }
    SyncStatusDto {
        enabled,
        configured: matches!(spec, Ok(Some(_))),
        running,
        last_run: last_run.and_then(|t| t.format(&Rfc3339).ok()),
        last_report,
        last_error,
        open: open.into_iter().map(EntryDto::from).collect(),
    }
}

fn emit_status(app: &AppHandle) {
    let _ = app.emit(STATUS_EVENT, status(app));
}

#[tauri::command]
pub async fn sync_status(app: AppHandle) -> CmdResult<SyncStatusDto> {
    Ok(status(&app))
}

#[tauri::command]
pub async fn sync_now(app: AppHandle) -> CmdResult<SyncStatusDto> {
    if let Some(st) = app.try_state::<SyncState>() {
        st.send(Msg::Dictations);
        st.send(Msg::Run);
    }
    Ok(status(&app))
}

// --- settings ----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "SyncSettings")]
pub struct SyncSettingsDto {
    pub enabled: bool,
    /// `"folder"`, `"http"` or `null`.
    #[ts(type = "\"folder\" | \"http\" | null")]
    pub target: Option<String>,
    pub folder: Option<String>,
    pub url: Option<String>,
    /// `sync.items.<item>` (read-only: whether a token is stored is in `has_token`).
    pub items: std::collections::BTreeMap<String, bool>,
    #[serde(default)]
    pub has_token: bool,
}

/// Item keys the UI can switch (video follows meeting audio).
fn item_keys() -> impl Iterator<Item = SyncItem> {
    SyncItem::ALL.into_iter().filter(|i| *i != SyncItem::Video)
}

fn read_settings(app: &AppHandle) -> CmdResult<SyncSettingsDto> {
    let state = app.state::<AppState>();
    let store = state.store();
    let s = TargetSettings::load(&store);
    let policy = SyncPolicy::from_store(&store)?;
    let items = item_keys().map(|i| (i.as_str().to_owned(), policy.allows(i))).collect();
    let has_token = app
        .try_state::<SyncState>()
        .and_then(|st| st.secrets(state.dirs.root()).ok())
        .and_then(|s| s.exists(&SecretRef::app(TOKEN_ACCOUNT)).ok())
        .unwrap_or(false);
    Ok(SyncSettingsDto {
        enabled: s.enabled,
        target: s.target,
        folder: s.folder,
        url: s.url,
        items,
        has_token,
    })
}

#[tauri::command]
pub async fn get_sync_settings(app: AppHandle) -> CmdResult<SyncSettingsDto> {
    read_settings(&app)
}

#[tauri::command]
pub async fn set_sync_settings(app: AppHandle, settings: SyncSettingsDto) -> CmdResult<SyncSettingsDto> {
    let target = settings.target.as_deref().filter(|t| !t.is_empty());
    if !matches!(target, None | Some("folder" | "http")) {
        return Err(CmdError::from("unknown sync target"));
    }
    let folder = settings.folder.as_deref().map(str::trim).filter(|f| !f.is_empty());
    if folder.is_some_and(|f| !Path::new(f).is_absolute()) {
        return Err(CmdError::from("the sync folder must be an absolute path"));
    }
    let url = match settings.url.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
        Some(u) => Some(validate_url(u).map_err(CmdError::from)?),
        None => None,
    };
    {
        let state = app.state::<AppState>();
        let store = state.store();
        store.set(&keys::SYNC_ENABLED, &settings.enabled)?;
        store.set(&keys::SYNC_TARGET, &target.map(str::to_owned))?;
        store.set(&keys::SYNC_FOLDER, &folder.map(str::to_owned))?;
        store.set(&keys::SYNC_URL, &url)?;
        for item in item_keys() {
            if let (Some(on), Some(key)) = (settings.items.get(item.as_str()), item.key()) {
                store.set(key, on)?;
            }
        }
    }
    if let Some(st) = app.try_state::<SyncState>() {
        st.send(Msg::Run);
    }
    emit_status(&app);
    read_settings(&app)
}

/// Choose the sync folder with a native dialog; stores and returns it (`None` = cancelled).
#[tauri::command]
pub async fn pick_sync_folder(app: AppHandle) -> CmdResult<Option<String>> {
    use tauri_plugin_dialog::DialogExt as _;
    let dialog = app.dialog().file().set_title("Choose a sync folder");
    let Some(picked) = crate::commands::dialog_answer(|done| dialog.pick_folder(done)).await.flatten() else {
        return Ok(None);
    };
    let path = picked.into_path()?;
    let path = path.display().to_string();
    app.state::<AppState>().store().set(&keys::SYNC_FOLDER, &Some(path.clone()))?;
    Ok(Some(path))
}

/// Store (or with an empty value, remove) the server token in the keychain.
#[tauri::command]
pub async fn set_sync_token(app: AppHandle, token: String) -> CmdResult<bool> {
    let st = app.try_state::<SyncState>().ok_or_else(|| CmdError::from("sync is not ready"))?;
    let secrets = st.secrets(app.state::<AppState>().dirs.root()).map_err(CmdError::from)?;
    let r = SecretRef::app(TOKEN_ACCOUNT);
    let token = token.trim().to_owned();
    if token.is_empty() {
        secrets.delete(&r)?;
        tracing::info!("sync token removed");
        Ok(false)
    } else {
        secrets.set(&r, &SecretString::new(token))?;
        tracing::info!("sync token stored");
        Ok(true)
    }
}

/// Check the configured target (folder writable / server reachable and accepting the token).
#[tauri::command]
pub async fn test_connection(app: AppHandle) -> CmdResult<String> {
    let spec = {
        let state = app.state::<AppState>();
        let store = state.store();
        // Test even when sync itself is still off.
        let settings = TargetSettings { enabled: true, ..TargetSettings::load(&store) };
        target_spec(&settings).map_err(CmdError::from)?
    };
    let Some(spec) = spec else { return Err(CmdError::from("no sync target configured")) };
    let token = match (&spec, app.try_state::<SyncState>()) {
        (TargetSpec::Http(_), Some(st)) => st.token(app.state::<AppState>().dirs.root()),
        _ => None,
    };
    tauri::async_runtime::spawn_blocking(move || {
        let target = build_target(&spec, token)?;
        target.has(&dint_sync::hash_bytes(b"dint-voice connection test")).map_err(|e| e.to_string())?;
        Ok::<_, String>(match spec {
            TargetSpec::Folder(_) => "The folder is writable.".to_owned(),
            TargetSpec::Http(_) => "The server answered.".to_owned(),
        })
    })
    .await?
    .map_err(CmdError::from)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn spec(pairs: &[(&str, Value)]) -> Result<Option<TargetSpec>, String> {
        let store = Store::open_in_memory().unwrap();
        for (k, v) in pairs {
            store.set_json(dint_store::keys::find(k).unwrap(), v.clone()).unwrap();
        }
        target_spec(&TargetSettings::load(&store))
    }

    #[test]
    fn target_from_settings() {
        let abs = if cfg!(windows) { "C:\\Sync" } else { "/tmp/sync" };
        assert_eq!(spec(&[]), Ok(None));
        // Off: never a target, even when configured.
        assert_eq!(spec(&[("sync.target", json!("folder")), ("sync.folder", json!(abs))]), Ok(None));
        let on = ("sync.enabled", json!(true));
        assert_eq!(spec(std::slice::from_ref(&on)), Ok(None));
        assert_eq!(
            spec(&[on.clone(), ("sync.target", json!("folder")), ("sync.folder", json!(abs))]),
            Ok(Some(TargetSpec::Folder(PathBuf::from(abs))))
        );
        assert_eq!(spec(&[on.clone(), ("sync.target", json!("folder"))]), Ok(None));
        assert!(
            spec(&[on.clone(), ("sync.target", json!("folder")), ("sync.folder", json!("rel"))]).is_err()
        );
        assert_eq!(
            spec(&[
                on.clone(),
                ("sync.target", json!("http")),
                ("sync.url", json!("https://srv.example/files"))
            ]),
            Ok(Some(TargetSpec::Http("https://srv.example/files".into())))
        );
        assert!(
            spec(&[on.clone(), ("sync.target", json!("http")), ("sync.url", json!("http://srv.example"))])
                .is_err()
        );
        assert_eq!(
            spec(&[on.clone(), ("sync.target", json!(format!("dir:{abs}")))]),
            Ok(Some(TargetSpec::Folder(PathBuf::from(abs))))
        );
        assert!(spec(&[on, ("sync.target", json!("ftp://x"))]).is_err());
    }

    #[test]
    fn url_rules() {
        assert!(validate_url("https://dint.example.org/").is_ok());
        assert!(validate_url("http://127.0.0.1:8080").is_ok());
        assert!(validate_url("http://192.168.1.10/sync").is_ok());
        assert!(validate_url("http://nas.local/").is_ok());
        assert!(validate_url("http://example.com").is_err());
        assert!(validate_url("https://user:pw@example.com").is_err());
        assert!(validate_url("file:///etc").is_err());
        assert!(validate_url("not a url").is_err());
    }

    #[test]
    fn meeting_payloads() {
        let id = uuid::Uuid::now_v7().to_string();
        assert_eq!(meeting_id_from_payload(&format!("\"{id}\"")), Some(id.clone()));
        assert_eq!(meeting_id_from_payload(&format!("{{\"id\":\"{id}\"}}")), Some(id.clone()));
        assert_eq!(meeting_id_from_payload(&format!("{{\"meetingId\":\"{id}\"}}")), Some(id));
        assert_eq!(meeting_id_from_payload("\"../etc\""), None);
        assert_eq!(meeting_id_from_payload("null"), None);
        assert_eq!(
            meeting_id_from_payload(r#"{"id":"0b9d6c2e-1d0a-4c55-9a8f-7f0f6a1c2b3d","state":"processing"}"#),
            None
        );
        assert_eq!(
            meeting_id_from_payload(r#"{"id":"0b9d6c2e-1d0a-4c55-9a8f-7f0f6a1c2b3d","error":"x"}"#),
            None
        );
    }

    #[test]
    fn folder_target_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.json");
        std::fs::write(&file, b"{}").unwrap();
        let target = build_target(&TargetSpec::Folder(dir.path().join("dest")), None).unwrap();
        let store = Store::open_in_memory().unwrap();
        let queue = UploadQueue::new(&store);
        queue
            .enqueue(
                &file,
                SyncItem::Dictations,
                target.as_ref(),
                Some("dictations/a.json".into()),
                Value::Null,
            )
            .unwrap();
        let r =
            queue.run_due(target.as_ref(), OffsetDateTime::now_utc() + time::Duration::seconds(1)).unwrap();
        assert_eq!(r.uploaded + r.deduplicated, 1);
        assert!(dir.path().join("dest/dictations/a.json").is_file());
        // Staging writes atomically and is idempotent.
        let p = stage(&dir.path().join("out"), "x.json", b"1").unwrap();
        assert_eq!(stage(&dir.path().join("out"), "x.json", b"1").unwrap(), p);
    }
}
