//! Control server, run by the primary instance.

use std::fs::File;
use std::io::{self, BufReader};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use interprocess::local_socket::traits::Listener as _;
#[cfg(unix)]
use interprocess::local_socket::traits::StreamCommon as _;
use interprocess::local_socket::{Listener, Stream};
use serde_json::Value;

use crate::api::{ControlApi, dispatch};
use crate::instance::Endpoint;
use crate::protocol::{ControlError, DEFAULT_MAX_MESSAGE_BYTES, ErrorKind, decode_request, encode_response};
use crate::wire::{Line, read_line, set_timeouts, write_line};

/// Server limits.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Largest accepted request line, in bytes.
    pub max_message_bytes: usize,
    /// A connection is closed after this long without a request.
    pub idle_timeout: Duration,
    /// Timeout for writing one response.
    pub write_timeout: Duration,
    /// Concurrent connections; further clients wait in the socket backlog until a slot frees.
    pub max_connections: usize,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            max_message_bytes: DEFAULT_MAX_MESSAGE_BYTES,
            idle_timeout: Duration::from_secs(30),
            write_timeout: Duration::from_secs(5),
            max_connections: 16,
        }
    }
}

/// The bound, not yet serving, control server of the primary instance. Holds the
/// single-instance lock; dropping it (or the [`ServerHandle`]) releases the lock and
/// removes the socket.
#[derive(Debug)]
pub struct IpcServer {
    endpoint: Endpoint,
    listener: Listener,
    lock: File,
    config: ServerConfig,
}

impl IpcServer {
    pub(crate) fn new(endpoint: Endpoint, listener: Listener, lock: File) -> Self {
        Self { endpoint, listener, lock, config: ServerConfig::default() }
    }

    /// Replaces the limits.
    #[must_use]
    pub fn with_config(mut self, config: ServerConfig) -> Self {
        self.config = config;
        self
    }

    /// Where clients connect.
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Starts the accept thread; one thread per connection. Requests are answered through
    /// [`dispatch`]. Returns immediately.
    pub fn serve(self, api: Arc<dyn ControlApi>) -> io::Result<ServerHandle> {
        let stop = Arc::new(AtomicBool::new(false));
        let active = Arc::new(Slots::default());
        let Self { endpoint, listener, lock, config } = self;
        let config = Arc::new(config);
        let thread_stop = Arc::clone(&stop);
        let accept = thread::Builder::new().name("dint-ipc-accept".into()).spawn(move || {
            accept_loop(&listener, &api, &config, &thread_stop, &active);
            // Dropping the listener removes the socket file before the lock is released.
            drop(listener);
        })?;
        Ok(ServerHandle { endpoint, stop, accept: Some(accept), lock: Some(lock) })
    }
}

/// Counts open connections.
#[derive(Default)]
struct Slots {
    used: Mutex<usize>,
    freed: Condvar,
}

impl Slots {
    /// Waits for a free slot; `false` when `stop` was set meanwhile.
    fn acquire(&self, max: usize, stop: &AtomicBool) -> bool {
        let mut used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        while *used >= max {
            if stop.load(Ordering::SeqCst) {
                return false;
            }
            used =
                self.freed.wait_timeout(used, Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner()).0;
        }
        *used += 1;
        true
    }

    fn release(&self) {
        let mut used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        *used = used.saturating_sub(1);
        self.freed.notify_one();
    }
}

fn accept_loop(
    listener: &Listener,
    api: &Arc<dyn ControlApi>,
    config: &Arc<ServerConfig>,
    stop: &AtomicBool,
    slots: &Arc<Slots>,
) {
    let mut consecutive_errors = 0u32;
    loop {
        // Backpressure: do not accept more than `max_connections` at once.
        if !slots.acquire(config.max_connections.max(1), stop) {
            return;
        }
        let conn = listener.accept();
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let stream = match conn {
            Ok(s) => {
                consecutive_errors = 0;
                s
            }
            Err(e) => {
                slots.release();
                consecutive_errors += 1;
                tracing::warn!(error = %e, "ipc accept failed");
                if consecutive_errors > 100 {
                    tracing::error!("ipc accept keeps failing; stopping the control server");
                    return;
                }
                thread::sleep(Duration::from_millis(10));
                continue;
            }
        };
        let (conn_api, conn_config, conn_slots) = (Arc::clone(api), Arc::clone(config), Arc::clone(slots));
        let spawned = thread::Builder::new().name("dint-ipc-conn".into()).spawn(move || {
            if let Err(e) = handle_connection(stream, &*conn_api, &conn_config) {
                tracing::debug!(error = %e, "ipc connection ended with an error");
            }
            conn_slots.release();
        });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "could not spawn ipc connection thread");
            // The closure (and its release) was dropped without running.
            slots.release();
        }
    }
}

