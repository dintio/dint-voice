//! One dictation at a time: open audio, transcribe (live or after
//! release), run the text pipeline, insert, report.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use dint_ai::{CleanupStep, Pipeline, TextEnv, TextJob};
use dint_core::{Dictation, InsertMethod};
use dint_plugin::{
    AudioChunk, AudioSink, AudioStream, CommandAction, Event, Registry, SpeechEngine, TargetApp, TextContext,
    TextMode, TranscribeOptions,
};

use crate::insert::{InsertPreferences, Inserter};
use crate::live::{LiveWorker, Msg};
use crate::{
    AutoStop, DictationConfig, Error, OnDone, Result, StartOptions, Status, guard, join_words, lock, read,
};

/// Receives every [`Status`] change. Called from background threads
/// (including the audio thread for level updates); must return quickly.
pub type StatusCallback = Arc<dyn Fn(Status) + Send + Sync>;

/// Returns the app that currently has focus (the dictation target).
pub type TargetFn = Box<dyn Fn() -> Option<TargetApp> + Send + Sync>;

/// Adjusts the config of one session once the focused app is known (voice
/// modes: language lock, engine, live/insert behaviour). Runs inside `start`.
pub type SessionHook = Arc<dyn Fn(&mut DictationConfig, Option<&TargetApp>) + Send + Sync>;

/// Asked before every start; `Some(reason)` refuses it with
/// [`Error::Blocked`] (no status change). Keeps dictation and recordings
/// mutually exclusive for every caller, including the shortcut.
pub type StartGuard = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// Minimum time between two `Recording { level }` updates (~20 per second).
const LEVEL_INTERVAL: Duration = Duration::from_millis(50);

/// How often the auto-stop watcher checks whether its session still runs.
const WATCH_POLL: Duration = Duration::from_millis(100);

/// Extra wall-clock time before the watcher cancels a session whose audio
/// never arrived (the sink counts samples, which a dead device never sends).
const NO_AUDIO_GRACE: Duration = Duration::from_secs(2);

/// Runs dictations. Cheap to share: wrap it in an `Arc`.
pub struct Dictator {
    shared: Arc<Shared>,
}

struct Shared {
    registry: Arc<RwLock<Registry>>,
    config: Mutex<DictationConfig>,
    on_status: StatusCallback,
    target: TargetFn,
    session_hook: Mutex<Option<SessionHook>>,
    /// LLM access for the voice mode's cleanup; `None` = no LLM step.
    text_env: Mutex<Option<Arc<dyn TextEnv>>>,
    start_guard: Mutex<Option<StartGuard>>,
    preferred: InsertPreferences,
    /// True from `start` until the session is fully finished or cancelled.
    busy: AtomicBool,
    /// True while `start` runs (guard, slow `open_session`), before the
    /// session is installed. Lets recordings refuse a start in progress.
    starting: AtomicBool,
    session: Mutex<Option<Session>>,
    /// Cancel flag of the session that is recording or finishing.
    cancel_flag: Mutex<Option<Arc<AtomicBool>>>,
    /// Source of session ids (auto-stop only acts on its own session).
    next_session: AtomicU64,
}

struct Session {
    id: u64,
    audio: Box<dyn AudioStream>,
    /// Cleared on stop/cancel so the audio callback stops reporting.
    active: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    buffer: Arc<Mutex<Vec<f32>>>,
    live: Option<LiveWorker>,
    engine_id: String,
    engine: Arc<dyn SpeechEngine>,
    target: Option<TargetApp>,
    config: DictationConfig,
    /// Auto-stop watcher to start once the session is installed.
    watch: Option<Watch>,
    /// [`StartOptions::on_done`] of this session.
    on_done: Option<OnDone>,
}

/// What the audio sink tells the auto-stop watcher.
enum AutoMsg {
    /// First speech heard.
    Heard,
    /// Silence after speech lasted long enough (or the session reached
    /// `max_ms` after speech): stop and insert.
    Stop,
    /// Nothing said in time: cancel.
    NoSpeech,
}

/// Auto-stop watcher of one session, before it runs.
struct Watch {
    rx: Receiver<AutoMsg>,
    auto: AutoStop,
}

