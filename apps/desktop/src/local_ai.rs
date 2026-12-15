//! Models page: free local AI models (llama.cpp, `dint-localai`) for the LLM
//! tasks: list, download (runtime + model, one at a time), delete, and
//! "use for" a task. The server itself starts on first use and stops on quit.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use dint_localai::{LocalAi, PROVIDER_ID};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::commands::{CmdError, CmdResult};
use crate::state::AppState;

module_commands!(
    local_models,
    local_model_download,
    local_model_cancel,
    local_model_delete,
    local_model_use,
    local_models_found,
    local_model_use_found,
    local_models_refresh,
);

/// Download progress of a local model (`phase`: `runtime` or `model`).
pub const DOWNLOAD_EVENT: &str = "local-model-download";
/// The online model list changed (no payload): reload `local_models`.
pub const LIST_EVENT: &str = "local-models-changed";
/// How often the background thread checks whether the online list is stale.
const REFRESH_CHECK: std::time::Duration = std::time::Duration::from_secs(3600);

/// Shared local-AI state (managed by Tauri).
pub struct LocalModels {
    pub ai: Arc<LocalAi>,
    download: Mutex<Option<(String, Arc<AtomicBool>)>>,
    ram_gb: Mutex<Option<f64>>,
    /// Models already on this computer; `None` until the first scan finished.
    found: Mutex<Option<FoundModelsDto>>,
    /// A scan is running; [`found`] waits for it instead of starting another.
    scanning: (Mutex<bool>, std::sync::Condvar),
    /// Online list: last refresh error, and whether one runs now.
    refresh: Mutex<RefreshState>,
    /// A ratings fetch runs now (separate from the list, so a slow
    /// leaderboard never holds up the model list).
    ratings_running: Mutex<bool>,
}

#[derive(Debug, Default, Clone)]
struct RefreshState {
    running: bool,
    error: Option<String>,
}

pub fn root(data: &Path) -> std::path::PathBuf {
    data.join("local-ai")
}

/// Runs before `ai::setup`, so the `dint-local` provider can be built.
pub fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let dir = root(app.state::<AppState>().dirs.root());
    let ai = Arc::new(LocalAi::new(dir));
    dint_localai::set_global(ai.clone());
    app.manage(LocalModels::new(ai));
    Ok(())
}

impl LocalModels {
    fn new(ai: Arc<LocalAi>) -> Self {
        Self {
            ai,
            download: Mutex::new(None),
            ram_gb: Mutex::new(None),
            found: Mutex::new(None),
            scanning: (Mutex::new(false), std::sync::Condvar::new()),
            refresh: Mutex::new(RefreshState::default()),
            ratings_running: Mutex::new(false),
        }
    }
}

/// Keep the top-models list from Hugging Face up to date: now (when the
/// cached one is older than a day) and then every hour check again. Skipped
/// while "Local only" is on; the Refresh button still works.
pub fn refresh_in_background(app: &AppHandle) {
    let handle = app.clone();
    let _ = std::thread::Builder::new().name("dint-local-model-list".into()).spawn(move || {
        loop {
            let local_only = handle.state::<AppState>().ai.config().settings.local_only;
            let m = handle.state::<LocalModels>();
            let plan = auto_refresh_plan(
                local_only,
                m.ai.online().as_ref(),
                m.ai.ratings().as_ref(),
                unix_secs(),
                ram_gb(&m),
            );
            // The list first: it is shown as soon as it is in.
            if plan.list && refresh(&m, false) {
                let _ = handle.emit(LIST_EVENT, ());
            }
            if plan.ratings && refresh_ratings(&m, false, dint_localai::ratings::DATASETS_SERVER) {
                let _ = handle.emit(LIST_EVENT, ());
            }
            std::thread::sleep(REFRESH_CHECK);
        }
    });
}

/// Fetch automatically only when "Local only" is off and the cached list is
/// missing or stale (older than a day, or made for another amount of memory).
fn should_auto_refresh(
    local_only: bool,
    list: Option<&dint_localai::online::OnlineList>,
    now: u64,
    ram_gb: f64,
) -> bool {
    !local_only && list.is_none_or(|l| l.is_stale(now, ram_gb))
}

/// What the background check fetches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RefreshPlan {
    list: bool,
    ratings: bool,
}

/// The list as in [`should_auto_refresh`]; the ratings when missing or
/// older than a day. Nothing while "Local only" is on.
fn auto_refresh_plan(
    local_only: bool,
    list: Option<&dint_localai::online::OnlineList>,
    ratings: Option<&dint_localai::ratings::Ratings>,
    now: u64,
    ram_gb: f64,
) -> RefreshPlan {
    RefreshPlan {
        list: should_auto_refresh(local_only, list, now, ram_gb),
        ratings: !local_only && ratings.is_none_or(|r| r.is_stale(now)),
    }
}

/// Fetch the leaderboard ratings from `base_url` (`force`: even when fresh).
/// Concurrent callers skip. A failure is only logged: the ratings are extra
/// and the model list stays as it is. Returns whether this call ran.
fn refresh_ratings(m: &LocalModels, force: bool, base_url: &str) -> bool {
    {
        let mut running = lock(&m.ratings_running);
        if *running {
            return false;
        }
        *running = true;
    }
    struct Running<'a>(&'a Mutex<bool>);
    impl Drop for Running<'_> {
        fn drop(&mut self) {
            *lock(self.0) = false;
        }
    }
    let _running = Running(&m.ratings_running);
    match m.ai.refresh_ratings(base_url, force) {
        Ok(r) => tracing::info!(published = %r.published, "model ratings up to date"),
        Err(e) => tracing::warn!(%e, "refreshing the model ratings failed"),
    }
    true
}

