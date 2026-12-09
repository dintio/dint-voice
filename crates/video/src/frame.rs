//! Raw video frames and the frame rate type.

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::error::{VideoError, VideoResult};

/// Pixel layout of a [`VideoFrame`]. Only packed BGRA for now (what
/// ScreenCaptureKit, WGC and PipeWire can all deliver; ffmpeg converts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PixelFormat {
    #[default]
    Bgra,
}

impl PixelFormat {
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Bgra => 4,
        }
    }

    /// Name for ffmpeg's `-pix_fmt`.
    pub const fn ffmpeg_name(self) -> &'static str {
        match self {
            Self::Bgra => "bgra",
        }
    }
}

/// Frame rate as a fraction (`30/1`, `30000/1001`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Fps {
    pub num: u32,
    pub den: u32,
}

impl Fps {
    pub const fn new(fps: u32) -> Self {
        Self { num: fps, den: 1 }
    }

    pub fn ratio(num: u32, den: u32) -> VideoResult<Self> {
        if num == 0 || den == 0 {
            return Err(VideoError::Config(format!("invalid frame rate {num}/{den}")));
        }
        Ok(Self { num, den })
    }

    pub fn as_f64(self) -> f64 {
        f64::from(self.num) / f64::from(self.den)
    }

    /// Exact start time of frame `index` (no accumulated rounding).
    pub fn pts_ns(self, index: u64) -> u64 {
        (u128::from(index) * 1_000_000_000 * u128::from(self.den) / u128::from(self.num)) as u64
    }

    /// Index of the frame shown at `ns` (floor).
    pub fn index_at(self, ns: u64) -> u64 {
        (u128::from(ns) * u128::from(self.num) / (1_000_000_000 * u128::from(self.den))) as u64
    }

    /// Nominal frame duration (rounded down).
    pub fn frame_ns(self) -> u64 {
        self.pts_ns(1)
    }

    /// For ffmpeg's `-framerate` / `-r`.
    pub fn ffmpeg(self) -> String {
        if self.den == 1 { self.num.to_string() } else { format!("{}/{}", self.num, self.den) }
    }
}

impl Default for Fps {
    fn default() -> Self {
        Self::new(30)
    }
}

impl fmt::Display for Fps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.ffmpeg())
    }
}

/// One captured frame. Pixel data is shared (`Arc`), so repeating a frame in
/// the pacer is free.
#[derive(Clone)]
pub struct VideoFrame {
    /// Capture time on the session's [`dint_core::RecordingClock`].
    pub pts_ns: u64,
    pub width: u32,
    pub height: u32,
    /// Bytes per row (may include padding).
    pub stride: usize,
    pub format: PixelFormat,
    pub data: Arc<[u8]>,
}

impl fmt::Debug for VideoFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VideoFrame")
            .field("pts_ns", &self.pts_ns)
            .field("size", &format_args!("{}x{}", self.width, self.height))
            .field("stride", &self.stride)
            .field("bytes", &self.data.len())
            .finish()
    }
}

impl PartialEq for VideoFrame {
    fn eq(&self, other: &Self) -> bool {
        self.pts_ns == other.pts_ns
            && self.width == other.width
            && self.height == other.height
            && self.format == other.format
            && self.packed() == other.packed()
    }
}

impl VideoFrame {
    /// Tightly packed BGRA frame.
    pub fn bgra(pts_ns: u64, width: u32, height: u32, data: Vec<u8>) -> VideoResult<Self> {
        Self::bgra_with_stride(pts_ns, width, height, width as usize * 4, data)
    }

    /// BGRA frame whose rows are `stride` bytes apart.
    pub fn bgra_with_stride(
        pts_ns: u64,
        width: u32,
        height: u32,
        stride: usize,
        data: Vec<u8>,
    ) -> VideoResult<Self> {
        let row = width as usize * 4;
        if width == 0 || height == 0 {
            return Err(VideoError::InvalidFrame("empty frame".into()));
        }
        if stride < row {
            return Err(VideoError::InvalidFrame(format!("stride {stride} < row {row}")));
        }
        let need = stride * (height as usize - 1) + row;
        if data.len() < need {
            return Err(VideoError::InvalidFrame(format!("{} bytes, need {need}", data.len())));
        }
        Ok(Self { pts_ns, width, height, stride, format: PixelFormat::Bgra, data: data.into() })
    }

    /// Opaque black frame.
    pub fn black(pts_ns: u64, width: u32, height: u32) -> Self {
        let mut data = vec![0u8; width as usize * height as usize * 4];
        for px in data.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        Self {
            pts_ns,
            width,
            height,
            stride: width as usize * 4,
            format: PixelFormat::Bgra,
            data: data.into(),
        }
    }

    pub fn row_bytes(&self) -> usize {
        self.width as usize * self.format.bytes_per_pixel()
    }

    pub fn packed_len(&self) -> usize {
        self.row_bytes() * self.height as usize
    }

    pub fn is_packed(&self) -> bool {
        self.stride == self.row_bytes()
    }

