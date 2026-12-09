//! Recording sessions: the state machine, track kinds, track events and the
//! shared monotonic clock.
//!
//! Everything here is pure (no I/O) so the same rules run on the desktop, the
//! server and the mobile core. `dint-capture` drives a session with
//! [`transition`]; the host persists [`RecordingState::as_str`] in
//! `recordings.state`.
//!
//! ```text
//! Idle ──Start──► Arming ──Armed──► Recording ⇄ Paused (Pause/Sleep ↔ Resume)
//!   ▲               │                  │            │
//!   └─Cancel/ArmFailed                 └──Stop──► Finalizing ◄──Stop──┘
//!                                                  │ Finalized / FinalizeFailed
//!                                                  ▼
//!                                             Done / Failed ──Acknowledge──► Idle
//! Arming/Recording/Paused/Finalizing ──Crashed──► Interrupted ──Recovered──► Done/Failed
//! ```

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::Track;

macro_rules! str_enum {
    ($(#[$m:meta])* $vis:vis enum $name:ident { $($(#[$vm:meta])* $var:ident => $s:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        $vis enum $name { $($(#[$vm])* $var),+ }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$var),+];

            /// Stable string used in the database, logs and IPC.
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$var => $s),+ }
            }

            pub fn parse(s: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|v| v.as_str() == s)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

str_enum! {
    /// State of one recording session. `Idle` is never stored; the others
    /// match `recordings.state`.
    pub enum RecordingState {
        Idle => "idle",
        /// Preflight: permissions, disk, devices, level meter, encoder.
        Arming => "arming",
        Recording => "recording",
        Paused => "paused",
        /// Writers flushing, headers fixed, files renamed.
        Finalizing => "finalizing",
        Done => "done",
        /// Finalizing failed. Files are kept; finalizing can be retried.
        Failed => "failed",
        /// The app crashed or was killed while a session was active.
        Interrupted => "interrupted",
    }
}

impl RecordingState {
    /// States in which a session holds the recording lock and may have sources open.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Arming | Self::Recording | Self::Paused | Self::Finalizing)
    }

    /// States that end a session (nothing more happens without user action).
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Interrupted)
    }
}

str_enum! {
    /// What a session records.
    pub enum RecordingKind {
        Audio => "audio",
        Screen => "screen",
        Webcam => "webcam",
        ScreenWebcam => "screen_webcam",
    }
}

impl RecordingKind {
    pub fn has_video(self) -> bool {
        !matches!(self, Self::Audio)
    }
}

str_enum! {
    /// One track of a recording. Each track is its own file. The existing
    /// [`Track`] stays the audio-only subset.
    pub enum TrackKind {
        Microphone => "microphone",
        /// System audio (loopback / process tap).
        System => "system",
        Mixed => "mixed",
        Screen => "screen",
        /// Webcam. Stored as `"webcam"` (database name).
        Camera => "webcam",
    }
}

impl TrackKind {
    pub fn is_audio(self) -> bool {
        matches!(self, Self::Microphone | Self::System | Self::Mixed)
    }

    pub fn is_video(self) -> bool {
        !self.is_audio()
    }

    /// The audio [`Track`] for audio kinds, `None` for video.
    pub fn audio_track(self) -> Option<Track> {
        match self {
            Self::Microphone => Some(Track::Microphone),
            Self::System => Some(Track::System),
            Self::Mixed => Some(Track::Mixed),
            Self::Screen | Self::Camera => None,
        }
    }
}

impl From<Track> for TrackKind {
    fn from(t: Track) -> Self {
        match t {
            Track::Microphone => Self::Microphone,
            Track::System => Self::System,
            Track::Mixed => Self::Mixed,
        }
    }
}

