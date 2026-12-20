// @vitest-environment jsdom

import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  SETTINGS_STORAGE_KEY,
  useSettingsStore,
} from "../../features/settings/settingsStore";
import { useToastStore } from "../../shared/state/toastStore";
import { restoreBackendState } from "./initializeBackend";

const ipc = vi.hoisted(() => ({
  analyzeMissingNormalization: vi.fn(),
  getGpuAcceleration: vi.fn(),
  initializePlaybackPreferences: vi.fn(),
  setBackgroundAppEnabled: vi.fn(),
  setDiagnosticsEnabled: vi.fn(),
  setDiscordRpcEnabled: vi.fn(),
  setDiscordRpcQualityEnabled: vi.fn(),
  setEq: vi.fn(),
  setGpuAcceleration: vi.fn(),
  setPeq: vi.fn(),
  setRendererSuspensionEnabled: vi.fn(),
  setSoundCheckEnabled: vi.fn(),
  setSoundCheckTargetLufs: vi.fn(),
}));

vi.mock("../../infrastructure/ipc/tauri", () => ({
  analyzeMissingNormalization: ipc.analyzeMissingNormalization,
  getGpuAcceleration: ipc.getGpuAcceleration,
  initializePlaybackPreferences: ipc.initializePlaybackPreferences,
  setBackgroundAppEnabled: ipc.setBackgroundAppEnabled,
  setDiagnosticsEnabled: ipc.setDiagnosticsEnabled,
  setDiscordRpcEnabled: ipc.setDiscordRpcEnabled,
  setDiscordRpcQualityEnabled: ipc.setDiscordRpcQualityEnabled,
  setEq: ipc.setEq,
  setGpuAcceleration: ipc.setGpuAcceleration,
  setPeq: ipc.setPeq,
  setRendererSuspensionEnabled: ipc.setRendererSuspensionEnabled,
  setSoundCheckEnabled: ipc.setSoundCheckEnabled,
  setSoundCheckTargetLufs: ipc.setSoundCheckTargetLufs,
}));

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function errorToasts() {
  return useToastStore
    .getState()
    .toasts.filter((toast) => toast.type === "error");
}

const allMocks = Object.values(ipc);

beforeEach(() => {
  localStorage.removeItem(SETTINGS_STORAGE_KEY);
  for (const mock of allMocks) {
    mock.mockReset();
    mock.mockResolvedValue(undefined);
  }
  ipc.getGpuAcceleration.mockResolvedValue(true);
  vi.spyOn(console, "error").mockImplementation(() => {});
  useToastStore.setState({
    toasts: [],
    currentAnnouncement: null,
    pendingAnnouncements: [],
  });
  useSettingsStore.setState({
    exponentialVolume: false,
    closeToTray: true,
    rendererSuspensionEnabled: false,
    discordRpcEnabled: false,
    discordRpcQualityEnabled: false,
    soundCheckEnabled: false,
    soundCheckTargetLufs: -16,
    diagnosticsEnabled: false,
    gpuAcceleration: true,
    eqEnabled: false,
    eqMode: "graphic",
    eqPreamp: 0,
    eqGains: Array(10).fill(0),
  });
});

describe("restoreBackendState", () => {
  it("does not clobber a GPU value changed during startup", async () => {
    const gpu = deferred<boolean>();
    ipc.getGpuAcceleration.mockReturnValue(gpu.promise);

    const restore = restoreBackendState();
    // The user toggles GPU acceleration while getGpuAcceleration is in flight.
    useSettingsStore.getState().setGpuAccelerationLocal(false);
    gpu.resolve(true);
    await restore;

    expect(useSettingsStore.getState().gpuAcceleration).toBe(false);
    expect(errorToasts()).toEqual([]);
  });

  it("applies the backend GPU value when the store value is unchanged", async () => {
    ipc.getGpuAcceleration.mockResolvedValue(false);

    await restoreBackendState();

    expect(useSettingsStore.getState().gpuAcceleration).toBe(false);
    expect(errorToasts()).toEqual([]);
  });

  it("restores graphic EQ from the latest settings, not the snapshot", async () => {
    const preferences = deferred<void>();
    ipc.initializePlaybackPreferences.mockReturnValue(preferences.promise);
    const latestGains = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];

    const restore = restoreBackendState();
    useSettingsStore.setState({
      eqEnabled: true,
      eqPreamp: 5,
      eqGains: latestGains,
    });
    preferences.resolve();
    await restore;

    expect(ipc.setEq).toHaveBeenCalledWith(true, 5, latestGains);
    expect(ipc.setPeq).not.toHaveBeenCalled();
  });

  it("restores parametric EQ from the latest settings, not the snapshot", async () => {
    const preferences = deferred<void>();
    ipc.initializePlaybackPreferences.mockReturnValue(preferences.promise);

    const restore = restoreBackendState();
    useSettingsStore.setState({
      eqMode: "parametric",
      eqEnabled: true,
      eqPreamp: -3,
      peqBands: [{ enabled: true, filterType: 0, freq: 1000, gain: 4, q: 1.5 }],
    });
    preferences.resolve();
    await restore;

    expect(ipc.setPeq).toHaveBeenCalledWith(true, -3, [
      { enabled: true, filter_type: 0, freq: 1000, gain: 4, q: 1.5 },
    ]);
    expect(ipc.setEq).not.toHaveBeenCalled();
  });

  it("logs each failure and notifies once with a summary", async () => {
    ipc.setBackgroundAppEnabled.mockRejectedValue(
      new Error("background unavailable"),
    );
    ipc.setEq.mockRejectedValue(new Error("eq unavailable"));

    await restoreBackendState();

    const errorCalls = vi
      .mocked(console.error)
      .mock.calls.map(([label]) => label);
    expect(errorCalls).toContain(
      "Failed to sync background app mode on startup:",
    );
    expect(errorCalls).toContain("Failed to restore graphic EQ:");
    const toasts = errorToasts();
    expect(toasts).toHaveLength(1);
    expect(toasts[0].message).toContain(
      "2 startup settings couldn't be restored.",
    );
  });

  it("syncs the diagnostics opt-in to the backend on startup", async () => {
    useSettingsStore.setState({ diagnosticsEnabled: true });

    await restoreBackendState();

    expect(ipc.setDiagnosticsEnabled).toHaveBeenCalledWith(true);
  });

  it("does not notify when every operation succeeds", async () => {
    await restoreBackendState();

    expect(console.error).not.toHaveBeenCalled();
    expect(errorToasts()).toEqual([]);
  });
});
