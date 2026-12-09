import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { errorText } from "../api";
import {
  CAMERA_FINISHED_EVENT,
  CAMERA_STATUS_EVENT,
  formatBytes,
  mediaApi,
  stripCode,
  timecode,
  type CameraDevice,
  type CameraStatus,
} from "../api/media";
import { ErrorNote } from "./ErrorNote";
import { LevelMeter } from "./LevelMeter";

const LIVE = ["arming", "recording", "paused", "finalizing", "processing"];
const SIZES = ["1280x720", "1920x1080", "640x480"];
const IDLE: CameraStatus = { state: "idle", elapsedMs: 0, level: 0, bytes: 0 };

/** "Record camera" card: device picker, start/stop and a live timer. */
export function CameraPanel(props: { screenBusy: boolean; onFinished: () => void }) {
  const { onFinished } = props;
  const [devices, setDevices] = useState<CameraDevice[] | null>(null);
  const [device, setDevice] = useState("");
  const [size, setSize] = useState(SIZES[0]);
  const [fps, setFps] = useState(30);
  const [status, setStatus] = useState<CameraStatus>(IDLE);
  const [error, setError] = useState<string | null>(null);
  const [permission, setPermission] = useState(false);
  const [busy, setBusy] = useState(false);

  const fail = (e: unknown) => {
    const msg = errorText(e);
    if (msg.includes("E_CAMERA_PERMISSION")) setPermission(true);
    setError(stripCode(msg));
  };

  const load = useCallback(() => {
    mediaApi
      .cameraDevices()
      .then((d) => {
        setDevices(d);
        setPermission(false);
        setDevice((cur) => (cur && d.some((x) => x.id === cur) ? cur : (d[0]?.id ?? "")));
      })
      .catch((e) => {
        setDevices([]);
        const msg = errorText(e);
        if (msg.includes("E_CAMERA_PERMISSION")) setPermission(true);
        setError(stripCode(msg));
      });
  }, []);

  useEffect(() => {
    load();
    mediaApi.cameraStatus().then(setStatus).catch(() => {});
    const un1 = listen<CameraStatus>(CAMERA_STATUS_EVENT, (e) => setStatus(e.payload));
    const un2 = listen(CAMERA_FINISHED_EVENT, onFinished);
    return () => {
      un1.then((f) => f());
      un2.then((f) => f());
    };
  }, [load, onFinished]);

  const run = async (f: () => Promise<unknown>) => {
    setBusy(true);
    try {
      await f();
      setError(null);
    } catch (e) {
      fail(e);
    } finally {
      setBusy(false);
      onFinished();
    }
  };

  const live = LIVE.includes(status.state);

  return (
    <div className="card camera-controls">
      <strong>Record camera</strong>
      {permission && (
        <div className="banner">
          <span>Dint Voice needs permission to use the camera.</span>
          <div className="spacer" />
          <button className="btn small" onClick={() => mediaApi.openCameraPermission().catch(fail)}>
            Open System Settings
          </button>
          <button className="btn small ghost" onClick={load}>
            Check again
          </button>
        </div>
      )}
      {live ? (
        <div className="meeting-live-row">
          <span className="rec-dot" />
          <strong className="meeting-timer">{timecode(status.elapsedMs)}</strong>
          <span className="muted">{status.state === "processing" ? "Saving…" : status.state === "arming" ? "Starting…" : "Recording camera"}</span>
          <LevelMeter level={status.level} />
          {status.bytes > 0 && <span className="small muted">{formatBytes(status.bytes)}</span>}
          {status.state !== "processing" && (
            <button className="btn primary" disabled={busy} onClick={() => run(mediaApi.cameraStop)}>
              Stop
            </button>
          )}
        </div>
      ) : (
        <div className="capture-row">
          <div className="btn-row capture-selects">
            <select className="capture-target" value={device} onChange={(e) => setDevice(e.target.value)} disabled={!devices?.length}>
              {devices === null && <option>Looking for cameras…</option>}
              {devices?.length === 0 && <option value="">No camera found</option>}
              {devices?.map((d) => (
                <option key={d.id} value={d.id}>
                  {d.name}
                </option>
              ))}
            </select>
            <select value={size} onChange={(e) => setSize(e.target.value)} aria-label="Resolution">
              {SIZES.map((s) => (
                <option key={s} value={s}>
                  {s.replace("x", "×")}
                </option>
              ))}
            </select>
            <select value={fps} onChange={(e) => setFps(Number(e.target.value))} aria-label="Frame rate">
              <option value={30}>30 fps</option>
              <option value={15}>15 fps</option>
            </select>
          </div>
          <div className="btn-row capture-actions">
            <button className="btn ghost" onClick={load}>
              Refresh
            </button>
            <button
              className="btn primary"
              disabled={busy || !device || props.screenBusy}
              onClick={() => run(() => mediaApi.cameraStart(device, fps, size))}
            >
              {busy ? "Starting…" : "Record camera"}
            </button>
          </div>
        </div>
      )}
      {status.error && <ErrorNote text={status.error} />}
      {error && <ErrorNote text={error} />}
      <div className="muted small">The camera is recorded with your microphone.</div>
    </div>
  );
}
