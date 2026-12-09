import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, errorText, shortTime, type Meeting } from "../api";
import {
  ACTIVE_STATES,
  EXPORT_FORMATS,
  MEETING_FINISHED_EVENT,
  MEETING_STATUS_EVENT,
  MEETING_TRANSCRIPT_EVENT,
  meetingsApi,
  type ExportFormat,
  type LiveSegment,
  type LiveTranscriptEvent,
  type MeetingDetail,
  type MeetingStatus,
  type Speaker,
} from "../api/meetings";
import { timecode } from "../api/media";
import { LevelMeter } from "../components/LevelMeter";
import { Player, type PlayerHandle } from "../components/Player";
import { LiveTranscript, TranscriptView } from "../components/TranscriptView";
import { Waveform } from "../components/Waveform";

export function MeetingsPage({ openId = null }: { openId?: string | null }) {
  const [meetings, setMeetings] = useState<Meeting[] | null>(null);
  const [status, setStatus] = useState<MeetingStatus>({ state: "idle" });
  const [selected, setSelected] = useState<string | null>(openId);
  useEffect(() => {
    if (openId) setSelected(openId);
  }, [openId]);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [live, setLive] = useState<{ meetingId: string | null; segments: LiveSegment[] }>({ meetingId: null, segments: [] });

  const reload = useCallback(() => {
    api
      .listMeetings()
      .then(setMeetings)
      .catch((e) => setError(errorText(e)));
  }, []);

  useEffect(() => {
    reload();
    meetingsApi.status().then(setStatus).catch(() => {});
    const un1 = listen<MeetingStatus>(MEETING_STATUS_EVENT, (e) => {
      setStatus((prev) => {
        if (prev.state !== e.payload.state) reload();
        return e.payload;
      });
    });
    const un2 = listen(MEETING_FINISHED_EVENT, reload);
    const un3 = listen<LiveTranscriptEvent>(MEETING_TRANSCRIPT_EVENT, (e) => {
      const { meetingId, segments } = e.payload;
      setLive((prev) => {
        const base = prev.meetingId === meetingId ? prev.segments : [];
        const seen = new Set(base.map((s) => s.id));
        const merged = [...base, ...segments.filter((s) => !seen.has(s.id))];
        merged.sort((a, b) => a.startMs - b.startMs);
        return { meetingId, segments: merged };
      });
    });
    return () => {
      un1.then((f) => f());
      un2.then((f) => f());
      un3.then((f) => f());
    };
  }, [reload]);

  const run = async (f: () => Promise<unknown>) => {
    setBusy(true);
    try {
      await f();
      setError(null);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
      reload();
    }
  };

  const active = ACTIVE_STATES.includes(status.state);
  const levels = status.levels ?? [];
  const twoTracks = levels.length > 1;
  const liveSegments = live.meetingId && live.meetingId === status.meetingId ? live.segments : [];

  if (selected) {
    return (
      <MeetingDetailView
        id={selected}
        onBack={() => {
          setSelected(null);
          reload();
        }}
      />
    );
  }

  return (
    <section className="page">
      <header className="page-header">
        <h1>Meetings</h1>
        <div className="spacer" />
        <button className="btn" disabled={busy || active} onClick={() => run(() => meetingsApi.importAudio())}>
          Import audio…
        </button>
        {!active && (
          <button className="btn primary" disabled={busy} onClick={() => run(meetingsApi.start)}>
            Start meeting
          </button>
        )}
      </header>
      {error && <div className="error">{error}</div>}
      {active && (
        <div className="card meeting-live">
          <div className="meeting-live-row">
            <span className={`rec-dot${status.paused ? " paused" : ""}`} />
            <strong className="meeting-timer">{timecode(status.elapsedMs ?? 0)}</strong>
            <span className="muted">{status.paused ? "Paused" : status.state === "recording" ? "Recording" : status.state}</span>
            {twoTracks ? (
              levels.map((l) => (
                <LevelMeter key={l.track} label={l.track === "system" ? "Others" : "Me"} level={status.paused ? 0 : l.level} />
              ))
            ) : (
              <LevelMeter level={status.paused ? 0 : (status.level ?? 0)} />
            )}
            <button className="btn" disabled={busy} onClick={() => run(() => meetingsApi.pause(!status.paused))}>
              {status.paused ? "Resume" : "Pause"}
            </button>
            <button className="btn primary" disabled={busy} onClick={() => run(meetingsApi.stop)}>
              Stop
            </button>
          </div>
          {(status.warnings ?? []).map((w) => (
            <div key={w} className="small warn-text">
              {w}
            </div>
          ))}
          {status.liveTranscript && (
            <div className="live-panel">
              <div className="live-panel-head">
                <h2 className="section-title">Live transcript</h2>
                <span className="tag live-tag" title="Draft text; replaced by the accurate transcript after the meeting">
                  live (draft)
                </span>
              </div>
              <LiveTranscript segments={liveSegments} />
            </div>
          )}
        </div>
      )}
      {status.state === "processing" && (
        <div className="banner">
          <span>Transcribing the last meeting…</span>
          {status.progress && (
            <progress max={status.progress[1]} value={status.progress[0]} />
          )}
        </div>
      )}
      <div className="list">
        {meetings === null ? null : meetings.length === 0 ? (
          <div className="empty">
            <h2>No meetings yet</h2>
            <p className="muted">Start a meeting to record your microphone and system audio, or import an audio file to transcribe it.</p>
          </div>
        ) : (
          meetings.map((m) => (
            <div className="row clickable" key={m.id} onClick={() => setSelected(m.id)}>
              <div className="row-main">
                <div className="row-text">{m.title || "Untitled meeting"}</div>
                <div className="row-meta">
                  {shortTime(m.startedAt)} · {m.source}
                  {m.endedAt && ` · ${timecode(Date.parse(m.endedAt) - Date.parse(m.startedAt))}`}
                </div>
              </div>
              {m.status === "interrupted" && (
                <button
                  className="btn small"
                  disabled={busy}
                  onClick={(e) => {
                    e.stopPropagation();
                    run(() => meetingsApi.recover(m.id));
                  }}
                >
                  Recover
                </button>
              )}
              <span className={`tag status-${m.status}`}>{m.status}</span>
            </div>
          ))
        )}
      </div>
    </section>
  );
}

