// @vitest-environment jsdom

// @ts-expect-error Node types are only needed by Vitest, not the browser build.
import { readFileSync } from "node:fs";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Track } from "../../shared/types";

vi.hoisted(() => {
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: { getItem: () => null, setItem: () => {}, removeItem: () => {} },
  });
  globalThis.ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
});

const mocks = vi.hoisted(() => ({
  scrollToIndex: vi.fn(),
  getAlbumTracks: vi.fn(),
}));

vi.mock("../../infrastructure/ipc/tauri", () => ({
  getAlbumTracks: mocks.getAlbumTracks,
}));
vi.mock("@tanstack/react-virtual", () => ({
  useVirtualizer: ({ count }: { count: number }) => ({
    getVirtualItems: () =>
      Array.from({ length: count }, (_, index) => ({
        index,
        start: index * 48,
        size: 48,
      })),
    getTotalSize: () => count * 48,
    isScrolling: false,
    scrollToIndex: mocks.scrollToIndex,
  }),
}));
vi.mock("../../shared/hooks/useArtwork", () => ({
  useArtwork: () => ({ artworkUrl: null }),
}));
vi.mock("./AlbumGrid", () => ({ default: () => null }));

import { useUiStore } from "../../app/state/uiStore";
import AlbumDetails from "./AlbumDetails";
import ArtistDetails from "./ArtistDetails";
import { useLibraryStore } from "./libraryStore";
import SongTable from "./SongTable";

const track = (id: string, trackNumber: number): Track => ({
  id,
  title: `Song ${id}`,
  artist: "Artist",
  album: "Album",
  album_artist: "Artist",
  genre: "",
  year: null,
  track_number: trackNumber,
  disc_number: null,
  duration_secs: 180,
  file_path: `/music/${id}.flac`,
  file_size: 1,
  replaygain_track_gain: null,
  replaygain_track_peak: null,
  date_added: "2024-01-01T00:00:00Z",
});
const tracks = [track("b", 7), track("a", 9)];
const album = {
  name: "Album",
  artist: "Artist",
  year: null,
  track_count: 2,
  artwork_track_id: null,
};
const artist = { name: "Artist", album_count: 1, track_count: 2 };

const rows = () => screen.getAllByRole("row").slice(1);
const numbers = () =>
  rows().map((row) => row.querySelector(".track-number")?.textContent);
const scrolledContainer = () => {
  const element = document.createElement("div");
  element.scrollTop = 900;
  return { current: element };
};

beforeEach(() => {
  vi.clearAllMocks();
  mocks.getAlbumTracks.mockResolvedValue(tracks);
  useLibraryStore.setState({ tracks, albums: [album], artists: [artist] });
});
afterEach(cleanup);

it("numbers rows by position, and by track number on the album page", async () => {
  render(<SongTable tracks={tracks} />);
  expect(numbers()).toEqual(["1", "2"]);
  cleanup();

  useUiStore.getState().setSelectedAlbum(album);
  render(<AlbumDetails />);
  await screen.findByRole("grid");
  expect(numbers()).toEqual(["7", "9"]);
});

it("navigates from the artist and album text but not the space around it", () => {
  useUiStore.setState({ selectedAlbum: null, selectedArtist: null });
  render(<SongTable tracks={tracks} />);
  const [, , artistCell, albumCell] = screen.getAllByRole("gridcell");
  fireEvent.click(artistCell);
  fireEvent.click(albumCell);
  expect(useUiStore.getState().selectedArtist).toBeNull();
  expect(useUiStore.getState().selectedAlbum).toBeNull();
  expect(rows()[0].getAttribute("aria-selected")).toBe("true");

  fireEvent.click(screen.getAllByRole("button", { name: /to artist/ })[0]);
  expect(useUiStore.getState().selectedArtist).toBe(artist);
  fireEvent.click(screen.getAllByRole("button", { name: /to album/ })[0]);
  expect(useUiStore.getState().selectedAlbum).toBe(album);
});

it("scrolls only when the row order changes, not on first render", () => {
  const view = render(<SongTable tracks={tracks} />);
  view.rerender(<SongTable tracks={tracks.map((item) => ({ ...item }))} />);
  expect(mocks.scrollToIndex).not.toHaveBeenCalled();

  fireEvent.click(screen.getByRole("button", { name: /^Sort by Title/ }));
  expect(mocks.scrollToIndex).toHaveBeenCalledWith(1, { align: "center" });
});

it("opens album and artist pages at the top", () => {
  const albumScroll = scrolledContainer();
  useUiStore.getState().setSelectedAlbum(album);
  render(<AlbumDetails scrollRef={albumScroll} />);
  expect(albumScroll.current.scrollTop).toBe(0);

  const artistScroll = scrolledContainer();
  useUiStore.getState().setSelectedArtist(artist);
  render(<ArtistDetails scrollRef={artistScroll} />);
  expect(artistScroll.current.scrollTop).toBe(0);
});

// jsdom has no layout, so this only guards the rules the layout depends on.
it("shares one column template and gives the header a solid background", () => {
  const css = readFileSync("src/features/library/SongTable.css", "utf8");
  expect(css).toMatch(
    /\.song-table-header,\s*\.song-row \{[^}]*grid-template-columns:/,
  );
  expect(css).toMatch(
    /\.song-table-header-group \{[^}]*background: var\(--bg-primary\);/,
  );
});
