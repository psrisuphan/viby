import {
  getAlbums,
  getAllTracks,
  getArtists,
  refreshPlaybackMetadata,
} from "../../infrastructure/ipc/tauri";
import { formatInvokeError } from "../../shared/utils/errorMessage";
import {
  applyFreshPlaylistList,
  readPlaylistList,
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
    const playlistResult = await applyFreshPlaylistList(
      (playlists) => {
        library.setLibraryData({ tracks, albums, artists, playlists });
      },
      {
        initialSnapshot: initialPlaylistSnapshot,
        isActive: () => request === latestRequest,
      },
    );
    if (playlistResult === "cancelled") return;

    latestAcceptedRequest = request;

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
