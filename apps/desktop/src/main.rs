//! Dint Voice desktop entry point (Tauri 2).
//!
//! Startup order: logging → data directories → store (migrate + crash
//! recovery) → plugins → Tauri application (window, commands, updater).
//!
//! The UI lives in `apps/desktop/ui` (React + Vite). Update checks run in
//! the UI through `@tauri-apps/plugin-updater`; see `commands::update_check_allowed`.

// No console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod dictation;
mod plugins;
mod state;

use anyhow::Context as _;
use dint_store::{DataDirs, Store};
use tauri::Manager as _;

use crate::state::AppState;

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,dint=debug,dint_voice=debug".into()),
        )
        .init();

    let dirs = DataDirs::from_env_or_platform().context("locating data directory")?;
    dirs.create_all().context("creating data directories")?;
    let store = Store::open(&dirs.database()).context("opening database")?;
    store.recover_interrupted()?;
    tracing::info!(data = %dirs.root().display(), version = env!("CARGO_PKG_VERSION"), "Dint Voice starting");

    let plugins = plugins::load(&dirs, &store);
    plugins.registry.emit(&dint_plugin::Event::AppStarted { version: env!("CARGO_PKG_VERSION").into() });
    let state = AppState::new(dirs, store, plugins);

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .manage(state)
        .manage(dictation::StatusCell::default())
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::list_dictations,
            commands::search,
            commands::delete_dictation,
            commands::list_meetings,
            commands::list_plugins,
            commands::set_plugin_enabled,
            commands::get_settings,
            commands::set_setting,
            dictation::dictation_status,
            dictation::start_dictation,
            dictation::stop_dictation,
            dictation::cancel_dictation,
            dictation::apply_dictation_settings,
            dictation::dictation_setup,
            dictation::request_accessibility,
            dictation::download_model,
            dictation::cancel_download,
        ])
        .setup(|app| {
            tracing::info!(update_check_allowed = commands::update_check_allowed(), "window starting");
            let runtime = dictation::Runtime::new(app.handle());
            runtime.apply(app.handle());
            app.manage(runtime);
            Ok(())
        })
        .build(tauri::generate_context!())
        .context("building Tauri application")?;

    app.run(|handle, event| {
        if let tauri::RunEvent::Exit = event {
            tracing::info!("Dint Voice quitting");
            if let Some(runtime) = handle.try_state::<dictation::Runtime>() {
                runtime.shutdown();
            }
            handle.state::<AppState>().registry_mut().shutdown();
        }
    });
    Ok(())
}
