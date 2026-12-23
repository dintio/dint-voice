use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

#[derive(Default)]
struct FakeDictation {
    phase: Mutex<DictationPhase>,
    log: Mutex<Vec<&'static str>>,
}

impl DictationPort for FakeDictation {
    fn phase(&self) -> DictationPhase {
        *lock(&self.phase)
    }
    fn start(&self) -> Result<(), RecordingError> {
        let mut p = lock(&self.phase);
        if *p != DictationPhase::Idle {
            return Err(RecordingError::busy("a dictation is already running"));
        }
        *p = DictationPhase::Recording;
        lock(&self.log).push("start");
        Ok(())
    }
    fn stop(&self) {
        let mut p = lock(&self.phase);
        if *p == DictationPhase::Recording {
            *p = DictationPhase::Processing;
        }
        lock(&self.log).push("stop");
    }
    fn cancel(&self) {
        *lock(&self.phase) = DictationPhase::Idle;
        lock(&self.log).push("cancel");
    }
}

#[derive(Default)]
struct FakeSessions {
    view: Mutex<Option<SessionView>>,
    log: Mutex<Vec<String>>,
}

impl FakeSessions {
    fn set(&self, kind: Kind, phase: Phase) {
        *lock(&self.view) = Some(SessionView { kind, phase, recording: None });
    }
}

impl SessionPort for FakeSessions {
    fn view(&self) -> Option<SessionView> {
        *lock(&self.view)
    }
    fn start(
        &self,
        kind: Kind,
        precheck: &dyn Fn() -> Result<(), RecordingError>,
    ) -> Result<String, RecordingError> {
        precheck()?;
        self.set(kind, Phase::Arming);
        lock(&self.log).push(format!("start:{}", kind.as_str()));
        Ok("rec-1".into())
    }
    fn stop(&self, kind: Option<Kind>) -> Result<Kind, RecordingError> {
        let mut v = lock(&self.view);
        match *v {
            Some(s) if kind.is_none_or(|k| k == s.kind) => {
                *v = None;
                lock(&self.log).push(format!("stop:{}", s.kind.as_str()));
                Ok(s.kind)
            }
            _ => Err(RecordingError::not_active("nothing")),
        }
    }
    fn pause(&self, kind: Option<Kind>, paused: bool) -> Result<(), RecordingError> {
        let mut v = lock(&self.view);
        match v.as_mut() {
            Some(s) if kind.is_none_or(|k| k == s.kind) => {
                s.phase = if paused { Phase::Paused } else { Phase::Recording };
                Ok(())
            }
            _ => Err(RecordingError::not_active("nothing")),
        }
    }
}

fn rig() -> (RecordingControl, Arc<FakeDictation>, Arc<FakeSessions>) {
    let d = Arc::new(FakeDictation::default());
    let s = Arc::new(FakeSessions::default());
    (RecordingControl::new(d.clone(), s.clone()), d, s)
}

fn snap(dictation: DictationPhase, rec: Option<(Kind, Phase)>) -> ControlSnapshot {
    ControlSnapshot::of(dictation, rec.map(|(kind, phase)| SessionView { kind, phase, recording: None }))
}

