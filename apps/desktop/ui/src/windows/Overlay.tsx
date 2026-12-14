import { useEffect, useRef, useState } from "react";
import { followTheme, shellApi, type OverlayAction, type OverlayButton, type OverlayView } from "../api/shell";
import { useTauriEvent } from "../hooks";

const BARS = 40;

const BUTTON_LABEL: Record<OverlayButton, string> = {
  stop: "Stop",
  lock: "Lock",
  apply: "Apply",
  ignore: "Ignore",
  undo: "Undo",
  pause_meeting: "Pause",
  resume_meeting: "Resume",
  stop_meeting: "Stop",
  fix: "Fix",
  copy: "Copy",
  open_history: "Open",
  system_audio: "System audio",
};

/** Recording overlay: a compact pill with level bars, state, timer and buttons. Never takes focus. */
export function OverlayWindow() {
  const [view, setView] = useState<OverlayView | null>(null);
  const [levels, setLevels] = useState<number[]>(() => Array(BARS).fill(0));
  const lastLevel = useRef(0);

  useEffect(() => followTheme(), []);

  useEffect(() => {
    shellApi
      .overlayView()
      .then(setView)
      .catch(() => {});
  }, []);
  useTauriEvent("overlay-view", (v) => {
    setView(v);
    if (v.state === "idle") setLevels(Array(BARS).fill(0));
  });

  // Level meter: ~30 fps max, last 40 values.
  useTauriEvent("dictation-status", (s) => {
    if (s.state !== "recording" || s.level == null) return;
    const now = performance.now();
    if (now - lastLevel.current < 33) return;
    lastLevel.current = now;
    const level = Math.max(0, Math.min(1, s.level));
    setLevels((prev) => [...prev.slice(1 - BARS), level]);
  });

  const act = (action: OverlayAction) => {
    shellApi.overlayAction(action).catch((e) => console.warn("overlay action failed", e));
  };

  const visible = !!view?.visible;
  const state = view?.state ?? "idle";
  const showMeter = state === "listening" || state === "ghost";
  const buttons = view?.buttons ?? [];
  const balloon = view?.balloon;

  return (
    <div className={`overlay-root ${visible ? "shown" : ""} ${balloon ? "has-balloon" : ""}`}>
      <div className={`overlay-pill state-${state}`} role="status" aria-live="polite">
        <span className={`overlay-icon icon-${view?.icon ?? "none"}`} aria-hidden />
        {showMeter ? (
          <div className="overlay-meter" role="img" aria-label="Input level">
            {levels.map((l, i) => (
              <span key={i} style={{ transform: `scaleY(${Math.max(0.08, l)})` }} />
            ))}
          </div>
        ) : (
          <span className="overlay-text">{view?.text || stateText(state)}</span>
        )}
        {showMeter && view?.text && <span className="overlay-text small">{view.text}</span>}
        {view?.timer && state !== "meeting" && <span className="overlay-timer">{view.timer}</span>}
        {buttons.length > 0 && (
          <div className="overlay-buttons">
            {state === "listening" && (
              <button
                type="button"
                className="overlay-btn icon"
                title="Cancel (Esc)"
                aria-label="Cancel"
                onClick={() => act("cancel")}
              >
                <svg viewBox="0 0 16 16" aria-hidden focusable="false">
                  <path d="M4.5 4.5l7 7M11.5 4.5l-7 7" />
                </svg>
              </button>
            )}
            {buttons.includes("system_audio") && (
              <button
                type="button"
                className="overlay-btn icon"
                title="Record system audio instead"
                aria-label="Record system audio instead"
                onClick={() => act("system_audio")}
              >
                <svg viewBox="0 0 16 16" aria-hidden focusable="false">
                  <path d="M2.5 6h2.5l3.5-3v10l-3.5-3h-2.5z" />
                  <path d="M11 5.5a3.5 3.5 0 0 1 0 5M12.8 3.6a6 6 0 0 1 0 8.8" />
                </svg>
              </button>
            )}
            {buttons
              .filter((b) => b !== "lock" && b !== "system_audio")
              .map((b) => (
                <button
                  key={b}
                  type="button"
                  className={`overlay-btn ${b === "stop" || b === "stop_meeting" ? "stop" : ""}`}
                  onClick={() => act(b)}
                  title={BUTTON_LABEL[b]}
                >
                  {b === "stop" || b === "stop_meeting" ? <span className="stop-square" aria-hidden /> : null}
                  <span className={b === "stop" || b === "stop_meeting" ? "sr-only" : ""}>{BUTTON_LABEL[b]}</span>
                </button>
              ))}
          </div>
        )}
      </div>
      {balloon && (
        <div className={`overlay-balloon style-${balloon.style}`} role="status" aria-live="polite">
          {balloon.original && <s className="overlay-balloon-original">{balloon.original}</s>}
          <span className="overlay-balloon-text selectable" title={balloon.text}>
            {balloon.text}
          </span>
          {balloon.buttons.map((b) => (
            <button key={b} type="button" className="overlay-btn" onClick={() => act(b)}>
              {BUTTON_LABEL[b]}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

function stateText(state: string): string {
  switch (state) {
    case "listening":
      return "Listening…";
    case "processing":
      return "Processing…";
    case "meeting":
      return "Meeting";
    case "error":
      return "Something went wrong";
    default:
      return "";
  }
}
