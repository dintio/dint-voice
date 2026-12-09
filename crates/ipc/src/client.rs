//! Control client, used by the CLI and by second instances.

use std::io::{self, BufReader};
use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use interprocess::ConnectWaitMode;
use interprocess::local_socket::{ConnectOptions, Stream};
use serde_json::json;

use crate::instance::Endpoint;
use crate::protocol::{
    ControlError, ControlRequest, ControlResponse, DEFAULT_MAX_MESSAGE_BYTES, ErrorKind, PROTOCOL_VERSION,
    decode_response, encode_request,
};
use crate::wire::{Line, read_line, set_timeouts, write_line};

/// Default timeout for quick control requests.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
/// Largest response the client accepts (exports can be big).
pub const MAX_RESPONSE_BYTES: usize = 64 * DEFAULT_MAX_MESSAGE_BYTES;

/// Errors of the IPC layer.
#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    /// No instance is running for this data directory.
    #[error("Dint Voice is not running")]
    NotRunning,
    /// The app did not answer in time.
    #[error("timed out waiting for Dint Voice")]
    Timeout,
    /// The peer sent something that is not a valid response.
    #[error("invalid response from Dint Voice: {0}")]
    Protocol(String),
    /// The app answered with an error.
    #[error(transparent)]
    Remote(#[from] ControlError),
    /// I/O failure.
    #[error("ipc i/o error: {0}")]
    Io(#[from] io::Error),
}

/// Connection to the primary instance. Cheap to clone; every call opens a fresh connection.
#[derive(Debug, Clone)]
pub struct IpcClient {
    endpoint: Endpoint,
}

impl IpcClient {
    /// Client for an endpoint (no connection is made yet).
    pub fn new(endpoint: Endpoint) -> Self {
        Self { endpoint }
    }

    /// Client for the instance that owns `data_dir`.
    pub fn for_data_dir(data_dir: &Path) -> Self {
        Self::new(Endpoint::for_data_dir(data_dir))
    }

    /// Where this client connects.
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// True when an instance answers `ipc.hello`.
    pub fn is_running(&self) -> bool {
        self.call(ControlRequest::Hello { version: PROTOCOL_VERSION }, Duration::from_secs(1)).is_ok()
    }

    /// Sends one request and waits up to `timeout` for the answer. Performs the `ipc.hello`
    /// version handshake on the same connection first.
    pub fn call(&self, req: ControlRequest, timeout: Duration) -> Result<ControlResponse, IpcError> {
        let deadline = Instant::now() + timeout;
        let stream = self.connect(deadline)?;
        let remaining = deadline.saturating_duration_since(Instant::now()).max(Duration::from_millis(1));
        if set_timeouts(&stream, remaining, remaining)? {
            return Self::exchange(stream, req);
        }
        // No I/O timeouts on this transport (Windows named pipes): wait on a helper
        // thread. On timeout it is left blocked (holding a server slot) until the app
        // closes the pipe; fine for the short-lived CLI and second instances that use this.
        let (tx, rx) = mpsc::channel();
        thread::Builder::new().name("dint-ipc-call".into()).spawn(move || {
            let _ = tx.send(Self::exchange(stream, req));
        })?;
        rx.recv_timeout(remaining).unwrap_or(Err(IpcError::Timeout))
    }

    fn exchange(stream: Stream, req: ControlRequest) -> Result<ControlResponse, IpcError> {
        let mut reader = BufReader::new(stream);

        let hello = !matches!(req, ControlRequest::Hello { .. });
        let mut batch = String::new();
        if hello {
            batch.push_str(&encode_request(0, &ControlRequest::Hello { version: PROTOCOL_VERSION }));
            batch.push('\n');
        }
        batch.push_str(&encode_request(1, &req));
        write_line(reader.get_mut(), &batch).map_err(map_io)?;

        if hello {
            match Self::read_response(&mut reader, 0)? {
                Ok(ControlResponse::Hello { .. }) => {}
                Ok(_) => return Err(IpcError::Protocol("unexpected hello answer".into())),
                Err(e) => return Err(IpcError::Remote(e)),
            }
        }
        Self::read_response(&mut reader, 1)?.map_err(IpcError::Remote)
    }

    fn read_response(
        reader: &mut BufReader<Stream>,
        id: u64,
    ) -> Result<Result<ControlResponse, ControlError>, IpcError> {
        let line = match read_line(reader, MAX_RESPONSE_BYTES).map_err(map_io)? {
            Line::Data(line) => line,
            Line::Eof => return Err(IpcError::Protocol("connection closed".into())),
            Line::TooLarge => return Err(IpcError::Protocol("response too large".into())),
        };
        let (got, result) = decode_response(&line).map_err(IpcError::Protocol)?;
        // Errors the server sends before reading the request carry a null id.
        if got != json!(id) && !(got.is_null() && result.is_err()) {
            return Err(IpcError::Protocol("response id mismatch".into()));
        }
        Ok(result)
    }

    fn connect(&self, deadline: Instant) -> Result<Stream, IpcError> {
        let name = self.endpoint.name()?;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let opts = ConnectOptions::new()
                .name(name.clone())
                .wait_mode(ConnectWaitMode::Timeout(remaining.max(Duration::from_millis(1))));
            match opts.connect_sync() {
                Ok(stream) => return Ok(stream),
                Err(e) if is_absent(&e) => {
                    // The primary may hold the lock but not have bound the socket yet.
                    if self.endpoint.lock_held() && Instant::now() < deadline {
                        thread::sleep(Duration::from_millis(20));
                        continue;
                    }
                    return Err(IpcError::NotRunning);
                }
                Err(e) => return Err(map_io(e)),
            }
        }
    }
}

fn is_absent(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused | io::ErrorKind::AddrNotAvailable
    )
}

fn map_io(e: io::Error) -> IpcError {
    match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => IpcError::Timeout,
        _ => IpcError::Io(e),
    }
}

impl IpcError {
    /// The error category when the app answered with an error.
    pub fn remote_kind(&self) -> Option<ErrorKind> {
        match self {
            Self::Remote(e) => Some(e.kind),
            _ => None,
        }
    }
}
