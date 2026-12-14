//! Windows (plan 05): main, standalone settings, recording overlay and the
//! quick-action popup.
//!
//! - **main**: from `tauri.conf.json` (hidden at first); size/position are
//!   restored from `window.main` via `dint_shell::window_state` and clamped to
//!   the current monitors. Closing hides it (the app keeps running in the tray).
//! - **settings**: lazily created separate window (`index.html#/settings`),
//!   geometry in `window.settings`.
//! - **overlay**: transparent, undecorated, always-on-top, never focusable.
//!   Driven by `dint_shell::overlay::OverlayModel`; the view is sent as
//!   `overlay-view`. Placed with `dint_shell::placement::place`.
//! - **quick**: small frameless popup at the mouse cursor (`show_quick`),
//!   hidden on blur/Escape; actions run through `quick_action`. A global
//!   shortcut (`shortcuts.quick`, default `ctrl+alt+d`, empty = off) opens it.
//!   A second global shortcut (`shortcuts.meeting`, off by default) starts
//!   or stops a meeting recording directly; a third (`shortcuts.system_audio`,
//!   off by default) records only the system audio, switching over from a
//!   running dictation (also from the overlay and the quick popup).
//!
//! On macOS both the overlay and the quick popup are converted to a
//! non-activating `NSPanel` (see [`panel_config`]): they float above
//! full-screen apps, show on every Space and never activate Dint Voice, so
//! the app the user was typing in keeps the focus. The quick panel can still
//! become the key window to receive keyboard input.
//!
//! Files dropped on the main window are transcribed as meetings.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use dint_recording::{ToggleAction, ToggleTarget, toggle_action};
use dint_shell::overlay::{OverlayErrorKind, OverlayEvent, OverlayModel, OverlayState, OverlayView};
use dint_shell::placement::HorizontalAlign;
use dint_shell::window_state::{WindowLimits, WindowStateStore, default_placement, settings_key};
use dint_shell::{
    Anchor, AnchorMode, EdgePosition, Monitor, PlacementPrefs, Point, Rect, ShellError, Size, WindowState,
    clamp, place,
};
use dint_store::{Store, keys};
use serde::Serialize;
use tauri::{
    AppHandle, DragDropEvent, Emitter as _, Manager as _, PhysicalPosition, PhysicalSize, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder, WindowEvent,
};

use crate::commands::{CmdError, CmdResult};
use crate::dictation::{DictationState, DictationStatus};
use crate::state::AppState;

pub const MAIN: &str = "main";
pub const SETTINGS: &str = "settings";
pub const OVERLAY: &str = "overlay";
pub const QUICK: &str = "quick";

/// Event with the [`OverlayView`] for the overlay window.
pub const OVERLAY_EVENT: &str = "overlay-view";
/// Event telling every window to re-apply the theme (payload: theme name).
pub const THEME_EVENT: &str = "theme-changed";
/// Event with the progress of a dropped-file import (main window).
pub const IMPORT_EVENT: &str = "import-status";
/// Event asking the main window to show a page (payload: `"settings"`, `"meetings/<id>"`).
pub const NAVIGATE_EVENT: &str = "navigate";
/// Event (no payload) telling the quick-action popup it was shown.
pub const QUICK_SHOWN_EVENT: &str = "quick-shown";

/// Default of `shortcuts.quick` (single source: the settings registry).
pub use dint_store::keys::QUICK_SHORTCUT_DEFAULT;
/// Suggested value for `shortcuts.meeting` (the "Default" button).
pub const MEETING_SHORTCUT_SUGGESTED: &str = "ctrl+alt+m";
/// Suggested value for `shortcuts.system_audio`.
pub const SYSTEM_AUDIO_SHORTCUT_SUGGESTED: &str = "ctrl+alt+s";

/// Pill size in logical pixels.
const OVERLAY_SIZE: Size = Size::new(300.0, 56.0);
const QUICK_SIZE: Size = Size::new(300.0, 340.0);
const MAIN_LIMITS: WindowLimits =
    WindowLimits { min: Size::new(720.0, 480.0), default: Size::new(980.0, 660.0) };
const SETTINGS_LIMITS: WindowLimits = WindowLimits::SETTINGS;
/// An overlay error disappears by itself after this long.
const ERROR_VISIBLE: Duration = Duration::from_secs(10);
/// A dictation that could not be inserted stays longer (time to click Copy).
const KEPT_TEXT_VISIBLE: Duration = Duration::from_secs(20);

const MEDIA_EXTENSIONS: &[&str] =
    &["wav", "m4a", "mp3", "flac", "ogg", "opus", "aac", "mp4", "mov", "mkv", "webm", "m4v"];

/// Shell window state, held in Tauri managed state.
pub struct Windows {
    started: Instant,
    overlay: Mutex<OverlayRuntime>,
    ticker_running: AtomicBool,
    saver: Mutex<Option<mpsc::Sender<String>>>,
    quick_shortcut: Mutex<GlobalShortcut>,
    meeting_shortcut: Mutex<GlobalShortcut>,
    system_audio_shortcut: Mutex<GlobalShortcut>,
}

/// A running global shortcut listener (quick actions, meeting) and its last error.
#[derive(Default)]
struct GlobalShortcut {
    listener: Option<Box<dyn dint_plugin::ShortcutListener>>,
    binding: Option<String>,
    error: Option<String>,
}

struct OverlayRuntime {
    model: OverlayModel,
    prev: DictationState,
    last_sent: Option<OverlayView>,
    visible: bool,
    error_since: Option<Instant>,
    meeting_paused: bool,
}

impl Windows {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            overlay: Mutex::new(OverlayRuntime {
                model: OverlayModel::default(),
                prev: DictationState::Idle,
                last_sent: None,
                visible: false,
                error_since: None,
                meeting_paused: false,
            }),
            ticker_running: AtomicBool::new(false),
            saver: Mutex::new(None),
            quick_shortcut: Mutex::new(GlobalShortcut::default()),
            meeting_shortcut: Mutex::new(GlobalShortcut::default()),
            system_audio_shortcut: Mutex::new(GlobalShortcut::default()),
        }
    }

    fn quick_shortcut(&self) -> std::sync::MutexGuard<'_, GlobalShortcut> {
        self.shortcut(ShellShortcut::Quick)
    }

    fn shortcut(&self, which: ShellShortcut) -> std::sync::MutexGuard<'_, GlobalShortcut> {
        let m = match which {
            ShellShortcut::Quick => &self.quick_shortcut,
            ShellShortcut::Meeting => &self.meeting_shortcut,
            ShellShortcut::SystemAudio => &self.system_audio_shortcut,
        };
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    fn overlay(&self) -> std::sync::MutexGuard<'_, OverlayRuntime> {
        self.overlay.lock().unwrap_or_else(|e| e.into_inner())
    }
}

// --- setup -----------------------------------------------------------------

pub fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    app.manage(Windows::new());
    start_saver(app);
    apply_native_theme(app, &current_theme(app));

    if let Some(main) = app.get_webview_window(MAIN) {
        restore_geometry(app, &main, MAIN, MAIN_LIMITS);
        if !crate::lifecycle::started_by_autostart() {
            let _ = main.show();
            let _ = main.set_focus();
        }
    }

    let hide_from_capture = read_setting(app, &keys::OVERLAY_HIDE_FROM_CAPTURE);
    WebviewWindowBuilder::new(app, OVERLAY, WebviewUrl::App("index.html#/overlay".into()))
        .title("Dint Voice overlay")
        .inner_size(OVERLAY_SIZE.width, OVERLAY_SIZE.height)
        .transparent(true)
        .decorations(false)
        .shadow(false)
        .resizable(false)
        .always_on_top(true)
        .visible_on_all_workspaces(true)
        .skip_taskbar(true)
        .focused(false)
        .focusable(false)
        .accept_first_mouse(true)
        .content_protected(hide_from_capture)
        .disable_drag_drop_handler()
        .visible(false)
        .build()?;

    WebviewWindowBuilder::new(app, QUICK, WebviewUrl::App("index.html#/quick".into()))
        .title("Dint Voice")
        .inner_size(QUICK_SIZE.width, QUICK_SIZE.height)
        .decorations(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible_on_all_workspaces(true)
        .disable_drag_drop_handler()
        .visible(false)
        .build()?;

    // `setup` runs on the main thread, as AppKit requires.
    #[cfg(target_os = "macos")]
    panels::install(app);
    apply_quick_shortcut(app);
    apply_shell_shortcut(app, ShellShortcut::Meeting);
    apply_shell_shortcut(app, ShellShortcut::SystemAudio);
    watch_quick_shortcut(app);
    Ok(())
}

// --- macOS panels -------------------------------------------------------------
// The values below are pure so they are unit-tested on every platform; only
// macOS uses them at runtime.

/// Which floating surface a [`PanelConfig`] is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum PanelKind {
    /// Recording overlay: never key, above full-screen apps and the menu bar.
    Overlay,
    /// Quick-action popup: may become key (keyboard input) without
    /// activating the app.
    Quick,
}

/// AppKit configuration of a floating panel, as raw values so it can be
/// unit-tested on every platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct PanelConfig {
    /// Bits OR-ed into the window's `styleMask`.
    pub style_mask: u64,
    /// `NSWindowLevel`.
    pub level: i64,
    /// `NSWindowCollectionBehavior` bits.
    pub collection_behavior: u64,
    pub can_become_key: bool,
    pub becomes_key_only_if_needed: bool,
    pub hides_on_deactivate: bool,
}

/// `NSWindowStyleMaskNonactivatingPanel`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const STYLE_NONACTIVATING_PANEL: u64 = 1 << 7;
/// `NSWindowCollectionBehaviorCanJoinAllSpaces`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const BEHAVIOR_CAN_JOIN_ALL_SPACES: u64 = 1 << 0;
/// `NSWindowCollectionBehaviorStationary`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const BEHAVIOR_STATIONARY: u64 = 1 << 4;
/// `NSWindowCollectionBehaviorIgnoresCycle`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const BEHAVIOR_IGNORES_CYCLE: u64 = 1 << 6;
/// `NSWindowCollectionBehaviorFullScreenAuxiliary`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const BEHAVIOR_FULL_SCREEN_AUXILIARY: u64 = 1 << 8;
/// `NSPopUpMenuWindowLevel`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const LEVEL_POP_UP_MENU: i64 = 101;
/// `kCGScreenSaverWindowLevel - 1`: above full-screen apps, below the
/// screen saver.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const LEVEL_BELOW_SCREEN_SAVER: i64 = 1000 - 1;

/// Panel settings for the overlay and the quick popup.
///
/// The quick popup uses `becomes_key_only_if_needed = false` so a click on
/// one of its buttons keeps it key (it is made key explicitly when shown).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const fn panel_config(kind: PanelKind) -> PanelConfig {
    let collection_behavior = BEHAVIOR_CAN_JOIN_ALL_SPACES
        | BEHAVIOR_FULL_SCREEN_AUXILIARY
        | BEHAVIOR_STATIONARY
        | BEHAVIOR_IGNORES_CYCLE;
    match kind {
        PanelKind::Overlay => PanelConfig {
            style_mask: STYLE_NONACTIVATING_PANEL,
            level: LEVEL_BELOW_SCREEN_SAVER,
            collection_behavior,
            can_become_key: false,
            becomes_key_only_if_needed: true,
            hides_on_deactivate: false,
        },
        PanelKind::Quick => PanelConfig {
            style_mask: STYLE_NONACTIVATING_PANEL,
            level: LEVEL_POP_UP_MENU,
            collection_behavior,
            can_become_key: true,
            becomes_key_only_if_needed: false,
            hides_on_deactivate: false,
        },
    }
}

