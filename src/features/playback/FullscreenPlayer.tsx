import {
  closestCenter,
  DndContext,
  type DragEndEvent,
  type DraggableAttributes,
  type DraggableSyntheticListeners,
  KeyboardSensor,
  MouseSensor,
  TouchSensor,
  useSensor,
  useSensors,
} from "@dnd-kit/core";
import {
  SortableContext,
  sortableKeyboardCoordinates,
  useSortable,
  verticalListSortingStrategy,
} from "@dnd-kit/sortable";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  ChevronDown,
  Disc3,
  GripVertical,
  Music,
  Play,
  Repeat,
  Shuffle,
  SkipBack,
  SkipForward,
  Trash2,
  Volume2,
  VolumeX,
  X,
} from "lucide-react";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { getModifierLabel } from "../../app/lifecycle/shortcuts";
import { useWindowActive } from "../../app/lifecycle/useWindowActive";
import {
  clearHistory,
  clearUpNext,
  cycleRepeatPlayback,
  leaveTheaterMode,
  nextTrack,
  playQueueIndex,
  previousTrack,
  removeFromQueue,
  reorderQueue,
  seekTo,
  toggleMutePlayback,
  toggleShufflePlayback,
} from "../../infrastructure/ipc/tauri";
import AccessibleSlider from "../../shared/components/AccessibleSlider";
import ConfirmDialog from "../../shared/components/ConfirmDialog";
import CustomScrollbar from "../../shared/components/CustomScrollbar";
import { isModalDialogOpen } from "../../shared/components/dialogManager";
import { useArtwork } from "../../shared/hooks/useArtwork";
import { usePrefersReducedMotion } from "../../shared/hooks/usePrefersReducedMotion";
import type { Track } from "../../shared/types";
import { runActionWithFeedback } from "../../shared/utils/actionFeedback";
import { formatTime } from "../../shared/utils/formatTime";
import { getPlaybackQualityInfo } from "../../shared/utils/quality";
import {
  clearRestartableTimeout,
  scheduleRestartableTimeout,
  type TimeoutRef,
} from "../../shared/utils/restartableTimeout";
import { useSettingsStore } from "../settings/settingsStore";
import { togglePlayback } from "./playbackActions";
import { usePlaybackProgressStore } from "./playbackProgressStore";
import { usePlayerStore } from "./playerStore";
import { useQueueStore } from "./queueStore";
import { useVolumeInteraction } from "./useVolumeInteraction";
import "./FullscreenPlayer.css";

const BAR_COUNT = 68;
const VISUALIZER_FRAME_INTERVAL_MS = 1000 / 30;

function AudioVisualizer({
  progress,
  durationSecs,
  isPlaying,
  onSeek,
  onDragProgress,
  simple = false,
}: {
  progress: number;
  durationSecs: number;
  isPlaying: boolean;
  onSeek: (pct: number) => void;
  onDragProgress: (pct: number | null) => void;
  simple?: boolean;
}) {
  const wrapRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const bars = useRef(Array.from({ length: BAR_COUNT }, () => 0.05));
  const targets = useRef(
    Array.from({ length: BAR_COUNT }, () => 0.1 + Math.random() * 0.5),
  );
  const timerRef = useRef(0);
  const scheduleDrawRef = useRef<(() => void) | null>(null);
  const dragProgress = useRef<number | null>(null);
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
    const ctx = canvas.getContext("2d")!;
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
        }
      }
    });
    mutationObserver.observe(document.documentElement, { attributes: true });

    const draw = () => {
      timerRef.current = 0;
      const dpr = window.devicePixelRatio || 1;
      const { width: cssW, height: cssH } = dimensionsRef.current;

      if (cssW < 10 || cssH < 4) {
        return;
      }

      const W = Math.round(cssW * dpr);
      const H = Math.round(cssH * dpr);
      if (canvas.width !== W || canvas.height !== H) {
        canvas.width = W;
        canvas.height = H;
        bars.current.fill(0.05);
        targets.current = Array.from(
          { length: BAR_COUNT },
          () => 0.1 + Math.random() * 0.5,
        );
      }
      ctx.clearRect(0, 0, W, H);

      const accentRgb = accentColorRef.current;

      const gap = Math.round(2.5 * dpr);
      const barW = Math.max(1, (W - gap * (BAR_COUNT - 1)) / BAR_COUNT);
      const displayProgress = dragProgress.current ?? progressRef.current;

      bars.current.forEach((h, i) => {
        if (isPlayingRef.current) {
          bars.current[i] += (targets.current[i] - h) * 0.12;
          if (Math.abs(bars.current[i] - targets.current[i]) < 0.02) {
            targets.current[i] = 0.1 + Math.random() * 0.9;
          }
        }

        const isPast = i / BAR_COUNT < displayProgress;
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
  }, []);

  useEffect(() => () => clearRestartableTimeout(dragProgressTimerRef), []);

  const handleProgressChange = (seconds: number) => {
    clearRestartableTimeout(dragProgressTimerRef);
    if (durationSecs <= 0) return;
    const pct = Math.max(0, Math.min(1, seconds / durationSecs));
    dragProgress.current = pct;
    onDragProgress(pct);
    scheduleDrawRef.current?.();
  };

  const handleProgressCommit = (seconds: number) => {
    if (durationSecs <= 0) return;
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
    onDragProgress(null);
    scheduleDrawRef.current?.();
  };

  return (
    <AccessibleSlider
      ref={wrapRef}
      className="fs-vis-wrap"
      value={Math.max(0, Math.min(durationSecs, progress * durationSecs))}
      min={0}
      max={durationSecs}
      step={1}
      pageStep={30}
      ariaLabel="Playback position"
      ariaValueText={`${formatTime(progress * durationSecs)} of ${formatTime(durationSecs)}`}
      disabled={durationSecs <= 0}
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
        <canvas ref={canvasRef} className="fs-visualizer" />
      )}
    </AccessibleSlider>
  );
}

