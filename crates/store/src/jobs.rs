//! Persistent background job queue (`processing_jobs`): accurate transcription,
//! summaries, uploads, exports and crash recovery, with retry and backoff.

use std::time::Duration;

use dint_core::Id;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::Store;
use crate::convert::{from_ts, get_id, key, row_enum, text_enum, ts};
use crate::{Error, Result};

text_enum! {
    pub enum JobKind {
        Transcribe = "transcribe",
        Summarize = "summarize",
        Upload = "upload",
        Export = "export",
        /// Repair files of an interrupted recording.
        Recover = "recover",
    }
}

text_enum! {
    pub enum JobStatus {
        Queued = "queued",
        Running = "running",
        Done = "done",
        Failed = "failed",
        Cancelled = "cancelled",
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub id: Id<Job>,
    pub kind: JobKind,
    pub status: JobStatus,
    /// Meeting, recording or dictation this job is about.
    pub subject: Option<Uuid>,
    /// Job-specific JSON (model, template, target...). Never secrets.
    pub payload: serde_json::Value,
    pub attempts: u32,
    pub max_attempts: u32,
    pub next_attempt_at: OffsetDateTime,
    pub last_error: Option<String>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

impl Job {
    /// New queued job, due now.
    pub fn new(kind: JobKind, subject: Option<Uuid>, payload: serde_json::Value) -> Self {
        let now = dint_core::now();
        Self {
            id: Id::new(),
            kind,
            status: JobStatus::Queued,
            subject,
            payload,
            attempts: 0,
            max_attempts: 10,
            next_attempt_at: now,
            last_error: None,
            created_at: now,
            updated_at: now,
        }
    }
}

/// Exponential backoff with deterministic jitter: `base * 2^(attempt-1)`,
/// capped at `max`, plus up to 10 % jitter derived from `seed`.
/// Defaults in the plan: 1 min → 1 hour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backoff {
    pub base: Duration,
    pub max: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self { base: Duration::from_secs(60), max: Duration::from_secs(3600) }
    }
}

impl Backoff {
    /// Delay before retry number `attempt` (1-based). `seed` spreads retries of many jobs.
    pub fn delay(&self, attempt: u32, seed: u64) -> Duration {
        let exp = attempt.saturating_sub(1).min(30);
        let raw = self.base.saturating_mul(1u32 << exp.min(20));
        let capped = raw.min(self.max);
        // splitmix64 for a cheap deterministic jitter.
        let mut z = seed.wrapping_add(u64::from(attempt)).wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        let jitter_ms = (capped.as_millis() as u64 / 10).max(1);
        capped + Duration::from_millis(z % jitter_ms)
    }
}

const JOB_COLUMNS: &str = "id, kind, status, subject, payload, attempts, max_attempts, next_attempt_at, \
     last_error, created_at, updated_at";

impl Store {
    pub fn enqueue_job(&self, j: &Job) -> Result<()> {
        self.conn.execute(
            &format!("INSERT INTO processing_jobs ({JOB_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)"),
            params![
                key(j.id),
                j.kind.as_str(),
                j.status.as_str(),
                j.subject.map(|u| u.as_bytes().to_vec()),
                serde_json::to_string(&j.payload)?,
                j.attempts,
                j.max_attempts,
                ts(j.next_attempt_at),
                j.last_error,
                ts(j.created_at),
                ts(j.updated_at),
            ],
        )?;
        Ok(())
    }

    pub fn job(&self, id: Id<Job>) -> Result<Option<Job>> {
        self.conn
            .query_row(
                &format!("SELECT {JOB_COLUMNS} FROM processing_jobs WHERE id = ?1"),
                [key(id)],
                read_job,
            )
            .optional()
            .map_err(Error::from)
    }

