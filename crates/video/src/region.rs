//! Region math: user-selected areas in display points → encoder pixels.
//!
//! The UI selects in *points* (logical coordinates, origin top-left of the
//! display). Capture backends and encoders work in *pixels*
//! (`points × scale`, 2.0 on Retina). Encoders using 4:2:0 chroma need even
//! sizes, so every pixel rect handed out here has an even origin and size.

use serde::{Deserialize, Serialize};

use crate::error::{VideoError, VideoResult};

/// Rectangle in display points.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Region {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Rectangle in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Size and backing scale of a display.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DisplayGeometry {
    pub width_pt: f64,
    pub height_pt: f64,
    /// Pixels per point (1.0, 2.0 on Retina, 1.25/1.5 on Windows).
    pub scale: f64,
    /// Top-left corner in global desktop points (0,0 for the main display).
    #[serde(default)]
    pub origin_x: f64,
    #[serde(default)]
    pub origin_y: f64,
}

impl DisplayGeometry {
    pub fn new(width_pt: f64, height_pt: f64, scale: f64) -> Self {
        Self { width_pt, height_pt, scale, origin_x: 0.0, origin_y: 0.0 }
    }

    /// Same display placed at `(x, y)` in global desktop points.
    pub fn with_origin(mut self, x: f64, y: f64) -> Self {
        (self.origin_x, self.origin_y) = (x, y);
        self
    }

    pub fn bounds(&self) -> Region {
        Region::new(0.0, 0.0, self.width_pt, self.height_pt)
    }

    /// Full display in pixels (rounded down to even).
    pub fn pixel_size(&self) -> (u32, u32) {
        (even_floor(self.width_pt * self.scale), even_floor(self.height_pt * self.scale))
    }
}

fn even_floor(v: f64) -> u32 {
    let v = if v.is_finite() && v > 0.0 { v.floor() as u64 } else { 0 };
    (v.min(u64::from(u32::MAX)) as u32) & !1
}

impl Region {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self { x, y, width, height }
    }

    pub fn right(&self) -> f64 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.height
    }

    pub fn is_valid(&self) -> bool {
        [self.x, self.y, self.width, self.height].iter().all(|v| v.is_finite())
            && self.width > 0.0
            && self.height > 0.0
    }

    /// Normalize a drag in any direction (negative width/height).
    pub fn normalized(&self) -> Self {
        let (x0, x1) = (self.x.min(self.right()), self.x.max(self.right()));
        let (y0, y1) = (self.y.min(self.bottom()), self.y.max(self.bottom()));
        Self::new(x0, y0, x1 - x0, y1 - y0)
    }

    pub fn intersect(&self, other: &Region) -> Option<Region> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        (x1 > x0 && y1 > y0).then(|| Region::new(x0, y0, x1 - x0, y1 - y0))
    }

    /// Part of the region that lies on the display (`None` if fully outside).
    pub fn clamp_to(&self, display: &DisplayGeometry) -> Option<Region> {
        if !self.is_valid() && !self.normalized().is_valid() {
            return None;
        }
        self.normalized().intersect(&display.bounds())
    }

    /// Pixels covering this region at `scale`: origin rounded down, far edge
    /// rounded up, then aligned to even values (origin down, size down).
    pub fn to_pixels(&self, scale: f64) -> PixelRect {
        let r = self.normalized();
        let x0 = (r.x * scale).floor().max(0.0);
        let y0 = (r.y * scale).floor().max(0.0);
        let x1 = (r.right() * scale).ceil().max(0.0);
        let y1 = (r.bottom() * scale).ceil().max(0.0);
        let x = even_floor(x0);
        let y = even_floor(y0);
        // Width measured from the aligned origin so the area stays covered.
        PixelRect { x, y, width: even_floor(x1 - f64::from(x)), height: even_floor(y1 - f64::from(y)) }
    }

    /// Validated pixel rect on `display`: clamped, even, inside the display
    /// and at least `min_px` in both directions.
    pub fn pixel_rect_on(&self, display: &DisplayGeometry, min_px: u32) -> VideoResult<PixelRect> {
        if !(display.scale.is_finite() && display.scale > 0.0) {
            return Err(VideoError::InvalidRegion(format!("bad display scale {}", display.scale)));
        }
        let clamped = self
            .clamp_to(display)
            .ok_or_else(|| VideoError::InvalidRegion(format!("{self:?} is not on the display")))?;
        let mut px = clamped.to_pixels(display.scale);
        let (dw, dh) = display.pixel_size();
        px.width = px.width.min(dw.saturating_sub(px.x)) & !1;
        px.height = px.height.min(dh.saturating_sub(px.y)) & !1;
        let min = min_px.max(2);
        if px.width < min || px.height < min {
            return Err(VideoError::InvalidRegion(format!(
                "{}x{} px is smaller than {min}x{min}",
                px.width, px.height
            )));
        }
        Ok(px)
    }
}

