//! Disk space guard: preflight estimate, periodic checks and the safe-stop
//! threshold. Free space comes from an injectable function so tests can
//! simulate a filling disk.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Returns the bytes available to this user on the volume holding `path`.
pub type FreeSpaceFn = Arc<dyn Fn(&Path) -> io::Result<u64> + Send + Sync>;

/// Free space via `fs4::available_space`.
pub fn system_free_space() -> FreeSpaceFn {
    Arc::new(|p: &Path| fs4::available_space(p))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskGuardConfig {
    /// Stop safely below this many bytes (200 MB audio, 500 MB video).
    pub min_free_bytes: u64,
    /// Also keep at least this much recording time in reserve (video: 2 min).
    pub min_free_time: Duration,
    /// Warn when less than this much recording time is left.
    pub warn_below: Duration,
    /// How often to check while recording (60 s audio, 30 s video).
    pub check_every: Duration,
    /// Planned duration for the preflight estimate.
    pub planned: Duration,
}

impl DiskGuardConfig {
    pub fn audio() -> Self {
        Self {
            min_free_bytes: 200 * 1024 * 1024,
            min_free_time: Duration::ZERO,
            warn_below: Duration::from_secs(30 * 60),
            check_every: Duration::from_secs(60),
            planned: Duration::from_secs(2 * 3600),
        }
    }

    pub fn video() -> Self {
        Self {
            min_free_bytes: 500 * 1024 * 1024,
            min_free_time: Duration::from_secs(120),
            check_every: Duration::from_secs(30),
            ..Self::audio()
        }
    }
}

impl Default for DiskGuardConfig {
    fn default() -> Self {
        Self::audio()
    }
}

/// Outcome of a disk check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskStatus {
    Ok {
        free_bytes: u64,
        remaining: Option<Duration>,
    },
    /// Less than `warn_below` left.
    Low {
        free_bytes: u64,
        remaining: Duration,
    },
    /// Below the safe-stop threshold: finalize now.
    Stop {
        free_bytes: u64,
        needed_bytes: u64,
    },
}

pub struct DiskGuard {
    dir: PathBuf,
    cfg: DiskGuardConfig,
    free: FreeSpaceFn,
    last_check_ns: Option<u64>,
}

impl DiskGuard {
    pub fn new(dir: impl Into<PathBuf>, cfg: DiskGuardConfig, free: FreeSpaceFn) -> Self {
        Self { dir: dir.into(), cfg, free, last_check_ns: None }
    }

    pub fn config(&self) -> &DiskGuardConfig {
        &self.cfg
    }

    /// Bytes below which recording must stop, for a given write rate.
    pub fn stop_threshold(&self, bytes_per_sec: u64) -> u64 {
        let time = (bytes_per_sec as u128 * self.cfg.min_free_time.as_millis() / 1000) as u64;
        self.cfg.min_free_bytes.max(time)
    }

    /// Check now, for a recording writing `bytes_per_sec`.
    pub fn check(&self, bytes_per_sec: u64) -> io::Result<DiskStatus> {
        let free = (self.free)(&self.dir)?;
        let needed = self.stop_threshold(bytes_per_sec);
        if free < needed {
            return Ok(DiskStatus::Stop { free_bytes: free, needed_bytes: needed });
        }
        if bytes_per_sec == 0 {
            return Ok(DiskStatus::Ok { free_bytes: free, remaining: None });
        }
        let remaining = Duration::from_secs((free - needed) / bytes_per_sec);
        if remaining < self.cfg.warn_below {
            Ok(DiskStatus::Low { free_bytes: free, remaining })
        } else {
            Ok(DiskStatus::Ok { free_bytes: free, remaining: Some(remaining) })
        }
    }

    /// Check only if `check_every` passed since the last check (clock time in ns).
    pub fn poll(&mut self, now_ns: u64, bytes_per_sec: u64) -> Option<io::Result<DiskStatus>> {
        let due = match self.last_check_ns {
            None => true,
            Some(last) => now_ns.saturating_sub(last) >= self.cfg.check_every.as_nanos() as u64,
        };
        if !due {
            return None;
        }
        self.last_check_ns = Some(now_ns);
        Some(self.check(bytes_per_sec))
    }

    /// Preflight: how long can we record? `Err`-free; `Stop` means "don't start".
    pub fn preflight(&self, bytes_per_sec: u64) -> io::Result<Preflight> {
        let status = self.check(bytes_per_sec)?;
        let enough_for_planned = match status {
            DiskStatus::Stop { .. } => false,
            DiskStatus::Ok { remaining: None, .. } => true,
            DiskStatus::Ok { remaining: Some(r), .. } | DiskStatus::Low { remaining: r, .. } => {
                r >= self.cfg.planned
            }
        };
        Ok(Preflight { status, enough_for_planned })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preflight {
    pub status: DiskStatus,
    /// Room for the planned duration (default 2 h).
    pub enough_for_planned: bool,
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    const MB: u64 = 1024 * 1024;

    fn fake(free: Arc<AtomicU64>) -> FreeSpaceFn {
        Arc::new(move |_| Ok(free.load(Ordering::SeqCst)))
    }

    #[test]
    fn thresholds_for_audio() {
        let free = Arc::new(AtomicU64::new(10_000 * MB));
        let g = DiskGuard::new("/x", DiskGuardConfig::audio(), fake(free.clone()));
        let rate = 64_000; // 16 kHz f32
        assert!(matches!(g.check(rate).unwrap(), DiskStatus::Ok { .. }));
        free.store(200 * MB + rate * 60 * 10, Ordering::SeqCst); // 10 min left
        assert!(
            matches!(g.check(rate).unwrap(), DiskStatus::Low { remaining, .. } if remaining == Duration::from_secs(600))
        );
        free.store(199 * MB, Ordering::SeqCst);
        assert!(
            matches!(g.check(rate).unwrap(), DiskStatus::Stop { needed_bytes, .. } if needed_bytes == 200 * MB)
        );
    }

    #[test]
    fn video_threshold_uses_two_minutes_when_larger() {
        let g = DiskGuard::new("/x", DiskGuardConfig::video(), fake(Arc::new(AtomicU64::new(0))));
        assert_eq!(g.stop_threshold(500_000), 500 * MB);
        assert_eq!(g.stop_threshold(10 * MB), 1200 * MB);
    }

    #[test]
    fn poll_respects_interval_and_preflight() {
        let free = Arc::new(AtomicU64::new(1000 * MB));
        let mut g = DiskGuard::new("/x", DiskGuardConfig::audio(), fake(free));
        assert!(g.poll(0, 1).is_some());
        assert!(g.poll(59_000_000_000, 1).is_none());
        assert!(g.poll(60_000_000_000, 1).is_some());
        // 800 MB headroom at 64 kB/s ≈ 3.6 h > 2 h.
        assert!(g.preflight(64_000).unwrap().enough_for_planned);
        assert!(!g.preflight(1_000_000).unwrap().enough_for_planned);
    }

    #[test]
    fn real_free_space_works() {
        let dir = tempfile::tempdir().unwrap();
        assert!(system_free_space()(dir.path()).unwrap() > 0);
    }

    #[test]
    fn errors_propagate() {
        let g = DiskGuard::new(
            "/x",
            DiskGuardConfig::audio(),
            Arc::new(|_: &Path| Err(io::Error::other("gone"))),
        );
        assert!(g.check(1).is_err());
    }
}