str_enum! {
    /// Append-only events per track (`track_events.kind`).
    pub enum TrackEventKind {
        Pause => "pause",
        Resume => "resume",
        GapStart => "gap_start",
        GapEnd => "gap_end",
        DeviceSwitch => "device_switch",
        /// `(media time, clock time)` pair for drift measurement.
        Sync => "sync",
        Silence => "silence",
        Clipping => "clipping",
        DroppedFrames => "dropped_frames",
        Sleep => "sleep",
        Wake => "wake",
        PermissionRevoked => "permission_revoked",
    }
}

str_enum! {
    /// Why a session stopped (`recordings.stop_reason`).
    pub enum StopReason {
        User => "user",
        DiskFull => "disk_full",
        AllSourcesLost => "all_sources_lost",
        /// Paused by sleep and nobody answered after wake.
        Sleep => "sleep",
        Shutdown => "shutdown",
        Error => "error",
        Recovered => "recovered",
    }
}

/// Inputs to the state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "reason", rename_all = "snake_case")]
pub enum RecordingEvent {
    /// User (or automation) asked to record.
    Start,
    /// Every required source delivered data.
    Armed,
    /// Preflight failed or timed out (nothing was recorded).
    ArmFailed,
    /// User cancelled before recording started.
    Cancel,
    /// User pause.
    Pause,
    /// The machine is going to sleep (also pauses).
    Sleep,
    Resume,
    Stop(StopReason),
    /// All writers finished cleanly.
    Finalized,
    FinalizeFailed,
    /// "Finalize again" on a failed session.
    RetryFinalize,
    /// Detected on startup: the session was active when the app died.
    Crashed,
    /// Crash recovery finished; `true` when the files were repaired.
    Recovered(bool),
    /// Interrupted session without anything worth keeping (crash during Arming).
    Discard,
    /// The UI showed the result; back to idle.
    Acknowledge,
}

/// Side effects the driver must perform after a transition, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingAction {
    AcquireLock,
    ReleaseLock,
    /// Create / update `session.json`.
    WriteManifest,
    OpenSources,
    CloseSources,
    /// Start writing tracks; `t0` of the clock is now.
    StartWriters,
    /// Flush and fsync writers (pause / sleep).
    SyncWriters,
    /// Re-run the Arming checks per source, then continue writing.
    RearmSources,
    FinalizeWriters,
    /// Remove whatever Arming created (nothing was recorded).
    DiscardFiles,
    /// Repair `.part` files of an interrupted session.
    RecoverFiles,
    /// Queue accurate transcription / summary.
    ScheduleJobs,
}

/// An event that is not allowed in the current state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransitionError {
    pub state: RecordingState,
    pub event: RecordingEvent,
}

impl fmt::Display for TransitionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "event {:?} is not allowed in state {}", self.event, self.state)
    }
}

impl std::error::Error for TransitionError {}

/// Pure transition function: the next state, or an error for an illegal event.
pub fn transition(state: RecordingState, event: RecordingEvent) -> Result<RecordingState, TransitionError> {
    transition_with_actions(state, event).map(|(s, _)| s)
}

