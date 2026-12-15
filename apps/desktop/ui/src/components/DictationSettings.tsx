import { useCallback, useEffect, useState } from "react";
import { api, type DictationSetup } from "../api";
import { useModelDownload } from "../hooks";
import { LANGUAGE_NAMES, LANGUAGES, modeName, modesApi, type ModesState } from "../api/ai";
import { Switch } from "../pages/Plugins";
import { UpdateProgress } from "./UpdateBanner";
import { SETUP_CHANGED } from "./SpeechModelBanner";
import { errorText } from "../utils";
import { ShortcutKeys } from "./CaptureButtons";

const gb = (n: number) => `${(n / 1e9).toFixed(2)} GB`;

/** Settings → Dictation: permission, speech model, language, live typing. */
export function DictationSettings() {
  const [setup, setSetup] = useState<DictationSetup | null>(null);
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

  // Re-check permission when the window regains focus (user returns from System Settings),
  // and the model when the speech-model banner picked one.
  useEffect(() => {
    window.addEventListener("focus", reload);
    window.addEventListener(SETUP_CHANGED, reload);
    return () => {
      window.removeEventListener("focus", reload);
      window.removeEventListener(SETUP_CHANGED, reload);
    };
  }, [reload]);

  const { progress, start } = useModelDownload({
    onDone: (p) => {
      if (p.error) setError(`Download failed: ${p.error}`);
      reload();
    },
  });

  const save = async (key: string, value: unknown) => {
    try {
      setError(null);
      await api.setSetting(key, value);
      setSetup(await api.applyDictationSettings());
      window.dispatchEvent(new Event(SETUP_CHANGED));
    } catch (e) {
      setError(errorText(e));
    }
  };

  const download = async (model: string) => {
    setError(null);
    const failed = await start(model);
    if (failed) setError(failed);
  };

  if (!setup) return <div className="muted">{error ?? "Loading…"}</div>;
  const current = setup.models.find((m) => m.id === setup.model);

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
          <div className="small muted">Change the dictation shortcut on the Dictations page.</div>
          {setup.shortcutError && <div className="small error-text">{setup.shortcutError}</div>}
        </div>
        <ShortcutKeys binding={setup.shortcut} />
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
