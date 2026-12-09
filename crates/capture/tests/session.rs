//! RecordingSession tests with scripted sources, a fake clock and fault
//! injection. No hardware, no sleeps (except the ticker test).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use dint_capture::testing::{FakeSpace, ScriptedSource, faulty_files};
use dint_capture::*;
use dint_core::{FakeClock, RecordingState, StopReason, Track, TrackEventKind, TrackKind};

const RATE: u32 = 1000; // 1 sample per ms keeps the arithmetic readable
const GB: u64 = 1 << 30;

struct Rig {
    _dir: tempfile::TempDir,
    dir: std::path::PathBuf,
    clock: FakeClock,
    mic: ScriptedSource,
    sys: ScriptedSource,
    space: FakeSpace,
}

impl Rig {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        Self {
            dir: tmp.path().to_path_buf(),
            _dir: tmp,
            clock: FakeClock::new(1_000_000_000),
            mic: ScriptedSource::new(Track::Microphone, &[("builtin", false), ("airpods", true)]),
            sys: ScriptedSource::new(Track::System, &[("loopback", true)]),
            space: FakeSpace::new(100 * GB),
        }
    }

    fn config(&self, id: &str) -> SessionConfig {
        let mut c = SessionConfig::new(id, self.dir.join("audio"), self.dir.join("run/recording.lock"));
        c.sample_rate = RATE;
        c.free_space = self.space.free_fn();
        c.flush =
            FlushPolicy { header_every: Duration::from_millis(100), sync_every: Duration::from_secs(1) };
        c
    }

    fn session_with(&self, cfg: SessionConfig, with_system: bool) -> RecordingSession {
        let mut tracks = vec![TrackSpec::new(
            TrackKind::Microphone,
            "io.dint.microphone/default",
            Arc::new(self.mic.clone()),
        )];
        if with_system {
            tracks.push(TrackSpec::new(
                TrackKind::System,
                "io.dint.system-audio/default",
                Arc::new(self.sys.clone()),
            ));
        }
        RecordingSession::new(cfg, tracks, Arc::new(self.clock.clone())).unwrap()
    }

    fn session(&self, with_system: bool) -> RecordingSession {
        self.session_with(self.config("rec1"), with_system)
    }

    /// Advance `ms` in 10 ms steps, pushing 10 samples of `amp` per live source each step.
    fn run(&self, s: &mut RecordingSession, ms: u64, amp: f32) {
        for _ in 0..ms / 10 {
            self.clock.advance_ms(10);
            self.mic.push(&[amp; 10]);
            self.sys.push(&[amp; 10]);
            s.tick().unwrap();
        }
    }

    fn arm(&self, s: &mut RecordingSession) {
        s.start().unwrap();
        assert_eq!(s.state(), RecordingState::Arming);
        self.run(s, 10, 0.1);
        assert_eq!(s.state(), RecordingState::Recording);
    }
}

fn wav_len(path: &Path) -> usize {
    hound::WavReader::open(path).unwrap().len() as usize
}

fn events(s: &RecordingSession, kind: TrackEventKind) -> Vec<TrackEvent> {
    s.manifest().events.iter().filter(|e| e.kind == kind).cloned().collect()
}

#[test]
fn records_two_tracks_with_equal_length() {
    let rig = Rig::new();
    let mut s = rig.session(true);
    rig.arm(&mut s);
    rig.run(&mut s, 2000, 0.2);
    let done = s.stop(StopReason::User).unwrap();
    assert_eq!(done.state, RecordingState::Done);
    assert_eq!(done.duration, Duration::from_secs(2));
    assert_eq!(done.tracks.len(), 2);
    for t in &done.tracks {
        assert!(t.path.exists(), "{t:?}");
        assert!(!part_path(&t.path).exists());
        let n = wav_len(&t.path);
        assert!((1990..=2010).contains(&n), "{}: {n}", t.kind);
    }
    let m = SessionManifest::load(&done.manifest_path).unwrap();
    assert_eq!(m.state, RecordingState::Done);
    assert_eq!(m.stop_reason, Some(StopReason::User));
    assert!(m.tracks.iter().all(|t| t.finalized));
    assert_eq!(m.tracks[0].device_id.as_deref(), Some("airpods"));
    // Lock released.
    assert!(RecordingLock::current_holder(&rig.dir.join("run/recording.lock")).is_none());
    // Stopping twice returns the same result.
    assert_eq!(s.stop(StopReason::User).unwrap(), done);
}

