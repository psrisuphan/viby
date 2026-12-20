// @vitest-environment jsdom
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Track, TrackEqOverride } from "../../shared/types";

const mocks = vi.hoisted(() => ({
  clear: vi.fn(),
  delete: vi.fn(),
  get: vi.fn(),
  preview: vi.fn(),
  save: vi.fn(),
}));

vi.mock("../../infrastructure/ipc/tauri", () => ({
  clearTrackEqOverride: mocks.clear,
  deleteTrackEqOverride: mocks.delete,
  getTrackEqOverride: mocks.get,
  previewTrackEqOverride: mocks.preview,
  saveTrackEqOverride: mocks.save,
}));

vi.mock("../../shared/hooks/useArtwork", () => ({
  useArtwork: () => ({ artworkUrl: null }),
}));

import { useToastStore } from "../../shared/state/toastStore";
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

function savedOverride(enabled: boolean): TrackEqOverride {
  return {
    track_id: track.id,
    enabled,
    preamp_db: 2.5,
    gains: [1, 0, 0, 0, 0, 0, 0, 0, 0, -1],
    updated_at: "2024-01-01T00:00:00Z",
  };
}

function clickLastCancel() {
  const cancelButtons = screen.getAllByRole("button", { name: "Cancel" });
  const cancelButton = cancelButtons[cancelButtons.length - 1];
  if (!cancelButton) throw new Error("expected Cancel button");
  fireEvent.click(cancelButton);
}

function setEqInput(selector: string, value: string) {
  const input = document.querySelector<HTMLInputElement>(selector);
  if (!input) throw new Error(`expected EQ input ${selector}`);
  fireEvent.change(input, { target: { value } });
  fireEvent.blur(input);
}

