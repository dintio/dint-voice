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
//! | `agents` | coding agents speak (`speak`, hooks), spoken replies | 09 |
//! | `settings_sync` | re-applies settings after any change (UI, sync, control) | 02 |

// No console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[macro_use]
mod macros;

mod agents;
mod ai;
mod commands;
#[cfg(test)]
mod contract;
mod control;
mod dictation;
mod lifecycle;
mod local_ai;
mod media;
mod meetings;
mod onboarding;
mod ops;
mod plugins;
mod recording;
mod settings_sync;
mod state;
mod sync;
mod tray;
mod windows;

use anyhow::Context as _;
use dint_store::{DataDirs, Store};
use tauri::Manager as _;

use crate::state::AppState;

fn main() -> anyhow::Result<()> {
    // Started by a coding agent's hook (`--agent-hook`): forward one line to the running app and exit.
    if let Some(code) = agents::hook_main() {
        std::process::exit(code);
    }
    let dirs = DataDirs::from_env_or_platform().context("locating data directory")?;
    dirs.create_all().context("creating data directories")?;
    let _log_guard = ops::init_logging(&dirs);

    // Single instance: a second launch forwards argv (deep links, CLI flags) and exits.
    let control_server = match control::acquire(&dirs)? {
        control::Acquired::Primary(server) => *server,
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
            local_ai::setup(handle)?;
            ai::setup(handle)?;
            let runtime = dictation::Runtime::new(handle);
            runtime.apply(handle);
            app.manage(runtime);
            windows::setup(handle)?;
            tray::setup(handle)?;
            recording::setup(handle)?;
            media::setup(handle)?;
            meetings::setup(handle)?;
            onboarding::setup(handle)?;
            local_ai::refresh_in_background(handle);
            sync::setup(handle)?;
            lifecycle::setup(handle)?;
            agents::setup(handle)?;
            control::setup(handle, control_server)?;
            settings_sync::setup(handle)?;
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
    let label = invoke.message.webview_ref().label().to_owned();
    if !window_may_call(&label, &name) {
        tracing::warn!(command = %name, window = %label, "command not allowed for this window");
        invoke.resolver.reject(format!("command {name} is not available in this window"));
        return true;
    }
    let owner: Option<H> =
        HANDLERS.iter().find(|(names, _)| names().contains(&name.as_str())).map(|(_, h)| *h);
    match owner {
        Some(h) => h(invoke),
        None => {
            tracing::warn!(command = %name, "unknown command");
            false
        }
    }
}

/// The overlay and quick-action windows are small, always-on-top surfaces;
/// they only get the commands their UI needs. Other windows get all commands.
const LIMITED_WINDOWS: &[(&str, &[&str])] = &[
    ("overlay", &["shell_settings", "overlay_view", "overlay_action", "dictation_status"]),
    ("region", &["region_done"]),
    (
        "quick",
        &["shell_settings", "show_quick", "hide_quick", "quick_state", "quick_action", "dictation_status"],
    ),
];

fn window_may_call(label: &str, command: &str) -> bool {
    match LIMITED_WINDOWS.iter().find(|(l, _)| *l == label) {
        Some((_, allowed)) => allowed.contains(&command) || command.starts_with("plugin:"),
        None => true,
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
    (onboarding::COMMANDS, onboarding::handler),
    (local_ai::COMMANDS, local_ai::handler),
    (agents::COMMANDS, agents::handler),
];

#[cfg(test)]
mod tests {
    #[test]
    fn limited_windows_only_get_their_commands() {
        assert!(super::window_may_call("main", "set_api_key"));
        assert!(super::window_may_call("overlay", "overlay_action"));
        assert!(!super::window_may_call("overlay", "set_api_key"));
        assert!(!super::window_may_call("quick", "diagnostics_bundle"));
        assert!(super::window_may_call("quick", "plugin:event|listen"));
    }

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
