//! Real microphone via cpal.
//!
//! `cpal::Stream` is `!Send` on some platforms, so each opened stream lives
//! on its own thread: the thread builds and plays the stream, reports success
//! or failure back to `open`, then parks until [`AudioStream::stop`] (or drop)
//! signals it and joins.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc;
use std::thread::JoinHandle;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, I24, SampleFormat, SizedSample, U24};
use dint_core::Track;
use dint_plugin::{AudioDevice, AudioSink, AudioSource, AudioStream, PluginError, Result};

use crate::dsp::{Resampler, downmix_into};
use crate::source::{OpenedSource, SessionSource, SourceEvent, SourceEventSink};

/// The system microphone (cpal default host). Registered by
/// [`crate::Microphone`] as audio source `"default"`.
#[derive(Debug, Clone, Copy, Default)]
pub struct CpalMicrophone;

fn failed(msg: impl std::fmt::Display) -> PluginError {
    PluginError::Failed(msg.to_string())
}

fn device_id(device: &cpal::Device) -> Option<String> {
    device.id().ok().map(|id| id.to_string())
}

fn device_name(device: &cpal::Device) -> String {
    device.description().map(|d| d.name().to_string()).unwrap_or_else(|_| device.to_string())
}

/// Find an input device by its id (`host:id`, as returned by `devices()`) or,
/// failing that, by its human-readable name. `None` means the default device.
fn find_device(host: &cpal::Host, wanted: Option<&str>) -> Result<cpal::Device> {
    let Some(wanted) = wanted.filter(|w| !w.is_empty() && *w != "default") else {
        return host.default_input_device().ok_or_else(|| failed("no default input device"));
    };
    if let Ok(id) = wanted.parse::<cpal::DeviceId>()
        && let Some(d) = host.device_by_id(&id)
        && d.supports_input()
    {
        return Ok(d);
    }
    host.input_devices()
        .map_err(|e| failed(format!("cannot list input devices: {e}")))?
        .find(|d| device_id(d).as_deref() == Some(wanted) || device_name(d) == wanted)
        .ok_or_else(|| failed(format!("input device not found: {wanted}")))
}

impl AudioSource for CpalMicrophone {
    fn name(&self) -> &str {
        "Microphone"
    }

    fn track(&self) -> Track {
        Track::Microphone
    }

    fn devices(&self) -> Result<Vec<AudioDevice>> {
        let host = cpal::default_host();
        let default_id = host.default_input_device().as_ref().and_then(device_id);
        let devices = host.input_devices().map_err(|e| failed(format!("cannot list input devices: {e}")))?;
        Ok(devices
            .filter_map(|d| {
                let id = device_id(&d)?;
                Some(AudioDevice {
                    is_default: default_id.as_deref() == Some(id.as_str()),
                    name: device_name(&d),
                    id,
                })
            })
            .collect())
    }

    fn open(&self, device: Option<&str>, sample_rate: u32, sink: AudioSink) -> Result<Box<dyn AudioStream>> {
        open_stream(device, sample_rate, sink, None).map(|(s, _)| s as Box<dyn AudioStream>)
    }
}

impl SessionSource for CpalMicrophone {
    fn name(&self) -> &str {
        "Microphone"
    }

    fn track(&self) -> Track {
        Track::Microphone
    }

    fn devices(&self) -> Result<Vec<AudioDevice>> {
        AudioSource::devices(self)
    }

    /// Like [`AudioSource::open`], but cpal stream errors are forwarded as
    /// [`SourceEvent`]s instead of only being logged.
    fn open(
        &self,
        device: Option<&str>,
        sample_rate: u32,
        sink: AudioSink,
        events: SourceEventSink,
    ) -> Result<OpenedSource> {
        let (stream, device) = open_stream(device, sample_rate, sink, Some(events))?;
        Ok(OpenedSource { stream, device: Some(device) })
    }
}

/// Map a cpal stream error to a [`SourceEvent`] (`None` = harmless, only logged).
pub(crate) fn source_event(err: &cpal::Error) -> Option<SourceEvent> {
    use cpal::ErrorKind as K;
    match err.kind() {
        K::DeviceNotAvailable | K::HostUnavailable => {
            Some(SourceEvent::DeviceLost { reason: err.to_string() })
        }
        K::PermissionDenied => Some(SourceEvent::PermissionRevoked),
        K::StreamInvalidated | K::BackendError | K::Other => {
            Some(SourceEvent::StreamError { message: err.to_string() })
        }
        _ => None,
    }
}