/// Window level and Spaces behaviour for short-lived floating windows (the
/// region picker): above full-screen apps on every Space, but still a normal
/// key-capable window (pure; tested).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const fn floating_window_config() -> (i64, u64) {
    (
        LEVEL_POP_UP_MENU,
        BEHAVIOR_CAN_JOIN_ALL_SPACES | BEHAVIOR_FULL_SCREEN_AUXILIARY | BEHAVIOR_IGNORES_CYCLE,
    )
}

/// Float `window` above full-screen Spaces (macOS; no-op elsewhere).
///
/// Unlike the overlay/quick panels the window is not converted to an
/// `NSPanel` (it is destroyed again soon, and a swizzled class would have to
/// be converted back before close); only its level and collection behaviour
/// change. Runs on the main thread.
pub fn make_overlay_panel(window: &tauri::WebviewWindow) {
    #[cfg(target_os = "macos")]
    {
        let w = window.clone();
        let _ = window.run_on_main_thread(move || {
            use tauri_nspanel::objc2_app_kit::{NSWindow, NSWindowCollectionBehavior};
            let Ok(ptr) = w.ns_window() else { return };
            if ptr.is_null() {
                return;
            }
            let (level, behavior) = floating_window_config();
            // SAFETY: `ns_window` is the live NSWindow of `w`, used on the main thread.
            let ns: &NSWindow = unsafe { &*(ptr as *const NSWindow) };
            ns.setLevel(level as _);
            ns.setCollectionBehavior(NSWindowCollectionBehavior(behavior as _));
        });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = window;
}

#[cfg(target_os = "macos")]
mod panels {
    //! NSPanel conversion via `tauri-nspanel` (`object_setClass` on the
    //! existing `NSWindow`). All functions here must run on the main thread.

    use std::sync::{Mutex, OnceLock};

    use objc2_app_kit::{NSWindowCollectionBehavior, NSWindowStyleMask};
    use tauri::{AppHandle, Manager as _};
    use tauri_nspanel::{Panel, PanelHandle, tauri_panel};

    use super::{OVERLAY, PanelConfig, PanelKind, QUICK, panel_config};

    tauri_panel! {
        panel!(DintOverlayPanel {
            config: {
                can_become_key_window: false,
                can_become_main_window: false,
                is_floating_panel: true
            }
        })

        panel!(DintQuickPanel {
            config: {
                can_become_key_window: true,
                can_become_main_window: false,
                is_floating_panel: true
            }
        })
    }

    /// Converted panels by window label. `PanelHandle` is `Send + Sync`; the
    /// AppKit calls on it are only made on the main thread.
    type PanelList = Vec<(&'static str, PanelHandle<tauri::Wry>)>;
    static PANELS: OnceLock<Mutex<PanelList>> = OnceLock::new();

    fn panels() -> std::sync::MutexGuard<'static, PanelList> {
        PANELS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
    }

    fn get(label: &str) -> Option<PanelHandle<tauri::Wry>> {
        panels().iter().find(|(l, _)| *l == label).map(|(_, p)| p.clone())
    }

    fn configure(panel: &dyn Panel<tauri::Wry>, config: PanelConfig) {
        if let Err(e) = panel.add_style_mask(NSWindowStyleMask(config.style_mask as _)) {
            tracing::warn!(%e, label = panel.label(), "setting the non-activating panel style failed");
        }
        panel.set_level(config.level);
        panel.set_collection_behavior(NSWindowCollectionBehavior(config.collection_behavior as _));
        panel.set_becomes_key_only_if_needed(config.becomes_key_only_if_needed);
        panel.set_hides_on_deactivate(config.hides_on_deactivate);
        panel.set_floating_panel(true);
        panel.set_works_when_modal(true);
    }

    /// Convert the overlay and quick windows to panels (main thread).
    pub fn install(app: &AppHandle) {
        let mut list = panels();
        if let Some(w) = app.get_webview_window(OVERLAY) {
            match DintOverlayPanel::from_window(&w) {
                Ok(p) => {
                    configure(&p, panel_config(PanelKind::Overlay));
                    list.push((OVERLAY, std::sync::Arc::new(p)));
                }
                Err(e) => tracing::warn!(%e, "overlay: NSPanel conversion failed"),
            }
        }
        if let Some(w) = app.get_webview_window(QUICK) {
            match DintQuickPanel::from_window(&w) {
                Ok(p) => {
                    configure(&p, panel_config(PanelKind::Quick));
                    list.push((QUICK, std::sync::Arc::new(p)));
                }
                Err(e) => tracing::warn!(%e, "quick popup: NSPanel conversion failed"),
            }
        }
        tracing::info!(panels = list.len(), "overlay/quick converted to non-activating panels");
    }

    /// Order the overlay front without making it key or activating the app.
    /// Returns false when there is no panel (caller falls back to `show`).
    pub fn show_overlay(app: &AppHandle) -> bool {
        let Some(panel) = get(OVERLAY) else { return false };
        let _ = app.run_on_main_thread(move || panel.order_front_regardless());
        true
    }

    /// Show the quick panel and make it key (keyboard input) without
    /// activating Dint Voice, then focus its web view.
    pub fn show_quick(app: &AppHandle) -> bool {
        let Some(panel) = get(QUICK) else { return false };
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            panel.show_and_make_key();
            if let Some(w) = handle.get_webview_window(QUICK) {
                // Webview focus only changes the first responder, it does not
                // activate the app (unlike `WebviewWindow::set_focus`).
                let webview: &tauri::Webview = w.as_ref();
                let _ = webview.set_focus();
            }
        });
        true
    }
}

pub fn on_window_event(window: &tauri::Window, event: &WindowEvent) {
    let app = window.app_handle();
    let label = window.label();
    match event {
        WindowEvent::CloseRequested { api, .. } if label == MAIN => {
            save_geometry(app, MAIN);
            if crate::lifecycle::is_quitting(app) {
                return;
            }
            api.prevent_close();
            if read_setting(app, &keys::APP_KEEP_RUNNING_IN_TRAY) {
                let _ = window.hide();
            } else {
                crate::lifecycle::request_quit(app);
            }
        }
        WindowEvent::CloseRequested { api, .. } if label == OVERLAY || label == QUICK => {
            // These live for the whole session; closing only hides them.
            if !crate::lifecycle::is_quitting(app) {
                api.prevent_close();
                let _ = window.hide();
            }
        }
        WindowEvent::CloseRequested { .. } if label == SETTINGS => save_geometry(app, SETTINGS),
        WindowEvent::Moved(_) | WindowEvent::Resized(_) if label == MAIN || label == SETTINGS => {
            schedule_save(app, label);
        }
        WindowEvent::Focused(false) if label == QUICK => {
            let _ = window.hide();
        }
        WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. }) if label == MAIN => {
            import_dropped(app, paths.clone());
        }
        WindowEvent::ThemeChanged(_) => {
            let _ = app.emit(THEME_EVENT, current_theme(app));
        }
        _ => {}
    }
}

/// Show and focus the main window (tray click, dock reopen, second launch).
pub fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(MAIN) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Toggle the main window (tray left click on Windows/Linux).
pub fn toggle_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(MAIN) {
        if w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false) {
            let _ = w.hide();
        } else {
            show_main(app);
        }
    }
}

/// Open the main window on a page, e.g. `"settings"` or `"meetings/<id>"`.
pub fn open_page(app: &AppHandle, page: &str) {
    show_main(app);
    let _ = app.emit_to(MAIN, NAVIGATE_EVENT, page);
}

/// Open (or focus) the standalone settings window.
pub fn open_settings(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(SETTINGS) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let built = WebviewWindowBuilder::new(app, SETTINGS, WebviewUrl::App("index.html#/settings".into()))
        .title("Dint Voice Settings")
        .inner_size(SETTINGS_LIMITS.default.width, SETTINGS_LIMITS.default.height)
        .min_inner_size(SETTINGS_LIMITS.min.width, SETTINGS_LIMITS.min.height)
        .resizable(true)
        .minimizable(!cfg!(target_os = "macos"))
        .theme(native_theme(&current_theme(app)))
        .visible(false)
        .build();
    match built {
        Ok(w) => {
            restore_geometry(app, &w, SETTINGS, SETTINGS_LIMITS);
            let _ = w.show();
            let _ = w.set_focus();
        }
        Err(e) => {
            tracing::warn!(%e, "opening settings window failed; using the main window");
            open_page(app, "settings");
        }
    }
}

// --- monitors and geometry ---------------------------------------------------

/// Convert a monitor reported in physical pixels to a `dint_shell::Monitor`
/// in logical pixels. `work` is `(x, y, width, height)` in physical pixels.
pub fn monitor_from_physical(
    id: String,
    pos: (i32, i32),
    size: (u32, u32),
    work: (i32, i32, u32, u32),
    scale: f64,
    is_primary: bool,
) -> Monitor {
    let s = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let bounds = Rect::new(pos.0 as f64 / s, pos.1 as f64 / s, size.0 as f64 / s, size.1 as f64 / s);
    let mut work_area = Rect::new(
        bounds.x + (work.0 - pos.0) as f64 / s,
        bounds.y + (work.1 - pos.1) as f64 / s,
        work.2 as f64 / s,
        work.3 as f64 / s,
    );
    if work_area.is_empty() {
        work_area = bounds;
    }
    Monitor { id, bounds, work_area, scale_factor: s, is_primary, physical_origin: Some(pos) }
}

/// Convert a point in physical desktop pixels to logical pixels using the
/// monitor that contains it.
pub fn physical_to_logical(p: (f64, f64), monitors: &[Monitor]) -> Option<Point> {
    monitors.iter().find_map(|m| {
        let s = m.scale_factor;
        let (ox, oy) = m.physical_origin.unwrap_or(((m.bounds.x * s) as i32, (m.bounds.y * s) as i32));
        let (ox, oy) = (ox as f64, oy as f64);
        let inside =
            p.0 >= ox && p.0 < ox + m.bounds.width * s && p.1 >= oy && p.1 < oy + m.bounds.height * s;
        inside.then(|| Point::new(m.bounds.x + (p.0 - ox) / s, m.bounds.y + (p.1 - oy) / s))
    })
}

/// All monitors as `dint_shell::Monitor`s.
pub fn shell_monitors(app: &AppHandle) -> Vec<Monitor> {
    let primary = app.primary_monitor().ok().flatten().map(|m| (m.name().cloned(), *m.position()));
    let monitors = app.available_monitors().unwrap_or_default();
    monitors
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let is_primary =
                primary.as_ref().is_some_and(|(n, p)| n.as_ref() == m.name() && p == m.position());
            let wa = m.work_area();
            monitor_from_physical(
                m.name().cloned().unwrap_or_else(|| format!("display-{i}")),
                (m.position().x, m.position().y),
                (m.size().width, m.size().height),
                (wa.position.x, wa.position.y, wa.size.width, wa.size.height),
                m.scale_factor(),
                is_primary,
            )
        })
        .collect()
}