impl PixelRect {
    /// Back to points (for overlays drawn by the UI).
    pub fn to_points(&self, scale: f64) -> Region {
        Region::new(
            f64::from(self.x) / scale,
            f64::from(self.y) / scale,
            f64::from(self.width) / scale,
            f64::from(self.height) / scale,
        )
    }
}

/// Result of the region picker, ready for capture.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickedRegion {
    /// Region in display points, relative to the display's top-left corner.
    pub region: Region,
    /// The same area in display pixels (even, clamped, inside the display).
    pub pixels: PixelRect,
}

/// Convert a rectangle drawn in the picker window to a capture region.
///
/// `rect` is in logical points relative to the picker window, whose top-left
/// corner sits at `window_origin` (global desktop points). The window normally
/// covers `display` exactly, but may be offset (menu bar, notch, rounding),
/// so the rectangle is moved into display coordinates, clamped to the display
/// and converted to pixels with the display's scale factor.
pub fn pick_to_display(
    rect: Region,
    window_origin: (f64, f64),
    display: &DisplayGeometry,
    min_px: u32,
) -> VideoResult<PickedRegion> {
    if !rect.normalized().is_valid() {
        return Err(VideoError::InvalidRegion(format!("{rect:?} is empty")));
    }
    let r = rect.normalized();
    let moved = Region::new(
        r.x + window_origin.0 - display.origin_x,
        r.y + window_origin.1 - display.origin_y,
        r.width,
        r.height,
    );
    let region = moved
        .clamp_to(display)
        .ok_or_else(|| VideoError::InvalidRegion(format!("{moved:?} is not on the display")))?;
    let pixels = region.pixel_rect_on(display, min_px)?;
    Ok(PickedRegion { region, pixels })
}

