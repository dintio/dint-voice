//! [`Notifier`]: policy + platform sink + in-app history.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Instant, SystemTime};

use crate::{
    Decision, DropReason, Notification, NotificationId, NotificationPolicy, NotificationSettings, QuietState,
};

/// Errors from a platform sink.
#[derive(Debug, thiserror::Error)]
pub enum NotifyError {
    #[error("notification permission denied")]
    PermissionDenied,
    #[error("notification backend unavailable: {0}")]
    Unavailable(String),
    #[error("notification backend error: {0}")]
    Backend(String),
}

/// Platform backend. The Tauri app implements this with `tauri-plugin-notification`;
/// other shells may use `notify-rust` / `user-notify`. Must not pull focus.
pub trait NotifySink: Send + Sync {
    /// Shows a banner. `n` is already sanitised by the policy.
    fn show(&self, id: NotificationId, n: &Notification) -> Result<(), NotifyError>;
    /// Withdraws a shown banner (e.g. when an undo is no longer possible). Best effort.
    fn withdraw(&self, _id: NotificationId) {}
    /// OS Do Not Disturb state; `Unknown` when it cannot be queried.
    fn quiet(&self) -> QuietState {
        QuietState::Unknown
    }
}

/// What happened to a submitted notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Shown as a banner and recorded.
    Shown(NotificationId),
    /// Recorded in the in-app list only.
    Recorded(NotificationId, DropReason),
    /// Discarded.
    Dropped(DropReason),
}

impl Outcome {
    pub fn id(&self) -> Option<NotificationId> {
        match self {
            Self::Shown(id) | Self::Recorded(id, _) => Some(*id),
            Self::Dropped(_) => None,
        }
    }
}

/// One in-app history entry (sanitised notification).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub id: NotificationId,
    pub at: SystemTime,
    pub notification: Notification,
    /// `true` if shown as OS banner.
    pub bannered: bool,
    /// Reason it was not bannered.
    pub suppressed: Option<DropReason>,
    pub withdrawn: bool,
}

struct State {
    policy: NotificationPolicy,
    history: VecDeque<HistoryEntry>,
    next_id: u64,
}

/// Combines policy, sink and a bounded in-app history (ring buffer).
pub struct Notifier<S: NotifySink> {
    sink: S,
    capacity: usize,
    state: Mutex<State>,
    clock: Box<dyn Fn() -> (Instant, u16) + Send + Sync>,
}

impl<S: NotifySink> Notifier<S> {
    pub const DEFAULT_HISTORY: usize = 100;

    pub fn new(sink: S, settings: NotificationSettings) -> Self {
        Self::with_capacity(sink, settings, Self::DEFAULT_HISTORY)
    }

    pub fn with_capacity(sink: S, settings: NotificationSettings, capacity: usize) -> Self {
        Self {
            sink,
            capacity: capacity.max(1),
            state: Mutex::new(State {
                policy: NotificationPolicy::new(settings),
                history: VecDeque::new(),
                next_id: 1,
            }),
            clock: Box::new(|| (Instant::now(), local_minute_now())),
        }
    }

    /// Replaces the clock (`Instant`, local minute of day); for tests.
    pub fn with_clock(mut self, clock: impl Fn() -> (Instant, u16) + Send + Sync + 'static) -> Self {
        self.clock = Box::new(clock);
        self
    }

    pub fn sink(&self) -> &S {
        &self.sink
    }

    pub fn set_settings(&self, settings: NotificationSettings) {
        self.lock().policy.set_settings(settings);
    }

    pub fn settings(&self) -> NotificationSettings {
        self.lock().policy.settings().clone()
    }

    /// Submits a notification through policy and sink.
    pub fn notify(&self, n: Notification) -> Outcome {
        let (now, minute) = (self.clock)();
        let quiet = self.sink.quiet();
        let mut st = self.lock();
        let kind = n.kind.key();
        match st.policy.evaluate(n, now, minute, quiet) {
            Decision::Drop(reason) => {
                tracing::debug!(kind, ?reason, "notification dropped");
                Outcome::Dropped(reason)
            }
            Decision::HistoryOnly(n, reason) => {
                let id = Self::record(&mut st, self.capacity, n, false, Some(reason.clone()));
                tracing::debug!(kind, ?reason, id = id.0, "notification kept in-app only");
                Outcome::Recorded(id, reason)
            }
            Decision::Show(n) => {
                let id = NotificationId(st.next_id);
                match self.sink.show(id, &n) {
                    Ok(()) => {
                        Self::record(&mut st, self.capacity, n, true, None);
                        Outcome::Shown(id)
                    }
                    Err(e) => {
                        // No permission / no bundle id (`cargo run`): fall back to the in-app list.
                        tracing::warn!(kind, error = %e, "notification sink failed; kept in-app");
                        Self::record(&mut st, self.capacity, n, false, Some(DropReason::SinkFailed));
                        Outcome::Recorded(id, DropReason::SinkFailed)
                    }
                }
            }
        }
    }

    /// Withdraws a banner and marks the history entry.
    pub fn withdraw(&self, id: NotificationId) {
        self.sink.withdraw(id);
        if let Some(e) = self.lock().history.iter_mut().find(|e| e.id == id) {
            e.withdrawn = true;
        }
    }

    /// In-app history, newest first.
    pub fn history(&self) -> Vec<HistoryEntry> {
        self.lock().history.iter().rev().cloned().collect()
    }

    pub fn clear_history(&self) {
        self.lock().history.clear();
    }

