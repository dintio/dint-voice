//! Meetings (plan 07, B-features): microphone + system-audio recording with a
//! reliable capture session, live draft transcript (`live`), accurate
//! post-recording transcription per track, summary, export, crash recovery,
//! file import and screen recording (`screen`).

pub mod export;
pub mod live;
pub mod screen;
pub mod transcribe;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dint_capture::{
    CpalMicrophone, LevelWarning, RecordingSession, SYSTEM_SOURCE_ID, SessionConfig, SessionNotice,
    SessionSource, SharedSession, SystemAudioStatus, Ticker, TrackSpec, spawn_ticker,
};
use dint_core::{
    AudioFile, Id, Meeting, MeetingSource, MeetingStatus, MonotonicClock, RecordingState as CoreState,
    Segment, SegmentState, Speaker, StopReason as CoreStop, Track, TrackKind as CoreTrack,
};
use dint_notify::{Lang, Notification, NotificationKind};
use dint_plugin::{CompletionRequest, Event, MeetingExport, Message, Role, SpeechEngine, TranscribeOptions};
use dint_store::{
    Recording, RecordingKind, RecordingState, RecordingTrack, StopReason, TrackKind, TrackStatus,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter as _, Manager as _, State};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::commands::{CmdError, CmdResult};
use crate::state::AppState;
use export::{ExportDoc, ExportSegment, Format};
#[allow(clippy::wildcard_imports)]
use screen::*;

pub const STATUS_EVENT: &str = "meeting-status";
pub const FINISHED_EVENT: &str = "meeting-finished";
pub const MIC_DEVICE_KEY: &str = "recording.mic_device";
/// `recordings.device_id` for this desktop (one active session per device).
pub const DEVICE_ID: &str = "desktop";
const MIC_SOURCE_ID: &str = "io.dint.microphone/default";
/// Setting: record system audio as a second track (default on).
pub const SYSTEM_AUDIO_KEY: &str = "recording.system_audio";
/// Setting: live draft transcript while recording (default on).
pub const LIVE_TRANSCRIPT_KEY: &str = "meetings.live_transcript";
/// Setting: split the other participants into speakers (default on; only runs
/// once the diarization model is downloaded).
pub const DIARIZE_KEY: &str = "meetings.diarize";

/// Live state shared by meeting and screen recordings.
#[derive(Default)]
pub struct Meetings {
    active: Mutex<Option<Active>>,
    pub(crate) screen: Mutex<Option<screen::ActiveScreen>>,
}

struct Active {
    meeting: Id<Meeting>,
    recording: Id<Recording>,
    /// Store rows of the audio tracks, by capture track kind.
    tracks: Vec<(CoreTrack, Id<RecordingTrack>)>,
    session: SharedSession,
    ticker: Option<Ticker>,
    live: Option<live::LiveWorker>,
    stop_status: Arc<AtomicBool>,
    warnings: Arc<Mutex<BTreeMap<&'static str, String>>>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "MeetingStatus")]
pub struct MeetingStatusDto {
    pub state: String,
    pub meeting_id: Option<String>,
    pub elapsed_ms: u64,
    /// Microphone level 0..1.
    pub level: f32,
    /// Level 0..1 of every recording audio track.
    pub levels: Vec<TrackLevelDto>,
    pub paused: bool,
    pub warnings: Vec<String>,
    /// No system-audio track is recording.
    pub mic_only: bool,
    /// Live draft transcript is running.
    pub live_transcript: bool,
    /// `[done, total]` transcription chunks while processing (only then).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub progress: Option<(usize, usize)>,
}

/// Payload of the `*-finished` events ([`FINISHED_EVENT`],
/// [`screen::FINISHED_EVENT`], [`screen::camera::FINISHED_EVENT`]): the meeting or
/// recording id, plus why it failed or what it is doing now.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub struct FinishedPayload {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
    /// Set when the item is not done yet (e.g. `processing` after an import).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub state: Option<String>,
}

impl FinishedPayload {
    pub fn done(id: impl ToString) -> Self {
        Self { id: id.to_string(), ..Default::default() }
    }

    pub fn failed(id: impl ToString, error: impl ToString) -> Self {
        Self { id: id.to_string(), error: Some(error.to_string()), state: None }
    }

    pub fn in_state(id: impl ToString, state: &str) -> Self {
        Self { id: id.to_string(), error: None, state: Some(state.into()) }
    }
}

/// Level of one track in [`MeetingStatusDto`].
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "TrackLevel")]
pub struct TrackLevelDto {
    /// `microphone` | `system`.
    #[ts(type = "\"microphone\" | \"system\"")]
    pub track: &'static str,
    pub level: f32,
}

/// Status snapshot of a running session (shared by the status thread and
/// the `meeting_status` command).
fn status_dto(
    s: &RecordingSession,
    meeting: Id<Meeting>,
    warnings: &BTreeMap<&'static str, String>,
    live: bool,
) -> MeetingStatusDto {
    let st = s.state();
    let levels: Vec<TrackLevelDto> = s
        .levels()
        .into_iter()
        .filter(|(k, _)| s.track_status(*k) != Some(dint_capture::TrackStatus::Failed))
        .map(|(k, l)| TrackLevelDto { track: k.as_str(), level: meter(l.rms_dbfs) })
        .collect();
    let level = levels.iter().find(|l| l.track == CoreTrack::Microphone.as_str()).map_or(0.0, |l| l.level);
    MeetingStatusDto {
        state: st.as_str().into(),
        meeting_id: Some(meeting.to_string()),
        elapsed_ms: s.active_duration().as_millis() as u64,
        level,
        mic_only: !system_recording(s.track_status(CoreTrack::System)),
        levels,
        paused: st == CoreState::Paused,
        warnings: warnings.values().cloned().collect(),
        live_transcript: live,
        progress: None,
    }
}

/// Whether a system track with this status is capturing (pure; tested).
fn system_recording(status: Option<dint_capture::TrackStatus>) -> bool {
    status.is_some_and(|s| s != dint_capture::TrackStatus::Failed && s != dint_capture::TrackStatus::Ended)
}

