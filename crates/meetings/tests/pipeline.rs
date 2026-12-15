//! The meeting pipeline end to end with a fake speech engine (registered as
//! the cloud STT engine, so no model files are needed), a temp store and a
//! recording host.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use dint_core::{AudioFile, Id, Meeting, MeetingSource, MeetingStatus, SegmentState, Track};
use dint_meetings::{FinishedPayload, Format, ImportOptions, MeetingAction, MeetingPipeline, PipelineHost};
use dint_notify::{Notification, NotificationKind};
use dint_plugin::{
    AudioChunk, CompletionRequest, ModelInfo, Plugin, PluginError, PluginManifest, Registrar, Registry,
    Result as PResult, SpeechEngine, TranscribeOptions, TranscribedSegment,
};
use dint_store::{DataDirs, Store, keys};

// ---------- fakes ----------

/// Loud chunks (peak > 0.5) fail; quiet ones return "hello" or "bye" by peak.
struct FakeEngine;

impl SpeechEngine for FakeEngine {
    fn name(&self) -> &str {
        "fake"
    }
    fn models(&self) -> Vec<ModelInfo> {
        vec![]
    }
    fn transcribe(
        &self,
        _: &str,
        audio: &AudioChunk,
        _: &TranscribeOptions,
    ) -> PResult<Vec<TranscribedSegment>> {
        let peak = audio.samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        if peak > 0.5 {
            return Err(PluginError::Failed("engine exploded".into()));
        }
        let text = if peak > 0.25 { "hello" } else { "bye" };
        Ok(vec![TranscribedSegment { start_ms: 0, end_ms: 1_000, text: text.into(), speaker: None }])
    }
}

struct FakeStt;

impl Plugin for FakeStt {
    fn manifest(&self) -> &PluginManifest {
        static M: std::sync::OnceLock<PluginManifest> = std::sync::OnceLock::new();
        M.get_or_init(|| PluginManifest::builtin(&dint_llm::stt_plugin_id("openai"), "fake stt", &[]))
    }
    fn register(&self, r: &mut Registrar<'_>) -> PResult<()> {
        r.speech_engine(dint_llm::STT_ENGINE_ID, Arc::new(FakeEngine))
    }
}

#[derive(Default)]
struct FakeHost {
    progress: Mutex<Vec<(usize, usize)>>,
    finished: Mutex<Vec<FinishedPayload>>,
    notified: Mutex<Vec<Notification>>,
    summaries: Mutex<Vec<CompletionRequest>>,
    summary: Option<String>,
}

impl PipelineHost for FakeHost {
    fn progress(&self, _: Id<Meeting>, done: usize, total: usize) {
        self.progress.lock().unwrap().push((done, total));
    }
    fn finished(&self, payload: FinishedPayload) {
        self.finished.lock().unwrap().push(payload);
    }
    fn notify(&self, n: Notification) {
        self.notified.lock().unwrap().push(n);
    }
    fn summarise(&self, request: CompletionRequest) -> Result<String, String> {
        self.summaries.lock().unwrap().push(request);
        self.summary.clone().ok_or_else(|| "no LLM".into())
    }
}

