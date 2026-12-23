//! End-to-end tests over real local sockets in a temp dir.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use dint_ipc::api::fake::FakeApi;
use dint_ipc::{
    ControlRequest, ControlResponse, ErrorKind, InstanceGuard, IpcClient, IpcError, RecordMode, ServerConfig,
    ServerHandle, SessionState, SpeakRequest,
};
use interprocess::local_socket::Stream;
use interprocess::local_socket::traits::Stream as _;

const T: Duration = Duration::from_secs(5);

fn primary(dir: &Path) -> dint_ipc::IpcServer {
    match InstanceGuard::acquire(dir).unwrap() {
        InstanceGuard::Primary(server) => server,
        InstanceGuard::Secondary(_) => panic!("expected primary"),
    }
}

fn serve(dir: &Path) -> (ServerHandle, Arc<FakeApi>) {
    let api = Arc::new(FakeApi::default());
    let handle = primary(dir).serve(api.clone()).unwrap();
    (handle, api)
}

fn secondary(dir: &Path) -> IpcClient {
    match InstanceGuard::acquire(dir).unwrap() {
        InstanceGuard::Secondary(client) => client,
        InstanceGuard::Primary(_) => panic!("expected secondary"),
    }
}

#[test]
fn round_trip_through_a_real_socket() {
    let dir = tempfile::tempdir().unwrap();
    let (handle, api) = serve(dir.path());
    let client = secondary(dir.path());
    assert!(client.is_running());

    let status = |r| match r {
        ControlResponse::Status(s) => s,
        other => panic!("{other:?}"),
    };
    let s = status(client.call(ControlRequest::Toggle, T).unwrap());
    assert_eq!(s.state, SessionState::Recording);
    let s = status(client.call(ControlRequest::Toggle, T).unwrap());
    assert_eq!(s.state, SessionState::Idle);
    client.call(ControlRequest::Start { mode: RecordMode::Meeting }, T).unwrap();
    let err = client.call(ControlRequest::Start { mode: RecordMode::Meeting }, T).unwrap_err();
    assert_eq!(err.remote_kind(), Some(ErrorKind::Busy));
    client.call(ControlRequest::Stop, T).unwrap();
    client.call(ControlRequest::Open { url: "dint://record/stop".into() }, T).unwrap();
    let err = client.call(ControlRequest::Open { url: "dint://evil".into() }, T).unwrap_err();
    assert_eq!(err.remote_kind(), Some(ErrorKind::InvalidParams));
    match client.call(ControlRequest::Search { query: "x".into(), limit: 5 }, T).unwrap() {
        ControlResponse::SearchResults { hits } => assert_eq!(hits.len(), 2),
        other => panic!("{other:?}"),
    }
    let err = client.call(ControlRequest::Search { query: "secret".into(), limit: 5 }, T).unwrap_err();
    assert_eq!(err.remote_kind(), Some(ErrorKind::Disabled));
    client.call(ControlRequest::Forward { argv: vec![], cwd: Some(dir.path().to_path_buf()) }, T).unwrap();
    let speak = SpeakRequest {
        text: "Done.".into(),
        agent: Some("codex".into()),
        listen: true,
        target_app: Some("com.apple.Terminal".into()),
    };
    assert_eq!(client.call(ControlRequest::Speak(speak), T).unwrap(), ControlResponse::Ok);

    assert_eq!(
        api.calls(),
        [
            "toggle",
            "toggle",
            "start:meeting",
            "start:meeting",
            "stop",
            "open:record/stop",
            "search",
            "search",
            "show",
            "speak:codex:true"
        ]
    );
    handle.shutdown();
    assert!(matches!(client.call(ControlRequest::Status, T), Err(IpcError::NotRunning)));
}

#[cfg(unix)]
#[test]
fn socket_and_run_dir_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let (handle, _) = serve(dir.path());
    let ep = handle.endpoint();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(ep.socket_path()), 0o600);
    assert_eq!(mode(ep.run_dir()), 0o700);
}

