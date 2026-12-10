//! Ordered, deadline-aware shutdown and restart.
//!
//! The app registers [`ShutdownParticipant`]s (recording, engine worker,
//! plugin registry, sidecar, sync, database, instance lock, ...). On quit or
//! restart the desktop adapter calls [`ShutdownCoordinator::exit`] or
//! [`ShutdownCoordinator::restart`] **before** the framework exits; the
//! coordinator runs participants by ascending [`ShutdownParticipant::order`]
//! within a total budget (default 5 s; the desktop app reads the setting
//! `lifecycle.shutdown_timeout_ms`, default 15 s).
//!
//! Each participant runs on its own thread and receives its deadline. A
//! participant that overruns is reported as [`ParticipantOutcome::TimedOut`]
//! and abandoned (its thread is detached; the process is about to exit), so
//! a hung component can never block quitting. Panics are caught and reported.
//!
//! Suggested order values follow docs/plan/01-tauri-shell.md "Process":
//! see the constants in [`order`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Conventional order values (lower runs first).
pub mod order {
    /// Stop accepting shortcuts and IPC commands.
    pub const REFUSE_NEW_WORK: i32 = 0;
    /// Finalize running recordings (WAV headers, store finalize).
    pub const RECORDING: i32 = 100;
    /// Engine worker process.
    pub const ENGINE: i32 = 200;
    /// Plugin processes (`Registry::shutdown`).
    pub const PLUGINS: i32 = 300;
    /// CLIProxyAPI sidecar.
    pub const SIDECAR: i32 = 400;
    /// Hub/sync connections.
    pub const SYNC: i32 = 500;
    /// SQLite checkpoint and close.
    pub const DATABASE: i32 = 600;
    /// Release the single-instance lock (always last).
    pub const INSTANCE_LOCK: i32 = 1000;
}

/// Default total shutdown budget.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(5000);

/// A component that must be shut down cleanly.
pub trait ShutdownParticipant: Send + Sync {
    /// Name used in logs and reports.
    fn name(&self) -> &str;
    /// Position in the shutdown sequence (lower first, see [`order`]).
    fn order(&self) -> i32;
    /// Shuts the component down. Should return before `deadline`; work that
    /// cannot finish in time should be left recoverable (e.g. B10 recovery).
    fn shutdown(&self, deadline: Instant) -> Result<(), String>;
}

/// Why the app is shutting down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShutdownReason {
    /// User chose Quit.
    UserQuit,
    /// OS logout / shutdown / SIGTERM.
    System,
    /// Restart (update, backend or language change).
    Restart,
}

/// What the adapter should do after the coordinator finished.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExitIntent {
    /// Exit the process with this code.
    Exit {
        /// Process exit code.
        code: i32,
    },
    /// Spawn a new process with these arguments (plus `--restarted`), then exit 0.
    Restart {
        /// Arguments for the new process.
        args: Vec<String>,
    },
}

/// Result of one participant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ParticipantOutcome {
    /// Finished cleanly.
    Ok,
    /// Returned an error.
    Failed {
        /// Error message.
        error: String,
    },
    /// Did not finish before its deadline; abandoned.
    TimedOut,
    /// Panicked.
    Panicked,
    /// Not started because the total budget was already used up.
    Skipped,
}

/// Per-participant entry in the [`ShutdownReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParticipantReport {
    /// Participant name.
    pub name: String,
    /// Its order value.
    pub order: i32,
    /// What happened.
    pub outcome: ParticipantOutcome,
    /// Time it took (or waited) in milliseconds.
    pub elapsed_ms: u64,
}

/// Summary of a shutdown run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShutdownReport {
    /// Why we shut down.
    pub reason: ShutdownReason,
    /// What the adapter should do next.
    pub intent: ExitIntent,
    /// Participants in the order they ran.
    pub participants: Vec<ParticipantReport>,
    /// Total time in milliseconds.
    pub elapsed_ms: u64,
}

impl ShutdownReport {
    /// True when every participant finished cleanly.
    pub fn is_clean(&self) -> bool {
        self.participants.iter().all(|p| p.outcome == ParticipantOutcome::Ok)
    }

