// @vitest-environment jsdom

import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Track } from "../../shared/types";

const mocks = vi.hoisted(() => ({
  cycleRepeatPlayback: vi.fn(),
  nextTrack: vi.fn(),
  pausePlayback: vi.fn(),
  previousTrack: vi.fn(),
  resumePlayback: vi.fn(),
  seekTo: vi.fn(),
  toggleMutePlayback: vi.fn(),
  toggleShufflePlayback: vi.fn(),
}));

vi.mock("../../infrastructure/ipc/tauri", () => ({
  cycleRepeatPlayback: mocks.cycleRepeatPlayback,
  nextTrack: mocks.nextTrack,
  pausePlayback: mocks.pausePlayback,
  previousTrack: mocks.previousTrack,
  resumePlayback: mocks.resumePlayback,
  seekTo: mocks.seekTo,
  toggleMutePlayback: mocks.toggleMutePlayback,
  toggleShufflePlayback: mocks.toggleShufflePlayback,
}));

import { useToastStore } from "../../shared/state/toastStore";
import { usePlaybackProgressStore } from "./playbackProgressStore";
import { usePlayerStore } from "./playerStore";
import { useTransportControls } from "./useTransportControls";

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

function hasErrorToast(message: string) {
  return useToastStore
    .getState()
    .toasts.some(
      (toast) => toast.type === "error" && toast.message === message,
    );
}

describe("useTransportControls", () => {
  beforeEach(() => {
    for (const mock of Object.values(mocks)) {
      mock.mockReset().mockResolvedValue(undefined);
    }
    useToastStore.setState({
      toasts: [],
      currentAnnouncement: null,
      pendingAnnouncements: [],
    });
    usePlayerStore.setState({ currentTrack: track, isPlaying: true });
    usePlaybackProgressStore.setState({ positionSecs: 0, durationSecs: 180 });
  });

  afterEach(() => {
    cleanup();
  });

  it("restarts the track instead of going to the previous track after 3 seconds", async () => {
    usePlaybackProgressStore.setState({ positionSecs: 10 });
    const { result } = renderHook(() => useTransportControls());

    act(() => result.current.handlePrevious());

    await waitFor(() => expect(mocks.seekTo).toHaveBeenCalledWith(0));
    expect(mocks.previousTrack).not.toHaveBeenCalled();
  });

  it("goes to the previous track at or before 3 seconds", async () => {
    usePlaybackProgressStore.setState({ positionSecs: 3 });
    const { result } = renderHook(() => useTransportControls());

    act(() => result.current.handlePrevious());

    await waitFor(() => expect(mocks.previousTrack).toHaveBeenCalledWith(true));
    expect(mocks.seekTo).not.toHaveBeenCalled();
  });

  it("reads the latest position when previous is triggered", async () => {
    usePlaybackProgressStore.setState({ positionSecs: 10 });
    const { result } = renderHook(() => useTransportControls());

    usePlaybackProgressStore.setState({ positionSecs: 1 });
    act(() => result.current.handlePrevious());

    await waitFor(() => expect(mocks.previousTrack).toHaveBeenCalledWith(true));
    expect(mocks.seekTo).not.toHaveBeenCalled();
  });

  it("forwards next, shuffle, repeat, and mute to their playback actions", async () => {
    const { result } = renderHook(() => useTransportControls());

    act(() => result.current.handleNext());
    await act(async () => {
      await result.current.handleShuffle();
      await result.current.handleRepeat();
      await result.current.handleMuteToggle();
    });

    expect(mocks.nextTrack).toHaveBeenCalledWith(true);
    expect(mocks.toggleShufflePlayback).toHaveBeenCalledTimes(1);
    expect(mocks.cycleRepeatPlayback).toHaveBeenCalledTimes(1);
    expect(mocks.toggleMutePlayback).toHaveBeenCalledTimes(1);
  });

  it("keeps the per-action failure messages when an action fails", async () => {
    mocks.toggleShufflePlayback.mockRejectedValueOnce(new Error("boom"));
    mocks.toggleMutePlayback.mockRejectedValueOnce(new Error("boom"));
    const { result } = renderHook(() => useTransportControls());

    await act(async () => {
      await result.current.handleShuffle();
      await result.current.handleMuteToggle();
    });

    await waitFor(() =>
      expect(hasErrorToast("Could not change shuffle mode. boom")).toBe(true),
    );
    expect(hasErrorToast("Could not change volume. boom")).toBe(true);
  });

  it("pauses while playing, resumes while paused, and does nothing without a track", async () => {
    const { result } = renderHook(() => useTransportControls());

    act(() => result.current.handlePlayPause());
    await waitFor(() => expect(mocks.pausePlayback).toHaveBeenCalledTimes(1));
    expect(mocks.resumePlayback).not.toHaveBeenCalled();

    act(() => usePlayerStore.setState({ isPlaying: false }));
    act(() => result.current.handlePlayPause());
    await waitFor(() => expect(mocks.resumePlayback).toHaveBeenCalledTimes(1));

    act(() => usePlayerStore.setState({ currentTrack: null }));
    act(() => result.current.handlePlayPause());
    expect(mocks.pausePlayback).toHaveBeenCalledTimes(1);
    expect(mocks.resumePlayback).toHaveBeenCalledTimes(1);
  });
});
