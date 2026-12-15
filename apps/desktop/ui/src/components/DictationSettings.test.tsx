// Settings → Dictation: the custom shortcut field only records key presses, it does not take typed text.
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));

import { DictationSettings } from "./DictationSettings";

let shortcut: string;

beforeEach(() => {
  invoke.mockReset();
  shortcut = "right_option";
  const setup = () => ({
    accessibility: true,
    model: "m",
    models: [{ id: "m", name: "Model", sizeBytes: 1e9, installed: true, streaming: true, default: true }],
    shortcut,
    shortcutMode: "hold",
    shortcutError: null,
    live: true,
  });
  invoke.mockImplementation(async (cmd: string, args?: { key: string; value: unknown }) => {
    switch (cmd) {
      case "dictation_setup":
      case "apply_dictation_settings":
        return setup();
      case "set_setting":
        if (args?.key === "dictation.shortcut") shortcut = args.value as string;
        return undefined;
      case "list_modes":
        return { modes: [], defaultMode: null, rules: [] };
      case "get_settings":
        return {};
      default:
        return undefined;
    }
  });
});
afterEach(cleanup);

const shortcutSaves = () =>
  invoke.mock.calls.filter(([cmd, a]) => cmd === "set_setting" && a?.key === "dictation.shortcut").map(([, a]) => a.value);

async function openCustom() {
  render(<DictationSettings />);
  const select = await screen.findByRole("combobox", { name: "Shortcut" });
  fireEvent.change(select, { target: { value: "__custom__" } });
  return screen.getByRole("textbox", { name: "Custom shortcut" }) as HTMLInputElement;
}

const key = (code: string, k: string, mods: Partial<Record<"ctrlKey" | "altKey" | "shiftKey" | "metaKey", boolean>> = {}) => ({
  code,
  key: k,
  ...mods,
});

describe("custom dictation shortcut", () => {
  it("does not accept typed text", async () => {
    const input = await openCustom();
    expect(input.readOnly).toBe(true);
    fireEvent.change(input, { target: { value: "KKL" } });
    expect(input.value).not.toBe("KKL");
    fireEvent.blur(input);
    expect(shortcutSaves()).toEqual([]);
  });

  it("records a pressed key combination", async () => {
    const input = await openCustom();
    fireEvent.click(input);
    expect(input.value).toBe("Press the shortcut…");
    fireEvent.keyDown(input, key("ControlLeft", "Control", { ctrlKey: true }));
    fireEvent.keyDown(input, key("ShiftLeft", "Shift", { ctrlKey: true, shiftKey: true }));
    fireEvent.keyDown(input, key("KeyD", "D", { ctrlKey: true, shiftKey: true }));
    await waitFor(() => expect(shortcutSaves()).toEqual(["ctrl+shift+d"]));
    await waitFor(() => expect(input.value).toBe("ctrl+shift+d"));
  });

  it("records a single modifier key as a side-specific shortcut", async () => {
    const input = await openCustom();
    fireEvent.click(screen.getByRole("button", { name: "Record" }));
    fireEvent.keyDown(input, key("ControlRight", "Control", { ctrlKey: true }));
    fireEvent.keyUp(input, key("ControlRight", "Control"));
    await waitFor(() => expect(shortcutSaves()).toEqual(["right_ctrl"]));
  });

  it("does not type while not recording, and Escape cancels a recording", async () => {
    const input = await openCustom();
    fireEvent.keyDown(input, key("KeyK", "k"));
    fireEvent.click(input);
    fireEvent.keyDown(input, key("Escape", "Escape"));
    expect(input.value).not.toBe("Press the shortcut…");
    expect(shortcutSaves()).toEqual([]);
  });
});
