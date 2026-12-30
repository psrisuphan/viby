import {
  ListMusic,
  Maximize2,
  Minimize2,
  Music,
  Repeat,
  Shuffle,
  SkipBack,
  SkipForward,
  SlidersHorizontal,
  Volume2,
  VolumeX,
} from "lucide-react";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { getModifierLabel } from "../../app/lifecycle/shortcuts";
import { useUiStore } from "../../app/state/uiStore";
import { seekTo, showTheaterMode } from "../../infrastructure/ipc/tauri";
import AccessibleSlider from "../../shared/components/AccessibleSlider";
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
import TrackGraphicEqModal from "../equalizer/TrackGraphicEqModal";
import { useLibraryStore } from "../library/libraryStore";
import { useSettingsStore } from "../settings/settingsStore";
import PlayPauseIcon from "./PlayPauseIcon";
import { usePlaybackProgressStore } from "./playbackProgressStore";
import { usePlayerStore } from "./playerStore";
import { useTrackEqModal } from "./useTrackEqModal";
import { useTransportControls } from "./useTransportControls";
import { useVolumeInteraction } from "./useVolumeInteraction";
import { useWaveform } from "./useWaveform";
import { WaveformProgress } from "./Waveform";
import "./PlayerBar.css";

function PlayerProgressBar({
  currentTrack,
  isPlaying,
  reduceVisualEffects,
  prefersReducedMotion,
}: {
  currentTrack: Track | null;
  isPlaying: boolean;
  reduceVisualEffects: boolean;
  prefersReducedMotion: boolean;
}) {
  const positionSecs = usePlaybackProgressStore((s) => s.positionSecs);
  const durationSecs = usePlaybackProgressStore((s) => s.durationSecs);
  const generation = usePlaybackProgressStore((s) => s.generation);
  const wave = useWaveform(reduceVisualEffects ? null : currentTrack);
  const jumpId = usePlaybackProgressStore((s) => s.jumpId);
  const seekPercent = usePlaybackProgressStore((s) => s.seekPercent);
  const setSeekPercent = usePlaybackProgressStore((s) => s.setSeekPercent);
  const markJump = usePlaybackProgressStore((s) => s.markJump);
  const smoothProgress =
    isPlaying && !prefersReducedMotion && !reduceVisualEffects;
  const visualPositionSecs = smoothProgress
    ? Math.min(positionSecs + 0.1, durationSecs)
    : positionSecs;
  const displayTimeSecs =
    seekPercent === null ? visualPositionSecs : seekPercent * durationSecs;
  const displayProgressPercent =
    durationSecs > 0
      ? Math.max(0, Math.min(100, (displayTimeSecs / durationSecs) * 100))
      : 0;

  const seekPreviewTimerRef = useRef<TimeoutRef["current"]>(null);
  useEffect(() => () => clearRestartableTimeout(seekPreviewTimerRef), []);

  // Updates can continue while the page is hidden, but WebKit freezes the
  // animation and would resume it from the last position it drew.
  useEffect(() => {
    const jumpOnReturn = () => {
      if (document.visibilityState === "visible") markJump();
    };
    document.addEventListener("visibilitychange", jumpOnReturn);
    return () => document.removeEventListener("visibilitychange", jumpOnReturn);
  }, [markJump]);

  const handleSeekChange = (seconds: number) => {
    clearRestartableTimeout(seekPreviewTimerRef);
    if (durationSecs > 0) setSeekPercent(seconds / durationSecs);
  };

  const handleSeekCommit = (seconds: number) => {
    void runActionWithFeedback(() => seekTo(seconds), {
      failureMessage: "Could not seek to that position.",
    });
    scheduleRestartableTimeout(
      seekPreviewTimerRef,
      () => setSeekPercent(null),
      300,
    );
  };

  const handleSeekCancel = () => {
    clearRestartableTimeout(seekPreviewTimerRef);
    setSeekPercent(null);
  };

  return (
    <AccessibleSlider
      className={
        currentTrack && !reduceVisualEffects
          ? "progress-container waveform-slot"
          : "progress-container"
      }
      value={Math.max(0, Math.min(durationSecs, displayTimeSecs))}
      min={0}
      max={durationSecs}
      step={1}
      pageStep={30}
      ariaLabel="Playback position"
      ariaValueText={`${formatTime(displayTimeSecs)} of ${formatTime(durationSecs)}`}
      disabled={!currentTrack || durationSecs <= 0}
      pointerGeneration={`${generation}:${durationSecs}`}
      getHoverValueText={formatTime}
      onValueChange={handleSeekChange}
      onValueCommit={handleSeekCommit}
      onValueCancel={handleSeekCancel}
    >
      {wave ? (
        <WaveformProgress
          peaks={wave.peaks}
          progress={displayProgressPercent / 100}
          jumpId={jumpId}
          smooth={smoothProgress && seekPercent === null}
        />
      ) : (
        <div className="progress-bar-bg">
          {/* Reset only the moving parts on a jump, preserving slider focus and capture. */}
          <div
            key={`fill-${jumpId}`}
            className={`progress-bar-fill${smoothProgress ? " is-smoothing" : ""}${seekPercent !== null ? " is-seeking" : ""}`}
            style={{ transform: `scaleX(${displayProgressPercent / 100})` }}
          />
          <div
            key={`thumb-${jumpId}`}
            className={`progress-bar-thumb${smoothProgress ? " is-smoothing" : ""}${seekPercent !== null ? " is-seeking" : ""}`}
            style={{ left: `${displayProgressPercent}%` }}
          />
        </div>
      )}
    </AccessibleSlider>
  );
}