/// Warning shown while system audio is not recorded (pure; tested).
fn system_audio_note(status: &SystemAudioStatus, enabled: bool) -> Option<String> {
    if !enabled {
        return Some("System audio recording is off: microphone only.".into());
    }
    match status {
        SystemAudioStatus::Available => None,
        SystemAudioStatus::NeedsPermission { message } | SystemAudioStatus::Unsupported { message } => {
            Some(format!("Microphone only: {message}"))
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn iso(t: OffsetDateTime) -> String {
    t.format(&Rfc3339).unwrap_or_default()
}

pub(crate) fn year_month(t: OffsetDateTime) -> String {
    format!("{:04}/{:02}", t.year(), u8::from(t.month()))
}

pub(crate) fn lock_path(state: &AppState) -> PathBuf {
    state.dirs.root().join("run").join("recording.lock")
}

pub(crate) fn video_dir(state: &AppState) -> PathBuf {
    state.dirs.root().join("video")
}

pub(crate) fn setting<T: serde::de::DeserializeOwned>(state: &AppState, key: &str) -> Option<T> {
    state.store().setting::<T>(key).ok().flatten()
}

/// dBFS → 0..1 meter value (−60 dBFS = 0).
pub fn meter(dbfs: f32) -> f32 {
    if dbfs.is_finite() { ((dbfs + 60.0) / 60.0).clamp(0.0, 1.0) } else { 0.0 }
}

pub fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    app.manage(Meetings::default());
    let handle = app.clone();
    std::thread::Builder::new().name("dint-meeting-recovery".into()).spawn(move || {
        if let Err(e) = recover_all(&handle) {
            tracing::warn!("meeting recovery: {e}");
        }
    })?;
    Ok(())
}

// --- contract ---------------------------------------------------------------

pub fn is_recording(app: &AppHandle) -> bool {
    app.try_state::<Meetings>().is_some_and(|m| lock(&m.active).is_some())
}

/// Microphone session config (pure; tested).
pub fn session_config(
    recording_id: &str,
    media_dir: PathBuf,
    lock_path: PathBuf,
    min_free_mb: u64,
    pause_keep_s: u32,
    all_lost_s: u32,
) -> SessionConfig {
    let mut cfg = SessionConfig::new(recording_id, media_dir, lock_path);
    cfg.kind = dint_core::RecordingKind::Audio;
    cfg.sample_rate = 48_000;
    cfg.wav_format = dint_capture::WavFormat::I16;
    cfg.disk.min_free_bytes = min_free_mb.max(50) * 1024 * 1024;
    cfg.pause_keep_sources = Duration::from_secs(u64::from(pause_keep_s));
    cfg.all_sources_lost_after = Duration::from_secs(u64::from(all_lost_s.max(5)));
    cfg
}

/// Microphone track (pure; tested).
pub fn mic_track(device: Option<String>) -> TrackSpec {
    let device = device.filter(|d| !d.is_empty() && d != "default");
    TrackSpec::new(CoreTrack::Microphone, MIC_SOURCE_ID, Arc::new(CpalMicrophone)).device(device, None)
}

/// Optional system-audio track: failing to open it never stops the meeting.
pub fn system_track(source: Arc<dyn SessionSource>) -> TrackSpec {
    TrackSpec::new(CoreTrack::System, SYSTEM_SOURCE_ID, source).optional()
}

/// All tracks of a meeting (pure; tested): the microphone plus, when
/// enabled and available, the system audio.
pub fn track_specs(
    mic: TrackSpec,
    system: Option<Arc<dyn SessionSource>>,
    system_enabled: bool,
) -> Vec<TrackSpec> {
    let mut v = vec![mic];
    if system_enabled && let Some(src) = system {
        v.push(system_track(src));
    }
    v
}

/// Store track kind for a capture track kind.
fn store_kind(k: CoreTrack) -> TrackKind {
    match k {
        CoreTrack::System => TrackKind::System,
        CoreTrack::Mixed => TrackKind::Mixed,
        CoreTrack::Screen => TrackKind::Screen,
        CoreTrack::Camera => TrackKind::Camera,
        _ => TrackKind::Microphone,
    }
}

/// Start a meeting recording; returns the meeting id.
pub fn start_meeting(app: &AppHandle) -> Result<String, String> {
    let meetings = app.state::<Meetings>();
    let mut active = lock(&meetings.active);
    if active.is_some() {
        return Err("A meeting is already recording".into());
    }
    if lock(&meetings.screen).is_some() || screen::camera::is_recording() {
        return Err(OTHER_RECORDING.into());
    }
    let state = app.state::<AppState>();
    let now = dint_core::now();
    let meeting = Meeting {
        id: Id::new(),
        title: default_title(now),
        started_at: now,
        ended_at: None,
        status: MeetingStatus::Recording,
        source: MeetingSource::Desktop,
        notes: String::new(),
        updated_at: now,
    };
    let mut rec = Recording::new(RecordingKind::Meeting, DEVICE_ID);
    rec.meeting = Some(meeting.id);
    let rid = rec.id.uuid().to_string();
    let media_dir = state.dirs.audio().join(year_month(now));
    std::fs::create_dir_all(&media_dir).map_err(|e| format!("creating audio folder: {e}"))?;
    if let Some(p) = lock_path(&state).parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let (min_free, keep, lost, device) = {
        let s = state.store();
        (
            s.get(&dint_store::keys::RECORDING_MIN_FREE_MB_AUDIO).unwrap_or(200),
            s.get(&dint_store::keys::RECORDING_PAUSE_KEEP_SOURCES_S).unwrap_or(300),
            s.get(&dint_store::keys::RECORDING_ALL_SOURCES_LOST_S).unwrap_or(30),
            s.setting::<Option<String>>(MIC_DEVICE_KEY).ok().flatten().flatten(),
        )
    };
    let system_enabled = setting::<bool>(&state, SYSTEM_AUDIO_KEY).unwrap_or(true);
    let live_enabled = setting::<bool>(&state, LIVE_TRANSCRIPT_KEY).unwrap_or(true);
    let system_source = if system_enabled { dint_capture::system_audio_source() } else { None };
    let cfg = session_config(&rid, media_dir, lock_path(&state), min_free, keep, lost);
    let live_tracks: Vec<live::LiveTrack> = [CoreTrack::Microphone, CoreTrack::System]
        .into_iter()
        .filter(|k| *k == CoreTrack::Microphone || system_source.is_some())
        .filter_map(|k| {
            Some(live::LiveTrack {
                track: k.audio_track()?,
                path: cfg.track_path(k),
                sample_rate: cfg.sample_rate,
                format: cfg.wav_format,
            })
        })
        .collect();
    let specs = track_specs(mic_track(device.clone()), system_source, system_enabled);
    let mut session =
        RecordingSession::new(cfg, specs, Arc::new(MonotonicClock::new())).map_err(|e| e.to_string())?;
    session.start().map_err(|e| start_error(&e))?;
    let system_ok = system_recording(session.track_status(CoreTrack::System));
    let mut tracks = vec![(CoreTrack::Microphone, Id::new())];
    if system_ok {
        tracks.push((CoreTrack::System, Id::new()));
    }
    {
        let s = state.store();
        let res = s.insert_meeting(&meeting).and_then(|_| s.start_recording(&rec)).and_then(|_| {
            for (kind, id) in &tracks {
                let mic = *kind == CoreTrack::Microphone;
                s.insert_track(&RecordingTrack {
                    id: *id,
                    recording: rec.id,
                    kind: store_kind(*kind),
                    audio_file: None,
                    video_file: None,
                    source: if mic { MIC_SOURCE_ID.into() } else { SYSTEM_SOURCE_ID.into() },
                    device_id: if mic { device.clone() } else { None },
                    device_name: session.track_device(*kind).map(|d| d.name.clone()),
                    start_offset_ns: 0,
                    status: TrackStatus::Active,
                })?;
            }
            Ok(())
        });
        if let Err(e) = res {
            let _ = session.cancel();
            return Err(format!("saving meeting: {e}"));
        }
    }
    let mut initial = BTreeMap::new();
    if !system_ok {
        let status = dint_capture::system_audio_status();
        let note = match (&status, system_enabled) {
            (SystemAudioStatus::Available, true) => {
                Some("System audio could not be started: microphone only.".to_owned())
            }
            _ => system_audio_note(&status, system_enabled),
        };
        if let Some(n) = note {
            tracing::warn!("{n}");
            initial.insert("system", n);
        }
    }
    let session: SharedSession = Arc::new(Mutex::new(session));
    let ticker = match spawn_ticker(session.clone(), Duration::from_millis(100)) {
        Ok(t) => t,
        Err(e) => {
            // Still arming: cancel closes the sources, deletes the `.part`
            // files and the manifest and releases the lock.
            if let Err(c) = lock(&session).cancel() {
                tracing::warn!("cancel after ticker failure: {c}");
            }
            let msg = format!("cannot start the recording ticker: {e}");
            record_failure(&state, meeting.id, rec.id, &tracks, "E_TICKER", &msg);
            return Err(msg);
        }
    };
    let live_worker = if live_enabled {
        let tracks: Vec<_> =
            live_tracks.into_iter().filter(|t| t.track == Track::Microphone || system_ok).collect();
        start_live(app, &state, meeting.id, tracks)
    } else {
        None
    };
    let stop_status = Arc::new(AtomicBool::new(false));
    let warnings = Arc::new(Mutex::new(initial));
    spawn_status(
        app.clone(),
        meeting.id,
        session.clone(),
        stop_status.clone(),
        warnings.clone(),
        live_worker.is_some(),
    );
    *active = Some(Active {
        meeting: meeting.id,
        recording: rec.id,
        tracks,
        session,
        ticker: Some(ticker),
        live: live_worker,
        stop_status,
        warnings,
    });
    drop(active);
    crate::ops::notify(
        app,
        Notification::localized(NotificationKind::RecordingStarted { meeting: true }, Lang::En),
    );
    let reg = state.registry();
    reg.emit(&Event::MeetingStarted { meeting: meeting.id, title: meeting.title.clone() });
    tracing::info!(meeting = %meeting.id, "meeting recording started");
    Ok(meeting.id.to_string())
}

/// Start the live draft worker; `None` (with a log line) when no engine is usable.
fn start_live(
    app: &AppHandle,
    state: &AppState,
    meeting: Id<Meeting>,
    tracks: Vec<live::LiveTrack>,
) -> Option<live::LiveWorker> {
    let (_, engine, model) = match pick_engine(state) {
        Ok(e) => e,
        Err(e) => {
            tracing::info!("live transcript disabled: {e}");
            return None;
        }
    };
    let languages: Vec<String> = setting(state, crate::dictation::LANGUAGES_KEY).unwrap_or_default();
    let opts = TranscribeOptions { languages, vocabulary: Vec::new(), diarize: false };
    let engine = live::LiveEngine { engine, model, opts };
    live::LiveWorker::spawn(app.clone(), meeting, tracks, engine, live::LiveConfig::default())
        .map_err(|e| tracing::warn!("live transcript worker: {e}"))
        .ok()
}

/// Shown when a camera or screen recording blocks a meeting.
const OTHER_RECORDING: &str = "Another recording (camera or screen) is running; stop it first";

/// User-facing message for a failed `session.start()` (pure; tested).
fn start_error(e: &dint_capture::CaptureError) -> String {
    match e {
        dint_capture::CaptureError::AlreadyRecording { .. } => OTHER_RECORDING.into(),
        _ => format!("{} ({})", e, e.code()),
    }
}

/// Mark a meeting whose session never recorded (or could not be finished)
/// as failed: recording row released (Failed + error code), tracks failed.
fn record_failure(
    state: &AppState,
    meeting: Id<Meeting>,
    recording: Id<Recording>,
    tracks: &[(CoreTrack, Id<RecordingTrack>)],
    code: &str,
    message: &str,
) {
    tracing::warn!(meeting = %meeting, code, "meeting recording failed: {message}");
    let s = state.store();
    if let Err(e) =
        s.finish_recording(recording, RecordingState::Failed, Some(StopReason::Error), 0, Some(code))
    {
        tracing::warn!("finish_recording: {e}");
    }
    for (_, row) in tracks {
        let _ = s.set_track_status(*row, TrackStatus::Failed);
    }
    let _ = s.set_meeting_status(meeting, MeetingStatus::Failed, Some(dint_core::now()));
}

/// The session aborted while arming (e.g. the microphone delivered nothing):
/// release the slot, mark the meeting failed and tell the UI. Only acts if
/// `meeting` is still the active one.
fn abort_active(app: &AppHandle, meeting: Id<Meeting>, code: &str, message: &str) {
    let meetings = app.state::<Meetings>();
    let mut active = {
        let mut slot = lock(&meetings.active);
        if slot.as_ref().is_none_or(|a| a.meeting != meeting) {
            return;
        }
        let Some(a) = slot.take() else { return };
        a
    };
    active.stop_status.store(true, Ordering::SeqCst);
    if let Some(w) = active.live.take() {
        w.signal_stop();
    }
    drop(active.ticker.take());
    let state = app.state::<AppState>();
    record_failure(&state, meeting, active.recording, &active.tracks, code, message);
    let _ = app
        .emit(STATUS_EVENT, MeetingStatusDto { state: "idle".into(), mic_only: true, ..Default::default() });
    let _ = app.emit(FINISHED_EVENT, FinishedPayload::failed(meeting, message));
    crate::ops::notify(
        app,
        Notification::new(NotificationKind::Error { code: code.into() }, "Meeting recording failed", message),
    );
}

/// What the status loop does after a poll (pure; tested).
#[derive(Debug, Clone, PartialEq, Eq)]
enum StatusEnd {
    Running,
    /// Finished on its own (disk full, all sources lost): run the stop path.
    Finished(CoreStop),
    /// Went back to Idle without recording (arming failed).
    Aborted {
        code: &'static str,
        message: String,
    },
}

fn status_end(s: &RecordingSession) -> StatusEnd {
    if let Some(f) = s.finished() {
        return StatusEnd::Finished(f.stop_reason);
    }
    if let Some(a) = s.aborted() {
        return StatusEnd::Aborted { code: a.code, message: a.message.clone() };
    }
    // Defensive: a started session must never sit in Idle/Failed silently.
    match s.state() {
        CoreState::Idle | CoreState::Failed => StatusEnd::Aborted {
            code: "E_STATE",
            message: format!("the recording session ended unexpectedly ({})", s.state().as_str()),
        },
        _ => StatusEnd::Running,
    }
}

pub fn stop_meeting(app: &AppHandle) -> Result<(), String> {
    stop_inner(app, CoreStop::User)
}

fn stop_inner(app: &AppHandle, reason: CoreStop) -> Result<(), String> {
    let meetings = app.state::<Meetings>();
    let aborted = {
        let slot = lock(&meetings.active);
        let Some(a) = slot.as_ref() else { return Err("No meeting is recording".into()) };
        let s = lock(&a.session);
        s.aborted().map(|x| (a.meeting, x.code, x.message.clone()))
    };
    if let Some((meeting, code, message)) = aborted {
        abort_active(app, meeting, code, &message);
        return Err(message);
    }
    let Some(mut active) = lock(&meetings.active).take() else {
        return Err("No meeting is recording".into());
    };
    active.stop_status.store(true, Ordering::SeqCst);
    if let Some(w) = &active.live {
        w.signal_stop();
    }
    let finished = {
        let mut s = lock(&active.session);
        match s.finished().cloned() {
            Some(f) => Ok(f),
            None => s.stop(reason),
        }
    };
    drop(active.ticker.take());
    let _ = app.emit(
        STATUS_EVENT,
        MeetingStatusDto {
            state: "processing".into(),
            mic_only: active.tracks.len() < 2,
            ..Default::default()
        },
    );
    crate::ops::notify(
        app,
        Notification::localized(NotificationKind::RecordingStopped { meeting: true }, Lang::En),
    );
    let state = app.state::<AppState>();
    let finished = match finished {
        Ok(f) => f,
        Err(e) => {
            let s = state.store();
            let _ = s.finish_recording(
                active.recording,
                RecordingState::Failed,
                Some(StopReason::Error),
                0,
                Some(e.code()),
            );
            let _ = s.set_meeting_status(active.meeting, MeetingStatus::Failed, Some(dint_core::now()));
            let _ = app.emit(FINISHED_EVENT, FinishedPayload::failed(active.meeting, &e));
            return Err(e.to_string());
        }
    };
    let duration_ms = finished.duration.as_millis() as u64;
    let mut audio = Vec::new();
    {
        let s = state.store();
        let rec_state =
            if finished.state == CoreState::Done { RecordingState::Done } else { RecordingState::Failed };
        let stop = StopReason::parse(finished.stop_reason.as_str());
        if let Err(e) = s.finish_recording(active.recording, rec_state, stop, duration_ms, None) {
            tracing::warn!("finish_recording: {e}");
        }
        for t in &finished.tracks {
            let Some(track) = t.kind.audio_track() else { continue };
            let Some(rel) = relative_to(&state.dirs.audio(), &t.path) else { continue };
            let af = AudioFile {
                id: Id::new(),
                meeting: Some(active.meeting),
                track,
                relative_path: rel,
                sample_rate: 48_000,
                channels: 1,
                duration_ms: t.duration_ms,
                sha256: dint_exec::sha256_file(&t.path).ok(),
                created_at: dint_core::now(),
            };
            if s.insert_audio_file(&af).is_ok()
                && let Some((_, row)) = active.tracks.iter().find(|(k, _)| *k == t.kind)
            {
                let _ = s.set_track_files(*row, Some(af.id), None);
                let _ = s.set_track_status(*row, TrackStatus::Ended);
            }
            audio.push((track, t.path.clone()));
        }
        let _ = s.set_meeting_status(active.meeting, MeetingStatus::Processing, Some(dint_core::now()));
    }
    state.registry().emit(&Event::MeetingEnded { meeting: active.meeting });
    let (app2, id) = (app.clone(), active.meeting);
    let live_worker = active.live.take();
    std::thread::Builder::new()
        .name("dint-meeting-process".into())
        .spawn(move || {
            // Let the draft worker finish its chunk so it cannot write drafts
            // after the final segments replaced them.
            if let Some(w) = live_worker {
                w.stop_and_join();
            }
            let _ = process_meeting(&app2, id, &audio, None);
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn pause_meeting(app: &AppHandle, paused: bool) -> Result<(), String> {
    let meetings = app.state::<Meetings>();
    let active = lock(&meetings.active);
    let Some(a) = active.as_ref() else { return Err("No meeting is recording".into()) };
    let mut s = lock(&a.session);
    let r = if paused { s.pause() } else { s.resume() };
    r.map_err(|e| e.to_string())
}

/// Transcribe an audio file into a new meeting; returns the meeting id.
/// Blocks until transcription is done (the UI calls it on a worker thread).
pub fn transcribe_file(app: &AppHandle, path: &Path, language: Option<String>) -> Result<String, String> {
    let id = create_import_meeting(app, path)?;
    import_into(app, id, path, language)?;
    Ok(id.to_string())
}

fn create_import_meeting(app: &AppHandle, path: &Path) -> Result<Id<Meeting>, String> {
    if !path.is_file() {
        return Err("File not found".into());
    }
    let now = dint_core::now();
    let title =
        path.file_stem().and_then(|s| s.to_str()).map(str::to_owned).unwrap_or_else(|| default_title(now));
    let m = Meeting {
        id: Id::new(),
        title,
        started_at: now,
        ended_at: Some(now),
        status: MeetingStatus::Processing,
        source: MeetingSource::Import,
        notes: String::new(),
        updated_at: now,
    };
    app.state::<AppState>().store().insert_meeting(&m).map_err(|e| e.to_string())?;
    let _ = app.emit(FINISHED_EVENT, FinishedPayload::in_state(m.id, "processing"));
    Ok(m.id)
}

fn import_into(
    app: &AppHandle,
    id: Id<Meeting>,
    path: &Path,
    language: Option<String>,
) -> Result<(), String> {
    let r = (|| {
        let state = app.state::<AppState>();
        let now = dint_core::now();
        let af_id: Id<AudioFile> = Id::new();
        let rel = format!("{}/{}-mixed.wav", year_month(now), af_id.uuid());
        let dest = state.dirs.audio().join(&rel);
        if let Some(p) = dest.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        let is_wav = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("wav"));
        let samples = match is_wav.then(|| transcribe::load_16k(path)) {
            Some(Ok(s)) => s,
            _ => {
                transcribe::ffmpeg_to_wav(path, &dest)?;
                transcribe::load_16k(&dest)?
            }
        };
        let buf = dint_media::AudioBuf::new(transcribe::SAMPLE_RATE, samples);
        dint_media::wav::write_wav(&dest, &buf, dint_media::SampleFormat::Int16)
            .map_err(|e| e.to_string())?;
        let duration_ms = buf.samples.len() as u64 * 1000 / u64::from(transcribe::SAMPLE_RATE);
        let af = AudioFile {
            id: af_id,
            meeting: Some(id),
            track: Track::Mixed,
            relative_path: rel,
            sample_rate: transcribe::SAMPLE_RATE,
            channels: 1,
            duration_ms,
            sha256: dint_exec::sha256_file(&dest).ok(),
            created_at: now,
        };
        state.store().insert_audio_file(&af).map_err(|e| e.to_string())?;
        Ok::<_, String>(dest)
    })();
    match r {
        Ok(dest) => process_meeting(app, id, &[(Track::Mixed, dest)], language),
        Err(e) => {
            fail_meeting(app, id, &e);
            Err(e)
        }
    }
}

/// Export a meeting or dictation as `md|txt|srt|vtt|json`; returns the text.
pub fn export(app: &AppHandle, id: &str, format: &str) -> Result<String, String> {
    let format = Format::parse(format)?;
    let doc = export_doc(&app.state::<AppState>(), id)?;
    export::render(&doc, format)
}

// --- pipeline ---------------------------------------------------------------

fn default_title(now: OffsetDateTime) -> String {
    let t = OffsetDateTime::now_local().unwrap_or(now);
    const M: [&str; 12] =
        ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!(
        "Meeting {} {} {:02}:{:02}",
        t.day(),
        M[usize::from(u8::from(t.month())) - 1],
        t.hour(),
        t.minute()
    )
}

pub(crate) fn relative_to(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    Some(rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"))
}

fn spawn_status(
    app: AppHandle,
    meeting: Id<Meeting>,
    session: SharedSession,
    stop: Arc<AtomicBool>,
    warnings: Arc<Mutex<BTreeMap<&'static str, String>>>,
    live: bool,
) {
    let _ = std::thread::Builder::new().name("dint-meeting-status".into()).spawn(move || {
        let mut disk_notified = false;
        while !stop.load(Ordering::SeqCst) {
            let (dto, ended) = {
                let mut s = lock(&session);
                let notices = s.take_notices();
                let mut w = lock(&warnings);
                for n in notices {
                    apply_notice(&mut w, &n);
                    if let SessionNotice::DiskLow { remaining, .. } = n
                        && !disk_notified
                    {
                        disk_notified = true;
                        crate::ops::notify(
                            &app,
                            Notification::new(
                                NotificationKind::Error { code: "E_LOW_DISK".into() },
                                "Low disk space",
                                format!("About {} min of recording left", remaining.as_secs() / 60),
                            ),
                        );
                    }
                }
                let dto = status_dto(&s, meeting, &w, live);
                (dto, status_end(&s))
            };
            match ended {
                StatusEnd::Running => {
                    let _ = app.emit(STATUS_EVENT, &dto);
                }
                StatusEnd::Finished(reason) => {
                    let _ = app.emit(STATUS_EVENT, &dto);
                    // The session stopped on its own (disk full, all sources lost).
                    tracing::warn!(reason = reason.as_str(), "meeting session ended by itself");
                    let _ = stop_inner(&app, reason);
                    break;
                }
                StatusEnd::Aborted { code, message } => {
                    abort_active(&app, meeting, code, &message);
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    });
}

fn apply_notice(w: &mut BTreeMap<&'static str, String>, n: &SessionNotice) {
    match n {
        SessionNotice::Level { warning, .. } => match warning {
            LevelWarning::Silence { secs, .. } => {
                w.insert("level", format!("No sound from the microphone for {secs:.0} s. Muted?"));
            }
            LevelWarning::DigitalSilence { .. } => {
                w.insert("level", "The microphone delivers pure silence (muted or no permission?)".into());
            }
            LevelWarning::Clipping { .. } => {
                w.insert("level", "The input is clipping (too loud)".into());
            }
            LevelWarning::SoundResumed => {
                w.remove("level");
            }
        },
        SessionNotice::DiskLow { remaining, .. } => {
            w.insert("disk", format!("Low disk space: about {} min left", remaining.as_secs() / 60));
        }
        SessionNotice::TrackStatus { track: CoreTrack::System, status, .. } => match status {
            dint_capture::TrackStatus::Degraded => {
                w.insert("system-track", "System audio lost: recording silence until it returns".into());
            }
            dint_capture::TrackStatus::Failed => {
                w.insert("system-track", "System audio failed: continuing with the microphone only".into());
            }
            _ => {
                w.remove("system-track");
            }
        },
        SessionNotice::TrackStatus { status, .. } => match status {
            dint_capture::TrackStatus::Degraded => {
                w.insert("track", "Microphone lost: recording silence until it returns".into());
            }
            dint_capture::TrackStatus::Failed => {
                w.insert("track", "Microphone failed".into());
            }
            _ => {
                w.remove("track");
            }
        },
        SessionNotice::Error { message, .. } => {
            w.insert("error", message.clone());
        }
        _ => {}
    }
}

/// Engine and model for the accurate pass.
fn pick_engine(state: &AppState) -> Result<(String, Arc<dyn SpeechEngine>, String), String> {
    let stt: Option<String> = setting(state, "stt.engine");
    let reg = state.registry();
    if let Some(stt) = stt.as_deref().filter(|s| *s == "cloud" || s.starts_with("io.dint.stt.")) {
        let ids = reg.ids("speech-engine");
        let id = if stt == "cloud" {
            ids.into_iter().find(|i| i.starts_with("io.dint.stt."))
        } else {
            ids.into_iter().find(|i| i == stt)
        };
        if let Some(id) = id
            && let Some(engine) = reg.speech_engine(&id)
        {
            let model = setting::<String>(state, "stt.model")
                .filter(|m| !m.is_empty())
                .or_else(|| engine.models().first().map(|m| m.id.clone()))
                .unwrap_or_default();
            return Ok((id, engine, model));
        }
    }
    let id = format!("{}/{}", dint_engine::PLUGIN_ID, dint_engine::ENGINE_ID);
    let engine = reg.speech_engine(&id).ok_or("The local speech engine is not available")?;
    let model = setting::<String>(state, crate::dictation::MODEL_KEY)
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| dint_engine::default_model_id().to_owned());
    if !dint_engine::is_installed(&state.dirs.models(), &model) {
        return Err(format!("Speech model {model} is not installed. Download it in Settings → Dictation."));
    }
    Ok((id, engine, model))
}

fn fail_meeting(app: &AppHandle, id: Id<Meeting>, err: &str) {
    tracing::warn!(meeting = %id, "meeting processing failed: {err}");
    let _ = app.state::<AppState>().store().set_meeting_status(id, MeetingStatus::Failed, None);
    let _ = app.emit(FINISHED_EVENT, FinishedPayload::failed(id, &err));
}

/// Transcribe + summarise; meeting ends `ready` or `failed`.
fn process_meeting(
    app: &AppHandle,
    id: Id<Meeting>,
    audio: &[(Track, PathBuf)],
    language: Option<String>,
) -> Result<(), String> {
    let r = process_inner(app, id, audio, language);
    if let Err(e) = &r {
        fail_meeting(app, id, e);
    }
    r
}

fn process_inner(
    app: &AppHandle,
    id: Id<Meeting>,
    audio: &[(Track, PathBuf)],
    language: Option<String>,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let _ = state.store().set_meeting_status(id, MeetingStatus::Processing, None);
    if audio.is_empty() {
        return Err("No audio was recorded".into());
    }
    let (engine_id, engine, model) = pick_engine(&state)?;
    let languages: Vec<String> = match language.filter(|l| !l.is_empty()) {
        Some(l) => vec![l],
        None => setting(&state, crate::dictation::LANGUAGES_KEY).unwrap_or_default(),
    };
    let opts = TranscribeOptions { languages: languages.clone(), vocabulary: Vec::new(), diarize: false };
    tracing::info!(meeting = %id, engine = %engine_id, "transcribing meeting");
    let diarize_model = diarize_model(&state);
    // Each track separately (mic = "Me", system = "Others" or one label per
    // diarized speaker), then merged by time.
    let mut per_track = Vec::new();
    let mut failures = Vec::new();
    // Whether speakers were actually detected on some track; when not (model
    // missing, setting off, failure) the stored speakers are left alone.
    let mut diarized = false;
    let tracks_total = audio.len();
    for (n, (track, path)) in audio.iter().enumerate() {
        let r = transcribe::load_16k(path).and_then(|samples| {
            let mut segs =
                transcribe::transcribe_samples(&engine, &model, &opts, &samples, |done, total| {
                    // Overall progress across tracks.
                    let _ = app.emit(
                        STATUS_EVENT,
                        MeetingStatusDto {
                            state: "processing".into(),
                            meeting_id: Some(id.to_string()),
                            progress: Some((n * total + done, tracks_total * total.max(1))),
                            ..Default::default()
                        },
                    );
                })?;
            clear_speakers(&mut segs);
            if let Some(dm) =
                diarize_model.as_deref().filter(|_| *track != Track::Microphone && !segs.is_empty())
            {
                // Best effort: without speakers the transcript is still useful.
                match dint_engine::diarize::diarize(&state.dirs.models(), dm, &samples, None) {
                    Ok(turns) => {
                        label_speakers(&mut segs, &turns);
                        diarized = true;
                    }
                    Err(e) => {
                        tracing::warn!(meeting = %id, track = track.as_str(), "diarization failed: {e}")
                    }
                }
            }
            Ok(segs)
        });
        match r {
            Ok(segs) => per_track.push((*track, segs)),
            Err(e) => {
                tracing::warn!(meeting = %id, track = track.as_str(), "track transcription failed: {e}");
                failures.push(e);
            }
        }
    }
    if per_track.is_empty() {
        return Err(failures.pop().unwrap_or_else(|| "transcription failed".into()));
    }
    let (speakers, segments) = merge_with_speakers(id, per_track);
    let speakers = state
        .store()
        .replace_with_final_transcript(id, diarized.then_some(&speakers[..]), &segments)
        .map_err(|e| e.to_string())?;
    // Segments as stored (speaker ids may have been re-pointed to existing rows).
    let segments = state.store().segments(id).map_err(|e| e.to_string())?;

    let mut meeting = state.store().meeting(id).map_err(|e| e.to_string())?.ok_or("meeting deleted")?;
    let text = summary_transcript(&segments, &speakers);
    if !text.trim().is_empty() {
        match summarise(app, &text, languages.first().map(String::as_str)) {
            Ok((title, notes)) => {
                if let Some(t) = title.filter(|_| meeting.title.starts_with("Meeting ")) {
                    meeting.title = t;
                }
                meeting.notes = notes;
                let _ = state.store().update_meeting_notes(id, &meeting.title, &meeting.notes);
            }
            Err(e) => tracing::info!(meeting = %id, "summary skipped: {e}"),
        }
    }
    let _ = state.store().set_meeting_status(id, MeetingStatus::Ready, None);
    meeting.status = MeetingStatus::Ready;
    let minutes = segments.last().map_or(0, |s| s.end_ms / 60_000) as u32;
    let _ = app.emit(FINISHED_EVENT, FinishedPayload::done(id));
    crate::ops::notify(
        app,
        Notification::localized(
            NotificationKind::TranscriptReady { title: Some(meeting.title.clone()), minutes },
            Lang::En,
        ),
    );
    let summary = (!meeting.notes.is_empty()).then(|| meeting.notes.clone());
    let reg = state.registry();
    reg.emit(&Event::MeetingReady { meeting: id, summary: summary.clone() });
    for (plugin, err) in reg.export(&MeetingExport { meeting, segments, summary, speakers }) {
        tracing::warn!(plugin, "exporter failed: {err}");
    }
    Ok(())
}

#[derive(Debug, Default, Deserialize)]
struct SummaryJson {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    decisions: Vec<Value>,
    #[serde(default)]
    action_items: Vec<Value>,
    #[serde(default)]
    topics: Vec<Value>,
}

fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Object(o) => {
            let task = o.get("task").and_then(Value::as_str).unwrap_or_default();
            let owner = o.get("owner").and_then(Value::as_str).map(|s| format!(" ({s})")).unwrap_or_default();
            let due = o.get("due").and_then(Value::as_str).map(|s| format!(", due {s}")).unwrap_or_default();
            format!("{task}{owner}{due}")
        }
        other => other.to_string(),
    }
}

/// LLM summary → (suggested title, markdown notes).
pub fn summary_markdown(raw: &str) -> (Option<String>, String) {
    let body =
        raw.trim().trim_start_matches("```json").trim_start_matches("```").trim_end_matches("```").trim();
    let Ok(j) = serde_json::from_str::<SummaryJson>(body) else {
        return (None, raw.trim().to_owned());
    };
    let mut out = j.summary.trim().to_owned();
    for (head, list) in
        [("Decisions", &j.decisions), ("Action items", &j.action_items), ("Topics", &j.topics)]
    {
        if !list.is_empty() {
            out.push_str(&format!("\n\n### {head}\n"));
            for v in list {
                out.push_str(&format!("\n- {}", value_text(v)));
            }
        }
    }
    (j.title.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()), out)
}

fn summarise(
    app: &AppHandle,
    transcript: &str,
    language: Option<&str>,
) -> Result<(Option<String>, String), String> {
    let mut vars = std::collections::HashMap::new();
    vars.insert("language", language.unwrap_or("the language of the transcript").to_owned());
    let prompt = dint_llm::prompts::render(dint_llm::prompts::MEETING_SUMMARY, &vars);
    let text: String = transcript.chars().take(120_000).collect();
    let req = CompletionRequest {
        model: String::new(),
        messages: vec![
            Message::text(Role::System, prompt),
            Message::text(Role::User, dint_llm::prompts::transcript_block(&text)),
        ],
        max_tokens: Some(1500),
        temperature: Some(0.2),
        json_schema: None,
    };
    let res = crate::ai::complete(app, "summary", req)?;
    Ok(summary_markdown(&res.text))
}

/// The installed diarization model, when speaker detection is enabled.
fn diarize_model(state: &AppState) -> Option<String> {
    if setting::<bool>(state, DIARIZE_KEY) == Some(false) {
        return None;
    }
    let id = dint_engine::default_diarize_model_id();
    dint_engine::is_installed(&state.dirs.models(), id).then(|| id.to_owned())
}

/// Speaker labels come from diarization only: an engine's own labels (cloud
/// STT) would relabel "Me" or collide across tracks.
fn clear_speakers(segs: &mut [dint_plugin::TranscribedSegment]) {
    for s in segs {
        s.speaker = None;
    }
}

/// Set `speaker` ("S1", "S2", ...) on each segment from diarization turns.
/// With fewer than two speakers nothing is labelled: one voice on the system
/// track is just "Others".
pub fn label_speakers(segs: &mut [dint_plugin::TranscribedSegment], turns: &[dint_engine::SpeakerTurn]) {
    let spans: Vec<(u64, u64)> = segs.iter().map(|s| (s.start_ms, s.end_ms)).collect();
    let assigned = dint_engine::assign_speakers(&spans, turns);
    clear_speakers(segs);
    if assigned.iter().flatten().max().copied().unwrap_or(0) < 2 {
        return;
    }
    for (s, a) in segs.iter_mut().zip(assigned) {
        s.speaker = a.map(|n| format!("S{n}"));
    }
}

/// Merge per-track transcripts by time, with one [`Speaker`] per distinct
/// `speaker` label.
/// Labels are per track ("S1" on the system track); a mixed-track import and a
/// system track never occur in the same meeting, so labels do not collide.
pub fn merge_with_speakers(
    meeting: Id<Meeting>,
    per_track: Vec<(Track, Vec<dint_plugin::TranscribedSegment>)>,
) -> (Vec<Speaker>, Vec<Segment>) {
    let mut speakers: Vec<Speaker> = Vec::new();
    for label in per_track.iter().flat_map(|(_, segs)| segs.iter().filter_map(|s| s.speaker.as_ref())) {
        if !speakers.iter().any(|s| &s.label == label) {
            speakers.push(Speaker { id: Id::new(), meeting, label: label.clone(), display_name: None });
        }
    }
    speakers.sort_by_key(|s| dint_store::speaker_order(&s.label));
    let segments = merge_labelled(meeting, per_track)
        .into_iter()
        .map(|(seg, label)| Segment {
            speaker: label.and_then(|l| speakers.iter().find(|s| s.label == l)).map(|s| s.id),
            ..seg
        })
        .collect();
    (speakers, segments)
}

/// Per-track transcripts merged into one final transcript ordered by time
/// (ties: earlier end first, then microphone before system), each segment
/// with its engine speaker label.
fn merge_labelled(
    meeting: Id<Meeting>,
    per_track: Vec<(Track, Vec<dint_plugin::TranscribedSegment>)>,
) -> Vec<(Segment, Option<String>)> {
    let mut out: Vec<(Segment, Option<String>)> = per_track
        .into_iter()
        .flat_map(|(track, segs)| {
            segs.into_iter().map(move |s| {
                let seg = Segment {
                    id: Id::new(),
                    meeting,
                    track,
                    speaker: None,
                    start_ms: s.start_ms,
                    end_ms: s.end_ms,
                    text: s.text,
                    state: SegmentState::Final,
                };
                (seg, s.speaker)
            })
        })
        .collect();
    let rank = |t: Track| match t {
        Track::Microphone => 0,
        Track::System => 1,
        Track::Mixed => 2,
    };
    out.sort_by_key(|(s, _)| (s.start_ms, s.end_ms, rank(s.track)));
    out
}

/// Transcript text for the summary; speaker-labelled when several tracks
/// ("Me" / "Others") or several diarized speakers contributed.
pub fn summary_transcript(segments: &[Segment], speakers: &[Speaker]) -> String {
    let multi = segments.iter().any(|s| s.track != segments[0].track || s.speaker.is_some());
    segments
        .iter()
        .map(|s| match segment_label(s, speakers).filter(|_| multi) {
            Some(l) => format!("{l}: {}", s.text),
            None => s.text.clone(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn track_label(t: Track) -> Option<String> {
    match t {
        Track::Microphone => Some("Me".into()),
        Track::System => Some("Others".into()),
        Track::Mixed => None,
    }
}

/// Label of a segment: its diarized speaker, else the track label.
pub fn segment_label(seg: &Segment, speakers: &[Speaker]) -> Option<String> {
    seg.speaker
        .and_then(|id| speakers.iter().find(|s| s.id == id))
        .map(Speaker::name)
        .or_else(|| track_label(seg.track))
}

fn export_doc(state: &AppState, id: &str) -> Result<ExportDoc, String> {
    let store = state.store();
    if let Ok(mid) = id.parse::<Id<Meeting>>()
        && let Some(m) = store.meeting(mid).map_err(|e| e.to_string())?
    {
        let segments = store.segments(mid).map_err(|e| e.to_string())?;
        let speakers = store.speakers(mid).map_err(|e| e.to_string())?;
        return Ok(ExportDoc {
            id: m.id.to_string(),
            kind: "meeting",
            title: m.title,
            started_at: iso(m.started_at),
            ended_at: m.ended_at.map(iso),
            status: Some(m.status.as_str().into()),
            source: Some(m.source.as_str().into()),
            summary: (!m.notes.is_empty()).then_some(m.notes),
            segments: segments
                .into_iter()
                .map(|s| ExportSegment {
                    start_ms: s.start_ms,
                    end_ms: s.end_ms,
                    speaker: segment_label(&s, &speakers),
                    text: s.text,
                })
                .collect(),
        });
    }
    if let Ok(did) = id.parse::<Id<dint_core::Dictation>>()
        && let Some(d) = store.dictation(did).map_err(|e| e.to_string())?
    {
        return Ok(ExportDoc {
            id: d.id.to_string(),
            kind: "dictation",
            title: d
                .target_app
                .clone()
                .map(|a| format!("Dictation in {a}"))
                .unwrap_or_else(|| "Dictation".into()),
            started_at: iso(d.created_at),
            ended_at: None,
            status: None,
            source: None,
            summary: None,
            segments: vec![ExportSegment {
                start_ms: 0,
                end_ms: u64::from(d.duration_ms).max(1000),
                speaker: None,
                text: d.final_text,
            }],
        });
    }
    Err("Meeting or dictation not found".into())
}

// --- crash recovery ----------------------------------------------------------

pub(crate) fn find_manifests_recursive(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if let Ok(found) = dint_capture::find_manifests(dir) {
        out.extend(found);
    }
    if depth == 0 {
        return;
    }
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                find_manifests_recursive(&e.path(), depth - 1, out);
            }
        }
    }
}

fn recover_all(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let mut manifests = Vec::new();
    find_manifests_recursive(&state.dirs.audio(), 2, &mut manifests);
    find_manifests_recursive(&video_dir(&state), 2, &mut manifests);
    for path in manifests {
        match dint_capture::recover_session(&path) {
            Ok(report) if report.was_interrupted => {
                tracing::info!(recording = %report.manifest.recording_id, "recovered interrupted session");
                attach_recovered(&state, &report);
            }
            Ok(_) => {}
            Err(e) => tracing::warn!(path = %path.display(), "session recovery failed: {e}"),
        }
    }
    if let Ok(ms) = dint_media::MediaStore::open(state.dirs.audio())
        && let Ok(rep) = ms.recover_partials()
    {
        for f in rep.recovered {
            tracing::info!(file = %f.relative_path, "recovered partial audio file");
        }
    }
    Ok(())
}

fn attach_recovered(state: &AppState, report: &dint_capture::RecoveryReport) {
    let Ok(rid) = report.manifest.recording_id.parse::<Id<Recording>>() else { return };
    let store = state.store();
    let Ok(Some(rec)) = store.recording(rid) else { return };
    let mut duration = 0;
    for t in &report.tracks {
        match t {
            dint_capture::TrackRecovery::Intact { path }
            | dint_capture::TrackRecovery::Repaired { path, .. } => {
                let d = match t {
                    dint_capture::TrackRecovery::Repaired { duration_ms, .. } => *duration_ms,
                    _ => dint_media::wav::wav_info(path).map(|i| i.duration_ms()).unwrap_or(0),
                };
                duration = duration.max(d);
                let Some(mid) = rec.meeting else { continue };
                let Some(rel) = relative_to(&state.dirs.audio(), path) else { continue };
                if store.audio_files(mid).is_ok_and(|v| v.iter().any(|a| a.relative_path == rel)) {
                    continue;
                }
                let info = dint_media::wav::wav_info(path).ok();
                let _ = store.insert_audio_file(&AudioFile {
                    id: Id::new(),
                    meeting: Some(mid),
                    track: recovered_track(path),
                    relative_path: rel,
                    sample_rate: info.as_ref().map_or(48_000, |i| i.sample_rate),
                    channels: 1,
                    duration_ms: d,
                    sha256: None,
                    created_at: dint_core::now(),
                });
            }
            dint_capture::TrackRecovery::External { part, path, .. } => match dint_video::repair_fmp4(part) {
                Ok(r) => {
                    let _ = std::fs::rename(part, path);
                    tracing::info!(fragments = r.fragments, "repaired video track");
                    screen::attach_recovered_video(&store, rid, path, &video_dir(state));
                }
                Err(e) => tracing::warn!("video repair failed: {e}"),
            },
            _ => {}
        }
    }
    let _ = store.mark_recording_recovered(rid, duration);
}

/// Audio track of a recovered file from its session file name
/// (`<recording>-<kind>.wav`, see `SessionConfig::track_path`).
fn recovered_track(path: &Path) -> Track {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if name.ends_with(&format!("-{}.wav", CoreTrack::System.as_str())) {
        Track::System
    } else {
        Track::Microphone
    }
}

// --- commands ---------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "Segment")]
pub struct SegmentDto {
    pub id: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub track: &'static str,
    pub speaker: Option<String>,
    /// Diarized speaker (see [`MeetingDetailDto::speakers`]).
    pub speaker_id: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "Speaker")]
pub struct SpeakerDto {
    pub id: String,
    /// Diarization label ("S1").
    pub label: String,
    /// Name shown in the transcript (user name or "Speaker 1").
    pub name: String,
    /// The name the user typed, if any.
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "MeetingAudio")]
pub struct AudioDto {
    pub id: String,
    pub track: &'static str,
    /// `audio/<relative>`: path for `dint-media://` and `waveform`.
    pub media_path: String,
    pub duration_ms: u64,
    pub exists: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "MeetingDetail")]
pub struct MeetingDetailDto {
    pub id: String,
    pub title: String,
    pub started_at: String,
    pub ended_at: Option<String>,
    #[ts(type = "\"recording\" | \"processing\" | \"ready\" | \"interrupted\" | \"failed\"")]
    pub status: &'static str,
    #[ts(type = "\"desktop\" | \"phone\" | \"import\"")]
    pub source: &'static str,
    pub notes: String,
    pub segments: Vec<SegmentDto>,
    pub speakers: Vec<SpeakerDto>,
    pub audio: Vec<AudioDto>,
}

fn parse_meeting(id: &str) -> CmdResult<Id<Meeting>> {
    id.parse::<Id<Meeting>>().map_err(|_| CmdError::from("invalid meeting id"))
}

#[tauri::command]
async fn meeting_start(app: AppHandle) -> CmdResult<String> {
    start_meeting(&app).map_err(CmdError::from)
}

#[tauri::command]
async fn meeting_stop(app: AppHandle) -> CmdResult<()> {
    stop_meeting(&app).map_err(CmdError::from)
}

#[tauri::command]
async fn meeting_pause(app: AppHandle, paused: bool) -> CmdResult<()> {
    pause_meeting(&app, paused).map_err(CmdError::from)
}

#[tauri::command]
fn meeting_status(meetings: State<'_, Meetings>) -> MeetingStatusDto {
    let active = lock(&meetings.active);
    let Some(a) = active.as_ref() else {
        return MeetingStatusDto { state: "idle".into(), mic_only: true, ..Default::default() };
    };
    let s = lock(&a.session);
    status_dto(&s, a.meeting, &lock(&a.warnings), a.live.is_some())
}

/// System-audio availability plus whether recording it is enabled.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "SystemAudioStatus")]
pub struct SystemAudioStatusDto {
    #[serde(flatten)]
    pub status: SystemAudioStatus,
    pub enabled: bool,
}

#[tauri::command]
async fn system_audio_status(state: State<'_, AppState>) -> CmdResult<SystemAudioStatusDto> {
    Ok(SystemAudioStatusDto {
        status: dint_capture::system_audio_status(),
        enabled: setting::<bool>(&state, SYSTEM_AUDIO_KEY).unwrap_or(true),
    })
}

/// Result of [`request_system_audio_permission`].
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "SystemAudioPermission")]
pub struct SystemAudioPermissionDto {
    /// The OS reports the permission as granted (to this process).
    pub granted: bool,
    #[serde(flatten)]
    pub status: SystemAudioStatus,
    /// What the user has to do next, if anything.
    pub message: Option<String>,
}

