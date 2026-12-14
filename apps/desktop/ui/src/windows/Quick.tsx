import { useCallback, useEffect, useRef, useState } from "react";
import { followTheme, shellApi, type QuickAction, type QuickState } from "../api/shell";
import { errorText } from "../utils";
import { useTauriEvent } from "../hooks";
import { Brand } from "../components/Brand";
// The quick popup renders without App, so it imports the brand styles itself.
import "../styles/brand.css";

interface Item {
  action: QuickAction;
  label: string;
  hint?: string;
  disabled?: boolean;
}

/** Quick-action popup: shown at the cursor, keyboard-driven, hides on blur/Escape. */
export function QuickWindow() {
  const [state, setState] = useState<QuickState | null>(null);
  const [active, setActive] = useState(0);
  const [message, setMessage] = useState<string | null>(null);
  const listRef = useRef<HTMLUListElement>(null);

  const reload = useCallback(() => {
    shellApi
      .quickState()
      .then(setState)
      .catch(() => {});
    setMessage(null);
    setActive(0);
  }, []);

  useEffect(() => followTheme(), []);
  useEffect(() => {
    reload();
    window.addEventListener("focus", reload);
    return () => window.removeEventListener("focus", reload);
  }, [reload]);
  useTauriEvent("quick-shown", reload);
  useTauriEvent("dictation-status", () => {
    shellApi
      .quickState()
      .then(setState)
      .catch(() => {});
  });

  const items: Item[] = [
    { action: "toggle_dictation", label: state?.dictating ? "Stop dictation" : "Start dictation" },
    {
      action: "toggle_meeting",
      label: state?.meeting && !state.systemAudio ? "Stop meeting" : "Start meeting",
      disabled: state ? state.systemAudio : false,
    },
    {
      action: "toggle_system_audio",
      label: state?.systemAudio ? "Stop system audio" : "Record system audio",
      hint: state?.dictating ? "Ends this dictation first" : "Only what this computer plays, transcribed",
      disabled: state ? state.meeting && !state.systemAudio : false,
    },
    {
      action: "paste_last",
      label: "Paste last dictation",
      hint: "Copies it if it cannot be typed",
      disabled: state ? !state.hasLastDictation : false,
    },
    { action: "history", label: "Open history" },
    { action: "settings", label: "Settings" },
  ];

  const run = async (item: Item) => {
    if (item.disabled) return;
    try {
      const result = await shellApi.quickAction(item.action);
      if (result === "copied") setMessage("Copied to the clipboard");
    } catch (e) {
      setMessage(errorText(e));
      // The popup may already be hidden; show it again so the error is seen.
      shellApi.showQuick().catch(() => {});
    }
  };

  const onKey = (e: React.KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      shellApi.hideQuick().catch(() => {});
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      setActive((i) => (i + 1) % items.length);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setActive((i) => (i - 1 + items.length) % items.length);
    } else if (e.key === "Enter") {
      e.preventDefault();
      void run(items[active]);
    }
  };

  useEffect(() => {
    listRef.current?.focus();
  }, [state]);

  const status = state?.dictating ? "listening" : state?.meeting ? "meeting" : "ready";

  return (
    <div className="quick" onKeyDown={onKey}>
      <div className="quick-head">
        <span className="quick-brand">
          <Brand size={18} title={null} className="quick-logo" />
          Dint Voice
        </span>
        <span className={`quick-status status-${status}`} role="status">
          <span className="quick-status-dot" aria-hidden />
          {state?.dictating
            ? "Listening…"
            : state?.systemAudio
              ? "Recording system audio"
              : state?.meeting
                ? "Meeting is recording"
                : "Ready"}
        </span>
      </div>
      <ul
        className="quick-list"
        role="menu"
        aria-label="Quick actions"
        tabIndex={0}
        ref={listRef}
        aria-activedescendant={`quick-${active}`}
      >
        {items.map((item, i) => (
          <li
            key={item.action}
            id={`quick-${i}`}
            role="menuitem"
            aria-disabled={item.disabled}
            className={`quick-item ${i === active ? "active" : ""} ${item.disabled ? "disabled" : ""}`}
            onMouseEnter={() => setActive(i)}
            onClick={() => void run(item)}
          >
            <span className="quick-label">{item.label}</span>
            {item.hint && <span className="quick-hint">{item.hint}</span>}
          </li>
        ))}
      </ul>
      {message && (
        <div className="quick-message" role="alert">
          {message}
        </div>
      )}
      <div className="quick-footer">
        <span>
          <kbd>↑</kbd>
          <kbd>↓</kbd> move
        </span>
        <span>
          <kbd>↵</kbd> choose
        </span>
        <span>
          <kbd>esc</kbd> close
        </span>
      </div>
    </div>
  );
}
