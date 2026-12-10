import { useEffect, useMemo, useState } from "react";
import { api } from "../../api";
import { languageName, useI18n } from "../i18n";
import { useError, ErrorLine, LANGUAGES_KEY } from "./common";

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
