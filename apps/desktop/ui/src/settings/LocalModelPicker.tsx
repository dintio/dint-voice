// Settings → AI with "Dint local models": the top models for this computer
// (from Hugging Face, refreshed daily) to download and use, instead of a
// free-text model id.
import { useCallback, useEffect, useState } from "react";
import {
  formatCount,
  formatSize,
  LLM_TASKS,
  listStatus,
  localAiApi,
  TASK_INFO,
  type LlmTask,
  type LocalDownloadProgress,
  type LocalModel,
  type LocalModels,
} from "../api/localAi";
import { UpdateProgress } from "../components/UpdateBanner";
import { useTauriEvent } from "../hooks";
import { errorText } from "../utils";

/** `current`: the model id in the AI settings now. `onUsed`: settings changed. */
export function LocalModelPicker(props: { current: string; onUsed: () => void }) {
  const [data, setData] = useState<LocalModels | null>(null);
  const [progress, setProgress] = useState<LocalDownloadProgress | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState<string | null>(null);

  const load = useCallback(() => {
    localAiApi
      .list()
      .then(setData)
      .catch((e) => setError(errorText(e)));
  }, []);
  useEffect(load, [load]);
  useTauriEvent("local-models-changed", load);
  useTauriEvent("local-model-download", (p) => {
    if (p.done) {
      setProgress(null);
      if (p.error && p.error !== "Cancelled") setError(`${p.model}: ${p.error}`);
      load();
      if (!p.error) props.onUsed();
    } else {
      setProgress(p);
    }
  });

  const run = async (key: string, fn: () => Promise<LocalModels | void>, changedSettings = false) => {
    setBusy(key);
    setError("");
    try {
      const next = await fn();
      if (next) setData(next);
      else load();
      if (changedSettings) props.onUsed();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(null);
    }
  };

  if (!data) return <div className="small muted">{error || "Loading models…"}</div>;
  if (!data.supported) {
    return <div className="small error-text">Local models are not available for this computer.</div>;
  }

  const downloading = progress?.model ?? data.downloading ?? null;
  const all = [...LLM_TASKS];
  const usedForAll = (m: LocalModel) => LLM_TASKS.every((t) => m.usedFor.includes(t));

  return (
    <div className="local-picker">
      <div className="local-picker-head">
        <div className="small muted">
          {listStatus(data.list)} Memory: {Math.round(data.ramGb)} GB.
        </div>
        <button
          className="btn small"
          disabled={busy === "refresh" || data.list.refreshing}
          onClick={() => run("refresh", () => localAiApi.refresh())}
        >
          {busy === "refresh" ? "Updating…" : "Refresh"}
        </button>
      </div>
      {error && <div className="small error-text">{error}</div>}
      <ol className="local-picker-list" aria-label="Top local models for this computer">
        {data.models.map((m) => {
          const isDownloading = downloading === m.id;
          const active = m.installed && (m.id === props.current || usedForAll(m));
          const tooBig = data.ramGb > 0 && data.ramGb + 0.5 < m.minRamGb;
          return (
            <li key={m.id} className={`local-pick ${active ? "active" : ""} ${m.recommended ? "recommended" : ""}`}>
              <span className="local-rank">{m.rank ? `#${m.rank}` : "·"}</span>
              <div className="local-pick-main">
                <div>
                  <strong>{m.name}</strong> {m.recommended && <span className="tag accent">Recommended</span>}{" "}
                  {active && <span className="tag status-ready">In use</span>}
                </div>
                <div className="row-meta">
                  {m.family} · {formatSize(m.sizeBytes)} · {m.minRamGb} GB+ memory
                  {m.downloads ? ` · ${formatCount(m.downloads)} downloads/month` : ""} · good for{" "}
                  {m.goodFor.map((t) => TASK_INFO[t as LlmTask]?.short ?? t).join(", ")}
                </div>
                {tooBig && <div className="small error-text">Needs about {m.minRamGb} GB of memory.</div>}
                {isDownloading && progress && (
                  <UpdateProgress downloaded={progress.downloaded} total={progress.total} />
                )}
              </div>
              <div className="local-pick-actions">
                {m.installed ? (
                  !active && (
                    <button
                      className={m.recommended ? "btn small primary" : "btn small"}
                      disabled={busy !== null}
                      onClick={() => run(m.id, () => localAiApi.use(m.id, all), true)}
                    >
                      Use
                    </button>
                  )
                ) : isDownloading ? (
                  <button className="btn small" onClick={() => run(m.id, () => localAiApi.cancel())}>
                    Cancel
                  </button>
                ) : (
                  <button
                    className={m.recommended ? "btn small primary" : "btn small"}
                    disabled={downloading !== null || busy !== null}
                    title={downloading ? "Another model is downloading" : "Download, then use it for every AI task"}
                    onClick={() => run(m.id, () => localAiApi.download(m.id, all))}
                  >
                    {m.partialBytes ? "Resume" : `Download ${formatSize(m.sizeBytes)}`}
                  </button>
                )}
              </div>
            </li>
          );
        })}
      </ol>
    </div>
  );
}
