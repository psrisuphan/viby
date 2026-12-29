// @vitest-environment jsdom

import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useUiStore } from "../../app/state/uiStore";
import {
  getAlbumTracks,
  playAlbum,
  playTrack,
  playTracks,
  searchLibrary,
} from "../../infrastructure/ipc/tauri";
import type { Album, SearchResults, Track } from "../../shared/types";
import { useLibraryStore } from "../library/libraryStore";
import { usePlayerStore } from "../playback/playerStore";
import { useQueueStore } from "../playback/queueStore";
import SearchModal from "./SearchModal";

vi.mock("../../shared/hooks/useArtwork", () => ({
  useArtwork: () => ({ artworkUrl: null }),
}));

vi.mock("../../shared/components/CustomScrollbar", () => ({
  default: () => null,
}));

vi.mock("../../infrastructure/ipc/tauri", async (importOriginal) => {
  const actual =
    await importOriginal<typeof import("../../infrastructure/ipc/tauri")>();
  return {
    ...actual,
    getAlbumTracks: vi.fn(),
    playAlbum: vi.fn(),
    playTrack: vi.fn(),
    playTracks: vi.fn(),
    searchLibrary: vi.fn(),
  };
});

const track = {
  id: "track-search-1",
  title: "River Song",
  artist: "Ada Artist",
  album: "Quiet River",
  album_artist: "Ada Artist",
} as Track;

const album: Album = {
  name: "Quiet River",
  artist: "Ada Artist",
  year: 2024,
  track_count: 1,
  artwork_track_id: null,
};

