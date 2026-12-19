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
  getDiagnosticsSnapshot: vi.fn(),
  invalidateArtwork: vi.fn(),
  setDiagnosticsEnabled: vi.fn(),
  setVolume: vi.fn(),
}));

vi.mock("../../infrastructure/ipc/tauri", async (importOriginal) => {
  const actual =
    await importOriginal<typeof import("../../infrastructure/ipc/tauri")>();
  return {
    ...actual,
    clearPlayHistory: mocks.clearPlayHistory,
    getDiagnosticsSnapshot: mocks.getDiagnosticsSnapshot,
    setDiagnosticsEnabled: mocks.setDiagnosticsEnabled,
    setVolume: mocks.setVolume,
  };
});

vi.mock("../../shared/hooks/useArtwork", () => ({
  getArtworkCacheSize: mocks.getArtworkCacheSize,
  invalidateArtwork: mocks.invalidateArtwork,
  useArtwork: () => ({ artworkUrl: null, isLoading: false }),
}));

import { useToastStore } from "../../shared/state/toastStore";
import SettingsModal from "./SettingsModal";
import { useSettingsStore } from "./settingsStore";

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
  mocks.getDiagnosticsSnapshot.mockReset().mockResolvedValue({
    enabled: true,
    events: [
      {
        timestamp_secs: 1,
        kind: "scan_completed",
        duration_ms: 5,
        count: 2,
      },
    ],
    peak_rss_bytes: null,
  });
  mocks.invalidateArtwork.mockReset();
  mocks.setDiagnosticsEnabled.mockReset().mockResolvedValue(undefined);
  mocks.setVolume.mockReset().mockResolvedValue(undefined);
  useSettingsStore.setState({ diagnosticsEnabled: false });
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
              toast.message.includes("Couldn't clear the caches"),
          ),
      ).toBe(true),
    );
    expect(
      useToastStore
        .getState()
        .toasts.some((toast) => toast.message === "All caches cleared"),
    ).toBe(false);
    expect(screen.getByText(/2 cached entries/i)).toBeTruthy();
  });
});

describe("SettingsModal diagnostics", () => {
  it("wires the opt-in switch to the settings store setter", async () => {
    // The store's backend write is covered by settingsStore.test; here we
    // only prove the switch calls the setter (the partial tauri mock in
    // this file cannot rebind the store's backend import due to the
    // tauri <-> settingsStore circular import).
    const originalSetter = useSettingsStore.getState().setDiagnosticsEnabled;
    const onToggle = vi.fn().mockResolvedValue(true);
    useSettingsStore.setState({ setDiagnosticsEnabled: onToggle });
    try {
      render(<SettingsModal isOpen initialTab="advanced" onClose={vi.fn()} />);

      const toggle = screen.getByLabelText("Share diagnostics with support");
      expect((toggle as HTMLInputElement).checked).toBe(false);
      fireEvent.click(toggle);

      await waitFor(() => expect(onToggle).toHaveBeenCalledWith(true));
    } finally {
      useSettingsStore.setState({
        setDiagnosticsEnabled: originalSetter,
        diagnosticsEnabled: false,
      });
    }
  });

  it("copies the diagnostics snapshot JSON to the clipboard", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    render(<SettingsModal isOpen initialTab="advanced" onClose={vi.fn()} />);

    fireEvent.click(
      screen.getByRole("button", { name: /Copy diagnostics JSON/i }),
    );

    await waitFor(() => expect(writeText).toHaveBeenCalledTimes(1));
    const copied = JSON.parse(writeText.mock.calls[0][0]) as {
      enabled: boolean;
      events: Array<Record<string, unknown>>;
      peak_rss_bytes: number | null;
    };
    expect(copied.enabled).toBe(true);
    expect(Object.keys(copied).sort()).toEqual([
      "enabled",
      "events",
      "peak_rss_bytes",
    ]);
    expect(Object.keys(copied.events[0]).sort()).toEqual([
      "count",
      "duration_ms",
      "kind",
      "timestamp_secs",
    ]);
    await waitFor(() =>
      expect(
        useToastStore
          .getState()
          .toasts.some(
            (toast) => toast.message === "Diagnostics snapshot copied",
          ),
      ).toBe(true),
    );
  });
});