#[test]
fn pause_is_cut_out_and_logged() {
    let rig = Rig::new();
    let mut s = rig.session(false);
    rig.arm(&mut s);
    rig.run(&mut s, 1000, 0.2);
    s.pause().unwrap();
    assert_eq!(s.state(), RecordingState::Paused);
    // Audio delivered while paused is discarded (privacy).
    rig.run(&mut s, 3000, 0.9);
    s.resume().unwrap();
    rig.run(&mut s, 1000, 0.2);
    let done = s.stop(StopReason::User).unwrap();
    assert_eq!(done.duration, Duration::from_secs(2));
    let n = wav_len(&done.tracks[0].path);
    assert!((1990..=2010).contains(&n), "{n}");
    let samples: Vec<f32> =
        hound::WavReader::open(&done.tracks[0].path).unwrap().samples().map(Result::unwrap).collect();
    assert!(samples.iter().all(|&x| x < 0.5), "no paused audio in the file");
    assert_eq!(events(&s, TrackEventKind::Pause).len(), 1);
    assert_eq!(events(&s, TrackEventKind::Resume).len(), 1);
}

#[test]
fn illegal_operations_are_rejected() {
    let rig = Rig::new();
    let mut s = rig.session(false);
    assert!(matches!(s.pause(), Err(CaptureError::Transition(_))));
    assert!(matches!(s.resume(), Err(CaptureError::Transition(_))));
    rig.arm(&mut s);
    assert!(matches!(s.resume(), Err(CaptureError::Transition(_))));
    assert!(s.start().is_err());
}

#[test]
fn bluetooth_disconnect_switches_to_default_and_records_gap() {
    let rig = Rig::new();
    let mut s = rig.session(false);
    rig.arm(&mut s);
    assert_eq!(s.track_device(TrackKind::Microphone).unwrap().id, "airpods");
    rig.run(&mut s, 1000, 0.2);
    // AirPods die; the system default moves to the built-in mic.
    rig.mic.unplug("airpods", Some("builtin"));
    rig.run(&mut s, 30, 0.2);
    assert_eq!(s.track_status(TrackKind::Microphone), Some(TrackStatus::Degraded));
    // Retries on the same device fail (3×: 250 ms, 1 s, 2 s), then switch.
    rig.run(&mut s, 4000, 0.2);
    assert_eq!(s.track_status(TrackKind::Microphone), Some(TrackStatus::Active));
    assert_eq!(rig.mic.current_device().as_deref(), Some("builtin"));
    rig.run(&mut s, 1000, 0.2);
    let notices = s.take_notices();
    assert!(
        notices.iter().any(|n| matches!(n, SessionNotice::TrackStatus { status: TrackStatus::Degraded, .. }))
    );
    let done = s.stop(StopReason::User).unwrap();
    // File length follows the clock (gap filled with silence).
    let n = wav_len(&done.tracks[0].path) as i64;
    assert!((n - 6030).abs() <= 20, "{n}");
    assert_eq!(events(&s, TrackEventKind::GapStart).len(), 1);
    assert_eq!(events(&s, TrackEventKind::GapEnd).len(), 1);
    let sw = events(&s, TrackEventKind::DeviceSwitch);
    assert_eq!(sw.len(), 1);
    assert_eq!(sw[0].detail["from"], "airpods");
    assert_eq!(sw[0].detail["to"], "builtin");
    assert_eq!(s.manifest().tracks[0].device_id.as_deref(), Some("builtin"));
}

#[test]
fn reconnect_on_same_device_when_it_comes_back() {
    let rig = Rig::new();
    let mut s = rig.session(false);
    rig.arm(&mut s);
    rig.mic.unplug("airpods", Some("builtin"));
    rig.run(&mut s, 100, 0.2);
    rig.mic.plug("airpods", true);
    rig.run(&mut s, 300, 0.2);
    assert_eq!(s.track_status(TrackKind::Microphone), Some(TrackStatus::Active));
    assert_eq!(rig.mic.current_device().as_deref(), Some("airpods"));
    assert!(events(&s, TrackEventKind::DeviceSwitch).is_empty());
}