/// Per-session speech tracking in the audio callback (counts samples, no
/// clocks, never blocks).
struct SpeechTracker {
    tx: Sender<AutoMsg>,
    threshold: f32,
    silence_samples: u64,
    no_speech_samples: u64,
    max_samples: u64,
    heard: bool,
    silent: u64,
    elapsed: u64,
    done: bool,
}

impl SpeechTracker {
    fn new(auto: AutoStop, sample_rate: u32, tx: Sender<AutoMsg>) -> Self {
        let samples = |ms: u32| u64::from(ms) * u64::from(sample_rate) / 1000;
        Self {
            tx,
            threshold: auto.threshold,
            silence_samples: samples(auto.silence_ms),
            no_speech_samples: samples(auto.no_speech_ms),
            max_samples: samples(auto.max_ms.max(auto.no_speech_ms)),
            heard: false,
            silent: 0,
            elapsed: 0,
            done: false,
        }
    }

    fn feed(&mut self, samples: &[f32]) {
        if self.done {
            return;
        }
        let n = samples.len() as u64;
        self.elapsed += n;
        if rms(samples) >= self.threshold {
            if !self.heard {
                self.heard = true;
                let _ = self.tx.send(AutoMsg::Heard);
            }
            self.silent = 0;
        } else {
            self.silent += n;
        }
        let signal = if self.heard {
            (self.silent >= self.silence_samples || self.elapsed >= self.max_samples).then_some(AutoMsg::Stop)
        } else {
            (self.elapsed >= self.no_speech_samples).then_some(AutoMsg::NoSpeech)
        };
        if let Some(msg) = signal {
            self.done = true;
            let _ = self.tx.send(msg);
        }
    }
}

/// How a finished session ended.
enum Outcome {
    Nothing,
    Inserted(Dictation),
    /// Text recognized but not inserted: kept in history, reported as failure.
    NotInserted(Dictation, String),
    Failed(String),
}

impl Dictator {
    pub fn new(
        registry: Arc<RwLock<Registry>>,
        config: DictationConfig,
        on_status: StatusCallback,
        target: TargetFn,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                registry,
                config: Mutex::new(config),
                on_status,
                target,
                session_hook: Mutex::new(None),
                text_env: Mutex::new(None),
                start_guard: Mutex::new(None),
                preferred: InsertPreferences::default(),
                busy: AtomicBool::new(false),
                starting: AtomicBool::new(false),
                session: Mutex::new(None),
                cancel_flag: Mutex::new(None),
                next_session: AtomicU64::new(1),
            }),
        }
    }

    /// Settings for the next dictation.
    pub fn set_config(&self, config: DictationConfig) {
        *lock(&self.shared.config) = config;
    }

    pub fn config(&self) -> DictationConfig {
        lock(&self.shared.config).clone()
    }

    /// Install (or clear) the per-session config hook.
    pub fn set_session_hook(&self, hook: Option<SessionHook>) {
        *lock(&self.shared.session_hook) = hook;
    }

    /// Install (or clear) the LLM access used for the voice mode's cleanup.
    pub fn set_text_env(&self, env: Option<Arc<dyn TextEnv>>) {
        *lock(&self.shared.text_env) = env;
    }

    /// Insert `text` into `target` outside a dictation (paste from history,
    /// quick actions) with the same fallback, panic guard and per-app
    /// preference as dictations. Returns the method that worked or a human
    /// message.
    pub fn insert_text(&self, target: TargetApp, text: &str) -> Result<InsertMethod, String> {
        Inserter::new(self.shared.registry.clone(), Some(target), self.shared.preferred.clone()).insert(text)
    }

    /// Install (or clear) the start guard.
    pub fn set_start_guard(&self, guard: Option<StartGuard>) {
        *lock(&self.shared.start_guard) = guard;
    }

    /// True while audio is being recorded.
    pub fn is_recording(&self) -> bool {
        lock(&self.shared.session).is_some()
    }

    /// True while `start` is opening the session (busy, not recording yet).
    pub fn is_starting(&self) -> bool {
        self.shared.starting.load(Ordering::SeqCst)
    }

    /// True while recording or while the last dictation is still being
    /// transcribed / inserted. `start` fails with [`Error::Busy`] meanwhile.
    pub fn is_busy(&self) -> bool {
        self.shared.busy.load(Ordering::SeqCst)
    }

    /// Start recording. Errors other than [`Error::Busy`] are also reported
    /// as [`Status::Failed`].
    pub fn start(&self) -> Result<()> {
        self.start_with(StartOptions::default())
    }

    /// [`Dictator::start`] with options for this session only. On an error the
    /// options are dropped (`on_done` is not called).
    pub fn start_with(&self, opts: StartOptions) -> Result<()> {
        if self.shared.busy.swap(true, Ordering::SeqCst) {
            return Err(Error::Busy);
        }
        // Visible before the guard runs: a recording that reserves its slot
        // after this point sees `starting` in its precheck; one that reserved
        // before is seen by the guard. The fence pairs with the one in the
        // recording precheck (store → load on both sides).
        self.shared.starting.store(true, Ordering::SeqCst);
        std::sync::atomic::fence(Ordering::SeqCst);
        let guard = lock(&self.shared.start_guard).clone();
        if let Some(reason) = guard.and_then(|g| g()) {
            self.shared.starting.store(false, Ordering::SeqCst);
            self.shared.busy.store(false, Ordering::SeqCst);
            return Err(Error::Blocked(reason));
        }
        match self.shared.open_session(opts.auto_stop) {
            Ok(mut session) => {
                session.on_done = opts.on_done;
                let watch = session.watch.take();
                let (id, active) = (session.id, session.active.clone());
                *lock(&self.shared.cancel_flag) = Some(session.cancelled.clone());
                *lock(&self.shared.session) = Some(session);
                // Cleared after the session is installed: there is no moment
                // where the dictation looks neither starting nor recording.
                self.shared.starting.store(false, Ordering::SeqCst);
                self.shared.status(Status::Recording { level: 0.0 });
                if let Some(watch) = watch {
                    self.shared.spawn_watcher(id, active, watch);
                }
                Ok(())
            }
            Err(e) => {
                self.shared.starting.store(false, Ordering::SeqCst);
                self.shared.busy.store(false, Ordering::SeqCst);
                self.shared.status(Status::Failed(e.to_string()));
                Err(e)
            }
        }
    }

    /// Stop recording and finish in the background (transcribe, insert).
    /// Returns immediately; progress arrives through the status callback.
    pub fn stop(&self) {
        self.shared.stop_session(None);
    }

    /// Abort: stop recording (or the running transcription) and insert
    /// nothing more. Text already inserted live stays.
    pub fn cancel(&self) {
        self.shared.cancel_session(None);
    }
}

