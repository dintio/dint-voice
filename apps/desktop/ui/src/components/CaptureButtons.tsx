// Start buttons for the Capture pages (Dictations, Meetings, Recordings) that
// also show the global shortcut doing the same thing.
import { useCallback, useEffect, useState } from "react";
import { api, type DictationStatus } from "../api";
import { shellApi, type ShellSettings } from "../api/shell";
import { useTauriEvent } from "../hooks";
import { IS_MAC, shortcutKeys } from "../shortcuts";
import { errorText } from "../utils";

/** Key caps for a shortcut binding; renders nothing when the shortcut is off. */
export function ShortcutKeys({ binding, mac = IS_MAC }: { binding: string | null | undefined; mac?: boolean }) {
  const keys = shortcutKeys(binding, mac);
  if (keys.length === 0) return null;
  return (
    <span className="shortcut-keys" aria-label={`Shortcut ${keys.join(" ")}`}>
      {keys.map((k, i) => (
        <kbd key={i}>{k}</kbd>
      ))}
    </span>
  );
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

/** Dictation shortcut and mode (Settings → Dictation); null until loaded. */
export function useDictationShortcut(): { binding: string; mode: "hold" | "toggle" } | null {
  const [s, setS] = useState<{ binding: string; mode: "hold" | "toggle" } | null>(null);
  const load = useCallback(() => {
    api
      .dictationSetup()
      .then((d) => setS({ binding: d.shortcut, mode: d.shortcutMode }))
      .catch(() => {});
  }, []);
  useOnFocus(load);
  return s;
}

/**
 * Start / stop a dictation from the main window. Dictations started here are
 * not typed into Dint Voice itself; they land in the history (Dictations page).
 */
export function DictationButton() {
  const [status, setStatus] = useState<DictationStatus>({ state: "idle" });
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const shortcut = useDictationShortcut();

  useEffect(() => {
    api.dictationStatus().then(setStatus).catch(() => {});
  }, []);
  useTauriEvent("dictation-status", setStatus);

  const recording = status.state === "recording";
  const transcribing = status.state === "transcribing";

  const click = async () => {
    setBusy(true);
    setError(null);
    try {
      if (recording) await api.stopDictation();
      else await api.startDictation();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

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
        onClick={click}
      >
        {recording && <span className="rec-dot" aria-hidden />}
        {transcribing ? "Transcribing…" : recording ? "Stop dictation" : "Start dictation"}
        {!recording && !transcribing && <ShortcutKeys binding={shortcut?.binding} />}
      </button>
      {error && <span className="small error-text">{error}</span>}
    </span>
  );
}
