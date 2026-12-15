//! Screen recording (plan 07): ScreenCaptureKit source (macOS), ffmpeg
//! encoder via `VideoTrackWriter`, a parallel microphone track in the same
//! `RecordingSession`, muxed into the MP4 after stop.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dint_capture::{FinishedRecording, RecordingSession};
use dint_core::{Id, MonotonicClock, RecordingClock, RecordingState as CoreState, TrackKind as CoreTrack};
use dint_recording::{
    ActiveKind, FailStage, Kind, KindAdapter, Phase, PostWork, PrepareCtx, Prepared, RecordingError,
};
use dint_store::{Recording, RecordingKind, Store, VideoContainer, VideoFile, keys};
use dint_video::{
    CaptureOptions, Codec, EncodeJob, Fps, Region, TargetKind, VideoSource, VideoStatsHandle, VideoStream,
    VideoTarget, VideoTrackWriter,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter as _, Manager as _, State};

use super::{FinishedPayload, iso, lock, meter, relative_to, setting, video_dir, year_month};
use crate::commands::{CmdError, CmdResult};
use crate::recording::StatusPayload;
use crate::state::AppState;

#[path = "camera.rs"]
pub mod camera;

pub const SUPPORTED: bool = cfg!(target_os = "macos");
pub const STATUS_EVENT: &str = "screen-status";
/// Emitted with a [`FinishedPayload`] when a screen recording ends.
pub const FINISHED_EVENT: &str = "screen-finished";
pub const PERMISSION_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";
const FFMPEG_HINT: &str =
    "ffmpeg is required for screen recording. Install it with `brew install ffmpeg` and try again.";

/// Audio offset for the mux in seconds (pure; tested): how much later the
/// microphone timeline (`mic_t0_ns`) started than the video
/// (`video_t0_ns`). Positive delays the audio, negative advances it.
pub(crate) fn av_offset_s(video_t0_ns: u64, mic_t0_ns: u64) -> f64 {
    (mic_t0_ns as i128 - video_t0_ns as i128) as f64 / 1e9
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

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "ScreenTarget")]
pub struct TargetDto {
    pub id: String,
    #[ts(type = "\"display\" | \"window\" | \"webcam\"")]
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
#[derive(ts_rs::TS)]
#[ts(rename = "Region")]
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
    let adapter = ScreenAdapter { app: app.clone(), target_id: target_id.to_owned(), region };
    crate::recording::control(app)
        .start_recording(Kind::Screen, |precheck| {
            let info = crate::recording::controller(app).start_with(Box::new(adapter), precheck)?;
            tracing::info!(recording = %info.recording, "screen recording started");
            Ok(info.recording.uuid().to_string())
        })
        .map_err(crate::recording::message)
}

/// Builds a screen recording: ScreenCaptureKit frames into a
/// `VideoTrackWriter` (started at the session t0 through
/// `TrackWriter::begin`) plus the microphone in the same session.
struct ScreenAdapter {
    app: AppHandle,
    target_id: String,
    region: Option<Region>,
}

impl KindAdapter<StatusPayload> for ScreenAdapter {
    fn kind(&self) -> Kind {
        Kind::Screen
    }

