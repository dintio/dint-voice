use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use dint_modes::{LlmStep, ProcessorConfig, VoiceMode};
use dint_net::NetConfig;
use dint_plugin::{
    CompletionRequest, CompletionResponse, ContentPart, LlmProvider, ModelInfo, Permission as P, Plugin,
    PluginError, PluginManifest, Registrar, Registry, Stage, TargetApp, TextContext, TextProcessor,
};
use dint_secrets::MemoryStore;

use super::*;

// ---------- fakes ----------

/// Records requests; optionally checks the registry is not locked.
struct FakeLlm {
    reply: Result<String, String>,
    delay: Duration,
    seen: Mutex<Vec<CompletionRequest>>,
    registry: Option<Arc<RwLock<Registry>>>,
    lock_free: Mutex<Vec<bool>>,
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
        if let Some(reg) = &self.registry {
            self.lock_free.lock().unwrap().push(reg.try_write().is_ok());
        }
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
        registry: None,
        lock_free: Mutex::new(vec![]),
    })
}

fn resolved(p: Arc<FakeLlm>) -> Resolved {
    Resolved { provider: p, kind: "openai".into(), model: "m".into() }
}

struct Proc(Stage, &'static str);
impl TextProcessor for Proc {
    fn stage(&self) -> Stage {
        self.0
    }
    fn process(&self, t: &str, _: &TextContext) -> dint_plugin::Result<String> {
        Ok(format!("{t}{}", self.1))
    }
}

/// Records the voice mode it sees.
struct SeesMode(Arc<Mutex<Vec<Option<String>>>>);
impl TextProcessor for SeesMode {
    fn stage(&self) -> Stage {
        Stage::Finalize
    }
    fn process(&self, t: &str, ctx: &TextContext) -> dint_plugin::Result<String> {
        self.0.lock().unwrap().push(ctx.voice_mode.clone());
        Ok(t.to_owned())
    }
}

type RegisterFn = dyn Fn(&mut Registrar<'_>) -> dint_plugin::Result<()> + Send + Sync;
struct TestPlugin(PluginManifest, Box<RegisterFn>);
impl Plugin for TestPlugin {
    fn manifest(&self) -> &PluginManifest {
        &self.0
    }
    fn register(&self, r: &mut Registrar<'_>) -> dint_plugin::Result<()> {
        (self.1)(r)
    }
}

fn builtin(
    id: &str,
    f: impl Fn(&mut Registrar<'_>) -> dint_plugin::Result<()> + Send + Sync + 'static,
) -> Arc<dyn Plugin> {
    Arc::new(TestPlugin(PluginManifest::builtin(id, id, &[P::ReadTranscripts]), Box::new(f)))
}

/// Built-ins: `io.dint.normalize` (+N), `io.dint.style` (+S), `io.dint.final`
/// (records the mode), plus the cleanup plugin.
fn registry(seen: Arc<Mutex<Vec<Option<String>>>>) -> Arc<RwLock<Registry>> {
    let mut reg = Registry::new();
    reg.load(builtin("io.dint.normalize", |r| {
        r.text_processor("p", 0, Arc::new(Proc(Stage::Normalize, "+N")))
    }))
    .unwrap();
    reg.load(builtin("io.dint.style", |r| r.text_processor("p", 0, Arc::new(Proc(Stage::Style, "+S")))))
        .unwrap();
    reg.load(builtin("io.dint.final", move |r| r.text_processor("p", 0, Arc::new(SeesMode(seen.clone())))))
        .unwrap();
    reg.load(Arc::new(CleanupPlugin::default())).unwrap();
    Arc::new(RwLock::new(reg))
}

fn mode_with_llm() -> VoiceMode {
    let mut m = VoiceMode::new("mail", "Mail", "Mail");
    m.llm = Some(LlmStep { prompt: "Fix: <transcript>{{text}}</transcript>".into(), ..Default::default() });
    m
}

fn text_of(req: &CompletionRequest, i: usize) -> String {
    match &req.messages[i].content[0] {
        ContentPart::Text { text } => text.clone(),
        _ => String::new(),
    }
}

const LONG: &str = "hallo jan ik stuur je morgen de offerte";

// ---------- text job ----------

#[test]
fn pipeline_then_cleanup_then_finalize_without_lock() {
    let seen = Arc::new(Mutex::new(vec![]));
    let reg = registry(seen.clone());
    let llm = Arc::new(FakeLlm {
        registry: Some(reg.clone()),
        ..Arc::try_unwrap(fake(Ok("Hallo Jan, ik stuur je morgen de offerte."), 0)).ok().unwrap()
    });
    let l = llm.clone();
    let env = move |task: &str, mode: Option<&VoiceMode>| {
        assert_eq!(task, "cleanup");
        assert_eq!(mode.map(|m| m.id.as_str()), Some("mail"));
        Ok(resolved(l.clone()))
    };
    let mode = mode_with_llm();
    let vocab = vec!["Sevi".to_owned()];
    let job = TextJob {
        ctx: TextContext { language: Some("nl".into()), ..Default::default() },
        mode: Some(&mode),
        pipeline: Pipeline::All,
        cleanup: CleanupStep::Auto,
        vocabulary: &vocab,
        ..TextJob::new(LONG)
    };
    let out = job.run(Some(&reg), Some(&env));
    assert_eq!(out.text, "Hallo Jan, ik stuur je morgen de offerte.");
    assert_eq!(out.cleanup, CleanupOutcome::Applied { kind: "openai".into(), model: "m".into() });
    assert_eq!(
        out.changed_by,
        ["io.dint.normalize/p", "io.dint.style/p", "io.dint.llm-cleanup/cleanup"],
        "pipeline ran before the cleanup"
    );
    let req = llm.seen.lock().unwrap()[0].clone();
    assert!(text_of(&req, 1).contains(&format!("{LONG}+N+S")), "cleanup got the pipeline output");
    assert!(text_of(&req, 0).contains("Language: nl") && text_of(&req, 0).contains("Sevi"));
    assert_eq!(*llm.lock_free.lock().unwrap(), [true], "registry lock not held during the LLM call");
    assert_eq!(*seen.lock().unwrap(), [Some("mail".to_owned())], "mode passed explicitly in the context");
}

#[test]
fn falls_back_on_timeout_error_and_guard() {
    let reg = registry(Arc::default());
    let mode = mode_with_llm();
    for (llm, why) in [
        (fake(Ok("late"), 1500), "longer than"),
        (fake(Err("boom"), 0), "boom"),
        (fake(Ok("   "), 0), "empty"),
        (fake(Ok("A totally different and very much longer answer than the speaker ever said"), 0), "length"),
    ] {
        let env = move |_: &str, _: Option<&VoiceMode>| Ok(resolved(llm.clone()));
        let job = TextJob {
            mode: Some(&mode),
            pipeline: Pipeline::All,
            cleanup: CleanupStep::Auto,
            budget: Duration::from_millis(200),
            ..TextJob::new(LONG)
        };
        let started = Instant::now();
        let out = job.run(Some(&reg), Some(&env));
        assert!(started.elapsed() < Duration::from_millis(1000), "budget respected");
        assert_eq!(out.text, format!("{LONG}+N+S"), "pipeline text kept");
        assert!(matches!(&out.cleanup, CleanupOutcome::Failed(e) if e.contains(why)), "{:?}", out.cleanup);
    }
    // No provider configured.
    let env = |_: &str, _: Option<&VoiceMode>| Err::<Resolved, _>("No AI provider configured".to_owned());
    let job = TextJob { mode: Some(&mode), cleanup: CleanupStep::Auto, ..TextJob::new(LONG) };
    let out = job.run(Some(&reg), Some(&env));
    assert_eq!(out.text, LONG);
    assert!(matches!(out.cleanup, CleanupOutcome::Unavailable(_)));
}

#[test]
fn accept_unwraps_and_limits() {
    assert_eq!(accept("abc", "<transcript>Abc.</transcript>", 0.4).unwrap(), "Abc.");
    assert!(accept("abc", "", 0.4).is_err());
    assert!(accept(LONG, "kort", 0.4).is_err());
    assert!(accept(LONG, "kort", 10.0).is_ok(), "a larger max_change is honoured");
}

#[test]
fn auto_cleanup_needs_a_prompt_and_the_plugin_toggle() {
    let reg = registry(Arc::default());
    let llm = fake(Ok("changed text that is long enough"), 0);
    let l = llm.clone();
    let env = move |_: &str, _: Option<&VoiceMode>| Ok(resolved(l.clone()));
    let plain = VoiceMode::new("plain", "P", "P");
    let job = TextJob { mode: Some(&plain), cleanup: CleanupStep::Auto, ..TextJob::new(LONG) };
    assert_eq!(job.run(Some(&reg), Some(&env)).cleanup, CleanupOutcome::NotRun, "no AI prompt");

    let mode = mode_with_llm();
    reg.write().unwrap().set_enabled(CLEANUP_PLUGIN_ID, false);
    let job = TextJob { mode: Some(&mode), cleanup: CleanupStep::Auto, ..TextJob::new(LONG) };
    assert_eq!(job.run(Some(&reg), Some(&env)).cleanup, CleanupOutcome::NotRun, "plugin switched off");
    assert!(llm.seen.lock().unwrap().is_empty());

    // Explicit ("Improve with AI") ignores the toggle; without a mode prompt
    // it uses the generic cleanup prompt.
    let job = TextJob { cleanup: CleanupStep::Explicit, ..TextJob::new(LONG) };
    let out = job.run(Some(&reg), Some(&env));
    assert!(matches!(out.cleanup, CleanupOutcome::Applied { .. }));
    let req = llm.seen.lock().unwrap()[0].clone();
    assert!(text_of(&req, 1).starts_with("<transcript>\n"), "{}", text_of(&req, 1));
}

#[test]
fn voice_mode_processors_select_the_pipeline() {
    let seen = Arc::new(Mutex::new(vec![]));
    let reg = registry(seen.clone());
    let run = |mode: &VoiceMode| {
        TextJob { mode: Some(mode), pipeline: Pipeline::All, ..TextJob::new("a") }.run(Some(&reg), None).text
    };
    let mut m = VoiceMode::new("x", "X", "X");
    assert_eq!(run(&m), "a+N+S", "no processors listed: everything runs");
    m.processors = vec![ProcessorConfig::new("io.dint.normalize")];
    assert_eq!(run(&m), "a+N", "unlisted built-ins are off");
    m.processors.push(ProcessorConfig { enabled: false, ..ProcessorConfig::new("io.dint.normalize") });
    m.processors.remove(0);
    m.processors.push(ProcessorConfig::new("io.dint.style/p"));
    assert_eq!(run(&m), "a+S", "full processor ids work, enabled=false switches off");

    let third =
        dint_plugin::ProcessorRef { id: "com.x/p", plugin: "com.x", stage: Stage::Style, builtin: false };
    assert!(processor_selected(Some(&m), &third), "third-party runs unless listed off");
    m.processors.push(ProcessorConfig { enabled: false, ..ProcessorConfig::new("com.x") });
    assert!(!processor_selected(Some(&m), &third));

    // Stage selection (live dictation runs Normalize only).
    let out = TextJob { pipeline: Pipeline::Stages(&[Stage::Normalize]), ..TextJob::new("a") }
        .run(Some(&reg), None);
    assert_eq!(out.text, "a+N");
    assert_eq!(
        *seen.lock().unwrap(),
        [Some("x".to_owned())],
        "finalize ran once (unlisted built-in later) and saw the mode"
    );
}

#[test]
fn no_global_state_between_jobs() {
    let reg = registry(Arc::default());
    let calls = Arc::new(Mutex::new(vec![]));
    let c = calls.clone();
    let env = move |_: &str, mode: Option<&VoiceMode>| {
        c.lock().unwrap().push(mode.map(|m| m.id.clone()));
        Ok(resolved(fake(Ok("Cleaned text for the mode here."), 0)))
    };
    let a = mode_with_llm();
    let b = VoiceMode { id: "other".into(), ..mode_with_llm() };
    let threads: Vec<_> = [a, b]
        .into_iter()
        .map(|m| {
            let (reg, env) = (reg.clone(), env.clone());
            std::thread::spawn(move || {
                TextJob { mode: Some(&m), cleanup: CleanupStep::Auto, ..TextJob::new(LONG) }
                    .run(Some(&reg), Some(&env))
                    .cleanup
            })
        })
        .collect();
    for t in threads {
        assert!(matches!(t.join().unwrap(), CleanupOutcome::Applied { .. }));
    }
    let mut seen = calls.lock().unwrap().clone();
    seen.sort();
    assert_eq!(seen, [Some("mail".to_owned()), Some("other".to_owned())]);
    // A job without a mode never sees one.
    TextJob { cleanup: CleanupStep::Explicit, ..TextJob::new(LONG) }.run(Some(&reg), Some(&env));
    assert_eq!(calls.lock().unwrap().last().unwrap(), &None);
}

// ---------- resolver ----------

type Built = Arc<Mutex<Vec<(String, Option<String>)>>>;

fn counting() -> (Resolver, Arc<AtomicUsize>, Built) {
    let n = Arc::new(AtomicUsize::new(0));
    let built = Arc::new(Mutex::new(vec![]));
    let (n2, b2) = (n.clone(), built.clone());
    let r = Resolver::with_builder(
        move |kind: &str, base: Option<&str>, key: Option<String>, net: &NetConfig| {
            n2.fetch_add(1, Ordering::SeqCst);
            b2.lock().unwrap().push((kind.to_owned(), base.map(str::to_owned)));
            build_provider(kind, base, key, net)
        },
    );
    (r, n, built)
}

fn settings() -> AiSettings {
    AiSettings {
        provider: "openai".into(),
        model: "gpt-4o-mini".into(),
        base_url: "https://gw.example.com/v1".into(),
        ..Default::default()
    }
}

#[test]
fn resolves_task_overrides_and_reports_missing_config() {
    let secrets = Arc::new(MemoryStore::new());
    let dyn_s: Arc<dyn dint_secrets::SecretStore> = secrets.clone();
    let (r, _, _) = counting();
    let mut s = settings();
    assert!(
        r.resolve(&s, Some(&dyn_s), "cleanup", &Overrides::default()).unwrap_err().contains("key missing")
    );
    write_key(secrets.as_ref(), "llm", "openai", "sk-xyz").unwrap();
    let c = r.resolve(&s, Some(&dyn_s), "cleanup", &Overrides::default()).unwrap();
    assert_eq!((c.kind.as_str(), c.model.as_str()), ("openai", "gpt-4o-mini"));

    s.tasks.insert("summary".into(), TaskOverride { provider: "ollama".into(), model: "llama3".into() });
    let sum = r.resolve(&s, Some(&dyn_s), "summary", &Overrides::default()).unwrap();
    assert_eq!((sum.kind.as_str(), sum.model.as_str()), ("ollama", "llama3"));
    assert_eq!(r.resolve(&s, Some(&dyn_s), "nonsense", &Overrides::default()).unwrap().kind, "openai");

    s.local_only = true;
    assert!(
        r.resolve(&s, Some(&dyn_s), "cleanup", &Overrides::default()).unwrap_err().contains("Local-only")
    );
    assert!(r.resolve(&s, Some(&dyn_s), "summary", &Overrides::default()).is_ok(), "ollama is local");
    assert!(r.resolve(&AiSettings::default(), Some(&dyn_s), "cleanup", &Overrides::default()).is_err());

    let no_model = AiSettings { model: String::new(), ..settings() };
    assert!(
        r.resolve(&no_model, Some(&dyn_s), "cleanup", &Overrides::default())
            .unwrap_err()
            .contains("No model")
    );
}

#[test]
fn mode_override_and_base_url_rule() {
    let secrets = Arc::new(MemoryStore::new());
    let dyn_s: Arc<dyn dint_secrets::SecretStore> = secrets.clone();
    write_key(secrets.as_ref(), "llm", "openai", "sk-1").unwrap();
    write_key(secrets.as_ref(), "llm", "anthropic", "sk-ant-1").unwrap();
    let (r, _, built) = counting();
    let s = settings();
    let mut mode = mode_with_llm();
    assert_eq!(r.resolve_for_mode(&s, Some(&dyn_s), Some(&mode)).unwrap().model, "gpt-4o-mini");

    mode.llm.as_mut().unwrap().model = Some("gpt-4.1".into());
    let x = r.resolve_for_mode(&s, Some(&dyn_s), Some(&mode)).unwrap();
    assert_eq!((x.kind.as_str(), x.model.as_str()), ("openai", "gpt-4.1"), "mode model wins");

    mode.llm.as_mut().unwrap().provider = Some("anthropic".into());
    mode.llm.as_mut().unwrap().model = None;
    assert!(r.resolve_for_mode(&s, Some(&dyn_s), Some(&mode)).unwrap_err().contains("No model"));
    mode.llm.as_mut().unwrap().model = Some("claude".into());
    let x = r.resolve_for_mode(&s, Some(&dyn_s), Some(&mode)).unwrap();
    assert_eq!((x.kind.as_str(), x.model.as_str()), ("anthropic", "claude"));

    // Self-hosted kinds borrow the configured URL even when not global.
    mode.llm.as_mut().unwrap().provider = Some("custom".into());
    let x = r.resolve_for_mode(&s, Some(&dyn_s), Some(&mode)).unwrap();
    assert_eq!(x.kind, "custom", "custom override works (used to fail: base URL missing)");
    let mut lite = s.clone();
    lite.tasks.insert("summary".into(), TaskOverride { provider: "litellm".into(), model: "x".into() });
    r.resolve(&lite, Some(&dyn_s), "summary", &Overrides::default()).unwrap();

    let b = built.lock().unwrap().clone();
    let url = Some("https://gw.example.com/v1".to_owned());
    assert!(b.contains(&("openai".into(), url.clone())), "global provider gets the URL");
    assert!(b.contains(&("anthropic".into(), None)), "public kinds keep their default URL");
    assert!(b.contains(&("custom".into(), url.clone())));
    assert!(b.contains(&("litellm".into(), url)));
    assert_eq!(s.base_url_for("cliproxy").as_deref(), Some("http://127.0.0.1:8317/v1"));

    // Explicit base URL (Settings "Test" before saving) wins.
    let o = Overrides { base_url: Some("http://127.0.0.1:9/v1".into()), ..Default::default() };
    r.resolve(&s, Some(&dyn_s), "cleanup", &o).unwrap();
    assert!(built.lock().unwrap().contains(&("openai".into(), Some("http://127.0.0.1:9/v1".into()))));
}

#[test]
fn providers_are_cached_per_kind_url_and_key() {
    let secrets = Arc::new(MemoryStore::new());
    let dyn_s: Arc<dyn dint_secrets::SecretStore> = secrets.clone();
    write_key(secrets.as_ref(), "llm", "openai", "sk-1").unwrap();
    let (r, n, _) = counting();
    let s = settings();
    let a = r.resolve(&s, Some(&dyn_s), "cleanup", &Overrides::default()).unwrap();
    let b = r.resolve(&s, Some(&dyn_s), "summary", &Overrides::default()).unwrap();
    let mode = VoiceMode {
        llm: Some(LlmStep { model: Some("o".into()), ..mode_with_llm().llm.unwrap() }),
        ..mode_with_llm()
    };
    let c = r.resolve_for_mode(&s, Some(&dyn_s), Some(&mode)).unwrap();
    assert_eq!(n.load(Ordering::SeqCst), 1, "same kind + URL + key: one provider");
    assert!(Arc::ptr_eq(&a.provider, &b.provider) && Arc::ptr_eq(&a.provider, &c.provider));

    write_key(secrets.as_ref(), "llm", "openai", "sk-2").unwrap();
    r.resolve(&s, Some(&dyn_s), "cleanup", &Overrides::default()).unwrap();
    assert_eq!(n.load(Ordering::SeqCst), 2, "new key, new provider");
    let other = AiSettings { base_url: "https://other.example.com/v1".into(), ..s };
    r.resolve(&other, Some(&dyn_s), "cleanup", &Overrides::default()).unwrap();
    assert_eq!((n.load(Ordering::SeqCst), r.cached()), (3, 3));
    r.clear();
    assert_eq!(r.cached(), 0);
}

#[test]
fn stt_choice_is_shared_and_needs_consent() {
    let mut s = AiSettings::default();
    let has = |e: &str| e == "io.dint.stt.openai/cloud";
    assert_eq!(stt_choice(&s, &has), None, "local by default");
    s.stt_engine = "cloud".into();
    assert_eq!(stt_choice(&s, &has), None, "no consent");
    s.stt_consent = true;
    assert_eq!(
        stt_choice(&s, &has),
        Some(SttChoice { engine: "io.dint.stt.openai/cloud".into(), model: "whisper-1".into() })
    );
    assert_eq!(stt_choice(&s, &|_| false), None, "engine not registered");

    let secrets = MemoryStore::new();
    assert!(resolve_stt(&s, Some(&secrets)).is_err(), "no key");
    write_key(&secrets, "stt", "openai", "sk-1").unwrap();
    let stt = resolve_stt(&s, Some(&secrets)).unwrap().unwrap();
    assert_eq!(stt.manifest().id, "io.dint.stt.openai");
    s.local_only = true;
    assert!(resolve_stt(&s, Some(&secrets)).is_err());
    assert!(cliproxy_management(&s, Some(&secrets)).is_err(), "off by default");
}

#[test]
fn context_mode_travels_to_process_plugins() {
    let ctx = TextContext {
        voice_mode: Some("email".into()),
        target: Some(TargetApp { id: "a".into(), ..Default::default() }),
        ..Default::default()
    };
    let json = serde_json::to_value(&ctx).unwrap();
    assert_eq!(json["voice_mode"], "email");
    let none = serde_json::to_value(TextContext::default()).unwrap();
    assert!(none.get("voice_mode").is_none(), "omitted when unset (old plugins unaffected)");
    let old: TextContext =
        serde_json::from_str(r#"{"mode":"dictation","language":null,"target":null,"text_before":null}"#)
            .unwrap();
    assert_eq!(old.voice_mode, None);
}
