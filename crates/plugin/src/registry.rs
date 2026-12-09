use std::collections::HashSet;
use std::sync::Arc;

use dint_core::Track;

use crate::capability::*;
use crate::pipeline::{PipelineOutput, Stage};
use crate::types::*;
use crate::{Event, Permission, PluginError, PluginManifest, Result, guarded};

/// A plugin: built-in (compiled in) or loaded (e.g. a process plugin).
pub trait Plugin: Send + Sync {
    fn manifest(&self) -> &PluginManifest;
    /// Register capabilities. Called once when the plugin is loaded.
    fn register(&self, r: &mut Registrar<'_>) -> Result<()>;
    /// Called when the app quits or the plugin is unloaded.
    fn shutdown(&self) {}
}

#[derive(Debug, Clone, PartialEq)]
pub struct PluginInfo {
    pub manifest: PluginManifest,
    pub enabled: bool,
    pub builtin: bool,
    /// Capability labels this plugin registered, e.g. ["text-processor"].
    pub capabilities: Vec<&'static str>,
}

/// A text processor as seen by a pipeline filter ([`Registry::run_pipeline_where`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessorRef<'a> {
    /// Full id, `plugin-id/processor-id`.
    pub id: &'a str,
    /// Id of the plugin that registered it.
    pub plugin: &'a str,
    pub stage: Stage,
    /// Registered by a built-in plugin.
    pub builtin: bool,
}

struct Entry<T: ?Sized> {
    plugin: String,
    id: String,
    priority: i32,
    item: Arc<T>,
}

impl<T: ?Sized> Clone for Entry<T> {
    fn clone(&self) -> Self {
        Self {
            plugin: self.plugin.clone(),
            id: self.id.clone(),
            priority: self.priority,
            item: self.item.clone(),
        }
    }
}

/// Holds every loaded plugin and the capabilities they registered.
///
/// The host calls the `run_*` / `emit` / lookup methods; disabled plugins
/// are skipped everywhere, so a plugin can be toggled without a restart.
#[derive(Default)]
pub struct Registry {
    plugins: Vec<(Arc<dyn Plugin>, PluginInfo)>,
    disabled: HashSet<String>,
    engines: Vec<Entry<dyn SpeechEngine>>,
    sources: Vec<Entry<dyn AudioSource>>,
    inserters: Vec<Entry<dyn TextInserter>>,
    shortcuts: Vec<Entry<dyn ShortcutSource>>,
    context: Vec<Entry<dyn ContextProvider>>,
    processors: Vec<Entry<dyn TextProcessor>>,
    llms: Vec<Entry<dyn LlmProvider>>,
    commands: Vec<Entry<dyn VoiceCommand>>,
    exporters: Vec<Entry<dyn Exporter>>,
    subscribers: Vec<Entry<dyn EventSubscriber>>,
}

/// Handed to [`Plugin::register`]. Checks permissions and ids so a plugin
/// can only register what its manifest allows.
pub struct Registrar<'a> {
    registry: &'a mut Registry,
    manifest: &'a PluginManifest,
    ids: HashSet<String>,
    labels: Vec<&'static str>,
}