fn cursor_logical(app: &AppHandle, monitors: &[Monitor]) -> Option<Point> {
    let c = app.cursor_position().ok()?;
    physical_to_logical((c.x, c.y), monitors)
}

/// `WindowStateStore` on top of the settings table (`window.<label>`).
pub struct SettingsWindowStore<'a>(pub &'a Mutex<Store>);

fn store_err(e: impl std::fmt::Display) -> ShellError {
    ShellError::Command { program: "store".into(), message: e.to_string() }
}

impl WindowStateStore for SettingsWindowStore<'_> {
    fn load(&self, label: &str) -> dint_shell::Result<Option<WindowState>> {
        let store = self.0.lock().unwrap_or_else(|e| e.into_inner());
        debug_assert_eq!(keys::window(label).key(), settings_key(label));
        let value = store.get(&keys::window(label)).map_err(store_err)?;
        value
            .filter(|v| !v.is_null())
            .map(|v| serde_json::from_value(v).map_err(ShellError::from))
            .transpose()
    }

    fn save(&self, label: &str, state: &WindowState) -> dint_shell::Result<()> {
        let store = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let value = serde_json::to_value(state)?;
        store.set(&keys::window(label), &Some(value)).map_err(store_err)
    }
}

fn restore_geometry(app: &AppHandle, w: &WebviewWindow, label: &str, limits: WindowLimits) {
    let monitors = shell_monitors(app);
    let saved = SettingsWindowStore(&app.state::<AppState>().store).load(label).unwrap_or_else(|e| {
        tracing::warn!(%e, label, "reading window state failed");
        None
    });
    let restored = match &saved {
        Some(s) => clamp(s, &monitors, limits),
        None => default_placement(&monitors, limits),
    };
    if let Some(m) = restored.monitor.and_then(|i| monitors.get(i)) {
        let p = m.to_physical(&restored.rect);
        let _ = w.set_position(PhysicalPosition::new(p.x, p.y));
        let _ = w.set_size(PhysicalSize::new(p.width, p.height));
    } else {
        let r = restored.rect;
        let _ = w.set_position(tauri::LogicalPosition::new(r.x, r.y));
        let _ = w.set_size(tauri::LogicalSize::new(r.width, r.height));
    }
    if restored.maximized {
        let _ = w.maximize();
    }
}

/// Current geometry of `w` in logical pixels. While maximized or
/// fullscreen, the previous normal bounds are kept.
fn capture_geometry(
    w: &WebviewWindow,
    monitors: &[Monitor],
    previous: Option<WindowState>,
) -> Option<WindowState> {
    if w.is_minimized().unwrap_or(false) {
        return None;
    }
    let maximized = w.is_maximized().unwrap_or(false);
    let fullscreen = w.is_fullscreen().unwrap_or(false);
    let scale = w.scale_factor().ok()?;
    let monitor = w.current_monitor().ok().flatten().and_then(|m| m.name().cloned());
    if (maximized || fullscreen)
        && let Some(prev) = previous
    {
        return Some(WindowState { maximized, fullscreen, monitor, scale: Some(scale), ..prev });
    }
    let pos = w.outer_position().ok()?;
    let size = w.inner_size().ok()?;
    let at = physical_to_logical((pos.x as f64, pos.y as f64), monitors)
        .unwrap_or(Point::new(pos.x as f64 / scale, pos.y as f64 / scale));
    Some(WindowState {
        x: at.x,
        y: at.y,
        w: size.width as f64 / scale,
        h: size.height as f64 / scale,
        monitor,
        maximized,
        fullscreen,
        scale: Some(scale),
    })
}

/// Save the geometry of window `label` now (no-op when it does not exist).
pub fn save_geometry(app: &AppHandle, label: &str) {
    let Some(w) = app.get_webview_window(label) else { return };
    let Some(state) = app.try_state::<AppState>() else { return };
    let store = SettingsWindowStore(&state.store);
    let previous = store.load(label).ok().flatten();
    if let Some(geometry) = capture_geometry(&w, &shell_monitors(app), previous)
        && let Err(e) = store.save(label, &geometry)
    {
        tracing::warn!(%e, label, "saving window state failed");
    }
}

/// Save every persistent window (shutdown).
pub fn save_all(app: &AppHandle) {
    save_geometry(app, MAIN);
    save_geometry(app, SETTINGS);
}

/// Debounced saver: geometry is written 500 ms after the last move/resize.
fn start_saver(app: &AppHandle) {
    let (tx, rx) = mpsc::channel::<String>();
    *app.state::<Windows>().saver.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    let app = app.clone();
    let _ = std::thread::Builder::new().name("window-state".into()).spawn(move || {
        let mut pending = BTreeSet::new();
        loop {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(label) => {
                    pending.insert(label);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    for label in std::mem::take(&mut pending) {
                        save_geometry(&app, &label);
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });
}

fn schedule_save(app: &AppHandle, label: &str) {
    if let Some(w) = app.try_state::<Windows>()
        && let Some(tx) = w.saver.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
    {
        let _ = tx.send(label.to_owned());
    }
}

// --- settings and theme -----------------------------------------------------

/// Typed setting; the key's default when unset or before the store exists.
fn read_setting<T: serde::de::DeserializeOwned>(app: &AppHandle, key: &dint_store::SettingKey<T>) -> T {
    match app.try_state::<AppState>() {
        Some(state) => state.store().get_or_default(key),
        None => key.default_value(),
    }
}

/// A shell shortcut setting as JSON (its default when unset), for
/// [`ShellShortcut::wanted`] and [`shortcut_conflict`].
fn read_shortcut(app: &AppHandle, which: ShellShortcut) -> Option<serde_json::Value> {
    let state = app.try_state::<AppState>()?;
    state.store().get_json(which.setting()).ok()
}

fn native_theme(theme: &str) -> Option<tauri::Theme> {
    match theme {
        "light" => Some(tauri::Theme::Light),
        "dark" => Some(tauri::Theme::Dark),
        _ => None,
    }
}

fn current_theme(app: &AppHandle) -> String {
    match read_setting(app, &keys::UI_THEME) {
        keys::Theme::System => "system",
        keys::Theme::Light => "light",
        keys::Theme::Dark => "dark",
    }
    .to_owned()
}

fn apply_native_theme(app: &AppHandle, theme: &str) {
    app.set_theme(native_theme(theme));
}

/// Re-apply `ui.theme` (native window theme + `THEME_EVENT` for the webviews).
/// Called by the settings dispatcher, whoever changed the setting.
pub fn apply_theme(app: &AppHandle) {
    let theme = current_theme(app);
    apply_native_theme(app, &theme);
    let _ = app.emit(THEME_EVENT, theme);
}

/// Re-apply `overlay.enabled` / `overlay.anchor`: hide or re-place the overlay.
pub fn apply_overlay_settings(app: &AppHandle) {
    let Some(windows) = app.try_state::<Windows>() else { return };
    let Some(w) = app.get_webview_window(OVERLAY) else { return };
    if !read_setting(app, &keys::OVERLAY_ENABLED) {
        let _ = w.hide();
        windows.overlay().visible = false;
    } else if windows.overlay().visible {
        place_overlay(app, &w);
    }
}

/// The stored spelling of an `overlay.anchor` value.
fn anchor_name(anchor: keys::OverlayAnchor) -> &'static str {
    match anchor {
        keys::OverlayAnchor::Caret => "caret",
        keys::OverlayAnchor::Cursor => "cursor",
        keys::OverlayAnchor::TopCenter => "top_center",
        keys::OverlayAnchor::BottomCenter => "bottom_center",
        keys::OverlayAnchor::TopRight => "top_right",
    }
}

/// Map `overlay.anchor` to placement preferences.
pub fn anchor_prefs(anchor: &str) -> PlacementPrefs {
    let mode = match anchor {
        "cursor" => AnchorMode::Cursor,
        "top_center" => AnchorMode::Edge(EdgePosition::TopCenter),
        "bottom_center" => AnchorMode::Edge(EdgePosition::BottomCenter),
        "top_right" => AnchorMode::Edge(EdgePosition::TopRight),
        _ => AnchorMode::Caret,
    };
    PlacementPrefs {
        mode,
        align: HorizontalAlign::Center,
        offset: Point::new(0.0, 16.0),
        ..Default::default()
    }
}

/// Shell preferences shown in Settings → General.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub struct ShellSettings {
    #[ts(type = "\"system\" | \"light\" | \"dark\"")]
    pub theme: String,
    pub overlay_enabled: bool,
    #[ts(type = "\"caret\" | \"cursor\" | \"top_center\" | \"bottom_center\" | \"top_right\"")]
    pub overlay_anchor: String,
    pub keep_running_in_tray: bool,
    pub autostart: bool,
    pub autostart_supported: bool,
    /// Active quick-action shortcut; `None` = off.
    pub quick_shortcut: Option<String>,
    pub quick_shortcut_default: String,
    /// Why the quick shortcut is not working (e.g. Accessibility permission).
    pub quick_shortcut_error: Option<String>,
    /// Shortcut that starts/stops a meeting; `None` = off.
    pub meeting_shortcut: Option<String>,
    pub meeting_shortcut_default: String,
    /// Why the meeting shortcut is not working.
    pub meeting_shortcut_error: Option<String>,
    /// Shortcut that starts/stops a system-audio-only recording; `None` = off.
    pub system_audio_shortcut: Option<String>,
    pub system_audio_shortcut_default: String,
    /// Why the system-audio shortcut is not working.
    pub system_audio_shortcut_error: Option<String>,
}

#[tauri::command]
async fn shell_settings(app: AppHandle) -> CmdResult<ShellSettings> {
    let (autostart, autostart_supported) = crate::lifecycle::autostart_state();
    // The Accessibility permission may have been granted since the last
    // attempt: retry so the shortcut starts working without a restart.
    for which in ShellShortcut::ALL {
        let failed = app.state::<Windows>().shortcut(which).error.is_some();
        if failed && dint_shortcuts::has_permission() {
            let handle = app.clone();
            let _ = tauri::async_runtime::spawn_blocking(move || apply_shell_shortcut(&handle, which)).await;
        }
    }
    Ok(ShellSettings {
        theme: current_theme(&app),
        overlay_enabled: read_setting(&app, &keys::OVERLAY_ENABLED),
        overlay_anchor: anchor_name(read_setting(&app, &keys::OVERLAY_ANCHOR)).to_owned(),
        keep_running_in_tray: read_setting(&app, &keys::APP_KEEP_RUNNING_IN_TRAY),
        autostart,
        autostart_supported,
        quick_shortcut: quick_shortcut_from_setting(read_shortcut(&app, ShellShortcut::Quick).as_ref()),
        quick_shortcut_default: QUICK_SHORTCUT_DEFAULT.to_owned(),
        quick_shortcut_error: app.state::<Windows>().quick_shortcut().error.clone(),
        meeting_shortcut: meeting_shortcut_from_setting(read_shortcut(&app, ShellShortcut::Meeting).as_ref()),
        meeting_shortcut_default: MEETING_SHORTCUT_SUGGESTED.to_owned(),
        meeting_shortcut_error: app.state::<Windows>().shortcut(ShellShortcut::Meeting).error.clone(),
        system_audio_shortcut: meeting_shortcut_from_setting(
            read_shortcut(&app, ShellShortcut::SystemAudio).as_ref(),
        ),
        system_audio_shortcut_default: SYSTEM_AUDIO_SHORTCUT_SUGGESTED.to_owned(),
        system_audio_shortcut_error: app
            .state::<Windows>()
            .shortcut(ShellShortcut::SystemAudio)
            .error
            .clone(),
    })
}

/// Settings written through [`set_shell_setting`] (not the generic `set_setting`).
pub const SHELL_SETTINGS: [&str; 7] = [
    "ui.theme",
    "overlay.anchor",
    "overlay.enabled",
    "app.keep_running_in_tray",
    "shortcuts.quick",
    "shortcuts.meeting",
    "shortcuts.system_audio",
];

/// Validate a shell setting value; returns the normalized JSON to store.
pub fn validate_shell_setting(key: &str, value: &serde_json::Value) -> Result<serde_json::Value, String> {
    use serde_json::Value;
    let typed =
        |k: &dyn dint_store::AnySettingKey, msg: &str| k.normalize(value.clone()).map_err(|_| msg.to_owned());
    if key == keys::UI_THEME.key() {
        typed(&keys::UI_THEME, "theme must be system, light or dark")
    } else if key == keys::OVERLAY_ANCHOR.key() {
        typed(&keys::OVERLAY_ANCHOR, "unknown overlay position")
    } else if key == keys::OVERLAY_ENABLED.key() || key == keys::APP_KEEP_RUNNING_IN_TRAY.key() {
        value.as_bool().map(Value::from).ok_or_else(|| format!("{key} must be true or false"))
    } else if ShellShortcut::for_key(key).is_some() {
        match value {
            Value::Null => Ok(Value::from("")),
            Value::String(s) => validate_quick_shortcut(s).map(Value::from),
            _ => Err("the shortcut must be text".into()),
        }
    } else {
        Err(format!("{key} is not a shell setting"))
    }
}

#[tauri::command]
async fn set_shell_setting(app: AppHandle, key: String, value: serde_json::Value) -> CmdResult<()> {
    let value = validate_shell_setting(&key, &value).map_err(CmdError::from)?;
    if let Some(which) = ShellShortcut::for_key(&key) {
        for other in which.others() {
            let other_stored = read_shortcut(&app, other);
            if let Some(e) = shortcut_conflict(value.as_str().unwrap_or(""), other, other_stored.as_ref()) {
                return Err(CmdError::from(e));
            }
        }
    }
    let setting = keys::find(&key).ok_or_else(|| CmdError::from(format!("{key} is not a shell setting")))?;
    app.state::<AppState>().store().set_json(setting, value)?;
    // Theme and overlay are re-applied by the settings dispatcher
    // (`crate::settings_sync`), also for changes from sync.
    if let Some(which) = ShellShortcut::for_key(&key) {
        let handle = app.clone();
        // Starting a keyboard listener can block briefly; keep it off the
        // async workers.
        tauri::async_runtime::spawn_blocking(move || apply_shell_shortcut(&handle, which))
            .await
            .map_err(CmdError::from)?;
        if let Some(e) = app.state::<Windows>().shortcut(which).error.clone() {
            return Err(CmdError::from(e));
        }
    }
    Ok(())
}

// --- overlay ------------------------------------------------------------------

/// Classify a dictation failure message for the overlay.
pub fn error_kind(message: &str) -> OverlayErrorKind {
    let m = message.to_lowercase();
    if m.contains("accessibility") {
        OverlayErrorKind::AccessibilityPermission
    } else if (m.contains("microphone") || m.contains("audio"))
        && (m.contains("permission") || m.contains("denied"))
    {
        OverlayErrorKind::MicrophonePermission
    } else if m.contains("microphone") || m.contains("input device") || m.contains("no device") {
        OverlayErrorKind::NoMicrophone
    } else if m.contains("model")
        && (m.contains("missing") || m.contains("not installed") || m.contains("download"))
    {
        OverlayErrorKind::ModelMissing
    } else {
        OverlayErrorKind::Other
    }
}

/// What the OS says when a recognized dictation could not be inserted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InsertProbe {
    /// The Accessibility permission is granted.
    pub accessibility_trusted: bool,
    /// A password field is focused now.
    pub secure_field: bool,
}

