//! Single-instance lock and the socket address derived from the data directory.
//!
//! ```text
//! <data>/run/              0700
//! <data>/run/instance.lock exclusive fs4 lock held by the primary for its whole lifetime
//! <data>/run/instance.sock Unix domain socket, 0600            (macOS / Linux)
//! \\.\pipe\io.dint.voice-<key>   named pipe, owner-only ACL     (Windows)
//! ```
//!
//! The lock decides who is primary; the socket is only the transport. A crash releases the
//! lock (the OS drops it with the process), so the next start takes the lock, removes the
//! stale socket file and binds again. The key is derived from the canonical data directory,
//! so an instance with `DINT_VOICE_DATA_DIR=/tmp/dv` coexists with the normal app.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use fs4::TryLockError;
#[cfg(unix)]
use interprocess::local_socket::{GenericFilePath, ToFsName};
#[cfg(not(unix))]
use interprocess::local_socket::{GenericNamespaced, ToNsName};
use interprocess::local_socket::{ListenerOptions, Name};

use crate::client::{IpcClient, IpcError};
use crate::server::IpcServer;

/// Name of the runtime directory inside the data directory.
pub const RUN_DIR: &str = "run";
/// Lock file name.
pub const LOCK_FILE: &str = "instance.lock";
/// Socket file name (Unix).
pub const SOCKET_FILE: &str = "instance.sock";
/// Prefix of the Windows pipe name and of the fallback socket file name.
pub const NAME_PREFIX: &str = "io.dint.voice-";

/// Longest Unix socket path we bind to; `sun_path` is 104 bytes on macOS, 108 on Linux.
#[cfg(unix)]
const MAX_SOCKET_PATH: usize = 100;
/// How often a contended lock is retried before concluding another instance owns it.
/// (A CLI probing the lock holds it shared for a few microseconds.)
const LOCK_RETRIES: u32 = 4;
const LOCK_RETRY_DELAY: Duration = Duration::from_millis(15);

/// Where the instance of one data directory lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    run_dir: PathBuf,
    key: String,
    #[cfg(unix)]
    socket_path: PathBuf,
}

impl Endpoint {
    /// Derives the endpoint for a data directory. Does not touch the file system except for
    /// canonicalising an existing directory.
    pub fn for_data_dir(data_dir: &Path) -> Self {
        let canonical = fs::canonicalize(data_dir).unwrap_or_else(|_| absolute(data_dir));
        let key = derive_key(&canonical);
        let run_dir = absolute(data_dir).join(RUN_DIR);
        #[cfg(unix)]
        let socket_path = {
            let preferred = run_dir.join(SOCKET_FILE);
            if preferred.as_os_str().len() <= MAX_SOCKET_PATH {
                preferred
            } else {
                // Very long data directories: fall back to a private directory in temp.
                std::env::temp_dir().join(format!("{NAME_PREFIX}{key}")).join(SOCKET_FILE)
            }
        };
        Self {
            run_dir,
            key,
            #[cfg(unix)]
            socket_path,
        }
    }

    /// `<data>/run`.
    pub fn run_dir(&self) -> &Path {
        &self.run_dir
    }

    /// `<data>/run/instance.lock`.
    pub fn lock_path(&self) -> PathBuf {
        self.run_dir.join(LOCK_FILE)
    }

    /// 16 hex digits derived from the canonical data directory.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Human-readable socket address (socket path or pipe name).
    pub fn address(&self) -> String {
        #[cfg(unix)]
        {
            self.socket_path.display().to_string()
        }
        #[cfg(not(unix))]
        {
            format!(r"\\.\pipe\{}", self.pipe_name())
        }
    }

    /// Socket file path.
    #[cfg(unix)]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    #[cfg(not(unix))]
    fn pipe_name(&self) -> String {
        format!("{NAME_PREFIX}{}", self.key)
    }

    /// The interprocess name to bind / connect to.
    pub(crate) fn name(&self) -> io::Result<Name<'static>> {
        #[cfg(unix)]
        {
            self.socket_path.clone().to_fs_name::<GenericFilePath>()
        }
        #[cfg(not(unix))]
        {
            self.pipe_name().to_ns_name::<GenericNamespaced>()
        }
    }

    /// True when some process holds the instance lock (probe with a shared lock).
    pub fn lock_held(&self) -> bool {
        let Ok(file) = File::open(self.lock_path()) else { return false };
        match fs4::FileExt::try_lock_shared(&file) {
            Ok(()) => {
                let _ = fs4::FileExt::unlock(&file);
                false
            }
            Err(TryLockError::WouldBlock) => true,
            Err(TryLockError::Error(_)) => false,
        }
    }

    fn create_run_dir(&self) -> io::Result<()> {
        private_dir(&self.run_dir)?;
        #[cfg(unix)]
        if let Some(parent) = self.socket_path.parent()
            && parent != self.run_dir
        {
            private_dir(parent)?;
        }
        Ok(())
    }

    /// Takes the exclusive lock; `Ok(None)` when another process holds it.
    fn try_lock(&self) -> io::Result<Option<File>> {
        let file =
            OpenOptions::new().create(true).truncate(false).read(true).write(true).open(self.lock_path())?;
        for attempt in 0..LOCK_RETRIES {
            match fs4::FileExt::try_lock(&file) {
                Ok(()) => return Ok(Some(file)),
                Err(TryLockError::WouldBlock) => {
                    if attempt + 1 < LOCK_RETRIES {
                        thread::sleep(LOCK_RETRY_DELAY);
                    }
                }
                Err(TryLockError::Error(e)) => return Err(e),
            }
        }
        Ok(None)
    }

    /// Binds the listener. Must only be called while holding the lock.
    pub(crate) fn bind(&self) -> io::Result<interprocess::local_socket::Listener> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // We hold the lock, so whatever sits at the socket path is a leftover of a crash.
            remove_stale_socket(&self.socket_path)?;
            // `fchmod` on sockets is unsupported on macOS, so the socket is protected by its
            // 0700 parent directory and chmod-ed by path right after binding.
            let listener = ListenerOptions::new().name(self.name()?).create_sync()?;
            fs::set_permissions(&self.socket_path, fs::Permissions::from_mode(0o600))?;
            Ok(listener)
        }
        #[cfg(windows)]
        {
            use interprocess::os::windows::local_socket::ListenerOptionsExt;
            use interprocess::os::windows::security_descriptor::SecurityDescriptor;
            // Protected DACL with one ACE: full access for the owner (the current user) only.
            let sddl = widestring::U16CString::from_str("D:P(A;;GA;;;OW)")
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            let sd = SecurityDescriptor::deserialize(&sddl)?;
            ListenerOptions::new().name(self.name()?).security_descriptor(sd).create_sync()
        }
    }
}

