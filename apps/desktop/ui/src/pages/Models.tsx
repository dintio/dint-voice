// Models: the free AI models that run on this computer. Speech models
// (transcription) and chat models (llama.cpp: writing cleanup, autocorrect,
// meeting summaries), each with its public leaderboard rating for the job,
// download/delete and which task uses which model.
import { useCallback, useEffect, useState } from "react";
import { api, type DictationSetup } from "../api";
import { aiApi } from "../api/ai";
import {
  formatCount,
  formatSize,
  listStatus,
  LLM_TASKS,
  LOCAL_PROVIDER,
  localAiApi,
  ratingGrade,
  ratingLabel,
  speechRankLabel,
  TASK_INFO,
  werLabel,
  type LlmTask,
  type LocalDownloadProgress,
  type LocalModel,
  type LocalModels,
  type RatingsSource,
} from "../api/localAi";
import { SETUP_CHANGED } from "../components/SpeechModelBanner";
import { UpdateProgress } from "../components/UpdateBanner";
import { useModelDownload, useTauriEvent } from "../hooks";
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
  const speech = useSpeechSetup();

  return (
    <section className="page scroll models-page">
      <header className="page-header">
        <h1>Models</h1>
        {data?.running && <span className="tag status-ready">Running</span>}
      </header>
      <p className="muted">
        Free AI models that run on this computer: nothing is sent to the internet, there is no account and no cost.
        A speech model turns your voice into text; a language model then cleans it up and writes meeting summaries.
        Ratings come from public leaderboards for each job.
      </p>
      {error && <div className="error">{error}</div>}
      {!data && !error && <p className="muted">Loading…</p>}
      {data && !data.supported && (
        <div className="error">Local models are not available for this computer (operating system or processor).</div>
      )}
      {data && <TaskOverview data={data} speech={speech.setup} cloudStt={speech.cloudStt} />}
      <SpeechModels speech={speech} />
      {data && (
        <>
          <h2 className="section-title">Writing cleanup, autocorrect and meeting summaries</h2>
          <p className="small muted">
            Language models run with llama.cpp. They are loaded when a task needs them and unloaded after 10 minutes of
            rest.
          </p>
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
                rated={!!data.ratings}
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
          <RatingsNote source={data.ratings} />
          <p className="small muted">Stored in {data.modelsDir}</p>
        </>
      )}
    </section>
  );
}

/** The speech-model setup, kept up to date with Settings → Dictation and the banner. */
function useSpeechSetup() {
  const [setup, setSetup] = useState<DictationSetup | null>(null);
  const [cloudStt, setCloudStt] = useState(false);
  const [error, setError] = useState("");
  const reload = useCallback(() => {
    api
      .dictationSetup()
      .then(setSetup)
      .catch((e) => setError(errorText(e)));
    aiApi
      .get()
      .then((a) => setCloudStt(a.settings.sttEngine === "cloud" && a.settings.sttConsent))
      .catch(() => {});
  }, []);
  useEffect(reload, [reload]);
  useTauriEvent("ai-changed", reload);
  useEffect(() => {
    window.addEventListener(SETUP_CHANGED, reload);
    return () => window.removeEventListener(SETUP_CHANGED, reload);
  }, [reload]);
  const { progress, start } = useModelDownload({
    accept: (id) => !!setup?.models.some((m) => m.id === id),
    onDone: (p) => {
      if (p.error && p.error !== "Cancelled") setError(`Download failed: ${p.error}`);
      reload();
      window.dispatchEvent(new Event(SETUP_CHANGED));
    },
  });
  const use = async (id: string) => {
    try {
      setError("");
      await api.setSetting("dictation.model", id);
      setSetup(await api.applyDictationSettings());
      window.dispatchEvent(new Event(SETUP_CHANGED));
    } catch (e) {
      setError(errorText(e));
    }
  };
  const download = async (id: string, select: boolean) => {
    setError("");
    const failed = await start(id, select);
    if (failed) setError(failed);
  };
  return { setup, cloudStt, error, progress, use, download };
}

type Speech = ReturnType<typeof useSpeechSetup>;

