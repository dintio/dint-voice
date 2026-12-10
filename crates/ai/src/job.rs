//! The text job: "apply a voice mode to text", in one place.
//!
//! ```text
//! text ─► pipeline (normalize, vocabulary, style) ─► LLM cleanup ─► pipeline (correction, finalize) ─► text
//!          registry read lock                           no lock          registry read lock
//! ```
//!
//! * The voice mode is passed explicitly (and copied into
//!   [`TextContext::voice_mode`]); there is no global "active mode".
//! * `VoiceMode::processors`, when set, selects the built-in processors (see
//!   [`processor_selected`]).
//! * The LLM call never runs while the registry lock is held, has a time
//!   budget and its answer goes through [`accept`]. Any failure keeps the
//!   pipeline text: the user always gets text.

use std::collections::HashMap;
use std::sync::mpsc;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use dint_llm::prompts;
use dint_modes::{PromptVars, VoiceMode};
use dint_plugin::{
    CompletionRequest, LlmProvider, Message, PipelineOutput, ProcessorRef, Registry, Role, Stage, TextContext,
};

use crate::resolver::Resolved;

/// Plugin id of the built-in "AI cleanup" plugin; switching it off in
/// Plugins switches off [`CleanupStep::Auto`].
pub const CLEANUP_PLUGIN_ID: &str = "io.dint.llm-cleanup";

/// Default time budget of the cleanup during dictation.
pub const DEFAULT_BUDGET: Duration = Duration::from_millis(2500);
/// Default maximum relative length change accepted from the LLM.
pub const DEFAULT_MAX_CHANGE: f64 = 0.4;

/// Where the job gets its LLM from (the host implements this on top of
/// [`crate::Resolver`]; tests use a closure).
pub trait TextEnv: Send + Sync {
    /// Provider + model for `task` and the voice mode's overrides.
    fn resolve(&self, task: &str, mode: Option<&VoiceMode>) -> Result<Resolved, String>;
    /// Terms the LLM must keep spelled exactly.
    fn vocabulary(&self) -> Vec<String> {
        Vec::new()
    }
    /// Cleanup budget and maximum length change for automatic cleanups.
    fn limits(&self) -> (Duration, f64) {
        (DEFAULT_BUDGET, DEFAULT_MAX_CHANGE)
    }
}

impl<F> TextEnv for F
where
    F: Fn(&str, Option<&VoiceMode>) -> Result<Resolved, String> + Send + Sync,
{
    fn resolve(&self, task: &str, mode: Option<&VoiceMode>) -> Result<Resolved, String> {
        self(task, mode)
    }
}

/// Which registry text processors run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pipeline<'a> {
    /// None (LLM only: "Improve with AI", mode tests).
    Skip,
    /// Every stage.
    All,
    /// Only these stages.
    Stages(&'a [Stage]),
}

/// Whether and how the LLM cleanup runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupStep {
    Off,
    /// Automatic (dictation): only with a mode that has an AI prompt, and only
    /// while the `io.dint.llm-cleanup` plugin is enabled.
    Auto,
    /// Asked for by the user: the mode's prompt, else the generic cleanup
    /// prompt. Ignores the plugin toggle.
    Explicit,
}

/// What happened to the LLM cleanup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanupOutcome {
    /// Not asked for, or nothing to do (no AI prompt, empty text, toggle off).
    NotRun,
    /// Could not run (no provider/model configured).
    Unavailable(String),
    /// Ran, but failed, timed out or the answer was rejected; text unchanged.
    Failed(String),
    /// Applied with this provider kind and model.
    Applied { kind: String, model: String },
}

/// Input of one text job.
#[derive(Debug, Clone)]
pub struct TextJob<'a> {
    pub text: &'a str,
    pub ctx: TextContext,
    pub mode: Option<&'a VoiceMode>,
    /// LLM task for provider resolution (`cleanup`, `autocorrect`, ...).
    pub task: &'a str,
    pub pipeline: Pipeline<'a>,
    pub cleanup: CleanupStep,
    pub budget: Duration,
    pub max_change: f64,
    pub vocabulary: &'a [String],
}

/// Result of a text job.
#[derive(Debug, Clone, PartialEq)]
pub struct TextOutput {
    pub text: String,
    /// Processor ids that changed the text, in order.
    pub changed_by: Vec<String>,
    /// (processor id, error) of skipped processors.
    pub errors: Vec<(String, String)>,
    pub cleanup: CleanupOutcome,
}

