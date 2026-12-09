//! [`FramePacer`]: turns irregular capture frames into a constant frame rate.
//!
//! Screen capture only delivers frames when something changes. On every tick
//! (`1/fps` on the recording clock) the pacer emits the newest frame, or
//! repeats the previous one. The PTS of output frame `n` is therefore exactly
//! `n / fps`, so video lines up with audio without passing timestamps through
//! the encoder pipe. Pauses are cut out (continuous timeline); while the
//! source is lost, black frames are emitted.

use crate::frame::{Fps, VideoFrame};

/// One output frame of the pacer.
#[derive(Debug, Clone, PartialEq)]
pub struct PacedFrame {
    /// Output frame number (0-based, no gaps).
    pub index: u64,
    /// Media time = `index / fps`.
    pub media_ns: u64,
    pub frame: VideoFrame,
    /// Same picture as the previous output frame.
    pub repeated: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PacerStats {
    pub emitted: u64,
    /// Output frames that repeated the previous picture.
    pub repeated: u64,
    /// Captured frames replaced by a newer one before a tick.
    pub superseded: u64,
    /// Frames emitted as black (no picture yet or source lost).
    pub black: u64,
    /// Ticks dropped because the caller fell too far behind.
    pub skipped_ticks: u64,
}

#[derive(Debug, Clone)]
pub struct FramePacer {
    fps: Fps,
    width: u32,
    height: u32,
    t0_ns: Option<u64>,
    paused_at: Option<u64>,
    paused_ns: u64,
    next_index: u64,
    latest: Option<VideoFrame>,
    fresh: bool,
    source_lost: bool,
    max_catch_up: u64,
    stats: PacerStats,
}

impl FramePacer {
    /// Output is always `width`×`height` (frames of another size are fitted).
    pub fn new(fps: Fps, width: u32, height: u32) -> Self {
        Self {
            fps,
            width,
            height,
            t0_ns: None,
            paused_at: None,
            paused_ns: 0,
            next_index: 0,
            latest: None,
            fresh: false,
            source_lost: false,
            max_catch_up: u64::MAX,
            stats: PacerStats::default(),
        }
    }

    /// Emit at most `n` frames per [`Self::tick`]; older ticks are skipped and
    /// the timeline jumps (counted in `skipped_ticks`). Default: unlimited,
    /// which keeps video exactly on the clock.
    pub fn with_max_catch_up(mut self, n: u64) -> Self {
        self.max_catch_up = n.max(1);
        self
    }

    pub fn fps(&self) -> Fps {
        self.fps
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn stats(&self) -> PacerStats {
        self.stats
    }

    pub fn frames_emitted(&self) -> u64 {
        self.next_index
    }

    /// Media time of everything emitted so far.
    pub fn media_ns(&self) -> u64 {
        self.fps.pts_ns(self.next_index)
    }

    pub fn is_started(&self) -> bool {
        self.t0_ns.is_some()
    }

    pub fn is_paused(&self) -> bool {
        self.paused_at.is_some()
    }

    /// Start the timeline at `t0_ns` (session clock). Frame 0 is due at t0.
    pub fn start(&mut self, t0_ns: u64) {
        self.t0_ns = Some(t0_ns);
    }

    /// Newest captured frame (any size).
    pub fn offer(&mut self, frame: VideoFrame) {
        if self.paused_at.is_some() {
            return;
        }
        if self.fresh {
            self.stats.superseded += 1;
        }
        self.latest = Some(frame);
        self.fresh = true;
        self.source_lost = false;
    }

    /// Source disappeared: emit black until a new frame arrives.
    pub fn set_source_lost(&mut self, lost: bool) {
        self.source_lost = lost;
    }

    pub fn pause(&mut self, now_ns: u64) {
        if self.paused_at.is_none() {
            self.paused_at = Some(now_ns);
        }
    }

    pub fn resume(&mut self, now_ns: u64) {
        if let Some(p) = self.paused_at.take() {
            self.paused_ns += now_ns.saturating_sub(p);
        }
    }

    /// Active (non-paused) time since t0 at `now_ns`.
    pub fn active_ns(&self, now_ns: u64) -> u64 {
        let Some(t0) = self.t0_ns else { return 0 };
        let now = self.paused_at.unwrap_or(now_ns);
        now.saturating_sub(t0).saturating_sub(self.paused_ns)
    }

    /// Number of frames due at `now_ns` (frames with pts ≤ active time).
    pub fn due(&self, now_ns: u64) -> u64 {
        if self.t0_ns.is_none() {
            return 0;
        }
        let active = self.active_ns(now_ns);
        // While paused the timeline is half-open: the frame at the pause
        // instant belongs to the part after resume.
        let total = if self.paused_at.is_some() {
            if active == 0 { 0 } else { self.fps.index_at(active - 1) + 1 }
        } else {
            self.fps.index_at(active) + 1
        };
        total.saturating_sub(self.next_index)
    }

    /// Clock time at which the next frame is due (for sleeping).
    pub fn next_due_ns(&self) -> Option<u64> {
        let t0 = self.t0_ns?;
        if self.paused_at.is_some() {
            return None;
        }
        Some(t0 + self.paused_ns + self.fps.pts_ns(self.next_index))
    }

    /// Emit every frame due at `now_ns`.
    pub fn tick(&mut self, now_ns: u64) -> Vec<PacedFrame> {
        let mut due = self.due(now_ns);
        if due > self.max_catch_up {
            let skip = due - self.max_catch_up;
            self.stats.skipped_ticks += skip;
            self.next_index += skip;
            due = self.max_catch_up;
        }
        (0..due).map(|_| self.emit()).collect()
    }

    /// Emit exactly one frame regardless of the clock (used to flush).
    pub fn emit(&mut self) -> PacedFrame {
        let index = self.next_index;
        self.next_index += 1;
        let media_ns = self.fps.pts_ns(index);
        let (frame, repeated) = match (&self.latest, self.source_lost) {
            (Some(f), false) => {
                let repeated = !self.fresh;
                self.fresh = false;
                (f.fit(self.width, self.height).with_pts(media_ns), repeated)
            }
            _ => {
                self.stats.black += 1;
                (VideoFrame::black(media_ns, self.width, self.height), false)
            }
        };
        if repeated {
            self.stats.repeated += 1;
        }
        self.stats.emitted += 1;
        PacedFrame { index, media_ns, frame, repeated }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    fn solid(pts: u64, v: u8) -> VideoFrame {
        VideoFrame::bgra(pts, 4, 2, vec![v; 32]).unwrap()
    }

    #[test]
    fn nothing_before_start() {
        let mut p = FramePacer::new(Fps::new(30), 4, 2);
        assert!(p.tick(10_000 * MS).is_empty());
        assert_eq!(p.next_due_ns(), None);
    }

    #[test]
    fn constant_rate_with_repeats_and_black_start() {
        let mut p = FramePacer::new(Fps::new(10), 4, 2);
        p.start(1000 * MS);
        // Frame 0 is due at t0, before any capture → black.
        let out = p.tick(1000 * MS);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].frame.pixel(0, 0), [0, 0, 0, 255]);
        p.offer(solid(1010 * MS, 7));
        // 1.25 s later: frames 1..=12 due.
        let out = p.tick(2250 * MS);
        assert_eq!(out.len(), 12);
        assert_eq!(out.iter().map(|f| f.index).collect::<Vec<_>>(), (1..=12).collect::<Vec<_>>());
        assert!(!out[0].repeated);
        assert!(out[1..].iter().all(|f| f.repeated));
        assert_eq!(out[11].media_ns, 1200 * MS);
        assert_eq!(out[11].frame.pts_ns, 1200 * MS);
        assert_eq!(out[3].frame.pixel(0, 0), [7, 7, 7, 7]);
        assert_eq!(p.stats().black, 1);
        assert_eq!(p.stats().repeated, 11);
        assert_eq!(p.next_due_ns(), Some(2300 * MS));
        assert!(p.tick(2299 * MS).is_empty());
    }