function FullscreenProgressRow({
  isPlaying,
  windowActive,
  prefersReducedMotion,
  reduceVisualEffects,
}: {
  isPlaying: boolean;
  windowActive: boolean;
  prefersReducedMotion: boolean;
  reduceVisualEffects: boolean;
}) {
  const positionSecs = usePlaybackProgressStore((s) => s.positionSecs);
  const durationSecs = usePlaybackProgressStore((s) => s.durationSecs);
  const [dragPct, setDragPct] = useState<number | null>(null);
  const displayTime = dragPct !== null ? dragPct * durationSecs : positionSecs;
  const remainingTime = Math.max(0, durationSecs - displayTime);

  return (
    <div className="fs-progress-wrap" data-tauri-no-drag>
      <span className="fs-time">{formatTime(displayTime)}</span>
      <AudioVisualizer
        progress={
          durationSecs > 0 ? (dragPct ?? positionSecs / durationSecs) : 0
        }
        durationSecs={durationSecs}
        isPlaying={
          isPlaying &&
          windowActive &&
          !prefersReducedMotion &&
          !reduceVisualEffects
        }
        onSeek={(pct) => {
          void runActionWithFeedback(() => seekTo(pct * durationSecs), {
            failureMessage: "Could not seek to that position.",
          });
        }}
        onDragProgress={setDragPct}
        simple={reduceVisualEffects}
      />
      <span className="fs-time">-{formatTime(remainingTime)}</span>
    </div>
  );
}

// ─── Queue item ───────────────────────────────────────────────────────────────

// DraggableSyntheticListeners is Record<string, Function>, whose index
// signature cannot be intersected with DraggableAttributes' named string
// props (role, tabIndex, ...). Keep them as separate fields and spread
// them, in the same order as before, onto the handle element.
type DragHandleProps = {
  attributes: DraggableAttributes;
  listeners: DraggableSyntheticListeners;
  ref: (element: HTMLElement | null) => void;
};

function FullscreenQueueItem({
  track,
  isActive,
  isPlaying,
  onPlay,
  onRemove,
  dragHandleProps,
}: {
  track: Track;
  isActive?: boolean;
  isPlaying?: boolean;
  onPlay: () => void;
  onRemove?: () => void;
  dragHandleProps?: DragHandleProps;
}) {
  const { artworkUrl } = useArtwork(track.id, { size: 128 });

  return (
    <div
      className={`fs-queue-item${isActive ? " active" : ""}`}
      onDoubleClick={onPlay}
    >
      <div className="fs-queue-art">
        {artworkUrl ? (
          <img src={artworkUrl} alt="" />
        ) : (
          <Music size={13} className="text-tertiary" />
        )}
        <button
          type="button"
          className="fs-queue-play-btn"
          onClick={onPlay}
          aria-label={`Play ${track.title}`}
        >
          <Play size={11} fill="currentColor" style={{ marginLeft: 1 }} />
        </button>
      </div>
      <div className="fs-queue-info">
        <div className="fs-queue-title truncate">{track.title}</div>
        <div className="fs-queue-artist truncate">{track.artist}</div>
      </div>
      {isActive && (
        <div className={`fs-eq${isPlaying ? " playing" : ""}`} aria-hidden>
          <span />
          <span />
          <span />
          <span />
        </div>
      )}
      {!isActive && (
        <div className="fs-queue-item-actions">
          {dragHandleProps && (
            <div
              className="fs-drag-handle"
              ref={dragHandleProps.ref}
              {...dragHandleProps.attributes}
              {...dragHandleProps.listeners}
            >
              <GripVertical size={14} />
            </div>
          )}
          {onRemove && (
            <button
              type="button"
              className="fs-queue-remove"
              onClick={(e) => {
                e.stopPropagation();
                onRemove();
              }}
              aria-label={`Remove ${track.title} from queue`}
            >
              <X size={13} />
            </button>
          )}
        </div>
      )}
    </div>
  );
}

