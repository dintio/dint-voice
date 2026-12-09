// Auto-update via tauri-plugin-updater. Release artifacts and latest.json
// are published on GitHub releases (endpoint in tauri.conf.json).
import { useCallback, useEffect, useRef, useState } from "react";
import { check, type Update } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";
import { api, AUTO_CHECK_KEY, type AppInfo } from "./api";
import { errorText } from "./utils";

export type UpdateState =
  | { phase: "idle" }
  | { phase: "checking" }
  | { phase: "none"; checkedAt: Date }
  | { phase: "available"; update: Update }
  | { phase: "downloading"; update: Update; downloaded: number; total: number | null }
  | { phase: "installing"; update: Update }
  | { phase: "error"; message: string };

const STARTUP_DELAY_MS = 5000;

export function useUpdater(info: AppInfo | null) {
  const [state, setState] = useState<UpdateState>({ phase: "idle" });
  const [autoCheck, setAutoCheckState] = useState(true);
  const busy = useRef(false);

  useEffect(() => {
    api
      .getSettings([AUTO_CHECK_KEY])
      .then((s) => setAutoCheckState(s[AUTO_CHECK_KEY] !== false))
      .catch(() => {});
  }, []);

  /** `silent`: on error or no update, stay idle (startup check). */
  const runCheck = useCallback(async (silent: boolean) => {
    if (busy.current) return;
    busy.current = true;
    if (!silent) setState({ phase: "checking" });
    try {
      const update = await check();
      if (update) setState({ phase: "available", update });
      else if (!silent) setState({ phase: "none", checkedAt: new Date() });
    } catch (e) {
      console.warn("update check failed", e);
      if (!silent) setState({ phase: "error", message: errorText(e) });
    } finally {
      busy.current = false;
    }
  }, []);

  // Silent check shortly after startup.
  useEffect(() => {
    if (!info?.updateCheckAllowed) return;
    let cancelled = false;
    const timer = window.setTimeout(async () => {
      const s = await api.getSettings([AUTO_CHECK_KEY]).catch(() => ({}) as Record<string, unknown>);
      if (!cancelled && s[AUTO_CHECK_KEY] !== false) void runCheck(true);
    }, STARTUP_DELAY_MS);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [info?.updateCheckAllowed, runCheck]);

  const install = useCallback(async () => {
    if (state.phase !== "available") return;
    const { update } = state;
    let downloaded = 0;
    let total: number | null = null;
    setState({ phase: "downloading", update, downloaded, total });
    try {
      await update.downloadAndInstall((ev) => {
        if (ev.event === "Started") {
          total = ev.data.contentLength ?? null;
        } else if (ev.event === "Progress") {
          downloaded += ev.data.chunkLength;
        } else if (ev.event === "Finished") {
          setState({ phase: "installing", update });
          return;
        }
        setState({ phase: "downloading", update, downloaded, total });
      });
      await relaunch();
    } catch (e) {
      setState({ phase: "error", message: errorText(e) });
    }
  }, [state]);

  const setAutoCheck = useCallback(async (on: boolean) => {
    setAutoCheckState(on);
    await api.setSetting(AUTO_CHECK_KEY, on);
  }, []);

  const dismiss = useCallback(() => setState({ phase: "idle" }), []);

  return { state, check: () => runCheck(false), install, dismiss, autoCheck, setAutoCheck };
}

export type Updater = ReturnType<typeof useUpdater>;
