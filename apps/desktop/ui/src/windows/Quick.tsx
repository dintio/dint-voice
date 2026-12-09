import { useCallback, useEffect, useRef, useState } from "react";
import { errorText } from "../api";
import { followTheme, shellApi, subscribe, type QuickAction, type QuickState } from "../api/shell";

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
    const offShown = subscribe<unknown>("quick-shown", reload);
    const offStatus = subscribe<unknown>("dictation-status", () => {
      shellApi
        .quickState()
        .then(setState)
        .catch(() => {});
    });
    window.addEventListener("focus", reload);
    return () => {
      offShown();
      offStatus();
      window.removeEventListener("focus", reload);
    };
  }, [reload]);

  const items: Item[] = [
    { action: "toggle_dictation", label: state?.dictating ? "Stop dictation" : "Start dictation" },
    { action: "toggle_meeting", label: state?.meeting ? "Stop meeting" : "Start meeting" },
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

  return (
    <div className="quick" onKeyDown={onKey}>
      <div className="quick-status small muted">
        {state?.dictating ? "Listening…" : state?.meeting ? "Meeting is recording" : "Ready"}
      </div>
      <ul className="quick-list" role="menu" tabIndex={0} ref={listRef} aria-activedescendant={`quick-${active}`}>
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
            <span>{item.label}</span>
            {item.hint && <span className="small muted">{item.hint}</span>}
          </li>
        ))}
      </ul>
      {message && <div className="quick-message small">{message}</div>}
      <div className="quick-footer small muted">↑↓ to move · Enter to choose · Esc to close</div>
    </div>
  );
}