    /// Atomically claim the oldest due job (optionally of one kind): status
    /// `running`, attempts + 1. Returns `None` when nothing is due.
    pub fn claim_next_job(&self, kind: Option<JobKind>, now: OffsetDateTime) -> Result<Option<Job>> {
        let tx = self.conn.unchecked_transaction()?;
        let id: Option<Id<Job>> = tx
            .query_row(
                "SELECT id FROM processing_jobs WHERE status = 'queued' AND next_attempt_at <= ?1
                 AND (?2 IS NULL OR kind = ?2) ORDER BY next_attempt_at, created_at LIMIT 1",
                params![ts(now), kind.map(JobKind::as_str)],
                |r| get_id(r, 0),
            )
            .optional()?;
        let Some(id) = id else { return Ok(None) };
        tx.execute(
            "UPDATE processing_jobs SET status = 'running', attempts = attempts + 1, updated_at = ?2 WHERE id = ?1",
            params![key(id), ts(now)],
        )?;
        let job = tx.query_row(
            &format!("SELECT {JOB_COLUMNS} FROM processing_jobs WHERE id = ?1"),
            [key(id)],
            read_job,
        )?;
        tx.commit()?;
        Ok(Some(job))
    }

    pub fn complete_job(&self, id: Id<Job>) -> Result<()> {
        self.conn.execute(
            "UPDATE processing_jobs SET status = 'done', last_error = NULL, updated_at = ?2 WHERE id = ?1",
            params![key(id), ts(dint_core::now())],
        )?;
        Ok(())
    }

    /// Record a failure. Requeues with backoff, or marks the job `failed` once
    /// `max_attempts` is reached (or when `permanent`). Returns the new status.
    pub fn fail_job(&self, id: Id<Job>, error: &str, permanent: bool, backoff: Backoff) -> Result<JobStatus> {
        let job = self.job(id)?.ok_or(Error::NotFound("processing_jobs"))?;
        let now = dint_core::now();
        let give_up = permanent || job.attempts >= job.max_attempts;
        let status = if give_up { JobStatus::Failed } else { JobStatus::Queued };
        let delay = backoff.delay(job.attempts.max(1), job.id.uuid().as_u64_pair().1);
        let next = now + delay;
        self.conn.execute(
            "UPDATE processing_jobs SET status = ?2, last_error = ?3, next_attempt_at = ?4, updated_at = ?5
             WHERE id = ?1",
            params![key(id), status.as_str(), error, ts(next), ts(now)],
        )?;
        Ok(status)
    }

    /// Make a queued or failed job due now ("Nu opnieuw").
    pub fn retry_job_now(&self, id: Id<Job>) -> Result<()> {
        let now = ts(dint_core::now());
        self.conn.execute(
            "UPDATE processing_jobs SET status = 'queued', next_attempt_at = ?2, updated_at = ?2
             WHERE id = ?1 AND status IN ('queued', 'failed')",
            params![key(id), now],
        )?;
        Ok(())
    }

    pub fn cancel_job(&self, id: Id<Job>) -> Result<()> {
        self.conn.execute(
            "UPDATE processing_jobs SET status = 'cancelled', updated_at = ?2
             WHERE id = ?1 AND status IN ('queued', 'failed', 'running')",
            params![key(id), ts(dint_core::now())],
        )?;
        Ok(())
    }

    /// Jobs that were `running` when the app died go back to the queue.
    pub fn requeue_running_jobs(&self) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE processing_jobs SET status = 'queued', updated_at = ?1 WHERE status = 'running'",
            [ts(dint_core::now())],
        )?)
    }

    pub fn jobs_for_subject(&self, subject: Uuid) -> Result<Vec<Job>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {JOB_COLUMNS} FROM processing_jobs WHERE subject = ?1 ORDER BY created_at, id"
        ))?;
        let rows = stmt.query_map([subject.as_bytes().as_slice()], read_job)?;
        rows.collect::<rusqlite::Result<_>>().map_err(Error::from)
    }

    /// Queued, running and failed jobs (for the tray badge and history status).
    pub fn pending_jobs(&self) -> Result<Vec<Job>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {JOB_COLUMNS} FROM processing_jobs WHERE status IN ('queued', 'running', 'failed')
             ORDER BY next_attempt_at, created_at"
        ))?;
        let rows = stmt.query_map([], read_job)?;
        rows.collect::<rusqlite::Result<_>>().map_err(Error::from)
    }
}

