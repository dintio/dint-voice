//! TODO(scaffold): notifications, diagnostics, system probe (plan 04).

use dint_store::DataDirs;

use crate::dictation::DictationStatus;

/// Start file logging (redacted, rolling) and the crash hook.
pub fn init_logging(dirs: &DataDirs) -> dint_diag::DiagGuard {
    dint_diag::install_panic_hook(dirs.logs(), env!("CARGO_PKG_VERSION"));
    dint_diag::init(&dirs.logs(), dint_diag::LogConfig::default())
}

pub fn setup(_app: &tauri::AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    Ok(())
}

/// Show a notification through the policy (rate limits, privacy, quiet hours).
pub fn notify(_app: &tauri::AppHandle, _n: dint_notify::Notification) {}

/// Called on every dictation status change (error / corrected notifications).
pub fn on_dictation_status(_app: &tauri::AppHandle, _status: &DictationStatus) {}

module_commands!();
