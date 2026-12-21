// Pick the dictation shortcut (preset or recorded) and its hold/toggle
// mode. Lives on the Dictations page, next to the history it fills.
import { useEffect, useRef, useState } from "react";
import { api } from "../api";
import { bindingFromKeyEvent, isModifierCode, modifierOnlyBinding } from "../api/shell";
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
