//! One active recording per data directory: an exclusive `fs4` lock on
//! `<datamap>/run/recording.lock`. The OS drops the lock when the process
//! dies, so a crash never leaves a stale lock behind.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use fs4::FileExt;
use serde::{Deserialize, Serialize};

use crate::error::{CaptureError, CaptureResult};

/// Who holds the lock (written into the lock file for diagnostics and for
/// "already recording since 14:02" messages).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockHolder {
    pub pid: u32,
    pub recording_id: String,
    #[serde(default)]
    pub request_id: Option<String>,
    pub started_at_ms: i64,
}

/// Held for the lifetime of a recording session. Dropping it releases the lock.
#[derive(Debug)]
pub struct RecordingLock {
    file: File,
    path: PathBuf,
    holder: LockHolder,
}

impl RecordingLock {
    /// Take the lock or fail with [`CaptureError::AlreadyRecording`] (with
    /// the current holder when readable).
    pub fn acquire(path: impl Into<PathBuf>, holder: LockHolder) -> CaptureResult<Self> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path)?;
        match FileExt::try_lock(&file) {
            Ok(()) => {}
            Err(fs4::TryLockError::WouldBlock) => {
                let mut s = String::new();
                let _ = file.read_to_string(&mut s);
                let current: Option<LockHolder> = serde_json::from_str(&s).ok();
                return Err(CaptureError::AlreadyRecording {
                    holder: current.map(|h| format!("recording {} in pid {}", h.recording_id, h.pid)),
                });
            }
            Err(fs4::TryLockError::Error(e)) => return Err(e.into()),
        }
        file.set_len(0)?;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&serde_json::to_vec(&holder)?)?;
        file.sync_data()?;
        Ok(Self { file, path, holder })
    }

    /// Read the holder of a lock file without taking it (`None` when free or unreadable).
    pub fn current_holder(path: &Path) -> Option<LockHolder> {
        let file = File::open(path).ok()?;
        match FileExt::try_lock_shared(&file) {
            Ok(()) => {
                let _ = FileExt::unlock(&file);
                None
            }
            Err(_) => serde_json::from_slice(&std::fs::read(path).ok()?).ok(),
        }
    }

    pub fn holder(&self) -> &LockHolder {
        &self.holder
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn release(self) {}
}

impl Drop for RecordingLock {
    fn drop(&mut self) {
        let _ = self.file.set_len(0);
        let _ = FileExt::unlock(&self.file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn holder(id: &str) -> LockHolder {
        LockHolder { pid: std::process::id(), recording_id: id.into(), request_id: None, started_at_ms: 1 }
    }

    #[test]
    fn second_acquire_fails_until_released() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run/recording.lock");
        assert_eq!(RecordingLock::current_holder(&path), None);
        let a = RecordingLock::acquire(&path, holder("a")).unwrap();
        let err = RecordingLock::acquire(&path, holder("b")).unwrap_err();
        assert!(
            matches!(&err, CaptureError::AlreadyRecording { holder: Some(h) } if h.contains("recording a"))
        );
        assert_eq!(err.code(), "E_ALREADY_RECORDING");
        assert_eq!(RecordingLock::current_holder(&path).unwrap().recording_id, "a");
        a.release();
        assert_eq!(RecordingLock::current_holder(&path), None);
        let b = RecordingLock::acquire(&path, holder("b")).unwrap();
        assert_eq!(b.holder().recording_id, "b");
    }

    #[test]
    fn concurrent_acquires_yield_exactly_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recording.lock");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(16));
        let handles: Vec<_> = (0..16)
            .map(|i| {
                let path = path.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    let r = RecordingLock::acquire(&path, holder(&i.to_string()));
                    // Hold briefly so the others see it.
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    r.is_ok()
                })
            })
            .collect();
        let ok = handles.into_iter().filter(|_| true).map(|h| h.join().unwrap()).filter(|&b| b).count();
        assert_eq!(ok, 1);
    }
}
