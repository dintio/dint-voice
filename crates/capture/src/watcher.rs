//! Device list watching. Platform notifications differ per OS, so the
//! portable baseline is polling `devices()` (cpal device enumeration) and
//! diffing; stream error callbacks ([`crate::SourceEvent`]) catch the rest.

use dint_plugin::AudioDevice;

/// A change between two device lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceChange {
    Added(AudioDevice),
    Removed(AudioDevice),
    /// The system default input changed.
    DefaultChanged {
        from: Option<String>,
        to: Option<String>,
    },
}

/// Remembers the last device list and reports what changed.
#[derive(Debug, Clone, Default)]
pub struct DeviceWatcher {
    devices: Vec<AudioDevice>,
}

impl DeviceWatcher {
    pub fn new(initial: Vec<AudioDevice>) -> Self {
        Self { devices: initial }
    }

    pub fn devices(&self) -> &[AudioDevice] {
        &self.devices
    }

    pub fn default_device(&self) -> Option<&AudioDevice> {
        self.devices.iter().find(|d| d.is_default)
    }

    pub fn contains(&self, id: &str) -> bool {
        self.devices.iter().any(|d| d.id == id)
    }

    /// Replace the list and return the differences.
    pub fn update(&mut self, now: Vec<AudioDevice>) -> Vec<DeviceChange> {
        let mut changes = Vec::new();
        for old in &self.devices {
            if !now.iter().any(|d| d.id == old.id) {
                changes.push(DeviceChange::Removed(old.clone()));
            }
        }
        for new in &now {
            if !self.devices.iter().any(|d| d.id == new.id) {
                changes.push(DeviceChange::Added(new.clone()));
            }
        }
        let old_default = self.default_device().map(|d| d.id.clone());
        let new_default = now.iter().find(|d| d.is_default).map(|d| d.id.clone());
        if old_default != new_default {
            changes.push(DeviceChange::DefaultChanged { from: old_default, to: new_default });
        }
        self.devices = now;
        changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(id: &str, default: bool) -> AudioDevice {
        AudioDevice { id: id.into(), name: id.to_uppercase(), is_default: default }
    }

    #[test]
    fn reports_removed_added_and_default_change() {
        let mut w = DeviceWatcher::new(vec![dev("builtin", false), dev("airpods", true)]);
        assert!(w.update(vec![dev("builtin", false), dev("airpods", true)]).is_empty());
        let c = w.update(vec![dev("builtin", true)]);
        assert_eq!(
            c,
            vec![
                DeviceChange::Removed(dev("airpods", true)),
                DeviceChange::DefaultChanged { from: Some("airpods".into()), to: Some("builtin".into()) },
            ]
        );
        assert!(!w.contains("airpods"));
        let c = w.update(vec![dev("builtin", true), dev("usb", false)]);
        assert_eq!(c, vec![DeviceChange::Added(dev("usb", false))]);
        assert_eq!(w.default_device().unwrap().id, "builtin");
    }
}
