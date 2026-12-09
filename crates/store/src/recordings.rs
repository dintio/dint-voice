//! Recording sessions (audio meetings, screen/camera video), their tracks,
//! video files and per-track events (gaps, pauses, device switches).

use dint_core::{AudioFile, Id, Meeting};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::Store;
use crate::convert::{from_ts, get_id, get_opt_id, key, opt_key, row_enum, text_enum, ts};
use crate::{Error, Result};

text_enum! {
    /// What a session records.
    pub enum RecordingKind {
        /// Audio only (dictation-length or voice memo).
        Audio = "audio",
        Screen = "screen",
        Camera = "camera",
        ScreenCamera = "screen_camera",
        /// Audio meeting: microphone + system audio.
        Meeting = "meeting",
    }
}

text_enum! {
    /// Fine-grained session state (`meetings.status` stays the coarse overview).
    pub enum RecordingState {
        Arming = "arming",
        Recording = "recording",
        Paused = "paused",
        Finalizing = "finalizing",
        Done = "done",
        Failed = "failed",
        Interrupted = "interrupted",
    }
}

impl RecordingState {
    /// States covered by the `recordings_one_active` unique index.
    pub const ACTIVE: [Self; 4] = [Self::Arming, Self::Recording, Self::Paused, Self::Finalizing];

    pub fn is_active(self) -> bool {
        Self::ACTIVE.contains(&self)
    }
}

/// Why a session stopped: the same type (and text values) as the capture
/// state machine, so no conversion is needed.
pub use dint_core::StopReason;

text_enum! {
    /// Kind of a recorded track. (Audio-only `dint_core::Track` maps onto the first three.)
    pub enum TrackKind {
        Microphone = "microphone",
        System = "system",
        Mixed = "mixed",
        Screen = "screen",
        Camera = "camera",
    }
}

// --- the one place that converts between capture (`dint_core`) and store enums ---
//
// `RecordingState` and `TrackKind` stay separate types: core has an extra `Idle`
// state that is never stored, and core spells the camera track `"webcam"` while
// the `recording_tracks.kind` column says `"camera"`.

impl TryFrom<dint_core::RecordingState> for RecordingState {
    /// `Idle` has no row representation.
    type Error = dint_core::RecordingState;

    fn try_from(s: dint_core::RecordingState) -> std::result::Result<Self, Self::Error> {
        use dint_core::RecordingState as C;
        Ok(match s {
            C::Idle => return Err(s),
            C::Arming => Self::Arming,
            C::Recording => Self::Recording,
            C::Paused => Self::Paused,
            C::Finalizing => Self::Finalizing,
            C::Done => Self::Done,
            C::Failed => Self::Failed,
            C::Interrupted => Self::Interrupted,
        })
    }
}

impl From<RecordingState> for dint_core::RecordingState {
    fn from(s: RecordingState) -> Self {
        match s {
            RecordingState::Arming => Self::Arming,
            RecordingState::Recording => Self::Recording,
            RecordingState::Paused => Self::Paused,
            RecordingState::Finalizing => Self::Finalizing,
            RecordingState::Done => Self::Done,
            RecordingState::Failed => Self::Failed,
            RecordingState::Interrupted => Self::Interrupted,
        }
    }
}

impl From<dint_core::TrackKind> for TrackKind {
    fn from(k: dint_core::TrackKind) -> Self {
        use dint_core::TrackKind as C;
        match k {
            C::Microphone => Self::Microphone,
            C::System => Self::System,
            C::Mixed => Self::Mixed,
            C::Screen => Self::Screen,
            C::Camera => Self::Camera,
        }
    }
}

impl From<TrackKind> for dint_core::TrackKind {
    fn from(k: TrackKind) -> Self {
        match k {
            TrackKind::Microphone => Self::Microphone,
            TrackKind::System => Self::System,
            TrackKind::Mixed => Self::Mixed,
            TrackKind::Screen => Self::Screen,
            TrackKind::Camera => Self::Camera,
        }
    }
}

text_enum! {
    pub enum TrackStatus {
        Active = "active",
        Degraded = "degraded",
        Ended = "ended",
        Failed = "failed",
    }
}