fn unix_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Refresh the online list (`force`: even when fresh); remembers the error.
/// Concurrent callers skip instead of fetching twice. Returns whether this
/// call ran the refresh (the caller then tells the UI, success or failure).
fn refresh(m: &LocalModels, force: bool) -> bool {
    {
        let mut r = lock(&m.refresh);
        if r.running {
            return false;
        }
        r.running = true;
    }
    // Clears `running` even if the refresh panics.
    struct Running<'a>(&'a LocalModels);
    impl Drop for Running<'_> {
        fn drop(&mut self) {
            lock(&self.0.refresh).running = false;
        }
    }
    let running = Running(m);
    let result = m.ai.refresh_online(dint_localai::online::HF_URL, ram_gb(m), force);
    drop(running);
    let mut r = lock(&m.refresh);
    match result {
        Ok(l) => {
            tracing::info!(models = l.top.len(), "local model list up to date");
            r.error = None;
        }
        Err(e) => {
            tracing::warn!(%e, "refreshing the local model list failed");
            r.error = Some(e.to_string());
        }
    }
    true
}

/// First start (onboarding not finished): look for models already on this
/// computer in the background, so the AI step can offer one right away.
pub fn scan_in_background(app: &AppHandle) {
    let handle = app.clone();
    let _ = std::thread::Builder::new().name("dint-local-model-scan".into()).spawn(move || {
        let m = handle.state::<LocalModels>();
        let r = found(&m, false);
        tracing::info!(found = r.found.len(), best = ?r.best, "local model scan finished");
    });
}

/// The cached scan, or a new one (`rescan`, or none yet). Concurrent callers
/// share one running scan.
fn found(m: &LocalModels, rescan: bool) -> FoundModelsDto {
    found_with(m, rescan, |m| dint_localai::discover::scan(&m.ai, ram_gb(m)))
}

fn found_with(
    m: &LocalModels,
    rescan: bool,
    scan: impl FnOnce(&LocalModels) -> dint_localai::discover::Discovery,
) -> FoundModelsDto {
    let (lock_scan, cv) = &m.scanning;
    let mut running = lock(lock_scan);
    while *running {
        running = cv.wait(running).unwrap_or_else(|e| e.into_inner());
        if !rescan && let Some(f) = lock(&m.found).clone() {
            return f;
        }
    }
    if !rescan && let Some(f) = lock(&m.found).clone() {
        return f;
    }
    *running = true;
    drop(running);
    struct Done<'a>(&'a LocalModels);
    impl Drop for Done<'_> {
        fn drop(&mut self) {
            *lock(&self.0.scanning.0) = false;
            self.0.scanning.1.notify_all();
        }
    }
    let _done = Done(m);
    let dto = FoundModelsDto::from(scan(m));
    *lock(&m.found) = Some(dto.clone());
    dto
}

/// Stop the server (app quit).
pub fn shutdown(app: &AppHandle) {
    if let Some(m) = app.try_state::<LocalModels>() {
        m.ai.shutdown();
    }
}

/// Load the cleanup model in the background when a dictation starts, so the
/// AI step right after it does not wait for the model to load.
pub fn warm_for_dictation(app: &AppHandle, mode: &dint_modes::VoiceMode) {
    let Some(m) = app.try_state::<LocalModels>() else { return };
    let settings = app.state::<AppState>().ai.config().settings;
    let Some(step) = mode.llm.as_ref() else { return };
    let (task_kind, task_model) = settings.task_choice("cleanup");
    let kind = step.provider.clone().filter(|p| !p.is_empty()).unwrap_or(task_kind.clone());
    if kind != PROVIDER_ID {
        return;
    }
    let model = step.model.clone().filter(|s| !s.is_empty()).unwrap_or(if task_kind == PROVIDER_ID {
        task_model
    } else {
        String::new()
    });
    if !model.is_empty() {
        m.ai.warm(&model);
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "LocalModel")]
pub struct LocalModelDto {
    pub id: String,
    pub name: String,
    pub family: String,
    pub description: String,
    pub license: String,
    pub size_bytes: u64,
    pub min_ram_gb: u32,
    pub context_tokens: u32,
    /// Tasks it is good at (`cleanup`, `autocorrect`, `summary`), best first.
    pub good_for: Vec<String>,
    pub recommended: bool,
    /// Place in the top list for this computer (1 = most popular); `null`
    /// for built-in or downloaded models outside the online list.
    pub rank: Option<u32>,
    /// Hugging Face downloads (last 30 days, all publishers), when known.
    #[ts(type = "number | null")]
    pub downloads: Option<u64>,
    pub installed: bool,
    /// Bytes of an interrupted download that will be resumed.
    pub partial_bytes: Option<u64>,
    /// Tasks currently set to this model.
    pub used_for: Vec<String>,
    /// Leaderboard rating per task (only tasks the model is rated for).
    pub ratings: Vec<TaskRatingDto>,
}

/// A chat model's place on the leaderboard category of one AI task.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "TaskRating")]
pub struct TaskRatingDto {
    /// `cleanup`, `autocorrect` or `summary`.
    pub task: String,
    /// Leaderboard score (~1000–1500, higher is better).
    pub score: f64,
    /// Place among open-weight models (1 = best) of `of`.
    pub rank: u32,
    pub of: u32,
    #[ts(type = "number")]
    pub votes: u64,
    /// Name on the leaderboard.
    pub name: String,
}

/// Where the chat-model ratings come from.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "RatingsSource")]
pub struct RatingsSourceDto {
    pub name: &'static str,
    pub url: &'static str,
    /// Leaderboard publish date (`2026-11-22`).
    pub published: String,
    /// Task → leaderboard category, in task order.
    pub categories: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "LocalModels")]