/// True when the peer is the same OS user (Unix: effective uid; Windows: enforced by the
/// pipe ACL).
fn same_user(stream: &Stream) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: geteuid has no preconditions and cannot fail.
        let me = unsafe { libc::geteuid() };
        match stream.peer_creds() {
            Ok(creds) => match creds.euid() {
                Some(uid) => uid == me,
                // Credentials unavailable on this platform: the 0600 socket mode protects us.
                None => true,
            },
            Err(e) => {
                tracing::warn!(error = %e, "could not read ipc peer credentials");
                false
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = stream;
        true
    }
}

fn handle_connection(stream: Stream, api: &dyn ControlApi, config: &ServerConfig) -> io::Result<()> {
    // Without timeouts (Windows named pipes) an idle client keeps its slot until it disconnects.
    set_timeouts(&stream, config.idle_timeout, config.write_timeout)?;
    let mut reader = BufReader::new(stream);
    if !same_user(reader.get_ref()) {
        let err = ControlError::new(ErrorKind::Unauthorized, "peer is not the same user");
        return write_line(reader.get_mut(), &encode_response(&Value::Null, &Err(err)));
    }
    loop {
        let line = match read_line(&mut reader, config.max_message_bytes) {
            Ok(Line::Data(line)) => line,
            Ok(Line::Eof) => return Ok(()),
            Ok(Line::TooLarge) => {
                let err = ControlError::new(ErrorKind::TooLarge, "message too large");
                // The rest of the line is unread, so the stream is out of sync: close it.
                return write_line(reader.get_mut(), &encode_response(&Value::Null, &Err(err)));
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let (id, result) = match decode_request(&line) {
            Ok((id, req)) => {
                let method = req.method();
                tracing::debug!(method, "ipc request");
                let result = catch_unwind(AssertUnwindSafe(|| dispatch(api, req))).unwrap_or_else(|_| {
                    tracing::error!(method, "ipc handler panicked");
                    Err(ControlError::new(ErrorKind::Internal, "internal error"))
                });
                (id, result)
            }
            Err((id, err)) => (id, Err(err)),
        };
        write_line(reader.get_mut(), &encode_response(&id, &result))?;
    }
}

/// A running control server. Stops on [`ServerHandle::shutdown`] or drop; the instance lock
/// is released afterwards.
#[derive(Debug)]
pub struct ServerHandle {
    endpoint: Endpoint,
    stop: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
    lock: Option<File>,
}

impl ServerHandle {
    /// Where clients connect.
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Stops accepting, removes the socket and releases the lock. Open connections finish
    /// their current request and then close on their own. If the accept thread cannot be
    /// woken within 5 s it is detached and the lock stays held until the process exits.
    pub fn shutdown(mut self) {
        self.stop_now();
    }

    fn stop_now(&mut self) {
        let Some(accept) = self.accept.take() else { return };
        self.stop.store(true, Ordering::SeqCst);
        // Wake the blocking accept with throw-away connections. One attempt is not enough:
        // a Windows pipe can be briefly busy (no free instance), so retry until the thread
        // ends, and never wait forever (that would hang app shutdown).
        let deadline = Instant::now() + Duration::from_secs(5);
        while !accept.is_finished() && Instant::now() < deadline {
            if let Ok(name) = self.endpoint.name() {
                let _ = interprocess::local_socket::ConnectOptions::new()
                    .name(name)
                    .wait_mode(interprocess::ConnectWaitMode::Timeout(Duration::from_millis(100)))
                    .connect_sync();
            }
            thread::sleep(Duration::from_millis(10));
        }
        if accept.is_finished() {
            if accept.join().is_err() {
                tracing::error!("ipc accept thread panicked");
            }
            self.lock.take();
        } else {
            // The listener still exists: keep the instance lock (leak it until the process
            // exits) so no new primary binds the same address meanwhile.
            tracing::warn!("ipc accept thread did not stop in time; detaching it and keeping the lock");
            std::mem::forget(self.lock.take());
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.stop_now();
    }
}
