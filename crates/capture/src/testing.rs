//! Hardware-free fakes for recording tests, including fault injection.
//! Public so other crates (`dint-video`, the desktop app) can use them in
//! their own tests.
//!
//! - [`ScriptedSource`]: an audio source driven synchronously from the test
//!   (push samples, unplug devices, fail opens, emit [`SourceEvent`]s).
//! - [`FaultyFile`] / [`faulty_files`]: files that hit ENOSPC after N bytes.
//! - [`FakeSpace`]: injectable free-space value for [`crate::DiskGuard`].

use std::fs::{File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use dint_core::Track;
use dint_plugin::{AudioDevice, AudioSink, AudioStream, PluginError, Result};

use crate::disk::FreeSpaceFn;
use crate::source::{OpenedSource, SessionSource, SourceEvent, SourceEventSink};
use crate::wav::{FileFactory, MediaFile};

struct Live {
    id: u64,
    device: AudioDevice,
    sink: AudioSink,
    events: SourceEventSink,
    alive: Arc<AtomicBool>,
}

#[derive(Default)]
struct ScriptState {
    devices: Vec<AudioDevice>,
    live: Option<Live>,
    next_id: u64,
    fail_opens: usize,
    opened: Vec<String>,
}

/// Deterministic audio source for tests. Clones share state, so keep one
/// clone as the "remote control" and give another to the session.
#[derive(Clone)]
pub struct ScriptedSource {
    track: Track,
    state: Arc<Mutex<ScriptState>>,
}

impl ScriptedSource {
    /// A source with the given devices (`(id, is_default)`).
    pub fn new(track: Track, devices: &[(&str, bool)]) -> Self {
        let devices = devices
            .iter()
            .map(|&(id, d)| AudioDevice { id: id.into(), name: format!("Device {id}"), is_default: d })
            .collect();
        Self { track, state: Arc::new(Mutex::new(ScriptState { devices, ..Default::default() })) }
    }

    /// A single default microphone `"builtin"`.
    pub fn microphone() -> Self {
        Self::new(Track::Microphone, &[("builtin", true)])
    }

    /// Deliver samples to the open stream. Returns `false` when nothing is open.
    pub fn push(&self, samples: &[f32]) -> bool {
        let mut st = self.state.lock().unwrap();
        match st.live.as_mut() {
            Some(l) if l.alive.load(Ordering::SeqCst) => {
                (l.sink)(samples);
                true
            }
            _ => false,
        }
    }

    /// Emit a health event on the open stream. Fatal events also kill the stream.
    pub fn emit(&self, event: SourceEvent) -> bool {
        let mut st = self.state.lock().unwrap();
        let fatal = event.is_fatal();
        let Some(l) = st.live.as_mut() else { return false };
        (l.events)(event);
        if fatal {
            l.alive.store(false, Ordering::SeqCst);
            st.live = None;
        }
        true
    }

    /// The source dies without telling anyone (driver hang): pushes go nowhere.
    pub fn hang(&self) {
        let mut st = self.state.lock().unwrap();
        if let Some(l) = st.live.take() {
            l.alive.store(false, Ordering::SeqCst);
        }
    }

    /// Unplug a device (Bluetooth off). The default moves to `new_default`.
    /// An open stream on that device gets `DeviceLost` and dies.
    pub fn unplug(&self, id: &str, new_default: Option<&str>) {
        {
            let mut st = self.state.lock().unwrap();
            st.devices.retain(|d| d.id != id);
            if let Some(nd) = new_default {
                for d in &mut st.devices {
                    d.is_default = d.id == nd;
                }
            }
        }
        let on_it = self.state.lock().unwrap().live.as_ref().is_some_and(|l| l.device.id == id);
        if on_it {
            self.emit(SourceEvent::DeviceLost { reason: format!("{id} unplugged") });
        }
    }

    /// Remove a device from the list without any stream callback (some drivers
    /// keep a dead stream "running"). Only device polling can notice this.
    pub fn unplug_silently(&self, id: &str) {
        self.state.lock().unwrap().devices.retain(|d| d.id != id);
    }

    /// Plug a device back in.
    pub fn plug(&self, id: &str, is_default: bool) {
        let mut st = self.state.lock().unwrap();
        if is_default {
            for d in &mut st.devices {
                d.is_default = false;
            }
        }
        st.devices.push(AudioDevice { id: id.into(), name: format!("Device {id}"), is_default });
    }

    /// The next `n` calls to `open` fail.
    pub fn fail_next_opens(&self, n: usize) {
        self.state.lock().unwrap().fail_opens = n;
    }

    pub fn is_open(&self) -> bool {
        self.state.lock().unwrap().live.as_ref().is_some_and(|l| l.alive.load(Ordering::SeqCst))
    }

    /// Device of the open stream.
    pub fn current_device(&self) -> Option<String> {
        self.state.lock().unwrap().live.as_ref().map(|l| l.device.id.clone())
    }

    /// Device ids of every successful open, in order.
    pub fn opened(&self) -> Vec<String> {
        self.state.lock().unwrap().opened.clone()
    }
}

struct ScriptedStream {
    state: Arc<Mutex<ScriptState>>,
    id: u64,
    alive: Arc<AtomicBool>,
}

impl AudioStream for ScriptedStream {
    fn stop(self: Box<Self>) -> Result<()> {
        Ok(())
    }
}

impl Drop for ScriptedStream {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
        let mut st = self.state.lock().unwrap();
        if st.live.as_ref().is_some_and(|l| l.id == self.id) {
            st.live = None;
        }
    }
}

