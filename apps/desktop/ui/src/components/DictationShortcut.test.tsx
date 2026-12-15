// Dictation shortcut: the custom shortcut field only records key presses, it does not take typed text.
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));

import { DictationShortcutSetting } from "./DictationShortcut";

beforeEach(() => {
  invoke.mockReset();
  invoke.mockImplementation(async () => undefined);
});
afterEach(cleanup);

const shortcutSaves = () =>
  invoke.mock.calls.filter(([cmd, a]) => cmd === "set_setting" && a?.key === "dictation.shortcut").map(([, a]) => a.value);

function openCustom() {
  render(<DictationShortcutSetting shortcut={{ binding: "right_option", mode: "hold" }} />);
  const select = screen.getByRole("combobox", { name: "Dictation shortcut" });
  fireEvent.change(select, { target: { value: "__custom__" } });
  return screen.getByRole("textbox", { name: "Custom shortcut" }) as HTMLInputElement;
}

const key = (code: string, k: string, mods: Partial<Record<"ctrlKey" | "altKey" | "shiftKey" | "metaKey", boolean>> = {}) => ({
  code,
  key: k,
  ...mods,
});

describe("custom dictation shortcut", () => {
  it("does not accept typed text", () => {
    const input = openCustom();
    expect(input.readOnly).toBe(true);
    fireEvent.change(input, { target: { value: "KKL" } });
    expect(input.value).not.toBe("KKL");
    fireEvent.blur(input);
    expect(shortcutSaves()).toEqual([]);
  });

  it("records a pressed key combination", async () => {
    const input = openCustom();
    fireEvent.click(input);
    expect(input.value).toBe("Press the shortcut…");
    fireEvent.keyDown(input, key("ControlLeft", "Control", { ctrlKey: true }));
    fireEvent.keyDown(input, key("ShiftLeft", "Shift", { ctrlKey: true, shiftKey: true }));
    fireEvent.keyDown(input, key("KeyD", "D", { ctrlKey: true, shiftKey: true }));
    await waitFor(() => expect(shortcutSaves()).toEqual(["ctrl+shift+d"]));
    expect(input.value).toBe("ctrl+shift+d");
  });

  it("records a single modifier key as a side-specific shortcut", async () => {
    const input = openCustom();
    fireEvent.click(screen.getByRole("button", { name: "Record" }));
    fireEvent.keyDown(input, key("ControlRight", "Control", { ctrlKey: true }));
    fireEvent.keyUp(input, key("ControlRight", "Control"));
    await waitFor(() => expect(shortcutSaves()).toEqual(["right_ctrl"]));
  });

  it("does not type while not recording, and Escape cancels a recording", () => {
    const input = openCustom();
    fireEvent.keyDown(input, key("KeyK", "k"));
    fireEvent.click(input);
    fireEvent.keyDown(input, key("Escape", "Escape"));
    expect(input.value).not.toBe("Press the shortcut…");
    expect(shortcutSaves()).toEqual([]);
  });
});
