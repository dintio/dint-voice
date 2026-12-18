import type { AppInfo } from "../api";
import { PageIntro } from "./pageInfo";
import { DictationSettings } from "../components/DictationSettings";
import { UpdateProgress } from "../components/UpdateBanner";
import type { Updater } from "../updates";
import { Switch } from "./Plugins";
import { GeneralSection } from "../settings/GeneralSection";
import { AISection } from "../settings/AISection";
import { RecordingSection } from "../settings/RecordingSection";
import { SyncSection } from "../settings/SyncSection";
import { NotificationsSection } from "../settings/NotificationsSection";
import { DiagnosticsSection } from "../settings/DiagnosticsSection";
import { AgentsSection } from "../settings/AgentsSection";

export function SettingsPage({ info, updater }: { info: AppInfo | null; updater: Updater }) {
  return (
    <section className="page scroll">
      <header className="page-header">
        <h1>Settings</h1>
      </header>
      <PageIntro page="settings" />

      <h2 className="section-title">Dictation</h2>
      <div className="card">
        <DictationSettings />
      </div>

      <GeneralSection />
      <AISection />
      <RecordingSection />
      <AgentsSection />
      <NotificationsSection />
      <SyncSection />
      <DiagnosticsSection />

      <h2 className="section-title">Updates</h2>
      <div className="card">
        <UpdatesSection info={info} updater={updater} />
      </div>

      <h2 className="section-title">About</h2>
      <div className="card">
        <dl className="props">
          <dt>Version</dt>
          <dd>
            {info?.version ?? "…"}
            {info?.debug ? " (debug build)" : ""}
          </dd>
          <dt>Platform</dt>
          <dd>{info ? `${info.os} · ${info.arch}` : "…"}</dd>
          <dt>Data folder</dt>
          <dd className="selectable mono">{info?.dataDir}</dd>
          <dt>Database</dt>
          <dd className="selectable mono">{info?.database}</dd>
          <dt>Schema version</dt>
          <dd>{info?.schemaVersion ?? "?"}</dd>
          <dt>Audio folder</dt>
          <dd className="selectable mono">{info?.audioDir}</dd>
          <dt>Plugins folder</dt>
          <dd className="selectable mono">{info?.pluginsDir}</dd>
        </dl>
      </div>
    </section>
  );
}

function UpdatesSection({ info, updater }: { info: AppInfo | null; updater: Updater }) {
  const s = updater.state;
  const allowed = info?.updateCheckAllowed ?? false;
  return (
    <div className="updates">
      <div className="setting-row">
        <div>
          <div>Check for updates automatically</div>
          <div className="small muted">On startup. Updates are downloaded only after you confirm.</div>
        </div>
        <Switch checked={updater.autoCheck} label="Check for updates automatically" onChange={updater.setAutoCheck} />
      </div>
      <div className="setting-row">
        <div>
          {s.phase === "idle" && <span className="muted">You are on version {info?.version ?? "…"}.</span>}
          {s.phase === "checking" && <span className="muted">Checking for updates…</span>}
          {s.phase === "none" && <span>Dint Voice is up to date.</span>}
          {s.phase === "error" && <span className="error-text">Update check failed: {s.message}</span>}
          {(s.phase === "available" || s.phase === "downloading" || s.phase === "installing") && (
            <span>
              Version <strong>{s.update.version}</strong> is available (you have {s.update.currentVersion}).
            </span>
          )}
          {!allowed && info && (
            <div className="small muted">
              Update checks are off in debug builds (set DINT_VOICE_FORCE_UPDATE_CHECK=1 to enable).
            </div>
          )}
        </div>
        {s.phase === "available" ? (
          <div className="btn-row">
            <button className="btn ghost" onClick={updater.dismiss}>
              Later
            </button>
            <button className="btn primary" onClick={updater.install}>
              Install and restart
            </button>
          </div>
        ) : (
          <button
            className="btn"
            onClick={updater.check}
            disabled={!allowed || s.phase === "checking" || s.phase === "downloading" || s.phase === "installing"}
          >
            Check for updates
          </button>
        )}
      </div>
      {(s.phase === "available" || s.phase === "downloading" || s.phase === "installing") && s.update.body && (
        <div className="notes">
          <div className="small muted">Release notes{s.update.date ? ` · ${s.update.date.slice(0, 10)}` : ""}</div>
          <pre className="selectable">{s.update.body}</pre>
        </div>
      )}
      {s.phase === "downloading" && <UpdateProgress downloaded={s.downloaded} total={s.total} />}
      {s.phase === "installing" && <div className="small muted">Installing… the app restarts when done.</div>}
    </div>
  );
}
