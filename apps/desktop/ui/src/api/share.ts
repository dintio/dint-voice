// Typed wrappers for the share commands (apps/desktop/src/share.rs) and the
// anchor the macOS share sheet points at.
import type { Anchor } from "../gen/types";
import { invoke } from "../ipc";

export type { Anchor } from "../gen/types";

/** Where `el` sits, in CSS pixels of this window (the share sheet points there). */
export function anchorOf(el: Element): Anchor {
  const { x, y, width, height } = el.getBoundingClientRect();
  return { x, y, width, height };
}

export const shareApi = {
  /** macOS share sheet for plain text (a dictation, a transcript). */
  text: (text: string, anchor: Anchor) => invoke<void>("share_text", { text, anchor }),
};
