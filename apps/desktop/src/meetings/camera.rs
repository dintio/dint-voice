//! Camera recording (plan 07, E2): ffmpeg captures the webcam into a
//! fragmented MP4 (`dint_video::camera`), the microphone is recorded in
//! parallel by the same `RecordingSession` and muxed into the MP4 after stop,
//! exactly like screen recordings. Commands are exposed from `media.rs`.

use std::path::PathBuf;
use std::time::Duration;

use dint_capture::{FinishedRecording, RecordingSession};
use dint_core::{Id, RecordingClock as _, StopReason, TrackKind as CoreTrack};
use dint_recording::{
    ActiveKind, FailStage, Kind, KindAdapter, Phase, PostWork, PrepareCtx, Prepared, RecordingError,
};
use dint_store::{Recording, VideoContainer, VideoFile};
use dint_video::camera::{self, CameraBackend, CameraCapture, CameraDevice, CameraMonitor};
use dint_video::{CameraRecorder, CameraTrackWriter, Codec, Encoder as _, FfmpegEncoder};
use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter as _, Manager as _};

use super::super::{meter, relative_to, setting, video_dir, year_month};
use crate::state::AppState;

/// Event with a [`CameraStatusDto`] (about 5×/s while recording).
pub const STATUS_EVENT: &str = "camera-status";
/// Event after a camera recording was saved (`{ id }`).
pub const FINISHED_EVENT: &str = "camera-finished";
/// macOS privacy pane for the camera.
pub const PERMISSION_URL: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_Camera";
const FFMPEG_HINT: &str =
    "ffmpeg is required for camera recording. Install it with `brew install ffmpeg` and try again.";
const PERMISSION_MSG: &str = "E_CAMERA_PERMISSION: Dint Voice has no permission to use the camera. Allow it in System Settings → Privacy & Security → Camera.";

fn ffmpeg() -> Result<PathBuf, String> {
    dint_exec::find_on_path("ffmpeg").ok_or_else(|| FFMPEG_HINT.to_owned())
}

fn video_err(e: dint_video::VideoError) -> String {
    match e {
        dint_video::VideoError::CameraPermissionDenied => PERMISSION_MSG.into(),
        dint_video::VideoError::FfmpegNotFound(_) => FFMPEG_HINT.into(),
        other => format!("{other} ({})", other.code()),
    }
}

/// Cameras ffmpeg can open on this machine.
pub fn devices() -> Result<Vec<CameraDevice>, String> {
    camera::list_devices(&ffmpeg()?, CameraBackend::current()).map_err(video_err)
}

/// Encoder for the camera track: setting `video.encoder`, else the best H.264
/// encoder ffmpeg offers (hardware first).
fn choose_encoder(state: &AppState, program: &std::path::Path) -> String {
    if let Some(e) = setting::<String>(state, "video.encoder").filter(|e| !e.is_empty() && e != "auto") {
        return e;
    }
    FfmpegEncoder::new(program)
        .probe()
        .ok()
        .and_then(|c| c.choose(Codec::H264).map(str::to_owned))
        .unwrap_or_else(|| "libx264".into())
}

/// Start recording `device` at `fps` and `size` (`"1280x720"`); returns the recording id.
pub fn start(app: &AppHandle, device: &str, fps: Option<u32>, size: Option<&str>) -> Result<String, String> {
    if super::super::is_recording(app) {
        return Err("A meeting is recording; stop it first".into());
    }
    if super::is_busy(app) {
        return Err("A screen recording is running; stop it first".into());
    }
    let adapter = CameraAdapter {
        app: app.clone(),
        device: device.to_owned(),
        fps: fps.unwrap_or(30).clamp(5, 60),
        size: size.and_then(camera::parse_size).unwrap_or((1280, 720)),
    };
    let info =
        crate::recording::controller(app).start(Box::new(adapter)).map_err(crate::recording::message)?;
    tracing::info!(recording = %info.recording, device, "camera recording started");
    Ok(info.recording.uuid().to_string())
}

/// Builds a camera recording: ffmpeg writes the camera MP4, the session
/// records the microphone next to it.
struct CameraAdapter {
    app: AppHandle,
    device: String,
    fps: u32,
    size: (u32, u32),
}