    /// Names and outcomes of participants that did not finish cleanly.
    pub fn errors(&self) -> Vec<(&str, &ParticipantOutcome)> {
        self.participants
            .iter()
            .filter(|p| p.outcome != ParticipantOutcome::Ok)
            .map(|p| (p.name.as_str(), &p.outcome))
            .collect()
    }

    /// True when the adapter should spawn a new process.
    pub fn restart_requested(&self) -> bool {
        matches!(self.intent, ExitIntent::Restart { .. })
    }
}

/// Runs participants in order within a total budget.
pub struct ShutdownCoordinator {
    participants: Mutex<Vec<Arc<dyn ShutdownParticipant>>>,
    timeout: Duration,
    per_participant: Option<Duration>,
    shutting_down: AtomicBool,
    restart: AtomicBool,
}

impl Default for ShutdownCoordinator {
    fn default() -> Self {
        Self::new(DEFAULT_TIMEOUT)
    }
}

impl std::fmt::Debug for ShutdownCoordinator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShutdownCoordinator")
            .field("participants", &self.participant_names())
            .field("timeout", &self.timeout)
            .field("shutting_down", &self.is_shutting_down())
            .finish()
    }
}

impl ShutdownCoordinator {
    /// Creates a coordinator with a total budget of `timeout`.
    pub fn new(timeout: Duration) -> Self {
        Self {
            participants: Mutex::new(Vec::new()),
            timeout,
            per_participant: None,
            shutting_down: AtomicBool::new(false),
            restart: AtomicBool::new(false),
        }
    }

    /// Caps each participant to at most `limit` (still bounded by the total budget).
    pub fn with_participant_limit(mut self, limit: Duration) -> Self {
        self.per_participant = Some(limit);
        self
    }

    /// Registers a participant. Equal orders run in registration order.
    pub fn register(&self, participant: Arc<dyn ShutdownParticipant>) {
        self.lock().push(participant);
    }

    /// Names of registered participants in the order they will run.
    pub fn participant_names(&self) -> Vec<String> {
        self.sorted().iter().map(|p| p.name().to_string()).collect()
    }

    /// True once a shutdown has started. Shortcut and IPC handlers check this
    /// to refuse new recordings.
    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::SeqCst)
    }

    /// True when the running/finished shutdown is a restart.
    pub fn restart_requested(&self) -> bool {
        self.restart.load(Ordering::SeqCst)
    }

    /// Shuts down for exit with `code`.
    pub fn exit(&self, code: i32, reason: ShutdownReason) -> crate::Result<ShutdownReport> {
        self.run(reason, ExitIntent::Exit { code })
    }

    /// Shuts down for a restart with `args`. The adapter spawns the new
    /// process (with `--restarted`) after this returns.
    pub fn restart(&self, args: Vec<String>) -> crate::Result<ShutdownReport> {
        self.restart.store(true, Ordering::SeqCst);
        self.run(ShutdownReason::Restart, ExitIntent::Restart { args })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Arc<dyn ShutdownParticipant>>> {
        self.participants.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn sorted(&self) -> Vec<Arc<dyn ShutdownParticipant>> {
        let mut v = self.lock().clone();
        v.sort_by_key(|p| p.order()); // stable: registration order for ties
        v
    }

    fn run(&self, reason: ShutdownReason, intent: ExitIntent) -> crate::Result<ShutdownReport> {
        if self.shutting_down.swap(true, Ordering::SeqCst) {
            return Err(crate::ShellError::ShutdownInProgress);
        }
        let start = Instant::now();
        let total_deadline = start + self.timeout;
        tracing::info!(?reason, "shutdown started");

        let mut reports = Vec::new();
        for p in self.sorted() {
            let name = p.name().to_string();
            let order = p.order();
            let now = Instant::now();
            if now >= total_deadline {
                tracing::warn!(participant = %name, "shutdown budget exhausted; skipping");
                reports.push(ParticipantReport {
                    name,
                    order,
                    outcome: ParticipantOutcome::Skipped,
                    elapsed_ms: 0,
                });
                continue;
            }
            let deadline = match self.per_participant {
                Some(limit) => total_deadline.min(now + limit),
                None => total_deadline,
            };
            let outcome = run_one(p, deadline);
            let elapsed_ms = now.elapsed().as_millis() as u64;
            match &outcome {
                ParticipantOutcome::Ok => tracing::debug!(participant = %name, elapsed_ms, "shut down"),
                other => tracing::warn!(participant = %name, ?other, elapsed_ms, "shutdown problem"),
            }
            reports.push(ParticipantReport { name, order, outcome, elapsed_ms });
        }
        let report = ShutdownReport {
            reason,
            intent,
            participants: reports,
            elapsed_ms: start.elapsed().as_millis() as u64,
        };
        tracing::info!(clean = report.is_clean(), elapsed_ms = report.elapsed_ms, "shutdown finished");
        Ok(report)
    }
}

fn run_one(p: Arc<dyn ShutdownParticipant>, deadline: Instant) -> ParticipantOutcome {
    let (tx, rx) = mpsc::channel();
    let spawn = std::thread::Builder::new().name(format!("shutdown-{}", p.name())).spawn(move || {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| p.shutdown(deadline)));
        let _ = tx.send(r);
    });
    if let Err(e) = spawn {
        return ParticipantOutcome::Failed { error: format!("could not spawn shutdown thread: {e}") };
    }
    let wait = deadline.saturating_duration_since(Instant::now());
    match rx.recv_timeout(wait) {
        Ok(Ok(Ok(()))) => ParticipantOutcome::Ok,
        Ok(Ok(Err(error))) => ParticipantOutcome::Failed { error },
        Ok(Err(_)) => ParticipantOutcome::Panicked,
        Err(mpsc::RecvTimeoutError::Timeout) => ParticipantOutcome::TimedOut,
        Err(mpsc::RecvTimeoutError::Disconnected) => ParticipantOutcome::Panicked,
    }
}

