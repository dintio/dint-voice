//! Meetings (plan 07, B-features): microphone + system-audio recording with a
//! reliable capture session (the `dint-recording` adapter), the live draft
//! transcript sink (`live`), crash recovery, screen recording (`screen`) and
//! the meeting commands. Transcription, diarization, summary, import and
//! export are the meeting pipeline in `dint-meetings` ([`TauriHost`] wires
//! its events, notifications and summaries to the app).

pub mod live;
pub mod screen;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use dint_capture::{
    CpalMicrophone, FinishedRecording, LevelWarning, RecordingSession, SYSTEM_SOURCE_ID, SessionNotice,
    SessionSource, SharedSession, SystemAudioStatus, TrackSpec,
};
use dint_core::{
    AudioFile, Id, Meeting, MeetingSource, MeetingStatus, RecordingState as CoreState, Speaker, Track,
    TrackKind as CoreTrack,
};
use dint_meetings::{FinishedPayload, Format, ImportOptions, MeetingPipeline, PipelineHost, segment_label};
use dint_notify::{Lang, Notification, NotificationKind};
use dint_plugin::{CompletionRequest, Event, TranscribeOptions};
use dint_recording::{
    ActiveKind, FailStage, Kind, KindAdapter, Phase, PostWork, PrepareCtx, Prepared, RecordingError,
};
use dint_store::{Recording, RecordingTrack, TrackStatus};
use serde::Serialize;
use tauri::{AppHandle, Emitter as _, Manager as _, State};

use crate::commands::{CmdError, CmdResult};
use crate::recording::StatusPayload;
use crate::state::AppState;
#[allow(clippy::wildcard_imports)]
use screen::*;

pub const STATUS_EVENT: &str = "meeting-status";
pub const FINISHED_EVENT: &str = "meeting-finished";
/// `recordings.device_id` for this desktop (one active session per device).
pub const DEVICE_ID: &str = "desktop";
const MIC_SOURCE_ID: &str = "io.dint.microphone/default";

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
    /// Recording only the system audio (no microphone track).
    pub system_only: bool,
    /// Live draft transcript is running.
    pub live_transcript: bool,
    /// `[done, total]` transcription chunks while processing (only then).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub progress: Option<(usize, usize)>,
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
    system_only: bool,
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
        system_only,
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

pub(crate) use dint_meetings::{iso, relative_to, year_month};

pub(crate) fn lock_path(state: &AppState) -> PathBuf {
    state.dirs.root().join("run").join("recording.lock")
}

pub(crate) fn video_dir(state: &AppState) -> PathBuf {
    state.dirs.root().join("video")
}

/// Typed setting (default when missing or unreadable).
pub(crate) fn setting<T: serde::de::DeserializeOwned>(
    state: &AppState,
    key: &dint_store::SettingKey<T>,
) -> T {
    state.store().get_or_default(key)
}

/// dBFS → 0..1 meter value (−60 dBFS = 0).
pub fn meter(dbfs: f32) -> f32 {
    if dbfs.is_finite() { ((dbfs + 60.0) / 60.0).clamp(0.0, 1.0) } else { 0.0 }
}

pub fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.clone();
    std::thread::Builder::new().name("dint-meeting-recovery".into()).spawn(move || {
        if let Err(e) = recover_all(&handle) {
            tracing::warn!("meeting recovery: {e}");
        }
        // Meetings started from the tray or a shortcut do not ask first; ask
        // once at launch so their system track does not record silence.
        if let Some(state) = handle.try_state::<AppState>()
            && setting(&state, &dint_store::keys::RECORDING_SYSTEM_AUDIO)
            && dint_capture::system_audio_needs_prompt()
        {
            let granted = dint_capture::request_system_audio_permission();
            tracing::info!(granted, "system audio permission asked at launch");
        }
    })?;
    Ok(())
}

/// Ask for System Audio Recording when never asked (a tap created while the
/// prompt is open records silence). `Ok(false)` = denied.
async fn ask_system_audio_first() -> CmdResult<bool> {
    if !dint_capture::system_audio_needs_prompt() {
        return Ok(true);
    }
    tauri::async_runtime::spawn_blocking(dint_capture::request_system_audio_permission)
        .await
        .map_err(|e| CmdError::from(e.to_string()))
}

// --- contract ---------------------------------------------------------------

/// Microphone track (pure; tested).
pub fn mic_track(device: Option<String>) -> TrackSpec {
    let device = device.filter(|d| !d.is_empty() && d != "default");
    TrackSpec::new(CoreTrack::Microphone, MIC_SOURCE_ID, Arc::new(CpalMicrophone)).device(device, None)
}

/// Optional system-audio track: failing to open it never stops the meeting.
pub fn system_track(source: Arc<dyn SessionSource>) -> TrackSpec {
    TrackSpec::new(CoreTrack::System, SYSTEM_SOURCE_ID, source).optional()
}

/// The only track of a system-audio-only recording (pure; tested): required,
/// so the recording fails clearly when system audio cannot start.
pub fn system_only_track(source: Arc<dyn SessionSource>) -> TrackSpec {
    TrackSpec::new(CoreTrack::System, SYSTEM_SOURCE_ID, source)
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

/// Start a meeting recording; returns the meeting id. Called by
/// `RecordingControl` (through `recording::AppSessions`) with the
/// dictation-exclusivity precheck; entry points go through the control.
pub fn start_meeting_with(
    app: &AppHandle,
    precheck: &dyn Fn() -> Result<(), RecordingError>,
) -> Result<String, RecordingError> {
    start_with_sources(app, precheck, Sources::MicAndSystem)
}

/// What a meeting recording captures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sources {
    /// Microphone plus (when enabled and available) system audio.
    MicAndSystem,
    /// Only what the Mac plays (a video, a call you only listen to): no
    /// microphone.
    SystemOnly,
}

