import { useUiStore } from "../../app/state/uiStore";
import {
  addToPlaylist,
  createPlaylist,
  deletePlaylist,
} from "../../infrastructure/ipc/tauri";
import { useToastStore } from "../../shared/state/toastStore";
import type { Playlist } from "../../shared/types";
import { notifyActionFailure } from "../../shared/utils/actionFeedback";
import { refreshPlaylistList, updatePlaylistList } from "./playlistList";

let writeTail = Promise.resolve();

function writePlaylist<T>(write: () => Promise<T>): Promise<T> {
  const result = writeTail.then(write);
  writeTail = result.then(
    () => {},
    () => {},
  );
  return result;
}

export function createSavedPlaylist(name: string) {
  return writePlaylist(async () => {
    const playlist = await createPlaylist(name);
    updatePlaylistList((rows) =>
      [...rows.filter(({ id }) => id !== playlist.id), playlist].sort((a, b) =>
        a.name.localeCompare(b.name, undefined, { sensitivity: "base" }),
      ),
    );
    return playlist;
  });
}

export async function addToSavedPlaylist(id: string, trackIds: string[]) {
  await writePlaylist(async () => {
    await addToPlaylist(id, trackIds);
    updatePlaylistList();
  });
  // The write succeeded even if the follow-up read fails.
  await refreshPlaylistList().catch((error) =>
    console.error("Failed to refresh playlists:", error),
  );
}

export async function deleteSavedPlaylist({ id, name }: Playlist) {
  try {
    await writePlaylist(async () => {
      await deletePlaylist(id);
      updatePlaylistList((rows) => rows.filter((row) => row.id !== id));
      const navigation = useUiStore.getState();
      if (navigation.activePlaylist?.id === id) {
        navigation.setActiveSection("home");
      }
    });
    useToastStore.getState().addToast(`Deleted playlist "${name}"`, "success");
    return true;
  } catch (error) {
    console.error("Failed to delete playlist:", error);
    notifyActionFailure(error, "Couldn't delete the playlist.");
    return false;
  }
}
