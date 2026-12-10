//! AI for Dint Voice, framework-neutral (no Tauri).
//!
//! * [`Resolver`]: the one place that turns a task (`cleanup`, `summary`,
//!   ...) plus overrides (task settings, voice mode, explicit) into a
//!   provider + model + kind, with a provider cache; [`stt_choice`] /
//!   [`resolve_stt`] do the same for cloud speech-to-text.
//! * [`TextJob`]: "apply a voice mode to text": the registry text pipeline
//!   (honouring `VoiceMode::processors`), then the LLM cleanup with a time
//!   budget and an accept guard, without holding the registry lock during
//!   the LLM call.
//! * [`AiSettings`]: the Settings → AI snapshot (never secrets) and the
//!   provider construction rules ([`build_provider`], [`build_stt`]).

mod job;
mod resolver;
mod settings;

use dint_plugin::{Permission, Plugin, PluginManifest, Registrar};

pub use job::{
    CLEANUP_PLUGIN_ID, CleanupOutcome, CleanupStep, DEFAULT_BUDGET, DEFAULT_MAX_CHANGE, Pipeline, TextEnv,
    TextJob, TextOutput, accept, build_request, call_with_timeout, generic_request, processor_selected,
};
pub use resolver::{BuildFn, Overrides, Resolved, Resolver, SttChoice, resolve_stt, stt_choice};
pub use settings::{
    AiSettings, CLIPROXY_DEFAULT_BASE, CLIPROXY_MANAGEMENT, LLM_PROVIDERS, SELF_HOSTED_KINDS, STT_PROVIDERS,
    TASKS, TaskOverride, build_provider, build_stt, build_subscription, cliproxy_management, is_local,
    is_loopback, read_key, save_subscription, secret_ref, subscription_tokens, write_key,
};

/// The built-in "AI cleanup (voice modes)" plugin. It registers no
/// capability: it is the user-visible switch for the automatic LLM cleanup,
/// which [`TextJob`] runs itself (outside the registry lock) and skips while
/// this plugin is disabled.
pub struct CleanupPlugin {
    manifest: PluginManifest,
}

impl Default for CleanupPlugin {
    fn default() -> Self {
        let mut manifest = PluginManifest::builtin(
            CLEANUP_PLUGIN_ID,
            "AI cleanup (voice modes)",
            &[Permission::ReadTranscripts, Permission::Network],
        );
        manifest.description = "Rewrites dictations with the AI prompt of the active voice mode.".into();
        Self { manifest }
    }
}

impl Plugin for CleanupPlugin {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }
    fn register(&self, _: &mut Registrar<'_>) -> dint_plugin::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