impl Drop for Dictator {
    fn drop(&mut self) {
        if let Some(session) = lock(&self.shared.session).take() {
            session.cancelled.store(true, Ordering::SeqCst);
            session.active.store(false, Ordering::SeqCst);
            if let Some(live) = session.live {
                live.cancel();
            }
            stop_audio(session.audio);
        }
    }
}

impl Shared {
    /// Take the recording session: any (`None`) or only session `id`.
    fn take_session(&self, id: Option<u64>) -> Option<Session> {
        let mut slot = lock(&self.session);
        match id {
            Some(id) if slot.as_ref().is_none_or(|s| s.id != id) => None,
            _ => slot.take(),
        }
    }

    /// [`Dictator::stop`]; with `Some(id)` only if that session still records.
    fn stop_session(self: &Arc<Self>, id: Option<u64>) {
        let Some(session) = self.take_session(id) else { return };
        session.active.store(false, Ordering::SeqCst);
        self.status(Status::Transcribing);
        // Kept reachable so a failed spawn can still close the audio.
        let slot = Arc::new(Mutex::new(Some(session)));
        let (shared, s) = (self.clone(), slot.clone());
        let spawned = thread::Builder::new().name("dint-dictation-finish".into()).spawn(move || {
            if let Some(session) = lock(&s).take() {
                shared.finish(session);
            }
        });
        if let Err(e) = spawned {
            tracing::error!(%e, "could not start the finishing thread, finishing inline");
            if let Some(session) = lock(&slot).take() {
                self.clone().finish(session);
            }
        }
    }

