import { beforeEach, describe, expect, it, vi } from "vitest";
import { deletePlaylist, getPlaylists } from "../../infrastructure/ipc/tauri";
import type { Playlist } from "../../shared/types";
import { useLibraryStore } from "../library/libraryStore";
import { refreshPlaylistList } from "./playlistList";
import { deleteSavedPlaylist } from "./playlistMutations";

vi.mock("../../infrastructure/ipc/tauri", () => ({
  addToPlaylist: vi.fn(),
  createPlaylist: vi.fn(),
  deletePlaylist: vi.fn(),
  getPlaylists: vi.fn(),
}));

const playlist = (id: string): Playlist => ({
  id,
  name: id,
  track_count: 1,
  created_at: "",
  updated_at: "",
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe("playlist list refresh protocol", () => {
  beforeEach(() => {
    vi.resetAllMocks();
    useLibraryStore.setState(useLibraryStore.getInitialState());
  });

  it("retries an invalidated refresh and keeps a committed delete", async () => {
    const deleted = playlist("deleted");
    const kept = playlist("kept");
    const stale = deferred<Playlist[]>();
    useLibraryStore.getState().setPlaylists([deleted, kept]);
    vi.mocked(deletePlaylist).mockResolvedValue(undefined);
    vi.mocked(getPlaylists)
      .mockReturnValueOnce(stale.promise)
      .mockResolvedValueOnce([kept]);

    const refreshing = refreshPlaylistList();
    await deleteSavedPlaylist(deleted);
    expect(useLibraryStore.getState().playlists).toEqual([kept]);

    stale.resolve([deleted, kept]);
    await expect(refreshing).resolves.toBe("applied");

    expect(getPlaylists).toHaveBeenCalledTimes(2);
    expect(useLibraryStore.getState().playlists).toEqual([kept]);
  });

  it("reports a superseded refresh without overwriting a newer snapshot", async () => {
    const older = deferred<Playlist[]>();
    const newer = deferred<Playlist[]>();
    const olderList = [playlist("older")];
    const newerList = [playlist("newer")];
    vi.mocked(getPlaylists)
      .mockReturnValueOnce(older.promise)
      .mockReturnValueOnce(newer.promise);

    const first = refreshPlaylistList();
    const second = refreshPlaylistList();
    newer.resolve(newerList);
    await expect(second).resolves.toBe("applied");
    older.resolve(olderList);
    await expect(first).resolves.toBe("superseded");

    expect(useLibraryStore.getState().playlists).toEqual(newerList);
  });
});
