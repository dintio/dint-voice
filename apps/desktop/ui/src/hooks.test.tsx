import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

// Fake Tauri event bus: `listen` registers handlers, `emit` delivers a payload.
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

import { useAction, useLiveStatus, useModelDownload, useTauriEvent } from "./hooks";

const flush = () => act(() => Promise.resolve());

beforeEach(() => {
  handlers.clear();
  invoke.mockReset();
});

describe("useTauriEvent", () => {
  it("calls the latest handler and unsubscribes on unmount", async () => {
    const seen: string[] = [];
    const { rerender, unmount } = renderHook(({ tag }) => useTauriEvent("navigate", (p) => seen.push(`${tag}:${p}`)), {
      initialProps: { tag: "a" },
    });
    await flush();
    act(() => emit("navigate", "meetings"));
    rerender({ tag: "b" });
    act(() => emit("navigate", "settings"));
    expect(seen).toEqual(["a:meetings", "b:settings"]);
    unmount();
    expect(handlers.get("navigate")?.size ?? 0).toBe(0);
  });
});

describe("useLiveStatus", () => {
  it("fetches once, follows the status event and runs onFinished", async () => {
    const onFinished = vi.fn();
    const fetch = vi.fn(async () => ({ state: "recording" }) as never);
    const { result } = renderHook(() =>
      useLiveStatus(fetch, { state: "idle" } as never, "screen-status", "screen-finished", onFinished),
    );
    await waitFor(() => expect((result.current as { state: string }).state).toBe("recording"));
    act(() => emit("screen-status", { state: "processing" }));
    expect((result.current as { state: string }).state).toBe("processing");
    act(() => emit("screen-finished", { id: "r1" }));
    expect(onFinished).toHaveBeenCalledTimes(1);
    expect(fetch).toHaveBeenCalledTimes(1);
  });
});

describe("useModelDownload", () => {
  it("tracks progress for accepted models and reports completion", async () => {
    const onDone = vi.fn();
    invoke.mockResolvedValue(undefined);
    const { result } = renderHook(() => useModelDownload({ accept: (m) => m === "whisper", onDone }));
    await flush();
    await act(async () => {
      expect(await result.current.start("whisper")).toBeNull();
    });
    expect(invoke).toHaveBeenCalledWith("download_model", { model: "whisper", select: false });
    expect(result.current.progress?.model).toBe("whisper");
    act(() => emit("model-download", { model: "other", downloaded: 5, total: 10, done: false, error: null }));
    expect(result.current.progress?.downloaded).toBe(0);
    act(() => emit("model-download", { model: "whisper", downloaded: 5, total: 10, done: false, error: null }));
    expect(result.current.progress?.downloaded).toBe(5);
    act(() => emit("model-download", { model: "whisper", downloaded: 10, total: 10, done: true, error: null }));
    expect(result.current.progress).toBeNull();
    expect(onDone).toHaveBeenCalledWith(expect.objectContaining({ model: "whisper", done: true }));
  });
  it("clears progress and returns the error when the request fails", async () => {
    invoke.mockRejectedValue("E_BUSY: another download runs");
    const { result } = renderHook(() => useModelDownload({ onDone: () => {} }));
    let failed: string | null = null;
    await act(async () => {
      failed = await result.current.start("x");
    });
    expect(failed).toBe("E_BUSY: another download runs");
    expect(result.current.progress).toBeNull();
  });
});

describe("useAction", () => {
  it("sets busy while running and stores the error text", async () => {
    const after = vi.fn();
    const { result } = renderHook(() => useAction({ after }));
    let resolve!: () => void;
    let p!: Promise<unknown>;
    act(() => {
      p = result.current.run(() => new Promise<void>((r) => (resolve = r)));
    });
    expect(result.current.busy).toBe(true);
    await act(async () => {
      resolve();
      await p;
    });
    expect(result.current.busy).toBe(false);
    expect(after).toHaveBeenCalledTimes(1);
    await act(async () => {
      expect(await result.current.run(() => Promise.reject(new Error("nope")))).toBeUndefined();
    });
    expect(result.current.error).toBe("nope");
    expect(after).toHaveBeenCalledTimes(2);
  });
  it("routes failures to onError when given", async () => {
    const onError = vi.fn();
    const { result } = renderHook(() => useAction({ onError }));
    await act(async () => {
      await result.current.run(() => Promise.reject("bad"));
    });
    expect(onError).toHaveBeenCalledWith("bad");
    expect(result.current.error).toBeNull();
  });
});