/// Largest even size with the aspect ratio of `width`×`height` that fits in
/// `max_w`×`max_h` (never upscales). For output caps like 1080p.
pub fn scale_to_fit(width: u32, height: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (0, 0);
    }
    if width <= max_w && height <= max_h {
        return (width & !1, height & !1);
    }
    let s = (f64::from(max_w) / f64::from(width)).min(f64::from(max_h) / f64::from(height));
    (even_floor(f64::from(width) * s).max(2), even_floor(f64::from(height) * s).max(2))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RETINA: DisplayGeometry =
        DisplayGeometry { width_pt: 1512.0, height_pt: 982.0, scale: 2.0, origin_x: 0.0, origin_y: 0.0 };

    #[test]
    fn picker_rect_to_display_region() {
        // Window exactly on a Retina main display.
        let p = pick_to_display(Region::new(10.0, 20.0, 100.0, 50.0), (0.0, 0.0), &RETINA, 16).unwrap();
        assert_eq!(p.region, Region::new(10.0, 20.0, 100.0, 50.0));
        assert_eq!(p.pixels, PixelRect { x: 20, y: 40, width: 200, height: 100 });
        // Second display at 1.5x, left of the main one; window 25 pt below its top.
        let side = DisplayGeometry::new(1280.0, 800.0, 1.5).with_origin(-1280.0, -100.0);
        let p =
            pick_to_display(Region::new(110.0, 80.0, -100.0, -60.0), (-1280.0, -75.0), &side, 16).unwrap();
        assert_eq!(p.region, Region::new(10.0, 45.0, 100.0, 60.0));
        assert_eq!(p.pixels, PixelRect { x: 14, y: 66, width: 150, height: 92 });
        // Spills off the display: clamped.
        let p = pick_to_display(Region::new(1400.0, 900.0, 300.0, 300.0), (0.0, 0.0), &RETINA, 16).unwrap();
        assert_eq!(p.region, Region::new(1400.0, 900.0, 112.0, 82.0));
        assert!(pick_to_display(Region::new(0.0, 0.0, 0.0, 10.0), (0.0, 0.0), &RETINA, 16).is_err());
        assert!(pick_to_display(Region::new(0.0, 0.0, 4.0, 4.0), (0.0, 0.0), &RETINA, 16).is_err());
    }

    #[test]
    fn retina_scaling_and_even_alignment() {
        let px = Region::new(10.0, 20.0, 100.0, 50.0).to_pixels(2.0);
        assert_eq!(px, PixelRect { x: 20, y: 40, width: 200, height: 100 });
        // Fractional points: origin down, far edge up, then even.
        let px = Region::new(10.3, 0.5, 100.4, 33.3).to_pixels(1.0);
        assert_eq!(px, PixelRect { x: 10, y: 0, width: 100, height: 34 });
        let px = Region::new(1.0, 1.0, 3.0, 3.0).to_pixels(1.5);
        assert_eq!((px.x % 2, px.y % 2, px.width % 2, px.height % 2), (0, 0, 0, 0));
        assert_eq!(RETINA.pixel_size(), (3024, 1964));
        assert_eq!(DisplayGeometry::new(1366.0, 767.0, 1.0).pixel_size(), (1366, 766));
    }

    #[test]
    fn clamping_to_display() {
        let r = Region::new(-50.0, 900.0, 200.0, 200.0);
        let c = r.clamp_to(&RETINA).unwrap();
        assert_eq!(c, Region::new(0.0, 900.0, 150.0, 82.0));
        assert!(Region::new(2000.0, 0.0, 10.0, 10.0).clamp_to(&RETINA).is_none());
        // Drag up-left gives negative sizes.
        let c = Region::new(100.0, 100.0, -50.0, -60.0).clamp_to(&RETINA).unwrap();
        assert_eq!(c, Region::new(50.0, 40.0, 50.0, 60.0));
        assert!(Region::new(f64::NAN, 0.0, 1.0, 1.0).clamp_to(&RETINA).is_none());
    }

    #[test]
    fn pixel_rect_on_display_is_inside_and_validated() {
        let full = RETINA.bounds().pixel_rect_on(&RETINA, 2).unwrap();
        assert_eq!(full, PixelRect { x: 0, y: 0, width: 3024, height: 1964 });
        // Spills over the right/bottom edge.
        let px = Region::new(1500.3, 970.0, 100.0, 100.0).pixel_rect_on(&RETINA, 2).unwrap();
        assert!(px.x + px.width <= 3024 && px.y + px.height <= 1964, "{px:?}");
        assert_eq!(px.x % 2, 0);
        assert!(Region::new(0.0, 0.0, 10.0, 10.0).pixel_rect_on(&RETINA, 64).is_err());
        assert!(Region::new(5000.0, 0.0, 10.0, 10.0).pixel_rect_on(&RETINA, 2).is_err());
        assert!(RETINA.bounds().pixel_rect_on(&DisplayGeometry { scale: 0.0, ..RETINA }, 2).is_err());
    }

    #[test]
    fn roundtrip_to_points() {
        let px = PixelRect { x: 20, y: 40, width: 200, height: 100 };
        assert_eq!(px.to_points(2.0), Region::new(10.0, 20.0, 100.0, 50.0));
    }

    #[test]
    fn scale_to_fit_caps_output() {
        assert_eq!(scale_to_fit(3024, 1964, 1920, 1080), (1662, 1080));
        assert_eq!(scale_to_fit(1280, 720, 1920, 1080), (1280, 720));
        assert_eq!(scale_to_fit(1281, 721, 1920, 1080), (1280, 720));
        assert_eq!(scale_to_fit(5120, 1440, 1920, 1080), (1920, 540));
        assert_eq!(scale_to_fit(0, 10, 100, 100), (0, 0));
    }
}
