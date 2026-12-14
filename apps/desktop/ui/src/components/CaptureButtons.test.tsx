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

import { DictationButton, ShortcutKeys } from "./CaptureButtons";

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
    expect([...container.querySelectorAll("kbd")].map((k) => k.textContent)).toEqual(["Ctrl", "Alt", "Space"]);
  });
  it("renders nothing when the shortcut is off", () => {
    const { container } = render(<ShortcutKeys binding={null} />);
    expect(container.querySelector("kbd")).toBeNull();
  });
});

describe("DictationButton", () => {
  it("shows the dictation shortcut and starts a dictation from the app", async () => {
    render(<DictationButton />);
    const button = await screen.findByRole("button", { name: /start dictation/i });
    await waitFor(() => expect(button.querySelectorAll("kbd").length).toBe(3));
    fireEvent.click(button);
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("start_dictation", undefined));
  });

  it("turns into a stop button while recording", async () => {
    render(<DictationButton />);
    await screen.findByRole("button", { name: /start dictation/i });
    act(() => emit("dictation-status", { state: "recording", level: 0.2 }));
    const stop = screen.getByRole("button", { name: /stop dictation/i });
    fireEvent.click(stop);
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("stop_dictation", undefined));
    act(() => emit("dictation-status", { state: "transcribing" }));
    expect(screen.getByRole("button", { name: /transcribing/i })).toHaveProperty("disabled", true);
  });

  it("shows why a start failed", async () => {
    invoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_dictation") throw "Download a speech model first";
      if (cmd === "dictation_setup") return { shortcut: "fn", shortcutMode: "hold" };
      return { state: "idle" };
    });
    render(<DictationButton />);
    fireEvent.click(await screen.findByRole("button", { name: /start dictation/i }));
    expect(await screen.findByText("Download a speech model first")).toBeTruthy();
  });
});