#[test]
fn shutdown_releases_the_lock_and_removes_the_socket() {
    let dir = tempfile::tempdir().unwrap();
    let (handle, _) = serve(dir.path());
    #[cfg(unix)]
    let sock = handle.endpoint().socket_path().to_path_buf();
    drop(handle);
    #[cfg(unix)]
    assert!(!sock.exists());
    // Next start becomes primary again.
    let (_handle, _) = serve(dir.path());
}

#[test]
fn secondary_before_serve_waits_in_the_backlog() {
    let dir = tempfile::tempdir().unwrap();
    let server = primary(dir.path());
    let client = secondary(dir.path());
    let worker = std::thread::spawn(move || client.call(ControlRequest::Show, T));
    std::thread::sleep(Duration::from_millis(100));
    let _handle = server.serve(Arc::new(FakeApi::default())).unwrap();
    assert_eq!(worker.join().unwrap().unwrap(), ControlResponse::Ok);
}

#[cfg(unix)]
#[test]
fn stale_socket_after_a_crash_is_cleaned_up() {
    let dir = tempfile::tempdir().unwrap();
    let ep = dint_ipc::Endpoint::for_data_dir(dir.path());
    std::fs::create_dir_all(ep.run_dir()).unwrap();
    // A crashed primary leaves its socket file (std's listener does not unlink on drop)
    // and a lock file without a lock.
    drop(std::os::unix::net::UnixListener::bind(ep.socket_path()).unwrap());
    std::fs::write(ep.lock_path(), b"").unwrap();
    assert!(ep.socket_path().exists());

    let client = IpcClient::new(ep.clone());
    let r = client.call(ControlRequest::Status, T);
    assert!(matches!(r, Err(IpcError::NotRunning)), "{r:?}");

    let (_handle, _) = serve(dir.path());
    assert!(client.call(ControlRequest::Status, T).is_ok());
}

#[test]
fn different_data_dirs_coexist() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let (_ha, api_a) = serve(a.path());
    let (_hb, api_b) = serve(b.path());
    secondary(a.path()).call(ControlRequest::Show, T).unwrap();
    secondary(b.path()).call(ControlRequest::Quit, T).unwrap();
    assert_eq!(api_a.calls(), ["show"]);
    assert_eq!(api_b.calls(), ["quit"]);
}

#[test]
fn not_running_without_an_instance() {
    let dir = tempfile::tempdir().unwrap();
    let client = IpcClient::for_data_dir(dir.path());
    assert!(!client.is_running());
    assert!(matches!(client.call(ControlRequest::Toggle, T), Err(IpcError::NotRunning)));
}

fn raw(handle: &ServerHandle) -> BufReader<Stream> {
    let stream = Stream::connect(handle.endpoint_name()).unwrap();
    // Named pipes have no I/O timeouts; there the server's timeouts end the test.
    #[cfg(unix)]
    stream.set_recv_timeout(Some(T)).unwrap();
    BufReader::new(stream)
}

trait EndpointName {
    fn endpoint_name(&self) -> interprocess::local_socket::Name<'static>;
}

impl EndpointName for ServerHandle {
    fn endpoint_name(&self) -> interprocess::local_socket::Name<'static> {
        #[cfg(unix)]
        {
            use interprocess::local_socket::{GenericFilePath, ToFsName};
            self.endpoint().socket_path().to_path_buf().to_fs_name::<GenericFilePath>().unwrap()
        }
        #[cfg(not(unix))]
        {
            use interprocess::local_socket::{GenericNamespaced, ToNsName};
            format!("io.dint.voice-{}", self.endpoint().key()).to_ns_name::<GenericNamespaced>().unwrap()
        }
    }
}

fn read_json(r: &mut BufReader<Stream>) -> serde_json::Value {
    let mut line = String::new();
    r.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line:?}"))
}

