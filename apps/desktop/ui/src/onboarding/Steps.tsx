// The wizard's steps. Each reuses the existing commands (api.ts, api/*.ts).
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { relaunch } from "@tauri-apps/plugin-process";
import { api, errorText, type DictationSetup, type DictationStatus, type DownloadProgress, type SpeechModel } from "../api";
import { aiApi, type AiState } from "../api/ai";
import { meetingsApi, type SystemAudioStatus } from "../api/meetings";
import { bindingFromKeyEvent, shellApi, subscribe } from "../api/shell";
import { Switch } from "../pages/Plugins";
import { baseLanguages, browserLanguages, onboardingApi, type PermissionId, type PermissionStatus, type RecommendedSetup, type UiLanguage } from "./api";
import { ALL_LANGUAGES, isTranslated, languageName, nativeLanguageName, useI18n, type StringKey } from "./i18n";

export interface StepProps {
  lang: UiLanguage;
  setLang: (l: UiLanguage) => void;
  /** Enable/disable the Next button (reset to enabled on every step change). */
  setCanNext: (ok: boolean) => void;
  next: () => void;
}

const LANGUAGES_KEY = "dictation.languages";
const MODEL_KEY = "dictation.model";
const gb = (n: number) => `${(n / 1e9).toFixed(1)} GB`;

function useError() {
  const { t } = useI18n();
  const [error, setError] = useState<string | null>(null);
  const report = useCallback((e: unknown) => setError(t("common.error", { e: errorText(e) })), [t]);
  return { error, setError, report };
}

function ErrorLine({ error }: { error: string | null }) {
  return error ? (
    <div className="onb-error error-text small" role="alert">
      {error}
    </div>
  ) : null;
}

/** Small line icons (24px grid, stroke = currentColor). */
const ICON_PATHS = {
  check: "M5 12.5l4.5 4.5L19 7.5",
  lock: "M7 11V8a5 5 0 0 1 10 0v3M5.5 11h13v9.5h-13z",
  microphone: "M9 3h6v11H9zM5 11a7 7 0 0 0 14 0M12 18v3",
  accessibility: "M3 6.5h18v11H3zM7 10h.01M11 10h.01M15 10h.01M7.5 14h9",
  screen: "M3 4.5h18v12H3zM8 20.5h8M12 16.5v4",
  camera: "M3 7.5h12v10H3zM15 11l6-3.5v10L15 14",
  notifications: "M6 16V11a6 6 0 0 1 12 0v5l1.5 2h-15zM10 20.5h4",
} as const;

function Icon({ name }: { name: keyof typeof ICON_PATHS }) {
  return (
    <svg className="onb-icon" viewBox="0 0 24 24" aria-hidden focusable="false">
      <path d={ICON_PATHS[name]} />
    </svg>
  );
}

// ---------------------------------------------------------------------------
// 1. Welcome

/** At most this many device languages get a quick button. */
const MAX_DEVICE_LANGUAGES = 4;

