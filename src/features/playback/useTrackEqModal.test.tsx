// @vitest-environment jsdom
import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Track, TrackEqOverride } from "../../shared/types";

const getOverride = vi.hoisted(() => vi.fn());
vi.mock("../../infrastructure/ipc/tauri", () => ({
  getTrackEqOverride: getOverride,
}));

import { usePlayerStore } from "./playerStore";
import { useTrackEqModal } from "./useTrackEqModal";

function track(id: string): Track {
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

function override(trackId: string, preamp: number): TrackEqOverride {
  return {
    track_id: trackId,
    enabled: true,
    preamp_db: preamp,
    gains: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    updated_at: "2024-01-01T00:00:00Z",
  };
}

beforeEach(() => {
  getOverride.mockReset();
  usePlayerStore.setState({ currentTrack: track("track-a") });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("useTrackEqModal", () => {
  it("loads the override and ignores stale callbacks after the current track changes", async () => {
    getOverride.mockResolvedValue(override("track-a", 1));
    const { result } = renderHook(() => useTrackEqModal("track-a"));
    await act(async () => {
      await Promise.resolve();
    });
    expect(result.current.trackOverride?.preamp_db).toBe(1);

    act(() => result.current.open(new DOMRect(0, 0, 10, 10)));
    expect(result.current.isReady).toBe(true);

    act(() =>
      result.current.onSaved({
        ...override("track-a", 2),
        enabled: false,
      }),
    );
    expect(result.current.trackOverride).toMatchObject({
      preamp_db: 2,
      enabled: false,
    });

    act(() => usePlayerStore.setState({ currentTrack: track("track-b") }));
    act(() => result.current.onSaved(override("track-a", 3)));
    act(() => result.current.onDeleted());
    act(() => result.current.onClose());

    expect(result.current.trackOverride?.preamp_db).toBe(2);
    expect(result.current.isOpen).toBe(true);
  });

  it("ignores a saved override belonging to a different track", async () => {
    getOverride.mockResolvedValue(override("track-a", 1));
    const { result } = renderHook(() => useTrackEqModal("track-a"));
    await act(async () => {
      await Promise.resolve();
    });

    const revision = result.current.loadRevision;
    act(() => result.current.onSaved(override("track-b", 9)));

    expect(result.current.trackOverride?.preamp_db).toBe(1);
    expect(result.current.trackOverride?.track_id).toBe("track-a");
    expect(result.current.loadRevision).toBe(revision);
  });

  it("keeps a failed fetch distinct from a confirmed missing override", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    getOverride.mockRejectedValueOnce(new Error("database unavailable"));
    const { result } = renderHook(() => useTrackEqModal("track-a"));

    await act(async () => {
      await Promise.resolve();
    });

    expect(result.current.overrideLoadState).toBe("failed");
    act(() => result.current.open(new DOMRect(0, 0, 10, 10)));
    expect(result.current.isOpen).toBe(true);
    expect(result.current.isReady).toBe(true);
    expect(result.current.trackOverride).toBeNull();
  });

  it("retries a failed override fetch and applies the loaded profile", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    getOverride
      .mockRejectedValueOnce(new Error("database unavailable"))
      .mockResolvedValueOnce(override("track-a", 4));
    const { result } = renderHook(() => useTrackEqModal("track-a"));

    await act(async () => {
      await Promise.resolve();
    });
    expect(result.current.overrideLoadState).toBe("failed");

    act(() => result.current.retry());
    expect(result.current.overrideLoadState).toBe("loading");
    await act(async () => {
      await Promise.resolve();
    });

    expect(result.current.overrideLoadState).toBe("loaded");
    expect(result.current.trackOverride?.preamp_db).toBe(4);
    expect(getOverride).toHaveBeenCalledTimes(2);
  });

  it("marks a failed fetch loaded when a restore supplies the saved override", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    getOverride.mockRejectedValueOnce(new Error("database unavailable"));
    const { result } = renderHook(() => useTrackEqModal("track-a"));

    await act(async () => {
      await Promise.resolve();
    });
    expect(result.current.overrideLoadState).toBe("failed");

    const restored = override("track-a", 5);
    const revision = result.current.loadRevision;
    act(() => result.current.onSaved(restored));

    expect(result.current.overrideLoadState).toBe("loaded");
    expect(result.current.trackOverride).toEqual(restored);
    expect(result.current.loadRevision).toBe(revision + 1);
    act(() => result.current.open(new DOMRect(0, 0, 10, 10)));
    expect(result.current.isReady).toBe(true);
  });

  it("ignores a stale retry fetch resolved after a save supplies newer state", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    let resolveRetry!: (value: TrackEqOverride) => void;
    const retryPromise = new Promise<TrackEqOverride>((resolve) => {
      resolveRetry = resolve;
    });
    getOverride
      .mockRejectedValueOnce(new Error("database unavailable"))
      .mockReturnValueOnce(retryPromise);
    const { result } = renderHook(() => useTrackEqModal("track-a"));

    await act(async () => {
      await Promise.resolve();
    });
    expect(result.current.overrideLoadState).toBe("failed");

    act(() => result.current.retry());
    expect(result.current.overrideLoadState).toBe("loading");

    const saved = override("track-a", 9);
    act(() => result.current.onSaved(saved));
    const revision = result.current.loadRevision;
    expect(result.current.trackOverride).toEqual(saved);
    expect(result.current.overrideLoadState).toBe("loaded");

    await act(async () => {
      resolveRetry(override("track-a", 1));
      await Promise.resolve();
    });

    expect(result.current.trackOverride).toEqual(saved);
    expect(result.current.overrideLoadState).toBe("loaded");
    expect(result.current.loadRevision).toBe(revision);
  });

  it("ignores a stale retry fetch resolved after a delete clears state", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    let resolveRetry!: (value: TrackEqOverride) => void;
    const retryPromise = new Promise<TrackEqOverride>((resolve) => {
      resolveRetry = resolve;
    });
    getOverride
      .mockRejectedValueOnce(new Error("database unavailable"))
      .mockReturnValueOnce(retryPromise);
    const { result } = renderHook(() => useTrackEqModal("track-a"));

    await act(async () => {
      await Promise.resolve();
    });
    expect(result.current.overrideLoadState).toBe("failed");

    act(() => result.current.retry());
    expect(result.current.overrideLoadState).toBe("loading");

    act(() => result.current.onDeleted());
    const revision = result.current.loadRevision;
    expect(result.current.trackOverride).toBeNull();
    expect(result.current.overrideLoadState).toBe("loaded");

    await act(async () => {
      resolveRetry(override("track-a", 1));
      await Promise.resolve();
    });

    expect(result.current.trackOverride).toBeNull();
    expect(result.current.overrideLoadState).toBe("loaded");
    expect(result.current.loadRevision).toBe(revision);
  });

  it("marks a failed fetch loaded with null when a restore confirms no override", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    getOverride.mockRejectedValueOnce(new Error("database unavailable"));
    const { result } = renderHook(() => useTrackEqModal("track-a"));

    await act(async () => {
      await Promise.resolve();
    });
    expect(result.current.overrideLoadState).toBe("failed");

    const revision = result.current.loadRevision;
    act(() => result.current.onDeleted());

    expect(result.current.overrideLoadState).toBe("loaded");
    expect(result.current.trackOverride).toBeNull();
    expect(result.current.loadRevision).toBe(revision + 1);
    act(() => result.current.open(new DOMRect(0, 0, 10, 10)));
    expect(result.current.isReady).toBe(true);
  });
});
