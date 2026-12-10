//! Controller tests with scripted sources, an in-memory store and fake
//! kinds. No hardware; short real sleeps only where the threads run.

use std::path::Path;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc;

use dint_capture::TrackSpec;
use dint_capture::testing::ScriptedSource;
use dint_core::{FakeClock, Track, TrackKind as CoreTrack};
use serde_json::json;

use super::*;

const DEVICE: &str = "desktop";

/// Store that records calls and can be told to fail.
#[derive(Default)]
struct FakeStore {
    calls: Mutex<Vec<String>>,
    fail_start: AtomicBool,
    rows: Mutex<Vec<(Id<Recording>, RecordingState)>>,
}

impl FakeStore {
    fn calls(&self) -> Vec<String> {
        lock(&self.calls).clone()
    }
    fn row(&self, id: Id<Recording>) -> Option<RecordingState> {
        lock(&self.rows).iter().rev().find(|(r, _)| *r == id).map(|(_, s)| *s)
    }
}

impl SessionStore for FakeStore {
    fn settings(&self, video: bool) -> SessionSettings {
        SessionSettings {
            min_free_mb: if video { 500 } else { 200 },
            pause_keep_s: 300,
            all_lost_s: 30,
            mic_device: None,
        }
    }
    fn start_recording(&self, rec: &Recording) -> Result<(), RecordingError> {
        lock(&self.calls).push("start_recording".into());
        if self.fail_start.load(Ordering::SeqCst) {
            return Err(RecordingError::failed("disk on fire"));
        }
        lock(&self.rows).push((rec.id, rec.state));
        Ok(())
    }
    fn set_recording_state(&self, id: Id<Recording>, state: RecordingState) -> Result<(), String> {
        lock(&self.calls).push(format!("state:{}", state.as_str()));
        lock(&self.rows).push((id, state));
        Ok(())
    }
    fn finish_recording(
        &self,
        id: Id<Recording>,
        state: RecordingState,
        reason: Option<StopReason>,
        _duration_ms: u64,
        code: Option<&str>,
    ) -> Result<(), String> {
        lock(&self.calls).push(format!(
            "finish:{}:{}:{}",
            state.as_str(),
            reason.map_or("-", StopReason::as_str),
            code.unwrap_or("-")
        ));
        lock(&self.rows).push((id, state));
        Ok(())
    }
}

/// Journal shared by a fake kind and the test.
#[derive(Clone, Default)]
struct Journal(Arc<Mutex<Vec<String>>>);

impl Journal {
    fn push(&self, s: impl Into<String>) {
        lock(&self.0).push(s.into());
    }
    fn all(&self) -> Vec<String> {
        lock(&self.0).clone()
    }
    fn has(&self, s: &str) -> bool {
        self.all().iter().any(|x| x == s)
    }
}

struct FakeKind {
    kind: Kind,
    rig: Arc<Rig>,
    journal: Journal,
    fail_prepare: bool,
    /// Sleep during prepare (slow start) until released.
    gate: Option<mpsc::Receiver<()>>,
    post_gate: Option<mpsc::Receiver<()>>,
    no_pause: bool,
}

struct FakeActive {
    kind: Kind,
    journal: Journal,
    post_gate: Option<mpsc::Receiver<()>>,
    no_pause: bool,
    poll_stop: Arc<AtomicBool>,
}

impl KindAdapter for FakeKind {
    fn kind(&self) -> Kind {
        self.kind
    }
    fn prepare(self: Box<Self>, ctx: &PrepareCtx) -> Result<Prepared, RecordingError> {
        self.journal.push("prepare");
        if let Some(g) = &self.gate {
            let _ = g.recv_timeout(Duration::from_secs(5));
        }
        if self.fail_prepare {
            return Err(RecordingError::failed("no camera"));
        }
        let mut cfg = ctx.session_config(self.rig.dir.path().join("media"));
        cfg.sample_rate = 1000;
        let tracks = vec![TrackSpec::new(CoreTrack::Microphone, "mic", Arc::new(self.rig.mic.clone()))];
        let session = RecordingSession::new(cfg, tracks, ctx.clock.clone()).map_err(|e| e.to_string())?;
        Ok(Prepared {
            session,
            active: Box::new(FakeActive {
                kind: self.kind,
                journal: self.journal.clone(),
                post_gate: self.post_gate,
                no_pause: self.no_pause,
                poll_stop: self.rig.poll_stop.clone(),
            }),
        })
    }
}