    /// Pixel data without row padding (borrowed when already packed).
    pub fn packed(&self) -> Cow<'_, [u8]> {
        let len = self.packed_len();
        if self.is_packed() {
            return Cow::Borrowed(&self.data[..len]);
        }
        let row = self.row_bytes();
        let mut out = Vec::with_capacity(len);
        for y in 0..self.height as usize {
            out.extend_from_slice(&self.data[y * self.stride..y * self.stride + row]);
        }
        Cow::Owned(out)
    }

    /// `[b, g, r, a]` at (x, y).
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = y as usize * self.stride + x as usize * 4;
        [self.data[i], self.data[i + 1], self.data[i + 2], self.data[i + 3]]
    }

    pub fn with_pts(mut self, pts_ns: u64) -> Self {
        self.pts_ns = pts_ns;
        self
    }

    /// Scale (nearest neighbour, aspect kept) and letterbox into `width`×`height`.
    /// Used when the captured size changes mid-recording (display switch,
    /// window resize) while the encoder needs a fixed size.
    pub fn fit(&self, width: u32, height: u32) -> Self {
        if self.width == width && self.height == height && self.is_packed() {
            return self.clone();
        }
        let mut out = Self::black(self.pts_ns, width, height);
        let (sw, sh) = (u64::from(self.width), u64::from(self.height));
        let (dw, dh) = (u64::from(width), u64::from(height));
        // Largest size with the source aspect that fits.
        let (fw, fh) =
            if sw * dh >= sh * dw { (dw, (sh * dw / sw).max(1)) } else { ((sw * dh / sh).max(1), dh) };
        let (ox, oy) = ((dw - fw) / 2, (dh - fh) / 2);
        let buf = Arc::get_mut(&mut out.data).expect("fresh frame");
        for y in 0..fh {
            let sy = (y * sh / fh) as usize;
            let src_row = &self.data[sy * self.stride..];
            let dst = ((oy + y) * dw * 4 + ox * 4) as usize;
            for x in 0..fw {
                let sx = (x * sw / fw) as usize * 4;
                let d = dst + x as usize * 4;
                buf[d..d + 4].copy_from_slice(&src_row[sx..sx + 4]);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fps_math_is_exact() {
        let f = Fps::new(30);
        assert_eq!(f.pts_ns(0), 0);
        assert_eq!(f.pts_ns(30), 1_000_000_000);
        assert_eq!(f.pts_ns(216_000), 7_200_000_000_000, "2 h without drift");
        assert_eq!(f.index_at(999_999_999), 29);
        assert_eq!(f.index_at(1_000_000_000), 30);
        let ntsc = Fps::ratio(30_000, 1001).unwrap();
        assert_eq!(ntsc.pts_ns(30_000), 1_001_000_000_000);
        assert_eq!(ntsc.ffmpeg(), "30000/1001");
        assert_eq!(f.ffmpeg(), "30");
        assert!(Fps::ratio(0, 1).is_err());
        assert!(Fps::ratio(1, 0).is_err());
    }

    #[test]
    fn frame_validation_and_packing() {
        assert!(VideoFrame::bgra(0, 2, 2, vec![0; 15]).is_err());
        assert!(VideoFrame::bgra(0, 0, 2, vec![]).is_err());
        assert!(VideoFrame::bgra_with_stride(0, 2, 2, 4, vec![0; 16]).is_err());
        // 2x2 with 4 bytes of padding per row; last row needs no padding.
        let mut data = vec![0u8; 12 + 8];
        data[..8].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        data[12..20].copy_from_slice(&[9, 10, 11, 12, 13, 14, 15, 16]);
        let f = VideoFrame::bgra_with_stride(0, 2, 2, 12, data).unwrap();
        assert!(!f.is_packed());
        assert_eq!(&*f.packed(), &(1..=16).collect::<Vec<u8>>()[..]);
        assert_eq!(f.pixel(1, 1), [13, 14, 15, 16]);
        let b = VideoFrame::black(5, 3, 1);
        assert_eq!(b.pixel(2, 0), [0, 0, 0, 255]);
        assert!(matches!(b.packed(), Cow::Borrowed(_)));
    }

    #[test]
    fn fit_letterboxes_and_keeps_aspect() {
        // 4x2 red frame into 4x4: rows 1..3 red, rows 0 and 3 black.
        let red: Vec<u8> = [0, 0, 255, 255].repeat(8);
        let f = VideoFrame::bgra(7, 4, 2, red).unwrap();
        let out = f.fit(4, 4);
        assert_eq!((out.width, out.height, out.pts_ns), (4, 4, 7));
        assert_eq!(out.pixel(0, 0), [0, 0, 0, 255]);
        assert_eq!(out.pixel(0, 1), [0, 0, 255, 255]);
        assert_eq!(out.pixel(3, 2), [0, 0, 255, 255]);
        assert_eq!(out.pixel(3, 3), [0, 0, 0, 255]);
        // Pillarbox the other way round.
        let tall = VideoFrame::bgra(0, 1, 1, [255, 0, 0, 255].to_vec()).unwrap().fit(4, 2);
        assert_eq!(tall.pixel(0, 0), [0, 0, 0, 255]);
        assert_eq!(tall.pixel(1, 0), [255, 0, 0, 255]);
        assert_eq!(tall.pixel(2, 1), [255, 0, 0, 255]);
        assert_eq!(tall.pixel(3, 1), [0, 0, 0, 255]);
        // Same size is a cheap clone.
        let same = f.fit(4, 2);
        assert!(Arc::ptr_eq(&same.data, &f.data));
    }
}
