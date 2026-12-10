// Typed IPC edge: command names and event payloads come from the generated
// contract (src/gen, `cargo test -p dint-voice contract`), so a typo fails tsc.
import { invoke as tauriInvoke, type InvokeArgs } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Command } from "./gen/commands";
import type { EventName, EventPayloads } from "./gen/events";

export { EVENTS, type EventName, type EventPayloads } from "./gen/events";
export type { Command } from "./gen/commands";

/** `invoke` restricted to commands the Rust side registers. */
export function invoke<T>(cmd: Command, args?: InvokeArgs): Promise<T> {
  return tauriInvoke<T>(cmd, args);
}

/** Subscribe to a Tauri event; returns the cleanup (safe to call before `listen` resolves). */
export function subscribe<E extends EventName>(event: E, handler: (payload: EventPayloads[E]) => void): () => void {
  let disposed = false;
  let unlisten: (() => void) | undefined;
  listen<EventPayloads[E]>(event, (e) => handler(e.payload)).then((u) => (disposed ? u() : (unlisten = u)));
  return () => {
    disposed = true;
    unlisten?.();
  };
}
