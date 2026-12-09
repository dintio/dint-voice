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

    /// Replace the live transcript with the accurate post-recording pass,
    /// atomically; the meeting's speakers are left as they are.
    pub fn replace_with_final_segments(&self, meeting: Id<Meeting>, segments: &[Segment]) -> Result<()> {
        self.replace_with_final_transcript(meeting, None, segments).map(|_| ())
    }

    /// Replace the transcript and, with `Some`, its speakers, atomically.
    ///
    /// `Some(speakers)` (diarization ran): a speaker whose label already exists
    /// keeps its stored id and display name (a re-run does not lose names the
    /// user typed) and segments are re-pointed to it; unused unnamed speakers
    /// are removed, named ones are kept. `None` (diarization did not run):
    /// speakers are left untouched. Returns the meeting's speakers.
    pub fn replace_with_final_transcript(
        &self,
        meeting: Id<Meeting>,
        speakers: Option<&[Speaker]>,
        segments: &[Segment],
    ) -> Result<Vec<Speaker>> {
        let tx = self.conn.unchecked_transaction()?;
        let existing = self.speakers(meeting)?;
        let Some(speakers) = speakers else {
            tx.execute("DELETE FROM segments WHERE meeting_id = ?1", [key(meeting)])?;
            for seg in segments {
                debug_assert_eq!(seg.meeting, meeting);
                debug_assert_eq!(seg.state, SegmentState::Final);
                self.upsert_segment(seg)?;
            }
            tx.commit()?;
            return Ok(existing);
        };
        let mut stored: Vec<Speaker> = Vec::with_capacity(speakers.len());
        let mut remap: Vec<(Id<Speaker>, Id<Speaker>)> = Vec::new();
        for s in speakers {
            debug_assert_eq!(s.meeting, meeting);
            match existing.iter().find(|e| e.label == s.label) {
                Some(e) => {
                    remap.push((s.id, e.id));
                    stored.push(Speaker {
                        display_name: e.display_name.clone().or_else(|| s.display_name.clone()),
                        ..e.clone()
                    });
                }
                None => stored.push(s.clone()),
            }
        }
        tx.execute("DELETE FROM segments WHERE meeting_id = ?1", [key(meeting)])?;
        let unused: Vec<Speaker> =
            existing.iter().filter(|e| !stored.iter().any(|s| s.id == e.id)).cloned().collect();
        for e in unused {
            if e.display_name.is_some() {
                stored.push(e);
            } else {
                tx.execute("DELETE FROM speakers WHERE id = ?1", [key(e.id)])?;
            }
        }
        for s in &stored {
            self.upsert_speaker(s)?;
        }
        for seg in segments {
            debug_assert_eq!(seg.meeting, meeting);
            debug_assert_eq!(seg.state, SegmentState::Final);
            let speaker =
                seg.speaker.map(|id| remap.iter().find(|(from, _)| *from == id).map_or(id, |r| r.1));
            self.upsert_segment(&Segment { speaker, ..seg.clone() })?;
        }
        tx.commit()?;
        stored.sort_by_key(|s| speaker_order(&s.label));
        Ok(stored)
    }

    /// Speakers of a meeting in natural label order (S2 before S10).
    pub fn speakers(&self, meeting: Id<Meeting>) -> Result<Vec<Speaker>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, meeting_id, label, display_name FROM speakers WHERE meeting_id = ?1 ORDER BY label",
        )?;
        let rows = stmt.query_map([key(meeting)], |r| {
            Ok(Speaker {
                id: get_id(r, 0)?,
                meeting: get_id(r, 1)?,
                label: r.get(2)?,
                display_name: r.get(3)?,
            })
        })?;
        let mut out: Vec<Speaker> = rows.collect::<rusqlite::Result<_>>()?;
        out.sort_by_key(|s| speaker_order(&s.label));
        Ok(out)
    }

    /// Set (or clear, with `None` or an empty name) a speaker's display name.
    /// Returns false when the speaker does not belong to `meeting`.
    pub fn rename_speaker(&self, meeting: Id<Meeting>, id: Id<Speaker>, name: Option<&str>) -> Result<bool> {
        let name = name.map(str::trim).filter(|n| !n.is_empty());
        let n = self.conn.execute(
            "UPDATE speakers SET display_name = ?1 WHERE id = ?2 AND meeting_id = ?3",
            params![name, key(id), key(meeting)],
        )?;
        Ok(n > 0)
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

/// Natural order of diarization labels: "S2" before "S10", others last.
pub fn speaker_order(label: &str) -> (u32, String) {
    (label.strip_prefix('S').and_then(|n| n.parse().ok()).unwrap_or(u32::MAX), label.to_owned())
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

    fn speaker(m: Id<Meeting>, label: &str) -> Speaker {
        Speaker { id: Id::new(), meeting: m, label: label.into(), display_name: None }
    }

    #[test]
    fn final_transcript_with_speakers_keeps_names_across_reruns() {
        let s = Store::open_in_memory().unwrap();
        let m = meeting();
        s.insert_meeting(&m).unwrap();
        let (s1, s2) = (speaker(m.id, "S1"), speaker(m.id, "S2"));
        let mut a = segment(m.id, 0, "Hallo", SegmentState::Final);
        a.speaker = Some(s1.id);
        let mut b = segment(m.id, 1000, "Hoi", SegmentState::Final);
        b.speaker = Some(s2.id);
        let stored = s.replace_with_final_transcript(m.id, Some(&[s1.clone(), s2.clone()]), &[a, b]).unwrap();
        assert_eq!(stored, vec![s1.clone(), s2.clone()]);
        assert_eq!(s.speakers(m.id).unwrap(), stored);
        assert!(s.rename_speaker(m.id, s1.id, Some(" Anna ")).unwrap());
        assert!(!s.rename_speaker(meeting().id, s1.id, Some("x")).unwrap(), "wrong meeting");

        // Re-run: new ids, only S1 is still present. S1 keeps id and name; S2 (unnamed) goes.
        let s1b = speaker(m.id, "S1");
        let mut c = segment(m.id, 0, "Hallo allemaal", SegmentState::Final);
        c.speaker = Some(s1b.id);
        let stored = s.replace_with_final_transcript(m.id, Some(&[s1b]), &[c]).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].id, s1.id);
        assert_eq!(stored[0].display_name.as_deref(), Some("Anna"));
        assert_eq!(s.speakers(m.id).unwrap(), stored);
        let segs = s.segments(m.id).unwrap();
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].speaker, Some(s1.id), "segment re-pointed to the stored speaker");

        // Diarization did not run (None): speakers and names stay.
        let kept = s
            .replace_with_final_transcript(m.id, None, &[segment(m.id, 0, "x", SegmentState::Final)])
            .unwrap();
        assert_eq!(kept, stored);
        assert_eq!(s.speakers(m.id).unwrap()[0].display_name.as_deref(), Some("Anna"));
        // Diarization ran and found nobody: a named speaker is still kept.
        let kept = s
            .replace_with_final_transcript(m.id, Some(&[]), &[segment(m.id, 0, "x", SegmentState::Final)])
            .unwrap();
        assert_eq!(kept, stored);

        assert!(s.rename_speaker(m.id, s1.id, Some("  ")).unwrap());
        assert_eq!(s.speakers(m.id).unwrap()[0].display_name, None);
        // Unnamed and unused: removed.
        s.replace_with_final_transcript(m.id, Some(&[]), &[segment(m.id, 0, "x", SegmentState::Final)])
            .unwrap();
        assert!(s.speakers(m.id).unwrap().is_empty());
    }

    #[test]
    fn failed_replace_rolls_back() {
        let s = Store::open_in_memory().unwrap();
        let m = meeting();
        s.insert_meeting(&m).unwrap();
        let s1 = speaker(m.id, "S1");
        let mut a = segment(m.id, 0, "Hallo", SegmentState::Final);
        a.speaker = Some(s1.id);
        s.replace_with_final_transcript(m.id, Some(std::slice::from_ref(&s1)), std::slice::from_ref(&a))
            .unwrap();
        // A segment pointing to a speaker that is not stored violates the foreign key.
        let mut bad = segment(m.id, 0, "Nieuw", SegmentState::Final);
        bad.speaker = Some(Id::new());
        assert!(s.replace_with_final_transcript(m.id, Some(&[]), &[bad]).is_err());
        assert_eq!(s.segments(m.id).unwrap(), vec![a]);
        assert_eq!(s.speakers(m.id).unwrap(), vec![s1]);
    }

    #[test]
    fn speaker_labels_sort_naturally() {
        let mut v = vec!["S10", "Sam", "S2", "S1"];
        v.sort_by_key(|l| speaker_order(l));
        assert_eq!(v, ["S1", "S2", "S10", "Sam"]);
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
