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

const mocks = vi.hoisted(() => ({
  clearPlayHistory: vi.fn(),
  clearWaveformCache: vi.fn(),
  configureHistory: vi.fn(),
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
    clearWaveformCache: mocks.clearWaveformCache,
    historyPreferences: async () => [true, false, false],
    configureHistory: mocks.configureHistory,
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

import { useHistoryRevisionStore } from "../../shared/state/historyRevisionStore";
import { useToastStore } from "../../shared/state/toastStore";
import { usePlayerStore } from "../playback/playerStore";
import { HistoryNotice } from "./historyPreferences";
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
  it("clears waveform data independently of play history", async () => {
    render(<SettingsModal isOpen initialTab="storage" onClose={vi.fn()} />);
    fireEvent.click(
      screen.getByRole("button", { name: "Clear waveform cache" }),
    );
    await waitFor(() =>
      expect(mocks.clearWaveformCache).toHaveBeenCalledTimes(1),
    );
    expect(mocks.clearPlayHistory).not.toHaveBeenCalled();
  });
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

describe("SettingsModal volume slider curve", () => {
  it("preserves loudness when switching from Natural to Linear", () => {
    useSettingsStore.setState({ exponentialVolume: true });
    usePlayerStore.setState({
      volume: 0.5,
      isMuted: false,
      previousVolume: 0.5,
    });
    render(<SettingsModal isOpen initialTab="general" onClose={vi.fn()} />);

    fireEvent.click(screen.getByRole("button", { name: "Linear" }));

    // Natural 50% display is a 0.125 backend amplitude; under Linear the
    // same amplitude is sent as a 0.125 display volume, so the backend
    // receives 0.125 again and loudness does not jump.
    expect(mocks.setVolume).toHaveBeenCalledWith(0.125, { immediate: true });
    expect(useSettingsStore.getState().exponentialVolume).toBe(false);
    expect(usePlayerStore.getState().volume).toBe(0.125);
    expect(usePlayerStore.getState().previousVolume).toBe(0.125);
  });

  it("preserves loudness when switching from Linear to Natural", () => {
    useSettingsStore.setState({ exponentialVolume: false });
    usePlayerStore.setState({
      volume: 0.125,
      isMuted: false,
      previousVolume: 0.125,
    });
    render(<SettingsModal isOpen initialTab="general" onClose={vi.fn()} />);

    fireEvent.click(screen.getByRole("button", { name: "Natural" }));

    // Linear 0.125 is a 0.125 backend amplitude, shown as 0.5 on Natural;
    // converting that display volume back under Natural yields 0.125.
    expect(mocks.setVolume).toHaveBeenCalledTimes(1);
    const sentDisplayVolume = mocks.setVolume.mock.calls[0]?.[0] as number;
    expect(sentDisplayVolume).toBeCloseTo(0.5);
    expect(useSettingsStore.getState().exponentialVolume).toBe(true);
    expect(usePlayerStore.getState().volume).toBeCloseTo(0.5);
    expect(usePlayerStore.getState().previousVolume).toBeCloseTo(0.5);
  });

  it("stays muted and converts previousVolume when switching curves while muted", () => {
    useSettingsStore.setState({ exponentialVolume: true });
    usePlayerStore.setState({
      volume: 0,
      isMuted: true,
      previousVolume: 0.8,
    });
    render(<SettingsModal isOpen initialTab="general" onClose={vi.fn()} />);

    fireEvent.click(screen.getByRole("button", { name: "Linear" }));

    expect(mocks.setVolume).toHaveBeenCalledWith(0, { immediate: true });
    expect(useSettingsStore.getState().exponentialVolume).toBe(false);
    const state = usePlayerStore.getState();
    expect(state.volume).toBe(0);
    expect(state.isMuted).toBe(true);
    // Natural previous display 0.8 (backend 0.512) is shown as 0.512 on
    // Linear, so unmuting restores the same loudness.
    expect(state.previousVolume).toBeCloseTo(0.512);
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

      const toggle = screen.getByLabelText("Record diagnostics");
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

  it("only enables the export buttons while diagnostics are recorded", () => {
    render(<SettingsModal isOpen initialTab="advanced" onClose={vi.fn()} />);
    const exportButtons = () =>
      screen.getAllByRole("button", {
        name: /diagnostics JSON/i,
      }) as HTMLButtonElement[];
    const hint = () =>
      document.getElementById(
        exportButtons()[0].getAttribute("aria-describedby") ?? "",
      )?.textContent;

    expect(exportButtons().map((button) => button.disabled)).toEqual([
      true,
      true,
    ]);
    expect(hint()).toContain("Turn on Record diagnostics");

    act(() => useSettingsStore.setState({ diagnosticsEnabled: true }));
    expect(exportButtons().map((button) => button.disabled)).toEqual([
      false,
      false,
    ]);
    expect(hint()).toContain("Turning recording off clears it");
  });

  it("copies the diagnostics snapshot JSON to the clipboard", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    useSettingsStore.setState({ diagnosticsEnabled: true });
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

it("shares the one-time choice and Private Session with Storage and preserves settings on failure", async () => {
  const notice = render(<HistoryNotice />);
  fireEvent.click(await screen.findByRole("button", { name: "Turn off" }));
  await waitFor(() =>
    expect(screen.queryByText(/Listening history is on/)).toBeNull(),
  );
  expect(mocks.configureHistory).toHaveBeenCalledWith(false, false);
  notice.unmount();
  render(
    <>
      <HistoryNotice />
      <SettingsModal isOpen initialTab="storage" onClose={vi.fn()} />
    </>,
  );
  expect(screen.queryByText(/Listening history is on/)).toBeNull();
  const recording = screen.getByLabelText<HTMLInputElement>(
    "Record listening history",
  );
  expect(recording.checked).toBe(false);
  mocks.configureHistory.mockRejectedValueOnce(new Error("locked"));
  fireEvent.click(recording);
  await screen.findByText(/previous history settings still apply/);
  expect(recording.checked).toBe(false);
  fireEvent.click(recording);
  await waitFor(() => expect(recording.checked).toBe(true));
  const session = screen.getByLabelText<HTMLInputElement>("Private Session");
  fireEvent.click(session);
  fireEvent.click(
    await screen.findByRole("button", { name: "End session", hidden: true }),
  );
  await waitFor(() => expect(session.checked).toBe(false));
  expect(mocks.configureHistory).toHaveBeenLastCalledWith(true, false);
});
