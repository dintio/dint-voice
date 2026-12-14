// Whether dictation and meetings can be transcribed: a speech model must be
// downloaded (or cloud speech-to-text chosen). Pure helpers; tested.
import type { DictationSetup, FinishedPayload, MeetingStatus, SpeechModel } from "../gen/types";
import { IDLE_MEETING } from "./meetings";

export interface SpeechModelNotice {
  /** `missing`: nothing to transcribe with; `downloading`: it is on its way. */
  kind: "missing" | "downloading";
  /** The selected speech model (the one to download). */
  model: SpeechModel | null;
  /** An already downloaded model that can be used instead. */
  installed: SpeechModel | null;
}

/**
 * `null` when transcription works; otherwise what to tell the user.
 * `cloudStt` mirrors the backend's `wants_cloud_stt` (engine "cloud" + consent);
 * the backend also needs the cloud engine registered, which the UI can't see.
 */
export function speechModelNotice(setup: DictationSetup, cloudStt: boolean): SpeechModelNotice | null {
  if (setup.modelInstalled || cloudStt) return null;
  const model = setup.models.find((m) => m.id === setup.model) ?? null;
  const installed = setup.models.find((m) => m.installed) ?? null;
  const downloading = !!setup.downloadingModel && setup.models.some((m) => m.id === setup.downloadingModel);
  return { kind: downloading ? "downloading" : "missing", model, installed };
}

/**
 * Meeting status after a `meeting-finished` event: the "Transcribing…"
 * banner of that meeting ends (ready or failed). Only progress events carry
 * the processing state, so nothing else would clear it.
 */
export function afterMeetingFinished(status: MeetingStatus, payload: FinishedPayload): MeetingStatus {
  if (status.state !== "processing" || payload.state === "processing") return status;
  if (status.meetingId && status.meetingId !== payload.id) return status;
  return IDLE_MEETING;
}
