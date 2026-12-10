//! macOS system audio via ScreenCaptureKit (macOS 13+).
//!
//! An `SCStream` on the main display with `captures_audio = true` and a
//! minimal 2x2 / 1 fps video configuration. Audio arrives as `CMSampleBuffer`s
//! (usually float32, 48 kHz, 2 channels, non-interleaved) on SCK's queue; each
//! buffer is converted to mono, resampled and pushed into the sink. Audio of
//! this process is excluded so playback in Dint Voice is not recorded.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::{Arc, Mutex};

use dint_core::Track;
use dint_plugin::{AudioDevice, AudioSink, AudioStream, PluginError, Result};
use screencapturekit::prelude::*;

use super::{
    GuardedSink, MACOS_PERMISSION_MESSAGE, MonoPipeline, SYSTEM_DEVICE_NAME, SampleEncoding, accepts_device,
    parse_version, system_device,
};
use crate::source::{OpenedSource, SessionSource, SourceEvent, SourceEventSink};

/// Native rate requested from ScreenCaptureKit.
const NATIVE_RATE: u32 = 48_000;
/// Channels requested from ScreenCaptureKit.
const NATIVE_CHANNELS: i32 = 2;
/// `kAudioFormatFlagIsNonInterleaved`.
const NON_INTERLEAVED: u32 = 1 << 5;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

unsafe extern "C" {
    fn sysctlbyname(
        name: *const c_char,
        oldp: *mut c_void,
        oldlenp: *mut usize,
        newp: *mut c_void,
        newlen: usize,
    ) -> c_int;
}

/// Whether the Screen & System Audio Recording permission is granted (no prompt).
pub(crate) fn screen_capture_permitted() -> bool {
    // SAFETY: plain CoreGraphics query without arguments.
    unsafe { CGPreflightScreenCaptureAccess() }
}

/// Ask for the Screen & System Audio Recording permission. Shows the TCC
/// prompt (and adds the app to the Privacy list) the first time; later calls
/// return the current answer without a prompt. macOS only reports a newly
/// granted permission to the process after a restart.
pub(crate) fn request_screen_capture() -> bool {
    // SAFETY: plain CoreGraphics call without arguments.
    unsafe { CGRequestScreenCaptureAccess() }
}

/// Major macOS version from `kern.osproductversion`, `None` if unknown.
pub(crate) fn macos_major_version() -> Option<u32> {
    macos_version().map(|(major, _)| major)
}