    fn prepare(self: Box<Self>, ctx: &PrepareCtx) -> Result<Prepared<StatusPayload>, RecordingError> {
        let state = self.app.state::<AppState>();
        let src = source(ctx.clock.clone())?;
        let target = src
            .list_targets()
            .map_err(video_err)?
            .into_iter()
            .find(|t| t.id == self.target_id)
            .ok_or("That screen or window is no longer available")?;
        let fps = setting(&state, &keys::VIDEO_FPS).clamp(5, 60);
        let max = max_size(&setting(&state, &keys::VIDEO_MAX_RESOLUTION));
        let (w, h) = output_size(&target, self.region, max)?;
        let codec = match setting(&state, &keys::VIDEO_CODEC).as_str() {
            "hevc" => Codec::Hevc,
            _ => Codec::H264,
        };
        let mut job = EncodeJob::new(w, h, Fps::new(fps)).codec(codec);
        if let Some(kbps) = setting(&state, &keys::VIDEO_BITRATE_KBPS).filter(|k| *k > 0) {
            job = job.bitrate_kbps(kbps);
        }
        let enc = setting(&state, &keys::VIDEO_ENCODER);
        if !enc.is_empty() && enc != "auto" {
            job = job.encoder(enc);
        }
        let encoder = dint_video::FfmpegEncoder::from_path().map_err(|_| FFMPEG_HINT.to_owned())?;

        let dir = video_dir(&state).join(year_month(dint_core::now()));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let final_path = dir.join(format!("{}-screen.mp4", ctx.recording_id));
        let writer = VideoTrackWriter::create(
            CoreTrack::Screen,
            &final_path,
            &job,
            &encoder,
            &dint_capture::real_files(),
            ctx.clock.clone(),
        )
        .map_err(video_err)?;
        let sink = writer.frame_sink();
        let stats = writer.stats_handle();

        let mut cfg = ctx.session_config(dir);
        cfg.kind = dint_core::RecordingKind::Screen;
        cfg.extra_bytes_per_sec = u64::from(job.bitrate_kbps.unwrap_or(6000)) * 1000 / 8;
        let mut session = RecordingSession::new(
            cfg,
            vec![super::mic_track(ctx.settings.mic_device.clone())],
            ctx.clock.clone(),
        )
        .map_err(|e| e.to_string())?;
        session.attach_writer(Box::new(writer), "io.dint.screen-macos").map_err(|e| e.to_string())?;
        let opts = CaptureOptions {
            fps: Fps::new(fps),
            show_cursor: setting(&state, &keys::VIDEO_SHOW_CURSOR),
            region: self.region,
            max_size: Some((w, h)),
            queue_depth: 5,
        };
        let stream = src.start(&target, &opts, sink).map_err(video_err)?;
        let encoder = job.encoder.clone().unwrap_or_else(|| codec.as_str().to_owned());
        let active = ActiveScreen {
            app: self.app.clone(),
            recording: ctx.recording,
            stats,
            stream: Some(stream),
            encoder,
            job,
        };
        Ok(Prepared { session, active: Box::new(active) })
    }
}

/// The live screen recording.
struct ActiveScreen {
    app: AppHandle,
    recording: Id<Recording>,
    stats: VideoStatsHandle,
    stream: Option<Box<dyn VideoStream>>,
    encoder: String,
    job: EncodeJob,
}

impl ActiveScreen {
    fn stop_stream(&mut self) {
        if let Some(s) = self.stream.take()
            && let Err(e) = s.stop()
        {
            tracing::warn!("stopping screen capture: {e}");
        }
    }
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "ScreenStatus")]
pub struct ScreenStatusDto {
    pub state: String,
    pub recording_id: Option<String>,
    pub elapsed_ms: u64,
    pub level: f32,
    pub paused: bool,
    pub dropped_frames: u64,
    pub error: Option<String>,
}

fn phase_dto(state: &str, error: Option<&str>) -> ScreenStatusDto {
    ScreenStatusDto { state: state.into(), error: error.map(str::to_owned), ..Default::default() }
}

fn json(dto: ScreenStatusDto) -> StatusPayload {
    StatusPayload::Screen(dto)
}

impl ActiveKind<StatusPayload> for ActiveScreen {
    fn status(&self, s: &RecordingSession) -> StatusPayload {
        let stats = self.stats.stats();
        json(ScreenStatusDto {
            state: s.state().as_str().into(),
            recording_id: Some(self.recording.to_string()),
            elapsed_ms: s.active_duration().as_millis() as u64,
            level: s.levels().first().map(|(_, l)| meter(l.rms_dbfs)).unwrap_or(0.0),
            paused: s.state() == CoreState::Paused,
            dropped_frames: stats.dropped_frames,
            error: stats.error,
        })
    }

    fn phase_status(&self, phase: Phase, error: Option<&str>) -> StatusPayload {
        json(phase_dto(phase.as_str(), error))
    }

    fn before_stop(&mut self) {
        self.stop_stream();
    }

