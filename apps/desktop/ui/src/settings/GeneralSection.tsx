import { useEffect, useState } from "react";
import { useAction } from "../hooks";
import {
  applyTheme,
  bindingFromKeyEvent,
  shellApi,
  type OverlayAnchor,
  type ShellSettings,
  type Theme,
} from "../api/shell";
import { Switch } from "../pages/Plugins";
import { onboardingApi } from "../onboarding/api";
import { errorText } from "../utils";

const ANCHORS: { value: OverlayAnchor; label: string }[] = [
  { value: "caret", label: "Next to the text cursor" },
  { value: "cursor", label: "Next to the mouse pointer" },
  { value: "bottom_center", label: "Bottom centre of the screen" },
  { value: "top_center", label: "Top centre of the screen" },
  { value: "top_right", label: "Top right of the screen" },
];

const THEMES: { value: Theme; label: string }[] = [
  { value: "system", label: "Same as system" },
  { value: "light", label: "Light" },
  { value: "dark", label: "Dark" },
];

/** Settings → General: start at login, theme, overlay, tray and quick actions. */
export function GeneralSection() {
  const [s, setS] = useState<ShellSettings | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    shellApi
      .settings()
      .then(setS)
      .catch((e) => setError(errorText(e)));
  }, []);

  const reload = () =>
    shellApi
      .settings()
      .then(setS)
      .catch((e) => setError(errorText(e)));

  const update = async (patch: Partial<ShellSettings>, save: () => Promise<unknown>) => {
    if (!s) return;
    const before = s;
    setS({ ...s, ...patch });
    setError(null);
    try {
      await save();
    } catch (e) {
      setS(before);
      setError(errorText(e));
    }
  };

  return (
    <>
      <h2 className="section-title">General</h2>
      <div className="card shell-general">
        {!s && !error && <div className="muted small">Loading…</div>}
        {s && (
          <>
            <div className="setting-row">
              <div>
                <div>Setup guide</div>
                <div className="small muted">Permissions, languages, speech models and shortcut, step by step.</div>
              </div>
              <button className="btn" onClick={() => void onboardingApi.reset().catch(() => {})}>
                Run setup again
              </button>
            </div>
            <div className="setting-row">
              <div>
                <div>Start at login</div>
                <div className="small muted">
                  {s.autostartSupported
                    ? "Dint Voice starts in the tray when you log in, without opening a window."
                    : "Not available on this system."}
                </div>
              </div>
              <Switch
                checked={s.autostart}
                disabled={!s.autostartSupported}
                label="Start at login"
                onChange={(on) =>
                  update({ autostart: on }, async () => {
                    const now = await shellApi.setAutostart(on);
                    setS((cur) => (cur ? { ...cur, autostart: now } : cur));
                  })
                }
              />
            </div>

            <div className="setting-row">
              <div>
                <div>Appearance</div>
                <div className="small muted">Light, dark or follow the system.</div>
              </div>
              <select
                value={s.theme}
                onChange={(e) => {
                  const theme = e.target.value as Theme;
                  applyTheme(theme);
                  void update({ theme }, () => shellApi.setSetting("ui.theme", theme));
                }}
              >
                {THEMES.map((t) => (
                  <option key={t.value} value={t.value}>
                    {t.label}
                  </option>
                ))}
              </select>
            </div>

            <div className="setting-row">
              <div>
                <div>Recording overlay</div>
                <div className="small muted">
                  A small bar with a level meter while you dictate. It never takes the focus from the app you type in.
                </div>
              </div>
              <Switch
                checked={s.overlayEnabled}
                label="Show recording overlay"
                onChange={(on) => update({ overlayEnabled: on }, () => shellApi.setSetting("overlay.enabled", on))}
              />
            </div>

            <div className="setting-row">
              <div>
                <div>Overlay position</div>
                <div className="small muted">Falls back to the bottom of the screen when the cursor is unknown.</div>
              </div>
              <select
                value={s.overlayAnchor}
                disabled={!s.overlayEnabled}
                onChange={(e) => {
                  const anchor = e.target.value as OverlayAnchor;
                  void update({ overlayAnchor: anchor }, () => shellApi.setSetting("overlay.anchor", anchor));
                }}
              >
                {ANCHORS.map((a) => (
                  <option key={a.value} value={a.value}>
                    {a.label}
                  </option>
                ))}
              </select>
            </div>

            <div className="setting-row">
              <div>
                <div>Keep running in the tray</div>
                <div className="small muted">
                  Closing the window keeps Dint Voice running so the dictation shortcut keeps working. Quit from the
                  tray menu.
                </div>
              </div>
              <Switch
                checked={s.keepRunningInTray}
                label="Keep running in the tray"
                onChange={(on) =>
                  update({ keepRunningInTray: on }, () => shellApi.setSetting("app.keep_running_in_tray", on))
                }
              />
            </div>

            <div className="setting-row">
              <div>
                <div>Quick actions</div>
                <div className="small muted">
                  A small menu at the mouse pointer: start or stop dictation and meetings, paste the last dictation,
                  open history. Use the arrow keys and Enter; Esc closes it.
                  {s.quickShortcut ? ` Shortcut: ${s.quickShortcut}.` : " Also available from the tray icon."}
                </div>
              </div>
              <div className="btn-row">
                <button className="btn small" onClick={() => shellApi.showQuick().catch((e) => setError(errorText(e)))}>
                  Show
                </button>
              </div>
            </div>

            <ShortcutRow
              settingKey="shortcuts.quick"
              title="Quick actions shortcut"
              description="Opens the quick actions anywhere."
              value={s.quickShortcut}
              suggested={s.quickShortcutDefault}
              serverError={s.quickShortcutError}
              onSaved={reload}
            />

            <ShortcutRow
              settingKey="shortcuts.meeting"
              title="Meeting shortcut"
              description="Starts a meeting recording anywhere; press it again to stop."
              value={s.meetingShortcut}
              suggested={s.meetingShortcutDefault}
              serverError={s.meetingShortcutError}
              onSaved={reload}
            />

            <ShortcutRow
              settingKey="shortcuts.system_audio"
              title="System audio shortcut"
              description="Records only what this computer plays (a video, a call you listen to) and transcribes it as a meeting; press it again to stop. During a dictation it discards the dictation and switches to system audio."
              value={s.systemAudioShortcut}
              suggested={s.systemAudioShortcutDefault}
              serverError={s.systemAudioShortcutError}
              onSaved={reload}
            />

            {document.documentElement.dataset.window !== "settings" && (
              <div className="setting-row">
                <div>
                  <div>Settings window</div>
                  <div className="small muted">Open the settings in a separate window.</div>
                </div>
                <button
                  className="btn small"
                  onClick={() => shellApi.openSettingsWindow().catch((e) => setError(errorText(e)))}
                >
                  Open
                </button>
              </div>
            )}
          </>
        )}
        {error && <div className="error small">{error}</div>}
      </div>
    </>
  );
}

