//! `dint`: command-line client for the running Dint Voice app.
//!
//! Exit code 3 with "Dint Voice is not running" when no instance owns the data directory.

fn main() {
    std::process::exit(dint_ipc::cli::main_with_args(std::env::args_os()));
}