const searchResults: SearchResults = {
  tracks: [track],
  albums: [album],
  artists: [],
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function resultsFor(title: string): SearchResults {
  return {
    tracks: [{ ...track, id: `track-${title}`, title }],
    albums: [],
    artists: [],
  };
}

async function renderSearchResults() {
  render(<SearchModal />);
  const input = screen.getByRole("combobox", {
    name: "Search all songs, albums, and artists",
  });
  input.focus();
  fireEvent.change(input, { target: { value: "Quiet River" } });
  const trackResult = await screen.findByRole("option", {
    name: "Play River Song, Ada Artist",
  });
  const albumResult = screen.getByRole("option", {
    name: "Open album Quiet River, Ada Artist",
  });
  return { input, trackResult, albumResult };
}

/** The option exposed to assistive technology as active. */
function activeName(input: HTMLElement) {
  const id = input.getAttribute("aria-activedescendant");
  return id ? document.getElementById(id)?.getAttribute("aria-label") : null;
}

const scrollIntoView = vi.fn();

beforeEach(() => {
  vi.clearAllMocks();
  vi.spyOn(HTMLElement.prototype, "getClientRects").mockReturnValue([
    { width: 1, height: 1 } as DOMRect,
  ] as unknown as DOMRectList);
  // jsdom does not implement scrollIntoView.
  HTMLElement.prototype.scrollIntoView = scrollIntoView;
  useUiStore.setState({ isSearchOpen: true, selectedAlbum: null });
  useLibraryStore.setState({ albums: [album] });
  vi.mocked(searchLibrary).mockResolvedValue(searchResults);
  vi.mocked(playTrack).mockResolvedValue(undefined);
  vi.mocked(playAlbum).mockResolvedValue(undefined);
  vi.mocked(getAlbumTracks).mockResolvedValue([]);
  vi.mocked(playTracks).mockResolvedValue(undefined);
});

afterEach(() => {
  cleanup();
  usePlayerStore.setState(usePlayerStore.getInitialState());
  useQueueStore.setState(useQueueStore.getInitialState());
  useLibraryStore.setState({ albums: [] });
  vi.restoreAllMocks();
});

describe("SearchModal keyboard context menus", () => {
  it("updates an open keyboard menu without moving focus to a different action", async () => {
    const { input } = await renderSearchResults();
    fireEvent.keyDown(input, { key: "F10", shiftKey: true });
    const labels = () =>
      screen.getAllByRole("menuitem").map((item) => item.textContent);
    const other = ["Add to Playlist...", "Go to Album", "Song Info"];
    expect(labels()).toEqual(["Play", ...other]);
    fireEvent.keyDown(screen.getByRole("menu"), { key: "ArrowDown" });
    const playlist = document.activeElement;
    expect(playlist?.textContent).toBe(other[0]);

    act(() => {
      usePlayerStore.setState({
        currentTrack: track,
        isPlaying: false,
        shuffle: true,
        repeatMode: "all",
      });
      useQueueStore.setState({ tracks: [track, track], currentIndex: 1 });
    });
    expect(labels()).toEqual(["Play", "Play Next", ...other]);
    expect(document.activeElement).toBe(playlist);
    act(() => useQueueStore.setState({ currentIndex: 0 }));
    expect(labels()).toEqual(["Play", "Play Next", "Add to Queue", ...other]);
    fireEvent.keyDown(screen.getByRole("menu"), { key: "ArrowUp" });
    expect(document.activeElement?.textContent).toBe("Add to Queue");
    act(() => {
      useQueueStore.setState({ currentIndex: null });
      usePlayerStore.setState({ currentTrack: null });
    });
    expect(labels()).toEqual(["Play", ...other]);
    expect(document.activeElement?.textContent).toBe("Play");
  });

  it("opens a track menu with Shift+F10 without playing, and Escape restores the result", async () => {
    const { input, trackResult } = await renderSearchResults();

    expect(input).toBe(document.activeElement);
    expect(activeName(input)).toBe(trackResult.getAttribute("aria-label"));

    fireEvent.keyDown(input, { key: "F10", shiftKey: true });
    const menu = await screen.findByRole("menu", { name: "Song actions" });
    const items = screen.getAllByRole("menuitem");
    expect(document.activeElement).toBe(items[0]);
    expect(items[0].textContent).toContain("Play");
    expect(playTrack).not.toHaveBeenCalled();

    fireEvent.keyDown(items[0], { key: "ArrowDown" });
    expect(document.activeElement).toBe(items[1]);
    fireEvent.keyDown(items[1], { key: "Escape" });

    await waitFor(() => expect(document.activeElement).toBe(input));
    expect(screen.queryByRole("menu")).toBeNull();
    expect(
      screen.getByRole("dialog", { name: "Search songs, albums, and artists" }),
    ).toBeTruthy();
    expect(menu.dataset.dialogOwner).toBeTruthy();
    expect(playTrack).not.toHaveBeenCalled();

    fireEvent.click(trackResult);
    await waitFor(() => expect(playTrack).toHaveBeenCalledWith(track.id));
  });

  it("opens an album menu with the ContextMenu key and keeps album actions distinct", async () => {
    const { input, albumResult } = await renderSearchResults();

    expect(input).toBe(document.activeElement);
    fireEvent.keyDown(input, { key: "ArrowDown" });
    expect(activeName(input)).toBe(albumResult.getAttribute("aria-label"));

    fireEvent.keyDown(input, { key: "ContextMenu" });
    const menu = await screen.findByRole("menu", { name: "Album actions" });
    const items = screen.getAllByRole("menuitem");
    expect(document.activeElement).toBe(items[0]);
    expect(items[0].textContent).toContain("Play");
    expect(getAlbumTracks).not.toHaveBeenCalled();
    expect(playTracks).not.toHaveBeenCalled();

    fireEvent.keyDown(items[0], { key: "ArrowDown" });
    expect(document.activeElement).toBe(items[1]);
    fireEvent.keyDown(items[1], { key: "Escape" });

    await waitFor(() => expect(document.activeElement).toBe(input));
    expect(screen.queryByRole("menu")).toBeNull();
    expect(menu.dataset.dialogOwner).toBeTruthy();
    expect(getAlbumTracks).not.toHaveBeenCalled();
    expect(playTracks).not.toHaveBeenCalled();
  });

  it("plays an album from its menu through playAlbum without resolving tracks", async () => {
    const { input } = await renderSearchResults();

    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "ContextMenu" });
    const items = screen.getAllByRole("menuitem");
    expect(items[0].textContent).toContain("Play");

    fireEvent.click(items[0]);

    await waitFor(() =>
      expect(playAlbum).toHaveBeenCalledWith(
        "Quiet River",
        "Ada Artist",
        false,
      ),
    );
    expect(getAlbumTracks).not.toHaveBeenCalled();
    expect(playTracks).not.toHaveBeenCalled();
  });

  it("opens a track menu with the legacy Apps key and restores focus on Escape", async () => {
    const { input } = await renderSearchResults();

    expect(input).toBe(document.activeElement);
    fireEvent.keyDown(input, { key: "Apps" });

    const menu = await screen.findByRole("menu", { name: "Song actions" });
    const items = screen.getAllByRole("menuitem");
    expect(document.activeElement).toBe(items[0]);
    expect(menu.dataset.dialogOwner).toBeTruthy();
    expect(playTrack).not.toHaveBeenCalled();

    fireEvent.keyDown(items[0], { key: "Escape" });

    await waitFor(() => expect(document.activeElement).toBe(input));
    expect(screen.queryByRole("menu")).toBeNull();
    expect(
      screen.getByRole("dialog", { name: "Search songs, albums, and artists" }),
    ).toBeTruthy();
  });
});

