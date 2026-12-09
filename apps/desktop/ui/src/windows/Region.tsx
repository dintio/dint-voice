import { useCallback, useEffect, useRef, useState } from "react";
import { mediaApi, type RegionRect } from "../api/media";

const MIN = 16;

interface Drag {
  x0: number;
  y0: number;
  x1: number;
  y1: number;
}

function normalize(d: Drag): RegionRect {
  return {
    x: Math.min(d.x0, d.x1),
    y: Math.min(d.y0, d.y1),
    width: Math.abs(d.x1 - d.x0),
    height: Math.abs(d.y1 - d.y0),
  };
}

/**
 * Region picker (`index.html#/region?display=<id>`): a transparent, fullscreen
 * window over one display. Drag a rectangle; Enter or double-click confirms,
 * Escape cancels. The rectangle is sent in window points via `region_done`.
 */
export function RegionWindow() {
  const [drag, setDrag] = useState<Drag | null>(null);
  const [dragging, setDragging] = useState(false);
  const sent = useRef(false);
  const rect = drag ? normalize(drag) : null;
  const valid = !!rect && rect.width >= MIN && rect.height >= MIN;
  const dpr = window.devicePixelRatio || 1;

  const finish = useCallback((r: RegionRect | null) => {
    if (sent.current) return;
    sent.current = true;
    mediaApi.regionDone(r).catch(() => {
      sent.current = false;
    });
  }, []);

  useEffect(() => {
    document.documentElement.classList.add("region-root");
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        finish(null);
      } else if (e.key === "Enter" && rect && valid) {
        e.preventDefault();
        finish(rect);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [finish, rect, valid]);

  const inside = (e: React.MouseEvent) =>
    !!rect && e.clientX >= rect.x && e.clientX <= rect.x + rect.width && e.clientY >= rect.y && e.clientY <= rect.y + rect.height;

  return (
    <div
      className="region-picker"
      onMouseDown={(e) => {
        if (e.button !== 0 || e.detail > 1) return;
        setDrag({ x0: e.clientX, y0: e.clientY, x1: e.clientX, y1: e.clientY });
        setDragging(true);
      }}
      onMouseMove={(e) => dragging && setDrag((d) => (d ? { ...d, x1: e.clientX, y1: e.clientY } : d))}
      onMouseUp={() => setDragging(false)}
      onDoubleClick={(e) => {
        if (rect && valid && inside(e)) finish(rect);
      }}
      onContextMenu={(e) => {
        e.preventDefault();
        finish(null);
      }}
    >
      {rect ? (
        <>
          {/* Four dim panels around the selection; the selection stays clear. */}
          <div className="region-dim" style={{ left: 0, top: 0, right: 0, height: rect.y }} />
          <div className="region-dim" style={{ left: 0, top: rect.y + rect.height, right: 0, bottom: 0 }} />
          <div className="region-dim" style={{ left: 0, top: rect.y, width: rect.x, height: rect.height }} />
          <div className="region-dim" style={{ left: rect.x + rect.width, top: rect.y, right: 0, height: rect.height }} />
          <div className={`region-box${valid ? "" : " invalid"}`} style={{ left: rect.x, top: rect.y, width: rect.width, height: rect.height }}>
            <span className="region-size">
              {Math.round(rect.width * dpr)} × {Math.round(rect.height * dpr)} px
            </span>
          </div>
        </>
      ) : (
        <div className="region-dim" style={{ inset: 0 }} />
      )}
      <div className="region-hint">
        {rect && valid && !dragging ? "Enter or double-click to confirm · Esc to cancel" : "Drag to select a region · Esc to cancel"}
        <div className="region-actions">
          <button
            className="btn small primary"
            disabled={!valid || dragging}
            onMouseDown={(e) => e.stopPropagation()}
            onClick={() => rect && valid && finish(rect)}
          >
            Use region
          </button>
          <button className="btn small" onMouseDown={(e) => e.stopPropagation()} onClick={() => finish(null)}>
            Cancel
          </button>
        </div>
      </div>
    </div>
  );
}
