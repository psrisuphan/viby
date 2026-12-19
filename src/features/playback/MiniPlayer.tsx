import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  Disc3,
  ListMusic,
  Maximize2,
  Music,
  Pin,
  Repeat,
  Shuffle,
  SkipBack,
  SkipForward,
  Volume2,
  VolumeX,
  X,
} from "lucide-react";
import {
  type CSSProperties,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { getModifierLabel } from "../../app/lifecycle/shortcuts";
import { useWindowActive } from "../../app/lifecycle/useWindowActive";
import { useUiStore } from "../../app/state/uiStore";
import {
  cycleRepeatPlayback,
  hideToBackground,
  nextTrack,
  previousTrack,
  seekTo,
  toggleMutePlayback,
  toggleShufflePlayback,
} from "../../infrastructure/ipc/tauri";
import AccessibleSlider from "../../shared/components/AccessibleSlider";
import { useArtwork } from "../../shared/hooks/useArtwork";
import { usePrefersReducedMotion } from "../../shared/hooks/usePrefersReducedMotion";
import { runActionWithFeedback } from "../../shared/utils/actionFeedback";
import { formatTime } from "../../shared/utils/formatTime";
import { getPlatform } from "../../shared/utils/platform";
import { getPlaybackQualityInfo } from "../../shared/utils/quality";
import { useSettingsStore } from "../settings/settingsStore";
import { togglePlayback } from "./playbackActions";
import { usePlaybackProgressStore } from "./playbackProgressStore";
import { usePlayerStore } from "./playerStore";
import QueuePanel from "./QueuePanel";
import { useVolumeInteraction } from "./useVolumeInteraction";
import VisualizerSeekBar from "./VisualizerSeekBar";
import "./PlayerBar.css";
import "./MiniPlayer.css";

const platform = getPlatform();
const backgroundCloseTitle =
  platform === "macos"
    ? "Hide to menu bar"
    : platform === "windows"
      ? "Hide to notification area"
      : "Hide window and keep Viby running";

function MiniProgressRow({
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
  const displaySecs = dragPct !== null ? dragPct * durationSecs : positionSecs;
  const remaining = Math.max(0, durationSecs - displaySecs);

  return (
    <div className="mini-progress-row" data-tauri-no-drag>
      <span className="mini-time">{formatTime(displaySecs)}</span>
      <VisualizerSeekBar
        barCount={46}
        barGapMultiplier={2}
        wrapperClassName="mini-vis-wrap"
        canvasClassName="mini-visualizer"
        redrawOnThemeChange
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
      <span className="mini-time">-{formatTime(remaining)}</span>
    </div>
  );
}

function MiniVolumeControl({
  volume,
  isMuted,
}: {
  volume: number;
  isMuted: boolean;
}) {
  const [volVisible, setVolVisible] = useState(false);
  const [volDragging, setVolDragging] = useState(false);
  const volHideTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  useEffect(
    () => () => {
      if (volHideTimer.current !== null) clearTimeout(volHideTimer.current);
    },
    [],
  );
  const baseVolume = isMuted ? 0 : volume;
  const { displayVolume, persistVolume, sliderHandlers, onInteractionChange } =
    useVolumeInteraction(baseVolume);

  const showVol = () => {
    if (volHideTimer.current) clearTimeout(volHideTimer.current);
    setVolVisible(true);
  };
  const hideVol = () => {
    if (volDragging) return;
    if (volHideTimer.current !== null) clearTimeout(volHideTimer.current);
    volHideTimer.current = setTimeout(() => setVolVisible(false), 300);
  };

  return (
    <div
      className="mini-vol-area"
      onMouseEnter={showVol}
      onMouseLeave={hideVol}
    >
      <button
        type="button"
        className="mini-icon-btn"
        onClick={() => {
          void runActionWithFeedback(() => toggleMutePlayback(), {
            failureMessage: "Could not change volume.",
          });
        }}
        onWheel={(e) => {
          e.preventDefault();
          const latestVolume = usePlayerStore.getState().volume;
          const newVol = Math.max(
            0,
            Math.min(1, latestVolume + (e.deltaY < 0 ? 0.05 : -0.05)),
          );
          persistVolume(newVol, { immediate: true });
        }}
        title={`Volume: ${Math.round(baseVolume * 100)}%`}
        aria-label={isMuted || volume === 0 ? "Unmute" : "Mute"}
      >
        {isMuted || volume === 0 ? (
          <VolumeX size={18} />
        ) : (
          <Volume2 size={18} />
        )}
      </button>
      <AccessibleSlider
        className={`mini-vol-bar${volVisible ? " mini-vol-bar--visible" : ""}`}
        value={displayVolume}
        min={0}
        max={1}
        step={0.01}
        pageStep={0.1}
        ariaLabel="Mini player volume"
        ariaValueText={`${Math.round(displayVolume * 100)} percent`}
        {...sliderHandlers}
        onInteractionChange={(dragging) => {
          onInteractionChange(dragging);
          setVolDragging(dragging);
          if (!dragging) hideVol();
        }}
      >
        <div className="mini-vol-track">
          <div
            className="mini-vol-fill"
            style={{ width: `${displayVolume * 100}%` }}
          />
          <div
            className="mini-vol-thumb"
            style={{ left: `${displayVolume * 100}%` }}
          />
        </div>
        <div className={`volume-tooltip${volVisible ? " visible" : ""}`}>
          {Math.round(displayVolume * 100)}%
        </div>
      </AccessibleSlider>
    </div>
  );
}

interface Props {
  onExpand: () => void;
}

export default function MiniPlayer({ onExpand }: Props) {
  const modifierKey = getModifierLabel(navigator.userAgent);
  const isPlaying = usePlayerStore((s) => s.isPlaying);
  const currentTrack = usePlayerStore((s) => s.currentTrack);
  const volume = usePlayerStore((s) => s.volume);
  const isMuted = usePlayerStore((s) => s.isMuted);
  const sampleRate = usePlayerStore((s) => s.sampleRate);
  const bitsPerSample = usePlayerStore((s) => s.bitsPerSample);
  const audioPath = usePlayerStore((s) => s.audioPath);
  const shuffle = usePlayerStore((s) => s.shuffle);
  const repeatMode = usePlayerStore((s) => s.repeatMode);
  const qualityInfo = getPlaybackQualityInfo(
    sampleRate,
    bitsPerSample,
    audioPath,
  );
  const isQueueOpen = useUiStore((s) => s.isQueueOpen);
  const setQueueOpen = useUiStore((s) => s.setQueueOpen);
  const closeToTray = useSettingsStore((s) => s.closeToTray);
  const miniPlayerAlwaysOnTop = useSettingsStore(
    (s) => s.miniPlayerAlwaysOnTop,
  );
  const reduceVisualEffects = useSettingsStore((s) => s.reduceVisualEffects);
  const prefersReducedMotion = usePrefersReducedMotion();
  const windowActive = useWindowActive();
  const setMiniPlayerAlwaysOnTop = useSettingsStore(
    (s) => s.setMiniPlayerAlwaysOnTop,
  );
  const { artworkUrl } = useArtwork(currentTrack?.id ?? null, { size: 768 });

  const [artistScrollPx, setArtistScrollPx] = useState(0);
  const artistLineRef = useRef<HTMLDivElement>(null);

  const artistLine = currentTrack
    ? `${currentTrack.artist}${currentTrack.album ? ` — ${currentTrack.album}` : ""}`
    : "—";

  // Apply persisted always-on-top preference on mount
  useEffect(() => {
    getCurrentWindow().setAlwaysOnTop(miniPlayerAlwaysOnTop);
  }, []);

  useLayoutEffect(() => {
    const line = artistLineRef.current;
    if (!line) return;
    const updateOverflow = () => {
      const next = Math.max(0, line.scrollWidth - line.clientWidth);
      setArtistScrollPx((current) => (current === next ? current : next));
    };
    updateOverflow();
    const observer = new ResizeObserver(updateOverflow);
    observer.observe(line);
    return () => observer.disconnect();
  }, [artistLine]);

  const handleClose = () =>
    runActionWithFeedback(
      async () => {
        if (closeToTray) await hideToBackground();
        else await getCurrentWindow().close();
      },
      { failureMessage: "Could not close the mini player." },
    );

  const handleShuffle = () =>
    runActionWithFeedback(() => toggleShufflePlayback(), {
      failureMessage: "Could not change shuffle mode.",
    });

  const handleRepeat = () =>
    runActionWithFeedback(() => cycleRepeatPlayback(), {
      failureMessage: "Could not change repeat mode.",
    });

  return (
    <div
      className={`mini-player${isQueueOpen ? " mini-player--queue-open" : ""}`}
      data-tauri-drag-region
    >
      {/* Backdrop: blurred artwork wash */}
      <div className="mini-backdrop">
        {artworkUrl && (
          <img
            src={artworkUrl}
            alt=""
            className="mini-backdrop-img"
            draggable={false}
          />
        )}
        <div className="mini-backdrop-overlay" />
      </div>

      {/* ── Top row: art + track info + window controls ── */}
      <div className="mini-top" data-tauri-drag-region>
        <div className="mini-art" data-tauri-drag-region>
          {artworkUrl ? (
            <img src={artworkUrl} alt="" draggable={false} />
          ) : (
            <div className="mini-art-placeholder">
              <Music size={28} />
            </div>
          )}
        </div>

        <div
          className="mini-track"
          data-tauri-drag-region
          title={
            qualityInfo
              ? `${qualityInfo.badge}: ${qualityInfo.specs}`
              : undefined
          }
        >
          <div className="mini-title truncate">
            {currentTrack?.title ?? "Nothing playing"}
          </div>
          <div
            ref={artistLineRef}
            className={`mini-artist${artistScrollPx > 0 ? " is-overflowing" : ""}`}
            title={artistLine}
          >
            <span
              style={
                {
                  "--mini-artist-scroll": `-${artistScrollPx}px`,
                } as CSSProperties
              }
            >
              {artistLine}
            </span>
          </div>
          {qualityInfo && (
            <div className="mini-quality">
              <span
                className={`quality-badge ${qualityInfo.isHiRes ? "hi-res" : qualityInfo.isLossless ? "lossless" : "hq"}`}
              >
                {qualityInfo.badge}
              </span>
              <span className="quality-specs truncate">
                {qualityInfo.specs}
              </span>
            </div>
          )}
        </div>

        <div className="mini-wc" data-tauri-no-drag>
          <button
            type="button"
            className={`mini-wc-btn${miniPlayerAlwaysOnTop ? " mini-wc-btn--pinned" : ""}`}
            onClick={() => {
              const next = !miniPlayerAlwaysOnTop;
              setMiniPlayerAlwaysOnTop(next);
              void runActionWithFeedback(
                () => getCurrentWindow().setAlwaysOnTop(next),
                {
                  failureMessage: "Could not update always-on-top.",
                },
              );
            }}
            title={
              miniPlayerAlwaysOnTop
                ? "Always on top (on)"
                : "Always on top (off)"
            }
            aria-label={
              miniPlayerAlwaysOnTop
                ? "Always on top (on)"
                : "Always on top (off)"
            }
            aria-pressed={miniPlayerAlwaysOnTop}
          >
            <Pin size={11} />
          </button>
          <button
            type="button"
            className="mini-wc-btn"
            onClick={onExpand}
            title="Expand"
            aria-label="Expand"
          >
            <Maximize2 size={11} />
          </button>
          <button
            type="button"
            className="mini-wc-btn mini-wc-btn--close"
            onClick={handleClose}
            title={closeToTray ? backgroundCloseTitle : "Close"}
            aria-label={closeToTray ? backgroundCloseTitle : "Close"}
          >
            <X size={11} />
          </button>
        </div>
      </div>

      {/* ── Visualizer / progress row ── */}
      <MiniProgressRow
        isPlaying={isPlaying}
        windowActive={windowActive}
        prefersReducedMotion={prefersReducedMotion}
        reduceVisualEffects={reduceVisualEffects}
      />

      {/* ── Controls row ── */}
      <div className="mini-controls-row" data-tauri-no-drag>
        <div className="mini-controls-left">
          <MiniVolumeControl volume={volume} isMuted={isMuted} />
        </div>

        <div className="mini-controls-center">
          <button
            type="button"
            className={`mini-icon-btn${shuffle ? " active" : ""}`}
            onClick={handleShuffle}
            title="Shuffle"
            aria-label="Shuffle"
            aria-pressed={shuffle}
          >
            <Shuffle size={17} />
          </button>
          <button
            type="button"
            className="mini-icon-btn"
            onClick={() => {
              void runActionWithFeedback(
                async () => {
                  if (usePlaybackProgressStore.getState().positionSecs > 3)
                    await seekTo(0);
                  else await previousTrack(true);
                },
                { failureMessage: "Could not go to the previous track." },
              );
            }}
            title={`Restart / previous track (${modifierKey}+←)`}
            aria-label="Previous track"
          >
            <SkipBack size={19} fill="currentColor" />
          </button>
          <button
            type="button"
            className={`play-pause-btn ${isPlaying ? "is-playing" : ""}`}
            onClick={() => {
              if (!currentTrack) return;
              void togglePlayback(isPlaying);
            }}
            disabled={!currentTrack}
            aria-label={isPlaying ? "Pause" : "Play"}
            title="Play / Pause (Space)"
          >
            <Disc3
              size={26}
              strokeWidth={1.5}
              className={`vinyl-icon ${isPlaying ? "is-playing" : ""}`}
            />
          </button>
          <button
            type="button"
            className="mini-icon-btn"
            onClick={() => {
              void runActionWithFeedback(() => nextTrack(true), {
                failureMessage: "Could not go to the next track.",
              });
            }}
            title={`Next track (${modifierKey}+→)`}
            aria-label="Next track"
          >
            <SkipForward size={19} fill="currentColor" />
          </button>
          <button
            type="button"
            className={`mini-icon-btn${repeatMode !== "off" ? " active" : ""}`}
            onClick={handleRepeat}
            title={`Repeat: ${repeatMode}`}
            aria-label={`Repeat: ${repeatMode}`}
          >
            <Repeat size={17} />
            {repeatMode === "one" && (
              <span className="repeat-one-badge">1</span>
            )}
          </button>
        </div>

        <div className="mini-controls-right">
          <button
            type="button"
            className={`mini-queue-btn${isQueueOpen ? " active" : ""}`}
            onClick={() => setQueueOpen(!isQueueOpen)}
            title="Play queue"
            aria-label="Play queue"
            aria-expanded={isQueueOpen}
          >
            <ListMusic size={17} />
          </button>
        </div>
      </div>

      {isQueueOpen && (
        <div className="mini-queue-area" data-tauri-no-drag>
          <QueuePanel compact />
        </div>
      )}
    </div>
  );
}
