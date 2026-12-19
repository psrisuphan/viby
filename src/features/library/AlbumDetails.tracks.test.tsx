// @vitest-environment jsdom
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Album, Track } from "../../shared/types";

const mocks = vi.hoisted(() => ({
  getAlbumTracks: vi.fn(),
  playTracks: vi.fn(),
}));

vi.mock("../../infrastructure/ipc/tauri", () => ({
  getAlbumTracks: mocks.getAlbumTracks,
  playTracks: mocks.playTracks,
}));
vi.mock("../../shared/hooks/useArtwork", () => ({
  useArtwork: () => ({ artworkUrl: null }),
}));
vi.mock("./SongTable", () => ({
  default: ({ tracks }: { tracks: Track[] }) => (
    <div data-testid="song-table">
      {tracks.map((track) => (
        <span key={track.id}>{track.title}</span>
      ))}
    </div>
  ),
}));

import { useUiStore } from "../../app/state/uiStore";
import { useToastStore } from "../../shared/state/toastStore";
import AlbumDetails from "./AlbumDetails";

const album = (name: string, artist = "Artist"): Album => ({
  name,
  artist,
  year: 2024,
  track_count: 1,
  artwork_track_id: null,
});

const track = (id: string, title: string): Track => ({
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
  date_added: "",
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

const selectAlbum = (value: Album | null) =>
  act(() => useUiStore.getState().setSelectedAlbum(value));

beforeEach(() => {
  vi.clearAllMocks();
  useUiStore.setState({ selectedAlbum: null });
  useToastStore.setState({
    toasts: [],
    currentAnnouncement: null,
    pendingAnnouncements: [],
  });
  mocks.playTracks.mockResolvedValue(undefined);
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("AlbumDetails track loading", () => {
  it("ignores a stale album response and plays only the current album", async () => {
    const albumA = album("Album A");
    const albumB = album("Album B");
    const tracksA = [track("a-1", "Track A")];
    const tracksB = [track("b-1", "Track B")];
    const requestA = deferred<Track[]>();
    const requestB = deferred<Track[]>();
    mocks.getAlbumTracks
      .mockReturnValueOnce(requestA.promise)
      .mockReturnValueOnce(requestB.promise);

    selectAlbum(albumA);
    render(<AlbumDetails />);
    expect(screen.getByText("Loading tracks...")).toBeTruthy();
    expect(
      (screen.getByRole("button", { name: "Play" }) as HTMLButtonElement)
        .disabled,
    ).toBe(true);

    selectAlbum(albumB);
    expect(screen.getByText("Loading tracks...")).toBeTruthy();

    await act(async () => {
      requestB.resolve(tracksB);
    });
    expect(screen.getByText("Track B")).toBeTruthy();

    await act(async () => {
      requestA.resolve(tracksA);
    });
    expect(screen.queryByText("Track A")).toBeNull();
    expect(screen.getByText("Track B")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    await act(async () => {});
    expect(mocks.playTracks).toHaveBeenCalledWith(["b-1"], 0, false);
  });

  it("ignores stale failures and reports the current album's failure coherently", async () => {
    const consoleError = vi
      .spyOn(console, "error")
      .mockImplementation(() => {});
    const albumA = album("Album A");
    const albumB = album("Album B");
    const requestA = deferred<Track[]>();
    const requestB = deferred<Track[]>();
    mocks.getAlbumTracks
      .mockReturnValueOnce(requestA.promise)
      .mockReturnValueOnce(requestB.promise);

    selectAlbum(albumA);
    render(<AlbumDetails />);
    selectAlbum(albumB);
    await act(async () => {
      requestA.reject(new Error("stale failure"));
    });
    expect(useToastStore.getState().toasts).toHaveLength(0);
    expect(screen.getByText("Loading tracks...")).toBeTruthy();

    await act(async () => {
      requestB.reject(new Error("current failure"));
    });
    expect(
      screen.getByText("Couldn't load tracks for this album."),
    ).toBeTruthy();
    expect(
      (screen.getByRole("button", { name: "Play" }) as HTMLButtonElement)
        .disabled,
    ).toBe(true);
    expect(
      useToastStore
        .getState()
        .toasts.some(
          (toast) =>
            toast.type === "error" &&
            toast.message.includes("Couldn't load tracks for this album."),
        ),
    ).toBe(true);
    expect(mocks.playTracks).not.toHaveBeenCalled();
    consoleError.mockRestore();
  });

  it("clears tracks when the selected album is cleared", async () => {
    const albumA = album("Album A");
    const requestA = deferred<Track[]>();
    mocks.getAlbumTracks.mockReturnValueOnce(requestA.promise);

    selectAlbum(albumA);
    render(<AlbumDetails />);
    selectAlbum(null);
    expect(screen.queryByText("Loading tracks...")).toBeNull();

    await act(async () => {
      requestA.resolve([track("a-1", "Track A")]);
    });
    expect(screen.queryByTestId("song-table")).toBeNull();
  });
});