/// Title of a new recording (pure; tested).
fn default_title(now: time::OffsetDateTime, sources: Sources) -> String {
    let t = dint_meetings::default_title(now);
    match sources {
        Sources::MicAndSystem => t,
        Sources::SystemOnly => t.replacen("Meeting", "System audio", 1),
    }
}

fn start_with_sources(
    app: &AppHandle,
    precheck: &dyn Fn() -> Result<(), RecordingError>,
    sources: Sources,
) -> Result<String, RecordingError> {
    let now = dint_core::now();
    let meeting = Meeting {
        id: Id::new(),
        title: default_title(now, sources),
        started_at: now,
        ended_at: None,
        status: MeetingStatus::Recording,
        source: MeetingSource::Desktop,
        notes: String::new(),
        updated_at: now,
    };
    let id = meeting.id;
    let adapter = MeetingAdapter { app: app.clone(), meeting, sources };
    crate::recording::controller(app).start_with(Box::new(adapter), precheck)?;
    tracing::info!(meeting = %id, "meeting recording started");
    Ok(id.to_string())
}

/// Builds a meeting recording: microphone plus (when enabled and
/// available) system audio, the `meetings` row and its track rows.
struct MeetingAdapter {
    app: AppHandle,
    meeting: Meeting,
    sources: Sources,
}

impl KindAdapter<StatusPayload> for MeetingAdapter {
    fn kind(&self) -> Kind {
        Kind::Meeting
    }

    fn row(&self, rec: &mut Recording) {
        rec.meeting = Some(self.meeting.id);
    }

    fn prepare(self: Box<Self>, ctx: &PrepareCtx) -> Result<Prepared<StatusPayload>, RecordingError> {
        let state = self.app.state::<AppState>();
        let media_dir = state.dirs.audio().join(year_month(self.meeting.started_at));
        std::fs::create_dir_all(&media_dir).map_err(|e| format!("creating audio folder: {e}"))?;
        let system_only = self.sources == Sources::SystemOnly;
        // Asking for a system-audio-only recording overrides the setting.
        let system_enabled = system_only || setting(&state, &dint_store::keys::RECORDING_SYSTEM_AUDIO);
        let live_enabled = setting(&state, &dint_store::keys::MEETINGS_LIVE_TRANSCRIPT);
        let system_source = if system_enabled { dint_capture::system_audio_source() } else { None };
        if system_only && system_source.is_none() {
            let why = match dint_capture::system_audio_status() {
                SystemAudioStatus::Unsupported { message }
                | SystemAudioStatus::NeedsPermission { message } => message,
                SystemAudioStatus::Available => "System audio capture is not available.".into(),
            };
            return Err(why.into());
        }
        let cfg = ctx.session_config(media_dir);
        let live_tracks: Vec<live::LiveTrack> = [CoreTrack::Microphone, CoreTrack::System]
            .into_iter()
            .filter(|k| match k {
                CoreTrack::Microphone => !system_only,
                _ => system_source.is_some(),
            })
            .filter_map(|k| {
                Some(live::LiveTrack {
                    track: k.audio_track()?,
                    path: cfg.track_path(k),
                    sample_rate: cfg.sample_rate,
                    format: cfg.wav_format,
                })
            })
            .collect();
        let device = ctx.settings.mic_device.clone();
        let specs = match (system_only, system_source) {
            (true, Some(src)) => vec![system_only_track(src)],
            (_, src) => track_specs(mic_track(device.clone()), src, system_enabled),
        };
        let session = RecordingSession::new(cfg, specs, ctx.clock.clone()).map_err(|e| e.to_string())?;
        let active = ActiveMeeting {
            app: self.app.clone(),
            meeting: self.meeting,
            device,
            system_enabled,
            system_only,
            tracks: Vec::new(),
            live_tracks: live_enabled.then_some(live_tracks),
            live: None,
            warnings: BTreeMap::new(),
            disk_notified: false,
        };
        Ok(Prepared { session, active: Box::new(active) })
    }
}

/// The live meeting recording.
struct ActiveMeeting {
    app: AppHandle,
    meeting: Meeting,
    /// Configured microphone (`None` = default), for the track row.
    device: Option<String>,
    system_enabled: bool,
    /// Recording only the system audio (no microphone track).
    system_only: bool,
    /// Store rows of the audio tracks, by capture track kind.
    tracks: Vec<(CoreTrack, Id<RecordingTrack>)>,
    /// Tracks for the live draft worker (`None` = live transcript off).
    live_tracks: Option<Vec<live::LiveTrack>>,
    live: Option<live::LiveWorker>,
    warnings: BTreeMap<&'static str, String>,
    disk_notified: bool,
}

fn idle_dto() -> MeetingStatusDto {
    MeetingStatusDto { state: "idle".into(), mic_only: true, ..Default::default() }
}

