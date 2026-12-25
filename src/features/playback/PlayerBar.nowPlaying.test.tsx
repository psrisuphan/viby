// @vitest-environment jsdom

import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Album, Artist, Track } from "../../shared/types";

vi.mock("../../infrastructure/ipc/tauri", () => ({
  getTrackEqOverride: () => Promise.resolve(null),
}));
vi.mock("../../shared/hooks/useArtwork", () => ({
  useArtwork: () => ({ artworkUrl: null }),
}));

import { useUiStore } from "../../app/state/uiStore";
import { useToastStore } from "../../shared/state/toastStore";
import { useLibraryStore } from "../library/libraryStore";
import PlayerBar from "./PlayerBar";
import { usePlayerStore } from "./playerStore";

function track(id: string): Track {
  return {
    id,
    title: `Song ${id}`,
    artist: "Artist",
    album: "Album",
    album_artist: "Artist",
    duration_secs: 120,
  } as Track;
}

beforeEach(() => {
  window.matchMedia = vi.fn().mockImplementation((query: string) => ({
    matches: false,
    media: query,
    addEventListener: () => {},
    removeEventListener: () => {},
  }));
  useToastStore.setState({ toasts: [] });
  usePlayerStore.setState({ currentTrack: track("1"), isPlaying: true });
  useLibraryStore.setState({
    artists: [{ name: "Artist" } as Artist],
    albums: [{ name: "Album", artist: "Artist" } as Album],
  });
  useUiStore.setState({ selectedAlbum: null, selectedArtist: null });
});

afterEach(cleanup);

it("announces a track change to screen readers without a toast", async () => {
  const { container } = render(<PlayerBar />);
  const region = container.querySelector("[aria-live='polite']");
  expect(region?.textContent).toBe("");

  await act(async () => usePlayerStore.setState({ currentTrack: track("2") }));

  expect(region?.textContent).toBe("Now playing: Song 2 by Artist");
  expect(useToastStore.getState().toasts).toEqual([]);
});

it("opens the album and artist from keyboard-reachable buttons", async () => {
  await act(async () => {
    render(<PlayerBar />);
  });
  const album = screen.getByRole("button", { name: "Go to album Album" });
  const artist = screen.getByRole("button", { name: "Go to artist Artist" });
  expect(album.tabIndex).toBe(0);
  expect(artist.tabIndex).toBe(0);

  fireEvent.click(album);
  expect(useUiStore.getState().selectedAlbum?.name).toBe("Album");
  fireEvent.click(artist);
  expect(useUiStore.getState().selectedArtist?.name).toBe("Artist");
});
