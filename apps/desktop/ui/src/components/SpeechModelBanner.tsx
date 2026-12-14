import { useCallback, useEffect, useState } from "react";
import { api, type DictationSetup } from "../api";
import { aiApi } from "../api/ai";
import { speechModelNotice } from "../api/speechModel";
import { downloadPercent, useModelDownload, useTauriEvent } from "../hooks";
import { errorText } from "../utils";

/** Window event: the dictation setup changed in this window (model picked). */
export const SETUP_CHANGED = "dint:dictation-setup-changed";

const gb = (n: number) => `${(n / 1e9).toFixed(1)} GB`;

/**
 * Shown on every page while no speech model is downloaded: without one,
 * dictation and meeting transcription fail. Offers the download (or an
 * already downloaded model) right here.
 */
export function SpeechModelBanner({ onOpenSettings }: { onOpenSettings: () => void }) {
  const [setup, setSetup] = useState<DictationSetup | null>(null);
  const [cloudStt, setCloudStt] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const reload = useCallback(() => {
    api.dictationSetup().then(setSetup).catch((e) => setError(errorText(e)));
    aiApi
      .get()
      .then((a) => setCloudStt(a.settings.sttEngine === "cloud" && a.settings.sttConsent))
      .catch(() => {});
  }, []);
  useEffect(reload, [reload]);
  useTauriEvent("ai-changed", reload);
  // Back from System Settings, or a model picked in Settings → Dictation.
  useEffect(() => {
    window.addEventListener("focus", reload);
    window.addEventListener(SETUP_CHANGED, reload);
    return () => {
      window.removeEventListener("focus", reload);
      window.removeEventListener(SETUP_CHANGED, reload);
    };
  }, [reload]);

  const { progress, start } = useModelDownload({
    // Speech models only (not the diarization model from Settings → Recording).
    accept: (id) => !!setup?.models.some((m) => m.id === id),
    onDone: (p) => {
      if (p.error) setError(`Download failed: ${p.error}`);
      reload();
    },
  });

  const notice = setup && speechModelNotice(setup, cloudStt);
  if (!notice) return null;

  const download = async () => {
    if (!notice.model) return onOpenSettings();
    setError(null);
    const failed = await start(notice.model.id, true);
    if (failed) setError(failed);
  };
  const useInstalled = async () => {
    if (!notice.installed) return;
    try {
      setError(null);
      await api.setSetting("dictation.model", notice.installed.id);
      setSetup(await api.applyDictationSettings());
      window.dispatchEvent(new Event(SETUP_CHANGED));
    } catch (e) {
      setError(errorText(e));
    }
  };

  const busy = !!progress || notice.kind === "downloading";
  const downloadingName =
    setup.models.find((m) => m.id === (progress?.model ?? setup.downloadingModel))?.name ?? notice.model?.name;
  const pct = progress ? downloadPercent(progress) : null;
  return (
    <div className="banner banner-warn" role="alert">
      <span>
        {busy ? (
          <>
            Downloading speech model <strong>{downloadingName}</strong>
            {pct !== null ? ` (${pct}%)` : "…"} Dictation and meetings can't be transcribed until it's done.
          </>
        ) : (
          <>
            <strong>No speech model downloaded.</strong> Dictation and meetings can't be transcribed until you
            download one.
          </>
        )}
        {error && <span className="error-text"> {error}</span>}
      </span>
      <span className="spacer" />
      {!busy && notice.installed && (
        <button className="btn" onClick={useInstalled}>
          Use {notice.installed.name}
        </button>
      )}
      {!busy && notice.model && (
        <button className="btn primary" onClick={download}>
          Download {notice.model.name} ({gb(notice.model.sizeBytes)})
        </button>
      )}
      {busy && progress && (
        <button className="btn ghost" onClick={() => api.cancelDownload()}>
          Cancel
        </button>
      )}
      <button className="btn ghost" onClick={onOpenSettings}>
        Choose model
      </button>
    </div>
  );
}
