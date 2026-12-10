//! Microphone capture and reliable recording for Dint Voice.
//!
//! [`Microphone`] registers a cpal-backed [`AudioSource`] (`"default"`,
//! [`Track::Microphone`]). Audio is taken in the device's native format,
//! downmixed to mono and resampled to the rate the host asks for.
//! [`FakeMicrophone`] is a hardware-free source for tests.
//!
//! The reliability layer (docs/plan/07-video-reliability.md):
//! - [`RecordingSession`]: multi-track recording over one shared clock, with
//!   pause/resume, gaps, device switching, level warnings, disk guard,
//!   recording lock and a `session.json` sidecar.
//! - [`WavTrackWriter`] / [`WavWriter`]: incremental WAV with periodic header
//!   flush; [`repair_wav`] and [`recover_session`] for crash recovery.
//! - [`DeviceWatcher`], [`LevelMonitor`], [`DiskGuard`], [`RecordingLock`].
//! - [`testing`]: scripted sources and fault injection (ENOSPC, hangs, unplugs).

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use dint_core::Track;
use dint_plugin::{
    AudioChunk, AudioDevice, AudioSink, AudioSource, AudioStream, Permission, Plugin, PluginError,
    PluginManifest, Registrar, Result,
};

mod disk;
mod dsp;
mod error;
mod level;
mod lock;
mod manifest;
mod mic;
mod session;
mod source;
pub mod system;
pub mod testing;
mod watcher;
mod wav;

pub use disk::{DiskGuard, DiskGuardConfig, DiskStatus, FreeSpaceFn, Preflight, system_free_space};
pub use dsp::{Resampler, downmix, resample, rms_level};
pub use error::{CaptureError, CaptureResult, is_disk_full};
pub use level::{LevelConfig, LevelMonitor, LevelReading, LevelWarning, to_dbfs};
pub use lock::{LockHolder, RecordingLock};
pub use manifest::{
    MANIFEST_VERSION, ManifestTrack, RecoveryReport, SessionManifest, TrackEvent, TrackRecovery, TrackStatus,
    find_manifests, recover_session,
};
pub use mic::CpalMicrophone;
pub use session::{
    AfterWake, FinishedRecording, IdlePolicy, PowerEvent, RecordingSession, SessionAbort, SessionConfig,
    SessionNotice, SharedSession, Ticker, TrackSpec, spawn_ticker,
};
pub use source::{OpenedSource, PlainSource, SessionSource, SourceEvent, SourceEventSink, choose_device};
pub use system::{
    SYSTEM_SOURCE_ID, SystemAudioStatus, request_screen_recording, request_system_audio_permission,
    screen_recording_permitted, system_audio_needs_prompt, system_audio_needs_restart, system_audio_source,
    system_audio_status,
};
pub use watcher::{DeviceChange, DeviceWatcher};
pub use wav::{
    AudioTrackWriter, FileFactory, FinishedTrack, FlushPolicy, MediaFile, RepairedWav, TrackWriter,
    WAV_HEADER_LEN, WavFormat, WavTrackWriter, WavWriter, part_path, real_files, repair_wav,
};

pub const PLUGIN_ID: &str = "io.dint.microphone";

/// Built-in plugin that registers the system microphone as audio source `"default"`.
pub struct Microphone {
    manifest: PluginManifest,
}

impl Default for Microphone {
    fn default() -> Self {
        Self { manifest: PluginManifest::builtin(PLUGIN_ID, "Microphone", &[Permission::Microphone]) }
    }
}

impl Plugin for Microphone {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }
    fn register(&self, r: &mut Registrar<'_>) -> Result<()> {
        r.audio_source("default", Arc::new(CpalMicrophone))
    }
}

/// Write mono audio as a 32-bit float WAV file.
pub fn write_wav(path: &Path, audio: &AudioChunk) -> std::io::Result<()> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: audio.sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).map_err(hound_err)?;
    for &s in &audio.samples {
        writer.write_sample(s).map_err(hound_err)?;
    }
    writer.finalize().map_err(hound_err)
}