/// `(major, minor)` macOS version from `kern.osproductversion`, `None` if unknown.
pub(crate) fn macos_version() -> Option<(u32, u32)> {
    let mut buf = [0u8; 64];
    let mut len = buf.len();
    // SAFETY: `buf`/`len` describe a valid writable buffer; the name is NUL-terminated.
    let rc = unsafe {
        sysctlbyname(
            c"kern.osproductversion".as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return None;
    }
    let s = CStr::from_bytes_until_nul(&buf[..len.min(buf.len())]).ok()?.to_str().ok()?;
    parse_version(s)
}

fn failed(msg: impl std::fmt::Display) -> PluginError {
    PluginError::Failed(msg.to_string())
}

fn sc_error(e: SCError) -> PluginError {
    match e {
        SCError::PermissionDenied(_) => failed(MACOS_PERMISSION_MESSAGE),
        other => failed(format!("cannot capture system audio: {other}")),
    }
}

/// System audio through ScreenCaptureKit.
#[derive(Debug, Clone, Copy, Default)]
pub struct SckSystemAudio;

impl SessionSource for SckSystemAudio {
    fn name(&self) -> &str {
        SYSTEM_DEVICE_NAME
    }

    fn track(&self) -> Track {
        Track::System
    }

    fn devices(&self) -> Result<Vec<AudioDevice>> {
        Ok(vec![system_device()])
    }

    fn open(
        &self,
        device: Option<&str>,
        sample_rate: u32,
        sink: AudioSink,
        events: SourceEventSink,
    ) -> Result<OpenedSource> {
        if !accepts_device(device) {
            return Err(failed(format!("unknown system audio device: {}", device.unwrap_or_default())));
        }
        if sample_rate == 0 {
            return Err(failed("sample rate must be > 0"));
        }
        if let Some(v) = macos_major_version()
            && v < 13
        {
            return Err(failed("system audio capture needs macOS 13 or later"));
        }
        if !screen_capture_permitted() {
            return Err(failed(MACOS_PERMISSION_MESSAGE));
        }
        let stream = start(sample_rate, sink, events)?;
        Ok(OpenedSource {
            stream: Box::new(SckAudioStream { stream: Some(stream) }),
            device: Some(system_device()),
        })
    }
}

/// Per-stream conversion state, shared with SCK's callback queue.
struct AudioState {
    pipeline: MonoPipeline,
    sink: GuardedSink,
}

impl AudioState {
    fn handle(&mut self, sample: &CMSampleBuffer, events: &Mutex<SourceEventSink>) {
        let Some(fd) = sample.format_description() else { return };
        let rate = fd.audio_sample_rate().map(|r| r.round() as u32).unwrap_or(NATIVE_RATE);
        if let Some(old) = self.pipeline.set_native_rate(rate) {
            tracing::info!(from = old, to = rate, "system audio native rate changed");
            if let Ok(mut ev) = events.lock() {
                super::emit(&mut ev, SourceEvent::FormatChanged { from_rate: old, to_rate: rate });
            }
        }
        let Some(enc) =
            SampleEncoding::from_format(fd.audio_is_float(), fd.audio_bits_per_channel().unwrap_or(32))
        else {
            tracing::warn!(flags = ?fd.audio_format_flags(), "unsupported system audio sample format");
            return;
        };
        let non_interleaved = fd.audio_format_flags().is_some_and(|f| f & NON_INTERLEAVED != 0);
        let Ok(list) = sample.audio_buffer_list() else { return };
        let buffers: Vec<(&[u8], usize)> =
            list.iter().map(|b| (b.data(), (b.number_channels as usize).max(1))).collect();
        let out = if non_interleaved || buffers.len() > 1 {
            self.pipeline.push_buffers(&buffers, enc)
        } else if let Some(&(bytes, ch)) = buffers.first() {
            self.pipeline.push_interleaved_bytes(bytes, enc, ch)
        } else {
            return;
        };
        let out = out.to_vec();
        self.sink.push(&out);
    }
}

fn start(sample_rate: u32, sink: AudioSink, events: SourceEventSink) -> Result<SCStream> {
    let content = SCShareableContent::get().map_err(sc_error)?;
    let display =
        content.displays().into_iter().next().ok_or_else(|| failed("no display found for system audio"))?;
    let filter = SCContentFilter::create()
        .with_display(&display)
        .with_excluding_windows(&[])
        .build()
        .map_err(sc_error)?;
    let config = SCStreamConfiguration::new()
        .with_width(2)
        .with_height(2)
        .with_minimum_frame_interval(&CMTime::new(1, 1))
        .with_queue_depth(3)
        .with_captures_audio(true)
        .with_excludes_current_process_audio(true)
        .with_sample_rate(NATIVE_RATE as i32)
        .with_channel_count(NATIVE_CHANNELS);

    let events = Arc::new(Mutex::new(events));
    let err_events = events.clone();
    let delegate = ErrorHandler::new(move |e: SCError| {
        tracing::warn!("system audio stream error: {e}");
        let ev = match e {
            SCError::PermissionDenied(_) => SourceEvent::PermissionRevoked,
            other => SourceEvent::StreamError { message: other.to_string() },
        };
        if let Ok(mut sink) = err_events.lock() {
            super::emit(&mut sink, ev);
        }
    });
    let mut stream = SCStream::new_with_delegate(&filter, &config, delegate).map_err(sc_error)?;

    let state = Mutex::new(AudioState {
        pipeline: MonoPipeline::new(NATIVE_RATE, sample_rate),
        sink: GuardedSink::new(sink),
    });
    stream
        .add_output_handler(
            move |sample: CMSampleBuffer, of_type: SCStreamOutputType| {
                if of_type != SCStreamOutputType::Audio {
                    return;
                }
                if let Ok(mut st) = state.lock() {
                    st.handle(&sample, &events);
                }
            },
            SCStreamOutputType::Audio,
        )
        .map_err(sc_error)?;
    // Video frames are not used; a no-op handler keeps SCK from logging dropped frames.
    stream
        .add_output_handler(|_: CMSampleBuffer, _: SCStreamOutputType| {}, SCStreamOutputType::Screen)
        .map_err(sc_error)?;
    stream.start_capture().map_err(sc_error)?;
    tracing::info!(target_rate = sample_rate, "system audio capture started (ScreenCaptureKit)");
    Ok(stream)
}

struct SckAudioStream {
    stream: Option<SCStream>,
}

impl AudioStream for SckAudioStream {
    fn stop(mut self: Box<Self>) -> Result<()> {
        match self.stream.take() {
            Some(s) => s.stop_capture().map_err(sc_error),
            None => Ok(()),
        }
    }
}

impl Drop for SckAudioStream {
    fn drop(&mut self) {
        if let Some(s) = self.stream.take() {
            let _ = s.stop_capture();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::rms_level;

    #[test]
    fn version_is_known() {
        assert!(macos_major_version().is_some_and(|v| v >= 10));
    }

    #[test]
    fn rejects_bad_arguments() {
        let src = SckSystemAudio;
        assert!(
            SessionSource::open(&src, Some("usb-mic"), 16_000, Box::new(|_| {}), Box::new(|_| {})).is_err()
        );
        assert!(SessionSource::open(&src, None, 0, Box::new(|_| {}), Box::new(|_| {})).is_err());
    }

    /// Opens the real system-audio source for one second. Play some audio
    /// while it runs. `cargo test -p dint-capture -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs the Screen & System Audio Recording permission"]
    fn captures_one_second_of_system_audio() {
        println!("status: {:?}", crate::system_audio_status());
        let src = crate::system_audio_source().expect("system audio source");
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        let evs = Arc::new(Mutex::new(Vec::new()));
        let e = evs.clone();
        let opened = src
            .open(
                None,
                16_000,
                Box::new(move |s: &[f32]| g.lock().unwrap().extend_from_slice(s)),
                Box::new(move |ev| e.lock().unwrap().push(ev)),
            )
            .unwrap();
        assert_eq!(opened.device.as_ref().unwrap().id, "system");
        std::thread::sleep(std::time::Duration::from_secs(1));
        opened.stream.stop().unwrap();
        let samples = std::mem::take(&mut *got.lock().unwrap());
        println!(
            "captured {} samples, rms {}, events {:?}",
            samples.len(),
            rms_level(&samples),
            evs.lock().unwrap()
        );
        assert!(samples.len() > 8_000, "got {}", samples.len());
    }
}
