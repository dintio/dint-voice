-- Dint Voice local schema, version 2.
--
-- Recording sessions (audio meetings, screen/camera video), processing queue,
-- voice modes, upload queue and dictation text history.
-- Same conventions as 0001: UUIDv7 BLOB keys, INTEGER unix-ms UTC timestamps, STRICT tables.

-- One recording session. A meeting can have several sessions ("continue recording" after
-- a crash); meeting_offset_ms places them on the meeting timeline.
CREATE TABLE recordings (
    id                BLOB PRIMARY KEY NOT NULL,
    meeting_id        BLOB REFERENCES meetings(id) ON DELETE CASCADE,
    kind              TEXT NOT NULL CHECK (kind IN ('audio', 'screen', 'camera', 'screen_camera', 'meeting')),
    state             TEXT NOT NULL CHECK (state IN ('arming', 'recording', 'paused', 'finalizing',
                                                     'done', 'failed', 'interrupted')),
    device_id         TEXT NOT NULL,
    request_id        BLOB UNIQUE,                         -- idempotent start
    meeting_offset_ms INTEGER NOT NULL DEFAULT 0,
    started_at        INTEGER NOT NULL,
    ended_at          INTEGER,
    duration_ms       INTEGER NOT NULL DEFAULT 0,          -- without pauses
    stop_reason       TEXT CHECK (stop_reason IN ('user', 'disk_full', 'all_sources_lost', 'sleep',
                                                  'shutdown', 'error', 'recovered')),
    error_code        TEXT,
    recovered         INTEGER NOT NULL DEFAULT 0,
    max_av_drift_ms   INTEGER,
    updated_at        INTEGER NOT NULL
) STRICT;
-- At most one active recording per device, enforced by the database itself.
CREATE UNIQUE INDEX recordings_one_active ON recordings(device_id)
    WHERE state IN ('arming', 'recording', 'paused', 'finalizing');
CREATE INDEX recordings_meeting ON recordings(meeting_id);
CREATE INDEX recordings_started ON recordings(started_at DESC);

CREATE TABLE video_files (
    id            BLOB PRIMARY KEY NOT NULL,
    recording_id  BLOB NOT NULL REFERENCES recordings(id) ON DELETE CASCADE,
    relative_path TEXT NOT NULL UNIQUE,                    -- relative to the media root: video/YYYY/MM/...
    container     TEXT NOT NULL CHECK (container IN ('mp4', 'mkv', 'webm', 'mov')),
    codec         TEXT NOT NULL,
    encoder       TEXT NOT NULL,
    width         INTEGER NOT NULL,
    height        INTEGER NOT NULL,
    fps_num       INTEGER NOT NULL,
    fps_den       INTEGER NOT NULL,
    duration_ms   INTEGER NOT NULL DEFAULT 0,
    bytes         INTEGER NOT NULL DEFAULT 0,
    sha256        TEXT,
    created_at    INTEGER NOT NULL
) STRICT;
CREATE INDEX video_files_recording ON video_files(recording_id);

-- One row per track; points to an audio or a video file.
CREATE TABLE tracks (
    id              BLOB PRIMARY KEY NOT NULL,
    recording_id    BLOB NOT NULL REFERENCES recordings(id) ON DELETE CASCADE,
    kind            TEXT NOT NULL CHECK (kind IN ('microphone', 'system', 'mixed', 'screen', 'camera')),
    audio_file_id   BLOB REFERENCES audio_files(id) ON DELETE SET NULL,
    video_file_id   BLOB REFERENCES video_files(id) ON DELETE SET NULL,
    source          TEXT NOT NULL,
    device_id       TEXT,
    device_name     TEXT,
    start_offset_ns INTEGER NOT NULL DEFAULT 0,
    status          TEXT NOT NULL CHECK (status IN ('active', 'degraded', 'ended', 'failed')),
    CHECK (audio_file_id IS NULL OR video_file_id IS NULL)
) STRICT;
CREATE INDEX tracks_recording ON tracks(recording_id);