/// Follow-up text after a permission request (pure; tested).
fn permission_message(granted: bool, status: &SystemAudioStatus) -> Option<String> {
    match status {
        SystemAudioStatus::Unsupported { message } => Some(message.clone()),
        _ if granted && status.is_available() => None,
        _ if cfg!(target_os = "macos") => Some(
            "Allow Dint Voice under System Settings > Privacy & Security > Screen & System Audio Recording, \
             then quit and restart Dint Voice: macOS only applies the permission after a restart."
                .into(),
        ),
        SystemAudioStatus::NeedsPermission { message } => Some(message.clone()),
        SystemAudioStatus::Available => None,
    }
}

/// Ask the OS for the system-audio permission (macOS: Screen & System Audio
/// Recording prompt). Call from a user action.
#[tauri::command]
async fn request_system_audio_permission() -> CmdResult<SystemAudioPermissionDto> {
    let granted = tauri::async_runtime::spawn_blocking(dint_capture::request_system_audio_permission)
        .await
        .map_err(|e| CmdError::from(e.to_string()))?;
    let status = dint_capture::system_audio_status();
    let message = permission_message(granted, &status);
    Ok(SystemAudioPermissionDto { granted, status, message })
}

/// Run a native file dialog without blocking an async command thread: the
/// dialog API's callback form completes a oneshot channel that we await.
async fn dialog_path(
    show: impl FnOnce(Box<dyn FnOnce(Option<tauri_plugin_dialog::FilePath>) + Send>),
) -> CmdResult<Option<PathBuf>> {
    let (tx, mut rx) = tauri::async_runtime::channel(1);
    show(Box::new(move |p| {
        let _ = tx.try_send(p);
    }));
    match rx.recv().await.flatten() {
        Some(p) => Ok(Some(p.into_path()?)),
        None => Ok(None),
    }
}

