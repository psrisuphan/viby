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
import {
  getAlbumTracks,
  playAlbum,
  playTrack,
  playTracks,
  searchLibrary,
} from "../../infrastructure/ipc/tauri";
import type { Album, SearchResults, Track } from "../../shared/types";
import { useLibraryStore } from "../library/libraryStore";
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
  const input = screen.getByRole("textbox", {
    name: "Search all songs, albums, and artists",
  });
  fireEvent.change(input, { target: { value: "Quiet River" } });
  const trackResult = await screen.findByRole("button", {
    name: "Play River Song",
  });
  const albumResult = screen.getByRole("button", {
    name: "Open album Quiet River",
  });
  return { input, trackResult, albumResult };
}

beforeEach(() => {
  vi.clearAllMocks();
  vi.spyOn(HTMLElement.prototype, "getClientRects").mockReturnValue([
    { width: 1, height: 1 } as DOMRect,
  ] as unknown as DOMRectList);
  useLibraryStore.setState({ albums: [album] });
  vi.mocked(searchLibrary).mockResolvedValue(searchResults);
  vi.mocked(playTrack).mockResolvedValue(undefined);
  vi.mocked(playAlbum).mockResolvedValue(undefined);
  vi.mocked(getAlbumTracks).mockResolvedValue([]);
  vi.mocked(playTracks).mockResolvedValue(undefined);
});

afterEach(() => {
  cleanup();
  useLibraryStore.setState({ albums: [] });
  vi.restoreAllMocks();
});

describe("SearchModal keyboard context menus", () => {
  it("opens a track menu with Shift+F10 without playing, and Escape restores the result", async () => {
    const { input, trackResult } = await renderSearchResults();

    expect(input).toBe(document.activeElement);
    expect(trackResult.tabIndex).toBe(0);
    trackResult.focus();
    expect(document.activeElement).toBe(trackResult);

    fireEvent.keyDown(trackResult, { key: "F10", shiftKey: true });
    const menu = await screen.findByRole("menu", { name: "Song actions" });
    const items = screen.getAllByRole("menuitem");
    expect(document.activeElement).toBe(items[0]);
    expect(items[0].textContent).toContain("Play");
    expect(playTrack).not.toHaveBeenCalled();

    fireEvent.keyDown(items[0], { key: "ArrowDown" });
    expect(document.activeElement).toBe(items[1]);
    fireEvent.keyDown(items[1], { key: "Escape" });

    await waitFor(() => expect(document.activeElement).toBe(trackResult));
    expect(screen.queryByRole("menu")).toBeNull();
    expect(
      screen.getByRole("dialog", { name: "Search songs, albums, and artists" }),
    ).toBeTruthy();
    expect(menu.dataset.dialogOwner).toBeTruthy();
    expect(playTrack).not.toHaveBeenCalled();

    fireEvent.doubleClick(trackResult);
    await waitFor(() => expect(playTrack).toHaveBeenCalledWith(track.id));
  });

  it("opens an album menu with the ContextMenu key and keeps album actions distinct", async () => {
    const { input, albumResult } = await renderSearchResults();

    expect(input).toBe(document.activeElement);
    albumResult.focus();
    expect(document.activeElement).toBe(albumResult);

    fireEvent.keyDown(albumResult, { key: "ContextMenu" });
    const menu = await screen.findByRole("menu", { name: "Album actions" });
    const items = screen.getAllByRole("menuitem");
    expect(document.activeElement).toBe(items[0]);
    expect(items[0].textContent).toContain("Play");
    expect(getAlbumTracks).not.toHaveBeenCalled();
    expect(playTracks).not.toHaveBeenCalled();

    fireEvent.keyDown(items[0], { key: "ArrowDown" });
    expect(document.activeElement).toBe(items[1]);
    fireEvent.keyDown(items[1], { key: "Escape" });

    await waitFor(() => expect(document.activeElement).toBe(albumResult));
    expect(screen.queryByRole("menu")).toBeNull();
    expect(menu.dataset.dialogOwner).toBeTruthy();
    expect(getAlbumTracks).not.toHaveBeenCalled();
    expect(playTracks).not.toHaveBeenCalled();
  });

  it("plays an album from its menu through playAlbum without resolving tracks", async () => {
    const { albumResult } = await renderSearchResults();

    albumResult.focus();
    fireEvent.keyDown(albumResult, { key: "ContextMenu" });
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
    const { input, trackResult } = await renderSearchResults();

    expect(input).toBe(document.activeElement);
    trackResult.focus();
    fireEvent.keyDown(trackResult, { key: "Apps" });

    const menu = await screen.findByRole("menu", { name: "Song actions" });
    const items = screen.getAllByRole("menuitem");
    expect(document.activeElement).toBe(items[0]);
    expect(menu.dataset.dialogOwner).toBeTruthy();
    expect(playTrack).not.toHaveBeenCalled();

    fireEvent.keyDown(items[0], { key: "Escape" });

    await waitFor(() => expect(document.activeElement).toBe(trackResult));
    expect(screen.queryByRole("menu")).toBeNull();
    expect(
      screen.getByRole("dialog", { name: "Search songs, albums, and artists" }),
    ).toBeTruthy();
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
      const input = screen.getByRole("textbox", {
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

  it("clears the search when the query is emptied and ignores the old response", async () => {
    vi.useFakeTimers();
    try {
      const first = deferred<SearchResults>();
      vi.mocked(searchLibrary).mockReturnValueOnce(first.promise);
      render(<SearchModal />);
      const input = screen.getByRole("textbox", {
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
      const input = screen.getByRole("textbox", {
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
        screen.getByRole("button", { name: "Play River Song" }),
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
      const input = screen.getByRole("textbox", {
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
