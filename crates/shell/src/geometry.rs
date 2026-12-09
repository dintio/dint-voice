//! Geometry primitives shared by placement and window state.
//!
//! All coordinates are **logical pixels** in the global desktop space: origin
//! at the top-left of the primary monitor, `y` grows downwards, and monitors
//! left of / above the primary monitor have negative coordinates. Adapters
//! convert to physical pixels per monitor with [`Monitor::to_physical`].

use serde::{Deserialize, Serialize};

/// A point in logical pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Point {
    /// Horizontal coordinate.
    pub x: f64,
    /// Vertical coordinate (grows downwards).
    pub y: f64,
}

impl Point {
    /// Creates a point.
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// A size in logical pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Size {
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

impl Size {
    /// Creates a size.
    pub const fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }
}

/// An axis-aligned rectangle in logical pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width (never negative for well-formed rectangles).
    pub width: f64,
    /// Height (never negative for well-formed rectangles).
    pub height: f64,
}

impl Rect {
    /// Creates a rectangle from origin and size.
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self { x, y, width, height }
    }

    /// Creates a rectangle from an origin point and a size.
    pub const fn from_origin_size(origin: Point, size: Size) -> Self {
        Self::new(origin.x, origin.y, size.width, size.height)
    }

    /// Right edge (exclusive).
    pub fn right(&self) -> f64 {
        self.x + self.width
    }

    /// Bottom edge (exclusive).
    pub fn bottom(&self) -> f64 {
        self.y + self.height
    }

    /// Top-left corner.
    pub fn origin(&self) -> Point {
        Point::new(self.x, self.y)
    }

    /// Width and height.
    pub fn size(&self) -> Size {
        Size::new(self.width, self.height)
    }

    /// Centre point.
    pub fn center(&self) -> Point {
        Point::new(self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    /// Area (zero for empty rectangles).
    pub fn area(&self) -> f64 {
        self.width.max(0.0) * self.height.max(0.0)
    }

    /// True when the rectangle has no area.
    pub fn is_empty(&self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }

    /// True when `p` lies inside (left/top inclusive, right/bottom exclusive).
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }

    /// True when `other` lies completely inside `self`.
    pub fn contains_rect(&self, other: &Rect) -> bool {
        other.x >= self.x
            && other.y >= self.y
            && other.right() <= self.right()
            && other.bottom() <= self.bottom()
    }

    /// Overlapping part of two rectangles, if any.
    pub fn intersection(&self, other: &Rect) -> Option<Rect> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let r = self.right().min(other.right());
        let b = self.bottom().min(other.bottom());
        (r > x && b > y).then(|| Rect::new(x, y, r - x, b - y))
    }

    /// Area of the overlap with `other` (zero if disjoint).
    pub fn intersection_area(&self, other: &Rect) -> f64 {
        self.intersection(other).map_or(0.0, |r| r.area())
    }

    /// Squared distance from `p` to the nearest point of the rectangle (zero inside).
    pub fn distance_sq_to(&self, p: Point) -> f64 {
        let dx = if p.x < self.x {
            self.x - p.x
        } else if p.x > self.right() {
            p.x - self.right()
        } else {
            0.0
        };
        let dy = if p.y < self.y {
            self.y - p.y
        } else if p.y > self.bottom() {
            p.y - self.bottom()
        } else {
            0.0
        };
        dx * dx + dy * dy
    }

    /// Moves the rectangle by `dx`, `dy`.
    pub fn translate(&self, dx: f64, dy: f64) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.width, self.height)
    }

    /// Moves the rectangle the minimal distance so it lies inside `bounds`.
    ///
    /// When the rectangle is larger than `bounds` on an axis, it is aligned to
    /// the left/top edge of `bounds` on that axis (the size is not changed).
    pub fn clamp_into(&self, bounds: &Rect) -> Rect {
        let x = clamp_axis(self.x, self.width, bounds.x, bounds.width);
        let y = clamp_axis(self.y, self.height, bounds.y, bounds.height);
        Rect::new(x, y, self.width, self.height)
    }

    /// Centres a rectangle of `size` inside `self`.
    pub fn centered(&self, size: Size) -> Rect {
        Rect::new(
            self.x + (self.width - size.width) / 2.0,
            self.y + (self.height - size.height) / 2.0,
            size.width,
            size.height,
        )
    }
}

fn clamp_axis(pos: f64, len: f64, min: f64, avail: f64) -> f64 {
    if len >= avail { min } else { pos.clamp(min, min + avail - len) }
}

/// A rectangle in physical pixels (what Tauri's `PhysicalPosition`/`PhysicalSize` expect).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalRect {
    /// Left edge in physical pixels.
    pub x: i32,
    /// Top edge in physical pixels.
    pub y: i32,
    /// Width in physical pixels.
    pub width: u32,
    /// Height in physical pixels.
    pub height: u32,
}

/// One display as reported by the platform / framework.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Monitor {
    /// Stable identifier (display UUID / name); used to remember window placement.
    pub id: String,
    /// Full bounds of the display in logical pixels.
    pub bounds: Rect,
    /// Usable area (without menu bar, Dock, taskbar) in logical pixels.
    pub work_area: Rect,
    /// Backing scale factor (1.0, 1.5, 2.0, ...).
    pub scale_factor: f64,
    /// True for the primary/main display.
    #[serde(default)]
    pub is_primary: bool,
    /// Top-left of the display in physical desktop pixels, when the platform
    /// lays out monitors in physical space (Windows, X11). `None` means
    /// `bounds.origin * scale_factor`.
    #[serde(default)]
    pub physical_origin: Option<(i32, i32)>,
}

