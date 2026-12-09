//! Overlay placement: a pure function from anchor information, overlay size,
//! monitor layout and user preferences to a window rectangle.
//!
//! Fallback order (docs/plan/01-tauri-shell.md, "Positioner"):
//! **caret → mouse cursor → screen edge → tray icon**. The tray-icon anchor is
//! used directly for the tray panel ([`AnchorMode::Tray`]) and as the last
//! resort when no monitor information is available at all.
//!
//! Rules implemented here:
//! - Everything is in logical pixels; each monitor has its own scale factor
//!   and [`Placement::physical`] converts using the chosen monitor's factor.
//! - The overlay lands on the monitor of the active window, else of the caret,
//!   else of the cursor, else on the primary monitor.
//! - It is clamped into that monitor's **work area** (no menu bar/Dock/taskbar)
//!   and shrunk if it does not fit.
//! - Near the caret it never covers the caret line: below by default, flipped
//!   above when there is no room, and moved horizontally to stay on screen.
//! - In password fields the caret is never used as an anchor.

use serde::{Deserialize, Serialize};

use crate::geometry::{
    Monitor, PhysicalRect, Point, Rect, Size, monitor_for_point, monitor_for_rect, primary_monitor,
};

/// Nominal height of the mouse pointer glyph; the overlay goes below it.
const CURSOR_HEIGHT: f64 = 20.0;

/// What the platform knows about where the overlay should go. All optional;
/// [`place`] falls back through them in order.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Anchor {
    /// Bounds of the text caret (from `ContextProvider::caret_rect`).
    pub caret: Option<Rect>,
    /// Mouse cursor position.
    pub cursor: Option<Point>,
    /// Bounds of the focused window of the target app (selects the monitor).
    pub active_window: Option<Rect>,
    /// Bounds of the tray icon, from the tray click event.
    pub tray_icon: Option<Rect>,
    /// The focused field is a password field: never anchor to its caret.
    pub secure_field: bool,
}

/// Preferred anchoring mode (setting `overlay.anchor`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorMode {
    /// Next to the text caret (fallback: cursor, then edge).
    #[default]
    Caret,
    /// Next to the mouse cursor (fallback: edge).
    Cursor,
    /// At a fixed edge position of the active monitor.
    Edge(EdgePosition),
    /// Below/above the tray icon (fallback: edge). Used for the tray panel.
    Tray,
}

/// Fixed edge positions within a monitor's work area.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgePosition {
    /// Top-left corner.
    TopLeft,
    /// Top, horizontally centred.
    TopCenter,
    /// Top-right corner (default for the meeting overlay).
    TopRight,
    /// Bottom-left corner.
    BottomLeft,
    /// Bottom, horizontally centred (default for the recording pill).
    #[default]
    BottomCenter,
    /// Bottom-right corner.
    BottomRight,
}

impl EdgePosition {
    /// True for the three top positions.
    pub fn is_top(self) -> bool {
        matches!(self, Self::TopLeft | Self::TopCenter | Self::TopRight)
    }
}

/// Horizontal alignment relative to a caret or cursor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HorizontalAlign {
    /// Left edge of the overlay at the anchor's x (ghost text balloon).
    #[default]
    Start,
    /// Overlay centred on the anchor.
    Center,
}

/// User and caller preferences for placement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlacementPrefs {
    /// Preferred mode; falls back as documented in the module docs.
    pub mode: AnchorMode,
    /// Edge used when falling back to [`AnchorMode::Edge`].
    pub fallback_edge: EdgePosition,
    /// Distance to the anchor in logical px (`overlay.offset`, default `{0, 8}`).
    pub offset: Point,
    /// Minimum distance to the work-area edges.
    pub margin: f64,
    /// Horizontal alignment next to caret/cursor.
    pub align: HorizontalAlign,
}

impl Default for PlacementPrefs {
    fn default() -> Self {
        Self {
            mode: AnchorMode::Caret,
            fallback_edge: EdgePosition::BottomCenter,
            offset: Point::new(0.0, 8.0),
            margin: 8.0,
            align: HorizontalAlign::Start,
        }
    }
}

/// Which anchor was actually used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorKind {
    /// Text caret.
    Caret,
    /// Mouse cursor.
    Cursor,
    /// Screen edge (useful for Wayland layer-shell anchoring).
    Edge(EdgePosition),
    /// Tray icon.
    Tray,
    /// Nothing known: the overlay is at the origin.
    Fallback,
}

