import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { errorText, shortTime } from "../api";
import { formatBytes } from "../api/ops";
import { SYNC_ITEMS, SYNC_STATUS_EVENT, syncApi, type SyncSettings, type SyncStatus } from "../api/sync";
import { Switch } from "../pages/Plugins";

export function SyncSection() {
  const [settings, setSettings] = useState<SyncSettings | null>(null);
  const [status, setStatus] = useState<SyncStatus | null>(null);
  const [url, setUrl] = useState("");
  const [token, setToken] = useState("");
  const [message, setMessage] = useState<{ text: string; error: boolean } | null>(null);
  const [busy, setBusy] = useState(false);

  const fail = (e: unknown) => setMessage({ text: errorText(e), error: true });

  useEffect(() => {
    syncApi
      .getSettings()
      .then((s) => {
        setSettings(s);
        setUrl(s.url ?? "");
      })
      .catch(fail);
    syncApi.status().then(setStatus).catch(fail);
    const un = listen<SyncStatus>(SYNC_STATUS_EVENT, (e) => setStatus(e.payload));
    return () => {
      un.then((f) => f());
    };
  }, []);

  const save = useCallback(async (next: SyncSettings) => {
    setSettings(next);
    try {
      const saved = await syncApi.setSettings(next);
      setSettings(saved);
      setMessage(null);
    } catch (e) {
      fail(e);
    }
  }, []);

  if (!settings) {
    return (
      <>
        <h2 className="section-title">Sync</h2>
        <div className="card">
          {message ? <div className="error-text">{message.text}</div> : <span className="muted">Loading…</span>}
        </div>
      </>
    );
  }

  const run = async (what: () => Promise<unknown>, ok?: (r: unknown) => string) => {
    setBusy(true);
    try {
      const r = await what();
      setMessage(ok ? { text: ok(r), error: false } : null);
    } catch (e) {
      fail(e);
    } finally {
      setBusy(false);
    }
  };

  const pickFolder = () =>
    run(async () => {
      const folder = await syncApi.pickFolder();
      if (folder) await save({ ...settings, folder, target: "folder" });
    });

  const saveToken = () =>
    run(
      async () => {
        const has = await syncApi.setToken(token);
        setToken("");
        setSettings((s) => (s ? { ...s, hasToken: has } : s));
        return has;
      },
      (has) => (has ? "Token saved in the keychain." : "Token removed."),
    );

  const report = status?.lastReport;
  return (
    <>
      <h2 className="section-title">Sync</h2>
      <div className="card sync-card">
        <div className="setting-row">
          <div>
            <div>Sync to my own storage</div>
            <div className="small muted">
              Copies your data to a folder (Nextcloud, Dropbox, iCloud Drive…) or your own server. Nothing is uploaded
              without a target you set up here.
            </div>
          </div>
          <Switch checked={settings.enabled} label="Sync" onChange={(on) => save({ ...settings, enabled: on })} />
        </div>

        <div className="setting-row">
          <div>Target</div>
          <div className="btn-row">
            <button
              className={settings.target === "folder" ? "btn primary small" : "btn small"}
              onClick={() => save({ ...settings, target: "folder" })}
            >
              Folder
            </button>
            <button
              className={settings.target === "http" ? "btn primary small" : "btn small"}
              onClick={() => save({ ...settings, target: "http" })}
            >
              Server
            </button>
          </div>
        </div>

        {settings.target === "folder" && (
          <div className="setting-row">
            <div className="sync-path">
              <div>Folder</div>
              <div className="small muted selectable mono">{settings.folder ?? "No folder chosen"}</div>
            </div>
            <button className="btn small" onClick={pickFolder} disabled={busy}>
              Choose…
            </button>
          </div>
        )}

        {settings.target === "http" && (
          <>
            <div className="setting-row">
              <div className="sync-field">
                <div>Server URL</div>
                <input
                  className="sync-input"
                  type="url"
                  placeholder="https://dint.example.org/files/"
                  value={url}
                  onChange={(e) => setUrl(e.target.value)}
                  onBlur={() => url !== (settings.url ?? "") && save({ ...settings, url: url.trim() || null })}
                />
              </div>
            </div>
            <div className="setting-row">
              <div className="sync-field">
                <div>
                  Access token{" "}
                  {settings.hasToken ? <span className="tag">stored</span> : <span className="tag">none</span>}
                </div>
                <input
                  className="sync-input"
                  type="password"
                  autoComplete="off"
                  placeholder={settings.hasToken ? "Enter a new token to replace it" : "Bearer token (optional)"}
                  value={token}
                  onChange={(e) => setToken(e.target.value)}
                />
                <div className="small muted">Stored in the system keychain, never in settings or logs.</div>
              </div>
              <div className="btn-row">
                {settings.hasToken && (
                  <button className="btn ghost small" disabled={busy} onClick={() => { setToken(""); run(async () => { const has = await syncApi.setToken(""); setSettings((s) => (s ? { ...s, hasToken: has } : s)); }, () => "Token removed."); }}>
                    Remove
                  </button>
                )}
                <button className="btn small" disabled={busy || !token.trim()} onClick={saveToken}>
                  Save token
                </button>
              </div>
            </div>
          </>
        )}

        <div className="btn-row sync-actions">
          <button
            className="btn small"
            disabled={busy || !settings.target}
            onClick={() => run(() => syncApi.testConnection(), (r) => String(r))}
          >
            Test connection
          </button>
          <button
            className="btn small"
            disabled={busy || !status?.configured || status.running}
            onClick={() => run(() => syncApi.syncNow().then(setStatus))}
          >
            {status?.running ? "Syncing…" : "Sync now"}
          </button>
        </div>
        {message && <div className={message.error ? "error-text small" : "small"}>{message.text}</div>}

        {status && (
          <div className="small muted">
            {status.lastRun ? `Last sync ${shortTime(status.lastRun)}` : "Not synced yet"}
            {report &&
              ` · ${report.uploaded} uploaded, ${report.deduplicated} already there${report.failed ? `, ${report.failed} failed` : ""}${report.bytesSent ? ` (${formatBytes(report.bytesSent)})` : ""}`}
            {status.lastError && <div className="error-text">{status.lastError}</div>}
          </div>
        )}
        {status && status.open.length > 0 && (
          <div className="sync-queue">
            {status.open.map((e) => (
              <div className="row" key={e.id}>
                <div className="row-main">
                  <div className="row-text mono small">{e.name}</div>
                  <div className="row-meta">
                    {formatBytes(e.offset)} / {formatBytes(e.size)} · {e.status}
                    {e.attempts > 0 && ` · attempt ${e.attempts}`}
                    {e.lastError && <span className="error-text"> · {e.lastError}</span>}
                  </div>
                </div>
              </div>
            ))}
          </div>
        )}

        <div className="small muted sync-subtitle">What to sync</div>
        {SYNC_ITEMS.map((i) => (
          <div className="setting-row" key={i.key}>
            <div>
              <div>{i.label}</div>
              {i.hint && <div className="small muted">{i.hint}</div>}
            </div>
            <Switch
              checked={settings.items[i.key] === true}
              label={i.label}
              onChange={(on) => save({ ...settings, items: { ...settings.items, [i.key]: on } })}
            />
          </div>
        ))}
      </div>
    </>
  );
}
