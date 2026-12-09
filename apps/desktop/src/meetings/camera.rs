//! Camera recording (plan 07, E2): ffmpeg captures the webcam into a
//! fragmented MP4 (`dint_video::camera`), the microphone is recorded in
//! parallel by the same `RecordingSession` and muxed into the MP4 after stop,
//! exactly like screen recordings. Commands are exposed from `media.rs`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dint_capture::{RecordingSession, SharedSession, Ticker, spawn_ticker};
use dint_core::{Id, MonotonicClock, RecordingClock as _, StopReason as CoreStop, TrackKind as CoreTrack};
use dint_store::{Recording, RecordingKind, RecordingState, StopReason, VideoContainer, VideoFile};
use dint_video::camera::{self, CameraBackend, CameraCapture, CameraDevice, CameraMonitor};
use dint_video::{CameraRecorder, CameraTrackWriter, Codec, Encoder as _, FfmpegEncoder};
use serde::Serialize;
use tauri::{AppHandle, Emitter as _, Manager as _};

use super::super::{DEVICE_ID, FinishedPayload, lock, meter, relative_to, setting, video_dir, year_month};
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

struct ActiveCamera {
    recording: Id<Recording>,
    session: SharedSession,
    monitor: CameraMonitor,
    ticker: Option<Ticker>,
    stop_status: Arc<AtomicBool>,
    capture: CameraCapture,
    /// Recording clock when ffmpeg had written its first bytes (video t0).
    video_t0_ns: u64,
}

/// The camera slot. `Starting` reserves it while ffmpeg spawns and the
/// session arms, without holding the mutex across that slow work, so status
/// queries never wait on a start.
enum Slot {
    Starting,
    Active(Box<ActiveCamera>),
}

/// The running camera recording (one per app).
static ACTIVE: Mutex<Option<Slot>> = Mutex::new(None);

/// Clears a `Starting` reservation when `start` returns early.
struct Reservation;

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut slot = lock(&ACTIVE);
        if matches!(*slot, Some(Slot::Starting)) {
            *slot = None;
        }
    }
}

/// Take the running recording out of the slot (leaves a `Starting` marker alone).
fn take_active() -> Option<ActiveCamera> {
    let mut slot = lock(&ACTIVE);
    match slot.take() {
        Some(Slot::Active(a)) => Some(*a),
        other => {
            *slot = other;
            None
        }
    }
}

/// True while a camera recording runs or is starting.
pub fn is_recording() -> bool {
    lock(&ACTIVE).is_some()
}

