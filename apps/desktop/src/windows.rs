//! TODO(scaffold): overlay, main, settings and quick-action windows (plan 05).

use tauri::Manager as _;

use crate::dictation::DictationStatus;

pub fn setup(_app: &tauri::AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    Ok(())
}

pub fn on_window_event(_window: &tauri::Window, _event: &tauri::WindowEvent) {}

/// Called on every dictation status change (drives the recording overlay).
pub fn on_dictation_status(_app: &tauri::AppHandle, _status: &DictationStatus) {}

/// Show and focus the main window (tray click, dock reopen, second launch).
pub fn show_main(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Open the main window on a page, e.g. `"settings"` or `"meetings/<id>"`.
pub fn open_page(app: &tauri::AppHandle, page: &str) {
    use tauri::Emitter as _;
    show_main(app);
    let _ = app.emit_to("main", "navigate", page);
}

module_commands!();