/// Creates `dir` (0700 on Unix) and checks that it is ours and not a symlink.
fn private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let meta = fs::symlink_metadata(dir)?;
        // SAFETY: geteuid has no preconditions and cannot fail.
        let me = unsafe { libc::geteuid() };
        if !meta.is_dir() || meta.uid() != me {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} is not a directory owned by the current user", dir.display()),
            ));
        }
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(unix)]
fn remove_stale_socket(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => {
            Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{} is a directory", path.display())))
        }
        Ok(_) => {
            tracing::info!(path = %path.display(), "removing stale instance socket");
            fs::remove_file(path)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// FNV-1a over the canonical path (stable across Rust versions, unlike `DefaultHasher`).
fn derive_key(canonical: &Path) -> String {
    #[cfg(windows)]
    let bytes = canonical.to_string_lossy().to_lowercase().into_bytes();
    #[cfg(not(windows))]
    let bytes = canonical.as_os_str().as_encoded_bytes().to_vec();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Outcome of [`InstanceGuard::acquire`].
#[derive(Debug)]
pub enum InstanceGuard {
    /// This process is the only instance for the data directory: serve control requests.
    Primary(IpcServer),
    /// Another process owns the data directory: forward to it and exit.
    Secondary(IpcClient),
}

impl InstanceGuard {
    /// Takes the single-instance lock for `data_dir` (created if missing).
    ///
    /// Run this before any UI starts. As primary, the listener is already bound, so clients
    /// queue until [`IpcServer::serve`] runs.
    pub fn acquire(data_dir: &Path) -> Result<Self, IpcError> {
        fs::create_dir_all(data_dir)?;
        let endpoint = Endpoint::for_data_dir(data_dir);
        endpoint.create_run_dir()?;
        match endpoint.try_lock()? {
            Some(lock) => {
                let listener = endpoint.bind()?;
                tracing::debug!(address = %endpoint.address(), "acquired instance lock");
                Ok(Self::Primary(IpcServer::new(endpoint, listener, lock)))
            }
            None => Ok(Self::Secondary(IpcClient::new(endpoint))),
        }
    }

    /// True for [`InstanceGuard::Primary`].
    pub fn is_primary(&self) -> bool {
        matches!(self, Self::Primary(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_is_stable_and_depends_on_the_dir() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let ea = Endpoint::for_data_dir(a.path());
        assert_eq!(ea, Endpoint::for_data_dir(a.path()));
        assert_ne!(ea.key(), Endpoint::for_data_dir(b.path()).key());
        assert_eq!(ea.key().len(), 16);
        // A non-canonical spelling of the same directory gives the same key.
        let dotted = a.path().join(".").join("x").join("..");
        fs::create_dir(a.path().join("x")).unwrap();
        assert_eq!(Endpoint::for_data_dir(&dotted).key(), ea.key());
        assert_eq!(ea.lock_path(), absolute(a.path()).join("run").join("instance.lock"));
    }

    #[test]
    fn fnv_known_value() {
        // FNV-1a 64 of "a".
        assert_eq!(derive_key(Path::new("a")), "af63dc4c8601ec8c");
    }

    #[cfg(unix)]
    #[test]
    fn long_data_dirs_fall_back_to_a_short_socket_path() {
        let dir = tempfile::tempdir().unwrap();
        let long = dir.path().join("x".repeat(120));
        let ep = Endpoint::for_data_dir(&long);
        assert!(ep.socket_path().ends_with(format!("{NAME_PREFIX}{}/{SOCKET_FILE}", ep.key())));
        assert!(ep.socket_path().starts_with(std::env::temp_dir()));
        assert!(ep.socket_path().to_string_lossy().contains(ep.key()));
        let short = Endpoint::for_data_dir(dir.path());
        assert!(short.socket_path().ends_with("run/instance.sock"));
    }

    #[test]
    fn lock_probe() {
        let dir = tempfile::tempdir().unwrap();
        let ep = Endpoint::for_data_dir(dir.path());
        assert!(!ep.lock_held(), "no lock file yet");
        ep.create_run_dir().unwrap();
        let lock = ep.try_lock().unwrap().expect("free");
        assert!(ep.lock_held());
        assert!(ep.try_lock().unwrap().is_none(), "second exclusive lock must fail");
        drop(lock);
        assert!(!ep.lock_held());
        assert!(ep.try_lock().unwrap().is_some());
    }
}
