// Pick the dictation shortcut (preset, typed or recorded) and its hold/toggle
// mode. Lives on the Dictations page, next to the history it fills.
import { useEffect, useState } from "react";
import { api } from "../api";
import { bindingFromKeyEvent } from "../api/shell";
import { SETUP_CHANGED } from "./SpeechModelBanner";
import { errorText } from "../utils";
import type { DictationShortcut } from "./CaptureButtons";

const SHORTCUTS: { value: string; label: string }[] = [
  { value: "right_option", label: "Right Option (⌥)" },
  { value: "right_command", label: "Right Command (⌘)" },
  { value: "fn", label: "Fn / Globe" },
  { value: "ctrl+alt+space", label: "Ctrl + Alt + Space" },
  { value: "f13", label: "F13" },
];

const CUSTOM = "__custom__";

/** Shortcut + mode row; saves, re-registers the shortcut and tells other views. */
export function DictationShortcutSetting({ shortcut }: { shortcut: DictationShortcut | null }) {
  const [error, setError] = useState<string | null>(null);

  const save = async (key: string, value: unknown) => {
    try {
      setError(null);
      await api.setSetting(key, value);
      await api.applyDictationSettings();
    } catch (e) {
      setError(errorText(e));
    } finally {
      window.dispatchEvent(new Event(SETUP_CHANGED));
    }
  };

  if (!shortcut) return null;
  const problem = error ?? shortcut.error;
  return (
    <div className="card dictation-shortcut">
      <div className="setting-row">
        <div>
          <div>Dictation shortcut</div>
          <div className="small muted">
            {shortcut.mode === "hold"
              ? "Hold to talk, release to stop. Works in any app."
              : "Press to start, press again to stop. Works in any app."}
          </div>
          {problem && <div className="small error-text">{problem}</div>}
        </div>
        <div className="btn-row shell-shortcut">
          <ShortcutPicker value={shortcut.binding} onSave={(b) => save("dictation.shortcut", b)} />
          <select
            aria-label="Shortcut mode"
            value={shortcut.mode}
            onChange={(e) => save("dictation.shortcut_mode", e.target.value)}
          >
            <option value="hold">Hold</option>
            <option value="toggle">Toggle</option>
          </select>
        </div>
      </div>
    </div>
  );
}

/**
 * Preset dropdown plus a "Custom…" entry. Custom shows a text field: type a
 * binding (e.g. `ctrl+shift+d`, `right_ctrl`) or click Record and press it.
 * The backend validates the binding and reports errors.
 */
function ShortcutPicker({ value, onSave }: { value: string; onSave: (binding: string) => Promise<void> }) {
  const isPreset = SHORTCUTS.some((s) => s.value === value);
  const [custom, setCustom] = useState(!isPreset);
  const [draft, setDraft] = useState(isPreset ? "" : value);
  const [recording, setRecording] = useState(false);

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

  const onKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (!recording) {
      if (e.key === "Enter") {
        e.preventDefault();
        commit(draft);
      }
      return;
    }
    e.preventDefault();
    if (e.key === "Escape" && !e.ctrlKey && !e.altKey && !e.metaKey && !e.shiftKey) {
      setRecording(false);
      return;
    }
    const b = bindingFromKeyEvent(e);
    if (b) {
      setRecording(false);
      setDraft(b);
      commit(b);
    }
  };

  return (
    <>
      <select
        aria-label="Dictation shortcut"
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
            readOnly={recording}
            placeholder="e.g. ctrl+shift+d"
            aria-label="Custom shortcut"
            spellCheck={false}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={onKeyDown}
            onBlur={() => {
              if (recording) setRecording(false);
              else commit(draft);
            }}
          />
          <button
            className={`btn small ${recording ? "primary" : ""}`}
            onMouseDown={(e) => e.preventDefault()}
            onClick={(e) => {
              setRecording(!recording);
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
