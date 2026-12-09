//! Audio sources as seen by a [`crate::RecordingSession`]: samples *and*
//! health events (device lost, stalled, format changed, ...).
//!
//! `dint_plugin::AudioSource::open` only delivers samples. [`SessionSource`]
//! adds an event sink and reports which device was actually opened. It is a
//! proposal for `audio-source::open_ex` in `dint-plugin`; until that lands,
//! [`PlainSource`] adapts any registered `AudioSource` (without events).

use std::sync::Arc;

use dint_core::Track;
use dint_plugin::{AudioDevice, AudioSink, AudioSource, AudioStream, Result};
use serde::{Deserialize, Serialize};

/// Health events of a running source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SourceEvent {
    /// The device disappeared (unplugged, Bluetooth disconnected).
    DeviceLost {
        reason: String,
    },
    /// No callbacks for a while (reported by the source itself; the session
    /// also has its own watchdog).
    Stalled,
    /// Native format changed (e.g. A2DP 48 kHz → HFP 16 kHz). The source keeps
    /// delivering at the requested rate.
    FormatChanged {
        from_rate: u32,
        to_rate: u32,
    },
    PermissionRevoked,
    /// Any other stream error. The stream is considered dead.
    StreamError {
        message: String,
    },
    Recovered,
}

impl SourceEvent {
    /// Whether the stream that sent this event can no longer deliver audio.
    pub fn is_fatal(&self) -> bool {
        matches!(
            self,
            Self::DeviceLost { .. } | Self::Stalled | Self::PermissionRevoked | Self::StreamError { .. }
        )
    }
}

pub type SourceEventSink = Box<dyn FnMut(SourceEvent) + Send>;

/// A started source plus the device that was actually opened.
pub struct OpenedSource {
    pub stream: Box<dyn AudioStream>,
    pub device: Option<AudioDevice>,
}

/// Audio source used by a recording session.
pub trait SessionSource: Send + Sync {
    fn name(&self) -> &str;
    fn track(&self) -> Track;
    fn devices(&self) -> Result<Vec<AudioDevice>>;
    /// Open `device` (`None` = system default). Samples go to `sink` (mono f32
    /// at `sample_rate`), health events to `events`.
    fn open(
        &self,
        device: Option<&str>,
        sample_rate: u32,
        sink: AudioSink,
        events: SourceEventSink,
    ) -> Result<OpenedSource>;
}

/// Adapter for a plain [`AudioSource`]: no health events (the session's
/// watchdog and device polling still work).
#[derive(Clone)]
pub struct PlainSource(pub Arc<dyn AudioSource>);

impl SessionSource for PlainSource {
    fn name(&self) -> &str {
        self.0.name()
    }

    fn track(&self) -> Track {
        self.0.track()
    }

    fn devices(&self) -> Result<Vec<AudioDevice>> {
        self.0.devices()
    }

    fn open(
        &self,
        device: Option<&str>,
        sample_rate: u32,
        sink: AudioSink,
        _events: SourceEventSink,
    ) -> Result<OpenedSource> {
        let stream = self.0.open(device, sample_rate, sink)?;
        let resolved = self.0.devices().ok().and_then(|list| {
            list.into_iter().find(|d| match device {
                Some(id) => d.id == id || d.name == id,
                None => d.is_default,
            })
        });
        Ok(OpenedSource { stream, device: resolved })
    }
}

/// Pick the device to record from: the preferred device by id, then by name
/// (ids change per USB port), then the system default, then the first one.
pub fn choose_device<'a>(
    devices: &'a [AudioDevice],
    preferred_id: Option<&str>,
    preferred_name: Option<&str>,
) -> Option<&'a AudioDevice> {
    preferred_id
        .and_then(|id| devices.iter().find(|d| d.id == id))
        .or_else(|| preferred_name.and_then(|n| devices.iter().find(|d| d.name == n)))
        .or_else(|| devices.iter().find(|d| d.is_default))
        .or_else(|| devices.first())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FakeMicrophone;

    fn dev(id: &str, name: &str, default: bool) -> AudioDevice {
        AudioDevice { id: id.into(), name: name.into(), is_default: default }
    }

    #[test]
    fn choose_device_order() {
        let list = [dev("a", "Jabra", false), dev("b", "MacBook", true), dev("c", "USB", false)];
        assert_eq!(choose_device(&list, Some("c"), Some("Jabra")).unwrap().id, "c");
        assert_eq!(choose_device(&list, Some("gone"), Some("Jabra")).unwrap().id, "a");
        assert_eq!(choose_device(&list, Some("gone"), Some("gone")).unwrap().id, "b");
        assert_eq!(choose_device(&list, None, None).unwrap().id, "b");
        let no_default = [dev("x", "X", false)];
        assert_eq!(choose_device(&no_default, None, None).unwrap().id, "x");
        assert!(choose_device(&[], Some("a"), None).is_none());
    }

    #[test]
    fn fatal_events() {
        assert!(SourceEvent::Stalled.is_fatal());
        assert!(SourceEvent::DeviceLost { reason: "x".into() }.is_fatal());
        assert!(!SourceEvent::FormatChanged { from_rate: 48_000, to_rate: 16_000 }.is_fatal());
        assert!(!SourceEvent::Recovered.is_fatal());
    }

    #[test]
    fn plain_source_resolves_device() {
        let src = PlainSource(Arc::new(FakeMicrophone::new(vec![0.0; 160], 16_000)));
        let opened = src.open(None, 16_000, Box::new(|_| {}), Box::new(|_| {})).unwrap();
        assert_eq!(opened.device.unwrap().id, FakeMicrophone::DEVICE_ID);
        opened.stream.stop().unwrap();
        assert_eq!(src.track(), Track::Microphone);
    }
}
