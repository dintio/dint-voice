//! TODO(scaffold): single instance, CLI control socket, deep links.

use anyhow::Context as _;
use dint_ipc::{ControlRequest, InstanceGuard, IpcServer};
use dint_store::DataDirs;

pub enum Acquired {
    Primary(IpcServer),
    /// Another instance runs; our argv was forwarded to it.
    Forwarded,
}

pub fn acquire(dirs: &DataDirs) -> anyhow::Result<Acquired> {
    match InstanceGuard::acquire(dirs.root()).context("single-instance lock")? {
        InstanceGuard::Primary(server) => Ok(Acquired::Primary(server)),
        InstanceGuard::Secondary(client) => {
            let argv: Vec<String> = std::env::args().skip(1).collect();
            let cwd = std::env::current_dir().ok();
            client
                .call(ControlRequest::Forward { argv, cwd }, dint_ipc::DEFAULT_TIMEOUT)
                .context("forwarding to the running instance")?;
            Ok(Acquired::Forwarded)
        }
    }
}

pub fn setup(_app: &tauri::AppHandle, server: IpcServer) -> Result<(), Box<dyn std::error::Error>> {
    // Keep the server alive for the process lifetime (wired up by the control integration).
    std::mem::forget(server);
    Ok(())
}

module_commands!();
