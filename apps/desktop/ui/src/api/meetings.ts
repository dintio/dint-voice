// Typed wrappers for the meeting and screen-recording commands (apps/desktop/src/meetings.rs).
import { invoke } from "@tauri-apps/api/core";

export const MEETING_STATUS_EVENT = "meeting-status";
export const MEETING_FINISHED_EVENT = "meeting-finished";
export const SCREEN_STATUS_EVENT = "screen-status";
export const SCREEN_FINISHED_EVENT = "screen-finished";
export const MEETING_TRANSCRIPT_EVENT = "meeting-transcript";
export const MIC_DEVICE_KEY = "recording.mic_device";
export const SYSTEM_AUDIO_KEY = "recording.system_audio";
export const LIVE_TRANSCRIPT_KEY = "meetings.live_transcript";
export const DIARIZE_KEY = "meetings.diarize";

export type ExportFormat = "md" | "txt" | "srt" | "vtt" | "json";
export const EXPORT_FORMATS: { id: ExportFormat; label: string }[] = [
  { id: "md", label: "Markdown" },
  { id: "txt", label: "Text" },
  { id: "srt", label: "Subtitles (SRT)" },
  { id: "vtt", label: "Subtitles (WebVTT)" },
  { id: "json", label: "JSON" },
];

export interface MeetingStatus {
  /** idle | arming | recording | paused | finalizing | processing | done | failed */
  state: string;
  meetingId?: string | null;
  elapsedMs?: number;
  level?: number;
  /** Level 0..1 per recording audio track. */
  levels?: TrackLevel[];
  paused?: boolean;
  warnings?: string[];
  /** No system-audio track is recording. */
  micOnly?: boolean;
  liveTranscript?: boolean;
  /** [done, total] chunks while transcribing. */
  progress?: [number, number];
}

export interface TrackLevel {
  track: "microphone" | "system";
  level: number;
}

/** `system_audio_status`: availability plus the `recording.system_audio` setting. */
export interface SystemAudioStatus {
  state: "available" | "needs_permission" | "unsupported";
  message?: string;
  enabled: boolean;
}

/** Draft segment of the live transcript (`meeting-transcript`). */
export interface LiveSegment {
  id: string;
  startMs: number;
  endMs: number;
  track: string;
  speaker: string | null;
  text: string;
  final: boolean;
}

export interface LiveTranscriptEvent {
  meetingId: string;
  segments: LiveSegment[];
}

export interface Segment {
  id: string;
  startMs: number;
  endMs: number;
  track: string;
  speaker: string | null;
  /** Diarized speaker id (see `MeetingDetail.speakers`). */
  speakerId: string | null;
  text: string;
}

/** A diarized speaker of one meeting. */
export interface Speaker {
  id: string;
  /** Diarization label, e.g. "S1". */
  label: string;
  /** Shown name: the user's name or "Speaker 1". */
  name: string;
  displayName: string | null;
}

export interface MeetingAudio {
  id: string;
  track: string;
  mediaPath: string;
  durationMs: number;
  exists: boolean;
}

export interface MeetingDetail {
  id: string;
  title: string;
  startedAt: string;
  endedAt: string | null;
  status: "recording" | "processing" | "ready" | "interrupted" | "failed";
  source: "desktop" | "phone" | "import";
  notes: string;
  segments: Segment[];
  speakers: Speaker[];
  audio: MeetingAudio[];
}

export interface Device {
  id: string;
  name: string;
  isDefault: boolean;
}

export interface RecordingInfo {
  micDevices: Device[];
  systemAudio: boolean;
  ffmpeg: string | null;
  screenSupported: boolean;
  videoDir: string;
  /** Speaker detection model. */
  diarize: { model: string; name: string; sizeBytes: number; installed: boolean; downloading: boolean };
}

export interface ScreenTarget {
  id: string;
  kind: "display" | "window" | "webcam";
  name: string;
  app: string | null;
  width: number;
  height: number;
}

export interface ScreenStatus {
  state: string;
  recordingId?: string | null;
  elapsedMs: number;
  level: number;
  paused: boolean;
  droppedFrames: number;
  error?: string | null;
}

export interface ScreenRecording {
  id: string;
  startedAt: string;
  durationMs: number;
  state: string;
  recovered: boolean;
  mediaPath: string | null;
  width: number;
  height: number;
  bytes: number;
  meetingId: string | null;
}

export interface Region {
  x: number;
  y: number;
  width: number;
  height: number;
}

export const meetingsApi = {
  start: () => invoke<string>("meeting_start"),
  stop: () => invoke<void>("meeting_stop"),
  pause: (paused: boolean) => invoke<void>("meeting_pause", { paused }),
  status: () => invoke<MeetingStatus>("meeting_status"),
  get: (id: string) => invoke<MeetingDetail>("get_meeting", { id }),
  /** Name a diarized speaker; an empty name restores "Speaker N". */
  renameSpeaker: (meetingId: string, speakerId: string, name: string) =>
    invoke<void>("rename_speaker", { meetingId, speakerId, name: name.trim() || null }),
  update: (id: string, title: string, notes?: string) => invoke<void>("update_meeting", { id, title, notes }),
  remove: (id: string) => invoke<void>("delete_meeting", { id }),
  /** Opens a file dialog when `path` is omitted. Returns the new meeting id. */
  importAudio: (path?: string) => invoke<string | null>("import_audio", { path: path ?? null }),
  recover: (id: string) => invoke<void>("recover_meeting", { id }),
  /** Native save dialog; returns the saved path. */
  exportMeeting: (id: string, format: ExportFormat) => invoke<string | null>("export_meeting", { id, format }),
  info: () => invoke<RecordingInfo>("recording_info"),
  systemAudioStatus: () => invoke<SystemAudioStatus>("system_audio_status"),
  screenTargets: () => invoke<ScreenTarget[]>("screen_targets"),
  screenStart: (targetId: string, region?: Region | null) => invoke<string>("screen_start", { targetId, region: region ?? null }),
  screenStop: () => invoke<void>("screen_stop"),
  screenPause: (paused: boolean) => invoke<void>("screen_pause", { paused }),
  screenStatus: () => invoke<ScreenStatus>("screen_status"),
  listRecordings: () => invoke<ScreenRecording[]>("list_recordings"),
  transcribeRecording: (id: string) => invoke<string>("transcribe_recording", { id }),
  deleteRecording: (id: string) => invoke<void>("delete_recording_files", { id }),
  openScreenPermission: () => invoke<void>("open_screen_permission"),
};

export const ACTIVE_STATES = ["arming", "recording", "paused", "finalizing"];
