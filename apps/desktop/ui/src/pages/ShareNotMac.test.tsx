// Outside macOS there is no share sheet: no Share buttons (Save stays).
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("@tauri-apps/plugin-process", () => ({ relaunch: vi.fn() }));
vi.mock("../shortcuts", async (orig) => ({ ...(await orig<typeof import("../shortcuts")>()), IS_MAC: false }));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: async (cmd: string) => {
    switch (cmd) {
      case "list_recordings":
        return [
          {
            id: "r1", kind: "screen", startedAt: "2026-12-15T08:15:00Z", durationMs: 1000, state: "done",
            recovered: false, mediaPath: "video/2026/12/r1-screen.mp4", width: 2, height: 2, bytes: 1, meetingId: null,
          },
        ];
      case "screen_targets":
      case "camera_devices":
        return [];
      case "screen_status":
      case "camera_status":
        return { state: "idle", recordingId: null, elapsedMs: 0, level: 0, paused: false, droppedFrames: 0, error: null };
      case "meeting_status":
        return { state: "idle", meetingId: null, elapsedMs: 0, level: 0, levels: [], paused: false, warnings: [], micOnly: false, systemOnly: false, liveTranscript: false };
      case "shell_settings":
        return { meetingShortcut: null, systemAudioShortcut: null };
      case "system_audio_status":
        return { state: "ready", message: null };
      default:
        return undefined;
    }
  },
}));

import { RecordingsPage } from "./Recordings";

afterEach(cleanup);

describe("not on macOS", () => {
  it("offers Save but no Share", async () => {
    render(<RecordingsPage />);
    expect(await screen.findByRole("button", { name: "Save…" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Share…" })).toBeNull();
  });
});
