import { useCallback, useEffect, useRef, useState } from "react";
import { api, type DictationSetup, type DownloadProgress, type SpeechModel } from "../../api";
import { downloadPercent, startedDownload, useModelDownload } from "../../hooks";
import { subscribe } from "../../ipc";
import { onboardingApi, type RecommendedSetup } from "../api";
import { languageName, useI18n } from "../i18n";
import { useError, ErrorLine, LANGUAGES_KEY, MODEL_KEY, gb, type StepProps } from "./common";

export function ModelsStep({ setCanNext, next }: StepProps) {
  const { t, lang } = useI18n();
  const [setup, setSetup] = useState<DictationSetup | null>(null);
  const [rec, setRec] = useState<RecommendedSetup | null>(null);
  const { error, setError, report } = useError();
  const reloadRef = useRef<() => void>(() => {});
  const { progress, setProgress, start } = useModelDownload({
    onDone: (p) => {
      // The backend selects the model itself (`select`), so this also works after leaving the step.
      if (p.error) setError(t("models.failed", { e: p.error }));
      reloadRef.current();
    },
  });

  const reload = useCallback(
    () =>
      api
        .dictationSetup()
        .then((s) => {
          setSetup(s);
          // Coming back to this step while a download runs in the background.
          setProgress((cur) =>
            s.downloadingModel
              ? (cur ?? startedDownload(s.downloadingModel))
              : null,
          );
        })
        .catch(report),
    [report, setProgress],
  );
  reloadRef.current = reload;

  const use = useCallback(
    async (model: string) => {
      try {
        await api.setSetting(MODEL_KEY, model);
        setSetup(await api.applyDictationSettings());
      } catch (e) {
        report(e);
      }
    },
    [report],
  );

  useEffect(() => {
    reload();
    api
      .getSettings([LANGUAGES_KEY])
      .then((s) => (Array.isArray(s[LANGUAGES_KEY]) ? (s[LANGUAGES_KEY] as string[]) : []))
      .then((langs) => onboardingApi.recommendedSetup(langs))
      .then(setRec)
      .catch(report);
  }, [reload, report]);

  // A recommended model that is already installed becomes the dictation model.
  useEffect(() => {
    if (!setup || !rec || setup.modelInstalled) return;
    const installed = [rec.live, rec.accurate, ...rec.alternatives].find((id) =>
      setup.models.some((m) => m.id === id && m.installed),
    );
    if (installed) void use(installed);
  }, [setup, rec, use]);

  // A running download finishes in the background, so the user can go on.
  const isSpeech = (id: string | null | undefined) => !!id && !!setup?.models.some((m) => m.id === id);
  const downloading = isSpeech(progress?.model) || isSpeech(setup?.downloadingModel);
  useEffect(() => setCanNext(!!setup?.modelInstalled || downloading), [setup, downloading, setCanNext]);

  const download = async (id: string) => {
    setError(null);
    const failed = await start(id, true);
    if (failed) report(failed);
  };

  if (!setup || !rec) return <div className="onb-pending muted">…</div>;
  const byId = (id: string) => setup.models.find((m) => m.id === id);
  const live = byId(rec.live);
  const accurate = rec.accurate !== rec.live ? byId(rec.accurate) : undefined;
  const others = setup.models.filter((m) => m.id !== rec.live && m.id !== rec.accurate);
  const fits = new Set([rec.live, rec.accurate, ...rec.alternatives]);
  others.sort((a, b) => Number(fits.has(b.id)) - Number(fits.has(a.id)));
  const busy = progress !== null || setup.downloading;

  const row = (m: SpeechModel, reason?: string, recommended = false) => {
    const mine = progress?.model === m.id ? progress : null;
    const pct = mine ? downloadPercent(mine) : null;
    const inUse = setup.model === m.id && m.installed;
    return (
      <div key={m.id} className={`card onb-model ${recommended ? "recommended" : ""} ${fits.has(m.id) ? "" : "dim"}`}>
        <div className="card-head">
          <div>
            <div className="card-title">
              {m.name} {recommended && <span className="tag accent">{t("models.recommended")}</span>}
            </div>
            <div className="small muted">
              {gb(m.sizeBytes)} · {t("models.languages", { n: m.languages.length })}
              {m.streaming ? ` · ${t("models.live")}` : ""}
              {m.languages.length <= 3 ? ` · ${m.languages.map((l) => languageName(l, lang)).join(", ")}` : ""}
            </div>
            {reason && <div className="small">{reason}</div>}
          </div>
          <div className="onb-model-actions">
            {inUse ? (
              <span className="onb-state granted">✓ {t("models.inUse")}</span>
            ) : m.installed ? (
              <button type="button" className="btn small" onClick={() => use(m.id)}>
                {t("models.use")}
              </button>
            ) : mine ? (
              <button type="button" className="btn small" onClick={() => api.cancelDownload().catch(report)}>
                {t("models.cancel")}
              </button>
            ) : (
              <button
                type="button"
                className={`btn small ${recommended ? "primary" : ""}`}
                disabled={busy}
                onClick={() => download(m.id)}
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
              {pct !== null ? `${pct}% · ` : ""}
              {gb(mine.downloaded)}
              {mine.total ? ` / ${gb(mine.total)}` : ""}
            </span>
          </div>
        )}
      </div>
    );
  };

  return (
    <section className="onb-step">
      <h1>{t("models.title")}</h1>
      <p className="onb-lead">{t("models.lead", { size: live ? gb(live.sizeBytes) : "0.7 GB" })}</p>
      {live && row(live, t("models.reasonLive", { ram: Math.round(rec.ramGb), tier: t(`tier.${rec.tier}`) }), true)}
      {accurate && row(accurate, t("models.reasonAccurate"))}
      <details className="onb-others">
        <summary>{t("models.others")}</summary>
        <div className="onb-model-list">{others.map((m) => row(m))}</div>
      </details>
      {downloading && <div className="small muted">{t("models.background")}</div>}
      {!setup.modelInstalled && !downloading && (
        <div className="small muted">
          {t("models.needModel")}{" "}
          <button type="button" className="link" onClick={next}>
            {t("models.skipCloud")}
          </button>
        </div>
      )}
      <ErrorLine error={error} />
    </section>
  );
}

