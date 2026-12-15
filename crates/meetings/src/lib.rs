//! The meeting pipeline (framework neutral, no Tauri): what happens to a
//! meeting's audio after it was recorded or imported.
//!
//! - [`MeetingPipeline::process`] / [`MeetingPipeline::process_audio`]:
//!   accurate transcription per track ([`transcribe`]), diarization of the
//!   system / mixed track, merge by time ([`transcript`]), the LLM summary,
//!   status `ready` (or `failed`), the plugin `MeetingReady` event and the
//!   registered exporters.
//! - [`MeetingPipeline::import`]: copy any audio/video file (ffmpeg through
//!   `dint-exec` for non-WAV) into a new `import` meeting and process it.
//! - [`export()`] / [`export_doc`]: a meeting or dictation as
//!   `md|txt|srt|vtt|json` ([`export`] module), straight from a [`Store`].
//! - [`live`]: the live draft worker that transcribes while a meeting records.
//!
//! The host (desktop app, CLI, tests) supplies a [`PipelineHost`]: progress
//! and finished events, notifications and the summary completion.

pub mod export;
pub mod live;
pub mod transcribe;
pub mod transcript;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard};

use dint_core::{AudioFile, Id, Meeting, MeetingSource, MeetingStatus, Track};
use dint_notify::{Lang, Notification, NotificationKind};
use dint_plugin::{CompletionRequest, Event, MeetingExport, Registry, SpeechEngine, TranscribeOptions};
use dint_store::{DataDirs, Store, keys};
use serde::Serialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

pub use export::{ExportDoc, ExportSegment, Format};
pub use transcript::{
    MeetingAction, action_request, label_speakers, merge_with_speakers, segment_label, summary_markdown,
    summary_request, summary_transcript, track_label,
};

/// Errors are user-facing messages (shown in the UI and the CLI).
pub type Result<T> = std::result::Result<T, String>;

/// Payload of the `*-finished` events (meeting, screen, camera): the meeting
/// or recording id, plus why it failed or what it is doing now.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FinishedPayload {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub error: Option<String>,
    /// Set when the item is not done yet (e.g. `processing` after an import).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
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

/// What the pipeline needs from its host. Implementations must be cheap and
/// non-blocking except [`PipelineHost::summarise`].
pub trait PipelineHost: Send + Sync {
    /// Transcription progress of `meeting`: `done` of `total` chunks over all tracks.
    fn progress(&self, meeting: Id<Meeting>, done: usize, total: usize);
    /// A meeting finished (ready / failed) or changed state (`processing` after an import).
    fn finished(&self, payload: FinishedPayload);
    /// A user notification (the host applies its notification policy).
    fn notify(&self, notification: Notification);
    /// Run the summary completion (`summary` task); returns the raw model text.
    fn summarise(&self, request: CompletionRequest) -> Result<String>;
}

/// Speech engine (registry id, engine, model) for a transcription pass.
#[derive(Clone)]
pub struct EngineChoice {
    pub id: String,
    pub engine: Arc<dyn SpeechEngine>,
    pub model: String,
}

/// Options for [`MeetingPipeline::import`] and [`MeetingPipeline::process_audio`].
#[derive(Debug, Clone, Default)]
pub struct ImportOptions {
    /// Language code; `None` / empty = the dictation languages setting.
    pub language: Option<String>,
}

/// The meeting pipeline over a store, the data directories and the plugin
/// registry. Cheap to build; borrows the host's shared state.
pub struct MeetingPipeline<'a> {
    store: &'a Mutex<Store>,
    dirs: &'a DataDirs,
    registry: &'a RwLock<Registry>,
}

impl<'a> MeetingPipeline<'a> {
    pub fn new(store: &'a Mutex<Store>, dirs: &'a DataDirs, registry: &'a RwLock<Registry>) -> Self {
        Self { store, dirs, registry }
    }