    fn record(
        st: &mut State,
        cap: usize,
        n: Notification,
        bannered: bool,
        suppressed: Option<DropReason>,
    ) -> NotificationId {
        let id = NotificationId(st.next_id);
        st.next_id += 1;
        while st.history.len() >= cap {
            st.history.pop_front();
        }
        st.history.push_back(HistoryEntry {
            id,
            at: SystemTime::now(),
            notification: n,
            bannered,
            suppressed,
            withdrawn: false,
        });
        id
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

fn local_minute_now() -> u16 {
    let now = time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc());
    now.hour() as u16 * 60 + now.minute() as u16
}

/// In-memory sink for tests and headless use.
#[derive(Default)]
pub struct MemorySink {
    pub shown: Mutex<Vec<(NotificationId, Notification)>>,
    pub withdrawn: Mutex<Vec<NotificationId>>,
    pub quiet: Mutex<QuietState>,
    pub fail: std::sync::atomic::AtomicBool,
}

impl MemorySink {
    pub fn shown(&self) -> Vec<(NotificationId, Notification)> {
        self.shown.lock().unwrap().clone()
    }
    pub fn set_quiet(&self, q: QuietState) {
        *self.quiet.lock().unwrap() = q;
    }
}

impl NotifySink for MemorySink {
    fn show(&self, id: NotificationId, n: &Notification) -> Result<(), NotifyError> {
        if self.fail.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(NotifyError::PermissionDenied);
        }
        self.shown.lock().unwrap().push((id, n.clone()));
        Ok(())
    }
    fn withdraw(&self, id: NotificationId) {
        self.withdrawn.lock().unwrap().push(id);
    }
    fn quiet(&self) -> QuietState {
        *self.quiet.lock().unwrap()
    }
}

impl<T: NotifySink + ?Sized> NotifySink for std::sync::Arc<T> {
    fn show(&self, id: NotificationId, n: &Notification) -> Result<(), NotifyError> {
        (**self).show(id, n)
    }
    fn withdraw(&self, id: NotificationId) {
        (**self).withdraw(id)
    }
    fn quiet(&self) -> QuietState {
        (**self).quiet()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Lang, NotificationKind as K};
    use std::sync::Arc;

    const CANARY: &str = "KANARIE-7f3a";

    fn notifier(sink: Arc<MemorySink>, cap: usize) -> Notifier<Arc<MemorySink>> {
        let t0 = Instant::now();
        Notifier::with_capacity(sink, NotificationSettings::default(), cap).with_clock(move || (t0, 12 * 60))
    }

    #[test]
    fn shows_records_and_withdraws() {
        let sink = Arc::new(MemorySink::default());
        let n = notifier(sink.clone(), 10);
        let out = n.notify(Notification::localized(K::Corrected { count: 3 }, Lang::Nl));
        let Outcome::Shown(id) = out else { panic!("{out:?}") };
        assert_eq!(sink.shown().len(), 1);
        n.withdraw(id);
        assert_eq!(*sink.withdrawn.lock().unwrap(), vec![id]);
        let h = n.history();
        assert_eq!(h.len(), 1);
        assert!(h[0].bannered && h[0].withdrawn);
    }

    #[test]
    fn canary_never_reaches_sink_or_history() {
        let sink = Arc::new(MemorySink::default());
        let n = notifier(sink.clone(), 10);
        n.notify(
            Notification::localized(
                K::TranscriptReady { title: Some("Weekstart".into()), minutes: 42 },
                Lang::Nl,
            )
            .with_text(CANARY),
        );
        sink.set_quiet(QuietState::Quiet);
        n.notify(Notification::localized(K::SyncDone { count: 1 }, Lang::Nl).with_text(CANARY));
        for (_, s) in sink.shown() {
            assert!(!format!("{} {} {:?}", s.title, s.body, s.text).contains(CANARY));
        }
        for e in n.history() {
            let s = &e.notification;
            assert!(!format!("{} {} {:?}", s.title, s.body, s.text).contains(CANARY));
        }
        assert_eq!(n.history().len(), 2);
    }

    #[test]
    fn quiet_goes_to_history_only() {
        let sink = Arc::new(MemorySink::default());
        sink.set_quiet(QuietState::Quiet);
        let n = notifier(sink.clone(), 10);
        let out = n.notify(Notification::localized(K::SyncDone { count: 2 }, Lang::En));
        assert!(matches!(out, Outcome::Recorded(_, DropReason::Quiet)));
        assert!(sink.shown().is_empty());
        assert_eq!(n.history().len(), 1);
        assert!(!n.history()[0].bannered);
    }

    #[test]
    fn sink_failure_falls_back_to_history() {
        let sink = Arc::new(MemorySink::default());
        sink.fail.store(true, std::sync::atomic::Ordering::Relaxed);
        let n = notifier(sink.clone(), 10);
        let out = n.notify(Notification::localized(K::Error { code: "E_X".into() }, Lang::En));
        assert!(matches!(out, Outcome::Recorded(_, DropReason::SinkFailed)));
        assert_eq!(n.history().len(), 1);
    }

    #[test]
    fn history_is_a_ring_buffer() {
        let sink = Arc::new(MemorySink::default());
        let n = notifier(sink, 3);
        for i in 0..5 {
            n.notify(Notification::localized(K::Error { code: format!("E_{i}") }, Lang::En));
        }
        let h = n.history();
        assert_eq!(h.len(), 3);
        assert_eq!(h[0].notification.kind, K::Error { code: "E_4".into() });
        assert_eq!(h[2].notification.kind, K::Error { code: "E_2".into() });
    }

    #[test]
    fn rate_limit_through_notifier() {
        let sink = Arc::new(MemorySink::default());
        let n = notifier(sink.clone(), 50);
        for i in 0..8 {
            n.notify(Notification::localized(K::Corrected { count: i + 1 }, Lang::En));
        }
        assert_eq!(sink.shown().len(), 5);
        assert_eq!(n.history().len(), 8);
    }
}
