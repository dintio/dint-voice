import { forwardRef, useImperativeHandle, useRef, useState } from "react";
import { mediaUrl } from "../api/media";
import { Waveform } from "./Waveform";

export interface PlayerHandle {
  seek: (ms: number) => void;
  play: () => void;
}

/**
 * Audio/video player over `dint-media://`. `path` is relative to the data dir.
 * With `waveform`, a seekable waveform of the audio track is drawn below
 * (works for every format; non-WAV files are decoded by ffmpeg).
 */
export const Player = forwardRef<
  PlayerHandle,
  {
    path: string;
    video?: boolean;
    waveform?: boolean;
    onTime?: (ms: number) => void;
    onDuration?: (ms: number) => void;
  }
>(function Player(props, ref) {
  const el = useRef<HTMLMediaElement | null>(null);
  const [time, setTime] = useState(0);
  const [duration, setDuration] = useState(0);
  const seek = (ms: number) => {
    if (el.current) el.current.currentTime = ms / 1000;
  };
  useImperativeHandle(ref, () => ({
    seek,
    play: () => void el.current?.play(),
  }));
  const common = {
    src: mediaUrl(props.path),
    controls: true,
    preload: "metadata" as const,
    onTimeUpdate: (e: React.SyntheticEvent<HTMLMediaElement>) => {
      const ms = e.currentTarget.currentTime * 1000;
      setTime(ms);
      props.onTime?.(ms);
    },
    onLoadedMetadata: (e: React.SyntheticEvent<HTMLMediaElement>) => {
      const d = e.currentTarget.duration;
      if (Number.isFinite(d)) {
        setDuration(d * 1000);
        props.onDuration?.(d * 1000);
      }
    },
  };
  const media = props.video ? (
    <video className="player video" ref={(v) => void (el.current = v)} {...common} />
  ) : (
    <audio className="player" ref={(a) => void (el.current = a)} {...common} />
  );
  if (!props.waveform) return media;
  return (
    <div className="player-with-waveform">
      {media}
      <Waveform path={props.path} currentMs={time} durationMs={duration} onSeek={seek} />
    </div>
  );
});