/// Result of [`place`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    /// Final overlay rectangle in logical pixels.
    pub rect: Rect,
    /// Index into the `monitors` slice, if any.
    pub monitor: Option<usize>,
    /// Id of that monitor.
    pub monitor_id: Option<String>,
    /// Scale factor of that monitor (1.0 if unknown).
    pub scale_factor: f64,
    /// Anchor that was used.
    pub anchor: AnchorKind,
    /// True when the overlay was flipped above the caret/cursor (or below the tray icon at the bottom).
    pub flipped: bool,
    /// The rectangle in physical pixels for the chosen monitor.
    pub physical: Option<PhysicalRect>,
}

/// Computes where the overlay of `overlay_size` goes. Pure and total: it never
/// fails, even with no monitors or no anchor information.
pub fn place(anchor: &Anchor, overlay_size: Size, monitors: &[Monitor], prefs: &PlacementPrefs) -> Placement {
    let size = Size::new(overlay_size.width.max(0.0), overlay_size.height.max(0.0));
    let caret = anchor.caret.filter(|_| !anchor.secure_field).filter(|r| r.width >= 0.0 && r.height >= 0.0);

    if monitors.is_empty() {
        return place_without_monitors(anchor, size, prefs);
    }

    let mut chain: Vec<AnchorKind> = Vec::with_capacity(4);
    match prefs.mode {
        AnchorMode::Caret => {
            chain.extend([AnchorKind::Caret, AnchorKind::Cursor]);
            chain.push(AnchorKind::Edge(prefs.fallback_edge));
        }
        AnchorMode::Cursor => {
            chain.push(AnchorKind::Cursor);
            chain.push(AnchorKind::Edge(prefs.fallback_edge));
        }
        AnchorMode::Edge(e) => chain.push(AnchorKind::Edge(e)),
        AnchorMode::Tray => {
            chain.push(AnchorKind::Tray);
            chain.push(AnchorKind::Edge(prefs.fallback_edge));
        }
    }

    for kind in chain {
        let attempt = match kind {
            AnchorKind::Caret => caret.map(|c| place_near(c, size, monitors, anchor, prefs, kind)),
            AnchorKind::Cursor => anchor.cursor.map(|p| {
                let r = Rect::new(p.x, p.y, 0.0, CURSOR_HEIGHT);
                place_near(r, size, monitors, anchor, prefs, kind)
            }),
            AnchorKind::Tray => anchor.tray_icon.map(|icon| place_tray(icon, size, monitors, prefs)),
            AnchorKind::Edge(e) => Some(place_edge(e, size, monitors, anchor, caret, prefs)),
            AnchorKind::Fallback => None,
        };
        if let Some(p) = attempt {
            return p;
        }
    }
    // Unreachable in practice: every chain ends in an edge placement.
    place_edge(prefs.fallback_edge, size, monitors, anchor, caret, prefs)
}

fn finish(rect: Rect, monitors: &[Monitor], idx: usize, anchor: AnchorKind, flipped: bool) -> Placement {
    let m = &monitors[idx];
    Placement {
        rect,
        monitor: Some(idx),
        monitor_id: Some(m.id.clone()),
        scale_factor: m.scale_factor,
        anchor,
        flipped,
        physical: Some(m.to_physical(&rect)),
    }
}

/// Work area shrunk by the margin (never negative).
fn usable(m: &Monitor, margin: f64) -> Rect {
    let wa = m.work_area;
    let mx = margin.min(wa.width / 2.0).max(0.0);
    let my = margin.min(wa.height / 2.0).max(0.0);
    Rect::new(wa.x + mx, wa.y + my, wa.width - 2.0 * mx, wa.height - 2.0 * my)
}

fn fit(size: Size, area: &Rect) -> Size {
    Size::new(size.width.min(area.width.max(0.0)), size.height.min(area.height.max(0.0)))
}

/// Monitor of the active window, else `fallback` (caret/cursor), else primary.
fn active_monitor(monitors: &[Monitor], anchor: &Anchor, fallback: Option<usize>) -> usize {
    anchor
        .active_window
        .and_then(|w| monitor_for_rect(monitors, &w))
        .or(fallback)
        .or_else(|| primary_monitor(monitors))
        .unwrap_or(0)
}

