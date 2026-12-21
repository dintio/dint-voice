// Meetings (audio + transcript) and dictations (text) can be saved or shared, like recordings.
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("@tauri-apps/plugin-process", () => ({ relaunch: vi.fn() }));
vi.mock("../shortcuts", async (orig) => ({ ...(await orig<typeof import("../shortcuts")>()), IS_MAC: true }));
const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...a: unknown[]) => invoke(...a),
  convertFileSrc: (p: string, scheme: string) => `${scheme}://localhost/${p}`,
}));
// jsdom has no layout: the transcript scrolls the active segment into view.
Element.prototype.scrollIntoView = () => {};

import { IDLE_MEETING, type MeetingDetail } from "../api/meetings";
import type { HistoryItem } from "../gen/types";
import { MeetingsPage } from "./Meetings";
import { DictationsPage } from "./Dictations";

const meeting = (over: Partial<MeetingDetail> = {}): MeetingDetail => ({
  id: "m1",
  title: "Standup",
  startedAt: "2026-12-15T08:15:00Z",
  endedAt: "2026-12-15T08:30:00Z",
  status: "ready",
  source: "desktop",
  notes: "",
  segments: [{ id: "s1", startMs: 0, endMs: 1000, track: "microphone", speaker: null, speakerId: null, text: "Hello" }],
  speakers: [],
  audio: [{ id: "a1", track: "microphone", mediaPath: "audio/2026/12/m1-microphone.wav", durationMs: 1000, exists: true }],
  ...over,
});

const dictation: HistoryItem = {
  id: "d1",
  createdAt: "2026-12-15T08:15:00Z",
  rawText: "hello world",
  finalText: "Hello, world.",
  language: "en",
  targetApp: null,
  insertMethod: null,
  durationMs: 1000,
  model: null,
  voiceMode: null,
  engine: null,
  snippet: null,
  versions: 1,
};

let detail: MeetingDetail;
let savedAudio: string | null;

beforeEach(() => {
  invoke.mockReset();
  detail = meeting();
  savedAudio = "/Users/me/Desktop/Standup.m4a";
  invoke.mockImplementation(async (cmd: string) => {
    switch (cmd) {
      case "shell_settings":
        return { meetingShortcut: null, systemAudioShortcut: null };
      case "meeting_status":
        return IDLE_MEETING;
      case "list_meetings":
        return [];
      case "get_meeting":
        return detail;
      case "system_audio_status":
        return { state: "ready", message: null };
      case "save_meeting_audio":
        return savedAudio;
      case "dictation_status":
        return { state: "idle" };
      case "dictation_setup":
        return { shortcut: "ctrl+alt+space", shortcutMode: "hold" };
      case "history_page":
        return { items: [dictation], total: 1, nextOffset: null, apps: [] };
      case "list_modes":
        return { modes: [] };
      default:
        return undefined;
    }
  });
});
afterEach(cleanup);

const rect = (el: HTMLElement) => {
  el.getBoundingClientRect = () => ({ x: 10, y: 20, width: 30, height: 40 }) as DOMRect;
  return el;
};
const ANCHOR = { x: 10, y: 20, width: 30, height: 40 };

describe("Meeting detail: save and share", () => {
  it("saves the meeting audio and says where", async () => {
    render(<MeetingsPage openId="m1" />);
    fireEvent.click(await screen.findByRole("button", { name: "Save audio…" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("save_meeting_audio", { id: "m1" }));
    expect(await screen.findByText("Audio saved to /Users/me/Desktop/Standup.m4a")).toBeTruthy();
  });

  it("shares the audio or the transcript from the Share menu", async () => {
    render(<MeetingsPage openId="m1" />);
    fireEvent.click(await screen.findByRole("button", { name: "Share ▾" }));
    fireEvent.click(rect(await screen.findByRole("button", { name: "Audio" })));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("share_meeting_audio", { id: "m1", anchor: ANCHOR }));
    fireEvent.click(await screen.findByRole("button", { name: "Share ▾" }));
    fireEvent.click(rect(await screen.findByRole("button", { name: "Transcript" })));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("share_meeting_transcript", { id: "m1", anchor: ANCHOR }));
  });

  it("offers only the transcript when the audio was deleted", async () => {
    detail = meeting({ audio: [{ ...meeting().audio[0], exists: false }] });
    render(<MeetingsPage openId="m1" />);
    fireEvent.click(await screen.findByRole("button", { name: "Share ▾" }));
    expect(await screen.findByRole("button", { name: "Transcript" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Audio" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Save audio…" })).toBeNull();
  });

  it("asks for Recover before offering the audio of an interrupted meeting", async () => {
    detail = meeting({ status: "interrupted" });
    render(<MeetingsPage openId="m1" />);
    fireEvent.click(await screen.findByRole("button", { name: "Share ▾" }));
    expect(await screen.findByRole("button", { name: "Transcript" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Audio" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Save audio…" })).toBeNull();
    expect(screen.getByRole("button", { name: "Recover" })).toBeTruthy();
  });

  it("shows why saving the audio failed", async () => {
    invoke.mockImplementation(
      ((base) => async (cmd: string, args?: unknown) =>
        cmd === "save_meeting_audio" ? Promise.reject("This meeting's audio is empty.") : base(cmd, args))(
        invoke.getMockImplementation()!,
      ),
    );
    render(<MeetingsPage openId="m1" />);
    fireEvent.click(await screen.findByRole("button", { name: "Save audio…" }));
    expect(await screen.findByText("This meeting's audio is empty.")).toBeTruthy();
  });

  it("offers nothing while the meeting is still recording", async () => {
    detail = meeting({ status: "recording" });
    render(<MeetingsPage openId="m1" />);
    await screen.findByDisplayValue("Standup");
    expect(screen.queryByRole("button", { name: "Save audio…" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Share ▾" })).toBeNull();
  });
});

describe("Dictations: share", () => {
  it("shares the dictation's text", async () => {
    render(<DictationsPage />);
    fireEvent.click(rect(await screen.findByRole("button", { name: "Share…" })));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("share_text", { text: "Hello, world.", anchor: ANCHOR }));
  });
});
