//! Autostart, ordered shutdown and keep-awake (plan 01 "Autostart",
//! "Process").
//!
//! - Closing the last window never quits the app (it lives in the tray);
//!   only an explicit quit ([`request_quit`]: tray, CLI, `quit_app`) does.
//! - On exit, a `dint_shell::lifecycle::ShutdownCoordinator` runs the
//!   participants in order: recordings (meeting/screen/camera, one
//!   controller, `StopReason::Shutdown`, bounded wait) → dictation runtime → plugins.
//! - While any recording runs, a `dint_shell::power` keep-awake assertion is held.

use dint_recording::ControlSnapshot;
use dint_shell::autostart::{AUTOSTART_ARG, Autostart, platform_autostart};
use dint_shell::lifecycle::{FnParticipant, ShutdownCoordinator, ShutdownReason, order};
use dint_shell::power::{CaffeinateKeepAwake, KeepAwake, KeepAwakeGuard};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Manager as _};

use crate::commands::{CmdError, CmdResult};
use crate::state::AppState;

/// Settings mirror of the OS login item (the OS is the source of truth).
pub const AUTOSTART_KEY: &str = "autostart.enabled";

pub struct Lifecycle {
    quitting: AtomicBool,
    coordinator: ShutdownCoordinator,
    keep_awake: Mutex<Option<KeepAwakeGuard>>,
}

/// True when this process was started at login (`--autostart`): tray only.
pub fn started_by_autostart() -> bool {
    std::env::args().any(|a| a == AUTOSTART_ARG)
}

pub fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let coordinator = ShutdownCoordinator::default();
    {
        let app = app.clone();
        coordinator.register(FnParticipant::new("control", order::REFUSE_NEW_WORK, move |_| {
            crate::control::shutdown(&app);
            Ok(())
        }));
    }
    {
        let app = app.clone();
        coordinator.register(FnParticipant::new("recording", order::RECORDING, move |_| {
            crate::recording::shutdown(&app);
            Ok(())
        }));
    }
    {
        let app = app.clone();
        coordinator.register(FnParticipant::new("dictation", order::ENGINE, move |_| {
            if let Some(runtime) = app.try_state::<crate::dictation::Runtime>() {
                runtime.shutdown();
            }
            Ok(())
        }));
    }
    {
        let app = app.clone();
        coordinator.register(FnParticipant::new("plugins", order::PLUGINS, move |_| {
            if let Some(state) = app.try_state::<AppState>() {
                state.registry_mut().shutdown();
            }
            Ok(())
        }));
    }
    app.manage(Lifecycle { quitting: AtomicBool::new(false), coordinator, keep_awake: Mutex::new(None) });

    // Mirror the real login-item state into settings (shown in Settings → General).
    let (enabled, _) = autostart_state();
    if let Some(state) = app.try_state::<AppState>() {
        let _ = state.store().set_setting(AUTOSTART_KEY, &enabled);
    }

    start_recording_watch(app);
    Ok(())
}

