// The capture pages show the global shortcut that does the same as their start/stop buttons.
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const handlers = new Map<string, Set<(e: { payload: unknown }) => void>>();
const emit = (event: string, payload: unknown) => handlers.get(event)?.forEach((h) => h({ payload }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (event: string, h: (e: { payload: unknown }) => void) => {
    if (!handlers.has(event)) handlers.set(event, new Set());
    handlers.get(event)!.add(h);
    return () => handlers.get(event)!.delete(h);
  }),
}));
vi.mock("@tauri-apps/plugin-process", () => ({ relaunch: vi.fn() }));
const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));

import { IDLE_MEETING } from "../api/meetings";
import { MeetingsPage } from "./Meetings";
import { DictationsPage } from "./Dictations";
import { SystemAudioPanel } from "../components/SystemAudioPanel";

let shortcuts: { meetingShortcut: string | null; systemAudioShortcut: string | null };
let dictationMode: "hold" | "toggle";

beforeEach(() => {
  handlers.clear();
  invoke.mockReset();
  shortcuts = { meetingShortcut: "ctrl+alt+m", systemAudioShortcut: "ctrl+alt+s" };
  dictationMode = "hold";
  invoke.mockImplementation(async (cmd: string) => {
    switch (cmd) {
      case "shell_settings":
        return shortcuts;
      case "meeting_status":
        return IDLE_MEETING;
      case "list_meetings":
        return [];
      case "system_audio_status":
        return { state: "ready", message: null };
      case "dictation_status":
        return { state: "idle" };
      case "dictation_setup":
        return { shortcut: "ctrl+alt+space", shortcutMode: dictationMode };
      case "history_page":
        return { items: [], total: 0, nextOffset: null, apps: [] };
      case "list_modes":
        return { modes: [] };
      default:
        return undefined;
    }
  });
});
afterEach(cleanup);

const button = (name: string) => screen.findByRole("button", { name });
const shortcutOf = async (name: string) => {
  const b = await button(name);
  await waitFor(() => expect(b.getAttribute("aria-keyshortcuts")).not.toBeNull());
  return b.getAttribute("aria-keyshortcuts");
};

describe("Meetings page", () => {
  it("shows the meeting and system-audio shortcuts on their start buttons", async () => {
    render(<MeetingsPage />);
    expect(await shortcutOf("Start meeting")).toBe("Control+Alt+M");
    expect(await shortcutOf("Record system audio")).toBe("Control+Alt+S");
  });

  it("shows no shortcut when it is off", async () => {
    shortcuts = { meetingShortcut: null, systemAudioShortcut: null };
    render(<MeetingsPage />);
    const start = await button("Start meeting");
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("shell_settings", undefined));
    expect(start.querySelector("kbd")).toBeNull();
    expect(start.getAttribute("aria-keyshortcuts")).toBeNull();
  });

  it("shows the shortcut that stops the running recording", async () => {
    render(<MeetingsPage />);
    await button("Start meeting");
    act(() => emit("meeting-status", { ...IDLE_MEETING, state: "recording", meetingId: "m1" }));
    expect(await shortcutOf("Stop")).toBe("Control+Alt+M");
    act(() => emit("meeting-status", { ...IDLE_MEETING, state: "recording", meetingId: "m2", systemOnly: true }));
    await waitFor(async () => expect((await button("Stop")).getAttribute("aria-keyshortcuts")).toBe("Control+Alt+S"));
  });

  it("falls back to the meeting shortcut for a system-audio recording when its own is off", async () => {
    shortcuts = { meetingShortcut: "ctrl+alt+m", systemAudioShortcut: null };
    render(<MeetingsPage />);
    await button("Start meeting");
    act(() => emit("meeting-status", { ...IDLE_MEETING, state: "recording", meetingId: "m2", systemOnly: true }));
    expect(await shortcutOf("Stop")).toBe("Control+Alt+M");
  });
});

describe("System audio panel (Recordings page)", () => {
  it("shows the system-audio shortcut on Record", async () => {
    render(<SystemAudioPanel />);
    expect(await shortcutOf("Record system audio")).toBe("Control+Alt+S");
  });

  it("shows nothing when the shortcut is off", async () => {
    shortcuts = { meetingShortcut: null, systemAudioShortcut: null };
    render(<SystemAudioPanel />);
    const b = await button("Record system audio");
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("shell_settings", undefined));
    expect(b.querySelector("kbd")).toBeNull();
  });
});

describe("Dictations page", () => {
  it("has a Start dictation button with the dictation shortcut", async () => {
    render(<DictationsPage />);
    expect(await shortcutOf("Start dictation")).toBe("Control+Alt+Space");
  });

  it("tells the user to hold or press the shortcut, per its mode", async () => {
    render(<DictationsPage />);
    expect(await screen.findByText(/Hold the dictation shortcut/)).toBeTruthy();
    cleanup();
    dictationMode = "toggle";
    render(<DictationsPage />);
    expect(await screen.findByText(/Press the dictation shortcut/)).toBeTruthy();
  });
});