    fn store(&self) -> MutexGuard<'a, Store> {
        self.store.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn registry(&self) -> RwLockReadGuard<'a, Registry> {
        self.registry.read().unwrap_or_else(|e| e.into_inner())
    }

    /// Engine and model for the accurate pass (and the live drafts): the
    /// cloud STT engine when Settings → AI chose it, else the local engine
    /// with the installed dictation model.
    pub fn pick_engine(&self) -> Result<EngineChoice> {
        let (settings, model) = {
            let store = self.store();
            (dint_ai::AiSettings::load(&store), local_model_id(&store))
        };
        let reg = self.registry();
        if let Some(choice) = dint_ai::stt_choice(&settings, &|id| reg.speech_engine(id).is_some())
            && let Some(engine) = reg.speech_engine(&choice.engine)
        {
            let model = Some(choice.model)
                .filter(|m| !m.is_empty())
                .or_else(|| engine.models().first().map(|m| m.id.clone()))
                .unwrap_or_default();
            return Ok(EngineChoice { id: choice.engine, engine, model });
        }
        let id = dint_engine::local_engine_id();
        let engine = reg.speech_engine(&id).ok_or("The local speech engine is not available")?;
        if !dint_engine::is_installed(&self.dirs.models(), &model) {
            return Err(format!(
                "Speech model {model} is not installed. Download it in Settings → Dictation."
            ));
        }
        Ok(EngineChoice { id, engine, model })
    }

    /// The installed diarization model, when speaker detection is enabled.
    fn diarize_model(&self) -> Option<String> {
        if !self.store().get_or_default(&keys::MEETINGS_DIARIZE) {
            return None;
        }
        let id = dint_engine::default_diarize_model_id();
        dint_engine::is_installed(&self.dirs.models(), id).then(|| id.to_owned())
    }

    /// The saved audio files of a meeting that still exist on disk.
    pub fn saved_audio(&self, id: Id<Meeting>) -> Result<Vec<(Track, PathBuf)>> {
        let files = self.store().audio_files(id).map_err(|e| e.to_string())?;
        let root = self.dirs.audio();
        Ok(files
            .into_iter()
            .map(|a| (a.track, root.join(&a.relative_path)))
            .filter(|(_, p)| p.is_file())
            .collect())
    }

    /// Transcribe + summarise a meeting from its saved audio files.
    pub fn process(&self, id: Id<Meeting>, host: &dyn PipelineHost) -> Result<()> {
        let audio = match self.saved_audio(id) {
            Ok(a) => a,
            Err(e) => {
                self.fail(id, &e, host);
                return Err(e);
            }
        };
        self.process_audio(id, &audio, &ImportOptions::default(), host)
    }

    /// Transcribe + summarise `audio` (one file per track); the meeting ends
    /// `ready` or `failed` (with a `finished` event either way).
    pub fn process_audio(
        &self,
        id: Id<Meeting>,
        audio: &[(Track, PathBuf)],
        opts: &ImportOptions,
        host: &dyn PipelineHost,
    ) -> Result<()> {
        let r = self.process_inner(id, audio, opts.language.clone(), host);
        if let Err(e) = &r {
            self.fail(id, e, host);
        }
        r
    }

    fn fail(&self, id: Id<Meeting>, err: &str, host: &dyn PipelineHost) {
        tracing::warn!(meeting = %id, "meeting processing failed: {err}");
        let _ = self.store().set_meeting_status(id, MeetingStatus::Failed, None);
        host.finished(FinishedPayload::failed(id, err));
    }

    fn process_inner(
        &self,
        id: Id<Meeting>,
        audio: &[(Track, PathBuf)],
        language: Option<String>,
        host: &dyn PipelineHost,
    ) -> Result<()> {
        let _ = self.store().set_meeting_status(id, MeetingStatus::Processing, None);
        if audio.is_empty() {
            return Err("No audio was recorded".into());
        }
        let choice = self.pick_engine()?;
        let languages: Vec<String> = match language.filter(|l| !l.is_empty()) {
            Some(l) => vec![l],
            None => self.store().get_or_default(&keys::DICTATION_LANGUAGES),
        };
        let opts = TranscribeOptions { languages: languages.clone(), vocabulary: Vec::new(), diarize: false };
        tracing::info!(meeting = %id, engine = %choice.id, "transcribing meeting");
        let diarize_model = self.diarize_model();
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
                let mut segs = transcribe::transcribe_samples(
                    &choice.engine,
                    &choice.model,
                    &opts,
                    &samples,
                    |done, total| {
                        // Overall progress across tracks.
                        host.progress(id, n * total + done, tracks_total * total.max(1));
                    },
                )?;
                transcript::clear_speakers(&mut segs);
                if let Some(dm) =
                    diarize_model.as_deref().filter(|_| *track != Track::Microphone && !segs.is_empty())
                {
                    // Best effort: without speakers the transcript is still useful.
                    match dint_engine::diarize::diarize(&self.dirs.models(), dm, &samples, None) {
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
        let (speakers, segments, mut meeting) = {
            let store = self.store();
            let speakers = store
                .replace_with_final_transcript(id, diarized.then_some(&speakers[..]), &segments)
                .map_err(|e| e.to_string())?;
            // Segments as stored (speaker ids may have been re-pointed to existing rows).
            let segments = store.segments(id).map_err(|e| e.to_string())?;
            let meeting = store.meeting(id).map_err(|e| e.to_string())?.ok_or("meeting deleted")?;
            (speakers, segments, meeting)
        };

        let text = summary_transcript(&segments, &speakers);
        if !text.trim().is_empty() {
            let req = summary_request(&text, languages.first().map(String::as_str));
            match host.summarise(req) {
                Ok(raw) => {
                    let (title, notes) = summary_markdown(&raw);
                    if let Some(t) = title.filter(|_| meeting.title.starts_with("Meeting ")) {
                        meeting.title = t;
                    }
                    meeting.notes = notes;
                    let _ = self.store().update_meeting_notes(id, &meeting.title, &meeting.notes);
                }
                Err(e) => tracing::info!(meeting = %id, "summary skipped: {e}"),
            }
        }
        let _ = self.store().set_meeting_status(id, MeetingStatus::Ready, None);
        meeting.status = MeetingStatus::Ready;
        let minutes = segments.last().map_or(0, |s| s.end_ms / 60_000) as u32;
        host.finished(FinishedPayload::done(id));
        host.notify(Notification::localized(
            NotificationKind::TranscriptReady { title: Some(meeting.title.clone()), minutes },
            Lang::En,
        ));
        let summary = (!meeting.notes.is_empty()).then(|| meeting.notes.clone());
        let reg = self.registry();
        reg.emit(&Event::MeetingReady { meeting: id, summary: summary.clone() });
        for (plugin, err) in reg.export(&MeetingExport { meeting, segments, summary, speakers }) {
            tracing::warn!(plugin, "exporter failed: {err}");
        }
        Ok(())
    }

    /// Import `file` into a new meeting and process it; blocks until done.
    pub fn import(&self, file: &Path, opts: &ImportOptions, host: &dyn PipelineHost) -> Result<Id<Meeting>> {
        let id = self.create_import(file, host)?;
        self.import_into(id, file, opts, host)?;
        Ok(id)
    }

    /// First half of [`Self::import`]: the `import` meeting row (status
    /// `processing`, title from the file name), announced with a
    /// `processing` finished payload.
    pub fn create_import(&self, file: &Path, host: &dyn PipelineHost) -> Result<Id<Meeting>> {
        if !file.is_file() {
            return Err("File not found".into());
        }
        let now = dint_core::now();
        let title = file
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::to_owned)
            .unwrap_or_else(|| default_title(now));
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
        self.store().insert_meeting(&m).map_err(|e| e.to_string())?;
        host.finished(FinishedPayload::in_state(m.id, "processing"));
        Ok(m.id)
    }

    /// Second half of [`Self::import`]: a 16 kHz mono copy under `audio/`
    /// (an `audio_files` row, track `mixed`), then [`Self::process_audio`].
    pub fn import_into(
        &self,
        id: Id<Meeting>,
        file: &Path,
        opts: &ImportOptions,
        host: &dyn PipelineHost,
    ) -> Result<()> {
        match self.copy_import(id, file) {
            Ok(dest) => self.process_audio(id, &[(Track::Mixed, dest)], opts, host),
            Err(e) => {
                self.fail(id, &e, host);
                Err(e)
            }
        }
    }

    fn copy_import(&self, id: Id<Meeting>, file: &Path) -> Result<PathBuf> {
        let now = dint_core::now();
        let af_id: Id<AudioFile> = Id::new();
        let rel = format!("{}/{}-mixed.wav", year_month(now), af_id.uuid());
        let dest = self.dirs.audio().join(&rel);
        if let Some(p) = dest.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        let is_wav = file.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("wav"));
        let samples = match is_wav.then(|| transcribe::load_16k(file)) {
            Some(Ok(s)) => s,
            _ => {
                transcribe::ffmpeg_to_wav(file, &dest)?;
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
        self.store().insert_audio_file(&af).map_err(|e| e.to_string())?;
        Ok(dest)
    }

    /// Run an AI action (meeting page buttons) over the stored transcript;
    /// returns the markdown result. [`MeetingAction::Summary`] also stores
    /// it as the meeting notes (and replaces a default "Meeting …" title).
    /// Blocking: runs the `summary` completion through `host`.
    pub fn run_action(
        &self,
        id: Id<Meeting>,
        action: MeetingAction,
        host: &dyn PipelineHost,
    ) -> Result<String> {
        let (meeting, text, languages) = {
            let store = self.store();
            let meeting = store.meeting(id).map_err(|e| e.to_string())?.ok_or("Meeting not found")?;
            let segments = store.segments(id).map_err(|e| e.to_string())?;
            let speakers = store.speakers(id).map_err(|e| e.to_string())?;
            let languages: Vec<String> = store.get_or_default(&keys::DICTATION_LANGUAGES);
            (meeting, summary_transcript(&segments, &speakers), languages)
        };
        if text.trim().is_empty() {
            return Err("This meeting has no transcript yet".into());
        }
        let raw = host.summarise(action_request(action, &text, languages.first().map(String::as_str)))?;
        if action != MeetingAction::Summary {
            return Ok(raw.trim().to_owned());
        }
        let (title, notes) = summary_markdown(&raw);
        let title = title.filter(|_| meeting.title.starts_with("Meeting ")).unwrap_or(meeting.title);
        self.store().update_meeting_notes(id, &title, &notes).map_err(|e| e.to_string())?;
        Ok(notes)
    }

    /// Export a meeting or dictation (see [`export()`]).
    pub fn export(&self, id: &str, format: Format) -> Result<String> {
        export(&self.store(), id, format)
    }
}

/// The local speech model: the `dictation.model` setting, else the catalogue default.
pub fn local_model_id(store: &Store) -> String {
    store
        .get_or_default(&keys::DICTATION_MODEL)
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| dint_engine::default_model_id().to_owned())
}