impl ActiveKind for FakeActive {
    fn persist_after(&mut self, _rec: &Recording, _s: &RecordingSession) -> Result<(), String> {
        self.journal.push("persist");
        Ok(())
    }
    fn on_started(&mut self, _s: &SharedSession) {
        self.journal.push("started");
    }
    fn poll(&mut self, _s: &RecordingSession) -> Option<StopReason> {
        self.poll_stop.swap(false, Ordering::SeqCst).then_some(StopReason::Error)
    }
    fn status(&self, s: &RecordingSession) -> Value {
        json!({ "state": s.state().as_str(), "kind": self.kind.as_str() })
    }
    fn phase_status(&self, phase: Phase, error: Option<&str>) -> Value {
        json!({ "state": phase.as_str(), "error": error })
    }
    fn check_pause(&self) -> Result<(), String> {
        if self.no_pause { Err("cannot pause".into()) } else { Ok(()) }
    }
    fn before_stop(&mut self) {
        self.journal.push("before_stop");
    }
    fn finish(self: Box<Self>, f: &FinishedRecording, t0_ns: Option<u64>) -> Result<PostWork, String> {
        assert!(t0_ns.is_some(), "recorded sessions have a t0");
        self.journal.push(format!("finish:{}", f.stop_reason.as_str()));
        let (journal, gate) = (self.journal.clone(), self.post_gate);
        Ok(Box::new(move || {
            if let Some(g) = gate {
                let _ = g.recv_timeout(Duration::from_secs(5));
            }
            journal.push("post");
            Some(json!({ "state": "idle" }))
        }))
    }
    fn fail(self: Box<Self>, stage: FailStage, code: &str, _message: &str) {
        self.journal.push(format!("fail:{stage:?}:{code}"));
    }
}

struct Rig {
    dir: tempfile::TempDir,
    clock: FakeClock,
    mic: ScriptedSource,
    store: Arc<FakeStore>,
    events: Arc<Mutex<Vec<SessionEvent>>>,
    poll_stop: Arc<AtomicBool>,
}

impl Rig {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            dir: tempfile::tempdir().unwrap(),
            clock: FakeClock::new(1_000_000_000),
            mic: ScriptedSource::new(Track::Microphone, &[("builtin", true)]),
            store: Arc::new(FakeStore::default()),
            events: Arc::default(),
            poll_stop: Arc::default(),
        })
    }

    fn controller(self: &Arc<Self>) -> RecordingController {
        let mut cfg = ControllerConfig::new(
            DEVICE,
            self.dir.path().join("run/recording.lock"),
            Arc::new(self.clock.clone()),
        );
        cfg.tick_every = Duration::from_millis(5);
        cfg.status_every = Duration::from_millis(5);
        let c = RecordingController::new(cfg, self.store.clone());
        let events = self.events.clone();
        c.set_sink(Arc::new(move |e| lock(&events).push(e)));
        c
    }

    fn kind(self: &Arc<Self>, kind: Kind, journal: &Journal) -> Box<FakeKind> {
        Box::new(FakeKind {
            kind,
            rig: self.clone(),
            journal: journal.clone(),
            fail_prepare: false,
            gate: None,
            post_gate: None,
            no_pause: false,
        })
    }

    /// Feed audio until `cond` holds (or panic after ~2 s).
    fn feed_until(&self, cond: impl Fn() -> bool) {
        for _ in 0..400 {
            if cond() {
                return;
            }
            self.clock.advance_ms(10);
            self.mic.push(&[0.1; 10]);
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("condition not reached");
    }

    fn changes(&self) -> Vec<(Kind, Phase)> {
        lock(&self.events)
            .iter()
            .filter_map(|e| match e {
                SessionEvent::Changed { kind, phase } => Some((*kind, *phase)),
                _ => None,
            })
            .collect()
    }
}

