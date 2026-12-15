// @vitest-environment jsdom
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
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
  deletePlaylist: vi.fn(),
  failure: vi.fn(),
  table: vi.fn(),
}));
vi.mock("../../infrastructure/ipc/tauri", () => ({
  getPlaylistEntries: mocks.getEntries,
  playTracks: mocks.play,
  addTracksToQueue: mocks.queue,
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
vi.mock("../library/FolderManagementModal", () => ({
  default: () => null,
}));

import Sidebar from "../../app/layout/Sidebar";
import { useUiStore } from "../../app/state/uiStore";
import { useLibraryStore } from "../library/libraryStore";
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
  expect(screen.queryByRole("menuitem", { name: "Add to Queue" })).toBeNull();
  fireEvent.keyDown(document, { key: "Escape" });
};

beforeEach(() => {
  vi.clearAllMocks();
  useUiStore.getState().setActiveSection("home");
});

describe("Sidebar playlist deletion", () => {
  it.each([
    { initial: "A", atCompletion: "B", section: "playlist", active: "B" },
    { initial: "B", atCompletion: "A", section: "home", active: null },
  ])(
    "uses the selection at completion ($initial → $atCompletion)",
    async ({ initial, atCompletion, section, active }) => {
      const deleting = deferred<void>();
      mocks.deletePlaylist.mockReturnValueOnce(deleting.promise);
      useLibraryStore.getState().setPlaylists(["A", "B"].map(playlist));
      const ui = useUiStore.getState();
      ui.setActiveSection("playlist");
      ui.setActivePlaylist(playlist(initial));
      render(<Sidebar />);
      fireEvent.contextMenu(screen.getByRole("button", { name: "A" }));
      fireEvent.click(
        screen.getByRole("menuitem", { name: "Delete Playlist" }),
      );
      const dialog = screen.getByRole("dialog", { name: "Delete Playlist?" });
      fireEvent.click(within(dialog).getByRole("button", { name: "Delete" }));
      await act(async () => {});
      expect(mocks.deletePlaylist).toHaveBeenCalledWith("A");

      select(atCompletion);
      await act(async () => deleting.resolve());

      expect(useLibraryStore.getState().playlists.map(({ id }) => id)).toEqual([
        "B",
      ]);
      expect(useUiStore.getState().activeSection).toBe(section);
      expect(useUiStore.getState().activePlaylist?.id ?? null).toBe(active);
      expect(
        screen.queryByRole("dialog", { name: "Delete Playlist?" }),
      ).toBeNull();
    },
  );
});
afterEach(cleanup);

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

  it("passes duplicate tracks with distinct entry ids in order and plays them all", async () => {
    const repeated = track("same");
    mocks.getEntries.mockResolvedValue([
      { id: "first", track: repeated, position: 0 },
      { id: "second", track: repeated, position: 1 },
    ]);
    select("A");
    render(<PlaylistView />);
    await screen.findByTestId("song-table");
    expect(mocks.table).toHaveBeenLastCalledWith(
      expect.objectContaining({
        tracks: [repeated, repeated],
        entryIds: ["first", "second"],
      }),
    );
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    fireEvent.click(screen.getByRole("button", { name: "Playlist Options" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Add to Queue" }));
    expect(mocks.play).toHaveBeenCalledWith(["same", "same"], 0, false);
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
