import { useCallback, useRef, useState } from "react";
import type { PlaylistEntry } from "../../infrastructure/ipc/tauri";
import { useToastStore } from "../../shared/state/toastStore";
import { notifyActionFailure } from "../../shared/utils/actionFeedback";
import {
  removeFromSavedPlaylist,
  reorderSavedPlaylist,
} from "./playlistMutations";

interface PlaylistEdit {
  playlistId: string;
  /** The rows as they will be once every pending write succeeds. */
  entries: PlaylistEntry[];
  pending: number;
}

/**
 * Remove and reorder playlist entries, showing the result before it is saved.
 * The caller drops the edit with `clearEdit` once it has re-read the playlist,
 * which also restores the saved rows after a failed write.
 */
export function usePlaylistEdits(playlistId: string | undefined) {
  const [anyEdit, setEdit] = useState<PlaylistEdit | null>(null);
  const edit = anyEdit?.playlistId === playlistId ? anyEdit : null;

  // Whole edits run in order: a reorder must list exactly the saved entries, so
  // it cannot run between the single removals of an earlier edit.
  const writeTailRef = useRef(Promise.resolve());

  const clearEdit = useCallback(() => setEdit(null), []);

  const save = async (
    id: string,
    entries: PlaylistEntry[],
    write: () => Promise<void>,
  ) => {
    setEdit((current) => ({
      playlistId: id,
      entries,
      pending: (current?.playlistId === id ? current.pending : 0) + 1,
    }));
    writeTailRef.current = writeTailRef.current.then(write);
    await writeTailRef.current;
    setEdit((current) =>
      current?.playlistId === id
        ? { ...current, pending: Math.max(0, current.pending - 1) }
        : current,
    );
  };

  const removeEntries = async (
    entries: PlaylistEntry[],
    entryIds: readonly string[],
  ) => {
    if (!playlistId || entryIds.length === 0) return;
    const removed = new Set(entryIds);
    const title = entries.find(({ id }) => id === entryIds[0])?.track.title;
    const errors: unknown[] = [];
    await save(
      playlistId,
      entries.filter(({ id }) => !removed.has(id)),
      async () => {
        // One at a time: each removal also refreshes the playlist list.
        for (const entryId of entryIds) {
          try {
            await removeFromSavedPlaylist(playlistId, entryId);
          } catch (error) {
            errors.push(error);
          }
        }
      },
    );
    const songs =
      entryIds.length === 1 ? `"${title}"` : `${entryIds.length} songs`;
    if (errors.length === 0) {
      useToastStore
        .getState()
        .addToast(`Removed ${songs} from playlist`, "success");
    } else {
      notifyActionFailure(
        errors[0],
        errors.length < entryIds.length
          ? `Couldn't remove ${errors.length} of ${songs} from this playlist.`
          : `Couldn't remove ${songs} from this playlist.`,
      );
    }
  };

  const reorderEntries = async (
    entries: PlaylistEntry[],
    entryIds: readonly string[],
  ) => {
    if (!playlistId) return;
    const byId = new Map(entries.map((entry) => [entry.id, entry]));
    const next = entryIds.flatMap((id) => byId.get(id) ?? []);
    if (next.length !== entries.length) return;
    await save(playlistId, next, async () => {
      try {
        await reorderSavedPlaylist(playlistId, [...entryIds]);
      } catch (error) {
        notifyActionFailure(error, "Couldn't reorder this playlist.");
      }
    });
  };

  return {
    editedEntries: edit?.entries ?? null,
    hasPendingEdits: (edit?.pending ?? 0) > 0,
    clearEdit,
    removeEntries,
    reorderEntries,
  };
}