    /// [`Dictator::cancel`]; with `Some(id)` only if that session still
    /// records (a finishing session is left alone).
    fn cancel_session(self: &Arc<Self>, id: Option<u64>) {
        if id.is_none()
            && let Some(flag) = lock(&self.cancel_flag).as_ref()
        {
            flag.store(true, Ordering::SeqCst);
        }
        let Some(session) = self.take_session(id) else { return };
        session.cancelled.store(true, Ordering::SeqCst);
        session.active.store(false, Ordering::SeqCst);
        if let Some(live) = session.live {
            live.cancel();
        }
        // Stopping a device can take a moment; do it off the caller's thread.
        let slot = Arc::new(Mutex::new(Some(session.audio)));
        let (shared, s) = (self.clone(), slot.clone());
        let on_done = Arc::new(Mutex::new(session.on_done));
        let d = on_done.clone();
        let close = move || {
            if let Some(audio) = lock(&s).take() {
                stop_audio(audio);
            }
            shared.done(Outcome::Nothing, lock(&d).take());
        };
        if let Err(e) = thread::Builder::new().name("dint-dictation-cancel".into()).spawn(close) {
            tracing::error!(%e, "could not start the cancel thread, closing inline");
            if let Some(audio) = lock(&slot).take() {
                stop_audio(audio);
            }
            self.done(Outcome::Nothing, lock(&on_done).take());
        }
    }

    /// Hands-free: wait for the audio sink's verdict on session `id` and
    /// stop / cancel it. Ends with the session (holds only a weak handle).
    fn spawn_watcher(self: &Arc<Self>, id: u64, active: Arc<AtomicBool>, watch: Watch) {
        let shared = Arc::downgrade(self);
        let Watch { rx, auto } = watch;
        let no_audio = Duration::from_millis(u64::from(auto.no_speech_ms)) + NO_AUDIO_GRACE;
        // Wall-clock cap in case audio stops arriving after speech was heard.
        let max = Duration::from_millis(u64::from(auto.max_ms.max(auto.no_speech_ms))) + NO_AUDIO_GRACE;
        let started = Instant::now();
        let run = move || {
            let mut heard = false;
            loop {
                if !active.load(Ordering::SeqCst) {
                    return;
                }
                let stop = match rx.recv_timeout(WATCH_POLL) {
                    Ok(AutoMsg::Heard) => {
                        heard = true;
                        continue;
                    }
                    Ok(AutoMsg::Stop) => true,
                    Ok(AutoMsg::NoSpeech) => false,
                    Err(RecvTimeoutError::Timeout) if !heard && started.elapsed() >= no_audio => false,
                    Err(RecvTimeoutError::Timeout) if heard && started.elapsed() >= max => true,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => return,
                };
                let Some(shared) = shared.upgrade() else { return };
                if stop {
                    tracing::info!(session = id, "auto-stop: silence after speech");
                    shared.stop_session(Some(id));
                } else {
                    tracing::info!(session = id, "auto-stop: no speech, cancelling");
                    shared.cancel_session(Some(id));
                }
                return;
            }
        };
        if let Err(e) = thread::Builder::new().name("dint-dictation-autostop".into()).spawn(run) {
            tracing::error!(%e, "could not start the auto-stop watcher; stop by hand");
        }
    }

