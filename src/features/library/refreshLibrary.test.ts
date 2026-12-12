import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  getAlbums,
  getAllTracks,
  getArtists,
  getPlaylists,
  refreshPlaybackMetadata,
} from "../../infrastructure/ipc/tauri";
import type { Track } from "../../shared/types";
import { useLibraryStore } from "./libraryStore";
import { refreshLibrary } from "./refreshLibrary";

vi.mock("../../infrastructure/ipc/tauri", () => ({
  getAlbums: vi.fn(),
  getAllTracks: vi.fn(),
  getArtists: vi.fn(),
  getPlaylists: vi.fn(),
  refreshPlaybackMetadata: vi.fn(),
}));

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function snapshot(id: string) {
  return {
    tracks: [{ id } as Track],
    albums: [
      {
        name: `Album ${id}`,
        artist: id,
        year: null,
        track_count: 1,
        artwork_track_id: null,
      },
    ],
    artists: [{ name: id, album_count: 1, track_count: 1 }],
    playlists: [
      {
        id,
        name: `Playlist ${id}`,
        track_count: 1,
        created_at: "2026-01-01T00:00:00Z",
        updated_at: "2026-01-01T00:00:00Z",
      },
    ],
  };
}

function stageRefresh(id: string) {
  const data = snapshot(id);
  const tracks = deferred<Track[]>();
  vi.mocked(getAllTracks).mockReturnValueOnce(tracks.promise);
  vi.mocked(getAlbums).mockResolvedValueOnce(data.albums);
  vi.mocked(getArtists).mockResolvedValueOnce(data.artists);
  vi.mocked(getPlaylists).mockResolvedValueOnce(data.playlists);
  return {
    data,
    resolve: () => tracks.resolve(data.tracks),
    reject: (error: Error) => tracks.reject(error),
  };
}

describe("refreshLibrary ownership", () => {
  beforeEach(() => {
    vi.resetAllMocks();
    vi.mocked(refreshPlaybackMetadata).mockResolvedValue(undefined);
    useLibraryStore.setState(useLibraryStore.getInitialState());
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("keeps the newer snapshot and skips playback refresh for a late success", async () => {
    const older = stageRefresh("older");
    const olderRefresh = refreshLibrary();
    const newer = stageRefresh("newer");
    const newerRefresh = refreshLibrary();

    newer.resolve();
    await newerRefresh;
    older.resolve();
    await olderRefresh;

    expect(useLibraryStore.getState()).toMatchObject({
      ...newer.data,
      isLoaded: true,
      isLoading: false,
      libraryLoadError: null,
    });
    expect(refreshPlaybackMetadata).toHaveBeenCalledTimes(1);
  });

  it("ignores an older failure while the newer refresh is still loading", async () => {
    const older = stageRefresh("older");
    const olderRefresh = refreshLibrary();
    const newer = stageRefresh("newer");
    const newerRefresh = refreshLibrary();

    older.reject(new Error("Stale database failure"));
    await olderRefresh;

    expect(useLibraryStore.getState()).toMatchObject({
      isLoaded: false,
      isLoading: true,
      libraryLoadError: null,
    });
    expect(refreshPlaybackMetadata).not.toHaveBeenCalled();

    newer.resolve();
    await newerRefresh;
    expect(useLibraryStore.getState()).toMatchObject({
      ...newer.data,
      isLoading: false,
      libraryLoadError: null,
    });
  });

  it("preserves the last good snapshot and latest error despite a late success", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const previous = snapshot("previous");
    useLibraryStore.getState().setLibraryData(previous);
    const older = stageRefresh("older");
    const olderRefresh = refreshLibrary();
    const newer = stageRefresh("newer");
    const newerRefresh = refreshLibrary();

    newer.reject(new Error("Database unavailable"));
    await newerRefresh;
    older.resolve();
    await olderRefresh;

    expect(useLibraryStore.getState()).toMatchObject({
      ...previous,
      isLoaded: true,
      isLoading: false,
      libraryLoadError: "Database unavailable",
    });
    expect(refreshPlaybackMetadata).not.toHaveBeenCalled();
  });

  it("serializes playback updates and skips an obsolete queued update", async () => {
    const firstPlayback = deferred<void>();
    vi.mocked(refreshPlaybackMetadata).mockReturnValueOnce(
      firstPlayback.promise,
    );
    const first = stageRefresh("first");
    const firstRefresh = refreshLibrary();
    first.resolve();
    await firstRefresh;
    expect(refreshPlaybackMetadata).toHaveBeenCalledTimes(1);

    const middle = stageRefresh("middle");
    const middleRefresh = refreshLibrary();
    middle.resolve();
    await middleRefresh;
    const latest = stageRefresh("latest");
    const latestRefresh = refreshLibrary();
    latest.resolve();
    await latestRefresh;

    expect(useLibraryStore.getState()).toMatchObject(latest.data);
    expect(refreshPlaybackMetadata).toHaveBeenCalledTimes(1);

    firstPlayback.resolve(undefined);
    await vi.waitFor(() =>
      expect(refreshPlaybackMetadata).toHaveBeenCalledTimes(2),
    );
  });
});