    fn finish(
        mut self: Box<Self>,
        f: &FinishedRecording,
        _t0_ns: Option<u64>,
    ) -> Result<PostWork<StatusPayload>, String> {
        self.stop_stream();
        let screen = f.tracks.iter().find(|t| t.kind == CoreTrack::Screen).cloned();
        let mic = f.tracks.iter().find(|t| t.kind == CoreTrack::Microphone).map(|t| t.path.clone());
        let screen = screen.ok_or("The screen track could not be saved")?;
        let ActiveScreen { app, recording: rid, job, encoder, .. } = *self;
        Ok(Box::new(move || {
            let state = app.state::<AppState>();
            let vf = VideoFile {
                id: Id::new(),
                recording: rid,
                relative_path: relative_to(state.dirs.root(), &screen.path).unwrap_or_default(),
                container: VideoContainer::Mp4,
                codec: job.codec.as_str().into(),
                encoder,
                width: job.width,
                height: job.height,
                fps_num: job.fps.num,
                fps_den: job.fps.den,
                duration_ms: screen.duration_ms,
                bytes: screen.bytes,
                sha256: None,
                created_at: dint_core::now(),
            };
            // The video timeline starts at the session t0 (the pacer is
            // started with it), so microphone and screen share t0: no offset.
            let muxed = save_video(
                &state.store,
                vf,
                &screen.path,
                mic.map(|mic| {
                    let path = screen.path.clone();
                    move || mux(&path, &mic, 0.0)
                }),
            );
            if let Some(Err(e)) = muxed {
                tracing::warn!("muxing microphone into video failed: {e}");
            }
            let _ = app.emit(STATUS_EVENT, phase_dto("idle", None));
            let _ = app.emit(FINISHED_EVENT, FinishedPayload::done(rid));
            None
        }))
    }

    fn fail(mut self: Box<Self>, stage: FailStage, _code: &str, message: &str) {
        // The session dropped (or drops) the encoder; stop the capture.
        self.stop_stream();
        if stage == FailStage::Arming {
            let _ = self.app.emit(FINISHED_EVENT, FinishedPayload::failed(self.recording, message));
        }
    }
}

#[tauri::command]
pub async fn screen_stop(app: AppHandle) -> CmdResult<()> {
    crate::recording::control(&app)
        .stop(Some(Kind::Screen))
        .map_err(|e| CmdError::from(crate::recording::message(e)))
}

/// Offsets below this are treated as zero (no `-itsoffset`).
const MIN_AV_OFFSET_S: f64 = 0.001;

/// ffmpeg arguments to add the microphone WAV as AAC audio (video copied).
/// `audio_offset_s` shifts the audio input (`-itsoffset`): positive when the
/// microphone started after the video, negative when it started before.
pub fn mux_args(video: &Path, audio: &Path, out: &Path, audio_offset_s: f64) -> Vec<OsString> {
    let mut a: Vec<OsString> =
        vec!["-hide_banner".into(), "-nostdin".into(), "-y".into(), "-i".into(), dint_exec::path_arg(video)];
    if audio_offset_s.is_finite() && audio_offset_s.abs() >= MIN_AV_OFFSET_S {
        a.push("-itsoffset".into());
        a.push(format!("{audio_offset_s:.3}").into());
    }
    a.extend([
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
    ]);
    a
}

/// Temp output of [`mux`] next to `video` (removed on failure, swept at start-up).
pub(crate) fn mux_temp(video: &Path) -> PathBuf {
    video.with_extension("mux.mp4")
}