// Virtual + sortable wrapper — same pattern as QueuePanel.
// When this item is being dragged, it becomes an invisible placeholder; DragOverlay shows the copy.
function VirtualSortableFsQueueItem(props: {
  id: string;
  track: Track;
  virtualStart: number;
  virtualSize: number;
  scrollMargin: number;
  onPlay: () => void;
  onRemove: () => void;
}) {
  const {
    attributes,
    listeners,
    setNodeRef,
    setActivatorNodeRef,
    transform,
    transition,
    isDragging,
  } = useSortable({ id: props.id });

  const style: React.CSSProperties = {
    position: "absolute",
    top: `${props.virtualStart - props.scrollMargin}px`,
    left: 0,
    width: "100%",
    height: `${props.virtualSize}px`,
    transform: transform ? `translateY(${transform.y}px)` : undefined,
    transition,
    zIndex: isDragging ? 10 : 0,
    opacity: isDragging ? 0.85 : 1,
  };

  return (
    <div ref={setNodeRef} style={style}>
      <FullscreenQueueItem
        track={props.track}
        onPlay={props.onPlay}
        onRemove={props.onRemove}
        dragHandleProps={{
          ref: setActivatorNodeRef,
          attributes,
          listeners,
        }}
      />
    </div>
  );
}

// ─── Main component ───────────────────────────────────────────────────────────

interface FullscreenPlayerProps {
  onExit?: () => void;
}

