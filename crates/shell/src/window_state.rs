//! Persisted window geometry and the rule that brings it back on screen.
//!
//! Stored per window under the settings key `window.<label>` (see
//! [`settings_key`]) as JSON. This crate does not depend on `dint-store`; the
//! app passes the JSON through [`WindowStateStore`], for which an in-memory
//! implementation is provided for tests.
//!
//! Clamp rule (docs/plan/01-tauri-shell.md, "Window State"): if less than 50%
//! of the window, or none of its title bar, is inside a visible work area, the
//! window is centred on the primary monitor. Size is never larger than the
//! work area and never smaller than the window's minimum.

use std::collections::HashMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::geometry::{Monitor, Point, Rect, Size, monitor_for_rect, primary_monitor};

/// Height of the title-bar strip that must remain reachable.
pub const TITLE_BAR_HEIGHT: f64 = 32.0;

/// Minimum visible fraction of the window area to keep a saved position.
pub const MIN_VISIBLE_FRACTION: f64 = 0.5;

/// Saved geometry of one window, in logical pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width.
    #[serde(alias = "width")]
    pub w: f64,
    /// Height.
    #[serde(alias = "height")]
    pub h: f64,
    /// Id of the monitor the window was on (display UUID / name).
    #[serde(default, alias = "display")]
    pub monitor: Option<String>,
    /// Window was maximized.
    #[serde(default)]
    pub maximized: bool,
    /// Window was fullscreen.
    #[serde(default)]
    pub fullscreen: bool,
    /// Scale factor of the monitor when saved (informational).
    #[serde(default)]
    pub scale: Option<f64>,
}

impl WindowState {
    /// Saved rectangle.
    pub fn rect(&self) -> Rect {
        Rect::new(self.x, self.y, self.w, self.h)
    }

    /// Serialises to the JSON stored in the settings table.
    pub fn to_json(&self) -> crate::Result<String> {
        Ok(serde_json::to_string(self)?)
    }

    /// Parses the JSON stored in the settings table.
    pub fn from_json(json: &str) -> crate::Result<Self> {
        Ok(serde_json::from_str(json)?)
    }
}

/// Size limits of a window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowLimits {
    /// Minimum size (e.g. 720x480 for the main window).
    pub min: Size,
    /// Default size used when nothing is saved.
    pub default: Size,
}

impl WindowLimits {
    /// Main window: min 720x480, default 1100x720.
    pub const MAIN: Self = Self { min: Size::new(720.0, 480.0), default: Size::new(1100.0, 720.0) };
    /// Settings window: min 640x480, default 760x600.
    pub const SETTINGS: Self = Self { min: Size::new(640.0, 480.0), default: Size::new(760.0, 600.0) };
}

/// Result of [`clamp`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RestoredWindow {
    /// Rectangle to open the window with.
    pub rect: Rect,
    /// Index of the monitor the window ends up on.
    pub monitor: Option<usize>,
    /// Id of that monitor.
    pub monitor_id: Option<String>,
    /// Re-apply maximized state after opening.
    pub maximized: bool,
    /// Re-apply fullscreen state after opening.
    pub fullscreen: bool,
    /// True when the saved position was discarded and the window centred.
    pub recentered: bool,
}

/// Brings a saved window state back into the visible desktop.
///
/// With no monitors, the saved rectangle is returned unchanged (sizes are
/// still raised to the minimum).
pub fn clamp(saved: &WindowState, monitors: &[Monitor], limits: WindowLimits) -> RestoredWindow {
    let mut size = Size::new(
        finite_or(saved.w, limits.default.width).max(limits.min.width),
        finite_or(saved.h, limits.default.height).max(limits.min.height),
    );
    let pos = Point::new(finite_or(saved.x, 0.0), finite_or(saved.y, 0.0));

    let Some(primary) = primary_monitor(monitors) else {
        return RestoredWindow {
            rect: Rect::from_origin_size(pos, size),
            monitor: None,
            monitor_id: None,
            maximized: saved.maximized,
            fullscreen: saved.fullscreen,
            recentered: false,
        };
    };

    let rect = Rect::from_origin_size(pos, size);
    let visible: f64 = monitors.iter().map(|m| m.work_area.intersection_area(&rect)).sum();
    let title = Rect::new(rect.x, rect.y, rect.width, TITLE_BAR_HEIGHT.min(rect.height));
    let title_visible = monitors.iter().any(|m| m.work_area.intersection_area(&title) > 0.0);
    let enough = rect.area() > 0.0 && visible / rect.area() >= MIN_VISIBLE_FRACTION;

    if enough && title_visible {
        let idx = monitor_for_rect(monitors, &rect).unwrap_or(primary);
        let wa = monitors[idx].work_area;
        size = shrink_to(size, wa.size(), limits.min);
        let mut r = Rect::from_origin_size(pos, size);
        // Keep the title bar inside the work area of its monitor.
        if r.y < wa.y {
            r.y = wa.y;
        }
        if r.bottom() > wa.bottom() && r.height <= wa.height {
            r.y = r.y.min(wa.bottom() - r.height);
        }
        return RestoredWindow {
            rect: r,
            monitor: Some(idx),
            monitor_id: Some(monitors[idx].id.clone()),
            maximized: saved.maximized,
            fullscreen: saved.fullscreen,
            recentered: false,
        };
    }

    let wa = monitors[primary].work_area;
    size = shrink_to(size, wa.size(), limits.min);
    RestoredWindow {
        rect: wa.centered(size),
        monitor: Some(primary),
        monitor_id: Some(monitors[primary].id.clone()),
        maximized: saved.maximized,
        fullscreen: saved.fullscreen,
        recentered: true,
    }
}

