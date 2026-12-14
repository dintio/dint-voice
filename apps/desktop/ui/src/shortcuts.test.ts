import { describe, expect, it } from "vitest";
import { shortcutKeys } from "./shortcuts";

describe("shortcutKeys", () => {
  it("shows macOS modifier symbols", () => {
    expect(shortcutKeys("ctrl+alt+space", true)).toEqual(["⌃", "⌥", "Space"]);
    expect(shortcutKeys("cmd+shift+d", true)).toEqual(["⌘", "⇧", "D"]);
  });
  it("names modifiers on Windows and Linux", () => {
    expect(shortcutKeys("ctrl+alt+space", false)).toEqual(["Ctrl", "Alt", "Space"]);
    expect(shortcutKeys("cmd+shift+d", false)).toEqual(["Win", "Shift", "D"]);
  });
  it("keeps the side of single-modifier shortcuts", () => {
    expect(shortcutKeys("right_option", true)).toEqual(["Right ⌥"]);
    expect(shortcutKeys("right_command", true)).toEqual(["Right ⌘"]);
    expect(shortcutKeys("left_ctrl", false)).toEqual(["Left Ctrl"]);
    expect(shortcutKeys("fn", true)).toEqual(["Fn"]);
  });
  it("labels named and function keys", () => {
    expect(shortcutKeys("f13", true)).toEqual(["F13"]);
    expect(shortcutKeys("ctrl+return", false)).toEqual(["Ctrl", "Enter"]);
    expect(shortcutKeys("alt+left", true)).toEqual(["⌥", "←"]);
    expect(shortcutKeys("ctrl+alt+s", true)).toEqual(["⌃", "⌥", "S"]);
  });
  it("is empty when the shortcut is off", () => {
    expect(shortcutKeys("", true)).toEqual([]);
    expect(shortcutKeys(null, true)).toEqual([]);
    expect(shortcutKeys("  ", false)).toEqual([]);
  });
});
