-- Dint Voice local schema, version 1.
--
-- Conventions
--   * Primary keys are UUIDv7 stored as 16-byte BLOBs (time-ordered, generated on any device).
--   * Timestamps are INTEGER unix milliseconds, UTC.
--   * Mutable rows carry updated_at for later sync; recordings/segments are append-only once final.
--   * Audio is never stored here, only referenced by a path relative to the audio directory.
--   * Secrets (API keys, OAuth tokens) are never stored here; they live in the OS keychain.

CREATE TABLE audio_files (
    id            BLOB PRIMARY KEY NOT NULL,
    meeting_id    BLOB REFERENCES meetings(id) ON DELETE CASCADE,
    track         TEXT NOT NULL CHECK (track IN ('microphone', 'system', 'mixed')),
    relative_path TEXT NOT NULL UNIQUE,
    sample_rate   INTEGER NOT NULL,
    channels      INTEGER NOT NULL,
    duration_ms   INTEGER NOT NULL DEFAULT 0,
    sha256        TEXT,
    created_at    INTEGER NOT NULL
) STRICT;
CREATE INDEX audio_files_meeting ON audio_files(meeting_id);

-- dictations and segments use an explicit INTEGER PRIMARY KEY (seq) so the
-- rowid used by the FTS index is stable across VACUUM; id stays the public key.
CREATE TABLE dictations (
    seq           INTEGER PRIMARY KEY,
    id            BLOB NOT NULL UNIQUE,
    created_at    INTEGER NOT NULL,
    raw_text      TEXT NOT NULL,
    final_text    TEXT NOT NULL,
    language      TEXT,
    target_app    TEXT,
    insert_method TEXT CHECK (insert_method IN ('accessibility', 'keystrokes', 'input_method', 'paste', 'none')),
    duration_ms   INTEGER NOT NULL DEFAULT 0,
    model         TEXT,
    audio_id      BLOB REFERENCES audio_files(id) ON DELETE SET NULL
) STRICT;
CREATE INDEX dictations_created ON dictations(created_at DESC);

CREATE TABLE meetings (
    id          BLOB PRIMARY KEY NOT NULL,
    title       TEXT NOT NULL DEFAULT '',
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER,
    status      TEXT NOT NULL CHECK (status IN ('recording', 'processing', 'ready', 'interrupted', 'failed')),
    source      TEXT NOT NULL CHECK (source IN ('desktop', 'phone', 'import')),
    notes       TEXT NOT NULL DEFAULT '',
    updated_at  INTEGER NOT NULL
) STRICT;
CREATE INDEX meetings_started ON meetings(started_at DESC);

CREATE TABLE speakers (
    id           BLOB PRIMARY KEY NOT NULL,
    meeting_id   BLOB NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
    label        TEXT NOT NULL,
    display_name TEXT,
    UNIQUE (meeting_id, label)
) STRICT;

CREATE TABLE segments (
    seq         INTEGER PRIMARY KEY,
    id          BLOB NOT NULL UNIQUE,
    meeting_id  BLOB NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
    track       TEXT NOT NULL CHECK (track IN ('microphone', 'system', 'mixed')),
    speaker_id  BLOB REFERENCES speakers(id) ON DELETE SET NULL,
    start_ms    INTEGER NOT NULL,
    end_ms      INTEGER NOT NULL,
    text        TEXT NOT NULL,
    state       TEXT NOT NULL CHECK (state IN ('tentative', 'committed', 'final'))
) STRICT;
CREATE INDEX segments_meeting_time ON segments(meeting_id, start_ms);

-- LLM output per meeting (summary, action items, ...), versioned by template.
CREATE TABLE summaries (
    id          BLOB PRIMARY KEY NOT NULL,
    meeting_id  BLOB NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
    template    TEXT NOT NULL,
    model       TEXT,
    content     TEXT NOT NULL,
    created_at  INTEGER NOT NULL
) STRICT;
CREATE INDEX summaries_meeting ON summaries(meeting_id, created_at DESC);

CREATE TABLE dictionary (
    id          BLOB PRIMARY KEY NOT NULL,
    term        TEXT NOT NULL UNIQUE COLLATE NOCASE,
    variants    TEXT NOT NULL DEFAULT '[]', -- JSON array of strings
    learned     INTEGER NOT NULL DEFAULT 0,
    updated_at  INTEGER NOT NULL
) STRICT;

CREATE TABLE snippets (
    id          BLOB PRIMARY KEY NOT NULL,
    trigger     TEXT NOT NULL UNIQUE COLLATE NOCASE,
    expansion   TEXT NOT NULL,
    updated_at  INTEGER NOT NULL
) STRICT;

-- Which insertion method works per target application (learned + user overrides).
CREATE TABLE app_profiles (
    app           TEXT PRIMARY KEY NOT NULL,
    insert_method TEXT CHECK (insert_method IN ('accessibility', 'keystrokes', 'input_method', 'paste', 'none')),
    style         TEXT,
    screen_fix    INTEGER NOT NULL DEFAULT 0,
    updated_at    INTEGER NOT NULL
) STRICT;

-- Non-secret settings as JSON values.
CREATE TABLE settings (
    key         TEXT PRIMARY KEY NOT NULL,
    value       TEXT NOT NULL,
    updated_at  INTEGER NOT NULL
) STRICT;

-- Full-text search. External-content tables keep text in one place.
CREATE VIRTUAL TABLE dictations_fts USING fts5(
    final_text,
    content = 'dictations',
    content_rowid = 'seq',
    tokenize = 'unicode61 remove_diacritics 2'
);
CREATE TRIGGER dictations_ai AFTER INSERT ON dictations BEGIN
    INSERT INTO dictations_fts(rowid, final_text) VALUES (new.seq, new.final_text);
END;
CREATE TRIGGER dictations_ad AFTER DELETE ON dictations BEGIN
    INSERT INTO dictations_fts(dictations_fts, rowid, final_text) VALUES ('delete', old.seq, old.final_text);
END;
CREATE TRIGGER dictations_au AFTER UPDATE OF final_text ON dictations BEGIN
    INSERT INTO dictations_fts(dictations_fts, rowid, final_text) VALUES ('delete', old.seq, old.final_text);
    INSERT INTO dictations_fts(rowid, final_text) VALUES (new.seq, new.final_text);
END;

-- Tentative segments are not indexed: they are rewritten constantly.
CREATE VIRTUAL TABLE segments_fts USING fts5(
    text,
    content = 'segments',
    content_rowid = 'seq',
    tokenize = 'unicode61 remove_diacritics 2'
);
CREATE TRIGGER segments_ai AFTER INSERT ON segments WHEN new.state != 'tentative' BEGIN
    INSERT INTO segments_fts(rowid, text) VALUES (new.seq, new.text);
END;
CREATE TRIGGER segments_ad AFTER DELETE ON segments WHEN old.state != 'tentative' BEGIN
    INSERT INTO segments_fts(segments_fts, rowid, text) VALUES ('delete', old.seq, old.text);
END;
CREATE TRIGGER segments_au AFTER UPDATE OF text, state ON segments BEGIN
    INSERT INTO segments_fts(segments_fts, rowid, text)
        SELECT 'delete', old.seq, old.text WHERE old.state != 'tentative';
    INSERT INTO segments_fts(rowid, text)
        SELECT new.seq, new.text WHERE new.state != 'tentative';
END;
