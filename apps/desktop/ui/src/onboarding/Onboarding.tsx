// First-run setup wizard (PLAN §9). Replaces the main window's content until
// finished; resumes at the stored step after a restart.
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { errorText } from "../api";
import { subscribe } from "../api/shell";
import {
  baseLanguages,
  defaultUiLanguage,
  ONBOARDING_RESET_EVENT,
  onboardingApi,
  type OnboardingState,
  type UiLanguage,
} from "./api";
import { I18n, TRANSLATED_LANGUAGES, translator, type StringKey } from "./i18n";
import {
  AiStep,
  BackgroundDownload,
  DictationStep,
  DoneStep,
  LanguagesStep,
  MeetingsStep,
  ModelsStep,
  PermissionsStep,
  WelcomeStep,
  type StepProps,
} from "./Steps";
import { Brand } from "../components/Brand";
import "../styles/brand.css";
import "../styles/onboarding.css";

interface StepDef {
  key: StringKey;
  Component: (p: StepProps) => ReactNode;
  optional?: boolean;
}

const STEPS: StepDef[] = [
  { key: "step.welcome", Component: WelcomeStep },
  { key: "step.permissions", Component: PermissionsStep },
  { key: "step.languages", Component: LanguagesStep },
  { key: "step.models", Component: ModelsStep },
  { key: "step.dictation", Component: DictationStep },
  { key: "step.ai", Component: AiStep, optional: true },
  { key: "step.meetings", Component: MeetingsStep, optional: true },
  { key: "step.done", Component: DoneStep },
];

/** Shows the wizard instead of `children` until onboarding is completed. */
export function OnboardingGate({ children }: { children: ReactNode }) {
  const [state, setState] = useState<OnboardingState | null>(null);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    onboardingApi
      .state()
      .then(setState)
      .catch((e) => {
        // Never lock the user out of the app because of the wizard.
        console.error("onboarding_state failed", e);
        setFailed(true);
      });
  }, []);

  // Settings → "Run setup again".
  useEffect(() => subscribe<OnboardingState>(ONBOARDING_RESET_EVENT, setState), []);

  if (failed || state?.completed) return <>{children}</>;
  if (!state) return <div className="onb-loading" />;
  return <Wizard initial={state} onDone={setState} />;
}

function Wizard({ initial, onDone }: { initial: OnboardingState; onDone: (s: OnboardingState) => void }) {
  const [lang, setLang] = useState<UiLanguage>(initial.language ?? defaultUiLanguage(TRANSLATED_LANGUAGES));
  const [step, setStep] = useState(Math.min(initial.completedStep, STEPS.length - 1));
  const [reached, setReached] = useState(Math.min(initial.completedStep, STEPS.length - 1));
  const [canNext, setCanNext] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const t = useMemo(() => translator(lang), [lang]);

  useEffect(() => {
    document.documentElement.lang = lang;
  }, [lang]);

  // Nothing chosen yet: follow the OS preference list (the WebView often only knows one language).
  useEffect(() => {
    if (initial.language) return;
    onboardingApi
      .deviceLanguages()
      .then((langs) => {
        const preferred = baseLanguages(langs).find((l) => TRANSLATED_LANGUAGES.includes(l));
        if (preferred && !userChose.current) setLang(preferred);
      })
      .catch(() => {});
  }, [initial.language]);

  const userChose = useRef(false);
  const changeLang = useCallback((l: UiLanguage) => {
    userChose.current = true;
    setLang(l);
    onboardingApi.setLanguage(l).catch((e) => console.error("ui.language", e));
  }, []);

  const go = useCallback(
    async (next: number) => {
      setError(null);
      setCanNext(true);
      const clamped = Math.max(0, Math.min(next, STEPS.length - 1));
      setStep(clamped);
      // Stored step = where the wizard resumes; only moves forward.
      if (clamped > reached) {
        setReached(clamped);
        onboardingApi.setStep(clamped).catch((e) => console.error("onboarding_set_step", e));
      }
    },
    [reached],
  );

  const finish = useCallback(async () => {
    try {
      onDone(await onboardingApi.finish());
    } catch (e) {
      setError(t("common.error", { e: errorText(e) }));
    }
  }, [onDone, t]);

  const def = STEPS[step];
  const last = step === STEPS.length - 1;
  const props: StepProps = { lang, setLang: changeLang, setCanNext, next: () => go(step + 1) };

  return (
    <I18n.Provider value={{ lang, t }}>
      <div className="onb">
        <header className="onb-head">
          <div className="onb-brand">
            <span className="onb-logo" aria-hidden>
              <Brand size={20} title={null} />
            </span>
            <span className="onb-brand-name">{t("appName")}</span>
          </div>
          <ol className="onb-dots" aria-label={t("stepOf", { n: step + 1, total: STEPS.length })}>
            {STEPS.map((s, i) => (
              <li key={s.key}>
                <button
                  type="button"
                  className={`onb-dot ${i === step ? "current" : ""} ${i < step ? "done" : ""}`}
                  title={t(s.key)}
                  aria-current={i === step ? "step" : undefined}
                  disabled={i > reached}
                  onClick={() => go(i)}
                >
                  <span className="sr-only">{t(s.key)}</span>
                </button>
              </li>
            ))}
          </ol>
          <button type="button" className="btn ghost small" onClick={finish}>
            {t("skipSetup")}
          </button>
        </header>

        <main className="onb-body" key={step}>
          <div className="onb-step-label">
            <span>{t("stepOf", { n: step + 1, total: STEPS.length })}</span>
            <span aria-hidden>·</span>
            <span className="onb-step-name">{t(def.key)}</span>
          </div>
          <div className="onb-progress" aria-hidden>
            <span style={{ width: `${((step + 1) / STEPS.length) * 100}%` }} />
          </div>
          <def.Component {...props} />
          {error && (
            <div className="onb-error error-text" role="alert">
              {error}
            </div>
          )}
        </main>

        <footer className="onb-foot">
          <button type="button" className="btn onb-back" disabled={step === 0} onClick={() => go(step - 1)}>
            {t("back")}
          </button>
          {def.Component !== ModelsStep && <BackgroundDownload />}
          <div className="onb-foot-right">
            {!last && def.optional && (
              <button type="button" className="btn ghost" onClick={() => go(step + 1)}>
                {t("skip")}
              </button>
            )}
            {last ? (
              <button type="button" className="btn primary" onClick={finish}>
                {t("finish")}
              </button>
            ) : (
              <button type="button" className="btn primary" disabled={!canNext} onClick={() => go(step + 1)}>
                {t("next")}
              </button>
            )}
          </div>
        </footer>
      </div>
    </I18n.Provider>
  );
}
