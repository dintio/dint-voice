//! Tray icon and menu (plan 01 "System Tray").
//!
//! The menu comes from the UI-free model `dint_shell::tray::build_menu`
//! (state from the dictation `StatusCell` + `meetings::is_recording`) and is
//! rebuilt on every `dictation-status` change via [`refresh`]. Clicks are
//! routed by item id through `TrayMenu::action_for` → [`route`].

use std::sync::Mutex;

use dint_shell::tray::{
    Locale, MicDevice, TrayAction, TrayContext, TrayItem, TrayMenu, TrayState, build_menu,
};
use tauri::menu::{CheckMenuItem, IsMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Listener as _, Manager as _, Wry};

use crate::dictation::{DictationState, StatusCell};
use crate::state::AppState;

pub const TRAY_ID: &str = "main";

/// The menu currently shown, for click routing.
#[derive(Default)]
struct TrayModel(Mutex<Option<TrayMenu>>);

pub fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    app.manage(TrayModel::default());
    let menu_model = current_menu(app);
    let menu = to_native(app, &menu_model)?;
    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .menu(&menu)
        .tooltip(&menu_model.tooltip)
        .icon_as_template(cfg!(target_os = "macos"))
        // Left click toggles the main window on Windows/Linux; macOS shows the menu.
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_menu_event(|app, event| on_menu_click(app, event.id().as_ref()))
        .on_tray_icon_event(|tray, event| {
            if cfg!(target_os = "macos") {
                return;
            }
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                crate::windows::toggle_main(tray.app_handle());
            }
        });
    if let Some(icon) = tray_icon(app) {
        builder = builder.icon(icon);
    }
    builder.build(app)?;
    *app.state::<TrayModel>().0.lock().unwrap_or_else(|e| e.into_inner()) = Some(menu_model);

    // The status event also fires for level updates from the audio callback
    // (~20/s). Only rebuild when the state changes, and never on the emitting
    // thread: the rebuild touches the store and enumerates devices.
    let handle = app.clone();
    let last = std::sync::Arc::new(Mutex::new(None::<String>));
    app.listen(crate::dictation::STATUS_EVENT, move |_| {
        let key = handle.try_state::<StatusCell>().map(|c| {
            let s = c.0.lock().unwrap_or_else(|e| e.into_inner());
            format!("{:?}|{:?}", s.state, s.message)
        });
        let mut prev = last.lock().unwrap_or_else(|e| e.into_inner());
        if *prev == key {
            return;
        }
        *prev = key;
        let handle = handle.clone();
        std::thread::spawn(move || refresh(&handle));
    });
    Ok(())
}

/// Monochrome Dint "d" (public/brand/dint-mark-mono.svg rendered to 44x44,
/// i.e. 22 pt @2x). Only the alpha channel matters: macOS draws template
/// images in the menu-bar colour.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const TRAY_TEMPLATE_PNG: &[u8] = include_bytes!("../icons/tray-template.png");

fn tray_icon(app: &AppHandle) -> Option<tauri::image::Image<'static>> {
    // macOS: transparent template silhouette. Elsewhere: the full-colour app icon.
    #[cfg(target_os = "macos")]
    let bytes: &[u8] = TRAY_TEMPLATE_PNG;
    #[cfg(not(target_os = "macos"))]
    let bytes: &[u8] = include_bytes!("../icons/32x32.png");
    tauri::image::Image::from_bytes(bytes)
        .ok()
        .or_else(|| app.default_window_icon().map(|i| i.clone().to_owned()))
}

/// Tray state from the dictation status and the meeting state.
pub fn tray_state(dictation: DictationState, message: Option<&str>, meeting: bool) -> TrayState {
    match dictation {
        DictationState::Recording => TrayState::Recording,
        DictationState::Transcribing => TrayState::Processing,
        DictationState::Failed => {
            TrayState::Error { message: message.unwrap_or("Dictation failed").chars().take(60).collect() }
        }
        _ if meeting => TrayState::Recording,
        _ => TrayState::Idle,
    }
}