impl ActiveMeeting {
    /// Tracks and meeting failed (the recording row is the controller's).
    fn mark_failed(&self) {
        let state = self.app.state::<AppState>();
        let s = state.store();
        for (_, row) in &self.tracks {
            let _ = s.set_track_status(*row, TrackStatus::Failed);
        }
        let _ = s.set_meeting_status(self.meeting.id, MeetingStatus::Failed, Some(dint_core::now()));
    }

    fn notify_stopped(&self) {
        crate::ops::notify(
            &self.app,
            Notification::localized(NotificationKind::RecordingStopped { meeting: true }, Lang::En),
        );
    }
}

impl ActiveKind<StatusPayload> for ActiveMeeting {
    fn persist_before(&mut self, _rec: &Recording, _s: &RecordingSession) -> Result<(), String> {
        let state = self.app.state::<AppState>();
        state.store().insert_meeting(&self.meeting).map_err(|e| format!("saving meeting: {e}"))
    }

    fn persist_after(&mut self, rec: &Recording, session: &RecordingSession) -> Result<(), String> {
        let system_ok = system_recording(session.track_status(CoreTrack::System));
        self.tracks = if self.system_only { Vec::new() } else { vec![(CoreTrack::Microphone, Id::new())] };
        if system_ok {
            self.tracks.push((CoreTrack::System, Id::new()));
        }
        if let Some(t) = self.live_tracks.as_mut() {
            t.retain(|t| t.track == Track::Microphone || system_ok);
        }
        {
            let state = self.app.state::<AppState>();
            let s = state.store();
            for (kind, id) in &self.tracks {
                let mic = *kind == CoreTrack::Microphone;
                s.insert_track(&RecordingTrack {
                    id: *id,
                    recording: rec.id,
                    kind: (*kind).into(),
                    audio_file: None,
                    video_file: None,
                    source: if mic { MIC_SOURCE_ID.into() } else { SYSTEM_SOURCE_ID.into() },
                    device_id: if mic { self.device.clone() } else { None },
                    device_name: session.track_device(*kind).map(|d| d.name.clone()),
                    start_offset_ns: 0,
                    status: TrackStatus::Active,
                })
                .map_err(|e| format!("saving meeting: {e}"))?;
            }
        }
        if !system_ok && !self.system_only {
            let status = dint_capture::system_audio_status();
            let note = match (&status, self.system_enabled) {
                (SystemAudioStatus::Available, true) => {
                    Some("System audio could not be started: microphone only.".to_owned())
                }
                _ => system_audio_note(&status, self.system_enabled),
            };
            if let Some(n) = note {
                tracing::warn!("{n}");
                self.warnings.insert("system", n);
            }
        }
        Ok(())
    }

    fn on_started(&mut self, _s: &SharedSession) {
        let state = self.app.state::<AppState>();
        if let Some(tracks) = self.live_tracks.take() {
            self.live = start_live(&self.app, &state, self.meeting.id, tracks);
        }
        crate::ops::notify(
            &self.app,
            Notification::localized(NotificationKind::RecordingStarted { meeting: true }, Lang::En),
        );
        state
            .registry()
            .emit(&Event::MeetingStarted { meeting: self.meeting.id, title: self.meeting.title.clone() });
    }

    fn on_notices(&mut self, notices: &[SessionNotice]) {
        for n in notices {
            if self.system_only {
                apply_system_only_notice(&mut self.warnings, n);
            } else {
                apply_notice(&mut self.warnings, n);
            }
            if let SessionNotice::DiskLow { remaining, .. } = n
                && !self.disk_notified
            {
                self.disk_notified = true;
                crate::ops::notify(
                    &self.app,
                    Notification::new(
                        NotificationKind::Error { code: "E_LOW_DISK".into() },
                        "Low disk space",
                        format!("About {} min of recording left", remaining.as_secs() / 60),
                    ),
                );
            }
        }
    }

    fn status(&self, s: &RecordingSession) -> StatusPayload {
        StatusPayload::Meeting(status_dto(
            s,
            self.meeting.id,
            &self.warnings,
            self.live.is_some(),
            self.system_only,
        ))
    }

    fn phase_status(&self, phase: Phase, _error: Option<&str>) -> StatusPayload {
        StatusPayload::Meeting(match phase {
            Phase::Idle => idle_dto(),
            _ => MeetingStatusDto {
                state: phase.as_str().into(),
                mic_only: !self.system_only && self.tracks.len() < 2,
                system_only: self.system_only,
                ..Default::default()
            },
        })
    }

    fn before_stop(&mut self) {
        if let Some(w) = &self.live {
            w.signal_stop();
        }
    }