impl KindAdapter for CameraAdapter {
    fn kind(&self) -> Kind {
        Kind::Camera
    }

    fn prepare(self: Box<Self>, ctx: &PrepareCtx) -> Result<Prepared, RecordingError> {
        let state = self.app.state::<AppState>();
        let program = ffmpeg()?;
        let (w, h) = self.size;
        let kbps = setting::<u32>(&state, "video.camera_bitrate_kbps").filter(|k| *k > 0).unwrap_or(2500);
        let dir = video_dir(&state).join(year_month(dint_core::now()));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let final_path = dir.join(format!("{}-camera.mp4", ctx.recording_id));
        let part = dint_capture::part_path(&final_path);
        let capture = CameraCapture::new(CameraBackend::current(), &self.device, &part)
            .fps(self.fps)
            .size(w, h)
            .bitrate_kbps(kbps)
            .encoder(choose_encoder(&state, &program));

        let mut cfg = ctx.session_config(dir);
        cfg.kind = dint_core::RecordingKind::Webcam;
        cfg.extra_bytes_per_sec = u64::from(kbps) * 1000 / 8;
        let mut session = RecordingSession::new(
            cfg,
            vec![super::super::mic_track(ctx.settings.mic_device.clone())],
            ctx.clock.clone(),
        )
        .map_err(|e| e.to_string())?;

        let mut recorder = CameraRecorder::spawn(&program, &capture).map_err(video_err)?;
        if let Err(e) = recorder.wait_started(Duration::from_secs(15)) {
            let _ = std::fs::remove_file(&part);
            return Err(video_err(e).into());
        }
        let video_t0_ns = ctx.clock.now_ns();
        let monitor = recorder.monitor();
        let writer = CameraTrackWriter::new(recorder, part.clone(), final_path, ctx.clock.clone());
        if let Err(e) = session.attach_writer(Box::new(writer), "io.dint.webcam-ffmpeg") {
            // The dropped writer killed ffmpeg.
            let _ = std::fs::remove_file(&part);
            return Err(e.to_string().into());
        }
        let active =
            ActiveCamera { app: self.app.clone(), recording: ctx.recording, monitor, capture, video_t0_ns };
        Ok(Prepared { session, active: Box::new(active) })
    }
}

/// The live camera recording.
struct ActiveCamera {
    app: AppHandle,
    recording: Id<Recording>,
    monitor: CameraMonitor,
    capture: CameraCapture,
    /// Recording clock when ffmpeg had written its first bytes (video t0).
    video_t0_ns: u64,
}

/// Live state for the UI.
#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CameraStatusDto {
    /// `idle`, `arming`, `recording`, `finalizing`, `processing`, …
    pub state: String,
    pub recording_id: Option<String>,
    pub elapsed_ms: u64,
    /// Microphone level 0..1.
    pub level: f32,
    pub bytes: u64,
    pub error: Option<String>,
}

fn phase_dto(state: &str, error: Option<&str>) -> Value {
    json(CameraStatusDto { state: state.into(), error: error.map(str::to_owned), ..Default::default() })
}

fn json(dto: CameraStatusDto) -> Value {
    serde_json::to_value(dto).unwrap_or_default()
}

impl ActiveKind for ActiveCamera {
    fn poll(&mut self, _s: &RecordingSession) -> Option<StopReason> {
        // ffmpeg died (camera unplugged, crash): save what was recorded.
        let e = self.monitor.exited()?;
        tracing::warn!("{e}");
        Some(StopReason::Error)
    }

    fn status(&self, s: &RecordingSession) -> Value {
        json(CameraStatusDto {
            state: s.state().as_str().into(),
            recording_id: Some(self.recording.to_string()),
            elapsed_ms: s.active_duration().as_millis() as u64,
            level: s.levels().first().map(|(_, l)| meter(l.rms_dbfs)).unwrap_or(0.0),
            bytes: self.monitor.bytes(),
            error: self.monitor.exited(),
        })
    }

    fn phase_status(&self, phase: Phase, error: Option<&str>) -> Value {
        phase_dto(phase.as_str(), error)
    }

    fn check_pause(&self) -> Result<(), String> {
        // ffmpeg keeps capturing while the microphone would pause, which
        // shifts audio against video after the mux.
        Err("Pausing a camera recording is not supported yet".into())
    }

