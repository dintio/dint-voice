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
let haveModel = false;

beforeEach(() => {
  handlers.clear();
  invoke.mockReset();
  haveModel = false;
  invoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
    switch (cmd) {
      case "ai_settings_get":
        return { errors: haveModel ? {} : { summary: "No AI provider configured" } };
      case "local_models":
        return {
          supported: true,
          downloading: null,
          models: [{ id: "qwen", name: "Qwen 4B", sizeBytes: 2.5e9, installed: haveModel, recommended: true }],
          tasks: haveModel ? none.map((t) => ({ ...t, provider: "dint-local", model: "qwen" })) : none,
        };
      case "local_model_download":
        return undefined;
      case "meeting_ai_action":
        return `result of ${args?.action}`;
      default:
        return undefined;
    }
  });
});
afterEach(cleanup);

const buttons = () => ["Summarize", "Action points", "Decisions", "Follow-up email"].map((n) => screen.getByRole("button", { name: n }));

describe("MeetingAi", () => {
  it("greys out the buttons without a model and downloads the recommended one on click", async () => {
    render(<MeetingAi meetingId="m1" hasTranscript onNotesSaved={() => {}} />);
    await screen.findByText(/download Qwen 4B \(2\.5 GB/);
    for (const b of buttons()) {
      expect(b.getAttribute("aria-disabled")).toBe("true");
      expect(b.className).toContain("unavailable");
      expect((b as HTMLButtonElement).disabled).toBe(false);
    }
    fireEvent.click(screen.getByRole("button", { name: "Action points" }));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("local_model_download", {
        model: "qwen",
        useFor: ["cleanup", "autocorrect", "summary"],
      }),
    );
    expect(invoke).not.toHaveBeenCalledWith("meeting_ai_action", expect.anything());

    // Download finishes: the clicked action runs with the new model.
    haveModel = true;
    await act(async () => emit("local-model-download", { model: "qwen", phase: "model", downloaded: 0, total: null, done: true, error: null }));
    await screen.findByText("result of action_items");
    expect(invoke).toHaveBeenCalledWith("meeting_ai_action", { id: "m1", action: "action_items" });
    for (const b of buttons()) expect(b.getAttribute("aria-disabled")).toBeNull();
  });

  it("runs directly with a model; Summarize reloads the meeting notes", async () => {
    haveModel = true;
    const saved = vi.fn();
    render(<MeetingAi meetingId="m1" hasTranscript onNotesSaved={saved} />);
    await waitFor(() => expect(buttons()[0].getAttribute("aria-disabled")).toBeNull());
    fireEvent.click(buttons()[0]);
    await waitFor(() => expect(saved).toHaveBeenCalled());
    expect(invoke).toHaveBeenCalledWith("meeting_ai_action", { id: "m1", action: "summary" });
    expect(invoke).not.toHaveBeenCalledWith("local_model_download", expect.anything());
  });

  it("is disabled until the meeting has a transcript", async () => {
    render(<MeetingAi meetingId="m1" hasTranscript={false} onNotesSaved={() => {}} />);
    await screen.findByText("Available once the meeting is transcribed.");
    for (const b of buttons()) expect((b as HTMLButtonElement).disabled).toBe(true);
  });
});
