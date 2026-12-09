//! Sleep/wake notifications and "keep the machine awake while recording".
//!
//! - [`PowerEvents`]: the adapter (or a platform backend) delivers
//!   [`PowerEvent`]s to subscribers; recording code finalises audio on
//!   `WillSleep` and recovers devices on `DidWake`. [`FakePowerEvents`] lets
//!   tests emit events by hand.
//! - [`KeepAwake`]: reference-counted assertion that prevents idle sleep while
//!   a meeting or long dictation records. [`FakeKeepAwake`] counts holders;
//!   [`CaffeinateKeepAwake`] uses `caffeinate` on macOS and `systemd-inhibit`
//!   on Linux (returns `Unsupported` elsewhere).

use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, Weak};

use serde::{Deserialize, Serialize};

use crate::{Result, ShellError};

/// A power-state change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerEvent {
    /// The system is about to sleep.
    WillSleep,
    /// The system woke up.
    DidWake,
    /// The screen locked (user away).
    ScreenLocked,
    /// The screen unlocked.
    ScreenUnlocked,
}

/// Callback for power events.
pub type PowerListener = Arc<dyn Fn(PowerEvent) + Send + Sync>;

/// Handle returned by [`PowerEvents::subscribe`]; dropping it unsubscribes.
pub struct PowerSubscription {
    _token: Arc<()>,
}

impl std::fmt::Debug for PowerSubscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PowerSubscription")
    }
}

/// Source of power events.
pub trait PowerEvents: Send + Sync {
    /// Registers `listener` until the returned subscription is dropped.
    fn subscribe(&self, listener: PowerListener) -> PowerSubscription;
}

/// Fan-out of power events to subscribers. Used by [`FakePowerEvents`] and by
/// adapters that receive the OS notifications themselves (e.g. Tauri's
/// `RunEvent` or `NSWorkspace` notifications) and forward them with [`emit`](Self::emit).
#[derive(Default)]
pub struct PowerEventHub {
    listeners: Mutex<Vec<(Weak<()>, PowerListener)>>,
}

impl std::fmt::Debug for PowerEventHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PowerEventHub").field("listeners", &self.listener_count()).finish()
    }
}

impl PowerEventHub {
    /// Delivers `event` to all live subscribers.
    pub fn emit(&self, event: PowerEvent) {
        let live: Vec<PowerListener> = {
            let mut l = self.listeners.lock().unwrap_or_else(|e| e.into_inner());
            l.retain(|(t, _)| t.strong_count() > 0);
            l.iter().map(|(_, f)| f.clone()).collect()
        };
        // Call outside the lock so listeners may subscribe/unsubscribe.
        for f in live {
            f(event);
        }
    }

    /// Number of live subscribers.
    pub fn listener_count(&self) -> usize {
        self.listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(t, _)| t.strong_count() > 0)
            .count()
    }
}

impl PowerEvents for PowerEventHub {
    fn subscribe(&self, listener: PowerListener) -> PowerSubscription {
        let token = Arc::new(());
        self.listeners.lock().unwrap_or_else(|e| e.into_inner()).push((Arc::downgrade(&token), listener));
        PowerSubscription { _token: token }
    }
}

/// Test source of power events: call [`emit`](PowerEventHub::emit) by hand.
pub type FakePowerEvents = PowerEventHub;

/// Prevents idle sleep while held.
pub trait KeepAwake: Send + Sync {
    /// Acquires an assertion with a human-readable reason. Sleep is allowed
    /// again once every returned guard is dropped.
    fn acquire(&self, reason: &str) -> Result<KeepAwakeGuard>;
    /// True while at least one guard is alive.
    fn is_active(&self) -> bool;
}

/// Releases its keep-awake assertion on drop.
pub struct KeepAwakeGuard {
    release: Option<Box<dyn FnOnce() + Send>>,
}

impl std::fmt::Debug for KeepAwakeGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeepAwakeGuard")
    }
}

impl KeepAwakeGuard {
    /// Creates a guard that runs `release` on drop.
    pub fn new(release: impl FnOnce() + Send + 'static) -> Self {
        Self { release: Some(Box::new(release)) }
    }
}

impl Drop for KeepAwakeGuard {
    fn drop(&mut self) {
        if let Some(r) = self.release.take() {
            r();
        }
    }
}

/// Counting [`KeepAwake`] for tests.
#[derive(Debug, Default, Clone)]
pub struct FakeKeepAwake {
    reasons: Arc<Mutex<Vec<(u64, String)>>>,
    next: Arc<Mutex<u64>>,
}

impl FakeKeepAwake {
    /// Reasons of currently held guards.
    pub fn reasons(&self) -> Vec<String> {
        self.reasons.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(_, r)| r.clone()).collect()
    }
}

impl KeepAwake for FakeKeepAwake {
    fn acquire(&self, reason: &str) -> Result<KeepAwakeGuard> {
        let id = {
            let mut n = self.next.lock().unwrap_or_else(|e| e.into_inner());
            *n += 1;
            *n
        };
        self.reasons.lock().unwrap_or_else(|e| e.into_inner()).push((id, reason.to_string()));
        let reasons = self.reasons.clone();
        Ok(KeepAwakeGuard::new(move || {
            reasons.lock().unwrap_or_else(|e| e.into_inner()).retain(|(i, _)| *i != id);
        }))
    }