pub(crate) fn mux(video: &Path, audio: &Path, audio_offset_s: f64) -> Result<(), String> {
    let reg = dint_exec::ToolRegistry::new();
    let tool = dint_exec::approve_from_path("ffmpeg", "ffmpeg", None).map_err(|_| FFMPEG_HINT.to_owned())?;
    let id = tool.id.clone();
    reg.register(tool).map_err(|e| e.to_string())?;
    let tmp = mux_temp(video);
    let r = dint_meetings::transcribe::run_ffmpeg(
        &reg,
        &id,
        &mux_args(video, audio, &tmp, audio_offset_s),
        Duration::from_secs(3600),
    )
    .and_then(|()| std::fs::rename(&tmp, video).map_err(|e| e.to_string()));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// Save a finished video: insert its `video_files` row first (pointing at
/// the playable fragmented MP4), then run `mux` (adds the microphone in
/// place), then update size and hash. A mux that is interrupted (quit,
/// crash) or fails still leaves a usable row. Returns the mux result, if a
/// mux ran. The store lock is never held across the mux.
pub(crate) fn save_video(
    store: &Mutex<Store>,
    mut vf: VideoFile,
    path: &Path,
    mux: Option<impl FnOnce() -> Result<(), String>>,
) -> Option<Result<(), String>> {
    vf.bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(vf.bytes);
    vf.sha256 = None;
    let (id, duration_ms) = (vf.id, vf.duration_ms);
    let inserted = match lock(store).insert_video_file(&vf) {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!("saving video file row: {e}");
            false
        }
    };
    let muxed = mux.map(|m| m());
    if inserted {
        let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(vf.bytes);
        match dint_exec::sha256_file(path) {
            Ok(sha) => {
                if let Err(e) = lock(store).finalize_video_file(id, duration_ms, bytes, &sha) {
                    tracing::warn!("updating video file row: {e}");
                }
            }
            Err(e) => tracing::warn!("hashing video file: {e}"),
        }
    }
    muxed
}

/// Remove `*.mux.mp4` leftovers of muxes interrupted by a quit or crash
/// (the video rows point at the original files).
pub(crate) fn sweep_mux_temps(dir: &Path, depth: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let path = e.path();
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            if depth > 0 {
                sweep_mux_temps(&path, depth - 1);
            }
        } else if path.to_string_lossy().ends_with(".mux.mp4") {
            tracing::info!(path = %path.display(), "removing an interrupted mux");
            let _ = std::fs::remove_file(&path);
        }
    }
}

#[tauri::command]
pub async fn screen_pause(app: AppHandle, paused: bool) -> CmdResult<()> {
    crate::recording::control(&app)
        .pause(Some(Kind::Screen), paused)
        .map_err(|e| CmdError::from(crate::recording::message(e)))
}

/// Async so it never runs on the main thread; never waits on a start.
#[tauri::command]
pub async fn screen_status(app: AppHandle) -> CmdResult<ScreenStatusDto> {
    Ok(match crate::recording::controller(&app).status(Kind::Screen) {
        Ok(Some(v)) => v.screen().unwrap_or_else(|| phase_dto("idle", None)),
        Ok(None) => phase_dto("idle", None),
        Err(phase) => phase_dto(phase.as_str(), None),
    })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "ScreenRecording")]
pub struct RecordingDto {
    pub id: String,
    /// `screen` or `camera`.
    #[ts(type = "\"screen\" | \"camera\"")]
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
    if crate::recording::is_active_recording(&app, &id) {
        return Err("Stop the recording before deleting it".into());
    }
    let (video, mic) = recording_paths(&app.state::<AppState>(), &id)?;
    for p in [&meta_path(&video), &mic, &video] {
        let _ = std::fs::remove_file(p);
    }
    crate::share::forget_all(&app);
    Ok(())
}

/// File name offered when saving or sharing a recording (pure; tested):
/// `Screen recording 2026-12-15 08.15.mp4`. `stamp` is local time.
pub(crate) fn export_file_name(kind: RecordingKind, stamp: &str, ext: &str) -> String {
    let what = if kind == RecordingKind::Camera { "Camera recording" } else { "Screen recording" };
    format!("{what} {stamp}.{}", if ext.is_empty() { "mp4" } else { ext })
}

/// The finished video of a recording, for saving or sharing: path, file
/// name and extension.
fn finished_video(app: &AppHandle, id: &str) -> CmdResult<(PathBuf, String, String)> {
    if crate::recording::is_active_recording(app, id) {
        return Err("Stop the recording first".into());
    }
    // The microphone is muxed into the video after stop (temp file renamed
    // over it): until that is done the file has no sound or is replaced.
    if crate::recording::controller(app).pending_posts() > 0 {
        return Err("The recording is still being saved. Try again in a moment.".into());
    }
    let state = app.state::<AppState>();
    let (video, _) = recording_paths(&state, id)?;
    if !video.is_file() {
        return Err("The video file of this recording is gone".into());
    }
    let rid: Id<Recording> = id.parse().map_err(|_| CmdError::from("invalid recording id"))?;
    let rec = state.store().recording(rid)?.ok_or_else(|| CmdError::from("recording not found"))?;
    let ext = video.extension().and_then(|e| e.to_str()).unwrap_or("mp4").to_owned();
    let name = export_file_name(rec.kind, &crate::share::local_stamp(rec.started_at), &ext);
    Ok((video, name, ext))
}

