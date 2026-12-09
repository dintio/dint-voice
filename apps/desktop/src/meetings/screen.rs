//! Screen recording (plan 07): ScreenCaptureKit source (macOS), ffmpeg
//! encoder via `VideoTrackWriter`, a parallel microphone track in the same
//! `RecordingSession`, muxed into the MP4 after stop.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dint_capture::{FinishedTrack, RecordingSession, SharedSession, Ticker, TrackWriter, spawn_ticker};
use dint_core::{
    Id, MonotonicClock, RecordingClock, RecordingState as CoreState, StopReason as CoreStop,
    TrackKind as CoreTrack,
};
use dint_store::{Recording, RecordingKind, RecordingState, StopReason, Store, VideoContainer, VideoFile};
use dint_video::{
    CaptureOptions, Codec, EncodeJob, Fps, Region, TargetKind, VideoSource, VideoStream, VideoTarget,
    VideoTrackWriter,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter as _, Manager as _, State};

use super::{DEVICE_ID, Meetings, iso, lock, meter, relative_to, setting, video_dir, year_month};
use crate::commands::{CmdError, CmdResult};
use crate::state::AppState;

#[path = "camera.rs"]
pub mod camera;

pub const SUPPORTED: bool = cfg!(target_os = "macos");
pub const STATUS_EVENT: &str = "screen-status";
pub const PERMISSION_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";
const FFMPEG_HINT: &str =
    "ffmpeg is required for screen recording. Install it with `brew install ffmpeg` and try again.";

pub(crate) struct ActiveScreen {
    recording: Id<Recording>,
    session: SharedSession,
    writer: Arc<Mutex<Option<VideoTrackWriter>>>,
    stream: Option<Box<dyn VideoStream>>,
    ticker: Option<Ticker>,
    stop_status: Arc<AtomicBool>,
    encoder: String,
    job: EncodeJob,
}

fn source(clock: Arc<dyn RecordingClock>) -> Result<Box<dyn VideoSource>, String> {
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(dint_video::SckSource::new(clock)))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = clock;
        Err("Screen recording is only available on macOS in this version.".into())
    }
}

fn video_err(e: dint_video::VideoError) -> String {
    match e {
        dint_video::VideoError::PermissionDenied => {
            "E_PERMISSION: Dint Voice has no permission to record the screen. Allow it in System Settings → Privacy & Security → Screen Recording.".into()
        }
        dint_video::VideoError::FfmpegNotFound(_) => FFMPEG_HINT.into(),
        other => format!("{other} ({})", other.code()),
    }
}

/// Upper bound for the output size from `video.max_resolution`.
pub fn max_size(setting: &str) -> Option<(u32, u32)> {
    match setting {
        "720p" => Some((1280, 720)),
        "1080p" => Some((1920, 1080)),
        "1440p" => Some((2560, 1440)),
        "2160p" | "4k" => Some((3840, 2160)),
        _ => None,
    }
}

/// Output size for a target and optional region (pure; tested).
pub fn output_size(
    target: &VideoTarget,
    region: Option<Region>,
    max: Option<(u32, u32)>,
) -> Result<(u32, u32), String> {
    let g = target.geometry.ok_or("target has no geometry")?;
    let (mut w, mut h) = g.pixel_size();
    if let Some(r) = region {
        let px = r.pixel_rect_on(&g, 16).map_err(|e| e.to_string())?;
        (w, h) = (px.width & !1, px.height & !1);
    }
    if let Some((mw, mh)) = max {
        (w, h) = dint_video::scale_to_fit(w, h, mw, mh);
    }
    if w < 2 || h < 2 {
        return Err("capture area is too small".into());
    }
    Ok((w, h))
}

/// Shares the writer between the session (sync/pause/finalize) and the host
/// (start timeline, pump).
struct SharedWriter(Arc<Mutex<Option<VideoTrackWriter>>>, PathBuf);

