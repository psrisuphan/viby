// @vitest-environment jsdom
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PlaylistEntry } from "../../infrastructure/ipc/tauri";
import type { Playlist, Track } from "../../shared/types";

vi.hoisted(() => {
  const values = new Map<string, string>();
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: {
      getItem: (key: string) => values.get(key) ?? null,
      setItem: (key: string, value: string) => values.set(key, value),
      removeItem: (key: string) => values.delete(key),
    },
  });
});
const mocks = vi.hoisted(() => ({
  getEntries: vi.fn(),
  play: vi.fn(),
  queue: vi.fn(),
  next: vi.fn(),
  deletePlaylist: vi.fn(),
  failure: vi.fn(),
  table: vi.fn(),
}));
vi.mock("../../infrastructure/ipc/tauri", () => ({
  addToPlaylist: vi.fn().mockResolvedValue(undefined),
  createPlaylist: vi.fn(),
  removeFromPlaylist: vi.fn().mockResolvedValue(undefined),
  reorderPlaylist: vi.fn().mockResolvedValue(undefined),
  getPlaylistEntries: mocks.getEntries,
  playTracks: mocks.play,
  addTracksToQueue: mocks.queue,
  addTracksToQueueNext: mocks.next,
  deletePlaylist: mocks.deletePlaylist,
  getPlaylists: vi.fn().mockResolvedValue([]),
}));
vi.mock("../../shared/utils/actionFeedback", () => ({
  notifyActionFailure: mocks.failure,
  runActionWithFeedback: (action: () => Promise<void>) => action(),
}));
vi.mock("../../shared/hooks/useArtwork", () => ({
  useArtwork: () => ({ artworkUrl: null }),
}));
vi.mock("../../shared/components/CustomScrollbar", () => ({
  default: () => null,
}));
vi.mock("../library/SongTable", () => ({
  default: (props: unknown) => {
    mocks.table(props);
    return <div data-testid="song-table" />;
  },
}));

import { useUiStore } from "../../app/state/uiStore";
import { useLibraryStore } from "../library/libraryStore";
import { usePlayerStore } from "../playback/playerStore";
import { useQueueStore } from "../playback/queueStore";
import PlaylistView from "./PlaylistView";

const playlist = (id: string): Playlist => ({
  id,
  name: id,
  track_count: 1,
  created_at: "",
  updated_at: "",
});
const track = (id: string): Track => ({
  id,
  title: id,
  artist: "Artist",
  album: "Album",
  album_artist: "Artist",
  genre: "",
  year: null,
  track_number: null,
  disc_number: null,
  duration_secs: 180,
  file_path: "",
  file_size: 0,
  replaygain_track_gain: null,
  replaygain_track_peak: null,
  date_added: "",
});
const deferred = <T,>() => {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
};
const select = (id: string | null) =>
  act(() => useUiStore.getState().setActivePlaylist(id ? playlist(id) : null));
const expectDisabled = () => {
  for (const name of ["Play", "Shuffle"]) {
    expect(
      (screen.getByRole("button", { name }) as HTMLButtonElement).disabled,
    ).toBe(true);
  }
  fireEvent.click(screen.getByRole("button", { name: "Playlist Options" }));
  for (const name of ["Play", "Play Next", "Add to Queue"])
    expect(screen.queryByRole("menuitem", { name })).toBeNull();
  fireEvent.keyDown(document, { key: "Escape" });
};

beforeEach(() => {
  vi.clearAllMocks();
  usePlayerStore.setState({ currentTrack: null, isPlaying: false });
  useQueueStore.setState({ tracks: [], currentIndex: null });
  useUiStore.getState().setActiveSection("home");
});
afterEach(cleanup);

