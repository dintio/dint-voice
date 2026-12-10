// Typed wrappers for the onboarding commands (apps/desktop/src/onboarding.rs).
import type { OnboardingState, PermissionId, PermissionStatus, RecommendedSetup } from "../gen/types";
import { invoke } from "../ipc";

/** ISO 639 language code (`en`, `nl`, `de`). Languages without translations show English text. */
export type UiLanguage = string;
export type { OnboardingState, PermissionId, PermissionState, PermissionStatus, RecommendedSetup } from "../gen/types";

export const onboardingApi = {
  state: () => invoke<OnboardingState>("onboarding_state"),
  setStep: (step: number) => invoke<OnboardingState>("onboarding_set_step", { step }),
  finish: () => invoke<OnboardingState>("onboarding_finish"),
  reset: () => invoke<OnboardingState>("onboarding_reset"),
  setLanguage: (language: UiLanguage) => invoke<OnboardingState>("onboarding_set_language", { language }),
  deviceLanguages: () => invoke<string[]>("device_languages"),
  permissions: () => invoke<PermissionStatus[]>("permissions_status"),
  requestPermission: (id: PermissionId) => invoke<PermissionStatus>("request_permission", { id }),
  openPermissionSettings: (id: PermissionId) => invoke<void>("open_permission_settings", { id }),
  recommendedSetup: (languages: string[]) => invoke<RecommendedSetup>("recommended_setup", { languages }),
};

/** Base language code of a BCP-47-ish locale (`nl-BE` → `nl`), or null when invalid. */
export function baseLanguage(locale: string): string | null {
  const base = locale.trim().split(/[-_.@]/)[0].toLowerCase();
  return /^[a-z]{2,3}$/.test(base) ? base : null;
}

/** Unique base codes of the given locales, order kept. */
export function baseLanguages(locales: readonly string[]): string[] {
  return [...new Set(locales.map(baseLanguage).filter((l): l is string => l !== null))];
}

/** The WebView's languages (mirrors the OS preference list). */
export function browserLanguages(): string[] {
  return baseLanguages(navigator.languages?.length ? navigator.languages : [navigator.language || "en"]);
}

/** First device language the app has strings for, else English. */
export function defaultUiLanguage(translated: readonly string[]): UiLanguage {
  return browserLanguages().find((l) => translated.includes(l)) ?? "en";
}