impl SessionSource for ScriptedSource {
    fn name(&self) -> &str {
        "Scripted source"
    }

    fn track(&self) -> Track {
        self.track
    }

    fn devices(&self) -> Result<Vec<AudioDevice>> {
        Ok(self.state.lock().unwrap().devices.clone())
    }

    fn open(
        &self,
        device: Option<&str>,
        sample_rate: u32,
        sink: AudioSink,
        events: SourceEventSink,
    ) -> Result<OpenedSource> {
        if sample_rate == 0 {
            return Err(PluginError::Failed("sample rate must be > 0".into()));
        }
        let mut st = self.state.lock().unwrap();
        if st.fail_opens > 0 {
            st.fail_opens -= 1;
            return Err(PluginError::Failed("scripted open failure".into()));
        }
        let dev = match device {
            Some(id) => st.devices.iter().find(|d| d.id == id || d.name == id),
            None => st.devices.iter().find(|d| d.is_default),
        }
        .cloned()
        .ok_or_else(|| PluginError::Failed(format!("device not found: {device:?}")))?;
        if let Some(old) = st.live.take() {
            old.alive.store(false, Ordering::SeqCst);
        }
        st.next_id += 1;
        let id = st.next_id;
        let alive = Arc::new(AtomicBool::new(true));
        st.opened.push(dev.id.clone());
        st.live = Some(Live { id, device: dev.clone(), sink, events, alive: alive.clone() });
        Ok(OpenedSource {
            stream: Box::new(ScriptedStream { state: self.state.clone(), id, alive }),
            device: Some(dev),
        })
    }
}

/// A file that fails with "no space left on device" once `limit` bytes
/// would be exceeded (writes up to the limit succeed partially, like a real disk).
pub struct FaultyFile {
    file: File,
    limit: Option<u64>,
    fail_sync: Arc<AtomicBool>,
}

/// The error a full disk returns.
pub fn disk_full_error() -> io::Error {
    #[cfg(unix)]
    {
        io::Error::from_raw_os_error(28)
    }
    #[cfg(windows)]
    {
        io::Error::from_raw_os_error(112)
    }
    #[cfg(not(any(unix, windows)))]
    {
        io::Error::from(io::ErrorKind::StorageFull)
    }
}

impl FaultyFile {
    pub fn create(path: &Path, limit: Option<u64>) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(path)?;
        Ok(Self { file, limit, fail_sync: Arc::new(AtomicBool::new(false)) })
    }

    /// Make `sync_data` fail with EIO while the flag is set.
    pub fn with_sync_failure(mut self, flag: Arc<AtomicBool>) -> Self {
        self.fail_sync = flag;
        self
    }
}

