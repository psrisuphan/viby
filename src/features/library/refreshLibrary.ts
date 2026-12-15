import {
  getAlbums,
  getAllTracks,
  getArtists,
  refreshPlaybackMetadata,
} from "../../infrastructure/ipc/tauri";
import { formatInvokeError } from "../../shared/utils/errorMessage";
import {
  acceptPlaylistList,
  readPlaylistList,
  wasPlaylistListInvalidated,
} from "../playlist/playlistList";
import { useLibraryStore } from "./libraryStore";

let latestRequest = 0;
let latestAcceptedRequest = 0;
let playbackRefresh = Promise.resolve();

export async function refreshLibrary(): Promise<void> {
  const request = ++latestRequest;
  const library = useLibraryStore.getState();
  library.setLibraryLoading();

  try {
    const [tracks, albums, artists, initialPlaylistSnapshot] =
      await Promise.all([
        getAllTracks(),
        getAlbums(),
        getArtists(),
        readPlaylistList(),
      ]);
    let playlistSnapshot = initialPlaylistSnapshot;
    while (
      request === latestRequest &&
      wasPlaylistListInvalidated(playlistSnapshot)
    ) {
      playlistSnapshot = await readPlaylistList();
    }
    if (request !== latestRequest) return;

    latestAcceptedRequest = request;
    library.setLibraryData({
      tracks,
      albums,
      artists,
      playlists:
        acceptPlaylistList(playlistSnapshot) ??
        useLibraryStore.getState().playlists,
    });

    // The IPC mutates playback state. Serialize accepted updates and skip a
    // queued update if a newer snapshot was accepted before it can start.
    playbackRefresh = playbackRefresh
      .then(async () => {
        if (request === latestAcceptedRequest) await refreshPlaybackMetadata();
      })
      .catch((error) =>
        console.error("Failed to refresh playback metadata:", error),
      );
  } catch (error) {
    if (request !== latestRequest) return;

    library.setLibraryLoadError(
      formatInvokeError(error, "Couldn't load your library."),
    );
    console.error("Failed to load library data:", error);
  }
}