function PlayerTimeDisplay({
  qualityInfo,
}: {
  qualityInfo: ReturnType<typeof getPlaybackQualityInfo>;
}) {
  const positionSecs = usePlaybackProgressStore((s) => s.positionSecs);
  const durationSecs = usePlaybackProgressStore((s) => s.durationSecs);
  const seekPercent = usePlaybackProgressStore((s) => s.seekPercent);
  const displayTimeSecs =
    seekPercent === null ? positionSecs : seekPercent * durationSecs;

  return (
    <div className="time-display">
      <span>{formatTime(displayTimeSecs)}</span>
      {qualityInfo && (
        <div
          className="playback-quality-info quality-info--center"
          title={`${qualityInfo.badge} quality details: ${qualityInfo.specs}`}
        >
          <span
            className={`quality-badge ${qualityInfo.isHiRes ? "hi-res" : qualityInfo.isLossless ? "lossless" : "hq"}`}
          >
            {qualityInfo.badge}
          </span>
          <span className="quality-specs">{qualityInfo.specs}</span>
        </div>
      )}
      <span>{formatTime(durationSecs)}</span>
    </div>
  );
}

interface PlayerBarProps {
  onMiniPlayer?: () => void;
  onTheaterMode?: () => void;
}

export default function PlayerBar({
  onMiniPlayer,
  onTheaterMode,
}: PlayerBarProps) {
  const modifierKey = getModifierLabel(navigator.userAgent);
  const prefersReducedMotion = usePrefersReducedMotion();
  const reduceVisualEffects = useSettingsStore((s) => s.reduceVisualEffects);
  const isPlaying = usePlayerStore((s) => s.isPlaying);
  const currentTrack = usePlayerStore((s) => s.currentTrack);
  const volume = usePlayerStore((s) => s.volume);
  const isMuted = usePlayerStore((s) => s.isMuted);
  const shuffle = usePlayerStore((s) => s.shuffle);
  const repeatMode = usePlayerStore((s) => s.repeatMode);
  const sampleRate = usePlayerStore((s) => s.sampleRate);
  const bitsPerSample = usePlayerStore((s) => s.bitsPerSample);
  const audioPath = usePlayerStore((s) => s.audioPath);

  const isQueueOpen = useUiStore((s) => s.isQueueOpen);
  const setQueueOpen = useUiStore((s) => s.setQueueOpen);
  const isTrackDetailsOpen = useUiStore((s) => s.isTrackDetailsOpen);
  const setTrackDetailsOpen = useUiStore((s) => s.setTrackDetailsOpen);
  const setSelectedAlbum = useUiStore((s) => s.setSelectedAlbum);
  const setSelectedArtist = useUiStore((s) => s.setSelectedArtist);
  const albums = useLibraryStore((s) => s.albums);
  const artists = useLibraryStore((s) => s.artists);
  const qualityInfo = getPlaybackQualityInfo(
    sampleRate,
    bitsPerSample,
    audioPath,
  );

  const [isVolumeDragging, setIsVolumeDragging] = useState(false);
  const [isVolumeHovered, setIsVolumeHovered] = useState(false);
  const { displayVolume, sliderHandlers, onInteractionChange } =
    useVolumeInteraction(isMuted ? 0 : volume, { keepCommitPreview: true });
  const currentTrackId = currentTrack?.id;
  // Keep an edited profile attached to its original song through skips and stops.
  const [draftTrack, setDraftTrack] = useState<Track | null>(null);
  const eqTrack = draftTrack ?? currentTrack;
  const trackEqModal = useTrackEqModal(eqTrack?.id);
  const editingPrevious = eqTrack?.id !== currentTrackId;
  const hasOverride = !editingPrevious && Boolean(trackEqModal.trackOverride);
  const eqButton = useRef<HTMLButtonElement>(null);
  const [anchorRect, setAnchorRect] = useState<DOMRect | null>(null);
  const { isOpen } = trackEqModal;
  useLayoutEffect(() => {
    const button = eqButton.current;
    const bar = button?.closest(".player-bar");
    const seek = bar?.querySelector(".progress-container");
    if (!isOpen || !button || !bar || !seek) return;
    const position = () => {
      const { left, width } = button.getBoundingClientRect();
      setAnchorRect(
        new DOMRect(left, seek.getBoundingClientRect().top, width, 0),
      );
    };
    position();
    const observer =
      typeof ResizeObserver === "undefined"
        ? null
        : new ResizeObserver(position);
    observer?.observe(bar);
    window.addEventListener("resize", position);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", position);
    };
  }, [isOpen]);
  const {
    handlePlayPause,
    handleShuffle,
    handleRepeat,
    handlePrevious,
    handleNext,
    handleMuteToggle,
  } = useTransportControls();
  const currentTrackRef = useRef<string | undefined>(currentTrackId);
  const [announcement, setAnnouncement] = useState("");
  const { artworkUrl } = useArtwork(currentTrackId || null, { size: 128 });

  useEffect(() => {
    if (currentTrack && currentTrack.id !== currentTrackRef.current) {
      setAnnouncement(
        `Now playing: ${currentTrack.title} by ${currentTrack.artist}`,
      );
      currentTrackRef.current = currentTrack.id;
    }
  }, [currentTrack]);

  const handleAlbumClick = () => {
    if (!currentTrack || !currentTrack.album) return;
    const albumObj =
      albums.find(
        (a) =>
          a.name === currentTrack.album &&
          a.artist === currentTrack.album_artist,
      ) ||
      albums.find(
        (a) =>
          a.name === currentTrack.album && a.artist === currentTrack.artist,
      ) ||
      albums.find((a) => a.name === currentTrack.album);

    if (albumObj) {
      setSelectedAlbum(albumObj);
    }
  };

  const handleArtistClick = () => {
    if (!currentTrack) return;
    const artistObj =
      artists.find((a) => a.name === currentTrack.album_artist) ||
      artists.find((a) => a.name === currentTrack.artist);

    if (artistObj) {
      setSelectedArtist(artistObj);
    }
  };

  if (!currentTrack && !draftTrack) return null;
  const volumePercent = displayVolume * 100;

  return (
    <div className="player-bar glass-panel-heavy">
      <div className="player-announcer" aria-live="polite" aria-atomic="true">
        {announcement}
      </div>
      {/* ── Progress Bar ── */}
      <PlayerProgressBar
        currentTrack={currentTrack}
        isPlaying={isPlaying}
        reduceVisualEffects={reduceVisualEffects}
        prefersReducedMotion={prefersReducedMotion}
      />

      <div className="player-content">
        {/* ── Left: Now Playing Info ── */}
        <div className="player-left">
          {currentTrack ? (
            <>
              <button
                type="button"
                className={`now-playing-art ${isPlaying ? "is-playing" : ""} ${isTrackDetailsOpen ? "is-active" : ""}`}
                onClick={() => setTrackDetailsOpen(!isTrackDetailsOpen)}
                title="Track details"
                aria-label="Show track details"
                aria-expanded={isTrackDetailsOpen}
              >
                {artworkUrl ? (
                  <img src={artworkUrl} alt="" className="player-artwork-img" />
                ) : (
                  <div className="artwork-placeholder">
                    <Music size={24} />
                  </div>
                )}
              </button>
              <div className="now-playing-info">
                <div
                  className="track-title truncate"
                  title={currentTrack.title}
                >
                  {currentTrack.title}
                </div>
                {currentTrack.album && (
                  <button
                    type="button"
                    className="track-artist now-playing-link"
                    title={currentTrack.album}
                    aria-label={`Go to album ${currentTrack.album}`}
                    onClick={handleAlbumClick}
                  >
                    <span className="truncate">{currentTrack.album}</span>
                  </button>
                )}
                <button
                  type="button"
                  className="track-artist now-playing-link"
                  title={currentTrack.artist}
                  aria-label={`Go to artist ${currentTrack.artist}`}
                  onClick={handleArtistClick}
                >
                  <span className="truncate">{currentTrack.artist}</span>
                </button>
                {qualityInfo && (
                  <div
                    className="playback-quality-info quality-info--left"
                    title={`${qualityInfo.badge} quality details: ${qualityInfo.specs}`}
                  >
                    <span
                      className={`quality-badge ${qualityInfo.isHiRes ? "hi-res" : qualityInfo.isLossless ? "lossless" : "hq"}`}
                    >
                      {qualityInfo.badge}
                    </span>
                    <span className="quality-specs">{qualityInfo.specs}</span>
                  </div>
                )}
              </div>
            </>
          ) : (
            <div className="now-playing-empty">No track playing</div>
          )}
        </div>

        {/* ── Center: Playback Controls ── */}
        <div className="player-center">
          <div className="controls-row">
            <button
              type="button"
              className={`icon-btn shuffle-btn ${shuffle ? "active" : ""}`}
              onClick={handleShuffle}
              title="Shuffle"
              aria-label="Shuffle"
              aria-pressed={shuffle}
            >
              <Shuffle size={18} />
            </button>
            <button
              type="button"
              className="icon-btn"
              title={`Restart / previous track (${modifierKey}+←)`}
              aria-label="Previous track"
              onClick={handlePrevious}
            >
              <SkipBack size={20} />
            </button>
            <button
              type="button"
              className={`play-pause-btn ${isPlaying ? "is-playing" : ""}`}
              onClick={handlePlayPause}
              disabled={!currentTrack}
              aria-label={isPlaying ? "Pause" : "Play"}
              title={isPlaying ? "Pause (Space)" : "Play (Space)"}
            >
              <PlayPauseIcon isPlaying={isPlaying} size={22} />
            </button>
            <button
              type="button"
              className="icon-btn"
              title={`Next track (${modifierKey}+→)`}
              aria-label="Next track"
              onClick={handleNext}
            >
              <SkipForward size={20} />
            </button>
            <button
              type="button"
              className={`icon-btn repeat-btn ${repeatMode !== "off" ? "active" : ""}`}
              onClick={handleRepeat}
              title={`Repeat: ${repeatMode}`}
              aria-label={`Repeat: ${repeatMode}`}
            >
              <Repeat size={18} />
              {repeatMode === "one" && (
                <span className="repeat-one-badge">1</span>
              )}
            </button>
          </div>
          <PlayerTimeDisplay qualityInfo={qualityInfo} />
        </div>

        {/* ── Right: Extra Controls ── */}
        <div className="player-right">
          <button
            type="button"
            ref={eqButton}
            className={`icon-btn track-eq-btn ${hasOverride ? "active" : ""}`}
            onClick={trackEqModal.open}
            disabled={!currentTrack || editingPrevious}
            title={hasOverride ? "Track EQ override active" : "Track EQ"}
            aria-label={hasOverride ? "Track EQ override active" : "Track EQ"}
            aria-pressed={hasOverride}
            aria-expanded={trackEqModal.isReady}
          >
            <SlidersHorizontal size={16} />
          </button>
          <button
            type="button"
            className={`icon-btn queue-btn ${isQueueOpen ? "active" : ""}`}
            onClick={() => setQueueOpen(!isQueueOpen)}
            title="Queue"
            aria-label="Play queue"
            aria-expanded={isQueueOpen}
          >
            <ListMusic size={18} />
          </button>

          <div className="volume-control">
            <button
              type="button"
              className="icon-btn"
              onClick={handleMuteToggle}
              title="Mute"
              aria-label={displayVolume === 0 ? "Unmute" : "Mute"}
            >
              {displayVolume === 0 ? (
                <VolumeX size={18} />
              ) : (
                <Volume2 size={18} />
              )}
            </button>
            <div
              className={`volume-slider-wrapper${isVolumeDragging ? " is-dragging" : ""}`}
              onMouseEnter={() => setIsVolumeHovered(true)}
              onMouseLeave={() => setIsVolumeHovered(false)}
            >
              <AccessibleSlider
                className="volume-slider"
                value={displayVolume}
                min={0}
                max={1}
                step={0.01}
                pageStep={0.1}
                ariaLabel="Volume"
                ariaValueText={`${Math.round(volumePercent)} percent`}
                {...sliderHandlers}
                onInteractionChange={(dragging) => {
                  setIsVolumeDragging(dragging);
                  onInteractionChange(dragging);
                }}
                onFocus={() => setIsVolumeHovered(true)}
                onBlur={() => setIsVolumeHovered(false)}
              >
                <div className="volume-slider-bg">
                  <div
                    className="volume-slider-fill"
                    style={{ width: `${volumePercent}%` }}
                  />
                  <div
                    className="volume-slider-thumb"
                    style={{ left: `${volumePercent}%` }}
                  />
                </div>
              </AccessibleSlider>

              <div
                className={`volume-tooltip ${isVolumeHovered || isVolumeDragging ? "visible" : ""}`}
              >
                {Math.round(volumePercent)}%
              </div>
            </div>
          </div>

          {onMiniPlayer && (
            <button
              type="button"
              className="icon-btn"
              onClick={onMiniPlayer}
              title="Mini Player"
              aria-label="Mini Player"
            >
              <Minimize2 size={18} />
            </button>
          )}
          <button
            type="button"
            className="icon-btn theater-btn"
            onClick={() => {
              if (onTheaterMode) onTheaterMode();
              else void showTheaterMode();
            }}
            title="Theater Mode"
            aria-label="Theater Mode"
          >
            <Maximize2 size={18} />
          </button>
        </div>
      </div>
      {trackEqModal.isReady && eqTrack && anchorRect && (
        <TrackGraphicEqModal
          key={`${eqTrack.id}:${trackEqModal.loadRevision}`}
          track={eqTrack}
          onDraftChange={setDraftTrack}
          trackOverride={trackEqModal.trackOverride}
          overrideLoadState={trackEqModal.overrideLoadState}
          anchorRect={anchorRect}
          onRetry={trackEqModal.retry}
          onSaved={trackEqModal.onSaved}
          onDeleted={trackEqModal.onDeleted}
          onClose={() => {
            trackEqModal.onClose();
            setDraftTrack((draft) => (draft?.id === eqTrack.id ? null : draft));
          }}
          onExplicitEdit={trackEqModal.noteExplicitEdit}
          captureExplicitEditToken={trackEqModal.captureExplicitEditToken}
        />
      )}
    </div>
  );
}
