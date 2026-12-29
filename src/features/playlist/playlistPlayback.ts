import {
  addTracksToQueue,
  addTracksToQueueNext,
  playTracks,
} from "../../infrastructure/ipc/tauri";
import type { Track } from "../../shared/types";
import { runActionWithFeedback } from "../../shared/utils/actionFeedback";
import { randomIndex } from "../../shared/utils/randomize";

// The sidebar reads saved tracks on demand. The page supplies its visible
// order, including any pending edits and repeated songs.
export function playlistPlayback(getTracks: () => Track[] | Promise<Track[]>) {
  const play = (shuffle: boolean) =>
    runActionWithFeedback(
      async () => {
        // Issue playback synchronously when the page already has the tracks.
        const source = getTracks();
        const tracks = Array.isArray(source) ? source : await source;
        if (!tracks.length) return;
        await playTracks(
          tracks.map(({ id }) => id),
          shuffle ? randomIndex(tracks.length) : 0,
          shuffle,
        );
      },
      {
        failureMessage: shuffle
          ? "Couldn't shuffle this playlist."
          : "Couldn't play this playlist.",
      },
    );

  const queue = (next: boolean) =>
    runActionWithFeedback(
      async () => {
        const tracks = await getTracks();
        if (!tracks.length) return 0;
        const enqueue = next ? addTracksToQueueNext : addTracksToQueue;
        await enqueue(tracks.map(({ id }) => id));
        return tracks.length;
      },
      {
        failureMessage: next
          ? "Couldn't play this playlist next."
          : "Couldn't add this playlist to the queue.",
        successMessage: (count) =>
          !count
            ? ""
            : next
              ? `Queued ${count} tracks to play next`
              : `Added ${count} tracks to queue`,
      },
    );

  return {
    play: () => play(false),
    shuffle: () => play(true),
    playNext: () => queue(true),
    addToQueue: () => queue(false),
  };
}