    fn is_active(&self) -> bool {
        !self.reasons().is_empty()
    }
}

/// Keep-awake via a helper process: `caffeinate -i -w <pid>` on macOS,
/// `systemd-inhibit --what=idle:sleep ... sleep infinity` on Linux.
///
/// One helper runs while any guard is held; it is killed when the last guard
/// drops. `caffeinate -w` also exits by itself if this process dies.
#[derive(Debug, Default, Clone)]
pub struct CaffeinateKeepAwake {
    inner: Arc<Mutex<CaffeinateState>>,
}

#[derive(Debug, Default)]
struct CaffeinateState {
    holders: usize,
    child: Option<Child>,
}

impl CaffeinateKeepAwake {
    /// Creates the backend.
    pub fn new() -> Self {
        Self::default()
    }

    /// Program and arguments for the current platform, if supported.
    pub fn helper_command(reason: &str) -> Option<(String, Vec<String>)> {
        if cfg!(target_os = "macos") {
            Some((
                "/usr/bin/caffeinate".into(),
                vec!["-i".into(), "-w".into(), std::process::id().to_string()],
            ))
        } else if cfg!(target_os = "linux") {
            Some((
                "systemd-inhibit".into(),
                vec![
                    "--what=idle:sleep".into(),
                    "--who=Dint Voice".into(),
                    format!("--why={reason}"),
                    "--mode=block".into(),
                    "sleep".into(),
                    "infinity".into(),
                ],
            ))
        } else {
            None
        }
    }

    fn release(inner: &Arc<Mutex<CaffeinateState>>) {
        let mut st = inner.lock().unwrap_or_else(|e| e.into_inner());
        st.holders = st.holders.saturating_sub(1);
        if st.holders == 0
            && let Some(mut child) = st.child.take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl KeepAwake for CaffeinateKeepAwake {
    fn acquire(&self, reason: &str) -> Result<KeepAwakeGuard> {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.child.is_none() {
            let (program, args) =
                Self::helper_command(reason).ok_or(ShellError::Unsupported("keep awake"))?;
            let child = Command::new(&program)
                .args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| ShellError::Command { program, message: e.to_string() })?;
            st.child = Some(child);
        }
        st.holders += 1;
        drop(st);
        let inner = self.inner.clone();
        Ok(KeepAwakeGuard::new(move || Self::release(&inner)))
    }

    fn is_active(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).holders > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn hub_delivers_until_unsubscribed() {
        let hub = FakePowerEvents::default();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        let sub = hub.subscribe(Arc::new(move |e| s.lock().unwrap().push(e)));
        let count = Arc::new(AtomicUsize::new(0));
        let c = count.clone();
        let _sub2 = hub.subscribe(Arc::new(move |_| {
            c.fetch_add(1, Ordering::SeqCst);
        }));
        assert_eq!(hub.listener_count(), 2);
        hub.emit(PowerEvent::WillSleep);
        hub.emit(PowerEvent::DidWake);
        drop(sub);
        hub.emit(PowerEvent::ScreenLocked);
        assert_eq!(*seen.lock().unwrap(), [PowerEvent::WillSleep, PowerEvent::DidWake]);
        assert_eq!(count.load(Ordering::SeqCst), 3);
        assert_eq!(hub.listener_count(), 1);
    }

    #[test]
    fn listener_may_subscribe_during_emit() {
        let hub = Arc::new(FakePowerEvents::default());
        let h = hub.clone();
        let held = Arc::new(Mutex::new(Vec::new()));
        let hd = held.clone();
        let _s = hub.subscribe(Arc::new(move |_| {
            hd.lock().unwrap().push(h.subscribe(Arc::new(|_| {})));
        }));
        hub.emit(PowerEvent::DidWake);
        assert_eq!(hub.listener_count(), 2);
    }

    #[test]
    fn fake_keep_awake_counts_guards() {
        let k = FakeKeepAwake::default();
        assert!(!k.is_active());
        let a = k.acquire("meeting").unwrap();
        let b = k.acquire("dictation").unwrap();
        assert_eq!(k.reasons(), ["meeting", "dictation"]);
        drop(a);
        assert_eq!(k.reasons(), ["dictation"]);
        assert!(k.is_active());
        drop(b);
        assert!(!k.is_active());
    }

    #[test]
    fn helper_command_per_platform() {
        let cmd = CaffeinateKeepAwake::helper_command("Meeting");
        if cfg!(target_os = "macos") {
            let (p, args) = cmd.unwrap();
            assert_eq!(p, "/usr/bin/caffeinate");
            assert_eq!(args[..2], ["-i", "-w"]);
        } else if cfg!(target_os = "linux") {
            assert!(cmd.unwrap().1.contains(&"--why=Meeting".to_string()));
        } else {
            assert!(cmd.is_none());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn caffeinate_starts_and_stops() {
        let k = CaffeinateKeepAwake::new();
        let a = k.acquire("test").unwrap();
        let b = k.acquire("test2").unwrap();
        assert!(k.is_active());
        drop(a);
        assert!(k.is_active());
        drop(b);
        assert!(!k.is_active());
        assert!(k.inner.lock().unwrap().child.is_none());
    }
}