beforeEach(() => {
  mocks.clear.mockReset().mockResolvedValue(undefined);
  mocks.delete.mockReset().mockResolvedValue(undefined);
  mocks.get.mockReset();
  mocks.preview.mockReset().mockResolvedValue(undefined);
  mocks.save.mockReset();
  vi.spyOn(console, "error").mockImplementation(() => {});
  useToastStore.setState({ toasts: [] });
  usePlayerStore.setState({
    currentTrack: track,
    isPlaying: false,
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
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("PlayerBar track EQ restore after failed load", () => {
  it("restores the saved override into hook state, button state, and a reopened modal on Cancel", async () => {
    const saved = savedOverride(false);
    mocks.get
      .mockRejectedValueOnce(new Error("database unavailable"))
      .mockResolvedValueOnce(saved);

    render(<PlayerBar />);
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(1));

    fireEvent.click(screen.getByRole("button", { name: "Track EQ" }));
    await screen.findByText("Couldn't load track EQ");

    fireEvent.click(
      screen.getByRole("checkbox", { name: "Override global EQ" }),
    );
    await waitFor(() =>
      expect(mocks.preview).toHaveBeenCalledWith(
        track.id,
        true,
        expect.any(Number),
        expect.any(Array),
      ),
    );
    mocks.preview.mockClear();

    clickLastCancel();

    await waitFor(() =>
      expect(mocks.preview).toHaveBeenCalledWith(
        track.id,
        false,
        saved.preamp_db,
        saved.gains,
      ),
    );
    const activeButton = await screen.findByRole("button", {
      name: "Track EQ override active",
    });
    expect(activeButton.className).toContain("active");

    fireEvent.click(activeButton);
    await screen.findByText("Track EQ disabled");
    expect(screen.queryByText("Couldn't load track EQ")).toBeNull();
    expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();
    expect(mocks.get).toHaveBeenCalledTimes(2);
  });

  it("marks the hook loaded with null after Cancel restore confirms no override", async () => {
    mocks.get
      .mockRejectedValueOnce(new Error("database unavailable"))
      .mockResolvedValueOnce(null);

    render(<PlayerBar />);
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(1));

    fireEvent.click(screen.getByRole("button", { name: "Track EQ" }));
    await screen.findByText("Couldn't load track EQ");

    fireEvent.click(
      screen.getByRole("checkbox", { name: "Override global EQ" }),
    );
    await waitFor(() => expect(mocks.preview).toHaveBeenCalled());
    mocks.preview.mockClear();

    clickLastCancel();

    await waitFor(() => expect(mocks.clear).toHaveBeenCalledWith(track.id));
    expect(mocks.preview).not.toHaveBeenCalled();
    expect(mocks.get).toHaveBeenCalledTimes(2);

    fireEvent.click(screen.getByRole("button", { name: "Track EQ" }));
    await screen.findByText("Global EQ disabled");
    expect(screen.queryByText("Couldn't load track EQ")).toBeNull();
    expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();
  });

  it("Delivers restored props when Track EQ is reopened before a Cancel restore resolves", async () => {
    const saved = savedOverride(true);
    let resolveRestore!: (value: TrackEqOverride | null) => void;
    const restorePromise = new Promise<TrackEqOverride | null>((resolve) => {
      resolveRestore = resolve;
    });
    mocks.get
      .mockRejectedValueOnce(new Error("database unavailable"))
      .mockReturnValueOnce(restorePromise);

    render(<PlayerBar />);
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(1));

    fireEvent.click(screen.getByRole("button", { name: "Track EQ" }));
    await screen.findByText("Couldn't load track EQ");

    fireEvent.click(
      screen.getByRole("checkbox", { name: "Override global EQ" }),
    );
    await waitFor(() => expect(mocks.preview).toHaveBeenCalled());

    clickLastCancel();
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(2));
    mocks.preview.mockClear();

    // Reopen while the Cancel restore is still in flight. The modal mounts from
    // the stale failed state, then must remount with the restored override.
    fireEvent.click(screen.getByRole("button", { name: "Track EQ" }));
    await screen.findByText("Couldn't load track EQ");

    resolveRestore(saved);

    await waitFor(() =>
      expect(mocks.preview).toHaveBeenCalledWith(
        track.id,
        true,
        saved.preamp_db,
        saved.gains,
      ),
    );
    await waitFor(() =>
      expect(
        (
          screen.getByRole("checkbox", {
            name: "Override global EQ",
          }) as HTMLInputElement
        ).checked,
      ).toBe(true),
    );
    expect(screen.getByText("Overriding global EQ")).toBeTruthy();
    expect(mocks.preview).not.toHaveBeenCalledWith(
      track.id,
      false,
      saved.preamp_db,
      saved.gains,
    );
  });

  it("preserves edits made after reopening while a Cancel restore is pending", async () => {
    const saved = savedOverride(true);
    let resolveRestore!: (value: TrackEqOverride | null) => void;
    const restorePromise = new Promise<TrackEqOverride | null>((resolve) => {
      resolveRestore = resolve;
    });
    mocks.get
      .mockRejectedValueOnce(new Error("database unavailable"))
      .mockReturnValueOnce(restorePromise);

    render(<PlayerBar />);
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(1));

    fireEvent.click(screen.getByRole("button", { name: "Track EQ" }));
    await screen.findByText("Couldn't load track EQ");

    fireEvent.click(
      screen.getByRole("checkbox", { name: "Override global EQ" }),
    );
    await waitFor(() => expect(mocks.preview).toHaveBeenCalled());

    clickLastCancel();
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(2));

    // Reopen while the restore is pending and edit before it resolves.
    fireEvent.click(screen.getByRole("button", { name: "Track EQ" }));
    await screen.findByText("Couldn't load track EQ");
    fireEvent.click(
      screen.getByRole("checkbox", { name: "Override global EQ" }),
    );
    setEqInput(".eq-num--accent", "7");
    setEqInput(".eq-num:not(.eq-num--accent)", "5");
    const editedGains = [5, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    await waitFor(() => {
      expect(
        document.querySelector<HTMLInputElement>(".eq-num--accent")?.value,
      ).toBe("7");
      expect(
        document.querySelector<HTMLInputElement>(".eq-num:not(.eq-num--accent)")
          ?.value,
      ).toBe("5");
    });
    mocks.preview.mockClear();

    resolveRestore(saved);

    await screen.findByText("Overriding global EQ");
    expect(
      (
        screen.getByRole("checkbox", {
          name: "Override global EQ",
        }) as HTMLInputElement
      ).checked,
    ).toBe(true);
    expect(
      document.querySelector<HTMLInputElement>(".eq-num--accent")?.value,
    ).toBe("7");
    expect(
      document.querySelector<HTMLInputElement>(".eq-num:not(.eq-num--accent)")
        ?.value,
    ).toBe("5");
    await waitFor(() =>
      expect(mocks.preview).toHaveBeenCalledWith(
        track.id,
        true,
        7,
        editedGains,
      ),
    );
    expect(mocks.preview).not.toHaveBeenCalledWith(
      track.id,
      saved.enabled,
      saved.preamp_db,
      saved.gains,
    );
  });

  it("preserves edits made while a Cancel restore preview is pending", async () => {
    const saved = savedOverride(true);
    let resolveRestore!: (value: TrackEqOverride | null) => void;
    const restorePromise = new Promise<TrackEqOverride | null>((resolve) => {
      resolveRestore = resolve;
    });
    let resolvePreview!: () => void;
    const previewGate = new Promise<void>((resolve) => {
      resolvePreview = resolve;
    });
    let holdSavedPreview = false;
    mocks.preview.mockImplementation((_id, _enabled, preamp, gains) => {
      if (
        holdSavedPreview &&
        preamp === saved.preamp_db &&
        gains === saved.gains
      ) {
        return previewGate;
      }
      return Promise.resolve();
    });
    mocks.get
      .mockRejectedValueOnce(new Error("database unavailable"))
      .mockReturnValueOnce(restorePromise);

    render(<PlayerBar />);
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(1));

    fireEvent.click(screen.getByRole("button", { name: "Track EQ" }));
    await screen.findByText("Couldn't load track EQ");

    fireEvent.click(
      screen.getByRole("checkbox", { name: "Override global EQ" }),
    );
    await waitFor(() => expect(mocks.preview).toHaveBeenCalled());

    clickLastCancel();
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(2));

    // Reopen while the restore is pending, then let it start previewing the
    // saved profile before editing the reopened modal.
    fireEvent.click(screen.getByRole("button", { name: "Track EQ" }));
    await screen.findByText("Couldn't load track EQ");

    holdSavedPreview = true;
    mocks.preview.mockClear();
    await act(async () => {
      resolveRestore(saved);
      await Promise.resolve();
    });
    await waitFor(() =>
      expect(mocks.preview).toHaveBeenCalledWith(
        track.id,
        saved.enabled,
        saved.preamp_db,
        saved.gains,
      ),
    );
    mocks.preview.mockClear();

    fireEvent.click(
      screen.getByRole("checkbox", { name: "Override global EQ" }),
    );
    setEqInput(".eq-num--accent", "7");
    setEqInput(".eq-num:not(.eq-num--accent)", "5");
    const editedGains = [5, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    await waitFor(() => {
      expect(
        document.querySelector<HTMLInputElement>(".eq-num--accent")?.value,
      ).toBe("7");
      expect(
        document.querySelector<HTMLInputElement>(".eq-num:not(.eq-num--accent)")
          ?.value,
      ).toBe("5");
    });

    await act(async () => {
      resolvePreview();
      await Promise.resolve();
    });

    await waitFor(() =>
      expect(mocks.preview).toHaveBeenCalledWith(
        track.id,
        true,
        7,
        editedGains,
      ),
    );
    expect(
      (
        screen.getByRole("checkbox", {
          name: "Override global EQ",
        }) as HTMLInputElement
      ).checked,
    ).toBe(true);
    expect(
      document.querySelector<HTMLInputElement>(".eq-num--accent")?.value,
    ).toBe("7");
    expect(
      document.querySelector<HTMLInputElement>(".eq-num:not(.eq-num--accent)")
        ?.value,
    ).toBe("5");
    expect(mocks.preview).not.toHaveBeenCalledWith(
      track.id,
      saved.enabled,
      saved.preamp_db,
      saved.gains,
    );
  });

  it("ignores a pending Cancel restore for a previous track after switching tracks", async () => {
    const savedA = savedOverride(true);
    let resolveRestoreA!: (value: TrackEqOverride | null) => void;
    const restorePromiseA = new Promise<TrackEqOverride | null>((resolve) => {
      resolveRestoreA = resolve;
    });
    const trackB: Track = {
      ...track,
      id: "track-2",
      title: "Track Two",
      file_path: "/music/track-2.mp3",
    };
    mocks.get
      .mockRejectedValueOnce(new Error("database unavailable"))
      .mockReturnValueOnce(restorePromiseA)
      .mockResolvedValueOnce(null);

    render(<PlayerBar />);
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(1));

    fireEvent.click(screen.getByRole("button", { name: "Track EQ" }));
    await screen.findByText("Couldn't load track EQ");
    fireEvent.click(
      screen.getByRole("checkbox", { name: "Override global EQ" }),
    );
    await waitFor(() => expect(mocks.preview).toHaveBeenCalled());

    clickLastCancel();
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(2));

    await act(async () => {
      usePlayerStore.setState({ currentTrack: trackB });
    });
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(3));

    // Open and edit track B while track A's restore is still pending.
    fireEvent.click(screen.getByRole("button", { name: "Track EQ" }));
    await screen.findByText("Global EQ disabled");
    fireEvent.click(
      screen.getByRole("checkbox", { name: "Override global EQ" }),
    );
    setEqInput(".eq-num--accent", "6");
    setEqInput(".eq-num:not(.eq-num--accent)", "3");
    const editedGains = [3, 0, 0, 0, 0, 0, 0, 0, 0, 0];

    await act(async () => {
      resolveRestoreA(savedA);
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    await waitFor(() =>
      expect(mocks.preview).toHaveBeenCalledWith(
        trackB.id,
        true,
        6,
        editedGains,
      ),
    );
    mocks.preview.mockClear();
    mocks.clear.mockClear();

    // B's hook and modal state must not have been replaced by A's override.
    expect(
      screen.queryByRole("button", { name: "Track EQ override active" }),
    ).toBeNull();
    expect(
      (
        screen.getByRole("checkbox", {
          name: "Override global EQ",
        }) as HTMLInputElement
      ).checked,
    ).toBe(true);
    expect(
      document.querySelector<HTMLInputElement>(".eq-num--accent")?.value,
    ).toBe("6");
    expect(
      document.querySelector<HTMLInputElement>(".eq-num:not(.eq-num--accent)")
        ?.value,
    ).toBe("3");

    clickLastCancel();
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(mocks.clear).toHaveBeenCalledWith(trackB.id);
    expect(mocks.preview).not.toHaveBeenCalledWith(
      trackB.id,
      savedA.enabled,
      savedA.preamp_db,
      savedA.gains,
    );
    expect(mocks.preview).not.toHaveBeenCalled();
  });

  it("preserves edits made after reopening while a Retry fetch is pending", async () => {
    const saved = savedOverride(true);
    let resolveRetry!: (value: TrackEqOverride | null) => void;
    const retryPromise = new Promise<TrackEqOverride | null>((resolve) => {
      resolveRetry = resolve;
    });
    mocks.get
      .mockRejectedValueOnce(new Error("database unavailable"))
      .mockReturnValueOnce(retryPromise);

    render(<PlayerBar />);
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(1));

    fireEvent.click(screen.getByRole("button", { name: "Track EQ" }));
    await screen.findByText("Couldn't load track EQ");

    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await screen.findByText("Loading track EQ…");

    clickLastCancel();
    fireEvent.click(screen.getByRole("button", { name: "Track EQ" }));
    await screen.findByText("Loading track EQ…");

    fireEvent.click(
      screen.getByRole("checkbox", { name: "Override global EQ" }),
    );
    setEqInput(".eq-num--accent", "7");
    setEqInput(".eq-num:not(.eq-num--accent)", "5");
    const editedGains = [5, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    await waitFor(() =>
      expect(mocks.preview).toHaveBeenCalledWith(
        track.id,
        true,
        7,
        editedGains,
      ),
    );
    mocks.preview.mockClear();

    resolveRetry(saved);

    await screen.findByText("Overriding global EQ");
    expect(
      (
        screen.getByRole("checkbox", {
          name: "Override global EQ",
        }) as HTMLInputElement
      ).checked,
    ).toBe(true);
    expect(
      document.querySelector<HTMLInputElement>(".eq-num--accent")?.value,
    ).toBe("7");
    await waitFor(() =>
      expect(mocks.preview).toHaveBeenCalledWith(
        track.id,
        true,
        7,
        editedGains,
      ),
    );
    expect(mocks.preview).not.toHaveBeenCalledWith(
      track.id,
      saved.enabled,
      saved.preamp_db,
      saved.gains,
    );
  });

  it("skips a queued loaded-override Cancel restore after switching tracks", async () => {
    const saved = savedOverride(true);
    const trackB: Track = {
      ...track,
      id: "track-2",
      title: "Track Two",
      file_path: "/music/track-2.mp3",
    };
    let resolveInitialPreview!: () => void;
    const initialPreview = new Promise<void>((resolve) => {
      resolveInitialPreview = resolve;
    });
    mocks.get.mockResolvedValueOnce(saved).mockResolvedValueOnce(null);
    mocks.preview.mockReset().mockReturnValueOnce(initialPreview);

    render(<PlayerBar />);
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(1));

    fireEvent.click(
      await screen.findByRole("button", { name: "Track EQ override active" }),
    );
    await screen.findByText("Overriding global EQ");
    await waitFor(() => expect(mocks.preview).toHaveBeenCalledTimes(1));

    clickLastCancel();
    await act(async () => {
      usePlayerStore.setState({ currentTrack: trackB });
    });
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(2));

    await act(async () => {
      resolveInitialPreview();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    expect(mocks.preview).toHaveBeenCalledTimes(1);
    expect(mocks.preview).not.toHaveBeenCalledWith(
      trackB.id,
      saved.enabled,
      saved.preamp_db,
      saved.gains,
    );
    expect(
      useToastStore.getState().toasts.filter((toast) => toast.type === "error"),
    ).toEqual([]);
  });

  it("suppresses a loaded-override Cancel restore failure after switching tracks", async () => {
    const saved = savedOverride(true);
    const trackB: Track = {
      ...track,
      id: "track-2",
      title: "Track Two",
      file_path: "/music/track-2.mp3",
    };
    let rejectRestore!: (error: Error) => void;
    const restorePromise = new Promise<void>((_resolve, reject) => {
      rejectRestore = reject;
    });
    mocks.get.mockResolvedValueOnce(saved).mockResolvedValueOnce(null);

    render(<PlayerBar />);
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(1));

    fireEvent.click(
      await screen.findByRole("button", { name: "Track EQ override active" }),
    );
    await screen.findByText("Overriding global EQ");
    await waitFor(() =>
      expect(mocks.preview).toHaveBeenCalledWith(
        track.id,
        saved.enabled,
        saved.preamp_db,
        saved.gains,
      ),
    );

    mocks.preview.mockReset().mockReturnValueOnce(restorePromise);
    clickLastCancel();
    await waitFor(() =>
      expect(mocks.preview).toHaveBeenCalledWith(
        track.id,
        saved.enabled,
        saved.preamp_db,
        saved.gains,
      ),
    );

    await act(async () => {
      usePlayerStore.setState({ currentTrack: trackB });
    });
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(2));

    await act(async () => {
      rejectRestore(new Error("Track EQ target is no longer active."));
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    expect(
      useToastStore.getState().toasts.filter((toast) => toast.type === "error"),
    ).toEqual([]);
  });

  it("does not refetch or touch runtime when Cancel follows no edit after a failed load", async () => {
    mocks.get.mockRejectedValueOnce(new Error("database unavailable"));

    render(<PlayerBar />);
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(1));

    fireEvent.click(screen.getByRole("button", { name: "Track EQ" }));
    await screen.findByText("Couldn't load track EQ");

    clickLastCancel();

    await waitFor(() =>
      expect(screen.queryByText("Couldn't load track EQ")).toBeNull(),
    );
    expect(mocks.get).toHaveBeenCalledTimes(1);
    expect(mocks.preview).not.toHaveBeenCalled();
    expect(mocks.clear).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Track EQ" }));
    await screen.findByText("Couldn't load track EQ");
    expect(screen.getByRole("button", { name: "Retry" })).toBeTruthy();
    expect(mocks.get).toHaveBeenCalledTimes(1);
  });
});
