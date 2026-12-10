// Shared React hooks for the IPC edge: events, live status, model downloads, actions.
import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "./api";
import type { DownloadProgress } from "./gen/types";
import { subscribe, type EventName, type EventPayloads } from "./ipc";
import { errorText } from "./utils";

/**
 * Subscribe to a Tauri event for the component's lifetime. The latest
 * `handler` is always called, so it need not be memoized.
 */
export function useTauriEvent<E extends EventName>(event: E, handler: (payload: EventPayloads[E]) => void): void {
  const ref = useRef(handler);
  useEffect(() => {
    ref.current = handler;
  });
  useEffect(() => subscribe(event, (p) => ref.current(p)), [event]);
}

/**
 * Status that is fetched once on mount and then pushed by `statusEvent`.
 * `onFinished` runs on `finishedEvent` (e.g. to reload a list).
 */
export function useLiveStatus<E extends EventName, S extends EventPayloads[E] = EventPayloads[E]>(
  fetch: () => Promise<S>,
  initial: S,
  statusEvent: E,
  finishedEvent?: EventName,
  onFinished?: () => void,
): S {
  const [status, setStatus] = useState<S>(initial);
  const refs = useRef({ fetch, onFinished });
  useEffect(() => {
    refs.current = { fetch, onFinished };
  });
  useEffect(() => {
    refs.current.fetch().then(setStatus).catch(() => {});
    const offs = [subscribe(statusEvent, (p) => setStatus(p as S))];
    if (finishedEvent) offs.push(subscribe(finishedEvent, () => refs.current.onFinished?.()));
    return () => offs.forEach((off) => off());
  }, [statusEvent, finishedEvent]);
  return status;
}

/** Placeholder progress for a download that has just been requested. */
export const startedDownload = (model: string): DownloadProgress => ({
  model,
  downloaded: 0,
  total: null,
  done: false,
  error: null,
});

/**
 * Progress of model downloads (shared `model-download` event).
 * `accept` filters which models this view cares about; `onDone` runs when one
 * finishes (with the error, if any).
 */
export function useModelDownload(opts: {
  accept?: (model: string) => boolean;
  onDone: (p: DownloadProgress) => void;
}) {
  const [progress, setProgress] = useState<DownloadProgress | null>(null);
  useTauriEvent("model-download", (p) => {
    if (opts.accept && !opts.accept(p.model)) return;
    if (!p.done) return setProgress(p);
    setProgress(null);
    opts.onDone(p);
  });
  /** Request a download; resolves to the error text when the request fails. */
  const start = useCallback(async (model: string, select = false): Promise<string | null> => {
    setProgress(startedDownload(model));
    try {
      await api.downloadModel(model, select);
      return null;
    } catch (e) {
      setProgress(null);
      return errorText(e);
    }
  }, []);
  return { progress, setProgress, start };
}

/** Percentage (0..100) of a download, or null while the size is unknown. */
export function downloadPercent(p: DownloadProgress): number | null {
  return p.total ? Math.round((p.downloaded / p.total) * 100) : null;
}

export interface ActionOptions {
  /** Called on failure instead of storing `errorText(e)` in `error`. */
  onError?: (e: unknown) => void;
  /** Called after a successful run (default: clear `error`). */
  onSuccess?: () => void;
  /** Called after every run, successful or not (e.g. reload a list). */
  after?: () => void;
}

/**
 * Busy flag + error for button actions. `run(f)` sets busy while `f` runs,
 * clears the error on success and stores `errorText` on failure (see
 * {@link ActionOptions} to customise). Resolves to `f`'s result, or
 * `undefined` when it failed.
 */
export function useAction(opts: ActionOptions = {}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const ref = useRef(opts);
  useEffect(() => {
    ref.current = opts;
  });
  const run = useCallback(async <T,>(f: () => Promise<T>): Promise<T | undefined> => {
    setBusy(true);
    try {
      const r = await f();
      if (ref.current.onSuccess) ref.current.onSuccess();
      else setError(null);
      return r;
    } catch (e) {
      if (ref.current.onError) ref.current.onError(e);
      else setError(errorText(e));
      return undefined;
    } finally {
      setBusy(false);
      ref.current.after?.();
    }
  }, []);
  return { busy, error, setError, run };
}