#[test]
fn raw_protocol_errors_and_pipelining() {
    let dir = tempfile::tempdir().unwrap();
    let (handle, _) = serve(dir.path());
    let mut r = raw(&handle);
    r.get_mut()
        .write_all(
            b"not json\n\n{\"jsonrpc\":\"2.0\",\"id\":\"x\",\"method\":\"nope\"}\n{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"status\"}\n",
        )
        .unwrap();
    let a = read_json(&mut r);
    assert_eq!(a["error"]["code"], -32700);
    assert!(a["id"].is_null());
    let b = read_json(&mut r);
    assert_eq!(b["error"]["code"], -32601);
    assert_eq!(b["id"], "x");
    let c = read_json(&mut r);
    assert_eq!(c["id"], 5);
    assert_eq!(c["result"]["type"], "status");
}

#[test]
fn oversized_messages_are_rejected_and_the_connection_closed() {
    let dir = tempfile::tempdir().unwrap();
    let server =
        primary(dir.path()).with_config(ServerConfig { max_message_bytes: 1024, ..ServerConfig::default() });
    let handle = server.serve(Arc::new(FakeApi::default())).unwrap();
    let mut r = raw(&handle);
    let big = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"open\",\"params\":{{\"url\":\"{}\"}}}}\n",
        "a".repeat(4096)
    );
    // The server may close before reading everything; ignore write errors.
    let _ = r.get_mut().write_all(big.as_bytes());
    let v = read_json(&mut r);
    assert_eq!(v["error"]["data"]["kind"], "too_large");
    let mut rest = String::new();
    assert_eq!(r.read_line(&mut rest).unwrap_or(0), 0, "connection must be closed");
    // The server keeps serving other clients.
    assert!(IpcClient::for_data_dir(dir.path()).call(ControlRequest::Status, T).is_ok());
}

#[test]
fn idle_connections_are_closed() {
    let dir = tempfile::tempdir().unwrap();
    let server = primary(dir.path())
        .with_config(ServerConfig { idle_timeout: Duration::from_millis(100), ..ServerConfig::default() });
    let handle = server.serve(Arc::new(FakeApi::default())).unwrap();
    let mut r = raw(&handle);
    let mut line = String::new();
    assert_eq!(r.read_line(&mut line).unwrap_or(0), 0);
}

#[test]
fn handler_panics_become_internal_errors() {
    let dir = tempfile::tempdir().unwrap();
    let (_handle, _) = serve(dir.path());
    let client = IpcClient::for_data_dir(dir.path());
    let req =
        ControlRequest::Transcribe { path: dir.path().join("panic.wav"), language: None, headless: true };
    let err = client.call(req, T).unwrap_err();
    assert_eq!(err.remote_kind(), Some(ErrorKind::Internal));
    // The server survives.
    assert!(client.call(ControlRequest::Status, T).is_ok());
}

#[test]
fn concurrent_clients() {
    let dir = tempfile::tempdir().unwrap();
    let (_handle, api) = serve(dir.path());
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let client = IpcClient::for_data_dir(dir.path());
            std::thread::spawn(move || {
                for _ in 0..10 {
                    client.call(ControlRequest::Status, T).unwrap();
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert_eq!(api.calls().len(), 80);
}

#[test]
fn connection_limit_queues_instead_of_failing() {
    let dir = tempfile::tempdir().unwrap();
    let server = primary(dir.path()).with_config(ServerConfig {
        max_connections: 1,
        idle_timeout: Duration::from_millis(300),
        ..ServerConfig::default()
    });
    let _handle = server.serve(Arc::new(FakeApi::default())).unwrap();
    // An idle raw connection occupies the only slot until its idle timeout.
    // Time from before it connects: its idle timer starts after that, so the
    // queued call cannot finish sooner however long the sleep overshoots on a
    // loaded CI runner.
    let started = std::time::Instant::now();
    let _hog = raw(&_handle);
    std::thread::sleep(Duration::from_millis(50));
    assert!(IpcClient::for_data_dir(dir.path()).call(ControlRequest::Status, T).is_ok());
    assert!(
        started.elapsed() >= Duration::from_millis(280),
        "call was not queued behind the idle connection"
    );
}
