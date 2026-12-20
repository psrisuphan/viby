// @vitest-environment jsdom
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PlaybackState, QueuePayload } from "../../shared/types";
import {
  SETTINGS_STORAGE_KEY,
  useSettingsStore,
} from "../settings/settingsStore";
import { usePlaybackProgressStore } from "./playbackProgressStore";
import { usePlayerStore } from "./playerStore";
import { useQueueStore } from "./queueStore";
import { usePlayerSync } from "./usePlayerSync";

const ipc = vi.hoisted(() => ({
  playbackStateListeners: [] as Array<(payload: unknown) => void>,
  playbackProgressListeners: [] as Array<(payload: unknown) => void>,
  queueChangedListeners: [] as Array<(payload: unknown) => void>,
  queuePositionListeners: [] as Array<(payload: unknown) => void>,
  getPlaybackState: vi.fn(),
  getQueue: vi.fn(),
}));

vi.mock("../../infrastructure/ipc/tauri", () => ({
  getPlaybackState: ipc.getPlaybackState,
  getQueue: ipc.getQueue,
  onPlaybackStateChange: (callback: (payload: unknown) => void) => {
    ipc.playbackStateListeners.push(callback);
    return Promise.resolve(() => {});
  },
  onPlaybackProgressChange: (callback: (payload: unknown) => void) => {
    ipc.playbackProgressListeners.push(callback);
    return Promise.resolve(() => {});
  },
  onQueueChanged: (callback: (payload: unknown) => void) => {
    ipc.queueChangedListeners.push(callback);
    return Promise.resolve(() => {});
  },
  onQueuePositionChanged: (callback: (payload: unknown) => void) => {
    ipc.queuePositionListeners.push(callback);
    return Promise.resolve(() => {});
  },
}));

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((resolvePromise) => {
    resolve = resolvePromise;
  });
  return { promise, resolve };
}

function playbackSnapshot(sequence: number, volume: number): PlaybackState {
  return {
    is_playing: false,
    current_track: null,
    position_secs: sequence,
    duration_secs: 180,
    progress_generation: 1,
    progress_sequence: sequence,
    volume,
    is_muted: false,
    previous_volume: volume,
    shuffle: false,
    repeat_mode: "off",
    audio_path: {
      source_sample_rate: null,
      source_channels: null,
      source_bits_per_sample: null,
      output_sample_rate: null,
      output_channels: null,
      output_sample_format: null,
      dsp_enabled: false,
      eq_mode: "flat",
      app_gain: 0,
      resampling_active: false,
      status: "idle",
      fallback_reason: null,
    },
  };
}

function playbackTrack(
  id: string,
): NonNullable<PlaybackState["current_track"]> {
  return {
    id,
    title: id,
    artist: "Artist",
    album: "Album",
    album_artist: "Artist",
    genre: "Genre",
    year: null,
    track_number: null,
    disc_number: null,
    duration_secs: 180,
    file_path: `/music/${id}.mp3`,
    file_size: 0,
    date_added: "2024-01-01T00:00:00Z",
  };
}

function queueSnapshot(
  currentIndex: number | null,
  revision = 0,
): QueuePayload {
  return { tracks: [], entry_ids: [], current_index: currentIndex, revision };
}

function emit<T>(listeners: Array<(payload: unknown) => void>, payload: T) {
  for (const listener of listeners) listener(payload);
}

