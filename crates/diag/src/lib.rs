//! dint-diag: logging, redaction, diagnostic bundle and crash reports.
//!
//! * [`init`] installs the global `tracing` subscriber: daily rolling files in
//!   `<data>/logs/` (retention by count and total size) plus stderr, with an
//!   env filter (`DINT_LOG` / `RUST_LOG`, default `info,dint=debug`). Every
//!   line written to the file passes through [`redact_text`].
//! * [`Sensitive<T>`] hides values in `Debug`/`Display`/`Serialize`.
//! * [`DiagnosticBundle`] collects redacted logs, the system profile, settings
//!   without secrets and crash reports into a zip, with a preview first.
//! * [`install_panic_hook`] writes a redacted crash report to `logs/crashes/`.
//!
//! Never log transcript text, dictation text, field text, prompts, API keys or
//! tokens. Lengths, counts, durations and ids are fine.

mod bundle;
mod crash;
mod logging;
mod redact;
mod sensitive;

pub use bundle::{BundleDirs, BundleEntry, BundleOptions, DiagnosticBundle};
pub use crash::{CRASH_DIR, crash_reports, install_panic_hook, write_crash_report};
pub use logging::{DiagGuard, LogConfig, enforce_retention, init};
pub use redact::{REDACTED, redact_home, redact_settings, redact_text};
pub use sensitive::{RedactedLen, Sensitive};

#[derive(Debug, thiserror::Error)]
pub enum DiagError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("zip error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T, E = DiagError> = std::result::Result<T, E>;