it("pass2 play reflects a completed addition in an open playlist", async () => {
  const { addToSavedPlaylist } = await import("./playlistMutations");
  const { getPlaylists } = await import("../../infrastructure/ipc/tauri");
  const rows = ["a", "b"].map((id, position) => ({
    id,
    track: track(id),
    position,
  }));
  mocks.getEntries
    .mockResolvedValueOnce(rows.slice(0, 1))
    .mockResolvedValue(rows);
  vi.mocked(getPlaylists).mockResolvedValueOnce([
    { ...playlist("P"), track_count: 2 },
  ]);
  select("P");
  render(<PlaylistView />);
  await screen.findByTestId("song-table");
  await act(async () => {
    await addToSavedPlaylist("P", ["b"]);
  });
  expect(useLibraryStore.getState().playlists[0].track_count).toBe(2);
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
  });
  expect(mocks.play).toHaveBeenCalledWith(["a", "b"], 0, false);
});
describe("PlaylistView loading integrity", () => {
  it("clears A while B loads, ignores late responses, and disables actions after an error", async () => {
    const a = deferred<PlaylistEntry[]>();
    const b = deferred<PlaylistEntry[]>();
    const c = deferred<PlaylistEntry[]>();
    mocks.getEntries
      .mockReturnValueOnce(a.promise)
      .mockReturnValueOnce(b.promise)
      .mockReturnValueOnce(c.promise);
    select("A");
    render(<PlaylistView />);
    expectDisabled();
    await act(async () =>
      a.resolve([{ id: "a-entry", track: track("a-track"), position: 0 }]),
    );
    expect(screen.getByTestId("song-table")).toBeTruthy();
    select("B");
    expect(screen.queryByTestId("song-table")).toBeNull();
    expect(screen.getByText("Loading tracks...")).toBeTruthy();
    expectDisabled();
    for (const name of ["Play", "Shuffle"])
      fireEvent.click(screen.getByRole("button", { name }));
    expect(mocks.play).not.toHaveBeenCalled();
    expect(mocks.queue).not.toHaveBeenCalled();
    select("C");
    await act(async () =>
      b.resolve([{ id: "b-entry", track: track("b-track"), position: 0 }]),
    );
    expect(screen.queryByTestId("song-table")).toBeNull();
    expectDisabled();
    const error = new Error("failed");
    const consoleError = vi
      .spyOn(console, "error")
      .mockImplementation(() => {});
    await act(async () => c.reject(error));
    expect(
      screen.getByText("Couldn't load songs in this playlist."),
    ).toBeTruthy();
    expectDisabled();
    expect(mocks.failure).toHaveBeenCalledTimes(1);
    consoleError.mockRestore();
  });

  it("passes ordered playlist rows with distinct entry IDs and plays both duplicates", async () => {
    const repeated = track("same");
    const entries = [
      { id: "first", track: repeated, position: 0 },
      { id: "second", track: repeated, position: 1 },
    ];
    mocks.getEntries.mockResolvedValue(entries);
    select("A");
    render(<PlaylistView />);
    await screen.findByTestId("song-table");
    expect(mocks.table).toHaveBeenLastCalledWith(
      expect.objectContaining({
        playlistRows: entries,
      }),
    );
    const openMenu = () =>
      fireEvent.click(screen.getByRole("button", { name: "Playlist Options" }));
    const choose = async (name: string) => {
      await act(async () => {
        fireEvent.click(screen.getByRole("menuitem", { name }));
      });
    };
    openMenu();
    await choose("Play");
    expect(mocks.play).toHaveBeenCalledWith(["same", "same"], 0, false);
    act(() => {
      usePlayerStore.setState({ currentTrack: repeated });
      useQueueStore.setState({ tracks: [repeated], currentIndex: 0 });
    });
    openMenu();
    await choose("Play Next");
    expect(mocks.next).toHaveBeenCalledWith(["same", "same"]);
    openMenu();
    act(() => useQueueStore.setState({ tracks: [repeated, repeated] }));
    await choose("Add to Queue");
    expect(mocks.queue).toHaveBeenCalledWith(["same", "same"]);
  });

  it("ignores late failures after switching or deselecting", async () => {
    const a = deferred<PlaylistEntry[]>();
    const b = deferred<PlaylistEntry[]>();
    mocks.getEntries
      .mockReturnValueOnce(a.promise)
      .mockReturnValueOnce(b.promise);
    select("A");
    render(<PlaylistView />);
    select("B");
    await act(async () => a.reject(new Error("stale")));
    expect(mocks.failure).not.toHaveBeenCalled();
    select(null);
    await act(async () =>
      b.resolve([{ id: "b", track: track("b"), position: 0 }]),
    );
    expect(screen.getByText("No Playlist Selected")).toBeTruthy();
    expect(screen.queryByTestId("song-table")).toBeNull();
  });

  it("preserves the current selection and dialog when overlapping deletes finish", async () => {
    const a = deferred<void>();
    const b = deferred<void>();
    mocks.getEntries.mockResolvedValue([]);
    mocks.deletePlaylist
      .mockReturnValueOnce(a.promise)
      .mockReturnValueOnce(b.promise);
    useLibraryStore.getState().setPlaylists(["A", "B", "C"].map(playlist));
    const openDeleteDialog = () => {
      fireEvent.click(screen.getByRole("button", { name: "Playlist Options" }));
      fireEvent.click(
        screen.getByRole("menuitem", { name: "Delete Playlist" }),
      );
    };

    select("A");
    render(<PlaylistView />);
    openDeleteDialog();
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    select("B");
    openDeleteDialog();
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    select("C");
    openDeleteDialog();

    await act(async () => {});
    expect(mocks.deletePlaylist.mock.calls).toEqual([["A"]]);
    await act(async () => a.resolve());
    expect(mocks.deletePlaylist.mock.calls).toEqual([["A"], ["B"]]);
    expect(useLibraryStore.getState().playlists.map(({ id }) => id)).toEqual([
      "B",
      "C",
    ]);
    await act(async () => b.resolve());
    expect(useLibraryStore.getState().playlists.map(({ id }) => id)).toEqual([
      "C",
    ]);
    expect(useUiStore.getState().activePlaylist?.id).toBe("C");
    expect(
      screen.getByRole("dialog", { name: "Delete Playlist?" }).textContent,
    ).toContain("“C”");
  });
});
