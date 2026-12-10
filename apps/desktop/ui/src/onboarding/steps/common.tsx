// Shared bits of the onboarding steps.
import { useCallback, useState } from "react";
import type { UiLanguage } from "../api";
import { useI18n } from "../i18n";
import { errorText } from "../../utils";

export interface StepProps {
  lang: UiLanguage;
  setLang: (l: UiLanguage) => void;
  /** Enable/disable the Next button (reset to enabled on every step change). */
  setCanNext: (ok: boolean) => void;
  next: () => void;
}

export const LANGUAGES_KEY = "dictation.languages";
export const MODEL_KEY = "dictation.model";
export const gb = (n: number) => `${(n / 1e9).toFixed(1)} GB`;

export function useError() {
  const { t } = useI18n();
  const [error, setError] = useState<string | null>(null);
  const report = useCallback((e: unknown) => setError(t("common.error", { e: errorText(e) })), [t]);
  return { error, setError, report };
}

export function ErrorLine({ error }: { error: string | null }) {
  return error ? (
    <div className="onb-error error-text small" role="alert">
      {error}
    </div>
  ) : null;
}

/** Small line icons (24px grid, stroke = currentColor). */
const ICON_PATHS = {
  check: "M5 12.5l4.5 4.5L19 7.5",
  lock: "M7 11V8a5 5 0 0 1 10 0v3M5.5 11h13v9.5h-13z",
  microphone: "M9 3h6v11H9zM5 11a7 7 0 0 0 14 0M12 18v3",
  accessibility: "M3 6.5h18v11H3zM7 10h.01M11 10h.01M15 10h.01M7.5 14h9",
  screen: "M3 4.5h18v12H3zM8 20.5h8M12 16.5v4",
  camera: "M3 7.5h12v10H3zM15 11l6-3.5v10L15 14",
  notifications: "M6 16V11a6 6 0 0 1 12 0v5l1.5 2h-15zM10 20.5h4",
} as const;

export function Icon({ name }: { name: keyof typeof ICON_PATHS }) {
  return (
    <svg className="onb-icon" viewBox="0 0 24 24" aria-hidden focusable="false">
      <path d={ICON_PATHS[name]} />
    </svg>
  );
}
