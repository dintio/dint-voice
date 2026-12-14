// Onboarding AI step → "Local": first models already on this computer (Dint's
// own, Ollama, LM Studio; scanned in the background since the first launch),
// then built-in llama.cpp models to download, one suggested for this
// computer's memory. The chosen model is used for every AI task.
import { useCallback, useEffect, useState } from "react";
import {
  formatSize,
  LLM_TASKS,
  localAiApi,
  LOCAL_PROVIDER,
  type FoundModel,
  type FoundModels,
  type LocalDownloadProgress,
  type LocalModel,
  type LocalModels,
} from "../../api/localAi";
import { useTauriEvent } from "../../hooks";
import { useI18n } from "../i18n";

export function LocalAiPicker(props: { onError: (e: unknown) => void }) {
  const { t } = useI18n();
  const { onError } = props;
  const [data, setData] = useState<LocalModels | null>(null);
  const [progress, setProgress] = useState<LocalDownloadProgress | null>(null);
  const [busy, setBusy] = useState(false);
  const [found, setFound] = useState<FoundModels | null>(null);
  const [rescanning, setRescanning] = useState(false);

  const load = useCallback(() => localAiApi.list().then(setData).catch(onError), [onError]);
  useEffect(() => {
    void load();
    // Usually instant: the scan started when the app first opened.
    localAiApi
      .found()
      .then(setFound)
      .catch(() => setFound({ found: [], best: null }));
  }, [load]);
  const rescan = () => {
    setRescanning(true);
    localAiApi
      .found(true)
      .then(setFound)
      .catch(onError)
      .finally(() => setRescanning(false));
  };
  useTauriEvent("ai-changed", () => void load());
  useTauriEvent("local-model-download", (p) => {
    if (!p.done) return setProgress(p);
    setProgress(null);
    if (p.error && p.error !== "Cancelled") onError(p.error);
    void load();
  });

  const run = async (fn: () => Promise<LocalModels | void>) => {
    setBusy(true);
    try {
      const next = await fn();
      if (next) setData(next);
    } catch (e) {
      onError(e);
    } finally {
      setBusy(false);
    }
  };

  if (!data || !found) return <div className="small muted">{t("ai.checking")}</div>;

  const ram = Math.round(data.ramGb);
  // Dint's own downloaded models are listed with the downloads below.
  const external = found.found.filter((f) => f.provider !== LOCAL_PROVIDER);
  const best = found.best !== null ? found.found[found.best] : undefined;
  /** Exactly one recommendation: a usable model already here, else a download. */
  const recommendedFound = best && best.provider !== LOCAL_PROVIDER ? best : undefined;
  const recommendedOwn = best?.provider === LOCAL_PROVIDER ? best.model : undefined;
  const suggested =
    data.models.find((m) => m.id === recommendedOwn) ??
    data.models.find((m) => m.id === data.suggested) ??
    data.models[0];
  const recommendDownload = !recommendedFound;
  const downloading = progress?.model ?? data.downloading ?? null;
  const active = data.models.find((m) => m.installed && LLM_TASKS.every((x) => m.usedFor.includes(x)));
  const activeFound = (f: FoundModel) => data.tasks.every((x) => x.provider === f.provider && x.model === f.model);
  const tooBig = (m: LocalModel) => data.ramGb > 0 && data.ramGb + 0.5 < m.minRamGb;
  const others = suggested ? data.models.filter((m) => m.id !== suggested.id) : [];
  const fitting = others.filter((m) => !tooBig(m));
  const larger = others.filter((m) => tooBig(m));
  const appName = (provider: string) => (provider === "lmstudio" ? "LM Studio" : "Ollama");

  const foundRow = (f: FoundModel, recommended: boolean) => {
    const inUse = activeFound(f);
    return (
      <div
        key={`${f.provider}/${f.model}`}
        className={`card onb-model onb-found ${recommended ? "recommended" : ""} ${f.ready && f.fits ? "" : "dim"}`}
      >
        <div className="card-head">
          <div>
            <div className="card-title">
              {f.name} {recommended && <span className="tag accent">{t("models.recommended")}</span>}
            </div>
            <div className="small muted">
              {appName(f.provider)}
              {f.sizeBytes ? ` · ${formatSize(f.sizeBytes)}` : ""}
              {f.fits ? "" : ` · ${t("ai.foundTooBig")}`}
            </div>
            {!f.ready && <div className="small">{t("ai.foundStart", { app: appName(f.provider) })}</div>}
          </div>
          <div className="onb-model-actions">
            {inUse ? (
              <span className="onb-state granted">✓ {t("models.inUse")}</span>
            ) : (
              <button
                type="button"
                className={`btn small ${recommended ? "primary" : ""}`}
                disabled={busy || !f.ready}
                onClick={() => run(() => localAiApi.useFound(f.provider, f.model).then(load))}
              >
                {t("models.use")}
              </button>
            )}
          </div>
        </div>
      </div>
    );
  };

  const row = (m: LocalModel, recommended = false) => {
    const inUse = active?.id === m.id;
    const mine = downloading === m.id;
    const p = mine && progress?.model === m.id ? progress : null;
    const pct = p?.total ? Math.min(100, Math.round((p.downloaded / p.total) * 100)) : null;
    const big = tooBig(m);
    return (
      <div key={m.id} className={`card onb-model ${recommended ? "recommended" : ""} ${big ? "dim" : ""}`}>
        <div className="card-head">
          <div>
            <div className="card-title">
              {m.name} {recommended && <span className="tag accent">{t("models.recommended")}</span>}
            </div>
            <div className="small muted">
              {formatSize(m.sizeBytes)} · {m.family}
              {big ? ` · ${t("ai.tooBig", { ram: m.minRamGb })}` : ""}
            </div>
            <div className="small">{m.goodFor.includes("summary") ? t("ai.goodFor") : t("ai.goodForLight")}</div>
          </div>
          <div className="onb-model-actions">
            {inUse ? (
              <span className="onb-state granted">✓ {t("models.inUse")}</span>
            ) : m.installed ? (
              <button
                type="button"
                className="btn small"
                disabled={busy}
                onClick={() => run(() => localAiApi.use(m.id, [...LLM_TASKS]))}
              >
                {t("models.use")}
              </button>
            ) : mine ? (
              <button type="button" className="btn small" onClick={() => run(() => localAiApi.cancel())}>
                {t("models.cancel")}
              </button>
            ) : (
              <button
                type="button"
                className={`btn small ${recommended ? "primary" : ""}`}
                disabled={busy || downloading !== null}
                onClick={() =>
                  run(async () => {
                    setProgress({ model: m.id, phase: "model", downloaded: 0, total: null, done: false, error: null });
                    try {
                      await localAiApi.download(m.id, [...LLM_TASKS]);
                    } catch (e) {
                      setProgress(null);
                      throw e;
                    }
                  })
                }
              >
                {t("models.download")}
              </button>
            )}
          </div>
        </div>
        {mine && (
          <div className="progress-wrap">
            <progress max={100} value={pct ?? undefined} />
            <span className="small muted">
              {p?.phase === "runtime" ? t("ai.downloadingEngine") : t("ai.downloadingModel")}
              {pct !== null ? ` ${pct}%` : ""}
              {p?.total ? ` · ${formatSize(p.downloaded)} / ${formatSize(p.total)}` : ""}
            </span>
          </div>
        )}
      </div>
    );
  };

  const activeExternal = external.find(activeFound);
  return (
    <div className="onb-model-list">
      {external.length > 0 && (
        <>
          <div className="small muted">
            {recommendedFound
              ? t("ai.foundLead", { name: recommendedFound.name })
              : external.some((f) => !f.ready)
                ? t("ai.foundNotRunning")
                : external.some((f) => !f.fits)
                  ? t("ai.foundTooBigLead")
                  : t("ai.foundOther")}
          </div>
          {recommendedFound && foundRow(recommendedFound, true)}
          {external.filter((f) => f !== recommendedFound).map((f) => foundRow(f, false))}
          <div className="small muted">
            <button type="button" className="link" disabled={rescanning} onClick={rescan}>
              {rescanning ? t("ai.checking") : t("ai.rescan")}
            </button>
          </div>
        </>
      )}
      {!data.supported && <div className="small muted">{t("ai.unsupported")}</div>}
      {data.supported && suggested && (
        <>
          <div className="small muted">
            {external.length > 0
              ? t("ai.orDownload")
              : data.ramGb > 0 && data.ramGb + 0.5 < 8
                ? t("ai.lowRam", { ram })
                : t("ai.device", { ram, name: suggested.name })}
          </div>
          {row(suggested, recommendDownload)}
        </>
      )}
      {data.supported && fitting.length > 0 && (
        <>
          <div className="small muted">{t("ai.otherOptions")}</div>
          {fitting.map((m) => row(m))}
        </>
      )}
      {data.supported && larger.length > 0 && (
        <details className="onb-others">
          <summary>{t("ai.otherModels")}</summary>
          <div className="onb-model-list">{larger.map((m) => row(m))}</div>
        </details>
      )}
      {data.supported && !data.runtimeInstalled && !active && !activeExternal && (
        <div className="small muted">{t("ai.engine", { size: formatSize(data.runtimeSizeBytes) })}</div>
      )}
      {(active || activeExternal) && (
        <div className="small ok-text" role="status">
          {t("ai.localReady", { name: active?.name ?? activeExternal?.name ?? "" })}
        </div>
      )}
    </div>
  );
}