describe("usePlayerSync queue snapshot races", () => {
  let rafCallbacks: FrameRequestCallback[];

  beforeEach(() => {
    ipc.getPlaybackState.mockClear();
    ipc.getQueue.mockClear();
    ipc.playbackStateListeners.length = 0;
    ipc.playbackProgressListeners.length = 0;
    ipc.queueChangedListeners.length = 0;
    ipc.queuePositionListeners.length = 0;
    ipc.getPlaybackState.mockResolvedValue(playbackSnapshot(1, 0.5));
    ipc.getQueue.mockResolvedValue(queueSnapshot(0));
    rafCallbacks = [];
    vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
      rafCallbacks.push(callback);
      return rafCallbacks.length;
    });
    vi.stubGlobal("cancelAnimationFrame", vi.fn());
    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      value: "visible",
    });
    vi.spyOn(console, "info").mockImplementation(() => {});
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    usePlayerStore.setState({ volume: 1 });
    usePlaybackProgressStore.setState({
      positionSecs: 0,
      durationSecs: 0,
      generation: 0,
      sequence: 0,
      seekPercent: null,
    });
    useQueueStore.setState({
      tracks: [],
      entryIds: [],
      currentIndex: null,
      revision: 0,
    });
  });

  it("keeps a newer queue event when playback IPC resolves after the queue pull", async () => {
    const playback = deferred<PlaybackState>();
    const queue = deferred<QueuePayload>();
    ipc.getPlaybackState.mockReturnValue(playback.promise);
    ipc.getQueue.mockReturnValue(queue.promise);

    renderHook(() => usePlayerSync());
    await waitFor(() => expect(ipc.getQueue).toHaveBeenCalledTimes(1));

    // The queue pull has completed, but Promise.all is still waiting for the
    // slower playback response. A queue event in this gap must invalidate it.
    await act(async () => {
      queue.resolve(queueSnapshot(1, 1));
      await queue.promise;
    });

    act(() => emit(ipc.queueChangedListeners, queueSnapshot(7, 2)));
    act(() => emit(ipc.playbackStateListeners, playbackSnapshot(2, 0.8)));
    expect(rafCallbacks).toHaveLength(1);
    act(() => rafCallbacks.shift()?.(0));
    expect(usePlayerStore.getState().volume).toBe(0.8);

    await act(async () => {
      playback.resolve(playbackSnapshot(1, 0.2));
      await playback.promise;
    });

    expect(useQueueStore.getState().currentIndex).toBe(7);
    expect(usePlayerStore.getState().volume).toBe(0.8);
  });

  it.each([1, null])(
    "loads the initial tracks without overwriting a newer cursor (%s)",
    async (currentIndex) => {
      const queue = deferred<QueuePayload>();
      ipc.getQueue.mockReturnValue(queue.promise);
      renderHook(() => usePlayerSync());
      await waitFor(() => expect(ipc.getQueue).toHaveBeenCalledTimes(1));

      const tracks = [playbackTrack("a"), playbackTrack("b")];
      act(() =>
        emit(ipc.queuePositionListeners, {
          current_index: currentIndex,
          revision: 5,
        }),
      );
      await act(async () => {
        queue.resolve({
          tracks,
          entry_ids: [11, 12],
          current_index: 0,
          revision: 4,
        });
        await queue.promise;
      });

      expect(useQueueStore.getState()).toMatchObject({
        tracks,
        entryIds: [11, 12],
        currentIndex,
      });
    },
  );

  it("ignores a stale cursor event arriving during an in-flight snapshot fetch", async () => {
    const queue = deferred<QueuePayload>();
    ipc.getQueue.mockReturnValue(queue.promise);
    renderHook(() => usePlayerSync());
    await waitFor(() => expect(ipc.getQueue).toHaveBeenCalledTimes(1));

    const tracks = [playbackTrack("a"), playbackTrack("b")];
    act(() => {
      emit(ipc.queuePositionListeners, { current_index: 4, revision: 5 });
      emit(ipc.queuePositionListeners, { current_index: 1, revision: 4 });
      emit(ipc.queueChangedListeners, {
        tracks,
        entry_ids: [21, 22],
        current_index: 2,
        revision: 3,
      });
    });
    await act(async () => {
      queue.resolve({
        tracks,
        entry_ids: [21, 22],
        current_index: 0,
        revision: 2,
      });
      await queue.promise;
    });

    expect(useQueueStore.getState()).toMatchObject({
      tracks,
      currentIndex: 4,
    });
  });

  it("pass2 queue failure must not discard a successful playback snapshot", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    ipc.getQueue.mockRejectedValueOnce(new Error("unavailable"));
    ipc.getPlaybackState.mockResolvedValueOnce({
      ...playbackSnapshot(8, 0.5),
      current_track: playbackTrack("pass2"),
    });
    await act(async () => {
      renderHook(() => usePlayerSync());
    });
    expect(ipc.getPlaybackState).toHaveBeenCalled();
    expect(usePlayerStore.getState().currentTrack?.id).toBe("pass2");
  });

  it("pass2 playback failure must not discard a successful queue snapshot", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    ipc.getPlaybackState.mockRejectedValueOnce(new Error("unavailable"));
    ipc.getQueue.mockResolvedValueOnce({
      tracks: [playbackTrack("q1"), playbackTrack("q2")],
      current_index: 1,
      revision: 3,
    });
    await act(async () => {
      renderHook(() => usePlayerSync());
    });
    expect(ipc.getQueue).toHaveBeenCalled();
    expect(useQueueStore.getState().currentIndex).toBe(1);
    expect(useQueueStore.getState().tracks.map((t) => t.id)).toEqual([
      "q1",
      "q2",
    ]);
  });
  it("ignores an older overlapping resume pull after the newer pull applies", async () => {
    const queueResponses: Array<ReturnType<typeof deferred<QueuePayload>>> = [];
    let playbackRequestCount = 0;
    ipc.getQueue.mockImplementation(() => {
      const response = deferred<QueuePayload>();
      queueResponses.push(response);
      return response.promise;
    });
    ipc.getPlaybackState.mockImplementation(() =>
      Promise.resolve(playbackSnapshot(++playbackRequestCount, 0.5)),
    );

    renderHook(() => usePlayerSync());
    await waitFor(() => expect(ipc.getQueue).toHaveBeenCalledTimes(1));
    window.dispatchEvent(new Event("focus"));
    await waitFor(() => expect(queueResponses.length).toBeGreaterThan(1));
    const newestRequest = queueResponses[queueResponses.length - 1];
    expect(newestRequest).toBeDefined();

    await act(async () => {
      newestRequest?.resolve(queueSnapshot(2, 2));
      await newestRequest?.promise;
    });
    await waitFor(() => expect(useQueueStore.getState().currentIndex).toBe(2));

    await act(async () => {
      for (const olderRequest of queueResponses.slice(0, -1)) {
        olderRequest.resolve(queueSnapshot(1, 1));
      }
      await Promise.all(
        queueResponses.slice(0, -1).map((request) => request.promise),
      );
    });

    expect(useQueueStore.getState().currentIndex).toBe(2);
  });

  it("initializes independent windows and deduplicates matching state/progress events", async () => {
    renderHook(() => usePlayerSync());
    renderHook(() => usePlayerSync());
    await waitFor(() => {
      expect(ipc.getPlaybackState).toHaveBeenCalledTimes(2);
      expect(ipc.playbackStateListeners).toHaveLength(2);
      expect(ipc.playbackProgressListeners).toHaveLength(2);
      expect(usePlaybackProgressStore.getState().sequence).toBe(1);
    });

    let progressNotifications = 0;
    const unsubscribe = usePlaybackProgressStore.subscribe(
      () => progressNotifications++,
    );
    const current = {
      ...playbackSnapshot(2, 0.5),
      progress_generation: 2,
      progress_sequence: 2,
    };
    const matchingProgress = {
      position_secs: current.position_secs,
      duration_secs: current.duration_secs,
      generation: current.progress_generation,
      sequence: current.progress_sequence,
    };

    act(() => {
      emit(ipc.playbackStateListeners, current);
      emit(ipc.playbackProgressListeners, matchingProgress);
    });

    expect(progressNotifications).toBe(1);
    expect(usePlaybackProgressStore.getState()).toMatchObject({
      positionSecs: 2,
      generation: 2,
      sequence: 2,
    });
    unsubscribe();
  });

  it("keeps a stop reset when a delayed progress tick from the prior track arrives", async () => {
    renderHook(() => usePlayerSync());
    await waitFor(() => {
      expect(ipc.getPlaybackState).toHaveBeenCalledTimes(1);
      expect(usePlaybackProgressStore.getState().sequence).toBe(1);
    });

    const stopped = {
      ...playbackSnapshot(1, 0.5),
      is_playing: false,
      position_secs: 0,
      duration_secs: 0,
      progress_generation: 2,
      progress_sequence: 1,
    };
    act(() => {
      emit(ipc.playbackStateListeners, stopped);
      emit(ipc.playbackProgressListeners, {
        position_secs: 180,
        duration_secs: 180,
        generation: 1,
        sequence: 99,
      });
    });

    expect(usePlaybackProgressStore.getState()).toMatchObject({
      positionSecs: 0,
      durationSecs: 0,
      generation: 2,
      sequence: 1,
    });
  });

  it("drops queued prior-track controls when a newer generation arrives before RAF", async () => {
    renderHook(() => usePlayerSync());
    await waitFor(() => {
      expect(ipc.getPlaybackState).toHaveBeenCalledTimes(1);
      expect(usePlayerStore.getState().volume).toBe(0.5);
    });

    const staleControls = {
      ...playbackSnapshot(2, 0.2),
      progress_generation: 1,
      progress_sequence: 2,
    };
    act(() => emit(ipc.playbackStateListeners, staleControls));
    expect(rafCallbacks).toHaveLength(1);

    act(() =>
      emit(ipc.playbackProgressListeners, {
        position_secs: 0,
        duration_secs: 240,
        generation: 2,
        sequence: 1,
      }),
    );
    act(() => rafCallbacks.shift()?.(0));

    expect(usePlayerStore.getState().volume).toBe(0.5);
    expect(usePlaybackProgressStore.getState()).toMatchObject({
      generation: 2,
      sequence: 1,
      positionSecs: 0,
    });
  });

  it("applies reordered same-generation track controls without rolling progress back", async () => {
    renderHook(() => usePlayerSync());
    await waitFor(() =>
      expect(usePlaybackProgressStore.getState().sequence).toBe(1),
    );

    act(() =>
      emit(ipc.playbackProgressListeners, {
        position_secs: 11,
        duration_secs: 180,
        generation: 2,
        sequence: 11,
      }),
    );
    act(() =>
      emit(ipc.playbackStateListeners, {
        ...playbackSnapshot(10, 0.4),
        is_playing: true,
        current_track: playbackTrack("reordered-track"),
        progress_generation: 2,
        progress_sequence: 10,
      }),
    );

    expect(rafCallbacks).toHaveLength(1);
    act(() => rafCallbacks.shift()?.(0));

    expect(usePlayerStore.getState()).toMatchObject({
      isPlaying: true,
      currentTrack: { id: "reordered-track" },
      volume: 0.4,
    });
    expect(usePlaybackProgressStore.getState()).toMatchObject({
      generation: 2,
      sequence: 11,
      positionSecs: 11,
    });
  });

  it("keeps a track from the initial pull when same-generation progress arrives first", async () => {
    const playback = deferred<PlaybackState>();
    const queue = deferred<QueuePayload>();
    ipc.getPlaybackState.mockReturnValue(playback.promise);
    ipc.getQueue.mockReturnValue(queue.promise);

    renderHook(() => usePlayerSync());
    await waitFor(() => expect(ipc.getQueue).toHaveBeenCalledTimes(1));
    act(() =>
      emit(ipc.playbackProgressListeners, {
        position_secs: 11,
        duration_secs: 180,
        generation: 2,
        sequence: 11,
      }),
    );

    const initial = {
      ...playbackSnapshot(10, 0.4),
      is_playing: true,
      current_track: playbackTrack("initial-track"),
      progress_generation: 2,
      progress_sequence: 10,
    };
    await act(async () => {
      playback.resolve(initial);
      queue.resolve(queueSnapshot(0, 0));
      await Promise.all([playback.promise, queue.promise]);
    });

    expect(usePlayerStore.getState()).toMatchObject({
      isPlaying: true,
      currentTrack: { id: "initial-track" },
      volume: 0.4,
    });
    expect(usePlaybackProgressStore.getState()).toMatchObject({
      generation: 2,
      sequence: 11,
      positionSecs: 11,
    });
  });

  it("drops a queued same-track event when a newer initial pull applies before RAF", async () => {
    renderHook(() => usePlayerSync());
    await waitFor(() => {
      expect(ipc.getPlaybackState).toHaveBeenCalledTimes(1);
      expect(usePlayerStore.getState().volume).toBe(0.5);
    });

    const oldEvent = {
      ...playbackSnapshot(2, 0.2),
      is_playing: true,
      current_track: playbackTrack("same-track"),
      progress_generation: 2,
      progress_sequence: 2,
    };
    act(() => emit(ipc.playbackStateListeners, oldEvent));
    expect(rafCallbacks).toHaveLength(1);

    const refreshed = deferred<PlaybackState>();
    ipc.getPlaybackState.mockReturnValueOnce(refreshed.promise);
    act(() => window.dispatchEvent(new Event("focus")));
    await waitFor(() => expect(ipc.getPlaybackState).toHaveBeenCalledTimes(2));

    const newerInitial = {
      ...playbackSnapshot(3, 0.8),
      is_playing: true,
      current_track: playbackTrack("same-track"),
      progress_generation: 2,
      progress_sequence: 3,
    };
    await act(async () => {
      refreshed.resolve(newerInitial);
      await refreshed.promise;
    });

    expect(usePlayerStore.getState()).toMatchObject({
      isPlaying: true,
      currentTrack: { id: "same-track" },
      volume: 0.8,
    });

    // A cancelled browser callback may still be invoked by a queued frame/test
    // harness; ordering must also make its pending snapshot unavailable.
    act(() => rafCallbacks.shift()?.(0));
    expect(usePlayerStore.getState().volume).toBe(0.8);
  });

  it("skips hidden-window refreshes and rejects a stale snapshot on resume", async () => {
    renderHook(() => usePlayerSync());
    await waitFor(() => {
      expect(ipc.getPlaybackState).toHaveBeenCalledTimes(1);
      expect(usePlaybackProgressStore.getState().sequence).toBe(1);
    });

    const paused = {
      ...playbackSnapshot(2, 0.7),
      is_playing: false,
      current_track: playbackTrack("paused-track"),
      progress_generation: 2,
      progress_sequence: 2,
    };
    act(() => emit(ipc.playbackStateListeners, paused));
    act(() => rafCallbacks.shift()?.(0));
    expect(usePlayerStore.getState()).toMatchObject({
      isPlaying: false,
      currentTrack: { id: "paused-track" },
      volume: 0.7,
    });

    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      value: "hidden",
    });
    act(() => document.dispatchEvent(new Event("visibilitychange")));
    expect(ipc.getPlaybackState).toHaveBeenCalledTimes(1);

    const staleResume = {
      ...playbackSnapshot(1, 0.3),
      is_playing: true,
      progress_generation: 2,
      progress_sequence: 1,
    };
    const stalePull = deferred<PlaybackState>();
    ipc.getPlaybackState.mockReturnValueOnce(stalePull.promise);
    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      value: "visible",
    });
    act(() => document.dispatchEvent(new Event("visibilitychange")));
    await waitFor(() => expect(ipc.getPlaybackState).toHaveBeenCalledTimes(2));
    await act(async () => {
      stalePull.resolve(staleResume);
      await stalePull.promise;
    });

    expect(usePlayerStore.getState()).toMatchObject({
      isPlaying: false,
      currentTrack: { id: "paused-track" },
      volume: 0.7,
    });
  });

  it("rehydrates settings updated through the shared storage key in another window", async () => {
    localStorage.removeItem(SETTINGS_STORAGE_KEY);
    useSettingsStore.setState({ exponentialVolume: false });
    const { unmount } = renderHook(() => usePlayerSync());
    await waitFor(() =>
      expect(usePlaybackProgressStore.getState().sequence).toBe(1),
    );

    const stored = JSON.stringify({
      state: {
        closeToTray: true,
        miniPlayerAlwaysOnTop: true,
        gpuAcceleration: true,
        exponentialVolume: true,
        soundCheckEnabled: false,
        soundCheckTargetLufs: -16,
        discordRpcEnabled: false,
        discordRpcQualityEnabled: false,
        showTitlebarEq: true,
        showTitlebarName: true,
        reduceVisualEffects: false,
        rendererSuspensionEnabled: false,
        eqEnabled: false,
        eqMode: "graphic",
        eqPreamp: 0,
        eqGains: Array(10).fill(0),
        eqPresets: [],
        peqBands: [],
        peqPresets: [],
        selectedPeqPresetName: "",
        selectedMeasurements: [],
        selectedTargets: [],
        autoEqConfig: "standard",
        autoEqSmooth: "none",
        autoEqSteps: 3000,
        autoEqFilterCount: 10,
      },
      version: 1,
    });
    localStorage.setItem(SETTINGS_STORAGE_KEY, stored);

    act(() => {
      window.dispatchEvent(
        new StorageEvent("storage", {
          key: SETTINGS_STORAGE_KEY,
          newValue: stored,
        }),
      );
    });

    await waitFor(() =>
      expect(useSettingsStore.getState().exponentialVolume).toBe(true),
    );

    unmount();
    localStorage.removeItem(SETTINGS_STORAGE_KEY);
  });
});
