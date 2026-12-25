// @vitest-environment jsdom
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useUiStore } from "../../app/state/uiStore";
import { useHistoryRevisionStore } from "../../shared/state/historyRevisionStore";
import type { Album, TopArtist, Track } from "../../shared/types";
import { useLibraryStore } from "../library/libraryStore";
import { usePlayerStore } from "../playback/playerStore";
import HomeView from "./HomeView";

const mocks = vi.hoisted(() => ({
  getRecentlyPlayed: vi.fn(),
  getTopArtistsPlayed: vi.fn(),
  getRecentlyAddedTracks: vi.fn(),
  playAlbum: vi.fn(),
  playTracks: vi.fn(),
}));
vi.mock("../../infrastructure/ipc/tauri", () => ({
  addToQueue: vi.fn(),
  addToQueueNext: vi.fn(),
  getRecentlyAddedTracks: mocks.getRecentlyAddedTracks,
  getRecentlyPlayed: mocks.getRecentlyPlayed,
  getTopArtistsPlayed: mocks.getTopArtistsPlayed,
  playAlbum: mocks.playAlbum,
  playTrack: vi.fn(),
  playTracks: mocks.playTracks,
}));
vi.mock("../../shared/hooks/useArtwork", () => ({
  useArtwork: () => ({ artworkUrl: null }),
}));
vi.mock("../../shared/components/ScrollArea", () => ({
  default: ({ children }: { children: ReactNode }) => <div>{children}</div>,
}));
vi.mock("../../shared/components/CustomScrollbar", () => ({
  default: () => null,
}));
vi.mock("../library/AlbumGrid", () => ({
  default: ({ albums }: { albums: Album[] }) => (
    <div data-testid="recent-albums">
      {albums.map(({ name }) => name).join(",")}
    </div>
  ),
}));
vi.mock("../library/TrackMetadataModal", () => ({ default: () => null }));
vi.mock("../playlist/AddToPlaylistModal", () => ({ default: () => null }));

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

const track = (id: string, title = id): Track => ({
  id,
  title,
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

const topArtist: TopArtist = {
  name: "Top Artist",
  play_count: 3,
  artwork_track_id: null,
  artwork_album: null,
  artwork_album_artist: null,
};

beforeEach(() => {
  vi.clearAllMocks();
  vi.stubGlobal("matchMedia", (query: string) => ({
    matches: true,
    media: query,
    addEventListener: () => {},
    removeEventListener: () => {},
  }));
  useLibraryStore.setState({
    tracks: [track("lib", "Library Song")],
    albums: [],
    artists: [],
    playlists: [],
    isLoaded: true,
    isLoading: false,
    libraryLoadError: null,
  });
  usePlayerStore.setState({ currentTrack: null });
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("HomeView history invalidation", () => {
  it("a pre-clear load cannot repopulate cleared sections but keeps Recently Added", async () => {
    const rp = deferred<Track[]>();
    const ta = deferred<TopArtist[]>();
    const ra = deferred<Track[]>();
    mocks.getRecentlyPlayed.mockReturnValue(rp.promise);
    mocks.getTopArtistsPlayed.mockReturnValue(ta.promise);
    mocks.getRecentlyAddedTracks.mockReturnValue(ra.promise);
    render(<HomeView />);

    act(() => useHistoryRevisionStore.getState().bumpHistoryRevision());
    await act(async () => {
      rp.resolve([track("old", "Old Played")]);
      ta.resolve([topArtist]);
      ra.resolve([track("added", "Fresh Added")]);
    });

    expect(screen.queryByText("Recently played")).toBeNull();
    expect(screen.queryByText("Top artists")).toBeNull();
    expect(screen.queryByText("Old Played")).toBeNull();
    expect(screen.getByText("Recently added")).toBeTruthy();
    expect(screen.getByText("Fresh Added")).toBeTruthy();
  });

  it("clears Recently Played and Top Artists immediately on revision bump", async () => {
    mocks.getRecentlyPlayed.mockResolvedValue([track("p", "Played Song")]);
    mocks.getTopArtistsPlayed.mockResolvedValue([topArtist]);
    mocks.getRecentlyAddedTracks.mockResolvedValue([track("a", "Added Song")]);
    render(<HomeView />);

    expect(await screen.findByText("Recently played")).toBeTruthy();
    expect(screen.getByText("Top artists")).toBeTruthy();

    act(() => useHistoryRevisionStore.getState().bumpHistoryRevision());

    await waitFor(() =>
      expect(screen.queryByText("Recently played")).toBeNull(),
    );
    expect(screen.queryByText("Top artists")).toBeNull();
    expect(screen.getByText("Recently added")).toBeTruthy();
    expect(screen.getByText("Added Song")).toBeTruthy();
  });

  it("a debounced timer read started before a clear cannot repopulate", async () => {
    const timerRp = deferred<Track[]>();
    const timerTa = deferred<TopArtist[]>();
    mocks.getRecentlyPlayed
      .mockResolvedValueOnce([])
      .mockReturnValueOnce(timerRp.promise);
    mocks.getTopArtistsPlayed
      .mockResolvedValueOnce([])
      .mockReturnValueOnce(timerTa.promise);
    mocks.getRecentlyAddedTracks.mockResolvedValue([]);
    render(<HomeView />);
    await waitFor(() =>
      expect(mocks.getRecentlyPlayed).toHaveBeenCalledTimes(1),
    );

    act(() => usePlayerStore.setState({ currentTrack: track("now") }));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 450));
    });
    expect(mocks.getRecentlyPlayed).toHaveBeenCalledTimes(2);

    act(() => useHistoryRevisionStore.getState().bumpHistoryRevision());
    await act(async () => {
      timerRp.resolve([track("stale", "Stale Played")]);
      timerTa.resolve([topArtist]);
    });

    expect(screen.queryByText("Recently played")).toBeNull();
    expect(screen.queryByText("Stale Played")).toBeNull();
  });
});