#[test]
fn watchdog_detects_hung_source() {
    let rig = Rig::new();
    let mut s = rig.session(false);
    rig.arm(&mut s);
    rig.run(&mut s, 500, 0.2);
    rig.mic.hang(); // dies silently, no error callback
    rig.run(&mut s, 600, 0.2);
    let gaps = events(&s, TrackEventKind::GapStart);
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].detail["reason"], "stalled");
    // Recovers on the next retry (same device still listed).
    rig.run(&mut s, 400, 0.2);
    assert_eq!(s.track_status(TrackKind::Microphone), Some(TrackStatus::Active));
    let done = s.stop(StopReason::User).unwrap();
    assert!((wav_len(&done.tracks[0].path) as i64 - 1510).abs() <= 20);
}

#[test]
fn device_list_polling_detects_removal_without_callback() {
    let rig = Rig::new();
    let mut s = rig.session(false);
    rig.arm(&mut s);
    rig.mic.plug("usb", false);
    rig.run(&mut s, 1100, 0.2);
    assert!(events(&s, TrackEventKind::GapStart).is_empty(), "adding a device is harmless");
    // The stream keeps delivering, but the device is gone from the list.
    rig.mic.unplug_silently("airpods");
    rig.run(&mut s, 1100, 0.2);
    let gaps = events(&s, TrackEventKind::GapStart);
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].detail["reason"], "device removed");
}

#[test]
fn all_sources_lost_finalizes_after_timeout() {
    let rig = Rig::new();
    let mut cfg = rig.config("rec1");
    cfg.all_sources_lost_after = Duration::from_secs(5);
    let mut s = rig.session_with(cfg, false);
    rig.arm(&mut s);
    rig.run(&mut s, 1000, 0.2);
    rig.mic.unplug("airpods", None);
    rig.mic.unplug("builtin", None);
    rig.run(&mut s, 4000, 0.0);
    assert_eq!(s.state(), RecordingState::Recording);
    rig.run(&mut s, 1500, 0.0);
    assert_eq!(s.state(), RecordingState::Done);
    let f = s.finished().unwrap();
    assert_eq!(f.stop_reason, StopReason::AllSourcesLost);
    assert!(f.tracks[0].duration_ms >= 5000);
}

#[test]
fn source_dies_mid_recording_other_track_continues() {
    let rig = Rig::new();
    let mut s = rig.session(true);
    rig.arm(&mut s);
    rig.run(&mut s, 500, 0.2);
    rig.sys.emit(SourceEvent::PermissionRevoked);
    rig.run(&mut s, 500, 0.2);
    assert_eq!(s.track_status(TrackKind::System), Some(TrackStatus::Failed));
    assert_eq!(s.track_status(TrackKind::Microphone), Some(TrackStatus::Active));
    assert_eq!(events(&s, TrackEventKind::PermissionRevoked).len(), 1);
    let done = s.stop(StopReason::User).unwrap();
    assert_eq!(done.state, RecordingState::Done);
    let sys = done.tracks.iter().find(|t| t.kind == TrackKind::System).unwrap();
    assert!(sys.duration_ms <= 520, "failed track is not padded: {}", sys.duration_ms);
}

#[test]
fn format_change_is_logged_but_keeps_recording() {
    let rig = Rig::new();
    let mut s = rig.session(false);
    rig.arm(&mut s);
    rig.mic.emit(SourceEvent::FormatChanged { from_rate: 48_000, to_rate: 16_000 });
    rig.run(&mut s, 100, 0.2);
    assert_eq!(s.track_status(TrackKind::Microphone), Some(TrackStatus::Active));
    let sw = events(&s, TrackEventKind::DeviceSwitch);
    assert_eq!(sw[0].detail["format_changed"]["to_rate"], 16_000);
}

#[test]
fn disk_full_during_write_finalizes_valid_file() {
    let rig = Rig::new();
    let mut cfg = rig.config("rec1");
    // Header + 1000 samples of f32.
    cfg.files = faulty_files(WAV_HEADER_LEN + 4000);
    let mut s = rig.session_with(cfg, false);
    rig.arm(&mut s);
    rig.run(&mut s, 3000, 0.2);
    assert_eq!(s.state(), RecordingState::Done);
    let f = s.finished().unwrap();
    assert_eq!(f.stop_reason, StopReason::DiskFull);
    let n = wav_len(&f.tracks[0].path);
    assert_eq!(n, 1000);
    let notices = s.take_notices();
    assert!(notices.iter().any(|n| matches!(n, SessionNotice::Error { code: "E_DISK_FULL", .. })));
}