text_enum! {
    pub enum TrackEventKind {
        Pause = "pause",
        Resume = "resume",
        GapStart = "gap_start",
        GapEnd = "gap_end",
        DeviceLost = "device_lost",
        DeviceSwitch = "device_switch",
        Sync = "sync",
        Silence = "silence",
        Clipping = "clipping",
        DroppedFrames = "dropped_frames",
        Sleep = "sleep",
        Wake = "wake",
        PermissionRevoked = "permission_revoked",
    }
}

text_enum! {
    pub enum VideoContainer {
        Mp4 = "mp4",
        Mkv = "mkv",
        Webm = "webm",
        Mov = "mov",
    }
}

/// One recording session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recording {
    pub id: Id<Recording>,
    pub meeting: Option<Id<Meeting>>,
    pub kind: RecordingKind,
    pub state: RecordingState,
    /// This device (sync key); the one-active rule is per device.
    pub device_id: String,
    /// Idempotency key of the start command (hotkey, tray, CLI, deep link).
    pub request_id: Option<Uuid>,
    pub meeting_offset_ms: u64,
    pub started_at: OffsetDateTime,
    pub ended_at: Option<OffsetDateTime>,
    /// Recorded duration without pauses.
    pub duration_ms: u64,
    pub stop_reason: Option<StopReason>,
    pub error_code: Option<String>,
    pub recovered: bool,
    pub max_av_drift_ms: Option<i64>,
    pub updated_at: OffsetDateTime,
}

impl Recording {
    /// New session in `Arming` state, started now.
    pub fn new(kind: RecordingKind, device_id: impl Into<String>) -> Self {
        let now = dint_core::now();
        Self {
            id: Id::new(),
            meeting: None,
            kind,
            state: RecordingState::Arming,
            device_id: device_id.into(),
            request_id: None,
            meeting_offset_ms: 0,
            started_at: now,
            ended_at: None,
            duration_ms: 0,
            stop_reason: None,
            error_code: None,
            recovered: false,
            max_av_drift_ms: None,
            updated_at: now,
        }
    }
}

/// Result of [`Store::start_recording`].
#[derive(Debug, Clone, PartialEq)]
pub enum StartOutcome {
    /// The row was inserted.
    Started(Recording),
    /// A session with the same `request_id` already exists (idempotent retry).
    Existing(Recording),
}

