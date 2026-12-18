import { useEffect, useState } from "react";
import { getTrackEqOverride } from "../../infrastructure/ipc/tauri";
import type { TrackEqOverride } from "../../shared/types";
import { usePlayerStore } from "./playerStore";

/** A queued async update must not leak into a different current track. */
export function isCurrentTrack(trackId: string): boolean {
  return usePlayerStore.getState().currentTrack?.id === trackId;
}

export function useTrackEqModal(currentTrackId: string | undefined) {
  const [isOpen, setIsOpen] = useState(false);
  const [loadedTrackId, setLoadedTrackId] = useState<string | null>(null);
  const [trackOverride, setTrackOverride] = useState<TrackEqOverride | null>(
    null,
  );
  const [anchorRect, setAnchorRect] = useState<DOMRect | null>(null);

  useEffect(() => {
    let cancelled = false;
    setIsOpen(false);
    setLoadedTrackId(null);
    setTrackOverride(null);
    setAnchorRect(null);
    if (!currentTrackId) return;

    getTrackEqOverride(currentTrackId)
      .then((override) => {
        if (cancelled) return;
        setTrackOverride(override);
        setLoadedTrackId(currentTrackId);
      })
      .catch((err) => {
        if (cancelled) return;
        console.error("Failed to load track EQ override:", err);
        // Let the modal open with a global-EQ fallback instead of remaining
        // permanently blocked on a failed fetch for this track.
        setTrackOverride(null);
        setLoadedTrackId(currentTrackId);
      });

    return () => {
      cancelled = true;
    };
  }, [currentTrackId]);

  const open = (rect: DOMRect) => {
    if (!currentTrackId) return;
    setAnchorRect(rect);
    setIsOpen(true);
  };

  const guard = (update: () => void) => {
    if (currentTrackId && isCurrentTrack(currentTrackId)) update();
  };

  return {
    isOpen,
    trackOverride,
    anchorRect,
    isReady:
      isOpen &&
      currentTrackId !== undefined &&
      loadedTrackId === currentTrackId &&
      anchorRect !== null,
    open,
    onSaved: (saved: TrackEqOverride) => guard(() => setTrackOverride(saved)),
    onDeleted: () => guard(() => setTrackOverride(null)),
    onClose: () => guard(() => setIsOpen(false)),
  };
}