fn hound_err(e: hound::Error) -> std::io::Error {
    match e {
        hound::Error::IoError(e) => e,
        other => std::io::Error::other(other),
    }
}

/// Test source: plays back fixed samples instead of a real microphone.
///
/// On [`AudioSource::open`] the samples are resampled to the requested rate
/// and fed to the sink in 10 ms chunks from a background thread, as fast as
/// the sink accepts them. [`AudioStream::stop`] joins that thread.
#[derive(Debug, Clone)]
pub struct FakeMicrophone {
    samples: Vec<f32>,
    sample_rate: u32,
}

impl FakeMicrophone {
    pub const DEVICE_ID: &str = "fake";

    pub fn new(samples: Vec<f32>, sample_rate: u32) -> Self {
        Self { samples, sample_rate }
    }

    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
}

impl From<AudioChunk> for FakeMicrophone {
    fn from(c: AudioChunk) -> Self {
        Self::new(c.samples, c.sample_rate)
    }
}

impl AudioSource for FakeMicrophone {
    fn name(&self) -> &str {
        "Fake microphone"
    }

    fn track(&self) -> Track {
        Track::Microphone
    }

    fn devices(&self) -> Result<Vec<AudioDevice>> {
        Ok(vec![AudioDevice { id: Self::DEVICE_ID.into(), name: "Fake microphone".into(), is_default: true }])
    }

    fn open(
        &self,
        device: Option<&str>,
        sample_rate: u32,
        mut sink: AudioSink,
    ) -> Result<Box<dyn AudioStream>> {
        if let Some(d) = device
            && d != Self::DEVICE_ID
        {
            return Err(PluginError::Failed(format!("unknown audio device: {d}")));
        }
        if sample_rate == 0 {
            return Err(PluginError::Failed("sample rate must be > 0".into()));
        }
        let audio = resample(&self.samples, self.sample_rate, sample_rate);
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let chunk = (sample_rate as usize / 100).max(1);
        let thread = std::thread::Builder::new()
            .name("dint-fake-mic".into())
            .spawn(move || {
                for c in audio.chunks(chunk) {
                    if flag.load(Ordering::Relaxed) {
                        break;
                    }
                    sink(c);
                }
            })
            .map_err(PluginError::Io)?;
        Ok(Box::new(FakeStream { stop, thread: Some(thread) }))
    }
}

struct FakeStream {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl FakeStream {
    fn shutdown(&mut self) -> Result<()> {
        self.stop.store(true, Ordering::Relaxed);
        match self.thread.take() {
            Some(t) => t.join().map_err(|_| PluginError::Failed("fake microphone sink panicked".into())),
            None => Ok(()),
        }
    }
}

impl AudioStream for FakeStream {
    fn stop(mut self: Box<Self>) -> Result<()> {
        self.shutdown()
    }
}

impl Drop for FakeStream {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use dint_plugin::Registry;

    use super::*;

    fn collect(source: &dyn AudioSource, rate: u32) -> (Vec<f32>, Vec<usize>) {
        let got = Arc::new(Mutex::new((Vec::new(), Vec::new())));
        let g = got.clone();
        let stream = source
            .open(
                None,
                rate,
                Box::new(move |s: &[f32]| {
                    let mut g = g.lock().unwrap();
                    g.0.extend_from_slice(s);
                    g.1.push(s.len());
                }),
            )
            .unwrap();
        // Fake streams finish on their own; stop() joins the feeder thread.
        std::thread::sleep(std::time::Duration::from_millis(50));
        stream.stop().unwrap();
        Arc::try_unwrap(got).unwrap().into_inner().unwrap()
    }

