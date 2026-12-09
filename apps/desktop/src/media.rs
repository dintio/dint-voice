//! TODO(scaffold): `dint-media://` playback protocol, waveform, export, retention.

use tauri::http::{Request, Response};

/// Custom protocol for audio/video playback (Range support).
pub const SCHEME: &str = "dint-media";

pub fn protocol(_ctx: tauri::UriSchemeContext<'_, tauri::Wry>, _req: Request<Vec<u8>>) -> Response<Vec<u8>> {
    Response::builder().status(404).body(Vec::new()).expect("static response")
}

pub fn setup(_app: &tauri::AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    Ok(())
}

module_commands!();
