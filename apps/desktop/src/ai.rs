//! TODO(scaffold): AI providers, secrets, voice modes, AI cleanup (plan 06/08).

use dint_plugin::{CompletionRequest, CompletionResponse};

pub fn setup(_app: &tauri::AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    Ok(())
}

/// Run an LLM task (`"cleanup"`, `"autocorrect"`, `"summary"`) with the
/// provider and model the user configured for that task. `req.model` may be
/// empty: the configured model is used then.
pub fn complete(_app: &tauri::AppHandle, _task: &str, _req: CompletionRequest) -> Result<CompletionResponse, String> {
    Err("No AI provider configured".into())
}

module_commands!();