fn current_menu(app: &AppHandle) -> TrayMenu {
    let (dictation, message) = app
        .try_state::<StatusCell>()
        .map(|c| {
            let s = c.0.lock().unwrap_or_else(|e| e.into_inner());
            (s.state, s.message.clone())
        })
        .unwrap_or_default();
    let meeting = crate::meetings::is_recording(app);
    let state = tray_state(dictation, message.as_deref(), meeting);
    let mut ctx = TrayContext {
        locale: Locale::En,
        dictating: dictation == DictationState::Recording,
        meeting_active: meeting,
        ..Default::default()
    };
    if let Some(app_state) = app.try_state::<AppState>() {
        let store = app_state.store();
        ctx.has_last_dictation = store.recent_dictations(1).map(|v| !v.is_empty()).unwrap_or(false);
        ctx.dictate_shortcut = store.setting::<String>(crate::dictation::SHORTCUT_KEY).ok().flatten();
        ctx.selected_microphone = store.setting::<String>(crate::meetings::MIC_DEVICE_KEY).ok().flatten();
        drop(store);
        ctx.microphones = microphones(&app_state);
    }
    build_menu(&state, &ctx)
}

fn microphones(state: &AppState) -> Vec<MicDevice> {
    let sources = state.registry().audio_sources();
    let Some((_, source)) = sources.into_iter().find(|(_, s)| s.track() == dint_core::Track::Microphone)
    else {
        return Vec::new();
    };
    source
        .devices()
        .unwrap_or_default()
        .into_iter()
        .map(|d| MicDevice { id: d.id, name: d.name, is_default: d.is_default })
        .collect()
}

/// Rebuild icon state, tooltip and menu (call after any state change).
pub fn refresh(app: &AppHandle) {
    let model = current_menu(app);
    let Some(tray) = app.tray_by_id(TRAY_ID) else { return };
    {
        let holder = app.state::<TrayModel>();
        let mut cur = holder.0.lock().unwrap_or_else(|e| e.into_inner());
        if cur.as_ref() == Some(&model) {
            return;
        }
        *cur = Some(model.clone());
    }
    let handle = app.clone();
    // Menus must be built on the main thread on macOS.
    let _ = app.run_on_main_thread(move || match to_native(&handle, &model) {
        Ok(menu) => {
            let _ = tray.set_menu(Some(menu));
            let _ = tray.set_tooltip(Some(&model.tooltip));
        }
        Err(e) => tracing::warn!(%e, "rebuilding tray menu failed"),
    });
}

fn to_native(app: &AppHandle, model: &TrayMenu) -> tauri::Result<Menu<Wry>> {
    let menu = Menu::new(app)?;
    for item in &model.items {
        append(app, item, &|i| menu.append(i))?;
    }
    Ok(menu)
}

fn append(
    app: &AppHandle,
    item: &TrayItem,
    push: &dyn Fn(&dyn IsMenuItem<Wry>) -> tauri::Result<()>,
) -> tauri::Result<()> {
    match item {
        TrayItem::Label { id, text } => {
            push(&MenuItem::with_id(app, id.as_str(), text, false, None::<&str>)?)
        }
        TrayItem::Action { id, label, enabled, .. } => {
            // The accelerator is display-only in the model; global shortcuts are not menu accelerators.
            push(&MenuItem::with_id(app, id.as_str(), label, *enabled, None::<&str>)?)
        }
        TrayItem::Check { id, label, checked, .. } => {
            push(&CheckMenuItem::with_id(app, id.as_str(), label, true, *checked, None::<&str>)?)
        }
        TrayItem::Submenu { id, label, items } => {
            let sub = Submenu::with_id(app, id.as_str(), label, true)?;
            for child in items {
                append(app, child, &|i| sub.append(i))?;
            }
            push(&sub)
        }
        TrayItem::Separator => push(&PredefinedMenuItem::separator(app)?),
    }
}