/// A participant built from a closure (handy for wiring in the app).
pub struct FnParticipant<F> {
    name: String,
    order: i32,
    f: F,
}

impl<F> FnParticipant<F>
where
    F: Fn(Instant) -> Result<(), String> + Send + Sync + 'static,
{
    /// Creates a participant named `name` at `order` running `f`.
    pub fn new(name: impl Into<String>, order: i32, f: F) -> Arc<Self> {
        Arc::new(Self { name: name.into(), order, f })
    }
}

impl<F> ShutdownParticipant for FnParticipant<F>
where
    F: Fn(Instant) -> Result<(), String> + Send + Sync + 'static,
{
    fn name(&self) -> &str {
        &self.name
    }
    fn order(&self) -> i32 {
        self.order
    }
    fn shutdown(&self, deadline: Instant) -> Result<(), String> {
        (self.f)(deadline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Log = Arc<Mutex<Vec<String>>>;

    fn recorder(log: &Log, name: &str, order: i32) -> Arc<dyn ShutdownParticipant> {
        let log = log.clone();
        let n = name.to_string();
        FnParticipant::new(name, order, move |_| {
            log.lock().unwrap().push(n.clone());
            Ok(())
        })
    }

    #[test]
    fn runs_in_order_with_stable_ties() {
        let log: Log = Default::default();
        let c = ShutdownCoordinator::default();
        c.register(recorder(&log, "lock", order::INSTANCE_LOCK));
        c.register(recorder(&log, "db", order::DATABASE));
        c.register(recorder(&log, "rec-a", order::RECORDING));
        c.register(recorder(&log, "rec-b", order::RECORDING));
        c.register(recorder(&log, "refuse", order::REFUSE_NEW_WORK));
        assert_eq!(c.participant_names(), ["refuse", "rec-a", "rec-b", "db", "lock"]);
        let r = c.exit(0, ShutdownReason::UserQuit).unwrap();
        assert!(r.is_clean());
        assert_eq!(*log.lock().unwrap(), ["refuse", "rec-a", "rec-b", "db", "lock"]);
        assert_eq!(r.intent, ExitIntent::Exit { code: 0 });
        assert!(!r.restart_requested());
        assert!(c.is_shutting_down());
    }

    #[test]
    fn errors_and_panics_are_collected_and_do_not_stop_the_sequence() {
        let log: Log = Default::default();
        let c = ShutdownCoordinator::default();
        c.register(FnParticipant::new("engine", order::ENGINE, |_| Err("worker refused".to_string())));
        c.register(FnParticipant::new("plugins", order::PLUGINS, |_| -> Result<(), String> {
            panic!("boom")
        }));
        c.register(recorder(&log, "db", order::DATABASE));
        let r = c.exit(1, ShutdownReason::System).unwrap();
        assert!(!r.is_clean());
        assert_eq!(
            r.errors(),
            vec![
                ("engine", &ParticipantOutcome::Failed { error: "worker refused".into() }),
                ("plugins", &ParticipantOutcome::Panicked),
            ]
        );
        assert_eq!(*log.lock().unwrap(), ["db"]);
    }

    #[test]
    fn hung_participant_times_out_and_next_still_runs() {
        let log: Log = Default::default();
        let c = ShutdownCoordinator::new(Duration::from_secs(5))
            .with_participant_limit(Duration::from_millis(50));
        c.register(FnParticipant::new("hung", 1, |_| {
            std::thread::sleep(Duration::from_secs(2));
            Ok(())
        }));
        c.register(recorder(&log, "db", 2));
        let t = Instant::now();
        let r = c.exit(0, ShutdownReason::UserQuit).unwrap();
        assert!(t.elapsed() < Duration::from_millis(1000));
        assert_eq!(r.participants[0].outcome, ParticipantOutcome::TimedOut);
        assert_eq!(r.participants[1].outcome, ParticipantOutcome::Ok);
        assert_eq!(*log.lock().unwrap(), ["db"]);
    }

    #[test]
    fn total_budget_exhausted_skips_the_rest() {
        let c = ShutdownCoordinator::new(Duration::from_millis(60));
        c.register(FnParticipant::new("slow", 1, |_| {
            std::thread::sleep(Duration::from_millis(500));
            Ok(())
        }));
        c.register(FnParticipant::new("never", 2, |_| Ok(())));
        let t = Instant::now();
        let r = c.exit(0, ShutdownReason::System).unwrap();
        assert!(t.elapsed() < Duration::from_millis(400));
        assert_eq!(r.participants[0].outcome, ParticipantOutcome::TimedOut);
        assert_eq!(r.participants[1].outcome, ParticipantOutcome::Skipped);
    }

    #[test]
    fn participants_receive_their_deadline() {
        let seen = Arc::new(Mutex::new(None));
        let s = seen.clone();
        let c = ShutdownCoordinator::new(Duration::from_secs(5))
            .with_participant_limit(Duration::from_millis(300));
        c.register(FnParticipant::new("p", 0, move |d| {
            *s.lock().unwrap() = Some(d.saturating_duration_since(Instant::now()));
            Ok(())
        }));
        let _ = c.exit(0, ShutdownReason::UserQuit).unwrap();
        let left = seen.lock().unwrap().unwrap();
        assert!(left <= Duration::from_millis(300) && left > Duration::from_millis(200));
    }

    #[test]
    fn restart_sets_flag_and_intent() {
        let c = ShutdownCoordinator::default();
        let r = c.restart(vec!["--autostart".into()]).unwrap();
        assert!(c.restart_requested());
        assert!(r.restart_requested());
        assert_eq!(r.reason, ShutdownReason::Restart);
        assert_eq!(r.intent, ExitIntent::Restart { args: vec!["--autostart".into()] });
    }

    #[test]
    fn second_shutdown_is_rejected() {
        let c = ShutdownCoordinator::default();
        c.exit(0, ShutdownReason::UserQuit).unwrap();
        assert!(matches!(c.exit(0, ShutdownReason::UserQuit), Err(crate::ShellError::ShutdownInProgress)));
    }

    #[test]
    fn report_serializes() {
        let c = ShutdownCoordinator::default();
        c.register(FnParticipant::new("x", 0, |_| Ok(())));
        let r = c.exit(3, ShutdownReason::UserQuit).unwrap();
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["intent"]["kind"], "exit");
        assert_eq!(v["intent"]["code"], 3);
        assert_eq!(v["participants"][0]["outcome"]["outcome"], "ok");
    }
}