    fn status(&self, status: Status) {
        let cb = &self.on_status;
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb(status))).is_err() {
            tracing::error!("status callback panicked");
        }
    }

    fn open_session(self: &Arc<Self>, auto_stop: Option<AutoStop>) -> Result<Session> {
        let mut config = lock(&self.config).clone();
        let target = guard("target app lookup", || Ok((self.target)())).unwrap_or(None);
        let hook = lock(&self.session_hook).clone();
        if let Some(hook) = hook {
            let _ = guard("session hook", || {
                hook(&mut config, target.as_ref());
                Ok(())
            });
        }

        if auto_stop.is_some() {
            config.auto_stop = auto_stop;
        }

        // Resolve everything first, then release the lock before calling plugins.
        let (engine_id, engine, source) = {
            let reg = read(&self.registry);
            let (engine_id, engine) = match &config.engine {
                Some(id) => reg
                    .speech_engine(id)
                    .map(|e| (id.clone(), e))
                    .ok_or_else(|| Error::NoSpeechEngine(Some(id.clone())))?,
                None => reg.first_speech_engine().ok_or(Error::NoSpeechEngine(None))?,
            };
            let (_, source) = reg.audio_sources().into_iter().next().ok_or(Error::NoAudioSource)?;
            (engine_id, engine, source)
        };

        let cancelled = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicBool::new(true));
        let buffer = Arc::new(Mutex::new(Vec::<f32>::with_capacity(config.sample_rate as usize * 30)));

        let live = if config.live && config.insert {
            self.start_live(&engine, &target, &config, &cancelled)
        } else {
            None
        };
        let tx = live.as_ref().map(LiveWorker::sender);

        let id = self.next_session.fetch_add(1, Ordering::SeqCst);
        let (tracker, watch) = match config.auto_stop {
            Some(auto) => {
                let (atx, rx) = std::sync::mpsc::channel();
                (Some(SpeechTracker::new(auto, config.sample_rate, atx)), Some(Watch { rx, auto }))
            }
            None => (None, None),
        };

        let sink = self.audio_sink(buffer.clone(), active.clone(), tx, tracker);
        let device = config.audio_device.clone();
        let rate = config.sample_rate;
        let opened =
            guard("audio source", || source.open(device.as_deref(), rate, sink).map_err(|e| e.to_string()));
        let audio = match opened {
            Ok(a) => a,
            Err(e) => {
                if let Some(live) = live {
                    live.cancel();
                }
                return Err(Error::Audio(e));
            }
        };

        let failures = read(&self.registry)
            .emit(&Event::DictationStarted { target_app: target.as_ref().map(|t| t.id.clone()) });
        for (id, e) in failures {
            tracing::warn!(subscriber = %id, %e, "dictation.started subscriber failed");
        }
        tracing::info!(engine = %engine_id, live = live.is_some(), "dictation started");

        Ok(Session {
            id,
            audio,
            active,
            cancelled,
            buffer,
            live,
            engine_id,
            engine,
            target,
            config,
            watch,
            on_done: None,
        })
    }

    fn start_live(
        &self,
        engine: &Arc<dyn SpeechEngine>,
        target: &Option<TargetApp>,
        config: &DictationConfig,
        cancelled: &Arc<AtomicBool>,
    ) -> Option<LiveWorker> {
        let opts = transcribe_options(config);
        let stream =
            match guard("speech engine", || engine.stream(&config.model, &opts).map_err(|e| e.to_string())) {
                Ok(Some(s)) => s,
                Ok(None) => return None,
                Err(e) => {
                    tracing::warn!(%e, "live transcription unavailable, inserting after release");
                    return None;
                }
            };
        let inserter = Inserter::new(self.registry.clone(), target.clone(), self.preferred.clone());
        let ctx = text_context(config, target);
        let mode = config.voice_mode.clone();
        LiveWorker::spawn(stream, self.registry.clone(), inserter, ctx, mode, cancelled.clone())
            .inspect_err(|e| tracing::warn!(%e, "could not start live transcription"))
            .ok()
    }

    /// The audio callback: buffer, forward to the live worker, report level,
    /// track speech for auto-stop. Never blocks on the engine and never
    /// stops the session itself (the watcher does).
    fn audio_sink(
        self: &Arc<Self>,
        buffer: Arc<Mutex<Vec<f32>>>,
        active: Arc<AtomicBool>,
        tx: Option<Sender<Msg>>,
        mut tracker: Option<SpeechTracker>,
    ) -> AudioSink {
        let shared = Arc::downgrade(self);
        let mut last_level: Option<Instant> = None;
        Box::new(move |samples: &[f32]| {
            if samples.is_empty() || !active.load(Ordering::SeqCst) {
                return;
            }
            lock(&buffer).extend_from_slice(samples);
            if let Some(tx) = &tx {
                let _ = tx.send(Msg::Samples(samples.to_vec()));
            }
            if let Some(tracker) = &mut tracker {
                tracker.feed(samples);
            }
            if last_level.is_none_or(|t| t.elapsed() >= LEVEL_INTERVAL)
                && let Some(shared) = shared.upgrade()
            {
                last_level = Some(Instant::now());
                shared.status(Status::Recording { level: rms(samples) });
            }
        })
    }

    /// Runs on the finishing thread.
    fn finish(self: Arc<Self>, session: Session) {
        let Session { audio, cancelled, buffer, live, engine_id, engine, target, config, on_done, .. } =
            session;
        stop_audio(audio);
        let samples = std::mem::take(&mut *lock(&buffer));
        let duration_ms = (samples.len() as u64 * 1000 / u64::from(config.sample_rate.max(1))) as u32;

        let job = Job {
            shared: &self,
            engine: &engine,
            engine_id: &engine_id,
            target,
            config,
            cancelled,
            duration_ms,
        };
        let outcome = match live {
            Some(live) => job.finish_live(live, samples),
            None => {
                let inserter =
                    Inserter::new(self.registry.clone(), job.target.clone(), self.preferred.clone());
                job.finish_batch(samples, inserter)
            }
        };
        self.done(outcome, on_done);
    }

    fn done(&self, outcome: Outcome, on_done: Option<OnDone>) {
        *lock(&self.cancel_flag) = None;
        self.busy.store(false, Ordering::SeqCst);
        let status = match outcome {
            Outcome::Nothing => Status::Idle,
            Outcome::Inserted(dictation) => {
                self.emit_finished(&dictation);
                Status::Inserted { dictation }
            }
            Outcome::NotInserted(dictation, message) => {
                self.emit_finished(&dictation);
                Status::NotInserted { dictation, message }
            }
            Outcome::Failed(msg) => Status::Failed(msg),
        };
        let Some(on_done) = on_done else { return self.status(status) };
        self.status(status.clone());
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_done(&status))).is_err() {
            tracing::error!("on_done callback panicked");
        }
    }

    fn emit_finished(&self, dictation: &Dictation) {
        let failures = read(&self.registry).emit(&Event::DictationFinished { dictation: dictation.clone() });
        for (id, e) in failures {
            tracing::warn!(subscriber = %id, %e, "dictation.finished subscriber failed");
        }
    }
}

