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

import { MeetingAi } from "./MeetingAi";

const none = ["cleanup", "autocorrect", "summary"].map((task) => ({ task, provider: "", model: "" }));

/**
 * Fake backend. `installed`: qwen is downloaded. `summaryModel`: what the
 * summary task resolves to in the backend's *provider config*; it only
 * changes when `local_model_use` / a finished download sets it, like
 * `set_tasks` (which now refreshes the providers before returning).
 */
let installed = false;
let summaryModel: string | null = null;
let downloading: string | null = null;

const done = (error: string | null = null, model = "qwen") =>
  act(async () => emit("local-model-download", { model, phase: "model", downloaded: 0, total: null, done: true, error }));

beforeEach(() => {
  handlers.clear();
  invoke.mockReset();
  installed = false;
  summaryModel = null;
  downloading = null;
  invoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
    switch (cmd) {
      case "ai_settings_get":
        return { errors: summaryModel ? {} : { summary: "No AI provider configured" } };
      case "local_models":
        return {
          supported: true,
          downloading,
          models: [{ id: "qwen", name: "Qwen 4B", sizeBytes: 2.5e9, installed, recommended: true }],
          tasks: none.map((t) =>
            t.task === "summary" && summaryModel ? { ...t, provider: "dint-local", model: summaryModel } : t,
          ),
        };
      case "local_model_use":
        summaryModel = args?.model as string;
        return undefined;
      case "local_model_download":
        return undefined;
      case "meeting_ai_action":
        if (!summaryModel) throw "No AI provider configured";
        return `result of ${args?.action}`;
      default:
        return undefined;
    }
  });
});
afterEach(cleanup);

const names = ["Summarize", "Action points", "Decisions", "Follow-up email"];
const button = (n: string) => screen.getByRole("button", { name: new RegExp(`^${n}$|Waiting|Working`) });
const buttons = () => names.map((n) => screen.getByRole("button", { name: n }));
const ranActions = () => invoke.mock.calls.filter((c) => c[0] === "meeting_ai_action").map((c) => c[1]);

describe("MeetingAi", () => {
  it("greys out the buttons without a model and downloads the recommended one for summaries on click", async () => {
    render(<MeetingAi meetingId="m1" hasTranscript onNotesSaved={() => {}} />);
    await screen.findByText(/download Qwen 4B \(2\.5 GB/);
    for (const b of buttons()) {
      expect(b.getAttribute("aria-disabled")).toBe("true");
      expect(b.className).toContain("unavailable");
      expect((b as HTMLButtonElement).disabled).toBe(false);
    }
    fireEvent.click(button("Action points"));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("local_model_download", { model: "qwen", useFor: ["summary"] }));
    expect(ranActions()).toEqual([]);
    await screen.findByRole("button", { name: "Waiting for model…" });

    // Download finishes; the backend has set (and loaded) the model for summaries.
    installed = true;
    summaryModel = "qwen";
    await done();
    await screen.findByText("result of action_items");
    expect(ranActions()).toEqual([{ id: "m1", action: "action_items" }]);
    for (const b of buttons()) expect(b.getAttribute("aria-disabled")).toBeNull();
  });

  it("does not run the queued action when the finished download did not give summaries a model", async () => {
    downloading = "qwen"; // started on the Models page for other tasks
    render(<MeetingAi meetingId="m1" hasTranscript onNotesSaved={() => {}} />);
    await screen.findByText(/being downloaded/);
    fireEvent.click(button("Decisions"));
    await screen.findByRole("button", { name: "Waiting for model…" });
    expect(invoke).not.toHaveBeenCalledWith("local_model_download", expect.anything());
    installed = true;
    downloading = null;
    await done();
    await screen.findByText(/Click a button to use Qwen 4B/);
    // The click is not dropped silently.
    await screen.findByText(/Click again to use the downloaded model/);
    expect(ranActions()).toEqual([]);
  });

  it("shows a failed download and runs nothing", async () => {
    render(<MeetingAi meetingId="m1" hasTranscript onNotesSaved={() => {}} />);
    await screen.findByText(/download Qwen 4B/);
    fireEvent.click(button("Summarize"));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("local_model_download", expect.anything()));
    await done("disk full");
    await screen.findByText("Downloading the model failed: disk full");
    expect(ranActions()).toEqual([]);
  });

  it("uses a downloaded model for summaries, then runs", async () => {
    installed = true;
    render(<MeetingAi meetingId="m1" hasTranscript onNotesSaved={() => {}} />);
    await screen.findByText(/Click a button to use Qwen 4B/);
    fireEvent.click(button("Follow-up email"));
    await screen.findByText("result of follow_up");
    expect(invoke).toHaveBeenCalledWith("local_model_use", { model: "qwen", tasks: ["summary"] });
    expect(invoke).not.toHaveBeenCalledWith("local_model_download", expect.anything());
  });

  it("runs directly with a model; Summarize reloads the meeting notes", async () => {
    installed = true;
    summaryModel = "qwen";
    const saved = vi.fn();
    render(<MeetingAi meetingId="m1" hasTranscript onNotesSaved={saved} />);
    await waitFor(() => expect(buttons()[0].getAttribute("aria-disabled")).toBeNull());
    fireEvent.click(buttons()[0]);
    await waitFor(() => expect(saved).toHaveBeenCalled());
    expect(ranActions()).toEqual([{ id: "m1", action: "summary" }]);
    expect(invoke).not.toHaveBeenCalledWith("local_model_download", expect.anything());
  });

  it("is disabled until the meeting has a transcript", async () => {
    render(<MeetingAi meetingId="m1" hasTranscript={false} onNotesSaved={() => {}} />);
    await screen.findByText("Available once the meeting is transcribed.");
    for (const b of buttons()) expect((b as HTMLButtonElement).disabled).toBe(true);
  });
});