export function WelcomeStep({ lang, setLang }: StepProps) {
  const { t } = useI18n();
  const [device, setDevice] = useState<string[]>(browserLanguages);
  const [added, setAdded] = useState<string[]>([]);

  useEffect(() => {
    onboardingApi
      .deviceLanguages()
      .then((l) => l.length > 0 && setDevice(baseLanguages(l)))
      .catch(() => {});
  }, []);

  // Quick choices: the device's languages, English, then manually added ones (and the current one).
  const choices = useMemo(
    () => [...new Set([...device.slice(0, MAX_DEVICE_LANGUAGES), "en", ...added, lang])],
    [device, added, lang],
  );
  const others = useMemo(
    () =>
      ALL_LANGUAGES.filter((c) => !choices.includes(c))
        .map((c) => ({ code: c, name: nativeLanguageName(c), local: languageName(c, lang) }))
        .sort((a, b) => a.local.localeCompare(b.local, lang)),
    [choices, lang],
  );
  const pick = (code: string) => {
    if (!code) return;
    setAdded((a) => (a.includes(code) ? a : [...a, code]));
    setLang(code);
  };

  return (
    <section className="onb-step">
      <h1>{t("welcome.title")}</h1>
      <p className="onb-lead">{t("welcome.lead")}</p>
      <ul className="onb-features">
        {(["welcome.f1", "welcome.f2", "welcome.f3"] as const).map((k) => (
          <li key={k}>
            <span className="onb-feature-icon">
              <Icon name="check" />
            </span>
            <span>{t(k)}</span>
          </li>
        ))}
      </ul>
      <div className="card onb-privacy">
        <span className="onb-privacy-icon">
          <Icon name="lock" />
        </span>
        <div>
          <div className="card-title">{t("welcome.privacy")}</div>
          <p className="small">{t("welcome.privacyText")}</p>
        </div>
      </div>
      <div className="setting-row onb-row onb-lang-row">
        <span>{t("welcome.language")}</span>
        <div className="onb-lang-picker">
          <div className="onb-seg" role="radiogroup" aria-label={t("welcome.language")}>
            {choices.map((l) => (
              <button
                key={l}
                type="button"
                role="radio"
                lang={l}
                aria-checked={lang === l}
                className={lang === l ? "on" : ""}
                onClick={() => setLang(l)}
              >
                {nativeLanguageName(l)}
              </button>
            ))}
          </div>
          <select value="" aria-label={t("welcome.otherLanguage")} onChange={(e) => pick(e.target.value)}>
            <option value="">{t("welcome.otherLanguage")}</option>
            {others.map((o) => (
              <option key={o.code} value={o.code}>
                {o.local === o.name ? o.name : `${o.local} · ${o.name}`}
              </option>
            ))}
          </select>
        </div>
      </div>
      {!isTranslated(lang) && <p className="small muted">{t("welcome.untranslated")}</p>}
      <p className="small muted">{t("welcome.time")}</p>
    </section>
  );
}

// ---------------------------------------------------------------------------
// 2. Permissions


export function PermissionsStep() {
  const { t } = useI18n();
  const [perms, setPerms] = useState<PermissionStatus[] | null>(null);
  const [busy, setBusy] = useState<PermissionId | null>(null);
  const [asked, setAsked] = useState<Set<PermissionId>>(new Set());
  const { error, report } = useError();

  const refresh = useCallback(() => {
    onboardingApi.permissions().then(setPerms).catch(report);
  }, [report]);

  // Live status: poll while visible, and right away when the window regains focus.
  useEffect(() => {
    refresh();
    const timer = window.setInterval(() => {
      if (document.visibilityState === "visible") refresh();
    }, 2000);
    window.addEventListener("focus", refresh);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener("focus", refresh);
    };
  }, [refresh]);

  const allow = async (id: PermissionId) => {
    setBusy(id);
    try {
      const s = await onboardingApi.requestPermission(id);
      setPerms((p) => p?.map((x) => (x.id === id ? s : x)) ?? null);
      setAsked((a) => new Set(a).add(id));
    } catch (e) {
      report(e);
    } finally {
      setBusy(null);
    }
  };

  const open = (id: PermissionId) => onboardingApi.openPermissionSettings(id).catch(report);

  const visible = (perms ?? []).filter((p) => p.state !== "unsupported");
  const restartHint = visible.some((p) => p.needsRestart && p.state !== "granted" && asked.has(p.id));
  const missingRequired = visible.some((p) => p.required && p.state !== "granted");

  const card = (p: PermissionStatus) => (
    <div key={p.id} className={`card onb-perm ${p.state}`}>
      <div className="onb-perm-icon" aria-hidden>
        {p.state === "granted" ? <Icon name="check" /> : <Icon name={p.id} />}
      </div>
      <div className="onb-perm-text">
        <div className="card-title">
          {t(`perm.${p.id}` as StringKey)}{" "}
          <span className={`tag ${p.required ? "accent" : ""}`}>{t(p.required ? "perm.required" : "perm.optional")}</span>
        </div>
        <div className="small muted">{t(`perm.${p.id}.why` as StringKey)}</div>
      </div>
      <div className="onb-perm-actions">
        <span className={`onb-state ${p.state}`}>{t(`perm.${p.state}` as StringKey)}</span>
        {p.state !== "granted" && (
          <div className="btn-row">
            <button type="button" className="btn small primary" disabled={busy !== null} onClick={() => allow(p.id)}>
              {t("perm.allow")}
            </button>
            {p.settingsUrl && (
              <button type="button" className="btn small" onClick={() => open(p.id)}>
                {t("perm.openSettings")}
              </button>
            )}
          </div>
        )}
      </div>
    </div>
  );

  return (
    <section className="onb-step">
      <h1>{t("perm.title")}</h1>
      <p className="onb-lead">{t("perm.lead")}</p>
      {perms === null ? (
        <div className="onb-pending muted" aria-busy="true">
          …
        </div>
      ) : (
        <div className="onb-perms">
          {visible.filter((p) => p.required).map(card)}
          {visible.filter((p) => !p.required).map(card)}
        </div>
      )}
      {(restartHint || visible.some((p) => p.needsRestart && p.state !== "granted")) && (
        <div className={`card onb-note ${restartHint ? "warn" : ""}`}>
          <div className="card-title">{t("perm.restartTitle")}</div>
          <p className="small">{t("perm.restartText")}</p>
          <div className="btn-row">
            <button type="button" className="btn small" onClick={() => relaunch().catch(report)}>
              {t("perm.restart")}
            </button>
          </div>
        </div>
      )}
      {missingRequired && <div className="small warn-text">{t("perm.missingRequired")}</div>}
      <ErrorLine error={error} />
    </section>
  );
}

