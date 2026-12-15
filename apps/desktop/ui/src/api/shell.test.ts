import { describe, expect, it } from "vitest";
import { bindingFromKeyEvent, modifierOnlyBinding } from "./shell";

const key = (key: string, code: string, mods: Partial<Record<"ctrlKey" | "altKey" | "shiftKey" | "metaKey", boolean>> = {}) => ({
  key,
  code,
  ctrlKey: false,
  altKey: false,
  shiftKey: false,
  metaKey: false,
  ...mods,
});

describe("bindingFromKeyEvent", () => {
  it("waits while only modifiers are held", () => {
    expect(bindingFromKeyEvent(key("Control", "ControlLeft", { ctrlKey: true }))).toBeNull();
    expect(bindingFromKeyEvent(key("Meta", "MetaLeft", { metaKey: true }))).toBeNull();
  });
  it("orders modifiers ctrl, alt, shift, cmd", () => {
    expect(
      bindingFromKeyEvent(key("D", "KeyD", { metaKey: true, shiftKey: true, altKey: true, ctrlKey: true })),
    ).toBe("ctrl+alt+shift+cmd+d");
  });
  it("uses the physical key, not the produced symbol", () => {
    // Option+D on a Mac produces "∂".
    expect(bindingFromKeyEvent(key("∂", "KeyD", { altKey: true }))).toBe("alt+d");
    expect(bindingFromKeyEvent(key("!", "Digit1", { shiftKey: true }))).toBe("shift+1");
  });
  it("maps function and named keys", () => {
    expect(bindingFromKeyEvent(key("F13", "F13"))).toBe("f13");
    expect(bindingFromKeyEvent(key(" ", "Space", { ctrlKey: true, altKey: true }))).toBe("ctrl+alt+space");
    expect(bindingFromKeyEvent(key("Enter", "Enter"))).toBe("return");
    expect(bindingFromKeyEvent(key("Backspace", "Backspace"))).toBe("delete");
    expect(bindingFromKeyEvent(key("ArrowLeft", "ArrowLeft", { metaKey: true }))).toBe("cmd+left");
  });
  it("falls back to the lowercased key for unknown codes", () => {
    expect(bindingFromKeyEvent(key("MediaPlay", "MediaPlayPause"))).toBe("mediaplay");
  });
});

describe("modifierOnlyBinding", () => {
  it("names a lone modifier by its side", () => {
    expect(modifierOnlyBinding(["AltRight"])).toBe("right_option");
    expect(modifierOnlyBinding(["MetaRight"])).toBe("right_command");
    expect(modifierOnlyBinding(["ControlLeft"])).toBe("left_ctrl");
  });
  it("joins several modifiers in a stable order and ignores other keys", () => {
    expect(modifierOnlyBinding(["ShiftLeft", "ControlRight", "KeyA"])).toBe("right_ctrl+left_shift");
    expect(modifierOnlyBinding(["KeyA"])).toBeNull();
    expect(modifierOnlyBinding([])).toBeNull();
  });
});