/// Default geometry for a window that has no saved state: centred on the primary monitor.
pub fn default_placement(monitors: &[Monitor], limits: WindowLimits) -> RestoredWindow {
    let saved = WindowState {
        x: f64::NAN,
        y: f64::NAN,
        w: limits.default.width,
        h: limits.default.height,
        monitor: None,
        maximized: false,
        fullscreen: false,
        scale: None,
    };
    // NaN position → (0,0) inside clamp; force centring explicitly.
    let mut r = clamp(&saved, monitors, limits);
    if let Some(idx) = primary_monitor(monitors) {
        let wa = monitors[idx].work_area;
        r.rect = wa.centered(r.rect.size());
        r.monitor = Some(idx);
        r.monitor_id = Some(monitors[idx].id.clone());
        r.recentered = true;
    }
    r
}

fn finite_or(v: f64, fallback: f64) -> f64 {
    if v.is_finite() { v } else { fallback }
}

/// Shrinks `size` to fit `avail`; the minimum wins only if it still fits,
/// otherwise the work area wins (a window must never exceed the screen).
fn shrink_to(size: Size, avail: Size, min: Size) -> Size {
    let w = size.width.min(avail.width).max(min.width.min(avail.width));
    let h = size.height.min(avail.height).max(min.height.min(avail.height));
    Size::new(w, h)
}

/// Settings key for a window label, e.g. `window.main`.
pub fn settings_key(label: &str) -> String {
    format!("window.{label}")
}

/// Persistence for [`WindowState`]s. The app implements this on top of
/// `dint-store` (`Store::get`/`set` with `dint_store::keys::window(label)`, whose key is [`settings_key`]).
pub trait WindowStateStore: Send + Sync {
    /// Loads the state of window `label`, if saved.
    fn load(&self, label: &str) -> crate::Result<Option<WindowState>>;
    /// Saves the state of window `label`.
    fn save(&self, label: &str, state: &WindowState) -> crate::Result<()>;
}

/// [`WindowStateStore`] that keeps JSON strings in memory (tests, CLI).
#[derive(Debug, Default)]
pub struct MemoryWindowStateStore {
    values: Mutex<HashMap<String, String>>,
}

impl MemoryWindowStateStore {
    /// Raw JSON stored under a settings key.
    pub fn raw(&self, key: &str) -> Option<String> {
        self.values.lock().unwrap_or_else(|e| e.into_inner()).get(key).cloned()
    }
}

impl WindowStateStore for MemoryWindowStateStore {
    fn load(&self, label: &str) -> crate::Result<Option<WindowState>> {
        self.raw(&settings_key(label)).map(|json| WindowState::from_json(&json)).transpose()
    }