/** Footer line on the later steps while a model download continues in the background. */
export function BackgroundDownload() {
  const { t } = useI18n();
  const [progress, setProgress] = useState<DownloadProgress | null>(null);
  const [failed, setFailed] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    let gotEvent = false;
    let speech: Set<string> | null = null;
    const pending: DownloadProgress[] = [];
    // Only speech models (diarization downloads share the event).
    const onEvent = (p: DownloadProgress) => {
      if (!speech?.has(p.model)) return;
      if (!p.done) return setProgress(p);
      setProgress(null);
      if (p.error) setFailed(p.error);
    };
    const off = subscribe("model-download", (p) => {
      gotEvent = true;
      if (speech) onEvent(p);
      else pending.push(p);
    });
    api
      .dictationSetup()
      .then((s) => {
        if (!live) return;
        speech = new Set(s.models.map((m) => m.id));
        // An event already arrived: it is newer than this snapshot.
        if (!gotEvent && s.downloadingModel && speech.has(s.downloadingModel))
          setProgress(startedDownload(s.downloadingModel));
        pending.splice(0).forEach(onEvent);
      })
      .catch(() => {});
    return () => {
      live = false;
      off();
    };
  }, []);

  if (failed) return <span className="small error-text onb-bg-download">{t("models.failed", { e: failed })}</span>;
  if (!progress) return null;
  const pct = downloadPercent(progress);
  return (
    <span className="small muted onb-bg-download" role="status">
      <progress max={100} value={pct ?? undefined} />
      {t("models.backgroundShort")}
      {pct !== null ? ` · ${pct}%` : ""}
    </span>
  );
}