describe("SearchModal keyboard selection", () => {
  const artist = { name: "Ada Artist", album_count: 1, track_count: 1 };

  it("moves one active option across sections, wraps, and keeps focus in the input", async () => {
    vi.mocked(searchLibrary).mockResolvedValue({
      ...searchResults,
      artists: [artist],
    });
    const { input } = await renderSearchResults();
    expect(activeName(input)).toBe("Play River Song, Ada Artist");

    fireEvent.keyDown(input, { key: "ArrowDown" });
    expect(activeName(input)).toBe("Open album Quiet River, Ada Artist");
    expect(scrollIntoView).toHaveBeenCalledWith({ block: "nearest" });
    fireEvent.keyDown(input, { key: "ArrowDown" });
    expect(activeName(input)).toBe("Open artist Ada Artist");
    fireEvent.keyDown(input, { key: "ArrowDown" });
    expect(activeName(input)).toBe("Play River Song, Ada Artist");
    fireEvent.keyDown(input, { key: "ArrowUp" });
    expect(activeName(input)).toBe("Open artist Ada Artist");
    expect(document.activeElement).toBe(input);
    expect(screen.getAllByRole("option", { selected: true })).toHaveLength(1);

    // The caret keeps its own keys.
    expect(fireEvent.keyDown(input, { key: "Home" })).toBe(true);
    expect(fireEvent.keyDown(input, { key: "End" })).toBe(true);
    expect(activeName(input)).toBe("Open artist Ada Artist");
  });

  it("follows the pointer only when it really moves", async () => {
    const { input, albumResult } = await renderSearchResults();
    const top = activeName(input);
    const at = (screenX: number) => ({ screenX, screenY: 10 });
    fireEvent.mouseMove(albumResult, at(10));
    fireEvent.mouseMove(albumResult, at(10));
    expect(activeName(input)).toBe(top);
    fireEvent.mouseMove(albumResult, at(11));
    expect(activeName(input)).toBe("Open album Quiet River, Ada Artist");
  });

  it("plays the top song on Enter and closes", async () => {
    const { input } = await renderSearchResults();
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(useUiStore.getState().isSearchOpen).toBe(false));
    expect(playTrack).toHaveBeenCalledExactlyOnceWith(track.id);
  });

  it("opens the active album on Enter", async () => {
    const { input } = await renderSearchResults();
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(useUiStore.getState().selectedAlbum).toEqual(album);
    expect(useUiStore.getState().isSearchOpen).toBe(false);
    expect(playTrack).not.toHaveBeenCalled();
  });

  it("ignores Enter while an IME composition is being committed", async () => {
    const { input } = await renderSearchResults();
    fireEvent.keyDown(input, { key: "Enter", isComposing: true });
    fireEvent.keyDown(input, { key: "Enter", keyCode: 229 });
    expect(playTrack).not.toHaveBeenCalled();
  });

  it("plays once for a double-click", async () => {
    const playing = deferred<void>();
    vi.mocked(playTrack).mockReturnValue(playing.promise);
    const { trackResult } = await renderSearchResults();
    fireEvent.click(trackResult);
    fireEvent.click(trackResult);
    fireEvent.doubleClick(trackResult);
    await act(async () => playing.resolve());
    expect(playTrack).toHaveBeenCalledTimes(1);
  });

  it("opens a song's menu on right-click", async () => {
    const { trackResult } = await renderSearchResults();
    fireEvent.contextMenu(trackResult);
    expect(screen.getByRole("menu", { name: "Song actions" })).toBeTruthy();
    expect(playTrack).not.toHaveBeenCalled();
  });

  it("reveals every song from Show all and continues at the first new one", async () => {
    vi.mocked(searchLibrary).mockResolvedValue({
      tracks: Array.from({ length: 7 }, (_, i) => ({
        ...track,
        id: `t${i}`,
        title: `Song ${i}`,
      })),
      albums: [album],
      artists: [],
    });
    render(<SearchModal />);
    const input = screen.getByRole("combobox");
    fireEvent.change(input, { target: { value: "song" } });
    await screen.findByRole("option", { name: "Show all songs (7)" });
    expect(screen.queryByText("Song 5")).toBeNull();
    expect(screen.queryByText(/Show all albums/)).toBeNull();

    for (let i = 0; i < 5; i++) fireEvent.keyDown(input, { key: "ArrowDown" });
    expect(activeName(input)).toBe("Show all songs (7)");
    fireEvent.keyDown(input, { key: "Enter" });

    expect(screen.getByText("Song 6")).toBeTruthy();
    expect(screen.queryByText(/Show all songs/)).toBeNull();
    expect(activeName(input)).toBe("Play Song 5, Ada Artist");
    expect(playTrack).not.toHaveBeenCalled();
  });
});

