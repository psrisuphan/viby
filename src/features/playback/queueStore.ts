// ============================================
// Viby — Queue Store (Zustand)
// Manages the playback queue, perfectly synced with Rust backend
// ============================================

import { create } from "zustand";
import type { QueuePayload, Track } from "../../shared/types";
import type { QueueOrderAcceptance } from "./playbackSyncOrder";

export interface QueueState {
  tracks: Track[];
  /** Per-occurrence entry IDs parallel to `tracks` (see QueuePayload). */
  entryIds: number[];
  currentIndex: number | null;
  /** Revision of the last applied queue payload; guards drag reorders. */
  revision: number;

  // Actions
  setQueueState: (payload: QueuePayload) => void;
  setCurrentIndex: (currentIndex: number | null) => void;
}

/** Merge a backend queue payload with the locally applied newer portions. */
export function mergeQueuePayload(
  current: Pick<QueueState, "tracks" | "currentIndex" | "entryIds">,
  incoming: QueuePayload,
  acceptance: QueueOrderAcceptance,
): QueuePayload {
  if (acceptance.applyQueue && acceptance.applyCursor) return incoming;
  return {
    revision: incoming.revision,
    tracks: acceptance.applyQueue ? incoming.tracks : current.tracks,
    entry_ids: acceptance.applyQueue ? incoming.entry_ids : current.entryIds,
    current_index: acceptance.applyCursor
      ? incoming.current_index
      : current.currentIndex,
  };
}

export const useQueueStore = create<QueueState>((set) => ({
  tracks: [],
  entryIds: [],
  currentIndex: null,
  revision: 0,

  setQueueState: (payload) =>
    set({
      tracks: payload.tracks,
      entryIds: payload.entry_ids,
      currentIndex: payload.current_index,
      revision: payload.revision,
    }),
  setCurrentIndex: (currentIndex) => set({ currentIndex }),
}));
