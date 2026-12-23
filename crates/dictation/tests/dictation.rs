//! End-to-end tests of the dictation flow with fake plugins.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use dint_core::{InsertMethod, Track};
use dint_dictation::{
    AutoStop, DictationConfig, Dictator, Error, ShortcutController, ShortcutMode, StartOptions, Status,
};
use dint_plugin::{
    AudioChunk, AudioDevice, AudioSink, AudioSource, AudioStream, CommandAction, Event, EventKind,
    EventSubscriber, ModelInfo, Permission as P, Plugin, PluginError, PluginManifest, Registrar, Registry,
    Result as PResult, ShortcutEvent, ShortcutListener, ShortcutSink, ShortcutSource, SpeechEngine,
    SpeechStream, Stage, StreamUpdate, TargetApp, TextContext, TextInserter, TextProcessor,
    TranscribeOptions, TranscribedSegment, VoiceCommand,
};

// ---------- fakes ----------

/// Feeds 10 ms chunks of a 0.5 amplitude signal from its own thread.
#[derive(Default)]
struct FakeMic {
    open: Arc<AtomicBool>,
    opened: AtomicUsize,
    fail: bool,
    /// Slow device: `open` waits for a message (or 5 s).
    gate: Option<Mutex<std::sync::mpsc::Receiver<()>>>,
    /// Scripted signal instead of the constant 0.5: each `(ms, amplitude)`
    /// for that much audio, then 0.0 forever.
    script: Option<Vec<(u64, f32)>>,
}

/// Amplitude of the 10 ms chunk number `n` of a scripted signal.
fn scripted_amplitude(script: &[(u64, f32)], n: u64) -> f32 {
    let at_ms = n * 10;
    let mut end = 0;
    for &(ms, amp) in script {
        end += ms;
        if at_ms < end {
            return amp;
        }
    }
    0.0
}

struct MicStream {
    running: Arc<AtomicBool>,
    open: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl AudioStream for MicStream {
    fn stop(mut self: Box<Self>) -> PResult<()> {
        self.running.store(false, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        self.open.store(false, Ordering::SeqCst);
        Ok(())
    }
}

impl AudioSource for FakeMic {
    fn name(&self) -> &str {
        "fake mic"
    }
    fn track(&self) -> Track {
        Track::Microphone
    }
    fn devices(&self) -> PResult<Vec<AudioDevice>> {
        Ok(vec![])
    }
    fn open(&self, _: Option<&str>, rate: u32, mut sink: AudioSink) -> PResult<Box<dyn AudioStream>> {
        if let Some(g) = &self.gate {
            let _ = g.lock().unwrap().recv_timeout(Duration::from_secs(5));
        }
        if self.fail {
            return Err(PluginError::Failed("device busy".into()));
        }
        self.opened.fetch_add(1, Ordering::SeqCst);
        self.open.store(true, Ordering::SeqCst);
        let running = Arc::new(AtomicBool::new(true));
        let r = running.clone();
        let len = rate as usize / 100;
        let script = self.script.clone();
        let thread = thread::spawn(move || {
            let mut n = 0u64;
            while r.load(Ordering::SeqCst) {
                let amp = script.as_deref().map_or(0.5, |s| scripted_amplitude(s, n));
                sink(&vec![amp; len]);
                n += 1;
                thread::sleep(Duration::from_millis(5));
            }
        });
        Ok(Box::new(MicStream { running, open: self.open.clone(), thread: Some(thread) }))
    }
}

/// `transcribe` returns `text` (or fails); `stream` commits one word of
/// `live_words` per 1600 samples pushed, the rest on finish.
#[derive(Default)]
struct FakeEngine {
    text: String,
    fail: bool,
    live_words: Option<Vec<String>>,
    fail_stream_push: bool,
    pushed_on: Arc<Mutex<Vec<String>>>,
    transcribed: AtomicUsize,
}

struct FakeStream {
    words: Vec<String>,
    samples: usize,
    fail: bool,
    pushed_on: Arc<Mutex<Vec<String>>>,
}

impl SpeechStream for FakeStream {
    fn push(&mut self, samples: &[f32]) -> PResult<StreamUpdate> {
        self.pushed_on.lock().unwrap().push(thread::current().name().unwrap_or("").to_owned());
        if self.fail {
            return Err(PluginError::Failed("stream broke".into()));
        }
        self.samples += samples.len();
        let mut committed = String::new();
        while self.samples >= 1600 && !self.words.is_empty() {
            self.samples -= 1600;
            committed.push(' ');
            committed.push_str(&self.words.remove(0));
        }
        Ok(StreamUpdate { committed, tentative: String::new() })
    }
    fn finish(self: Box<Self>) -> PResult<StreamUpdate> {
        Ok(StreamUpdate { committed: self.words.join(" "), tentative: String::new() })
    }
}

impl SpeechEngine for FakeEngine {
    fn name(&self) -> &str {
        "fake engine"
    }
    fn models(&self) -> Vec<ModelInfo> {
        vec![]
    }
    fn transcribe(
        &self,
        model: &str,
        audio: &AudioChunk,
        _: &TranscribeOptions,
    ) -> PResult<Vec<TranscribedSegment>> {
        assert_eq!(model, "m1");
        assert!(!audio.samples.is_empty());
        self.transcribed.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Err(PluginError::Failed("model not downloaded".into()));
        }
        Ok(vec![TranscribedSegment { start_ms: 0, end_ms: 1000, text: self.text.clone(), speaker: None }])
    }
    fn stream(&self, _: &str, _: &TranscribeOptions) -> PResult<Option<Box<dyn SpeechStream>>> {
        Ok(self.live_words.clone().map(|words| {
            Box::new(FakeStream {
                words,
                samples: 0,
                fail: self.fail_stream_push,
                pushed_on: self.pushed_on.clone(),
            }) as Box<dyn SpeechStream>
        }))
    }
}

/// Records inserted pieces, or fails.
struct FakeInserter {
    method: InsertMethod,
    fail: bool,
    calls: AtomicUsize,
    inserted: Mutex<Vec<String>>,
}

impl FakeInserter {
    fn new(method: InsertMethod, fail: bool) -> Arc<Self> {
        Arc::new(Self { method, fail, calls: AtomicUsize::new(0), inserted: Mutex::new(vec![]) })
    }
    fn text(&self) -> String {
        self.inserted.lock().unwrap().concat()
    }
}

impl TextInserter for FakeInserter {
    fn method(&self) -> InsertMethod {
        self.method
    }
    fn available(&self, _: &TargetApp) -> bool {
        true
    }
    fn insert(&self, _: &TargetApp, text: &str) -> PResult<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Err(PluginError::Failed("no focused field".into()));
        }
        self.inserted.lock().unwrap().push(text.to_owned());
        Ok(())
    }
}