/// Like [`transition`], plus the side effects the driver must perform.
pub fn transition_with_actions(
    state: RecordingState,
    event: RecordingEvent,
) -> Result<(RecordingState, Vec<RecordingAction>), TransitionError> {
    use RecordingAction as A;
    use RecordingEvent as E;
    use RecordingState as S;

    let r = match (state, event) {
        (S::Idle, E::Start) => (S::Arming, vec![A::AcquireLock, A::WriteManifest, A::OpenSources]),

        (S::Arming, E::Armed) => (S::Recording, vec![A::StartWriters, A::WriteManifest]),
        (S::Arming, E::ArmFailed | E::Cancel | E::Stop(_)) => {
            (S::Idle, vec![A::CloseSources, A::DiscardFiles, A::ReleaseLock])
        }

        (S::Recording, E::Pause | E::Sleep) => (S::Paused, vec![A::SyncWriters, A::WriteManifest]),
        (S::Recording | S::Paused, E::Stop(_)) => {
            (S::Finalizing, vec![A::CloseSources, A::FinalizeWriters, A::WriteManifest])
        }
        // Sleep while already paused: just make sure everything is on disk.
        (S::Paused, E::Sleep) => (S::Paused, vec![A::SyncWriters]),
        (S::Paused, E::Resume) => (S::Recording, vec![A::RearmSources, A::WriteManifest]),

        (S::Finalizing, E::Finalized) => (S::Done, vec![A::WriteManifest, A::ScheduleJobs, A::ReleaseLock]),
        (S::Finalizing, E::FinalizeFailed) => (S::Failed, vec![A::WriteManifest, A::ReleaseLock]),
        (S::Failed, E::RetryFinalize) => (S::Finalizing, vec![A::AcquireLock, A::FinalizeWriters]),

        (S::Arming | S::Recording | S::Paused | S::Finalizing, E::Crashed) => (S::Interrupted, vec![]),
        (S::Interrupted, E::Recovered(true)) => {
            (S::Done, vec![A::RecoverFiles, A::WriteManifest, A::ScheduleJobs])
        }
        (S::Interrupted, E::Recovered(false)) => (S::Failed, vec![A::WriteManifest]),
        (S::Interrupted, E::Discard) => (S::Idle, vec![A::DiscardFiles]),

        (S::Done | S::Failed, E::Acknowledge) => (S::Idle, vec![]),

        _ => return Err(TransitionError { state, event }),
    };
    Ok(r)
}

/// One monotonic clock per recording. `now_ns` never goes backwards; its
/// zero point is arbitrary (the session stores `t0`).
pub trait RecordingClock: Send + Sync {
    fn now_ns(&self) -> u64;
}

impl<C: RecordingClock + ?Sized> RecordingClock for Arc<C> {
    fn now_ns(&self) -> u64 {
        (**self).now_ns()
    }
}

/// [`RecordingClock`] over `std::time::Instant` (mach_absolute_time,
/// QueryPerformanceCounter, CLOCK_MONOTONIC). Zero is the moment of creation.
#[derive(Debug, Clone, Copy)]
pub struct MonotonicClock {
    origin: Instant,
}

impl MonotonicClock {
    pub fn new() -> Self {
        Self { origin: Instant::now() }
    }

    /// Convert an `Instant` (e.g. a capture timestamp) to clock time.
    pub fn at(&self, instant: Instant) -> u64 {
        u64::try_from(instant.saturating_duration_since(self.origin).as_nanos()).unwrap_or(u64::MAX)
    }
}

impl Default for MonotonicClock {
    fn default() -> Self {
        Self::new()
    }
}

impl RecordingClock for MonotonicClock {
    fn now_ns(&self) -> u64 {
        self.at(Instant::now())
    }
}

/// Manually driven clock for tests. Clones share the same time.
#[derive(Debug, Clone, Default)]
pub struct FakeClock {
    now: Arc<AtomicU64>,
}

impl FakeClock {
    pub fn new(start_ns: u64) -> Self {
        Self { now: Arc::new(AtomicU64::new(start_ns)) }
    }

    pub fn advance_ns(&self, ns: u64) {
        self.now.fetch_add(ns, Ordering::SeqCst);
    }

    pub fn advance_ms(&self, ms: u64) {
        self.advance_ns(ms * 1_000_000);
    }

    pub fn advance(&self, d: std::time::Duration) {
        self.advance_ns(u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));
    }

    /// Set the time. Panics when going backwards: the clock is monotonic.
    pub fn set_ns(&self, ns: u64) {
        let prev = self.now.swap(ns, Ordering::SeqCst);
        assert!(ns >= prev, "FakeClock must not go backwards ({prev} -> {ns})");
    }
}

