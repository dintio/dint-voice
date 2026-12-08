use dint_core::{
    AudioFile, Id, Meeting, MeetingSource, MeetingStatus, Segment, SegmentState, Speaker, Track,
};
use rusqlite::{OptionalExtension, params};
use time::OffsetDateTime;

use crate::Store;
use crate::convert::{from_ts, get_id, get_opt_id, key, opt_key, row_enum, ts};
use crate::{Error, Result};

const MEETING_COLUMNS: &str = "id, title, started_at, ended_at, status, source, notes, updated_at";
const SEGMENT_COLUMNS: &str = "id, meeting_id, track, speaker_id, start_ms, end_ms, text, state";

fn segment_state_str(s: SegmentState) -> &'static str {
    match s {
        SegmentState::Tentative => "tentative",
        SegmentState::Committed => "committed",
        SegmentState::Final => "final",
    }
}

fn parse_segment_state(s: &str) -> Option<SegmentState> {
    match s {
        "tentative" => Some(SegmentState::Tentative),
        "committed" => Some(SegmentState::Committed),
        "final" => Some(SegmentState::Final),
        _ => None,
    }
}

impl Store {
    pub fn insert_meeting(&self, m: &Meeting) -> Result<()> {
        self.conn.execute(
            &format!("INSERT INTO meetings ({MEETING_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"),
            params![
                key(m.id),
                m.title,
                ts(m.started_at),
                m.ended_at.map(ts),
                m.status.as_str(),
                m.source.as_str(),
                m.notes,
                ts(m.updated_at),
            ],
        )?;
        Ok(())
    }

