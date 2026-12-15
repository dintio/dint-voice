// AI buttons on a meeting page: Summarize, Action points, Decisions,
// Follow-up email. Without a usable model they are greyed out; a click then
// downloads (or uses) the recommended local model and runs the action after.
import { useCallback, useEffect, useRef, useState } from "react";
import { aiApi, type AiState } from "../api/ai";
import { formatSize, localAiApi, type LocalDownloadProgress, type LocalModels } from "../api/localAi";
import { aiReadiness, MEETING_ACTIONS, MEETING_AI_TASKS, meetingAiApi, type MeetingAction } from "../api/meetingAi";
import { useTauriEvent } from "../hooks";
import { errorText } from "../utils";
import { UpdateProgress } from "./UpdateBanner";

export function MeetingAi(props: {
  meetingId: string;
  /** A transcript exists (status `ready`, at least one segment). */
  hasTranscript: boolean;
  /** Summarize stored new notes: reload the meeting. */
  onNotesSaved: () => void;
}) {
  const [ai, setAi] = useState<AiState | null>(null);
  const [local, setLocal] = useState<LocalModels | null>(null);
  const [progress, setProgress] = useState<LocalDownloadProgress | null>(null);
  const [running, setRunning] = useState<MeetingAction | null>(null);
  const [result, setResult] = useState<{ action: MeetingAction; text: string } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  /** Action to run once the model download finishes (latest click wins). */
  const pending = useRef<MeetingAction | null>(null);
  const [queued, setQueued] = useState<MeetingAction | null>(null);
  const queue = (a: MeetingAction | null) => {
    pending.current = a;
    setQueued(a);
  };

  const fetchState = useCallback(async () => {
    const [a, l] = await Promise.all([aiApi.get(), localAiApi.list()]);
    setAi(a);
    setLocal(l);
    return [a, l] as const;
  }, []);
  const load = useCallback(() => {
    fetchState().catch((e) => setError(errorText(e)));
  }, [fetchState]);
  useEffect(load, [load]);
  useTauriEvent("ai-changed", load);
  useTauriEvent("local-models-changed", load);
  useTauriEvent("local-model-download", (p) => {
    if (!p.done) {
      setProgress(p);
      return;
    }
    setProgress(null);
    const next = pending.current;
    queue(null);
    if (p.error) {
      if (next && p.error !== "Cancelled") setError(`Downloading the model failed: ${p.error}`);
      load();
      return;
    }
    // Run the queued action only when summaries now have a working model
    // (the download may have come from the Models page for other tasks).
    fetchState()
      .then(([a, l]) => {
        if (!next) return;
        if (aiReadiness(a, l, null).kind === "ready") void run(next);
        else setError(a.errors.summary ? `${a.errors.summary}. Click again to use the downloaded model.` : "The model is downloaded; click again to use it for meeting summaries.");
      })
      .catch((e) => setError(errorText(e)));
  });

  const downloading = progress?.model ?? local?.downloading ?? null;
  const readiness = aiReadiness(ai, local, downloading);
  const ready = readiness.kind === "ready";

  const run = async (action: MeetingAction) => {
    setRunning(action);
    setError(null);
    setCopied(false);
    try {
      const text = await meetingAiApi.run(props.meetingId, action);
      if (action === "summary") {
        setResult(null);
        props.onNotesSaved();
      } else {
        setResult({ action, text });
      }
    } catch (e) {
      setError(errorText(e));
    } finally {
      setRunning(null);
    }
  };

  const click = async (action: MeetingAction) => {
    setError(null);
    switch (readiness.kind) {
      case "loading":
        return;
      case "ready":
        return run(action);
      case "downloading":
        queue(action);
        return;
      case "use":
        try {
          // The backend switches the providers before it returns.
          await localAiApi.use(readiness.model, MEETING_AI_TASKS);
          const [a, l] = await fetchState();
          if (aiReadiness(a, l, null).kind === "ready") return run(action);
          return setError(a.errors.summary ?? `${readiness.name} could not be used for meeting summaries`);
        } catch (e) {
          return setError(errorText(e));
        }
      case "download":
        queue(action);
        setProgress({ model: readiness.model, phase: "model", downloaded: 0, total: null, done: false, error: null });
        try {
          await localAiApi.download(readiness.model, MEETING_AI_TASKS);
        } catch (e) {
          queue(null);
          setProgress(null);
          setError(errorText(e));
        }
        return;
      case "setup":
        return setError(`${readiness.reason}. Set up a model on the Models page or in Settings → AI.`);
    }
  };

  const hint = (() => {
    switch (readiness.kind) {
      case "loading":
      case "ready":
        return null;
      case "downloading":
        return queued
          ? "Downloading the AI model… the result appears here when it is done."
          : "An AI model is being downloaded; click a button to run it when it is done.";
      case "use":
        return `Click a button to use ${readiness.name} (on this computer) for meeting summaries.`;
      case "download":
        return `No AI model yet. Click a button to download ${readiness.name} (${formatSize(readiness.sizeBytes)}, free, runs on this computer).`;
      case "setup":
        return `${readiness.reason}.`;
    }
  })();

  const label = result ? MEETING_ACTIONS.find((a) => a.id === result.action)?.label : null;
  const disabled = !props.hasTranscript || running !== null || readiness.kind === "loading";

  return (
    <div className="card meeting-ai">
      <h2 className="section-title">AI</h2>
      <div className="btn-row">
        {MEETING_ACTIONS.map((a) => (
          <button
            key={a.id}
            className={`btn${ready ? "" : " unavailable"}`}
            aria-disabled={!ready || undefined}
            disabled={disabled}
            title={ready ? a.title : (hint ?? a.title)}
            onClick={() => click(a.id)}
          >
            {running === a.id ? "Working…" : queued === a.id ? "Waiting for model…" : a.label}
          </button>
        ))}
      </div>
      {!props.hasTranscript && <div className="muted small">Available once the meeting is transcribed.</div>}
      {props.hasTranscript && hint && <div className="muted small">{hint}</div>}
      {progress && !progress.done && (
        <div className="small">
          {progress.phase === "runtime" ? "Downloading the AI engine…" : "Downloading the AI model…"}
          <UpdateProgress downloaded={progress.downloaded} total={progress.total} />
        </div>
      )}
      {error && <div className="error">{error}</div>}
      {result && (
        <div className="meeting-ai-result">
          <div className="meeting-ai-result-head">
            <strong>{label}</strong>
            <div className="spacer" />
            <button
              className="btn small ghost"
              onClick={() =>
                navigator.clipboard.writeText(result.text).then(
                  () => setCopied(true),
                  (e) => setError(errorText(e)),
                )
              }
            >
              {copied ? "Copied" : "Copy"}
            </button>
            <button className="btn small ghost" onClick={() => setResult(null)}>
              Close
            </button>
          </div>
          <div className="meeting-notes selectable">{result.text}</div>
        </div>
      )}
    </div>
  );
}
