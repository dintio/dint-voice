import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, errorText, type DictationSetup, type DownloadProgress } from "../api";
import { LANGUAGE_NAMES, LANGUAGES, modeName, modesApi, type ModesState } from "../api/ai";
import { Switch } from "../pages/Plugins";
import { UpdateProgress } from "./UpdateBanner";

const SHORTCUTS: { value: string; label: string }[] = [
  { value: "right_option", label: "Right Option (⌥)" },
  { value: "right_command", label: "Right Command (⌘)" },
  { value: "fn", label: "Fn / Globe" },
  { value: "ctrl+alt+space", label: "Ctrl + Alt + Space" },
  { value: "f13", label: "F13" },
];

const gb = (n: number) => `${(n / 1e9).toFixed(2)} GB`;

/** Settings → Dictation: permission, speech model, shortcut, live typing. */
export function DictationSettings() {
  const [setup, setSetup] = useState<DictationSetup | null>(null);
  const [progress, setProgress] = useState<DownloadProgress | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [modes, setModes] = useState<ModesState | null>(null);
  const [languages, setLanguages] = useState<string[]>([]);

  useEffect(() => {
    modesApi.list().then(setModes).catch(() => {});
    api
      .getSettings(["dictation.languages"])
      .then((s) => setLanguages(Array.isArray(s["dictation.languages"]) ? (s["dictation.languages"] as string[]) : []))
      .catch(() => {});
  }, []);

  const reload = useCallback(() => {
    api.dictationSetup().then(setSetup).catch((e) => setError(errorText(e)));
  }, []);
  useEffect(reload, [reload]);

  // Re-check permission when the window regains focus (user returns from System Settings).
  useEffect(() => {
    window.addEventListener("focus", reload);
    return () => window.removeEventListener("focus", reload);
  }, [reload]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let disposed = false;
    listen<DownloadProgress>("model-download", (e) => {
      if (e.payload.done) {
        setProgress(null);
        if (e.payload.error) setError(`Download failed: ${e.payload.error}`);
        reload();
      } else {
        setProgress(e.payload);
      }
    }).then((u) => (disposed ? u() : (unlisten = u)));
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [reload]);

  const save = async (key: string, value: unknown) => {
    try {
      setError(null);
      await api.setSetting(key, value);
      setSetup(await api.applyDictationSettings());
    } catch (e) {
      setError(errorText(e));
    }
  };

  const download = async (model: string) => {
    try {
      setError(null);
      setProgress({ model, downloaded: 0, total: null, done: false, error: null });
      await api.downloadModel(model);
    } catch (e) {
      setProgress(null);
      setError(errorText(e));
    }
  };

  if (!setup) return <div className="muted">{error ?? "Loading…"}</div>;
  const current = setup.models.find((m) => m.id === setup.model);
  const shortcuts = SHORTCUTS.some((s) => s.value === setup.shortcut)
    ? SHORTCUTS
    : [...SHORTCUTS, { value: setup.shortcut, label: setup.shortcut }];

  return (
    <div className="updates">
      {!setup.accessibility && (
        <div className="setting-row">
          <div>
            <div>Accessibility permission needed</div>
            <div className="small muted">
              Dint Voice needs it to listen for the shortcut and to type into other apps. Enable Dint Voice in System
              Settings → Privacy & Security → Accessibility, then restart the app.
            </div>
          </div>
          <button className="btn primary" onClick={() => api.requestAccessibility().then(reload)}>
            Grant access
          </button>
        </div>
      )}

      <div className="setting-row">
        <div>
          <div>Speech model</div>
          <div className="small muted">
            {current
              ? `${current.streaming ? "Live" : "After release"} · ${gb(current.sizeBytes)} · ${
                  current.installed ? "downloaded" : "not downloaded"
                }`
              : "Unknown model"}
          </div>
        </div>
        <div className="btn-row">
          <select value={setup.model} onChange={(e) => save("dictation.model", e.target.value)}>
            {setup.models.map((m) => (
              <option key={m.id} value={m.id}>
                {m.name}
                {m.default ? " (recommended)" : ""}
                {m.installed ? " ✓" : ""}
              </option>
            ))}
          </select>
          {current && !current.installed && !progress && (
            <button className="btn primary" onClick={() => download(current.id)}>
              Download
            </button>
          )}
          {progress && (
            <button className="btn ghost" onClick={() => api.cancelDownload()}>
              Cancel
            </button>
          )}
        </div>
      </div>
      {progress && <UpdateProgress downloaded={progress.downloaded} total={progress.total} />}

      <div className="setting-row">
        <div>
          <div>Shortcut</div>
          <div className="small muted">
            {setup.shortcutMode === "hold" ? "Hold to talk, release to stop." : "Press to start, press again to stop."}
          </div>
          {setup.shortcutError && <div className="small error-text">{setup.shortcutError}</div>}
        </div>
        <div className="btn-row">
          <select value={setup.shortcut} onChange={(e) => save("dictation.shortcut", e.target.value)}>
            {shortcuts.map((s) => (
              <option key={s.value} value={s.value}>
                {s.label}
              </option>
            ))}
          </select>
          <select value={setup.shortcutMode} onChange={(e) => save("dictation.shortcut_mode", e.target.value)}>
            <option value="hold">Hold</option>
            <option value="toggle">Toggle</option>
          </select>
        </div>
      </div>

      <div className="setting-row">
        <div>
          <div>Language</div>
          <div className="small muted">Automatic detects the language per dictation. Voice modes can fix a language.</div>
        </div>
        <select
          value={languages[0] ?? "auto"}
          onChange={(e) => {
            const next = e.target.value === "auto" ? [] : [e.target.value];
            setLanguages(next);
            save("dictation.languages", next);
          }}
        >
          {LANGUAGES.map((l) => (
            <option key={l} value={l}>
              {LANGUAGE_NAMES[l]}
            </option>
          ))}
        </select>
      </div>

      {modes && (
        <div className="setting-row">
          <div>
            <div>Default voice mode</div>
            <div className="small muted">Used when no app rule matches. Manage modes on the Voice modes page.</div>
          </div>
          <select
            value={modes.defaultMode}
            onChange={(e) =>
              modesApi
                .setDefault(e.target.value)
                .then(setModes)
                .catch((err) => setError(errorText(err)))
            }
          >
            {modes.modes.map((m) => (
              <option key={m.id} value={m.id}>
                {modeName(m)}
              </option>
            ))}
          </select>
        </div>
      )}

      <div className="setting-row">
        <div>
          <div>Live typing</div>
          <div className="small muted">
            Type text while you speak. Off: the text is inserted after you stop, with the full text cleanup.
          </div>
        </div>
        <Switch checked={setup.live} label="Live typing" onChange={(on) => save("dictation.live", on)} />
      </div>

      {error && <div className="small error-text">{error}</div>}
    </div>
  );
}