/// Overlay events for a dictation status change (without the `Tick`).
/// `start` builds the `DictationStarted` event (target app lookup is lazy);
/// `probe` is only called for a dictation that could not be inserted.
pub fn overlay_events(
    prev: DictationState,
    status: &DictationStatus,
    start: impl FnOnce() -> OverlayEvent,
    probe: impl FnOnce() -> InsertProbe,
) -> Vec<OverlayEvent> {
    use DictationState as D;
    let mut out = Vec::new();
    match status.state {
        D::Recording => {
            if prev != D::Recording {
                out.push(start());
            }
            if let Some(level) = status.level {
                out.push(OverlayEvent::Level { level });
            }
        }
        D::Transcribing if prev != D::Transcribing => out.push(OverlayEvent::ProcessingStarted),
        D::Inserted if prev != D::Inserted => out.push(OverlayEvent::DictationFinished),
        D::Idle if prev == D::Recording => out.push(OverlayEvent::DictationCancelled),
        D::Idle if prev == D::Transcribing => out.push(OverlayEvent::DictationFinished),
        D::Failed if prev != D::Failed => match &status.dictation {
            // Recognized but not inserted: show the text with Copy / Open. Without
            // the Accessibility permission nothing can be inserted anywhere, so
            // show "Fix" instead (the text is in the history either way).
            Some(d) if !d.final_text.trim().is_empty() => {
                let p = probe();
                out.push(if p.accessibility_trusted {
                    OverlayEvent::NotInserted { text: d.final_text.clone(), secure_field: p.secure_field }
                } else {
                    OverlayEvent::Error { kind: OverlayErrorKind::AccessibilityPermission, message: None }
                });
            }
            _ => {
                let message = status.message.clone().unwrap_or_default();
                out.push(OverlayEvent::Error { kind: error_kind(&message), message: Some(message) });
            }
        },
        _ => {}
    }
    out
}

/// Called on every dictation status change (drives the recording overlay).
pub fn on_dictation_status(app: &AppHandle, status: &DictationStatus) {
    let Some(windows) = app.try_state::<Windows>() else { return };
    let now_ms = windows.now_ms();
    let mut rt = windows.overlay();
    let events = overlay_events(
        rt.prev,
        status,
        || {
            let target = dint_insertion::focused_target();
            OverlayEvent::DictationStarted {
                target_app: target.and_then(|t| t.name),
                secure_field: dint_insertion::secure_field_focused(),
                locked: false,
            }
        },
        || InsertProbe {
            // Only macOS gates insertion on this permission (elsewhere it reports false).
            accessibility_trusted: !cfg!(target_os = "macos") || dint_insertion::accessibility_trusted(false),
            secure_field: dint_insertion::secure_field_focused(),
        },
    );
    rt.prev = status.state;
    if events.is_empty() {
        return;
    }
    rt.model.apply(OverlayEvent::Tick { now_ms });
    for e in events {
        rt.model.apply(e);
    }
    drop(rt);
    publish_overlay(app, &windows);
}

/// Called when a meeting is paused or resumed (lifecycle recording watch).
pub fn on_meeting_paused(app: &AppHandle, paused: bool) {
    if let Some(windows) = app.try_state::<Windows>() {
        windows.overlay().meeting_paused = paused;
    }
    apply_overlay_event(app, OverlayEvent::MeetingPaused { paused });
}

/// Called when a meeting recording starts or stops (lifecycle recording watch).
pub fn on_meeting_state(app: &AppHandle, recording: bool) {
    let Some(windows) = app.try_state::<Windows>() else { return };
    let now_ms = windows.now_ms();
    {
        let mut rt = windows.overlay();
        rt.model.apply(OverlayEvent::Tick { now_ms });
        rt.model.apply(if recording { OverlayEvent::MeetingStarted } else { OverlayEvent::MeetingStopped });
        rt.meeting_paused = false;
    }
    publish_overlay(app, &windows);
}

fn apply_overlay_event(app: &AppHandle, event: OverlayEvent) {
    let Some(windows) = app.try_state::<Windows>() else { return };
    let now_ms = windows.now_ms();
    {
        let mut rt = windows.overlay();
        rt.model.apply(OverlayEvent::Tick { now_ms });
        rt.model.apply(event);
    }
    publish_overlay(app, &windows);
}

/// Send the view to the overlay window and show/hide/place it.
fn publish_overlay(app: &AppHandle, windows: &Windows) {
    let enabled = read_setting(app, &keys::OVERLAY_ENABLED);
    let mut rt = windows.overlay();
    let view = rt.model.view();
    rt.error_since = match (view.state, rt.error_since) {
        (OverlayState::Error, None) => Some(Instant::now()),
        (OverlayState::Error, since) => since,
        _ => None,
    };
    let want_visible = enabled && view.visible;
    let changed = rt.last_sent.as_ref() != Some(&view);
    let show = want_visible && !rt.visible;
    let hide = !want_visible && rt.visible;
    rt.visible = want_visible;
    rt.last_sent = Some(view.clone());
    drop(rt);

    let Some(w) = app.get_webview_window(OVERLAY) else { return };
    if changed {
        let _ = w.emit_to(OVERLAY, OVERLAY_EVENT, &view);
        let _ = w.set_ignore_cursor_events(!view.clickable);
    }
    if show {
        place_overlay(app, &w);
        // macOS: a non-activating panel ordered front without becoming key.
        // Elsewhere `focusable(false)` keeps the overlay from taking focus.
        #[cfg(target_os = "macos")]
        let shown = panels::show_overlay(app);
        #[cfg(not(target_os = "macos"))]
        let shown = false;
        if !shown {
            let _ = w.show();
        }
        start_ticker(app);
    } else if hide {
        let _ = w.hide();
    }
}

fn place_overlay(app: &AppHandle, w: &WebviewWindow) {
    let monitors = shell_monitors(app);
    let anchor_setting = anchor_name(read_setting(app, &keys::OVERLAY_ANCHOR));
    let anchor = Anchor { cursor: cursor_logical(app, &monitors), ..Default::default() };
    let placement = place(&anchor, OVERLAY_SIZE, &monitors, &anchor_prefs(anchor_setting));
    if let Some(p) = placement.physical {
        let _ = w.set_size(PhysicalSize::new(p.width, p.height));
        let _ = w.set_position(PhysicalPosition::new(p.x, p.y));
    }
}

/// While the overlay is visible: advance timers, expire transient states.
fn start_ticker(app: &AppHandle) {
    let Some(windows) = app.try_state::<Windows>() else { return };
    if windows.ticker_running.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    let _ = std::thread::Builder::new().name("overlay-ticker".into()).spawn(move || {
        let windows = app.state::<Windows>();
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let now_ms = windows.now_ms();
            let visible = {
                let mut rt = windows.overlay();
                if !rt.visible {
                    break;
                }
                rt.model.apply(OverlayEvent::Tick { now_ms });
                let limit = if rt.model.kept_text().is_some() { KEPT_TEXT_VISIBLE } else { ERROR_VISIBLE };
                if rt.error_since.is_some_and(|t| t.elapsed() >= limit) {
                    rt.model.apply(OverlayEvent::ErrorDismissed);
                }
                rt.visible
            };
            if visible {
                publish_overlay(&app, &windows);
            }
        }
        windows.ticker_running.store(false, Ordering::SeqCst);
    });
}

