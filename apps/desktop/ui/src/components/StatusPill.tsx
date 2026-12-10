import { useEffect, useState } from "react";
import { api, type DictationStatus } from "../api";
import { useTauriEvent } from "../hooks";

const LABELS: Record<DictationStatus["state"], string> = {
  idle: "Ready",
  recording: "Listening…",
  transcribing: "Transcribing…",
  inserted: "Inserted",
  failed: "Failed",
};

/** Dictation state, driven by the backend "dictation-status" event. */
export function StatusPill() {
  const [status, setStatus] = useState<DictationStatus>({ state: "idle" });

  useEffect(() => {
    api.dictationStatus().then(setStatus).catch(() => {});
  }, []);
  useTauriEvent("dictation-status", setStatus);

  const level = status.state === "recording" ? Math.max(0, Math.min(1, status.level ?? 0)) : 0;
  return (
    <div className={`pill pill-${status.state}`} title={status.message ?? LABELS[status.state]} role="status">
      <span className="pill-dot" style={{ transform: `scale(${1 + level * 0.8})` }} />
      <span className="pill-label">{LABELS[status.state]}</span>
      {status.state === "failed" && status.message && <span className="pill-msg">{status.message}</span>}
    </div>
  );
}
