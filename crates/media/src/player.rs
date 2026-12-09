//! Audio playback: a [`Player`] state machine over a swappable
//! [`AudioOutput`]. [`FakeOutput`] (always available) advances on a manual
//! clock for tests; `RodioOutput` (feature **`playback`**) plays on the
//! default device via `rodio` without its decoders: we decode WAV/Opus
//! ourselves and feed PCM (06-voice).

use std::path::Path;
use std::sync::Arc;

use crate::codec::{AudioCodec, WavCodec};
use crate::edit::EditList;
use crate::error::{MediaError, Result};
use crate::wav::{AudioBuf, ms_to_samples, samples_to_ms};

/// Where decoded PCM goes.
pub trait AudioOutput {
    /// Replace the current source (stopped, at position 0).
    fn load(&mut self, audio: Arc<AudioBuf>) -> Result<()>;
    fn play(&mut self);
    fn pause(&mut self);
    /// Stop and rewind to 0.
    fn stop(&mut self);
    fn seek(&mut self, ms: u64) -> Result<()>;
    fn position_ms(&self) -> u64;
    /// The source played to its end.
    fn is_finished(&self) -> bool;
    fn set_volume(&mut self, volume: f32);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerState {
    Empty,
    Stopped,
    Playing,
    Paused,
}

/// Playback controller.
pub struct Player<O: AudioOutput> {
    output: O,
    state: PlayerState,
    duration_ms: u64,
    volume: f32,
}

impl<O: AudioOutput> Player<O> {
    pub fn new(output: O) -> Self {
        Self { output, state: PlayerState::Empty, duration_ms: 0, volume: 1.0 }
    }

    pub fn output(&self) -> &O {
        &self.output
    }

    pub fn output_mut(&mut self) -> &mut O {
        &mut self.output
    }

    /// Load PCM (stops any current playback).
    pub fn load(&mut self, audio: AudioBuf) -> Result<()> {
        if audio.sample_rate == 0 {
            return Err(MediaError::InvalidData("sample rate 0".into()));
        }
        self.duration_ms = audio.duration_ms();
        self.output.stop();
        self.output.load(Arc::new(audio))?;
        self.output.set_volume(self.volume);
        self.state = PlayerState::Stopped;
        Ok(())
    }

    /// Load a file with `codec`, optionally through an edit list.
    pub fn load_file(&mut self, path: &Path, codec: &dyn AudioCodec, edits: Option<&EditList>) -> Result<()> {
        let audio = codec.decode(path)?;
        let audio = match edits {
            Some(e) if !e.is_identity() => e.apply(&audio),
            _ => audio,
        };
        self.load(audio)
    }

    /// Load a WAV file.
    pub fn load_wav(&mut self, path: &Path) -> Result<()> {
        self.load_file(path, &WavCodec, None)
    }

    pub fn play(&mut self) -> Result<()> {
        match self.state {
            PlayerState::Empty => Err(MediaError::Playback("nothing loaded".into())),
            _ => {
                if self.output.is_finished() || self.position_ms() >= self.duration_ms {
                    self.output.seek(0)?;
                }
                self.output.play();
                self.state = PlayerState::Playing;
                Ok(())
            }
        }
    }

    pub fn pause(&mut self) {
        if self.state == PlayerState::Playing {
            self.output.pause();
            self.state = PlayerState::Paused;
        }
    }

    pub fn toggle(&mut self) -> Result<()> {
        if self.state() == PlayerState::Playing {
            self.pause();
            Ok(())
        } else {
            self.play()
        }
    }

    pub fn stop(&mut self) {
        if self.state != PlayerState::Empty {
            self.output.stop();
            self.state = PlayerState::Stopped;
        }
    }

    /// Seek (clamped to the duration). Keeps the play/pause state.
    pub fn seek(&mut self, ms: u64) -> Result<()> {
        if self.state == PlayerState::Empty {
            return Err(MediaError::Playback("nothing loaded".into()));
        }
        self.output.seek(ms.min(self.duration_ms))?;
        if self.state == PlayerState::Stopped {
            self.state = PlayerState::Paused;
        }
        Ok(())
    }

    pub fn position_ms(&self) -> u64 {
        if self.state == PlayerState::Empty { 0 } else { self.output.position_ms().min(self.duration_ms) }
    }

    pub fn duration_ms(&self) -> u64 {
        self.duration_ms
    }

    /// Current state; a finished source reports `Stopped`.
    pub fn state(&self) -> PlayerState {
        if self.state == PlayerState::Playing && self.output.is_finished() {
            PlayerState::Stopped
        } else {
            self.state
        }
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 2.0);
        self.output.set_volume(self.volume);
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }
}

