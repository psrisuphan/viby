import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useUiStore } from "../../app/state/uiStore";
import {
  addToPlaylist,
  createPlaylist,
  getPlaylists,
  removeFromPlaylist,
  renamePlaylist,
  reorderPlaylist,
} from "../../infrastructure/ipc/tauri";
import type { Playlist } from "../../shared/types";
import { useLibraryStore } from "../library/libraryStore";
import {
  addToSavedPlaylist,
  createSavedPlaylist,
  removeFromSavedPlaylist,
  renameSavedPlaylist,
  reorderSavedPlaylist,
} from "./playlistMutations";
import { usePlaylistRevisionStore } from "./playlistRevisionStore";

vi.mock("../../infrastructure/ipc/tauri", () => ({
  addToPlaylist: vi.fn(),
  createPlaylist: vi.fn(),
  deletePlaylist: vi.fn(),
  getPlaylists: vi.fn(),
  removeFromPlaylist: vi.fn(),
  renamePlaylist: vi.fn(),
  reorderPlaylist: vi.fn(),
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
    usePlaylistRevisionStore.setState({ revisions: {} });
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

  it("renames, re-sorts, and updates the open playlist", async () => {
    useLibraryStore
      .getState()
      .setPlaylists([playlist("a", "Alpha"), playlist("b", "Beta")]);
    useUiStore.setState({ activePlaylist: playlist("a", "Alpha") });
    vi.mocked(renamePlaylist).mockResolvedValue(undefined);

    await renameSavedPlaylist("a", "Zulu");

    expect(renamePlaylist).toHaveBeenCalledWith("a", "Zulu");
    expect(
      useLibraryStore.getState().playlists.map(({ name }) => name),
    ).toEqual(["Beta", "Zulu"]);
    expect(useUiStore.getState().activePlaylist?.name).toBe("Zulu");
    expect(usePlaylistRevisionStore.getState().revisions.a).toBe(1);
  });

  it("changes nothing when a rename is refused, and reports it", async () => {
    const rows = [playlist("a", "Alpha"), playlist("b", "Beta")];
    useLibraryStore.getState().setPlaylists(rows);
    vi.mocked(renamePlaylist).mockRejectedValue(new Error("already exists"));

    await expect(renameSavedPlaylist("a", "Beta")).rejects.toThrow(
      "already exists",
    );

    expect(useLibraryStore.getState().playlists).toEqual(rows);
    expect(usePlaylistRevisionStore.getState().revisions).toEqual({});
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

  it("bumps the per-playlist revision after add, remove, and reorder", async () => {
    const original = playlist("p");
    useLibraryStore.getState().setPlaylists([original]);
    vi.mocked(addToPlaylist).mockResolvedValue(undefined);
    vi.mocked(removeFromPlaylist).mockResolvedValue(undefined);
    vi.mocked(reorderPlaylist).mockResolvedValue(undefined);
    vi.mocked(getPlaylists).mockResolvedValue([original]);

    await addToSavedPlaylist(original.id, ["t1"]);
    expect(usePlaylistRevisionStore.getState().revisions.p).toBe(1);

    await removeFromSavedPlaylist(original.id, "entry-1");
    expect(removeFromPlaylist).toHaveBeenCalledWith(original.id, "entry-1");
    expect(usePlaylistRevisionStore.getState().revisions.p).toBe(2);

    await reorderSavedPlaylist(original.id, ["entry-2", "entry-1"]);
    expect(reorderPlaylist).toHaveBeenCalledWith(original.id, [
      "entry-2",
      "entry-1",
    ]);
    expect(usePlaylistRevisionStore.getState().revisions.p).toBe(3);
  });
});
