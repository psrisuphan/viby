import { useCallback, useEffect, useRef, useState } from "react";
import { getTrackEqOverride } from "../../infrastructure/ipc/tauri";
import type { TrackEqOverride } from "../../shared/types";
import { usePlayerStore } from "./playerStore";

export type TrackEqOverrideLoadState = "idle" | "loading" | "loaded" | "failed";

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
  const [overrideLoadState, setOverrideLoadState] =
    useState<TrackEqOverrideLoadState>("idle");
  const [loadRevision, setLoadRevision] = useState(0);
  const [anchorRect, setAnchorRect] = useState<DOMRect | null>(null);
  const requestRef = useRef(0);
  const explicitEditTokenRef = useRef(0);

  const noteExplicitEdit = useCallback(() => {
    explicitEditTokenRef.current += 1;
  }, []);

  const captureExplicitEditToken = useCallback(
    () => explicitEditTokenRef.current,
    [],
  );

  const loadOverride = useCallback((trackId: string) => {
    const request = ++requestRef.current;
    const editToken = explicitEditTokenRef.current;
    setOverrideLoadState("loading");
    getTrackEqOverride(trackId)
      .then((override) => {
        if (request !== requestRef.current) return;
        setTrackOverride(override);
        setOverrideLoadState("loaded");
        setLoadedTrackId(trackId);
        if (explicitEditTokenRef.current === editToken) {
          setLoadRevision((revision) => revision + 1);
        }
      })
      .catch((err) => {
        if (request !== requestRef.current) return;
        console.error("Failed to load track EQ override:", err);
        // Keep the failure distinct from a confirmed "no override" result so
        // the modal cannot clear a saved runtime override by accident.
        setTrackOverride(null);
        setOverrideLoadState("failed");
        setLoadedTrackId(trackId);
      });
  }, []);

  useEffect(() => {
    setIsOpen(false);
    setLoadedTrackId(null);
    setTrackOverride(null);
    setOverrideLoadState("idle");
    setAnchorRect(null);
    if (!currentTrackId) return;

    loadOverride(currentTrackId);
    return () => {
      requestRef.current += 1;
    };
  }, [currentTrackId, loadOverride]);

  const open = (rect: DOMRect) => {
    if (!currentTrackId) return;
    setAnchorRect(rect);
    setIsOpen(true);
  };

  const guard = (update: () => void) => {
    if (currentTrackId && isCurrentTrack(currentTrackId)) update();
  };

  const retry = useCallback(() => {
    if (currentTrackId) loadOverride(currentTrackId);
  }, [currentTrackId, loadOverride]);

  return {
    isOpen,
    trackOverride,
    overrideLoadState,
    loadRevision,
    anchorRect,
    isReady:
      isOpen &&
      currentTrackId !== undefined &&
      loadedTrackId === currentTrackId &&
      anchorRect !== null,
    open,
    retry,
    noteExplicitEdit,
    captureExplicitEditToken,
    onSaved: (saved: TrackEqOverride, restoreToken?: number) =>
      guard(() => {
        if (saved.track_id !== currentTrackId) return;
        requestRef.current += 1;
        setTrackOverride(saved);
        setOverrideLoadState("loaded");
        setLoadedTrackId(currentTrackId ?? null);
        if (
          restoreToken === undefined ||
          explicitEditTokenRef.current === restoreToken
        ) {
          setLoadRevision((revision) => revision + 1);
        }
      }),
    onDeleted: (restoreToken?: number) =>
      guard(() => {
        requestRef.current += 1;
        setTrackOverride(null);
        setOverrideLoadState("loaded");
        setLoadedTrackId(currentTrackId ?? null);
        if (
          restoreToken === undefined ||
          explicitEditTokenRef.current === restoreToken
        ) {
          setLoadRevision((revision) => revision + 1);
        }
      }),
    onClose: () => guard(() => setIsOpen(false)),
  };
}
