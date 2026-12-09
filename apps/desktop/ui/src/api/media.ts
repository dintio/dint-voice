// Typed wrappers for the media commands (apps/desktop/src/media.rs).
import { convertFileSrc } from "@tauri-apps/api/core";
import type { CameraDevice, CameraStatus, PickedRegion, RetentionResult, StorageInfo, Waveform } from "../gen/types";
import { invoke } from "../ipc";

export type { CameraDevice, CameraStatus, PickedRegion, RetentionResult, StorageInfo, Waveform } from "../gen/types";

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

/** Playback URL for a media path relative to the data dir (served by `dint-media://`). */
export function mediaUrl(path: string): string {
  return convertFileSrc(path, "dint-media");
}
