import { memo, useEffect, useMemo, useRef, useState } from "react";
import type { Track } from "../../shared/types";
import { useSettingsStore } from "../settings/settingsStore";
import { useThumbnail } from "./useWaveform";
import "./Waveform.css";

// Preserve short transients when several analysis windows share one pixel column.
export function peakPath(peaks: number[], columns: number) {
  let path = "";
  for (let i = 0; i < columns; i++) {
    const start = Math.floor((i * peaks.length) / columns);
    const end = Math.max(
      start + 1,
      Math.floor(((i + 1) * peaks.length) / columns),
    );
    let peak = 0;
    for (let j = start; j < end; j++) peak = Math.max(peak, peaks[j]);
    const height = Math.max(3, Math.round(46 * Math.sqrt(peak / 255)));
    path += `M${i + 0.5} ${50 - height}V${50 + height}`;
  }
  return path;
}

const Shape = memo(function Shape({
  path,
  columns,
}: {
  path: string;
  columns: number;
}) {
  return (
    <svg
      aria-hidden="true"
      viewBox={`0 0 ${columns} 100`}
      preserveAspectRatio="none"
    >
      <path d={path} stroke="currentColor" strokeWidth="0.72" />
    </svg>
  );
});

export function WaveformProgress({
  peaks,
  progress,
  smooth,
  jumpId,
}: {
  peaks: number[];
  progress: number;
  smooth: boolean;
  jumpId: number;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [columns, setColumns] = useState(96);
  useEffect(() => {
    const node = ref.current;
    if (!node || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(([entry]) =>
      setColumns(
        Math.max(1, Math.min(1024, Math.floor(entry.contentRect.width / 3))),
      ),
    );
    observer.observe(node);
    return () => observer.disconnect();
  }, []);
  const path = useMemo(() => peakPath(peaks, columns), [peaks, columns]);
  const pct = 100 * Math.max(0, Math.min(progress, 1));
  return (
    <div
      ref={ref}
      aria-hidden="true"
      className={`waveform${smooth ? " waveform--smooth" : ""}`}
    >
      <Shape path={path} columns={columns} />
      <div
        key={`played-${jumpId}`}
        className="waveform-played"
        style={{ clipPath: `inset(0 ${100 - pct}% 0 0)` }}
      >
        <Shape path={path} columns={columns} />
      </div>
      <div
        key={`head-${jumpId}`}
        className="waveform-head"
        style={{ left: `${pct}%` }}
      />
    </div>
  );
}

export const SongWaveform = memo(function SongWaveform({
  track,
  paused,
}: {
  track: Track;
  paused: boolean;
}) {
  const simple = useSettingsStore((s) => s.reduceVisualEffects);
  const peaks = useThumbnail(track, paused || simple);
  const path = useMemo(() => (peaks ? peakPath(peaks, 24) : ""), [peaks]);
  if (simple) return null;
  return (
    <div className="song-waveform" aria-hidden="true">
      {path && <Shape path={path} columns={24} />}
    </div>
  );
});
