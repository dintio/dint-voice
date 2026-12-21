// Recordings page: a finished recording can be saved to a chosen place or shared (macOS share sheet).
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("@tauri-apps/plugin-process", () => ({ relaunch: vi.fn() }));
vi.mock("../shortcuts", async (orig) => ({ ...(await orig<typeof import("../shortcuts")>()), IS_MAC: true }));
const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));

import { IDLE_MEETING, type ScreenRecording } from "../api/meetings";
import { RecordingsPage } from "./Recordings";

const rec = (over: Partial<ScreenRecording> = {}): ScreenRecording => ({
  id: "r1",
  kind: "screen",
  startedAt: "2026-12-15T08:15:00Z",
  durationMs: 1000,
  state: "done",
  recovered: false,
  mediaPath: "video/2026/12/r1-screen.mp4",
  width: 1920,
  height: 800,
  bytes: 183_300,
  meetingId: null,
  ...over,
});

let recordings: ScreenRecording[];
let saved: string | null;
let saveError: string | null;

beforeEach(() => {
  invoke.mockReset();
  recordings = [rec()];
  saved = "/Users/me/Desktop/Screen recording 2026-12-15 08.15.mp4";
  saveError = null;
  invoke.mockImplementation(async (cmd: string) => {
    switch (cmd) {
      case "list_recordings":
        return recordings;
      case "screen_targets":
      case "camera_devices":
        return [];
      case "screen_status":
        return { state: "idle", recordingId: null, elapsedMs: 0, level: 0, paused: false, droppedFrames: 0, error: null };
      case "meeting_status":
        return IDLE_MEETING;
      case "camera_status":
        return { state: "idle", recordingId: null, elapsedMs: 0, level: 0, error: null };
      case "shell_settings":
        return { meetingShortcut: null, systemAudioShortcut: null };
      case "system_audio_status":
        return { state: "ready", message: null };
      case "save_recording":
        if (saveError) throw saveError;
        return saved;
      default:
        return undefined;
    }
  });
});
afterEach(cleanup);

describe("Recordings page: save and share", () => {
  it("saves a copy through the save dialog and says where", async () => {
    render(<RecordingsPage />);
    fireEvent.click(await screen.findByRole("button", { name: "Save…" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("save_recording", { id: "r1" }));
    expect(await screen.findByText("Saved to /Users/me/Desktop/Screen recording 2026-12-15 08.15.mp4")).toBeTruthy();
  });

  it("says nothing when the save dialog is cancelled", async () => {
    saved = null;
    render(<RecordingsPage />);
    const save = await screen.findByRole("button", { name: "Save…" });
    fireEvent.click(save);
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("save_recording", { id: "r1" }));
    // Wait until the action finished (the button is enabled again), then check.
    await waitFor(() => expect((save as HTMLButtonElement).disabled).toBe(false));
    await waitFor(() => expect(invoke.mock.calls.filter(([c]) => c === "list_recordings").length).toBeGreaterThan(1));
    expect(screen.queryByText(/Saved to/)).toBeNull();
  });

  it("shows save errors", async () => {
    saveError = "The recording is still being saved. Try again in a moment.";
    render(<RecordingsPage />);
    fireEvent.click(await screen.findByRole("button", { name: "Save…" }));
    expect(await screen.findByText(/still being saved/)).toBeTruthy();
  });

  it("opens the share sheet anchored at the Share button", async () => {
    render(<RecordingsPage />);
    const share = await screen.findByRole("button", { name: "Share…" });
    share.getBoundingClientRect = () => ({ x: 700, y: 590, width: 60, height: 24 }) as DOMRect;
    fireEvent.click(share);
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("share_recording", { id: "r1", anchor: { x: 700, y: 590, width: 60, height: 24 } }),
    );
  });

  it("offers save and share for camera recordings too", async () => {
    recordings = [rec({ id: "c1", kind: "camera", mediaPath: "video/2026/12/c1-camera.mp4" })];
    render(<RecordingsPage />);
    fireEvent.click(await screen.findByRole("button", { name: "Save…" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("save_recording", { id: "c1" }));
  });

  it("offers no save or share while the recording is live, even with a file", async () => {
    recordings = [rec({ state: "recording" })];
    render(<RecordingsPage />);
    await screen.findByRole("button", { name: "Play" });
    expect(screen.queryByRole("button", { name: "Save…" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Share…" })).toBeNull();
  });

  it("offers no save or share while the recording is being saved", async () => {
    recordings = [rec({ state: "finalizing" }), rec({ id: "r2", state: "processing" })];
    render(<RecordingsPage />);
    expect((await screen.findAllByRole("button", { name: "Play" })).length).toBe(2);
    expect(screen.queryByRole("button", { name: "Save…" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Share…" })).toBeNull();
  });

  it("offers no save or share when the file is gone", async () => {
    recordings = [rec({ mediaPath: null })];
    render(<RecordingsPage />);
    await waitFor(() => expect(document.querySelector(".recording-row")).not.toBeNull());
    expect(screen.queryByRole("button", { name: "Save…" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Share…" })).toBeNull();
  });
});