impl Write for FaultyFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(limit) = self.limit {
            let pos = self.file.stream_position()?;
            let room = limit.saturating_sub(pos);
            if room == 0 && !buf.is_empty() {
                return Err(disk_full_error());
            }
            let n = (buf.len() as u64).min(room) as usize;
            return self.file.write(&buf[..n]);
        }
        self.file.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Seek for FaultyFile {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.file.seek(pos)
    }
}

impl MediaFile for FaultyFile {
    fn sync_data(&mut self) -> io::Result<()> {
        if self.fail_sync.load(Ordering::SeqCst) {
            return Err(io::Error::other("injected EIO on fsync"));
        }
        self.file.sync_data()
    }
    fn set_len(&mut self, len: u64) -> io::Result<()> {
        self.file.set_len(len)
    }
}

/// File factory whose files hit ENOSPC after `limit` bytes each.
pub fn faulty_files(limit: u64) -> FileFactory {
    Arc::new(move |p: &Path| Ok(Box::new(FaultyFile::create(p, Some(limit))?) as Box<dyn MediaFile>))
}

/// Settable free-space value for [`crate::DiskGuard`].
#[derive(Debug, Clone)]
pub struct FakeSpace(Arc<AtomicU64>);

impl FakeSpace {
    pub fn new(bytes: u64) -> Self {
        Self(Arc::new(AtomicU64::new(bytes)))
    }
    pub fn set(&self, bytes: u64) {
        self.0.store(bytes, Ordering::SeqCst);
    }
    pub fn get(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
    pub fn free_fn(&self) -> FreeSpaceFn {
        let v = self.0.clone();
        Arc::new(move |_| Ok(v.load(Ordering::SeqCst)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripted_source_roundtrip() {
        let src = ScriptedSource::new(Track::Microphone, &[("a", true), ("b", false)]);
        let got = Arc::new(Mutex::new(Vec::new()));
        let evs = Arc::new(Mutex::new(Vec::new()));
        let (g, e) = (got.clone(), evs.clone());
        let opened = SessionSource::open(
            &src,
            None,
            16_000,
            Box::new(move |s| g.lock().unwrap().extend_from_slice(s)),
            Box::new(move |ev| e.lock().unwrap().push(ev)),
        )
        .unwrap();
        assert_eq!(opened.device.unwrap().id, "a");
        assert!(src.push(&[0.1, 0.2]));
        src.unplug("a", Some("b"));
        assert!(!src.is_open());
        assert!(!src.push(&[0.3]));
        assert_eq!(*got.lock().unwrap(), vec![0.1, 0.2]);
        assert!(matches!(evs.lock().unwrap()[0], SourceEvent::DeviceLost { .. }));
        src.fail_next_opens(1);
        assert!(SessionSource::open(&src, None, 16_000, Box::new(|_| {}), Box::new(|_| {})).is_err());
        let s = SessionSource::open(&src, None, 16_000, Box::new(|_| {}), Box::new(|_| {})).unwrap();
        assert_eq!(src.current_device().as_deref(), Some("b"));
        drop(s);
        assert!(!src.is_open());
        assert_eq!(src.opened(), vec!["a", "b"]);
    }

    #[test]
    fn faulty_file_partial_write_then_enospc() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = FaultyFile::create(&dir.path().join("f"), Some(5)).unwrap();
        assert_eq!(f.write(&[1, 2, 3]).unwrap(), 3);
        assert_eq!(f.write(&[4, 5, 6]).unwrap(), 2);
        let e = f.write(&[7]).unwrap_err();
        assert!(crate::error::is_disk_full(&e));
        let flag = Arc::new(AtomicBool::new(true));
        let mut f = f.with_sync_failure(flag.clone());
        assert!(f.sync_data().is_err());
        flag.store(false, Ordering::SeqCst);
        f.sync_data().unwrap();
    }
}