-- Gaps, pauses, device switches and sync points per track (append-only).
CREATE TABLE track_events (
    seq          INTEGER PRIMARY KEY,
    recording_id BLOB NOT NULL REFERENCES recordings(id) ON DELETE CASCADE,
    track_id     BLOB REFERENCES tracks(id) ON DELETE CASCADE, -- NULL = whole recording
    clock_ns     INTEGER NOT NULL,
    media_ms     INTEGER,
    kind         TEXT NOT NULL CHECK (kind IN ('pause', 'resume', 'gap_start', 'gap_end', 'device_lost',
                                               'device_switch', 'sync', 'silence', 'clipping',
                                               'dropped_frames', 'sleep', 'wake', 'permission_revoked')),
    detail       TEXT NOT NULL DEFAULT '{}'                -- JSON, never content or transcript text
) STRICT;
CREATE INDEX track_events_recording ON track_events(recording_id, clock_ns);

-- Background work that may fail and must survive restarts (accurate pass, summary, upload, export).
CREATE TABLE processing_jobs (
    id              BLOB PRIMARY KEY NOT NULL,
    kind            TEXT NOT NULL CHECK (kind IN ('transcribe', 'summarize', 'upload', 'export', 'recover')),
    status          TEXT NOT NULL CHECK (status IN ('queued', 'running', 'done', 'failed', 'cancelled')),
    subject         BLOB,                                  -- meeting / recording / dictation id
    payload         TEXT NOT NULL DEFAULT '{}',            -- JSON
    attempts        INTEGER NOT NULL DEFAULT 0,
    max_attempts    INTEGER NOT NULL DEFAULT 10,
    next_attempt_at INTEGER NOT NULL,
    last_error      TEXT,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
) STRICT;
CREATE INDEX processing_jobs_due ON processing_jobs(status, next_attempt_at);
CREATE INDEX processing_jobs_subject ON processing_jobs(subject);

-- Voice modes (built-in and user/plugin defined). config is the serialized mode (JSON);
-- the schema of that document is owned by dint-modes.
CREATE TABLE voice_modes (
    id          TEXT PRIMARY KEY NOT NULL,
    name        TEXT NOT NULL,
    config      TEXT NOT NULL,
    builtin     INTEGER NOT NULL DEFAULT 0,
    position    INTEGER NOT NULL DEFAULT 0,
    updated_at  INTEGER NOT NULL,
    deleted_at  INTEGER                                    -- tombstone for sync
) STRICT;

-- Resumable uploads to a sync target; survives restarts and crashes.
CREATE TABLE upload_queue (
    id              BLOB PRIMARY KEY NOT NULL,
    path            TEXT NOT NULL,
    size            INTEGER NOT NULL,
    blake3          TEXT NOT NULL,
    sha256          TEXT,
    target          TEXT NOT NULL,
    upload_offset   INTEGER NOT NULL DEFAULT 0,
    status          TEXT NOT NULL CHECK (status IN ('pending', 'uploading', 'done', 'failed', 'cancelled')),
    attempts        INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL,
    last_error      TEXT,
    meta            TEXT NOT NULL DEFAULT '{}',            -- JSON commit metadata, never secrets
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL,
    UNIQUE (target, blake3)
) STRICT;
CREATE INDEX upload_queue_due ON upload_queue(status, next_attempt_at);

-- Earlier versions of a dictation's final_text (nothing is lost on edit or sync).
CREATE TABLE text_versions (
    seq          INTEGER PRIMARY KEY,
    dictation_id BLOB NOT NULL REFERENCES dictations(id) ON DELETE CASCADE,
    text         TEXT NOT NULL,
    source       TEXT NOT NULL CHECK (source IN ('original', 'edit', 'llm', 'retranscribe', 'sync')),
    created_at   INTEGER NOT NULL
) STRICT;
CREATE INDEX text_versions_dictation ON text_versions(dictation_id, seq);

-- History filters: which voice mode and engine produced a dictation.
ALTER TABLE dictations ADD COLUMN voice_mode TEXT;
ALTER TABLE dictations ADD COLUMN engine TEXT;
ALTER TABLE dictations ADD COLUMN updated_at INTEGER;
CREATE INDEX dictations_voice_mode ON dictations(voice_mode, created_at DESC);
CREATE INDEX dictations_target_app ON dictations(target_app, created_at DESC);
