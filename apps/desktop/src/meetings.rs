//! TODO(scaffold): meetings, screen recording, file transcription (plan 07).

use std::path::Path;

pub fn setup(_app: &tauri::AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    Ok(())
}

pub fn is_recording(_app: &tauri::AppHandle) -> bool {
    false
}

/// Start a meeting recording; returns the meeting id.
pub fn start_meeting(_app: &tauri::AppHandle) -> Result<String, String> {
    Err("Meeting recording is not available yet".into())
}

pub fn stop_meeting(_app: &tauri::AppHandle) -> Result<(), String> {
    Err("No meeting is recording".into())
}

pub fn pause_meeting(_app: &tauri::AppHandle, _paused: bool) -> Result<(), String> {
    Err("No meeting is recording".into())
}

/// Transcribe an audio file into a new meeting; returns the meeting id.
pub fn transcribe_file(_app: &tauri::AppHandle, _path: &Path, _language: Option<String>) -> Result<String, String> {
    Err("File transcription is not available yet".into())
}

/// Export a meeting or dictation as `md|txt|srt|vtt|json`; returns the text.
pub fn export(_app: &tauri::AppHandle, _id: &str, _format: &str) -> Result<String, String> {
    Err("Export is not available yet".into())
}

module_commands!();
