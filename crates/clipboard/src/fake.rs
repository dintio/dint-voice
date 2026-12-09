//! In-memory clipboard for tests, with hooks to simulate the user and failures.

use std::sync::{Arc, Mutex, MutexGuard};

use crate::{ClipItem, ClipboardBackend, ClipboardError, Result, Snapshot, formats};

/// Backend operation that [`FakeClipboard::fail_next`] can make fail once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FakeOp {
    /// [`ClipboardBackend::read_all`]
    Read,
    /// [`ClipboardBackend::write_text`]
    Write,
    /// [`ClipboardBackend::restore`]
    Restore,
    /// [`ClipboardBackend::change_count`]
    ChangeCount,
}

#[derive(Default)]
struct State {
    items: Vec<ClipItem>,
    change_count: u64,
    writes: usize,
    last_write_transient: Option<bool>,
    fail: Vec<FakeOp>,
}

/// Shared in-memory clipboard. Clones share the same state, so a test can keep
/// one handle while the service owns another.
#[derive(Clone, Default)]
pub struct FakeClipboard {
    state: Arc<Mutex<State>>,
}

impl std::fmt::Debug for FakeClipboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("FakeClipboard").field(&self.contents()).finish()
    }
}

impl FakeClipboard {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn check(state: &mut State, op: FakeOp) -> Result<()> {
        if let Some(pos) = state.fail.iter().position(|f| *f == op) {
            state.fail.remove(pos);
            return Err(ClipboardError::Backend(format!("injected {op:?} failure")));
        }
        Ok(())
    }

    /// Simulate another app replacing the clipboard with `items`.
    pub fn user_set(&self, items: Vec<ClipItem>) {
        let mut s = self.lock();
        s.items = items;
        s.change_count += 1;
    }

    /// Simulate the user copying plain text in another app.
    pub fn user_copy_text(&self, text: &str) {
        self.user_set(vec![ClipItem::single(formats::TEXT, text)]);
    }

    /// Make the next call of `op` fail once.
    pub fn fail_next(&self, op: FakeOp) {
        self.lock().fail.push(op);
    }

    /// Current contents (without consuming injected failures).
    pub fn contents(&self) -> Snapshot {
        let s = self.lock();
        Snapshot { items: s.items.clone(), change_count: s.change_count }
    }

    /// Current text, if any.
    pub fn text(&self) -> Option<String> {
        self.contents().text()
    }

    /// Number of successful `write_text` + `restore` calls.
    pub fn writes(&self) -> usize {
        self.lock().writes
    }

    /// `transient` flag of the most recent `write_text`.
    pub fn last_write_transient(&self) -> Option<bool> {
        self.lock().last_write_transient
    }
}

impl ClipboardBackend for FakeClipboard {
    fn name(&self) -> &'static str {
        "fake"
    }

    fn read_all(&self) -> Result<Snapshot> {
        let mut s = self.lock();
        Self::check(&mut s, FakeOp::Read)?;
        Ok(Snapshot { items: s.items.clone(), change_count: s.change_count })
    }

    fn write_text(&self, text: &str, transient: bool) -> Result<u64> {
        let mut s = self.lock();
        Self::check(&mut s, FakeOp::Write)?;
        let mut item = ClipItem::single(formats::TEXT, text);
        if transient {
            for marker in formats::TRANSIENT_MARKERS {
                item = item.with(marker, Vec::new());
            }
        }
        s.items = vec![item];
        s.change_count += 1;
        s.writes += 1;
        s.last_write_transient = Some(transient);
        Ok(s.change_count)
    }

    fn restore(&self, snapshot: &Snapshot) -> Result<u64> {
        let mut s = self.lock();
        Self::check(&mut s, FakeOp::Restore)?;
        s.items = snapshot.items.clone();
        s.change_count += 1;
        s.writes += 1;
        Ok(s.change_count)
    }

    fn change_count(&self) -> Result<u64> {
        let mut s = self.lock();
        Self::check(&mut s, FakeOp::ChangeCount)?;
        Ok(s.change_count)
    }
}