/// Normalize: capitalize the first letter when nothing came before.
struct Capitalize;
impl TextProcessor for Capitalize {
    fn stage(&self) -> Stage {
        Stage::Normalize
    }
    fn process(&self, t: &str, ctx: &TextContext) -> PResult<String> {
        if ctx.text_before.as_deref().is_some_and(|b| !b.is_empty()) {
            return Ok(t.to_owned());
        }
        let mut c = t.chars();
        Ok(c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default())
    }
}

/// Style: appends "!" (must not run in live mode).
struct Exclaim;
impl TextProcessor for Exclaim {
    fn stage(&self) -> Stage {
        Stage::Style
    }
    fn process(&self, t: &str, _: &TextContext) -> PResult<String> {
        Ok(format!("{t}!"))
    }
}

struct NewLine;
impl VoiceCommand for NewLine {
    fn matches(&self, text: &str, _: &TextContext) -> PResult<Option<CommandAction>> {
        Ok((text.trim() == "nieuwe regel").then(|| CommandAction::InsertText { text: "\n".into() }))
    }
}

#[derive(Default)]
struct Events(Mutex<Vec<Event>>);
impl EventSubscriber for Events {
    fn events(&self) -> &[EventKind] {
        &[EventKind::DictationStarted, EventKind::DictationFinished]
    }
    fn on_event(&self, e: &Event) -> PResult<()> {
        self.0.lock().unwrap().push(e.clone());
        Ok(())
    }
}

#[derive(Default)]
struct FakeShortcuts {
    sink: Arc<Mutex<Option<ShortcutSink>>>,
}
struct FakeListener(Arc<Mutex<Option<ShortcutSink>>>);
impl ShortcutListener for FakeListener {
    fn stop(self: Box<Self>) -> PResult<()> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
}
impl ShortcutSource for FakeShortcuts {
    fn name(&self) -> &str {
        "fake shortcuts"
    }
    fn validate(&self, binding: &str) -> PResult<()> {
        if binding == "bad" { Err(PluginError::Failed("unknown key".into())) } else { Ok(()) }
    }
    fn listen(&self, _: &str, sink: ShortcutSink) -> PResult<Box<dyn ShortcutListener>> {
        *self.sink.lock().unwrap() = Some(sink);
        Ok(Box::new(FakeListener(self.sink.clone())))
    }
}
impl FakeShortcuts {
    fn fire(&self, e: ShortcutEvent) {
        (self.sink.lock().unwrap().as_mut().expect("listening"))(e);
    }
}

