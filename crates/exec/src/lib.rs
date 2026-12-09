//! dint-exec: the only place that starts external programs.
//!
//! * Only tools in a [`ToolRegistry`] (allowlist) can be started, by id.
//! * The SHA-256 of the binary is checked before every start (cached on
//!   path + mtime + size). A mismatch refuses the start with
//!   [`ExecError::ChecksumMismatch`] (`error.code = E_TOOL_CHECKSUM`).
//! * Never through a shell: program + `&[OsString]` arguments.
//! * Clean environment: `env_clear()` plus an allowlist ([`BASE_ENV_ALLOWLIST`])
//!   plus what the tool / caller explicitly sets.
//! * Children run in their own process group (Unix) and the whole group is
//!   killed on drop or timeout, so no sidecar keeps running.
//! * stderr lines go to `tracing` (target `dint_exec::child`, truncated to 4 KB).

mod child;
mod registry;

use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};

pub use child::{MAX_STDERR_LINE, ManagedChild, Output, SpawnOptions, Stdio};
pub use registry::{ApprovedTool, ToolId, ToolRegistry};

/// Environment variables passed through from the parent (when set).
pub const BASE_ENV_ALLOWLIST: &[&str] =
    &["PATH", "HOME", "USERPROFILE", "LANG", "TMPDIR", "TEMP", "TMP", "SystemRoot"];

/// Stable error code for checksum failures (logs, UI, notifications).
pub const E_TOOL_CHECKSUM: &str = "E_TOOL_CHECKSUM";

#[derive(Debug, thiserror::Error)]
pub enum ExecError {
    #[error("unknown tool `{0}` (not in the allowlist)")]
    UnknownTool(String),
    #[error("tool `{id}` checksum mismatch ({code}): expected {expected}, found {actual}", code = E_TOOL_CHECKSUM)]
    ChecksumMismatch { id: String, expected: String, actual: String },
    #[error("tool `{id}` path must be absolute: {path}")]
    RelativePath { id: String, path: PathBuf },
    #[error("tool `{id}`: env var `{var}` is not allowed")]
    EnvNotAllowed { id: String, var: String },
    #[error("tool `{id}` timed out")]
    TimedOut { id: String },
    #[error("not found on PATH: {0}")]
    NotFound(String),
    #[error("URL not allowed: {0}")]
    UrlNotAllowed(String),
    #[error("I/O error for `{id}`: {source}")]
    Io {
        id: String,
        #[source]
        source: std::io::Error,
    },
}

impl ExecError {
    /// Stable error code, when one exists.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::ChecksumMismatch { .. } => Some(E_TOOL_CHECKSUM),
            Self::UnknownTool(_) => Some("E_TOOL_UNKNOWN"),
            Self::TimedOut { .. } => Some("E_TOOL_TIMEOUT"),
            _ => None,
        }
    }
}

pub type Result<T, E = ExecError> = std::result::Result<T, E>;

/// Lower-case hex SHA-256 of a file (streamed).
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(to_hex(&h.finalize()))
}

pub(crate) fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0xf) as usize] as char);
    }
    s
}

/// Finds a program on `PATH` (e.g. `ffmpeg`), resolving symlinks. The result
/// still has to be approved (checksum recorded) before it can be spawned.
pub fn find_on_path(name: impl AsRef<OsStr>) -> Option<PathBuf> {
    let p = which::which(name).ok()?;
    Some(std::fs::canonicalize(&p).unwrap_or(p))
}

/// Builds an [`ApprovedTool`] for a program found on PATH, recording its
/// current checksum (call after the user approved path + version in the UI).
pub fn approve_from_path(id: impl Into<ToolId>, name: &str, version: Option<String>) -> Result<ApprovedTool> {
    let id = id.into();
    let path = find_on_path(name).ok_or_else(|| ExecError::NotFound(name.to_string()))?;
    let sha256 = sha256_file(&path).map_err(|source| ExecError::Io { id: id.0.clone(), source })?;
    Ok(ApprovedTool::new(id, path, sha256).with_version(version))
}

/// Makes a user-supplied path safe to pass as a positional argument: a path
/// starting with `-` would be read as an option, so it becomes `./-…`.
pub fn path_arg(path: &Path) -> OsString {
    let s = path.as_os_str();
    if s.as_encoded_bytes().first() == Some(&b'-') {
        // `./` on every platform (Windows accepts `/` too).
        let mut out = OsString::from("./");
        out.push(s);
        out
    } else {
        s.to_os_string()
    }
}

/// Checks a URL for `open_url`: only `https:` and loopback `http://127.0.0.1`.
/// Opening itself is done by the shell (`tauri-plugin-opener`) after this check.
pub fn check_open_url(url: &str) -> Result<()> {
    let lower = url.trim().to_ascii_lowercase();
    let ok = (lower.starts_with("https://") && lower.len() > "https://".len())
        || lower.starts_with("http://127.0.0.1:")
        || lower.starts_with("http://127.0.0.1/")
        || lower == "http://127.0.0.1";
    let no_ws = !url.chars().any(|c| c.is_whitespace() || c.is_control());
    if ok && no_ws { Ok(()) } else { Err(ExecError::UrlNotAllowed(url.to_string())) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_and_sha() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        std::fs::write(&p, b"abc").unwrap();
        assert_eq!(
            sha256_file(&p).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn path_arg_guards_dash() {
        assert_eq!(path_arg(Path::new("-y.m4a")), OsString::from("./-y.m4a"));
        assert_eq!(path_arg(Path::new("/tmp/a.m4a")), OsString::from("/tmp/a.m4a"));
        assert_eq!(path_arg(Path::new("; rm -rf ~ #.m4a")), OsString::from("; rm -rf ~ #.m4a"));
    }

    #[test]
    fn url_policy() {
        assert!(check_open_url("https://dint.io/login").is_ok());
        assert!(check_open_url("http://127.0.0.1:8317/callback").is_ok());
        assert!(check_open_url("http://example.com").is_err());
        assert!(check_open_url("file:///etc/passwd").is_err());
        assert!(check_open_url("javascript:alert(1)").is_err());
        assert!(check_open_url("https://a b").is_err());
        assert!(check_open_url("http://127.0.0.1.evil.com").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn finds_sh_on_path() {
        let p = find_on_path("sh").expect("sh on PATH");
        assert!(p.is_absolute());
        let t = approve_from_path("sh", "sh", None).unwrap();
        assert_eq!(t.sha256.len(), 64);
        assert!(find_on_path("definitely-not-a-real-binary-xyz").is_none());
    }
}
