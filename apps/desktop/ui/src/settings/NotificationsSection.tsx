import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { errorText, shortTime } from "../api";
import {
  NOTIFICATIONS_EVENT,
  NOTIFICATION_KINDS,
  minutesToTime,
  opsApi,
  timeToMinutes,
  type NotificationEntry,
  type NotificationSettings,
} from "../api/ops";
import { Switch } from "../pages/Plugins";

const SUPPRESSED: Record<string, string> = {
  disabled: "turned off",
  duplicate: "duplicate",
  rate_limited: "too many",
  plugin_rate_limited: "too many",
  quiet: "Do Not Disturb",
  quiet_hours: "quiet hours",
  sink_failed: "no permission",
};

export function NotificationsSection() {
  const [settings, setSettings] = useState<NotificationSettings | null>(null);
  const [history, setHistory] = useState<NotificationEntry[]>([]);
  const [error, setError] = useState<string | null>(null);

  const loadHistory = useCallback(() => {
    opsApi.notificationHistory().then(setHistory).catch((e) => setError(errorText(e)));
  }, []);

  useEffect(() => {
    opsApi.getNotificationSettings().then(setSettings).catch((e) => setError(errorText(e)));
    loadHistory();
    const un = listen(NOTIFICATIONS_EVENT, loadHistory);
    return () => {
      un.then((f) => f());
    };
  }, [loadHistory]);

  const save = async (next: NotificationSettings) => {
    setSettings(next);
    try {
      setSettings(await opsApi.setNotificationSettings(next));
      setError(null);
    } catch (e) {
      setError(errorText(e));
    }
  };

  if (!settings) {
    return (
      <>
        <h2 className="section-title">Notifications</h2>
        <div className="card">{error ? <div className="error-text">{error}</div> : <span className="muted">Loading…</span>}</div>
      </>
    );
  }

  const quiet = settings.quietHours;
  const setQuietTime = (which: "startMinute" | "endMinute", value: string) => {
    const m = timeToMinutes(value);
    if (m === null || !quiet) return;
    save({ ...settings, quietHours: { ...quiet, [which]: m } });
  };

  return (
    <>
      <h2 className="section-title">Notifications</h2>
      <div className="card ops-card">
        {error && <div className="error-text">{error}</div>}
        <div className="setting-row">
          <div>
            <div>Show text in notifications</div>
            <div className="small muted">
              Off: notifications only show metadata (duration, counts, titles), never what you said. Notifications can
              appear on the lock screen.
            </div>
          </div>
          <Switch
            checked={settings.showText}
            label="Show text in notifications"
            onChange={(on) => save({ ...settings, showText: on })}
          />
        </div>
        <div className="setting-row">
          <div>
            <div>Respect Do Not Disturb</div>
            <div className="small muted">While Focus / Do Not Disturb is on, notifications only go to the list below.</div>
          </div>
          <Switch
            checked={settings.respectQuiet}
            label="Respect Do Not Disturb"
            onChange={(on) => save({ ...settings, respectQuiet: on })}
          />
        </div>
        <div className="setting-row">
          <div>
            <div>Banners for dictation</div>
            <div className="small muted">Start and stop of a dictation. The overlay already shows this.</div>
          </div>
          <Switch
            checked={settings.dictationBanners}
            label="Banners for dictation"
            onChange={(on) => save({ ...settings, dictationBanners: on })}
          />
        </div>
        <div className="setting-row">
          <div>
            <div>Quiet hours</div>
            <div className="small muted">No banners during these hours (local time).</div>
          </div>
          <div className="ops-inline">
            {quiet && (
              <>
                <input
                  type="time"
                  className="ops-input"
                  aria-label="Quiet hours start"
                  value={minutesToTime(quiet.startMinute)}
                  onChange={(e) => setQuietTime("startMinute", e.target.value)}
                />
                <span className="muted">to</span>
                <input
                  type="time"
                  className="ops-input"
                  aria-label="Quiet hours end"
                  value={minutesToTime(quiet.endMinute)}
                  onChange={(e) => setQuietTime("endMinute", e.target.value)}
                />
              </>
            )}
            <Switch
              checked={quiet !== null}
              label="Quiet hours"
              onChange={(on) =>
                save({ ...settings, quietHours: on ? { startMinute: 22 * 60, endMinute: 7 * 60 } : null })
              }
            />
          </div>
        </div>

        <div className="ops-subtitle small muted">Notify me about</div>
        {NOTIFICATION_KINDS.map((k) => (
          <div className="setting-row" key={k.key}>
            <div>
              <div>{k.label}</div>
              {k.hint && <div className="small muted">{k.hint}</div>}
            </div>
            <Switch
              checked={settings.enabled[k.key] !== false}
              label={k.label}
              onChange={(on) => save({ ...settings, enabled: { ...settings.enabled, [k.key]: on } })}
            />
          </div>
        ))}

        <div className="ops-subtitle setting-row">
          <span className="small muted">Recent notifications</span>
          <button
            className="btn ghost small"
            disabled={history.length === 0}
            onClick={() => opsApi.clearNotificationHistory().then(loadHistory)}
          >
            Clear
          </button>
        </div>
        {history.length === 0 ? (
          <div className="small muted">No notifications yet.</div>
        ) : (
          <div className="ops-history">
            {history.map((h) => (
              <div className="row" key={h.id}>
                <div className="row-main">
                  <div className="row-text">{h.title}</div>
                  {h.body && <div className="small">{h.body}</div>}
                  <div className="row-meta">
                    {shortTime(h.at)}
                    {!h.bannered && h.suppressed && <span className="tag">{SUPPRESSED[h.suppressed] ?? h.suppressed}</span>}
                  </div>
                </div>
              </div>
            ))}
          </div>
        )}
      </div>
    </>
  );
}