    #[test]
    fn plugin_registers_default_source() {
        let mut registry = Registry::new();
        registry.load(Arc::new(Microphone::default())).unwrap();
        let info: Vec<_> = registry.plugins().collect();
        assert_eq!(info.len(), 1);
        assert_eq!(info[0].manifest.id, PLUGIN_ID);
        assert_eq!(info[0].capabilities, vec!["audio-source"]);
        let sources = registry.audio_sources();
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].0, format!("{PLUGIN_ID}/default"));
        assert_eq!(sources[0].1.track(), Track::Microphone);
    }

    #[test]
    fn fake_feeds_all_samples_in_chunks() {
        let samples: Vec<f32> = (0..16_000).map(|i| (i as f32 / 16_000.0) - 0.5).collect();
        let fake = FakeMicrophone::new(samples.clone(), 16_000);
        let (got, chunks) = collect(&fake, 16_000);
        assert_eq!(got, samples);
        assert_eq!(chunks.len(), 100);
        assert!(chunks.iter().all(|&n| n == 160));
    }

    #[test]
    fn fake_resamples_to_requested_rate() {
        let fake = FakeMicrophone::new(vec![0.25; 48_000], 48_000);
        let (got, _) = collect(&fake, 16_000);
        assert!((got.len() as i64 - 16_000).abs() <= 2);
        // Away from the filter's start-up transient the DC level is preserved.
        assert!(got[100..15_900].iter().all(|s| (s - 0.25).abs() < 1e-3));
    }

    #[test]
    fn fake_rejects_unknown_device_and_lists_one() {
        let fake = FakeMicrophone::new(vec![], 16_000);
        assert!(fake.open(Some("nope"), 16_000, Box::new(|_| {})).is_err());
        let devices = fake.devices().unwrap();
        assert_eq!(devices.len(), 1);
        assert!(devices[0].is_default);
        fake.open(Some(FakeMicrophone::DEVICE_ID), 16_000, Box::new(|_| {})).unwrap().stop().unwrap();
    }

    #[test]
    fn fake_stop_interrupts_slow_sink() {
        let fake = FakeMicrophone::new(vec![0.0; 16_000], 16_000);
        let calls = Arc::new(Mutex::new(0usize));
        let c = calls.clone();
        let stream = fake
            .open(
                None,
                16_000,
                Box::new(move |_| {
                    *c.lock().unwrap() += 1;
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }),
            )
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        stream.stop().unwrap();
        assert!(*calls.lock().unwrap() < 100);
    }

    #[test]
    fn wav_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.wav");
        let audio = AudioChunk { sample_rate: 16_000, samples: vec![0.0, 0.5, -0.5, 1.0, -1.0, 0.123] };
        write_wav(&path, &audio).unwrap();
        let mut reader = hound::WavReader::open(&path).unwrap();
        let spec = reader.spec();
        assert_eq!(spec.channels, 1);
        assert_eq!(spec.sample_rate, 16_000);
        let back: Vec<f32> = reader.samples::<f32>().map(|s| s.unwrap()).collect();
        assert_eq!(back, audio.samples);
    }

    #[test]
    fn wav_write_to_missing_dir_is_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let audio = AudioChunk { sample_rate: 16_000, samples: vec![0.0] };
        let err = write_wav(&dir.path().join("missing/a.wav"), &audio).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    }

    /// Records one second from the real default microphone. Run with
    /// `cargo test -p dint-capture -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a real microphone"]
    fn record_one_second_from_real_mic() {
        let mic = CpalMicrophone;
        println!("devices: {:#?}", AudioSource::devices(&mic).unwrap());
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        let stream = AudioSource::open(
            &mic,
            None,
            16_000,
            Box::new(move |s: &[f32]| g.lock().unwrap().extend_from_slice(s)),
        )
        .unwrap();
        std::thread::sleep(std::time::Duration::from_secs(1));
        stream.stop().unwrap();
        let samples = std::mem::take(&mut *got.lock().unwrap());
        println!("captured {} samples, rms {}", samples.len(), rms_level(&samples));
        assert!(samples.len() > 12_000, "got {}", samples.len());
        let path = std::env::temp_dir().join("dint-capture-test.wav");
        write_wav(&path, &AudioChunk { sample_rate: 16_000, samples }).unwrap();
        println!("wrote {}", path.display());
    }
}
