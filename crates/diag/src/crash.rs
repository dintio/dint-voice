//! Panic hook writing redacted crash reports to `logs/crashes/`.
//!
//! Native crashes (minidumps via `crash-handler`) and opt-in Sentry upload are
//! not implemented yet; this covers Rust panics.

use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::{redact_home, redact_text};

/// Subdirectory of the logs dir.
pub const CRASH_DIR: &str = "crashes";

#[derive(Debug, Serialize)]
struct CrashReport<'a> {
    kind: &'a str,
    app_version: &'a str,
    at: String,
    thread: String,
    location: Option<String>,
    /// Redacted panic message.
    message: String,
    os: &'static str,
    arch: &'static str,
}

/// Writes a crash report file and returns its path.
pub fn write_crash_report(
    logs_dir: &Path,
    app_version: &str,
    thread: &str,
    location: Option<String>,
    message: &str,
) -> std::io::Result<PathBuf> {
    let dir = logs_dir.join(CRASH_DIR);
    std::fs::create_dir_all(&dir)?;
    let now = time::OffsetDateTime::now_utc();
    let stamp = format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}-{:09}",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second(),
        now.nanosecond()
    );
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from);
    let report = CrashReport {
        kind: "panic",
        app_version,
        at: now.format(&time::format_description::well_known::Rfc3339).unwrap_or_default(),
        thread: thread.to_string(),
        location: location.map(|l| redact_home(&l, home.as_deref())),
        message: redact_home(&redact_text(message), home.as_deref()),
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
    };
    let path = dir.join(format!("panic-{stamp}.json"));
    std::fs::write(&path, serde_json::to_vec_pretty(&report).map_err(std::io::Error::other)?)?;
    Ok(path)
}

fn payload_message(info: &PanicHookInfo<'_>) -> String {
    if let Some(s) = info.payload().downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "<non-string panic payload>".to_string()
    }
}

/// Installs a panic hook that logs location + thread (message redacted) and
/// writes a crash report to `<logs_dir>/crashes/`. The previous hook still runs.
pub fn install_panic_hook(logs_dir: PathBuf, app_version: &'static str) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current().name().unwrap_or("<unnamed>").to_string();
        let location = info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
        let message = payload_message(info);
        let redacted = redact_text(&message);
        tracing::error!(thread = %thread, location = location.as_deref().unwrap_or("?"), "panic: {redacted}");
        match write_crash_report(&logs_dir, app_version, &thread, location, &message) {
            Ok(p) => tracing::error!(report = %p.display(), "crash report written"),
            Err(e) => eprintln!("dint-diag: failed to write crash report: {e}"),
        }
        previous(info);
    }));
}

/// Crash report files, newest first (for "Dint Voice stopped unexpectedly").
pub fn crash_reports(logs_dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(logs_dir.join(CRASH_DIR)) else { return Vec::new() };
    let mut v: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_file()).collect();
    v.sort();
    v.reverse();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panic_hook_writes_redacted_report() {
        let dir = tempfile::tempdir().unwrap();
        install_panic_hook(dir.path().to_path_buf(), "0.1.0-test");
        let r = std::thread::Builder::new()
            .name("crashy".into())
            .spawn(|| {
                let token = "Bearer secret-token-123";
                panic!("request failed: {token} for me@example.com");
            })
            .unwrap()
            .join();
        assert!(r.is_err());
        let _ = std::panic::take_hook();
        let reports = crash_reports(dir.path());
        assert_eq!(reports.len(), 1);
        let text = std::fs::read_to_string(&reports[0]).unwrap();
        assert!(text.contains("\"thread\": \"crashy\""), "{text}");
        assert!(text.contains("crash.rs"));
        assert!(text.contains("request failed"));
        assert!(!text.contains("secret-token-123"));
        assert!(!text.contains("me@example.com"));
    }
}
