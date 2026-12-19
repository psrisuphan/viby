import { create } from "zustand";

interface PlaylistRevisionState {
  revisions: Record<string, number>;
  bumpPlaylistRevision: (playlistId: string) => void;
}

/**
 * Per-playlist revision bumped after a successful entries write so an open
 * PlaylistView reloads instead of playing stale entries.
 */
export const usePlaylistRevisionStore = create<PlaylistRevisionState>(
  (set) => ({
    revisions: {},
    bumpPlaylistRevision: (playlistId) =>
      set((state) => ({
        revisions: {
          ...state.revisions,
          [playlistId]: (state.revisions[playlistId] ?? 0) + 1,
        },
      })),
  }),
);

export function bumpPlaylistRevision(playlistId: string) {
  usePlaylistRevisionStore.getState().bumpPlaylistRevision(playlistId);
}