#[tauri::command]
fn overlay_view(windows: tauri::State<'_, Windows>) -> OverlayView {
    windows.overlay().model.view()
}

/// A click on an overlay button.
#[tauri::command]
async fn overlay_action(app: AppHandle, action: String) -> CmdResult<()> {
    let control = crate::recording::control(&app);
    let meeting = Some(dint_recording::Kind::Meeting);
    match action.as_str() {
        "stop" => control.stop_dictation(),
        "cancel" => control.cancel_dictation(),
        "lock" => apply_overlay_event(&app, OverlayEvent::LockChanged { locked: true }),
        // Overlay state follows through the `RecordingControl` subscription.
        "pause_meeting" | "resume_meeting" => {
            control.pause(meeting, action == "pause_meeting").map_err(|e| CmdError::from(e.message))?
        }
        "stop_meeting" => control.stop(meeting).map_err(|e| CmdError::from(e.message))?,
        // Discard the dictation and record what the computer plays instead.
        "system_audio" => {
            let handle = app.clone();
            let result = tauri::async_runtime::spawn_blocking(move || toggle_system_audio(&handle))
                .await
                .map_err(CmdError::from)?;
            if let Err(e) = result {
                apply_overlay_event(
                    &app,
                    OverlayEvent::Error { kind: OverlayErrorKind::Other, message: Some(e.clone()) },
                );
                return Err(CmdError::from(e));
            }
        }
        "fix" => {
            apply_overlay_event(&app, OverlayEvent::ErrorDismissed);
            open_page(&app, "settings");
        }
        "dismiss" => apply_overlay_event(&app, OverlayEvent::ErrorDismissed),
        "copy" => {
            let text = app.state::<Windows>().overlay().model.kept_text().map(str::to_owned);
            let text = text.ok_or_else(|| CmdError::from("There is no text to copy"))?;
            copy_text(&text).map_err(CmdError::from)?;
            apply_overlay_event(&app, OverlayEvent::ErrorDismissed);
        }
        "open_history" => {
            apply_overlay_event(&app, OverlayEvent::ErrorDismissed);
            open_page(&app, "dictations");
        }
        "apply" | "ignore" => apply_overlay_event(&app, OverlayEvent::SuggestionResolved),
        "undo" => apply_overlay_event(&app, OverlayEvent::CorrectionUndone),
        other => return Err(CmdError::from(format!("unknown overlay action {other:?}"))),
    }
    Ok(())
}

// --- quick-action popup ----------------------------------------------------------

/// Show the quick-action popup at the mouse cursor.
pub fn show_quick_at_cursor(app: &AppHandle) {
    let Some(w) = app.get_webview_window(QUICK) else { return };
    let monitors = shell_monitors(app);
    let anchor = Anchor { cursor: cursor_logical(app, &monitors), ..Default::default() };
    let prefs = PlacementPrefs {
        mode: AnchorMode::Cursor,
        fallback_edge: EdgePosition::TopRight,
        offset: Point::new(0.0, 4.0),
        margin: 8.0,
        align: HorizontalAlign::Start,
    };
    let placement = place(&anchor, QUICK_SIZE, &monitors, &prefs);
    if let Some(p) = placement.physical {
        let _ = w.set_size(PhysicalSize::new(p.width, p.height));
        let _ = w.set_position(PhysicalPosition::new(p.x, p.y));
    }
    let _ = w.emit_to(QUICK, QUICK_SHOWN_EVENT, ());
    #[cfg(target_os = "macos")]
    if panels::show_quick(app) {
        return;
    }
    let _ = w.show();
    let _ = w.set_focus();
}

/// Toggle the quick popup (global shortcut): hide it when visible, else
/// show it at the cursor.
pub fn toggle_quick(app: &AppHandle) {
    let visible = app.get_webview_window(QUICK).and_then(|w| w.is_visible().ok()).unwrap_or(false);
    if visible {
        if let Some(w) = app.get_webview_window(QUICK) {
            let _ = w.hide();
        }
    } else {
        show_quick_at_cursor(app);
    }
}

// --- quick-action shortcut ---------------------------------------------------------

/// Effective quick shortcut from the stored setting: `None` (missing or
/// not a string) = default, `""` = off.
pub fn quick_shortcut_from_setting(stored: Option<&serde_json::Value>) -> Option<String> {
    match stored.and_then(|v| v.as_str()) {
        Some(s) if s.trim().is_empty() => None,
        Some(s) => Some(s.trim().to_owned()),
        None => Some(QUICK_SHORTCUT_DEFAULT.to_owned()),
    }
}

/// Effective meeting shortcut from the stored setting: missing, not a
/// string or empty = off (there is no default, to avoid clashing with
/// shortcuts of other apps).
pub fn meeting_shortcut_from_setting(stored: Option<&serde_json::Value>) -> Option<String> {
    stored.and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// A global shortcut owned by the shell (not the dictation shortcut).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellShortcut {
    /// Opens the quick-action popup.
    Quick,
    /// Starts or stops a meeting recording.
    Meeting,
    /// Starts or stops a system-audio-only recording (switching over from a
    /// running dictation).
    SystemAudio,
}

impl ShellShortcut {
    /// Every shell shortcut, in priority order: a later one never shadows
    /// an earlier one (see [`apply_shell_shortcut`]).
    pub const ALL: [Self; 3] = [Self::Quick, Self::Meeting, Self::SystemAudio];

    pub fn for_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.key() == key)
    }

    /// `shortcuts.quick` (default [`QUICK_SHORTCUT_DEFAULT`]), `shortcuts.meeting`
    /// or `shortcuts.system_audio` (both default off).
    pub fn setting(self) -> &'static dyn dint_store::AnySettingKey {
        match self {
            Self::Quick => &keys::SHORTCUTS_QUICK,
            Self::Meeting => &keys::SHORTCUTS_MEETING,
            Self::SystemAudio => &keys::SHORTCUTS_SYSTEM_AUDIO,
        }
    }

    pub fn key(self) -> &'static str {
        self.setting().key()
    }

    /// The other shell shortcuts (a binding may not repeat one of them).
    pub fn others(self) -> impl Iterator<Item = Self> {
        Self::ALL.into_iter().filter(move |s| *s != self)
    }

    /// The shortcuts that win over this one when the bindings clash.
    fn higher(self) -> impl Iterator<Item = Self> {
        Self::ALL.into_iter().take_while(move |s| *s != self)
    }

    fn label(self) -> &'static str {
        match self {
            Self::Quick => "quick actions",
            Self::Meeting => "meeting",
            Self::SystemAudio => "system audio",
        }
    }

    /// Effective binding for a stored setting value (`None` = off).
    pub fn wanted(self, stored: Option<&serde_json::Value>) -> Option<String> {
        match self {
            Self::Quick => quick_shortcut_from_setting(stored),
            Self::Meeting | Self::SystemAudio => meeting_shortcut_from_setting(stored),
        }
    }

    /// Run on every press (main thread).
    fn fire(self, app: &AppHandle) {
        match self {
            Self::Quick => toggle_quick(app),
            Self::Meeting => {
                // Starting/stopping a meeting opens devices and files: off the main thread.
                let app = app.clone();
                let _ = std::thread::Builder::new().name("meeting-shortcut".into()).spawn(move || {
                    if let Err(e) = toggle_meeting(&app) {
                        tracing::warn!(error = %e, "meeting shortcut failed");
                        apply_overlay_event(
                            &app,
                            OverlayEvent::Error { kind: OverlayErrorKind::Other, message: Some(e) },
                        );
                    }
                });
            }
            Self::SystemAudio => {
                // May wait for a dictation to close and for the permission prompt.
                let app = app.clone();
                let _ = std::thread::Builder::new().name("system-audio-shortcut".into()).spawn(move || {
                    if let Err(e) = toggle_system_audio(&app) {
                        tracing::warn!(error = %e, "system audio shortcut failed");
                        apply_overlay_event(
                            &app,
                            OverlayEvent::Error { kind: OverlayErrorKind::Other, message: Some(e) },
                        );
                    }
                });
            }
        }
    }
}

/// Error when `binding` is the same shortcut as `other`'s stored binding
/// (both normalized, so `alt+ctrl+m` equals `ctrl+alt+m`).
pub fn shortcut_conflict(
    binding: &str,
    other: ShellShortcut,
    other_stored: Option<&serde_json::Value>,
) -> Option<String> {
    let mine = validate_quick_shortcut(binding).ok().filter(|b| !b.is_empty())?;
    let theirs = other.wanted(other_stored).and_then(|b| validate_quick_shortcut(&b).ok())?;
    (mine == theirs).then(|| format!("{mine} is already the {} shortcut", other.label()))
}

/// Error when the dictation shortcut `binding` is the same shortcut as the
/// quick-action, meeting or system-audio shortcut (`stored`: their stored setting values,
/// as for [`shortcut_conflict`]). Compared as parsed bindings, so the order
/// of modifiers does not matter.
pub fn dictation_shortcut_conflict(
    binding: &str,
    stored: impl Fn(ShellShortcut) -> Option<serde_json::Value>,
) -> Option<String> {
    let mine = dint_shortcuts::parse_binding(binding.trim()).ok()?;
    ShellShortcut::ALL.into_iter().find_map(|other| {
        let theirs = other.wanted(stored(other).as_ref())?;
        let theirs = dint_shortcuts::parse_binding(&theirs).ok()?;
        (theirs == mine).then(|| format!("{mine} is already the {} shortcut", other.label()))
    })
}

/// Start a meeting, or stop the one that is recording. Returns the new
/// meeting id, or `"stopped"`.
pub fn toggle_meeting(app: &AppHandle) -> Result<String, String> {
    let target = ToggleTarget::Recording(dint_recording::Kind::Meeting);
    match crate::recording::control(app).toggle(target).map_err(crate::recording::message)? {
        (_, Some(id)) => Ok(id),
        _ => Ok("stopped".into()),
    }
}

/// What the system-audio toggle does (pure; tested).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemAudioAction {
    /// Start a system-audio-only recording.
    Start,
    /// Discard the running dictation, then start recording system audio.
    SwitchFromDictation,
    /// Stop the system-audio recording that is running.
    Stop,
    /// Something else runs; the message says what.
    Busy(String),
}

/// Decide the system-audio toggle for `snap`; `system_only` = the running
/// meeting records only the system audio.
pub fn system_audio_action(snap: &dint_recording::ControlSnapshot, system_only: bool) -> SystemAudioAction {
    use dint_recording::{DictationPhase, Kind, Phase};
    match snap.recording {
        Some(_) if snap.phase == Some(Phase::Starting) => {
            SystemAudioAction::Busy("A recording is starting; try again in a moment".into())
        }
        Some(Kind::Meeting) if system_only => SystemAudioAction::Stop,
        Some(k) => SystemAudioAction::Busy(k.busy_message(Kind::Meeting)),
        None => match snap.dictation {
            DictationPhase::Recording => SystemAudioAction::SwitchFromDictation,
            // A dictation cannot be cancelled while its microphone opens.
            DictationPhase::Starting => {
                SystemAudioAction::Busy("A dictation is starting; try again in a moment".into())
            }
            DictationPhase::Processing => {
                SystemAudioAction::Busy("A dictation is still finishing; try again in a moment".into())
            }
            DictationPhase::Idle => SystemAudioAction::Start,
        },
    }
}

