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

export const CAMERA_STATUS_EVENT = "camera-status";
export const CAMERA_FINISHED_EVENT = "camera-finished";

export interface CameraDevice {
  id: string;
  name: string;
}

export interface CameraStatus {
  state: string;
  recordingId?: string | null;
  elapsedMs: number;
  /** Microphone level 0..1. */
  level: number;
  bytes: number;
  error?: string | null;
}

/** A region picked on a display: points relative to the display, plus its size in pixels. */
export interface PickedRegion {
  x: number;
  y: number;
  width: number;
  height: number;
  pixelWidth: number;
  pixelHeight: number;
}

/** Rectangle in window points sent by the region picker. */
export interface RegionRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export const mediaApi = {
  /** `path` is relative to the data dir, e.g. `audio/2026/12/<id>-microphone.wav` or `video/…/x.mp4` (any format). */
  waveform: (path: string, width: number) => invoke<Waveform>("waveform", { path, width }),
  storageInfo: () => invoke<StorageInfo>("storage_info"),
  runRetention: () => invoke<RetentionResult>("run_retention_now"),
  cameraDevices: () => invoke<CameraDevice[]>("camera_devices"),
  /** `size` like "1280x720". Returns the recording id. */
  cameraStart: (device: string, fps?: number, size?: string) =>
    invoke<string>("camera_start", { device, fps: fps ?? null, size: size ?? null }),
  cameraStop: () => invoke<void>("camera_stop"),
  cameraStatus: () => invoke<CameraStatus>("camera_status"),
  openCameraPermission: () => invoke<void>("open_camera_permission"),
  /** Opens the picker over a display (`display:<n>`); resolves with the region or null when cancelled. */
  regionPick: (displayId: string) => invoke<PickedRegion | null>("region_pick", { displayId }),
  /** Used by the region window only. */
  regionDone: (rect: RegionRect | null) => invoke<void>("region_done", { rect }),
};

/** True when an error from `waveform` means ffmpeg is not installed. */
export function isFfmpegMissing(message: string): boolean {
  return message.includes("E_FFMPEG_MISSING");
}

/** Strip a leading `E_CODE: ` from backend error messages. */
export function stripCode(message: string): string {
  return message.replace(/^E_[A-Z_]+:\s*/, "");
}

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
