import { useEffect, useRef, useState } from "react";
import { isFfmpegMissing, mediaApi, type Waveform as WaveformData } from "../api/media";
import { errorText, stripCode } from "../utils";

/**
 * Canvas waveform with progress and click-to-seek. `path` is a media path
 * (`audio/…` or `video/…`, any format; non-WAV files are decoded by ffmpeg).
 */
export function Waveform(props: { path: string; currentMs: number; durationMs: number; onSeek: (ms: number) => void }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const [data, setData] = useState<WaveformData | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    setData(null);
    setError(null);
    mediaApi
      .waveform(props.path, 800)
      .then((d) => alive && setData(d))
      .catch((e) => alive && setError(errorText(e)));
    return () => {
      alive = false;
    };
  }, [props.path]);

  const duration = props.durationMs || data?.durationMs || 0;

  useEffect(() => {
    const c = canvas.current;
    if (!c || !data) return;
    const dpr = window.devicePixelRatio || 1;
    const w = c.clientWidth;
    const h = c.clientHeight;
    c.width = Math.round(w * dpr);
    c.height = Math.round(h * dpr);
    const ctx = c.getContext("2d");
    if (!ctx) return;
    ctx.scale(dpr, dpr);
    ctx.clearRect(0, 0, w, h);
    const styles = getComputedStyle(c);
    const played = styles.getPropertyValue("--accent").trim() || "#3b82f6";
    const rest = styles.getPropertyValue("--muted").trim() || "#999";
    const progressX = duration > 0 ? (props.currentMs / duration) * w : 0;
    const n = data.peaks.length;
    const bar = w / Math.max(1, n);
    const mid = h / 2;
    data.peaks.forEach(([min, max], i) => {
      const x = i * bar;
      ctx.fillStyle = x <= progressX ? played : rest;
      const top = mid - Math.max(0.5, max * mid);
      const bottom = mid - Math.min(-0.5, min * mid);
      ctx.fillRect(x, top, Math.max(1, bar - 0.5), bottom - top);
    });
  }, [data, props.currentMs, duration]);

  if (error)
    return (
      <div className="muted small waveform-status">
        {isFfmpegMissing(error) ? stripCode(error) : `Waveform unavailable: ${error}`}
      </div>
    );
  if (!data) return <div className="muted small waveform-status">Loading waveform…</div>;

  return (
    <canvas
      ref={canvas}
      className="waveform"
      role="slider"
      aria-label="Seek"
      aria-valuemin={0}
      aria-valuemax={duration}
      aria-valuenow={props.currentMs}
      onClick={(e) => {
        const r = e.currentTarget.getBoundingClientRect();
        if (duration > 0) props.onSeek(((e.clientX - r.left) / r.width) * duration);
      }}
    />
  );
}
