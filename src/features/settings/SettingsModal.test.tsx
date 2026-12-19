// @vitest-environment jsdom
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  clearPlayHistory: vi.fn(),
  getArtworkCacheSize: vi.fn(),
  invalidateArtwork: vi.fn(),
  setVolume: vi.fn(),
}));

vi.mock("../../infrastructure/ipc/tauri", async (importOriginal) => {
  const actual =
    await importOriginal<typeof import("../../infrastructure/ipc/tauri")>();
  return {
    ...actual,
    clearPlayHistory: mocks.clearPlayHistory,
    setVolume: mocks.setVolume,
  };
});

vi.mock("../../shared/hooks/useArtwork", () => ({
  getArtworkCacheSize: mocks.getArtworkCacheSize,
  invalidateArtwork: mocks.invalidateArtwork,
  useArtwork: () => ({ artworkUrl: null, isLoading: false }),
}));

import { useHistoryRevisionStore } from "../../shared/state/historyRevisionStore";
import { useToastStore } from "../../shared/state/toastStore";
import SettingsModal from "./SettingsModal";

beforeEach(() => {
  vi.spyOn(console, "error").mockImplementation(() => {});
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
  mocks.clearPlayHistory.mockReset().mockResolvedValue(undefined);
  mocks.getArtworkCacheSize.mockReset().mockReturnValue(2);
  mocks.invalidateArtwork.mockReset();
  mocks.setVolume.mockReset().mockResolvedValue(undefined);
  useToastStore.setState({
    toasts: [],
    currentAnnouncement: null,
    pendingAnnouncements: [],
  });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

function artworkClearButton() {
  return screen.getAllByRole("button", { name: /^Clear$/i })[1];
}

describe("SettingsModal storage clears", () => {
  it("reports a failed artwork cache clear without updating cleared state", async () => {
    mocks.invalidateArtwork.mockRejectedValueOnce(new Error("cache locked"));
    render(<SettingsModal isOpen initialTab="storage" onClose={vi.fn()} />);

    expect(screen.getByText(/2 cached entries/i)).toBeTruthy();
    fireEvent.click(artworkClearButton());

    await waitFor(() =>
      expect(mocks.invalidateArtwork).toHaveBeenCalledTimes(1),
    );
    const toasts = useToastStore.getState().toasts;
    expect(
      toasts.some(
        (toast) =>
          toast.type === "error" &&
          toast.message.includes("Couldn't clear the artwork cache"),
      ),
    ).toBe(true);
    expect(
      toasts.some((toast) => toast.message === "Artwork cache cleared"),
    ).toBe(false);
    expect(screen.getByText(/2 cached entries/i)).toBeTruthy();
    expect(screen.queryByText(/Cleared/i)).toBeNull();
  });

  it("updates cleared state after the artwork cache clear succeeds", async () => {
    mocks.invalidateArtwork.mockResolvedValueOnce(undefined);
    render(<SettingsModal isOpen initialTab="storage" onClose={vi.fn()} />);

    fireEvent.click(artworkClearButton());

    await waitFor(() => expect(screen.getByText(/Cleared/i)).toBeTruthy());
    expect(
      useToastStore
        .getState()
        .toasts.some((toast) => toast.message === "Artwork cache cleared"),
    ).toBe(true);
  });

  it("does not report all caches cleared when artwork invalidation fails", async () => {
    const revisionBefore = useHistoryRevisionStore.getState().revision;
    mocks.invalidateArtwork.mockRejectedValueOnce(new Error("cache locked"));
    render(<SettingsModal isOpen initialTab="storage" onClose={vi.fn()} />);

    fireEvent.click(screen.getByRole("button", { name: /^Clear all$/i }));
    const confirmButtons = screen.getAllByRole("button", {
      name: "Clear all",
    });
    const confirmButton = confirmButtons[confirmButtons.length - 1];
    if (!confirmButton) throw new Error("expected Clear all confirmation");
    fireEvent.click(confirmButton);

    await waitFor(() =>
      expect(
        useToastStore
          .getState()
          .toasts.some(
            (toast) =>
              toast.type === "error" &&
              toast.message.includes(
                "Play history cleared, but the artwork cache couldn't be cleared",
              ),
          ),
      ).toBe(true),
    );
    expect(
      useToastStore
        .getState()
        .toasts.some((toast) => toast.message === "All caches cleared"),
    ).toBe(false);
    expect(screen.getByText(/2 cached entries/i)).toBeTruthy();
    // History was cleared before artwork failed, so history views invalidate.
    expect(useHistoryRevisionStore.getState().revision).toBe(
      revisionBefore + 1,
    );
  });

  it("bumps the history revision after clearing play history", async () => {
    const revisionBefore = useHistoryRevisionStore.getState().revision;
    render(<SettingsModal isOpen initialTab="storage" onClose={vi.fn()} />);

    fireEvent.click(screen.getAllByRole("button", { name: /^Clear$/i })[0]);
    fireEvent.click(screen.getByRole("button", { name: "Clear history" }));

    await waitFor(() =>
      expect(mocks.clearPlayHistory).toHaveBeenCalledTimes(1),
    );
    await waitFor(() =>
      expect(useHistoryRevisionStore.getState().revision).toBe(
        revisionBefore + 1,
      ),
    );
    expect(screen.getByText(/Cleared/i)).toBeTruthy();
  });
});
