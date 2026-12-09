//! System audio via cpal on Windows and Linux.
//!
//! - Windows: WASAPI loopback. cpal builds an input stream on the default
//!   *output* device, which WASAPI opens in loopback mode.
//! - Linux: the first input device whose name contains "monitor" (a
//!   PulseAudio/PipeWire monitor source exposed through the ALSA pulse plugin).
//!
//! As in [`crate::CpalMicrophone`], `cpal::Stream` lives on its own thread
//! because it is `!Send` on some platforms.

use std::sync::mpsc;
use std::thread::JoinHandle;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, I24, SampleFormat, SizedSample, U24};
use dint_core::Track;
use dint_plugin::{AudioDevice, AudioSink, AudioStream, PluginError, Result};

use super::{
    GuardedSink, MonoPipeline, SYSTEM_DEVICE_NAME, SystemAudioStatus, accepts_device, emit, system_device,
};
use crate::mic::source_event;
use crate::source::{OpenedSource, SessionSource, SourceEventSink};

fn failed(msg: impl std::fmt::Display) -> PluginError {
    PluginError::Failed(msg.to_string())
}

fn device_name(device: &cpal::Device) -> String {
    device.description().map(|d| d.name().to_string()).unwrap_or_else(|_| device.to_string())
}

/// The device whose audio is captured as system audio.
#[cfg(windows)]
fn loopback_device(host: &cpal::Host) -> Option<cpal::Device> {
    host.default_output_device()
}

/// The device whose audio is captured as system audio.
#[cfg(target_os = "linux")]
fn loopback_device(host: &cpal::Host) -> Option<cpal::Device> {
    host.input_devices().ok()?.find(|d| super::is_monitor_name(&device_name(d)))
}

/// Native stream config of the loopback device.
fn native_config(device: &cpal::Device) -> std::result::Result<cpal::SupportedStreamConfig, cpal::Error> {
    #[cfg(windows)]
    {
        device.default_output_config()
    }
    #[cfg(not(windows))]
    {
        device.default_input_config()
    }
}

/// Availability on this machine.
pub(crate) fn status() -> SystemAudioStatus {
    let host = cpal::default_host();
    let device = loopback_device(&host);
    #[cfg(windows)]
    {
        super::windows_status(device.is_some())
    }
    #[cfg(target_os = "linux")]
    {
        super::linux_status(device.as_ref().map(device_name).as_deref())
    }
}

/// System audio through a cpal loopback/monitor device.
#[derive(Debug, Clone, Copy, Default)]
pub struct LoopbackSystemAudio;

impl SessionSource for LoopbackSystemAudio {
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
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<()>>(1);
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("dint-system-audio".into())
            .spawn(move || {
                let stream = match start_stream(sample_rate, sink, events) {
                    Ok(s) => {
                        let _ = ready_tx.send(Ok(()));
                        s
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                let _ = stop_rx.recv();
                if let Err(e) = stream.pause() {
                    tracing::debug!("pausing system audio stream: {e}");
                }
                drop(stream);
            })
            .map_err(PluginError::Io)?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(OpenedSource {
                stream: Box::new(LoopbackStream { stop: Some(stop_tx), thread: Some(thread) }),
                device: Some(system_device()),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                Err(failed("system audio thread exited unexpectedly"))
            }
        }
    }
}

fn start_stream(sample_rate: u32, sink: AudioSink, events: SourceEventSink) -> Result<cpal::Stream> {
    let host = cpal::default_host();
    let device =
        loopback_device(&host).ok_or_else(|| failed("no system audio (loopback/monitor) device found"))?;
    let supported =
        native_config(&device).map_err(|e| failed(format!("no config for {}: {e}", device_name(&device))))?;
    let format = supported.sample_format();
    let config = supported.config();
    tracing::info!(
        device = %device_name(&device),
        channels = config.channels,
        rate = config.sample_rate,
        ?format,
        target_rate = sample_rate,
        "opening system audio"
    );
    let stream = match format {
        SampleFormat::I8 => build::<i8>(&device, &config, sample_rate, sink, events),
        SampleFormat::I16 => build::<i16>(&device, &config, sample_rate, sink, events),
        SampleFormat::I24 => build::<I24>(&device, &config, sample_rate, sink, events),
        SampleFormat::I32 => build::<i32>(&device, &config, sample_rate, sink, events),
        SampleFormat::U8 => build::<u8>(&device, &config, sample_rate, sink, events),
        SampleFormat::U16 => build::<u16>(&device, &config, sample_rate, sink, events),
        SampleFormat::U24 => build::<U24>(&device, &config, sample_rate, sink, events),
        SampleFormat::U32 => build::<u32>(&device, &config, sample_rate, sink, events),
        SampleFormat::F32 => build::<f32>(&device, &config, sample_rate, sink, events),
        SampleFormat::F64 => build::<f64>(&device, &config, sample_rate, sink, events),
        other => return Err(failed(format!("unsupported sample format: {other}"))),
    }
    .map_err(|e| failed(format!("cannot open system audio: {e}")))?;
    stream.play().map_err(|e| failed(format!("cannot start system audio: {e}")))?;
    Ok(stream)
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    target_rate: u32,
    sink: AudioSink,
    mut events: SourceEventSink,
) -> std::result::Result<cpal::Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels.max(1));
    let mut pipeline = MonoPipeline::new(config.sample_rate, target_rate);
    let mut sink = GuardedSink::new(sink);
    let mut converted: Vec<f32> = Vec::new();
    device.build_input_stream(
        *config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            converted.clear();
            converted.extend(data.iter().map(|&s| s.to_sample::<f32>()));
            let out = pipeline.push_interleaved(&converted, channels);
            sink.push(out);
        },
        move |err: cpal::Error| {
            tracing::warn!("system audio stream error: {err}");
            if let Some(ev) = source_event(&err) {
                emit(&mut events, ev);
            }
        },
        None,
    )
}

struct LoopbackStream {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl LoopbackStream {
    fn shutdown(&mut self) -> Result<()> {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
        match self.thread.take() {
            Some(t) => t.join().map_err(|_| failed("system audio thread panicked")),
            None => Ok(()),
        }
    }
}

impl AudioStream for LoopbackStream {
    fn stop(mut self: Box<Self>) -> Result<()> {
        self.shutdown()
    }
}

impl Drop for LoopbackStream {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}
