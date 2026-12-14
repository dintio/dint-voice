//! The settings-changed dispatcher: one place that re-applies settings to
//! the running app, whoever wrote them (settings page, generic
//! `set_setting`, control API, or a sync merge in the sync worker; its store
//! handle shares the watchers because it opens the same database file).
//!
//! | Keys | Re-applied |
//! |---|---|
//! | `dictation.*`, `recording.mic_device` | dictation config; shortcut and model preload only when they changed ([`crate::dictation::Runtime::apply`]), tray |
//! | `ui.theme` | native theme + `theme-changed` event |
//! | `overlay.enabled`, `overlay.anchor` | overlay visibility / placement |
//! | `notifications.*` | the running notifier |
//! | `llm.*`, `stt.*`, `privacy.local_only` | AI providers + `ai-changed` event (the only path: `ai_settings_set` just writes) |
//!
//! `shortcuts.quick` / `shortcuts.meeting` / `shortcuts.system_audio` have their own watcher in `windows`.

use std::collections::BTreeSet;
use std::time::Duration;

use dint_store::keys;
use tauri::{AppHandle, Emitter as _, Manager as _};

use crate::state::AppState;

/// Writes that arrive within this window are handled together (one save
/// writes several keys).
const BATCH: Duration = Duration::from_millis(50);

/// What to re-apply for a set of changed keys.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Actions {
    pub dictation: bool,
    pub tray: bool,
    pub theme: bool,
    pub overlay: bool,
    pub notifications: bool,
    pub ai: bool,
}

impl Actions {
    pub fn for_keys<'a>(changed: impl IntoIterator<Item = &'a str>) -> Self {
        let mut a = Self::default();
        for key in changed {
            if crate::dictation::affects_runtime(key) {
                a.dictation = true;
                a.tray = true;
            }
            if key == keys::UI_THEME.key() {
                a.theme = true;
            }
            if key == keys::OVERLAY_ENABLED.key() || key == keys::OVERLAY_ANCHOR.key() {
                a.overlay = true;
            }
            if key.starts_with("notifications.") {
                a.notifications = true;
            }
            if key.starts_with("llm.") || key.starts_with("stt.") || key == keys::PRIVACY_LOCAL_ONLY.key() {
                a.ai = true;
            }
        }
        a
    }
}

pub fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let rx = app.state::<AppState>().store().subscribe_settings();
    let app = app.clone();
    std::thread::Builder::new().name("settings-dispatch".into()).spawn(move || {
        while let Ok(first) = rx.recv() {
            let mut changed: BTreeSet<String> = first.keys.into_iter().collect();
            while let Ok(more) = rx.recv_timeout(BATCH) {
                changed.extend(more.keys);
            }
            dispatch(&app, &Actions::for_keys(changed.iter().map(String::as_str)));
        }
    })?;
    Ok(())
}

fn dispatch(app: &AppHandle, a: &Actions) {
    if a.dictation
        && let Some(rt) = app.try_state::<crate::dictation::Runtime>()
    {
        rt.apply(app);
    }
    if a.tray {
        crate::tray::refresh(app);
    }
    if a.theme {
        crate::windows::apply_theme(app);
    }
    if a.overlay {
        crate::windows::apply_overlay_settings(app);
    }
    if a.notifications {
        crate::ops::apply_notification_settings(app);
    }
    if a.ai {
        crate::ai::refresh(&app.state::<AppState>());
        let _ = app.emit(crate::ai::AI_CHANGED_EVENT, ());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_map_to_actions() {
        assert_eq!(Actions::for_keys([]), Actions::default());
        let a = Actions::for_keys(["dictation.shortcut"]);
        assert!(a.dictation && a.tray && !a.theme);
        assert!(Actions::for_keys(["recording.mic_device"]).dictation);
        assert!(Actions::for_keys(["ui.theme"]).theme);
        assert!(Actions::for_keys(["overlay.anchor"]).overlay);
        assert!(Actions::for_keys(["overlay.enabled"]).overlay);
        assert!(Actions::for_keys(["notifications.error.enabled"]).notifications);
        assert!(Actions::for_keys(["llm.provider"]).ai);
        assert!(Actions::for_keys(["privacy.local_only"]).ai);
        assert_eq!(Actions::for_keys(["video.fps", "window.main"]), Actions::default());
    }

    /// `ai_settings_set` only writes: every key it writes must make the
    /// dispatcher refresh the providers and emit `ai-changed`.
    #[test]
    fn every_ai_settings_write_reaches_the_ai_action() {
        let store = dint_store::Store::open_in_memory().unwrap();
        let rx = store.subscribe_settings();
        let settings = crate::ai::config::AiSettings { local_only: true, ..Default::default() };
        settings.save(&store).unwrap();
        let written: Vec<String> = rx.try_iter().flat_map(|c| c.keys).collect();
        assert!(!written.is_empty());
        for key in &written {
            assert!(Actions::for_keys([key.as_str()]).ai, "{key} does not refresh AI");
        }
    }
}