    pub fn set_meeting_status(
        &self,
        id: Id<Meeting>,
        status: MeetingStatus,
        ended_at: Option<OffsetDateTime>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE meetings SET status = ?2, ended_at = COALESCE(?3, ended_at), updated_at = ?4 WHERE id = ?1",
            params![key(id), status.as_str(), ended_at.map(ts), ts(dint_core::now())],
        )?;
        Ok(())
    }

    pub fn update_meeting_notes(&self, id: Id<Meeting>, title: &str, notes: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE meetings SET title = ?2, notes = ?3, updated_at = ?4 WHERE id = ?1",
            params![key(id), title, notes, ts(dint_core::now())],
        )?;
        Ok(())
    }

    pub fn meeting(&self, id: Id<Meeting>) -> Result<Option<Meeting>> {
        self.conn
            .query_row(
                &format!("SELECT {MEETING_COLUMNS} FROM meetings WHERE id = ?1"),
                [key(id)],
                read_meeting,
            )
            .optional()
            .map_err(Error::from)
    }

    pub fn recent_meetings(&self, limit: u32) -> Result<Vec<Meeting>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {MEETING_COLUMNS} FROM meetings ORDER BY started_at DESC LIMIT ?1"
        ))?;
        let rows = stmt.query_map([limit], read_meeting)?;
        rows.collect::<rusqlite::Result<_>>().map_err(Error::from)
    }

    /// Deletes the meeting and (via cascade) its segments, speakers, summaries
    /// and audio rows. Returns the audio paths so the caller can remove files.
    pub fn delete_meeting(&self, id: Id<Meeting>) -> Result<Vec<String>> {
        let tx = self.conn.unchecked_transaction()?;
        let paths = {
            let mut stmt = tx.prepare("SELECT relative_path FROM audio_files WHERE meeting_id = ?1")?;
            stmt.query_map([key(id)], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?
        };
        tx.execute("DELETE FROM meetings WHERE id = ?1", [key(id)])?;
        tx.commit()?;
        Ok(paths)
    }

    pub fn insert_audio_file(&self, a: &AudioFile) -> Result<()> {
        self.conn.execute(
            "INSERT INTO audio_files (id, meeting_id, track, relative_path, sample_rate, channels, duration_ms, sha256, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                key(a.id),
                opt_key(a.meeting),
                a.track.as_str(),
                a.relative_path,
                a.sample_rate,
                a.channels,
                a.duration_ms,
                a.sha256,
                ts(a.created_at),
            ],
        )?;
        Ok(())
    }

    /// Called when a recording file is closed.
    pub fn finalize_audio_file(&self, id: Id<AudioFile>, duration_ms: u64, sha256: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE audio_files SET duration_ms = ?2, sha256 = ?3 WHERE id = ?1",
            params![key(id), duration_ms, sha256],
        )?;
        Ok(())
    }

    pub fn audio_files(&self, meeting: Id<Meeting>) -> Result<Vec<AudioFile>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, meeting_id, track, relative_path, sample_rate, channels, duration_ms, sha256, created_at
             FROM audio_files WHERE meeting_id = ?1 ORDER BY track",
        )?;
        let rows = stmt.query_map([key(meeting)], |r| {
            Ok(AudioFile {
                id: get_id(r, 0)?,
                meeting: get_opt_id(r, 1)?,
                track: row_enum(r, 2, "audio_files.track", Track::parse)?,
                relative_path: r.get(3)?,
                sample_rate: r.get(4)?,
                channels: r.get(5)?,
                duration_ms: r.get(6)?,
                sha256: r.get(7)?,
                created_at: from_ts(r.get(8)?),
            })
        })?;
        rows.collect::<rusqlite::Result<_>>().map_err(Error::from)
    }

    pub fn upsert_speaker(&self, s: &Speaker) -> Result<()> {
        self.conn.execute(
            "INSERT INTO speakers (id, meeting_id, label, display_name) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (meeting_id, label) DO UPDATE SET display_name = excluded.display_name",
            params![key(s.id), key(s.meeting), s.label, s.display_name],
        )?;
        Ok(())
    }

    /// Insert or replace a segment (tentative segments are rewritten in place).
    pub fn upsert_segment(&self, s: &Segment) -> Result<()> {
        self.conn.execute(
            &format!(
                "INSERT INTO segments ({SEGMENT_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT (id) DO UPDATE SET
                    speaker_id = excluded.speaker_id, start_ms = excluded.start_ms,
                    end_ms = excluded.end_ms, text = excluded.text, state = excluded.state"
            ),
            params![
                key(s.id),
                key(s.meeting),
                s.track.as_str(),
                opt_key(s.speaker),
                s.start_ms,
                s.end_ms,
                s.text,
                segment_state_str(s.state),
            ],
        )?;
        Ok(())
    }

    /// Replace the live transcript with the accurate post-recording pass, atomically.
    pub fn replace_with_final_segments(&self, meeting: Id<Meeting>, segments: &[Segment]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM segments WHERE meeting_id = ?1", [key(meeting)])?;
        for s in segments {
            debug_assert_eq!(s.meeting, meeting);
            debug_assert_eq!(s.state, SegmentState::Final);
            self.upsert_segment(s)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn segments(&self, meeting: Id<Meeting>) -> Result<Vec<Segment>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {SEGMENT_COLUMNS} FROM segments WHERE meeting_id = ?1 ORDER BY start_ms, track"
        ))?;
        let rows = stmt.query_map([key(meeting)], |r| {
            Ok(Segment {
                id: get_id(r, 0)?,
                meeting: get_id(r, 1)?,
                track: row_enum(r, 2, "segments.track", Track::parse)?,
                speaker: get_opt_id(r, 3)?,
                start_ms: r.get(4)?,
                end_ms: r.get(5)?,
                text: r.get(6)?,
                state: row_enum(r, 7, "segments.state", parse_segment_state)?,
            })
        })?;
        rows.collect::<rusqlite::Result<_>>().map_err(Error::from)
    }
}