fn wait_for(cond: impl Fn() -> bool) {
    for _ in 0..400 {
        if cond() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("condition not reached");
}

fn phase(c: &RecordingController) -> Option<Phase> {
    c.view().map(|v| v.phase)
}

#[test]
fn start_record_stop_runs_the_full_lifecycle() {
    let rig = Rig::new();
    let c = rig.controller();
    let j = Journal::default();
    let info = c.start(rig.kind(Kind::Meeting, &j)).unwrap();
    assert_eq!(info.kind, Kind::Meeting);
    assert!(c.is_active());
    assert_eq!(c.active_recording(Kind::Meeting), Some(info.recording));
    rig.feed_until(|| phase(&c) == Some(Phase::Recording));
    wait_for(|| rig.store.row(info.recording) == Some(RecordingState::Recording));

    assert_eq!(c.stop(Some(Kind::Meeting), StopReason::User).unwrap(), Kind::Meeting);
    assert!(!c.is_active(), "slot is free right after stop");
    wait_for(|| j.has("post"));
    wait_for(|| c.pending_posts() == 0);
    assert_eq!(
        j.all(),
        ["prepare", "persist", "started", "before_stop", "finish:user", "post"],
        "kind hooks run in order"
    );
    let calls = rig.store.calls();
    assert_eq!(calls.first().map(String::as_str), Some("start_recording"));
    assert!(calls.contains(&"state:recording".to_owned()), "row leaves arming: {calls:?}");
    assert_eq!(calls.last().map(String::as_str), Some("finish:done:user:-"));
}

#[test]
fn events_arrive_in_order() {
    let rig = Rig::new();
    let c = rig.controller();
    let j = Journal::default();
    c.start(rig.kind(Kind::Screen, &j)).unwrap();
    rig.feed_until(|| phase(&c) == Some(Phase::Recording));
    c.stop(None, StopReason::User).unwrap();
    wait_for(|| lock(&rig.events).iter().any(|e| matches!(e, SessionEvent::PostDone { .. })));
    assert_eq!(
        rig.changes(),
        [
            (Kind::Screen, Phase::Starting),
            (Kind::Screen, Phase::Arming),
            (Kind::Screen, Phase::Recording),
            (Kind::Screen, Phase::Processing),
            (Kind::Screen, Phase::Idle),
        ]
    );
    let events = lock(&rig.events).clone();
    let statuses: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            SessionEvent::Status { payload, .. } => Some(payload["state"].as_str().unwrap_or("").to_owned()),
            _ => None,
        })
        .collect();
    let processing = statuses.iter().position(|s| s == "processing").unwrap();
    assert!(statuses[..processing].iter().any(|s| s == "recording"), "{statuses:?}");
    assert_eq!(statuses.last().map(String::as_str), Some("idle"), "post work sends the final status");
    assert!(matches!(events.last(), Some(SessionEvent::PostDone { kind: Kind::Screen })));
}

#[test]
fn kinds_are_mutually_exclusive() {
    let rig = Rig::new();
    let c = rig.controller();
    let j = Journal::default();
    c.start(rig.kind(Kind::Camera, &j)).unwrap();
    let e = c.start(rig.kind(Kind::Meeting, &Journal::default())).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Busy);
    assert!(e.message.contains("camera"), "{e}");
    let e = c.start(rig.kind(Kind::Camera, &Journal::default())).unwrap_err();
    assert_eq!(e.message, "A camera recording is already running");
    assert_eq!(c.stop(Some(Kind::Screen), StopReason::User).unwrap_err().kind, ErrorKind::NotActive);
    assert_eq!(c.active_kind(), Some(Kind::Camera));
    c.abort(None).unwrap();
    assert!(!c.is_active());
    c.start(rig.kind(Kind::Meeting, &Journal::default())).unwrap();
    assert_eq!(c.active_kind(), Some(Kind::Meeting));
    c.abort(None).unwrap();
}

#[test]
fn starting_reservation_blocks_other_starts_without_holding_the_lock() {
    let rig = Rig::new();
    let c = rig.controller();
    let (release, gate) = mpsc::channel();
    let mut slow = rig.kind(Kind::Screen, &Journal::default());
    slow.gate = Some(gate);
    let c2 = c.clone();
    let t = std::thread::spawn(move || c2.start(slow));
    wait_for(|| phase(&c) == Some(Phase::Starting));
    // Queries answer while the start is slow.
    assert_eq!(c.status(Kind::Screen), Err(Phase::Starting));
    assert_eq!(c.status(Kind::Meeting), Ok(None));
    assert!(c.is_active());
    let e = c.start(rig.kind(Kind::Meeting, &Journal::default())).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Busy);
    assert_eq!(c.stop(None, StopReason::User).unwrap_err().kind, ErrorKind::Busy, "cannot stop a start");
    release.send(()).unwrap();
    t.join().unwrap().unwrap();
    assert_eq!(phase(&c), Some(Phase::Arming));
    c.abort(None).unwrap();
}

