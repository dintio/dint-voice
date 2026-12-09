//! Subscriber setup: rolling redacted log files + stderr.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use tracing::Dispatch;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;

use crate::redact_text;

/// Logging configuration.
#[derive(Debug, Clone)]
pub struct LogConfig {
    /// File name prefix: `<prefix>.YYYY-MM-DD.log` (`dint-voice`, `engine-worker`, `cliproxy`).
    pub file_prefix: String,
    /// Filter used when neither `DINT_LOG` nor `RUST_LOG` is set (`diagnostics.log_level`).
    pub default_filter: String,
    /// Keep at most this many log files for this prefix.
    pub max_files: usize,
    /// Delete the oldest files when all files of this prefix exceed this size.
    pub max_total_bytes: u64,
    /// Also log to stderr (development, CLI `-v`).
    pub stderr: bool,
    /// ANSI colours on stderr.
    pub ansi: bool,
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            file_prefix: "dint-voice".into(),
            default_filter: "info,dint=debug".into(),
            max_files: 7,
            max_total_bytes: 50 * 1024 * 1024,
            stderr: cfg!(debug_assertions),
            ansi: cfg!(debug_assertions),
        }
    }
}

impl LogConfig {
    /// Filter from `DINT_LOG`, then `RUST_LOG`, then `default_filter`.
    pub fn env_filter(&self) -> EnvFilter {
        for var in ["DINT_LOG", "RUST_LOG"] {
            if let Ok(v) = std::env::var(var)
                && !v.trim().is_empty()
                && let Ok(f) = EnvFilter::try_new(&v)
            {
                return f;
            }
        }
        EnvFilter::try_new(&self.default_filter).unwrap_or_else(|_| EnvFilter::new("info"))
    }
}

/// Keeps the background log writer alive; flushes on drop. Hold it for the
/// lifetime of the process (`let _guard = dint_diag::init(...)`).
#[must_use = "dropping the guard stops file logging"]
pub struct DiagGuard {
    _worker: Option<WorkerGuard>,
    log_dir: Option<PathBuf>,
    /// Why file logging is disabled, if it is.
    pub file_error: Option<String>,
}

impl DiagGuard {
    /// Directory files are written to, if file logging works.
    pub fn log_dir(&self) -> Option<&Path> {
        self.log_dir.as_deref()
    }
}

/// Writer that redacts every chunk (one formatted event per write) before
/// passing it on.
struct RedactingWriter<W>(W);

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let text = String::from_utf8_lossy(buf);
        self.0.write_all(redact_text(&text).as_bytes())?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// Builds the subscriber without installing it (tests, scoped use).
pub fn build(logs_dir: &Path, cfg: &LogConfig) -> (Dispatch, DiagGuard) {
    let (file_layer, worker, file_error) = match open_appender(logs_dir, cfg) {
        Ok(appender) => {
            let (nb, worker) = tracing_appender::non_blocking(RedactingWriter(appender));
            let layer = tracing_subscriber::fmt::layer().with_ansi(false).with_writer(nb);
            (Some(layer), Some(worker), None)
        }
        Err(e) => (None, None, Some(e.to_string())),
    };
    // If files fail we always keep stderr, so logs go somewhere.
    let stderr_layer = (cfg.stderr || file_error.is_some()).then(|| {
        tracing_subscriber::fmt::layer().with_ansi(cfg.ansi).with_writer(|| RedactingWriter(io::stderr()))
    });
    let subscriber =
        tracing_subscriber::registry().with(cfg.env_filter()).with(file_layer).with(stderr_layer);
    let guard = DiagGuard {
        _worker: worker,
        log_dir: file_error.is_none().then(|| logs_dir.to_path_buf()),
        file_error,
    };
    (Dispatch::new(subscriber), guard)
}

/// Installs the global subscriber (replaces `tracing_subscriber::fmt().init()`).
/// Never fails: if `logs_dir` is not writable it
/// logs to stderr only. A second call keeps the first subscriber.
pub fn init(logs_dir: &Path, cfg: LogConfig) -> DiagGuard {
    let (dispatch, guard) = build(logs_dir, &cfg);
    if tracing::dispatcher::set_global_default(dispatch).is_ok()
        && let Some(e) = &guard.file_error
    {
        tracing::warn!(error = %redact_text(e), "file logging disabled; logging to stderr only");
    }
    guard
}

fn open_appender(logs_dir: &Path, cfg: &LogConfig) -> io::Result<RollingFileAppender> {
    std::fs::create_dir_all(logs_dir)?;
    // Enforce size/count retention before opening today's file.
    if let Err(e) = enforce_retention(logs_dir, &cfg.file_prefix, cfg.max_files, cfg.max_total_bytes) {
        eprintln!("dint-diag: log retention failed: {e}");
    }
    RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(&cfg.file_prefix)
        .filename_suffix("log")
        .max_log_files(cfg.max_files.max(1))
        .build(logs_dir)
        .map_err(io::Error::other)
}