/// Test output: position only moves via [`FakeOutput::advance`]; records
/// what would have been played.
#[derive(Debug, Default)]
pub struct FakeOutput {
    audio: Option<Arc<AudioBuf>>,
    pos: u64,
    playing: bool,
    volume: f32,
    /// Samples "sent to the device" (after volume).
    pub played: Vec<f32>,
}

impl FakeOutput {
    pub fn new() -> Self {
        Self { volume: 1.0, ..Default::default() }
    }

    /// Simulate `ms` of wall-clock time.
    pub fn advance(&mut self, ms: u64) {
        let Some(a) = &self.audio else { return };
        if !self.playing {
            return;
        }
        let n = ms_to_samples(ms, a.sample_rate);
        let end = (self.pos + n).min(a.len() as u64);
        self.played.extend(a.samples[self.pos as usize..end as usize].iter().map(|s| s * self.volume));
        self.pos = end;
        if end == a.len() as u64 {
            self.playing = false;
        }
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }
}

impl AudioOutput for FakeOutput {
    fn load(&mut self, audio: Arc<AudioBuf>) -> Result<()> {
        self.audio = Some(audio);
        self.pos = 0;
        self.playing = false;
        self.played.clear();
        Ok(())
    }
    fn play(&mut self) {
        self.playing = self.audio.is_some();
    }
    fn pause(&mut self) {
        self.playing = false;
    }
    fn stop(&mut self) {
        self.playing = false;
        self.pos = 0;
    }
    fn seek(&mut self, ms: u64) -> Result<()> {
        let a = self.audio.as_ref().ok_or_else(|| MediaError::Playback("nothing loaded".into()))?;
        self.pos = ms_to_samples(ms, a.sample_rate).min(a.len() as u64);
        Ok(())
    }
    fn position_ms(&self) -> u64 {
        self.audio.as_ref().map_or(0, |a| samples_to_ms(self.pos, a.sample_rate))
    }
    fn is_finished(&self) -> bool {
        self.audio.as_ref().is_some_and(|a| self.pos >= a.len() as u64 && !a.is_empty())
    }
    fn set_volume(&mut self, volume: f32) {
        self.volume = volume;
    }
}

#[cfg(feature = "playback")]
pub use rodio_impl::RodioOutput;

#[cfg(feature = "playback")]
mod rodio_impl {
    use std::num::NonZero;
    use std::sync::Arc;

    use super::AudioOutput;
    use crate::error::{MediaError, Result};
    use crate::wav::{AudioBuf, ms_to_samples, samples_to_ms};

    /// Plays on the default output device. Not `Send` (the device stream is
    /// tied to its thread on some platforms): keep it on a dedicated thread.
    ///
    /// Seeking re-queues the buffer from the target sample instead of using
    /// rodio's `try_seek`, which blocks until the audio thread answers (and
    /// hangs forever when the device is not pulling samples).
    pub struct RodioOutput {
        // Keeps the device open; must outlive `player`.
        sink: rodio::MixerDeviceSink,
        player: rodio::Player,
        audio: Option<Arc<AudioBuf>>,
        /// Start of the queued slice, in ms of the loaded audio.
        base_ms: u64,
        volume: f32,
    }

    impl RodioOutput {
        pub fn open_default() -> Result<Self> {
            let mut sink = rodio::DeviceSinkBuilder::open_default_sink()
                .map_err(|e| MediaError::Playback(e.to_string()))?;
            sink.log_on_drop(false);
            let player = rodio::Player::connect_new(sink.mixer());
            player.pause();
            Ok(Self { sink, player, audio: None, base_ms: 0, volume: 1.0 })
        }

        /// Replace the queue with a fresh rodio player starting at `from_ms`
        /// (rodio's `clear` blocks until the current sound ends).
        fn enqueue(&mut self, from_ms: u64, playing: bool) -> Result<()> {
            let a = self.audio.as_ref().ok_or_else(|| MediaError::Playback("nothing loaded".into()))?;
            let rate =
                NonZero::new(a.sample_rate).ok_or_else(|| MediaError::Playback("sample rate 0".into()))?;
            let start = (ms_to_samples(from_ms, a.sample_rate) as usize).min(a.len());
            let player = rodio::Player::connect_new(self.sink.mixer());
            player.pause();
            player.set_volume(self.volume);
            if start < a.len() {
                let src =
                    rodio::buffer::SamplesBuffer::new(NonZero::<u16>::MIN, rate, a.samples[start..].to_vec());
                player.append(src);
            }
            if playing {
                player.play();
            }
            self.base_ms = samples_to_ms(start as u64, a.sample_rate);
            let old = std::mem::replace(&mut self.player, player);
            old.stop();
            Ok(())
        }
    }