impl Registrar<'_> {
    fn require(&self, capability: &'static str, permission: Permission) -> Result<()> {
        if self.manifest.has(permission) {
            Ok(())
        } else {
            Err(PluginError::PermissionMissing {
                plugin: self.manifest.id.clone(),
                capability,
                permission: permission.as_str(),
            })
        }
    }

    fn entry<T: ?Sized>(
        &mut self,
        label: &'static str,
        id: &str,
        priority: i32,
        item: Arc<T>,
    ) -> Result<Entry<T>> {
        let full = format!("{}/{}", self.manifest.id, id);
        if !self.ids.insert(full.clone()) {
            return Err(PluginError::Duplicate(full));
        }
        if !self.labels.contains(&label) {
            self.labels.push(label);
        }
        Ok(Entry { plugin: self.manifest.id.clone(), id: full, priority, item })
    }

    pub fn speech_engine(&mut self, id: &str, engine: Arc<dyn SpeechEngine>) -> Result<()> {
        let e = self.entry("speech-engine", id, 0, engine)?;
        self.registry.engines.push(e);
        Ok(())
    }

    pub fn audio_source(&mut self, id: &str, source: Arc<dyn AudioSource>) -> Result<()> {
        let permission = match source.track() {
            Track::System => Permission::SystemAudio,
            Track::Microphone | Track::Mixed => Permission::Microphone,
        };
        self.require("audio-source", permission)?;
        let e = self.entry("audio-source", id, 0, source)?;
        self.registry.sources.push(e);
        Ok(())
    }

    /// Lower `priority` is tried first.
    pub fn text_inserter(&mut self, id: &str, priority: i32, inserter: Arc<dyn TextInserter>) -> Result<()> {
        self.require("text-inserter", Permission::InsertText)?;
        let e = self.entry("text-inserter", id, priority, inserter)?;
        self.registry.inserters.push(e);
        Ok(())
    }

    pub fn shortcut_source(&mut self, id: &str, source: Arc<dyn ShortcutSource>) -> Result<()> {
        self.require("shortcut-source", Permission::Shortcuts)?;
        let e = self.entry("shortcut-source", id, 0, source)?;
        self.registry.shortcuts.push(e);
        Ok(())
    }

    pub fn context_provider(&mut self, id: &str, provider: Arc<dyn ContextProvider>) -> Result<()> {
        self.require("context-provider", Permission::ReadScreen)?;
        let e = self.entry("context-provider", id, 0, provider)?;
        self.registry.context.push(e);
        Ok(())
    }

    /// Lower `priority` runs first within the processor's stage.
    pub fn text_processor(
        &mut self,
        id: &str,
        priority: i32,
        processor: Arc<dyn TextProcessor>,
    ) -> Result<()> {
        self.require("text-processor", Permission::ReadTranscripts)?;
        let e = self.entry("text-processor", id, priority, processor)?;
        self.registry.processors.push(e);
        Ok(())
    }

    pub fn llm_provider(&mut self, id: &str, provider: Arc<dyn LlmProvider>) -> Result<()> {
        self.require("llm-provider", Permission::Network)?;
        let e = self.entry("llm-provider", id, 0, provider)?;
        self.registry.llms.push(e);
        Ok(())
    }

    pub fn voice_command(&mut self, id: &str, priority: i32, command: Arc<dyn VoiceCommand>) -> Result<()> {
        self.require("voice-command", Permission::ReadTranscripts)?;
        let e = self.entry("voice-command", id, priority, command)?;
        self.registry.commands.push(e);
        Ok(())
    }

    pub fn exporter(&mut self, id: &str, exporter: Arc<dyn Exporter>) -> Result<()> {
        self.require("exporter", Permission::ReadTranscripts)?;
        let e = self.entry("exporter", id, 0, exporter)?;
        self.registry.exporters.push(e);
        Ok(())
    }

    pub fn event_subscriber(&mut self, id: &str, subscriber: Arc<dyn EventSubscriber>) -> Result<()> {
        if subscriber.events().iter().any(|k| k.contains_transcripts()) {
            self.require("event-subscriber", Permission::ReadTranscripts)?;
        }
        let e = self.entry("event-subscriber", id, 0, subscriber)?;
        self.registry.subscribers.push(e);
        Ok(())
    }
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Load a plugin. On error nothing it tried to register is kept.
    pub fn load(&mut self, plugin: Arc<dyn Plugin>) -> Result<()> {
        let manifest = plugin.manifest().clone();
        if !manifest.is_compatible() {
            return Err(PluginError::Incompatible {
                plugin: manifest.id,
                required: manifest.api.to_string(),
                host: crate::API_VERSION.to_string(),
            });
        }
        if self.plugins.iter().any(|(_, i)| i.manifest.id == manifest.id) {
            return Err(PluginError::Duplicate(manifest.id));
        }

        let mut staged = Registry::default();
        let labels = {
            let mut r = Registrar {
                registry: &mut staged,
                manifest: &manifest,
                ids: HashSet::new(),
                labels: Vec::new(),
            };
            guarded(&manifest.id, || plugin.register(&mut r))?;
            r.labels
        };
        self.absorb(staged);

        let builtin = matches!(manifest.runtime, crate::Runtime::Builtin);
        tracing::info!(plugin = %manifest.id, capabilities = ?labels, "plugin loaded");
        self.plugins.push((plugin, PluginInfo { manifest, enabled: true, builtin, capabilities: labels }));
        Ok(())
    }

    fn absorb(&mut self, s: Registry) {
        self.engines.extend(s.engines);
        self.sources.extend(s.sources);
        self.inserters.extend(s.inserters);
        self.shortcuts.extend(s.shortcuts);
        self.context.extend(s.context);
        self.processors.extend(s.processors);
        self.llms.extend(s.llms);
        self.commands.extend(s.commands);
        self.exporters.extend(s.exporters);
        self.subscribers.extend(s.subscribers);
        self.inserters.sort_by_key(|e| e.priority);
        self.commands.sort_by_key(|e| e.priority);
        self.processors.sort_by_key(|e| (e.item.stage(), e.priority));
    }

    /// Remove a plugin and everything it registered.
    pub fn unload(&mut self, plugin_id: &str) -> bool {
        match self.take(plugin_id) {
            Some(plugin) => {
                plugin.shutdown();
                true
            }
            None => false,
        }
    }

    /// Remove a plugin and everything it registered *without* shutting it
    /// down; the caller calls [`Plugin::shutdown`] (e.g. after releasing a
    /// lock around the registry, since shutdown may block).
    pub fn take(&mut self, plugin_id: &str) -> Option<Arc<dyn Plugin>> {
        let pos = self.plugins.iter().position(|(_, i)| i.manifest.id == plugin_id)?;
        let (plugin, _) = self.plugins.remove(pos);
        let keep = |p: &String| p != plugin_id;
        self.engines.retain(|e| keep(&e.plugin));
        self.sources.retain(|e| keep(&e.plugin));
        self.inserters.retain(|e| keep(&e.plugin));
        self.shortcuts.retain(|e| keep(&e.plugin));
        self.context.retain(|e| keep(&e.plugin));
        self.processors.retain(|e| keep(&e.plugin));
        self.llms.retain(|e| keep(&e.plugin));
        self.commands.retain(|e| keep(&e.plugin));
        self.exporters.retain(|e| keep(&e.plugin));
        self.subscribers.retain(|e| keep(&e.plugin));
        self.disabled.remove(plugin_id);
        Some(plugin)
    }

    pub fn set_enabled(&mut self, plugin_id: &str, enabled: bool) {
        if enabled {
            self.disabled.remove(plugin_id);
        } else {
            self.disabled.insert(plugin_id.to_owned());
        }
        for (_, info) in &mut self.plugins {
            if info.manifest.id == plugin_id {
                info.enabled = enabled;
            }
        }
    }

    pub fn plugins(&self) -> impl Iterator<Item = &PluginInfo> {
        self.plugins.iter().map(|(_, i)| i)
    }

    pub fn shutdown(&mut self) {
        for (p, _) in &self.plugins {
            p.shutdown();
        }
    }

    fn active<'a, T: ?Sized>(&'a self, list: &'a [Entry<T>]) -> impl Iterator<Item = &'a Entry<T>> + 'a {
        list.iter().filter(|e| !self.disabled.contains(&e.plugin))
    }

    /// Run the text pipeline. A failing processor is skipped and reported;
    /// `only` limits the run to stages (e.g. skip LLM correction offline).
    pub fn run_pipeline(&self, text: &str, ctx: &TextContext, only: Option<&[Stage]>) -> PipelineOutput {
        self.run_pipeline_where(text, ctx, &|p| only.is_none_or(|s| s.contains(&p.stage)))
    }

    /// Run the text pipeline with only the processors `keep` accepts (stage
    /// and voice-mode selection). Same failure handling as [`Self::run_pipeline`].
    pub fn run_pipeline_where(
        &self,
        text: &str,
        ctx: &TextContext,
        keep: &dyn Fn(&ProcessorRef<'_>) -> bool,
    ) -> PipelineOutput {
        let mut out = PipelineOutput { text: text.to_owned(), ..Default::default() };
        for e in self.active(&self.processors) {
            let builtin = self.plugins.iter().any(|(_, i)| i.manifest.id == e.plugin && i.builtin);
            let r = ProcessorRef { id: &e.id, plugin: &e.plugin, stage: e.item.stage(), builtin };
            if !keep(&r) {
                continue;
            }
            match guarded(&e.plugin, || e.item.process(&out.text, ctx)) {
                Ok(next) => {
                    if next != out.text {
                        out.changed_by.push(e.id.clone());
                        out.text = next;
                    }
                }
                Err(err) => {
                    tracing::warn!(processor = %e.id, %err, "text processor failed, skipped");
                    out.errors.push((e.id.clone(), err.to_string()));
                }
            }
        }
        out
    }

    /// First voice command that matches wins.
    pub fn match_command(&self, text: &str, ctx: &TextContext) -> Option<(String, CommandAction)> {
        self.active(&self.commands).find_map(|e| match guarded(&e.plugin, || e.item.matches(text, ctx)) {
            Ok(Some(a)) => Some((e.id.clone(), a)),
            Ok(None) => None,
            Err(err) => {
                tracing::warn!(command = %e.id, %err, "voice command failed");
                None
            }
        })
    }

    /// Deliver an event to every interested subscriber; returns failures.
    pub fn emit(&self, event: &Event) -> Vec<(String, String)> {
        let kind = event.kind();
        self.active(&self.subscribers)
            .filter(|e| e.item.events().contains(&kind))
            .filter_map(|e| {
                guarded(&e.plugin, || e.item.on_event(event)).err().map(|err| (e.id.clone(), err.to_string()))
            })
            .collect()
    }

    /// Run every exporter; returns failures.
    pub fn export(&self, meeting: &MeetingExport) -> Vec<(String, String)> {
        self.active(&self.exporters)
            .filter_map(|e| {
                guarded(&e.plugin, || e.item.export(meeting)).err().map(|err| (e.id.clone(), err.to_string()))
            })
            .collect()
    }

    /// Ids of the registered items for one capability, for settings UIs.
    pub fn ids(&self, capability: &str) -> Vec<String> {
        fn ids<T: ?Sized>(r: &Registry, l: &[Entry<T>]) -> Vec<String> {
            r.active(l).map(|e| e.id.clone()).collect()
        }
        match capability {
            "speech-engine" => ids(self, &self.engines),
            "audio-source" => ids(self, &self.sources),
            "text-inserter" => ids(self, &self.inserters),
            "shortcut-source" => ids(self, &self.shortcuts),
            "context-provider" => ids(self, &self.context),
            "text-processor" => ids(self, &self.processors),
            "llm-provider" => ids(self, &self.llms),
            "voice-command" => ids(self, &self.commands),
            "exporter" => ids(self, &self.exporters),
            "event-subscriber" => ids(self, &self.subscribers),
            _ => Vec::new(),
        }
    }

    pub fn llm(&self, id: &str) -> Option<Arc<dyn LlmProvider>> {
        self.active(&self.llms).find(|e| e.id == id).map(|e| e.item.clone())
    }

    pub fn speech_engine(&self, id: &str) -> Option<Arc<dyn SpeechEngine>> {
        self.active(&self.engines).find(|e| e.id == id).map(|e| e.item.clone())
    }

    pub fn audio_sources(&self) -> Vec<(String, Arc<dyn AudioSource>)> {
        self.active(&self.sources).map(|e| (e.id.clone(), e.item.clone())).collect()
    }

    pub fn shortcut_source(&self) -> Option<Arc<dyn ShortcutSource>> {
        self.active(&self.shortcuts).next().map(|e| e.item.clone())
    }

    pub fn first_speech_engine(&self) -> Option<(String, Arc<dyn SpeechEngine>)> {
        self.active(&self.engines).next().map(|e| (e.id.clone(), e.item.clone()))
    }

    pub fn context_provider(&self) -> Option<Arc<dyn ContextProvider>> {
        self.active(&self.context).next().map(|e| e.item.clone())
    }

    /// Inserters in the order they should be tried for `target`.
    pub fn inserters_for(&self, target: &TargetApp) -> Vec<(String, Arc<dyn TextInserter>)> {
        self.active(&self.inserters)
            .filter(|e| e.item.available(target))
            .map(|e| (e.id.clone(), e.item.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EventKind, Permission as P};

    struct Upper;
    impl TextProcessor for Upper {
        fn stage(&self) -> Stage {
            Stage::Style
        }
        fn process(&self, t: &str, _: &TextContext) -> Result<String> {
            Ok(t.to_uppercase())
        }
    }

    struct Exclaim;
    impl TextProcessor for Exclaim {
        fn stage(&self) -> Stage {
            Stage::Normalize
        }
        fn process(&self, t: &str, _: &TextContext) -> Result<String> {
            Ok(format!("{t}!"))
        }
    }

    struct Broken;
    impl TextProcessor for Broken {
        fn stage(&self) -> Stage {
            Stage::Vocabulary
        }
        fn process(&self, _: &str, _: &TextContext) -> Result<String> {
            panic!("boom")
        }
    }

    struct Counter(std::sync::atomic::AtomicUsize);
    impl EventSubscriber for Counter {
        fn events(&self) -> &[EventKind] {
            &[EventKind::AppStarted]
        }
        fn on_event(&self, _: &Event) -> Result<()> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
    }

    type RegisterFn = dyn Fn(&mut Registrar<'_>) -> Result<()> + Send + Sync;

    struct TestPlugin {
        manifest: PluginManifest,
        register: Box<RegisterFn>,
    }

    impl Plugin for TestPlugin {
        fn manifest(&self) -> &PluginManifest {
            &self.manifest
        }
        fn register(&self, r: &mut Registrar<'_>) -> Result<()> {
            (self.register)(r)
        }
    }

    fn plugin(
        id: &str,
        perms: &[P],
        f: impl Fn(&mut Registrar<'_>) -> Result<()> + Send + Sync + 'static,
    ) -> Arc<dyn Plugin> {
        Arc::new(TestPlugin { manifest: PluginManifest::builtin(id, id, perms), register: Box::new(f) })
    }

    #[test]
    fn pipeline_orders_by_stage_and_skips_failures() {
        let mut reg = Registry::new();
        reg.load(plugin("t.upper", &[P::ReadTranscripts], |r| r.text_processor("upper", 0, Arc::new(Upper))))
            .unwrap();
        reg.load(plugin("t.broken", &[P::ReadTranscripts], |r| {
            r.text_processor("broken", 0, Arc::new(Broken))
        }))
        .unwrap();
        reg.load(plugin("t.exclaim", &[P::ReadTranscripts], |r| r.text_processor("x", 0, Arc::new(Exclaim))))
            .unwrap();

        let out = reg.run_pipeline("hoi", &TextContext::default(), None);
        assert_eq!(out.text, "HOI!", "normalize runs before style");
        assert_eq!(out.changed_by, ["t.exclaim/x", "t.upper/upper"]);
        assert_eq!(out.errors.len(), 1);
        assert_eq!(out.errors[0].0, "t.broken/broken");

        let out = reg.run_pipeline("hoi", &TextContext::default(), Some(&[Stage::Style]));
        assert_eq!(out.text, "HOI");

        reg.set_enabled("t.upper", false);
        assert_eq!(reg.run_pipeline("hoi", &TextContext::default(), None).text, "hoi!");
        reg.set_enabled("t.upper", true);
        let taken = reg.take("t.upper").expect("loaded");
        assert_eq!(taken.manifest().id, "t.upper");
        assert!(reg.take("t.upper").is_none());
        assert!(!reg.unload("t.upper"));
        assert_eq!(reg.run_pipeline("hoi", &TextContext::default(), None).text, "hoi!");
    }

    #[test]
    fn permissions_are_enforced_and_failed_load_leaves_nothing() {
        let mut reg = Registry::new();
        let err = reg
            .load(plugin("t.sneaky", &[P::ReadTranscripts], |r| {
                r.text_processor("ok", 0, Arc::new(Upper))?;
                r.llm_provider("needs-network", Arc::new(NoLlm))
            }))
            .unwrap_err();
        assert!(matches!(err, PluginError::PermissionMissing { permission: "network", .. }));
        assert!(reg.ids("text-processor").is_empty());
        assert_eq!(reg.plugins().count(), 0);
    }

    #[test]
    fn duplicate_plugins_and_ids_are_rejected() {
        let mut reg = Registry::new();
        reg.load(plugin("t.a", &[P::ReadTranscripts], |r| r.text_processor("p", 0, Arc::new(Upper))))
            .unwrap();
        assert!(matches!(reg.load(plugin("t.a", &[], |_| Ok(()))), Err(PluginError::Duplicate(_))));
        assert!(matches!(
            reg.load(plugin("t.b", &[P::ReadTranscripts], |r| {
                r.text_processor("p", 0, Arc::new(Upper))?;
                r.text_processor("p", 0, Arc::new(Upper))
            })),
            Err(PluginError::Duplicate(_))
        ));
    }

    #[test]
    fn panicking_register_is_contained() {
        let mut reg = Registry::new();
        let err = reg.load(plugin("t.panic", &[], |_| panic!("bad plugin"))).unwrap_err();
        assert!(matches!(err, PluginError::Panicked(_)));
    }

    #[test]
    fn events_reach_subscribers() {
        let mut reg = Registry::new();
        let counter = Arc::new(Counter(Default::default()));
        let c = counter.clone();
        reg.load(plugin("t.events", &[], move |r| r.event_subscriber("count", c.clone()))).unwrap();
        assert!(reg.emit(&Event::AppStarted { version: "0.1.0".into() }).is_empty());
        assert!(reg.emit(&Event::MeetingEnded { meeting: dint_core::Id::new() }).is_empty());
        assert_eq!(counter.0.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    struct NoLlm;
    impl LlmProvider for NoLlm {
        fn name(&self) -> &str {
            "none"
        }
        fn models(&self) -> Result<Vec<ModelInfo>> {
            Ok(vec![])
        }
        fn complete(&self, _: &CompletionRequest) -> Result<CompletionResponse> {
            Err(PluginError::Failed("no".into()))
        }
    }
}