type RegisterFn = dyn Fn(&mut Registrar<'_>) -> PResult<()> + Send + Sync;
struct TestPlugin(PluginManifest, Box<RegisterFn>);
impl Plugin for TestPlugin {
    fn manifest(&self) -> &PluginManifest {
        &self.0
    }
    fn register(&self, r: &mut Registrar<'_>) -> PResult<()> {
        (self.1)(r)
    }
}

// ---------- harness ----------

struct Harness {
    mic: Arc<FakeMic>,
    engine: Arc<FakeEngine>,
    events: Arc<Events>,
    shortcuts: Arc<FakeShortcuts>,
    registry: Arc<RwLock<Registry>>,
    statuses: Arc<(Mutex<Vec<Status>>, Condvar)>,
    dictator: Arc<Dictator>,
}

fn harness(engine: FakeEngine, mic: FakeMic, inserters: Vec<Arc<FakeInserter>>, live: bool) -> Harness {
    let mic = Arc::new(mic);
    let engine = Arc::new(engine);
    let events = Arc::new(Events::default());
    let shortcuts = Arc::new(FakeShortcuts::default());
    let (m, e, ev, sc) = (mic.clone(), engine.clone(), events.clone(), shortcuts.clone());
    let perms = [P::Microphone, P::InsertText, P::Shortcuts, P::ReadTranscripts];
    let plugin = TestPlugin(
        PluginManifest::builtin("t.fake", "fake", &perms),
        Box::new(move |r| {
            r.audio_source("mic", m.clone())?;
            r.speech_engine("engine", e.clone())?;
            for (i, ins) in inserters.iter().enumerate() {
                r.text_inserter(&format!("ins{i}"), i as i32, ins.clone())?;
            }
            r.text_processor("cap", 0, Arc::new(Capitalize))?;
            r.text_processor("exclaim", 0, Arc::new(Exclaim))?;
            r.voice_command("newline", 0, Arc::new(NewLine))?;
            r.event_subscriber("events", ev.clone())?;
            r.shortcut_source("keys", sc.clone())
        }),
    );
    let mut reg = Registry::new();
    reg.load(Arc::new(plugin)).unwrap();
    let registry = Arc::new(RwLock::new(reg));

    let statuses: Arc<(Mutex<Vec<Status>>, Condvar)> = Arc::default();
    let s = statuses.clone();
    let config =
        DictationConfig { model: "m1".into(), languages: vec!["nl".into()], live, ..Default::default() };
    let dictator = Arc::new(Dictator::new(
        registry.clone(),
        config,
        Arc::new(move |st| {
            s.0.lock().unwrap().push(st);
            s.1.notify_all();
        }),
        Box::new(|| Some(TargetApp { id: "com.example.notes".into(), ..Default::default() })),
    ));
    Harness { mic, engine, events, shortcuts, registry, statuses, dictator }
}

impl Harness {
    /// Wait until a terminal status (Idle / Inserted / Failed) arrives.
    fn wait_done(&self) -> Status {
        let deadline = Instant::now() + Duration::from_secs(5);
        let (lock, cv) = &*self.statuses;
        let mut list = lock.lock().unwrap();
        loop {
            if let Some(s) = list.iter().find(|s| {
                matches!(
                    s,
                    Status::Idle | Status::Inserted { .. } | Status::NotInserted { .. } | Status::Failed(_)
                )
            }) {
                return s.clone();
            }
            let left = deadline.checked_duration_since(Instant::now()).expect("timed out waiting for status");
            list = cv.wait_timeout(list, left).unwrap().0;
        }
    }

    fn statuses(&self) -> Vec<Status> {
        self.statuses.0.lock().unwrap().clone()
    }

    fn record(&self, ms: u64) {
        self.dictator.start().unwrap();
        assert!(self.dictator.is_recording());
        thread::sleep(Duration::from_millis(ms));
        self.dictator.stop();
    }

    fn finished_events(&self) -> usize {
        self.events.0.lock().unwrap().iter().filter(|e| matches!(e, Event::DictationFinished { .. })).count()
    }
}

fn engine(text: &str) -> FakeEngine {
    FakeEngine { text: text.into(), ..Default::default() }
}

// ---------- tests ----------

#[test]
fn non_live_happy_path() {
    let ins = FakeInserter::new(InsertMethod::Accessibility, false);
    let h = harness(engine("hallo wereld"), FakeMic::default(), vec![ins.clone()], false);
    h.record(120);
    let Status::Inserted { dictation } = h.wait_done() else { panic!("{:?}", h.statuses()) };

    assert_eq!(ins.text(), "Hallo wereld!", "full pipeline ran");
    assert_eq!(dictation.raw_text, "hallo wereld");
    assert_eq!(dictation.final_text, "Hallo wereld!");
    assert_eq!(dictation.insert_method, Some(InsertMethod::Accessibility));
    assert_eq!(dictation.target_app.as_deref(), Some("com.example.notes"));
    assert_eq!(dictation.language.as_deref(), Some("nl"));
    assert_eq!(dictation.model.as_deref(), Some("m1"));
    assert!(dictation.duration_ms >= 50, "duration {}", dictation.duration_ms);
    assert!(!h.mic.open.load(Ordering::SeqCst), "audio closed");
    assert!(!h.dictator.is_busy());

    let st = h.statuses();
    assert!(matches!(st[0], Status::Recording { .. }));
    assert!(st.contains(&Status::Transcribing));
    let levels = st.iter().filter(|s| matches!(s, Status::Recording { level } if *level > 0.4)).count();
    assert!((1..=5).contains(&levels), "level updates throttled, got {levels}");

    let events = h.events.0.lock().unwrap();
    assert!(
        matches!(&events[0], Event::DictationStarted { target_app: Some(a) } if a == "com.example.notes")
    );
    assert!(
        matches!(&events[1], Event::DictationFinished { dictation: d } if d.final_text == "Hallo wereld!")
    );
}

#[test]
fn live_streaming_inserts_while_speaking() {
    let ins = FakeInserter::new(InsertMethod::Keystrokes, false);
    let words = ["hallo", "daar", "wereld", "einde"].map(String::from).to_vec();
    let eng = FakeEngine { live_words: Some(words), ..engine("unused") };
    let h = harness(eng, FakeMic::default(), vec![ins.clone()], true);

    h.dictator.start().unwrap();
    // Wait until a few words were inserted while still recording.
    let deadline = Instant::now() + Duration::from_secs(5);
    while ins.inserted.lock().unwrap().len() < 2 {
        assert!(Instant::now() < deadline, "no live insertion");
        thread::sleep(Duration::from_millis(5));
    }
    assert!(h.dictator.is_recording());
    h.dictator.stop();
    let Status::Inserted { dictation } = h.wait_done() else { panic!("{:?}", h.statuses()) };

    let pieces = ins.inserted.lock().unwrap().clone();
    assert_eq!(pieces[0], "Hallo", "first piece normalized, no leading space");
    assert!(pieces[1..].iter().all(|p| p.starts_with(' ')), "spacing between pieces: {pieces:?}");
    assert_eq!(ins.text(), "Hallo daar wereld einde", "only Normalize ran live");
    assert_eq!(dictation.raw_text, "hallo daar wereld einde");
    assert_eq!(dictation.final_text, "Hallo daar wereld einde");
    assert_eq!(dictation.insert_method, Some(InsertMethod::Keystrokes));
    assert_eq!(h.engine.transcribed.load(Ordering::SeqCst), 0, "no batch pass");
    let threads = h.engine.pushed_on.lock().unwrap();
    assert!(threads.iter().all(|t| t == "dint-dictation-live"), "fed on the worker thread");
    assert!(!h.mic.open.load(Ordering::SeqCst));
}

#[test]
fn live_falls_back_to_batch_when_stream_fails() {
    let ins = FakeInserter::new(InsertMethod::Keystrokes, false);
    let eng =
        FakeEngine { live_words: Some(vec!["x".into()]), fail_stream_push: true, ..engine("gewoon tekst") };
    let h = harness(eng, FakeMic::default(), vec![ins.clone()], true);
    h.record(60);
    let Status::Inserted { dictation } = h.wait_done() else { panic!("{:?}", h.statuses()) };
    assert_eq!(dictation.final_text, "Gewoon tekst!");
    assert_eq!(h.engine.transcribed.load(Ordering::SeqCst), 1);
}

#[test]
fn live_without_streaming_engine_transcribes_after_release() {
    let ins = FakeInserter::new(InsertMethod::Paste, false);
    let h = harness(engine("na loslaten"), FakeMic::default(), vec![ins.clone()], true);
    h.record(60);
    assert!(matches!(h.wait_done(), Status::Inserted { .. }));
    assert_eq!(ins.text(), "Na loslaten!");
}

#[test]
fn inserter_fallback_remembers_working_method() {
    let broken = FakeInserter::new(InsertMethod::Accessibility, true);
    let works = FakeInserter::new(InsertMethod::Paste, false);
    let words = ["een", "twee", "drie"].map(String::from).to_vec();
    let eng = FakeEngine { live_words: Some(words), ..engine("") };
    let h = harness(eng, FakeMic::default(), vec![broken.clone(), works.clone()], true);
    h.record(150);
    let Status::Inserted { dictation } = h.wait_done() else { panic!("{:?}", h.statuses()) };
    assert_eq!(works.text(), "Een twee drie");
    assert_eq!(dictation.insert_method, Some(InsertMethod::Paste));
    assert_eq!(broken.calls.load(Ordering::SeqCst), 1, "failing inserter tried once, then skipped");

    // Next dictation for the same app starts with the remembered inserter.
    h.statuses.0.lock().unwrap().clear();
    h.engine.pushed_on.lock().unwrap().clear();
    h.record(150);
    assert!(matches!(h.wait_done(), Status::Inserted { .. }));
    assert_eq!(broken.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn all_inserters_fail_reports_and_keeps_history() {
    let broken = FakeInserter::new(InsertMethod::Accessibility, true);
    let h = harness(engine("tekst"), FakeMic::default(), vec![broken], false);
    h.record(50);
    let Status::NotInserted { dictation, message } = h.wait_done() else { panic!("{:?}", h.statuses()) };
    assert!(message.contains("Could not insert"), "{message}");
    assert_eq!(dictation.raw_text, "tekst", "the recognized text is handed to the host");
    assert_eq!(dictation.insert_method, Some(InsertMethod::None));
    assert_eq!(h.finished_events(), 1, "still saved to history");
}

#[test]
fn no_inserter_available_keeps_the_text() {
    // E.g. no text field focused: every inserter reports unavailable.
    let h = harness(engine("tekst"), FakeMic::default(), vec![], false);
    h.record(50);
    let Status::NotInserted { dictation, message } = h.wait_done() else { panic!("{:?}", h.statuses()) };
    assert!(message.contains("No way to insert"), "{message}");
    assert_eq!(dictation.raw_text, "tekst");
    assert!(!dictation.final_text.is_empty());
    assert_eq!(h.finished_events(), 1);
}

#[test]
fn live_insert_failure_keeps_the_text() {
    let broken = FakeInserter::new(InsertMethod::Accessibility, true);
    let h = harness(engine("hallo wereld"), FakeMic::default(), vec![broken], true);
    h.record(80);
    let Status::NotInserted { dictation, .. } = h.wait_done() else { panic!("{:?}", h.statuses()) };
    assert!(dictation.raw_text.contains("hallo"), "{dictation:?}");
    assert!(!dictation.final_text.is_empty());
    assert_eq!(h.finished_events(), 1);
}

#[test]
fn empty_transcript_goes_idle() {
    let ins = FakeInserter::new(InsertMethod::Accessibility, false);
    let h = harness(engine("   "), FakeMic::default(), vec![ins.clone()], false);
    h.record(50);
    assert_eq!(h.wait_done(), Status::Idle);
    assert_eq!(ins.calls.load(Ordering::SeqCst), 0);
    assert_eq!(h.finished_events(), 0);
}

#[test]
fn start_guard_blocks_without_side_effects() {
    let ins = FakeInserter::new(InsertMethod::Accessibility, false);
    let h = harness(engine("x"), FakeMic::default(), vec![ins], false);
    let blocked = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let b = blocked.clone();
    h.dictator.set_start_guard(Some(Arc::new(move || {
        b.load(Ordering::SeqCst).then(|| "A meeting is recording".to_owned())
    })));
    assert_eq!(h.dictator.start(), Err(dint_dictation::Error::Blocked("A meeting is recording".into())));
    assert!(!h.dictator.is_busy());
    assert!(!h.mic.open.load(Ordering::SeqCst), "audio never opened");
    assert!(h.statuses().is_empty(), "no failure status for a refused start");
    blocked.store(false, Ordering::SeqCst);
    h.dictator.start().unwrap();
    h.dictator.cancel();
}

/// While the audio device opens slowly, the dictation reports "starting"
/// (busy, not recording yet), so a recording can refuse to start meanwhile.
#[test]
fn starting_is_visible_while_the_device_opens() {
    let ins = FakeInserter::new(InsertMethod::Accessibility, false);
    let (release, gate) = std::sync::mpsc::channel();
    let mic = FakeMic { gate: Some(Mutex::new(gate)), ..Default::default() };
    let h = harness(engine("x"), mic, vec![ins], false);
    assert!(!h.dictator.is_starting());
    let d = h.dictator.clone();
    let t = thread::spawn(move || d.start());
    let deadline = Instant::now() + Duration::from_secs(5);
    while !h.dictator.is_starting() {
        assert!(Instant::now() < deadline, "never starting");
        thread::sleep(Duration::from_millis(2));
    }
    assert!(h.dictator.is_busy());
    assert!(!h.dictator.is_recording());
    release.send(()).unwrap();
    t.join().unwrap().unwrap();
    assert!(!h.dictator.is_starting());
    assert!(h.dictator.is_recording());
    h.dictator.cancel();
    h.wait_done();

    // A failed open clears it too.
    let h = harness(engine("x"), FakeMic { fail: true, ..Default::default() }, vec![], false);
    assert!(h.dictator.start().is_err());
    assert!(!h.dictator.is_starting() && !h.dictator.is_busy());
}

#[test]
fn engine_failure_reports_human_message() {
    let ins = FakeInserter::new(InsertMethod::Accessibility, false);
    let eng = FakeEngine { fail: true, ..engine("x") };
    let h = harness(eng, FakeMic::default(), vec![ins.clone()], false);
    h.record(50);
    let Status::Failed(msg) = h.wait_done() else { panic!("{:?}", h.statuses()) };
    assert!(msg.contains("model not downloaded"), "{msg}");
    assert_eq!(ins.calls.load(Ordering::SeqCst), 0);
    assert!(!h.mic.open.load(Ordering::SeqCst));
    // Ready for the next one.
    h.dictator.start().unwrap();
    h.dictator.cancel();
}

#[test]
fn insert_text_command_inserts_command_text() {
    let ins = FakeInserter::new(InsertMethod::Accessibility, false);
    let h = harness(engine("nieuwe regel"), FakeMic::default(), vec![ins.clone()], false);
    h.record(50);
    let Status::Inserted { dictation } = h.wait_done() else { panic!("{:?}", h.statuses()) };
    assert_eq!(ins.text(), "\n", "pipeline skipped for commands");
    assert_eq!(dictation.raw_text, "nieuwe regel");
    assert_eq!(dictation.final_text, "\n");
}

#[test]
fn session_hook_adjusts_config_per_target() {
    let ins = FakeInserter::new(InsertMethod::Accessibility, false);
    let h = harness(engine("hallo wereld"), FakeMic::default(), vec![ins.clone()], false);
    h.dictator.set_session_hook(Some(Arc::new(|c: &mut DictationConfig, t: Option<&TargetApp>| {
        assert_eq!(t.map(|t| t.id.as_str()), Some("com.example.notes"));
        c.languages = vec!["en".into()];
        c.insert = false;
    })));
    h.record(80);
    let Status::Inserted { dictation } = h.wait_done() else { panic!("{:?}", h.statuses()) };
    assert_eq!(ins.text(), "", "insert = false keeps the text in history only");
    assert_eq!(dictation.language.as_deref(), Some("en"));
    assert_eq!(dictation.insert_method, Some(InsertMethod::None));
    assert_eq!(h.dictator.config().languages, ["nl"], "base config untouched");
}

#[test]
fn start_errors() {
    let mic = FakeMic { fail: true, ..Default::default() };
    let h = harness(engine("x"), mic, vec![], false);
    assert!(matches!(h.dictator.start(), Err(Error::Audio(_))));
    assert!(matches!(h.statuses().last(), Some(Status::Failed(m)) if m.contains("device busy")));
    assert!(!h.dictator.is_recording() && !h.dictator.is_busy());

    let h = harness(engine("x"), FakeMic::default(), vec![], false);
    h.dictator.set_config(DictationConfig { engine: Some("nope/engine".into()), ..h.dictator.config() });
    assert_eq!(h.dictator.start(), Err(Error::NoSpeechEngine(Some("nope/engine".into()))));
    assert_eq!(h.mic.opened.load(Ordering::SeqCst), 0);

    h.dictator.set_config(DictationConfig { engine: Some("t.fake/engine".into()), ..h.dictator.config() });
    h.statuses.0.lock().unwrap().clear();
    h.dictator.start().unwrap();
    assert_eq!(h.dictator.start(), Err(Error::Busy));
    h.dictator.cancel();
    assert_eq!(h.wait_done(), Status::Idle);
    assert!(!h.mic.open.load(Ordering::SeqCst));

    h.registry.write().unwrap().set_enabled("t.fake", false);
    assert_eq!(h.dictator.start(), Err(Error::NoSpeechEngine(Some("t.fake/engine".into()))));
}

#[test]
fn controller_hold_records_while_held() {
    let ins = FakeInserter::new(InsertMethod::Accessibility, false);
    let h = harness(engine("vastgehouden"), FakeMic::default(), vec![ins.clone()], false);
    let c =
        ShortcutController::start(h.registry.clone(), "fn", ShortcutMode::Hold, h.dictator.clone()).unwrap();
    h.shortcuts.fire(ShortcutEvent::Pressed);
    assert!(h.dictator.is_recording());
    h.shortcuts.fire(ShortcutEvent::Pressed); // key repeat: ignored
    assert!(h.dictator.is_recording());
    thread::sleep(Duration::from_millis(200));
    h.shortcuts.fire(ShortcutEvent::Released);
    assert!(!h.dictator.is_recording());
    assert!(matches!(h.wait_done(), Status::Inserted { .. }));
    assert_eq!(ins.text(), "Vastgehouden!");
    c.stop();
    assert!(h.shortcuts.sink.lock().unwrap().is_none(), "listener stopped");
}

#[test]
fn controller_short_tap_cancels() {
    let ins = FakeInserter::new(InsertMethod::Accessibility, false);
    let h = harness(engine("per ongeluk"), FakeMic::default(), vec![ins.clone()], false);
    let _c =
        ShortcutController::start(h.registry.clone(), "fn", ShortcutMode::Hold, h.dictator.clone()).unwrap();
    h.shortcuts.fire(ShortcutEvent::Pressed);
    h.shortcuts.fire(ShortcutEvent::Released);
    assert_eq!(h.wait_done(), Status::Idle);
    assert_eq!(h.engine.transcribed.load(Ordering::SeqCst), 0);
    assert_eq!(ins.calls.load(Ordering::SeqCst), 0);
    assert!(!h.mic.open.load(Ordering::SeqCst));
}

#[test]
fn controller_toggle() {
    let ins = FakeInserter::new(InsertMethod::Accessibility, false);
    let h = harness(engine("aan uit"), FakeMic::default(), vec![ins.clone()], false);
    let _c =
        ShortcutController::start(h.registry.clone(), "ctrl+space", ShortcutMode::Toggle, h.dictator.clone())
            .unwrap();
    h.shortcuts.fire(ShortcutEvent::Pressed);
    h.shortcuts.fire(ShortcutEvent::Released);
    assert!(h.dictator.is_recording(), "release does not stop in toggle mode");
    thread::sleep(Duration::from_millis(50));
    h.shortcuts.fire(ShortcutEvent::Pressed);
    assert!(!h.dictator.is_recording());
    assert!(matches!(h.wait_done(), Status::Inserted { .. }));
    assert_eq!(ins.text(), "Aan uit!");
}

#[test]
fn controller_rejects_bad_binding() {
    let h = harness(engine("x"), FakeMic::default(), vec![], false);
    let err = ShortcutController::start(h.registry.clone(), "bad", ShortcutMode::Hold, h.dictator.clone())
        .err()
        .expect("rejected");
    assert!(err.to_string().contains("unknown key"), "{err}");
}

// ---------- voice mode + LLM cleanup (text job) ----------

/// Fake LLM: checks that nobody holds the registry lock during the call.
struct LockProbe {
    registry: Arc<RwLock<Registry>>,
    lock_free: Mutex<Vec<bool>>,
    prompts: Mutex<Vec<String>>,
}

impl dint_plugin::LlmProvider for LockProbe {
    fn name(&self) -> &str {
        "probe"
    }
    fn models(&self) -> dint_plugin::Result<Vec<dint_plugin::ModelInfo>> {
        Ok(vec![])
    }
    fn complete(
        &self,
        r: &dint_plugin::CompletionRequest,
    ) -> dint_plugin::Result<dint_plugin::CompletionResponse> {
        self.lock_free.lock().unwrap().push(self.registry.try_write().is_ok());
        if let Some(dint_plugin::ContentPart::Text { text }) =
            r.messages.last().and_then(|m| m.content.first())
        {
            self.prompts.lock().unwrap().push(text.clone());
        }
        Ok(dint_plugin::CompletionResponse { text: "Beste Jan, tot morgen.".into(), model: r.model.clone() })
    }
}

fn mail_mode() -> dint_modes::VoiceMode {
    let mut m = dint_modes::VoiceMode::new("email", "E-mail", "Mail");
    m.llm = Some(dint_modes::LlmStep { prompt: "Mail: {{text}}".into(), ..Default::default() });
    m
}

fn with_probe(h: &Harness, mode: dint_modes::VoiceMode) -> Arc<LockProbe> {
    let probe = Arc::new(LockProbe {
        registry: h.registry.clone(),
        lock_free: Mutex::default(),
        prompts: Mutex::default(),
    });
    let p = probe.clone();
    let env = move |task: &str, m: Option<&dint_modes::VoiceMode>| {
        assert_eq!((task, m.map(|m| m.id.as_str())), ("cleanup", Some("email")));
        Ok(dint_ai::Resolved { provider: p.clone(), kind: "fake".into(), model: "x".into() })
    };
    h.dictator.set_text_env(Some(Arc::new(env)));
    h.dictator.set_config(DictationConfig { voice_mode: Some(mode), ..h.dictator.config() });
    probe
}

#[test]
fn voice_mode_cleanup_applies_without_holding_the_registry_lock() {
    let ins = FakeInserter::new(InsertMethod::Accessibility, false);
    let h = harness(engine("beste jan tot morgen"), FakeMic::default(), vec![ins.clone()], false);
    let probe = with_probe(&h, mail_mode());
    h.record(60);
    let Status::Inserted { dictation } = h.wait_done() else { panic!("{:?}", h.statuses()) };

    assert_eq!(ins.text(), "Beste Jan, tot morgen.", "pipeline, then the LLM cleanup");
    assert_eq!(dictation.voice_mode.as_deref(), Some("email"), "mode id travels with the dictation");
    assert_eq!(dictation.engine.as_deref(), Some("t.fake/engine"));
    assert_eq!(*probe.lock_free.lock().unwrap(), [true], "registry lock free during the LLM call");
    assert_eq!(
        *probe.prompts.lock().unwrap(),
        ["Mail: Beste jan tot morgen!"],
        "cleanup got the pipeline text"
    );
}

#[test]
fn voice_mode_processors_and_cleanup_toggle() {
    let ins = FakeInserter::new(InsertMethod::Accessibility, false);
    let h = harness(engine("beste jan tot morgen"), FakeMic::default(), vec![ins.clone()], false);
    // Only the capitalizer: the (built-in) exclaim processor is not listed.
    let mut mode = mail_mode();
    mode.processors = vec![dint_modes::ProcessorConfig::new("t.fake/cap")];
    mode.llm = None;
    with_probe(&h, mode);
    h.record(60);
    let Status::Inserted { dictation } = h.wait_done() else { panic!("{:?}", h.statuses()) };
    assert_eq!(dictation.final_text, "Beste jan tot morgen", "mode processors selected, no prompt = no LLM");

    // The "AI cleanup" plugin switched off: the mode prompt is skipped.
    let ins = FakeInserter::new(InsertMethod::Accessibility, false);
    let h = harness(engine("beste jan tot morgen"), FakeMic::default(), vec![ins.clone()], false);
    h.registry.write().unwrap().load(Arc::new(dint_ai::CleanupPlugin::default())).unwrap();
    h.registry.write().unwrap().set_enabled(dint_ai::CLEANUP_PLUGIN_ID, false);
    let probe = with_probe(&h, mail_mode());
    h.record(60);
    let Status::Inserted { dictation } = h.wait_done() else { panic!("{:?}", h.statuses()) };
    assert_eq!(dictation.final_text, "Beste jan tot morgen!");
    assert!(probe.lock_free.lock().unwrap().is_empty(), "LLM not called");
}

// ---------- hands-free auto-stop ----------

fn with_auto_stop(h: &Harness, auto_stop: AutoStop) {
    h.dictator.set_config(DictationConfig { auto_stop: Some(auto_stop), ..h.dictator.config() });
}

fn count_inserted(h: &Harness) -> usize {
    h.statuses().iter().filter(|s| matches!(s, Status::Inserted { .. })).count()
}

#[test]
fn auto_stop_after_silence_inserts() {
    let ins = FakeInserter::new(InsertMethod::Accessibility, false);
    let mic = FakeMic { script: Some(vec![(300, 0.5)]), ..Default::default() };
    let h = harness(engine("hallo wereld"), mic, vec![ins.clone()], false);
    with_auto_stop(&h, AutoStop { silence_ms: 200, no_speech_ms: 2000, threshold: 0.01, max_ms: 60_000 });
    h.dictator.start().unwrap();
    // Never stopped by hand.
    let Status::Inserted { dictation } = h.wait_done() else { panic!("{:?}", h.statuses()) };
    assert_eq!(dictation.raw_text, "hallo wereld");
    assert_eq!(ins.text(), "Hallo wereld!");
    assert!(h.statuses().contains(&Status::Transcribing), "stopped like Dictator::stop");
    assert!(!h.dictator.is_recording());
    assert!(!h.mic.open.load(Ordering::SeqCst), "audio closed");
    assert_eq!(h.finished_events(), 1);
}

#[test]
fn auto_stop_without_speech_cancels() {
    let ins = FakeInserter::new(InsertMethod::Accessibility, false);
    let mic = FakeMic { script: Some(vec![]), ..Default::default() };
    let h = harness(engine("hallo wereld"), mic, vec![ins.clone()], false);
    with_auto_stop(&h, AutoStop { silence_ms: 200, no_speech_ms: 300, threshold: 0.01, max_ms: 60_000 });
    h.dictator.start().unwrap();
    assert_eq!(h.wait_done(), Status::Idle);
    assert_eq!(ins.calls.load(Ordering::SeqCst), 0, "nothing inserted");
    assert_eq!(h.engine.transcribed.load(Ordering::SeqCst), 0, "not transcribed");
    assert_eq!(h.finished_events(), 0);
    assert!(!h.statuses().contains(&Status::Transcribing), "cancelled, not stopped");
    assert!(!h.dictator.is_recording() && !h.dictator.is_busy());
    assert!(!h.mic.open.load(Ordering::SeqCst), "audio closed");
}

#[test]
fn manual_stop_still_works_with_auto_stop() {
    let ins = FakeInserter::new(InsertMethod::Accessibility, false);
    let h = harness(engine("met de hand"), FakeMic::default(), vec![ins.clone()], false);
    with_auto_stop(&h, AutoStop { silence_ms: 200, no_speech_ms: 300, threshold: 0.01, max_ms: 60_000 });
    h.record(150);
    assert!(matches!(h.wait_done(), Status::Inserted { .. }));
    // Give a stray watcher time to (wrongly) act again.
    thread::sleep(Duration::from_millis(500));
    assert_eq!(count_inserted(&h), 1, "{:?}", h.statuses());
    assert_eq!(h.finished_events(), 1);
    assert_eq!(ins.text(), "Met de hand!");
    assert_eq!(h.engine.transcribed.load(Ordering::SeqCst), 1);
    assert!(!h.dictator.is_busy());
}

#[test]
fn manual_cancel_with_auto_stop_ends_once() {
    let ins = FakeInserter::new(InsertMethod::Accessibility, false);
    let mic = FakeMic { script: Some(vec![]), ..Default::default() };
    let h = harness(engine("x"), mic, vec![ins.clone()], false);
    with_auto_stop(&h, AutoStop { silence_ms: 200, no_speech_ms: 300, threshold: 0.01, max_ms: 60_000 });
    h.dictator.start().unwrap();
    h.dictator.cancel();
    assert_eq!(h.wait_done(), Status::Idle);
    // The no-speech deadline passes; the watcher must not touch a new session.
    h.statuses.0.lock().unwrap().clear();
    h.dictator.set_config(DictationConfig { auto_stop: None, ..h.dictator.config() });
    h.dictator.start().unwrap();
    thread::sleep(Duration::from_millis(500));
    assert!(h.dictator.is_recording(), "new session untouched: {:?}", h.statuses());
    h.dictator.cancel();
    assert_eq!(h.wait_done(), Status::Idle);
    assert_eq!(h.statuses().iter().filter(|s| **s == Status::Idle).count(), 1);
}

#[test]
fn auto_stop_caps_a_reply_that_never_goes_quiet() {
    // Steady noise above the threshold never reads as silence: `max_ms` ends it.
    let ins = FakeInserter::new(InsertMethod::Accessibility, false);
    let h = harness(engine("lawaai"), FakeMic::default(), vec![ins.clone()], false);
    with_auto_stop(&h, AutoStop { silence_ms: 200, no_speech_ms: 300, threshold: 0.01, max_ms: 400 });
    h.dictator.start().unwrap();
    assert!(matches!(h.wait_done(), Status::Inserted { .. }), "{:?}", h.statuses());
    assert!(!h.dictator.is_recording());
    assert_eq!(h.finished_events(), 1);
}

fn reply_options(done: &Arc<Mutex<Vec<Status>>>) -> StartOptions {
    let d = done.clone();
    StartOptions {
        auto_stop: Some(AutoStop { silence_ms: 200, no_speech_ms: 2000, threshold: 0.01, max_ms: 60_000 }),
        on_done: Some(Box::new(move |s: &Status| d.lock().unwrap().push(s.clone()))),
    }
}

#[test]
fn start_options_belong_to_their_session_only() {
    let ins = FakeInserter::new(InsertMethod::Accessibility, false);
    let mic = FakeMic { script: Some(vec![(300, 0.5)]), ..Default::default() };
    let h = harness(engine("ja push maar"), mic, vec![ins.clone()], false);
    let done: Arc<Mutex<Vec<Status>>> = Arc::default();
    h.dictator.start_with(reply_options(&done)).unwrap();
    assert!(matches!(h.wait_done(), Status::Inserted { .. }), "{:?}", h.statuses());
    // `on_done` saw this session's final status, exactly once.
    let seen = done.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(matches!(&seen[0], Status::Inserted { dictation } if dictation.raw_text == "ja push maar"));

    // The next (manual) session has no auto-stop and no callback.
    h.statuses.0.lock().unwrap().clear();
    h.dictator.start().unwrap();
    thread::sleep(Duration::from_millis(600));
    assert!(h.dictator.is_recording(), "manual session keeps recording: {:?}", h.statuses());
    h.dictator.stop();
    assert!(matches!(h.wait_done(), Status::Inserted { .. }));
    assert_eq!(done.lock().unwrap().len(), 1, "callback not reused");
}

#[test]
fn refused_start_drops_its_options() {
    let ins = FakeInserter::new(InsertMethod::Accessibility, false);
    let h = harness(engine("x"), FakeMic::default(), vec![ins.clone()], false);
    h.dictator.start().unwrap();
    let done: Arc<Mutex<Vec<Status>>> = Arc::default();
    assert_eq!(h.dictator.start_with(reply_options(&done)).unwrap_err(), Error::Busy);
    thread::sleep(Duration::from_millis(60));
    h.dictator.stop();
    assert!(matches!(h.wait_done(), Status::Inserted { .. }));
    assert!(done.lock().unwrap().is_empty(), "a refused start never reports");
}

#[test]
fn cancelled_reply_reports_idle_to_its_callback() {
    let ins = FakeInserter::new(InsertMethod::Accessibility, false);
    let h = harness(engine("x"), FakeMic::default(), vec![ins.clone()], false);
    let done: Arc<Mutex<Vec<Status>>> = Arc::default();
    h.dictator.start_with(reply_options(&done)).unwrap();
    h.dictator.cancel();
    assert_eq!(h.wait_done(), Status::Idle);
    let deadline = Instant::now() + Duration::from_secs(2);
    while done.lock().unwrap().is_empty() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(*done.lock().unwrap(), vec![Status::Idle]);
}
