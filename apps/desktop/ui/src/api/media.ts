// Typed wrappers for the media commands (apps/desktop/src/media.rs).
import { convertFileSrc, invoke } from "@tauri-apps/api/core";

export interface Waveform {
  durationMs: number;
  /** [min, max] pairs in -1..1 */
  peaks: [number, number][];
}

export interface StorageInfo {
  freeBytes: number | null;
  audioDir: string;
  videoDir: string;
}

export interface RetentionResult {
  deletedFiles: number;
  freedBytes: number;
  freeBytes: number | null;
  lowDisk: boolean;
}

export const mediaApi = {
  /** `path` is relative to the data dir, e.g. `audio/2026/12/<id>-microphone.wav`. */
  waveform: (path: string, width: number) => invoke<Waveform>("waveform", { path, width }),
  storageInfo: () => invoke<StorageInfo>("storage_info"),
  runRetention: () => invoke<RetentionResult>("run_retention_now"),
};

/** Playback URL for a media path relative to the data dir (served by `dint-media://`). */
export function mediaUrl(path: string): string {
  return convertFileSrc(path, "dint-media");
}

export function formatBytes(n: number | null | undefined): string {
  if (n == null) return "–";
  if (n < 1024 * 1024) return `${Math.round(n / 1024)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  return `${(n / 1024 / 1024 / 1024).toFixed(1)} GB`;
}

/** mm:ss or h:mm:ss */
export function timecode(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const pad = (n: number) => String(n).padStart(2, "0");
  const h = Math.floor(s / 3600);
  return h > 0 ? `${h}:${pad(Math.floor(s / 60) % 60)}:${pad(s % 60)}` : `${pad(Math.floor(s / 60))}:${pad(s % 60)}`;
}