/// Keep-awake (any recording), the meeting overlay and the tray follow the
/// `RecordingControl` snapshot. Subscribers must return quickly, so a
/// dedicated thread applies the changes in order.
fn start_recording_watch(app: &AppHandle) {
    let Some(control) = app.try_state::<crate::recording::Control>() else { return };
    let (tx, rx) = std::sync::mpsc::channel::<ControlSnapshot>();
    let worker = app.clone();
    let spawned = std::thread::Builder::new().name("recording-watch".into()).spawn(move || {
        let backend = CaffeinateKeepAwake::new();
        let mut was = ControlSnapshot::default();
        for now in rx {
            let Some(lc) = worker.try_state::<Lifecycle>() else { continue };
            let (active, was_active) = (now.recording.is_some(), was.recording.is_some());
            if active != was_active {
                let mut guard = lc.keep_awake.lock().unwrap_or_else(|e| e.into_inner());
                *guard = None;
                if active {
                    match backend.acquire("Recording") {
                        Ok(g) => *guard = Some(g),
                        Err(e) => tracing::info!(%e, "keep-awake unavailable"),
                    }
                }
            }
            if now.meeting() != was.meeting() {
                crate::windows::on_meeting_state(&worker, now.meeting());
            } else if now.meeting() && now.paused != was.paused {
                crate::windows::on_meeting_paused(&worker, now.paused);
            }
            crate::tray::refresh(&worker);
            was = now;
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(%e, "cannot start the recording watch");
        return;
    }
    control.0.subscribe(move |snap| {
        let _ = tx.send(snap);
    });
    control.0.notify();
}

/// True once an explicit quit started.
pub fn is_quitting(app: &AppHandle) -> bool {
    app.try_state::<Lifecycle>().is_some_and(|l| l.quitting.load(Ordering::SeqCst))
}

/// Explicit quit (tray "Quit", CLI `quit`, `quit_app`): sets the flag, then exits.
pub fn request_quit(app: &AppHandle) {
    if let Some(l) = app.try_state::<Lifecycle>() {
        l.quitting.store(true, Ordering::SeqCst);
    }
    app.exit(0);
}

/// What to do with an exit request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitPolicy {
    /// Let the process exit.
    Allow,
    /// Keep running in the tray.
    Prevent,
}

/// `Some(code)` is an explicit `app.exit(code)` / restart. `None` comes from
/// the OS: either the last window closed, or a terminate request (Cmd+Q on
/// macOS, logout). The main/overlay/quick windows are hidden rather than
/// closed, so with windows still open a `None` request is a real quit.
pub fn exit_policy(code: Option<i32>, explicit_quit: bool, windows_open: bool) -> ExitPolicy {
    if explicit_quit || code.is_some() || windows_open { ExitPolicy::Allow } else { ExitPolicy::Prevent }
}

pub fn on_exit_requested(app: &AppHandle, api: &tauri::ExitRequestApi, code: Option<i32>) {
    use tauri::Manager as _;
    let windows_open = !app.webview_windows().is_empty();
    if exit_policy(code, is_quitting(app), windows_open) == ExitPolicy::Prevent {
        api.prevent_exit();
    } else if let Some(l) = app.try_state::<Lifecycle>() {
        l.quitting.store(true, Ordering::SeqCst);
    }
}

/// Ordered shutdown on exit.
pub fn shutdown(app: &AppHandle) {
    crate::windows::save_all(app);
    let Some(lc) = app.try_state::<Lifecycle>() else {
        // Setup did not run: fall back to the minimal sequence.
        if let Some(runtime) = app.try_state::<crate::dictation::Runtime>() {
            runtime.shutdown();
        }
        app.state::<AppState>().registry_mut().shutdown();
        return;
    };
    lc.quitting.store(true, Ordering::SeqCst);
    *lc.keep_awake.lock().unwrap_or_else(|e| e.into_inner()) = None;
    match lc.coordinator.exit(0, ShutdownReason::UserQuit) {
        Ok(report) if !report.is_clean() => tracing::warn!(?report, "shutdown was not clean"),
        Ok(_) => {}
        Err(e) => tracing::debug!(%e, "shutdown already ran"),
    }
}

fn autostart_backend() -> Option<&'static dyn Autostart> {
    static BACKEND: OnceLock<Option<Box<dyn Autostart>>> = OnceLock::new();
    BACKEND
        .get_or_init(|| {
            let exe = std::env::current_exe().ok()?;
            platform_autostart(exe).map_err(|e| tracing::info!(%e, "autostart unavailable")).ok()
        })
        .as_deref()
}

/// `(enabled, supported)` from the OS.
pub fn autostart_state() -> (bool, bool) {
    match autostart_backend() {
        Some(b) => match b.is_enabled() {
            Ok(on) => (on, true),
            Err(dint_shell::ShellError::Unsupported(_)) => (false, false),
            Err(e) => {
                tracing::warn!(%e, "reading autostart state failed");
                (false, true)
            }
        },
        None => (false, false),
    }
}

#[tauri::command]
async fn get_autostart() -> CmdResult<bool> {
    Ok(autostart_state().0)
}

#[tauri::command]
async fn set_autostart(app: AppHandle, enabled: bool) -> CmdResult<bool> {
    let backend =
        autostart_backend().ok_or_else(|| CmdError::from("Start at login is not supported here"))?;
    if enabled { backend.enable() } else { backend.disable() }.map_err(CmdError::from)?;
    let now = backend.is_enabled().map_err(CmdError::from)?;
    app.state::<AppState>().store().set_setting(AUTOSTART_KEY, &now)?;
    Ok(now)
}

#[tauri::command]
fn quit_app(app: AppHandle) {
    request_quit(&app);
}

module_commands!(get_autostart, set_autostart, quit_app);

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::Mutex as M;

    #[test]
    fn closing_the_last_window_keeps_running() {
        assert_eq!(exit_policy(None, false, false), ExitPolicy::Prevent);
        assert_eq!(exit_policy(None, false, true), ExitPolicy::Allow);
        assert_eq!(exit_policy(None, true, false), ExitPolicy::Allow);
        assert_eq!(exit_policy(Some(0), false, false), ExitPolicy::Allow);
        assert_eq!(exit_policy(Some(1), true, false), ExitPolicy::Allow);
    }

    #[test]
    fn participants_run_in_order() {
        let log = Arc::new(M::new(Vec::new()));
        let c = ShutdownCoordinator::default();
        for (name, ord) in
            [("plugins", order::PLUGINS), ("meeting", order::RECORDING), ("dictation", order::ENGINE)]
        {
            let log = log.clone();
            c.register(FnParticipant::new(name, ord, move |_| {
                log.lock().unwrap().push(name);
                Ok(())
            }));
        }
        let report = c.exit(0, ShutdownReason::UserQuit).unwrap();
        assert!(report.is_clean());
        assert_eq!(*log.lock().unwrap(), ["meeting", "dictation", "plugins"]);
        // A second exit is refused, so shutdown runs once.
        assert!(c.exit(0, ShutdownReason::UserQuit).is_err());
    }

    #[test]
    fn autostart_arg_matches_the_shell_crate() {
        assert_eq!(AUTOSTART_ARG, "--autostart");
    }
}
