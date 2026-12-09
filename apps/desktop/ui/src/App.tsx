import { useEffect, useState } from "react";
import { OnboardingGate } from "./onboarding/Onboarding";
import { listen } from "@tauri-apps/api/event";
import { api, type AppInfo } from "./api";
import { useUpdater } from "./updates";
import { StatusPill } from "./components/StatusPill";
import { UpdateBanner } from "./components/UpdateBanner";
import { DictationsPage } from "./pages/Dictations";
import { MeetingsPage } from "./pages/Meetings";
import { PluginsPage } from "./pages/Plugins";
import { RecordingsPage } from "./pages/Recordings";
import { VocabularyPage } from "./pages/Vocabulary";
import { ModesPage } from "./pages/Modes";
import { SettingsPage } from "./pages/Settings";
import { followTheme } from "./api/shell";

export type Page = "dictations" | "meetings" | "recordings" | "vocabulary" | "modes" | "plugins" | "settings";

const PAGES: { id: Page; label: string; icon: string }[] = [
  { id: "dictations", label: "Dictations", icon: "M4 6h16M4 12h16M4 18h10" },
  { id: "meetings", label: "Meetings", icon: "M5 5h14v14H5zM5 9h14M9 3v4M15 3v4" },
  { id: "recordings", label: "Recordings", icon: "M3 6h13v12H3zM16 10l5-3v10l-5-3" },
  { id: "vocabulary", label: "Vocabulary", icon: "M5 4h11a3 3 0 0 1 3 3v13H8a3 3 0 0 1-3-3zM5 17a3 3 0 0 1 3-3h11" },
  { id: "modes", label: "Voice modes", icon: "M4 7h10M4 12h16M4 17h7M17 4v6M14 7h6" },
  { id: "plugins", label: "Plugins", icon: "M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM13 13h7v7h-7z" },
  {
    id: "settings",
    label: "Settings",
    icon: "M12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6zM12 2v3M12 19v3M2 12h3M19 12h3M4.9 4.9l2.1 2.1M17 17l2.1 2.1M4.9 19.1 7 17M17 7l2.1-2.1",
  },
];

export function App({ initialPage = "dictations", standalone = false }: { initialPage?: Page; standalone?: boolean }) {
  const [page, setPage] = useState<Page>(initialPage);
  // Item id from a `navigate` request such as `meetings/<id>`.
  const [detail, setDetail] = useState<string | null>(null);
  const [info, setInfo] = useState<AppInfo | null>(null);
  const updater = useUpdater(info);

  // Theme (system/light/dark) as data-theme on <html>, in every window.
  useEffect(() => followTheme(), []);

  // The backend can ask the main window to show a page (tray, deep links).
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let disposed = false;
    listen<string>("navigate", (e) => {
      const [p, id] = e.payload.split("/") as [Page, string | undefined];
      if (PAGES.some((x) => x.id === p)) {
        setPage(p);
        setDetail(id ?? null);
      }
    }).then((u) => (disposed ? u() : (unlisten = u)));
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    api.appInfo().then(setInfo).catch((e) => console.error("app_info failed", e));
  }, []);

  // Standalone settings window: only the settings page, no sidebar.
  if (standalone) {
    return (
      <div className="app standalone">
        <main className="content">
          <UpdateBanner updater={updater} onOpenSettings={() => {}} />
          <SettingsPage info={info} updater={updater} />
        </main>
      </div>
    );
  }

  return (
    <OnboardingGate>
    <div className="app">
      <nav className="sidebar">
        <div className="brand">
          <svg viewBox="0 0 24 24" className="brand-icon" aria-hidden>
            <rect x="9" y="3" width="6" height="11" rx="3" />
            <path d="M5 11a7 7 0 0 0 14 0M12 18v3" fill="none" />
          </svg>
          <span>Dint Voice</span>
        </div>
        <ul>
          {PAGES.map((p) => (
            <li key={p.id}>
              <button className={page === p.id ? "nav active" : "nav"} onClick={() => setPage(p.id)}>
                <svg viewBox="0 0 24 24" aria-hidden>
                  <path d={p.icon} />
                </svg>
                {p.label}
                {p.id === "settings" && updater.state.phase === "available" && <span className="dot" />}
              </button>
            </li>
          ))}
        </ul>
        <div className="sidebar-footer">
          <StatusPill />
          <div className="version">{info ? `v${info.version}` : ""}</div>
        </div>
      </nav>
      <main className="content">
        <UpdateBanner updater={updater} onOpenSettings={() => setPage("settings")} />
        {page === "dictations" && <DictationsPage />}
        {page === "meetings" && <MeetingsPage openId={detail} />}
        {page === "recordings" && <RecordingsPage />}
        {page === "vocabulary" && <VocabularyPage />}
        {page === "modes" && <ModesPage />}
        {page === "plugins" && <PluginsPage />}
        {page === "settings" && <SettingsPage info={info} updater={updater} />}
      </main>
    </div>
    </OnboardingGate>
  );
}
