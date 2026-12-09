//! Voice mode selection per dictation and the per-session config hook.

use dint_dictation::DictationConfig;
use dint_modes::{InsertMode, TargetInfo, VoiceMode};
use dint_plugin::TargetApp;
use dint_store::Store;

use super::config::AiSettings;

/// Registry id of the cloud STT engine for a provider.
pub fn cloud_engine_id(provider: &str) -> String {
    format!("io.dint.stt.{provider}/cloud")
}

/// Pick the voice mode for `target`: manual override, else rules (if
/// `modes.auto_select`), else `modes.default`.
pub fn select_for_target(
    store: &Store,
    target: Option<&TargetApp>,
    override_mode: Option<&str>,
) -> VoiceMode {
    let rules = dint_modes::load_rules(store).unwrap_or_else(|_| dint_modes::default_rules());
    let auto = store.get(&dint_store::keys::MODES_AUTO_SELECT).unwrap_or(true);
    let fallback = dint_modes::default_mode_id(store).unwrap_or_else(|_| dint_modes::DEFAULT.to_owned());
    let info = target.filter(|t| !t.id.is_empty()).map(|t| TargetInfo {
        app_id: &t.id,
        url_host: t.url_host.as_deref(),
        window_title: t.window_title.as_deref(),
    });
    let rules_used: &[dint_modes::AppRule] = if auto { &rules } else { &[] };
    let choice = dint_modes::select_mode(info.as_ref(), rules_used, override_mode, &fallback);
    tracing::debug!(mode = choice.mode, reason = ?choice.reason, "voice mode selected");
    dint_modes::mode_or_default(store, choice.mode)
        .unwrap_or_else(|_| dint_modes::builtin_mode(dint_modes::DEFAULT).expect("default mode"))
}

/// Apply a mode (and the STT choice) to one session's config.
///
/// * language lock → `languages = [code]`
/// * engine: mode override, else cloud STT when enabled and registered
/// * a mode with an AI step finishes after release so the cleanup can run
/// * `insert = none | clipboard` keeps the text in the history only (the
///   clipboard is never written without the user's explicit action)
pub fn apply_mode(
    config: &mut DictationConfig,
    mode: &VoiceMode,
    ai: &AiSettings,
    has_engine: &dyn Fn(&str) -> bool,
) {
    if let Some(code) = mode.language.code() {
        config.languages = vec![code.to_owned()];
    }
    let cloud = cloud_engine_id(&ai.stt_cloud);
    if let Some(engine) = mode.engine.as_deref().filter(|e| has_engine(e)) {
        config.engine = Some(engine.to_owned());
        if let Some(m) = &mode.model {
            config.model = m.clone();
        }
    } else if ai.stt_engine == "cloud" && ai.stt_consent && has_engine(&cloud) {
        config.engine = Some(cloud);
        config.model = ai.stt_cloud_model.clone();
        config.live = false;
    }
    match mode.insert.mode {
        InsertMode::Live => {}
        InsertMode::AfterRelease => {
            if mode.llm.is_some() {
                config.live = false;
            }
        }
        InsertMode::Clipboard | InsertMode::None => {
            config.insert = false;
            config.live = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(id: &str, host: Option<&str>) -> TargetApp {
        TargetApp { id: id.into(), url_host: host.map(Into::into), ..Default::default() }
    }

    #[test]
    fn selects_mode_for_target_app() {
        let store = Store::open_in_memory().unwrap();
        dint_modes::ensure_builtins(&store).unwrap();
        let pick = |t: Option<TargetApp>, o: Option<&str>| select_for_target(&store, t.as_ref(), o).id;
        assert_eq!(pick(Some(target("com.apple.mail", None)), None), "email");
        assert_eq!(pick(Some(target("com.microsoft.VSCode", None)), None), "code");
        assert_eq!(pick(Some(target("com.google.Chrome", Some("chatgpt.com"))), None), "ai-prompt");
        assert_eq!(pick(Some(target("com.apple.TextEdit", None)), None), "default");
        assert_eq!(pick(None, None), "default");
        assert_eq!(pick(Some(target("com.apple.mail", None)), Some("message")), "message", "override wins");

        store.set(&dint_store::keys::MODES_DEFAULT, &"message".to_owned()).unwrap();
        assert_eq!(pick(Some(target("com.apple.TextEdit", None)), None), "message");
        store.set(&dint_store::keys::MODES_AUTO_SELECT, &false).unwrap();
        assert_eq!(pick(Some(target("com.apple.mail", None)), None), "message", "rules off");
    }

    #[test]
    fn mode_shapes_session_config() {
        let base = DictationConfig { live: true, model: "local".into(), ..Default::default() };
        let ai = AiSettings::default();
        let none = |_: &str| false;

        let mut c = base.clone();
        let mut email = dint_modes::builtin_mode("email").unwrap();
        email.language = dint_modes::Language::Code("nl".into());
        apply_mode(&mut c, &email, &ai, &none);
        assert_eq!(c.languages, ["nl"]);
        assert!(!c.live, "AI modes finish after release");
        assert!(c.insert);

        let mut c = base.clone();
        apply_mode(&mut c, &dint_modes::builtin_mode("code").unwrap(), &ai, &none);
        assert!(c.live && c.languages.is_empty());

        let mut note = VoiceMode::new("note", "Note", "Notitie");
        note.insert.mode = InsertMode::None;
        let mut c = base.clone();
        apply_mode(&mut c, &note, &ai, &none);
        assert!(!c.insert);

        let cloud = AiSettings { stt_engine: "cloud".into(), stt_consent: true, ..Default::default() };
        let has = |e: &str| e == "io.dint.stt.openai/cloud";
        let mut c = base.clone();
        apply_mode(&mut c, &dint_modes::builtin_mode("code").unwrap(), &cloud, &has);
        assert_eq!(c.engine.as_deref(), Some("io.dint.stt.openai/cloud"));
        assert_eq!(c.model, "whisper-1");
        let no_consent = AiSettings { stt_consent: false, ..cloud };
        let mut c = base.clone();
        apply_mode(&mut c, &dint_modes::builtin_mode("code").unwrap(), &no_consent, &has);
        assert_eq!(c.engine, None, "no consent, no cloud");
    }
}