// ---------------------------------------------------------------------------
// 3. Languages

const PRIMARY_LANGUAGES = ["nl", "en", "de", "fr", "es"];

export function LanguagesStep() {
  const { t, lang } = useI18n();
  const [selected, setSelected] = useState<string[] | null>(null);
  const [catalog, setCatalog] = useState<string[]>([]);
  const [more, setMore] = useState(false);
  const { error, report } = useError();

  useEffect(() => {
    api
      .getSettings([LANGUAGES_KEY])
      .then((s) => {
        const v = s[LANGUAGES_KEY];
        setSelected(Array.isArray(v) ? (v as string[]) : []);
      })
      .catch(report);
    api
      .dictationSetup()
      .then((s) => setCatalog([...new Set(s.models.flatMap((m) => m.languages))]))
      .catch(() => {});
  }, [report]);

  const extra = useMemo(
    () =>
      catalog
        .filter((c) => !PRIMARY_LANGUAGES.includes(c))
        .sort((a, b) => languageName(a, lang).localeCompare(languageName(b, lang))),
    [catalog, lang],
  );

  const save = (next: string[]) => {
    setSelected(next);
    api
      .setSetting(LANGUAGES_KEY, next)
      .then(() => api.applyDictationSettings())
      .catch(report);
  };
  const toggle = (code: string) => {
    const cur = selected ?? [];
    save(cur.includes(code) ? cur.filter((c) => c !== code) : [...cur, code]);
  };

  if (selected === null) return <div className="onb-pending muted">…</div>;
  const chip = (code: string) => (
    <button
      key={code}
      type="button"
      className={`onb-chip ${selected.includes(code) ? "on" : ""}`}
      aria-pressed={selected.includes(code)}
      onClick={() => toggle(code)}
    >
      {languageName(code, lang)}
    </button>
  );
  const shownExtra = more ? extra : extra.filter((c) => selected.includes(c));

  return (
    <section className="onb-step">
      <h1>{t("lang.title")}</h1>
      <p className="onb-lead">{t("lang.lead")}</p>
      <div className="onb-chips">
        <button
          type="button"
          className={`onb-chip ${selected.length === 0 ? "on" : ""}`}
          aria-pressed={selected.length === 0}
          onClick={() => save([])}
        >
          {t("lang.auto")}
        </button>
        {PRIMARY_LANGUAGES.map(chip)}
        {shownExtra.map(chip)}
        {!more && extra.length > 0 && (
          <button type="button" className="onb-chip more" onClick={() => setMore(true)}>
            + {t("lang.more")}
          </button>
        )}
      </div>
      <p className="small muted">{t("lang.autoHint")}</p>
      <ErrorLine error={error} />
    </section>
  );
}

// ---------------------------------------------------------------------------
// 4. Models

