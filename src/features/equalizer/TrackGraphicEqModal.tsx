import { Music, RotateCcw, SlidersHorizontal, X } from "lucide-react";
import { useEffect, useLayoutEffect, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import { useUiStore } from "../../app/state/uiStore";
import {
  clearTrackEqOverride,
  deleteTrackEqOverride,
  getTrackEqOverride,
  previewTrackEqOverride,
  saveTrackEqOverride,
} from "../../infrastructure/ipc/tauri";
import AccessibleDialog from "../../shared/components/AccessibleDialog";
import ConfirmDialog from "../../shared/components/ConfirmDialog";
import { useArtwork } from "../../shared/hooks/useArtwork";
import type { Track, TrackEqOverride } from "../../shared/types";
import {
  notifyActionFailure,
  runActionWithFeedback,
} from "../../shared/utils/actionFeedback";
import { usePlayerStore } from "../playback/playerStore";
import {
  isCurrentTrack,
  type TrackEqOverrideLoadState,
} from "../playback/useTrackEqModal";
import { EQ_BAND_COUNT, useSettingsStore } from "../settings/settingsStore";
import { GAIN_MAX, GAIN_MIN } from "./eqConstants";
import GraphicEqEditor from "./GraphicEqEditor";
import PreampControl from "./PreampControl";
import { enqueueTrackEqOperation } from "./trackEqOperations";
import "./EqualizerTab.css";
import "./TrackGraphicEqModal.css";

const POPOVER_MAX_WIDTH = 500;

function clampGain(value: number) {
  return Math.min(GAIN_MAX, Math.max(GAIN_MIN, Math.round(value * 10) / 10));
}

interface Props {
  track: Track;
  trackOverride: TrackEqOverride | null;
  overrideLoadState?: TrackEqOverrideLoadState;
  anchorRect: DOMRect;
  onRetry?: () => void;
  onSaved: (override: TrackEqOverride, restoreToken?: number) => void;
  onDeleted: (restoreToken?: number) => void;
  onClose: () => void;
  onDraftChange?: (track: Track | null) => void;
  onExplicitEdit?: () => void;
  captureExplicitEditToken?: () => number;
}

export default function TrackGraphicEqModal({
  track,
  trackOverride,
  overrideLoadState = "loaded",
  anchorRect,
  onRetry,
  onSaved,
  onDeleted,
  onClose,
  onDraftChange,
  onExplicitEdit,
  captureExplicitEditToken,
}: Props) {
  const globalEnabled = useSettingsStore((s) => s.eqEnabled);
  const globalPreamp = useSettingsStore((s) => s.eqPreamp);
  const globalGains = useSettingsStore((s) => s.eqGains);
  const openSettings = useUiStore((s) => s.openSettings);
  const { artworkUrl } = useArtwork(track.id, {
    size: 128,
  });

  const startingProfile = useMemo(
    () => ({
      enabled: trackOverride?.enabled ?? false,
      preamp: trackOverride?.preamp_db ?? globalPreamp,
      gains:
        trackOverride?.gains.length === EQ_BAND_COUNT
          ? trackOverride.gains
          : globalGains.slice(0, EQ_BAND_COUNT),
    }),
    [trackOverride, globalEnabled, globalPreamp, globalGains],
  );

  const [enabled, setEnabled] = useState(startingProfile.enabled);
  const [preamp, setPreamp] = useState(startingProfile.preamp);
  const [gains, setGains] = useState(startingProfile.gains);
  const [overrideToggled, setOverrideToggled] = useState(false);
  const [hasExplicitEdit, setHasExplicitEdit] = useState(false);
  const [discardTarget, setDiscardTarget] = useState<
    "close" | "settings" | null
  >(null);
  const persistedStateLoaded = overrideLoadState === "loaded";
  // Enabling the controls only starts a preview. Disabling a saved profile
  // would delete it, and edited values still matter with the controls hidden.
  const hasUnsavedChanges =
    preamp !== startingProfile.preamp ||
    gains.some((gain, i) => gain !== startingProfile.gains[i]) ||
    (startingProfile.enabled && !enabled);
  useLayoutEffect(() => {
    onDraftChange?.(hasUnsavedChanges ? track : null);
  }, [hasUnsavedChanges, onDraftChange, track]);
  const isActive = usePlayerStore((s) => s.currentTrack?.id === track.id);
  const eqStatus = !isActive
    ? "Playback changed · Preview paused"
    : overrideLoadState === "failed"
      ? "Couldn't load track EQ"
      : overrideLoadState === "loading"
        ? "Loading track EQ…"
        : trackOverride
          ? enabled
            ? "Overriding global EQ"
            : "Track EQ disabled"
          : enabled
            ? "Overriding global EQ"
            : globalEnabled
              ? "Using global EQ"
              : "Global EQ disabled";

  useEffect(() => {
    if (!isActive) return;
    // Without the persisted state, mount/Cancel/Done must not guess "no
    // override" and clear a saved runtime or database override. Wait for an
    // explicit user edit (or a successful retry) before previewing.
    if (!persistedStateLoaded && !hasExplicitEdit) return;
    if (!enabled) {
      // A saved disabled override must stay an explicit track override while
      // the modal is open. Only an explicit toggle-off returns to global EQ.
      if (trackOverride && !overrideToggled) {
        enqueueTrackEqOperation(() =>
          previewTrackEqOverride(
            track.id,
            false,
            trackOverride.preamp_db,
            trackOverride.gains,
          ),
        ).catch((err) => {
          console.error("Failed to preview track EQ:", err);
          notifyActionFailure(err, "Couldn't preview track EQ settings.");
        });
      } else {
        enqueueTrackEqOperation(() => clearTrackEqOverride(track.id)).catch(
          (err) => {
            console.error("Failed to restore global EQ:", err);
            notifyActionFailure(
              err,
              "Couldn't restore global EQ for this track.",
            );
          },
        );
      }
      return;
    }

    enqueueTrackEqOperation(() =>
      previewTrackEqOverride(track.id, enabled, preamp, gains),
    ).catch((err) => {
      console.error("Failed to preview track EQ:", err);
      notifyActionFailure(err, "Couldn't preview track EQ settings.");
    });
  }, [
    track.id,
    isActive,
    enabled,
    preamp,
    gains,
    overrideToggled,
    trackOverride,
    persistedStateLoaded,
    hasExplicitEdit,
  ]);

  const restoreAndClose = () => {
    if (persistedStateLoaded) {
      const isRestoreCurrent = () => isCurrentTrack(track.id);
      const restore = trackOverride
        ? () =>
            previewTrackEqOverride(
              track.id,
              trackOverride.enabled,
              trackOverride.preamp_db,
              trackOverride.gains,
            )
        : () => clearTrackEqOverride(track.id);
      void runActionWithFeedback(
        () =>
          enqueueTrackEqOperation(async () => {
            if (!isRestoreCurrent()) return;
            try {
              await restore();
            } catch (error) {
              // A restore that races a track switch must not surface a stale
              // failure toast on the newly active track.
              if (isRestoreCurrent()) throw error;
            }
          }),
        { failureMessage: "Couldn't restore the previous EQ settings." },
      );
    } else if (hasExplicitEdit) {
      // An explicit edit previewed changes before the persisted override was
      // known. Refetch it on cancel so we restore the real saved state (or
      // clear it when no override exists) instead of leaking the preview.
      const restoreToken = captureExplicitEditToken?.();
      const isRestoreCurrent = () => isCurrentTrack(track.id);
      const tokenAdvanced = () =>
        restoreToken !== undefined &&
        captureExplicitEditToken?.() !== restoreToken;
      const notifySaved = (saved: TrackEqOverride) => {
        if (restoreToken === undefined) onSaved(saved);
        else onSaved(saved, restoreToken);
      };
      const notifyDeleted = () => {
        if (restoreToken === undefined) onDeleted();
        else onDeleted(restoreToken);
      };
      void runActionWithFeedback(
        () =>
          enqueueTrackEqOperation(async () => {
            try {
              if (!isRestoreCurrent()) return;
              const saved = await getTrackEqOverride(track.id);
              if (!isRestoreCurrent()) return;
              if (saved) {
                if (!tokenAdvanced()) {
                  await previewTrackEqOverride(
                    track.id,
                    saved.enabled,
                    saved.preamp_db,
                    saved.gains,
                  );
                  if (!isRestoreCurrent()) return;
                }
                // Always carry the restore token: the user may have edited
                // while the fetch or preview was in flight, in which case hook
                // reconciliation must not remount and overwrite newer edits.
                notifySaved(saved);
              } else {
                if (!tokenAdvanced()) {
                  await clearTrackEqOverride(track.id);
                  if (!isRestoreCurrent()) return;
                }
                notifyDeleted();
              }
            } catch (error) {
              // A stale restore for a track that is no longer current must not
              // surface an error toast on the new track.
              if (isRestoreCurrent()) throw error;
            }
          }),
        { failureMessage: "Couldn't restore the previous EQ settings." },
      );
    }
    onClose();
  };

  // Clicking outside and Escape are easy to do by accident, so they ask first.
  // The preview keeps playing until the user decides.
  const requestClose = () => {
    if (hasUnsavedChanges) setDiscardTarget("close");
    else restoreAndClose();
  };

  const save = () =>
    runActionWithFeedback(
      () =>
        enqueueTrackEqOperation(async () => {
          if (!enabled) {
            // Only an explicit toggle-off deletes a persisted override. When
            // the load failed and the user never edited, keep both runtime and
            // database untouched.
            if (
              overrideToggled &&
              (trackOverride !== null || !persistedStateLoaded)
            ) {
              await deleteTrackEqOverride(track.id);
              onDeleted();
            }
            onClose();
            return;
          }

          const saved = await saveTrackEqOverride(
            track.id,
            enabled,
            preamp,
            gains,
          );
          onSaved(saved);
          onClose();
        }),
      { failureMessage: "Couldn't save the track EQ settings." },
    );

  const openGlobalEq = () => {
    if (hasUnsavedChanges) {
      setDiscardTarget("settings");
      return;
    }
    if (hasExplicitEdit) restoreAndClose();
    else onClose();
    openSettings("equalizer");
  };

  const markExplicitEdit = () => {
    setHasExplicitEdit(true);
    onExplicitEdit?.();
  };

  const updatePreamp = (value: number) => {
    markExplicitEdit();
    setPreamp(value);
  };

  const resetFlat = () => {
    markExplicitEdit();
    setPreamp(0);
    setGains(Array(EQ_BAND_COUNT).fill(0));
  };

  const setBand = (index: number, value: number) => {
    markExplicitEdit();
    setGains((current) => {
      const next = current.slice(0, EQ_BAND_COUNT);
      next[index] = clampGain(value);
      return next;
    });
  };

  const popoverWidth = Math.min(POPOVER_MAX_WIDTH, window.innerWidth - 24);
  const left = Math.min(
    window.innerWidth - popoverWidth / 2 - 12,
    Math.max(popoverWidth / 2 + 12, anchorRect.left + anchorRect.width / 2),
  );
  const bottom = Math.max(0, window.innerHeight - anchorRect.top);

  return createPortal(
    <AccessibleDialog
      ariaLabel={`Track equalizer for ${track.title}`}
      overlayClassName="track-eq-popover-layer"
      contentClassName="track-eq-popover"
      overlayStyle={{ bottom }}
      contentStyle={{ left }}
      overlayContent={
        <button
          type="button"
          className="track-eq-popover-scrim"
          aria-label="Close Track EQ"
          onClick={requestClose}
        />
      }
      modal={false}
      trapFocus={false}
      closeOnBackdrop={false}
      noDrag
      onClose={requestClose}
    >
      <div className="track-eq-header">
        <div className="track-eq-track-identity">
          <div className="track-eq-artwork">
            {artworkUrl ? (
              <img src={artworkUrl} alt="" draggable={false} />
            ) : (
              <Music size={20} />
            )}
          </div>
          <div className="track-eq-track-copy">
            <div className="track-eq-overline">Per-track equalizer</div>
            <strong className="track-eq-track-title truncate">
              {track.title}
            </strong>
            <span className="track-eq-track-artist truncate">
              {track.artist}
            </span>
            <span
              className={`track-eq-status${eqStatus === "Overriding global EQ" ? " is-active" : ""}`}
            >
              {eqStatus}
            </span>
            {overrideLoadState === "failed" &&
              !hasUnsavedChanges &&
              onRetry && (
                <button
                  type="button"
                  className="track-eq-retry"
                  onClick={onRetry}
                >
                  Retry
                </button>
              )}
          </div>
        </div>
        <button
          type="button"
          className="icon-btn track-eq-close"
          onClick={requestClose}
          title="Cancel"
        >
          <X size={17} />
        </button>
      </div>

      <div className="track-eq-profile">
        <label className="track-eq-override">
          <span className="track-eq-override-copy">
            <strong>Override global EQ</strong>
            <small>{enabled ? "On" : "Off"}</small>
          </span>
          <span className="track-eq-toggle-switch">
            <input
              aria-label="Override global EQ"
              type="checkbox"
              checked={enabled}
              onChange={(event) => {
                setOverrideToggled(true);
                markExplicitEdit();
                setEnabled(event.target.checked);
              }}
            />
            <span className="track-eq-toggle-track">
              <span className="track-eq-toggle-thumb" />
            </span>
          </span>
        </label>
      </div>

      {enabled && (
        <div className="track-eq-workspace">
          <div className="track-eq-workspace-header">
            <div>
              <strong>Graphic EQ</strong>
              <span>10 bands · ±12 dB</span>
            </div>
            <button
              type="button"
              className="track-eq-reset"
              onClick={resetFlat}
              title="Reset flat"
            >
              <RotateCcw size={14} />
              Reset
            </button>
          </div>
          <div className="track-eq-board">
            <GraphicEqEditor
              gains={gains}
              labelSuffix="Hz track EQ gain"
              onChange={setBand}
            />
            <PreampControl
              value={preamp}
              label="Track EQ preamp gain"
              onChange={updatePreamp}
            />
          </div>
        </div>
      )}

      <div className="track-eq-actions">
        <button
          type="button"
          className="track-eq-settings-link"
          onClick={openGlobalEq}
        >
          <SlidersHorizontal size={14} />
          Global EQ settings
        </button>
        <div className="track-eq-action-group">
          <button
            type="button"
            className="track-eq-secondary"
            onClick={requestClose}
          >
            Cancel
          </button>
          <button type="button" className="track-eq-primary" onClick={save}>
            {enabled ? "Save profile" : "Done"}
          </button>
        </div>
      </div>
      {discardTarget &&
        // Portalled because the popover clips and transforms its children.
        createPortal(
          <div className="track-eq-confirm-layer">
            <ConfirmDialog
              title="Discard track EQ changes?"
              description={`Your unsaved EQ changes for “${track.title}” will be lost.`}
              confirmLabel="Discard changes"
              cancelLabel="Keep editing"
              onConfirm={() => {
                setDiscardTarget(null);
                restoreAndClose();
                if (discardTarget === "settings") openSettings("equalizer");
              }}
              onCancel={() => setDiscardTarget(null)}
            />
          </div>,
          document.body,
        )}
    </AccessibleDialog>,
    document.body,
  );
}