#[test]
fn disk_guard_stops_below_threshold_and_warns_before() {
    let rig = Rig::new();
    let mut cfg = rig.config("rec1");
    cfg.disk.check_every = Duration::from_secs(1);
    let mut s = rig.session_with(cfg, false);
    rig.arm(&mut s);
    rig.run(&mut s, 1000, 0.2);
    rig.space.set(201 * 1024 * 1024);
    rig.run(&mut s, 1000, 0.2);
    assert!(s.take_notices().iter().any(|n| matches!(n, SessionNotice::DiskLow { .. })));
    rig.space.set(100 * 1024 * 1024);
    rig.run(&mut s, 1100, 0.2);
    assert_eq!(s.state(), RecordingState::Done);
    assert_eq!(s.finished().unwrap().stop_reason, StopReason::DiskFull);
}

#[test]
fn preflight_refuses_start_on_full_disk() {
    let rig = Rig::new();
    rig.space.set(10 * 1024 * 1024);
    let mut s = rig.session(false);
    let err = s.start().unwrap_err();
    assert_eq!(err.code(), "E_DISK_LOW");
    assert_eq!(s.state(), RecordingState::Idle);
    // Lock not held after the refusal.
    assert!(RecordingLock::current_holder(&rig.dir.join("run/recording.lock")).is_none());
}

#[test]
fn sleep_pauses_and_syncs_then_asks_and_times_out() {
    let rig = Rig::new();
    let mut s = rig.session(false);
    rig.arm(&mut s);
    rig.run(&mut s, 1000, 0.2);
    s.on_power(PowerEvent::WillSleep).unwrap();
    assert_eq!(s.state(), RecordingState::Paused);
    // Everything recorded so far is on disk and playable from the .part file.
    let part = part_path(&rig.dir.join("audio/rec1-microphone.wav"));
    assert!((wav_len(&part) as i64 - 1000).abs() <= 10);
    // Two hours of sleep.
    rig.clock.advance(Duration::from_secs(7200));
    s.on_power(PowerEvent::DidWake).unwrap();
    assert_eq!(s.state(), RecordingState::Paused, "never resume silently");
    rig.run(&mut s, 590_000, 0.2);
    assert_eq!(s.state(), RecordingState::Paused);
    rig.run(&mut s, 20_000, 0.2);
    assert_eq!(s.state(), RecordingState::Done);
    let f = s.finished().unwrap();
    assert_eq!(f.stop_reason, StopReason::Sleep);
    assert_eq!(f.duration, Duration::from_secs(1));
    assert_eq!(events(&s, TrackEventKind::Sleep).len(), 1);
    assert_eq!(events(&s, TrackEventKind::Wake).len(), 1);
}

#[test]
fn after_wake_resume_policy() {
    let rig = Rig::new();
    let mut cfg = rig.config("rec1");
    cfg.after_wake = AfterWake::Resume;
    cfg.pause_keep_sources = Duration::from_secs(60);
    let mut s = rig.session_with(cfg, false);
    rig.arm(&mut s);
    rig.run(&mut s, 500, 0.2);
    s.on_power(PowerEvent::WillSleep).unwrap();
    rig.run(&mut s, 61_000, 0.0);
    assert!(!rig.mic.is_open(), "sources closed after pause_keep_sources");
    s.on_power(PowerEvent::DidWake).unwrap();
    assert_eq!(s.state(), RecordingState::Recording);
    assert!(rig.mic.is_open(), "re-opened on resume");
    rig.run(&mut s, 500, 0.2);
    let done = s.stop(StopReason::User).unwrap();
    assert!((wav_len(&done.tracks[0].path) as i64 - 1000).abs() <= 20);
}

#[test]
fn after_wake_finalize_policy_and_user_pause_is_not_resumed() {
    let rig = Rig::new();
    let mut cfg = rig.config("rec1");
    cfg.after_wake = AfterWake::Finalize;
    let mut s = rig.session_with(cfg, false);
    rig.arm(&mut s);
    s.pause().unwrap();
    // Sleep while paused by the user: stays paused after wake.
    s.on_power(PowerEvent::WillSleep).unwrap();
    s.on_power(PowerEvent::DidWake).unwrap();
    assert_eq!(s.state(), RecordingState::Paused);
    s.resume().unwrap();
    s.on_power(PowerEvent::WillSleep).unwrap();
    s.on_power(PowerEvent::DidWake).unwrap();
    assert_eq!(s.state(), RecordingState::Done);
}

