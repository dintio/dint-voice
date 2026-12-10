import { useCallback, useEffect, useState } from "react";
import { relaunch } from "@tauri-apps/plugin-process";
import { onboardingApi, type PermissionId, type PermissionStatus } from "../api";
import { useI18n, type StringKey } from "../i18n";
import { useError, ErrorLine } from "./common";

const PERM_ICONS: Record<PermissionId, string> = {
  microphone: "🎙️",
  accessibility: "⌨️",
  screen: "🖥️",
  camera: "📷",
  notifications: "🔔",
};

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
        {PERM_ICONS[p.id]}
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
        <div className="muted">…</div>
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