/** Record or type a global shortcut (quick actions, meeting). */
function ShortcutRow({
  settingKey,
  title,
  description,
  value,
  suggested,
  serverError,
  onSaved,
}: {
  settingKey: "shortcuts.quick" | "shortcuts.meeting" | "shortcuts.system_audio";
  title: string;
  description: string;
  value: string | null;
  suggested: string;
  serverError: string | null;
  onSaved: () => void;
}) {
  const current = value ?? "";
  const [draft, setDraft] = useState(current);
  const [recording, setRecording] = useState(false);
  const { busy, error, setError, run } = useAction({ onSuccess: () => {}, after: onSaved });

  useEffect(() => setDraft(current), [current]);

  const save = async (value: string) => {
    setError(null);
    const saved = await run(async () => {
      const normalized = await shellApi.validateShortcut(value);
      await shellApi.setSetting(settingKey, normalized);
      setDraft(normalized);
      return true;
    });
    if (!saved) setDraft(current);
  };

  const onKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (!recording) {
      if (e.key === "Enter") {
        e.preventDefault();
        void save(draft);
      }
      return;
    }
    e.preventDefault();
    if (e.key === "Escape" && !e.ctrlKey && !e.altKey && !e.metaKey && !e.shiftKey) {
      setRecording(false);
      setDraft(current);
      return;
    }
    const binding = bindingFromKeyEvent(e);
    if (binding) {
      setRecording(false);
      setDraft(binding);
      void save(binding);
    }
  };

  const shownError = error ?? serverError;
  return (
    <div className="setting-row">
      <div>
        <div>{title}</div>
        <div className="small muted">
          {description} Click Record and press the keys, or type e.g. <code>{suggested}</code>. Leave empty to turn it
          off.
        </div>
        {shownError && <div className="small error-text">{shownError}</div>}
      </div>
      <div className="btn-row shell-shortcut">
        <input
          className={recording ? "shell-shortcut-input recording" : "shell-shortcut-input"}
          value={recording ? "Press the shortcut…" : draft}
          readOnly={recording}
          placeholder="Off"
          aria-label={title}
          spellCheck={false}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={onKeyDown}
          onBlur={() => {
            if (recording) setRecording(false);
            else if (draft !== current) void save(draft);
          }}
        />
        <button
          className="btn small"
          disabled={busy}
          onMouseDown={(e) => e.preventDefault()}
          onClick={(e) => {
            setRecording(true);
            setError(null);
            (e.currentTarget.previousElementSibling as HTMLInputElement | null)?.focus();
          }}
        >
          Record
        </button>
        <button
          className="btn small"
          disabled={busy || draft === suggested}
          onClick={() => void save(suggested)}
        >
          Default
        </button>
      </div>
    </div>
  );
}