#[test]
fn arming_times_out_when_required_source_is_silent_and_leaves_nothing() {
    let rig = Rig::new();
    let mut s = rig.session(false);
    s.start().unwrap();
    rig.mic.hang();
    for _ in 0..60 {
        rig.clock.advance_ms(100);
        if let Err(e) = s.tick() {
            assert!(matches!(e, CaptureError::ArmTimeout(ref k) if k == &[TrackKind::Microphone]));
            break;
        }
    }
    assert_eq!(s.state(), RecordingState::Idle);
    let left: Vec<_> = std::fs::read_dir(rig.dir.join("audio")).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn optional_source_failure_does_not_block_arming() {
    let rig = Rig::new();
    rig.sys.fail_next_opens(1);
    let tracks = vec![
        TrackSpec::new(TrackKind::Microphone, "mic", Arc::new(rig.mic.clone())),
        TrackSpec::new(TrackKind::System, "sys", Arc::new(rig.sys.clone())).optional(),
    ];
    let mut s = RecordingSession::new(rig.config("rec1"), tracks, Arc::new(rig.clock.clone())).unwrap();
    rig.arm(&mut s);
    assert_eq!(s.track_status(TrackKind::System), Some(TrackStatus::Failed));
    rig.run(&mut s, 200, 0.2);
    let done = s.stop(StopReason::User).unwrap();
    assert_eq!(done.tracks.len(), 1);
}

#[test]
fn required_source_open_failure_aborts_start() {
    let rig = Rig::new();
    rig.mic.fail_next_opens(1);
    let mut s = rig.session(false);
    assert_eq!(s.start().unwrap_err().code(), "E_SOURCE");
    assert_eq!(s.state(), RecordingState::Idle);
    // A fresh attempt works (lock released).
    let mut s2 = rig.session_with(rig.config("rec2"), false);
    rig.arm(&mut s2);
}

#[test]
fn cancel_while_arming() {
    let rig = Rig::new();
    let mut s = rig.session(false);
    s.start().unwrap();
    s.cancel().unwrap();
    assert_eq!(s.state(), RecordingState::Idle);
    assert!(!rig.mic.is_open());
    assert!(!rig.dir.join("audio/rec1.session.json").exists());
}

#[test]
fn second_session_is_refused_while_one_is_active() {
    let rig = Rig::new();
    let mut a = rig.session(false);
    rig.arm(&mut a);
    let mut b = rig.session_with(rig.config("rec2"), false);
    assert_eq!(b.start().unwrap_err().code(), "E_ALREADY_RECORDING");
    a.stop(StopReason::User).unwrap();
    b.start().unwrap();
}

#[test]
fn recorder_is_idempotent_and_exclusive_under_concurrency() {
    let rig = Arc::new(Rig::new());
    let recorder = Arc::new(Recorder::new());
    let barrier = Arc::new(std::sync::Barrier::new(50));
    let handles: Vec<_> = (0..50)
        .map(|i| {
            let (rig, recorder, barrier) = (rig.clone(), recorder.clone(), barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                // Half the callers repeat the same request id.
                let req = if i % 2 == 0 { "req-A".to_string() } else { format!("req-{i}") };
                let mut cfg = rig.config(&format!("rec{i}"));
                cfg.request_id = Some(req.clone());
                recorder
                    .start(Some(&req), || Ok(rig.session_with(cfg, false)))
                    .map(|o| matches!(o, StartOutcome::Started(_)))
            })
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let started = results.iter().filter(|r| matches!(r, Ok(true))).count();
    assert_eq!(started, 1, "{results:?}");
    let cur = recorder.current().unwrap();
    let req = cur.lock().unwrap().request_id().unwrap().to_string();
    // Same request id → existing session, other id → refused.
    let again = recorder.start(Some(&req), || unreachable!()).unwrap();
    assert!(matches!(again, StartOutcome::Existing(_)));
    assert!(recorder.start(Some("other"), || unreachable!()).is_err());
}

#[test]
fn level_warning_for_silent_microphone() {
    let rig = Rig::new();
    let mut s = rig.session(false);
    rig.arm(&mut s);
    rig.run(&mut s, 6000, 0.0);
    let n = s.take_notices();
    assert!(
        n.iter()
            .any(|n| matches!(n, SessionNotice::Level { warning: LevelWarning::DigitalSilence { .. }, .. }))
    );
    assert_eq!(events(&s, TrackEventKind::Silence).len(), 1);
    assert_eq!(s.state(), RecordingState::Recording, "warning only, no stop");
}

#[test]
fn sync_points_are_logged() {
    let rig = Rig::new();
    let mut s = rig.session(true);
    rig.arm(&mut s);
    rig.run(&mut s, 25_000, 0.2);
    let sync = events(&s, TrackEventKind::Sync);
    assert_eq!(sync.len(), 4, "every 10 s per track");
    for e in &sync {
        let media = e.detail["media_ns"].as_u64().unwrap();
        let active = e.detail["active_ns"].as_u64().unwrap();
        assert!(media.abs_diff(active) <= 20_000_000, "drift {media} vs {active}");
    }
}

#[test]
fn crash_mid_recording_is_recoverable() {
    let rig = Rig::new();
    let mut s = rig.session(true);
    rig.arm(&mut s);
    rig.run(&mut s, 1550, 0.2);
    let manifest_path = rig.dir.join("audio/rec1.session.json");
    // "kill -9": forget the session without running destructors.
    std::mem::forget(s);
    let m = SessionManifest::load(&manifest_path).unwrap();
    assert_eq!(m.state, RecordingState::Recording);
    assert_eq!(find_manifests(&rig.dir.join("audio")).unwrap(), vec![manifest_path.clone()]);

    let report = recover_session(&manifest_path).unwrap();
    assert!(report.was_interrupted);
    assert_eq!(report.manifest.state, RecordingState::Done);
    assert!(report.manifest.recovered);
    assert_eq!(report.manifest.stop_reason, Some(StopReason::Recovered));
    assert_eq!(report.tracks.len(), 2);
    for t in &report.tracks {
        let TrackRecovery::Repaired { path, duration_ms } = t else { panic!("{t:?}") };
        // At most one header interval is lost from the header; repair restores all bytes written.
        assert!(*duration_ms >= 1400, "{duration_ms}");
        assert_eq!(wav_len(path) as u64, *duration_ms);
    }
    // Running recovery again is a no-op.
    assert!(!recover_session(&manifest_path).unwrap().was_interrupted);
}

#[test]
fn video_writer_can_be_attached_and_is_finalized() {
    struct Dummy(std::path::PathBuf, bool);
    impl TrackWriter for Dummy {
        fn kind(&self) -> TrackKind {
            TrackKind::Screen
        }
        fn path(&self) -> &Path {
            &self.0
        }
        fn bytes_written(&self) -> u64 {
            0
        }
        fn media_ns(&self) -> u64 {
            0
        }
        fn sync(&mut self) -> std::io::Result<()> {
            self.1 = true;
            Ok(())
        }
        fn finalize(self: Box<Self>) -> std::io::Result<FinishedTrack> {
            assert!(self.1, "synced on pause");
            Ok(FinishedTrack {
                kind: TrackKind::Screen,
                path: self.0.with_extension(""),
                bytes: 0,
                duration_ms: 0,
            })
        }
    }
    let rig = Rig::new();
    let mut s = rig.session(false);
    s.attach_writer(
        Box::new(Dummy(rig.dir.join("audio/rec1-screen.mp4.part"), false)),
        "io.dint.screen-macos",
    )
    .unwrap();
    rig.arm(&mut s);
    s.pause().unwrap();
    let done = s.stop(StopReason::User).unwrap();
    assert_eq!(done.tracks.len(), 2);
    assert!(s.manifest().tracks.iter().any(|t| t.kind == TrackKind::Screen && t.finalized));
    assert!(s.attach_writer(Box::new(Dummy(rig.dir.join("x"), false)), "x").is_err());
}

#[test]
fn invalid_configs_are_rejected() {
    let rig = Rig::new();
    let clock: Arc<dyn dint_core::RecordingClock> = Arc::new(rig.clock.clone());
    assert!(RecordingSession::new(rig.config("a"), vec![], clock.clone()).is_err());
    let dup = vec![
        TrackSpec::new(TrackKind::Microphone, "a", Arc::new(rig.mic.clone())),
        TrackSpec::new(TrackKind::Microphone, "b", Arc::new(rig.mic.clone())),
    ];
    assert!(RecordingSession::new(rig.config("a"), dup, clock.clone()).is_err());
    let video = vec![TrackSpec::new(TrackKind::Screen, "a", Arc::new(rig.mic.clone()))];
    assert!(RecordingSession::new(rig.config("a"), video, clock).is_err());
}

#[test]
fn ticker_drives_a_real_fake_microphone() {
    // End-to-end with real threads and the existing FakeMicrophone.
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = SessionConfig::new("live", dir.path().join("audio"), dir.path().join("run.lock"));
    cfg.stall_after = Duration::from_secs(10);
    let fake = FakeMicrophone::new(vec![0.3; 16_000], 16_000);
    let tracks = vec![TrackSpec::new(TrackKind::Microphone, "fake", Arc::new(PlainSource(Arc::new(fake))))];
    let session = RecordingSession::new(cfg, tracks, Arc::new(dint_core::MonotonicClock::new())).unwrap();
    let shared: SharedSession = Arc::new(std::sync::Mutex::new(session));
    shared.lock().unwrap().start().unwrap();
    let ticker = spawn_ticker(shared.clone(), Duration::from_millis(10)).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while shared.lock().unwrap().state() != RecordingState::Recording && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(100));
    drop(ticker);
    let done = shared.lock().unwrap().stop(StopReason::User).unwrap();
    assert_eq!(done.state, RecordingState::Done);
    assert!(done.tracks[0].path.exists());
}

/// Advance `ms` in 10 ms steps, pushing audio from the microphone only.
fn run_mic_only(rig: &Rig, s: &mut RecordingSession, ms: u64, amp: f32) {
    for _ in 0..ms / 10 {
        rig.clock.advance_ms(10);
        rig.mic.push(&[amp; 10]);
        s.tick().unwrap();
    }
}

#[test]
fn silent_system_source_is_filled_with_silence_not_lost() {
    let rig = Rig::new();
    let mut s = rig.session(true);
    rig.arm(&mut s);
    rig.run(&mut s, 500, 0.2);
    // Loopback delivers nothing while the output is silent.
    run_mic_only(&rig, &mut s, 3000, 0.2);
    assert_eq!(s.track_status(TrackKind::System), Some(TrackStatus::Active));
    assert!(rig.sys.is_open(), "the stream is kept open");
    assert_eq!(rig.sys.opened().len(), 1, "no re-open");
    let mic_now = s.track_samples(TrackKind::Microphone).unwrap() as i64;
    let sys_now = s.track_samples(TrackKind::System).unwrap() as i64;
    assert!((mic_now - sys_now).abs() <= 210, "system keeps up while idle: {mic_now} vs {sys_now}");
    // Audio comes back and lands at the right time.
    rig.run(&mut s, 500, 0.2);
    let mic_now = s.track_samples(TrackKind::Microphone).unwrap() as i64;
    let sys_now = s.track_samples(TrackKind::System).unwrap() as i64;
    assert!((mic_now - sys_now).abs() <= 10, "{mic_now} vs {sys_now}");
    assert!(events(&s, TrackEventKind::GapStart).is_empty());
    let done = s.stop(StopReason::User).unwrap();
    let len = |k| wav_len(&done.tracks.iter().find(|t| t.kind == k).unwrap().path) as i64;
    assert!((len(TrackKind::System) - len(TrackKind::Microphone)).abs() <= 10);
    assert!((len(TrackKind::System) - 4010).abs() <= 20, "matches the clock: {}", len(TrackKind::System));
}

#[test]
fn system_source_errors_still_mark_the_track_lost() {
    let rig = Rig::new();
    let mut s = rig.session(true);
    rig.arm(&mut s);
    rig.run(&mut s, 200, 0.2);
    rig.sys.emit(SourceEvent::StreamError { message: "device invalidated".into() });
    run_mic_only(&rig, &mut s, 100, 0.2);
    let gaps = events(&s, TrackEventKind::GapStart);
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].track, Some(TrackKind::System));
}