describe("SearchModal stale responses", () => {
  it("ignores an older result after the query changes", async () => {
    vi.useFakeTimers();
    try {
      const first = deferred<SearchResults>();
      const second = deferred<SearchResults>();
      vi.mocked(searchLibrary)
        .mockReturnValueOnce(first.promise)
        .mockReturnValueOnce(second.promise);
      render(<SearchModal />);
      const input = screen.getByRole("combobox", {
        name: "Search all songs, albums, and artists",
      });

      fireEvent.change(input, { target: { value: "first" } });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(300);
      });
      expect(searchLibrary).toHaveBeenCalledWith("first");

      fireEvent.change(input, { target: { value: "second" } });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(300);
      });
      expect(searchLibrary).toHaveBeenCalledWith("second");

      await act(async () => {
        second.resolve(resultsFor("Fresh Song"));
      });
      expect(screen.getByText("Fresh Song")).toBeTruthy();

      await act(async () => {
        first.resolve(resultsFor("Stale Song"));
      });
      expect(screen.queryByText("Stale Song")).toBeNull();
      expect(screen.getByText("Fresh Song")).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps previous results visible but not runnable while a new query loads", async () => {
    vi.useFakeTimers();
    try {
      const second = deferred<SearchResults>();
      vi.mocked(searchLibrary)
        .mockResolvedValueOnce(resultsFor("First Song"))
        .mockReturnValueOnce(second.promise);
      render(<SearchModal />);
      const input = screen.getByRole("combobox");
      fireEvent.change(input, { target: { value: "first" } });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(300);
      });

      fireEvent.change(input, { target: { value: "second" } });
      // Both during the debounce and during the request.
      fireEvent.keyDown(input, { key: "Enter" });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(300);
      });
      expect(screen.getByText("First Song")).toBeTruthy();
      expect(screen.queryByText("Searching...")).toBeNull();
      fireEvent.keyDown(input, { key: "Enter" });
      expect(playTrack).not.toHaveBeenCalled();

      await act(async () => second.resolve(resultsFor("Second Song")));
      expect(screen.queryByText("First Song")).toBeNull();
      await act(async () => {
        fireEvent.keyDown(input, { key: "Enter" });
      });
      expect(playTrack).toHaveBeenCalledExactlyOnceWith("track-Second Song");
    } finally {
      vi.useRealTimers();
    }
  });

  it("clears the search when the query is emptied and ignores the old response", async () => {
    vi.useFakeTimers();
    try {
      const first = deferred<SearchResults>();
      vi.mocked(searchLibrary).mockReturnValueOnce(first.promise);
      render(<SearchModal />);
      const input = screen.getByRole("combobox", {
        name: "Search all songs, albums, and artists",
      });

      fireEvent.change(input, { target: { value: "first" } });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(300);
      });
      expect(searchLibrary).toHaveBeenCalledWith("first");
      expect(screen.getByText("Searching...")).toBeTruthy();

      fireEvent.change(input, { target: { value: "" } });
      expect(screen.queryByText("Searching...")).toBeNull();

      await act(async () => {
        first.resolve(resultsFor("Stale Song"));
      });
      expect(screen.queryByText("Stale Song")).toBeNull();
      expect(screen.queryByText("Searching...")).toBeNull();
      expect(
        screen.getByText(/Search all songs, albums, and artists here/),
      ).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows an alert and retries the same query after a search failure", async () => {
    vi.useFakeTimers();
    vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      vi.mocked(searchLibrary)
        .mockRejectedValueOnce(new Error("backend unavailable"))
        .mockResolvedValueOnce(searchResults);
      render(<SearchModal />);
      const input = screen.getByRole("combobox", {
        name: "Search all songs, albums, and artists",
      });

      fireEvent.change(input, { target: { value: "Quiet River" } });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(300);
      });
      expect(searchLibrary).toHaveBeenCalledTimes(1);

      const alert = screen.getByRole("alert");
      expect(alert.textContent).toContain('Search failed for "Quiet River"');

      fireEvent.click(screen.getByRole("button", { name: "Retry" }));
      await act(async () => {
        await vi.advanceTimersByTimeAsync(300);
      });

      expect(searchLibrary).toHaveBeenCalledTimes(2);
      expect(searchLibrary).toHaveBeenLastCalledWith("Quiet River");
      expect(screen.queryByRole("alert")).toBeNull();
      expect(
        screen.getByRole("option", { name: "Play River Song, Ada Artist" }),
      ).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });

  it("ignores a response that resolves after unmount", async () => {
    vi.useFakeTimers();
    const consoleError = vi
      .spyOn(console, "error")
      .mockImplementation(() => {});
    try {
      const first = deferred<SearchResults>();
      vi.mocked(searchLibrary).mockReturnValueOnce(first.promise);
      const view = render(<SearchModal />);
      const input = screen.getByRole("combobox", {
        name: "Search all songs, albums, and artists",
      });

      fireEvent.change(input, { target: { value: "first" } });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(300);
      });
      view.unmount();
      await act(async () => {
        first.reject(new Error("late failure"));
      });
      expect(consoleError).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });
});