fn on_menu_click(app: &AppHandle, id: &str) {
    let action = {
        let model = app.state::<TrayModel>();
        let cur = model.0.lock().unwrap_or_else(|e| e.into_inner());
        cur.as_ref().and_then(|m| m.action_for(id).cloned())
    };
    let Some(action) = action else { return };
    let handle = app.clone();
    // Actions may block (meeting start, clipboard): keep the event loop free.
    std::thread::spawn(move || {
        if let Err(e) = execute(&handle, route(&action)) {
            tracing::warn!(error = %e, ?action, "tray action failed");
            crate::ops::notify(
                &handle,
                dint_notify::Notification::new(
                    dint_notify::NotificationKind::Error { code: "E_TRAY_ACTION".into() },
                    "Dint Voice",
                    e,
                ),
            );
        }
        refresh(&handle);
    });
}

/// What a tray action does in this app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    StartDictation,
    StopDictation,
    StartMeeting,
    StopMeeting,
    PauseMeeting(bool),
    SelectMicrophone(Option<String>),
    CopyLastDictation,
    OpenPage(&'static str),
    ShowMain,
    OpenSettings,
    Quit,
    Plugin { plugin_id: String, item_id: String },
}

/// Pure mapping from the model's action to the app route.
pub fn route(action: &TrayAction) -> Route {
    match action {
        TrayAction::StartDictation => Route::StartDictation,
        TrayAction::StopDictation => Route::StopDictation,
        TrayAction::StartMeeting => Route::StartMeeting,
        TrayAction::StopMeeting => Route::StopMeeting,
        TrayAction::Pause => Route::PauseMeeting(true),
        TrayAction::Resume => Route::PauseMeeting(false),
        TrayAction::SelectMicrophone { device_id } => Route::SelectMicrophone(device_id.clone()),
        TrayAction::CopyLastDictation => Route::CopyLastDictation,
        TrayAction::OpenHistory => Route::OpenPage("dictations"),
        TrayAction::OpenMain => Route::ShowMain,
        TrayAction::OpenSettings => Route::OpenSettings,
        TrayAction::Quit => Route::Quit,
        TrayAction::Plugin { plugin_id, item_id } => {
            Route::Plugin { plugin_id: plugin_id.clone(), item_id: item_id.clone() }
        }
    }
}

fn execute(app: &AppHandle, route: Route) -> Result<(), String> {
    match route {
        Route::StartDictation => {
            let runtime = app.try_state::<crate::dictation::Runtime>().ok_or("Dictation is not ready")?;
            runtime.dictator.start().map_err(|e| e.to_string())
        }
        Route::StopDictation => {
            if let Some(r) = app.try_state::<crate::dictation::Runtime>() {
                r.dictator.stop();
            }
            Ok(())
        }
        Route::StartMeeting => {
            crate::meetings::start_meeting(app)?;
            crate::windows::on_meeting_state(app, true);
            Ok(())
        }
        Route::StopMeeting => {
            crate::meetings::stop_meeting(app)?;
            crate::windows::on_meeting_state(app, false);
            Ok(())
        }
        Route::PauseMeeting(paused) => crate::meetings::pause_meeting(app, paused),
        Route::SelectMicrophone(device) => {
            let state = app.state::<AppState>();
            let store = state.store();
            match device {
                Some(id) => store.set_setting(crate::meetings::MIC_DEVICE_KEY, &id),
                None => store.set_setting(crate::meetings::MIC_DEVICE_KEY, &serde_json::Value::Null),
            }
            .map_err(|e| e.to_string())
        }
        Route::CopyLastDictation => {
            // A3: the only place the tray writes the clipboard, after an explicit click.
            let last = app.state::<AppState>().store().recent_dictations(1).map_err(|e| e.to_string())?;
            let text = last.into_iter().next().map(|d| d.final_text).ok_or("There is no dictation yet")?;
            crate::windows::copy_text(&text)
        }
        Route::OpenPage(page) => {
            crate::windows::open_page(app, page);
            Ok(())
        }
        Route::ShowMain => {
            crate::windows::show_main(app);
            Ok(())
        }
        Route::OpenSettings => {
            crate::windows::open_settings(app);
            Ok(())
        }
        Route::Quit => {
            crate::lifecycle::request_quit(app);
            Ok(())
        }
        Route::Plugin { plugin_id, item_id } => {
            tracing::info!(%plugin_id, %item_id, "plugin tray items are not supported yet");
            Ok(())
        }
    }
}