pub struct LocalModelsDto {
    /// llama.cpp has a build for this computer.
    pub supported: bool,
    pub runtime_installed: bool,
    pub runtime_version: &'static str,
    /// Download size of the runtime (0 when unsupported).
    pub runtime_size_bytes: u64,
    pub running: bool,
    pub models: Vec<LocalModelDto>,
    /// Model being downloaded, if any.
    pub downloading: Option<String>,
    /// Memory of this computer (GB), to flag models that are too big.
    pub ram_gb: f64,
    /// Model that fits this computer's memory (onboarding suggestion).
    pub suggested: String,
    pub models_dir: String,
    /// Where the list comes from and how fresh it is.
    pub list: ModelListDto,
    /// Task → provider/model it uses now (`provider` empty = no AI).
    pub tasks: Vec<TaskUseDto>,
    /// Ratings were fetched (`null`: not yet, or offline).
    pub ratings: Option<RatingsSourceDto>,
}

/// The top-models list for this computer.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "LocalModelList")]
pub struct ModelListDto {
    /// `online` (top models from Hugging Face) or `builtin` (not fetched yet).
    #[ts(type = "\"online\" | \"builtin\"")]
    pub source: &'static str,
    /// Unix seconds of the last successful fetch.
    #[ts(type = "number | null")]
    pub fetched_at: Option<u64>,
    pub refreshing: bool,
    /// Last refresh failed (the cached or built-in list is shown).
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "TaskUse")]
pub struct TaskUseDto {
    pub task: &'static str,
    pub provider: String,
    pub model: String,
}

/// A chat model already on this computer.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "FoundModel")]
pub struct FoundModelDto {
    /// AI provider that runs it: `dint-local`, `ollama` or `lmstudio`.
    pub provider: String,
    pub model: String,
    pub name: String,
    #[ts(type = "number | null")]
    pub size_bytes: Option<u64>,
    /// Usable now: Dint's own model, or the app's server answered.
    /// Otherwise the app has to be started first.
    pub ready: bool,
    /// Fits this computer's memory.
    pub fits: bool,
}

/// Models already on this computer, best usable first-choice in `best`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "FoundModels")]
pub struct FoundModelsDto {
    pub found: Vec<FoundModelDto>,
    /// Index into `found` of the suggested model, if any is usable.
    pub best: Option<u32>,
}

impl From<dint_localai::discover::Discovery> for FoundModelsDto {
    fn from(d: dint_localai::discover::Discovery) -> Self {
        Self {
            found: d
                .found
                .into_iter()
                .map(|f| FoundModelDto {
                    provider: f.provider,
                    model: f.model,
                    name: f.name,
                    size_bytes: f.size_bytes,
                    ready: f.ready,
                    fits: f.fits,
                })
                .collect(),
            best: d.best,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub struct LocalDownloadProgress {
    pub model: String,
    /// `runtime` (the llama.cpp server, once) or `model`.
    #[ts(type = "\"runtime\" | \"model\"")]
    pub phase: &'static str,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub done: bool,
    pub error: Option<String>,
}

fn ram_gb(m: &LocalModels) -> f64 {
    if let Some(v) = *lock(&m.ram_gb) {
        return v;
    }
    let v = dint_probe::probe().ram_gb;
    *lock(&m.ram_gb) = Some(v);
    v
}

fn dto(state: &AppState, m: &LocalModels) -> LocalModelsDto {
    let settings = state.ai.config().settings;
    let tasks: Vec<TaskUseDto> = dint_ai::TASKS
        .iter()
        .map(|t| {
            let (provider, model) = settings.task_choice(t);
            TaskUseDto { task: t, provider: if provider == "none" { String::new() } else { provider }, model }
        })
        .collect();
    let ai = &m.ai;
    let ram = ram_gb(m);
    let ratings = ai.ratings();
    LocalModelsDto {
        supported: ai.supported(),
        runtime_installed: ai.runtime_installed(),
        runtime_version: dint_localai::runtime::VERSION,
        runtime_size_bytes: ai.release().map(|r| r.archive_size).unwrap_or(0),
        running: ai.is_running(),
        models: listed(ai, ram)
            .into_iter()
            .map(|e| {
                let c = e.model;
                LocalModelDto {
                    ratings: ratings.as_ref().map(|r| task_ratings(r, &c.name, &c.id)).unwrap_or_default(),
                    used_for: tasks
                        .iter()
                        .filter(|t| t.provider == PROVIDER_ID && t.model == c.id)
                        .map(|t| t.task.to_owned())
                        .collect(),
                    installed: ai.is_installed(&c.id),
                    partial_bytes: ai.partial_bytes(&c),
                    recommended: e.recommended,
                    rank: e.rank,
                    downloads: e.downloads,
                    id: c.id,
                    name: c.name,
                    family: c.family,
                    description: c.description,
                    license: c.license,
                    size_bytes: c.size_bytes,
                    min_ram_gb: c.min_ram_gb,
                    context_tokens: c.ctx,
                    good_for: c.good_for,
                }
            })
            .collect(),
        downloading: lock(&m.download).as_ref().map(|(id, _)| id.clone()),
        ram_gb: ram,
        suggested: suggested(ai, ram),
        models_dir: ai.models_dir().display().to_string(),
        list: {
            let online = ai.online();
            let r = lock(&m.refresh).clone();
            ModelListDto {
                source: if online.as_ref().is_some_and(|l| !l.top.is_empty()) { "online" } else { "builtin" },
                fetched_at: online.map(|l| l.fetched_at),
                refreshing: r.running,
                error: r.error,
            }
        },
        tasks,
        ratings: ratings.map(|r| RatingsSourceDto {
            name: dint_localai::ratings::SOURCE,
            url: dint_localai::ratings::SOURCE_URL,
            published: r.published,
            categories: dint_localai::ratings::TASK_CATEGORIES
                .iter()
                .map(|(t, c)| ((*t).to_owned(), (*c).to_owned()))
                .collect(),
        }),
    }
}

fn task_ratings(r: &dint_localai::ratings::Ratings, name: &str, id: &str) -> Vec<TaskRatingDto> {
    r.for_model(name, id)
        .into_iter()
        .map(|(task, x)| TaskRatingDto {
            task: task.to_owned(),
            score: x.score,
            rank: x.rank,
            of: x.of,
            votes: x.votes,
            name: x.name,
        })
        .collect()
}

/// One row of the model list.
#[derive(Debug, Clone, PartialEq)]
struct Listed {
    model: dint_localai::LocalModel,
    rank: Option<u32>,
    downloads: Option<u64>,
    recommended: bool,
}

/// The online top list (most popular first), or the built-in list when none
/// was fetched yet; then downloaded models that are not in it, so they can
/// still be used and deleted. Exactly one row is recommended.
fn listed(ai: &LocalAi, ram: f64) -> Vec<Listed> {
    let online = ai.online().filter(|l| !l.top.is_empty());
    let mut rows: Vec<Listed> = match &online {
        Some(l) => l
            .top
            .iter()
            .enumerate()
            .filter_map(|(i, id)| {
                Some(Listed {
                    model: l.find(id)?.clone(),
                    rank: Some(i as u32 + 1),
                    downloads: l.downloads.get(id).copied(),
                    recommended: false,
                })
            })
            .collect(),
        None => dint_localai::catalog()
            .into_iter()
            .map(|model| Listed { model, rank: None, downloads: None, recommended: false })
            .collect(),
    };
    for model in ai.installed() {
        if !rows.iter().any(|r| r.model.id == model.id) {
            rows.push(Listed { model, rank: None, downloads: None, recommended: false });
        }
    }
    let pick = suggested(ai, ram);
    if let Some(r) = rows.iter_mut().find(|r| r.model.id == pick) {
        r.recommended = true;
    } else if let Some(r) = rows.first_mut() {
        r.recommended = true;
    }
    rows
}

/// The model to suggest: the online list's pick, else by memory.
fn suggested(ai: &LocalAi, ram: f64) -> String {
    ai.online().and_then(|l| l.recommended).unwrap_or_else(|| dint_localai::suggested_for_ram(ram).to_owned())
}

#[tauri::command]
pub async fn local_models(app: AppHandle) -> CmdResult<LocalModelsDto> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let m = app.state::<LocalModels>();
        dto(&state, &m)
    })
    .await
    .map_err(CmdError::from)
}