#[tauri::command]
async fn get_meeting(state: State<'_, AppState>, id: String) -> CmdResult<MeetingDetailDto> {
    let mid = parse_meeting(&id)?;
    let store = state.store();
    let m = store.meeting(mid)?.ok_or_else(|| CmdError::from("meeting not found"))?;
    let speakers = store.speakers(mid)?;
    let segments = store
        .segments(mid)?
        .into_iter()
        .map(|s| SegmentDto {
            id: s.id.to_string(),
            start_ms: s.start_ms,
            end_ms: s.end_ms,
            track: s.track.as_str(),
            speaker: segment_label(&s, &speakers),
            speaker_id: s.speaker.map(|id| id.to_string()),
            text: s.text,
        })
        .collect();
    let mut speakers: Vec<SpeakerDto> = speakers
        .iter()
        .map(|s| SpeakerDto {
            id: s.id.to_string(),
            label: s.label.clone(),
            name: s.name(),
            display_name: s.display_name.clone(),
        })
        .collect();
    speakers.sort_by_key(|s| dint_store::speaker_order(&s.label));
    let audio = store
        .audio_files(mid)?
        .into_iter()
        .map(|a| AudioDto {
            id: a.id.to_string(),
            track: a.track.as_str(),
            exists: state.dirs.audio().join(&a.relative_path).is_file(),
            media_path: format!("audio/{}", a.relative_path),
            duration_ms: a.duration_ms,
        })
        .collect();
    Ok(MeetingDetailDto {
        id: m.id.to_string(),
        title: m.title,
        started_at: iso(m.started_at),
        ended_at: m.ended_at.map(iso),
        status: m.status.as_str(),
        source: m.source.as_str(),
        notes: m.notes,
        segments,
        speakers,
        audio,
    })
}