/// Export a meeting or dictation as `md|txt|srt|vtt|json`; returns the text.
pub fn export(store: &Store, id: &str, format: Format) -> Result<String> {
    export::render(&export_doc(store, id)?, format)
}

/// Everything an export of meeting or dictation `id` needs.
pub fn export_doc(store: &Store, id: &str) -> Result<ExportDoc> {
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

/// Default meeting title, "Meeting 9 Dec 14:05" (local time). The summary
/// only replaces titles that still start with "Meeting ".
pub fn default_title(now: OffsetDateTime) -> String {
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

/// RFC 3339 timestamp (empty when it cannot be formatted).
pub fn iso(t: OffsetDateTime) -> String {
    t.format(&Rfc3339).unwrap_or_default()
}

/// `YYYY/MM` folder for media files.
pub fn year_month(t: OffsetDateTime) -> String {
    format!("{:04}/{:02}", t.year(), u8::from(t.month()))
}

/// `path` relative to `root` with `/` separators (`None` outside `root`).
pub fn relative_to(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    Some(rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths() {
        assert_eq!(
            relative_to(Path::new("/d/audio"), Path::new("/d/audio/2026/12/x.wav")).as_deref(),
            Some("2026/12/x.wav")
        );
        assert_eq!(relative_to(Path::new("/d/audio"), Path::new("/e/x.wav")), None);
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
    fn default_title_prefix() {
        assert!(default_title(dint_core::now()).starts_with("Meeting "));
        assert_eq!(year_month(time::macros::datetime!(2026-03-04 05:06 UTC)), "2026/03");
    }

    #[test]
    fn local_model_falls_back_to_default() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(local_model_id(&store), dint_engine::default_model_id());
        store.set(&keys::DICTATION_MODEL, &Some("x".into())).unwrap();
        assert_eq!(local_model_id(&store), "x");
    }
}
