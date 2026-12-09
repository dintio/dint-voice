//! `<recording-id>.session.json`: a self-describing sidecar next to the
//! track files, so a recording can be recovered even when the last SQLite
//! commit was lost. Written atomically (temp file + rename) on every state
//! change and track event.

use std::path::{Path, PathBuf};

use dint_core::{RecordingKind, RecordingState, StopReason, TrackEventKind, TrackKind};
use serde::{Deserialize, Serialize};

use crate::error::{CaptureError, CaptureResult};
use crate::wav::{WavFormat, part_path, repair_wav};

/// Bumped when the format changes incompatibly. Version N+1 must still read N.
pub const MANIFEST_VERSION: u32 = 1;

/// Status of one track (`tracks.status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackStatus {
    Active,
    /// Source lost or switched; the file keeps running with silence.
    Degraded,
    Ended,
    Failed,
}

impl TrackStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Degraded => "degraded",
            Self::Ended => "ended",
            Self::Failed => "failed",
        }
    }
}

/// One appended track event (`track_events` row).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackEvent {
    /// `None` = the whole recording.
    pub track: Option<TrackKind>,
    /// Nanoseconds since `t0` of the recording clock.
    pub clock_ns: u64,
    /// Position in the track file, when known.
    #[serde(default)]
    pub media_ms: Option<u64>,
    pub kind: TrackEventKind,
    /// JSON details, never content or transcript text.
    #[serde(default)]
    pub detail: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ManifestTrack {
    pub kind: TrackKind,
    /// Final file name (the file is `<path>.part` until finalized).
    pub path: PathBuf,
    /// Capability id of the source, e.g. `io.dint.microphone/default`.
    pub source: String,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub device_name: Option<String>,
    pub status: TrackStatus,
    #[serde(default)]
    pub start_offset_ns: u64,
    /// Audio tracks.
    #[serde(default)]
    pub sample_rate: Option<u32>,
    #[serde(default)]
    pub wav_format: Option<WavFormat>,
    /// Video tracks: frames per second as `num/den`.
    #[serde(default)]
    pub fps: Option<(u32, u32)>,
    #[serde(default)]
    pub finalized: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionManifest {
    pub version: u32,
    pub recording_id: String,
    #[serde(default)]
    pub request_id: Option<String>,
    pub kind: RecordingKind,
    pub state: RecordingState,
    /// Wall clock (unix ms) when the session started arming.
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// Recording clock at `t0` (start of Recording); `None` while arming.
    #[serde(default)]
    pub t0_clock_ns: Option<u64>,
    /// Total paused time so far.
    #[serde(default)]
    pub paused_ns: u64,
    #[serde(default)]
    pub stop_reason: Option<StopReason>,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub recovered: bool,
    pub tracks: Vec<ManifestTrack>,
    #[serde(default)]
    pub events: Vec<TrackEvent>,
}

impl SessionManifest {
    /// `<dir>/<recording-id>.session.json`
    pub fn path_in(dir: &Path, recording_id: &str) -> PathBuf {
        dir.join(format!("{recording_id}.session.json"))
    }

    pub fn load(path: &Path) -> CaptureResult<Self> {
        let m: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        if m.version > MANIFEST_VERSION {
            return Err(CaptureError::Config(format!(
                "session manifest version {} is newer than supported",
                m.version
            )));
        }
        Ok(m)
    }

    /// Atomic write: temp file, fsync, rename.
    pub fn save(&self, path: &Path) -> CaptureResult<()> {
        use std::io::Write;
        let tmp = path.with_extension("json.tmp");
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&serde_json::to_vec_pretty(self)?)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

/// `*.session.json` files in `dir` (not recursive).
pub fn find_manifests(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let p = entry?.path();
        if p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".session.json")) {
            out.push(p);
        }
    }
    out.sort();
    Ok(out)
}

