import { useEffect, useRef, useState } from "react";
import type { DictationStatus } from "../api";
import { followTheme, shellApi, subscribe, type OverlayAction, type OverlayButton, type OverlayView } from "../api/shell";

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
    return subscribe<OverlayView>("overlay-view", (v) => {
      setView(v);
      if (v.state === "idle") setLevels(Array(BARS).fill(0));
    });
  }, []);

  // Level meter: ~30 fps max, last 40 values.
  useEffect(
    () =>
      subscribe<DictationStatus>("dictation-status", (s) => {
        if (s.state !== "recording" || s.level == null) return;
        const now = performance.now();
        if (now - lastLevel.current < 33) return;
        lastLevel.current = now;
        const level = Math.max(0, Math.min(1, s.level));
        setLevels((prev) => [...prev.slice(1 - BARS), level]);
      }),
    [],
  );

  const act = (action: OverlayAction) => {
    shellApi.overlayAction(action).catch((e) => console.warn("overlay action failed", e));
  };

  const visible = !!view?.visible;
  const state = view?.state ?? "idle";
  const showMeter = state === "listening" || state === "ghost";
  const buttons = view?.buttons ?? [];
  const balloon = view?.balloon;

  return (
    <div className={`overlay-root ${visible ? "shown" : ""}`}>
      <div className={`overlay-pill state-${state}`} role="status" aria-live="polite">
        <span className={`overlay-icon icon-${view?.icon ?? "none"}`} aria-hidden />
        {showMeter ? (
          <div className="overlay-meter" aria-label="Input level">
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
              <button className="overlay-btn" title="Cancel (Esc)" onClick={() => act("cancel")}>
                ✕
              </button>
            )}
            {buttons
              .filter((b) => b !== "lock")
              .map((b) => (
                <button
                  key={b}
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
        <div className={`overlay-balloon style-${balloon.style}`}>
          {balloon.original && <s className="muted">{balloon.original}</s>} <span>{balloon.text}</span>
          {balloon.buttons.map((b) => (
            <button key={b} className="overlay-btn" onClick={() => act(b)}>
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