#[test]
fn precheck_runs_after_the_reservation() {
    let rig = Rig::new();
    let c = rig.controller();
    let c2 = c.clone();
    let j = Journal::default();
    let e = c
        .start_with(rig.kind(Kind::Meeting, &j), &|| {
            assert_eq!(c2.active_kind(), Some(Kind::Meeting), "slot reserved before the check");
            Err(RecordingError::busy("dictating"))
        })
        .unwrap_err();
    assert_eq!(e.message, "dictating");
    assert!(!c.is_active());
    assert!(j.all().is_empty(), "nothing prepared");
}

#[test]
fn slot_is_released_when_prepare_fails() {
    let rig = Rig::new();
    let c = rig.controller();
    let mut k = rig.kind(Kind::Camera, &Journal::default());
    k.fail_prepare = true;
    assert_eq!(c.start(k).unwrap_err().message, "no camera");
    assert!(!c.is_active());
    assert!(rig.store.calls().is_empty(), "no row for a start that never armed");
    assert_eq!(rig.changes(), [(Kind::Camera, Phase::Starting), (Kind::Camera, Phase::Idle)]);
    c.start(rig.kind(Kind::Camera, &Journal::default())).unwrap();
    c.abort(None).unwrap();
}

#[test]
fn slot_is_released_when_the_store_fails() {
    let rig = Rig::new();
    let c = rig.controller();
    rig.store.fail_start.store(true, Ordering::SeqCst);
    let j = Journal::default();
    let e = c.start(rig.kind(Kind::Meeting, &j)).unwrap_err();
    assert_eq!(e.message, "disk on fire");
    assert!(!c.is_active());
    assert!(j.has("fail:Persist:E_STORE"), "{:?}", j.all());
    // The session was cancelled: the lock is free again.
    rig.store.fail_start.store(false, Ordering::SeqCst);
    c.start(rig.kind(Kind::Meeting, &Journal::default())).unwrap();
    c.abort(None).unwrap();
}

#[test]
fn session_start_failure_releases_the_slot() {
    let rig = Rig::new();
    let c = rig.controller();
    // Another process holds the recording lock.
    let _held = dint_capture::RecordingLock::acquire(
        rig.dir.path().join("run/recording.lock"),
        dint_capture::LockHolder {
            pid: std::process::id(),
            recording_id: "other".into(),
            request_id: None,
            started_at_ms: 1,
        },
    )
    .unwrap();
    let j = Journal::default();
    let e = c.start(rig.kind(Kind::Meeting, &j)).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Busy, "{e}");
    assert!(j.has("fail:Start:E_ALREADY_RECORDING"), "{:?}", j.all());
    assert!(!c.is_active());
}

#[test]
fn arming_timeout_aborts_and_frees_the_slot() {
    let rig = Rig::new();
    let c = rig.controller();
    let j = Journal::default();
    let info = c.start(rig.kind(Kind::Meeting, &j)).unwrap();
    rig.mic.hang();
    // No audio: the arm timeout (5 s on the fake clock) fires.
    for _ in 0..100 {
        if !c.is_active() {
            break;
        }
        rig.clock.advance_ms(100);
        std::thread::sleep(Duration::from_millis(5));
    }
    wait_for(|| !c.is_active());
    wait_for(|| j.has("fail:Arming:E_ARM_TIMEOUT"));
    assert_eq!(rig.store.row(info.recording), Some(RecordingState::Failed));
    assert!(rig.store.calls().contains(&"finish:failed:error:E_ARM_TIMEOUT".to_owned()));
    assert_eq!(rig.changes().last(), Some(&(Kind::Meeting, Phase::Idle)));
}

#[test]
fn abort_discards_and_marks_cancelled() {
    let rig = Rig::new();
    let c = rig.controller();
    let j = Journal::default();
    let info = c.start(rig.kind(Kind::Camera, &j)).unwrap();
    assert_eq!(c.abort(Some(Kind::Camera)).unwrap(), Kind::Camera);
    assert!(!c.is_active());
    assert!(j.has("fail:Arming:E_CANCELLED"));
    assert_eq!(rig.store.row(info.recording), Some(RecordingState::Failed));
    assert_eq!(c.abort(None).unwrap_err().kind, ErrorKind::NotActive);
}

