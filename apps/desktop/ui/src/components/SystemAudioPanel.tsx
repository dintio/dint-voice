import { useCallback, useEffect, useState } from "react";
import { relaunch } from "@tauri-apps/plugin-process";
import { useAction, useLiveStatus } from "../hooks";
import { ACTIVE_STATES, IDLE_MEETING, meetingsApi, type SystemAudioStatus } from "../api/meetings";
import { LevelMeter } from "./LevelMeter";
import { errorText, timecode } from "../utils";

/**
 * Record only what the Mac plays (a YouTube video, a webinar, a call you
 * only listen to), without the microphone. The recording is transcribed like
 * a meeting and shows up under Meetings.
 */
export function SystemAudioPanel(props: { busyElsewhere?: boolean; onOpenMeetings?: () => void }) {
  const status = useLiveStatus(meetingsApi.status, IDLE_MEETING, "meeting-status");
  const [sys, setSys] = useState<SystemAudioStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [info, setInfo] = useState<string | null>(null);
  const [needsRestart, setNeedsRestart] = useState(false);
  const { busy, run } = useAction({ onError: (e) => setError(errorText(e)), onSuccess: () => setError(null) });

  const refresh = useCallback(() => {
    meetingsApi.systemAudioStatus().then(setSys).catch(() => {});
  }, []);
  useEffect(() => {
    refresh();
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, [refresh]);

  const allow = async () => {
    try {
      const r = await meetingsApi.requestSystemAudioPermission();
      // Only macOS before 14.2 (ScreenCaptureKit) needs a restart after granting.
      setNeedsRestart(!r.granted && !!r.message?.includes("restart"));
      setError(r.granted ? null : r.message);
      refresh();
    } catch (e) {
      setError(errorText(e));
    }
  };

  const active = ACTIVE_STATES.includes(status.state);
  const levels = status.levels ?? [];
  const level = levels.find((l) => l.track === "system")?.level ?? 0;
  const unsupported = sys?.state === "unsupported";

  const stop = () =>
    run(async () => {
      await meetingsApi.stop();
      setInfo("Transcribing… The transcript appears under Meetings.");
    });

  return (
    <div className="card system-audio-controls">
      <strong>Record system audio</strong>
      {sys?.state === "needs_permission" && (
        <div className="banner">
          <span>{sys.message}</span>
          <div className="spacer" />
          {needsRestart ? (
            <button className="btn small primary" onClick={() => relaunch().catch((e) => setError(errorText(e)))}>
              Restart Dint Voice
            </button>
          ) : (
            <button className="btn small primary" onClick={allow}>
              Allow access
            </button>
          )}
          <button className="btn small ghost" onClick={refresh}>
            Check again
          </button>
        </div>
      )}
      {active ? (
        <div className="meeting-live-row">
          <span className={`rec-dot${status.paused ? " paused" : ""}`} />
          <strong className="meeting-timer">{timecode(status.elapsedMs)}</strong>
          <span className="muted">{status.paused ? "Paused" : status.state === "recording" ? "Recording" : status.state}</span>
          <LevelMeter label={levels.length > 1 ? "Others" : undefined} level={status.paused ? 0 : level} />
          <button className="btn" disabled={busy} onClick={() => run(() => meetingsApi.pause(!status.paused))}>
            {status.paused ? "Resume" : "Pause"}
          </button>
          <button className="btn primary" disabled={busy} onClick={stop}>
            Stop
          </button>
        </div>
      ) : (
        <div className="capture-row">
          <span className="muted small">
            {status.state === "processing" ? "Transcribing the last recording…" : "Everything your Mac plays, without your microphone."}
          </span>
          <div className="btn-row capture-actions">
            {props.onOpenMeetings && (
              <button className="btn ghost" onClick={props.onOpenMeetings}>
                Transcripts
              </button>
            )}
            <button
              className="btn primary"
              disabled={busy || unsupported || props.busyElsewhere}
              title={unsupported ? (sys?.message ?? undefined) : undefined}
              onClick={() =>
                run(async () => {
                  setInfo(null);
                  await meetingsApi.startSystemAudio();
                })
              }
            >
              Record system audio
            </button>
          </div>
        </div>
      )}
      {(status.warnings ?? []).map((w) => (
        <div key={w} className="small warn-text">
          {w}
        </div>
      ))}
      {error && <div className="small error-text">{error}</div>}
      {info && !active && <div className="small muted">{info}</div>}
      <div className="muted small">
        {unsupported
          ? sys?.message
          : "For YouTube videos, webinars or meetings you only listen to. Transcribed when you stop, like a meeting."}
      </div>
    </div>
  );
}