/// The running meeting records only the system audio.
fn system_only_running(app: &AppHandle) -> bool {
    matches!(
        crate::recording::controller(app).status(dint_recording::Kind::Meeting),
        Ok(Some(p)) if p.clone().meeting().is_some_and(|m| m.system_only)
    )
}

/// Start recording the system audio (discarding a running dictation), or
/// stop the system-audio recording. Returns the new meeting id or
/// `"stopped"`. Blocking: may wait for the dictation to close and for the
/// permission prompt.
pub fn toggle_system_audio(app: &AppHandle) -> Result<String, String> {
    let control = crate::recording::control(app);
    match system_audio_action(&control.snapshot(), system_only_running(app)) {
        SystemAudioAction::Stop => {
            control.stop(Some(dint_recording::Kind::Meeting)).map_err(crate::recording::message)?;
            Ok("stopped".into())
        }
        SystemAudioAction::Busy(msg) => Err(msg),
        SystemAudioAction::Start => crate::meetings::start_system_audio_blocking(app),
        SystemAudioAction::SwitchFromDictation => {
            // Check before discarding the dictation: a denied permission or a
            // missing loopback device would leave the user with nothing.
            crate::meetings::ensure_system_audio_ready()?;
            control.cancel_dictation();
            // The dictation closes its microphone on its own thread.
            let deadline = Instant::now() + Duration::from_secs(3);
            while control.snapshot().dictation != dint_recording::DictationPhase::Idle {
                if Instant::now() > deadline {
                    return Err("The dictation did not stop in time; try again".into());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            crate::meetings::start_system_audio_blocking(app)
        }
    }
}

/// Validate a global shell shortcut and return its normalized form. It
/// needs a regular key plus at least one modifier, so typing never triggers
/// it by accident. An empty value (= off) is returned as `""`.
pub fn validate_quick_shortcut(binding: &str) -> Result<String, String> {
    let binding = binding.trim();
    if binding.is_empty() {
        return Ok(String::new());
    }
    use dint_plugin::ShortcutSource as _;
    dint_shortcuts::GlobalShortcutSource.validate(binding).map_err(|e| e.to_string())?;
    let parsed = dint_shortcuts::parse_binding(binding).map_err(|e| e.to_string())?;
    if parsed.is_modifier_only() {
        return Err("the shortcut needs a key, not only modifiers".into());
    }
    if !parsed.has_modifiers() {
        return Err("the shortcut needs at least one modifier (ctrl, alt, shift or cmd)".into());
    }
    Ok(parsed.to_string())
}

/// (Re)start the global quick-action shortcut from the settings.
pub fn apply_quick_shortcut(app: &AppHandle) {
    apply_shell_shortcut(app, ShellShortcut::Quick);
}

/// (Re)start a global shell shortcut from the settings. Errors (e.g.
/// missing Accessibility permission) are kept for Settings → General.
pub fn apply_shell_shortcut(app: &AppHandle, which: ShellShortcut) {
    let Some(windows) = app.try_state::<Windows>() else { return };
    let stored = read_shortcut(app, which);
    let wanted = which.wanted(stored.as_ref());
    let mut qs = windows.shortcut(which);
    if qs.listener.is_some() && qs.binding == wanted {
        return; // already listening for this binding
    }
    if let Some(old) = qs.listener.take()
        && let Err(e) = old.stop()
    {
        tracing::debug!(%e, shortcut = which.key(), "stopping the shortcut failed");
    }
    qs.binding = wanted.clone();
    qs.error = None;
    let Some(binding) = wanted else { return };
    let handle = app.clone();
    let sink: dint_plugin::ShortcutSink = Box::new(move |event| {
        if event == dint_plugin::ShortcutEvent::Pressed {
            let app = handle.clone();
            let _ = handle.run_on_main_thread(move || which.fire(&app));
        }
    });
    use dint_plugin::ShortcutSource as _;
    // Settings written outside the settings page (sync, control API) skip
    // the duplicate check: never let a shortcut shadow a higher one (quick
    // actions, then meeting).
    let conflict =
        which.higher().find_map(|h| shortcut_conflict(&binding, h, read_shortcut(app, h).as_ref()));
    let result = match conflict {
        Some(e) => Err(e),
        None => validate_quick_shortcut(&binding)
            .and_then(|b| dint_shortcuts::GlobalShortcutSource.listen(&b, sink).map_err(|e| e.to_string())),
    };
    match result {
        Ok(listener) => {
            tracing::info!(%binding, shortcut = which.key(), "global shortcut active");
            qs.listener = Some(listener);
        }
        Err(e) => {
            tracing::warn!(%binding, shortcut = which.key(), error = %e, "global shortcut unavailable");
            qs.error = Some(e);
        }
    }
}

/// Re-apply the shell shortcuts whenever `shortcuts.quick`,
/// `shortcuts.meeting` or `shortcuts.system_audio` changes, whoever wrote
/// it (settings page, sync, control API).
fn watch_quick_shortcut(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else { return };
    let rx = state.store().subscribe_settings();
    let app = app.clone();
    let _ = std::thread::Builder::new().name("quick-shortcut-watch".into()).spawn(move || {
        while let Ok(changed) = rx.recv() {
            // The meeting and system-audio shortcuts depend on the higher
            // ones (conflict check): re-apply them whenever any changes.
            let quick = ShellShortcut::Quick.key();
            if changed.keys.iter().any(|k| k == quick) {
                apply_shell_shortcut(&app, ShellShortcut::Quick);
            }
            if changed.keys.iter().any(|k| ShellShortcut::for_key(k).is_some()) {
                apply_shell_shortcut(&app, ShellShortcut::Meeting);
                apply_shell_shortcut(&app, ShellShortcut::SystemAudio);
            }
        }
    });
}

/// Check a shortcut typed in Settings; returns the normalized binding.
#[tauri::command]
async fn validate_shortcut(binding: String) -> CmdResult<String> {
    validate_quick_shortcut(&binding).map_err(CmdError::from)
}

#[tauri::command]
async fn show_quick(app: AppHandle) -> CmdResult<()> {
    show_quick_at_cursor(&app);
    Ok(())
}

#[tauri::command]
async fn hide_quick(app: AppHandle) -> CmdResult<()> {
    if let Some(w) = app.get_webview_window(QUICK) {
        let _ = w.hide();
    }
    Ok(())
}

#[tauri::command]
async fn open_settings_window(app: AppHandle) -> CmdResult<()> {
    open_settings(&app);
    Ok(())
}

/// State shown in the quick popup.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub struct QuickState {
    pub dictating: bool,
    pub meeting: bool,
    /// The running meeting records only the system audio.
    pub system_audio: bool,
    pub has_last_dictation: bool,
}

#[tauri::command]
async fn quick_state(app: AppHandle) -> CmdResult<QuickState> {
    let snap = crate::recording::control(&app).snapshot();
    let has_last_dictation =
        app.state::<AppState>().store().recent_dictations(1).map(|v| !v.is_empty()).unwrap_or(false);
    Ok(QuickState {
        dictating: snap.dictation.holds_microphone(),
        meeting: snap.meeting(),
        system_audio: snap.meeting() && system_only_running(&app),
        has_last_dictation,
    })
}

/// Hide our popup so the keyboard focus returns to the app the user was in.
///
/// On macOS the popup is a non-activating panel: the other app stayed
/// active the whole time, so hiding the panel is enough (no `app.hide()`).
/// Elsewhere the window manager needs a moment to refocus the previous window.
fn release_focus(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(QUICK) {
        let _ = w.hide();
    }
    let settle = if cfg!(target_os = "macos") { 60 } else { 200 };
    std::thread::sleep(Duration::from_millis(settle));
}

/// Insert the last dictation into the focused app, else copy it. Returns
/// `"inserted"` or `"copied"`.
pub fn paste_last_dictation(app: &AppHandle) -> Result<&'static str, String> {
    let state = app.state::<AppState>();
    let last = state.store().recent_dictations(1).map_err(|e| e.to_string())?;
    let Some(text) = last.into_iter().next().map(|d| d.final_text).filter(|t| !t.is_empty()) else {
        return Err("There is no dictation yet".into());
    };
    match dint_insertion::focused_target().map(|t| crate::dictation::insert_text(app, t, &text)) {
        Some(Ok(_)) => return Ok("inserted"),
        Some(Err(e)) => tracing::debug!(%e, "paste last dictation: not inserted, copying"),
        None => {}
    }
    copy_text(&text)?;
    Ok("copied")
}

/// Explicit user copy (A3: only after a click).
pub fn copy_text(text: &str) -> Result<(), String> {
    dint_clipboard::ClipboardService::system().and_then(|c| c.copy_text(text)).map_err(|e| e.to_string())
}

#[tauri::command]
async fn quick_action(app: AppHandle, action: String) -> CmdResult<String> {
    let handle = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || run_quick_action(&handle, &action))
        .await
        .map_err(CmdError::from)?;
    result.map_err(CmdError::from)
}

fn run_quick_action(app: &AppHandle, action: &str) -> Result<String, String> {
    match action {
        "toggle_dictation" => {
            let control = crate::recording::control(app);
            if matches!(toggle_action(ToggleTarget::Dictation, &control.snapshot()), ToggleAction::Start(_)) {
                // Hide first so the target app has the focus when recording starts.
                release_focus(app);
            }
            match control.toggle(ToggleTarget::Dictation).map_err(crate::recording::message)? {
                (ToggleAction::StopDictation, _) => Ok("stopped".into()),
                _ => Ok("started".into()),
            }
        }
        "toggle_meeting" => {
            if let Some(w) = app.get_webview_window(QUICK) {
                let _ = w.hide();
            }
            toggle_meeting(app)
        }
        "toggle_system_audio" => {
            if let Some(w) = app.get_webview_window(QUICK) {
                let _ = w.hide();
            }
            toggle_system_audio(app)
        }
        "paste_last" => {
            release_focus(app);
            paste_last_dictation(app).map(str::to_owned)
        }
        "history" => {
            if let Some(w) = app.get_webview_window(QUICK) {
                let _ = w.hide();
            }
            open_page(app, "dictations");
            Ok("opened".into())
        }
        "settings" => {
            if let Some(w) = app.get_webview_window(QUICK) {
                let _ = w.hide();
            }
            open_page(app, "settings");
            Ok("opened".into())
        }
        "main" => {
            if let Some(w) = app.get_webview_window(QUICK) {
                let _ = w.hide();
            }
            show_main(app);
            Ok("opened".into())
        }
        other => Err(format!("unknown quick action {other:?}")),
    }
}

// --- drag and drop ------------------------------------------------------------