#[test]
fn toggle_decisions() {
    use DictationPhase as D;
    use ToggleAction as A;
    use ToggleTarget as T;
    let idle = snap(D::Idle, None);
    let dictating = snap(D::Recording, None);
    let finishing = snap(D::Processing, None);
    let meeting = snap(D::Idle, Some((Kind::Meeting, Phase::Recording)));
    let screen = snap(D::Idle, Some((Kind::Screen, Phase::Paused)));
    let starting = snap(D::Idle, Some((Kind::Meeting, Phase::Starting)));

    assert_eq!(toggle_action(T::Any, &idle), A::Start(Mode::Dictation));
    assert_eq!(toggle_action(T::Any, &dictating), A::StopDictation);
    assert!(matches!(toggle_action(T::Any, &finishing), A::Busy(_)));
    assert_eq!(toggle_action(T::Any, &meeting), A::StopRecording(Kind::Meeting));
    assert_eq!(toggle_action(T::Any, &screen), A::StopRecording(Kind::Screen));
    assert!(matches!(toggle_action(T::Any, &starting), A::Busy(_)));

    assert_eq!(toggle_action(T::Dictation, &idle), A::Start(Mode::Dictation));
    assert_eq!(toggle_action(T::Dictation, &dictating), A::StopDictation);
    assert!(matches!(toggle_action(T::Dictation, &meeting), A::Busy(m) if m.contains("meeting")));
    assert!(matches!(toggle_action(T::Dictation, &finishing), A::Busy(_)));

    let m = T::Recording(Kind::Meeting);
    assert_eq!(toggle_action(m, &idle), A::Start(Mode::Recording(Kind::Meeting)));
    assert_eq!(toggle_action(m, &meeting), A::StopRecording(Kind::Meeting));
    assert!(matches!(toggle_action(m, &screen), A::Busy(msg) if msg.contains("screen")));
    assert!(matches!(toggle_action(m, &dictating), A::Busy(msg) if msg.contains("dictation")));
    assert!(matches!(toggle_action(m, &starting), A::Busy(_)));
    let opening = snap(D::Starting, None);
    assert!(matches!(toggle_action(T::Any, &opening), A::Busy(_)));
    assert!(matches!(toggle_action(T::Dictation, &opening), A::Busy(_)));
    assert!(matches!(toggle_action(m, &opening), A::Busy(msg) if msg.contains("dictation")));
    // A dictation that only finishes (transcribing) does not block a meeting.
    assert_eq!(toggle_action(m, &finishing), A::Start(Mode::Recording(Kind::Meeting)));
}

#[test]
fn dictation_and_recordings_exclude_each_other() {
    let (c, d, s) = rig();
    c.start(Mode::Dictation).unwrap();
    let e = c.start(Mode::Recording(Kind::Meeting)).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Busy);
    let e = c.start_recording(Kind::Screen, |pre| pre().map(|_| "x".into())).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Busy);
    c.stop(None).unwrap();
    assert_eq!(*lock(&d.log), ["start", "stop"]);
    *lock(&d.phase) = DictationPhase::Idle;

    assert_eq!(c.start(Mode::Recording(Kind::Meeting)).unwrap(), "rec-1");
    let e = c.start(Mode::Dictation).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Busy);
    assert!(e.message.contains("meeting"));
    assert!(c.dictation_blocked().is_some());
    assert_eq!(*lock(&d.log), ["start", "stop"], "dictation never started");
    let e = c.start(Mode::Recording(Kind::Meeting)).unwrap_err();
    assert_eq!(e.message, "A meeting is already recording");
    assert_eq!(*lock(&s.log), ["start:meeting"]);
}

/// A shortcut dictation start bypasses `RecordingControl` (it goes straight
/// to the dictator, whose guard ran before the recording reserved its
/// slot) and is still opening the device: the recording precheck must
/// refuse it.
#[test]
fn recording_refuses_a_dictation_that_is_still_starting() {
    let (c, d, s) = rig();
    let (entered_tx, entered) = std::sync::mpsc::channel();
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let d2 = d.clone();
    let dictation = std::thread::spawn(move || {
        // `Dictator::start`: busy + starting, guard passes (no recording yet) ...
        *lock(&d2.phase) = DictationPhase::Starting;
        entered_tx.send(()).unwrap();
        // ... then the slow device open.
        gate.recv().unwrap();
        *lock(&d2.phase) = DictationPhase::Recording;
    });
    entered.recv().unwrap();
    assert_eq!(c.snapshot().dictation, DictationPhase::Starting);
    let e = c.start(Mode::Recording(Kind::Meeting)).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Busy);
    assert!(e.message.contains("dictation"), "{e}");
    let e = c.start_recording(Kind::Screen, |pre| pre().map(|_| "x".into())).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Busy);
    assert!(lock(&s.log).is_empty(), "no recording started");
    release.send(()).unwrap();
    dictation.join().unwrap();
    assert_eq!(c.snapshot().dictation, DictationPhase::Recording);
}

