import { useEffect, useRef, useState } from "react";
import AccessibleSlider from "../../shared/components/AccessibleSlider";
import type { Track } from "../../shared/types";
import { formatTime } from "../../shared/utils/formatTime";
import {
  clearRestartableTimeout,
  scheduleRestartableTimeout,
  type TimeoutRef,
} from "../../shared/utils/restartableTimeout";
import { usePlaybackProgressStore } from "./playbackProgressStore";
import { useWaveform } from "./useWaveform";
import { WaveformProgress } from "./Waveform";

export interface VisualizerSeekBarProps {
  track: Track | null;
  progress: number;
  durationSecs: number;
  /** Playback generation of the current track; changes invalidate drags. */
  generation?: number;
  isPlaying: boolean;
  onSeek: (pct: number) => void;
  onDragProgress: (pct: number | null) => void;
  simple?: boolean;
  wrapperClassName: string;
}

export default function VisualizerSeekBar({
  track,
  progress,
  durationSecs,
  generation,
  isPlaying,
  onSeek,
  onDragProgress,
  simple = false,
  wrapperClassName,
}: VisualizerSeekBarProps) {
  const wave = useWaveform(simple ? null : track);
  const jumpId = usePlaybackProgressStore((s) => s.jumpId);
  const [dragging, setDragging] = useState(false);
  const dragGenerationRef = useRef<string | null>(null);
  // Duration is part of the identity for callers that do not pass a playback
  // generation; a track change always moves one of the two.
  const gestureGeneration = `${generation ?? ""}:${durationSecs}`;
  const dragProgressTimerRef = useRef<TimeoutRef["current"]>(null);
  useEffect(() => () => clearRestartableTimeout(dragProgressTimerRef), []);

  const handleProgressChange = (seconds: number) => {
    clearRestartableTimeout(dragProgressTimerRef);
    if (durationSecs <= 0) return;
    dragGenerationRef.current = gestureGeneration;
    const pct = Math.max(0, Math.min(1, seconds / durationSecs));
    setDragging(true);
    onDragProgress(pct);
  };

  const handleProgressCommit = (seconds: number) => {
    if (durationSecs <= 0) return;
    // A gesture started for a previous track must not seek the new one.
    if (
      dragGenerationRef.current !== null &&
      dragGenerationRef.current !== gestureGeneration
    ) {
      handleProgressCancel();
      return;
    }
    onSeek(Math.max(0, Math.min(1, seconds / durationSecs)));
    scheduleRestartableTimeout(
      dragProgressTimerRef,
      () => {
        setDragging(false);
        onDragProgress(null);
      },
      300,
    );
  };

  const handleProgressCancel = () => {
    clearRestartableTimeout(dragProgressTimerRef);
    setDragging(false);
    dragGenerationRef.current = null;
    onDragProgress(null);
  };

  return (
    <AccessibleSlider
      className={wrapperClassName}
      value={Math.max(0, Math.min(durationSecs, progress * durationSecs))}
      min={0}
      max={durationSecs}
      step={1}
      pageStep={30}
      ariaLabel="Playback position"
      ariaValueText={`${formatTime(progress * durationSecs)} of ${formatTime(durationSecs)}`}
      disabled={durationSecs <= 0}
      pointerGeneration={gestureGeneration}
      getHoverValueText={formatTime}
      onValueChange={handleProgressChange}
      onValueCommit={handleProgressCommit}
      onValueCancel={handleProgressCancel}
    >
      {!wave ? (
        <div className="simple-playback-progress">
          <span style={{ transform: `scaleX(${progress})` }} />
        </div>
      ) : (
        <WaveformProgress
          peaks={wave.peaks}
          jumpId={jumpId}
          progress={progress}
          smooth={isPlaying && !dragging}
        />
      )}
    </AccessibleSlider>
  );
}