/// True for audio/video files we can import.
pub fn is_media_file(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| MEDIA_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub(crate) struct ImportStatus {
    file: String,
    #[ts(type = "\"rejected\" | \"started\" | \"done\" | \"failed\"")]
    state: &'static str,
    meeting_id: Option<String>,
    error: Option<String>,
}

fn import_dropped(app: &AppHandle, paths: Vec<PathBuf>) {
    let (media, other): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| is_media_file(p));
    for p in other {
        let _ = app.emit_to(
            MAIN,
            IMPORT_EVENT,
            ImportStatus {
                file: file_name(&p),
                state: "rejected",
                meeting_id: None,
                error: Some("Not an audio or video file".into()),
            },
        );
    }
    if media.is_empty() {
        return;
    }
    open_page(app, "meetings");
    let app = app.clone();
    let _ = std::thread::Builder::new().name("drop-import".into()).spawn(move || {
        for path in media {
            let file = file_name(&path);
            let _ = app.emit_to(
                MAIN,
                IMPORT_EVENT,
                ImportStatus { file: file.clone(), state: "started", meeting_id: None, error: None },
            );
            match crate::meetings::transcribe_file(&app, &path, None) {
                Ok(id) => {
                    let _ = app.emit_to(
                        MAIN,
                        IMPORT_EVENT,
                        ImportStatus { file, state: "done", meeting_id: Some(id.clone()), error: None },
                    );
                    open_page(&app, &format!("meetings/{id}"));
                }
                Err(e) => {
                    tracing::warn!(error = %e, "importing dropped file failed");
                    let _ = app.emit_to(
                        MAIN,
                        IMPORT_EVENT,
                        ImportStatus { file, state: "failed", meeting_id: None, error: Some(e) },
                    );
                }
            }
        }
    });
}