/// Name (or, with an empty name, un-name) a diarized speaker of a meeting.
#[tauri::command]
async fn rename_speaker(
    state: State<'_, AppState>,
    meeting_id: String,
    speaker_id: String,
    name: Option<String>,
) -> CmdResult<()> {
    let mid = parse_meeting(&meeting_id)?;
    let sid: Id<Speaker> = speaker_id.parse().map_err(|_| CmdError::from("invalid speaker id"))?;
    let name = name.as_deref().map(str::trim).filter(|n| !n.is_empty());
    if let Some(n) = name {
        // Names go into SRT/Markdown lines and the summary prompt verbatim.
        if n.chars().any(char::is_control) {
            return Err(CmdError::from("Name cannot contain line breaks or control characters"));
        }
        if n.chars().count() > 80 {
            return Err(CmdError::from("Name is too long (80 characters at most)"));
        }
    }
    if !state.store().rename_speaker(mid, sid, name)? {
        return Err(CmdError::from("speaker not found"));
    }
    Ok(())
}

#[tauri::command]
async fn update_meeting(
    state: State<'_, AppState>,
    id: String,
    title: String,
    notes: Option<String>,
) -> CmdResult<()> {
    let mid = parse_meeting(&id)?;
    let store = state.store();
    let m = store.meeting(mid)?.ok_or_else(|| CmdError::from("meeting not found"))?;
    let title = title.trim();
    let title = if title.is_empty() { m.title.as_str() } else { title };
    store.update_meeting_notes(mid, title, notes.as_deref().unwrap_or(&m.notes))?;
    Ok(())
}

