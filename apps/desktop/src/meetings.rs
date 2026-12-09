//! Meetings (plan 07, B-features): microphone recording with a reliable
//! capture session, accurate post-recording transcription, summary, export,
//! crash recovery, file import and screen recording (`screen`).

pub mod export;
pub mod screen;
pub mod transcribe;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dint_capture::{
    CpalMicrophone, LevelWarning, RecordingSession, SessionConfig, SessionNotice, SharedSession, Ticker,
    TrackSpec, spawn_ticker,
};
use dint_core::{
    AudioFile, Id, Meeting, MeetingSource, MeetingStatus, MonotonicClock, RecordingState as CoreState,
    Segment, SegmentState, StopReason as CoreStop, Track, TrackKind as CoreTrack,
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
const MIC_ONLY_NOTE: &str = "System audio is not captured yet: microphone only.";

/// Live state shared by meeting and screen recordings.
#[derive(Default)]
pub struct Meetings {
    active: Mutex<Option<Active>>,
    pub(crate) screen: Mutex<Option<screen::ActiveScreen>>,
}

struct Active {
    meeting: Id<Meeting>,
    recording: Id<Recording>,
    track: Id<RecordingTrack>,
    session: SharedSession,
    ticker: Option<Ticker>,
    stop_status: Arc<AtomicBool>,
    warnings: Arc<Mutex<BTreeMap<&'static str, String>>>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MeetingStatusDto {
    pub state: String,
    pub meeting_id: Option<String>,
    pub elapsed_ms: u64,
    /// Microphone level 0..1.
    pub level: f32,
    pub paused: bool,
    pub warnings: Vec<String>,
    pub mic_only: bool,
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

/// Start a meeting recording; returns the meeting id.
pub fn start_meeting(app: &AppHandle) -> Result<String, String> {
    let meetings = app.state::<Meetings>();
    let mut active = lock(&meetings.active);
    if active.is_some() {
        return Err("A meeting is already recording".into());
    }
    if lock(&meetings.screen).is_some() {
        return Err("A screen recording is running; stop it first".into());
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
    let cfg = session_config(&rid, media_dir, lock_path(&state), min_free, keep, lost);
    let spec = mic_track(device.clone());
    let mut session =
        RecordingSession::new(cfg, vec![spec], Arc::new(MonotonicClock::new())).map_err(|e| e.to_string())?;
    session.start().map_err(|e| format!("{} ({})", e, e.code()))?;
    {
        let s = state.store();
        let res = s.insert_meeting(&meeting).and_then(|_| s.start_recording(&rec)).and_then(|_| {
            s.insert_track(&RecordingTrack {
                id: Id::new(),
                recording: rec.id,
                kind: TrackKind::Microphone,
                audio_file: None,
                video_file: None,
                source: MIC_SOURCE_ID.into(),
                device_id: device,
                device_name: None,
                start_offset_ns: 0,
                status: TrackStatus::Active,
            })
        });
        if let Err(e) = res {
            let _ = session.cancel();
            return Err(format!("saving meeting: {e}"));
        }
    }
    let track = state.store().tracks(rec.id).ok().and_then(|t| t.first().map(|t| t.id)).unwrap_or_default();
    let session: SharedSession = Arc::new(Mutex::new(session));
    let ticker = spawn_ticker(session.clone(), Duration::from_millis(100)).map_err(|e| e.to_string())?;
    let stop_status = Arc::new(AtomicBool::new(false));
    let warnings = Arc::new(Mutex::new(BTreeMap::from([("system", MIC_ONLY_NOTE.to_owned())])));
    spawn_status(app.clone(), meeting.id, session.clone(), stop_status.clone(), warnings.clone());
    *active = Some(Active {
        meeting: meeting.id,
        recording: rec.id,
        track,
        session,
        ticker: Some(ticker),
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

pub fn stop_meeting(app: &AppHandle) -> Result<(), String> {
    stop_inner(app, CoreStop::User)
}

fn stop_inner(app: &AppHandle, reason: CoreStop) -> Result<(), String> {
    let meetings = app.state::<Meetings>();
    let Some(mut active) = lock(&meetings.active).take() else {
        return Err("No meeting is recording".into());
    };
    active.stop_status.store(true, Ordering::SeqCst);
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
        MeetingStatusDto { state: "processing".into(), mic_only: true, ..Default::default() },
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
            let _ = app.emit(
                FINISHED_EVENT,
                serde_json::json!({ "id": active.meeting.to_string(), "error": e.to_string() }),
            );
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
            if s.insert_audio_file(&af).is_ok() {
                let _ = s.set_track_files(active.track, Some(af.id), None);
                let _ = s.set_track_status(active.track, TrackStatus::Ended);
            }
            audio.push((track, t.path.clone()));
        }
        let _ = s.set_meeting_status(active.meeting, MeetingStatus::Processing, Some(dint_core::now()));
    }
    state.registry().emit(&Event::MeetingEnded { meeting: active.meeting });
    let (app2, id) = (app.clone(), active.meeting);
    std::thread::Builder::new()
        .name("dint-meeting-process".into())
        .spawn(move || {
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
    let _ = app.emit(FINISHED_EVENT, serde_json::json!({ "id": m.id.to_string(), "state": "processing" }));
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
                let st = s.state();
                let level = s.levels().first().map(|(_, l)| meter(l.rms_dbfs)).unwrap_or(0.0);
                let dto = MeetingStatusDto {
                    state: st.as_str().into(),
                    meeting_id: Some(meeting.to_string()),
                    elapsed_ms: s.active_duration().as_millis() as u64,
                    level,
                    paused: st == CoreState::Paused,
                    warnings: w.values().cloned().collect(),
                    mic_only: true,
                };
                let ended = s.finished().map(|f| f.stop_reason);
                (dto, ended)
            };
            let _ = app.emit(STATUS_EVENT, &dto);
            if let Some(reason) = ended {
                // The session stopped on its own (disk full, all sources lost).
                tracing::warn!(reason = reason.as_str(), "meeting session ended by itself");
                let _ = stop_inner(&app, reason);
                break;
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
    let _ = app.emit(FINISHED_EVENT, serde_json::json!({ "id": id.to_string(), "error": err }));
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
    let mut segments = Vec::new();
    for (track, path) in audio {
        let samples = transcribe::load_16k(path)?;
        let segs = transcribe::transcribe_samples(&engine, &model, &opts, &samples, |done, total| {
            let _ = app.emit(
                STATUS_EVENT,
                serde_json::json!({ "state": "processing", "meetingId": id.to_string(), "progress": [done, total] }),
            );
        })?;
        segments.extend(segs.into_iter().map(|s| Segment {
            id: Id::new(),
            meeting: id,
            track: *track,
            speaker: None,
            start_ms: s.start_ms,
            end_ms: s.end_ms,
            text: s.text,
            state: SegmentState::Final,
        }));
    }
    segments.sort_by_key(|s| s.start_ms);
    state.store().replace_with_final_segments(id, &segments).map_err(|e| e.to_string())?;

    let mut meeting = state.store().meeting(id).map_err(|e| e.to_string())?.ok_or("meeting deleted")?;
    let text: String = segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join("\n");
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
    let _ = app.emit(FINISHED_EVENT, serde_json::json!({ "id": id.to_string() }));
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
    for (plugin, err) in reg.export(&MeetingExport { meeting, segments, summary }) {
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

fn track_label(t: Track) -> Option<String> {
    match t {
        Track::Microphone => Some("Me".into()),
        Track::System => Some("Others".into()),
        Track::Mixed => None,
    }
}

fn export_doc(state: &AppState, id: &str) -> Result<ExportDoc, String> {
    let store = state.store();
    if let Ok(mid) = id.parse::<Id<Meeting>>()
        && let Some(m) = store.meeting(mid).map_err(|e| e.to_string())?
    {
        let segments = store.segments(mid).map_err(|e| e.to_string())?;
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
                    speaker: track_label(s.track),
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
                    track: Track::Microphone,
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

// --- commands ---------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentDto {
    pub id: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub track: &'static str,
    pub speaker: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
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
pub struct MeetingDetailDto {
    pub id: String,
    pub title: String,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub status: &'static str,
    pub source: &'static str,
    pub notes: String,
    pub segments: Vec<SegmentDto>,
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
    MeetingStatusDto {
        state: s.state().as_str().into(),
        meeting_id: Some(a.meeting.to_string()),
        elapsed_ms: s.active_duration().as_millis() as u64,
        level: s.levels().first().map(|(_, l)| meter(l.rms_dbfs)).unwrap_or(0.0),
        paused: s.state() == CoreState::Paused,
        warnings: lock(&a.warnings).values().cloned().collect(),
        mic_only: true,
    }
}

#[tauri::command]
async fn get_meeting(state: State<'_, AppState>, id: String) -> CmdResult<MeetingDetailDto> {
    let mid = parse_meeting(&id)?;
    let store = state.store();
    let m = store.meeting(mid)?.ok_or_else(|| CmdError::from("meeting not found"))?;
    let segments = store
        .segments(mid)?
        .into_iter()
        .map(|s| SegmentDto {
            id: s.id.to_string(),
            start_ms: s.start_ms,
            end_ms: s.end_ms,
            track: s.track.as_str(),
            speaker: track_label(s.track),
            text: s.text,
        })
        .collect();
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
        audio,
    })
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
            let Some(picked) = app
                .dialog()
                .file()
                .set_title("Import audio")
                .add_filter(
                    "Audio and video",
                    &["wav", "mp3", "m4a", "aac", "flac", "ogg", "opus", "mp4", "mov", "webm", "mkv"],
                )
                .blocking_pick_file()
            else {
                return Ok(None);
            };
            picked.into_path()?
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
    let Some(picked) = app
        .dialog()
        .file()
        .set_title("Export transcript")
        .set_file_name(format!("{}.{}", name.trim(), fmt.extension()))
        .add_filter(fmt.extension().to_uppercase(), &[fmt.extension()])
        .blocking_save_file()
    else {
        return Ok(None);
    };
    let path = picked.into_path()?;
    std::fs::write(&path, content.as_bytes())?;
    Ok(Some(path.display().to_string()))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceDto {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingInfoDto {
    pub mic_devices: Vec<DeviceDto>,
    pub system_audio: bool,
    pub ffmpeg: Option<String>,
    pub screen_supported: bool,
    pub video_dir: String,
}

#[tauri::command]
async fn recording_info(state: State<'_, AppState>) -> CmdResult<RecordingInfoDto> {
    use dint_plugin::AudioSource as _;
    let mic_devices = CpalMicrophone
        .devices()
        .unwrap_or_default()
        .into_iter()
        .map(|d| DeviceDto { id: d.id, name: d.name, is_default: d.is_default })
        .collect();
    Ok(RecordingInfoDto {
        mic_devices,
        system_audio: false,
        ffmpeg: dint_exec::find_on_path("ffmpeg").map(|p| p.display().to_string()),
        screen_supported: screen::SUPPORTED,
        video_dir: video_dir(&state).display().to_string(),
    })
}

module_commands!(
    meeting_start,
    meeting_stop,
    meeting_pause,
    meeting_status,
    get_meeting,
    update_meeting,
    delete_meeting,
    import_audio,
    recover_meeting,
    export_meeting,
    recording_info,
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