    fn finish(
        mut self: Box<Self>,
        f: &FinishedRecording,
        _t0_ns: Option<u64>,
    ) -> Result<PostWork<StatusPayload>, String> {
        self.notify_stopped();
        let state = self.app.state::<AppState>();
        let id = self.meeting.id;
        let mut audio = Vec::new();
        {
            let s = state.store();
            for t in &f.tracks {
                let Some(track) = t.kind.audio_track() else { continue };
                let Some(rel) = relative_to(&state.dirs.audio(), &t.path) else { continue };
                let af = AudioFile {
                    id: Id::new(),
                    meeting: Some(id),
                    track,
                    relative_path: rel,
                    sample_rate: 48_000,
                    channels: 1,
                    duration_ms: t.duration_ms,
                    sha256: dint_exec::sha256_file(&t.path).ok(),
                    created_at: dint_core::now(),
                };
                if s.insert_audio_file(&af).is_ok()
                    && let Some((_, row)) = self.tracks.iter().find(|(k, _)| *k == t.kind)
                {
                    let _ = s.set_track_files(*row, Some(af.id), None);
                    let _ = s.set_track_status(*row, TrackStatus::Ended);
                }
                audio.push((track, t.path.clone()));
            }
            let _ = s.set_meeting_status(id, MeetingStatus::Processing, Some(dint_core::now()));
        }
        state.registry().emit(&Event::MeetingEnded { meeting: id });
        let live_worker = self.live.take();
        let app = self.app.clone();
        Ok(Box::new(move || {
            // Let the draft worker finish its chunk so it cannot write drafts
            // after the final segments replaced them.
            if let Some(w) = live_worker {
                w.stop_and_join();
            }
            // Transcription can take minutes: not part of the bounded
            // shutdown wait (a meeting left `processing` is recovered).
            let spawned = std::thread::Builder::new().name("dint-meeting-process".into()).spawn(move || {
                process_meeting(&app, id, &audio);
            });
            if let Err(e) = spawned {
                tracing::error!("cannot start meeting processing: {e}");
            }
            None
        }))
    }

    fn fail(mut self: Box<Self>, stage: FailStage, code: &str, message: &str) {
        if let Some(w) = self.live.take() {
            w.signal_stop();
        }
        if stage == FailStage::Start {
            // Nothing was written.
            return;
        }
        tracing::warn!(meeting = %self.meeting.id, code, "meeting recording failed: {message}");
        self.mark_failed();
        match stage {
            FailStage::Arming => {
                let _ = self.app.emit(FINISHED_EVENT, FinishedPayload::failed(self.meeting.id, message));
                crate::ops::notify(
                    &self.app,
                    Notification::new(
                        NotificationKind::Error { code: code.into() },
                        "Meeting recording failed",
                        message,
                    ),
                );
            }
            FailStage::Stop => {
                self.notify_stopped();
                let _ = self.app.emit(FINISHED_EVENT, FinishedPayload::failed(self.meeting.id, message));
            }
            _ => {}
        }
    }
}

/// Start the live draft worker; `None` (with a log line) when no engine is usable.
fn start_live(
    app: &AppHandle,
    state: &AppState,
    meeting: Id<Meeting>,
    tracks: Vec<live::LiveTrack>,
) -> Option<live::LiveWorker> {
    let choice = match pipeline(state).pick_engine() {
        Ok(e) => e,
        Err(e) => {
            tracing::info!("live transcript disabled: {e}");
            return None;
        }
    };
    let languages: Vec<String> = setting(state, &dint_store::keys::DICTATION_LANGUAGES);
    let opts = TranscribeOptions { languages, vocabulary: Vec::new(), diarize: false };
    let engine = live::LiveEngine { engine: choice.engine, model: choice.model, opts };
    live::LiveWorker::spawn(
        live::AppLiveSink(app.clone()),
        meeting,
        tracks,
        engine,
        live::LiveConfig::default(),
    )
    .map_err(|e| tracing::warn!("live transcript worker: {e}"))
    .ok()
}

// --- pipeline (logic in `dint-meetings`) ---------------------------------------

/// The meeting pipeline over the app's store, data directories and registry.
pub(crate) fn pipeline(state: &AppState) -> MeetingPipeline<'_> {
    MeetingPipeline::new(&state.store, &state.dirs, &state.registry)
}

/// [`PipelineHost`] for the desktop app: progress as `meeting-status`,
/// `meeting-finished`, notifications through `ops`, summaries through the
/// app's AI resolver (`summary` task).
pub(crate) struct TauriHost(pub AppHandle);

impl PipelineHost for TauriHost {
    fn progress(&self, meeting: Id<Meeting>, done: usize, total: usize) {
        let _ = self.0.emit(
            STATUS_EVENT,
            MeetingStatusDto {
                state: "processing".into(),
                meeting_id: Some(meeting.to_string()),
                progress: Some((done, total)),
                ..Default::default()
            },
        );
    }

    fn finished(&self, payload: FinishedPayload) {
        let _ = self.0.emit(FINISHED_EVENT, payload);
    }

    fn notify(&self, notification: Notification) {
        crate::ops::notify(&self.0, notification);
    }

    fn summarise(&self, request: CompletionRequest) -> Result<String, String> {
        crate::ai::complete(&self.0, "summary", request).map(|r| r.text)
    }
}

/// Transcribe an audio file into a new meeting; returns the meeting id.
/// Blocks until transcription is done (the UI calls it on a worker thread).
pub fn transcribe_file(app: &AppHandle, path: &Path, language: Option<String>) -> Result<String, String> {
    let state = app.state::<AppState>();
    let id = pipeline(&state).import(path, &ImportOptions { language }, &TauriHost(app.clone()))?;
    Ok(id.to_string())
}

/// Transcribe `audio` of meeting `id` (blocking); ends `ready` or `failed`.
fn process_meeting(app: &AppHandle, id: Id<Meeting>, audio: &[(Track, PathBuf)]) {
    let state = app.state::<AppState>();
    let _ = pipeline(&state).process_audio(id, audio, &ImportOptions::default(), &TauriHost(app.clone()));
}

// --- helpers ------------------------------------------------------------------