#[tauri::command]
async fn delete_meeting(app: AppHandle, id: String) -> CmdResult<()> {
    let mid = parse_meeting(&id)?;
    if let Some(m) = app.try_state::<Meetings>()
        && lock(&m.active).as_ref().is_some_and(|a| a.meeting == mid)
    {
        return Err("Stop the recording before deleting it".into());
    }
    let state = app.state::<AppState>();
    let paths = state.store().delete_meeting(mid)?;
    let root = state.dirs.audio();
    for rel in paths {
        if let Ok(p) = crate::media::scoped_path(&root, &rel) {
            let _ = std::fs::remove_file(&p);
            let _ = std::fs::remove_file(dint_media::peaks::sidecar_path(&p));
        }
    }
    Ok(())
}

/// Pick an audio/video file and transcribe it in the background. Returns the
/// new meeting id (`None` = cancelled).
#[tauri::command]
async fn import_audio(app: AppHandle, path: Option<String>) -> CmdResult<Option<String>> {
    use tauri_plugin_dialog::DialogExt as _;
    let path = match path {
        Some(p) => PathBuf::from(p),
        None => {
            let dialog = app.dialog().file().set_title("Import audio").add_filter(
                "Audio and video",
                &["wav", "mp3", "m4a", "aac", "flac", "ogg", "opus", "mp4", "mov", "webm", "mkv"],
            );
            match dialog_path(|done| dialog.pick_file(done)).await? {
                Some(p) => p,
                None => return Ok(None),
            }
        }
    };
    let id = create_import_meeting(&app, &path)?;
    let app2 = app.clone();
    std::thread::spawn(move || {
        let _ = import_into(&app2, id, &path, None);
    });
    Ok(Some(id.to_string()))
}

