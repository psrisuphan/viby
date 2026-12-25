// @vitest-environment jsdom

import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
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
  playTracks: vi.fn(),
  getAlbumTracks: vi.fn(),
  getPlaylistEntries: vi.fn(),
  measure: vi.fn(),
}));

vi.mock("../../infrastructure/ipc/tauri", () => mocks);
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
    scrollToIndex: vi.fn(),
    measure: mocks.measure,
  }),
}));
vi.mock("../../shared/hooks/useArtwork", () => ({
  useArtwork: () => ({ artworkUrl: null }),
}));
vi.mock("./AlbumGrid", () => ({ default: () => null }));

import { useUiStore } from "../../app/state/uiStore";
import { usePlayerStore } from "../playback/playerStore";
import PlaylistView from "../playlist/PlaylistView";
import AlbumDetails from "./AlbumDetails";
import ArtistDetails from "./ArtistDetails";
import LibraryView from "./LibraryView";
import { useLibraryStore } from "./libraryStore";
import SongTable from "./SongTable";

const track = (id: string): Track => ({
  id,
  title: `Song ${id}`,
  artist: "Artist",
  album: "Album",
  album_artist: "Artist",
  genre: "",
  year: null,
  track_number: null,
  disc_number: null,
  duration_secs: 180,
  file_path: `/music/${id}.flac`,
  file_size: 1,
  replaygain_track_gain: null,
  replaygain_track_peak: null,
  date_added: "2024-01-01T00:00:00Z",
});
const tracks = ["c", "a", "b"].map(track);

const rows = () => screen.getAllByRole("row").slice(1);
const sortByTitle = () =>
  fireEvent.click(screen.getByRole("button", { name: /^Sort by Title/ }));

beforeEach(() => {
  vi.clearAllMocks();
  usePlayerStore.setState({ shuffle: false });
  useLibraryStore.setState({
    isLoaded: true,
    isLoading: false,
    tracks,
    albums: [],
    artists: [],
  });
});
afterEach(cleanup);

describe("playing from a row", () => {
  it("queues the visible order from that row by every route", () => {
    render(<SongTable tracks={tracks} />);
    sortByTitle();

    fireEvent.doubleClick(rows()[1]);
    fireEvent.click(screen.getByRole("button", { name: "Play Song b" }));
    fireEvent.keyDown(rows()[1], { key: "Enter" });
    fireEvent.contextMenu(rows()[1]);
    fireEvent.click(screen.getByRole("menuitem", { name: "Play" }));

    expect(mocks.playTracks.mock.calls).toEqual(
      Array(4).fill([["a", "b", "c"], 1, false]),
    );
  });

  it("keeps shuffle on when it is on", () => {
    usePlayerStore.setState({ shuffle: true });
    render(<SongTable tracks={tracks} />);
    fireEvent.doubleClick(rows()[0]);
    expect(mocks.playTracks).toHaveBeenCalledWith(["c", "a", "b"], 0, true);
  });

  it("starts at the clicked occurrence of a repeated track", () => {
    render(
      <SongTable
        playlistRows={[
          { id: "one", track: track("a") },
          { id: "two", track: track("b") },
          { id: "three", track: track("a") },
        ]}
      />,
    );
    fireEvent.doubleClick(rows()[2]);
    fireEvent.contextMenu(rows()[2]);
    fireEvent.click(screen.getByRole("menuitem", { name: "Play" }));
    expect(mocks.playTracks.mock.calls).toEqual(
      Array(2).fill([["a", "b", "a"], 2, false]),
    );
  });
});

describe("playing from the view around the table", () => {
  const expectSortedPlay = (name: string) => {
    sortByTitle();
    fireEvent.click(screen.getByRole("button", { name }));
    expect(mocks.playTracks).toHaveBeenLastCalledWith(
      ["a", "b", "c"],
      0,
      false,
    );
  };

  it("Library Play All and Shuffle All use the sorted order", async () => {
    useUiStore.setState({
      activeSection: "library",
      activeLibraryView: "songs",
    });
    render(<LibraryView />);
    await screen.findByRole("grid");
    expectSortedPlay("Play All");
    fireEvent.click(screen.getByRole("button", { name: "Shuffle All" }));
    expect(mocks.playTracks).toHaveBeenLastCalledWith(
      ["a", "b", "c"],
      expect.any(Number),
      true,
    );
  });

  it("keeps sort and selection when switching Artwork and Compact", async () => {
    useUiStore.setState({
      activeSection: "library",
      activeLibraryView: "songs",
      songViewMode: "artwork",
    });
    render(<LibraryView />);
    await screen.findByRole("grid");
    sortByTitle();
    fireEvent.click(rows()[2]);
    fireEvent.click(screen.getByRole("button", { name: "Compact" }));

    expect(rows().map((row) => row.getAttribute("aria-selected"))).toEqual([
      "false",
      "false",
      "true",
    ]);
    expect(rows()[2].textContent).toContain("Song c");
    expect(mocks.measure).toHaveBeenCalledTimes(1);
  });

  it("Album Play uses the sorted order", async () => {
    mocks.getAlbumTracks.mockResolvedValue(tracks);
    useUiStore.getState().setSelectedAlbum({
      name: "Album",
      artist: "Artist",
      year: null,
      track_count: 3,
      artwork_track_id: null,
    });
    render(<AlbumDetails />);
    await screen.findByRole("grid");
    expectSortedPlay("Play");
  });

  it("Artist Play All uses the sorted order", () => {
    useUiStore.setState({
      selectedArtist: { name: "Artist", album_count: 1, track_count: 3 },
    });
    render(<ArtistDetails />);
    expectSortedPlay("Play All");
  });

  it("Playlist Play uses the sorted order, and another playlist starts unsorted", async () => {
    mocks.getPlaylistEntries.mockResolvedValue(
      tracks.map((item, position) => ({
        id: `entry-${item.id}`,
        track: item,
        position,
      })),
    );
    const playlist = (id: string) => ({
      id,
      name: id,
      track_count: 3,
      created_at: "",
      updated_at: "",
    });
    useUiStore.getState().setActivePlaylist(playlist("P"));
    render(<PlaylistView />);
    await screen.findByRole("grid");
    expectSortedPlay("Play");

    act(() => useUiStore.getState().setActivePlaylist(playlist("Q")));
    await screen.findByRole("grid");
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    expect(mocks.playTracks).toHaveBeenLastCalledWith(
      ["c", "a", "b"],
      0,
      false,
    );
  });
});