/// Download the runtime (first time) and a model in the background;
/// progress via [`DOWNLOAD_EVENT`]. With `use_for`, the model is set for
/// those tasks once it is installed.
#[tauri::command]
pub async fn local_model_download(
    app: AppHandle,
    model: String,
    use_for: Option<Vec<String>>,
) -> CmdResult<()> {
    if app.state::<LocalModels>().ai.find(&model).is_none() {
        return Err(CmdError::from(format!("unknown local model '{model}'")));
    }
    let m = app.state::<LocalModels>();
    let cancel = {
        let mut slot = lock(&m.download);
        if slot.is_some() {
            return Err(CmdError::from("A download is already running"));
        }
        let c = Arc::new(AtomicBool::new(false));
        *slot = Some((model.clone(), c.clone()));
        c
    };
    let ai = m.ai.clone();
    let handle = app.clone();
    std::thread::Builder::new()
        .name("dint-local-model-download".into())
        .spawn(move || {
            struct ClearSlot(AppHandle);
            impl Drop for ClearSlot {
                fn drop(&mut self) {
                    *lock(&self.0.state::<LocalModels>().download) = None;
                }
            }
            let slot = ClearSlot(handle.clone());
            let mut last: Option<std::time::Instant> = None;
            let mut progress = |phase: &str, downloaded: u64, total: Option<u64>| {
                if last.is_none_or(|l| l.elapsed().as_millis() >= 200) {
                    last = Some(std::time::Instant::now());
                    let phase = if phase == "runtime" { "runtime" } else { "model" };
                    let p = LocalDownloadProgress {
                        model: model.clone(),
                        phase,
                        downloaded,
                        total,
                        done: false,
                        error: None,
                    };
                    let _ = handle.emit(DOWNLOAD_EVENT, p);
                }
            };
            let error = match ai.download(&model, &mut progress, &cancel) {
                Ok(()) => {
                    tracing::info!(%model, "local model downloaded");
                    if let Some(tasks) = use_for.filter(|t| !t.is_empty())
                        && let Err(e) = set_tasks(&handle.state::<AppState>(), &model, &tasks)
                    {
                        tracing::warn!(%e, "using the downloaded local model failed");
                    }
                    None
                }
                Err(_) if cancel.load(Ordering::SeqCst) => Some("Cancelled".to_owned()),
                Err(e) => Some(e.to_string()),
            };
            drop(slot);
            let p = LocalDownloadProgress {
                model,
                phase: "model",
                downloaded: 0,
                total: None,
                done: true,
                error,
            };
            let _ = handle.emit(DOWNLOAD_EVENT, p);
        })
        .map_err(CmdError::from)?;
    Ok(())
}

#[tauri::command]
pub fn local_model_cancel(m: State<'_, LocalModels>) -> CmdResult<()> {
    if let Some((_, c)) = lock(&m.download).as_ref() {
        c.store(true, Ordering::SeqCst);
    }
    Ok(())
}

