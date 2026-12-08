import type { Updater } from "../updates";

/** Shown at the top of every page when an update was found or is installing. */
export function UpdateBanner({ updater, onOpenSettings }: { updater: Updater; onOpenSettings: () => void }) {
  const s = updater.state;
  if (s.phase !== "available" && s.phase !== "downloading" && s.phase !== "installing") return null;
  return (
    <div className="banner">
      <span>
        Dint Voice <strong>{s.update.version}</strong> is available.
      </span>
      <span className="spacer" />
      {s.phase === "available" ? (
        <>
          <button className="btn ghost" onClick={onOpenSettings}>
            Details
          </button>
          <button className="btn primary" onClick={updater.install}>
            Install and restart
          </button>
        </>
      ) : (
        <button className="btn ghost" onClick={onOpenSettings}>
          Installing…
        </button>
      )}
    </div>
  );
}

export function UpdateProgress({ downloaded, total }: { downloaded: number; total: number | null }) {
  const mb = (n: number) => (n / 1024 / 1024).toFixed(1);
  const pct = total ? Math.min(100, (downloaded / total) * 100) : null;
  return (
    <div className="progress-wrap">
      <progress max={100} value={pct ?? undefined} />
      <span className="muted small">
        {mb(downloaded)} MB{total ? ` of ${mb(total)} MB` : ""}
      </span>
    </div>
  );
}
