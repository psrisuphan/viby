import { create } from "zustand";
import { comparePlaybackCursor } from "./playbackSyncOrder";

const MAX_SMOOTH_STEP_SECS = 0.5;

interface PlaybackProgressState {
  positionSecs: number;
  durationSecs: number;
  generation: number;
  sequence: number;
  jumpId: number;
  seekPercent: number | null;
  setProgress: (
    positionSecs: number,
    durationSecs: number,
    generation: number,
    sequence: number,
  ) => void;
  /** Redraw at the current position without animating from the last one. */
  markJump: () => void;
  setSeekPercent: (percent: number | null) => void;
}

export const usePlaybackProgressStore = create<PlaybackProgressState>(
  (set) => ({
    positionSecs: 0,
    durationSecs: 0,
    generation: 0,
    sequence: 0,
    jumpId: 0,
    seekPercent: null,
    setProgress: (positionSecs, durationSecs, generation, sequence) =>
      set((state) => {
        if (
          comparePlaybackCursor(
            { generation, sequence },
            { generation: state.generation, sequence: state.sequence },
          ) <= 0
        ) {
          return state;
        }
        // A counter preserves the jump even if React batches it with the next tick.
        const jumped =
          generation !== state.generation ||
          positionSecs < state.positionSecs ||
          positionSecs > state.positionSecs + MAX_SMOOTH_STEP_SECS;
        return {
          positionSecs,
          durationSecs,
          generation,
          sequence,
          jumpId: jumped ? state.jumpId + 1 : state.jumpId,
        };
      }),
    markJump: () => set((state) => ({ jumpId: state.jumpId + 1 })),
    setSeekPercent: (seekPercent) => set({ seekPercent }),
  }),
);