describe("HomeView content", () => {
  const album = (name: string): Album => ({
    name,
    artist: "Artist",
    year: null,
    track_count: 1,
    artwork_track_id: null,
  });

  beforeEach(() => {
    mocks.getRecentlyPlayed.mockResolvedValue([]);
    mocks.getTopArtistsPlayed.mockResolvedValue([]);
    mocks.getRecentlyAddedTracks.mockResolvedValue([]);
  });

  it("orders recent albums by their newest track", async () => {
    useLibraryStore.setState({
      albums: [album("A"), album("B"), album("C")],
      tracks: [
        { ...track("a"), album: "A", date_added: "2026-01-01T00:00:00Z" },
        { ...track("a2"), album: "A", date_added: "2026-03-01T00:00:00Z" },
        { ...track("b"), album: "B", date_added: "2026-04-01T00:00:00Z" },
        { ...track("c"), album: "C", date_added: "2026-02-01T00:00:00Z" },
        // Same album name by someone else must not promote C.
        {
          ...track("other"),
          album: "C",
          album_artist: "Other",
          date_added: "2026-05-01T00:00:00Z",
        },
      ],
    });
    render(<HomeView />);
    expect((await screen.findByTestId("recent-albums")).textContent).toBe(
      "B,A,C",
    );
  });

  it("offers playback as quick actions", async () => {
    mocks.getRecentlyAddedTracks.mockResolvedValue([track("n1"), track("n2")]);
    useLibraryStore.setState({ albums: [album("A")] });
    render(<HomeView />);
    await screen.findByText("Recently added");

    fireEvent.click(screen.getByRole("button", { name: /Random Album/ }));
    expect(mocks.playAlbum).toHaveBeenCalledWith("A", "Artist", false);
    fireEvent.click(
      screen.getByRole("button", { name: /Play Recently Added/ }),
    );
    expect(mocks.playTracks).toHaveBeenCalledWith(["n1", "n2"], 0, false);
    await act(async () => {});
  });

  it("opens folder management from an empty library", async () => {
    useLibraryStore.setState({ tracks: [] });
    useUiStore.setState({ isFolderManagementOpen: false });
    render(<HomeView />);
    fireEvent.click(screen.getByRole("button", { name: "Add Music Folder" }));
    expect(useUiStore.getState().isFolderManagementOpen).toBe(true);
    await act(async () => {});
  });

  it("loads recently added songs once a scan fills the library", async () => {
    useLibraryStore.setState({ tracks: [] });
    render(<HomeView />);
    await act(async () => {});
    mocks.getRecentlyAddedTracks.mockResolvedValue([track("n", "New Song")]);
    act(() => useLibraryStore.setState({ tracks: [track("n")] }));
    expect(await screen.findByText("New Song")).toBeTruthy();
  });

  it("reveals a section once and keeps it visible", async () => {
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: false,
      media: query,
      addEventListener: () => {},
      removeEventListener: () => {},
    }));
    let notify!: IntersectionObserverCallback;
    const unobserve = vi.fn();
    vi.stubGlobal(
      "IntersectionObserver",
      class {
        constructor(callback: IntersectionObserverCallback) {
          notify = callback;
        }
        observe() {}
        unobserve = unobserve;
        disconnect() {}
      },
    );
    const { container } = render(<HomeView />);
    await act(async () => {});
    const target = container.querySelector(".quick-actions-grid") as Element;
    const report = (isIntersecting: boolean) =>
      notify(
        [
          {
            target,
            isIntersecting,
            rootBounds: { bottom: 100 },
            boundingClientRect: { top: 200 },
          } as unknown as IntersectionObserverEntry,
        ],
        {} as IntersectionObserver,
      );

    report(true);
    expect(unobserve).toHaveBeenCalledWith(target);
    report(false);
    expect(target.classList.contains("is-visible")).toBe(true);
  });
});
