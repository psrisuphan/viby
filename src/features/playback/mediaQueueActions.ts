import {
  addToQueue,
  addToQueueNext,
  addTracksToQueue,
  addTracksToQueueNext,
  getAlbumTracks,
  playAlbum,
} from "../../infrastructure/ipc/tauri";
import type { Album, Track } from "../../shared/types";
import { runActionWithFeedback } from "../../shared/utils/actionFeedback";

export function trackActions(track: Track, play: () => void) {
  return {
    play,
    playNext: () =>
      runActionWithFeedback(() => addToQueueNext(track.id), {
        failureMessage: `Couldn't play "${track.title}" next.`,
        successMessage: `Queued "${track.title}" to play next`,
      }),
    addToQueue: () =>
      runActionWithFeedback(() => addToQueue(track.id), {
        failureMessage: `Couldn't add "${track.title}" to the queue.`,
        successMessage: `Added "${track.title}" to queue`,
      }),
  };
}

export function albumActions(album: Album) {
  const queueAlbum = (next: boolean) =>
    runActionWithFeedback(
      async () => {
        const tracks = await getAlbumTracks(album.name, album.artist);
        if (!tracks.length) return 0;
        const enqueue = next ? addTracksToQueueNext : addTracksToQueue;
        await enqueue(tracks.map(({ id }) => id));
        return tracks.length;
      },
      {
        failureMessage: next
          ? `Couldn't queue album "${album.name}" next.`
          : `Couldn't add album "${album.name}" to the queue.`,
        successMessage: (count) => {
          if (!count) return "";
          const songs = `${count} track${count === 1 ? "" : "s"}`;
          return next
            ? `Queued ${songs} to play next`
            : `Added ${songs} to queue`;
        },
      },
    );

  return {
    play: () =>
      runActionWithFeedback(() => playAlbum(album.name, album.artist, false), {
        failureMessage: `Couldn't play album "${album.name}".`,
      }),
    playNext: () => queueAlbum(true),
    addToQueue: () => queueAlbum(false),
  };
}