/// Retry processing an interrupted or failed meeting from its saved audio.
#[tauri::command]
async fn recover_meeting(app: AppHandle, id: String) -> CmdResult<()> {
    let mid = parse_meeting(&id)?;
    let state = app.state::<AppState>();
    let audio: Vec<(Track, PathBuf)> = state
        .store()
        .audio_files(mid)?
        .into_iter()
        .map(|a| (a.track, state.dirs.audio().join(&a.relative_path)))
        .filter(|(_, p)| p.is_file())
        .collect();
    if audio.is_empty() {
        return Err("No audio could be recovered for this meeting".into());
    }
    state.store().set_meeting_status(mid, MeetingStatus::Processing, None)?;
    let app2 = app.clone();
    std::thread::spawn(move || {
        let _ = process_meeting(&app2, mid, &audio, None);
    });
    Ok(())
}

/// Export via a native save dialog; returns the saved path (`None` = cancelled).
#[tauri::command]
async fn export_meeting(app: AppHandle, id: String, format: String) -> CmdResult<Option<String>> {
    use tauri_plugin_dialog::DialogExt as _;
    let fmt = Format::parse(&format)?;
    let doc = export_doc(&app.state::<AppState>(), &id)?;
    let content = export::render(&doc, fmt)?;
    let name: String = doc
        .title
        .chars()
        .map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' { c } else { '_' })
        .collect();
    let dialog = app
        .dialog()
        .file()
        .set_title("Export transcript")
        .set_file_name(format!("{}.{}", name.trim(), fmt.extension()))
        .add_filter(fmt.extension().to_uppercase(), &[fmt.extension()]);
    let Some(path) = dialog_path(|done| dialog.save_file(done)).await? else {
        return Ok(None);
    };
    std::fs::write(&path, content.as_bytes())?;
    Ok(Some(path.display().to_string()))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "Device")]
pub struct DeviceDto {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "RecordingInfo")]
pub struct RecordingInfoDto {
    pub mic_devices: Vec<DeviceDto>,
    pub system_audio: bool,
    pub ffmpeg: Option<String>,
    pub screen_supported: bool,
    pub video_dir: String,
    pub diarize: DiarizeInfoDto,
}

/// Speaker detection model state for Settings → Recording.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "DiarizeInfo")]
pub struct DiarizeInfoDto {
    pub model: &'static str,
    pub name: &'static str,
    pub size_bytes: u64,
    pub installed: bool,
    /// A model download is running (shared slot with speech models).
    pub downloading: bool,
}

#[tauri::command]
async fn recording_info(app: AppHandle, state: State<'_, AppState>) -> CmdResult<RecordingInfoDto> {
    let mic_devices = dint_plugin::AudioSource::devices(&CpalMicrophone)
        .unwrap_or_default()
        .into_iter()
        .map(|d| DeviceDto { id: d.id, name: d.name, is_default: d.is_default })
        .collect();
    Ok(RecordingInfoDto {
        mic_devices,
        system_audio: matches!(dint_capture::system_audio_status(), SystemAudioStatus::Available),
        ffmpeg: dint_exec::find_on_path("ffmpeg").map(|p| p.display().to_string()),
        screen_supported: screen::SUPPORTED,
        video_dir: video_dir(&state).display().to_string(),
        diarize: diarize_info(&state, app.state::<crate::dictation::Runtime>().is_downloading()),
    })
}

fn diarize_info(state: &AppState, downloading: bool) -> DiarizeInfoDto {
    let id = dint_engine::default_diarize_model_id();
    let m = dint_engine::diarize::find(id).expect("default diarization model in catalog");
    DiarizeInfoDto {
        model: m.id,
        name: m.name,
        size_bytes: m.size_bytes,
        installed: dint_engine::is_installed(&state.dirs.models(), id),
        downloading,
    }
}