/// Warnings of a system-audio-only recording (pure; tested). Quiet stretches
/// just mean nothing is playing, but pure digital silence usually means the
/// permission is missing, so that one is shown.
fn apply_system_only_notice(w: &mut BTreeMap<&'static str, String>, n: &SessionNotice) {
    match n {
        SessionNotice::Level { warning: LevelWarning::DigitalSilence { .. }, .. } => {
            w.insert(
                "level",
                "No system audio yet: nothing is playing, or Dint Voice is not allowed under System Settings > \
                 Privacy & Security > Screen & System Audio Recording > System Audio Recording Only."
                    .into(),
            );
        }
        SessionNotice::Level { warning: LevelWarning::SoundResumed, .. } => {
            w.remove("level");
        }
        SessionNotice::Level { .. } => {}
        SessionNotice::TrackStatus { status, .. } => match status {
            dint_capture::TrackStatus::Degraded => {
                w.insert("system-track", "System audio lost: recording silence until it returns".into());
            }
            dint_capture::TrackStatus::Failed => {
                w.insert("system-track", "System audio failed".into());
            }
            _ => {
                w.remove("system-track");
            }
        },
        other => apply_notice(w, other),
    }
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
    screen::sweep_mux_temps(&video_dir(&state), 2);
    crate::share::sweep_old(app);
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
    let wants_system =
        app.try_state::<AppState>().is_some_and(|s| setting(&s, &dint_store::keys::RECORDING_SYSTEM_AUDIO));
    if wants_system {
        // Denied is fine: the optional system track reports it and the mic still records.
        ask_system_audio_first().await?;
    }
    let control = crate::recording::control(&app);
    control.start(dint_recording::Mode::Recording(Kind::Meeting)).map_err(|e| CmdError::from(e.message))
}

/// Record only the system audio (a YouTube video, a webinar, a call you
/// listen to) and transcribe it like a meeting. No microphone.
#[tauri::command]
async fn system_audio_start(app: AppHandle) -> CmdResult<String> {
    if !ask_system_audio_first().await? {
        return Err(CmdError::from(SYSTEM_AUDIO_DENIED.to_owned()));
    }
    start_system_audio_only(&app).map_err(CmdError::from)
}

/// Shown when the OS denies System Audio Recording.
pub const SYSTEM_AUDIO_DENIED: &str = "Dint Voice is not allowed to record system audio. Allow it under System \
     Settings > Privacy & Security > Screen & System Audio Recording > System Audio Recording Only.";

/// Start a system-audio-only recording (no microphone); returns the
/// meeting id. Blocking: asks for the permission first when it was never
/// asked. Used by the shortcut, the overlay and the quick popup.
pub fn start_system_audio_blocking(app: &AppHandle) -> Result<String, String> {
    ensure_system_audio_ready()?;
    start_system_audio_only(app)
}

/// Ask for the permission when never asked, then check that system audio
/// can be captured here. Blocking (the macOS prompt).
pub fn ensure_system_audio_ready() -> Result<(), String> {
    if dint_capture::system_audio_needs_prompt() && !dint_capture::request_system_audio_permission() {
        return Err(SYSTEM_AUDIO_DENIED.to_owned());
    }
    system_audio_ready(&dint_capture::system_audio_status())
}

/// `Err` with the reason when system audio cannot be recorded (pure; tested).
fn system_audio_ready(status: &SystemAudioStatus) -> Result<(), String> {
    match status {
        SystemAudioStatus::Available => Ok(()),
        SystemAudioStatus::NeedsPermission { message } | SystemAudioStatus::Unsupported { message } => {
            Err(message.clone())
        }
    }
}

fn start_system_audio_only(app: &AppHandle) -> Result<String, String> {
    let handle = app.clone();
    crate::recording::control(app)
        .start_recording(Kind::Meeting, |precheck| start_with_sources(&handle, precheck, Sources::SystemOnly))
        .map_err(|e| e.message)
}

#[tauri::command]
async fn meeting_stop(app: AppHandle) -> CmdResult<()> {
    crate::recording::control(&app).stop(Some(Kind::Meeting)).map_err(|e| CmdError::from(e.message))
}

#[tauri::command]
async fn meeting_pause(app: AppHandle, paused: bool) -> CmdResult<()> {
    crate::recording::control(&app).pause(Some(Kind::Meeting), paused).map_err(|e| CmdError::from(e.message))
}