/// Recording id of the running camera recording, if any.
pub fn active_id() -> Option<String> {
    match lock(&ACTIVE).as_ref() {
        Some(Slot::Active(a)) => Some(a.recording.to_string()),
        _ => None,
    }
}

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
    let reservation = {
        let mut slot = lock(&ACTIVE);
        if slot.is_some() {
            return Err("A camera recording is already running".into());
        }
        *slot = Some(Slot::Starting);
        Reservation
    };
    let state = app.state::<AppState>();
    let program = ffmpeg()?;
    let (w, h) = size.and_then(camera::parse_size).unwrap_or((1280, 720));
    let fps = fps.unwrap_or(30).clamp(5, 60);
    let kbps = setting::<u32>(&state, "video.camera_bitrate_kbps").filter(|k| *k > 0).unwrap_or(2500);

    let now = dint_core::now();
    let rec = Recording::new(RecordingKind::Camera, DEVICE_ID);
    let rid = rec.id.uuid().to_string();
    let dir = video_dir(&state).join(year_month(now));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let final_path = dir.join(format!("{rid}-camera.mp4"));
    let part = dint_capture::part_path(&final_path);
    let capture = CameraCapture::new(CameraBackend::current(), device, &part)
        .fps(fps)
        .size(w, h)
        .bitrate_kbps(kbps)
        .encoder(choose_encoder(&state, &program));

    let (min_free, keep, lost, mic) = {
        let s = state.store();
        (
            s.get(&dint_store::keys::RECORDING_MIN_FREE_MB_VIDEO).unwrap_or(500),
            s.get(&dint_store::keys::RECORDING_PAUSE_KEEP_SOURCES_S).unwrap_or(300),
            s.get(&dint_store::keys::RECORDING_ALL_SOURCES_LOST_S).unwrap_or(30),
            s.setting::<Option<String>>(super::super::MIC_DEVICE_KEY).ok().flatten().flatten(),
        )
    };
    let clock = Arc::new(MonotonicClock::new());
    let mut cfg =
        super::super::session_config(&rid, dir, super::super::lock_path(&state), min_free, keep, lost);
    cfg.kind = dint_core::RecordingKind::Webcam;
    cfg.disk = dint_capture::DiskGuardConfig {
        min_free_bytes: min_free.max(100) * 1024 * 1024,
        ..dint_capture::DiskGuardConfig::video()
    };
    cfg.extra_bytes_per_sec = u64::from(kbps) * 1000 / 8;
    let mut session = RecordingSession::new(cfg, vec![super::super::mic_track(mic)], clock.clone())
        .map_err(|e| e.to_string())?;

    let mut recorder = CameraRecorder::spawn(&program, &capture).map_err(video_err)?;
    if let Err(e) = recorder.wait_started(Duration::from_secs(15)) {
        let _ = std::fs::remove_file(&part);
        return Err(video_err(e));
    }
    let video_t0_ns = clock.now_ns();
    let monitor = recorder.monitor();
    session
        .attach_writer(
            Box::new(CameraTrackWriter::new(recorder, part.clone(), final_path, clock.clone())),
            "io.dint.webcam-ffmpeg",
        )
        .map_err(|e| e.to_string())?;
    if let Err(e) = session.start() {
        // Dropping the session drops the writer, which kills ffmpeg.
        drop(session);
        let _ = std::fs::remove_file(&part);
        return Err(format!("{e} ({})", e.code()));
    }
    if let Err(e) = state.store().start_recording(&rec) {
        let _ = session.stop(CoreStop::Error);
        return Err(format!("saving recording: {e}"));
    }
    let session: SharedSession = Arc::new(Mutex::new(session));
    let ticker = match spawn_ticker(session.clone(), Duration::from_millis(100)) {
        Ok(t) => t,
        Err(e) => {
            let _ = lock(&session).stop(CoreStop::Error);
            let _ = state.store().finish_recording(
                rec.id,
                RecordingState::Failed,
                Some(StopReason::Error),
                0,
                Some("E_TICKER"),
            );
            return Err(e.to_string());
        }
    };
    let stop_status = Arc::new(AtomicBool::new(false));
    *lock(&ACTIVE) = Some(Slot::Active(Box::new(ActiveCamera {
        recording: rec.id,
        session: session.clone(),
        monitor: monitor.clone(),
        ticker: Some(ticker),
        stop_status: stop_status.clone(),
        capture,
        video_t0_ns,
    })));
    drop(reservation);
    spawn_status(app.clone(), rec.id, session, monitor, stop_status);
    tracing::info!(recording = %rec.id, device, "camera recording started");
    Ok(rid)
}

/// Live state for the UI.
#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "CameraStatus")]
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

fn status_of(id: Id<Recording>, session: &RecordingSession, monitor: &CameraMonitor) -> CameraStatusDto {
    CameraStatusDto {
        state: session.state().as_str().into(),
        recording_id: Some(id.to_string()),
        elapsed_ms: session.active_duration().as_millis() as u64,
        level: session.levels().first().map(|(_, l)| meter(l.rms_dbfs)).unwrap_or(0.0),
        bytes: monitor.bytes(),
        error: monitor.exited(),
    }
}

/// Current status (`idle` when nothing runs).
pub fn status() -> CameraStatusDto {
    let (id, session, monitor) = match lock(&ACTIVE).as_ref() {
        Some(Slot::Active(a)) => (a.recording, a.session.clone(), a.monitor.clone()),
        Some(Slot::Starting) => return CameraStatusDto { state: "arming".into(), ..Default::default() },
        None => return CameraStatusDto { state: "idle".into(), ..Default::default() },
    };
    // The slot lock is released before taking the session lock.
    status_of(id, &lock(&session), &monitor)
}

fn spawn_status(
    app: AppHandle,
    id: Id<Recording>,
    session: SharedSession,
    monitor: CameraMonitor,
    stop: Arc<AtomicBool>,
) {
    let _ = std::thread::Builder::new().name("dint-camera-status".into()).spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            let (dto, end) = {
                let mut s = lock(&session);
                let _ = s.take_notices();
                (status_of(id, &s, &monitor), super::session_end(&s))
            };
            if let super::SessionEnd::Aborted { code, message } = end {
                abort_camera(&app, id, code, &message);
                break;
            }
            let died = dto.error.is_some();
            let _ = app.emit(STATUS_EVENT, &dto);
            if matches!(end, super::SessionEnd::Finished) || died {
                if let Some(e) = &dto.error {
                    tracing::warn!("{e}");
                }
                let _ = stop_camera(&app, CoreStop::Error);
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    });
}

