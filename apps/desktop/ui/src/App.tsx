import { useEffect, useState } from "react";
import { OnboardingGate } from "./onboarding/Onboarding";
import { api, type AppInfo } from "./api";
import { useUpdater } from "./updates";
import { StatusPill } from "./components/StatusPill";
import { UpdateBanner } from "./components/UpdateBanner";
import { SpeechModelBanner } from "./components/SpeechModelBanner";
import { DictationsPage } from "./pages/Dictations";
import { MeetingsPage } from "./pages/Meetings";
import { PluginsPage } from "./pages/Plugins";
import { RecordingsPage } from "./pages/Recordings";
import { VocabularyPage } from "./pages/Vocabulary";
import { ModesPage } from "./pages/Modes";
import { ModelsPage } from "./pages/Models";
import { SettingsPage } from "./pages/Settings";
import { followTheme } from "./api/shell";
import { useTauriEvent } from "./hooks";
import { Brand } from "./components/Brand";
import { Icon } from "./components/Icon";
import "./styles/brand.css";

export type Page = "dictations" | "meetings" | "recordings" | "vocabulary" | "modes" | "models" | "plugins" | "settings";

type NavItem = { id: Page; label: string };

// Sidebar groups: daily capture first, then customisation; settings sits in the footer.
const NAV_GROUPS: { id: string; label: string; items: NavItem[] }[] = [
  {
    id: "capture",
    label: "Capture",
    items: [
      { id: "dictations", label: "Dictations" },
      { id: "meetings", label: "Meetings" },
      { id: "recordings", label: "Recordings" },
    ],
  },
  {
    id: "customize",
    label: "Customize",
    items: [
      { id: "vocabulary", label: "Vocabulary" },
      { id: "modes", label: "Voice modes" },
      { id: "models", label: "Models" },
      { id: "plugins", label: "Plugins" },
    ],
  },
];
const SETTINGS_ITEM: NavItem = { id: "settings", label: "Settings" };
const PAGES: NavItem[] = [...NAV_GROUPS.flatMap((g) => g.items), SETTINGS_ITEM];

export function App({ initialPage = "dictations", standalone = false }: { initialPage?: Page; standalone?: boolean }) {
  const [page, setPage] = useState<Page>(initialPage);
  // Item id from a `navigate` request such as `meetings/<id>`.
  const [detail, setDetail] = useState<string | null>(null);
  const [info, setInfo] = useState<AppInfo | null>(null);
  const updater = useUpdater(info);

  // Theme (system/light/dark) as data-theme on <html>, in every window.
  useEffect(() => followTheme(), []);

  // The backend can ask the main window to show a page (tray, deep links).
  useTauriEvent("navigate", (target) => {
    const [p, id] = target.split("/") as [Page, string | undefined];
    if (PAGES.some((x) => x.id === p)) {
      setPage(p);
      setDetail(id ?? null);
    }
  });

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
      <nav className="sidebar" aria-label="Main">
        <div className="brand brand-lockup">
          <Brand variant="logo" size={22} title={null} className="brand-lockup-logo" />
          <span className="brand-lockup-product" aria-hidden>
            Voice
          </span>
          <span className="sr-only">Dint Voice</span>
        </div>
        <div className="nav-groups">
          {NAV_GROUPS.map((g) => (
            <div key={g.id} className="nav-group">
              <div className="nav-group-label" id={`nav-group-${g.id}`}>
                {g.label}
              </div>
              <ul aria-labelledby={`nav-group-${g.id}`}>
                {g.items.map((p) => (
                  <li key={p.id}>
                    <NavButton item={p} active={page === p.id} onSelect={setPage} />
                  </li>
                ))}
              </ul>
            </div>
          ))}
        </div>
        <div className="sidebar-footer">
          <ul className="nav-footer-list">
            <li>
              <NavButton
                item={SETTINGS_ITEM}
                active={page === "settings"}
                onSelect={setPage}
                badge={updater.state.phase === "available" ? "Update available" : undefined}
              />
            </li>
          </ul>
          <StatusPill />
          <div className="version">{info ? `v${info.version}` : ""}</div>
        </div>
      </nav>
      <main className="content">
        <UpdateBanner updater={updater} onOpenSettings={() => setPage("settings")} />
        <SpeechModelBanner onOpenSettings={() => setPage("settings")} />
        {page === "dictations" && <DictationsPage />}
        {page === "meetings" && <MeetingsPage openId={detail} />}
        {page === "recordings" && <RecordingsPage />}
        {page === "vocabulary" && <VocabularyPage />}
        {page === "modes" && <ModesPage />}
        {page === "models" && <ModelsPage />}
        {page === "plugins" && <PluginsPage />}
        {page === "settings" && <SettingsPage info={info} updater={updater} />}
      </main>
    </div>
    </OnboardingGate>
  );
}

function NavButton({
  item,
  active,
  onSelect,
  badge,
}: {
  item: NavItem;
  active: boolean;
  onSelect: (p: Page) => void;
  /** Accessible text for the attention dot; the dot is shown when set. */
  badge?: string;
}) {
  return (
    <button
      type="button"
      className={active ? "nav active" : "nav"}
      aria-current={active ? "page" : undefined}
      onClick={() => onSelect(item.id)}
    >
      <Icon name={item.id} />
      {item.label}
      {badge && (
        <span className="dot">
          <span className="sr-only">{badge}</span>
        </span>
      )}
    </button>
  );
}
