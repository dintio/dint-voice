//! Dint Voice desktop entry point.
//!
//! Startup order: logging → data directories → store (migrate + crash
//! recovery) → GPUI application → main window.

mod app;
mod plugins;
mod views;

use anyhow::Context as _;
use dint_store::{DataDirs, Store};

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,dint=debug".into()),
        )
        .init();

    let dirs = DataDirs::from_env_or_platform().context("locating data directory")?;
    dirs.create_all().context("creating data directories")?;
    let store = Store::open(&dirs.database()).context("opening database")?;
    store.recover_interrupted()?;
    tracing::info!(data = %dirs.root().display(), "Dint Voice starting");

    let plugins = plugins::load(&dirs, &store);
    plugins.registry.emit(&dint_plugin::Event::AppStarted { version: env!("CARGO_PKG_VERSION").into() });

    app::run(dirs, store, plugins);
    Ok(())
}