fn place_near(
    target: Rect,
    size: Size,
    monitors: &[Monitor],
    anchor: &Anchor,
    prefs: &PlacementPrefs,
    kind: AnchorKind,
) -> Placement {
    // The caret itself decides the monitor; the active window only breaks
    // ties when the caret straddles two monitors.
    let idx = monitor_for_point(monitors, target.center())
        .unwrap_or_else(|| active_monitor(monitors, anchor, None));
    let area = usable(&monitors[idx], prefs.margin);
    let size = fit(size, &area);
    let gap = prefs.offset.y.abs();

    let x = match prefs.align {
        HorizontalAlign::Start => target.x + prefs.offset.x,
        HorizontalAlign::Center => target.center().x - size.width / 2.0 + prefs.offset.x,
    };
    let below_y = target.bottom() + gap;
    let above_y = target.y - gap - size.height;
    let room_below = area.bottom() - target.bottom() - gap;
    let room_above = target.y - gap - area.y;

    // Below if it fits; else above if it fits or there is more room above.
    let flip = room_below < size.height && (room_above >= size.height || room_above > room_below);
    let (y, flipped) = if flip { (above_y, true) } else { (below_y, false) };
    let rect = Rect::from_origin_size(Point::new(x, y), size).clamp_into(&area);
    finish(rect, monitors, idx, kind, flipped)
}

fn place_edge(
    edge: EdgePosition,
    size: Size,
    monitors: &[Monitor],
    anchor: &Anchor,
    caret: Option<Rect>,
    prefs: &PlacementPrefs,
) -> Placement {
    let hint = caret
        .and_then(|c| monitor_for_rect(monitors, &c))
        .or_else(|| anchor.cursor.and_then(|p| monitor_for_point(monitors, p)));
    let idx = active_monitor(monitors, anchor, hint);
    let area = usable(&monitors[idx], prefs.margin);
    let size = fit(size, &area);
    let x = match edge {
        EdgePosition::TopLeft | EdgePosition::BottomLeft => area.x,
        EdgePosition::TopCenter | EdgePosition::BottomCenter => area.x + (area.width - size.width) / 2.0,
        EdgePosition::TopRight | EdgePosition::BottomRight => area.right() - size.width,
    };
    let y = if edge.is_top() { area.y } else { area.bottom() - size.height };
    let rect = Rect::from_origin_size(Point::new(x, y), size).clamp_into(&area);
    finish(rect, monitors, idx, AnchorKind::Edge(edge), false)
}

fn place_tray(icon: Rect, size: Size, monitors: &[Monitor], prefs: &PlacementPrefs) -> Placement {
    let idx = monitor_for_rect(monitors, &icon).unwrap_or(0);
    let m = &monitors[idx];
    let area = usable(m, prefs.margin);
    let size = fit(size, &area);
    let gap = prefs.offset.y.abs();
    // Menu bar at the top (macOS) → open below; taskbar at the bottom (Windows) → open above.
    let icon_at_bottom = icon.center().y > m.bounds.center().y;
    let x = icon.center().x - size.width / 2.0;
    let y = if icon_at_bottom { icon.y - gap - size.height } else { icon.bottom() + gap };
    let rect = Rect::from_origin_size(Point::new(x, y), size).clamp_into(&area);
    finish(rect, monitors, idx, AnchorKind::Tray, icon_at_bottom)
}

fn place_without_monitors(anchor: &Anchor, size: Size, prefs: &PlacementPrefs) -> Placement {
    let gap = prefs.offset.y.abs();
    let (rect, kind) = if let Some(icon) = anchor.tray_icon {
        (
            Rect::new(icon.center().x - size.width / 2.0, icon.bottom() + gap, size.width, size.height),
            AnchorKind::Tray,
        )
    } else {
        (Rect::from_origin_size(Point::default(), size), AnchorKind::Fallback)
    };
    Placement {
        rect,
        monitor: None,
        monitor_id: None,
        scale_factor: 1.0,
        anchor: kind,
        flipped: false,
        physical: None,
    }
}

/// Shows and hides an overlay window. Implemented by the desktop adapter
/// (Tauri/`tauri-nspanel`); must never take keyboard focus.
pub trait OverlayWindow: Send + Sync {
    /// Shows the overlay at `placement` without activating it.
    fn show_at(&self, placement: &Placement) -> crate::Result<()>;
    /// Hides the overlay.
    fn hide(&self) -> crate::Result<()>;
}

