import { useUiStore } from "../../app/state/uiStore";
import {
  addToPlaylist,
  createPlaylist,
  deletePlaylist,
  removeFromPlaylist,
  renamePlaylist,
  reorderPlaylist,
} from "../../infrastructure/ipc/tauri";
import { useToastStore } from "../../shared/state/toastStore";
import type { Playlist } from "../../shared/types";
import { notifyActionFailure } from "../../shared/utils/actionFeedback";
import { refreshPlaylistList, updatePlaylistList } from "./playlistList";
import { bumpPlaylistRevision } from "./playlistRevisionStore";

let writeTail = Promise.resolve();

function writePlaylist<T>(write: () => Promise<T>): Promise<T> {
  const result = writeTail.then(write);
  writeTail = result.then(
    () => {},
    () => {},
  );
  return result;
}

function foldAsciiCase(codePoint: number) {
  return codePoint >= 0x41 && codePoint <= 0x5a ? codePoint + 0x20 : codePoint;
}

/** Matches SQLite's `ORDER BY p.name COLLATE NOCASE` used by get_playlists. */
export function comparePlaylistNames(left: string, right: string): number {
  const leftChars = left[Symbol.iterator]();
  const rightChars = right[Symbol.iterator]();
  for (;;) {
    const leftChar = leftChars.next();
    const rightChar = rightChars.next();
    if (leftChar.done && rightChar.done) return 0;
    if (leftChar.done) return -1;
    if (rightChar.done) return 1;

    const leftCode = foldAsciiCase(leftChar.value.codePointAt(0) ?? 0);
    const rightCode = foldAsciiCase(rightChar.value.codePointAt(0) ?? 0);
    if (leftCode !== rightCode) return leftCode < rightCode ? -1 : 1;
  }
}

export function createSavedPlaylist(name: string) {
  return writePlaylist(async () => {
    const playlist = await createPlaylist(name);
    updatePlaylistList((rows) =>
      [...rows.filter(({ id }) => id !== playlist.id), playlist].sort((a, b) =>
        comparePlaylistNames(a.name, b.name),
      ),
    );
    bumpPlaylistRevision(playlist.id);
    return playlist;
  });
}

/** Rejects when the backend refuses the name, so the caller can show why. */
export function renameSavedPlaylist(id: string, name: string) {
  return writePlaylist(async () => {
    await renamePlaylist(id, name);
    updatePlaylistList((rows) =>
      rows
        .map((row) => (row.id === id ? { ...row, name } : row))
        .sort((a, b) => comparePlaylistNames(a.name, b.name)),
    );
    bumpPlaylistRevision(id);
    const { activePlaylist } = useUiStore.getState();
    if (activePlaylist?.id === id) {
      useUiStore.setState({ activePlaylist: { ...activePlaylist, name } });
    }
  });
}

export async function addToSavedPlaylist(id: string, trackIds: string[]) {
  await writePlaylist(async () => {
    await addToPlaylist(id, trackIds);
    updatePlaylistList();
    bumpPlaylistRevision(id);
  });
  // The write succeeded even if the follow-up read fails.
  await refreshPlaylistList().catch((error) =>
    console.error("Failed to refresh playlists:", error),
  );
}

export async function removeFromSavedPlaylist(id: string, entryId: string) {
  await writePlaylist(async () => {
    await removeFromPlaylist(id, entryId);
    updatePlaylistList();
    bumpPlaylistRevision(id);
  });
  await refreshPlaylistList().catch((error) =>
    console.error("Failed to refresh playlists:", error),
  );
}

export async function reorderSavedPlaylist(id: string, entryIds: string[]) {
  await writePlaylist(async () => {
    await reorderPlaylist(id, entryIds);
    updatePlaylistList();
    bumpPlaylistRevision(id);
  });
  await refreshPlaylistList().catch((error) =>
    console.error("Failed to refresh playlists:", error),
  );
}

export function clearIfSame<T>(current: T | null, completed: T): T | null {
  return current === completed ? null : current;
}

export async function deleteSavedPlaylist({ id, name }: Playlist) {
  try {
    await writePlaylist(async () => {
      await deletePlaylist(id);
      updatePlaylistList((rows) => rows.filter((row) => row.id !== id));
      bumpPlaylistRevision(id);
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
