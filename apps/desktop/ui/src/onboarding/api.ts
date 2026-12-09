// Typed wrappers for the onboarding commands (apps/desktop/src/onboarding.rs).
import { invoke } from "@tauri-apps/api/core";

export type UiLanguage = "en" | "nl";
export const ONBOARDING_RESET_EVENT = "onboarding-reset";

export interface OnboardingState {
  completedStep: number;
  completed: boolean;
  version: number;
  language: UiLanguage | null;
}

export type PermissionId = "microphone" | "accessibility" | "screen" | "camera" | "notifications";
export type PermissionState = "granted" | "denied" | "not_determined" | "unsupported";

export interface PermissionStatus {
  id: PermissionId;
  required: boolean;
  state: PermissionState;
  settingsUrl: string | null;
  needsRestart: boolean;
}

export interface RecommendedSetup {
  tier: "low" | "medium" | "high";
  ramGb: number;
  live: string;
  accurate: string;
  alternatives: string[];
  languages: string[];
}

export const onboardingApi = {
  state: () => invoke<OnboardingState>("onboarding_state"),
  setStep: (step: number) => invoke<OnboardingState>("onboarding_set_step", { step }),
  finish: () => invoke<OnboardingState>("onboarding_finish"),
  reset: () => invoke<OnboardingState>("onboarding_reset"),
  setLanguage: (language: UiLanguage) => invoke<OnboardingState>("onboarding_set_language", { language }),
  permissions: () => invoke<PermissionStatus[]>("permissions_status"),
  requestPermission: (id: PermissionId) => invoke<PermissionStatus>("request_permission", { id }),
  openPermissionSettings: (id: PermissionId) => invoke<void>("open_permission_settings", { id }),
  recommendedSetup: (languages: string[]) => invoke<RecommendedSetup>("recommended_setup", { languages }),
};

export function defaultUiLanguage(): UiLanguage {
  return (navigator.language || "en").toLowerCase().startsWith("nl") ? "nl" : "en";
}