fn open_stream(
    device: Option<&str>,
    sample_rate: u32,
    sink: AudioSink,
    events: Option<SourceEventSink>,
) -> Result<(Box<CpalStream>, AudioDevice)> {
    if sample_rate == 0 {
        return Err(failed("sample rate must be > 0"));
    }
    let wanted = device.map(str::to_owned);
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<AudioDevice>>(1);
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let thread = std::thread::Builder::new()
        .name("dint-microphone".into())
        .spawn(move || {
            let stream = match start_stream(wanted.as_deref(), sample_rate, sink, events) {
                Ok((s, dev)) => {
                    let _ = ready_tx.send(Ok(dev));
                    s
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            // Block until stop() sends or the handle is dropped.
            let _ = stop_rx.recv();
            if let Err(e) = stream.pause() {
                tracing::debug!("pausing microphone stream: {e}");
            }
            drop(stream);
        })
        .map_err(PluginError::Io)?;

    match ready_rx.recv() {
        Ok(Ok(dev)) => Ok((Box::new(CpalStream { stop: Some(stop_tx), thread: Some(thread) }), dev)),
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(e)
        }
        Err(_) => {
            let _ = thread.join();
            Err(failed("microphone thread exited unexpectedly"))
        }
    }
}

fn start_stream(
    wanted: Option<&str>,
    sample_rate: u32,
    sink: AudioSink,
    events: Option<SourceEventSink>,
) -> Result<(cpal::Stream, AudioDevice)> {
    let host = cpal::default_host();
    let device = find_device(&host, wanted)?;
    let default_id = host.default_input_device().as_ref().and_then(device_id);
    let info = AudioDevice {
        id: device_id(&device).unwrap_or_default(),
        name: device_name(&device),
        is_default: default_id.is_some() && default_id == device_id(&device),
    };
    let supported = device
        .default_input_config()
        .map_err(|e| failed(format!("no input config for {}: {e}", device_name(&device))))?;
    let format = supported.sample_format();
    let config = supported.config();
    tracing::info!(
        device = %device_name(&device),
        channels = config.channels,
        rate = config.sample_rate,
        ?format,
        target_rate = sample_rate,
        "opening microphone"
    );
    let stream = match format {
        SampleFormat::I8 => build::<i8>(&device, &config, sample_rate, sink, events),
        SampleFormat::I16 => build::<i16>(&device, &config, sample_rate, sink, events),
        SampleFormat::I24 => build::<I24>(&device, &config, sample_rate, sink, events),
        SampleFormat::I32 => build::<i32>(&device, &config, sample_rate, sink, events),
        SampleFormat::I64 => build::<i64>(&device, &config, sample_rate, sink, events),
        SampleFormat::U8 => build::<u8>(&device, &config, sample_rate, sink, events),
        SampleFormat::U16 => build::<u16>(&device, &config, sample_rate, sink, events),
        SampleFormat::U24 => build::<U24>(&device, &config, sample_rate, sink, events),
        SampleFormat::U32 => build::<u32>(&device, &config, sample_rate, sink, events),
        SampleFormat::U64 => build::<u64>(&device, &config, sample_rate, sink, events),
        SampleFormat::F32 => build::<f32>(&device, &config, sample_rate, sink, events),
        SampleFormat::F64 => build::<f64>(&device, &config, sample_rate, sink, events),
        other => return Err(failed(format!("unsupported sample format: {other}"))),
    }
    .map_err(|e| failed(format!("cannot open microphone: {e}")))?;
    stream.play().map_err(|e| failed(format!("cannot start microphone: {e}")))?;
    Ok((stream, info))
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    target_rate: u32,
    mut sink: AudioSink,
    mut events: Option<SourceEventSink>,
) -> std::result::Result<cpal::Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels.max(1));
    let mut resampler = Resampler::new(config.sample_rate, target_rate);
    let mut converted: Vec<f32> = Vec::new();
    let mut mono: Vec<f32> = Vec::new();
    let mut out: Vec<f32> = Vec::new();
    let mut sink_failed = false;
    device.build_input_stream(
        *config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            if sink_failed {
                return;
            }
            converted.clear();
            converted.extend(data.iter().map(|&s| s.to_sample::<f32>()));
            mono.clear();
            downmix_into(&converted, channels, &mut mono);
            out.clear();
            resampler.process_into(&mono, &mut out);
            if out.is_empty() {
                return;
            }
            // Never unwind into the audio driver.
            if catch_unwind(AssertUnwindSafe(|| sink(&out))).is_err() {
                tracing::error!("microphone sink panicked; dropping further audio");
                sink_failed = true;
            }
        },
        move |err: cpal::Error| {
            tracing::warn!("microphone stream error: {err}");
            if let (Some(ev), Some(sink)) = (source_event(&err), events.as_mut()) {
                let _ = catch_unwind(AssertUnwindSafe(|| sink(ev)));
            }
        },
        None,
    )
}

struct CpalStream {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl CpalStream {
    fn shutdown(&mut self) -> Result<()> {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
        match self.thread.take() {
            Some(t) => t.join().map_err(|_| failed("microphone thread panicked")),
            None => Ok(()),
        }
    }
}

impl AudioStream for CpalStream {
    fn stop(mut self: Box<Self>) -> Result<()> {
        self.shutdown()
    }
}

impl Drop for CpalStream {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}