/// What happened to one track during recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackRecovery {
    /// Already finalized before the crash.
    Intact {
        path: PathBuf,
    },
    /// WAV header repaired and `.part` renamed.
    Repaired {
        path: PathBuf,
        duration_ms: u64,
    },
    /// Video (or other) track that another crate must repair (fMP4 truncation).
    External {
        kind: TrackKind,
        part: PathBuf,
        path: PathBuf,
    },
    Missing {
        path: PathBuf,
    },
    Failed {
        path: PathBuf,
        error: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecoveryReport {
    pub manifest: SessionManifest,
    pub tracks: Vec<TrackRecovery>,
    /// The session was active and has been moved to Done/Failed.
    pub was_interrupted: bool,
}

/// Recover a session after a crash: active sessions become `Interrupted`,
/// audio tracks get their WAV header fixed and are renamed, then the session
/// becomes `Done` (with `recovered = true`) when at least one audio track
/// survived, else `Failed`. Sessions that were not active are left alone.
pub fn recover_session(manifest_path: &Path) -> CaptureResult<RecoveryReport> {
    let mut m = SessionManifest::load(manifest_path)?;
    if !m.state.is_active() && m.state != RecordingState::Interrupted {
        return Ok(RecoveryReport { manifest: m, tracks: Vec::new(), was_interrupted: false });
    }
    // Arming never recorded anything: nothing to keep.
    if m.state == RecordingState::Arming
        || (m.state == RecordingState::Interrupted && m.t0_clock_ns.is_none())
    {
        m.state = dint_core::transition(RecordingState::Interrupted, dint_core::RecordingEvent::Discard)?;
        for t in &m.tracks {
            let _ = std::fs::remove_file(part_path(&t.path));
        }
        let _ = std::fs::remove_file(manifest_path);
        return Ok(RecoveryReport { manifest: m, tracks: Vec::new(), was_interrupted: true });
    }
    if m.state.is_active() {
        m.state = dint_core::transition(m.state, dint_core::RecordingEvent::Crashed)?;
        m.save(manifest_path)?;
    }

    let mut reports = Vec::new();
    let mut any_ok = false;
    for t in &mut m.tracks {
        let part = part_path(&t.path);
        if t.finalized || (!part.exists() && t.path.exists()) {
            any_ok = true;
            t.finalized = true;
            reports.push(TrackRecovery::Intact { path: t.path.clone() });
            continue;
        }
        if !t.kind.is_audio() {
            reports.push(TrackRecovery::External { kind: t.kind, part, path: t.path.clone() });
            continue;
        }
        if !part.exists() {
            t.status = TrackStatus::Failed;
            reports.push(TrackRecovery::Missing { path: t.path.clone() });
            continue;
        }
        match repair_wav(&part).and_then(|r| {
            std::fs::rename(&part, &t.path)?;
            Ok(r)
        }) {
            Ok(r) => {
                any_ok = true;
                t.finalized = true;
                if t.status == TrackStatus::Active {
                    t.status = TrackStatus::Ended;
                }
                reports.push(TrackRecovery::Repaired { path: t.path.clone(), duration_ms: r.duration_ms });
            }
            Err(e) => {
                t.status = TrackStatus::Failed;
                reports.push(TrackRecovery::Failed { path: t.path.clone(), error: e.to_string() });
            }
        }
    }
    let has_external = reports.iter().any(|r| matches!(r, TrackRecovery::External { .. }));
    if !has_external {
        m.state = dint_core::transition(m.state, dint_core::RecordingEvent::Recovered(any_ok))?;
        m.recovered = any_ok;
        m.stop_reason.get_or_insert(StopReason::Recovered);
    }
    m.updated_at_ms = now_ms();
    m.save(manifest_path)?;
    Ok(RecoveryReport { manifest: m, tracks: reports, was_interrupted: true })
}

pub(crate) fn now_ms() -> i64 {
    (dint_core::now().unix_timestamp_nanos() / 1_000_000) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(dir: &Path, state: RecordingState) -> SessionManifest {
        SessionManifest {
            version: MANIFEST_VERSION,
            recording_id: "r1".into(),
            request_id: None,
            kind: RecordingKind::Audio,
            state,
            created_at_ms: 1,
            updated_at_ms: 1,
            t0_clock_ns: Some(0),
            paused_ns: 0,
            stop_reason: None,
            error_code: None,
            recovered: false,
            tracks: vec![ManifestTrack {
                kind: TrackKind::Microphone,
                path: dir.join("r1-microphone.wav"),
                source: "io.dint.microphone/default".into(),
                device_id: None,
                device_name: None,
                status: TrackStatus::Active,
                start_offset_ns: 0,
                sample_rate: Some(16_000),
                wav_format: Some(WavFormat::F32),
                fps: None,
                finalized: false,
            }],
            events: vec![],
        }
    }

    #[test]
    fn roundtrip_and_find() {
        let dir = tempfile::tempdir().unwrap();
        let m = manifest(dir.path(), RecordingState::Recording);
        let p = SessionManifest::path_in(dir.path(), "r1");
        m.save(&p).unwrap();
        assert_eq!(SessionManifest::load(&p).unwrap(), m);
        assert_eq!(find_manifests(dir.path()).unwrap(), vec![p]);
    }

    #[test]
    fn newer_version_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manifest(dir.path(), RecordingState::Recording);
        m.version = MANIFEST_VERSION + 1;
        let p = dir.path().join("x.session.json");
        m.save(&p).unwrap();
        assert!(SessionManifest::load(&p).is_err());
    }

    #[test]
    fn missing_part_file_fails_session() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("r1.session.json");
        manifest(dir.path(), RecordingState::Paused).save(&p).unwrap();
        let r = recover_session(&p).unwrap();
        assert!(r.was_interrupted);
        assert_eq!(r.manifest.state, RecordingState::Failed);
        assert!(matches!(r.tracks[0], TrackRecovery::Missing { .. }));
    }

    #[test]
    fn done_session_is_untouched_and_arming_is_discarded() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("r1.session.json");
        manifest(dir.path(), RecordingState::Done).save(&p).unwrap();
        assert!(!recover_session(&p).unwrap().was_interrupted);

        let mut m = manifest(dir.path(), RecordingState::Arming);
        m.t0_clock_ns = None;
        m.save(&p).unwrap();
        std::fs::write(part_path(&m.tracks[0].path), b"x").unwrap();
        let r = recover_session(&p).unwrap();
        assert_eq!(r.manifest.state, RecordingState::Idle);
        assert!(!p.exists() && !part_path(&m.tracks[0].path).exists());
    }

    #[test]
    fn video_tracks_are_left_to_the_video_crate() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("r1.session.json");
        let mut m = manifest(dir.path(), RecordingState::Recording);
        m.tracks[0].kind = TrackKind::Screen;
        m.save(&p).unwrap();
        let r = recover_session(&p).unwrap();
        assert!(matches!(r.tracks[0], TrackRecovery::External { kind: TrackKind::Screen, .. }));
        assert_eq!(r.manifest.state, RecordingState::Interrupted);
    }
}
