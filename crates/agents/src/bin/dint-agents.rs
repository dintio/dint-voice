//! `dint-agents`: the Agent Bridge command line (see `dint_agents::cli`).

fn main() {
    // Logs to stderr, filtered by RUST_LOG (default: warnings).
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .try_init();
    std::process::exit(dint_agents::cli::main_with_args(std::env::args_os()));
}
