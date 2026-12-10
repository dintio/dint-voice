//! System audio ("what the other side says") as a session source.
//!
//! Contract used by the app: [`system_audio_source`] returns `None` where
//! system audio capture is not available; [`system_audio_status`] explains why
//! for the UI. The returned [`SessionSource`] reports [`Track::System`] and
//! delivers mono f32 at the requested sample rate.
//!
//! Backends:
//! - macOS 14.2+: Core Audio process tap (needs only the "System Audio
//!   Recording Only" permission, no screen recording, no restart).
//! - macOS 13–14.1: ScreenCaptureKit audio capture (needs the Screen & System
//!   Audio Recording permission).
//! - Windows: WASAPI loopback of the default output device via cpal.
//! - Linux: a PulseAudio/PipeWire "monitor" input device via cpal.
//!
//! Silence: WASAPI loopback (and possibly ScreenCaptureKit) delivers no
//! buffers at all while nothing is playing. That is not a failure, so
//! [`crate::TrackSpec::new`] gives [`dint_core::TrackKind::System`] tracks
//! [`crate::IdlePolicy::FillSilence`]: the session (which owns the clock)
//! writes silence up to the clock after 200 ms without buffers instead of
//! marking the track lost, so the system WAV keeps the wall-clock length and
//! stays aligned with the microphone WAV. Doing this in the session rather
//! than in each backend keeps the sample count tied to the same clock as all
//! other tracks (no second timer, no drift) and works for every backend.
//! Real failures still arrive as `DeviceLost`/`StreamError` events.
//!
//! The format conversion (interleaved/planar → mono, sample decoding,
//! resampling) lives in platform-independent helpers so it can be tested
//! without hardware.

// Helpers are shared across backends; each target uses a different subset.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

#[allow(unused_imports)]
use dint_core::Track;
#[allow(unused_imports)]
use dint_plugin::{AudioDevice, AudioSink, PluginError};

use crate::SessionSource;
use crate::dsp::{Resampler, downmix_into};
#[allow(unused_imports)]
use crate::source::{SourceEvent, SourceEventSink};

#[cfg(any(windows, target_os = "linux"))]
mod loopback;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod tap;

/// Source id of the system-audio track in recording manifests.
pub const SYSTEM_SOURCE_ID: &str = "io.dint.system-audio";

/// Id of the single device the system-audio source exposes.
pub const SYSTEM_DEVICE_ID: &str = "system";

/// Human-readable name of that device.
pub const SYSTEM_DEVICE_NAME: &str = "System audio";

/// Message shown when macOS has not granted the screen-recording permission.
pub const MACOS_PERMISSION_MESSAGE: &str = "System audio needs the screen recording permission. Allow Dint Voice \
     under System Settings > Privacy & Security > Screen & System Audio Recording, then restart the app.";

/// Whether system audio can be captured here, and why not.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "SystemAudioAvailability"))]
pub enum SystemAudioStatus {
    Available,
    /// Needs a permission the user has not granted yet.
    NeedsPermission {
        message: String,
    },
    Unsupported {
        message: String,
    },
}

impl SystemAudioStatus {
    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available)
    }
}

/// The platform's system-audio source, if any.
///
/// Returns a source whenever the platform has a backend, even if the
/// permission is still missing (opening it then fails with a clear error);
/// returns `None` where the status is [`SystemAudioStatus::Unsupported`].
pub fn system_audio_source() -> Option<Arc<dyn SessionSource>> {
    if matches!(system_audio_status(), SystemAudioStatus::Unsupported { .. }) {
        return None;
    }
    platform_source()
}

/// Availability for the UI.
pub fn system_audio_status() -> SystemAudioStatus {
    platform_status()
}