fn file_name(p: &std::path::Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

module_commands!(
    shell_settings,
    set_shell_setting,
    overlay_view,
    overlay_action,
    show_quick,
    hide_quick,
    quick_state,
    quick_action,
    open_settings_window,
    validate_shortcut,
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_conversion_uses_scale_and_work_area() {
        // Retina display: 2880x1800 physical at scale 2, menu bar 25 pt (50 px).
        let m = monitor_from_physical("main".into(), (0, 0), (2880, 1800), (0, 50, 2880, 1750), 2.0, true);
        assert_eq!(m.bounds, Rect::new(0.0, 0.0, 1440.0, 900.0));
        assert_eq!(m.work_area, Rect::new(0.0, 25.0, 1440.0, 875.0));
        assert!(m.is_primary);
        assert_eq!(m.physical_origin, Some((0, 0)));
        // Back to physical round-trips.
        let p = m.to_physical(&Rect::new(100.0, 100.0, 300.0, 56.0));
        assert_eq!((p.x, p.y, p.width, p.height), (200, 200, 600, 112));
    }

    #[test]
    fn monitor_left_of_primary_has_negative_coordinates() {
        let m = monitor_from_physical(
            "left".into(),
            (-1920, 0),
            (1920, 1080),
            (-1920, 0, 1920, 1040),
            1.0,
            false,
        );
        assert_eq!(m.bounds.x, -1920.0);
        assert_eq!(m.work_area.height, 1040.0);
        let empty_work = monitor_from_physical("x".into(), (0, 0), (100, 100), (0, 0, 0, 0), 0.0, false);
        assert_eq!(empty_work.work_area, empty_work.bounds);
        assert_eq!(empty_work.scale_factor, 1.0);
    }

    #[test]
    fn physical_points_map_to_the_right_monitor() {
        let monitors = vec![
            monitor_from_physical("a".into(), (0, 0), (2880, 1800), (0, 0, 2880, 1800), 2.0, true),
            monitor_from_physical("b".into(), (2880, 0), (1920, 1080), (2880, 0, 1920, 1080), 1.0, false),
        ];
        assert_eq!(physical_to_logical((200.0, 400.0), &monitors), Some(Point::new(100.0, 200.0)));
        // Second monitor: logical x starts at its own origin (2880 / 1.0).
        assert_eq!(physical_to_logical((2980.0, 10.0), &monitors), Some(Point::new(2980.0, 10.0)));
        assert_eq!(physical_to_logical((-5.0, 0.0), &monitors), None);
    }

    #[test]
    fn overlay_placement_stays_in_work_area() {
        let monitors =
            vec![monitor_from_physical("a".into(), (0, 0), (2880, 1800), (0, 50, 2880, 1750), 2.0, true)];
        // Edge: bottom centre, inside the work area.
        let p = place(&Anchor::default(), OVERLAY_SIZE, &monitors, &anchor_prefs("bottom_center"));
        assert!(monitors[0].work_area.contains_rect(&p.rect), "{p:?}");
        assert!((p.rect.center().x - 720.0).abs() < 1.0);
        // Cursor near the bottom-right corner: clamped on screen.
        let anchor = Anchor { cursor: Some(Point::new(1435.0, 895.0)), ..Default::default() };
        let p = place(&anchor, OVERLAY_SIZE, &monitors, &anchor_prefs("cursor"));
        assert!(monitors[0].work_area.contains_rect(&p.rect), "{p:?}");
        assert_eq!(p.physical.unwrap().width, 600);
        // Unknown setting falls back to caret (→ cursor → edge).
        assert_eq!(anchor_prefs("weird").mode, AnchorMode::Caret);
        assert_eq!(anchor_prefs("top_right").mode, AnchorMode::Edge(EdgePosition::TopRight));
    }

    #[test]
    fn window_state_round_trips_through_the_store() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Mutex::new(Store::open(&tmp.path().join("voice.db")).unwrap());
        let ws = SettingsWindowStore(&store);
        assert_eq!(ws.load(MAIN).unwrap(), None);
        let state = WindowState {
            x: -1500.0,
            y: 40.0,
            w: 1000.0,
            h: 700.0,
            monitor: Some("left".into()),
            maximized: false,
            fullscreen: false,
            scale: Some(1.0),
        };
        ws.save(MAIN, &state).unwrap();
        assert_eq!(ws.load(MAIN).unwrap(), Some(state.clone()));
        assert_eq!(ws.load(SETTINGS).unwrap(), None);
        // Stored as a JSON object under `window.main`.
        let raw = store.lock().unwrap().get(&keys::window(MAIN)).unwrap().unwrap();
        assert_eq!(raw["w"], 1000.0);

        // The monitor on the left is gone: the window is re-centred on the primary one.
        let monitors =
            vec![monitor_from_physical("main".into(), (0, 0), (1920, 1080), (0, 0, 1920, 1040), 1.0, true)];
        let restored = clamp(&state, &monitors, MAIN_LIMITS);
        assert!(restored.recentered);
        assert!(monitors[0].work_area.contains_rect(&restored.rect));
    }

    #[test]
    fn overlay_events_follow_the_dictation() {
        use DictationState as D;
        let status = |state, level| DictationStatus { state, level, ..Default::default() };
        let start =
            || OverlayEvent::DictationStarted { target_app: None, secure_field: false, locked: false };
        let ok = || InsertProbe { accessibility_trusted: true, secure_field: false };
        let ev = overlay_events(D::Idle, &status(D::Recording, Some(0.4)), start, ok);
        assert!(matches!(ev[0], OverlayEvent::DictationStarted { .. }));
        assert_eq!(ev[1], OverlayEvent::Level { level: 0.4 });
        // Further level updates do not restart the dictation.
        let ev = overlay_events(D::Recording, &status(D::Recording, Some(0.2)), || unreachable!(), ok);
        assert_eq!(ev, [OverlayEvent::Level { level: 0.2 }]);
        assert_eq!(
            overlay_events(D::Recording, &status(D::Transcribing, None), start, ok),
            [OverlayEvent::ProcessingStarted]
        );
        assert_eq!(
            overlay_events(D::Transcribing, &status(D::Inserted, None), start, ok),
            [OverlayEvent::DictationFinished]
        );
        assert_eq!(
            overlay_events(D::Recording, &status(D::Idle, None), start, ok),
            [OverlayEvent::DictationCancelled]
        );
        assert!(overlay_events(D::Inserted, &status(D::Idle, None), start, ok).is_empty());
        let failed = DictationStatus {
            state: D::Failed,
            message: Some("No microphone found".into()),
            ..Default::default()
        };
        let ev = overlay_events(D::Recording, &failed, start, ok);
        assert!(matches!(ev[0], OverlayEvent::Error { kind: OverlayErrorKind::NoMicrophone, .. }));
        // Recognized but not inserted: the overlay gets the text.
        let kept = DictationStatus {
            state: D::Failed,
            message: Some("No way to insert text into this app is available".into()),
            dictation: Some(crate::commands::DictationDto {
                id: "1".into(),
                created_at: String::new(),
                raw_text: "hallo".into(),
                final_text: "Hallo.".into(),
                language: None,
                target_app: None,
                insert_method: Some("none"),
                duration_ms: 0,
                model: None,
            }),
            ..Default::default()
        };
        assert_eq!(
            overlay_events(D::Transcribing, &kept, start, ok),
            [OverlayEvent::NotInserted { text: "Hallo.".into(), secure_field: false }]
        );
        // An inserter error mentioning "accessibility" (the inserter id) is not a permission problem.
        let ax_failed = DictationStatus {
            message: Some("Could not insert the text (io.dint.insertion/accessibility: rejected)".into()),
            ..kept.clone()
        };
        assert!(matches!(
            overlay_events(D::Transcribing, &ax_failed, start, ok)[0],
            OverlayEvent::NotInserted { .. }
        ));
        // Without the permission nothing can be inserted: show "Fix".
        let untrusted = || InsertProbe { accessibility_trusted: false, secure_field: false };
        assert_eq!(
            overlay_events(D::Transcribing, &kept, start, untrusted),
            [OverlayEvent::Error { kind: OverlayErrorKind::AccessibilityPermission, message: None }]
        );
        // Password field focused when the text comes back: flagged for the model.
        let secure = || InsertProbe { accessibility_trusted: true, secure_field: true };
        assert_eq!(
            overlay_events(D::Transcribing, &kept, start, secure),
            [OverlayEvent::NotInserted { text: "Hallo.".into(), secure_field: true }]
        );

        // Driving the model: visible while recording, hidden when done.
        let mut m = OverlayModel::default();
        for e in overlay_events(D::Idle, &status(D::Recording, Some(0.5)), start, ok) {
            m.apply(e);
        }
        assert!(m.view().visible && m.view().clickable);
        for e in overlay_events(D::Recording, &status(D::Transcribing, None), start, ok) {
            m.apply(e);
        }
        assert_eq!(m.view().state, OverlayState::Processing);
        assert!(!m.view().clickable);
        for e in overlay_events(D::Transcribing, &status(D::Inserted, None), start, ok) {
            m.apply(e);
        }
        assert!(!m.view().visible);
    }

    #[test]
    fn error_messages_are_classified() {
        assert_eq!(error_kind("Accessibility permission missing"), OverlayErrorKind::AccessibilityPermission);
        assert_eq!(error_kind("microphone permission denied"), OverlayErrorKind::MicrophonePermission);
        assert_eq!(error_kind("No input device"), OverlayErrorKind::NoMicrophone);
        assert_eq!(error_kind("Speech model missing"), OverlayErrorKind::ModelMissing);
        assert_eq!(error_kind("boom"), OverlayErrorKind::Other);
    }

    #[test]
    fn shell_settings_are_validated() {
        use serde_json::json;
        assert_eq!(validate_shell_setting("ui.theme", &json!("dark")).unwrap(), json!("dark"));
        assert!(validate_shell_setting("ui.theme", &json!("blue")).is_err());
        assert!(validate_shell_setting("overlay.anchor", &json!("top_right")).is_ok());
        assert!(validate_shell_setting("overlay.anchor", &json!(3)).is_err());
        assert_eq!(validate_shell_setting("overlay.enabled", &json!(false)).unwrap(), json!(false));
        for k in SHELL_SETTINGS {
            assert!(keys::find(k).is_some(), "{k} is a registry key");
        }
        assert_eq!(anchor_name(keys::OVERLAY_ANCHOR.default_value()), "caret");
        assert!(validate_shell_setting("llm.api_key", &json!("x")).is_err());
    }

    #[test]
    fn quick_shortcut_setting_parses_and_validates() {
        use serde_json::json;
        assert_eq!(quick_shortcut_from_setting(None).as_deref(), Some(QUICK_SHORTCUT_DEFAULT));
        assert_eq!(quick_shortcut_from_setting(Some(&json!(null))).as_deref(), Some(QUICK_SHORTCUT_DEFAULT));
        assert_eq!(quick_shortcut_from_setting(Some(&json!(""))), None);
        assert_eq!(quick_shortcut_from_setting(Some(&json!(" cmd+k "))).as_deref(), Some("cmd+k"));

        assert_eq!(validate_quick_shortcut(QUICK_SHORTCUT_DEFAULT).unwrap(), "ctrl+alt+d");
        assert_eq!(validate_quick_shortcut(" Shift + Ctrl + K ").unwrap(), "ctrl+shift+k");
        assert_eq!(validate_quick_shortcut("").unwrap(), "");
        assert!(validate_quick_shortcut("d").is_err(), "needs a modifier");
        assert!(validate_quick_shortcut("ctrl+alt").is_err(), "needs a key");
        assert!(validate_quick_shortcut("ctrl+nokey").is_err());

        assert_eq!(
            validate_shell_setting("shortcuts.quick", &json!("alt+ctrl+d")).unwrap(),
            json!("ctrl+alt+d")
        );
        assert_eq!(validate_shell_setting("shortcuts.quick", &json!(null)).unwrap(), json!(""));
        assert!(validate_shell_setting("shortcuts.quick", &json!(3)).is_err());
    }

    #[test]
    fn meeting_shortcut_is_off_by_default_and_validated() {
        use serde_json::json;
        assert_eq!(meeting_shortcut_from_setting(None), None);
        assert_eq!(meeting_shortcut_from_setting(Some(&json!(null))), None);
        assert_eq!(meeting_shortcut_from_setting(Some(&json!(" "))), None);
        assert_eq!(
            meeting_shortcut_from_setting(Some(&json!(" ctrl+alt+m "))).as_deref(),
            Some("ctrl+alt+m")
        );

        assert_eq!(
            validate_shell_setting("shortcuts.meeting", &json!("alt+ctrl+m")).unwrap(),
            json!("ctrl+alt+m")
        );
        assert_eq!(validate_shell_setting("shortcuts.meeting", &json!(null)).unwrap(), json!(""));
        assert!(validate_shell_setting("shortcuts.meeting", &json!("m")).is_err());
        assert_eq!(validate_quick_shortcut(MEETING_SHORTCUT_SUGGESTED).unwrap(), MEETING_SHORTCUT_SUGGESTED);

        assert_eq!(ShellShortcut::for_key("shortcuts.meeting"), Some(ShellShortcut::Meeting));
        assert_eq!(ShellShortcut::for_key("shortcuts.quick"), Some(ShellShortcut::Quick));
        assert_eq!(ShellShortcut::for_key("ui.theme"), None);
        assert_eq!(
            ShellShortcut::Meeting.others().collect::<Vec<_>>(),
            [ShellShortcut::Quick, ShellShortcut::SystemAudio]
        );
        assert_eq!(ShellShortcut::Meeting.wanted(None), None);
        assert_eq!(ShellShortcut::Quick.wanted(None).as_deref(), Some(QUICK_SHORTCUT_DEFAULT));
    }

    #[test]
    fn system_audio_shortcut_is_off_by_default_and_validated() {
        use serde_json::json;
        assert_eq!(ShellShortcut::for_key("shortcuts.system_audio"), Some(ShellShortcut::SystemAudio));
        assert!(SHELL_SETTINGS.contains(&"shortcuts.system_audio"));
        assert_eq!(ShellShortcut::SystemAudio.wanted(None), None);
        assert_eq!(ShellShortcut::SystemAudio.wanted(Some(&json!(""))), None);
        assert_eq!(
            ShellShortcut::SystemAudio.wanted(Some(&json!(" ctrl+alt+s "))).as_deref(),
            Some("ctrl+alt+s")
        );
        assert_eq!(
            validate_shell_setting("shortcuts.system_audio", &json!("alt+ctrl+s")).unwrap(),
            json!("ctrl+alt+s")
        );
        assert!(validate_shell_setting("shortcuts.system_audio", &json!("s")).is_err());
        assert_eq!(
            validate_quick_shortcut(SYSTEM_AUDIO_SHORTCUT_SUGGESTED).unwrap(),
            SYSTEM_AUDIO_SHORTCUT_SUGGESTED
        );
        // Priority: quick actions, then meeting, then system audio.
        assert_eq!(
            ShellShortcut::SystemAudio.higher().collect::<Vec<_>>(),
            [ShellShortcut::Quick, ShellShortcut::Meeting]
        );
        assert_eq!(ShellShortcut::Meeting.higher().collect::<Vec<_>>(), [ShellShortcut::Quick]);
        assert_eq!(ShellShortcut::Quick.higher().count(), 0);
        // Clashes with the meeting shortcut and the dictation shortcut.
        assert!(
            shortcut_conflict("ctrl+alt+s", ShellShortcut::SystemAudio, Some(&json!("alt+ctrl+s")))
                .unwrap()
                .contains("system audio")
        );
        let stored = |w: ShellShortcut| (w == ShellShortcut::SystemAudio).then(|| json!("ctrl+alt+s"));
        assert!(dictation_shortcut_conflict("alt+ctrl+s", stored).unwrap().contains("system audio"));
    }

    #[test]
    fn system_audio_toggle_decisions() {
        use dint_recording::{ControlSnapshot, DictationPhase as D, Kind, Phase};
        let snap = |dictation, recording: Option<Kind>, phase: Option<Phase>| ControlSnapshot {
            dictation,
            recording,
            phase,
            paused: false,
        };
        let idle = snap(D::Idle, None, None);
        assert_eq!(system_audio_action(&idle, false), SystemAudioAction::Start);
        // From the default dictation shortcut: switch over.
        assert_eq!(
            system_audio_action(&snap(D::Recording, None, None), false),
            SystemAudioAction::SwitchFromDictation
        );
        // Starting cannot be cancelled yet (the dictator has no session): busy.
        assert!(matches!(
            system_audio_action(&snap(D::Starting, None, None), false),
            SystemAudioAction::Busy(m) if m.contains("starting")
        ));
        assert!(matches!(
            system_audio_action(&snap(D::Processing, None, None), false),
            SystemAudioAction::Busy(_)
        ));
        // A second press stops the system-audio recording, never a normal meeting.
        let meeting = snap(D::Idle, Some(Kind::Meeting), Some(Phase::Recording));
        assert_eq!(system_audio_action(&meeting, true), SystemAudioAction::Stop);
        assert!(
            matches!(system_audio_action(&meeting, false), SystemAudioAction::Busy(m) if m.contains("meeting"))
        );
        let starting = snap(D::Idle, Some(Kind::Meeting), Some(Phase::Starting));
        assert!(matches!(system_audio_action(&starting, true), SystemAudioAction::Busy(_)));
        let screen = snap(D::Idle, Some(Kind::Screen), Some(Phase::Recording));
        assert!(
            matches!(system_audio_action(&screen, false), SystemAudioAction::Busy(m) if m.contains("screen"))
        );
    }

    #[test]
    fn meeting_and_quick_shortcuts_may_not_clash() {
        use serde_json::json;
        // Quick unset = its default ctrl+alt+d.
        assert!(shortcut_conflict("alt+ctrl+d", ShellShortcut::Quick, None).is_some());
        // The dictation shortcut against both shell shortcuts.
        let stored = |meeting: &'static str| {
            move |w: ShellShortcut| match w {
                ShellShortcut::Quick | ShellShortcut::SystemAudio => None,
                ShellShortcut::Meeting => Some(json!(meeting)),
            }
        };
        assert!(dictation_shortcut_conflict("alt+ctrl+d", stored("")).unwrap().contains("quick actions"));
        assert!(dictation_shortcut_conflict("ctrl+alt+m", stored("alt+ctrl+m")).unwrap().contains("meeting"));
        assert!(dictation_shortcut_conflict("alt+space", stored("ctrl+alt+m")).is_none());
        assert!(dictation_shortcut_conflict("ctrl+alt+m", stored("")).is_none(), "meeting off");
        assert!(shortcut_conflict("ctrl+alt+m", ShellShortcut::Quick, None).is_none());
        assert!(shortcut_conflict("ctrl+alt+d", ShellShortcut::Quick, Some(&json!(""))).is_none());
        assert!(shortcut_conflict("", ShellShortcut::Quick, None).is_none());
        // Meeting unset = off.
        assert!(shortcut_conflict("ctrl+alt+m", ShellShortcut::Meeting, None).is_none());
        assert!(
            shortcut_conflict("ctrl+alt+m", ShellShortcut::Meeting, Some(&json!("alt+ctrl+m"))).is_some()
        );
    }

    #[test]
    fn panel_config_floats_above_full_screen_without_activating() {
        let overlay = panel_config(PanelKind::Overlay);
        let quick = panel_config(PanelKind::Quick);
        for c in [overlay, quick] {
            assert_eq!(c.style_mask & STYLE_NONACTIVATING_PANEL, STYLE_NONACTIVATING_PANEL);
            assert_eq!(c.collection_behavior, 0b1_0101_0001);
            assert!(!c.hides_on_deactivate);
            // Above the menu bar / status items (NSStatusWindowLevel = 25).
            assert!(c.level > 25);
        }
        assert_eq!(overlay.level, 999);
        assert!(!overlay.can_become_key && overlay.becomes_key_only_if_needed);
        assert_eq!(quick.level, 101);
        assert!(quick.can_become_key);
    }

    #[test]
    fn floating_windows_join_full_screen_spaces() {
        let (level, behavior) = floating_window_config();
        assert!(level > 25);
        assert_ne!(behavior & BEHAVIOR_FULL_SCREEN_AUXILIARY, 0);
        assert_ne!(behavior & BEHAVIOR_CAN_JOIN_ALL_SPACES, 0);
        assert_eq!(behavior & BEHAVIOR_STATIONARY, 0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn panel_constants_match_appkit() {
        use objc2_app_kit::{NSWindowCollectionBehavior as B, NSWindowStyleMask};
        assert_eq!(NSWindowStyleMask::NonactivatingPanel.0 as u64, STYLE_NONACTIVATING_PANEL);
        let all = B::CanJoinAllSpaces | B::FullScreenAuxiliary | B::Stationary | B::IgnoresCycle;
        assert_eq!(all.0 as u64, panel_config(PanelKind::Overlay).collection_behavior);
    }

    #[test]
    fn media_files_are_recognised() {
        assert!(is_media_file(std::path::Path::new("/tmp/call.MP4")));
        assert!(is_media_file(std::path::Path::new("memo.m4a")));
        assert!(!is_media_file(std::path::Path::new("notes.txt")));
        assert!(!is_media_file(std::path::Path::new("noext")));
    }
}
