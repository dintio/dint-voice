import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, errorText, type DownloadProgress, type Settings } from "../api";
import {
  DIARIZE_KEY,
  LIVE_TRANSCRIPT_KEY,
  MIC_DEVICE_KEY,
  SYSTEM_AUDIO_KEY,
  meetingsApi,
  type RecordingInfo,
  type SystemAudioStatus,
} from "../api/meetings";
import { formatBytes, mediaApi, type StorageInfo } from "../api/media";
import { Switch } from "../pages/Plugins";
import { UpdateProgress } from "../components/UpdateBanner";

const KEYS = [
  MIC_DEVICE_KEY,
  SYSTEM_AUDIO_KEY,
  LIVE_TRANSCRIPT_KEY,
  DIARIZE_KEY,
  "retention.audio_days",
  "retention.video_days",
  "recording.min_free_mb_audio",
  "recording.min_free_mb_video",
  "video.fps",
  "video.codec",
  "video.max_resolution",
  "video.show_cursor",
];

function numOrNull(v: string): number | null {
  const n = parseInt(v, 10);
  return Number.isFinite(n) && n > 0 ? n : null;
}

export function RecordingSection() {
  const [s, setS] = useState<Settings | null>(null);
  const [info, setInfo] = useState<RecordingInfo | null>(null);
  const [sys, setSys] = useState<SystemAudioStatus | null>(null);
  const [storage, setStorage] = useState<StorageInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [progress, setProgress] = useState<DownloadProgress | null>(null);

  // Progress of the speaker-detection model download (shared `model-download` event).
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let disposed = false;
    listen<DownloadProgress>("model-download", (e) => {
      if (e.payload.model !== info?.diarize.model) return;
      if (e.payload.done) {
        setProgress(null);
        if (e.payload.error) setError(`Download failed: ${e.payload.error}`);
        meetingsApi.info().then(setInfo).catch(() => {});
      } else {
        setProgress(e.payload);
      }
    }).then((u) => (disposed ? u() : (unlisten = u)));
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [info?.diarize.model]);

  const downloadDiarize = async () => {
    if (!info) return;
    try {
      setError(null);
      setProgress({ model: info.diarize.model, downloaded: 0, total: null, done: false, error: null });
      await api.downloadModel(info.diarize.model);
    } catch (e) {
      setProgress(null);
      setError(errorText(e));
    }
  };

  useEffect(() => {
    api.getSettings(KEYS).then(setS).catch((e) => setError(errorText(e)));
    meetingsApi.info().then(setInfo).catch((e) => setError(errorText(e)));
    meetingsApi.systemAudioStatus().then(setSys).catch(() => {});
    mediaApi.storageInfo().then(setStorage).catch(() => {});
  }, []);

  const set = async (key: string, value: unknown) => {
    setS((prev) => ({ ...(prev ?? {}), [key]: value }));
    try {
      await api.setSetting(key, value);
      setError(null);
    } catch (e) {
      setError(errorText(e));
    }
  };

  /** Number inputs for non-optional settings: ignore empty/invalid input (the
   *  backend refuses null for these keys; the default comes from get_settings). */
  const setNumber = (key: string, raw: string) => {
    const n = numOrNull(raw);
    if (n !== null) void set(key, n);
  };

  const cleanNow = async () => {
    try {
      const r = await mediaApi.runRetention();
      setNote(r.deletedFiles > 0 ? `Removed ${r.deletedFiles} files (${formatBytes(r.freedBytes)}).` : "Nothing to clean up.");
      setStorage(await mediaApi.storageInfo());
    } catch (e) {
      setError(errorText(e));
    }
  };

  if (!s) {
    return (
      <>
        <h2 className="section-title">Recording</h2>
        <div className="card">{error ? <div className="error-text">{error}</div> : <span className="muted">Loading…</span>}</div>
      </>
    );
  }

  const days = (key: string) => (typeof s[key] === "number" ? String(s[key]) : "");

  return (
    <>
      <h2 className="section-title">Recording</h2>
      <div className="card">
        {error && <div className="error-text">{error}</div>}
        <label className="setting-row">
          <span>Microphone for meetings</span>
          <select value={(s[MIC_DEVICE_KEY] as string | null) ?? ""} onChange={(e) => set(MIC_DEVICE_KEY, e.target.value || null)}>
            <option value="">System default</option>
            {info?.micDevices.map((d) => (
              <option key={d.id} value={d.id}>
                {d.name}
                {d.isDefault ? " (default)" : ""}
              </option>
            ))}
          </select>
        </label>
        <div className="setting-row">
          <span>Record system audio (other participants)</span>
          <Switch
            label="Record system audio"
            checked={s[SYSTEM_AUDIO_KEY] === true}
            disabled={sys !== null && sys.state === "unsupported"}
            onChange={(v: boolean) => set(SYSTEM_AUDIO_KEY, v)}
          />
        </div>
        <div className={`small ${sys && sys.state !== "available" ? "warn-text" : "muted"}`}>
          {sys === null
            ? "Checking system audio…"
            : sys.state === "available"
              ? "System audio is recorded as a separate track (“Others”)."
              : (sys.message ?? "System audio capture is not available.")}
        </div>
        <div className="setting-row">
          <span>Live transcript while recording</span>
          <Switch label="Live transcript" checked={s[LIVE_TRANSCRIPT_KEY] === true} onChange={(v: boolean) => set(LIVE_TRANSCRIPT_KEY, v)} />
        </div>
        <div className="muted small">Draft text during the meeting; the accurate transcript replaces it when the meeting ends.</div>
        <div className="setting-row">
          <span>Detect speakers</span>
          <Switch label="Detect speakers" checked={s[DIARIZE_KEY] === true} onChange={(v: boolean) => set(DIARIZE_KEY, v)} />
        </div>
        {info && s[DIARIZE_KEY] === true && (
          <div className="setting-row">
            <span className="muted small">
              {info.diarize.installed
                ? `${info.diarize.name}: installed.`
                : `Needs the ${info.diarize.name} model (${formatBytes(info.diarize.sizeBytes)}).`}
            </span>
            {!info.diarize.installed &&
              (progress || info.diarize.downloading ? (
                <button className="btn ghost small" onClick={() => api.cancelDownload()}>
                  Cancel
                </button>
              ) : (
                <button className="btn small primary" onClick={downloadDiarize}>
                  Download
                </button>
              ))}
          </div>
        )}
        {progress && <UpdateProgress downloaded={progress.downloaded} total={progress.total} />}
        <div className="muted small">
          Splits the other participants (system audio, or an imported file) into Speaker 1, Speaker 2, … after the
          meeting. Runs on this computer; you can rename speakers in the transcript.
        </div>
      </div>

      <h2 className="section-title">Storage</h2>
      <div className="card">
        <label className="setting-row">
          <span>Delete meeting audio after (days)</span>
          <input
            type="number"
            min={0}
            placeholder="Keep forever"
            value={days("retention.audio_days")}
            onChange={(e) => set("retention.audio_days", numOrNull(e.target.value))}
          />
        </label>
        <label className="setting-row">
          <span>Delete screen recordings after (days)</span>
          <input
            type="number"
            min={0}
            placeholder="Keep forever"
            value={days("retention.video_days")}
            onChange={(e) => set("retention.video_days", numOrNull(e.target.value))}
          />
        </label>
        <div className="muted small">Transcripts and summaries are kept; only audio and video files are removed. Empty = keep forever.</div>
        <label className="setting-row">
          <span>Stop audio recording below (MB free)</span>
          <input
            type="number"
            min={50}
            value={Number(s["recording.min_free_mb_audio"])}
            onChange={(e) => setNumber("recording.min_free_mb_audio", e.target.value)}
          />
        </label>
        <label className="setting-row">
          <span>Stop video recording below (MB free)</span>
          <input
            type="number"
            min={100}
            value={Number(s["recording.min_free_mb_video"])}
            onChange={(e) => setNumber("recording.min_free_mb_video", e.target.value)}
          />
        </label>
        <div className="setting-row">
          <span className="muted small">Free disk space: {formatBytes(storage?.freeBytes)}</span>
          <button className="btn small" onClick={cleanNow}>
            Clean up now
          </button>
        </div>
        {note && <div className="muted small">{note}</div>}
      </div>

      <h2 className="section-title">Screen recording</h2>
      <div className="card">
        <div className="setting-row">
          <span>ffmpeg</span>
          {info?.ffmpeg ? (
            <span className="tag status-ready" title={info.ffmpeg}>
              found
            </span>
          ) : (
            <span className="small error-text">Not found. Install with `brew install ffmpeg`.</span>
          )}
        </div>
        {info && !info.screenSupported && <div className="muted small">Screen recording is only available on macOS.</div>}
        <label className="setting-row">
          <span>Frame rate</span>
          <select value={String(s["video.fps"])} onChange={(e) => set("video.fps", Number(e.target.value))}>
            {[15, 24, 30, 60].map((f) => (
              <option key={f} value={f}>
                {f} fps
              </option>
            ))}
          </select>
        </label>
        <label className="setting-row">
          <span>Codec</span>
          <select value={s["video.codec"] as string} onChange={(e) => set("video.codec", e.target.value)}>
            <option value="h264">H.264 (most compatible)</option>
            <option value="hevc">HEVC (smaller files)</option>
          </select>
        </label>
        <label className="setting-row">
          <span>Maximum resolution</span>
          <select value={s["video.max_resolution"] as string} onChange={(e) => set("video.max_resolution", e.target.value)}>
            <option value="720p">720p</option>
            <option value="1080p">1080p</option>
            <option value="1440p">1440p</option>
            <option value="2160p">4K</option>
            <option value="native">Native</option>
          </select>
        </label>
        <div className="setting-row">
          <span>Show mouse cursor</span>
          <Switch label="Show mouse cursor" checked={s["video.show_cursor"] === true} onChange={(v: boolean) => set("video.show_cursor", v)} />
        </div>
      </div>
    </>
  );
}
