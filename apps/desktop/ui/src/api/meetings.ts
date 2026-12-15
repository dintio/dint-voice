// Typed wrappers for the meeting and screen-recording commands (apps/desktop/src/meetings.rs).
import type {
  Anchor,
  LiveSegment,
  LiveTranscriptEvent,
  MeetingDetail,
  MeetingStatus,
  RecordingInfo,
  Region,
  ScreenRecording,
  ScreenStatus,
  ScreenTarget,
  SystemAudioPermission,
  SystemAudioStatus,
} from "../gen/types";
import { invoke } from "../ipc";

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

export type {
  Device,
  LiveSegment,
  LiveTranscriptEvent,
  MeetingAudio,
  MeetingDetail,
  MeetingStatus,
  RecordingInfo,
  Region,
  ScreenRecording,
  ScreenStatus,
  ScreenTarget,
  Segment,
  Speaker,
  SystemAudioPermission,
  SystemAudioStatus,
  TrackLevel,
} from "../gen/types";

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
  /** Shows the OS prompt for system audio (macOS 14.2+: "System Audio Recording Only"). */
  requestSystemAudioPermission: () => invoke<SystemAudioPermission>("request_system_audio_permission"),
  /** Record only the system audio (no microphone); transcribed like a meeting. */
  startSystemAudio: () => invoke<string>("system_audio_start"),
  screenTargets: () => invoke<ScreenTarget[]>("screen_targets"),
  screenStart: (targetId: string, region?: Region | null) => invoke<string>("screen_start", { targetId, region: region ?? null }),
  screenStop: () => invoke<void>("screen_stop"),
  screenPause: (paused: boolean) => invoke<void>("screen_pause", { paused }),
  screenStatus: () => invoke<ScreenStatus>("screen_status"),
  listRecordings: () => invoke<ScreenRecording[]>("list_recordings"),
  transcribeRecording: (id: string) => invoke<string>("transcribe_recording", { id }),
  deleteRecording: (id: string) => invoke<void>("delete_recording_files", { id }),
  /** Native save dialog; copies the video there and returns the path (`null` = cancelled). */
  saveRecording: (id: string) => invoke<string | null>("save_recording", { id }),
  /** macOS share sheet (AirDrop, Mail, Messages, …) next to `anchor` (CSS px of this window). */
  shareRecording: (id: string, anchor: Anchor) => invoke<void>("share_recording", { id, anchor }),
  /** Native save dialog for the meeting's audio (all tracks mixed; M4A, or WAV without ffmpeg). */
  saveAudio: (id: string) => invoke<string | null>("save_meeting_audio", { id }),
  /** Share sheet for the meeting's audio (all tracks mixed). */
  shareAudio: (id: string, anchor: Anchor) => invoke<void>("share_meeting_audio", { id, anchor }),
  /** Share sheet for the transcript (and summary) as text. */
  shareTranscript: (id: string, anchor: Anchor) => invoke<void>("share_meeting_transcript", { id, anchor }),
  openScreenPermission: () => invoke<void>("open_screen_permission"),
};

export const ACTIVE_STATES = ["arming", "recording", "paused", "finalizing"];

export const IDLE_MEETING: MeetingStatus = {
  state: "idle",
  meetingId: null,
  elapsedMs: 0,
  level: 0,
  levels: [],
  paused: false,
  warnings: [],
  micOnly: false,
  systemOnly: false,
  liveTranscript: false,
};

/** Live draft transcript of the running meeting. */
export interface LiveTranscript {
  meetingId: string | null;
  segments: LiveSegment[];
}

export const EMPTY_LIVE: LiveTranscript = { meetingId: null, segments: [] };

/**
 * Fold a `meeting-transcript` event into the live transcript: a new meeting
 * starts over, already-seen segment ids are kept as they are, and the result
 * is ordered by start time.
 */
export function mergeLive(prev: LiveTranscript, event: LiveTranscriptEvent): LiveTranscript {
  const { meetingId, segments } = event;
  const base = prev.meetingId === meetingId ? prev.segments : [];
  const seen = new Set(base.map((s) => s.id));
  const merged = [...base, ...segments.filter((s) => !seen.has(s.id))];
  merged.sort((a, b) => a.startMs - b.startMs);
  return { meetingId, segments: merged };
}
