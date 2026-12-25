// @vitest-environment jsdom

import {
  act,
  cleanup,
  fireEvent,
  render,
  waitFor,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Track } from "../../shared/types";

const mocks = vi.hoisted(() => ({
  getTrackEqOverride: vi.fn(),
  pausePlayback: vi.fn(),
  resumePlayback: vi.fn(),
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    listen: () => Promise.resolve(() => {}),
    onFocusChanged: () => Promise.resolve(() => {}),
    onResized: () => Promise.resolve(() => {}),
    onMoved: () => Promise.resolve(() => {}),
    setAlwaysOnTop: () => Promise.resolve(),
    setSize: () => Promise.resolve(),
    innerSize: () => Promise.resolve({ width: 420, height: 240 }),
  }),
}));

vi.mock("../../infrastructure/ipc/tauri", () => ({
  getTrackEqOverride: mocks.getTrackEqOverride,
  pausePlayback: mocks.pausePlayback,
  resumePlayback: mocks.resumePlayback,
  setVolume: vi.fn(() => Promise.resolve()),
}));

vi.mock("../../shared/hooks/useArtwork", () => ({
  useArtwork: () => ({ artworkUrl: null }),
}));

import { useToastStore } from "../../shared/state/toastStore";
import FullscreenPlayer from "./FullscreenPlayer";
import MiniPlayer from "./MiniPlayer";
import PlayerBar from "./PlayerBar";
import { usePlayerStore } from "./playerStore";

const track: Track = {
  id: "track-1",
  title: "Track One",
  artist: "Artist",
  album: "Album",
  album_artist: "Artist",
  genre: "Genre",
  year: null,
  track_number: null,
  disc_number: null,
  duration_secs: 180,
  file_path: "/music/track-1.mp3",
  file_size: 0,
  date_added: "2024-01-01T00:00:00Z",
};

const players = [
  { name: "PlayerBar", render: () => render(<PlayerBar />) },
  {
    name: "FullscreenPlayer",
    render: () => render(<FullscreenPlayer onExit={() => {}} />),
  },
  {
    name: "MiniPlayer",
    render: () => render(<MiniPlayer onExpand={() => {}} />),
  },
] as const;

beforeEach(() => {
  mocks.getTrackEqOverride.mockReset().mockResolvedValue(null);
  mocks.pausePlayback.mockReset().mockResolvedValue(undefined);
  mocks.resumePlayback.mockReset().mockResolvedValue(undefined);
  useToastStore.setState({
    toasts: [],
    currentAnnouncement: null,
    pendingAnnouncements: [],
  });
  usePlayerStore.setState({
    currentTrack: track,
    isPlaying: true,
    volume: 0.5,
    isMuted: false,
  });
  window.matchMedia = vi.fn().mockImplementation((query: string) => ({
    matches: false,
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  }));
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
  const canvasContext: unknown = new Proxy(() => {}, {
    get: () => canvasContext,
    apply: () => canvasContext,
    set: () => true,
  });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockImplementation(
    () => canvasContext as CanvasRenderingContext2D,
  );
  vi.spyOn(console, "error").mockImplementation(() => {});
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({
    left: 0,
    top: 0,
    right: 100,
    bottom: 10,
    width: 100,
    height: 10,
    x: 0,
    y: 0,
    toJSON: () => ({}),
  } as DOMRect);
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe.each(players)(
  "$name play/pause failure handling",
  ({ render: renderPlayer }) => {
    it("exposes accessible names and toggle states on transport controls", () => {
      usePlayerStore.setState({
        shuffle: true,
        repeatMode: "all",
        volume: 0.5,
        isMuted: false,
        isPlaying: true,
      });
      const { getByRole } = renderPlayer();

      const shuffleButton = getByRole("button", { name: "Shuffle" });
      expect(shuffleButton.getAttribute("aria-pressed")).toBe("true");
      expect(getByRole("button", { name: "Previous track" })).toBeTruthy();
      expect(getByRole("button", { name: "Pause" })).toBeTruthy();
      expect(getByRole("button", { name: "Next track" })).toBeTruthy();
      expect(getByRole("button", { name: "Repeat: all" })).toBeTruthy();
      expect(getByRole("button", { name: "Mute" })).toBeTruthy();
    });

    it("shows and names the action the main button performs", () => {
      const { getByRole } = renderPlayer();
      const pause = getByRole("button", { name: "Pause" });
      expect(pause.title).toBe("Pause (Space)");
      expect(pause.querySelector(".lucide-pause")).toBeTruthy();
      const size = pause.querySelector("svg")?.getAttribute("width");

      act(() => usePlayerStore.setState({ isPlaying: false }));

      const play = getByRole("button", { name: "Play" });
      expect(play).toBe(pause);
      expect(play.title).toBe("Play (Space)");
      expect(play.querySelector(".lucide-play")).toBeTruthy();
      expect(play.querySelector("svg")?.getAttribute("width")).toBe(size);
    });

    it("labels the volume control Unmute while muted", () => {
      usePlayerStore.setState({ volume: 0.5, isMuted: true });
      const { getByRole } = renderPlayer();
      expect(getByRole("button", { name: "Unmute" })).toBeTruthy();
    });

    it("keeps controls in the playing state when pause fails", async () => {
      mocks.pausePlayback.mockRejectedValueOnce(new Error("device busy"));
      const { getByRole } = renderPlayer();

      fireEvent.click(getByRole("button", { name: "Pause" }));

      await waitFor(() => expect(mocks.pausePlayback).toHaveBeenCalledTimes(1));
      await waitFor(() =>
        expect(
          useToastStore
            .getState()
            .toasts.some(
              (toast) =>
                toast.type === "error" &&
                toast.message ===
                  "Could not change playback state. device busy",
            ),
        ).toBe(true),
      );
      expect(usePlayerStore.getState().isPlaying).toBe(true);
      expect(getByRole("button", { name: "Pause" })).toBeTruthy();
    });

    it("keeps controls in the paused state when resume fails", async () => {
      mocks.resumePlayback.mockRejectedValueOnce(new Error("device busy"));
      usePlayerStore.setState({ isPlaying: false });
      const { getByRole } = renderPlayer();

      fireEvent.click(getByRole("button", { name: "Play" }));

      await waitFor(() =>
        expect(mocks.resumePlayback).toHaveBeenCalledTimes(1),
      );
      await waitFor(() =>
        expect(
          useToastStore
            .getState()
            .toasts.some(
              (toast) =>
                toast.type === "error" &&
                toast.message ===
                  "Could not change playback state. device busy",
            ),
        ).toBe(true),
      );
      expect(usePlayerStore.getState().isPlaying).toBe(false);
      expect(getByRole("button", { name: "Play" })).toBeTruthy();
    });
  },
);
