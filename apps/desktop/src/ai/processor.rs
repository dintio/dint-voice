//! Built-in `io.dint.llm-cleanup` text processor (Stage::Correction).
//!
//! Runs only when the active voice mode has an LLM prompt and a provider is
//! configured. Any problem (no config, error, timeout, suspicious answer)
//! returns the input unchanged: the user always gets text.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use dint_llm::prompts;
use dint_modes::{PromptVars, VoiceMode};
use dint_plugin::{
    CompletionRequest, LlmProvider, Message, Permission, Plugin, PluginManifest, Registrar, Role, Stage,
    TextContext, TextProcessor,
};

use super::config::{AiShared, Resolved, build_provider, read_key};

pub const PLUGIN_ID: &str = "io.dint.llm-cleanup";

pub struct LlmCleanup {
    manifest: PluginManifest,
    shared: Arc<AiShared>,
}

impl LlmCleanup {
    pub fn new(shared: Arc<AiShared>) -> Self {
        let mut manifest = PluginManifest::builtin(
            PLUGIN_ID,
            "AI cleanup (voice modes)",
            &[Permission::ReadTranscripts, Permission::Network],
        );
        manifest.description = "Rewrites dictations with the AI prompt of the active voice mode.".into();
        Self { manifest, shared }
    }
}

impl Plugin for LlmCleanup {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }
    fn register(&self, r: &mut Registrar<'_>) -> dint_plugin::Result<()> {
        r.text_processor("cleanup", 0, Arc::new(Processor(self.shared.clone())))
    }
}

struct Processor(Arc<AiShared>);

impl TextProcessor for Processor {
    fn stage(&self) -> Stage {
        Stage::Correction
    }

    fn process(&self, text: &str, ctx: &TextContext) -> dint_plugin::Result<String> {
        let Some(mode) = self.0.active_mode() else { return Ok(text.to_owned()) };
        if mode.llm.is_none() || text.trim().is_empty() {
            return Ok(text.to_owned());
        }
        let cfg = self.0.config();
        let resolved = match resolve_for_mode(&self.0, &mode) {
            Ok(r) => r,
            Err(e) => {
                tracing::debug!(%e, mode = %mode.id, "AI cleanup skipped");
                return Ok(text.to_owned());
            }
        };
        let vocab = self.0.vocabulary_terms();
        let budget = Duration::from_millis(u64::from(cfg.settings.cleanup_budget_ms));
        match cleanup(text, ctx, &mode, &resolved, &vocab, budget, cfg.settings.max_length_change) {
            Ok(t) => Ok(t),
            Err(e) => {
                tracing::warn!(%e, mode = %mode.id, "AI cleanup failed, keeping the text");
                Ok(text.to_owned())
            }
        }
    }
}

/// Provider for a mode: its own provider/model if set, else the `cleanup` task.
pub fn resolve_for_mode(shared: &AiShared, mode: &VoiceMode) -> Result<Resolved, String> {
    let cfg = shared.config();
    let llm = mode.llm.as_ref().ok_or("This mode has no AI step")?;
    let mut resolved = match llm.provider.as_deref().filter(|p| !p.is_empty()) {
        Some(kind) if cfg.tasks.get("cleanup").is_none_or(|r| r.kind != kind) => {
            let secrets = shared.secrets();
            let key = read_key(secrets.as_deref(), "llm", kind);
            let base = cfg.settings.base_url_for(kind);
            let provider = build_provider(kind, base.as_deref(), key, &cfg.settings.net())?;
            Resolved { provider, kind: kind.to_owned(), model: String::new() }
        }
        _ => cfg.task("cleanup")?.clone(),
    };
    if let Some(m) = llm.model.as_deref().filter(|m| !m.is_empty()) {
        resolved.model = m.to_owned();
    }
    if resolved.model.is_empty() {
        return Err("No model chosen for AI cleanup".into());
    }
    Ok(resolved)
}

/// Build the cleanup request: system = the built-in cleanup prompt, user = the mode prompt.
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
    let vars: HashMap<&str, String> = [
        ("language", language.or(mode.language.code()).unwrap_or("the language of the text").to_owned()),
        ("style", style.to_owned()),
        ("vocabulary", if vocab.is_empty() { "none".to_owned() } else { vocab.join(", ") }),
    ]
    .into_iter()
    .collect();
    let system = prompts::render(prompts::CLEANUP, &vars);
    Some(CompletionRequest {
        model: model.to_owned(),
        messages: vec![Message::text(Role::System, system), Message::text(Role::User, user)],
        max_tokens: Some(((text.len() / 2) as u32).clamp(256, 4096)),
        temperature: Some(0.2),
        json_schema: None,
    })
}

/// Call the provider within `budget`; validate the answer.
pub fn cleanup(
    text: &str,
    ctx: &TextContext,
    mode: &VoiceMode,
    resolved: &Resolved,
    vocab: &[String],
    budget: Duration,
    max_change: f64,
) -> Result<String, String> {
    let req = build_request(text, ctx, mode, &resolved.model, vocab).ok_or("This mode has no AI step")?;
    let answer = call_with_timeout(resolved.provider.clone(), req, budget)?;
    accept(text, &answer, max_change)
}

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