    impl AudioOutput for RodioOutput {
        fn load(&mut self, audio: Arc<AudioBuf>) -> Result<()> {
            self.audio = Some(audio);
            self.enqueue(0, false)
        }
        fn play(&mut self) {
            if self.player.empty() && self.audio.is_some() {
                let _ = self.enqueue(0, true);
            }
            self.player.play();
        }
        fn pause(&mut self) {
            self.player.pause();
        }
        fn stop(&mut self) {
            if self.audio.is_some() {
                let _ = self.enqueue(0, false);
            } else {
                self.player.pause();
            }
        }
        fn seek(&mut self, ms: u64) -> Result<()> {
            let playing = !self.player.is_paused() && !self.player.empty();
            self.enqueue(ms, playing)
        }
        fn position_ms(&self) -> u64 {
            let Some(a) = &self.audio else { return 0 };
            if self.player.empty() {
                return a.duration_ms();
            }
            (self.base_ms + self.player.get_pos().as_millis() as u64).min(a.duration_ms())
        }
        fn is_finished(&self) -> bool {
            self.audio.is_some() && self.player.empty()
        }
        fn set_volume(&mut self, volume: f32) {
            self.volume = volume;
            self.player.set_volume(volume);
        }
    }

    impl Drop for RodioOutput {
        fn drop(&mut self) {
            self.player.stop();
            let _ = &self.sink;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal;
    use crate::wav::{SampleFormat, write_wav};

    fn player() -> Player<FakeOutput> {
        let mut p = Player::new(FakeOutput::new());
        p.load(signal::sine(440.0, 0.5, 16_000, 2000)).unwrap();
        p
    }

    #[test]
    fn empty_player_rejects_play() {
        let mut p = Player::new(FakeOutput::new());
        assert_eq!(p.state(), PlayerState::Empty);
        assert!(p.play().is_err());
        assert!(p.seek(10).is_err());
        assert_eq!(p.position_ms(), 0);
    }

    #[test]
    fn play_pause_position() {
        let mut p = player();
        assert_eq!((p.state(), p.duration_ms()), (PlayerState::Stopped, 2000));
        p.play().unwrap();
        p.output_mut().advance(500);
        assert_eq!(p.position_ms(), 500);
        p.pause();
        p.output_mut().advance(500);
        assert_eq!((p.state(), p.position_ms()), (PlayerState::Paused, 500));
        p.toggle().unwrap();
        assert_eq!(p.state(), PlayerState::Playing);
        p.output_mut().advance(250);
        assert_eq!(p.position_ms(), 750);
        assert_eq!(p.output().played.len(), 12_000);
    }

    #[test]
    fn seek_and_stop() {
        let mut p = player();
        p.seek(1500).unwrap();
        assert_eq!((p.state(), p.position_ms()), (PlayerState::Paused, 1500));
        p.seek(99_999).unwrap();
        assert_eq!(p.position_ms(), 2000);
        p.play().unwrap(); // at end → restarts from 0
        assert_eq!(p.position_ms(), 0);
        p.output_mut().advance(300);
        p.stop();
        assert_eq!((p.state(), p.position_ms()), (PlayerState::Stopped, 0));
    }

    #[test]
    fn plays_to_end() {
        let mut p = player();
        p.play().unwrap();
        p.output_mut().advance(5000);
        assert_eq!(p.state(), PlayerState::Stopped);
        assert_eq!(p.position_ms(), 2000);
        assert_eq!(p.output().played.len(), 32_000);
    }

    #[test]
    fn volume_applies() {
        let mut p = player();
        p.set_volume(0.5);
        p.play().unwrap();
        p.output_mut().advance(100);
        let peak = p.output().played.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!((peak - 0.25).abs() < 0.01);
        p.set_volume(9.0);
        assert_eq!(p.volume(), 2.0);
    }

    #[test]
    fn load_file_with_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.wav");
        write_wav(&path, &signal::sine(300.0, 0.5, 16_000, 3000), SampleFormat::Int16).unwrap();
        let mut p = Player::new(FakeOutput::new());
        p.load_wav(&path).unwrap();
        assert_eq!(p.duration_ms(), 3000);
        p.load_file(&path, &WavCodec, Some(&EditList::new().cut(1000, 2000))).unwrap();
        assert_eq!(p.duration_ms(), 2000);
    }

    /// Needs an audio device; run manually: `cargo test -p dint-media --features playback -- --ignored`.
    #[cfg(feature = "playback")]
    #[test]
    #[ignore]
    fn rodio_smoke() {
        let mut p = Player::new(RodioOutput::open_default().unwrap());
        p.load(signal::sine(440.0, 0.2, 48_000, 600)).unwrap();
        p.play().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        // Position only advances when the device actually pulls samples
        // (not in headless/sandboxed sessions), so it is only printed.
        println!("position after 200 ms: {} ms", p.position_ms());
        p.seek(100).unwrap();
        assert!(p.position_ms() >= 100);
        p.pause();
        p.stop();
    }
}
