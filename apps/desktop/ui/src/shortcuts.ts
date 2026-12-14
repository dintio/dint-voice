// Display helpers for global shortcut bindings ("ctrl+alt+space", "right_option", "fn").
// The binding grammar lives in crates/shortcuts/src/binding.rs.

export const IS_MAC = typeof navigator !== "undefined" && navigator.userAgent.includes("Mac");

const MAC_MODIFIERS: Record<string, string> = { cmd: "⌘", ctrl: "⌃", alt: "⌥", shift: "⇧" };
const PC_MODIFIERS: Record<string, string> = { cmd: "Win", ctrl: "Ctrl", alt: "Alt", shift: "Shift" };

/** Modifier aliases (crates/shortcuts parse_modifier) → canonical name. */
const MODIFIER_ALIASES: Record<string, string> = {
  ctrl: "ctrl",
  control: "ctrl",
  alt: "alt",
  option: "alt",
  opt: "alt",
  shift: "shift",
  cmd: "cmd",
  command: "cmd",
  super: "cmd",
  win: "cmd",
  meta: "cmd",
};

const NAMED_KEYS: Record<string, string> = {
  space: "Space",
  return: "Enter",
  enter: "Enter",
  tab: "Tab",
  escape: "Esc",
  delete: "⌫",
  forwarddelete: "Del",
  home: "Home",
  end: "End",
  pageup: "PgUp",
  pagedown: "PgDn",
  left: "←",
  right: "→",
  up: "↑",
  down: "↓",
  minus: "-",
  equal: "=",
  leftbracket: "[",
  rightbracket: "]",
  backslash: "\\",
  semicolon: ";",
  quote: "'",
  comma: ",",
  period: ".",
  slash: "/",
  grave: "`",
};

/** Short one-sided aliases ("rctrl", "altgr") → "right_ctrl" form. */
const SHORT_SIDED: Record<string, string> = {
  lctrl: "left_ctrl",
  rctrl: "right_ctrl",
  lalt: "left_alt",
  ralt: "right_alt",
  altgr: "right_alt",
  lshift: "left_shift",
  rshift: "right_shift",
};

function modifierLabel(raw: string, mac: boolean): string | null {
  if (raw === "fn" || raw === "function" || raw === "globe") return "Fn";
  const part = SHORT_SIDED[raw] ?? raw;
  const sided = /^(left|right)_(.+)$/.exec(part);
  const side = sided ? (sided[1] === "left" ? "Left " : "Right ") : "";
  const base = MODIFIER_ALIASES[sided ? sided[2] : part];
  if (!base) return null;
  return side + (mac ? MAC_MODIFIERS : PC_MODIFIERS)[base];
}

/**
 * Key caps for a binding, e.g. "ctrl+alt+space" → ["⌃", "⌥", "Space"] on
 * macOS or ["Ctrl", "Alt", "Space"] elsewhere. Empty when the shortcut is off.
 */
export function shortcutKeys(binding: string | null | undefined, mac = IS_MAC): string[] {
  const b = (binding ?? "").trim().toLowerCase();
  if (!b) return [];
  return b.split("+").map((part) => {
    const p = part.trim();
    const m = modifierLabel(p, mac);
    if (m) return m;
    if (NAMED_KEYS[p]) return NAMED_KEYS[p];
    if (/^f\d{1,2}$/.test(p)) return p.toUpperCase();
    return p.length === 1 ? p.toUpperCase() : p;
  });
}