/** Speech-to-text models: live dictation and the accurate pass for meetings. */
function SpeechModels({ speech }: { speech: Speech }) {
  const { setup, progress } = speech;
  if (!setup) {
    return speech.error ? (
      <>
        <h2 className="section-title">Transcription (speech to text)</h2>
        <div className="error">{speech.error}</div>
      </>
    ) : null;
  }
  const anyInstalled = setup.models.some((m) => m.installed);
  const downloading = progress?.model ?? setup.downloadingModel;
  const source = setup.models.find((m) => m.rating)?.rating;
  return (
    <>
      <h2 className="section-title">Transcription (speech to text)</h2>
      <p className="small muted">
        Used for dictation and meeting transcripts. Live models show text while you speak. Rated by the share of words
        they get wrong: lower is better.
      </p>
      {speech.error && <div className="error">{speech.error}</div>}
      <div className="cards">
        {setup.models.map((m) => {
          const inUse = m.id === setup.model;
          const isDownloading = downloading === m.id;
          return (
            <article key={m.id} className={inUse && m.installed ? "card model-card installed" : "card model-card"}>
              <div className="card-head">
                <div>
                  <div className="card-title">
                    {m.name} {m.default && <span className="tag accent">Recommended</span>}
                  </div>
                  <div className="row-meta">
                    {formatSize(m.sizeBytes)} · {m.streaming ? "Live" : "After you stop"} ·{" "}
                    {m.languages.length === 1 ? "English only" : `${m.languages.length} languages`}
                  </div>
                </div>
                {inUse && m.installed ? (
                  <span className="tag status-ready">In use</span>
                ) : m.installed ? (
                  <span className="tag">Downloaded</span>
                ) : null}
              </div>
              {m.rating ? (
                <div className="speech-rating">
                  <div>{werLabel(m.rating)}</div>
                  <div className="small muted">{speechRankLabel(m.rating)}</div>
                </div>
              ) : (
                <div className="small muted">No public rating yet.</div>
              )}
              {isDownloading && progress && <UpdateProgress downloaded={progress.downloaded} total={progress.total} />}
              <div className="btn-row">
                {m.installed ? (
                  !inUse && (
                    <button className="btn small" onClick={() => speech.use(m.id)}>
                      Use for transcription
                    </button>
                  )
                ) : isDownloading ? (
                  <button className="btn small" onClick={() => api.cancelDownload()}>
                    Cancel
                  </button>
                ) : (
                  <button
                    className={m.default ? "btn small primary" : "btn small"}
                    disabled={!!downloading}
                    title={downloading ? "Another model is downloading" : undefined}
                    onClick={() => speech.download(m.id, !anyInstalled || inUse)}
                  >
                    Download {formatSize(m.sizeBytes)}
                  </button>
                )}
              </div>
            </article>
          );
        })}
      </div>
      {source && (
        <p className="small muted">
          Word error rate averaged over {source.englishSets} (as of {source.asOf}); Dutch from the leaderboard&apos;s
          multilingual tab. Source: {source.source} ({source.sourceUrl}); models not on it use NVIDIA&apos;s model
          cards, the small Parakeet model with older versions of these test sets.
        </p>
      )}
    </>
  );
}

/** Where the chat-model ratings come from and which category is used per task. */
function RatingsNote({ source }: { source: RatingsSource | null }) {
  if (!source) {
    return (
      <p className="small muted">
        Ratings per task come from the LMArena leaderboard; they appear after the list is updated from the internet.
      </p>
    );
  }
  const category = (c: string) => c.replace(/^industry_/, "").replace(/_and_/g, ", ").replace(/_/g, " ");
  return (
    <p className="small muted">
      Ratings: place among the open models on the {source.name} ({source.url}), published {source.published}, from
      people comparing answers side by side.{" "}
      {source.categories
        .map(([task, c]) => `${TASK_INFO[task as LlmTask]?.short ?? task}: ${category(c)}`)
        .join(" · ")}
      .
    </p>
  );
}

/** Which model each AI task uses now. */
function TaskOverview({
  data,
  speech,
  cloudStt,
}: {
  data: LocalModels;
  speech: DictationSetup | null;
  cloudStt: boolean;
}) {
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
        {speech && (
          <li>
            <div>
              <div>Transcription</div>
              <div className="small muted">Speech to text for dictation (live) and meetings.</div>
            </div>
            <span className={cloudStt ? "tag" : speech.modelInstalled ? "tag accent" : "tag status-recording"}>
              {cloudStt ? "Cloud" : speechName(speech)}
            </span>
          </li>
        )}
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
    </div>
  );
}

function speechName(s: DictationSetup): string {
  const m = s.models.find((x) => x.id === s.model);
  if (!m) return s.model;
  const short = m.name.replace(/\s*\(.*\)$/, "");
  return s.modelInstalled ? `${short} (local)` : `${short} (not downloaded)`;
}

function ModelCard(props: {
  model: LocalModel;
  ramGb: number;
  /** Ratings were fetched (else "not rated" would be misleading). */
  rated: boolean;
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
      <ModelRatings model={m} rated={props.rated} />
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

/** Leaderboard place per task, in task order. */
function ModelRatings({ model: m, rated }: { model: LocalModel; rated: boolean }) {
  if (!rated) return null;
  if (m.ratings.length === 0) {
    return <div className="small muted">Not rated on the leaderboard yet.</div>;
  }
  return (
    <ul className="model-ratings" aria-label="Leaderboard ratings">
      {LLM_TASKS.map((t) => {
        const r = m.ratings.find((x) => x.task === t);
        return (
          <li key={t}>
            <span className="small muted">{TASK_INFO[t].short}</span>
            {r ? (
              <span
                className={`rating rating-${ratingGrade(r)}`}
                title={`${r.name}: score ${Math.round(r.score)}, ${formatCount(r.votes)} votes`}
              >
                {ratingLabel(r)}
              </span>
            ) : (
              <span className="small muted">–</span>
            )}
          </li>
        );
      })}
    </ul>
  );
}