export default function FullscreenPlayer({
  onExit,
}: FullscreenPlayerProps = {}) {
  const modifierKey = getModifierLabel(navigator.userAgent);

  const mouseSensor = useSensor(MouseSensor, {
    activationConstraint: { distance: 5 },
  });
  const touchSensor = useSensor(TouchSensor);
  const keyboardSensor = useSensor(KeyboardSensor, {
    coordinateGetter: sortableKeyboardCoordinates,
  });
  const sensors = useSensors(mouseSensor, touchSensor, keyboardSensor);
  const isPlaying = usePlayerStore((s) => s.isPlaying);
  const currentTrack = usePlayerStore((s) => s.currentTrack);
  const volume = usePlayerStore((s) => s.volume);
  const isMuted = usePlayerStore((s) => s.isMuted);
  const shuffle = usePlayerStore((s) => s.shuffle);
  const repeatMode = usePlayerStore((s) => s.repeatMode);
  const sampleRate = usePlayerStore((s) => s.sampleRate);
  const bitsPerSample = usePlayerStore((s) => s.bitsPerSample);
  const audioPath = usePlayerStore((s) => s.audioPath);
  const tracks = useQueueStore((s) => s.tracks);
  const currentIndex = useQueueStore((s) => s.currentIndex);
  const positionSecs = usePlaybackProgressStore((s) => s.positionSecs);
  const reduceVisualEffects = useSettingsStore((s) => s.reduceVisualEffects);
  const prefersReducedMotion = usePrefersReducedMotion();
  const windowActive = useWindowActive();

  const { artworkUrl } = useArtwork(currentTrack?.id || null, { size: 768 });
  const qualityInfo = getPlaybackQualityInfo(
    sampleRate,
    bitsPerSample,
    audioPath,
  );

  const { displayVolume, sliderHandlers } = useVolumeInteraction(
    isMuted ? 0 : volume,
  );

  // ── Controls ──
  const handlePlayPause = () => {
    if (!currentTrack) return;
    void togglePlayback(isPlaying);
  };

  const handleMute = () =>
    runActionWithFeedback(() => toggleMutePlayback(), {
      failureMessage: "Could not change volume.",
    });

  const handleShuffle = () =>
    runActionWithFeedback(() => toggleShufflePlayback(), {
      failureMessage: "Could not change shuffle mode.",
    });

  const handleRepeat = () =>
    runActionWithFeedback(() => cycleRepeatPlayback(), {
      failureMessage: "Could not change repeat mode.",
    });

  // ── Close on Escape ──
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !e.defaultPrevented && !isModalDialogOpen()) {
        if (onExit) onExit();
        else
          void runActionWithFeedback(() => leaveTheaterMode(), {
            failureMessage: "Could not exit theater mode.",
          });
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onExit]);

  const previousCount =
    currentIndex !== null && currentIndex >= 0 ? currentIndex : tracks.length;
  const upNextStart =
    currentIndex !== null && currentIndex >= 0
      ? currentIndex + 1
      : tracks.length;
  const upNextCount = Math.max(0, tracks.length - upNextStart);

  const [showHistory, setShowHistory] = useState(false);
  const [confirmHistoryClear, setConfirmHistoryClear] = useState(false);

  const handlePlayQueueIndex = (index: number) =>
    void runActionWithFeedback(() => playQueueIndex(index), {
      failureMessage: "Couldn't play this queued track.",
    });
  const handleRemoveQueueIndex = (index: number) =>
    void runActionWithFeedback(() => removeFromQueue(index), {
      failureMessage: "Couldn't remove this track from the queue.",
    });
  const handleClearQueueHistory = () => setConfirmHistoryClear(true);
  const confirmClearQueueHistory = () => {
    setConfirmHistoryClear(false);
    void runActionWithFeedback(() => clearHistory(), {
      failureMessage: "Couldn't clear play history.",
    });
  };
  const handleClearQueueUpNext = () =>
    void runActionWithFeedback(() => clearUpNext(), {
      failureMessage: "Couldn't clear upcoming tracks.",
    });

  const handleDragEnd = (event: DragEndEvent) => {
    const { active, over } = event;
    if (over && active.id !== over.id) {
      const oldIdx = parseInt((active.id as string).split("-").pop()!, 10);
      const newIdx = parseInt((over.id as string).split("-").pop()!, 10);
      void runActionWithFeedback(() => reorderQueue(oldIdx, newIdx), {
        failureMessage: "Could not reorder the queue.",
      });
    }
  };
  const queueScrollRef = useRef<HTMLDivElement>(null);
  const upNextListRef = useRef<HTMLDivElement>(null);
  const [queueScrollMargin, setQueueScrollMargin] = useState(0);

  useLayoutEffect(() => {
    if (!queueScrollRef.current || !upNextListRef.current) return;
    const listTop = upNextListRef.current.getBoundingClientRect().top;
    const containerTop = queueScrollRef.current.getBoundingClientRect().top;
    setQueueScrollMargin(
      listTop - containerTop + queueScrollRef.current.scrollTop,
    );
  }, [showHistory, currentIndex, upNextCount]);

  const upNextVirtualizer = useVirtualizer({
    count: upNextCount,
    getScrollElement: () => queueScrollRef.current,
    estimateSize: () => 52,
    overscan: 4,
    scrollMargin: queueScrollMargin,
  });
  const upNextVirtualItems = upNextVirtualizer.getVirtualItems();
  const sortableItems = upNextVirtualItems
    .map((virtualRow) => {
      const actualIdx = upNextStart + virtualRow.index;
      const track = tracks[actualIdx];
      return track ? `${track.id}-${actualIdx}` : null;
    })
    .filter((id): id is string => id !== null);

  // ── Derived display values ──
  const volPct = displayVolume * 100;

  return (
    <div className="fs-player animate-fade-in" data-tauri-drag-region>
      {/* Blurred desktop + artwork colour wash */}
      <div className="fs-backdrop" data-tauri-drag-region>
        {artworkUrl && (
          <img src={artworkUrl} alt="" className="fs-backdrop-img" />
        )}
        <div className="fs-backdrop-overlay" data-tauri-drag-region />
      </div>

      {/* Close button */}
      <button
        type="button"
        className="fs-close-btn"
        onClick={() => {
          if (onExit) onExit();
          else
            void runActionWithFeedback(() => leaveTheaterMode(), {
              failureMessage: "Could not exit theater mode.",
            });
        }}
        title="Exit fullscreen (Esc)"
        aria-label="Exit fullscreen"
        data-tauri-no-drag
      >
        <ChevronDown size={22} />
      </button>

      {/* Content */}
      <div className="fs-content" data-tauri-drag-region>
        {/* ── Left: artwork + controls ── */}
        <div className="fs-left" data-tauri-drag-region>
          <div className="fs-artwork-wrap" data-tauri-drag-region>
            {artworkUrl ? (
              <img
                src={artworkUrl}
                alt={currentTrack?.title}
                className={`fs-artwork${isPlaying ? " playing" : ""}`}
              />
            ) : (
              <div className="fs-artwork-placeholder" data-tauri-drag-region>
                <Music size={80} />
              </div>
            )}
          </div>

          <div className="fs-track-info" data-tauri-drag-region>
            <div className="fs-track-title truncate" data-tauri-drag-region>
              {currentTrack?.title ?? "—"}
            </div>
            <div className="fs-track-artist truncate" data-tauri-drag-region>
              {currentTrack
                ? `${currentTrack.artist}${currentTrack.album ? ` · ${currentTrack.album}` : ""}`
                : "No track playing"}
            </div>
            {qualityInfo && (
              <div
                className="fs-playback-quality-info"
                title={`${qualityInfo.badge} quality details: ${qualityInfo.specs}`}
                data-tauri-drag-region
              >
                <span
                  className={`quality-badge ${qualityInfo.isHiRes ? "hi-res" : qualityInfo.isLossless ? "lossless" : "hq"}`}
                >
                  {qualityInfo.badge}
                </span>
                <span className="quality-specs" data-tauri-drag-region>
                  {qualityInfo.specs}
                </span>
              </div>
            )}
          </div>

          {/* Progress */}
          <FullscreenProgressRow
            isPlaying={isPlaying}
            windowActive={windowActive}
            prefersReducedMotion={prefersReducedMotion}
            reduceVisualEffects={reduceVisualEffects}
          />

          {/* Playback controls */}
          <div className="fs-controls" data-tauri-no-drag>
            <button
              type="button"
              className={`fs-ctrl-btn${shuffle ? " active" : ""}`}
              onClick={handleShuffle}
              title="Shuffle"
              aria-label="Shuffle"
              aria-pressed={shuffle}
            >
              <Shuffle size={20} />
            </button>
            <button
              type="button"
              className="fs-ctrl-btn"
              title={`Restart / previous track (${modifierKey}+←)`}
              aria-label="Previous track"
              onClick={() => {
                void runActionWithFeedback(
                  async () => {
                    if (positionSecs > 3) await seekTo(0);
                    else await previousTrack(true);
                  },
                  { failureMessage: "Could not go to the previous track." },
                );
              }}
            >
              <SkipBack size={24} />
            </button>
            <button
              type="button"
              className="fs-play-btn"
              onClick={handlePlayPause}
              disabled={!currentTrack}
              aria-label={isPlaying ? "Pause" : "Play"}
              title="Play / Pause (Space)"
            >
              <Disc3
                size={36}
                strokeWidth={1.5}
                className={`vinyl-icon${isPlaying ? " is-playing" : ""}`}
              />
            </button>
            <button
              type="button"
              className="fs-ctrl-btn"
              title={`Next track (${modifierKey}+→)`}
              aria-label="Next track"
              onClick={() => {
                void runActionWithFeedback(() => nextTrack(true), {
                  failureMessage: "Could not go to the next track.",
                });
              }}
            >
              <SkipForward size={24} />
            </button>
            <button
              type="button"
              className={`fs-ctrl-btn${repeatMode !== "off" ? " active" : ""}`}
              onClick={handleRepeat}
              title={`Repeat: ${repeatMode}`}
              aria-label={`Repeat: ${repeatMode}`}
            >
              <Repeat size={20} />
              {repeatMode === "one" && (
                <span className="fs-repeat-badge">1</span>
              )}
            </button>
          </div>

          {/* Volume */}
          <div className="fs-volume" data-tauri-no-drag>
            <button
              type="button"
              className="fs-ctrl-btn"
              onClick={handleMute}
              aria-label={displayVolume === 0 ? "Unmute" : "Mute"}
            >
              {displayVolume === 0 ? (
                <VolumeX size={18} />
              ) : (
                <Volume2 size={18} />
              )}
            </button>
            <AccessibleSlider
              className="fs-vol-slider"
              value={displayVolume}
              min={0}
              max={1}
              step={0.01}
              pageStep={0.1}
              ariaLabel="Fullscreen volume"
              ariaValueText={`${Math.round(displayVolume * 100)} percent`}
              {...sliderHandlers}
            >
              <div className="fs-vol-bg">
                <div className="fs-vol-fill" style={{ width: `${volPct}%` }} />
                <div className="fs-vol-thumb" style={{ left: `${volPct}%` }} />
              </div>
            </AccessibleSlider>
          </div>
        </div>

        {/* ── Right: queue ── */}
        <div className="fs-queue" data-tauri-no-drag>
          <div className="fs-queue-header">
            <span>Play Queue</span>
          </div>

          <div className="fs-queue-scroll-wrapper scrollbar-host">
            <div className="fs-queue-scroll" ref={queueScrollRef}>
              {/* Previously Played */}
              {previousCount > 0 && (
                <div className="fs-queue-section">
                  <div
                    className="fs-queue-section-label clickable"
                    onClick={() => setShowHistory((h) => !h)}
                  >
                    <span>
                      {showHistory ? "▾" : "▸"} Previously Played (
                      {previousCount})
                    </span>
                    <button
                      type="button"
                      className="fs-queue-action-btn"
                      onClick={(e) => {
                        e.stopPropagation();
                        handleClearQueueHistory();
                      }}
                      title="Clear history"
                    >
                      <Trash2 size={13} />
                    </button>
                  </div>
                  {showHistory && (
                    <div style={{ opacity: 0.55 }}>
                      {Array.from({ length: previousCount }, (_, i) => {
                        const track = tracks[i];
                        if (!track) return null;
                        return (
                          <FullscreenQueueItem
                            key={`prev-${track.id}-${i}`}
                            track={track}
                            onPlay={() => handlePlayQueueIndex(i)}
                          />
                        );
                      })}
                    </div>
                  )}
                </div>
              )}

              {/* Now Playing */}
              {currentTrack && currentIndex !== null && (
                <div className="fs-queue-section">
                  <div className="fs-queue-section-label">Now Playing</div>
                  <FullscreenQueueItem
                    track={currentTrack}
                    isActive
                    isPlaying={isPlaying}
                    onPlay={() => handlePlayQueueIndex(currentIndex)}
                  />
                </div>
              )}

              {/* Up Next — virtualized */}
              <div className="fs-queue-section">
                <div className="fs-queue-section-label">
                  <span>Up Next</span>
                  {upNextCount > 0 && (
                    <button
                      type="button"
                      className="fs-queue-action-btn"
                      onClick={handleClearQueueUpNext}
                      title="Clear up next"
                    >
                      <Trash2 size={13} />
                    </button>
                  )}
                </div>
                {upNextCount === 0 ? (
                  <div className="fs-queue-empty">Nothing up next</div>
                ) : (
                  <DndContext
                    sensors={sensors}
                    collisionDetection={closestCenter}
                    onDragEnd={handleDragEnd}
                    autoScroll={false}
                  >
                    <SortableContext
                      items={sortableItems}
                      strategy={verticalListSortingStrategy}
                    >
                      <div
                        ref={upNextListRef}
                        style={{
                          position: "relative",
                          height: `${upNextVirtualizer.getTotalSize()}px`,
                        }}
                      >
                        {upNextVirtualItems.map((vRow) => {
                          const actualIdx = upNextStart + vRow.index;
                          const track = tracks[actualIdx];
                          if (!track) return null;
                          const id = `${track.id}-${actualIdx}`;
                          return (
                            <VirtualSortableFsQueueItem
                              key={id}
                              id={id}
                              track={track}
                              virtualStart={vRow.start}
                              virtualSize={vRow.size}
                              scrollMargin={queueScrollMargin}
                              onPlay={() => handlePlayQueueIndex(actualIdx)}
                              onRemove={() => handleRemoveQueueIndex(actualIdx)}
                            />
                          );
                        })}
                      </div>
                    </SortableContext>
                  </DndContext>
                )}
              </div>
            </div>
            <CustomScrollbar scrollRef={queueScrollRef} />
          </div>
        </div>
      </div>
      {confirmHistoryClear && (
        <ConfirmDialog
          title="Clear queue history?"
          description="This clears only the playback queue's past tracks. Persistent Recently Played and Top Artists data remains."
          confirmLabel="Clear queue history"
          onConfirm={confirmClearQueueHistory}
          onCancel={() => setConfirmHistoryClear(false)}
        />
      )}
    </div>
  );
}