fn read_meeting(row: &rusqlite::Row<'_>) -> rusqlite::Result<Meeting> {
    Ok(Meeting {
        id: get_id(row, 0)?,
        title: row.get(1)?,
        started_at: from_ts(row.get(2)?),
        ended_at: row.get::<_, Option<i64>>(3)?.map(from_ts),
        status: row_enum(row, 4, "meetings.status", MeetingStatus::parse)?,
        source: row_enum(row, 5, "meetings.source", MeetingSource::parse)?,
        notes: row.get(6)?,
        updated_at: from_ts(row.get(7)?),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn meeting() -> Meeting {
        let now = dint_core::now();
        Meeting {
            id: Id::new(),
            title: "Weekstart".into(),
            started_at: now,
            ended_at: None,
            status: MeetingStatus::Recording,
            source: MeetingSource::Desktop,
            notes: String::new(),
            updated_at: now,
        }
    }

    pub fn segment(m: Id<Meeting>, start: u64, text: &str, state: SegmentState) -> Segment {
        Segment {
            id: Id::new(),
            meeting: m,
            track: Track::System,
            speaker: None,
            start_ms: start,
            end_ms: start + 1000,
            text: text.into(),
            state,
        }
    }

    #[test]
    fn meeting_lifecycle_and_crash_recovery() {
        let s = Store::open_in_memory().unwrap();
        let m = meeting();
        s.insert_meeting(&m).unwrap();
        assert_eq!(s.recover_interrupted().unwrap(), 1);
        assert_eq!(s.meeting(m.id).unwrap().unwrap().status, MeetingStatus::Interrupted);

        s.set_meeting_status(m.id, MeetingStatus::Ready, Some(dint_core::now())).unwrap();
        let got = s.meeting(m.id).unwrap().unwrap();
        assert_eq!(got.status, MeetingStatus::Ready);
        assert!(got.ended_at.is_some());
        assert_eq!(s.recent_meetings(5).unwrap().len(), 1);
    }

    #[test]
    fn tentative_segment_is_rewritten_then_replaced_by_final() {
        let s = Store::open_in_memory().unwrap();
        let m = meeting();
        s.insert_meeting(&m).unwrap();

        let mut seg = segment(m.id, 0, "goede mor", SegmentState::Tentative);
        s.upsert_segment(&seg).unwrap();
        seg.text = "goedemorgen allemaal".into();
        seg.state = SegmentState::Committed;
        s.upsert_segment(&seg).unwrap();
        assert_eq!(s.segments(m.id).unwrap(), vec![seg.clone()]);

        let finals = vec![
            segment(m.id, 0, "Goedemorgen allemaal.", SegmentState::Final),
            segment(m.id, 1000, "Zullen we beginnen?", SegmentState::Final),
        ];
        s.replace_with_final_segments(m.id, &finals).unwrap();
        assert_eq!(s.segments(m.id).unwrap(), finals);
    }

    #[test]
    fn deleting_meeting_cascades_and_returns_audio_paths() {
        let s = Store::open_in_memory().unwrap();
        let m = meeting();
        s.insert_meeting(&m).unwrap();
        let audio = AudioFile {
            id: Id::new(),
            meeting: Some(m.id),
            track: Track::Microphone,
            relative_path: "2026/12/a-microphone.wav".into(),
            sample_rate: 16_000,
            channels: 1,
            duration_ms: 0,
            sha256: None,
            created_at: dint_core::now(),
        };
        s.insert_audio_file(&audio).unwrap();
        s.finalize_audio_file(audio.id, 60_000, "abc").unwrap();
        assert_eq!(s.audio_files(m.id).unwrap()[0].duration_ms, 60_000);
        s.upsert_segment(&segment(m.id, 0, "tekst", SegmentState::Committed)).unwrap();

        let paths = s.delete_meeting(m.id).unwrap();
        assert_eq!(paths, vec!["2026/12/a-microphone.wav".to_string()]);
        assert!(s.segments(m.id).unwrap().is_empty());
        assert!(s.audio_files(m.id).unwrap().is_empty());
    }
}