impl StartOutcome {
    pub fn recording(&self) -> &Recording {
        match self {
            Self::Started(r) | Self::Existing(r) => r,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordingTrack {
    pub id: Id<RecordingTrack>,
    pub recording: Id<Recording>,
    pub kind: TrackKind,
    pub audio_file: Option<Id<AudioFile>>,
    pub video_file: Option<Id<VideoFile>>,
    /// Capability id, e.g. `io.dint.microphone/default`.
    pub source: String,
    pub device_id: Option<String>,
    pub device_name: Option<String>,
    pub start_offset_ns: i64,
    pub status: TrackStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VideoFile {
    pub id: Id<VideoFile>,
    pub recording: Id<Recording>,
    /// Relative to the media root, e.g. `video/2026/12/<id>-screen.mp4`.
    pub relative_path: String,
    pub container: VideoContainer,
    pub codec: String,
    pub encoder: String,
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub duration_ms: u64,
    pub bytes: u64,
    pub sha256: Option<String>,
    pub created_at: OffsetDateTime,
}

/// Gap, pause, device switch or sync point. `detail` is JSON without content.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackEvent {
    /// Assigned by the database; ignored on insert.
    pub seq: i64,
    pub recording: Id<Recording>,
    /// `None` = the whole recording.
    pub track: Option<Id<RecordingTrack>>,
    pub clock_ns: i64,
    pub media_ms: Option<i64>,
    pub kind: TrackEventKind,
    pub detail: serde_json::Value,
}

const REC_COLUMNS: &str = "id, meeting_id, kind, state, device_id, request_id, meeting_offset_ms, started_at, \
     ended_at, duration_ms, stop_reason, error_code, recovered, max_av_drift_ms, updated_at";
const TRACK_COLUMNS: &str = "id, recording_id, kind, audio_file_id, video_file_id, source, device_id, \
     device_name, start_offset_ns, status";
const VIDEO_COLUMNS: &str = "id, recording_id, relative_path, container, codec, encoder, width, height, \
     fps_num, fps_den, duration_ms, bytes, sha256, created_at";

impl Store {
    /// Insert a new session. Idempotent on `request_id`; refuses a second
    /// active session on the same device with [`Error::AlreadyRecording`].
    pub fn start_recording(&self, r: &Recording) -> Result<StartOutcome> {
        let tx = self.conn.unchecked_transaction()?;
        if let Some(req) = r.request_id {
            let existing = tx
                .query_row(
                    &format!("SELECT {REC_COLUMNS} FROM recordings WHERE request_id = ?1"),
                    [req.as_bytes().as_slice()],
                    read_recording,
                )
                .optional()?;
            if let Some(existing) = existing {
                return Ok(StartOutcome::Existing(existing));
            }
        }
        if r.state.is_active() {
            let active: Option<Id<Recording>> = tx
                .query_row(
                    "SELECT id FROM recordings WHERE device_id = ?1
                     AND state IN ('arming', 'recording', 'paused', 'finalizing')",
                    [&r.device_id],
                    |row| get_id(row, 0),
                )
                .optional()?;
            if let Some(active) = active {
                return Err(Error::AlreadyRecording { active: active.uuid() });
            }
        }
        let inserted = tx.execute(
            &format!(
                "INSERT INTO recordings ({REC_COLUMNS})
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)"
            ),
            params![
                key(r.id),
                opt_key(r.meeting),
                r.kind.as_str(),
                r.state.as_str(),
                r.device_id,
                r.request_id.map(|u| u.as_bytes().to_vec()),
                r.meeting_offset_ms as i64,
                ts(r.started_at),
                r.ended_at.map(ts),
                r.duration_ms as i64,
                r.stop_reason.map(StopReason::as_str),
                r.error_code,
                r.recovered,
                r.max_av_drift_ms,
                ts(r.updated_at),
            ],
        );
        match inserted {
            Ok(_) => {}
            // Lost a race with another writer: report the winner.
            Err(rusqlite::Error::SqliteFailure(e, _))
                if e.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                drop(tx);
                if let Some(active) = self.active_recording(&r.device_id)? {
                    return Err(Error::AlreadyRecording { active: active.id.uuid() });
                }
                return Err(rusqlite::Error::SqliteFailure(e, None).into());
            }
            Err(e) => return Err(e.into()),
        }
        tx.commit()?;
        Ok(StartOutcome::Started(r.clone()))
    }

    pub fn recording(&self, id: Id<Recording>) -> Result<Option<Recording>> {
        self.conn
            .query_row(
                &format!("SELECT {REC_COLUMNS} FROM recordings WHERE id = ?1"),
                [key(id)],
                read_recording,
            )
            .optional()
            .map_err(Error::from)
    }

    /// The active session on this device, if any.
    pub fn active_recording(&self, device_id: &str) -> Result<Option<Recording>> {
        self.conn
            .query_row(
                &format!(
                    "SELECT {REC_COLUMNS} FROM recordings WHERE device_id = ?1
                     AND state IN ('arming', 'recording', 'paused', 'finalizing')"
                ),
                [device_id],
                read_recording,
            )
            .optional()
            .map_err(Error::from)
    }

    pub fn recordings_for_meeting(&self, meeting: Id<Meeting>) -> Result<Vec<Recording>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {REC_COLUMNS} FROM recordings WHERE meeting_id = ?1 ORDER BY meeting_offset_ms, started_at"
        ))?;
        let rows = stmt.query_map([key(meeting)], read_recording)?;
        rows.collect::<rusqlite::Result<_>>().map_err(Error::from)
    }

    pub fn recent_recordings(&self, limit: u32) -> Result<Vec<Recording>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {REC_COLUMNS} FROM recordings ORDER BY started_at DESC LIMIT ?1"
        ))?;
        let rows = stmt.query_map([limit], read_recording)?;
        rows.collect::<rusqlite::Result<_>>().map_err(Error::from)
    }

    /// Move a session to another state (e.g. `Arming → Recording`, `Recording ↔ Paused`).
    /// Moving into an active state fails with [`Error::AlreadyRecording`] if another one is active.
    pub fn set_recording_state(&self, id: Id<Recording>, state: RecordingState) -> Result<()> {
        let res = self.conn.execute(
            "UPDATE recordings SET state = ?2, updated_at = ?3 WHERE id = ?1",
            params![key(id), state.as_str(), ts(dint_core::now())],
        );
        self.map_active_conflict(id, res)
    }

    /// Finish a session: final state, reason, duration and `ended_at = now`.
    pub fn finish_recording(
        &self,
        id: Id<Recording>,
        state: RecordingState,
        reason: Option<StopReason>,
        duration_ms: u64,
        error_code: Option<&str>,
    ) -> Result<()> {
        let now = ts(dint_core::now());
        let res = self.conn.execute(
            "UPDATE recordings SET state = ?2, stop_reason = ?3, duration_ms = ?4, error_code = ?5,
                ended_at = COALESCE(ended_at, ?6), updated_at = ?6 WHERE id = ?1",
            params![
                key(id),
                state.as_str(),
                reason.map(StopReason::as_str),
                duration_ms as i64,
                error_code,
                now
            ],
        );
        self.map_active_conflict(id, res)
    }

    /// Mark an interrupted session as recovered (after `.part` files were repaired).
    pub fn mark_recording_recovered(&self, id: Id<Recording>, duration_ms: u64) -> Result<()> {
        self.conn.execute(
            "UPDATE recordings SET state = 'done', recovered = 1, stop_reason = 'recovered',
                duration_ms = ?2, ended_at = COALESCE(ended_at, ?3), updated_at = ?3 WHERE id = ?1",
            params![key(id), duration_ms as i64, ts(dint_core::now())],
        )?;
        Ok(())
    }

    pub fn set_recording_drift(&self, id: Id<Recording>, max_av_drift_ms: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE recordings SET max_av_drift_ms = ?2, updated_at = ?3 WHERE id = ?1",
            params![key(id), max_av_drift_ms, ts(dint_core::now())],
        )?;
        Ok(())
    }

    fn map_active_conflict(&self, id: Id<Recording>, res: rusqlite::Result<usize>) -> Result<()> {
        match res {
            Ok(_) => Ok(()),
            Err(rusqlite::Error::SqliteFailure(e, msg))
                if e.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                let device: Option<String> = self
                    .conn
                    .query_row("SELECT device_id FROM recordings WHERE id = ?1", [key(id)], |r| r.get(0))
                    .optional()?;
                if let Some(active) = device.map(|d| self.active_recording(&d)).transpose()?.flatten() {
                    return Err(Error::AlreadyRecording { active: active.id.uuid() });
                }
                Err(rusqlite::Error::SqliteFailure(e, msg).into())
            }
            Err(e) => Err(e.into()),
        }
    }

    // --- tracks -----------------------------------------------------------

    pub fn insert_track(&self, t: &RecordingTrack) -> Result<()> {
        self.conn.execute(
            &format!("INSERT INTO tracks ({TRACK_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)"),
            params![
                key(t.id),
                key(t.recording),
                t.kind.as_str(),
                opt_key(t.audio_file),
                opt_key(t.video_file),
                t.source,
                t.device_id,
                t.device_name,
                t.start_offset_ns,
                t.status.as_str(),
            ],
        )?;
        Ok(())
    }

    pub fn set_track_status(&self, id: Id<RecordingTrack>, status: TrackStatus) -> Result<()> {
        self.conn
            .execute("UPDATE tracks SET status = ?2 WHERE id = ?1", params![key(id), status.as_str()])?;
        Ok(())
    }

    /// Record a device switch on a track (new device id + name).
    pub fn set_track_device(&self, id: Id<RecordingTrack>, device_id: &str, device_name: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE tracks SET device_id = ?2, device_name = ?3 WHERE id = ?1",
            params![key(id), device_id, device_name],
        )?;
        Ok(())
    }

    pub fn set_track_files(
        &self,
        id: Id<RecordingTrack>,
        audio: Option<Id<AudioFile>>,
        video: Option<Id<VideoFile>>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE tracks SET audio_file_id = ?2, video_file_id = ?3 WHERE id = ?1",
            params![key(id), opt_key(audio), opt_key(video)],
        )?;
        Ok(())
    }

    pub fn tracks(&self, recording: Id<Recording>) -> Result<Vec<RecordingTrack>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {TRACK_COLUMNS} FROM tracks WHERE recording_id = ?1 ORDER BY id"
        ))?;
        let rows = stmt.query_map([key(recording)], |r| {
            Ok(RecordingTrack {
                id: get_id(r, 0)?,
                recording: get_id(r, 1)?,
                kind: row_enum(r, 2, "tracks.kind", TrackKind::parse)?,
                audio_file: get_opt_id(r, 3)?,
                video_file: get_opt_id(r, 4)?,
                source: r.get(5)?,
                device_id: r.get(6)?,
                device_name: r.get(7)?,
                start_offset_ns: r.get(8)?,
                status: row_enum(r, 9, "tracks.status", TrackStatus::parse)?,
            })
        })?;
        rows.collect::<rusqlite::Result<_>>().map_err(Error::from)
    }

    // --- video files ------------------------------------------------------

    pub fn insert_video_file(&self, v: &VideoFile) -> Result<()> {
        self.conn.execute(
            &format!(
                "INSERT INTO video_files ({VIDEO_COLUMNS})
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)"
            ),
            params![
                key(v.id),
                key(v.recording),
                v.relative_path,
                v.container.as_str(),
                v.codec,
                v.encoder,
                v.width,
                v.height,
                v.fps_num,
                v.fps_den,
                v.duration_ms as i64,
                v.bytes as i64,
                v.sha256,
                ts(v.created_at),
            ],
        )?;
        Ok(())
    }

    /// Set duration, size and hash once the file is closed.
    pub fn finalize_video_file(
        &self,
        id: Id<VideoFile>,
        duration_ms: u64,
        bytes: u64,
        sha256: &str,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE video_files SET duration_ms = ?2, bytes = ?3, sha256 = ?4 WHERE id = ?1",
            params![key(id), duration_ms as i64, bytes as i64, sha256],
        )?;
        Ok(())
    }

    pub fn video_files(&self, recording: Id<Recording>) -> Result<Vec<VideoFile>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {VIDEO_COLUMNS} FROM video_files WHERE recording_id = ?1 ORDER BY created_at, id"
        ))?;
        let rows = stmt.query_map([key(recording)], |r| {
            Ok(VideoFile {
                id: get_id(r, 0)?,
                recording: get_id(r, 1)?,
                relative_path: r.get(2)?,
                container: row_enum(r, 3, "video_files.container", VideoContainer::parse)?,
                codec: r.get(4)?,
                encoder: r.get(5)?,
                width: r.get(6)?,
                height: r.get(7)?,
                fps_num: r.get(8)?,
                fps_den: r.get(9)?,
                duration_ms: r.get::<_, i64>(10)? as u64,
                bytes: r.get::<_, i64>(11)? as u64,
                sha256: r.get(12)?,
                created_at: from_ts(r.get(13)?),
            })
        })?;
        rows.collect::<rusqlite::Result<_>>().map_err(Error::from)
    }

    // --- track events -----------------------------------------------------

    /// Append an event; returns its sequence number.
    pub fn insert_track_event(&self, e: &TrackEvent) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO track_events (recording_id, track_id, clock_ns, media_ms, kind, detail)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                key(e.recording),
                opt_key(e.track),
                e.clock_ns,
                e.media_ms,
                e.kind.as_str(),
                serde_json::to_string(&e.detail)?,
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Events of a recording in clock order.
    pub fn track_events(&self, recording: Id<Recording>) -> Result<Vec<TrackEvent>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT seq, recording_id, track_id, clock_ns, media_ms, kind, detail FROM track_events
             WHERE recording_id = ?1 ORDER BY clock_ns, seq",
        )?;
        let rows = stmt.query_map([key(recording)], |r| {
            let detail: String = r.get(6)?;
            Ok(TrackEvent {
                seq: r.get(0)?,
                recording: get_id(r, 1)?,
                track: get_opt_id(r, 2)?,
                clock_ns: r.get(3)?,
                media_ms: r.get(4)?,
                kind: row_enum(r, 5, "track_events.kind", TrackEventKind::parse)?,
                detail: serde_json::from_str(&detail).unwrap_or(serde_json::Value::Null),
            })
        })?;
        rows.collect::<rusqlite::Result<_>>().map_err(Error::from)
    }
}

