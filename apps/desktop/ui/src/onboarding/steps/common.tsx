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
  return error ? <div className="error-text small">{error}</div> : null;
}
