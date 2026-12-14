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

module_commands!(local_models, local_model_download, local_model_cancel, local_model_delete, local_model_use);

/// Download progress of a local model (`phase`: `runtime` or `model`).
pub const DOWNLOAD_EVENT: &str = "local-model-download";

/// Shared local-AI state (managed by Tauri).
pub struct LocalModels {
    pub ai: Arc<LocalAi>,
    download: Mutex<Option<(String, Arc<AtomicBool>)>>,
    ram_gb: Mutex<Option<f64>>,
}

pub fn root(data: &Path) -> std::path::PathBuf {
    data.join("local-ai")
}

/// Runs before `ai::setup`, so the `dint-local` provider can be built.
pub fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let dir = root(app.state::<AppState>().dirs.root());
    let ai = Arc::new(LocalAi::new(dir));
    dint_localai::set_global(ai.clone());
    app.manage(LocalModels { ai, download: Mutex::new(None), ram_gb: Mutex::new(None) });
    Ok(())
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
    pub id: &'static str,
    pub name: &'static str,
    pub family: &'static str,
    pub description: &'static str,
    pub license: &'static str,
    pub size_bytes: u64,
    pub min_ram_gb: u32,
    pub context_tokens: u32,
    /// Tasks it is good at (`cleanup`, `autocorrect`, `summary`), best first.
    pub good_for: Vec<&'static str>,
    pub recommended: bool,
    pub installed: bool,
    /// Bytes of an interrupted download that will be resumed.
    pub partial_bytes: Option<u64>,
    /// Tasks currently set to this model.
    pub used_for: Vec<String>,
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
    pub suggested: &'static str,
    pub models_dir: String,
    /// Task → provider/model it uses now (`provider` empty = no AI).
    pub tasks: Vec<TaskUseDto>,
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
    LocalModelsDto {
        supported: ai.supported(),
        runtime_installed: ai.runtime_installed(),
        runtime_version: dint_localai::runtime::VERSION,
        runtime_size_bytes: ai.release().map(|r| r.archive_size).unwrap_or(0),
        running: ai.is_running(),
        models: dint_localai::catalog()
            .into_iter()
            .map(|c| LocalModelDto {
                used_for: tasks
                    .iter()
                    .filter(|t| t.provider == PROVIDER_ID && t.model == c.id)
                    .map(|t| t.task.to_owned())
                    .collect(),
                installed: ai.is_installed(c.id),
                partial_bytes: ai.partial_bytes(&c),
                recommended: c.id == dint_localai::recommended_id(),
                id: c.id,
                name: c.name,
                family: c.family,
                description: c.description,
                license: c.license,
                size_bytes: c.size_bytes,
                min_ram_gb: c.min_ram_gb,
                context_tokens: c.ctx,
                good_for: c.good_for.to_vec(),
            })
            .collect(),
        downloading: lock(&m.download).as_ref().map(|(id, _)| id.clone()),
        ram_gb: ram,
        suggested: dint_localai::suggested_for_ram(ram),
        models_dir: ai.models_dir().display().to_string(),
        tasks,
    }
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
    if dint_localai::find(&model).is_none() {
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

/// Make `model` serve exactly `tasks` (unchecked tasks stop using it).
/// Only per-task choices change; the global provider becomes `dint-local`
/// when all tasks are chosen, or when no AI was set up at all and the first
/// model is used for everything. Saving reaches the settings dispatcher,
/// which rebuilds the providers.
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
    s.save(&store)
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