#[test]
fn pause_and_resume_mirror_into_the_row() {
    let rig = Rig::new();
    let c = rig.controller();
    let j = Journal::default();
    let info = c.start(rig.kind(Kind::Camera, &j)).unwrap();
    rig.feed_until(|| phase(&c) == Some(Phase::Recording));
    c.pause(Some(Kind::Camera), true).unwrap();
    assert_eq!(phase(&c), Some(Phase::Paused));
    assert!(c.view().unwrap().paused());
    assert_eq!(rig.store.row(info.recording), Some(RecordingState::Paused));
    c.pause(None, false).unwrap();
    assert_eq!(phase(&c), Some(Phase::Recording));
    assert_eq!(rig.store.row(info.recording), Some(RecordingState::Recording));
    assert_eq!(c.pause(Some(Kind::Meeting), true).unwrap_err().kind, ErrorKind::NotActive);
    c.stop(None, StopReason::User).unwrap();
    assert_eq!(c.pause(None, true).unwrap_err().kind, ErrorKind::NotActive);
}

#[test]
fn kinds_can_refuse_pause() {
    let rig = Rig::new();
    let c = rig.controller();
    let mut k = rig.kind(Kind::Camera, &Journal::default());
    k.no_pause = true;
    c.start(k).unwrap();
    rig.feed_until(|| phase(&c) == Some(Phase::Recording));
    assert_eq!(c.pause(None, true).unwrap_err().kind, ErrorKind::Unsupported);
    c.abort(None).unwrap();
}

#[test]
fn kind_poll_stops_the_recording() {
    let rig = Rig::new();
    let c = rig.controller();
    let j = Journal::default();
    c.start(rig.kind(Kind::Camera, &j)).unwrap();
    rig.feed_until(|| phase(&c) == Some(Phase::Recording));
    rig.poll_stop.store(true, Ordering::SeqCst);
    wait_for(|| !c.is_active());
    wait_for(|| j.has("post"));
    assert!(j.has("finish:error"), "{:?}", j.all());
}

#[test]
fn shutdown_stops_with_shutdown_reason_and_waits_for_post() {
    let rig = Rig::new();
    let c = rig.controller();
    let j = Journal::default();
    let (release, gate) = mpsc::channel();
    let mut k = rig.kind(Kind::Screen, &j);
    k.post_gate = Some(gate);
    c.start(k).unwrap();
    rig.feed_until(|| phase(&c) == Some(Phase::Recording));
    let c2 = c.clone();
    let t = std::thread::spawn(move || c2.shutdown(Instant::now() + Duration::from_secs(5)));
    wait_for(|| j.has("finish:shutdown"));
    std::thread::sleep(Duration::from_millis(20));
    assert!(!t.is_finished(), "waits for post-processing");
    release.send(()).unwrap();
    let report = t.join().unwrap();
    assert_eq!(report, ShutdownReport { stopped: Some(Kind::Screen), drained: true });
    assert!(rig.store.calls().contains(&"finish:done:shutdown:-".to_owned()));
    // Closed: no new starts.
    assert_eq!(
        c.start(rig.kind(Kind::Meeting, &Journal::default())).unwrap_err().kind,
        ErrorKind::Unavailable
    );
}

/// A start that is still slow when `shutdown` gives up waiting must not
/// install a recording afterwards: it is cancelled and its row failed.
#[test]
fn start_finishing_after_shutdown_is_cancelled() {
    let rig = Rig::new();
    let c = rig.controller();
    let j = Journal::default();
    let (release, gate) = mpsc::channel();
    let mut slow = rig.kind(Kind::Meeting, &j);
    slow.gate = Some(gate);
    let c2 = c.clone();
    let t = std::thread::spawn(move || c2.start(slow));
    wait_for(|| phase(&c) == Some(Phase::Starting));
    let report = c.shutdown(Instant::now() + Duration::from_millis(30));
    assert_eq!(report, ShutdownReport { stopped: None, drained: true });
    release.send(()).unwrap();
    let e = t.join().unwrap().unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unavailable, "{e}");
    assert!(!c.is_active(), "the slot is free");
    assert!(j.has("fail:Arming:E_SHUTDOWN"), "{:?}", j.all());
    assert!(!j.has("finish:shutdown"), "never recorded");
    assert_eq!(rig.store.calls().last().map(String::as_str), Some("finish:failed:shutdown:E_SHUTDOWN"));
    assert_eq!(rig.changes().last(), Some(&(Kind::Meeting, Phase::Idle)));
    // The recording lock was released: a fresh controller could record.
    let c3 = rig.controller();
    c3.start(rig.kind(Kind::Meeting, &Journal::default())).unwrap();
    c3.abort(None).unwrap();
}

