import { useCallback, useEffect, useState } from "react";
import { PageIntro } from "./pageInfo";
import { relaunch } from "@tauri-apps/plugin-process";
import { onboardingApi } from "../onboarding/api";
import { useAction, useLiveStatus } from "../hooks";
import { meetingsApi, type ScreenRecording, type ScreenStatus, type ScreenTarget } from "../api/meetings";
import { mediaApi, type PickedRegion } from "../api/media";
import { anchorOf } from "../api/share";
import { SystemAudioPanel } from "../components/SystemAudioPanel";
import { CameraPanel } from "../components/CameraPanel";
import { ErrorNote } from "../components/ErrorNote";
import { LevelMeter } from "../components/LevelMeter";
import { Player } from "../components/Player";
import { IS_MAC } from "../shortcuts";
import { errorText, formatBytes, shortTime, timecode } from "../utils";

const LIVE = ["arming", "recording", "paused", "finalizing", "processing"];
/** `list_recordings` rows; `kind` tells screen and camera recordings apart. */
type Recording = ScreenRecording;
const IDLE: ScreenStatus = { state: "idle", recordingId: null, elapsedMs: 0, level: 0, paused: false, droppedFrames: 0, error: null };

export function RecordingsPage() {
  const [targets, setTargets] = useState<ScreenTarget[]>([]);
  const [target, setTarget] = useState("");
  const [recordings, setRecordings] = useState<Recording[] | null>(null);
  const [region, setRegion] = useState<PickedRegion | null>(null);
  const [picking, setPicking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [permission, setPermission] = useState(false);
  /** The user went through the allow flow; macOS applies the grant only after a restart. */
  const [asked, setAsked] = useState(false);
  const [open, setOpen] = useState<string | null>(null);
  const [info, setInfo] = useState<string | null>(null);

  const reload = useCallback(() => {
    meetingsApi
      .listRecordings()
      .then(setRecordings)
      .catch((e) => setError(errorText(e)));
  }, []);

  const status = useLiveStatus(meetingsApi.screenStatus, IDLE, "screen-status", "screen-finished", reload);
  const fail = useCallback((e: unknown) => {
    const msg = errorText(e);
    if (msg.includes("E_PERMISSION")) setPermission(true);
    else setError(msg);
  }, []);
  const { busy, run } = useAction({ onError: fail, onSuccess: () => setError(null), after: reload });

  const loadTargets = useCallback(() => {
    meetingsApi
      .screenTargets()
      .then((t) => {
        setTargets(t);
        setPermission(false);
        setTarget((cur) => (cur && t.some((x) => x.id === cur) ? cur : (t[0]?.id ?? "")));
      })
      .catch(fail);
  }, [fail]);

  useEffect(() => {
    reload();
    loadTargets();
  }, [reload, loadTargets]);

  /** Ask macOS for Screen Recording: shows the system prompt the first time;
   *  once asked, macOS no longer prompts, so open System Settings instead. */
  const allowScreen = async () => {
    try {
      const s = await onboardingApi.requestPermission("screen");
      // Granted or not, this process may only see it after a restart.
      setAsked(true);
      if (s.state === "granted") {
        loadTargets();
        return;
      }
      await onboardingApi.openPermissionSettings("screen");
    } catch (e) {
      setError(errorText(e));
    }
  };

  const live = LIVE.includes(status.state);
  const displays = targets.filter((t) => t.kind === "display");
  const targetIsDisplay = displays.some((t) => t.id === target);

  const pickRegion = async () => {
    setPicking(true);
    try {
      const r = await mediaApi.regionPick(target);
      if (r) setRegion(r);
      setError(null);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setPicking(false);
    }
  };

  const startScreen = () =>
    meetingsApi.screenStart(
      target,
      region && targetIsDisplay ? { x: region.x, y: region.y, width: region.width, height: region.height } : null,
    );
  const windows = targets.filter((t) => t.kind === "window");

  return (
    <section className="page">
      <header className="page-header">
        <h1>Recordings</h1>
      </header>
      <PageIntro page="recordings" />
      {permission && (
        <div className="banner">
          <span>
            {asked
              ? "Turn on Dint Voice under Screen & System Audio Recording, then restart Dint Voice: macOS only applies the permission after a restart."
              : "Dint Voice needs permission to record the screen."}
          </span>
          <div className="spacer" />
          {asked ? (
            <button className="btn small primary" onClick={() => relaunch().catch((e) => setError(errorText(e)))}>
              Restart Dint Voice
            </button>
          ) : (
            <button className="btn small primary" onClick={allowScreen}>
              Allow access
            </button>
          )}
          <button className="btn small" onClick={() => meetingsApi.openScreenPermission().catch((e) => setError(errorText(e)))}>
            Open System Settings
          </button>
          <button className="btn small ghost" onClick={loadTargets}>
            Check again
          </button>
        </div>
      )}
      {error && <ErrorNote text={error} />}
      {info && <div className="muted small">{info}</div>}
      <div className="card screen-controls">
        <strong>Record screen</strong>
        {live ? (
          <div className="meeting-live-row">
            <span className={`rec-dot${status.paused ? " paused" : ""}`} />
            <strong className="meeting-timer">{timecode(status.elapsedMs)}</strong>
            <span className="muted">{status.state === "processing" ? "Saving…" : status.paused ? "Paused" : "Recording screen"}</span>
            <LevelMeter level={status.paused ? 0 : status.level} />
            {status.droppedFrames > 0 && <span className="small warn-text">{status.droppedFrames} frames dropped</span>}
            {status.state !== "processing" && (
              <>
                <button className="btn" disabled={busy} onClick={() => run(() => meetingsApi.screenPause(!status.paused))}>
                  {status.paused ? "Resume" : "Pause"}
                </button>
                <button className="btn primary" disabled={busy} onClick={() => run(meetingsApi.screenStop)}>
                  Stop
                </button>
              </>
            )}
          </div>
        ) : (
          <div className="capture-row">
            <select
              className="capture-target"
              value={target}
              onChange={(e) => {
                setTarget(e.target.value);
                setRegion(null);
              }}
              disabled={targets.length === 0}
            >
              {displays.length > 0 && (
                <optgroup label="Screens">
                  {displays.map((t) => (
                    <option key={t.id} value={t.id}>
                      {t.name} ({t.width}×{t.height})
                    </option>
                  ))}
                </optgroup>
              )}
              {windows.length > 0 && (
                <optgroup label="Windows">
                  {windows.map((t) => (
                    <option key={t.id} value={t.id}>
                      {t.app ? `${t.app} – ` : ""}
                      {t.name || "Untitled"}
                    </option>
                  ))}
                </optgroup>
              )}
            </select>
            <div className="btn-row capture-actions">
              <button className="btn ghost" onClick={loadTargets}>
                Refresh
              </button>
              <button
                className="btn"
                disabled={!targetIsDisplay || picking}
                title={targetIsDisplay ? "Record only part of this screen" : "Regions work on whole screens only"}
                onClick={pickRegion}
              >
                {picking ? "Selecting…" : "Select region"}
              </button>
              <button className="btn primary" disabled={busy || !target} onClick={() => run(startScreen)}>
                Record screen
              </button>
            </div>
          </div>
        )}
        {!live && region && targetIsDisplay && (
          <div className="small">
            <span className="region-chip">
              Region {region.pixelWidth}×{region.pixelHeight} px at {Math.round(region.x)},{Math.round(region.y)}
              <button className="btn small ghost" onClick={() => setRegion(null)} aria-label="Clear region">
                ×
              </button>
            </span>
          </div>
        )}
        {status.error && <ErrorNote text={status.error} />}
        <div className="muted small">The screen is recorded with your microphone. System audio is not captured yet.</div>
      </div>
      <SystemAudioPanel busyElsewhere={live} />
      <CameraPanel screenBusy={live} onFinished={reload} />
      <div className="list">
        {recordings === null ? null : recordings.length === 0 ? (
          <div className="empty">
            <h2>No recordings yet</h2>
            <p className="muted">Choose a screen, window or camera above and press Record.</p>
          </div>
        ) : (
          recordings.map((r) => (
            <div className="row recording-row" key={r.id}>
              <div className="row-main">
                <div className="row-text">
                  {r.kind === "camera" ? "Camera recording" : "Screen recording"} · {shortTime(r.startedAt)}
                  {r.recovered && <span className="tag">recovered</span>}
                </div>
                <div className="row-meta">
                  {timecode(r.durationMs)}
                  {r.width > 0 && ` · ${r.width}×${r.height}`} · {formatBytes(r.bytes)} · <span className={`status-${r.state}`}>{r.state}</span>
                  {r.meetingId && " · transcribed"}
                </div>
                {open === r.id && r.mediaPath && (
                  <div className="recording-player">
                    <Player path={r.mediaPath} video waveform />
                  </div>
                )}
              </div>
              <div className="btn-row">
                {r.mediaPath && (
                  <button className="btn small" onClick={() => setOpen(open === r.id ? null : r.id)}>
                    {open === r.id ? "Hide" : "Play"}
                  </button>
                )}
                {r.mediaPath &&
                  (r.meetingId ? (
                    <>
                      <button className="btn small" onClick={() => run(async () => {
                        const p = await meetingsApi.exportMeeting(r.meetingId!, "srt");
                        if (p) setInfo(`Subtitles saved to ${p}`);
                      })}>
                        Subtitles (SRT)
                      </button>
                      <button className="btn small" onClick={() => run(async () => {
                        const p = await meetingsApi.exportMeeting(r.meetingId!, "vtt");
                        if (p) setInfo(`Subtitles saved to ${p}`);
                      })}>
                        WebVTT
                      </button>
                    </>
                  ) : (
                    <button className="btn small" disabled={busy} onClick={() => run(async () => {
                      await meetingsApi.transcribeRecording(r.id);
                      setInfo("Transcription started. It appears under Meetings when ready.");
                    })}>
                      Transcribe
                    </button>
                  ))}
                {r.mediaPath && !LIVE.includes(r.state) && (
                  <>
                    <button className="btn small" disabled={busy} title="Save a copy of the video" onClick={() => run(async () => {
                      const p = await meetingsApi.saveRecording(r.id);
                      if (p) setInfo(`Saved to ${p}`);
                    })}>
                      Save…
                    </button>
                    {IS_MAC && (
                      <button className="btn small" disabled={busy} title="AirDrop, Mail, Messages and more" onClick={(e) => {
                        const anchor = anchorOf(e.currentTarget);
                        run(() => meetingsApi.shareRecording(r.id, anchor));
                      }}>
                        Share…
                      </button>
                    )}
                  </>
                )}
                {r.mediaPath && (
                  <button
                    className="btn small danger"
                    onClick={() => window.confirm("Delete the video files of this recording?") && run(() => meetingsApi.deleteRecording(r.id))}
                  >
                    Delete
                  </button>
                )}
              </div>
            </div>
          ))
        )}
      </div>
    </section>
  );
}