fn summarising() -> FakeHost {
    FakeHost {
        summary: Some(r#"{"title":"Budget talk","summary":"We set the budget.","decisions":["Go"]}"#.into()),
        ..Default::default()
    }
}

// ---------- harness ----------

struct World {
    _tmp: tempfile::TempDir,
    dirs: DataDirs,
    store: Mutex<Store>,
    registry: RwLock<Registry>,
}

impl World {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = DataDirs::at(tmp.path());
        let store = Store::open(&tmp.path().join("voice.db")).unwrap();
        store.set(&keys::STT_ENGINE, &"cloud".to_owned()).unwrap();
        store.set(&keys::STT_CLOUD_CONSENT, &true).unwrap();
        let mut registry = Registry::new();
        registry.load(Arc::new(FakeStt)).unwrap();
        Self { _tmp: tmp, dirs, store: Mutex::new(store), registry: RwLock::new(registry) }
    }

    fn pipeline(&self) -> MeetingPipeline<'_> {
        MeetingPipeline::new(&self.store, &self.dirs, &self.registry)
    }

    fn store(&self) -> std::sync::MutexGuard<'_, Store> {
        self.store.lock().unwrap()
    }

    /// A recorded meeting with one WAV per `(track, amplitude)`.
    fn meeting(&self, title: &str, tracks: &[(Track, f32)]) -> Id<Meeting> {
        let now = dint_core::now();
        let m = Meeting {
            id: Id::new(),
            title: title.into(),
            started_at: now,
            ended_at: Some(now),
            status: MeetingStatus::Processing,
            source: MeetingSource::Desktop,
            notes: String::new(),
            updated_at: now,
        };
        self.store().insert_meeting(&m).unwrap();
        for (track, amp) in tracks {
            let rel = format!("2026/12/{}-{}.wav", m.id.uuid(), track.as_str());
            let path = self.dirs.audio().join(&rel);
            write_tone(&path, *amp, 48_000);
            self.store()
                .insert_audio_file(&AudioFile {
                    id: Id::new(),
                    meeting: Some(m.id),
                    track: *track,
                    relative_path: rel,
                    sample_rate: 48_000,
                    channels: 1,
                    duration_ms: 4_000,
                    sha256: None,
                    created_at: now,
                })
                .unwrap();
        }
        m.id
    }
}

/// 1 s silence (the energy VAD seeds its noise floor) + 2 s tone + 1 s silence.
fn write_tone(path: &Path, amp: f32, rate: u32) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut s: Vec<f32> = vec![0.0; rate as usize];
    s.extend((0..2 * rate).map(|i| amp * (i as f32 * 0.07).sin()));
    s.extend(std::iter::repeat_n(0.0, rate as usize));
    dint_media::wav::write_wav(path, &dint_media::AudioBuf::new(rate, s), dint_media::SampleFormat::Float32)
        .unwrap();
}

// ---------- tests ----------

#[test]
fn two_track_meeting_becomes_ready_with_summary() {
    let w = World::new();
    let id = w.meeting("Meeting 9 Dec 10:00", &[(Track::Microphone, 0.4), (Track::System, 0.2)]);
    let host = summarising();
    w.pipeline().process(id, &host).unwrap();

    let segs = w.store().segments(id).unwrap();
    assert_eq!(segs.len(), 2, "{segs:?}");
    assert!(segs.iter().all(|s| s.state == SegmentState::Final));
    assert_eq!(
        segs.iter().map(|s| (s.track, s.text.as_str())).collect::<Vec<_>>(),
        [(Track::Microphone, "hello"), (Track::System, "bye")]
    );
    let m = w.store().meeting(id).unwrap().unwrap();
    assert_eq!(m.status, MeetingStatus::Ready);
    assert_eq!(m.title, "Budget talk", "default titles are replaced by the summary title");
    assert!(m.notes.starts_with("We set the budget."));
    assert!(m.notes.contains("### Decisions"));

    let summaries = host.summaries.lock().unwrap();
    assert_eq!(summaries.len(), 1);
    let user = format!("{:?}", summaries[0].messages[1]);
    assert!(user.contains("Me: hello") && user.contains("Others: bye"), "{user}");
    assert_eq!(*host.finished.lock().unwrap(), [FinishedPayload::done(id)]);
    let notified = host.notified.lock().unwrap();
    assert!(
        matches!(&notified[0].kind, NotificationKind::TranscriptReady { title: Some(t), .. } if t == "Budget talk")
    );
    let progress = host.progress.lock().unwrap();
    assert_eq!(progress.last(), Some(&(2, 2)), "{progress:?}");
    assert!(progress.windows(2).all(|p| p[0].0 <= p[1].0), "progress only grows: {progress:?}");
}

#[test]
fn custom_title_is_kept() {
    let w = World::new();
    let id = w.meeting("Standup", &[(Track::Microphone, 0.4)]);
    w.pipeline().process(id, &summarising()).unwrap();
    let m = w.store().meeting(id).unwrap().unwrap();
    assert_eq!(m.title, "Standup");
    assert!(m.notes.starts_with("We set the budget."));
}

