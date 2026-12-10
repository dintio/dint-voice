import { useEffect, useRef, useState } from "react";
import { api, type DictationStatus } from "../../api";
import { shellApi } from "../../api/shell";
import { useTauriEvent } from "../../hooks";
import { Switch } from "../../pages/Plugins";
import { useI18n, type StringKey } from "../i18n";
import { useError, ErrorLine } from "./common";
import { shortcutLabel } from "./DictationStep";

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

  useTauriEvent("dictation-status", setStatus);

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