/// Delete a model. Tasks that used it fall back to no AI (`none`) only when
/// it was their global provider; task overrides are cleared.
#[tauri::command]
pub async fn local_model_delete(app: AppHandle, model: String) -> CmdResult<LocalModelsDto> {
    tauri::async_runtime::spawn_blocking(move || -> Result<LocalModelsDto, String> {
        let m = app.state::<LocalModels>();
        if lock(&m.download).as_ref().is_some_and(|(id, _)| *id == model) {
            return Err("This model is downloading; cancel the download first".into());
        }
        m.ai.delete(&model).map_err(|e| e.to_string())?;
        let state = app.state::<AppState>();
        unset_model(&state, &model)?;
        Ok(dto(&state, &m))
    })
    .await
    .map_err(CmdError::from)?
    .map_err(CmdError::from)
}

/// Use a downloaded model for `tasks` (`cleanup`, `autocorrect`, `summary`;
/// all three = also the global provider).
#[tauri::command]
pub async fn local_model_use(app: AppHandle, model: String, tasks: Vec<String>) -> CmdResult<LocalModelsDto> {
    tauri::async_runtime::spawn_blocking(move || -> Result<LocalModelsDto, String> {
        let m = app.state::<LocalModels>();
        if !m.ai.is_installed(&model) {
            return Err(format!("Download '{model}' first"));
        }
        let state = app.state::<AppState>();
        set_tasks(&state, &model, &tasks)?;
        Ok(dto(&state, &m))
    })
    .await
    .map_err(CmdError::from)?
    .map_err(CmdError::from)
}

/// Models already on this computer (Dint's own, Ollama, LM Studio). Uses the
/// scan started at launch; `rescan` looks again (e.g. after starting Ollama).
#[tauri::command]
pub async fn local_models_found(app: AppHandle, rescan: Option<bool>) -> CmdResult<FoundModelsDto> {
    tauri::async_runtime::spawn_blocking(move || {
        let m = app.state::<LocalModels>();
        found(&m, rescan.unwrap_or(false))
    })
    .await
    .map_err(CmdError::from)
}

/// Fetch the top-models list from Hugging Face now (the Refresh button).
/// A failure is reported in `list.error`; the previous list stays.
#[tauri::command]
pub async fn local_models_refresh(app: AppHandle) -> CmdResult<LocalModelsDto> {
    tauri::async_runtime::spawn_blocking(move || {
        let m = app.state::<LocalModels>();
        // When the background refresh is running, it emits the event when done.
        if refresh(&m, true) {
            let _ = app.emit(LIST_EVENT, ());
        }
        // The ratings follow on their own thread; the page reloads when they are in.
        let handle = app.clone();
        let _ = std::thread::Builder::new().name("dint-model-ratings".into()).spawn(move || {
            let m = handle.state::<LocalModels>();
            if refresh_ratings(&m, true, dint_localai::ratings::DATASETS_SERVER) {
                let _ = handle.emit(LIST_EVENT, ());
            }
        });
        dto(&app.state::<AppState>(), &m)
    })
    .await
    .map_err(CmdError::from)
}

/// Use a model that is already on this computer for every AI task.
#[tauri::command]
pub async fn local_model_use_found(app: AppHandle, provider: String, model: String) -> CmdResult<()> {
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let state = app.state::<AppState>();
        if provider == PROVIDER_ID {
            let m = app.state::<LocalModels>();
            if !m.ai.is_installed(&model) {
                return Err(format!("Download '{model}' first"));
            }
            let all: Vec<String> = dint_ai::TASKS.iter().map(|t| (*t).to_owned()).collect();
            return set_tasks(&state, &model, &all);
        }
        use_external(&state, &provider, &model)
    })
    .await
    .map_err(CmdError::from)?
    .map_err(CmdError::from)
}

/// Make Ollama / LM Studio the provider for all tasks (no per-task overrides).
fn use_external(state: &AppState, provider: &str, model: &str) -> Result<(), String> {
    if !["ollama", "lmstudio"].contains(&provider) {
        return Err(format!("'{provider}' is not a local app"));
    }
    if model.trim().is_empty() {
        return Err("No model given".into());
    }
    let store = state.store();
    let mut s = dint_ai::AiSettings::load(&store);
    s.provider = provider.to_owned();
    // The scan only probes the default loopback ports, so use those.
    s.base_url.clear();
    s.model = model.to_owned();
    s.tasks.clear();
    s.save(&store)
}

/// Make `model` serve exactly `tasks` (unchecked tasks stop using it).
/// Only per-task choices change; the global provider becomes `dint-local`
/// when all tasks are chosen, or when no AI was set up at all and the first
/// model is used for everything. The providers are rebuilt before this
/// returns; the settings dispatcher then emits `ai-changed`.
fn set_tasks(state: &AppState, model: &str, tasks: &[String]) -> Result<(), String> {
    for t in tasks {
        if !dint_ai::TASKS.contains(&t.as_str()) {
            return Err(format!("unknown task '{t}'"));
        }
    }
    let store = state.store();
    let mut s = dint_ai::AiSettings::load(&store);
    let all = dint_ai::TASKS.iter().all(|t| tasks.iter().any(|x| x == t));
    if all {
        s.provider = PROVIDER_ID.to_owned();
        s.base_url.clear();
        s.model = model.to_owned();
    }
    let ours = (PROVIDER_ID.to_owned(), model.to_owned());
    for t in dint_ai::TASKS {
        let chosen = tasks.iter().any(|x| x == t);
        let follows_global = s.provider == PROVIDER_ID && s.model == model;
        let o = s.tasks.entry((*t).to_owned()).or_default();
        if chosen {
            *o = if follows_global {
                Default::default()
            } else {
                dint_ai::TaskOverride { provider: PROVIDER_ID.to_owned(), model: model.to_owned() }
            };
        } else if o.provider == PROVIDER_ID && o.model == model {
            o.provider.clear();
            o.model.clear();
        }
    }
    // Unchecked tasks that still reach this model through the global choice.
    for t in dint_ai::TASKS {
        if !tasks.iter().any(|x| x == t) && s.task_choice(t) == ours {
            s.tasks.insert(
                (*t).to_owned(),
                dint_ai::TaskOverride { provider: "none".to_owned(), model: String::new() },
            );
        }
    }
    s.tasks.retain(|_, o| *o != dint_ai::TaskOverride::default());
    s.save(&store)?;
    drop(store);
    // Rebuild the providers now: callers (the meeting AI buttons) run a task
    // right after this; the settings dispatcher would only catch up ~50 ms
    // later (it still emits `ai-changed`).
    crate::ai::refresh(state);
    Ok(())
}