/// Ask the OS for the permission system-audio capture needs; call it from a
/// user action. Returns whether the permission is granted now.
///
/// - macOS 14.2+: the "System Audio Recording Only" prompt (process tap);
///   applies right away.
/// - macOS 13–14.1: `CGRequestScreenCaptureAccess` (Screen & System Audio
///   Recording prompt). A permission granted in System Settings only takes
///   effect after the app restarts.
/// - Other platforms: no permission is needed (`true`).
pub fn request_system_audio_permission() -> bool {
    #[cfg(target_os = "macos")]
    {
        if uses_process_tap(macos::macos_version()) {
            tap::request_permission()
        } else {
            macos::request_screen_capture()
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// Whether the screen-recording permission is granted (macOS; `true`
/// elsewhere). Separate from system audio on macOS 14.2+.
pub fn screen_recording_permitted() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::screen_capture_permitted()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// Ask for the screen-recording permission (macOS; shows the prompt once,
/// applies after a restart). Returns whether it is granted now.
pub fn request_screen_recording() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::request_screen_capture()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// Whether starting system audio would show a permission prompt first
/// (macOS 14.2+ when "System Audio Recording Only" was never asked). Ask
/// with [`request_system_audio_permission`] before recording, otherwise the
/// first seconds are silent while the prompt is open.
pub fn system_audio_needs_prompt() -> bool {
    #[cfg(target_os = "macos")]
    {
        uses_process_tap(macos::macos_version()) && tap::permission() == tap::TapPermission::NotAsked
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Whether a newly granted system-audio permission only applies after the
/// app restarts (macOS before 14.2, where ScreenCaptureKit is used).
pub fn system_audio_needs_restart() -> bool {
    #[cfg(target_os = "macos")]
    {
        !uses_process_tap(macos::macos_version())
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Process taps exist from macOS 14.2; unknown versions use them too, since
/// the app needs macOS 13+ anyway and older systems report their version.
pub(crate) fn uses_process_tap(version: Option<(u32, u32)>) -> bool {
    version_has_process_tap(version) && tap_available()
}

/// Version rule only (pure; tested).
pub(crate) fn version_has_process_tap(version: Option<(u32, u32)>) -> bool {
    version.is_none_or(|v| v >= (14, 2))
}

fn tap_available() -> bool {
    #[cfg(target_os = "macos")]
    {
        tap::available()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

#[cfg(target_os = "macos")]
fn platform_source() -> Option<Arc<dyn SessionSource>> {
    if uses_process_tap(macos::macos_version()) {
        Some(Arc::new(tap::TapSystemAudio))
    } else {
        Some(Arc::new(macos::SckSystemAudio))
    }
}

#[cfg(target_os = "macos")]
fn platform_status() -> SystemAudioStatus {
    let version = macos::macos_version();
    if uses_process_tap(version) {
        tap_status(tap::permission() != tap::TapPermission::Denied)
    } else {
        macos_status(version.map(|(major, _)| major), macos::screen_capture_permitted())
    }
}

/// Status of the process-tap backend (pure; tested). Only an explicit denial
/// blocks it: when the permission was not asked yet, the first tap shows
/// the prompt.
#[cfg(target_os = "macos")]
pub(crate) fn tap_status(allowed: bool) -> SystemAudioStatus {
    if allowed {
        SystemAudioStatus::Available
    } else {
        SystemAudioStatus::NeedsPermission { message: tap::TAP_PERMISSION_MESSAGE.into() }
    }
}

#[cfg(any(windows, target_os = "linux"))]
fn platform_source() -> Option<Arc<dyn SessionSource>> {
    Some(Arc::new(loopback::LoopbackSystemAudio))
}

#[cfg(any(windows, target_os = "linux"))]
fn platform_status() -> SystemAudioStatus {
    loopback::status()
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
fn platform_source() -> Option<Arc<dyn SessionSource>> {
    None
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
fn platform_status() -> SystemAudioStatus {
    SystemAudioStatus::Unsupported {
        message: "System audio capture is not available on this platform".into(),
    }
}

// ---------------------------------------------------------------------------
// Status mapping (pure)
// ---------------------------------------------------------------------------

/// macOS status from the OS major version (`None` = unknown) and whether the
/// screen-recording permission is granted.
pub(crate) fn macos_status(major: Option<u32>, permitted: bool) -> SystemAudioStatus {
    match major {
        Some(v) if v < 13 => SystemAudioStatus::Unsupported {
            message: format!(
                "System audio capture needs macOS 13 (Ventura) or later; this Mac runs macOS {v}"
            ),
        },
        _ if !permitted => SystemAudioStatus::NeedsPermission { message: MACOS_PERMISSION_MESSAGE.into() },
        _ => SystemAudioStatus::Available,
    }
}

/// Parse the major version out of a `kern.osproductversion` string ("14.5" → 14).
#[allow(dead_code)]
pub(crate) fn parse_major_version(version: &str) -> Option<u32> {
    parse_version(version).map(|(major, _)| major)
}

/// Parse `(major, minor)` out of a `kern.osproductversion` string ("14.2.1" → (14, 2)).
pub(crate) fn parse_version(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.trim().split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().map_or(Some(0), |m| m.parse().ok())?;
    Some((major, minor))
}

/// Linux status: available when a monitor source exists.
#[allow(dead_code)]
pub(crate) fn linux_status(monitor: Option<&str>) -> SystemAudioStatus {
    match monitor {
        Some(_) => SystemAudioStatus::Available,
        None => SystemAudioStatus::Unsupported {
            message:
                "No PulseAudio/PipeWire monitor source found. Install pipewire-pulse (or PulseAudio) and the \
                      ALSA pulse plugin so a \"Monitor of ...\" input device appears."
                    .into(),
        },
    }
}

/// Windows status: available when there is a default output device to loop back.
#[allow(dead_code)]
pub(crate) fn windows_status(has_output: bool) -> SystemAudioStatus {
    if has_output {
        SystemAudioStatus::Available
    } else {
        SystemAudioStatus::Unsupported {
            message: "No audio output device found to capture system audio from".into(),
        }
    }
}

/// Whether a cpal input device name looks like a PulseAudio/PipeWire monitor source.
#[allow(dead_code)]
pub(crate) fn is_monitor_name(name: &str) -> bool {
    name.to_ascii_lowercase().contains("monitor")
}

/// Which device id strings select the system-audio device.
#[allow(dead_code)]
pub(crate) fn accepts_device(device: Option<&str>) -> bool {
    match device {
        None => true,
        Some(d) => d.is_empty() || d == "default" || d == SYSTEM_DEVICE_ID || d == SYSTEM_DEVICE_NAME,
    }
}

#[allow(dead_code)]
pub(crate) fn system_device() -> AudioDevice {
    AudioDevice { id: SYSTEM_DEVICE_ID.into(), name: SYSTEM_DEVICE_NAME.into(), is_default: true }
}

// ---------------------------------------------------------------------------
// Format conversion (pure)
// ---------------------------------------------------------------------------

/// Sample encoding of a native buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SampleEncoding {
    F32,
    I16,
    I32,
}

impl SampleEncoding {
    /// From Core Audio style format info: float flag and bits per channel.
    pub(crate) fn from_format(is_float: bool, bits: u32) -> Option<Self> {
        match (is_float, bits) {
            (true, 32) => Some(Self::F32),
            (false, 16) => Some(Self::I16),
            (false, 32) => Some(Self::I32),
            _ => None,
        }
    }
}

/// Decode native-endian samples from raw bytes into f32, appending to `out`.
/// A trailing partial sample is ignored.
pub(crate) fn decode_into(bytes: &[u8], enc: SampleEncoding, out: &mut Vec<f32>) {
    match enc {
        SampleEncoding::F32 => out.extend(bytes.as_chunks::<4>().0.iter().map(|b| f32::from_ne_bytes(*b))),
        SampleEncoding::I16 => {
            out.extend(bytes.as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_ne_bytes(*b)) / 32_768.0));
        }
        SampleEncoding::I32 => out.extend(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| (f64::from(i32::from_ne_bytes(*b)) / 2_147_483_648.0) as f32),
        ),
    }
}

/// Average planar channels (one slice per channel) into mono, appending to `out`.
/// Uses the shortest plane's length.
pub(crate) fn planar_to_mono_into(planes: &[&[f32]], out: &mut Vec<f32>) {
    match planes {
        [] => {}
        [one] => out.extend_from_slice(one),
        _ => {
            let n = planes.iter().map(|p| p.len()).min().unwrap_or(0);
            let scale = 1.0 / planes.len() as f32;
            out.extend((0..n).map(|i| planes.iter().map(|p| p[i]).sum::<f32>() * scale));
        }
    }
}

/// Native-audio → mono f32 at the target rate, with state kept across
/// callbacks. Follows the native rate if it changes mid-stream.
pub(crate) struct MonoPipeline {
    target_rate: u32,
    resampler: Resampler,
    decoded: Vec<f32>,
    planes: Vec<Vec<f32>>,
    mono: Vec<f32>,
    out: Vec<f32>,
}

impl MonoPipeline {
    pub(crate) fn new(native_rate: u32, target_rate: u32) -> Self {
        Self {
            target_rate,
            resampler: Resampler::new(native_rate, target_rate),
            decoded: Vec::new(),
            planes: Vec::new(),
            mono: Vec::new(),
            out: Vec::new(),
        }
    }

    #[allow(dead_code)]
    pub(crate) fn native_rate(&self) -> u32 {
        self.resampler.input_rate()
    }

    /// Switch to a new native rate. Returns the old rate if it changed.
    pub(crate) fn set_native_rate(&mut self, rate: u32) -> Option<u32> {
        let old = self.resampler.input_rate();
        if rate == 0 || rate == old {
            return None;
        }
        self.resampler = Resampler::new(rate, self.target_rate);
        Some(old)
    }

    /// Interleaved f32 frames → resampled mono.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(crate) fn push_interleaved(&mut self, samples: &[f32], channels: usize) -> &[f32] {
        self.mono.clear();
        downmix_into(samples, channels.max(1), &mut self.mono);
        self.resample()
    }

    /// Interleaved raw bytes → resampled mono.
    pub(crate) fn push_interleaved_bytes(
        &mut self,
        bytes: &[u8],
        enc: SampleEncoding,
        channels: usize,
    ) -> &[f32] {
        let mut decoded = std::mem::take(&mut self.decoded);
        decoded.clear();
        decode_into(bytes, enc, &mut decoded);
        self.mono.clear();
        downmix_into(&decoded, channels.max(1), &mut self.mono);
        self.decoded = decoded;
        self.resample()
    }

    /// One raw buffer per channel (non-interleaved) → resampled mono.
    #[allow(dead_code)]
    pub(crate) fn push_planar_bytes(&mut self, planes: &[&[u8]], enc: SampleEncoding) -> &[f32] {
        let buffers: Vec<(&[u8], usize)> = planes.iter().map(|p| (*p, 1)).collect();
        self.push_buffers(&buffers, enc)
    }

    /// A Core Audio style buffer list → resampled mono. Each entry is the raw
    /// bytes of one buffer and the number of channels interleaved in it
    /// (1 for planar layouts). Every channel contributes equally when all
    /// buffers have the same channel count.
    pub(crate) fn push_buffers(&mut self, buffers: &[(&[u8], usize)], enc: SampleEncoding) -> &[f32] {
        if self.planes.len() < buffers.len() {
            self.planes.resize_with(buffers.len(), Vec::new);
        }
        let mut decoded = std::mem::take(&mut self.decoded);
        for (dst, &(bytes, channels)) in self.planes.iter_mut().zip(buffers) {
            dst.clear();
            if channels <= 1 {
                decode_into(bytes, enc, dst);
            } else {
                decoded.clear();
                decode_into(bytes, enc, &mut decoded);
                downmix_into(&decoded, channels, dst);
            }
        }
        self.decoded = decoded;
        let refs: Vec<&[f32]> = self.planes[..buffers.len()].iter().map(Vec::as_slice).collect();
        self.mono.clear();
        planar_to_mono_into(&refs, &mut self.mono);
        self.resample()
    }

    fn resample(&mut self) -> &[f32] {
        self.out.clear();
        self.resampler.process_into(&self.mono, &mut self.out);
        &self.out
    }
}

/// Wraps the audio sink so a panicking consumer never unwinds into the OS
/// audio thread; after a panic all further audio is dropped.
pub(crate) struct GuardedSink {
    sink: AudioSink,
    failed: bool,
}

impl GuardedSink {
    pub(crate) fn new(sink: AudioSink) -> Self {
        Self { sink, failed: false }
    }

    pub(crate) fn push(&mut self, samples: &[f32]) {
        if self.failed || samples.is_empty() {
            return;
        }
        if catch_unwind(AssertUnwindSafe(|| (self.sink)(samples))).is_err() {
            tracing::error!("system audio sink panicked; dropping further audio");
            self.failed = true;
        }
    }
}

/// Send a health event without letting a panicking handler unwind.
#[allow(dead_code)]
pub(crate) fn emit(events: &mut SourceEventSink, ev: SourceEvent) {
    let _ = catch_unwind(AssertUnwindSafe(|| events(ev)));
}

#[cfg(test)]
mod tests {
    use std::f32::consts::PI;
    use std::sync::Mutex;

    use super::*;
    use crate::dsp::rms_level;

    fn sine(rate: u32, freq: f32, secs: f32, amp: f32) -> Vec<f32> {
        (0..(rate as f32 * secs) as usize)
            .map(|i| amp * (2.0 * PI * freq * i as f32 / rate as f32).sin())
            .collect()
    }

    fn interleave(l: &[f32], r: &[f32]) -> Vec<f32> {
        l.iter().zip(r).flat_map(|(&a, &b)| [a, b]).collect()
    }

    fn f32_bytes(s: &[f32]) -> Vec<u8> {
        s.iter().flat_map(|v| v.to_ne_bytes()).collect()
    }

    #[test]
    fn status_mapping_macos() {
        assert_eq!(macos_status(Some(14), true), SystemAudioStatus::Available);
        assert_eq!(macos_status(None, true), SystemAudioStatus::Available);
        match macos_status(Some(14), false) {
            SystemAudioStatus::NeedsPermission { message } => {
                assert!(message.contains("Screen & System Audio Recording"));
                assert!(message.contains("Privacy & Security"));
            }
            other => panic!("unexpected {other:?}"),
        }
        match macos_status(Some(12), true) {
            SystemAudioStatus::Unsupported { message } => assert!(message.contains("macOS 13")),
            other => panic!("unexpected {other:?}"),
        }
        // Too old wins over missing permission.
        assert!(matches!(macos_status(Some(12), false), SystemAudioStatus::Unsupported { .. }));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn status_mapping_tap() {
        assert!(tap_status(true).is_available());
        match tap_status(false) {
            SystemAudioStatus::NeedsPermission { message } => {
                assert!(message.contains("System Audio Recording Only"), "{message}");
                assert!(!message.contains("restart"), "taps apply without a restart");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn status_mapping_linux_windows() {
        assert!(linux_status(Some("Monitor of Built-in Audio")).is_available());
        assert!(matches!(linux_status(None), SystemAudioStatus::Unsupported { .. }));
        assert!(windows_status(true).is_available());
        assert!(matches!(windows_status(false), SystemAudioStatus::Unsupported { .. }));
    }

    #[test]
    fn status_serializes_with_state_tag() {
        let json = serde_json::to_value(SystemAudioStatus::NeedsPermission { message: "x".into() }).unwrap();
        assert_eq!(json, serde_json::json!({"state": "needs_permission", "message": "x"}));
        let json = serde_json::to_value(SystemAudioStatus::Available).unwrap();
        assert_eq!(json, serde_json::json!({"state": "available"}));
    }

    #[test]
    fn version_parsing_and_names() {
        assert_eq!(parse_major_version("14.5"), Some(14));
        assert_eq!(parse_major_version("13.0.1\n"), Some(13));
        assert_eq!(parse_major_version("26"), Some(26));
        assert_eq!(parse_major_version(""), None);
        assert_eq!(parse_version("14.2.1"), Some((14, 2)));
        assert_eq!(parse_version("26"), Some((26, 0)));
        assert!(version_has_process_tap(Some((14, 2))));
        assert!(version_has_process_tap(Some((26, 0))));
        assert!(version_has_process_tap(None));
        assert!(!version_has_process_tap(Some((14, 1))));
        assert!(!version_has_process_tap(Some((13, 6))));
        assert!(!uses_process_tap(Some((13, 6))));
        assert!(is_monitor_name("Monitor of Built-in Audio Analog Stereo"));
        assert!(is_monitor_name("alsa_output.pci.analog-stereo.monitor"));
        assert!(!is_monitor_name("Built-in Microphone"));
        assert!(accepts_device(None));
        assert!(accepts_device(Some("system")));
        assert!(accepts_device(Some("default")));
        assert!(accepts_device(Some("System audio")));
        assert!(!accepts_device(Some("usb-mic")));
        let d = system_device();
        assert_eq!((d.id.as_str(), d.name.as_str(), d.is_default), ("system", "System audio", true));
    }

    #[test]
    fn encoding_from_format() {
        assert_eq!(SampleEncoding::from_format(true, 32), Some(SampleEncoding::F32));
        assert_eq!(SampleEncoding::from_format(false, 16), Some(SampleEncoding::I16));
        assert_eq!(SampleEncoding::from_format(false, 32), Some(SampleEncoding::I32));
        assert_eq!(SampleEncoding::from_format(true, 64), None);
        assert_eq!(SampleEncoding::from_format(false, 24), None);
    }

    #[test]
    fn decode_samples() {
        let mut out = Vec::new();
        decode_into(&f32_bytes(&[0.5, -0.25]), SampleEncoding::F32, &mut out);
        assert_eq!(out, vec![0.5, -0.25]);
        out.clear();
        let i16s: Vec<u8> = [16_384i16, -32_768, 0].iter().flat_map(|v| v.to_ne_bytes()).collect();
        decode_into(&i16s, SampleEncoding::I16, &mut out);
        assert_eq!(out, vec![0.5, -1.0, 0.0]);
        out.clear();
        let i32s: Vec<u8> = [i32::MIN, 1 << 30].iter().flat_map(|v| v.to_ne_bytes()).collect();
        decode_into(&i32s, SampleEncoding::I32, &mut out);
        assert_eq!(out, vec![-1.0, 0.5]);
        out.clear();
        // Trailing partial sample is ignored.
        decode_into(&[0, 0, 0, 0, 1, 2], SampleEncoding::F32, &mut out);
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn planar_to_mono_averages_channels() {
        let mut out = Vec::new();
        planar_to_mono_into(&[&[1.0, 0.0, 0.5], &[0.0, 1.0, -0.5]], &mut out);
        assert_eq!(out, vec![0.5, 0.5, 0.0]);
        out.clear();
        planar_to_mono_into(&[&[0.1, 0.2]], &mut out);
        assert_eq!(out, vec![0.1, 0.2]);
        out.clear();
        // Uneven planes: shortest wins.
        planar_to_mono_into(&[&[1.0, 1.0, 1.0], &[1.0]], &mut out);
        assert_eq!(out, vec![1.0]);
        out.clear();
        planar_to_mono_into(&[], &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn interleaved_and_planar_agree() {
        let l = sine(48_000, 440.0, 0.1, 0.5);
        let r = sine(48_000, 660.0, 0.1, 0.3);
        let mut a = MonoPipeline::new(48_000, 48_000);
        let inter =
            a.push_interleaved_bytes(&f32_bytes(&interleave(&l, &r)), SampleEncoding::F32, 2).to_vec();
        let mut b = MonoPipeline::new(48_000, 48_000);
        let planar = b.push_planar_bytes(&[&f32_bytes(&l), &f32_bytes(&r)], SampleEncoding::F32).to_vec();
        assert_eq!(inter.len(), l.len());
        assert_eq!(inter, planar);
        for i in 0..l.len() {
            assert!((inter[i] - (l[i] + r[i]) / 2.0).abs() < 1e-6);
        }
        let mut c = MonoPipeline::new(48_000, 48_000);
        assert_eq!(c.push_interleaved(&interleave(&l, &r), 2), inter.as_slice());
    }

    #[test]
    fn resamples_48k_stereo_to_16k_mono_in_chunks() {
        let l = sine(48_000, 440.0, 1.0, 0.5);
        let r = l.clone();
        let bytes_l = f32_bytes(&l);
        let bytes_r = f32_bytes(&r);
        let mut p = MonoPipeline::new(48_000, 16_000);
        let mut got = Vec::new();
        // SCK delivers ~1024-frame buffers.
        for (cl, cr) in bytes_l.chunks(1024 * 4).zip(bytes_r.chunks(1024 * 4)) {
            got.extend_from_slice(p.push_planar_bytes(&[cl, cr], SampleEncoding::F32));
        }
        assert!((got.len() as i64 - 16_000).abs() <= 2, "len {}", got.len());
        // Tone level preserved (sine rms = amp / sqrt 2).
        let rms = rms_level(&got[200..15_800]);
        assert!((rms - 0.5 / 2f32.sqrt()).abs() < 0.02, "rms {rms}");
    }

    #[test]
    fn buffer_list_with_interleaved_buffers() {
        // Two stereo buffers (4 channels total) → mean of all four.
        let a = f32_bytes(&[1.0, 0.0, 1.0, 0.0]);
        let b = f32_bytes(&[0.0, 0.0, 1.0, 1.0]);
        let mut p = MonoPipeline::new(48_000, 48_000);
        assert_eq!(p.push_buffers(&[(&a, 2), (&b, 2)], SampleEncoding::F32), &[0.25, 0.75]);
        assert!(p.push_buffers(&[], SampleEncoding::F32).is_empty());
    }

    #[test]
    fn opposite_phase_stereo_cancels() {
        let l = sine(48_000, 1000.0, 0.05, 0.8);
        let r: Vec<f32> = l.iter().map(|v| -v).collect();
        let mut p = MonoPipeline::new(48_000, 48_000);
        let out = p.push_interleaved(&interleave(&l, &r), 2);
        assert!(rms_level(out) < 1e-6);
    }

    #[test]
    fn follows_native_rate_change() {
        let mut p = MonoPipeline::new(48_000, 16_000);
        assert_eq!(p.set_native_rate(48_000), None);
        assert_eq!(p.set_native_rate(0), None);
        assert_eq!(p.set_native_rate(44_100), Some(48_000));
        assert_eq!(p.native_rate(), 44_100);
        let out = p.push_interleaved(&vec![0.1; 44_100], 1).len();
        assert!((out as i64 - 16_000).abs() <= 2);
    }

    #[test]
    fn guarded_sink_survives_panic() {
        let calls = Arc::new(Mutex::new(0));
        let c = calls.clone();
        let mut s = GuardedSink::new(Box::new(move |_| {
            *c.lock().unwrap() += 1;
            panic!("boom");
        }));
        s.push(&[0.0]);
        s.push(&[0.0]);
        s.push(&[]);
        assert_eq!(*calls.lock().unwrap(), 1);
        let mut events: SourceEventSink = Box::new(|_| panic!("boom"));
        emit(&mut events, SourceEvent::Recovered);
    }

    #[test]
    fn source_matches_status() {
        let status = system_audio_status();
        let source = system_audio_source();
        assert_eq!(source.is_some(), !matches!(status, SystemAudioStatus::Unsupported { .. }));
        if let Some(s) = source {
            assert_eq!(s.track(), Track::System);
            let devices = s.devices().unwrap();
            assert!(devices.iter().any(|d| d.is_default));
        }
    }
}
