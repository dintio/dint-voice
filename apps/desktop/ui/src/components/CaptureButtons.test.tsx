import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// Fake Tauri event bus + invoke (same pattern as hooks.test.tsx).
const handlers = new Map<string, Set<(e: { payload: unknown }) => void>>();
const emit = (event: string, payload: unknown) => handlers.get(event)?.forEach((h) => h({ payload }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (event: string, h: (e: { payload: unknown }) => void) => {
    if (!handlers.has(event)) handlers.set(event, new Set());
    handlers.get(event)!.add(h);
    return () => handlers.get(event)!.delete(h);
  }),
}));
const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));

import { DictationButton, shortcutAria, ShortcutKeys } from "./CaptureButtons";

const TOGGLE = { binding: "ctrl+alt+space", mode: "toggle" as const };
const HOLD = { binding: "right_option", mode: "hold" as const };
const caps = (el: Element) => [...el.querySelectorAll("kbd")].map((k) => k.textContent);

let dictationState = "idle";

beforeEach(() => {
  handlers.clear();
  invoke.mockReset();
  dictationState = "idle";
  invoke.mockImplementation(async (cmd: string) => {
    switch (cmd) {
      case "dictation_status":
        return { state: dictationState };
      case "dictation_setup":
        return { shortcut: "ctrl+alt+space", shortcutMode: "toggle" };
      default:
        return undefined;
    }
  });
});
afterEach(cleanup);

describe("ShortcutKeys", () => {
  it("renders one key cap per part", () => {
    const { container } = render(<ShortcutKeys binding="ctrl+alt+space" mac={false} />);
    expect(caps(container)).toEqual(["Ctrl", "Alt", "Space"]);
    // Screen readers get the shortcut from aria-keyshortcuts, not the caps.
    expect(container.querySelector(".shortcut-keys")!.getAttribute("aria-hidden")).toBe("true");
  });
  it("renders nothing when the shortcut is off", () => {
    const { container } = render(<ShortcutKeys binding={null} />);
    expect(container.querySelector("kbd")).toBeNull();
  });
});

describe("shortcutAria", () => {
  it("uses aria-keyshortcuts key names", () => {
    expect(shortcutAria("ctrl+alt+space")).toBe("Control+Alt+Space");
    expect(shortcutAria("cmd+shift+d")).toBe("Meta+Shift+D");
    expect(shortcutAria("right_option")).toBe("Alt");
    expect(shortcutAria(null)).toBeUndefined();
  });
});

describe("DictationButton", () => {
  it("shows the dictation shortcut and starts a dictation from the app", async () => {
    render(<DictationButton shortcut={TOGGLE} mac={false} />);
    const button = await screen.findByRole("button", { name: "Start dictation" });
    expect(caps(button)).toEqual(["Ctrl", "Alt", "Space"]);
    expect(button.getAttribute("aria-keyshortcuts")).toBe("Control+Alt+Space");
    fireEvent.click(button);
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("start_dictation", { historyOnly: true }));
  });

  it("turns into a stop button while recording", async () => {
    render(<DictationButton shortcut={TOGGLE} mac={false} />);
    await screen.findByRole("button", { name: "Start dictation" });
    act(() => emit("dictation-status", { state: "recording", level: 0.2 }));
    const stop = screen.getByRole("button", { name: "Stop dictation" });
    // Toggle mode: the same shortcut stops it.
    expect(caps(stop)).toEqual(["Ctrl", "Alt", "Space"]);
    fireEvent.click(stop);
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("stop_dictation", undefined));
    act(() => emit("dictation-status", { state: "transcribing" }));
    expect(screen.getByRole("button", { name: /transcribing/i })).toHaveProperty("disabled", true);
  });

  it("hides a hold shortcut on Stop (releasing it cannot stop a dictation started here)", async () => {
    render(<DictationButton shortcut={HOLD} mac />);
    expect(caps(await screen.findByRole("button", { name: "Start dictation" }))).toEqual(["Right ⌥"]);
    act(() => emit("dictation-status", { state: "recording" }));
    const stop = screen.getByRole("button", { name: "Stop dictation" });
    expect(caps(stop)).toEqual([]);
    expect(stop.getAttribute("aria-keyshortcuts")).toBeNull();
  });

  it("shows why a start failed", async () => {
    invoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_dictation") throw "Download a speech model first";
      return { state: "idle" };
    });
    render(<DictationButton shortcut={null} />);
    fireEvent.click(await screen.findByRole("button", { name: "Start dictation" }));
    expect(await screen.findByText("Download a speech model first")).toBeTruthy();
    // Cleared once a dictation starts (e.g. from the shortcut).
    act(() => emit("dictation-status", { state: "recording" }));
    expect(screen.queryByText("Download a speech model first")).toBeNull();
  });
});
