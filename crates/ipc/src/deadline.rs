//! I/O deadlines on local-socket streams.
//!
//! Unix sockets support `SO_RCVTIMEO`/`SO_SNDTIMEO`, so a [`Deadline`] just sets
//! them. Windows named pipes have no I/O timeouts (`interprocess` returns
//! `Unsupported`), so there a watchdog thread cancels the handle's pending
//! I/O with `CancelIoEx` once the deadline passes, and keeps cancelling until
//! the deadline is dropped, so an operation started late cannot block either.
//! A cancelled operation fails with `ERROR_OPERATION_ABORTED`, which
//! [`is_timeout`] treats as a timeout.

use std::io;
use std::time::Duration;

use interprocess::local_socket::Stream;

/// Armed while it lives; dropping it disarms (Windows: stops the watchdog).
#[must_use = "the deadline is disarmed when dropped"]
pub(crate) struct Deadline {
    #[cfg(windows)]
    watchdog: Option<(std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>)>,
}

impl Deadline {
    /// Read and write operations on `stream` fail with a timeout after `timeout`.
    pub(crate) fn arm(stream: &Stream, timeout: Duration) -> io::Result<Self> {
        let timeout = timeout.max(Duration::from_millis(1));
        #[cfg(unix)]
        {
            use interprocess::local_socket::traits::Stream as _;
            stream.set_recv_timeout(Some(timeout))?;
            stream.set_send_timeout(Some(timeout))?;
            Ok(Self {})
        }
        #[cfg(windows)]
        {
            Ok(Self { watchdog: Some(windows::spawn(stream, timeout)?) })
        }
    }
}

impl Drop for Deadline {
    fn drop(&mut self) {
        #[cfg(windows)]
        if let Some((stop, thread)) = self.watchdog.take() {
            let _ = stop.send(());
            // Joined so no cancellation can hit I/O after the deadline is gone.
            let _ = thread.join();
        }
    }
}

/// True for errors caused by a passed deadline.
pub(crate) fn is_timeout(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)
        || (cfg!(windows) && e.raw_os_error() == Some(ERROR_OPERATION_ABORTED))
}

/// `ERROR_OPERATION_ABORTED`: an operation cancelled by `CancelIoEx`.
const ERROR_OPERATION_ABORTED: i32 = 995;

#[cfg(windows)]
mod windows {
    use std::io;
    use std::os::windows::io::{AsHandle, AsRawHandle};
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::thread;
    use std::time::Duration;

    use interprocess::local_socket::Stream;
    use windows_sys::Win32::System::IO::CancelIoEx;

    /// While the deadline is passed and not yet disarmed, cancel again this often.
    const RECANCEL: Duration = Duration::from_millis(20);

    pub(super) fn spawn(
        stream: &Stream,
        timeout: Duration,
    ) -> io::Result<(mpsc::Sender<()>, thread::JoinHandle<()>)> {
        let Stream::NamedPipe(pipe) = stream;
        // A plain integer so it can cross threads; the stream outlives the
        // watchdog (the deadline is dropped first and joins it).
        let handle = pipe.as_handle().as_raw_handle() as usize;
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = thread::Builder::new().name("dint-ipc-deadline".into()).spawn(move || {
            let mut wait = timeout;
            loop {
                match stopped.recv_timeout(wait) {
                    Err(RecvTimeoutError::Timeout) => {
                        // SAFETY: `handle` is a live pipe handle: the stream is
                        // borrowed by the owner of this deadline, which stops and
                        // joins this thread before releasing it. A null
                        // OVERLAPPED cancels all I/O on the handle, synchronous
                        // reads and writes included.
                        unsafe { CancelIoEx(handle as _, std::ptr::null()) };
                        wait = RECANCEL;
                    }
                    // Disarmed (or the owner is gone).
                    _ => return,
                }
            }
        })?;
        Ok((stop, thread))
    }
}