/// Reject empty answers, wrapped transcripts and big length changes.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::config::{AiConfig, AiSettings};
    use dint_plugin::{CompletionResponse, ModelInfo, PluginError, TargetApp};
    use std::sync::{Mutex, RwLock};

    pub struct FakeLlm {
        pub reply: Result<String, String>,
        pub delay: Duration,
        pub seen: Mutex<Vec<CompletionRequest>>,
    }

    impl LlmProvider for FakeLlm {
        fn name(&self) -> &str {
            "fake"
        }
        fn models(&self) -> dint_plugin::Result<Vec<ModelInfo>> {
            Ok(vec![])
        }
        fn complete(&self, r: &CompletionRequest) -> dint_plugin::Result<CompletionResponse> {
            self.seen.lock().unwrap().push(r.clone());
            std::thread::sleep(self.delay);
            match &self.reply {
                Ok(t) => Ok(CompletionResponse { text: t.clone(), model: r.model.clone() }),
                Err(e) => Err(PluginError::Failed(e.clone())),
            }
        }
    }

    fn fake(reply: Result<&str, &str>, delay_ms: u64) -> Arc<FakeLlm> {
        Arc::new(FakeLlm {
            reply: reply.map(str::to_owned).map_err(str::to_owned),
            delay: Duration::from_millis(delay_ms),
            seen: Mutex::new(vec![]),
        })
    }

    fn shared_with(provider: Option<Arc<FakeLlm>>, mode: Option<VoiceMode>) -> Arc<AiShared> {
        let vocab = dint_plugin::builtin::VocabularyData {
            dictionary: vec![dint_core::DictionaryEntry {
                id: dint_core::Id::new(),
                term: "Sevi".into(),
                variants: vec!["sevvy".into()],
                learned: false,
                updated_at: dint_core::now(),
            }],
            snippets: vec![],
        };
        let shared = Arc::new(AiShared::new(Arc::new(RwLock::new(vocab))));
        let mut cfg = AiConfig {
            settings: AiSettings { cleanup_budget_ms: 300, ..Default::default() },
            ..Default::default()
        };
        if let Some(p) = provider {
            cfg.tasks
                .insert("cleanup".into(), Resolved { provider: p, kind: "openai".into(), model: "m".into() });
        }
        *shared.config.write().unwrap() = cfg;
        shared.set_active_mode(mode);
        shared
    }

    fn email() -> VoiceMode {
        dint_modes::builtin_mode(dint_modes::EMAIL).unwrap()
    }

    fn ctx() -> TextContext {
        TextContext {
            language: Some("nl".into()),
            target: Some(TargetApp {
                id: "com.apple.mail".into(),
                name: Some("Mail".into()),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    const INPUT: &str = "hallo jan ik stuur je morgen de offerte van sevi";

    #[test]
    fn rewrites_with_mode_prompt_and_vocabulary() {
        let llm = fake(Ok("Hallo Jan, ik stuur je morgen de offerte van Sevi."), 0);
        let p = Processor(shared_with(Some(llm.clone()), Some(email())));
        assert_eq!(p.process(INPUT, &ctx()).unwrap(), "Hallo Jan, ik stuur je morgen de offerte van Sevi.");
        let req = llm.seen.lock().unwrap()[0].clone();
        assert_eq!(req.model, "m");
        let text = |m: &Message| match &m.content[0] {
            dint_plugin::ContentPart::Text { text } => text.clone(),
            _ => String::new(),
        };
        let (system, user) = (text(&req.messages[0]), text(&req.messages[1]));
        assert!(system.contains("Language: nl") && system.contains("Sevi"), "{system}");
        assert!(user.contains("<transcript>\nhallo jan") && user.contains("Sevi"), "{user}");
        assert!(!user.contains("{{"), "{user}");
    }

    #[test]
    fn falls_back_on_error_timeout_and_missing_config() {
        let c = ctx();
        for shared in [
            shared_with(Some(fake(Err("boom"), 0)), Some(email())),
            shared_with(Some(fake(Ok("late"), 2000)), Some(email())),
            shared_with(None, Some(email())),
            shared_with(Some(fake(Ok("x"), 0)), None),
            shared_with(
                Some(fake(
                    Ok("Totally different and much much longer answer than asked for, really long"),
                    0,
                )),
                Some(email()),
            ),
            shared_with(Some(fake(Ok("   "), 0)), Some(email())),
        ] {
            let started = std::time::Instant::now();
            assert_eq!(Processor(shared).process(INPUT, &c).unwrap(), INPUT);
            assert!(started.elapsed() < Duration::from_millis(1000));
        }
        // A mode without an LLM step never calls the provider.
        let llm = fake(Ok("changed"), 0);
        let default_mode = dint_modes::builtin_mode(dint_modes::DEFAULT).unwrap();
        assert_eq!(
            Processor(shared_with(Some(llm.clone()), Some(default_mode))).process(INPUT, &c).unwrap(),
            INPUT
        );
        assert!(llm.seen.lock().unwrap().is_empty());
    }

    #[test]
    fn accept_unwraps_and_limits() {
        assert_eq!(accept("abc", "<transcript>Abc.</transcript>", 0.4).unwrap(), "Abc.");
        assert!(accept("abc", "", 0.4).is_err());
        assert!(accept(INPUT, "kort", 0.4).is_err());
    }
}
