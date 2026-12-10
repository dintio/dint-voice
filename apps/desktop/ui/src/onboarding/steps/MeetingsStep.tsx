import { useCallback, useEffect, useState } from "react";
import { relaunch } from "@tauri-apps/plugin-process";
import { api } from "../../api";
import { meetingsApi, type SystemAudioStatus } from "../../api/meetings";
import { onboardingApi } from "../api";
import { useI18n, type StringKey } from "../i18n";
import { useError, ErrorLine } from "./common";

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
            {sys && sys.state !== "available" && sys.message && <div className="small muted">{sys.message}</div>}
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
