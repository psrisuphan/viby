import { useEffect, useRef } from "react";
import AccessibleSlider from "../../shared/components/AccessibleSlider";
import { formatTime } from "../../shared/utils/formatTime";
import {
  clearRestartableTimeout,
  scheduleRestartableTimeout,
  type TimeoutRef,
} from "../../shared/utils/restartableTimeout";

const VISUALIZER_FRAME_INTERVAL_MS = 1000 / 30;

export interface VisualizerSeekBarProps {
  progress: number;
  durationSecs: number;
  /** Playback generation of the current track; changes invalidate drags. */
  generation?: number;
  isPlaying: boolean;
  onSeek: (pct: number) => void;
  onDragProgress: (pct: number | null) => void;
  simple?: boolean;
  barCount: number;
  barGapMultiplier: number;
  wrapperClassName: string;
  canvasClassName: string;
  redrawOnThemeChange?: boolean;
}

export default function VisualizerSeekBar({
  progress,
  durationSecs,
  generation,
  isPlaying,
  onSeek,
  onDragProgress,
  simple = false,
  barCount,
  barGapMultiplier,
  wrapperClassName,
  canvasClassName,
  redrawOnThemeChange = false,
}: VisualizerSeekBarProps) {
  const wrapRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const bars = useRef(Array.from({ length: barCount }, () => 0.05));
  const targets = useRef(
    Array.from({ length: barCount }, () => 0.1 + Math.random() * 0.5),
  );
  const timerRef = useRef(0);
  const scheduleDrawRef = useRef<(() => void) | null>(null);
  const dragProgress = useRef<number | null>(null);
  const dragGenerationRef = useRef<string | null>(null);
  // Duration is part of the identity for callers that do not pass a playback
  // generation; a track change always moves one of the two.
  const gestureGeneration = `${generation ?? ""}:${durationSecs}`;
  const dragProgressTimerRef = useRef<TimeoutRef["current"]>(null);
  const progressRef = useRef(progress);
  const isPlayingRef = useRef(isPlaying);

  const dimensionsRef = useRef({ width: 0, height: 0 });
  const accentColorRef = useRef("121, 236, 131");

  useEffect(() => {
    progressRef.current = progress;
    scheduleDrawRef.current?.();
  }, [progress]);
  useEffect(() => {
    isPlayingRef.current = isPlaying;
    scheduleDrawRef.current?.();
  }, [isPlaying]);
  useEffect(() => {
    const canvas = canvasRef.current;
    const wrap = wrapRef.current;
    if (!canvas || !wrap) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    const initialRect = wrap.getBoundingClientRect();
    dimensionsRef.current = {
      width: initialRect.width,
      height: initialRect.height,
    };

    const observer = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const { width, height } = entry.contentRect;
        dimensionsRef.current = { width, height };
      }
      scheduleDrawRef.current?.();
    });
    observer.observe(wrap);

    const updateAccentColor = () => {
      const color = getComputedStyle(document.documentElement)
        .getPropertyValue("--accent-rgb")
        .trim();
      if (color) accentColorRef.current = color;
    };
    updateAccentColor();

    const mutationObserver = new MutationObserver((mutations) => {
      for (const mutation of mutations) {
        if (
          mutation.type === "attributes" &&
          mutation.attributeName === "data-theme"
        ) {
          updateAccentColor();
          if (redrawOnThemeChange) scheduleDrawRef.current?.();
        }
      }
    });
    mutationObserver.observe(document.documentElement, { attributes: true });

    const draw = () => {
      timerRef.current = 0;
      const dpr = window.devicePixelRatio || 1;
      // Read from the WRAPPER div size cached in ref
      const { width: cssW, height: cssH } = dimensionsRef.current;

      if (cssW < 10 || cssH < 4) {
        return;
      }

      const W = Math.round(cssW * dpr);
      const H = Math.round(cssH * dpr);
      if (canvas.width !== W || canvas.height !== H) {
        canvas.width = W;
        canvas.height = H;
        // Reset bar state so heights computed for the old size don't persist
        bars.current.fill(0.05);
        targets.current = Array.from(
          { length: barCount },
          () => 0.1 + Math.random() * 0.5,
        );
      }
      ctx.clearRect(0, 0, W, H);

      const accentRgb = accentColorRef.current;

      const gap = Math.round(barGapMultiplier * dpr);
      const barW = Math.max(1, (W - gap * (barCount - 1)) / barCount);
      const displayProgress = dragProgress.current ?? progressRef.current;

      bars.current.forEach((h, i) => {
        if (isPlayingRef.current) {
          bars.current[i] += (targets.current[i] - h) * 0.12;
          if (Math.abs(bars.current[i] - targets.current[i]) < 0.02) {
            targets.current[i] = 0.1 + Math.random() * 0.9;
          }
        }

        const isPast = i / barCount < displayProgress;
        const barH = Math.max(Math.round(3 * dpr), bars.current[i] * H * 0.85);
        const x = i * (barW + gap);
        const y = (H - barH) / 2;

        ctx.fillStyle = isPast
          ? `rgba(${accentRgb}, 0.95)`
          : "hsla(0, 0%, 100%, 0.22)";

        ctx.beginPath();
        const r = Math.min(barW / 2, 2 * dpr);
        ctx.roundRect(x, y, barW, barH, r);
        ctx.fill();
      });

      if (isPlayingRef.current) scheduleDraw();
    };

    const scheduleDraw = () => {
      if (timerRef.current !== 0) return;
      timerRef.current = window.setTimeout(draw, VISUALIZER_FRAME_INTERVAL_MS);
    };
    scheduleDrawRef.current = scheduleDraw;
    draw();
    return () => {
      if (timerRef.current !== 0) window.clearTimeout(timerRef.current);
      scheduleDrawRef.current = null;
      observer.disconnect();
      mutationObserver.disconnect();
    };
  }, [barCount, barGapMultiplier, redrawOnThemeChange]);

  useEffect(() => () => clearRestartableTimeout(dragProgressTimerRef), []);

  const handleProgressChange = (seconds: number) => {
    clearRestartableTimeout(dragProgressTimerRef);
    if (durationSecs <= 0) return;
    dragGenerationRef.current = gestureGeneration;
    const pct = Math.max(0, Math.min(1, seconds / durationSecs));
    dragProgress.current = pct;
    onDragProgress(pct);
    scheduleDrawRef.current?.();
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
        dragProgress.current = null;
        onDragProgress(null);
        scheduleDrawRef.current?.();
      },
      300,
    );
  };

  const handleProgressCancel = () => {
    clearRestartableTimeout(dragProgressTimerRef);
    dragProgress.current = null;
    dragGenerationRef.current = null;
    onDragProgress(null);
    scheduleDrawRef.current?.();
  };

  return (
    <AccessibleSlider
      ref={wrapRef}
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
      {simple ? (
        <div className="simple-playback-progress">
          <span style={{ transform: `scaleX(${progress})` }} />
        </div>
      ) : (
        <canvas ref={canvasRef} className={canvasClassName} />
      )}
    </AccessibleSlider>
  );
}
