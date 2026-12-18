import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  addToPlaylist,
  createPlaylist,
  getPlaylists,
} from "../../infrastructure/ipc/tauri";
import type { Playlist } from "../../shared/types";
import { useLibraryStore } from "../library/libraryStore";
import { addToSavedPlaylist, createSavedPlaylist } from "./playlistMutations";

vi.mock("../../infrastructure/ipc/tauri", () => ({
  addToPlaylist: vi.fn(),
  createPlaylist: vi.fn(),
  deletePlaylist: vi.fn(),
  getPlaylists: vi.fn(),
}));

const playlist = (id: string, name = id): Playlist => ({
  id,
  name,
  track_count: 0,
  created_at: "",
  updated_at: "",
});

describe("playlist mutations", () => {
  beforeEach(() => {
    vi.resetAllMocks();
    useLibraryStore.setState(useLibraryStore.getInitialState());
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("orders created playlists like SQLite NOCASE", async () => {
    vi.mocked(createPlaylist).mockImplementation(async (name) =>
      playlist(name, name),
    );

    await createSavedPlaylist("Zebra");
    await createSavedPlaylist("éclair");
    await createSavedPlaylist("apple");

    expect(
      useLibraryStore.getState().playlists.map(({ name }) => name),
    ).toEqual(["apple", "Zebra", "éclair"]);
  });

  it("refreshes saved playlist counts after adding tracks", async () => {
    const original = playlist("p");
    useLibraryStore.getState().setPlaylists([original]);
    vi.mocked(addToPlaylist).mockResolvedValue(undefined);
    vi.mocked(getPlaylists).mockResolvedValue([
      { ...original, track_count: 2 },
    ]);

    await addToSavedPlaylist(original.id, ["t1", "t2"]);

    expect(addToPlaylist).toHaveBeenCalledWith(original.id, ["t1", "t2"]);
    expect(getPlaylists).toHaveBeenCalledTimes(1);
    expect(useLibraryStore.getState().playlists).toEqual([
      { ...original, track_count: 2 },
    ]);
  });

  it("keeps the add write successful when the count refresh fails", async () => {
    const consoleError = vi
      .spyOn(console, "error")
      .mockImplementation(() => {});
    const original = playlist("p");
    useLibraryStore.getState().setPlaylists([original]);
    vi.mocked(addToPlaylist).mockResolvedValue(undefined);
    vi.mocked(getPlaylists).mockRejectedValue(new Error("offline"));

    await expect(
      addToSavedPlaylist(original.id, ["t1"]),
    ).resolves.toBeUndefined();

    expect(consoleError).toHaveBeenCalled();
    expect(useLibraryStore.getState().playlists).toEqual([original]);
  });
});
