// Onboarding AI step → "Local": check what this computer can run, suggest a
// built-in llama.cpp model for its memory, download it (like the speech model
// step) and use it for every AI task (cleanup, autocorrect, summary).
import { useCallback, useEffect, useState } from "react";
import {
  formatSize,
  LLM_TASKS,
  localAiApi,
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

  const load = useCallback(() => localAiApi.list().then(setData).catch(onError), [onError]);
  useEffect(() => {
    void load();
  }, [load]);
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

  if (!data) return <div className="small muted">{t("ai.checking")}</div>;
  if (!data.supported) return <div className="small muted">{t("ai.unsupported")}</div>;

  const ram = Math.round(data.ramGb);
  const suggested = data.models.find((m) => m.id === data.suggested) ?? data.models[0];
  if (!suggested) return <div className="small muted">{t("ai.unsupported")}</div>;
  const downloading = progress?.model ?? data.downloading ?? null;
  const active = data.models.find((m) => m.installed && LLM_TASKS.every((x) => m.usedFor.includes(x)));
  const tooBig = (m: LocalModel) => data.ramGb > 0 && data.ramGb + 0.5 < m.minRamGb;
  const fitting = data.models.filter((m) => m.id !== suggested.id && !tooBig(m));
  const larger = data.models.filter((m) => m.id !== suggested.id && tooBig(m));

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

  return (
    <div className="onb-model-list">
      <div className="small muted">
        {data.ramGb > 0 && data.ramGb + 0.5 < 8
          ? t("ai.lowRam", { ram })
          : t("ai.device", { ram, name: suggested.name })}
      </div>
      {row(suggested, true)}
      {fitting.length > 0 && (
        <>
          <div className="small muted">{t("ai.otherOptions")}</div>
          {fitting.map((m) => row(m))}
        </>
      )}
      {larger.length > 0 && (
        <details className="onb-others">
          <summary>{t("ai.otherModels")}</summary>
          <div className="onb-model-list">{larger.map((m) => row(m))}</div>
        </details>
      )}
      {!data.runtimeInstalled && !active && (
        <div className="small muted">{t("ai.engine", { size: formatSize(data.runtimeSizeBytes) })}</div>
      )}
      {active && (
        <div className="small ok-text" role="status">
          {t("ai.localReady", { name: active.name })}
        </div>
      )}
    </div>
  );
}
