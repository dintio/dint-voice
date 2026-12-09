//! Voice modes ("spraakmodi", 06-voice): a mode bundles language, STT
//! choice, text processors, an optional LLM prompt and insert behaviour for
//! one kind of text (email, code, chat...). Rules pick a mode per app or
//! website. Modes are plain data: TOML import/export, stored in
//! `dint-store` (`voice_modes`), synced and shareable, and plugins can ship
//! them (`provides = [{ type = "voice-mode", file = "modes/jira.toml" }]`).
//!
//! No UI, no I/O beyond the store; the host wires [`select_mode`] to the
//! focused app and passes the chosen [`VoiceMode`] through the pipeline.

mod builtin;
mod mode;
mod rules;
mod storage;
mod toml_io;

pub use builtin::{
    AI_PROMPT, BUILTIN_IDS, CODE, DEFAULT, EMAIL, MEETING_NOTES, MESSAGE, builtin_mode, builtin_modes,
    default_rules,
};
pub use mode::{
    InsertConfig, InsertMode, Language, LlmStep, LocalizedName, ProcessorConfig, PromptVars, Style, Trailing,
    VoiceMode,
};
pub use rules::{AppMatch, AppRule, Choice, Reason, TargetInfo, glob, select_mode};
pub use storage::{
    RULES_KEY, default_mode_id, ensure_builtins, load_modes, load_rules, mode_or_default, save_mode,
    save_rules,
};
pub use toml_io::{ModeBundle, export_bundle, export_mode, import, import_mode};

/// Errors of this crate.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid mode TOML: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("could not write TOML: {0}")]
    Write(#[from] toml::ser::Error),
    #[error("invalid mode: {0}")]
    Invalid(String),
    #[error("unsupported mode file version {0}")]
    Version(u32),
    #[error(transparent)]
    Store(#[from] dint_store::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Check a mode before saving or after import: slug id, non-empty name.
pub fn validate(mode: &VoiceMode) -> Result<()> {
    let id_ok = !mode.id.is_empty()
        && mode.id.len() <= 64
        && mode
            .id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_' || c == '.');
    if !id_ok {
        return Err(Error::Invalid(format!("id must be a lowercase slug: {:?}", mode.id)));
    }
    if mode.name.en.trim().is_empty() && mode.name.nl.trim().is_empty() {
        return Err(Error::Invalid(format!("mode {} has no name", mode.id)));
    }
    if let Some(llm) = &mode.llm
        && !llm.prompt.contains("{{text}}")
    {
        return Err(Error::Invalid(format!("prompt of mode {} has no {{{{text}}}} placeholder", mode.id)));
    }
    Ok(())
}