    fn save(&self, label: &str, state: &WindowState) -> crate::Result<()> {
        let json = state.to_json()?;
        self.values.lock().unwrap_or_else(|e| e.into_inner()).insert(settings_key(label), json);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn laptop() -> Monitor {
        Monitor::new("builtin", Rect::new(0.0, 0.0, 1440.0, 900.0), 2.0)
            .with_work_area(Rect::new(0.0, 25.0, 1440.0, 805.0))
            .primary()
    }

    fn external_left() -> Monitor {
        Monitor::new("ext", Rect::new(-2560.0, -300.0, 2560.0, 1440.0), 1.0)
    }

    fn state(x: f64, y: f64, w: f64, h: f64) -> WindowState {
        WindowState { x, y, w, h, monitor: None, maximized: false, fullscreen: false, scale: None }
    }

    #[test]
    fn visible_window_is_kept() {
        let r = clamp(&state(100.0, 100.0, 800.0, 600.0), &[laptop()], WindowLimits::MAIN);
        assert!(!r.recentered);
        assert_eq!(r.rect, Rect::new(100.0, 100.0, 800.0, 600.0));
        assert_eq!(r.monitor_id.as_deref(), Some("builtin"));
    }

    #[test]
    fn window_on_negative_coordinates_monitor_is_kept() {
        let ms = [laptop(), external_left()];
        let r = clamp(&state(-2000.0, -200.0, 1200.0, 800.0), &ms, WindowLimits::MAIN);
        assert!(!r.recentered);
        assert_eq!(r.monitor_id.as_deref(), Some("ext"));
        assert_eq!(r.rect.origin(), Point::new(-2000.0, -200.0));
    }

    #[test]
    fn disconnected_monitor_recenters_on_primary() {
        // Saved on the external monitor, which is now gone.
        let r = clamp(&state(-2000.0, -200.0, 1200.0, 800.0), &[laptop()], WindowLimits::MAIN);
        assert!(r.recentered);
        assert_eq!(r.monitor_id.as_deref(), Some("builtin"));
        assert!(laptop().work_area.contains_rect(&r.rect));
        assert_eq!(r.rect.size(), Size::new(1200.0, 800.0));
    }

    #[test]
    fn mostly_off_screen_recenters() {
        // Only 25% visible.
        let r = clamp(&state(1040.0, 25.0, 800.0, 600.0), &[laptop()], WindowLimits::MAIN);
        assert!(!r.recentered, "exactly 50% visible is kept");
        let r = clamp(&state(1240.0, 25.0, 800.0, 600.0), &[laptop()], WindowLimits::MAIN);
        assert!(r.recentered);
    }

    #[test]
    fn title_bar_above_screen_recenters_or_is_pulled_down() {
        // Title bar fully above the work area (under the menu bar) but the body visible.
        let r = clamp(&state(100.0, -10.0, 800.0, 600.0), &[laptop()], WindowLimits::MAIN);
        assert!(r.recentered, "title bar not reachable");
        // Title bar partly visible: kept, but pulled into the work area.
        let r = clamp(&state(100.0, 10.0, 800.0, 600.0), &[laptop()], WindowLimits::MAIN);
        assert!(!r.recentered);
        assert_eq!(r.rect.y, 25.0);
    }

    #[test]
    fn size_capped_to_work_area_and_raised_to_min() {
        let r = clamp(&state(0.0, 25.0, 5000.0, 3000.0), &[laptop()], WindowLimits::MAIN);
        assert_eq!(r.rect.size(), Size::new(1440.0, 805.0));
        let r = clamp(&state(0.0, 25.0, 100.0, 50.0), &[laptop()], WindowLimits::MAIN);
        assert_eq!(r.rect.size(), Size::new(720.0, 480.0));
    }

    #[test]
    fn mixed_scale_window_spanning_monitors_goes_to_majority() {
        let ms = [laptop(), external_left()];
        let r = clamp(&state(-300.0, 100.0, 1000.0, 600.0), &ms, WindowLimits::MAIN);
        assert!(!r.recentered);
        assert_eq!(r.monitor_id.as_deref(), Some("builtin"));
    }

    #[test]
    fn nan_values_are_sanitised() {
        let r = clamp(&state(f64::NAN, f64::INFINITY, f64::NAN, 500.0), &[laptop()], WindowLimits::MAIN);
        assert!(r.rect.x.is_finite() && r.rect.y.is_finite());
        assert_eq!(r.rect.width, 1100.0);
    }

    #[test]
    fn maximized_flag_is_preserved() {
        let mut s = state(-9000.0, 0.0, 800.0, 600.0);
        s.maximized = true;
        let r = clamp(&s, &[laptop()], WindowLimits::MAIN);
        assert!(r.maximized && r.recentered);
    }

    #[test]
    fn no_monitors_returns_saved() {
        let r = clamp(&state(10.0, 20.0, 800.0, 600.0), &[], WindowLimits::MAIN);
        assert_eq!(r.rect, Rect::new(10.0, 20.0, 800.0, 600.0));
        assert_eq!(r.monitor, None);
    }

    #[test]
    fn default_is_centered() {
        let r = default_placement(&[external_left(), laptop()], WindowLimits::SETTINGS);
        assert_eq!(r.monitor_id.as_deref(), Some("builtin"));
        assert_eq!(r.rect, laptop().work_area.centered(Size::new(760.0, 600.0)));
    }

    #[test]
    fn serde_roundtrip_and_aliases() {
        let s = WindowState {
            monitor: Some("uuid-1".into()),
            maximized: true,
            scale: Some(2.0),
            ..state(1.0, 2.0, 3.0, 4.0)
        };
        let back = WindowState::from_json(&s.to_json().unwrap()).unwrap();
        assert_eq!(back, s);
        let doc = r#"{"x":1,"y":2,"width":800,"height":600,"display":"d"}"#;
        let s = WindowState::from_json(doc).unwrap();
        assert_eq!((s.w, s.h), (800.0, 600.0));
        assert_eq!(s.monitor.as_deref(), Some("d"));
        assert!(WindowState::from_json("{").is_err());
    }

    #[test]
    fn memory_store() {
        let st = MemoryWindowStateStore::default();
        assert_eq!(st.load("main").unwrap(), None);
        let s = state(1.0, 2.0, 800.0, 600.0);
        st.save("main", &s).unwrap();
        assert_eq!(st.load("main").unwrap(), Some(s));
        assert!(st.raw("window.main").is_some());
    }
}