/// Remove a deleted model from the settings.
fn unset_model(state: &AppState, model: &str) -> Result<(), String> {
    let store = state.store();
    let mut s = dint_ai::AiSettings::load(&store);
    let before = s.clone();
    s.tasks.retain(|_, o| !(o.provider == PROVIDER_ID && o.model == model));
    if s.provider == PROVIDER_ID && s.model == model {
        s.provider = "none".to_owned();
        s.model.clear();
    }
    if s == before {
        return Ok(());
    }
    s.save(&store)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> AppState {
        let dir = tempfile::tempdir().unwrap();
        let dirs = dint_store::DataDirs::at(dir.keep());
        let store = dint_store::Store::open_in_memory().unwrap();
        let plugins = crate::plugins::load(&dirs, &store);
        AppState::new(dirs, store, plugins)
    }

    fn settings(s: &AppState) -> dint_ai::AiSettings {
        dint_ai::AiSettings::load(&s.store())
    }

    #[test]
    fn concurrent_callers_share_one_scan_and_reuse_its_result() {
        use std::sync::atomic::AtomicUsize;
        let dir = tempfile::tempdir().unwrap();
        let m = LocalModels::new(Arc::new(LocalAi::new(dir.path().to_path_buf())));
        let scans = AtomicUsize::new(0);
        let scan = |_: &LocalModels| {
            scans.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(150));
            dint_localai::discover::Discovery::default()
        };
        std::thread::scope(|s| {
            let a = s.spawn(|| found_with(&m, false, scan));
            std::thread::sleep(std::time::Duration::from_millis(30));
            let b = s.spawn(|| found_with(&m, false, |_| unreachable!("second scan while one runs")));
            assert!(a.join().unwrap().found.is_empty());
            assert!(b.join().unwrap().found.is_empty());
        });
        assert_eq!(scans.load(Ordering::SeqCst), 1);
        found_with(&m, false, |_| unreachable!("cached"));
        found_with(&m, true, scan);
        assert_eq!(scans.load(Ordering::SeqCst), 2, "rescan looks again");
    }

    #[test]
    fn a_panicking_scan_does_not_block_later_scans() {
        let dir = tempfile::tempdir().unwrap();
        let m = LocalModels::new(Arc::new(LocalAi::new(dir.path().to_path_buf())));
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            found_with(&m, false, |_| panic!("boom"))
        }));
        assert!(r.is_err());
        let d = found_with(&m, false, |_| dint_localai::discover::Discovery::default());
        assert_eq!(d.best, None);
    }

    fn online_list(dir: &Path, ids: &[&str], recommended: &str) -> dint_localai::online::OnlineList {
        let mut l = dint_localai::online::OnlineList { fetched_at: 7, ram_gb: 128.0, ..Default::default() };
        for (i, id) in ids.iter().enumerate() {
            let base = dint_localai::find("qwen3.5-9b").unwrap();
            l.models.push(dint_localai::LocalModel {
                id: (*id).into(),
                file: format!("{id}-Q4_K_M.gguf"),
                url: format!(
                    "https://huggingface.co/unsloth/{id}-GGUF/resolve/{}/{id}-Q4_K_M.gguf",
                    "a".repeat(40)
                ),
                ..base
            });
            l.top.push((*id).into());
            l.downloads.insert((*id).into(), 1000 - i as u64);
        }
        l.recommended = Some(recommended.into());
        dint_localai::online::save(dir, &l).unwrap();
        l
    }

    #[test]
    fn the_list_refreshes_by_itself_only_when_stale_and_not_local_only() {
        let l = dint_localai::online::OnlineList { fetched_at: 1_000, ram_gb: 16.0, ..Default::default() };
        let day = dint_localai::online::MAX_AGE_SECS;
        assert!(should_auto_refresh(false, None, 1_000, 16.0), "nothing cached yet");
        assert!(!should_auto_refresh(false, Some(&l), 1_000 + day - 1, 16.0), "fresh");
        assert!(should_auto_refresh(false, Some(&l), 1_000 + day, 16.0), "a day old");
        assert!(should_auto_refresh(false, Some(&l), 1_000, 64.0), "more memory");
        // Local only: never by itself (the Refresh button still works).
        assert!(!should_auto_refresh(true, None, 1_000, 16.0));
        assert!(!should_auto_refresh(true, Some(&l), 1_000 + day, 16.0));
    }

    #[test]
    fn listed_models_carry_their_leaderboard_ratings() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = dint_localai::ratings::Ratings {
            fetched_at: 1,
            published: "2026-11-22".into(),
            ..Default::default()
        };
        let row = serde_json::json!({"model_name": "Qwen3.5-9B", "rating": 1400.0, "vote_count": 50.0});
        r.categories.insert("longer_query".into(), dint_localai::ratings::rank_rows(&[row]));
        dint_localai::ratings::save(dir.path(), &r).unwrap();
        let m = LocalModels::new(Arc::new(LocalAi::with_release(dir.path(), None)));
        let d = dto(&state(), &m);
        let q = d.models.iter().find(|x| x.id == "qwen3.5-9b").unwrap();
        assert_eq!(q.ratings.len(), 1);
        assert_eq!((q.ratings[0].task.as_str(), q.ratings[0].rank, q.ratings[0].of), ("summary", 1, 1));
        assert!(d.models.iter().filter(|x| x.id != "qwen3.5-9b").all(|x| x.ratings.is_empty()));
        let src = d.ratings.unwrap();
        assert_eq!(src.published, "2026-11-22");
        assert_eq!(src.categories.len(), 3);

        let empty =
            LocalModels::new(Arc::new(LocalAi::with_release(tempfile::tempdir().unwrap().path(), None)));
        assert!(dto(&state(), &empty).ratings.is_none());
    }

    #[test]
    fn the_background_check_fetches_list_and_ratings_separately() {
        let day = dint_localai::online::MAX_AGE_SECS;
        let l = dint_localai::online::OnlineList { fetched_at: 1_000, ram_gb: 16.0, ..Default::default() };
        let r = dint_localai::ratings::Ratings { fetched_at: 1_000, ..Default::default() };
        let plan = |lo, l, r, now| auto_refresh_plan(lo, l, r, now, 16.0);
        assert_eq!(plan(false, Some(&l), Some(&r), 1_000), RefreshPlan { list: false, ratings: false });
        assert_eq!(plan(false, Some(&l), None, 1_000), RefreshPlan { list: false, ratings: true });
        assert_eq!(plan(false, None, Some(&r), 1_000), RefreshPlan { list: true, ratings: false });
        assert_eq!(plan(false, Some(&l), Some(&r), 1_000 + day), RefreshPlan { list: true, ratings: true });
        // Local only: nothing by itself.
        assert_eq!(plan(true, None, None, 1_000 + day), RefreshPlan { list: false, ratings: false });
    }

    #[test]
    fn failing_ratings_leave_the_model_list_alone() {
        let dir = tempfile::tempdir().unwrap();
        let cached = online_list(dir.path(), &["top-1"], "top-1");
        let m = LocalModels::new(Arc::new(LocalAi::with_release(dir.path(), None)));
        let srv = dint_net::testing::MockServer::start(vec![dint_net::testing::Reply::new(500, "down")]);
        assert!(refresh_ratings(&m, true, &srv.base()));
        assert!(m.ai.ratings().is_none());
        assert_eq!(m.ai.online(), Some(cached));
        assert_eq!(lock(&m.refresh).error, None, "the list shows no error");
        assert!(!*lock(&m.ratings_running));
        let d = dto(&state(), &m);
        assert!(d.ratings.is_none());
        assert_eq!(d.models[0].id, "top-1");
        // A fetch already running is not started twice.
        *lock(&m.ratings_running) = true;
        let before = srv.requests().len();
        assert!(!refresh_ratings(&m, true, &srv.base()));
        assert_eq!(srv.requests().len(), before);
    }

    #[test]
    fn a_refresh_already_running_is_not_started_twice() {
        let dir = tempfile::tempdir().unwrap();
        let m = LocalModels::new(Arc::new(LocalAi::with_release(dir.path(), None)));
        lock(&m.refresh).running = true;
        assert!(!refresh(&m, true));
        assert!(lock(&m.refresh).running);
    }

    #[test]
    fn without_an_online_list_the_builtin_models_are_listed() {
        let dir = tempfile::tempdir().unwrap();
        let ai = LocalAi::with_release(dir.path(), None);
        let rows = listed(&ai, 8.0);
        assert_eq!(rows.len(), dint_localai::catalog().len());
        assert!(rows.iter().all(|r| r.rank.is_none()));
        let rec: Vec<_> = rows.iter().filter(|r| r.recommended).map(|r| r.model.id.as_str()).collect();
        assert_eq!(rec, vec![dint_localai::suggested_for_ram(8.0)]);
    }

    #[test]
    fn the_online_top_list_is_ranked_and_keeps_downloaded_models() {
        let dir = tempfile::tempdir().unwrap();
        let ids: Vec<String> = (1..=10).map(|i| format!("top-{i}")).collect();
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        online_list(dir.path(), &ids, "top-3");
        let ai = LocalAi::with_release(dir.path(), None);
        // A built-in model downloaded earlier, not in the top list.
        let old = dint_localai::find("gemma-3-1b").unwrap();
        std::fs::create_dir_all(ai.models_dir()).unwrap();
        std::fs::File::create(ai.model_path(&old)).unwrap().set_len(old.size_bytes).unwrap();

        let rows = listed(&ai, 128.0);
        let got: Vec<_> = rows.iter().map(|r| (r.model.id.as_str(), r.rank)).collect();
        let mut want: Vec<_> = ids.iter().enumerate().map(|(i, id)| (*id, Some(i as u32 + 1))).collect();
        want.push(("gemma-3-1b", None));
        assert_eq!(got, want);
        assert_eq!(rows.iter().filter(|r| r.recommended).count(), 1);
        assert!(rows[2].recommended);
        assert_eq!(rows[0].downloads, Some(1000));
        // Models from the list can be downloaded / used like built-in ones.
        assert!(ai.find("top-5").is_some());
        assert!(!ai.is_installed("top-5"));
        assert_eq!(suggested(&ai, 128.0), "top-3");
    }

    #[test]
    fn a_failed_refresh_keeps_the_cached_list() {
        let dir = tempfile::tempdir().unwrap();
        let cached = online_list(dir.path(), &["top-1"], "top-1");
        let ai = LocalAi::with_release(dir.path(), None);
        let srv = dint_net::testing::MockServer::start(vec![dint_net::testing::Reply::new(503, "down")]);
        assert!(ai.refresh_online(&srv.base(), 128.0, true).is_err());
        assert_eq!(ai.online(), Some(cached.clone()));
        // Fresh enough: no request at all.
        let before = srv.requests().len();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        dint_localai::online::save(
            dir.path(),
            &dint_localai::online::OnlineList { fetched_at: now, ..cached },
        )
        .unwrap();
        let ai = LocalAi::with_release(dir.path(), None);
        assert!(ai.refresh_online(&srv.base(), 128.0, false).is_ok());
        assert_eq!(srv.requests().len(), before);
    }

    /// A meeting AI button runs right after a download / "use": the summary
    /// task must already resolve to the new model then, not ~50 ms later
    /// when the settings dispatcher catches up.
    #[test]
    fn set_tasks_refreshes_the_providers_at_once() {
        // Like app start-up (`setup`): the local provider needs the global engine.
        dint_localai::set_global(Arc::new(LocalAi::new(tempfile::tempdir().unwrap().keep())));
        let s = state();
        assert!(s.ai.resolve("summary", &dint_ai::Overrides::default()).is_err());
        set_tasks(&s, "qwen3.5-2b", &["summary".into()]).unwrap();
        let r = s.ai.resolve("summary", &dint_ai::Overrides::default());
        let r = r.map(|r| (r.kind, r.model));
        assert_eq!(r, Ok((PROVIDER_ID.to_owned(), "qwen3.5-2b".to_owned())));
    }

    #[test]
    fn a_found_ollama_model_serves_every_task() {
        let s = state();
        set_tasks(&s, "gemma-3-4b", &["summary".into()]).unwrap();
        use_external(&s, "ollama", "llama3.2:latest").unwrap();
        let a = settings(&s);
        assert!(a.tasks.is_empty(), "{:?}", a.tasks);
        for t in dint_ai::TASKS {
            assert_eq!(a.task_choice(t), ("ollama".to_owned(), "llama3.2:latest".to_owned()));
        }
        assert!(use_external(&s, "openai", "gpt-4o").is_err());
        assert!(use_external(&s, "lmstudio", " ").is_err());
    }

    #[test]
    fn use_for_all_tasks_makes_it_the_default_provider() {
        let s = state();
        set_tasks(&s, "qwen3.5-2b", &["cleanup".into(), "autocorrect".into(), "summary".into()]).unwrap();
        let a = settings(&s);
        assert_eq!((a.provider.as_str(), a.model.as_str()), (PROVIDER_ID, "qwen3.5-2b"));
        assert!(a.tasks.is_empty(), "{:?}", a.tasks);
        for t in dint_ai::TASKS {
            assert_eq!(a.task_choice(t), (PROVIDER_ID.to_owned(), "qwen3.5-2b".to_owned()));
        }
    }

    #[test]
    fn use_for_one_task_keeps_the_cloud_default() {
        let s = state();
        {
            let store = s.store();
            let mut a = dint_ai::AiSettings::load(&store);
            a.provider = "openai".into();
            a.model = "gpt-4o-mini".into();
            a.save(&store).unwrap();
        }
        set_tasks(&s, "qwen3.5-9b", &["summary".into()]).unwrap();
        let a = settings(&s);
        assert_eq!(a.provider, "openai");
        assert_eq!(a.task_choice("summary"), (PROVIDER_ID.to_owned(), "qwen3.5-9b".to_owned()));
        assert_eq!(a.task_choice("cleanup"), ("openai".to_owned(), "gpt-4o-mini".to_owned()));
        assert!(set_tasks(&s, "qwen3.5-9b", &["translate".into()]).is_err());

        unset_model(&s, "qwen3.5-9b").unwrap();
        let a = settings(&s);
        assert_eq!(a.task_choice("summary"), ("openai".to_owned(), "gpt-4o-mini".to_owned()));
    }

    #[test]
    fn one_task_without_provider_only_sets_that_task() {
        let s = state();
        set_tasks(&s, "qwen3.5-9b", &["summary".into()]).unwrap();
        let a = settings(&s);
        assert_eq!(a.provider, "none");
        assert_eq!(a.task_choice("summary"), (PROVIDER_ID.to_owned(), "qwen3.5-9b".to_owned()));
        assert_eq!(a.task_choice("cleanup").0, "none");
        unset_model(&s, "qwen3.5-9b").unwrap();
        assert!(settings(&s).tasks.is_empty());
    }

    #[test]
    fn unchecking_a_task_stops_it_using_the_model() {
        let s = state();
        let all: Vec<String> = dint_ai::TASKS.iter().map(|t| t.to_string()).collect();
        set_tasks(&s, "qwen3.5-2b", &all).unwrap();
        // Model is global: unchecking cleanup turns AI off for cleanup only.
        set_tasks(&s, "qwen3.5-2b", &["autocorrect".into(), "summary".into()]).unwrap();
        let a = settings(&s);
        assert_eq!(a.task_choice("cleanup").0, "none");
        assert_eq!(a.task_choice("summary"), (PROVIDER_ID.to_owned(), "qwen3.5-2b".to_owned()));
        // Re-checking it brings it back to the global choice.
        set_tasks(&s, "qwen3.5-2b", &all).unwrap();
        assert!(settings(&s).tasks.is_empty());

        // Model as an override: unchecking removes the override.
        set_tasks(&s, "gemma-3-4b", &["summary".into()]).unwrap();
        assert_eq!(settings(&s).task_choice("summary").1, "gemma-3-4b");
        set_tasks(&s, "gemma-3-4b", &[]).unwrap();
        assert_eq!(settings(&s).task_choice("summary"), (PROVIDER_ID.to_owned(), "qwen3.5-2b".to_owned()));

        // Deleting the global model resets everything that used it.
        unset_model(&s, "qwen3.5-2b").unwrap();
        let a = settings(&s);
        assert_eq!(a.provider, "none");
        assert!(a.tasks.is_empty());
    }
}