/// Log files of `prefix` in `dir` (`<prefix>.YYYY-MM-DD.log`), oldest first.
pub(crate) fn log_files(dir: &Path, prefix: &str) -> io::Result<Vec<(PathBuf, u64)>> {
    let mut files: Vec<(String, PathBuf, u64)> = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(rest) = name.strip_prefix(prefix).and_then(|r| r.strip_prefix('.')) else { continue };
        let Some(date) = rest.strip_suffix(".log") else { continue };
        if date.len() != 10 || !date.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
            continue;
        }
        let meta = entry.metadata()?;
        if meta.is_file() {
            files.push((date.to_string(), entry.path(), meta.len()));
        }
    }
    files.sort();
    Ok(files.into_iter().map(|(_, p, l)| (p, l)).collect())
}

/// Deletes the oldest `<prefix>.*.log` files until at most `max_files`
/// remain and their total size is at most `max_total_bytes` (the newest file
/// is always kept). Returns the deleted paths.
pub fn enforce_retention(
    dir: &Path,
    prefix: &str,
    max_files: usize,
    max_total_bytes: u64,
) -> io::Result<Vec<PathBuf>> {
    let files = log_files(dir, prefix)?;
    let mut total: u64 = files.iter().map(|(_, l)| *l).sum();
    let mut count = files.len();
    let mut deleted = Vec::new();
    for (path, len) in files {
        if count <= 1 || (count <= max_files && total <= max_total_bytes) {
            break;
        }
        std::fs::remove_file(&path)?;
        total -= len;
        count -= 1;
        deleted.push(path);
    }
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CANARY_KEY: &str = "sk-proj-KANARIEabcdefghijklmnop";

    #[test]
    fn retention_by_count_and_size() {
        let dir = tempfile::tempdir().unwrap();
        for day in 1..=10 {
            std::fs::write(dir.path().join(format!("dint-voice.2026-12-{day:02}.log")), vec![b'x'; 100])
                .unwrap();
        }
        std::fs::write(dir.path().join("engine-worker.2026-12-01.log"), b"x").unwrap();
        std::fs::write(dir.path().join("notes.txt"), b"x").unwrap();

        let deleted = enforce_retention(dir.path(), "dint-voice", 7, u64::MAX).unwrap();
        assert_eq!(deleted.len(), 3);
        let left = log_files(dir.path(), "dint-voice").unwrap();
        assert_eq!(left.len(), 7);
        assert!(left[0].0.ends_with("dint-voice.2026-12-04.log"));
        assert!(dir.path().join("engine-worker.2026-12-01.log").exists());
        assert!(dir.path().join("notes.txt").exists());

        // Size: 7 × 100 bytes > 350 → keep the newest 3.
        enforce_retention(dir.path(), "dint-voice", 7, 350).unwrap();
        let left = log_files(dir.path(), "dint-voice").unwrap();
        assert_eq!(left.len(), 3);
        assert!(left[2].0.ends_with("dint-voice.2026-12-10.log"));

        // Newest file is kept even if it alone is too big.
        enforce_retention(dir.path(), "dint-voice", 7, 10).unwrap();
        assert_eq!(log_files(dir.path(), "dint-voice").unwrap().len(), 1);
    }

    #[test]
    fn file_logs_are_redacted_and_filtered() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = LogConfig { stderr: false, default_filter: "info".into(), ..Default::default() };
        // SAFETY: tests in this crate don't otherwise read these vars concurrently.
        unsafe {
            std::env::remove_var("DINT_LOG");
            std::env::remove_var("RUST_LOG");
        }
        let (dispatch, guard) = build(dir.path(), &cfg);
        assert!(guard.file_error.is_none());
        tracing::dispatcher::with_default(&dispatch, || {
            tracing::info!(key = CANARY_KEY, "calling provider with Bearer abc.def.ghi for me@example.com");
            tracing::debug!("debug line hidden");
        });
        drop(dispatch);
        drop(guard);
        let files = log_files(dir.path(), "dint-voice").unwrap();
        assert_eq!(files.len(), 1);
        let text = std::fs::read_to_string(&files[0].0).unwrap();
        assert!(text.contains("calling provider"), "{text}");
        assert!(!text.contains("KANARIE"), "{text}");
        assert!(!text.contains("abc.def.ghi"));
        assert!(!text.contains("me@example.com"));
        assert!(!text.contains("debug line hidden"));
    }

    #[test]
    fn unwritable_logs_dir_falls_back_to_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("not-a-dir");
        std::fs::write(&file, b"x").unwrap();
        let (_d, guard) = build(&file, &LogConfig { stderr: false, ..Default::default() });
        assert!(guard.file_error.is_some());
        assert!(guard.log_dir().is_none());
    }
}