/// Everything the finishing thread needs.
struct Job<'a> {
    shared: &'a Arc<Shared>,
    engine: &'a Arc<dyn SpeechEngine>,
    engine_id: &'a str,
    target: Option<TargetApp>,
    config: DictationConfig,
    cancelled: Arc<AtomicBool>,
    duration_ms: u32,
}

impl Job<'_> {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn finish_live(&self, live: LiveWorker, samples: Vec<f32>) -> Outcome {
        let out = live.finish();
        if self.is_cancelled() {
            return Outcome::Nothing;
        }
        if let Some(e) = &out.engine_error
            && out.raw.is_empty()
        {
            // Nothing came through live: fall back to one pass over the recording.
            tracing::warn!(%e, "live transcription failed, transcribing the full recording");
            let inserter = out.inserter.unwrap_or_else(|| {
                Inserter::new(
                    self.shared.registry.clone(),
                    self.target.clone(),
                    self.shared.preferred.clone(),
                )
            });
            return self.finish_batch(samples, inserter);
        }
        if out.raw.trim().is_empty() {
            return Outcome::Nothing;
        }
        let final_text = format!("{}{}", out.inserted, out.pending);
        let method = if out.inserted.is_empty() {
            InsertMethod::None
        } else {
            out.method.unwrap_or(InsertMethod::None)
        };
        let dictation = self.dictation(out.raw, final_text, method);
        match out.insert_error {
            Some(e) => Outcome::NotInserted(dictation, e),
            None => Outcome::Inserted(dictation),
        }
    }

    fn finish_batch(&self, samples: Vec<f32>, mut inserter: Inserter) -> Outcome {
        if samples.is_empty() || self.is_cancelled() {
            return Outcome::Nothing;
        }
        let chunk = AudioChunk { sample_rate: self.config.sample_rate, samples };
        let opts = transcribe_options(&self.config);
        let segments = match guard("speech engine", || {
            self.engine.transcribe(&self.config.model, &chunk, &opts).map_err(|e| e.to_string())
        }) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(engine = %self.engine_id, %e, "transcription failed");
                return Outcome::Failed(format!("Transcription failed: {e}"));
            }
        };
        let mut raw = String::new();
        for s in &segments {
            let add = join_words(&raw, s.text.trim());
            raw.push_str(&add);
        }
        let raw = raw.trim().to_owned();
        if raw.is_empty() || self.is_cancelled() {
            return Outcome::Nothing;
        }

        let ctx = text_context(&self.config, &self.target);
        let command = read(&self.shared.registry).match_command(&raw, &ctx);
        let final_text = match command {
            Some((_, CommandAction::InsertText { text })) => text,
            Some((id, CommandAction::Custom { name, args })) => {
                tracing::info!(command = %id, %name, "custom voice command");
                let failures = read(&self.shared.registry).emit(&Event::CommandCustom { name, args });
                for (id, e) in failures {
                    tracing::warn!(subscriber = %id, %e, "command.custom subscriber failed");
                }
                return Outcome::Nothing;
            }
            Some((id, action)) => {
                tracing::info!(command = %id, ?action, "voice command not supported yet");
                return Outcome::Failed(format!("The voice command \"{raw}\" is not supported yet"));
            }
            None => self.process_text(&raw, ctx),
        };
        if final_text.is_empty() || self.is_cancelled() {
            return Outcome::Nothing;
        }

        if !self.config.insert {
            return Outcome::Inserted(self.dictation(raw, final_text, InsertMethod::None));
        }
        match inserter.insert(&final_text) {
            Ok(method) => Outcome::Inserted(self.dictation(raw, final_text, method)),
            Err(e) => Outcome::NotInserted(self.dictation(raw, final_text, InsertMethod::None), e),
        }
    }

    /// Full text job: pipeline, then the voice mode's LLM cleanup. The
    /// registry is only read-locked around the pipeline passes, never during
    /// the LLM call.
    fn process_text(&self, raw: &str, ctx: TextContext) -> String {
        let env = lock(&self.shared.text_env).clone();
        let (budget, max_change) =
            env.as_ref().map_or((dint_ai::DEFAULT_BUDGET, dint_ai::DEFAULT_MAX_CHANGE), |e| e.limits());
        let vocabulary = env.as_ref().map(|e| e.vocabulary()).unwrap_or_default();
        let job = TextJob {
            ctx,
            mode: self.config.voice_mode.as_ref(),
            pipeline: Pipeline::All,
            cleanup: CleanupStep::Auto,
            budget,
            max_change,
            vocabulary: &vocabulary,
            ..TextJob::new(raw)
        };
        let out = guard("text pipeline", || Ok(job.run(Some(&self.shared.registry), env.as_deref())))
            .unwrap_or_else(|e| {
                tracing::error!(%e, "text job failed, keeping the raw text");
                dint_ai::TextOutput {
                    text: raw.to_owned(),
                    changed_by: vec![],
                    errors: vec![],
                    cleanup: dint_ai::CleanupOutcome::NotRun,
                }
            });
        tracing::debug!(changed_by = ?out.changed_by, cleanup = ?out.cleanup, "text job done");
        out.text
    }

    fn dictation(&self, raw_text: String, final_text: String, method: InsertMethod) -> Dictation {
        Dictation {
            id: dint_core::Id::new(),
            created_at: dint_core::now(),
            raw_text,
            final_text,
            language: single_language(&self.config),
            target_app: self.target.as_ref().map(|t| t.id.clone()).filter(|id| !id.is_empty()),
            insert_method: Some(method),
            duration_ms: self.duration_ms,
            model: if self.config.model.is_empty() { None } else { Some(self.config.model.clone()) },
            audio: None,
            voice_mode: self.config.voice_mode.as_ref().map(|m| m.id.clone()),
            engine: Some(self.engine_id.to_owned()),
        }
    }
}

fn stop_audio(audio: Box<dyn AudioStream>) {
    if let Err(e) = guard("audio source", || audio.stop().map_err(|e| e.to_string())) {
        tracing::warn!(%e, "stopping the audio source failed");
    }
}

fn transcribe_options(config: &DictationConfig) -> TranscribeOptions {
    TranscribeOptions { languages: config.languages.clone(), ..Default::default() }
}

fn single_language(config: &DictationConfig) -> Option<String> {
    match config.languages.as_slice() {
        [one] => Some(one.clone()),
        _ => None,
    }
}

fn text_context(config: &DictationConfig, target: &Option<TargetApp>) -> TextContext {
    TextContext {
        mode: TextMode::Dictation,
        language: single_language(config),
        target: target.clone(),
        text_before: None,
        voice_mode: config.voice_mode.as_ref().map(|m| m.id.clone()),
    }
}

/// Root mean square of `samples`, clamped to 0.0..=1.0.
fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f32 = samples.iter().map(|s| s * s).sum();
    (sum / samples.len() as f32).sqrt().clamp(0.0, 1.0)
}