fn read_job(r: &rusqlite::Row<'_>) -> rusqlite::Result<Job> {
    let subject: Option<Vec<u8>> = r.get(3)?;
    let payload: String = r.get(4)?;
    Ok(Job {
        id: get_id(r, 0)?,
        kind: row_enum(r, 1, "processing_jobs.kind", JobKind::parse)?,
        status: row_enum(r, 2, "processing_jobs.status", JobStatus::parse)?,
        subject: subject.and_then(|b| Uuid::from_slice(&b).ok()),
        payload: serde_json::from_str(&payload).unwrap_or(serde_json::Value::Null),
        attempts: r.get(5)?,
        max_attempts: r.get(6)?,
        next_attempt_at: from_ts(r.get(7)?),
        last_error: r.get(8)?,
        created_at: from_ts(r.get(9)?),
        updated_at: from_ts(r.get(10)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_and_caps() {
        let b = Backoff::default();
        let d1 = b.delay(1, 7);
        let d3 = b.delay(3, 7);
        let d20 = b.delay(20, 7);
        assert!(d1 >= Duration::from_secs(60) && d1 < Duration::from_secs(67));
        assert!(d3 >= Duration::from_secs(240) && d3 < Duration::from_secs(265));
        assert!(d20 >= Duration::from_secs(3600) && d20 <= Duration::from_secs(3960));
        assert_eq!(b.delay(2, 1), b.delay(2, 1), "deterministic");
    }

    #[test]
    fn claim_fail_retry_complete() {
        let s = Store::open_in_memory().unwrap();
        let now = dint_core::now();
        let subject = Uuid::now_v7();
        let mut j = Job::new(JobKind::Summarize, Some(subject), serde_json::json!({ "template": "default" }));
        j.max_attempts = 2;
        // Due exactly at `now` (Job::new reads the clock again, maybe a ms later).
        j.next_attempt_at = now;
        s.enqueue_job(&j).unwrap();
        let later = Job::new(JobKind::Transcribe, None, serde_json::json!({}));
        let mut later = later;
        later.next_attempt_at = now + time::Duration::hours(1);
        s.enqueue_job(&later).unwrap();

        assert!(s.claim_next_job(Some(JobKind::Export), now).unwrap().is_none());
        let got = s.claim_next_job(None, now).unwrap().unwrap();
        assert_eq!(got.id, j.id);
        assert_eq!(got.status, JobStatus::Running);
        assert_eq!(got.attempts, 1);
        assert!(s.claim_next_job(None, now).unwrap().is_none(), "running job is not claimed twice");

        assert_eq!(s.fail_job(j.id, "503", false, Backoff::default()).unwrap(), JobStatus::Queued);
        let after = s.job(j.id).unwrap().unwrap();
        assert_eq!(after.last_error.as_deref(), Some("503"));
        assert!(after.next_attempt_at > now + time::Duration::seconds(59));
        assert!(s.claim_next_job(Some(JobKind::Summarize), now).unwrap().is_none(), "backing off");

        s.retry_job_now(j.id).unwrap();
        let got = s.claim_next_job(None, dint_core::now()).unwrap().unwrap();
        assert_eq!(got.attempts, 2);
        assert_eq!(s.fail_job(j.id, "503", false, Backoff::default()).unwrap(), JobStatus::Failed);
        assert_eq!(s.pending_jobs().unwrap().len(), 2);

        s.retry_job_now(j.id).unwrap();
        s.claim_next_job(None, dint_core::now()).unwrap().unwrap();
        assert_eq!(s.requeue_running_jobs().unwrap(), 1);
        s.claim_next_job(None, dint_core::now()).unwrap().unwrap();
        s.complete_job(j.id).unwrap();
        assert_eq!(s.job(j.id).unwrap().unwrap().status, JobStatus::Done);
        assert_eq!(s.jobs_for_subject(subject).unwrap().len(), 1);

        s.cancel_job(later.id).unwrap();
        assert!(s.pending_jobs().unwrap().is_empty());
    }
}
