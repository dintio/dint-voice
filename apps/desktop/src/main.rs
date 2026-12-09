//! Dint Voice desktop entry point (Tauri 2).
//!
//! Startup order: logging + crash hook → data directories → single-instance
//! lock (a second launch forwards its arguments and exits) → store (migrate
//! + crash recovery) → plugins → Tauri application.
//!
//! The Tauri layer is a thin adapter: all logic lives in the `dint-*`
//! host-service crates. Each module below owns one area and contributes its
//! own commands through [`invoke`], so modules stay independent.
//!
//! | Module | Area | Plan |
//! |---|---|---|
//! | `commands` | history, search, plugins, settings, app info | 02 |
//! | `dictation` | dictation runtime, shortcut, models | 06 |
//! | `windows` | overlay, main, settings, quick-action windows; placement | 05 |
//! | `tray` | tray icon and menu | 01 |
//! | `control` | single instance, CLI control socket, deep links | 01/03/04 |
//! | `lifecycle` | autostart, ordered shutdown, power | 01 |
//! | `ai` | LLM/STT providers, secrets, voice modes, AI cleanup | 06/08 |
//! | `ops` | notifications, diagnostics, system probe | 04 |
//! | `media` | playback (`dint-media://`), waveform, export, retention | 02/07 |
//! | `meetings` | meeting + screen recording, transcription, summaries | 07 |
//! | `sync` | upload queue / folder sync | 03 |

// No console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[macro_use]
mod macros;

mod ai;
mod commands;
mod control;
mod dictation;
mod lifecycle;
mod media;
mod meetings;
mod ops;
mod plugins;
mod state;
mod sync;
mod tray;
mod windows;

use anyhow::Context as _;
use dint_store::{DataDirs, Store};
use tauri::Manager as _;

use crate::state::AppState;

fn main() -> anyhow::Result<()> {
    let dirs = DataDirs::from_env_or_platform().context("locating data directory")?;
    dirs.create_all().context("creating data directories")?;
    let _log_guard = ops::init_logging(&dirs);

    // Single instance: a second launch forwards argv (deep links, CLI flags) and exits.
    let control_server = match control::acquire(&dirs)? {
        control::Acquired::Primary(server) => server,
        control::Acquired::Forwarded => return Ok(()),
    };

    let store = Store::open(&dirs.database()).context("opening database")?;
    store.recover_interrupted()?;
    tracing::info!(data = %dirs.root().display(), version = env!("CARGO_PKG_VERSION"), "Dint Voice starting");

    let plugins = plugins::load(&dirs, &store);
    plugins.registry.emit(&dint_plugin::Event::AppStarted { version: env!("CARGO_PKG_VERSION").into() });
    let state = AppState::new(dirs, store, plugins);

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_deep_link::init())
        .manage(state)
        .manage(dictation::StatusCell::default())
        .invoke_handler(invoke)
        .setup(move |app| {
            tracing::info!(update_check_allowed = commands::update_check_allowed(), "window starting");
            let handle = app.handle();
            ops::setup(handle)?;
            ai::setup(handle)?;
            let runtime = dictation::Runtime::new(handle);
            runtime.apply(handle);
            app.manage(runtime);
            windows::setup(handle)?;
            tray::setup(handle)?;
            media::setup(handle)?;
            meetings::setup(handle)?;
            sync::setup(handle)?;
            lifecycle::setup(handle)?;
            control::setup(handle, control_server)?;
            Ok(())
        })
        .on_window_event(windows::on_window_event)
        .register_uri_scheme_protocol(media::SCHEME, media::protocol)
        .build(tauri::generate_context!())
        .context("building Tauri application")?;

    app.run(|handle, event| match event {
        tauri::RunEvent::ExitRequested { api, code, .. } => lifecycle::on_exit_requested(handle, &api, code),
        tauri::RunEvent::Exit => {
            tracing::info!("Dint Voice quitting");
            lifecycle::shutdown(handle);
        }
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Reopen { .. } => windows::show_main(handle),
        _ => {}
    });
    Ok(())
}

/// Route a UI command to the module that owns it. Each module exposes a
/// `tauri::generate_handler!` closure that returns `false` for commands it
/// does not know, so the next module is tried.
fn invoke(invoke: tauri::ipc::Invoke) -> bool {
    type H = fn(tauri::ipc::Invoke) -> bool;
    // The invoke object is moved into the handler, so find the owner by name first.
    let name = invoke.message.command().to_owned();
    let owner: Option<H> = HANDLERS.iter().find(|(names, _)| names().contains(&name.as_str())).map(|(_, h)| *h);
    match owner {
        Some(h) => h(invoke),
        None => {
            tracing::warn!(command = %name, "unknown command");
            false
        }
    }
}

type Names = fn() -> &'static [&'static str];
type Handler = fn(tauri::ipc::Invoke) -> bool;

/// (command names, handler) per module.
const HANDLERS: &[(Names, Handler)] = &[
    (commands::COMMANDS, commands::handler),
    (dictation::COMMANDS, dictation::handler),
    (windows::COMMANDS, windows::handler),
    (tray::COMMANDS, tray::handler),
    (control::COMMANDS, control::handler),
    (lifecycle::COMMANDS, lifecycle::handler),
    (ai::COMMANDS, ai::handler),
    (ops::COMMANDS, ops::handler),
    (media::COMMANDS, media::handler),
    (meetings::COMMANDS, meetings::handler),
    (sync::COMMANDS, sync::handler),
];

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    #[test]
    fn command_names_are_unique() {
        let mut seen = HashSet::new();
        for (names, _) in super::HANDLERS {
            for n in names() {
                assert!(seen.insert(*n), "command {n} registered twice");
            }
        }
    }
}