/// `view()` (start guard, notify, tray) must answer while the session lock
/// is held, e.g. by the status thread inside a slow kind poll.
#[test]
fn view_never_waits_on_the_session_lock() {
    let rig = Rig::new();
    let c = rig.controller();
    c.start(rig.kind(Kind::Camera, &Journal::default())).unwrap();
    let session = {
        let st = lock(&c.inner.state);
        match st.entry.as_ref() {
            Some(Entry { slot: Slot::Active(l), .. }) => l.session.clone(),
            _ => panic!("not active"),
        }
    };
    let held = lock(&session);
    let (tx, rx) = mpsc::channel();
    let c2 = c.clone();
    std::thread::spawn(move || {
        let _ = tx.send((c2.view().map(|v| v.kind), c2.is_active(), c2.active_kind()));
    });
    let got = rx.recv_timeout(Duration::from_secs(2)).expect("view() blocked on the session lock");
    assert_eq!(got, (Some(Kind::Camera), true, Some(Kind::Camera)));
    drop(held);
    c.abort(None).unwrap();
}

/// The sink may read the controller (like the app's `notify`) while a
/// recording is aborted: no controller lock is held across emits.
#[test]
fn sink_can_query_the_controller_during_abort() {
    let rig = Rig::new();
    let c = rig.controller();
    let seen = Arc::new(AtomicUsize::new(0));
    {
        let (c2, seen) = (c.clone(), seen.clone());
        c.set_sink(Arc::new(move |e| {
            if matches!(e, SessionEvent::Status { .. } | SessionEvent::Changed { .. }) {
                let _ = c2.view();
                let _ = c2.status(Kind::Camera);
                seen.fetch_add(1, Ordering::SeqCst);
            }
        }));
    }
    c.start(rig.kind(Kind::Camera, &Journal::default())).unwrap();
    let (tx, rx) = mpsc::channel();
    let c3 = c.clone();
    std::thread::spawn(move || {
        let _ = tx.send(c3.abort(None));
    });
    rx.recv_timeout(Duration::from_secs(2)).expect("abort deadlocked").unwrap();
    assert!(seen.load(Ordering::SeqCst) > 0);
}

#[test]
fn shutdown_wait_is_bounded() {
    let rig = Rig::new();
    let c = rig.controller();
    let (_keep, gate) = mpsc::channel::<()>();
    let mut k = rig.kind(Kind::Screen, &Journal::default());
    k.post_gate = Some(gate);
    c.start(k).unwrap();
    rig.feed_until(|| phase(&c) == Some(Phase::Recording));
    let t0 = Instant::now();
    let report = c.shutdown(Instant::now() + Duration::from_millis(50));
    assert!(t0.elapsed() < Duration::from_secs(2));
    assert_eq!(report, ShutdownReport { stopped: Some(Kind::Screen), drained: false });
}

#[test]
fn shutdown_when_idle_is_a_no_op() {
    let rig = Rig::new();
    let c = rig.controller();
    assert_eq!(
        c.shutdown(Instant::now() + Duration::from_millis(10)),
        ShutdownReport { stopped: None, drained: true }
    );
}

#[test]
fn status_reads_the_running_kind_only() {
    let rig = Rig::new();
    let c = rig.controller();
    assert_eq!(c.status(Kind::Meeting), Ok(None));
    c.start(rig.kind(Kind::Meeting, &Journal::default())).unwrap();
    let s = c.status(Kind::Meeting).unwrap().unwrap();
    assert_eq!(s["kind"], "meeting");
    assert_eq!(s["state"], "arming");
    assert_eq!(c.status(Kind::Screen), Ok(None));
    c.abort(None).unwrap();
}

