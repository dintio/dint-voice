import { useEffect, useRef } from "react";
import { timecode } from "../api/media";
import type { Segment } from "../api/meetings";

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