/// Save a copy of the recording's video via a native save dialog; returns
/// the saved path (`None` = cancelled).
#[tauri::command]
pub async fn save_recording(app: AppHandle, id: String) -> CmdResult<Option<String>> {
    let (video, name, ext) = finished_video(&app, &id)?;
    crate::share::save_copy(&app, "Save recording", video, name, &ext).await
}

/// Open the macOS share sheet (AirDrop, Mail, Messages, …) for the video,
/// under a readable file name.
#[tauri::command]
pub async fn share_recording(
    app: AppHandle,
    window: tauri::WebviewWindow,
    id: String,
    anchor: crate::share::AnchorArg,
) -> CmdResult<()> {
    let (video, name, _) = finished_video(&app, &id)?;
    let a = app.clone();
    let staged = tauri::async_runtime::spawn_blocking(move || crate::share::stage_file(&a, &video, &name))
        .await
        .map_err(CmdError::from)??;
    crate::share::show(window, vec![crate::share::ShareItem::File(staged)], anchor).await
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
    /// Generation of this pick (see [`PICK_GENERATION`]).
    id: u64,
    done: tauri::async_runtime::Sender<PickAnswer>,
    /// Where the window was asked to open (fallback when its real position is unknown).
    origin: (f64, f64),
}

static PENDING_PICK: Mutex<Option<PendingPick>> = Mutex::new(None);

/// Bumped for every `pick_region`, so the `Destroyed` event of an older
/// picker window never cancels a newer pick.
static PICK_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Generation of the picker window currently open (set when it is built).
static PICK_WINDOW_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A region chosen in the picker: display points (for `screen_start`) and
/// the matching pixels.
#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "PickedRegion")]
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

/// Resolve the pending pick; with `only = Some(id)` only if it is that
/// generation (pure apart from the global; tested).
fn finish_pick_if(only: Option<u64>, answer: PickAnswer) -> bool {
    let mut slot = lock(&PENDING_PICK);
    if slot.as_ref().is_none_or(|p| only.is_some_and(|id| id != p.id)) {
        return false;
    }
    let p = slot.take().expect("checked above");
    let _ = p.done.try_send(answer);
    true
}

fn finish_pick(answer: PickAnswer) {
    finish_pick_if(None, answer);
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
    let generation = PICK_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    *lock(&PENDING_PICK) = Some(PendingPick { id: generation, done: tx, origin });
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
            finish_pick_if(Some(generation), None);
            return Err(format!("opening the region picker: {e}"));
        }
    };
    PICK_WINDOW_GENERATION.store(generation, Ordering::SeqCst);
    window.on_window_event(move |e| {
        if matches!(e, tauri::WindowEvent::Destroyed) {
            finish_pick_if(Some(generation), None);
        }
    });
    crate::windows::make_overlay_panel(&window);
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
    // Only the pick whose window is open now (a stale window cannot answer a newer pick).
    finish_pick_if(Some(PICK_WINDOW_GENERATION.load(Ordering::SeqCst)), rect.map(|r| (r, origin)));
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

/// Microphone WAV recorded next to a camera video (`<id>-camera.mp4` →
/// `<id>-microphone.wav`; pure; tested).
fn camera_mic_path(video: &Path) -> Option<PathBuf> {
    let name = video.file_name()?.to_str()?;
    let id = name.strip_suffix("-camera.mp4")?;
    Some(video.with_file_name(format!("{id}-{}.wav", CoreTrack::Microphone.as_str())))
}