#[test]
fn session_config_from_settings() {
    let s = SessionSettings { min_free_mb: 300, pause_keep_s: 120, all_lost_s: 2, mic_device: None };
    let cfg = session_config("rid", "/tmp/a".into(), "/tmp/l".into(), &s, false);
    assert_eq!(cfg.recording_id, "rid");
    assert_eq!(cfg.sample_rate, 48_000);
    assert_eq!(cfg.disk.min_free_bytes, 300 * 1024 * 1024);
    assert_eq!(cfg.pause_keep_sources, Duration::from_secs(120));
    assert_eq!(cfg.all_sources_lost_after, Duration::from_secs(5), "clamped to a sane minimum");
    assert_eq!(cfg.track_path(CoreTrack::Microphone), Path::new("/tmp/a").join("rid-microphone.wav"));
    let s = SessionSettings { min_free_mb: 20, ..s };
    let v = session_config("rid", "/tmp/a".into(), "/tmp/l".into(), &s, true);
    assert_eq!(v.disk.min_free_bytes, 100 * 1024 * 1024, "video floor");
    assert_eq!(v.disk.check_every, DiskGuardConfig::video().check_every);
}

#[test]
fn settings_read_from_the_store() {
    let store = Store::open_in_memory().unwrap();
    let s = SessionSettings::read(&store, false);
    assert_eq!((s.min_free_mb, s.pause_keep_s, s.all_lost_s, s.mic_device), (200, 300, 30, None));
    store.set(&dint_store::keys::RECORDING_MIC_DEVICE, &Some("coreaudio:x".to_owned())).unwrap();
    assert_eq!(SessionSettings::read(&store, true).min_free_mb, 500);
    assert_eq!(SessionSettings::read(&store, true).mic_device.as_deref(), Some("coreaudio:x"));
}

#[test]
fn real_store_rows_follow_the_lifecycle() {
    let rig = Rig::new();
    let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
    let mut cfg =
        ControllerConfig::new(DEVICE, rig.dir.path().join("run/recording.lock"), Arc::new(rig.clock.clone()));
    cfg.tick_every = Duration::from_millis(5);
    cfg.status_every = Duration::from_millis(5);
    let c = RecordingController::new(cfg, store.clone());
    let info = c.start(rig.kind(Kind::Camera, &Journal::default())).unwrap();
    assert_eq!(lock(&store).active_recording(DEVICE).unwrap().map(|r| r.id), Some(info.recording));
    rig.feed_until(|| phase(&c) == Some(Phase::Recording));
    wait_for(|| lock(&store).recording(info.recording).unwrap().unwrap().state == RecordingState::Recording);
    c.stop(None, StopReason::User).unwrap();
    let r = lock(&store).recording(info.recording).unwrap().unwrap();
    assert_eq!((r.state, r.stop_reason), (RecordingState::Done, Some(StopReason::User)));
    assert!(lock(&store).active_recording(DEVICE).unwrap().is_none());
    wait_for(|| c.pending_posts() == 0);
}

#[test]
fn session_end_classifies() {
    let rig = Rig::new();
    let mut cfg = SessionConfig::new("r", rig.dir.path().join("a"), rig.dir.path().join("lock"));
    cfg.sample_rate = 1000;
    let tracks = vec![TrackSpec::new(CoreTrack::Microphone, "mic", Arc::new(rig.mic.clone()))];
    let mut s = RecordingSession::new(cfg.clone(), tracks.clone(), Arc::new(rig.clock.clone())).unwrap();
    assert!(matches!(session_end(&s), SessionEnd::Aborted { code: "E_STATE", .. }), "idle = ended");
    s.start().unwrap();
    assert_eq!(session_end(&s), SessionEnd::Running);
    rig.clock.advance_ms(10);
    rig.mic.push(&[0.1; 10]);
    s.tick().unwrap();
    s.stop(StopReason::DiskFull).unwrap();
    assert_eq!(session_end(&s), SessionEnd::Finished(StopReason::DiskFull));
}

#[test]
fn concurrent_starts_admit_exactly_one() {
    let rig = Rig::new();
    let c = rig.controller();
    let ok = Arc::new(AtomicUsize::new(0));
    let threads: Vec<_> = [Kind::Meeting, Kind::Screen, Kind::Camera, Kind::Meeting]
        .into_iter()
        .map(|k| {
            let (c, rig, ok) = (c.clone(), rig.clone(), ok.clone());
            std::thread::spawn(move || {
                if c.start(rig.kind(k, &Journal::default())).is_ok() {
                    ok.fetch_add(1, Ordering::SeqCst);
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert_eq!(ok.load(Ordering::SeqCst), 1);
    c.abort(None).unwrap();
}