    #[test]
    fn newest_frame_wins() {
        let mut p = FramePacer::new(Fps::new(10), 4, 2);
        p.start(0);
        p.offer(solid(1, 1));
        p.offer(solid(2, 2));
        p.offer(solid(3, 3));
        let out = p.tick(0);
        assert_eq!(out[0].frame.pixel(0, 0), [3, 3, 3, 3]);
        assert_eq!(p.stats().superseded, 2);
    }

    #[test]
    fn pause_is_cut_out() {
        let mut p = FramePacer::new(Fps::new(10), 4, 2);
        p.start(0);
        p.offer(solid(0, 1));
        assert_eq!(p.tick(950 * MS).len(), 10);
        p.pause(1000 * MS);
        p.offer(solid(0, 9)); // ignored while paused
        assert!(p.tick(5000 * MS).is_empty());
        assert_eq!(p.next_due_ns(), None);
        p.resume(6000 * MS);
        let out = p.tick(6050 * MS);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].index, 10);
        assert_eq!(out[0].media_ns, 1000 * MS);
        assert_eq!(out[0].frame.pixel(0, 0), [1, 1, 1, 1]);
        assert_eq!(p.active_ns(6050 * MS), 1050 * MS);
        assert_eq!(p.next_due_ns(), Some(6100 * MS));
    }

    #[test]
    fn two_hours_stays_exact() {
        let mut p = FramePacer::new(Fps::new(30), 2, 2);
        p.start(123);
        let mut n = 0;
        // Irregular ticks for 2 h.
        let mut t = 123;
        while t < 123 + 7_200_000 * MS {
            t += 37 * MS;
            n += p.tick(t).len() as u64;
        }
        assert_eq!(n, p.frames_emitted());
        let expected = Fps::new(30).index_at(t - 123) + 1;
        assert_eq!(n, expected);
        assert!(p.media_ns().abs_diff(t - 123) <= Fps::new(30).frame_ns());
    }

    #[test]
    fn source_lost_emits_black_until_next_frame() {
        let mut p = FramePacer::new(Fps::new(10), 4, 2);
        p.start(0);
        p.offer(solid(0, 5));
        p.tick(0);
        p.set_source_lost(true);
        let out = p.tick(200 * MS);
        assert!(out.iter().all(|f| f.frame.pixel(0, 0) == [0, 0, 0, 255]));
        p.offer(solid(0, 6));
        assert_eq!(p.tick(300 * MS)[0].frame.pixel(0, 0), [6, 6, 6, 6]);
    }

    #[test]
    fn frames_of_other_size_are_fitted() {
        let mut p = FramePacer::new(Fps::new(10), 4, 4);
        p.start(0);
        p.offer(VideoFrame::bgra(0, 2, 2, vec![9; 16]).unwrap());
        let f = &p.tick(0)[0].frame;
        assert_eq!((f.width, f.height), (4, 4));
        assert_eq!(f.pixel(3, 3), [9, 9, 9, 9]);
    }

    #[test]
    fn catch_up_limit_skips_ticks() {
        let mut p = FramePacer::new(Fps::new(10), 2, 2).with_max_catch_up(3);
        p.start(0);
        let out = p.tick(1000 * MS);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].index, 8);
        assert_eq!(p.stats().skipped_ticks, 8);
        assert_eq!(p.frames_emitted(), 11);
    }
}