module_commands!(
    meeting_start,
    meeting_stop,
    meeting_pause,
    meeting_status,
    get_meeting,
    rename_speaker,
    update_meeting,
    delete_meeting,
    import_audio,
    recover_meeting,
    export_meeting,
    recording_info,
    system_audio_status,
    request_system_audio_permission,
    screen_targets,
    screen_start,
    screen_stop,
    screen_pause,
    screen_status,
    list_recordings,
    transcribe_recording,
    delete_recording_files,
    open_screen_permission,
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_track_fills_silence_instead_of_stalling() {
        let src: Arc<dyn SessionSource> =
            Arc::new(dint_capture::testing::ScriptedSource::new(Track::System, &[("system", true)]));
        let t = system_track(src);
        assert!(!t.required);
        assert!(matches!(t.idle, dint_capture::IdlePolicy::FillSilence { .. }));
        assert_eq!(mic_track(None).idle, dint_capture::IdlePolicy::Watchdog);
    }

    #[test]
    fn start_error_messages() {
        let busy =
            dint_capture::CaptureError::AlreadyRecording { holder: Some("recording x in pid 1".into()) };
        assert_eq!(start_error(&busy), OTHER_RECORDING);
        let other = dint_capture::CaptureError::Config("bad".into());
        assert!(start_error(&other).ends_with("(E_CONFIG)"));
    }

    #[test]
    fn permission_messages() {
        assert_eq!(permission_message(true, &SystemAudioStatus::Available), None);
        let unsupported = SystemAudioStatus::Unsupported { message: "old".into() };
        assert_eq!(permission_message(true, &unsupported).as_deref(), Some("old"));
        let needs = SystemAudioStatus::NeedsPermission { message: "allow".into() };
        let m = permission_message(false, &needs).unwrap();
        if cfg!(target_os = "macos") {
            assert!(m.contains("restart"), "{m}");
            // Granted but preflight still false until restart.
            assert!(permission_message(true, &needs).unwrap().contains("restart"));
        } else {
            assert_eq!(m, "allow");
        }
    }

    #[test]
    fn status_loop_detects_aborted_arming() {
        use dint_capture::testing::ScriptedSource;
        let dir = tempfile::tempdir().unwrap();
        let clock = dint_core::FakeClock::new(1_000_000_000);
        let mic = ScriptedSource::new(Track::Microphone, &[("builtin", true)]);
        let mut cfg = SessionConfig::new("r1", dir.path().join("a"), dir.path().join("lock"));
        cfg.sample_rate = 1000;
        let tracks = vec![TrackSpec::new(CoreTrack::Microphone, "mic", Arc::new(mic.clone()))];
        let mut s = RecordingSession::new(cfg, tracks, Arc::new(clock.clone())).unwrap();
        s.start().unwrap();
        assert_eq!(status_end(&s), StatusEnd::Running);
        mic.hang();
        clock.advance_ms(10_000);
        assert!(s.tick().is_err());
        match status_end(&s) {
            StatusEnd::Aborted { code, .. } => assert_eq!(code, "E_ARM_TIMEOUT"),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn status_loop_detects_finished_session() {
        use dint_capture::testing::ScriptedSource;
        let dir = tempfile::tempdir().unwrap();
        let clock = dint_core::FakeClock::new(1_000_000_000);
        let mic = ScriptedSource::new(Track::Microphone, &[("builtin", true)]);
        let mut cfg = SessionConfig::new("r2", dir.path().join("a"), dir.path().join("lock"));
        cfg.sample_rate = 1000;
        let tracks = vec![TrackSpec::new(CoreTrack::Microphone, "mic", Arc::new(mic.clone()))];
        let mut s = RecordingSession::new(cfg, tracks, Arc::new(clock.clone())).unwrap();
        s.start().unwrap();
        clock.advance_ms(10);
        mic.push(&[0.1; 10]);
        s.tick().unwrap();
        assert_eq!(s.state(), CoreState::Recording);
        assert_eq!(status_end(&s), StatusEnd::Running);
        s.stop(CoreStop::DiskFull).unwrap();
        assert_eq!(status_end(&s), StatusEnd::Finished(CoreStop::DiskFull));
    }

    #[test]
    fn session_config_from_settings() {
        let cfg = session_config("rid", "/tmp/a".into(), "/tmp/l".into(), 300, 120, 2);
        assert_eq!(cfg.recording_id, "rid");
        assert_eq!(cfg.sample_rate, 48_000);
        assert_eq!(cfg.disk.min_free_bytes, 300 * 1024 * 1024);
        assert_eq!(cfg.pause_keep_sources, Duration::from_secs(120));
        assert_eq!(cfg.all_sources_lost_after, Duration::from_secs(5), "clamped to a sane minimum");
        assert_eq!(cfg.track_path(CoreTrack::Microphone), PathBuf::from("/tmp/a/rid-microphone.wav"));
    }

    #[test]
    fn mic_track_device() {
        let t = mic_track(Some("default".into()));
        assert_eq!(t.device_id, None);
        assert!(t.required);
        assert_eq!(t.kind, CoreTrack::Microphone);
        let t = mic_track(Some("coreaudio:abc".into()));
        assert_eq!(t.device_id.as_deref(), Some("coreaudio:abc"));
    }

    #[test]
    fn track_specs_with_and_without_system_source() {
        use dint_capture::testing::ScriptedSource;
        let sys: Arc<dyn SessionSource> = Arc::new(ScriptedSource::new(Track::System, &[("out", true)]));
        let specs = track_specs(mic_track(None), Some(sys.clone()), true);
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[0].kind, CoreTrack::Microphone);
        assert!(specs[0].required);
        assert_eq!(specs[1].kind, CoreTrack::System);
        assert_eq!(specs[1].source_id, SYSTEM_SOURCE_ID);
        assert!(!specs[1].required, "system audio must never block the meeting");
        assert_eq!(track_specs(mic_track(None), Some(sys), false).len(), 1, "disabled in settings");
        assert_eq!(track_specs(mic_track(None), None, true).len(), 1, "unsupported platform");
        assert_eq!(store_kind(CoreTrack::System), TrackKind::System);
        assert_eq!(store_kind(CoreTrack::Microphone), TrackKind::Microphone);
    }

    #[test]
    fn system_audio_notes() {
        assert_eq!(system_audio_note(&SystemAudioStatus::Available, true), None);
        assert!(system_audio_note(&SystemAudioStatus::Available, false).unwrap().contains("off"));
        let n = system_audio_note(&SystemAudioStatus::NeedsPermission { message: "Allow it".into() }, true);
        assert_eq!(n.as_deref(), Some("Microphone only: Allow it"));
        assert!(!system_recording(None));
        assert!(!system_recording(Some(dint_capture::TrackStatus::Failed)));
        assert!(system_recording(Some(dint_capture::TrackStatus::Active)));
        assert!(system_recording(Some(dint_capture::TrackStatus::Degraded)));
    }

    #[test]
    fn merge_segments_by_time_with_speakers() {
        let seg = |a, b, t: &str| dint_plugin::TranscribedSegment {
            start_ms: a,
            end_ms: b,
            text: t.into(),
            speaker: None,
        };
        let mid: Id<Meeting> = Id::new();
        let (_, merged) = merge_with_speakers(
            mid,
            vec![
                (Track::Microphone, vec![seg(0, 2_000, "hi"), seg(5_000, 6_000, "fine")]),
                (Track::System, vec![seg(2_500, 4_000, "how are you"), seg(5_000, 5_500, "ok")]),
            ],
        );
        let order: Vec<_> = merged.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(order, ["hi", "how are you", "ok", "fine"]);
        assert!(merged.iter().all(|s| s.state == SegmentState::Final && s.meeting == mid));
        let labels: Vec<_> = merged.iter().map(|s| track_label(s.track)).collect();
        assert_eq!(labels[0].as_deref(), Some("Me"));
        assert_eq!(labels[1].as_deref(), Some("Others"));
        assert_eq!(summary_transcript(&merged, &[]), "Me: hi\nOthers: how are you\nOthers: ok\nMe: fine");
        let (_, mic_only) =
            merge_with_speakers(mid, vec![(Track::Microphone, vec![seg(0, 1, "a"), seg(1, 2, "b")])]);
        assert_eq!(summary_transcript(&mic_only, &[]), "a\nb");
        assert_eq!(summary_transcript(&[], &[]), "");
    }

    #[test]
    fn diarized_system_track_gets_speakers() {
        let seg = |a, b, t: &str| dint_plugin::TranscribedSegment {
            start_ms: a,
            end_ms: b,
            text: t.into(),
            speaker: None,
        };
        let turn = |start_ms, end_ms, speaker| dint_engine::SpeakerTurn { start_ms, end_ms, speaker };
        let mut system =
            vec![seg(1_000, 3_000, "hello"), seg(4_000, 6_000, "hi there"), seg(7_000, 8_000, "bye")];
        // The model's speaker 2 talks first; labels follow order of appearance.
        label_speakers(&mut system, &[turn(900, 3_100, 2), turn(3_900, 6_200, 1), turn(6_900, 8_000, 2)]);
        let labels: Vec<_> = system.iter().map(|s| s.speaker.as_deref()).collect();
        assert_eq!(labels, [Some("S1"), Some("S2"), Some("S1")]);

        let mid: Id<Meeting> = Id::new();
        let (speakers, merged) = merge_with_speakers(
            mid,
            vec![(Track::Microphone, vec![seg(3_200, 3_800, "me too")]), (Track::System, system)],
        );
        assert_eq!(speakers.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(), ["S1", "S2"]);
        assert!(speakers.iter().all(|s| s.meeting == mid));
        assert_eq!(
            summary_transcript(&merged, &speakers),
            "Speaker 1: hello\nMe: me too\nSpeaker 2: hi there\nSpeaker 1: bye"
        );
        let named: Vec<Speaker> = speakers
            .iter()
            .map(|s| Speaker { display_name: (s.label == "S2").then(|| "Bob".into()), ..s.clone() })
            .collect();
        assert_eq!(segment_label(&merged[2], &named).as_deref(), Some("Bob"));
        assert_eq!(segment_label(&merged[1], &named).as_deref(), Some("Me"));
    }

    #[test]
    fn single_voice_is_not_split() {
        // An engine label ("A") never survives: one voice is just "Others".
        let mut segs = vec![dint_plugin::TranscribedSegment {
            start_ms: 0,
            end_ms: 1_000,
            text: "solo".into(),
            speaker: Some("A".into()),
        }];
        clear_speakers(&mut segs);
        assert_eq!(segs[0].speaker, None);
        segs[0].speaker = Some("A".into());
        label_speakers(&mut segs, &[dint_engine::SpeakerTurn { start_ms: 0, end_ms: 1_000, speaker: 3 }]);
        assert_eq!(segs[0].speaker, None);
        label_speakers(&mut segs, &[]);
        assert_eq!(segs[0].speaker, None);
        let (speakers, merged) = merge_with_speakers(Id::new(), vec![(Track::System, segs)]);
        assert!(speakers.is_empty());
        assert_eq!(segment_label(&merged[0], &speakers).as_deref(), Some("Others"));
    }

    #[test]
    fn speaker_labels_sort_naturally() {
        let mut v = vec!["S10", "S2", "S1"];
        v.sort_by_key(|l| dint_store::speaker_order(l));
        assert_eq!(v, ["S1", "S2", "S10"]);
    }

    #[test]
    fn recovered_track_from_name() {
        assert_eq!(recovered_track(Path::new("/a/rid-system.wav")), Track::System);
        assert_eq!(recovered_track(Path::new("/a/rid-microphone.wav")), Track::Microphone);
    }

    #[test]
    fn status_payload_serialization() {
        let dto = MeetingStatusDto {
            state: "recording".into(),
            meeting_id: Some("m".into()),
            elapsed_ms: 5,
            level: 0.5,
            levels: vec![
                TrackLevelDto { track: "microphone", level: 0.5 },
                TrackLevelDto { track: "system", level: 0.25 },
            ],
            paused: false,
            warnings: vec![],
            mic_only: false,
            live_transcript: true,
            progress: None,
        };
        let v = serde_json::to_value(&dto).unwrap();
        assert_eq!(v["levels"][1]["track"], "system");
        assert_eq!(v["levels"][1]["level"], 0.25);
        assert_eq!(v["micOnly"], false);
        assert_eq!(v["liveTranscript"], true);
        assert!(v.get("progress").is_none(), "progress only while transcribing");
        let p =
            MeetingStatusDto { state: "processing".into(), progress: Some((3, 10)), ..Default::default() };
        assert_eq!(serde_json::to_value(&p).unwrap()["progress"], serde_json::json!([3, 10]));
        let s = serde_json::to_value(SystemAudioStatusDto {
            status: SystemAudioStatus::Unsupported { message: "no".into() },
            enabled: true,
        })
        .unwrap();
        assert_eq!(s, serde_json::json!({ "state": "unsupported", "message": "no", "enabled": true }));
    }

    #[test]
    fn finished_payload_serialization() {
        assert_eq!(
            serde_json::to_value(FinishedPayload::done("m")).unwrap(),
            serde_json::json!({ "id": "m" })
        );
        assert_eq!(
            serde_json::to_value(FinishedPayload::failed("m", "boom")).unwrap(),
            serde_json::json!({ "id": "m", "error": "boom" })
        );
        assert_eq!(
            serde_json::to_value(FinishedPayload::in_state("m", "processing")).unwrap(),
            serde_json::json!({ "id": "m", "state": "processing" })
        );
    }

    #[test]
    fn meter_scale() {
        assert_eq!(meter(-90.0), 0.0);
        assert_eq!(meter(0.0), 1.0);
        assert!((meter(-30.0) - 0.5).abs() < 1e-6);
        assert_eq!(meter(f32::NEG_INFINITY), 0.0);
    }

    #[test]
    fn summary_json_to_markdown() {
        let raw = r#"```json
{"title":"Budget","summary":"We set the budget.","decisions":["Go"],"action_items":[{"owner":"Ann","task":"Send mail","due":null}],"topics":[]}
```"#;
        let (title, md) = summary_markdown(raw);
        assert_eq!(title.as_deref(), Some("Budget"));
        assert!(md.starts_with("We set the budget."));
        assert!(md.contains("### Decisions\n\n- Go"));
        assert!(md.contains("- Send mail (Ann)"));
        assert!(!md.contains("Topics"));
        assert_eq!(summary_markdown("plain words"), (None, "plain words".into()));
    }

    #[test]
    fn relative_paths() {
        assert_eq!(
            relative_to(Path::new("/d/audio"), Path::new("/d/audio/2026/12/x.wav")).as_deref(),
            Some("2026/12/x.wav")
        );
        assert_eq!(relative_to(Path::new("/d/audio"), Path::new("/e/x.wav")), None);
    }

    #[test]
    fn notices_to_warnings() {
        let mut w = BTreeMap::new();
        apply_notice(
            &mut w,
            &SessionNotice::Level {
                track: CoreTrack::Microphone,
                warning: LevelWarning::Silence { secs: 5.0, rms_dbfs: -70.0 },
            },
        );
        assert!(w["level"].contains("5 s"));
        apply_notice(
            &mut w,
            &SessionNotice::Level { track: CoreTrack::Microphone, warning: LevelWarning::SoundResumed },
        );
        assert!(w.is_empty());
    }
}