impl<'a> TextJob<'a> {
    /// A job with defaults: no pipeline, no cleanup, default limits.
    pub fn new(text: &'a str) -> Self {
        Self {
            text,
            ctx: TextContext::default(),
            mode: None,
            task: "cleanup",
            pipeline: Pipeline::Skip,
            cleanup: CleanupStep::Off,
            budget: DEFAULT_BUDGET,
            max_change: DEFAULT_MAX_CHANGE,
            vocabulary: &[],
        }
    }

    /// Run the job. `registry` may be `None` (no pipeline, toggle treated as
    /// on); `env` `None` means no LLM.
    pub fn run(&self, registry: Option<&RwLock<Registry>>, env: Option<&dyn TextEnv>) -> TextOutput {
        let mut ctx = self.ctx.clone();
        if ctx.voice_mode.is_none() {
            ctx.voice_mode = self.mode.map(|m| m.id.clone());
        }
        let mut out = TextOutput {
            text: self.text.to_owned(),
            changed_by: vec![],
            errors: vec![],
            cleanup: CleanupOutcome::NotRun,
        };

        // 1. Pipeline up to (not including) the correction stage.
        let wants_cleanup = match self.cleanup {
            CleanupStep::Off => false,
            CleanupStep::Auto => {
                self.mode.is_some_and(|m| m.llm.is_some()) && registry.is_none_or(cleanup_enabled)
            }
            CleanupStep::Explicit => true,
        };
        if let Some(reg) = registry {
            let pass =
                run_pass(reg, &out.text, &ctx, self.mode, |s| s < Stage::Correction && self.stage_on(s));
            merge(&mut out, pass);
        }

        // 2. LLM cleanup, no lock held.
        if wants_cleanup && let Some(env) = env {
            out.cleanup = match self.cleanup_text(&out.text, &ctx, env) {
                Ok((text, resolved)) => {
                    if text != out.text {
                        out.changed_by.push(format!("{CLEANUP_PLUGIN_ID}/cleanup"));
                        out.text = text;
                    }
                    CleanupOutcome::Applied { kind: resolved.kind, model: resolved.model }
                }
                Err(e) => e,
            };
            if let CleanupOutcome::Failed(e) | CleanupOutcome::Unavailable(e) = &out.cleanup {
                tracing::info!(mode = ?ctx.voice_mode, %e, "AI cleanup skipped, keeping the text");
            }
        }

        // 3. The rest of the pipeline (other correction processors, finalize).
        if let Some(reg) = registry {
            let pass =
                run_pass(reg, &out.text, &ctx, self.mode, |s| s >= Stage::Correction && self.stage_on(s));
            merge(&mut out, pass);
        }
        out
    }

    fn stage_on(&self, s: Stage) -> bool {
        match self.pipeline {
            Pipeline::Skip => false,
            Pipeline::All => true,
            Pipeline::Stages(list) => list.contains(&s),
        }
    }

    fn cleanup_text(
        &self,
        text: &str,
        ctx: &TextContext,
        env: &dyn TextEnv,
    ) -> Result<(String, Resolved), CleanupOutcome> {
        if text.trim().is_empty() {
            return Err(CleanupOutcome::NotRun);
        }
        let mode = self.mode.filter(|m| m.llm.is_some());
        let resolved = env.resolve(self.task, mode).map_err(CleanupOutcome::Unavailable)?;
        let req = match mode {
            Some(m) => {
                build_request(text, ctx, m, &resolved.model, self.vocabulary).ok_or(CleanupOutcome::NotRun)?
            }
            None => generic_request(text, ctx, &resolved.model, self.vocabulary),
        };
        let answer =
            call_with_timeout(resolved.provider.clone(), req, self.budget).map_err(CleanupOutcome::Failed)?;
        let text = accept(text, &answer, self.max_change).map_err(CleanupOutcome::Failed)?;
        Ok((text, resolved))
    }
}

fn merge(out: &mut TextOutput, pass: PipelineOutput) {
    out.text = pass.text;
    out.changed_by.extend(pass.changed_by);
    out.errors.extend(pass.errors);
}

fn run_pass(
    reg: &RwLock<Registry>,
    text: &str,
    ctx: &TextContext,
    mode: Option<&VoiceMode>,
    stage: impl Fn(Stage) -> bool,
) -> PipelineOutput {
    // Read lock only for the pipeline itself; released before the LLM call.
    let reg = reg.read().unwrap_or_else(|e| e.into_inner());
    reg.run_pipeline_where(text, ctx, &|p| {
        stage(p.stage) && p.plugin != CLEANUP_PLUGIN_ID && processor_selected(mode, p)
    })
}

/// Off only when the cleanup plugin is loaded and switched off (hosts that
/// do not load it, like tests and the CLI, keep the cleanup).
fn cleanup_enabled(reg: &RwLock<Registry>) -> bool {
    let reg = reg.read().unwrap_or_else(|e| e.into_inner());
    !reg.plugins().any(|p| p.manifest.id == CLEANUP_PLUGIN_ID && !p.enabled)
}