impl RecordingClock for FakeClock {
    fn now_ns(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use RecordingEvent as E;
    use RecordingState as S;

    fn all_events() -> Vec<RecordingEvent> {
        let mut v = vec![
            E::Start,
            E::Armed,
            E::ArmFailed,
            E::Cancel,
            E::Pause,
            E::Sleep,
            E::Resume,
            E::Finalized,
            E::FinalizeFailed,
            E::RetryFinalize,
            E::Crashed,
            E::Recovered(true),
            E::Recovered(false),
            E::Discard,
            E::Acknowledge,
        ];
        v.extend(StopReason::ALL.iter().map(|&r| E::Stop(r)));
        v
    }

    /// The complete table of legal transitions. Everything else must fail.
    fn expected(state: S, event: E) -> Option<S> {
        Some(match (state, event) {
            (S::Idle, E::Start) => S::Arming,
            (S::Arming, E::Armed) => S::Recording,
            (S::Arming, E::ArmFailed | E::Cancel | E::Stop(_)) => S::Idle,
            (S::Recording, E::Pause | E::Sleep) => S::Paused,
            (S::Recording | S::Paused, E::Stop(_)) => S::Finalizing,
            (S::Paused, E::Sleep) => S::Paused,
            (S::Paused, E::Resume) => S::Recording,
            (S::Finalizing, E::Finalized) => S::Done,
            (S::Finalizing, E::FinalizeFailed) => S::Failed,
            (S::Failed, E::RetryFinalize) => S::Finalizing,
            (S::Arming | S::Recording | S::Paused | S::Finalizing, E::Crashed) => S::Interrupted,
            (S::Interrupted, E::Recovered(true)) => S::Done,
            (S::Interrupted, E::Recovered(false)) => S::Failed,
            (S::Interrupted, E::Discard) => S::Idle,
            (S::Done | S::Failed, E::Acknowledge) => S::Idle,
            _ => return None,
        })
    }

    #[test]
    fn every_state_event_pair_matches_the_table() {
        let mut legal = 0;
        let mut illegal = 0;
        for &state in RecordingState::ALL {
            for event in all_events() {
                match (transition(state, event), expected(state, event)) {
                    (Ok(next), Some(want)) => {
                        assert_eq!(next, want, "{state} + {event:?}");
                        legal += 1;
                    }
                    (Err(e), None) => {
                        assert_eq!(e, TransitionError { state, event });
                        assert!(e.to_string().contains(state.as_str()));
                        illegal += 1;
                    }
                    (got, want) => panic!("{state} + {event:?}: got {got:?}, want {want:?}"),
                }
            }
        }
        assert_eq!(legal + illegal, RecordingState::ALL.len() * all_events().len());
        // 20 non-stop transitions + 3 states × 7 stop reasons.
        assert_eq!(legal, 41);
    }

    #[test]
    fn happy_path_with_actions() {
        use RecordingAction as A;
        let (s, a) = transition_with_actions(S::Idle, E::Start).unwrap();
        assert_eq!(s, S::Arming);
        assert_eq!(a[0], A::AcquireLock);
        let (s, a) = transition_with_actions(s, E::Armed).unwrap();
        assert_eq!(s, S::Recording);
        assert!(a.contains(&A::StartWriters));
        let (s, a) = transition_with_actions(s, E::Sleep).unwrap();
        assert_eq!((s, a.contains(&A::SyncWriters)), (S::Paused, true));
        let (s, a) = transition_with_actions(s, E::Resume).unwrap();
        assert_eq!((s, a.contains(&A::RearmSources)), (S::Recording, true));
        let (s, a) = transition_with_actions(s, E::Stop(StopReason::User)).unwrap();
        assert_eq!(s, S::Finalizing);
        assert!(a.contains(&A::FinalizeWriters));
        let (s, a) = transition_with_actions(s, E::Finalized).unwrap();
        assert_eq!(s, S::Done);
        assert_eq!(a.last(), Some(&A::ReleaseLock));
        assert_eq!(transition(s, E::Acknowledge), Ok(S::Idle));
    }

    #[test]
    fn arming_failure_discards_and_unlocks() {
        let (s, a) = transition_with_actions(S::Arming, E::ArmFailed).unwrap();
        assert_eq!(s, S::Idle);
        assert!(a.contains(&RecordingAction::DiscardFiles));
        assert!(a.contains(&RecordingAction::ReleaseLock));
    }

    #[test]
    fn active_and_terminal_states() {
        let active: Vec<_> = RecordingState::ALL.iter().filter(|s| s.is_active()).copied().collect();
        assert_eq!(active, [S::Arming, S::Recording, S::Paused, S::Finalizing]);
        let terminal: Vec<_> = RecordingState::ALL.iter().filter(|s| s.is_terminal()).copied().collect();
        assert_eq!(terminal, [S::Done, S::Failed, S::Interrupted]);
        // Only active states can crash.
        for &s in RecordingState::ALL {
            assert_eq!(transition(s, E::Crashed).is_ok(), s.is_active(), "{s}");
        }
    }

    #[test]
    fn strings_roundtrip() {
        for &s in RecordingState::ALL {
            assert_eq!(RecordingState::parse(s.as_str()), Some(s));
        }
        for &k in RecordingKind::ALL {
            assert_eq!(RecordingKind::parse(k.as_str()), Some(k));
        }
        for &k in TrackKind::ALL {
            assert_eq!(TrackKind::parse(k.as_str()), Some(k));
        }
        for &k in TrackEventKind::ALL {
            assert_eq!(TrackEventKind::parse(k.as_str()), Some(k));
        }
        for &r in StopReason::ALL {
            assert_eq!(StopReason::parse(r.as_str()), Some(r));
        }
        assert_eq!(TrackKind::Camera.as_str(), "webcam");
        assert_eq!(TrackEventKind::ALL.len(), 12);
        assert_eq!(RecordingState::parse("nope"), None);
    }

    #[test]
    fn serde_uses_snake_case() {
        assert_eq!(serde_json::to_string(&StopReason::DiskFull).unwrap(), "\"disk_full\"");
        assert_eq!(serde_json::to_string(&RecordingKind::ScreenWebcam).unwrap(), "\"screen_webcam\"");
        assert_eq!(serde_json::to_string(&TrackKind::Camera).unwrap(), "\"camera\"");
        let e = RecordingEvent::Stop(StopReason::User);
        let json = serde_json::to_string(&e).unwrap();
        assert_eq!(serde_json::from_str::<RecordingEvent>(&json).unwrap(), e);
    }

    #[test]
    fn track_kinds_map_to_audio_tracks() {
        for t in Track::ALL {
            let k = TrackKind::from(t);
            assert!(k.is_audio());
            assert_eq!(k.audio_track(), Some(t));
        }
        assert!(TrackKind::Screen.is_video() && TrackKind::Camera.is_video());
        assert_eq!(TrackKind::Screen.audio_track(), None);
        assert!(RecordingKind::ScreenWebcam.has_video() && !RecordingKind::Audio.has_video());
    }

    #[test]
    fn fake_clock_is_shared_and_monotonic() {
        let c = FakeClock::new(5);
        let c2 = c.clone();
        c.advance_ms(2);
        assert_eq!(c2.now_ns(), 2_000_005);
        c2.advance(std::time::Duration::from_micros(1));
        assert_eq!(c.now_ns(), 2_001_005);
        c.set_ns(3_000_000);
        let dyn_clock: Arc<dyn RecordingClock> = Arc::new(c.clone());
        assert_eq!(dyn_clock.now_ns(), 3_000_000);
    }

    #[test]
    #[should_panic(expected = "backwards")]
    fn fake_clock_rejects_going_backwards() {
        let c = FakeClock::new(10);
        c.set_ns(5);
    }

    #[test]
    fn monotonic_clock_never_goes_back() {
        let c = MonotonicClock::new();
        let a = c.now_ns();
        let b = c.now_ns();
        assert!(b >= a);
        assert_eq!(c.at(c.origin), 0);
    }
}