export function ModelsStep({ setCanNext, next }: StepProps) {
  const { t, lang } = useI18n();
  const [setup, setSetup] = useState<DictationSetup | null>(null);
  const [rec, setRec] = useState<RecommendedSetup | null>(null);
  const [progress, setProgress] = useState<DownloadProgress | null>(null);
  const { error, setError, report } = useError();

  const reload = useCallback(
    () =>
      api
        .dictationSetup()
        .then((s) => {
          setSetup(s);
          // Coming back to this step while a download runs in the background.
          setProgress((cur) =>
            s.downloadingModel
              ? (cur ?? { model: s.downloadingModel, downloaded: 0, total: null, done: false, error: null })
              : null,
          );
        })
        .catch(report),
    [report],
  );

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

  useEffect(
    () =>
      subscribe<DownloadProgress>("model-download", (p) => {
        if (!p.done) return setProgress(p);
        setProgress(null);
        // The backend selects the model itself (`select`), so this also works after leaving the step.
        if (p.error) setError(t("models.failed", { e: p.error }));
        reload();
      }),
    [reload, setError, t],
  );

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
    setProgress({ model: id, downloaded: 0, total: null, done: false, error: null });
    try {
      await api.downloadModel(id, true);
    } catch (e) {
      setProgress(null);
      report(e);
    }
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
    const pct = mine?.total ? Math.round((mine.downloaded / mine.total) * 100) : null;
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
    const off = subscribe<DownloadProgress>("model-download", (p) => {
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
          setProgress({ model: s.downloadingModel, downloaded: 0, total: null, done: false, error: null });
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
  const pct = progress.total ? Math.round((progress.downloaded / progress.total) * 100) : null;
  return (
    <span className="small muted onb-bg-download" role="status">
      <progress max={100} value={pct ?? undefined} />
      {t("models.backgroundShort")}
      {pct !== null ? ` · ${pct}%` : ""}
    </span>
  );
}

// ---------------------------------------------------------------------------
// 5. Dictation

const SHORTCUTS: { value: string; label: string; mac?: boolean }[] = [
  { value: "right_option", label: "Right Option (⌥)", mac: true },
  { value: "right_command", label: "Right Command (⌘)", mac: true },
  { value: "fn", label: "Fn / Globe", mac: true },
  { value: "ctrl+alt+space", label: "Ctrl + Alt + Space" },
  { value: "f13", label: "F13" },
];
const IS_MAC = navigator.userAgent.includes("Mac");

export function shortcutLabel(binding: string): string {
  return SHORTCUTS.find((s) => s.value === binding)?.label ?? binding;
}

export function DictationStep() {
  const { t } = useI18n();
  const [setup, setSetup] = useState<DictationSetup | null>(null);
  const [recording, setRecording] = useState(false);
  const { error, setError, report } = useError();

  useEffect(() => {
    api.dictationSetup().then(setSetup).catch(report);
  }, [report]);

  const save = async (key: string, value: unknown) => {
    setError(null);
    try {
      await api.setSetting(key, value);
      setSetup(await api.applyDictationSettings());
    } catch (e) {
      report(e);
    }
  };

  useEffect(() => {
    if (!recording) return;
    const onKey = (e: KeyboardEvent) => {
      e.preventDefault();
      if (e.key === "Escape") return setRecording(false);
      const b = bindingFromKeyEvent(e);
      if (b) {
        setRecording(false);
        void save("dictation.shortcut", b);
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [recording]);

  if (!setup) return <div className="onb-pending muted">…</div>;
  const options = SHORTCUTS.filter((s) => IS_MAC || !s.mac);
  if (!options.some((s) => s.value === setup.shortcut)) options.push({ value: setup.shortcut, label: setup.shortcut });

  return (
    <section className="onb-step">
      <h1>{t("dict.title")}</h1>
      <p className="onb-lead">{t("dict.lead")}</p>
      <div className="card onb-settings">
        <div className="setting-row onb-row">
          <span>{t("dict.shortcut")}</span>
          <div className="btn-row">
            <select value={setup.shortcut} onChange={(e) => save("dictation.shortcut", e.target.value)}>
              {options.map((s) => (
                <option key={s.value} value={s.value}>
                  {s.label}
                </option>
              ))}
            </select>
            <button type="button" className={`btn small ${recording ? "primary" : ""}`} onClick={() => setRecording(!recording)}>
              {recording ? t("dict.recording") : t("dict.record")}
            </button>
          </div>
        </div>
        {setup.shortcutError && <div className="small error-text">{setup.shortcutError}</div>}
        <div className="setting-row onb-row">
          <span>{t("dict.mode")}</span>
          <div className="onb-seg" role="radiogroup" aria-label={t("dict.mode")}>
            {(["hold", "toggle"] as const).map((m) => (
              <button
                key={m}
                type="button"
                role="radio"
                aria-checked={setup.shortcutMode === m}
                className={setup.shortcutMode === m ? "on" : ""}
                onClick={() => save("dictation.shortcut_mode", m)}
              >
                {t(m === "hold" ? "dict.hold" : "dict.toggle")}
              </button>
            ))}
          </div>
        </div>
        <div className="setting-row onb-row">
          <div>
            <div>{t("dict.live")}</div>
            <div className="small muted">{t("dict.liveHint")}</div>
          </div>
          <Switch label={t("dict.live")} checked={setup.live} onChange={(v) => save("dictation.live", v)} />
        </div>
      </div>
      <ErrorLine error={error} />
    </section>
  );
}

// ---------------------------------------------------------------------------
// 6. AI

type AiChoice = "none" | "key" | "local";
const KEY_PROVIDERS = ["openai", "anthropic", "openrouter", "groq"];
const LOCAL_PROVIDERS = ["ollama", "lmstudio"];

export function AiStep() {
  const { t } = useI18n();
  const [ai, setAi] = useState<AiState | null>(null);
  const [choice, setChoice] = useState<AiChoice>("none");
  const [provider, setProvider] = useState("openai");
  const [key, setKey] = useState("");
  const [model, setModel] = useState("");
  const [models, setModels] = useState<string[]>([]);
  const [result, setResult] = useState<{ ok: boolean; message: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const { error, setError, report } = useError();

  useEffect(() => {
    aiApi
      .get()
      .then((s) => {
        setAi(s);
        const p = s.settings.provider;
        setChoice(p === "none" ? "none" : LOCAL_PROVIDERS.includes(p) ? "local" : "key");
        if (p !== "none") setProvider(p);
        setModel(s.settings.model);
      })
      .catch(report);
  }, [report]);

  const providers = (ai?.providers ?? []).filter((p) =>
    choice === "local" ? LOCAL_PROVIDERS.includes(p.id) : KEY_PROVIDERS.includes(p.id),
  );

  const pick = (c: AiChoice) => {
    setChoice(c);
    setResult(null);
    setModels([]);
    if (c === "key" && !KEY_PROVIDERS.includes(provider)) setProvider("openai");
    if (c === "local" && !LOCAL_PROVIDERS.includes(provider)) setProvider("ollama");
    if (c === "none" && ai) void persist("none", "");
  };

  const persist = async (p: string, m: string) => {
    if (!ai) return;
    const next = await aiApi.set({ ...ai.settings, provider: p, baseUrl: "", model: m });
    setAi(next);
  };

  const run = async (fn: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await fn();
    } catch (e) {
      report(e);
    } finally {
      setBusy(false);
    }
  };

  const detect = () =>
    run(async () => {
      for (const p of LOCAL_PROVIDERS) {
        const r = await aiApi.test(p);
        if (r.ok) {
          setProvider(p);
          const list = await aiApi.listModels(p).catch(() => []);
          setModels(list.map((m) => m.id));
          if (!model && list[0]) setModel(list[0].id);
          const name = ai?.providers.find((x) => x.id === p)?.name ?? p;
          setResult({ ok: true, message: t("ai.found", { name }) });
          return;
        }
      }
      setResult({ ok: false, message: t("ai.notFound") });
    });

  const saveAndTest = () =>
    run(async () => {
      if (choice === "key" && key.trim()) {
        await aiApi.setKey("llm", provider, key.trim());
        setKey("");
      }
      await persist(provider, model.trim());
      setResult(await aiApi.test(provider, undefined, model.trim() || undefined));
    });

  if (!ai) return <div className="onb-pending muted">…</div>;
  const options: { id: AiChoice; title: StringKey; hint: StringKey }[] = [
    { id: "none", title: "ai.none", hint: "ai.noneHint" },
    { id: "key", title: "ai.key", hint: "ai.keyHint" },
    { id: "local", title: "ai.local", hint: "ai.localHint" },
  ];

  return (
    <section className="onb-step">
      <h1>{t("ai.title")}</h1>
      <p className="onb-lead">{t("ai.lead")}</p>
      <div className="onb-options">
        {options.map((o) => (
          <button
            key={o.id}
            type="button"
            className={`card onb-option ${choice === o.id ? "on" : ""}`}
            aria-pressed={choice === o.id}
            onClick={() => pick(o.id)}
          >
            <div className="card-title">{t(o.title)}</div>
            <div className="small muted">{t(o.hint)}</div>
          </button>
        ))}
      </div>
      {choice !== "none" && (
        <div className="card onb-settings">
          <label className="setting-row onb-row">
            <span>{t("ai.provider")}</span>
            <select value={provider} onChange={(e) => setProvider(e.target.value)}>
              {providers.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.name}
                </option>
              ))}
            </select>
          </label>
          {choice === "key" && (
            <label className="setting-row onb-row">
              <span>
                {t("ai.apiKey")} {ai.keys[provider] && <span className="tag">✓</span>}
              </span>
              <input
                type="password"
                className="selectable"
                autoComplete="off"
                value={key}
                placeholder={ai.keys[provider] ? "••••••••" : "sk-…"}
                onChange={(e) => setKey(e.target.value)}
              />
            </label>
          )}
          <label className="setting-row onb-row">
            <span>{t("ai.model")}</span>
            <input list="onb-ai-models" value={model} onChange={(e) => setModel(e.target.value)} />
            <datalist id="onb-ai-models">
              {models.map((m) => (
                <option key={m} value={m} />
              ))}
            </datalist>
          </label>
          <div className="btn-row">
            {choice === "local" && (
              <button type="button" className="btn small" disabled={busy} onClick={detect}>
                {t("ai.detect")}
              </button>
            )}
            <button type="button" className="btn small primary" disabled={busy} onClick={saveAndTest}>
              {t("ai.save")} + {t("ai.test")}
            </button>
          </div>
          {result && (
            <div className={`small ${result.ok ? "ok-text" : "error-text"}`} role="status">
              {result.message}
            </div>
          )}
        </div>
      )}
      <ErrorLine error={error} />
    </section>
  );
}

// ---------------------------------------------------------------------------
// 7. Meetings

const RETENTION_KEY = "retention.audio_days";
const RETENTION_OPTIONS = [null, 7, 30, 90, 365];

export function MeetingsStep() {
  const { t } = useI18n();
  const [sys, setSys] = useState<SystemAudioStatus | null>(null);
  const [days, setDays] = useState<number | null>(null);
  const { error, report } = useError();

  const refresh = useCallback(() => meetingsApi.systemAudioStatus().then(setSys).catch(report), [report]);
  useEffect(() => {
    refresh();
    api
      .getSettings([RETENTION_KEY])
      .then((s) => setDays(typeof s[RETENTION_KEY] === "number" ? (s[RETENTION_KEY] as number) : null))
      .catch(report);
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, [refresh, report]);

  const allow = async () => {
    try {
      await onboardingApi.requestPermission("screen");
    } catch (e) {
      report(e);
    }
    refresh();
  };

  const setRetention = (v: number | null) => {
    setDays(v);
    api.setSetting(RETENTION_KEY, v).catch(report);
  };

  const stateKey: StringKey =
    sys?.state === "available" ? "meet.available" : sys?.state === "needs_permission" ? "meet.needsPermission" : "meet.unsupported";

  return (
    <section className="onb-step">
      <h1>{t("meet.title")}</h1>
      <p className="onb-lead">{t("meet.lead")}</p>
      <div className="card onb-settings">
        <div className="setting-row onb-row">
          <div>
            <div>{t("meet.systemAudio")}</div>
            {sys?.message && sys.state !== "available" && <div className="small muted">{sys.message}</div>}
          </div>
          <div className="btn-row">
            {sys && (
              <span className={`onb-state ${sys.state === "available" ? "granted" : sys.state === "needs_permission" ? "not_determined" : "unsupported"}`}>
                {t(stateKey)}
              </span>
            )}
            {sys?.state === "needs_permission" && (
              <>
                <button type="button" className="btn small primary" onClick={allow}>
                  {t("meet.allow")}
                </button>
                <button type="button" className="btn small" onClick={() => relaunch().catch(report)}>
                  {t("perm.restart")}
                </button>
              </>
            )}
          </div>
        </div>
        <label className="setting-row onb-row">
          <span>{t("meet.retention")}</span>
          <select value={days ?? ""} onChange={(e) => setRetention(e.target.value === "" ? null : Number(e.target.value))}>
            {RETENTION_OPTIONS.map((d) => (
              <option key={d ?? "forever"} value={d ?? ""}>
                {d === null ? t("meet.forever") : t("meet.days", { n: d })}
              </option>
            ))}
            {days !== null && !RETENTION_OPTIONS.includes(days) && <option value={days}>{t("meet.days", { n: days })}</option>}
          </select>
        </label>
      </div>
      <p className="small muted">{t("meet.consent")}</p>
      <ErrorLine error={error} />
    </section>
  );
}

// ---------------------------------------------------------------------------
// 8. Done

export function DoneStep() {
  const { t } = useI18n();
  const [status, setStatus] = useState<DictationStatus>({ state: "idle" });
  const [shortcut, setShortcut] = useState("");
  const [autostart, setAutostart] = useState<boolean | null>(null);
  const [text, setText] = useState("");
  const area = useRef<HTMLTextAreaElement>(null);
  const { error, report } = useError();

  useEffect(() => {
    api.dictationStatus().then(setStatus).catch(() => {});
    api
      .dictationSetup()
      .then((s) => setShortcut(shortcutLabel(s.shortcut)))
      .catch(() => {});
    shellApi.getAutostart().then(setAutostart).catch(() => setAutostart(null));
    area.current?.focus();
  }, []);

  useEffect(() => subscribe<DictationStatus>("dictation-status", setStatus), []);

  // Fallback when insertion into our own window is not possible: show the final text.
  useEffect(() => {
    const d = status.dictation;
    if (status.state === "inserted" && d && !text.includes(d.finalText)) {
      window.setTimeout(() => setText((cur) => (cur.includes(d.finalText) ? cur : `${cur}${cur ? " " : ""}${d.finalText}`)), 400);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [status]);

  const active = status.state === "recording" || status.state === "transcribing";
  const toggle = async () => {
    area.current?.focus();
    try {
      if (active) await api.stopDictation();
      else await api.startDictation();
    } catch (e) {
      report(e);
    }
  };

  const changeAutostart = async (v: boolean) => {
    try {
      setAutostart(await shellApi.setAutostart(v));
    } catch (e) {
      report(e);
    }
  };

  return (
    <section className="onb-step">
      <h1>{t("done.title")}</h1>
      <p className="onb-lead">{t("done.lead", { shortcut: shortcut || "…" })}</p>
      <textarea
        ref={area}
        className="onb-test selectable"
        rows={4}
        value={text}
        placeholder={t("done.placeholder")}
        onChange={(e) => setText(e.target.value)}
      />
      <div className="setting-row onb-row">
        <span className={`onb-status ${status.state}`} role="status" aria-live="polite">
          <span className="dot" aria-hidden /> {t(`done.${status.state}` as StringKey)}
          {status.state === "recording" && status.level !== undefined && (
            <span className="onb-level" aria-hidden style={{ width: `${Math.min(100, Math.round(status.level * 300))}%` }} />
          )}
          {status.state === "failed" && status.message ? ` · ${status.message}` : ""}
        </span>
        <button type="button" className="btn small" onClick={toggle}>
          {active ? t("done.stop") : t("done.start")}
        </button>
      </div>
      {autostart !== null && (
        <div className="setting-row onb-row">
          <span>{t("done.autostart")}</span>
          <Switch label={t("done.autostart")} checked={autostart} onChange={changeAutostart} />
        </div>
      )}
      <div className="card">
        <div className="card-title">{t("done.tips")}</div>
        <ul className="small onb-tips">
          <li>{t("done.tip1")}</li>
          <li>{t("done.tip2")}</li>
        </ul>
      </div>
      <ErrorLine error={error} />
    </section>
  );
}