#[test]
fn toggle_runs_the_decision() {
    let (c, d, s) = rig();
    let (a, id) = c.toggle(ToggleTarget::Recording(Kind::Meeting)).unwrap();
    assert_eq!((a, id.as_deref()), (ToggleAction::Start(Mode::Recording(Kind::Meeting)), Some("rec-1")));
    assert_eq!(c.toggle(ToggleTarget::Dictation).unwrap_err().kind, ErrorKind::Busy);
    let (a, _) = c.toggle(ToggleTarget::Any).unwrap();
    assert_eq!(a, ToggleAction::StopRecording(Kind::Meeting));
    assert_eq!(*lock(&s.log), ["start:meeting", "stop:meeting"]);
    let (a, _) = c.toggle(ToggleTarget::Any).unwrap();
    assert_eq!(a, ToggleAction::Start(Mode::Dictation));
    let (a, _) = c.toggle(ToggleTarget::Dictation).unwrap();
    assert_eq!(a, ToggleAction::StopDictation);
    assert_eq!(*lock(&d.log), ["start", "stop"]);
}

#[test]
fn stop_cancel_pause_route_by_state() {
    let (c, d, s) = rig();
    c.stop(None).unwrap();
    assert_eq!(*lock(&d.log), ["stop"], "generic stop with nothing running asks the dictation");
    assert_eq!(c.stop(Some(Kind::Screen)).unwrap_err().kind, ErrorKind::NotActive);
    s.set(Kind::Camera, Phase::Recording);
    assert_eq!(c.cancel().unwrap_err().kind, ErrorKind::Unsupported);
    c.pause(None, true).unwrap();
    assert!(c.snapshot().paused);
    c.pause(Some(Kind::Camera), false).unwrap();
    assert!(!c.snapshot().paused);
    c.stop(None).unwrap();
    assert_eq!(*lock(&s.log), ["stop:camera"]);
    c.cancel().unwrap();
    assert_eq!(*lock(&d.log), ["stop", "cancel"]);
}

#[test]
fn snapshot_and_change_notification() {
    let (c, _d, s) = rig();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let n = Arc::new(AtomicUsize::new(0));
    {
        let (seen, n) = (seen.clone(), n.clone());
        c.subscribe(move |snap| {
            n.fetch_add(1, Ordering::SeqCst);
            lock(&seen).push(snap);
        });
    }
    c.notify();
    c.notify();
    assert_eq!(n.load(Ordering::SeqCst), 1, "unchanged snapshots are not repeated");
    c.start(Mode::Recording(Kind::Meeting)).unwrap();
    c.notify();
    s.set(Kind::Meeting, Phase::Recording);
    c.pause(None, true).unwrap(); // notifies by itself
    let seen = lock(&seen).clone();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0], ControlSnapshot::default());
    assert!(seen[1].meeting() && !seen[1].paused);
    assert_eq!(seen[1].mode(), Some(ModeKind::Recording(Kind::Meeting)));
    assert!(seen[2].paused);
    assert!(seen[2].is_busy());
}

#[test]
fn custom_dictation_start_obeys_the_recording_check() {
    let (c, _d, _s) = rig();
    c.start(Mode::Recording(Kind::Meeting)).unwrap();
    let mut called = false;
    let e = c
        .start_dictation_with(|| {
            called = true;
            Ok(())
        })
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Busy);
    assert!(!called, "never started while a meeting records");

    c.stop(None).unwrap();
    c.start_dictation_with(|| {
        called = true;
        Ok(())
    })
    .unwrap();
    assert!(called);
    let e = c.start_dictation_with(|| Err(RecordingError::busy("busy"))).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Busy, "the start's own error comes back");
}
