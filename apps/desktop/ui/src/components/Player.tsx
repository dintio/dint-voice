import { forwardRef, useImperativeHandle, useRef } from "react";
import { mediaUrl } from "../api/media";

export interface PlayerHandle {
  seek: (ms: number) => void;
  play: () => void;
}

/** Audio/video player over `dint-media://`. `path` is relative to the data dir. */
export const Player = forwardRef<
  PlayerHandle,
  { path: string; video?: boolean; onTime?: (ms: number) => void; onDuration?: (ms: number) => void }
>(function Player(props, ref) {
  const el = useRef<HTMLMediaElement | null>(null);
  useImperativeHandle(ref, () => ({
    seek: (ms) => {
      if (el.current) el.current.currentTime = ms / 1000;
    },
    play: () => void el.current?.play(),
  }));
  const common = {
    src: mediaUrl(props.path),
    controls: true,
    preload: "metadata" as const,
    onTimeUpdate: (e: React.SyntheticEvent<HTMLMediaElement>) => props.onTime?.(e.currentTarget.currentTime * 1000),
    onLoadedMetadata: (e: React.SyntheticEvent<HTMLMediaElement>) => {
      const d = e.currentTarget.duration;
      if (Number.isFinite(d)) props.onDuration?.(d * 1000);
    },
  };
  return props.video ? (
    <video className="player video" ref={(v) => void (el.current = v)} {...common} />
  ) : (
    <audio className="player" ref={(a) => void (el.current = a)} {...common} />
  );
});
