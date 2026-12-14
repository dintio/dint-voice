// Models: free AI models that run on this computer (llama.cpp), with what
// each is good for, download/delete and which AI task uses which model.
import { useCallback, useEffect, useState } from "react";
import {
  formatCount,
  formatSize,
  listStatus,
  LLM_TASKS,
  LOCAL_PROVIDER,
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

export function ModelsPage() {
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
  // AI settings changed elsewhere (e.g. the AI section): refresh "used for".
  useTauriEvent("ai-changed", load);
  useTauriEvent("local-models-changed", load);
  useTauriEvent("local-model-download", (p) => {
    if (p.done) {
      setProgress(null);
      if (p.error && p.error !== "Cancelled") setError(`${p.model}: ${p.error}`);
      load();
    } else {
      setProgress(p);
    }
  });

  const run = async (key: string, fn: () => Promise<LocalModels | void>) => {
    setBusy(key);
    setError("");
    try {
      const next = await fn();
      if (next) setData(next);
      else load();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(null);
    }
  };

  const downloading = progress?.model ?? data?.downloading ?? null;
  const noneInstalled = data ? !data.models.some((m) => m.installed) : false;

  return (
    <section className="page scroll models-page">
      <header className="page-header">
        <h1>Models</h1>
        {data?.running && <span className="tag status-ready">Running</span>}
      </header>
      <p className="muted">
        Free AI models that run on this computer: nothing is sent to the internet, there is no account and no cost.
        Download one and pick which tasks use it. The model is loaded when a task needs it and unloaded after 10
        minutes of rest.
      </p>
      {error && <div className="error">{error}</div>}
      {!data && !error && <p className="muted">Loading…</p>}
      {data && !data.supported && (
        <div className="error">Local models are not available for this computer (operating system or processor).</div>
      )}
      {data && (
        <>
          <TaskOverview data={data} />
          <div className="local-picker-head">
            <p className="small muted">{listStatus(data.list)}</p>
            <button
              className="btn small"
              disabled={busy === "refresh" || data.list.refreshing}
              onClick={() => run("refresh", () => localAiApi.refresh())}
            >
              {busy === "refresh" ? "Updating…" : "Refresh list"}
            </button>
          </div>
          {data.supported && !data.runtimeInstalled && (
            <p className="small muted">
              The first download also fetches the llama.cpp engine ({formatSize(data.runtimeSizeBytes)}, version{" "}
              {data.runtimeVersion}).
            </p>
          )}
          <div className="cards">
            {data.models.map((m) => (
              <ModelCard
                key={m.id}
                model={m}
                ramGb={data.ramGb}
                supported={data.supported}
                busy={busy}
                downloading={downloading}
                progress={progress?.model === m.id ? progress : null}
                suggestAll={noneInstalled}
                onDownload={(useFor) => run(m.id, () => localAiApi.download(m.id, useFor))}
                onCancel={() => run(m.id, () => localAiApi.cancel())}
                onDelete={() => {
                  if (window.confirm(`Delete ${m.name} (${formatSize(m.sizeBytes)})?`)) {
                    run(m.id, () => localAiApi.remove(m.id));
                  }
                }}
                onUse={(tasks) => run(m.id, () => localAiApi.use(m.id, tasks))}
              />
            ))}
          </div>
          <p className="small muted">Stored in {data.modelsDir}</p>
        </>
      )}
    </section>
  );
}

/** Which model each AI task uses now. */
function TaskOverview({ data }: { data: LocalModels }) {
  const name = (provider: string, model: string) => {
    if (!provider) return "No AI";
    if (provider === LOCAL_PROVIDER) {
      const m = data.models.find((x) => x.id === model);
      return m ? `${m.name} (local)` : `${model} (local)`;
    }
    return model ? `${model} (${provider})` : provider;
  };
  return (
    <div className="card task-overview">
      <div className="card-title">What each task uses</div>
      <ul className="task-list">
        {data.tasks.map((t) => {
          const info = TASK_INFO[t.task as LlmTask];
          return (
            <li key={t.task}>
              <div>
                <div>{info?.label ?? t.task}</div>
                <div className="small muted">{info?.description}</div>
              </div>
              <span className={t.provider === LOCAL_PROVIDER ? "tag accent" : "tag"}>{name(t.provider, t.model)}</span>
            </li>
          );
        })}
      </ul>
      <p className="small muted">Live transcription (streaming) uses the speech models under Settings → Dictation.</p>
    </div>
  );
}

function ModelCard(props: {
  model: LocalModel;
  ramGb: number;
  supported: boolean;
  busy: string | null;
  downloading: string | null;
  progress: LocalDownloadProgress | null;
  suggestAll: boolean;
  onDownload: (useFor: LlmTask[]) => void;
  onCancel: () => void;
  onDelete: () => void;
  onUse: (tasks: LlmTask[]) => void;
}) {
  const { model: m, progress } = props;
  const isDownloading = props.downloading === m.id;
  const otherDownloading = props.downloading !== null && !isDownloading;
  const tooBig = props.ramGb > 0 && props.ramGb < m.minRamGb;
  const busy = props.busy === m.id;
  const used = new Set(m.usedFor as LlmTask[]);
  const toggle = (t: LlmTask, on: boolean) => {
    const next = LLM_TASKS.filter((x) => (x === t ? on : used.has(x)));
    props.onUse(next);
  };

  return (
    <article className={m.installed ? "card model-card installed" : "card model-card"}>
      <div className="card-head">
        <div>
          <div className="card-title">
            {m.rank ? <span className="tag">#{m.rank}</span> : null} {m.name}{" "}
            {m.recommended && <span className="tag accent">Recommended</span>}
          </div>
          <div className="row-meta">
            {formatSize(m.sizeBytes)} · {m.minRamGb} GB+ memory · {Math.round(m.contextTokens / 1024)}k context ·{" "}
            {m.license}
            {m.downloads ? ` · ${formatCount(m.downloads)} downloads/month` : ""}
          </div>
        </div>
        {m.installed && <span className="tag status-ready">Downloaded</span>}
      </div>
      <p className="small">{m.description}</p>
      <div className="perms">
        <span className="small muted">Good for:</span>
        {m.goodFor.map((t) => (
          <span className="tag" key={t}>
            {TASK_INFO[t as LlmTask]?.short ?? t}
          </span>
        ))}
      </div>
      {tooBig && (
        <div className="small error-text">
          Needs about {m.minRamGb} GB of memory; this computer has {Math.round(props.ramGb)} GB.
        </div>
      )}
      {m.installed && (
        <fieldset className="use-for" disabled={busy}>
          <legend className="small muted">Use for</legend>
          {LLM_TASKS.map((t) => (
            <label key={t} className="check">
              <input type="checkbox" checked={used.has(t)} onChange={(e) => toggle(t, e.target.checked)} />
              {TASK_INFO[t].short}
            </label>
          ))}
        </fieldset>
      )}
      {isDownloading && progress && (
        <div>
          <div className="small muted">{progress.phase === "runtime" ? "Downloading engine…" : "Downloading model…"}</div>
          <UpdateProgress downloaded={progress.downloaded} total={progress.total} />
        </div>
      )}
      <div className="btn-row">
        {m.installed ? (
          <>
            {used.size < LLM_TASKS.length && (
              <button className="btn small" disabled={busy} onClick={() => props.onUse([...LLM_TASKS])}>
                Use for all tasks
              </button>
            )}
            <button className="btn small danger" disabled={busy} onClick={props.onDelete}>
              Delete
            </button>
          </>
        ) : isDownloading ? (
          <button className="btn small" disabled={busy} onClick={props.onCancel}>
            Cancel
          </button>
        ) : (
          <button
            className={m.recommended ? "btn small primary" : "btn small"}
            disabled={!props.supported || otherDownloading || busy}
            title={otherDownloading ? "Another model is downloading" : undefined}
            onClick={() => props.onDownload(props.suggestAll ? [...LLM_TASKS] : [])}
          >
            {m.partialBytes ? "Resume download" : `Download ${formatSize(m.sizeBytes)}`}
          </button>
        )}
      </div>
      {!m.installed && props.suggestAll && !isDownloading && (
        <div className="small muted">Your first model is used for all AI tasks.</div>
      )}
    </article>
  );
}