/// Whether a voice mode lets processor `p` run.
///
/// * No mode, or a mode without `processors`: every enabled processor runs.
/// * Listed with `enabled = false` (by plugin id or full processor id): off.
/// * Built-in processors run only when the mode lists them (enabled).
/// * Third-party processors run unless the mode switches them off: the user
///   enabled those plugins on purpose and built-in modes cannot know them.
///
/// Processor `params` are not passed on yet.
pub fn processor_selected(mode: Option<&VoiceMode>, p: &ProcessorRef<'_>) -> bool {
    let Some(mode) = mode.filter(|m| !m.processors.is_empty()) else { return true };
    let entry = mode.processors.iter().find(|c| c.id == p.id || c.id == p.plugin);
    match entry {
        Some(c) => c.enabled,
        None => !p.builtin,
    }
}

/// Mode cleanup request: system = the built-in cleanup prompt, user = the mode prompt.
pub fn build_request(
    text: &str,
    ctx: &TextContext,
    mode: &VoiceMode,
    model: &str,
    vocab: &[String],
) -> Option<CompletionRequest> {
    let language = ctx.language.as_deref();
    let app = ctx.target.as_ref().map(|t| t.name.as_deref().unwrap_or(&t.id));
    let user = mode.render_prompt(&PromptVars { text, language, app, vocabulary: vocab })?;
    let style = match mode.style {
        Some(dint_modes::Style::Formal) => "formal",
        Some(dint_modes::Style::Casual) => "casual",
        None => "neutral",
    };
    let system = system_prompt(language.or(mode.language.code()), style, vocab);
    Some(CompletionRequest {
        model: model.to_owned(),
        messages: vec![Message::text(Role::System, system), Message::text(Role::User, user)],
        max_tokens: Some(max_tokens(text)),
        temperature: Some(0.2),
        json_schema: None,
    })
}

/// Generic cleanup request (no voice mode prompt).
pub fn generic_request(text: &str, ctx: &TextContext, model: &str, vocab: &[String]) -> CompletionRequest {
    CompletionRequest {
        model: model.to_owned(),
        messages: vec![
            Message::text(Role::System, system_prompt(ctx.language.as_deref(), "neutral", vocab)),
            Message::text(Role::User, prompts::transcript_block(text)),
        ],
        max_tokens: Some(max_tokens(text)),
        temperature: Some(0.2),
        json_schema: None,
    }
}

fn system_prompt(language: Option<&str>, style: &str, vocab: &[String]) -> String {
    let vars: HashMap<&str, String> = [
        ("language", language.unwrap_or("the language of the text").to_owned()),
        ("style", style.to_owned()),
        ("vocabulary", if vocab.is_empty() { "none".to_owned() } else { vocab.join(", ") }),
    ]
    .into_iter()
    .collect();
    prompts::render(prompts::CLEANUP, &vars)
}

fn max_tokens(text: &str) -> u32 {
    ((text.len() / 2) as u32).clamp(256, 4096)
}

/// Call the provider on its own thread; give up after `budget` (the call
/// is abandoned, not cancelled). Panics become errors.
pub fn call_with_timeout(
    provider: Arc<dyn LlmProvider>,
    req: CompletionRequest,
    budget: Duration,
) -> Result<String, String> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("dint-ai-cleanup".into())
        .spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| provider.complete(&req)));
            let _ = tx.send(match r {
                Ok(r) => r.map(|r| r.text).map_err(|e| e.to_string()),
                Err(_) => Err("AI provider crashed".to_owned()),
            });
        })
        .map_err(|e| e.to_string())?;
    match rx.recv_timeout(budget) {
        Ok(r) => r,
        Err(_) => Err(format!("AI step took longer than {} ms", budget.as_millis())),
    }
}

/// Reject empty answers and big length changes; unwrap `<transcript>` tags.
pub fn accept(input: &str, answer: &str, max_change: f64) -> Result<String, String> {
    let mut out = answer.trim();
    if let Some(inner) = out.strip_prefix("<transcript>").and_then(|s| s.strip_suffix("</transcript>")) {
        out = inner.trim();
    }
    if out.is_empty() {
        return Err("empty answer".into());
    }
    let (a, b) = (input.chars().count() as f64, out.chars().count() as f64);
    // Short inputs vary a lot in relative terms; allow a few characters.
    if a >= 20.0 && ((b - a).abs() / a) > max_change {
        return Err(format!("answer length changed too much ({a} → {b} chars)"));
    }
    Ok(out.to_owned())
}