#[test]
fn idle_policy_is_per_track_and_configurable() {
    let rig = Rig::new();
    let sys = TrackSpec::new(TrackKind::System, "sys", Arc::new(rig.sys.clone()));
    assert!(matches!(sys.idle, IdlePolicy::FillSilence { .. }));
    let mic = TrackSpec::new(TrackKind::Microphone, "mic", Arc::new(rig.mic.clone()));
    assert_eq!(mic.idle, IdlePolicy::Watchdog);
    // A system track with the watchdog behaves like a microphone.
    let tracks = vec![mic, sys.stall_watchdog()];
    let mut s = RecordingSession::new(rig.config("rec1"), tracks, Arc::new(rig.clock.clone())).unwrap();
    rig.arm(&mut s);
    rig.run(&mut s, 200, 0.2);
    run_mic_only(&rig, &mut s, 600, 0.2);
    let gaps = events(&s, TrackEventKind::GapStart);
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].detail["reason"], "stalled");
    let mic = TrackSpec::new(TrackKind::Microphone, "mic", Arc::new(rig.mic.clone()))
        .fill_silence_when_idle(Duration::from_secs(1));
    assert_eq!(mic.idle, IdlePolicy::FillSilence { after: Duration::from_secs(1) });
}

#[test]
fn arm_timeout_is_observable_and_drops_attached_writers() {
    struct Flagged(std::path::PathBuf, Arc<std::sync::atomic::AtomicBool>);
    impl TrackWriter for Flagged {
        fn kind(&self) -> TrackKind {
            TrackKind::Camera
        }
        fn path(&self) -> &Path {
            &self.0
        }
        fn bytes_written(&self) -> u64 {
            0
        }
        fn media_ns(&self) -> u64 {
            0
        }
        fn sync(&mut self) -> std::io::Result<()> {
            Ok(())
        }
        fn finalize(self: Box<Self>) -> std::io::Result<FinishedTrack> {
            unreachable!("never finalized after an aborted arming")
        }
    }
    impl Drop for Flagged {
        fn drop(&mut self) {
            self.1.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
    let rig = Rig::new();
    let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut s = rig.session(false);
    s.attach_writer(Box::new(Flagged(rig.dir.join("audio/rec1-camera.mp4.part"), dropped.clone())), "cam")
        .unwrap();
    s.start().unwrap();
    assert!(!s.has_ended());
    rig.mic.hang();
    let mut err = None;
    for _ in 0..60 {
        rig.clock.advance_ms(100);
        if let Err(e) = s.tick() {
            err = Some(e);
            break;
        }
    }
    assert_eq!(err.unwrap().code(), "E_ARM_TIMEOUT");
    assert_eq!(s.state(), RecordingState::Idle);
    assert!(s.finished().is_none());
    assert!(s.has_ended());
    assert_eq!(s.aborted().unwrap().code, "E_ARM_TIMEOUT");
    assert!(dropped.load(std::sync::atomic::Ordering::SeqCst), "external writer dropped");
    assert!(
        s.take_notices().iter().any(|n| matches!(n, SessionNotice::Error { code: "E_ARM_TIMEOUT", .. })),
        "abort is reported as a notice"
    );
    // Further ticks are harmless.
    s.tick().unwrap();
}

#[test]
fn cancel_and_open_failure_are_observable() {
    let rig = Rig::new();
    let mut s = rig.session(false);
    s.start().unwrap();
    s.cancel().unwrap();
    assert!(s.has_ended());
    assert_eq!(s.aborted().unwrap().code, "E_CANCELLED");

    rig.mic.fail_next_opens(1);
    let mut s = rig.session_with(rig.config("rec2"), false);
    assert!(s.start().is_err());
    assert_eq!(s.aborted().unwrap().code, "E_SOURCE");

    let mut s = rig.session_with(rig.config("rec3"), false);
    rig.arm(&mut s);
    assert!(!s.has_ended());
    s.stop(StopReason::User).unwrap();
    assert!(s.has_ended() && s.aborted().is_none());
}

#[test]
fn ticker_exits_after_aborted_arming() {
    let rig = Rig::new();
    let mut cfg = rig.config("rec1");
    cfg.arm_timeout = Duration::ZERO;
    let mut s = rig.session_with(cfg, false);
    s.start().unwrap();
    let shared: SharedSession = Arc::new(std::sync::Mutex::new(s));
    let ticker = spawn_ticker(shared.clone(), Duration::from_millis(5)).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !shared.lock().unwrap().has_ended() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(shared.lock().unwrap().has_ended());
    drop(ticker); // joins without hanging
}