#[test]
fn summary_failure_still_ready() {
    let w = World::new();
    let id = w.meeting("Meeting x", &[(Track::Microphone, 0.4)]);
    let host = FakeHost::default();
    w.pipeline().process(id, &host).unwrap();
    let m = w.store().meeting(id).unwrap().unwrap();
    assert_eq!((m.status, m.title.as_str(), m.notes.as_str()), (MeetingStatus::Ready, "Meeting x", ""));
    assert_eq!(host.summaries.lock().unwrap().len(), 1);
}

#[test]
fn failing_track_fails_the_meeting() {
    let w = World::new();
    let id = w.meeting("Meeting y", &[(Track::Microphone, 0.9)]);
    let host = summarising();
    let err = w.pipeline().process(id, &host).unwrap_err();
    assert!(err.contains("engine exploded"), "{err}");
    assert_eq!(w.store().meeting(id).unwrap().unwrap().status, MeetingStatus::Failed);
    assert_eq!(*host.finished.lock().unwrap(), [FinishedPayload::failed(id, &err)]);
    assert!(host.summaries.lock().unwrap().is_empty());
    assert!(host.notified.lock().unwrap().is_empty());
}

#[test]
fn one_failing_track_of_two_keeps_the_other() {
    let w = World::new();
    let id = w.meeting("Meeting z", &[(Track::Microphone, 0.4), (Track::System, 0.9)]);
    w.pipeline().process(id, &summarising()).unwrap();
    let segs = w.store().segments(id).unwrap();
    assert_eq!(segs.iter().map(|s| s.track).collect::<Vec<_>>(), [Track::Microphone]);
    assert_eq!(w.store().meeting(id).unwrap().unwrap().status, MeetingStatus::Ready);
}

#[test]
fn no_audio_fails() {
    let w = World::new();
    let id = w.meeting("Meeting empty", &[]);
    let host = FakeHost::default();
    assert_eq!(w.pipeline().process(id, &host).unwrap_err(), "No audio was recorded");
    assert_eq!(w.store().meeting(id).unwrap().unwrap().status, MeetingStatus::Failed);
}

#[test]
fn import_wav_creates_a_ready_meeting() {
    let w = World::new();
    let src = w.dirs.root().join("in").join("interview.wav");
    write_tone(&src, 0.4, 44_100);
    let host = summarising();
    let id = w.pipeline().import(&src, &ImportOptions { language: Some("nl".into()) }, &host).unwrap();

    let m = w.store().meeting(id).unwrap().unwrap();
    assert_eq!(m.source, MeetingSource::Import);
    assert_eq!(m.status, MeetingStatus::Ready);
    assert_eq!(m.title, "interview", "file-name titles are not replaced");
    let audio = w.store().audio_files(id).unwrap();
    assert_eq!(audio.len(), 1);
    assert_eq!((audio[0].track, audio[0].sample_rate), (Track::Mixed, 16_000));
    assert!(w.dirs.audio().join(&audio[0].relative_path).is_file());
    assert!((3_900..=4_100).contains(&audio[0].duration_ms), "{}", audio[0].duration_ms);
    assert_eq!(w.store().segments(id).unwrap()[0].text, "hello");
    assert_eq!(
        *host.finished.lock().unwrap(),
        [FinishedPayload::in_state(id, "processing"), FinishedPayload::done(id)]
    );
    let prompt = format!("{:?}", host.summaries.lock().unwrap()[0].messages[0]);
    assert!(prompt.contains("nl"), "language reaches the summary prompt: {prompt}");
}

#[test]
fn import_of_missing_file_fails_without_a_meeting() {
    let w = World::new();
    let host = FakeHost::default();
    let err =
        w.pipeline().import(&PathBuf::from("/nope/x.wav"), &ImportOptions::default(), &host).unwrap_err();
    assert_eq!(err, "File not found");
    assert!(host.finished.lock().unwrap().is_empty());
}