function MeetingDetailView({ id, onBack }: { id: string; onBack: () => void }) {
  const [m, setM] = useState<MeetingDetail | null>(null);
  const [title, setTitle] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [info, setInfo] = useState<string | null>(null);
  const [time, setTime] = useState(0);
  const [duration, setDuration] = useState(0);
  const [exportOpen, setExportOpen] = useState(false);
  const player = useRef<PlayerHandle>(null);

  const load = useCallback(() => {
    meetingsApi
      .get(id)
      .then((d) => {
        setM(d);
        setTitle(d.title);
      })
      .catch((e) => setError(errorText(e)));
  }, [id]);

  useEffect(() => {
    load();
    const un = listen(MEETING_FINISHED_EVENT, load);
    return () => {
      un.then((f) => f());
    };
  }, [load]);

  const seek = (ms: number) => {
    player.current?.seek(ms);
    setTime(ms);
  };

  const saveTitle = async () => {
    if (!m || title.trim() === m.title) return;
    try {
      await meetingsApi.update(id, title.trim());
      load();
    } catch (e) {
      setError(errorText(e));
    }
  };

  const doExport = async (f: ExportFormat) => {
    setExportOpen(false);
    try {
      const p = await meetingsApi.exportMeeting(id, f);
      if (p) setInfo(`Exported to ${p}`);
    } catch (e) {
      setError(errorText(e));
    }
  };

  const remove = async () => {
    if (!window.confirm("Delete this meeting, its transcript and its audio files?")) return;
    try {
      await meetingsApi.remove(id);
      onBack();
    } catch (e) {
      setError(errorText(e));
    }
  };

  const audio = m?.audio.find((a) => a.exists);

  return (
    <section className="page">
      <header className="page-header">
        <button className="btn ghost" onClick={onBack}>
          ← Meetings
        </button>
        <div className="spacer" />
        {m?.status === "interrupted" && (
          <button className="btn" onClick={() => meetingsApi.recover(id).then(load, (e) => setError(errorText(e)))}>
            Recover
          </button>
        )}
        <div className="menu-wrap">
          <button className="btn" disabled={!m} onClick={() => setExportOpen((o) => !o)}>
            Export ▾
          </button>
          {exportOpen && (
            <div className="menu">
              {EXPORT_FORMATS.map((f) => (
                <button key={f.id} className="menu-item" onClick={() => doExport(f.id)}>
                  {f.label}
                </button>
              ))}
            </div>
          )}
        </div>
        <button className="btn danger" disabled={!m} onClick={remove}>
          Delete
        </button>
      </header>
      {error && <div className="error">{error}</div>}
      {info && <div className="muted small">{info}</div>}
      {!m ? (
        !error && <p className="muted">Loading…</p>
      ) : (
        <div className="meeting-detail">
          <div className="meeting-title-row">
            <input
              className="meeting-title"
              value={title}
              onChange={(e) => setTitle(e.target.value)}
              onBlur={saveTitle}
              onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
              aria-label="Title"
            />
            <span className={`tag status-${m.status}`}>{m.status}</span>
          </div>
          <div className="muted small">
            {shortTime(m.startedAt)} · {m.source}
          </div>
          {audio ? (
            <div className="card media-card">
              <Player ref={player} path={audio.mediaPath} onTime={setTime} onDuration={setDuration} />
              <Waveform path={audio.mediaPath} currentMs={time} durationMs={duration || audio.durationMs} onSeek={seek} />
            </div>
          ) : (
            m.audio.length > 0 && <p className="muted small">The audio files of this meeting have been deleted.</p>
          )}
          {m.notes && (
            <div className="card">
              <h2 className="section-title">Summary</h2>
              <div className="meeting-notes selectable">{m.notes}</div>
            </div>
          )}
          {m.speakers.length > 0 && m.status !== "processing" && (
            <SpeakerNames meetingId={m.id} speakers={m.speakers} onSaved={load} onError={(e) => setError(errorText(e))} />
          )}
          <div className="card">
            <h2 className="section-title">Transcript</h2>
            {m.status === "processing" ? (
              <p className="muted">Transcribing… this page updates when it is done.</p>
            ) : (
              <TranscriptView segments={m.segments} currentMs={time} onSeek={seek} />
            )}
          </div>
        </div>
      )}
    </section>
  );
}