impl TrackWriter for SharedWriter {
    fn kind(&self) -> CoreTrack {
        CoreTrack::Screen
    }
    fn path(&self) -> &Path {
        &self.1
    }
    fn bytes_written(&self) -> u64 {
        lock(&self.0).as_ref().map_or(0, |w| w.bytes_written())
    }
    fn media_ns(&self) -> u64 {
        lock(&self.0).as_ref().map_or(0, |w| w.media_ns())
    }
    fn sync(&mut self) -> std::io::Result<()> {
        lock(&self.0).as_mut().map_or(Ok(()), |w| w.sync())
    }
    fn finalize(self: Box<Self>) -> std::io::Result<FinishedTrack> {
        let w =
            lock(&self.0).take().ok_or_else(|| std::io::Error::other("video writer already finalized"))?;
        Box::new(w).finalize()
    }
    fn pause(&mut self) {
        if let Some(w) = lock(&self.0).as_mut() {
            w.pause();
        }
    }
    fn resume(&mut self) {
        if let Some(w) = lock(&self.0).as_mut() {
            w.resume();
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetDto {
    pub id: String,
    pub kind: &'static str,
    pub name: String,
    pub app: Option<String>,
    pub width: u32,
    pub height: u32,
}

#[tauri::command]
pub async fn screen_targets() -> CmdResult<Vec<TargetDto>> {
    let src = source(Arc::new(MonotonicClock::new()))?;
    let targets = src.list_targets().map_err(video_err)?;
    Ok(targets
        .into_iter()
        .map(|t| {
            let (width, height) = t.geometry.map(|g| g.pixel_size()).unwrap_or((0, 0));
            TargetDto {
                id: t.id,
                kind: match t.kind {
                    TargetKind::Display => "display",
                    TargetKind::Window => "window",
                    TargetKind::Webcam => "webcam",
                },
                name: t.name,
                app: t.app,
                width,
                height,
            }
        })
        .collect())
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegionArg {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[tauri::command]
pub async fn screen_start(app: AppHandle, target_id: String, region: Option<RegionArg>) -> CmdResult<String> {
    start(&app, &target_id, region.map(|r| Region::new(r.x, r.y, r.width, r.height))).map_err(CmdError::from)
}

fn start(app: &AppHandle, target_id: &str, region: Option<Region>) -> Result<String, String> {
    let meetings = app.state::<Meetings>();
    if lock(&meetings.active).is_some() {
        return Err("A meeting is recording; stop it first".into());
    }
    if camera::is_recording() {
        return Err("A camera recording is running; stop it first".into());
    }
    let mut slot = lock(&meetings.screen);
    if slot.is_some() {
        return Err("A screen recording is already running".into());
    }
    let state = app.state::<AppState>();
    let clock: Arc<MonotonicClock> = Arc::new(MonotonicClock::new());
    let src = source(clock.clone())?;
    let target = src
        .list_targets()
        .map_err(video_err)?
        .into_iter()
        .find(|t| t.id == target_id)
        .ok_or("That screen or window is no longer available")?;
    let fps = setting::<u32>(&state, "video.fps").unwrap_or(30).clamp(5, 60);
    let max = max_size(&setting::<String>(&state, "video.max_resolution").unwrap_or_else(|| "1080p".into()));
    let (w, h) = output_size(&target, region, max)?;
    let codec = match setting::<String>(&state, "video.codec").as_deref() {
        Some("hevc") => Codec::Hevc,
        _ => Codec::H264,
    };
    let mut job = EncodeJob::new(w, h, Fps::new(fps)).codec(codec);
    if let Some(kbps) = setting::<u32>(&state, "video.bitrate_kbps").filter(|k| *k > 0) {
        job = job.bitrate_kbps(kbps);
    }
    if let Some(enc) = setting::<String>(&state, "video.encoder").filter(|e| !e.is_empty() && e != "auto") {
        job = job.encoder(enc);
    }
    let encoder = dint_video::FfmpegEncoder::from_path().map_err(|_| FFMPEG_HINT.to_owned())?;

    let now = dint_core::now();
    let rec = Recording::new(RecordingKind::Screen, DEVICE_ID);
    let rid = rec.id.uuid().to_string();
    let dir = video_dir(&state).join(year_month(now));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let final_path = dir.join(format!("{rid}-screen.mp4"));
    let writer = VideoTrackWriter::create(
        CoreTrack::Screen,
        &final_path,
        &job,
        &encoder,
        &dint_capture::real_files(),
        clock.clone(),
    )
    .map_err(video_err)?;
    let sink = writer.frame_sink();
    let part = dint_capture::part_path(&final_path);
    let writer = Arc::new(Mutex::new(Some(writer)));

    let (min_free, keep, lost, device) = {
        let s = state.store();
        (
            s.get(&dint_store::keys::RECORDING_MIN_FREE_MB_VIDEO).unwrap_or(500),
            s.get(&dint_store::keys::RECORDING_PAUSE_KEEP_SOURCES_S).unwrap_or(300),
            s.get(&dint_store::keys::RECORDING_ALL_SOURCES_LOST_S).unwrap_or(30),
            s.setting::<Option<String>>(super::MIC_DEVICE_KEY).ok().flatten().flatten(),
        )
    };
    let mut cfg = super::session_config(&rid, dir, super::lock_path(&state), min_free, keep, lost);
    cfg.kind = dint_core::RecordingKind::Screen;
    cfg.disk = dint_capture::DiskGuardConfig {
        min_free_bytes: min_free.max(100) * 1024 * 1024,
        ..dint_capture::DiskGuardConfig::video()
    };
    cfg.extra_bytes_per_sec = u64::from(job.bitrate_kbps.unwrap_or(6000)) * 1000 / 8;
    let mut session = RecordingSession::new(cfg, vec![super::mic_track(device)], clock.clone())
        .map_err(|e| e.to_string())?;
    session
        .attach_writer(Box::new(SharedWriter(writer.clone(), part)), "io.dint.screen-macos")
        .map_err(|e| e.to_string())?;
    let opts = CaptureOptions {
        fps: Fps::new(fps),
        show_cursor: setting::<bool>(&state, "video.show_cursor").unwrap_or(true),
        region,
        max_size: Some((w, h)),
        queue_depth: 5,
    };
    let stream = src.start(&target, &opts, sink).map_err(video_err)?;
    if let Err(e) = session.start() {
        let _ = stream.stop();
        return Err(format!("{e} ({})", e.code()));
    }
    {
        let s = state.store();
        if let Err(e) = s.start_recording(&rec) {
            let _ = session.cancel();
            let _ = stream.stop();
            return Err(format!("saving recording: {e}"));
        }
    }
    let session: SharedSession = Arc::new(Mutex::new(session));
    let ticker = spawn_ticker(session.clone(), Duration::from_millis(100)).map_err(|e| e.to_string())?;
    let stop_status = Arc::new(AtomicBool::new(false));
    spawn_status(app.clone(), rec.id, session.clone(), writer.clone(), stop_status.clone());
    let encoder_name = job.encoder.clone().unwrap_or_else(|| codec.as_str().to_owned());
    *slot = Some(ActiveScreen {
        recording: rec.id,
        session,
        writer,
        stream: Some(stream),
        ticker: Some(ticker),
        stop_status,
        encoder: encoder_name,
        job,
    });
    tracing::info!(recording = %rec.id, "screen recording started");
    Ok(rid)
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScreenStatusDto {
    pub state: String,
    pub recording_id: Option<String>,
    pub elapsed_ms: u64,
    pub level: f32,
    pub paused: bool,
    pub dropped_frames: u64,
    pub error: Option<String>,
}

fn status_of(
    id: Id<Recording>,
    session: &RecordingSession,
    writer: &Arc<Mutex<Option<VideoTrackWriter>>>,
) -> ScreenStatusDto {
    let stats = lock(writer).as_ref().map(|w| w.stats());
    ScreenStatusDto {
        state: session.state().as_str().into(),
        recording_id: Some(id.to_string()),
        elapsed_ms: session.active_duration().as_millis() as u64,
        level: session.levels().first().map(|(_, l)| meter(l.rms_dbfs)).unwrap_or(0.0),
        paused: session.state() == CoreState::Paused,
        dropped_frames: stats.as_ref().map_or(0, |s| s.dropped_frames),
        error: stats.and_then(|s| s.error),
    }
}

fn spawn_status(
    app: AppHandle,
    id: Id<Recording>,
    session: SharedSession,
    writer: Arc<Mutex<Option<VideoTrackWriter>>>,
    stop: Arc<AtomicBool>,
) {
    let _ = std::thread::Builder::new().name("dint-screen-status".into()).spawn(move || {
        let mut started = false;
        while !stop.load(Ordering::SeqCst) {
            let (dto, ended) = {
                let mut s = lock(&session);
                let _ = s.take_notices();
                if !started
                    && s.state() == CoreState::Recording
                    && let Some(t0) = s.manifest().t0_clock_ns
                    && let Some(w) = lock(&writer).as_mut()
                {
                    w.start(t0);
                    if let Err(e) = w.spawn_pump() {
                        tracing::warn!("video pump: {e}");
                    }
                    started = true;
                }
                (status_of(id, &s, &writer), s.finished().is_some())
            };
            let _ = app.emit(STATUS_EVENT, &dto);
            if ended {
                let _ = stop_screen(&app, CoreStop::Error);
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    });
}

#[tauri::command]
pub async fn screen_stop(app: AppHandle) -> CmdResult<()> {
    stop_screen(&app, CoreStop::User).map_err(CmdError::from)
}

/// Stop a running screen or camera recording (shutdown); no-op when idle.
pub fn stop_if_recording(app: &AppHandle) {
    camera::stop_if_recording(app);
    if app.try_state::<Meetings>().is_some_and(|m| lock(&m.screen).is_some())
        && let Err(e) = stop_screen(app, CoreStop::User)
    {
        tracing::warn!("stopping screen recording at shutdown: {e}");
    }
}

fn stop_screen(app: &AppHandle, reason: CoreStop) -> Result<(), String> {
    let meetings = app.state::<Meetings>();
    let Some(mut active) = lock(&meetings.screen).take() else {
        return Err("No screen recording is running".into());
    };
    active.stop_status.store(true, Ordering::SeqCst);
    if let Some(s) = active.stream.take()
        && let Err(e) = s.stop()
    {
        tracing::warn!("stopping screen capture: {e}");
    }
    let finished = {
        let mut s = lock(&active.session);
        match s.finished().cloned() {
            Some(f) => Ok(f),
            None => s.stop(reason),
        }
    };
    drop(active.ticker.take());
    let _ = app.emit(STATUS_EVENT, ScreenStatusDto { state: "processing".into(), ..Default::default() });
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
            return Err(e.to_string());
        }
    };
    let duration_ms = finished.duration.as_millis() as u64;
    let rec_state =
        if finished.state == CoreState::Done { RecordingState::Done } else { RecordingState::Failed };
    let _ = state.store().finish_recording(
        active.recording,
        rec_state,
        StopReason::parse(finished.stop_reason.as_str()),
        duration_ms,
        None,
    );
    let screen = finished.tracks.iter().find(|t| t.kind == CoreTrack::Screen).cloned();
    let mic = finished.tracks.iter().find(|t| t.kind == CoreTrack::Microphone).map(|t| t.path.clone());
    let Some(screen) = screen else { return Err("The screen track could not be saved".into()) };
    let root = state.dirs.root().to_path_buf();
    let (app2, rid, job, encoder) =
        (app.clone(), active.recording, active.job.clone(), active.encoder.clone());
    std::thread::spawn(move || {
        if let Some(mic) = mic
            && let Err(e) = mux(&screen.path, &mic)
        {
            tracing::warn!("muxing microphone into video failed: {e}");
        }
        let state = app2.state::<AppState>();
        let bytes = std::fs::metadata(&screen.path).map(|m| m.len()).unwrap_or(screen.bytes);
        let vf = VideoFile {
            id: Id::new(),
            recording: rid,
            relative_path: relative_to(&root, &screen.path).unwrap_or_default(),
            container: VideoContainer::Mp4,
            codec: job.codec.as_str().into(),
            encoder,
            width: job.width,
            height: job.height,
            fps_num: job.fps.num,
            fps_den: job.fps.den,
            duration_ms: screen.duration_ms,
            bytes,
            sha256: dint_exec::sha256_file(&screen.path).ok(),
            created_at: dint_core::now(),
        };
        if let Err(e) = state.store().insert_video_file(&vf) {
            tracing::warn!("saving video file row: {e}");
        }
        let _ = app2.emit(STATUS_EVENT, ScreenStatusDto { state: "idle".into(), ..Default::default() });
        let _ = app2.emit("screen-finished", serde_json::json!({ "id": rid.to_string() }));
    });
    Ok(())
}

/// ffmpeg arguments to add the microphone WAV as AAC audio (video copied).
pub fn mux_args(video: &Path, audio: &Path, out: &Path) -> Vec<OsString> {
    vec![
        "-hide_banner".into(),
        "-nostdin".into(),
        "-y".into(),
        "-i".into(),
        dint_exec::path_arg(video),
        "-i".into(),
        dint_exec::path_arg(audio),
        "-map".into(),
        "0:v:0".into(),
        "-map".into(),
        "1:a:0".into(),
        "-c:v".into(),
        "copy".into(),
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        "128k".into(),
        "-movflags".into(),
        "+faststart".into(),
        dint_exec::path_arg(out),
    ]
}

fn mux(video: &Path, audio: &Path) -> Result<(), String> {
    let reg = dint_exec::ToolRegistry::new();
    let tool = dint_exec::approve_from_path("ffmpeg", "ffmpeg", None).map_err(|_| FFMPEG_HINT.to_owned())?;
    let id = tool.id.clone();
    reg.register(tool).map_err(|e| e.to_string())?;
    let tmp = video.with_extension("mux.mp4");
    let r =
        super::transcribe::run_ffmpeg(&reg, &id, &mux_args(video, audio, &tmp), Duration::from_secs(3600));
    match r {
        Ok(()) => std::fs::rename(&tmp, video).map_err(|e| e.to_string()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

#[tauri::command]
pub async fn screen_pause(app: AppHandle, paused: bool) -> CmdResult<()> {
    let meetings = app.state::<Meetings>();
    let slot = lock(&meetings.screen);
    let a = slot.as_ref().ok_or_else(|| CmdError::from("No screen recording is running"))?;
    let mut s = lock(&a.session);
    let r = if paused { s.pause() } else { s.resume() };
    r.map_err(CmdError::from)
}

#[tauri::command]
pub fn screen_status(meetings: State<'_, Meetings>) -> ScreenStatusDto {
    let slot = lock(&meetings.screen);
    match slot.as_ref() {
        Some(a) => status_of(a.recording, &lock(&a.session), &a.writer),
        None => ScreenStatusDto { state: "idle".into(), ..Default::default() },
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingDto {
    pub id: String,
    /// `screen` or `camera`.
    pub kind: &'static str,
    pub started_at: String,
    pub duration_ms: u64,
    pub state: &'static str,
    pub recovered: bool,
    /// `video/<…>.mp4` for `dint-media://`.
    pub media_path: Option<String>,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    pub meeting_id: Option<String>,
}

fn meta_path(video: &Path) -> PathBuf {
    let name = video.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let meta = ["-screen.mp4", "-camera.mp4"]
        .iter()
        .find_map(|suffix| name.strip_suffix(suffix))
        .map_or_else(|| format!("{name}-meta.json"), |id| format!("{id}-meta.json"));
    video.with_file_name(meta)
}

fn linked_meeting(video: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(meta_path(video)).ok()?;
    serde_json::from_str::<serde_json::Value>(&raw).ok()?.get("meetingId")?.as_str().map(str::to_owned)
}

#[tauri::command]
pub async fn list_recordings(state: State<'_, AppState>) -> CmdResult<Vec<RecordingDto>> {
    let store = state.store();
    let root = state.dirs.root();
    let mut out = Vec::new();
    for r in store.recent_recordings(200)? {
        if !matches!(r.kind, RecordingKind::Screen | RecordingKind::ScreenCamera | RecordingKind::Camera) {
            continue;
        }
        let vf = store.video_files(r.id)?.into_iter().next();
        let path = vf.as_ref().map(|v| root.join(&v.relative_path)).filter(|p| p.is_file());
        if path.is_none() && !r.state.is_active() && vf.is_some() {
            continue; // files deleted (retention or by the user)
        }
        out.push(RecordingDto {
            id: r.id.to_string(),
            kind: if r.kind == RecordingKind::Camera { "camera" } else { "screen" },
            started_at: iso(r.started_at),
            duration_ms: r.duration_ms,
            state: r.state.as_str(),
            recovered: r.recovered,
            media_path: path.as_ref().and(vf.as_ref()).map(|v| v.relative_path.clone()),
            width: vf.as_ref().map_or(0, |v| v.width),
            height: vf.as_ref().map_or(0, |v| v.height),
            bytes: vf.as_ref().map_or(0, |v| v.bytes),
            meeting_id: path.as_deref().and_then(linked_meeting),
        });
    }
    Ok(out)
}

fn recording_paths(state: &AppState, id: &str) -> CmdResult<(PathBuf, PathBuf)> {
    let rid: Id<Recording> = id.parse().map_err(|_| CmdError::from("invalid recording id"))?;
    let vf = state
        .store()
        .video_files(rid)?
        .into_iter()
        .next()
        .ok_or_else(|| CmdError::from("recording has no video file"))?;
    let video = crate::media::scoped_path(state.dirs.root(), &vf.relative_path)?;
    let mic = video.with_file_name(format!("{}-microphone.wav", rid.uuid()));
    Ok((video, mic))
}

/// Transcribe a screen recording (its microphone track) into a meeting.
#[tauri::command]
pub async fn transcribe_recording(app: AppHandle, id: String) -> CmdResult<String> {
    let (video, mic) = recording_paths(&app.state::<AppState>(), &id)?;
    let src = if mic.is_file() { mic } else { video.clone() };
    let mid = super::transcribe_file(&app, &src, None)?;
    let _ = std::fs::write(meta_path(&video), serde_json::json!({ "meetingId": mid }).to_string());
    Ok(mid)
}

#[tauri::command]
pub async fn delete_recording_files(app: AppHandle, id: String) -> CmdResult<()> {
    let meetings = app.state::<Meetings>();
    if lock(&meetings.screen).as_ref().is_some_and(|a| a.recording.to_string() == id)
        || camera::active_id().is_some_and(|a| a == id)
    {
        return Err("Stop the recording before deleting it".into());
    }
    let (video, mic) = recording_paths(&app.state::<AppState>(), &id)?;
    for p in [&meta_path(&video), &mic, &video] {
        let _ = std::fs::remove_file(p);
    }
    Ok(())
}

#[tauri::command]
pub async fn open_screen_permission(app: AppHandle) -> CmdResult<()> {
    use tauri_plugin_opener::OpenerExt as _;
    app.opener().open_url(PERMISSION_URL, None::<&str>).map_err(CmdError::from)
}

// --- region picker ----------------------------------------------------------

/// Label of the region picker window.
pub const REGION_WINDOW: &str = "region";

/// Picker answer: rectangle in window points + the window's top-left corner
/// in global desktop points.
type PickAnswer = Option<(RegionArg, (f64, f64))>;

struct PendingPick {
    done: tauri::async_runtime::Sender<PickAnswer>,
    /// Where the window was asked to open (fallback when its real position is unknown).
    origin: (f64, f64),
}

static PENDING_PICK: Mutex<Option<PendingPick>> = Mutex::new(None);

/// A region chosen in the picker: display points (for `screen_start`) and
/// the matching pixels.
#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PickedRegionDto {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub pixel_width: u32,
    pub pixel_height: u32,
}

/// Convert the picker's rectangle (window points) to a region on the display (pure; tested).
pub fn picked_region(
    rect: &RegionArg,
    window_origin: (f64, f64),
    display: &dint_video::DisplayGeometry,
) -> Result<PickedRegionDto, String> {
    let p = dint_video::pick_to_display(
        Region::new(rect.x, rect.y, rect.width, rect.height),
        window_origin,
        display,
        16,
    )
    .map_err(|e| e.to_string())?;
    Ok(PickedRegionDto {
        x: p.region.x,
        y: p.region.y,
        width: p.region.width,
        height: p.region.height,
        pixel_width: p.pixels.width,
        pixel_height: p.pixels.height,
    })
}

fn finish_pick(answer: PickAnswer) {
    if let Some(p) = lock(&PENDING_PICK).take() {
        let _ = p.done.try_send(answer);
    }
}

/// Open the region picker over `display_id` (a `display:<n>` target id) and
/// wait, without blocking a thread, until the user confirms (`Some`) or
/// cancels (`None`).
pub async fn pick_region(app: AppHandle, display_id: String) -> Result<Option<PickedRegionDto>, String> {
    let src = source(Arc::new(MonotonicClock::new()))?;
    let target = src
        .list_targets()
        .map_err(video_err)?
        .into_iter()
        .find(|t| t.id == display_id && t.kind == TargetKind::Display)
        .ok_or("That screen is no longer available")?;
    let display = target.geometry.ok_or("screen has no geometry")?;
    // A previous picker still open: cancel it.
    finish_pick(None);
    if let Some(w) = app.get_webview_window(REGION_WINDOW) {
        let _ = w.destroy();
    }
    let (tx, mut rx) = tauri::async_runtime::channel(1);
    let origin = (display.origin_x, display.origin_y);
    *lock(&PENDING_PICK) = Some(PendingPick { done: tx, origin });
    // Query before the hash: the UI routes on the first hash segment.
    let url = format!("index.html?display={}#/region", urlencode(&display_id));
    let built = tauri::WebviewWindowBuilder::new(&app, REGION_WINDOW, tauri::WebviewUrl::App(url.into()))
        .title("Select region")
        .position(origin.0, origin.1)
        .inner_size(display.width_pt, display.height_pt)
        .transparent(true)
        .decorations(false)
        .shadow(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible_on_all_workspaces(true)
        .content_protected(true)
        .accept_first_mouse(true)
        .disable_drag_drop_handler()
        .focused(true)
        .build();
    let window = match built {
        Ok(w) => w,
        Err(e) => {
            finish_pick(None);
            return Err(format!("opening the region picker: {e}"));
        }
    };
    window.on_window_event(|e| {
        if matches!(e, tauri::WindowEvent::Destroyed) {
            finish_pick(None);
        }
    });
    let _ = window.set_focus();
    match rx.recv().await.flatten() {
        Some((rect, window_origin)) => picked_region(&rect, window_origin, &display).map(Some),
        None => Ok(None),
    }
}

/// Called by the picker window: resolve the pending pick and close the window.
pub fn region_done(app: &AppHandle, rect: Option<RegionArg>) {
    let window = app.get_webview_window(REGION_WINDOW);
    let requested = lock(&PENDING_PICK).as_ref().map(|p| p.origin);
    // The OS may have moved the window (menu bar, notch): use where it really is.
    let actual = window.as_ref().and_then(|w| {
        let pos = w.inner_position().ok()?;
        Some(pos.to_logical::<f64>(w.scale_factor().ok()?))
    });
    let origin = actual.map(|p| (p.x, p.y)).or(requested).unwrap_or((0.0, 0.0));
    finish_pick(rect.map(|r| (r, origin)));
    if let Some(w) = window {
        let _ = w.destroy();
    }
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Row for a video track repaired during crash recovery.
pub(crate) fn attach_recovered_video(store: &Store, rid: Id<Recording>, path: &Path, video_root: &Path) {
    if store.video_files(rid).is_ok_and(|v| !v.is_empty()) {
        return;
    }
    let root = video_root.parent().unwrap_or(video_root);
    let _ = store.insert_video_file(&VideoFile {
        id: Id::new(),
        recording: rid,
        relative_path: relative_to(root, path).unwrap_or_default(),
        container: VideoContainer::Mp4,
        codec: "h264".into(),
        encoder: "unknown".into(),
        width: 0,
        height: 0,
        fps_num: 30,
        fps_den: 1,
        duration_ms: 0,
        bytes: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
        sha256: None,
        created_at: dint_core::now(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use dint_video::DisplayGeometry;

    fn display() -> VideoTarget {
        VideoTarget {
            id: "display:1".into(),
            kind: TargetKind::Display,
            name: "Display 1".into(),
            geometry: Some(DisplayGeometry::new(1728.0, 1117.0, 2.0)),
            app: None,
        }
    }

    #[test]
    fn sizes() {
        assert_eq!(output_size(&display(), None, None).unwrap(), (3456, 2234));
        let (w, h) = output_size(&display(), None, max_size("1080p")).unwrap();
        assert!(w <= 1920 && h <= 1080 && w % 2 == 0 && h % 2 == 0);
        let (w, h) = output_size(&display(), Some(Region::new(0.0, 0.0, 400.0, 300.0)), None).unwrap();
        assert_eq!((w, h), (800, 600));
        assert_eq!(max_size("native"), None);
    }

    #[test]
    fn mux_copies_video_and_encodes_aac() {
        let args = mux_args(Path::new("/v/a-screen.mp4"), Path::new("-mic.wav"), Path::new("/v/out.mp4"));
        let s: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        let pos = |x: &str| s.iter().position(|a| a == x).unwrap();
        assert_eq!(s[pos("-c:v") + 1], "copy");
        assert_eq!(s[pos("-c:a") + 1], "aac");
        assert!(s.contains(&"./-mic.wav".to_owned()), "leading dash is neutralised: {s:?}");
        assert_eq!(s.last().unwrap(), "/v/out.mp4");
    }

    #[test]
    fn meta_sidecar_name() {
        assert_eq!(
            meta_path(Path::new("/v/2026/12/abc-screen.mp4")),
            PathBuf::from("/v/2026/12/abc-meta.json")
        );
        assert_eq!(
            meta_path(Path::new("/v/2026/12/abc-camera.mp4")),
            PathBuf::from("/v/2026/12/abc-meta.json")
        );
    }

    #[test]
    fn picker_rect_maps_to_display_with_offset_and_scale() {
        let d = DisplayGeometry::new(1440.0, 900.0, 2.0).with_origin(1728.0, 0.0);
        let r = RegionArg { x: 100.0, y: 50.0, width: 640.0, height: 360.0 };
        // Window opened 25 pt below the display top (menu bar).
        let p = picked_region(&r, (1728.0, 25.0), &d).unwrap();
        assert_eq!((p.x, p.y, p.width, p.height), (100.0, 75.0, 640.0, 360.0));
        assert_eq!((p.pixel_width, p.pixel_height), (1280, 720));
        let tiny = RegionArg { x: 0.0, y: 0.0, width: 3.0, height: 3.0 };
        assert!(picked_region(&tiny, (1728.0, 0.0), &d).is_err());
        assert_eq!(urlencode("display:1"), "display%3A1");
    }
}
