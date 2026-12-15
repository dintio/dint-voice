// Start buttons for the Capture pages (Dictations, Meetings, Recordings) that
// also show the global shortcut doing the same thing.
import { useCallback, useEffect, useState } from "react";
import { api, type DictationStatus } from "../api";
import { shellApi, type ShellSettings } from "../api/shell";
import { useTauriEvent } from "../hooks";
import { IS_MAC, shortcutKeys } from "../shortcuts";
import { errorText } from "../utils";
import { SETUP_CHANGED } from "./SpeechModelBanner";

/**
 * Key caps for a shortcut binding; renders nothing when the shortcut is off.
 * Hidden from screen readers: put `shortcutAria(binding)` on the button instead.
 */
export function ShortcutKeys({ binding, mac = IS_MAC }: { binding: string | null | undefined; mac?: boolean }) {
  const keys = shortcutKeys(binding, mac);
  if (keys.length === 0) return null;
  return (
    <span className="shortcut-keys" aria-hidden="true">
      {keys.map((k, i) => (
        <kbd key={i}>{k}</kbd>
      ))}
    </span>
  );
}

/** `aria-keyshortcuts` value for a binding (undefined when off), e.g. "Control+Alt+Space". */
export function shortcutAria(binding: string | null | undefined): string | undefined {
  const keys = shortcutKeys(binding, false);
  if (keys.length === 0) return undefined;
  const names: Record<string, string> = { Ctrl: "Control", Win: "Meta", Esc: "Escape", "⌫": "Backspace", Del: "Delete" };
  return keys.map((k) => names[k] ?? k.replace(/^(Left|Right) /, "")).join("+");
}

/** Re-run `load` when the window regains focus (settings may have changed elsewhere). */
function useOnFocus(load: () => void) {
  useEffect(() => {
    load();
    window.addEventListener("focus", load);
    return () => window.removeEventListener("focus", load);
  }, [load]);
}

/** Global shortcuts from Settings → General (meeting, system audio); null until loaded. */
export function useShellShortcuts(): Pick<ShellSettings, "meetingShortcut" | "systemAudioShortcut"> | null {
  const [s, setS] = useState<ShellSettings | null>(null);
  const load = useCallback(() => {
    shellApi.settings().then(setS).catch(() => {});
  }, []);
  useOnFocus(load);
  return s;
}

/** Dictation shortcut, mode and why it could not be registered (null when it works). */
export type DictationShortcut = { binding: string; mode: "hold" | "toggle"; error?: string | null };

/** Dictation shortcut (set on the Dictations page); null until loaded. Follows changes. */
export function useDictationShortcut(): DictationShortcut | null {
  const [s, setS] = useState<DictationShortcut | null>(null);
  const load = useCallback(() => {
    api
      .dictationSetup()
      .then((d) => setS({ binding: d.shortcut, mode: d.shortcutMode, error: d.shortcutError }))
      .catch(() => {});
  }, []);
  useOnFocus(load);
  useEffect(() => {
    window.addEventListener(SETUP_CHANGED, load);
    return () => window.removeEventListener(SETUP_CHANGED, load);
  }, [load]);
  return s;
}

/**
 * Start / stop a dictation from the main window. Dictations started here are
 * saved to the history without typing (`start_dictation` with `historyOnly`).
 */
export function DictationButton({
  shortcut,
  mac = IS_MAC,
}: {
  shortcut: DictationShortcut | null;
  mac?: boolean;
}) {
  const [status, setStatus] = useState<DictationStatus>({ state: "idle" });
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    api.dictationStatus().then(setStatus).catch(() => {});
  }, []);
  useTauriEvent("dictation-status", (s) => {
    setStatus(s);
    // A new dictation (from the shortcut too) makes an old start error stale.
    if (s.state === "recording") setError(null);
  });

  const recording = status.state === "recording";
  const transcribing = status.state === "transcribing";

  const click = async () => {
    setBusy(true);
    setError(null);
    try {
      if (recording) await api.stopDictation();
      else await api.startDictation(true);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  // Hold mode: "hold to talk" does not describe stopping, so only show it on Start.
  const showKeys = !transcribing && (!recording || shortcut?.mode === "toggle");
  const hint = shortcut
    ? shortcut.mode === "hold"
      ? "Or hold the dictation shortcut anywhere"
      : "Or press the dictation shortcut anywhere"
    : undefined;

  return (
    <span className="capture-start">
      <button
        className={`btn ${recording ? "" : "primary"}`}
        disabled={busy || transcribing}
        title={hint}
        aria-keyshortcuts={showKeys ? shortcutAria(shortcut?.binding) : undefined}
        onClick={click}
      >
        {recording && <span className="rec-dot" aria-hidden />}
        {transcribing ? "Transcribing…" : recording ? "Stop dictation" : "Start dictation"}
        {showKeys && <ShortcutKeys binding={shortcut?.binding} mac={mac} />}
      </button>
      {error && <span className="small error-text">{error}</span>}
    </span>
  );
}
