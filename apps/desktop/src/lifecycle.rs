//! TODO(scaffold): autostart, ordered shutdown, power events.

use tauri::Manager as _;

pub fn setup(_app: &tauri::AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    Ok(())
}

pub fn on_exit_requested(_app: &tauri::AppHandle, _api: &tauri::ExitRequestApi, _code: Option<i32>) {}

/// Ordered shutdown on exit.
pub fn shutdown(app: &tauri::AppHandle) {
    if let Some(runtime) = app.try_state::<crate::dictation::Runtime>() {
        runtime.shutdown();
    }
    app.state::<crate::state::AppState>().registry_mut().shutdown();
}

module_commands!();
