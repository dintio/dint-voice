//! Free local AI for Dint Voice.
//!
//! * [`catalog`]: a curated list of small chat models (GGUF) with what each
//!   is good for (cleanup, autocorrect, meeting summaries).
//! * [`runtime`]: a pinned llama.cpp server build per platform, downloaded
//!   from the official release and checked by SHA-256.
//! * [`LocalAi`]: models on disk plus the server process: started on first
//!   use, bound to 127.0.0.1 with a random key, one model in memory at a
//!   time (unloaded after [`server::IDLE_UNLOAD_SECS`] idle), killed on quit.
//! * [`discover`]: chat models already on this computer (Dint's own,
//!   Ollama, LM Studio), so onboarding can skip a download.
//! * [`online`]: the top models for this computer from Hugging Face,
//!   cached and refreshed daily, pinned by revision and SHA-256 like the
//!   built-in ones.
//! * [`ratings`]: how well each chat model does each AI task, from the
//!   public LMArena leaderboard (cached, refreshed daily).
//! * [`LocalProvider`]: the `dint-local` LLM provider on top of it.
//!
//! llama.cpp runs as a separate process on purpose: linking it into the app
//! would clash with the `ggml` copy inside the speech engine.

pub mod catalog;
pub mod discover;
pub mod online;
pub mod provider;
pub mod ratings;
pub mod runtime;
pub mod server;

pub use catalog::{LocalModel, catalog, find, recommended_id, suggested_for_ram};
pub use provider::{DISPLAY_NAME, LocalProvider, PROVIDER_ID};
pub use server::{Endpoint, LocalAi, global, set_global};