module_commands!();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_template_is_transparent_d_silhouette() {
        let img = tauri::image::Image::from_bytes(TRAY_TEMPLATE_PNG).expect("tray template decodes");
        let (w, h) = (img.width() as usize, img.height() as usize);
        assert_eq!((w, h), (44, 44));
        let rgba = img.rgba();
        // Alpha at a point on the 48-unit brand grid.
        let alpha = |gx: f32, gy: f32| {
            let x = (gx * w as f32 / 48.0) as usize;
            let y = (gy * h as f32 / 48.0) as usize;
            rgba[(y * w + x) * 4 + 3]
        };
        // Transparent background (corners), not a filled square.
        for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
            assert_eq!(rgba[(y * w + x) * 4 + 3], 0, "corner ({x},{y}) must be transparent");
        }
        // The stamp: opaque scalloped disc with the d knocked out (the d sits at 60%
        // scale around the centre); the waveform bars stay opaque inside the d.
        assert!(alpha(24.0, 6.0) > 200, "stamp top");
        assert!(alpha(12.0, 12.0) > 200, "stamp body, above the bowl");
        assert_eq!(alpha(16.5, 26.5), 0, "bowl is knocked out");
        assert_eq!(alpha(30.7, 16.0), 0, "stem is knocked out");
        assert!(alpha(23.4, 26.4) > 200, "middle waveform bar stays");
        // A meaningful silhouette: neither almost empty nor a near-solid block.
        let opaque = rgba.iter().skip(3).step_by(4).filter(|&&a| a > 128).count();
        let share = opaque as f32 / (w * h) as f32;
        assert!((0.15..0.6).contains(&share), "opaque share {share}");
    }

    #[test]
    fn actions_route_to_app_operations() {
        assert_eq!(route(&TrayAction::StartDictation), Route::StartDictation);
        assert_eq!(route(&TrayAction::StopMeeting), Route::StopMeeting);
        assert_eq!(route(&TrayAction::Pause), Route::PauseMeeting(true));
        assert_eq!(route(&TrayAction::Resume), Route::PauseMeeting(false));
        assert_eq!(route(&TrayAction::OpenHistory), Route::OpenPage("dictations"));
        assert_eq!(route(&TrayAction::OpenMain), Route::ShowMain);
        assert_eq!(route(&TrayAction::OpenSettings), Route::OpenSettings);
        assert_eq!(route(&TrayAction::Quit), Route::Quit);
        assert_eq!(
            route(&TrayAction::SelectMicrophone { device_id: Some("usb".into()) }),
            Route::SelectMicrophone(Some("usb".into()))
        );
    }

    #[test]
    fn state_follows_dictation_and_meeting() {
        assert_eq!(tray_state(DictationState::Idle, None, false), TrayState::Idle);
        assert_eq!(tray_state(DictationState::Recording, None, false), TrayState::Recording);
        assert_eq!(tray_state(DictationState::Inserted, None, true), TrayState::Recording);
        assert_eq!(tray_state(DictationState::Transcribing, None, false), TrayState::Processing);
        assert!(matches!(tray_state(DictationState::Failed, Some("x"), false), TrayState::Error { .. }));
    }

    #[test]
    fn menu_items_route_by_id() {
        let ctx = TrayContext { dictating: true, has_last_dictation: true, ..Default::default() };
        let menu = build_menu(&TrayState::Recording, &ctx);
        assert_eq!(menu.action_for("dictation").map(route), Some(Route::StopDictation));
        assert_eq!(menu.action_for("quit").map(route), Some(Route::Quit));
        assert_eq!(menu.action_for("copy_last").map(route), Some(Route::CopyLastDictation));
        assert_eq!(menu.action_for("settings").map(route), Some(Route::OpenSettings));
        // The status line is not clickable.
        assert_eq!(menu.action_for("status"), None);
        let idle = build_menu(&TrayState::Idle, &TrayContext::default());
        assert_eq!(idle.action_for("dictation").map(route), Some(Route::StartDictation));
        // Disabled without a last dictation.
        assert_eq!(idle.action_for("copy_last"), None);
    }
}
