import { useEffect, useRef } from "react";
import { timecode } from "../api/media";
import type { LiveSegment, Segment } from "../api/meetings";

/** Transcript with clickable timestamps; the segment under `currentMs` is highlighted. */
export function TranscriptView(props: { segments: Segment[]; currentMs: number; onSeek: (ms: number) => void }) {
  const activeRef = useRef<HTMLDivElement>(null);
  const active = props.segments.findIndex((s) => props.currentMs >= s.startMs && props.currentMs < s.endMs);

  useEffect(() => {
    activeRef.current?.scrollIntoView({ block: "nearest", behavior: "smooth" });
  }, [active]);

  if (props.segments.length === 0) return <p className="muted">No transcript yet.</p>;

  return (
    <div className="transcript">
      {props.segments.map((s, i) => (
        <div
          key={s.id}
          ref={i === active ? activeRef : undefined}
          className={`segment${i === active ? " active" : ""}`}
          onClick={() => props.onSeek(s.startMs)}
        >
          <button className="btn ghost small segment-time" title="Play from here">
            {timecode(s.startMs)}
          </button>
          <div className="segment-body">
            {s.speaker && <span className="segment-speaker">{s.speaker}</span>}
            <span className="selectable">{s.text}</span>
          </div>
        </div>
      ))}
    </div>
  );
}

/** Live draft transcript during recording: appends, autoscrolls unless the user scrolled up. */
export function LiveTranscript({ segments }: { segments: LiveSegment[] }) {
  const box = useRef<HTMLDivElement>(null);
  const stick = useRef(true);

  useEffect(() => {
    const el = box.current;
    if (el && stick.current) el.scrollTop = el.scrollHeight;
  }, [segments.length]);

  return (
    <div
      className="transcript live-transcript"
      ref={box}
      onScroll={(e) => {
        const el = e.currentTarget;
        stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 40;
      }}
    >
      {segments.length === 0 ? (
        <p className="muted small">Listening… text appears here every few seconds.</p>
      ) : (
        segments.map((s) => (
          <div key={s.id} className="segment draft">
            <span className="segment-time muted small">{timecode(s.startMs)}</span>
            <div className="segment-body">
              {s.speaker && <span className="segment-speaker">{s.speaker}</span>}
              <span className="selectable">{s.text}</span>
            </div>
          </div>
        ))
      )}
    </div>
  );
}
