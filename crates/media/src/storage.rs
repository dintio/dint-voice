//! Media files on disk: crash-safe writing, recovery, disk space, retention
//! and path scoping (02-tauri-data § File System, 07-video-reliability).
//!
//! Layout below the root (the app's audio directory):
//! `YYYY/MM/<uuid>-<track>.wav` (same as `DataDirs::new_audio_path`), with a
//! `.peaks` sidecar. While recording the file is `<…>.wav.part`; a periodic
//! header flush keeps it playable, and [`MediaWriter::finalize`] renames it
//! atomically. After a crash [`MediaStore::recover_partials`] repairs the
//! header of every `.part` file and promotes it.
//!
//! Paths handed in from outside are always relative and are checked with
//! [`MediaStore::resolve`]: absolute paths, `..` and symlinks that leave the
//! root are rejected.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufWriter, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use dint_core::Track;
use sha2::Digest;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::error::{MediaError, Result};
use crate::peaks::{PeakBuilder, sidecar_path};
use crate::wav::{self, SampleFormat, WavInfo};

pub const PART_SUFFIX: &str = ".part";
const MB: u64 = 1024 * 1024;

/// Source of free-space numbers; swappable for tests (`FixedSpace`).
pub trait SpaceProbe: Send + Sync {
    fn available_bytes(&self, path: &Path) -> std::io::Result<u64>;
}

/// Real probe via `fs4::available_space` (space usable by this user).
#[derive(Debug, Clone, Copy, Default)]
pub struct FsSpace;

impl SpaceProbe for FsSpace {
    fn available_bytes(&self, path: &Path) -> std::io::Result<u64> {
        fs4::available_space(path)
    }
}

/// Test probe returning a settable value.
#[derive(Debug, Default)]
pub struct FixedSpace(pub std::sync::atomic::AtomicU64);

impl FixedSpace {
    pub fn new(bytes: u64) -> Self {
        Self(bytes.into())
    }
    pub fn set(&self, bytes: u64) {
        self.0.store(bytes, std::sync::atomic::Ordering::SeqCst);
    }
}

impl SpaceProbe for FixedSpace {
    fn available_bytes(&self, _: &Path) -> std::io::Result<u64> {
        Ok(self.0.load(std::sync::atomic::Ordering::SeqCst))
    }
}

impl<T: SpaceProbe + ?Sized> SpaceProbe for Arc<T> {
    fn available_bytes(&self, path: &Path) -> std::io::Result<u64> {
        (**self).available_bytes(path)
    }
}

/// Result of a successful [`MediaStore::check_space`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpaceStatus {
    pub available_bytes: u64,
}

impl SpaceStatus {
    /// Remaining recording time at `bytes_per_sec`, keeping `reserve_bytes` free.
    pub fn remaining(&self, bytes_per_sec: u64, reserve_bytes: u64) -> Duration {
        Duration::from_secs(self.available_bytes.saturating_sub(reserve_bytes) / bytes_per_sec.max(1))
    }
}

/// `<uuid>-<track>.<ext…>` parsed from a file name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaName {
    pub id: Uuid,
    pub track: String,
    /// Everything after the first dot, e.g. `wav`, `wav.part`, `peaks`.
    pub ext: String,
}

impl MediaName {
    pub fn parse(file_name: &str) -> Option<Self> {
        let id = Uuid::parse_str(file_name.get(..36)?).ok()?;
        let rest = file_name.get(36..)?.strip_prefix('-')?;
        let (track, ext) = rest.split_once('.')?;
        if track.is_empty() {
            return None;
        }
        Some(Self { id, track: track.to_owned(), ext: ext.to_owned() })
    }
}

/// A finished media file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaFile {
    pub id: Uuid,
    pub track: String,
    /// Relative to the store root, `/`-separated.
    pub relative_path: String,
    pub path: PathBuf,
    pub sample_rate: u32,
    pub channels: u16,
    pub frames: u64,
    pub duration_ms: u64,
    pub bytes: u64,
    /// Hex SHA-256 of the complete file (for `AudioFile::sha256`).
    pub sha256: String,
}

/// Outcome of [`MediaStore::recover_partials`].
#[derive(Debug, Default)]
pub struct RecoveryReport {
    pub recovered: Vec<MediaFile>,
    /// `.part` files that could not be repaired (left in place, renamed to `.part.corrupt`).
    pub failed: Vec<(PathBuf, String)>,
}

