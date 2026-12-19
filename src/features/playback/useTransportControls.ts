import {
  cycleRepeatPlayback,
  nextTrack,
  previousTrack,
  seekTo,
  toggleMutePlayback,
  toggleShufflePlayback,
} from "../../infrastructure/ipc/tauri";
import { runActionWithFeedback } from "../../shared/utils/actionFeedback";
import { togglePlayback } from "./playbackActions";
import { usePlaybackProgressStore } from "./playbackProgressStore";
import { usePlayerStore } from "./playerStore";

export function useTransportControls() {
  const isPlaying = usePlayerStore((s) => s.isPlaying);
  const currentTrack = usePlayerStore((s) => s.currentTrack);

  const handlePlayPause = () => {
    if (!currentTrack) return;
    void togglePlayback(isPlaying);
  };

  const handleShuffle = () =>
    runActionWithFeedback(() => toggleShufflePlayback(), {
      failureMessage: "Could not change shuffle mode.",
    });

  const handleRepeat = () =>
    runActionWithFeedback(() => cycleRepeatPlayback(), {
      failureMessage: "Could not change repeat mode.",
    });

  const handlePrevious = () => {
    void runActionWithFeedback(
      async () => {
        if (usePlaybackProgressStore.getState().positionSecs > 3)
          await seekTo(0);
        else await previousTrack(true);
      },
      { failureMessage: "Could not go to the previous track." },
    );
  };

  const handleNext = () => {
    void runActionWithFeedback(() => nextTrack(true), {
      failureMessage: "Could not go to the next track.",
    });
  };

  const handleMuteToggle = () =>
    runActionWithFeedback(() => toggleMutePlayback(), {
      failureMessage: "Could not change volume.",
    });

  return {
    handlePlayPause,
    handleShuffle,
    handleRepeat,
    handlePrevious,
    handleNext,
    handleMuteToggle,
  };
}