    fn finish(self: Box<Self>, f: &FinishedRecording, t0_ns: Option<u64>) -> Result<PostWork, String> {
        let audio_offset_s = t0_ns.map_or(0.0, |t0| super::av_offset_s(self.video_t0_ns, t0));
        let video = f.tracks.iter().find(|t| t.kind == CoreTrack::Camera).cloned();
        let mic = f.tracks.iter().find(|t| t.kind == CoreTrack::Microphone).map(|t| t.path.clone());
        let video = video.ok_or("The camera track could not be saved")?;
        let ActiveCamera { app, recording: rid, capture, .. } = *self;
        Ok(Box::new(move || {
            if let Some(mic) = mic {
                match super::mux(&video.path, &mic, audio_offset_s) {
                    // The audio now lives in the MP4; the WAV has no DB row.
                    Ok(()) => {
                        let _ = std::fs::remove_file(&mic);
                    }
                    Err(e) => tracing::warn!("muxing microphone into camera video failed: {e}"),
                }
            }
            let state = app.state::<AppState>();
            let bytes = std::fs::metadata(&video.path).map(|m| m.len()).unwrap_or(video.bytes);
            let vf = VideoFile {
                id: Id::new(),
                recording: rid,
                relative_path: relative_to(state.dirs.root(), &video.path).unwrap_or_default(),
                container: VideoContainer::Mp4,
                codec: "h264".into(),
                encoder: capture.encoder.clone(),
                width: capture.width,
                height: capture.height,
                fps_num: capture.fps,
                fps_den: 1,
                duration_ms: video.duration_ms,
                bytes,
                sha256: dint_exec::sha256_file(&video.path).ok(),
                created_at: dint_core::now(),
            };
            if let Err(e) = state.store().insert_video_file(&vf) {
                tracing::warn!("saving camera video row: {e}");
            }
            let _ = app.emit(STATUS_EVENT, phase_dto("idle", None));
            let _ = app.emit(FINISHED_EVENT, serde_json::json!({ "id": rid.to_string() }));
            None
        }))
    }

    fn fail(self: Box<Self>, stage: FailStage, _code: &str, message: &str) {
        // Make sure ffmpeg is gone and nothing is left of the unfinished file.
        self.monitor.kill();
        if stage != FailStage::Stop {
            let _ = std::fs::remove_file(&self.capture.output);
        }
        if stage == FailStage::Arming {
            let _ = self.app.emit(
                FINISHED_EVENT,
                serde_json::json!({ "id": self.recording.to_string(), "error": message }),
            );
        }
    }
}

/// Current status (`idle` when nothing runs; never waits on a start).
pub fn status(app: &AppHandle) -> Value {
    match crate::recording::controller(app).status(Kind::Camera) {
        Ok(Some(v)) => v,
        Ok(None) => phase_dto("idle", None),
        Err(phase) => phase_dto(phase.as_str(), None),
    }
}

/// Stop the camera recording; the file is muxed and saved in the background.
pub fn stop(app: &AppHandle) -> Result<(), String> {
    crate::recording::controller(app)
        .stop(Some(Kind::Camera), StopReason::User)
        .map(|_| ())
        .map_err(crate::recording::message)
}

/// Stop a running camera recording at shutdown; no-op when idle.
pub fn stop_if_recording(app: &AppHandle) {
    if let Err(e) = crate::recording::controller(app).stop(Some(Kind::Camera), StopReason::Shutdown)
        && e.kind != dint_recording::ErrorKind::NotActive
    {
        tracing::warn!("stopping camera recording at shutdown: {e}");
    }
}

/// Open the macOS camera privacy pane.
pub fn open_permission(app: &AppHandle) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt as _;
    app.opener().open_url(PERMISSION_URL, None::<&str>).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_message_is_tagged_for_the_ui() {
        assert!(video_err(dint_video::VideoError::CameraPermissionDenied).starts_with("E_CAMERA_PERMISSION"));
        assert_eq!(video_err(dint_video::VideoError::FfmpegNotFound("x".into())), FFMPEG_HINT);
        assert!(PERMISSION_URL.ends_with("Privacy_Camera"));
    }
}