/// The mic session went back to Idle/Failed without finishing (arming
/// failed): stop ffmpeg, release the slot, mark the recording failed and tell
/// the UI. Only acts while `id` is still the active recording.
fn abort_camera(app: &AppHandle, id: Id<Recording>, code: &str, message: &str) {
    let active = {
        let mut slot = lock(&ACTIVE);
        match slot.take() {
            Some(Slot::Active(a)) if a.recording == id => *a,
            other => {
                *slot = other;
                return;
            }
        }
    };
    let mut active = active;
    active.stop_status.store(true, Ordering::SeqCst);
    drop(active.ticker.take());
    // The session dropped its writers already; make sure ffmpeg is gone and
    // nothing is left of the unfinished file.
    active.monitor.kill();
    let part = active.capture.output.clone();
    let _ = std::fs::remove_file(&part);
    tracing::warn!(recording = %id, code, "camera recording aborted: {message}");
    let state = app.state::<AppState>();
    let _ =
        state.store().finish_recording(id, RecordingState::Failed, Some(StopReason::Error), 0, Some(code));
    let _ = app.emit(
        STATUS_EVENT,
        CameraStatusDto { state: "idle".into(), error: Some(message.to_owned()), ..Default::default() },
    );
    let _ = app.emit(FINISHED_EVENT, FinishedPayload::failed(id, message));
}

/// Stop the camera recording; the file is muxed and saved in the background.
pub fn stop(app: &AppHandle) -> Result<(), String> {
    stop_camera(app, CoreStop::User)
}

/// Stop a running camera recording at shutdown; no-op when idle.
pub fn stop_if_recording(app: &AppHandle) {
    if active_id().is_some()
        && let Err(e) = stop_camera(app, CoreStop::User)
    {
        tracing::warn!("stopping camera recording at shutdown: {e}");
    }
}

fn stop_camera(app: &AppHandle, reason: CoreStop) -> Result<(), String> {
    let Some(mut active) = take_active() else {
        return Err("No camera recording is running".into());
    };
    active.stop_status.store(true, Ordering::SeqCst);
    let (finished, mic_t0_ns) = {
        let mut s = lock(&active.session);
        let t0 = s.manifest().t0_clock_ns;
        let f = match s.finished().cloned() {
            Some(f) => Ok(f),
            None => s.stop(reason),
        };
        (f, t0)
    };
    let audio_offset_s = mic_t0_ns.map_or(0.0, |t0| super::av_offset_s(active.video_t0_ns, t0));
    drop(active.ticker.take());
    let _ = app.emit(STATUS_EVENT, CameraStatusDto { state: "processing".into(), ..Default::default() });
    let state = app.state::<AppState>();
    let finished = match finished {
        Ok(f) => f,
        Err(e) => {
            let _ = state.store().finish_recording(
                active.recording,
                RecordingState::Failed,
                Some(StopReason::Error),
                0,
                Some(e.code()),
            );
            let _ = app.emit(STATUS_EVENT, CameraStatusDto { state: "idle".into(), ..Default::default() });
            return Err(e.to_string());
        }
    };
    let duration_ms = finished.duration.as_millis() as u64;
    let rec_state = if finished.state == dint_core::RecordingState::Done {
        RecordingState::Done
    } else {
        RecordingState::Failed
    };
    let _ = state.store().finish_recording(
        active.recording,
        rec_state,
        StopReason::parse(finished.stop_reason.as_str()),
        duration_ms,
        None,
    );
    let video = finished.tracks.iter().find(|t| t.kind == CoreTrack::Camera).cloned();
    let mic = finished.tracks.iter().find(|t| t.kind == CoreTrack::Microphone).map(|t| t.path.clone());
    let Some(video) = video else {
        let _ = app.emit(STATUS_EVENT, CameraStatusDto { state: "idle".into(), ..Default::default() });
        return Err("The camera track could not be saved".into());
    };
    let root = state.dirs.root().to_path_buf();
    let (app2, rid, capture) = (app.clone(), active.recording, active.capture.clone());
    std::thread::spawn(move || {
        if let Some(mic) = mic {
            match super::mux(&video.path, &mic, audio_offset_s) {
                // The audio now lives in the MP4; the WAV has no DB row.
                Ok(()) => {
                    let _ = std::fs::remove_file(&mic);
                }
                Err(e) => tracing::warn!("muxing microphone into camera video failed: {e}"),
            }
        }
        let state = app2.state::<AppState>();
        let bytes = std::fs::metadata(&video.path).map(|m| m.len()).unwrap_or(video.bytes);
        let vf = VideoFile {
            id: Id::new(),
            recording: rid,
            relative_path: relative_to(&root, &video.path).unwrap_or_default(),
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
        let _ = app2.emit(STATUS_EVENT, CameraStatusDto { state: "idle".into(), ..Default::default() });
        let _ = app2.emit(FINISHED_EVENT, FinishedPayload::done(rid));
    });
    Ok(())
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
