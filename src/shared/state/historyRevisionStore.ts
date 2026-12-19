import { create } from "zustand";

interface HistoryRevisionState {
  revision: number;
  bumpHistoryRevision: () => void;
}

/**
 * Bumped after a successful play-history clear so views holding history
 * reads (e.g. Home) can drop stale results instead of repopulating.
 */
export const useHistoryRevisionStore = create<HistoryRevisionState>((set) => ({
  revision: 0,
  bumpHistoryRevision: () => set((state) => ({ revision: state.revision + 1 })),
}));