#[test]
fn export_formats() {
    let w = World::new();
    let id = w.meeting("Weekly", &[(Track::Microphone, 0.4), (Track::System, 0.2)]);
    w.pipeline().process(id, &FakeHost::default()).unwrap();
    let p = w.pipeline();
    let sid = id.to_string();

    let md = p.export(&sid, Format::Md).unwrap();
    assert!(md.starts_with("# Weekly"), "{md}");
    assert!(md.contains("**[00:00] Me:** hello"), "{md}");
    let txt = p.export(&sid, Format::Txt).unwrap();
    assert!(txt.contains("Me: hello") && txt.contains("Others: bye"), "{txt}");
    assert!(p.export(&sid, Format::Srt).unwrap().starts_with("1\n00:00:"));
    assert!(p.export(&sid, Format::Vtt).unwrap().starts_with("WEBVTT"));
    let json: serde_json::Value = serde_json::from_str(&p.export(&sid, Format::Json).unwrap()).unwrap();
    assert_eq!(json["kind"], "meeting");
    assert_eq!(json["status"], "ready");
    assert_eq!(json["segments"].as_array().unwrap().len(), 2);
    // The free function works on a bare store (sync, CLI).
    assert_eq!(dint_meetings::export(&w.store(), &sid, Format::Txt).unwrap(), txt);
    assert!(p.export(&Id::<Meeting>::new().to_string(), Format::Md).is_err());
    assert!(p.export("not-an-id", Format::Md).is_err());
}

#[test]
fn local_engine_needs_an_installed_model() {
    let w = World::new();
    w.store().set(&keys::STT_ENGINE, &"local".to_owned()).unwrap();
    let id = w.meeting("Meeting m", &[(Track::Microphone, 0.4)]);
    let err = w.pipeline().process(id, &FakeHost::default()).unwrap_err();
    assert!(err.contains("not available"), "no local engine registered: {err}");
}

// ---------- AI actions (meeting page buttons) ----------

#[test]
fn summarize_action_stores_notes_and_default_title() {
    let w = World::new();
    let id = w.meeting("Meeting 9 Dec 10:00", &[(Track::Microphone, 0.4), (Track::System, 0.2)]);
    // Transcribe without an LLM: no notes yet, default title kept.
    w.pipeline().process(id, &FakeHost::default()).unwrap();
    assert_eq!(w.store().meeting(id).unwrap().unwrap().notes, "");

    let host = summarising();
    let notes = w.pipeline().run_action(id, MeetingAction::Summary, &host).unwrap();
    assert!(notes.starts_with("We set the budget.") && notes.contains("### Decisions"), "{notes}");
    let m = w.store().meeting(id).unwrap().unwrap();
    assert_eq!((m.title.as_str(), m.notes.as_str()), ("Budget talk", notes.as_str()));
    let user = format!("{:?}", host.summaries.lock().unwrap()[0].messages[1]);
    assert!(user.contains("Me: hello") && user.contains("Others: bye"), "{user}");
}

#[test]
fn other_actions_return_text_and_leave_the_meeting_alone() {
    let w = World::new();
    let id = w.meeting("Standup", &[(Track::Microphone, 0.4)]);
    w.pipeline().process(id, &FakeHost::default()).unwrap();
    let host = FakeHost { summary: Some("  - Send the mail (Ann)\n".into()), ..Default::default() };
    let out = w.pipeline().run_action(id, MeetingAction::ActionItems, &host).unwrap();
    assert_eq!(out, "- Send the mail (Ann)");
    let sys = format!("{:?}", host.summaries.lock().unwrap()[0].messages[0]);
    assert!(sys.contains("action points"), "{sys}");
    let m = w.store().meeting(id).unwrap().unwrap();
    assert_eq!((m.title.as_str(), m.notes.as_str()), ("Standup", ""));
}

#[test]
fn action_without_model_or_transcript_fails_clearly() {
    let w = World::new();
    let id = w.meeting("Meeting x", &[(Track::Microphone, 0.4)]);
    // Not transcribed yet: nothing to send to the model.
    let err = w.pipeline().run_action(id, MeetingAction::Summary, &summarising()).unwrap_err();
    assert!(err.contains("no transcript"), "{err}");
    w.pipeline().process(id, &FakeHost::default()).unwrap();
    // No LLM configured: the host's error comes back, nothing is stored.
    assert_eq!(
        w.pipeline().run_action(id, MeetingAction::Decisions, &FakeHost::default()),
        Err("no LLM".into())
    );
    assert_eq!(w.store().meeting(id).unwrap().unwrap().notes, "");
    assert!(w.pipeline().run_action(Id::new(), MeetingAction::Summary, &summarising()).is_err());
}
