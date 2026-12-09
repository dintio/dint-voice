//! Runs the `dint` binary against a fake app. Kept in its own test binary: spawning child
//! processes while other tests bind sockets can leak listening fds into the children on macOS
//! (CLOEXEC is not set atomically there).

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use dint_ipc::InstanceGuard;
use dint_ipc::api::fake::FakeApi;

fn serve(dir: &Path) -> (dint_ipc::ServerHandle, Arc<FakeApi>) {
    let InstanceGuard::Primary(server) = InstanceGuard::acquire(dir).unwrap() else {
        panic!("expected primary")
    };
    let api = Arc::new(FakeApi::default());
    (server.serve(api.clone()).unwrap(), api)
}

#[test]
fn cli_binary_reports_not_running() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_dint"))
        .args(["toggle", "--data-dir"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(String::from_utf8_lossy(&out.stderr).trim(), "Dint Voice is not running");
}

#[test]
fn cli_binary_talks_to_the_running_app() {
    let dir = tempfile::tempdir().unwrap();
    let (_handle, api) = serve(dir.path());
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_dint"))
            .args(args)
            .env("DINT_VOICE_DATA_DIR", dir.path())
            .output()
            .unwrap()
    };
    let out = run(&["start", "--meeting"]);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let out = run(&["status", "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["state"], "recording");
    assert_eq!(v["v"], 1);
    let out = run(&["start"]);
    assert_eq!(out.status.code(), Some(5), "busy");
    let out = run(&["open", "dint://pair"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(api.calls(), ["start:meeting", "status", "start:dictation"]);
}
