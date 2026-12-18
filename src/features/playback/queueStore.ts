// ============================================
// Viby — Queue Store (Zustand)
// Manages the playback queue, perfectly synced with Rust backend
// ============================================

import { create } from "zustand";
import type { QueuePayload, Track } from "../../shared/types";
import type { QueueOrderAcceptance } from "./playbackSyncOrder";

export interface QueueState {
  tracks: Track[];
  currentIndex: number | null;

  // Actions
  setQueueState: (payload: QueuePayload) => void;
  setCurrentIndex: (currentIndex: number | null) => void;
}

/** Merge a backend queue payload with the locally applied newer portions. */
export function mergeQueuePayload(
  current: Pick<QueueState, "tracks" | "currentIndex">,
  incoming: QueuePayload,
  acceptance: QueueOrderAcceptance,
): QueuePayload {
  if (acceptance.applyQueue && acceptance.applyCursor) return incoming;
  return {
    revision: incoming.revision,
    tracks: acceptance.applyQueue ? incoming.tracks : current.tracks,
    current_index: acceptance.applyCursor
      ? incoming.current_index
      : current.currentIndex,
  };
}

export const useQueueStore = create<QueueState>((set) => ({
  tracks: [],
  currentIndex: null,

  setQueueState: (payload) =>
    set({
      tracks: payload.tracks,
      currentIndex: payload.current_index,
    }),
  setCurrentIndex: (currentIndex) => set({ currentIndex }),
}));