/// In-memory [`OverlayWindow`] for tests: records the last placement.
#[derive(Debug, Default)]
pub struct FakeOverlayWindow {
    state: std::sync::Mutex<Option<Placement>>,
}

impl FakeOverlayWindow {
    /// Last placement shown, or `None` when hidden.
    pub fn current(&self) -> Option<Placement> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl OverlayWindow for FakeOverlayWindow {
    fn show_at(&self, placement: &Placement) -> crate::Result<()> {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(placement.clone());
        Ok(())
    }

    fn hide(&self) -> crate::Result<()> {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PILL: Size = Size::new(240.0, 44.0);

    /// 1440x900 laptop with menu bar (25) and Dock (70), scale 2.
    fn laptop() -> Monitor {
        Monitor::new("builtin", Rect::new(0.0, 0.0, 1440.0, 900.0), 2.0)
            .with_work_area(Rect::new(0.0, 25.0, 1440.0, 805.0))
            .primary()
    }

    /// 1920x1080 external monitor left of the laptop, scale 1.
    fn left_external() -> Monitor {
        Monitor::new("ext-left", Rect::new(-1920.0, -180.0, 1920.0, 1080.0), 1.0)
            .with_work_area(Rect::new(-1920.0, -180.0, 1920.0, 1040.0))
    }

    fn prefs() -> PlacementPrefs {
        PlacementPrefs::default()
    }

    fn fully_inside_work_area(p: &Placement, ms: &[Monitor]) {
        let m = &ms[p.monitor.expect("monitor")];
        assert!(m.work_area.contains_rect(&p.rect), "{:?} not inside {:?}", p.rect, m.work_area);
    }

    #[test]
    fn caret_in_middle_goes_below_caret() {
        let ms = vec![laptop()];
        let caret = Rect::new(400.0, 300.0, 2.0, 18.0);
        let a = Anchor { caret: Some(caret), ..Default::default() };
        let p = place(&a, PILL, &ms, &prefs());
        assert_eq!(p.anchor, AnchorKind::Caret);
        assert!(!p.flipped);
        assert_eq!(p.rect, Rect::new(400.0, 326.0, 240.0, 44.0));
        assert!(p.rect.intersection(&caret).is_none(), "never covers the caret");
    }

    #[test]
    fn caret_at_bottom_flips_above() {
        let ms = vec![laptop()];
        let caret = Rect::new(400.0, 800.0, 2.0, 18.0);
        let a = Anchor { caret: Some(caret), ..Default::default() };
        let p = place(&a, PILL, &ms, &prefs());
        assert!(p.flipped);
        assert_eq!(p.rect.bottom(), 792.0);
        assert!(p.rect.intersection(&caret).is_none());
        fully_inside_work_area(&p, &ms);
    }

    #[test]
    fn caret_at_right_edge_is_shifted_left() {
        let ms = vec![laptop()];
        let a = Anchor { caret: Some(Rect::new(1430.0, 300.0, 2.0, 18.0)), ..Default::default() };
        let p = place(&a, PILL, &ms, &prefs());
        assert_eq!(p.rect.right(), 1440.0 - 8.0);
        fully_inside_work_area(&p, &ms);
    }

    #[test]
    fn caret_centered_alignment() {
        let ms = vec![laptop()];
        let a = Anchor { caret: Some(Rect::new(500.0, 300.0, 0.0, 20.0)), ..Default::default() };
        let mut pr = prefs();
        pr.align = HorizontalAlign::Center;
        let p = place(&a, PILL, &ms, &pr);
        assert_eq!(p.rect.x, 380.0);
    }

    #[test]
    fn secure_field_ignores_caret() {
        let ms = vec![laptop()];
        let a = Anchor {
            caret: Some(Rect::new(400.0, 300.0, 2.0, 18.0)),
            secure_field: true,
            ..Default::default()
        };
        let p = place(&a, PILL, &ms, &prefs());
        assert_eq!(p.anchor, AnchorKind::Edge(EdgePosition::BottomCenter));
    }

    #[test]
    fn falls_back_to_cursor_then_edge() {
        let ms = vec![laptop()];
        let a = Anchor { cursor: Some(Point::new(100.0, 100.0)), ..Default::default() };
        let p = place(&a, PILL, &ms, &prefs());
        assert_eq!(p.anchor, AnchorKind::Cursor);
        assert_eq!(p.rect.y, 100.0 + CURSOR_HEIGHT + 8.0);

        let p = place(&Anchor::default(), PILL, &ms, &prefs());
        assert_eq!(p.anchor, AnchorKind::Edge(EdgePosition::BottomCenter));
        // 8 px above the Dock, centred.
        assert_eq!(p.rect, Rect::new(600.0, 830.0 - 8.0 - 44.0, 240.0, 44.0));
    }

    #[test]
    fn cursor_mode_skips_caret() {
        let ms = vec![laptop()];
        let a = Anchor {
            caret: Some(Rect::new(400.0, 300.0, 2.0, 18.0)),
            cursor: Some(Point::new(50.0, 60.0)),
            ..Default::default()
        };
        let mut pr = prefs();
        pr.mode = AnchorMode::Cursor;
        assert_eq!(place(&a, PILL, &ms, &pr).anchor, AnchorKind::Cursor);
    }

    #[test]
    fn edge_positions() {
        let ms = vec![laptop()];
        let mut pr = prefs();
        let cases = [
            (EdgePosition::TopLeft, Point::new(8.0, 33.0)),
            (EdgePosition::TopCenter, Point::new(600.0, 33.0)),
            (EdgePosition::TopRight, Point::new(1192.0, 33.0)),
            (EdgePosition::BottomLeft, Point::new(8.0, 778.0)),
            (EdgePosition::BottomRight, Point::new(1192.0, 778.0)),
        ];
        for (edge, origin) in cases {
            pr.mode = AnchorMode::Edge(edge);
            let p = place(&Anchor::default(), PILL, &ms, &pr);
            assert_eq!(p.rect.origin(), origin, "{edge:?}");
            assert_eq!(p.anchor, AnchorKind::Edge(edge));
        }
    }

    #[test]
    fn mixed_scale_two_monitors_lands_fully_on_caret_monitor() {
        let ms = vec![laptop(), left_external()];
        // Caret near the right edge of the external (left) monitor, close to the laptop.
        let a = Anchor { caret: Some(Rect::new(-10.0, 400.0, 2.0, 18.0)), ..Default::default() };
        let p = place(&a, PILL, &ms, &prefs());
        assert_eq!(p.monitor_id.as_deref(), Some("ext-left"));
        assert_eq!(p.scale_factor, 1.0);
        fully_inside_work_area(&p, &ms);
        assert!(p.rect.right() <= 0.0, "must not spill onto the laptop");
        let phys = p.physical.unwrap();
        assert_eq!(phys.width, 240);

        // Same caret on the 2x laptop: physical size doubles.
        let a = Anchor { caret: Some(Rect::new(10.0, 400.0, 2.0, 18.0)), ..Default::default() };
        let p = place(&a, PILL, &ms, &prefs());
        assert_eq!(p.monitor_id.as_deref(), Some("builtin"));
        assert_eq!(p.physical.unwrap().width, 480);
        assert_eq!(p.physical.unwrap().height, 88);
    }

    #[test]
    fn negative_coordinates_edge_on_active_window_monitor() {
        let ms = vec![laptop(), left_external()];
        let a = Anchor {
            active_window: Some(Rect::new(-1800.0, -100.0, 1000.0, 700.0)),
            cursor: None,
            ..Default::default()
        };
        let mut pr = prefs();
        pr.mode = AnchorMode::Edge(EdgePosition::TopRight);
        let p = place(&a, PILL, &ms, &pr);
        assert_eq!(p.monitor_id.as_deref(), Some("ext-left"));
        assert_eq!(p.rect, Rect::new(-8.0 - 240.0, -172.0, 240.0, 44.0));
        fully_inside_work_area(&p, &ms);
    }

    #[test]
    fn edge_without_active_window_uses_cursor_monitor_then_primary() {
        let ms = vec![left_external(), laptop()];
        let a = Anchor { cursor: Some(Point::new(-500.0, 100.0)), ..Default::default() };
        let mut pr = prefs();
        pr.mode = AnchorMode::Edge(EdgePosition::BottomCenter);
        assert_eq!(place(&a, PILL, &ms, &pr).monitor_id.as_deref(), Some("ext-left"));
        assert_eq!(place(&Anchor::default(), PILL, &ms, &pr).monitor_id.as_deref(), Some("builtin"));
    }

    #[test]
    fn caret_off_screen_is_clamped_onto_nearest_monitor() {
        let ms = vec![laptop()];
        let a = Anchor { caret: Some(Rect::new(5000.0, -300.0, 2.0, 18.0)), ..Default::default() };
        let p = place(&a, PILL, &ms, &prefs());
        fully_inside_work_area(&p, &ms);
    }

    #[test]
    fn overlay_larger_than_work_area_is_shrunk() {
        let ms = vec![laptop()];
        let p = place(&Anchor::default(), Size::new(3000.0, 2000.0), &ms, &prefs());
        assert_eq!(p.rect.size(), Size::new(1424.0, 789.0));
        fully_inside_work_area(&p, &ms);
    }

    #[test]
    fn tray_panel_opens_below_menu_bar_and_above_taskbar() {
        let ms = vec![laptop()];
        let mut pr = prefs();
        pr.mode = AnchorMode::Tray;
        let a = Anchor { tray_icon: Some(Rect::new(1300.0, 0.0, 22.0, 22.0)), ..Default::default() };
        let p = place(&a, Size::new(300.0, 400.0), &ms, &pr);
        assert_eq!(p.anchor, AnchorKind::Tray);
        assert!(!p.flipped);
        assert_eq!(p.rect.right(), 1432.0, "clamped at the right edge");
        assert!(p.rect.y >= 25.0);

        let win = Monitor::new("win", Rect::new(0.0, 0.0, 1920.0, 1080.0), 1.25)
            .with_work_area(Rect::new(0.0, 0.0, 1920.0, 1032.0));
        let a = Anchor { tray_icon: Some(Rect::new(1700.0, 1040.0, 24.0, 24.0)), ..Default::default() };
        let p = place(&a, Size::new(300.0, 400.0), std::slice::from_ref(&win), &pr);
        assert!(p.flipped);
        assert!(p.rect.bottom() <= 1032.0 - 8.0);
        assert_eq!(p.rect.center().x, 1712.0);

        // Tray mode without icon falls back to the edge.
        let p = place(&Anchor::default(), PILL, &[win], &pr);
        assert_eq!(p.anchor, AnchorKind::Edge(EdgePosition::BottomCenter));
    }

    #[test]
    fn no_monitors_uses_tray_or_origin() {
        let a = Anchor { tray_icon: Some(Rect::new(100.0, 0.0, 20.0, 20.0)), ..Default::default() };
        let p = place(&a, PILL, &[], &prefs());
        assert_eq!(p.anchor, AnchorKind::Tray);
        assert_eq!(p.rect, Rect::new(-10.0, 28.0, 240.0, 44.0));
        assert!(p.physical.is_none());

        let p = place(&Anchor::default(), PILL, &[], &prefs());
        assert_eq!(p.anchor, AnchorKind::Fallback);
        assert_eq!(p.rect.origin(), Point::default());
    }

    #[test]
    fn tiny_screen_neither_side_fits_picks_larger_side() {
        let m = Monitor::new("tiny", Rect::new(0.0, 0.0, 400.0, 100.0), 1.0);
        let a = Anchor { caret: Some(Rect::new(10.0, 50.0, 2.0, 10.0)), ..Default::default() };
        let p = place(&a, Size::new(100.0, 50.0), std::slice::from_ref(&m), &prefs());
        assert!(p.flipped);
        assert!(m.work_area.contains_rect(&p.rect));
    }

    #[test]
    fn fake_overlay_window_records_state() {
        let w = FakeOverlayWindow::default();
        let p = place(&Anchor::default(), PILL, &[laptop()], &prefs());
        w.show_at(&p).unwrap();
        assert_eq!(w.current(), Some(p));
        w.hide().unwrap();
        assert_eq!(w.current(), None);
    }

    #[test]
    fn prefs_serde_roundtrip() {
        let mut pr = prefs();
        pr.mode = AnchorMode::Edge(EdgePosition::TopRight);
        let json = serde_json::to_string(&pr).unwrap();
        assert!(json.contains("top_right"));
        let back: PlacementPrefs = serde_json::from_str(&json).unwrap();
        assert_eq!(back, pr);
    }
}