fn read_recording(r: &rusqlite::Row<'_>) -> rusqlite::Result<Recording> {
    let request: Option<Vec<u8>> = r.get(5)?;
    let stop: Option<String> = r.get(10)?;
    Ok(Recording {
        id: get_id(r, 0)?,
        meeting: get_opt_id(r, 1)?,
        kind: row_enum(r, 2, "recordings.kind", RecordingKind::parse)?,
        state: row_enum(r, 3, "recordings.state", RecordingState::parse)?,
        device_id: r.get(4)?,
        request_id: request.and_then(|b| Uuid::from_slice(&b).ok()),
        meeting_offset_ms: r.get::<_, i64>(6)? as u64,
        started_at: from_ts(r.get(7)?),
        ended_at: r.get::<_, Option<i64>>(8)?.map(from_ts),
        duration_ms: r.get::<_, i64>(9)? as u64,
        stop_reason: stop.as_deref().and_then(StopReason::parse),
        error_code: r.get(11)?,
        recovered: r.get(12)?,
        max_av_drift_ms: r.get(13)?,
        updated_at: from_ts(r.get(14)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_conversions_round_trip() {
        for &c in dint_core::RecordingState::ALL {
            match RecordingState::try_from(c) {
                Ok(s) => {
                    assert_eq!(s.as_str(), c.as_str());
                    assert_eq!(dint_core::RecordingState::from(s), c);
                }
                Err(e) => assert_eq!(e, dint_core::RecordingState::Idle),
            }
        }
        for &c in dint_core::TrackKind::ALL {
            let s = TrackKind::from(c);
            assert_eq!(dint_core::TrackKind::from(s), c);
        }
        assert_eq!(TrackKind::from(dint_core::TrackKind::Camera).as_str(), "camera");
        // One StopReason type for both layers; the column check lists the same values.
        for &r in StopReason::ALL {
            assert!(
                ["user", "disk_full", "all_sources_lost", "sleep", "shutdown", "error", "recovered"]
                    .contains(&r.as_str())
            );
        }
    }
    use crate::jobs::JobKind;
    use crate::meetings::tests::meeting;

    fn rec(device: &str) -> Recording {
        let mut r = Recording::new(RecordingKind::Meeting, device);
        r.state = RecordingState::Recording;
        r
    }

    #[test]
    fn only_one_active_recording_per_device() {
        let s = Store::open_in_memory().unwrap();
        let a = rec("mac-1");
        assert!(matches!(s.start_recording(&a).unwrap(), StartOutcome::Started(_)));

        let b = rec("mac-1");
        match s.start_recording(&b) {
            Err(Error::AlreadyRecording { active }) => assert_eq!(active, a.id.uuid()),
            other => panic!("expected AlreadyRecording, got {other:?}"),
        }
        // Another device is fine (synced rows).
        s.start_recording(&rec("phone")).unwrap();

        // The partial unique index itself also guards against raw inserts.
        let raw = s.conn.execute(
            "INSERT INTO recordings (id, kind, state, device_id, started_at, updated_at)
             VALUES (?1, 'audio', 'paused', 'mac-1', 0, 0)",
            [key(Id::<Recording>::new())],
        );
        assert!(raw.is_err());

        s.finish_recording(a.id, RecordingState::Done, Some(StopReason::User), 60_000, None).unwrap();
        let done = s.recording(a.id).unwrap().unwrap();
        assert_eq!(done.state, RecordingState::Done);
        assert_eq!(done.stop_reason, Some(StopReason::User));
        assert!(done.ended_at.is_some());
        assert!(s.active_recording("mac-1").unwrap().is_none());

        s.start_recording(&b).unwrap();
        assert_eq!(s.active_recording("mac-1").unwrap().unwrap().id, b.id);

        // Re-activating the finished one conflicts.
        assert!(matches!(
            s.set_recording_state(a.id, RecordingState::Paused),
            Err(Error::AlreadyRecording { .. })
        ));
    }

    #[test]
    fn start_is_idempotent_on_request_id() {
        let s = Store::open_in_memory().unwrap();
        let req = Uuid::now_v7();
        let mut a = rec("mac");
        a.request_id = Some(req);
        s.start_recording(&a).unwrap();
        let mut again = rec("mac");
        again.request_id = Some(req);
        match s.start_recording(&again).unwrap() {
            StartOutcome::Existing(r) => assert_eq!(r.id, a.id),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn tracks_files_and_events() {
        let s = Store::open_in_memory().unwrap();
        let m = meeting();
        s.insert_meeting(&m).unwrap();
        let mut r = rec("mac");
        r.kind = RecordingKind::Screen;
        r.meeting = Some(m.id);
        s.start_recording(&r).unwrap();

        let v = VideoFile {
            id: Id::new(),
            recording: r.id,
            relative_path: "video/2026/12/x-screen.mp4".into(),
            container: VideoContainer::Mp4,
            codec: "h264".into(),
            encoder: "h264_videotoolbox".into(),
            width: 1920,
            height: 1080,
            fps_num: 30,
            fps_den: 1,
            duration_ms: 0,
            bytes: 0,
            sha256: None,
            created_at: dint_core::now(),
        };
        s.insert_video_file(&v).unwrap();
        s.finalize_video_file(v.id, 1000, 4096, "abc").unwrap();
        let screen = RecordingTrack {
            id: Id::new(),
            recording: r.id,
            kind: TrackKind::Screen,
            audio_file: None,
            video_file: Some(v.id),
            source: "io.dint.screen-macos/main".into(),
            device_id: None,
            device_name: None,
            start_offset_ns: 0,
            status: TrackStatus::Active,
        };
        let mic = RecordingTrack {
            id: Id::new(),
            kind: TrackKind::Microphone,
            video_file: None,
            source: "io.dint.microphone/default".into(),
            device_id: Some("usb-1".into()),
            device_name: Some("Jabra".into()),
            ..screen.clone()
        };
        s.insert_track(&screen).unwrap();
        s.insert_track(&mic).unwrap();
        s.set_track_status(mic.id, TrackStatus::Degraded).unwrap();
        s.set_track_device(mic.id, "builtin", "MacBook-microfoon").unwrap();

        for (clock, kind) in [
            (3_000, TrackEventKind::GapEnd),
            (1_000, TrackEventKind::DeviceLost),
            (2_000, TrackEventKind::GapStart),
        ] {
            s.insert_track_event(&TrackEvent {
                seq: 0,
                recording: r.id,
                track: Some(mic.id),
                clock_ns: clock,
                media_ms: Some(clock / 1000),
                kind,
                detail: serde_json::json!({ "device": "usb-1" }),
            })
            .unwrap();
        }
        s.insert_track_event(&TrackEvent {
            seq: 0,
            recording: r.id,
            track: None,
            clock_ns: 4_000,
            media_ms: None,
            kind: TrackEventKind::Pause,
            detail: serde_json::json!({}),
        })
        .unwrap();

        let events = s.track_events(r.id).unwrap();
        assert_eq!(
            events.iter().map(|e| e.kind).collect::<Vec<_>>(),
            [
                TrackEventKind::DeviceLost,
                TrackEventKind::GapStart,
                TrackEventKind::GapEnd,
                TrackEventKind::Pause
            ]
        );
        let tracks = s.tracks(r.id).unwrap();
        assert_eq!(tracks.len(), 2);
        let mic_row = tracks.iter().find(|t| t.id == mic.id).unwrap();
        assert_eq!(mic_row.status, TrackStatus::Degraded);
        assert_eq!(mic_row.device_name.as_deref(), Some("MacBook-microfoon"));
        assert_eq!(s.video_files(r.id).unwrap()[0].bytes, 4096);
        assert_eq!(s.recordings_for_meeting(m.id).unwrap().len(), 1);

        // Deleting the meeting cascades to recordings, tracks, files and events.
        s.delete_meeting(m.id).unwrap();
        assert!(s.recording(r.id).unwrap().is_none());
        assert!(s.track_events(r.id).unwrap().is_empty());
        assert!(s.tracks(r.id).unwrap().is_empty());
    }

    #[test]
    fn crash_recovery_marks_active_sessions_and_queues_recover_jobs() {
        let s = Store::open_in_memory().unwrap();
        let a = rec("mac");
        s.start_recording(&a).unwrap();
        let mut b = rec("other");
        b.state = RecordingState::Paused;
        s.start_recording(&b).unwrap();
        let mut done = rec("third");
        done.state = RecordingState::Done;
        s.start_recording(&done).unwrap();

        assert_eq!(s.recover_interrupted().unwrap(), 2);
        assert_eq!(s.recording(a.id).unwrap().unwrap().state, RecordingState::Interrupted);
        assert_eq!(s.recording(b.id).unwrap().unwrap().state, RecordingState::Interrupted);
        assert_eq!(s.recording(done.id).unwrap().unwrap().state, RecordingState::Done);
        let jobs = s.jobs_for_subject(a.id.uuid()).unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].kind, JobKind::Recover);

        s.mark_recording_recovered(a.id, 42_000).unwrap();
        let got = s.recording(a.id).unwrap().unwrap();
        assert!(got.recovered);
        assert_eq!(got.stop_reason, Some(StopReason::Recovered));
        // Second run is a no-op.
        assert_eq!(s.recover_interrupted().unwrap(), 0);
    }
}
