import { useEffect, useState } from "react";
import { api, type DictationSetup } from "../../api";
import { bindingFromKeyEvent } from "../../api/shell";
import { Switch } from "../../pages/Plugins";
import { useI18n } from "../i18n";
import { useError, ErrorLine } from "./common";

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