#[tauri::command]
async fn meeting_status(app: AppHandle) -> MeetingStatusDto {
    match crate::recording::controller(&app).status(Kind::Meeting) {
        Ok(Some(v)) => v.meeting().unwrap_or_else(idle_dto),
        Ok(None) => idle_dto(),
        Err(_) => MeetingStatusDto { state: "arming".into(), mic_only: true, ..Default::default() },
    }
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
        enabled: setting(&state, &dint_store::keys::RECORDING_SYSTEM_AUDIO),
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
/// `needs_restart`: a grant only applies after a restart (macOS < 14.2).
fn permission_message(granted: bool, status: &SystemAudioStatus, needs_restart: bool) -> Option<String> {
    match status {
        SystemAudioStatus::Unsupported { message } => Some(message.clone()),
        _ if granted && status.is_available() => None,
        _ if needs_restart => Some(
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
    let message = permission_message(granted, &status, dint_capture::system_audio_needs_restart());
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
    if let Some(rid) =
        app.try_state::<crate::recording::Recordings>().and_then(|r| r.0.active_recording(Kind::Meeting))
        && app.state::<AppState>().store().recording(rid)?.and_then(|r| r.meeting) == Some(mid)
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
    crate::share::forget_all(&app);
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
    let host = TauriHost(app.clone());
    let id = pipeline(&app.state::<AppState>()).create_import(&path, &host)?;
    let app2 = app.clone();
    std::thread::spawn(move || {
        let state = app2.state::<AppState>();
        let _ = pipeline(&state).import_into(id, &path, &ImportOptions::default(), &host);
    });
    Ok(Some(id.to_string()))
}

/// Run an AI button of the meeting page (`summary`, `action_items`,
/// `decisions`, `follow_up`) with the model of the `summary` task; returns
/// the markdown result. `summary` also stores it as the meeting notes.
#[tauri::command]
async fn meeting_ai_action(app: AppHandle, id: String, action: String) -> CmdResult<String> {
    let mid = parse_meeting(&id)?;
    let action = dint_meetings::MeetingAction::parse(&action)?;
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        pipeline(&state).run_action(mid, action, &TauriHost(app.clone()))
    })
    .await
    .map_err(CmdError::from)?
    .map_err(CmdError::from)
}

/// Retry processing an interrupted or failed meeting from its saved audio.
#[tauri::command]
async fn recover_meeting(app: AppHandle, id: String) -> CmdResult<()> {
    let mid = parse_meeting(&id)?;
    let state = app.state::<AppState>();
    let audio = pipeline(&state).saved_audio(mid)?;
    if audio.is_empty() {
        return Err("No audio could be recovered for this meeting".into());
    }
    state.store().set_meeting_status(mid, MeetingStatus::Processing, None)?;
    let app2 = app.clone();
    std::thread::spawn(move || {
        process_meeting(&app2, mid, &audio);
    });
    Ok(())
}

/// ffmpeg arguments: any audio → mono AAC in an M4A (pure; tested). Much
/// smaller than WAV for Mail, Messages and AirDrop.
pub(crate) fn m4a_args(input: &Path, out: &Path) -> Vec<std::ffi::OsString> {
    vec![
        "-hide_banner".into(),
        "-nostdin".into(),
        "-y".into(),
        "-i".into(),
        dint_exec::path_arg(input),
        "-vn".into(),
        "-ac".into(),
        "1".into(),
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        "96k".into(),
        "-movflags".into(),
        "+faststart".into(),
        dint_exec::path_arg(out),
    ]
}

/// One shareable audio file of a meeting in a fresh staging folder: its
/// tracks (microphone + system audio) mixed, as M4A when ffmpeg is there,
/// otherwise as WAV. Returns the path and its extension.
fn meeting_audio_file(app: &AppHandle, id: &str) -> CmdResult<(PathBuf, &'static str)> {
    let mid = parse_meeting(id)?;
    let state = app.state::<AppState>();
    let m = state.store().meeting(mid)?.ok_or_else(|| CmdError::from("meeting not found"))?;
    match m.status {
        MeetingStatus::Recording => return Err("Stop the recording first".into()),
        // Interrupted tracks may still have unrepaired WAV headers (0 frames).
        MeetingStatus::Interrupted => return Err("Recover this meeting first.".into()),
        _ => {}
    }
    let root = state.dirs.audio();
    let tracks: Vec<PathBuf> = state
        .store()
        .audio_files(mid)?
        .into_iter()
        .filter_map(|a| crate::media::scoped_path(&root, &a.relative_path).ok())
        .filter(|p| p.is_file())
        .collect();
    if tracks.is_empty() {
        return Err("This meeting has no audio (it was deleted).".into());
    }
    let dir = crate::share::stage_dir(app)?;
    let encoder = dint_exec::approve_from_path("ffmpeg", "ffmpeg", None).ok().map(|tool| {
        move |wav: &Path, m4a: &Path| -> Result<(), String> {
            let reg = dint_exec::ToolRegistry::new();
            let tool_id = tool.id.clone();
            reg.register(tool).map_err(|e| e.to_string())?;
            dint_meetings::transcribe::run_ffmpeg(
                &reg,
                &tool_id,
                &m4a_args(wav, m4a),
                std::time::Duration::from_secs(1800),
            )
        }
    });
    Ok(mixed_audio_in(&dir, &crate::share::file_stem(&m.title), &tracks, encoder)?)
}

/// Mix `tracks` into `<dir>/<stem>.wav`, then encode it to `.m4a` with
/// `encode` when given (fs; tested). Falls back to the WAV when encoding
/// fails; removes `dir` when there is nothing usable.
pub(crate) fn mixed_audio_in(
    dir: &Path,
    stem: &str,
    tracks: &[PathBuf],
    encode: Option<impl FnOnce(&Path, &Path) -> Result<(), String>>,
) -> Result<(PathBuf, &'static str), String> {
    let mix = dir.join(format!("{stem}.wav"));
    let refs: Vec<&Path> = tracks.iter().map(PathBuf::as_path).collect();
    let mixed = dint_media::wav::mix_to_wav(&refs, &mix, dint_media::SampleFormat::Int16)
        .map_err(|e| format!("Could not mix the audio: {e}"))
        .and_then(
            |info| if info.frames == 0 { Err("This meeting's audio is empty.".to_owned()) } else { Ok(()) },
        );
    if let Err(e) = mixed {
        let _ = std::fs::remove_dir_all(dir);
        return Err(e);
    }
    let Some(encode) = encode else { return Ok((mix, "wav")) };
    let m4a = dir.join(format!("{stem}.m4a"));
    match encode(&mix, &m4a) {
        Ok(()) if m4a.is_file() => {
            let _ = std::fs::remove_file(&mix);
            Ok((m4a, "m4a"))
        }
        r => {
            tracing::warn!(error = ?r.err(), "m4a encode failed; using WAV");
            let _ = std::fs::remove_file(&m4a);
            Ok((mix, "wav"))
        }
    }
}

/// Save the meeting's audio (all tracks mixed) via a native save dialog;
/// returns the saved path (`None` = cancelled).
#[tauri::command]
async fn save_meeting_audio(app: AppHandle, id: String) -> CmdResult<Option<String>> {
    let a = app.clone();
    let (file, ext) = tauri::async_runtime::spawn_blocking(move || meeting_audio_file(&a, &id))
        .await
        .map_err(CmdError::from)??;
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let r = crate::share::save_copy(&app, "Save meeting audio", file.clone(), name, ext).await;
    if let Some(dir) = file.parent() {
        let _ = std::fs::remove_dir_all(dir);
    }
    r
}

/// Share the meeting's audio (all tracks mixed) with the macOS share sheet.
#[tauri::command]
async fn share_meeting_audio(
    app: AppHandle,
    window: tauri::WebviewWindow,
    id: String,
    anchor: crate::share::AnchorArg,
) -> CmdResult<()> {
    let a = app.clone();
    let (file, _) = tauri::async_runtime::spawn_blocking(move || meeting_audio_file(&a, &id))
        .await
        .map_err(CmdError::from)??;
    crate::share::show(window, vec![crate::share::ShareItem::File(file)], anchor).await
}

/// Share the meeting's transcript (and summary) as plain text.
#[tauri::command]
async fn share_meeting_transcript(
    app: AppHandle,
    window: tauri::WebviewWindow,
    id: String,
    anchor: crate::share::AnchorArg,
) -> CmdResult<()> {
    let doc = dint_meetings::export_doc(&app.state::<AppState>().store(), &id)?;
    if doc.segments.is_empty() && doc.summary.as_deref().is_none_or(|s| s.trim().is_empty()) {
        return Err("This meeting has no transcript yet.".into());
    }
    let text = dint_meetings::export::render(&doc, Format::Txt)?;
    crate::share::show(window, vec![crate::share::ShareItem::Text(text)], anchor).await
}

/// Export via a native save dialog; returns the saved path (`None` = cancelled).
#[tauri::command]
async fn export_meeting(app: AppHandle, id: String, format: String) -> CmdResult<Option<String>> {
    use tauri_plugin_dialog::DialogExt as _;
    let fmt = Format::parse(&format)?;
    let doc = dint_meetings::export_doc(&app.state::<AppState>().store(), &id)?;
    let content = dint_meetings::export::render(&doc, fmt)?;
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
    system_audio_start,
    meeting_stop,
    meeting_pause,
    meeting_status,
    get_meeting,
    rename_speaker,
    update_meeting,
    delete_meeting,
    import_audio,
    recover_meeting,
    meeting_ai_action,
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
    save_recording,
    share_recording,
    save_meeting_audio,
    share_meeting_audio,
    share_meeting_transcript,
    open_screen_permission,
);

#[cfg(test)]
mod tests {
    use super::*;

    fn write_test_wav(path: &Path, samples: Vec<f32>) {
        dint_media::wav::write_wav(
            path,
            &dint_media::AudioBuf::new(8000, samples),
            dint_media::SampleFormat::Float32,
        )
        .unwrap();
    }

    type Encoder = fn(&Path, &Path) -> Result<(), String>;

    #[test]
    fn meeting_audio_is_mixed_then_encoded_or_kept_as_wav() {
        let tmp = tempfile::tempdir().unwrap();
        let (mic, sys) = (tmp.path().join("m-microphone.wav"), tmp.path().join("m-system.wav"));
        write_test_wav(&mic, vec![0.25; 800]);
        write_test_wav(&sys, vec![0.25; 1600]);
        let tracks = vec![mic, sys];

        // No ffmpeg: the mixed WAV, as long as the longest track.
        let dir = tmp.path().join("a");
        std::fs::create_dir(&dir).unwrap();
        let (f, ext) = mixed_audio_in(&dir, "Standup", &tracks, None::<Encoder>).unwrap();
        assert_eq!((f.file_name().unwrap().to_str().unwrap(), ext), ("Standup.wav", "wav"));
        let m = dint_media::wav::read_wav(&f).unwrap();
        assert_eq!(m.len(), 1600);
        assert!((m.samples[0] - 0.5).abs() < 1e-3, "both tracks are in the mix");

        // Encoder works: only the M4A is left.
        let dir = tmp.path().join("b");
        std::fs::create_dir(&dir).unwrap();
        let enc: Encoder = |_, out| std::fs::write(out, b"m4a").map_err(|e| e.to_string());
        let (f, ext) = mixed_audio_in(&dir, "Standup", &tracks, Some(enc)).unwrap();
        assert_eq!((f.file_name().unwrap().to_str().unwrap(), ext), ("Standup.m4a", "m4a"));
        assert!(!dir.join("Standup.wav").exists(), "the WAV is removed");

        // Encoder fails (half-written output): fall back to the WAV, no leftover.
        let dir = tmp.path().join("c");
        std::fs::create_dir(&dir).unwrap();
        let bad: Encoder = |_, out| {
            std::fs::write(out, b"partial").unwrap();
            Err("ffmpeg failed".into())
        };
        let (f, ext) = mixed_audio_in(&dir, "Standup", &tracks, Some(bad)).unwrap();
        assert_eq!(ext, "wav");
        assert!(f.is_file() && !dir.join("Standup.m4a").exists());
    }

    #[test]
    fn empty_or_broken_meeting_audio_is_an_error_and_leaves_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let empty = tmp.path().join("empty.wav");
        write_test_wav(&empty, vec![]);
        let dir = tmp.path().join("stage");
        std::fs::create_dir(&dir).unwrap();
        let e = mixed_audio_in(&dir, "x", &[empty], None::<Encoder>).unwrap_err();
        assert!(e.contains("empty"), "{e}");
        assert!(!dir.exists(), "stage removed");

        let broken = tmp.path().join("broken.wav");
        std::fs::write(&broken, b"not a wav").unwrap();
        std::fs::create_dir(&dir).unwrap();
        let e = mixed_audio_in(&dir, "x", &[broken], None::<Encoder>).unwrap_err();
        assert!(e.starts_with("Could not mix"), "{e}");
        assert!(!dir.exists());
    }

    #[test]
    fn m4a_args_encode_mono_aac_and_guard_dashes() {
        let a = m4a_args(Path::new("-mix.wav"), Path::new("/s/Meeting.m4a"));
        let s: Vec<String> = a.iter().map(|x| x.to_string_lossy().into_owned()).collect();
        let pos = |x: &str| s.iter().position(|a| a == x).unwrap();
        assert_eq!(s[pos("-c:a") + 1], "aac");
        assert_eq!(s[pos("-ac") + 1], "1");
        assert!(s.contains(&Path::new(".").join("-mix.wav").to_string_lossy().into_owned()));
        assert_eq!(s.last().unwrap(), "/s/Meeting.m4a");
    }
    use dint_store::TrackKind;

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
    fn permission_messages() {
        assert_eq!(permission_message(true, &SystemAudioStatus::Available, true), None);
        let unsupported = SystemAudioStatus::Unsupported { message: "old".into() };
        assert_eq!(permission_message(true, &unsupported, true).as_deref(), Some("old"));
        let needs = SystemAudioStatus::NeedsPermission { message: "allow".into() };
        // ScreenCaptureKit (macOS < 14.2): grants apply after a restart.
        let m = permission_message(false, &needs, true).unwrap();
        assert!(m.contains("restart"), "{m}");
        assert!(permission_message(true, &needs, true).unwrap().contains("restart"));
        // Process taps / other platforms: the status message, no restart.
        assert_eq!(permission_message(false, &needs, false).as_deref(), Some("allow"));
        assert_eq!(permission_message(true, &SystemAudioStatus::Available, false), None);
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
        assert_eq!(TrackKind::from(CoreTrack::System), TrackKind::System);
        assert_eq!(TrackKind::from(CoreTrack::Microphone), TrackKind::Microphone);
    }

    #[test]
    fn system_only_recording() {
        use dint_capture::testing::ScriptedSource;
        let sys: Arc<dyn SessionSource> = Arc::new(ScriptedSource::new(Track::System, &[("out", true)]));
        let t = system_only_track(sys);
        assert_eq!(t.kind, CoreTrack::System);
        assert!(t.required, "the only track must start");
        assert!(matches!(t.idle, dint_capture::IdlePolicy::FillSilence { .. }));
        let now = dint_core::now();
        assert!(default_title(now, Sources::MicAndSystem).starts_with("Meeting "));
        assert!(default_title(now, Sources::SystemOnly).starts_with("System audio "));
    }

    #[test]
    fn system_audio_readiness() {
        assert_eq!(system_audio_ready(&SystemAudioStatus::Available), Ok(()));
        let needs = SystemAudioStatus::NeedsPermission { message: "Allow it".into() };
        assert_eq!(system_audio_ready(&needs).unwrap_err(), "Allow it");
        let none = SystemAudioStatus::Unsupported { message: "No monitor device".into() };
        assert_eq!(system_audio_ready(&none).unwrap_err(), "No monitor device");
    }

    #[test]
    fn system_only_notices() {
        let level = |warning| SessionNotice::Level { track: CoreTrack::System, warning };
        let mut w = BTreeMap::new();
        apply_system_only_notice(&mut w, &level(LevelWarning::Silence { secs: 30.0, rms_dbfs: -80.0 }));
        assert!(w.is_empty(), "a quiet video is not a problem");
        apply_system_only_notice(&mut w, &level(LevelWarning::DigitalSilence { secs: 5.0 }));
        assert!(w["level"].contains("System Audio Recording Only"));
        apply_system_only_notice(&mut w, &level(LevelWarning::SoundResumed));
        assert!(w.is_empty());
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
            system_only: false,
            live_transcript: true,
            progress: None,
        };
        let v = serde_json::to_value(&dto).unwrap();
        assert_eq!(v["levels"][1]["track"], "system");
        assert_eq!(v["levels"][1]["level"], 0.25);
        assert_eq!(v["micOnly"], false);
        assert_eq!(v["systemOnly"], false);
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
    fn meter_scale() {
        assert_eq!(meter(-90.0), 0.0);
        assert_eq!(meter(0.0), 1.0);
        assert!((meter(-30.0) - 0.5).abs() < 1e-6);
        assert_eq!(meter(f32::NEG_INFINITY), 0.0);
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
