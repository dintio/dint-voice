import { useEffect, useMemo, useState } from "react";
import { baseLanguages, browserLanguages, onboardingApi } from "../api";
import { ALL_LANGUAGES, isTranslated, languageName, nativeLanguageName, useI18n } from "../i18n";
import { Icon, type StepProps } from "./common";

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