/** Rename the diarized speakers of a meeting ("Speaker 1" → "Anna"). */
function SpeakerNames(props: {
  meetingId: string;
  speakers: Speaker[];
  onSaved: () => void;
  onError: (e: unknown) => void;
}) {
  const [names, setNames] = useState<Record<string, string>>({});

  // Sync only entries whose stored name changed, so a reload after saving one
  // speaker does not wipe what is being typed for another.
  const stored = useRef<Record<string, string>>({});
  useEffect(() => {
    setNames((cur) => {
      const next: Record<string, string> = {};
      for (const s of props.speakers) {
        const name = s.displayName ?? "";
        next[s.id] = s.id in cur && stored.current[s.id] === name ? cur[s.id] : name;
      }
      stored.current = Object.fromEntries(props.speakers.map((s) => [s.id, s.displayName ?? ""]));
      return next;
    });
  }, [props.speakers]);

  const save = async (s: Speaker) => {
    const name = (names[s.id] ?? "").trim();
    if (name === (s.displayName ?? "")) return;
    try {
      await meetingsApi.renameSpeaker(props.meetingId, s.id, name);
      props.onSaved();
    } catch (e) {
      props.onError(e);
    }
  };

  return (
    <div className="card">
      <h2 className="section-title">Speakers</h2>
      {props.speakers.map((s, i) => (
        <label key={s.id} className="setting-row">
          <span>Speaker {s.label.replace(/^S/, "") || i + 1}</span>
          <input
            value={names[s.id] ?? ""}
            placeholder="Name"
            maxLength={80}
            onChange={(e) => setNames((n) => ({ ...n, [s.id]: e.target.value }))}
            onBlur={() => save(s)}
            onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
            aria-label={`Name of speaker ${s.label}`}
          />
        </label>
      ))}
      <div className="muted small">Detected from the voices of the other participants. Names are stored on this computer only.</div>
    </div>
  );
}