/// Row for a video track repaired during crash recovery. A recovered camera
/// video gets its microphone muxed in (the WAV is deleted afterwards, like
/// after a normal stop).
pub(crate) fn attach_recovered_video(store: &Store, rid: Id<Recording>, path: &Path, video_root: &Path) {
    if let Some(mic) = camera_mic_path(path).filter(|m| m.is_file()) {
        match mux(path, &mic, 0.0) {
            Ok(()) => {
                let _ = std::fs::remove_file(&mic);
                tracing::info!(recording = %rid, "muxed microphone into recovered camera video");
            }
            Err(e) => tracing::warn!("muxing microphone into recovered camera video failed: {e}"),
        }
    }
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

    fn video_row(rid: Id<Recording>) -> VideoFile {
        VideoFile {
            id: Id::new(),
            recording: rid,
            relative_path: "video/2026/12/x-screen.mp4".into(),
            container: VideoContainer::Mp4,
            codec: "h264".into(),
            encoder: "test".into(),
            width: 2,
            height: 2,
            fps_num: 30,
            fps_den: 1,
            duration_ms: 1500,
            bytes: 0,
            sha256: None,
            created_at: dint_core::now(),
        }
    }

    fn store_with_recording() -> (Mutex<Store>, Id<Recording>) {
        let store = Store::open_in_memory().unwrap();
        let rec = Recording::new(RecordingKind::Screen, "desktop");
        store.start_recording(&rec).unwrap();
        (Mutex::new(store), rec.id)
    }

    #[test]
    fn video_row_exists_before_the_mux_and_is_updated_after() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x-screen.mp4");
        std::fs::write(&path, b"fmp4").unwrap();
        let (store, rid) = store_with_recording();
        let r = save_video(
            &store,
            video_row(rid),
            &path,
            Some(|| {
                // An interrupted mux (quit) would stop here: the row is already usable.
                let rows = lock(&store).video_files(rid).unwrap();
                assert_eq!(rows.len(), 1, "row inserted before the mux");
                assert_eq!(rows[0].bytes, 4, "row points at the fMP4");
                std::fs::write(&path, b"muxed mp4").map_err(|e| e.to_string())
            }),
        );
        assert_eq!(r, Some(Ok(())));
        let rows = lock(&store).video_files(rid).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].bytes, rows[0].duration_ms), (9, 1500), "size updated after the mux");
        assert_eq!(rows[0].sha256, dint_exec::sha256_file(&path).ok());
    }

    #[test]
    fn failed_mux_keeps_the_row_on_the_fmp4() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x-screen.mp4");
        std::fs::write(&path, b"fmp4").unwrap();
        let (store, rid) = store_with_recording();
        let r = save_video(&store, video_row(rid), &path, Some(|| Err("ffmpeg missing".to_owned())));
        assert_eq!(r, Some(Err("ffmpeg missing".to_owned())));
        let rows = lock(&store).video_files(rid).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].bytes, 4);
        assert!(rows[0].sha256.is_some());
        // Without a microphone nothing is muxed, the row is still saved.
        let (store, rid) = store_with_recording();
        assert_eq!(save_video(&store, video_row(rid), &path, None::<fn() -> Result<(), String>>), None);
        assert_eq!(lock(&store).video_files(rid).unwrap().len(), 1);
    }

    #[test]
    fn interrupted_mux_temps_are_swept() {
        let dir = tempfile::tempdir().unwrap();
        let month = dir.path().join("2026/12");
        std::fs::create_dir_all(&month).unwrap();
        let video = month.join("x-screen.mp4");
        std::fs::write(&video, b"v").unwrap();
        std::fs::write(mux_temp(&video), b"partial").unwrap();
        assert!(mux_temp(&video).to_string_lossy().ends_with("x-screen.mux.mp4"));
        sweep_mux_temps(dir.path(), 2);
        assert!(video.is_file(), "the video stays");
        assert!(!mux_temp(&video).exists(), "the temp is gone");
    }

    #[test]
    fn mux_copies_video_and_encodes_aac() {
        let args =
            mux_args(Path::new("/v/a-screen.mp4"), Path::new("-mic.wav"), Path::new("/v/out.mp4"), 0.0);
        let s: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        let pos = |x: &str| s.iter().position(|a| a == x).unwrap();
        assert_eq!(s[pos("-c:v") + 1], "copy");
        assert_eq!(s[pos("-c:a") + 1], "aac");
        let guarded = Path::new(".").join("-mic.wav").to_string_lossy().into_owned();
        assert!(s.contains(&guarded), "leading dash is neutralised: {s:?}");
        assert_eq!(s.last().unwrap(), "/v/out.mp4");
        assert!(!s.contains(&"-itsoffset".to_owned()), "no offset when in sync");
    }

    fn offset_arg(offset: f64) -> Option<(String, usize, usize)> {
        let args = mux_args(Path::new("/v/a.mp4"), Path::new("/v/m.wav"), Path::new("/v/o.mp4"), offset);
        let s: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        let i = s.iter().position(|a| a == "-itsoffset")?;
        let audio_input = s.iter().position(|a| a == "/v/m.wav").unwrap();
        Some((s[i + 1].clone(), i, audio_input))
    }

    #[test]
    fn mux_offsets_the_audio_input() {
        // Mic started 350 ms after the video: delay the audio.
        let d = av_offset_s(1_000_000_000, 1_350_000_000);
        assert!((d - 0.35).abs() < 1e-9);
        let (v, i, audio) = offset_arg(d).unwrap();
        assert_eq!(v, "0.350");
        assert_eq!(i + 3, audio, "-itsoffset applies to the audio input (-itsoffset v -i audio)");
        // Mic started 120 ms before the video: advance the audio.
        let d = av_offset_s(2_120_000_000, 2_000_000_000);
        assert!((d + 0.12).abs() < 1e-9);
        assert_eq!(offset_arg(d).unwrap().0, "-0.120");
        assert!(offset_arg(0.0004).is_none());
        assert!(offset_arg(f64::NAN).is_none());
    }

    #[test]
    fn stale_picker_cannot_cancel_a_newer_pick() {
        let (tx_old, mut rx_old) = tauri::async_runtime::channel(1);
        *lock(&PENDING_PICK) = Some(PendingPick { id: 1, done: tx_old, origin: (0.0, 0.0) });
        // Re-pick: the old pick is cancelled, the new one installed.
        finish_pick(None);
        assert!(matches!(rx_old.try_recv(), Ok(None)));
        let (tx, mut rx) = tauri::async_runtime::channel(1);
        *lock(&PENDING_PICK) = Some(PendingPick { id: 2, done: tx, origin: (0.0, 0.0) });
        // The old window's Destroyed arrives late: ignored.
        assert!(!finish_pick_if(Some(1), None));
        assert!(rx.try_recv().is_err());
        // The current window answers.
        let rect = RegionArg { x: 1.0, y: 2.0, width: 30.0, height: 40.0 };
        assert!(finish_pick_if(Some(2), Some((rect, (5.0, 6.0)))));
        let (r, o) = rx.try_recv().unwrap().unwrap();
        assert_eq!((r.x, r.width, o), (1.0, 30.0, (5.0, 6.0)));
        assert!(lock(&PENDING_PICK).is_none());
    }

    #[test]
    fn recovered_camera_mic_name() {
        assert_eq!(
            camera_mic_path(Path::new("/v/2026/12/abc-camera.mp4")),
            Some(PathBuf::from("/v/2026/12/abc-microphone.wav"))
        );
        assert_eq!(camera_mic_path(Path::new("/v/abc-screen.mp4")), None);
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
    fn export_names_say_what_it_is() {
        let at = "2026-12-15 08.05";
        assert_eq!(
            export_file_name(RecordingKind::Screen, at, "mp4"),
            "Screen recording 2026-12-15 08.05.mp4"
        );
        assert_eq!(
            export_file_name(RecordingKind::ScreenCamera, at, "mp4"),
            "Screen recording 2026-12-15 08.05.mp4"
        );
        assert_eq!(
            export_file_name(RecordingKind::Camera, at, "mov"),
            "Camera recording 2026-12-15 08.05.mov"
        );
        assert_eq!(export_file_name(RecordingKind::Screen, at, ""), "Screen recording 2026-12-15 08.05.mp4");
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