/// A file eligible for (or removed by) retention.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetentionItem {
    pub id: Uuid,
    pub relative_path: String,
    pub bytes: u64,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct RetentionReport {
    pub deleted: Vec<RetentionItem>,
    pub freed_bytes: u64,
}

/// Media files under one root directory.
pub struct MediaStore {
    root: PathBuf,
    canonical_root: PathBuf,
    space: Box<dyn SpaceProbe>,
    /// `.part` files currently being written by this process.
    active: Arc<Mutex<HashSet<PathBuf>>>,
}

impl std::fmt::Debug for MediaStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaStore").field("root", &self.root).finish_non_exhaustive()
    }
}

impl MediaStore {
    /// Open (and create) the store at `root`.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        Self::with_space_probe(root, Box::new(FsSpace))
    }

    pub fn with_space_probe(root: impl Into<PathBuf>, space: Box<dyn SpaceProbe>) -> Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        let canonical_root = root.canonicalize()?;
        Ok(Self { root, canonical_root, space, active: Arc::default() })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Relative path for a new file: `YYYY/MM/<id>-<track>.<ext>`.
    pub fn relative_path_for(at: OffsetDateTime, id: Uuid, track: &str, ext: &str) -> String {
        format!("{:04}/{:02}/{id}-{track}.{ext}", at.year(), u8::from(at.month()))
    }

    /// Resolve a relative path inside the root. Rejects absolute paths,
    /// `..`, and anything whose existing ancestors resolve outside the root
    /// (symlink escape). The target itself need not exist.
    pub fn resolve(&self, relative: impl AsRef<Path>) -> Result<PathBuf> {
        let rel = relative.as_ref();
        let outside = || MediaError::PathOutsideRoot(rel.to_path_buf());
        if rel.as_os_str().is_empty() {
            return Err(outside());
        }
        for c in rel.components() {
            match c {
                Component::Normal(_) | Component::CurDir => {}
                _ => return Err(outside()),
            }
        }
        let joined = self.canonical_root.join(rel);
        // Canonicalize the deepest existing ancestor and check it stays inside.
        let mut probe = joined.as_path();
        loop {
            if let Ok(c) = probe.canonicalize() {
                if !c.starts_with(&self.canonical_root) {
                    return Err(outside());
                }
                break;
            }
            probe = probe.parent().ok_or_else(outside)?;
        }
        Ok(joined)
    }

    /// Check that an absolute path lies inside the root.
    pub fn contains(&self, path: &Path) -> bool {
        path.strip_prefix(&self.canonical_root)
            .or_else(|_| path.strip_prefix(&self.root))
            .ok()
            .and_then(|rel| self.resolve(rel).ok())
            .is_some()
    }

    fn relative_of(&self, path: &Path) -> String {
        let rel = path
            .strip_prefix(&self.canonical_root)
            .or_else(|_| path.strip_prefix(&self.root))
            .unwrap_or(path);
        rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
    }

    /// Start a new recording track (WAV, f32) with a fresh UUIDv7.
    pub fn create(&self, track: Track, sample_rate: u32) -> Result<MediaWriter> {
        self.create_with(Uuid::now_v7(), track.as_str(), sample_rate, SampleFormat::Float32, dint_core::now())
    }

    /// Start a recording with explicit id, track name, format and date.
    pub fn create_with(
        &self,
        id: Uuid,
        track: &str,
        sample_rate: u32,
        format: SampleFormat,
        at: OffsetDateTime,
    ) -> Result<MediaWriter> {
        if track.is_empty() || track.contains(['/', '\\', '.']) {
            return Err(MediaError::InvalidData(format!("bad track name {track:?}")));
        }
        let rel = Self::relative_path_for(at, id, track, "wav");
        let final_path = self.resolve(&rel)?;
        if let Some(dir) = final_path.parent() {
            fs::create_dir_all(dir)?;
        }
        let part_path = part_path(&final_path);
        if final_path.exists() || part_path.exists() {
            return Err(MediaError::InvalidData(format!("{rel} already exists")));
        }
        let writer = hound::WavWriter::new(
            BufWriter::new(File::create_new(&part_path)?),
            format.spec(sample_rate, 1),
        )?;
        self.active.lock().unwrap_or_else(|e| e.into_inner()).insert(part_path.clone());
        Ok(MediaWriter {
            id,
            track: track.to_owned(),
            relative_path: rel,
            final_path,
            part_path,
            writer: Some(writer),
            format,
            sample_rate,
            peaks: PeakBuilder::new(sample_rate),
            since_flush: 0,
            flush_every: u64::from(sample_rate), // 1 s
            active: Arc::clone(&self.active),
        })
    }

    /// Repair and promote every `.part` WAV left behind by a crash. Files
    /// being written by this process are skipped. Unrepairable files are
    /// renamed to `.part.corrupt` and reported.
    pub fn recover_partials(&self) -> Result<RecoveryReport> {
        let mut report = RecoveryReport::default();
        let active = self.active.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for path in walk(&self.canonical_root)? {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
            if !name.ends_with(".wav.part") || active.contains(&path) {
                continue;
            }
            let final_path = path.with_file_name(&name[..name.len() - PART_SUFFIX.len()]);
            let result = wav::repair_wav(&path).and_then(|info| {
                if final_path.exists() {
                    return Err(MediaError::InvalidData("final file already exists".into()));
                }
                fs::rename(&path, &final_path)?;
                // Peaks sidecar from the recovered audio (best effort).
                let _ = crate::peaks::load_or_build(&final_path);
                self.describe(&final_path, info)
            });
            match result {
                Ok(f) => {
                    tracing::info!(path = %f.relative_path, ms = f.duration_ms, "recovered partial recording");
                    report.recovered.push(f);
                }
                Err(e) => {
                    tracing::warn!(path = %path.display(), error = %e, "could not recover partial recording");
                    let mut corrupt = path.clone().into_os_string();
                    corrupt.push(".corrupt");
                    let _ = fs::rename(&path, &corrupt);
                    report.failed.push((PathBuf::from(corrupt), e.to_string()));
                }
            }
        }
        Ok(report)
    }

    fn describe(&self, path: &Path, info: WavInfo) -> Result<MediaFile> {
        let name = path.file_name().and_then(|n| n.to_str()).and_then(MediaName::parse);
        let (id, track) = name.map_or((Uuid::nil(), String::new()), |n| (n.id, n.track));
        Ok(MediaFile {
            id,
            track,
            relative_path: self.relative_of(path),
            path: path.to_path_buf(),
            sample_rate: info.sample_rate,
            channels: info.channels,
            frames: info.frames,
            duration_ms: info.duration_ms(),
            bytes: fs::metadata(path)?.len(),
            sha256: sha256_file(path)?,
        })
    }

    /// Free space at the root; error if below `min_free_mb`.
    pub fn check_space(&self, min_free_mb: u64) -> Result<SpaceStatus> {
        let available_bytes = self.space.available_bytes(&self.canonical_root)?;
        let required_bytes = min_free_mb * MB;
        if available_bytes < required_bytes {
            return Err(MediaError::LowDiskSpace { available_bytes, required_bytes });
        }
        Ok(SpaceStatus { available_bytes })
    }

    /// Files older than `days` at `now`, excluding `protected_ids` and any
    /// `.part` file (active or awaiting recovery). Age comes from the UUIDv7
    /// timestamp, falling back to the file's modification time.
    pub fn retention_candidates(
        &self,
        days: u32,
        now: OffsetDateTime,
        protected_ids: &HashSet<Uuid>,
    ) -> Result<Vec<RetentionItem>> {
        let cutoff = now - time::Duration::days(i64::from(days));
        let mut out = Vec::new();
        for path in walk(&self.canonical_root)? {
            let Some(name) = path.file_name().and_then(|n| n.to_str()).and_then(MediaName::parse) else {
                continue;
            };
            if name.ext.ends_with("part") || name.ext.contains(".part") || protected_ids.contains(&name.id) {
                continue;
            }
            let meta = fs::symlink_metadata(&path)?;
            if !meta.is_file() {
                continue;
            }
            let created_at = uuid_time(&name.id).or_else(|| meta.modified().ok().map(OffsetDateTime::from));
            let Some(created_at) = created_at else { continue };
            if created_at < cutoff {
                out.push(RetentionItem {
                    id: name.id,
                    relative_path: self.relative_of(&path),
                    bytes: meta.len(),
                    created_at,
                });
            }
        }
        out.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        Ok(out)
    }

    /// Delete media older than `days` (all files of an id: audio, sidecars).
    /// Callers update the database first (the plan's order: transaction, then
    /// files). Empty `YYYY/MM` directories are removed.
    pub fn enforce_retention(
        &self,
        days: u32,
        now: OffsetDateTime,
        protected_ids: &HashSet<Uuid>,
    ) -> Result<RetentionReport> {
        let mut report = RetentionReport::default();
        for item in self.retention_candidates(days, now, protected_ids)? {
            let path = self.resolve(&item.relative_path)?;
            match fs::remove_file(&path) {
                Ok(()) => {
                    report.freed_bytes += item.bytes;
                    if let Some(dir) = path.parent() {
                        self.prune_empty_dirs(dir);
                    }
                    report.deleted.push(item);
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(report)
    }

    /// Delete one media file (and its `.peaks` sidecar) by relative path.
    pub fn delete(&self, relative: &str) -> Result<()> {
        let path = self.resolve(relative)?;
        fs::remove_file(&path)?;
        let _ = fs::remove_file(sidecar_path(&path));
        if let Some(dir) = path.parent() {
            self.prune_empty_dirs(dir);
        }
        Ok(())
    }

    /// Open a media file for reading by relative path.
    pub fn open_file(&self, relative: &str) -> Result<File> {
        Ok(File::open(self.resolve(relative)?)?)
    }

    fn prune_empty_dirs(&self, mut dir: &Path) {
        while dir != self.canonical_root && dir.starts_with(&self.canonical_root) {
            if fs::remove_dir(dir).is_err() {
                break;
            }
            match dir.parent() {
                Some(p) => dir = p,
                None => break,
            }
        }
    }
}

fn part_path(final_path: &Path) -> PathBuf {
    let mut s = final_path.as_os_str().to_owned();
    s.push(PART_SUFFIX);
    PathBuf::from(s)
}

fn uuid_time(id: &Uuid) -> Option<OffsetDateTime> {
    if id.get_version_num() != 7 {
        return None;
    }
    let (secs, nanos) = id.get_timestamp()?.to_unix();
    let t = SystemTime::UNIX_EPOCH + Duration::new(secs, nanos);
    Some(OffsetDateTime::from(t))
}

/// All regular files below `root` (no symlink following).
fn walk(root: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        for entry in entries {
            let entry = entry?;
            let ft = entry.file_type()?;
            if ft.is_dir() {
                stack.push(entry.path());
            } else if ft.is_file() {
                out.push(entry.path());
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Hex SHA-256 of a file.
pub fn sha256_file(path: &Path) -> Result<String> {
    let mut f = File::open(path)?;
    let mut h = sha2::Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Writes one track to `<…>.wav.part`; [`MediaWriter::finalize`] renames it.
/// The header is flushed every second so a crash loses at most ~1 s and
/// [`MediaStore::recover_partials`] can always repair the file. Dropping
/// without finalizing leaves the `.part` for recovery (a crash looks the same).
pub struct MediaWriter {
    id: Uuid,
    track: String,
    relative_path: String,
    final_path: PathBuf,
    part_path: PathBuf,
    writer: Option<hound::WavWriter<BufWriter<File>>>,
    format: SampleFormat,
    sample_rate: u32,
    peaks: PeakBuilder,
    since_flush: u64,
    flush_every: u64,
    active: Arc<Mutex<HashSet<PathBuf>>>,
}

impl std::fmt::Debug for MediaWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaWriter").field("part_path", &self.part_path).finish_non_exhaustive()
    }
}

impl MediaWriter {
    pub fn id(&self) -> Uuid {
        self.id
    }
    pub fn relative_path(&self) -> &str {
        &self.relative_path
    }
    pub fn part_path(&self) -> &Path {
        &self.part_path
    }
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    pub fn frames_written(&self) -> u64 {
        self.peaks.total_frames()
    }
    pub fn duration_ms(&self) -> u64 {
        wav::samples_to_ms(self.peaks.total_frames(), self.sample_rate)
    }
    /// Live waveform peaks (10 ms buckets).
    pub fn live_peaks(&self) -> Vec<crate::peaks::Peak> {
        self.peaks.live_peaks()
    }

    /// Set how often (in frames) the WAV header is flushed. 0 = every write.
    pub fn set_flush_interval(&mut self, frames: u64) {
        self.flush_every = frames;
    }

    /// Append mono samples. A write error (e.g. disk full) is returned; the
    /// caller should then [`finalize`](Self::finalize) to keep what is there.
    pub fn write(&mut self, samples: &[f32]) -> Result<()> {
        let w = self.writer.as_mut().ok_or_else(|| MediaError::InvalidData("writer closed".into()))?;
        wav::write_samples(w, samples, self.format)?;
        self.peaks.push(samples);
        self.since_flush += samples.len() as u64;
        if self.since_flush >= self.flush_every {
            w.flush()?;
            self.since_flush = 0;
        }
        Ok(())
    }

    /// Flush the header and data to disk now.
    pub fn flush(&mut self) -> Result<()> {
        if let Some(w) = self.writer.as_mut() {
            w.flush()?;
            self.since_flush = 0;
        }
        Ok(())
    }

    /// Finish the WAV, fsync, atomically rename `.part` → final, and write the
    /// `.peaks` sidecar. If finishing fails after partial writes, the
    /// `.part` stays for [`MediaStore::recover_partials`].
    pub fn finalize(mut self) -> Result<MediaFile> {
        let w = self.writer.take().ok_or_else(|| MediaError::InvalidData("writer closed".into()))?;
        w.finalize()?;
        // Write access: Windows' FlushFileBuffers fails with "Access is denied"
        // on a read-only handle.
        fs::OpenOptions::new().write(true).open(&self.part_path)?.sync_all()?;
        fs::rename(&self.part_path, &self.final_path)?;
        if let Some(dir) = self.final_path.parent()
            && let Ok(d) = File::open(dir)
        {
            let _ = d.sync_all();
        }
        self.untrack();
        let info = wav::wav_info(&self.final_path)?;
        let mut peaks = std::mem::replace(&mut self.peaks, PeakBuilder::new(1)).finish();
        if let Ok(h) = crate::peaks::hash_file(&self.final_path) {
            peaks.source_hash = h;
            if let Err(e) = peaks.save(&sidecar_path(&self.final_path)) {
                tracing::warn!(error = %e, "could not write peaks sidecar");
            }
        }
        Ok(MediaFile {
            id: self.id,
            track: self.track.clone(),
            relative_path: self.relative_path.clone(),
            path: self.final_path.clone(),
            sample_rate: info.sample_rate,
            channels: info.channels,
            frames: info.frames,
            duration_ms: info.duration_ms(),
            bytes: fs::metadata(&self.final_path)?.len(),
            sha256: sha256_file(&self.final_path)?,
        })
    }

    /// Discard the recording (cancelled dictation) and delete the `.part`.
    pub fn abort(mut self) -> Result<()> {
        drop(self.writer.take());
        self.untrack();
        match fs::remove_file(&self.part_path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    fn untrack(&self) {
        self.active.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.part_path);
    }
}

impl Drop for MediaWriter {
    fn drop(&mut self) {
        // hound's Drop writes a final header; the file keeps its `.part` name,
        // so recovery still treats it as unfinished and promotes it.
        drop(self.writer.take());
        self.untrack();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal;
    use time::macros::datetime;

    fn store() -> (tempfile::TempDir, MediaStore) {
        let dir = tempfile::tempdir().unwrap();
        let s = MediaStore::open(dir.path().join("audio")).unwrap();
        (dir, s)
    }

    #[test]
    fn media_name_parse() {
        let n = MediaName::parse("0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b-microphone.wav.part").unwrap();
        assert_eq!((n.track.as_str(), n.ext.as_str()), ("microphone", "wav.part"));
        assert!(MediaName::parse("notes.txt").is_none());
        assert!(MediaName::parse("0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b.wav").is_none());
    }

    #[test]
    fn write_finalize_atomic_rename() {
        let (_d, s) = store();
        let mut w = s.create(Track::Microphone, 16_000).unwrap();
        let part = w.part_path().to_path_buf();
        assert!(part.to_string_lossy().ends_with("-microphone.wav.part"));
        let tone = signal::sine(440.0, 0.5, 16_000, 1500);
        for c in tone.samples.chunks(1600) {
            w.write(c).unwrap();
        }
        assert_eq!(w.duration_ms(), 1500);
        assert_eq!(w.live_peaks().len(), 150);
        let f = w.finalize().unwrap();
        assert!(!part.exists() && f.path.exists());
        assert_eq!(f.duration_ms, 1500);
        assert_eq!(f.sha256.len(), 64);
        assert_eq!(s.resolve(&f.relative_path).unwrap(), f.path);
        let rel = Path::new(&f.relative_path);
        assert_eq!(rel.components().count(), 3); // YYYY/MM/file
        assert!(sidecar_path(&f.path).exists());
        let peaks = crate::peaks::load_or_build(&f.path).unwrap();
        assert_eq!(peaks.levels[0].peaks.len(), 150);
        assert_eq!(wav::read_wav(&f.path).unwrap().samples, tone.samples);
    }

    #[test]
    fn crash_then_recover() {
        let (_d, s) = store();
        let id = Uuid::now_v7();
        let mut w = s
            .create_with(id, "system", 16_000, SampleFormat::Int16, datetime!(2026-12-01 10:00 UTC))
            .unwrap();
        w.set_flush_interval(16_000);
        w.write(&signal::sine(200.0, 0.4, 16_000, 2500).samples).unwrap();
        let part = w.part_path().to_path_buf();
        // While active, recovery leaves it alone.
        assert!(s.recover_partials().unwrap().recovered.is_empty());
        assert!(part.exists());
        drop(w); // "crash": never finalized
        // Simulate lost header update + torn last sample.
        let mut bytes = fs::read(&part).unwrap();
        bytes[4..8].copy_from_slice(&0u32.to_le_bytes());
        bytes[40..44].copy_from_slice(&0u32.to_le_bytes());
        bytes.push(0x7f);
        fs::write(&part, &bytes).unwrap();

        let report = s.recover_partials().unwrap();
        assert!(report.failed.is_empty());
        assert_eq!(report.recovered.len(), 1);
        let f = &report.recovered[0];
        assert_eq!((f.id, f.track.as_str(), f.duration_ms), (id, "system", 2500));
        assert!(f.relative_path.starts_with("2026/12/"));
        assert!(!part.exists() && f.path.exists());
        assert!(sidecar_path(&f.path).exists());
    }

    #[test]
    fn recover_marks_garbage_corrupt() {
        let (_d, s) = store();
        let dir = s.resolve("2026/01").unwrap();
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join(format!("{}-microphone.wav.part", Uuid::now_v7()));
        fs::write(&p, b"RIFF").unwrap();
        let r = s.recover_partials().unwrap();
        assert!(r.recovered.is_empty());
        assert_eq!(r.failed.len(), 1);
        assert!(r.failed[0].0.to_string_lossy().ends_with(".wav.part.corrupt"));
        // Running again does not retry corrupt files.
        assert!(s.recover_partials().unwrap().failed.is_empty());
    }

    #[test]
    fn abort_deletes_part() {
        let (_d, s) = store();
        let mut w = s.create(Track::Mixed, 16_000).unwrap();
        w.write(&[0.1; 100]).unwrap();
        let part = w.part_path().to_path_buf();
        w.abort().unwrap();
        assert!(!part.exists());
    }

    #[test]
    fn rejects_bad_track_and_duplicates() {
        let (_d, s) = store();
        let at = datetime!(2026-12-01 10:00 UTC);
        assert!(s.create_with(Uuid::now_v7(), "../x", 16_000, SampleFormat::Int16, at).is_err());
        let id = Uuid::now_v7();
        let w = s.create_with(id, "microphone", 16_000, SampleFormat::Int16, at).unwrap();
        assert!(s.create_with(id, "microphone", 16_000, SampleFormat::Int16, at).is_err());
        w.abort().unwrap();
    }

    #[test]
    fn path_scoping() {
        // `d` is only needed by the unix symlink check; keep it alive regardless.
        #[cfg_attr(not(unix), allow(unused_variables))]
        let (d, s) = store();
        assert!(s.resolve("2026/12/a.wav").is_ok());
        for bad in ["../x.wav", "/etc/passwd", "2026/../../x", ""] {
            assert!(matches!(s.resolve(bad), Err(MediaError::PathOutsideRoot(_))), "{bad}");
        }
        assert!(s.delete("../../etc/hosts").is_err());
        // Symlink escape.
        #[cfg(unix)]
        {
            let outside = d.path().join("outside");
            fs::create_dir_all(&outside).unwrap();
            std::os::unix::fs::symlink(&outside, s.root().join("link")).unwrap();
            assert!(matches!(s.resolve("link/x.wav"), Err(MediaError::PathOutsideRoot(_))));
            assert!(!s.contains(&outside.join("x.wav")));
        }
        #[cfg(not(unix))]
        let _ = &d;
        assert!(s.contains(&s.root().canonicalize().unwrap().join("2026/x.wav")));
    }

    #[test]
    fn space_check_with_fake_probe() {
        let dir = tempfile::tempdir().unwrap();
        let probe = Arc::new(FixedSpace::new(300 * MB));
        let s = MediaStore::with_space_probe(dir.path(), Box::new(Arc::clone(&probe))).unwrap();
        let st = s.check_space(200).unwrap();
        assert_eq!(st.available_bytes, 300 * MB);
        // 32 kHz × f32 = 128 kB/s; 100 MB headroom over 200 MB reserve ≈ 819 s.
        assert_eq!(st.remaining(128_000, 200 * MB).as_secs(), 100 * MB / 128_000);
        probe.set(150 * MB);
        assert!(matches!(s.check_space(200), Err(MediaError::LowDiskSpace { .. })));
    }

    #[test]
    fn real_space_probe_works() {
        let (_d, s) = store();
        assert!(s.check_space(0).unwrap().available_bytes > 0);
    }

    fn id_at(t: OffsetDateTime) -> Uuid {
        let ts = uuid::Timestamp::from_unix(uuid::NoContext, t.unix_timestamp() as u64, 0);
        Uuid::new_v7(ts)
    }

    #[test]
    fn retention_respects_age_protection_and_parts() {
        let (_d, s) = store();
        let now = datetime!(2026-12-09 12:00 UTC);
        let old = id_at(now - time::Duration::days(31));
        let pinned = id_at(now - time::Duration::days(60));
        let fresh = id_at(now - time::Duration::days(2));
        let mut paths = Vec::new();
        for (id, at) in
            [(old, now - time::Duration::days(31)), (pinned, now - time::Duration::days(60)), (fresh, now)]
        {
            let w = s.create_with(id, "microphone", 16_000, SampleFormat::Int16, at).unwrap();
            paths.push(w.finalize().unwrap());
        }
        // An old recording still in progress / awaiting recovery is never deleted.
        let in_progress = id_at(now - time::Duration::days(90));
        let mut w = s.create_with(in_progress, "system", 16_000, SampleFormat::Int16, now).unwrap();
        w.write(&[0.0; 10]).unwrap();

        let protected: HashSet<Uuid> = [pinned].into();
        let cands = s.retention_candidates(30, now, &protected).unwrap();
        assert_eq!(cands.len(), 2); // old wav + old peaks
        assert!(cands.iter().all(|c| c.id == old));

        let r = s.enforce_retention(30, now, &protected).unwrap();
        assert_eq!(r.deleted.len(), 2);
        assert!(r.freed_bytes > 0);
        assert!(!paths[0].path.exists());
        assert!(paths[1].path.exists() && paths[2].path.exists());
        assert!(w.part_path().exists());
        // Empty month dir of the old file was pruned (November 2026).
        assert!(!s.root().join("2026/11").exists());
        // Idempotent.
        assert!(s.enforce_retention(30, now, &protected).unwrap().deleted.is_empty());
        w.abort().unwrap();
    }

    #[test]
    fn retention_falls_back_to_mtime_for_non_v7() {
        let (_d, s) = store();
        let dir = s.resolve("import").unwrap();
        fs::create_dir_all(&dir).unwrap();
        let id = Uuid::from_u128(0x1234_5678_9abc_4def_8123_4567_89ab_cdef); // v4-ish
        let p = dir.join(format!("{id}-mixed.m4a"));
        fs::write(&p, b"data").unwrap();
        let far_future = OffsetDateTime::now_utc() + time::Duration::days(400);
        assert_eq!(s.retention_candidates(365, far_future, &HashSet::new()).unwrap().len(), 1);
        assert!(s.retention_candidates(365, OffsetDateTime::now_utc(), &HashSet::new()).unwrap().is_empty());
    }

    #[test]
    fn delete_removes_sidecar() {
        let (_d, s) = store();
        let w = s.create(Track::Microphone, 16_000).unwrap();
        let f = w.finalize().unwrap();
        assert!(sidecar_path(&f.path).exists());
        s.delete(&f.relative_path).unwrap();
        assert!(!f.path.exists() && !sidecar_path(&f.path).exists());
        assert!(s.open_file(&f.relative_path).is_err());
    }
}