impl Monitor {
    /// Convenience constructor for a monitor whose work area equals its bounds.
    pub fn new(id: impl Into<String>, bounds: Rect, scale_factor: f64) -> Self {
        Self {
            id: id.into(),
            bounds,
            work_area: bounds,
            scale_factor,
            is_primary: false,
            physical_origin: None,
        }
    }

    /// Sets the work area (builder style).
    pub fn with_work_area(mut self, work_area: Rect) -> Self {
        self.work_area = work_area;
        self
    }

    /// Marks the monitor as primary (builder style).
    pub fn primary(mut self) -> Self {
        self.is_primary = true;
        self
    }

    /// Converts a logical rectangle on this monitor to physical pixels.
    pub fn to_physical(&self, rect: &Rect) -> PhysicalRect {
        let s = if self.scale_factor > 0.0 { self.scale_factor } else { 1.0 };
        let (ox, oy) = self
            .physical_origin
            .unwrap_or(((self.bounds.x * s).round() as i32, (self.bounds.y * s).round() as i32));
        PhysicalRect {
            x: ox + ((rect.x - self.bounds.x) * s).round() as i32,
            y: oy + ((rect.y - self.bounds.y) * s).round() as i32,
            width: (rect.width.max(0.0) * s).round() as u32,
            height: (rect.height.max(0.0) * s).round() as u32,
        }
    }
}

/// Index of the monitor containing `p`, else the nearest one.
pub fn monitor_for_point(monitors: &[Monitor], p: Point) -> Option<usize> {
    if let Some(i) = monitors.iter().position(|m| m.bounds.contains(p)) {
        return Some(i);
    }
    monitors
        .iter()
        .enumerate()
        .min_by(|a, b| a.1.bounds.distance_sq_to(p).total_cmp(&b.1.bounds.distance_sq_to(p)))
        .map(|(i, _)| i)
}

/// Index of the monitor with the largest overlap with `r`, else the one nearest its centre.
pub fn monitor_for_rect(monitors: &[Monitor], r: &Rect) -> Option<usize> {
    let best = monitors
        .iter()
        .enumerate()
        .map(|(i, m)| (i, m.bounds.intersection_area(r)))
        .filter(|(_, a)| *a > 0.0)
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i);
    best.or_else(|| monitor_for_point(monitors, r.center()))
}

/// Index of the primary monitor, else the first.
pub fn primary_monitor(monitors: &[Monitor]) -> Option<usize> {
    monitors.iter().position(|m| m.is_primary).or(if monitors.is_empty() { None } else { Some(0) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intersection_and_area() {
        let a = Rect::new(0.0, 0.0, 100.0, 100.0);
        let b = Rect::new(50.0, 50.0, 100.0, 100.0);
        assert_eq!(a.intersection(&b), Some(Rect::new(50.0, 50.0, 50.0, 50.0)));
        assert_eq!(a.intersection_area(&b), 2500.0);
        let c = Rect::new(100.0, 0.0, 10.0, 10.0);
        assert_eq!(a.intersection(&c), None, "touching edges do not overlap");
    }

    #[test]
    fn contains_is_half_open() {
        let a = Rect::new(-100.0, 0.0, 100.0, 50.0);
        assert!(a.contains(Point::new(-100.0, 0.0)));
        assert!(!a.contains(Point::new(0.0, 0.0)));
        assert!(a.contains(Point::new(-0.5, 49.9)));
    }

    #[test]
    fn clamp_into_moves_minimally() {
        let b = Rect::new(0.0, 0.0, 100.0, 100.0);
        assert_eq!(Rect::new(90.0, -5.0, 20.0, 20.0).clamp_into(&b), Rect::new(80.0, 0.0, 20.0, 20.0));
        assert_eq!(Rect::new(10.0, 10.0, 20.0, 20.0).clamp_into(&b), Rect::new(10.0, 10.0, 20.0, 20.0));
        // Larger than bounds: aligned to the top-left.
        assert_eq!(Rect::new(50.0, 50.0, 200.0, 20.0).clamp_into(&b), Rect::new(0.0, 50.0, 200.0, 20.0));
    }

    #[test]
    fn distance_to_rect() {
        let a = Rect::new(0.0, 0.0, 10.0, 10.0);
        assert_eq!(a.distance_sq_to(Point::new(5.0, 5.0)), 0.0);
        assert_eq!(a.distance_sq_to(Point::new(13.0, 14.0)), 9.0 + 16.0);
    }

    #[test]
    fn physical_conversion_uses_monitor_scale() {
        let m = Monitor::new("ext", Rect::new(1440.0, 0.0, 1920.0, 1080.0), 2.0);
        let p = m.to_physical(&Rect::new(1540.0, 10.0, 240.0, 44.0));
        assert_eq!(p, PhysicalRect { x: 3080, y: 20, width: 480, height: 88 });
        let mut m2 = m.clone();
        m2.physical_origin = Some((2880, 0));
        assert_eq!(m2.to_physical(&Rect::new(1440.0, 0.0, 1.0, 1.0)).x, 2880);
    }

    #[test]
    fn monitor_lookup() {
        let ms = vec![
            Monitor::new("left", Rect::new(-1920.0, 0.0, 1920.0, 1080.0), 1.0),
            Monitor::new("main", Rect::new(0.0, 0.0, 1440.0, 900.0), 2.0).primary(),
        ];
        assert_eq!(monitor_for_point(&ms, Point::new(-10.0, 10.0)), Some(0));
        assert_eq!(monitor_for_point(&ms, Point::new(5000.0, 10.0)), Some(1));
        assert_eq!(monitor_for_rect(&ms, &Rect::new(-100.0, 0.0, 300.0, 100.0)), Some(1));
        assert_eq!(primary_monitor(&ms), Some(1));
        assert_eq!(primary_monitor(&[]), None);
    }
}
