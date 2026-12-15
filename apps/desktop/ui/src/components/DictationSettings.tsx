import { useCallback, useEffect, useRef, useState } from "react";
import { api, type DictationSetup } from "../api";
import { bindingFromKeyEvent, isModifierCode, modifierOnlyBinding } from "../api/shell";
import { useModelDownload } from "../hooks";
import { LANGUAGE_NAMES, LANGUAGES, modeName, modesApi, type ModesState } from "../api/ai";
import { Switch } from "../pages/Plugins";
import { UpdateProgress } from "./UpdateBanner";
import { SETUP_CHANGED } from "./SpeechModelBanner";
import { errorText } from "../utils";

const SHORTCUTS: { value: string; label: string }[] = [
  { value: "right_option", label: "Right Option (⌥)" },
  { value: "right_command", label: "Right Command (⌘)" },
  { value: "fn", label: "Fn / Globe" },
  { value: "ctrl+alt+space", label: "Ctrl + Alt + Space" },
  { value: "f13", label: "F13" },
];

const CUSTOM = "__custom__";

const gb = (n: number) => `${(n / 1e9).toFixed(2)} GB`;

/** Settings → Dictation: permission, speech model, shortcut, live typing. */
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
          <div className="small muted">
            {setup.shortcutMode === "hold" ? "Hold to talk, release to stop." : "Press to start, press again to stop."}
          </div>
          {setup.shortcutError && <div className="small error-text">{setup.shortcutError}</div>}
        </div>
        <div className="btn-row shell-shortcut">
          <ShortcutPicker value={setup.shortcut} onSave={(b) => save("dictation.shortcut", b)} />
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

/**
 * Preset dropdown plus a "Custom…" entry. Custom shows a read-only field that
 * records the shortcut: click it (or Record) and press the keys. A key with
 * modifiers (e.g. ctrl+shift+d) is saved on key down; modifiers pressed and
 * released alone (e.g. Right Ctrl) are saved as a modifier-only shortcut.
 * Typing text into the field is not possible. The backend validates the binding.
 */
function ShortcutPicker({ value, onSave }: { value: string; onSave: (binding: string) => Promise<void> }) {
  const isPreset = SHORTCUTS.some((s) => s.value === value);
  const [custom, setCustom] = useState(!isPreset);
  const [draft, setDraft] = useState(isPreset ? "" : value);
  const [recording, setRecording] = useState(false);
  // Physical modifier keys held during this recording (for modifier-only shortcuts).
  const held = useRef(new Set<string>());
  const pressed = useRef(new Set<string>());

  const startRecording = () => {
    held.current.clear();
    pressed.current.clear();
    setRecording(true);
  };

  // Follow the saved value (e.g. after a save or a rejected binding).
  useEffect(() => {
    if (!SHORTCUTS.some((s) => s.value === value)) {
      setCustom(true);
      setDraft(value);
    }
  }, [value]);

  const commit = (binding: string) => {
    const b = binding.trim();
    if (!b || b === value) return;
    void onSave(b);
  };

  const record = (b: string) => {
    setRecording(false);
    setDraft(b);
    commit(b);
  };

  const onKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (!recording) {
      // Keep Tab for focus navigation; Enter/Space start recording; nothing else types.
      if (e.key === "Tab") return;
      e.preventDefault();
      if (e.key === "Enter" || e.key === " ") startRecording();
      return;
    }
    e.preventDefault();
    if (e.key === "Escape" && !e.ctrlKey && !e.altKey && !e.metaKey && !e.shiftKey) {
      setRecording(false);
      return;
    }
    if (isModifierCode(e.code)) {
      held.current.add(e.code);
      pressed.current.add(e.code);
      return;
    }
    const b = bindingFromKeyEvent(e);
    if (b) record(b);
  };

  const onKeyUp = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (!recording || !isModifierCode(e.code)) return;
    e.preventDefault();
    held.current.delete(e.code);
    // All modifiers released without another key: a modifier-only shortcut.
    if (held.current.size === 0) {
      const b = modifierOnlyBinding(pressed.current);
      pressed.current.clear();
      if (b) record(b);
    }
  };

  return (
    <>
      <select
        aria-label="Shortcut"
        value={custom ? CUSTOM : value}
        onChange={(e) => {
          setRecording(false);
          if (e.target.value === CUSTOM) {
            setCustom(true);
            setDraft(isPreset ? "" : value);
            return;
          }
          setCustom(false);
          void onSave(e.target.value);
        }}
      >
        {SHORTCUTS.map((s) => (
          <option key={s.value} value={s.value}>
            {s.label}
          </option>
        ))}
        <option value={CUSTOM}>Custom…</option>
      </select>
      {custom && (
        <>
          <input
            className={recording ? "shell-shortcut-input recording" : "shell-shortcut-input"}
            value={recording ? "Press the shortcut…" : draft}
            readOnly
            placeholder="Click to record"
            aria-label="Custom shortcut"
            title="Click and press the shortcut"
            spellCheck={false}
            onClick={() => !recording && startRecording()}
            onKeyDown={onKeyDown}
            onKeyUp={onKeyUp}
            onBlur={() => setRecording(false)}
          />
          <button
            className={`btn small ${recording ? "primary" : ""}`}
            onMouseDown={(e) => e.preventDefault()}
            onClick={(e) => {
              if (recording) setRecording(false);
              else startRecording();
              (e.currentTarget.previousElementSibling as HTMLInputElement | null)?.focus();
            }}
          >
            {recording ? "Recording…" : "Record"}
          </button>
        </>
      )}
    </>
  );
}
