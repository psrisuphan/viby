// @vitest-environment jsdom

import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  analyzeMissingNormalization: vi.fn(),
  setBackgroundAppEnabled: vi.fn(),
  setDiagnosticsEnabled: vi.fn(),
  setDiscordRpcEnabled: vi.fn(),
  setDiscordRpcQualityEnabled: vi.fn(),
  setGpuAcceleration: vi.fn(),
  setRendererSuspensionEnabled: vi.fn(),
  setSoundCheckEnabled: vi.fn(),
  setSoundCheckTargetLufs: vi.fn(),
}));

vi.mock("../../infrastructure/ipc/tauri", () => ({
  analyzeMissingNormalization: mocks.analyzeMissingNormalization,
  setBackgroundAppEnabled: mocks.setBackgroundAppEnabled,
  setDiagnosticsEnabled: mocks.setDiagnosticsEnabled,
  setDiscordRpcEnabled: mocks.setDiscordRpcEnabled,
  setDiscordRpcQualityEnabled: mocks.setDiscordRpcQualityEnabled,
  setGpuAcceleration: mocks.setGpuAcceleration,
  setRendererSuspensionEnabled: mocks.setRendererSuspensionEnabled,
  setSoundCheckEnabled: mocks.setSoundCheckEnabled,
  setSoundCheckTargetLufs: mocks.setSoundCheckTargetLufs,
}));

import { useToastStore } from "../../shared/state/toastStore";
import { SETTINGS_STORAGE_KEY, useSettingsStore } from "./settingsStore";

describe("SETTINGS_STORAGE_KEY", () => {
  it("preserves the persisted settings storage key", () => {
    expect(SETTINGS_STORAGE_KEY).toBe("viby-settings");
  });
});

const backendMocks = [
  mocks.analyzeMissingNormalization,
  mocks.setBackgroundAppEnabled,
  mocks.setDiagnosticsEnabled,
  mocks.setDiscordRpcEnabled,
  mocks.setDiscordRpcQualityEnabled,
  mocks.setGpuAcceleration,
  mocks.setRendererSuspensionEnabled,
  mocks.setSoundCheckEnabled,
  mocks.setSoundCheckTargetLufs,
];

function errorToasts() {
  return useToastStore
    .getState()
    .toasts.filter((toast) => toast.type === "error");
}

beforeEach(() => {
  for (const mock of backendMocks) {
    mock.mockReset();
  }
  mocks.analyzeMissingNormalization.mockResolvedValue(undefined);
  useToastStore.setState({
    toasts: [],
    currentAnnouncement: null,
    pendingAnnouncements: [],
  });
  useSettingsStore.setState({
    closeToTray: true,
    gpuAcceleration: true,
    soundCheckEnabled: false,
    soundCheckTargetLufs: -16,
    discordRpcEnabled: false,
    discordRpcQualityEnabled: false,
    rendererSuspensionEnabled: false,
    diagnosticsEnabled: false,
  });
});

const rollbackCases = [
  {
    name: "background app mode",
    mock: mocks.setBackgroundAppEnabled,
    trigger: () => useSettingsStore.getState().setCloseToTray(false),
    read: () => useSettingsStore.getState().closeToTray,
    previous: true,
    next: false,
    failureMessage: "Could not change background app mode.",
  },
  {
    name: "GPU acceleration",
    mock: mocks.setGpuAcceleration,
    trigger: () => useSettingsStore.getState().setGpuAcceleration(false),
    read: () => useSettingsStore.getState().gpuAcceleration,
    previous: true,
    next: false,
    failureMessage: "Could not change GPU acceleration.",
  },
  {
    name: "Sound Check",
    mock: mocks.setSoundCheckEnabled,
    trigger: () => useSettingsStore.getState().setSoundCheckEnabled(true),
    read: () => useSettingsStore.getState().soundCheckEnabled,
    previous: false,
    next: true,
    failureMessage: "Could not change Sound Check.",
  },
  {
    name: "Sound Check target",
    mock: mocks.setSoundCheckTargetLufs,
    trigger: () => useSettingsStore.getState().setSoundCheckTargetLufs(-20),
    read: () => useSettingsStore.getState().soundCheckTargetLufs,
    previous: -16,
    next: -20,
    failureMessage: "Could not change the Sound Check target.",
  },
  {
    name: "Discord Rich Presence",
    mock: mocks.setDiscordRpcEnabled,
    trigger: () => useSettingsStore.getState().setDiscordRpcEnabled(true),
    read: () => useSettingsStore.getState().discordRpcEnabled,
    previous: false,
    next: true,
    failureMessage: "Could not change Discord Rich Presence.",
  },
  {
    name: "Discord Rich Presence quality",
    mock: mocks.setDiscordRpcQualityEnabled,
    trigger: () =>
      useSettingsStore.getState().setDiscordRpcQualityEnabled(true),
    read: () => useSettingsStore.getState().discordRpcQualityEnabled,
    previous: false,
    next: true,
    failureMessage: "Could not change Discord Rich Presence quality.",
  },
  {
    name: "background renderer suspension",
    mock: mocks.setRendererSuspensionEnabled,
    trigger: () =>
      useSettingsStore.getState().setRendererSuspensionEnabled(true),
    read: () => useSettingsStore.getState().rendererSuspensionEnabled,
    previous: false,
    next: true,
    failureMessage: "Could not change background renderer suspension.",
  },
  {
    name: "diagnostics recording",
    mock: mocks.setDiagnosticsEnabled,
    trigger: () => useSettingsStore.getState().setDiagnosticsEnabled(true),
    read: () => useSettingsStore.getState().diagnosticsEnabled,
    previous: false,
    next: true,
    failureMessage: "Could not change diagnostics recording.",
  },
];

describe("settings store backend write failures", () => {
  it.each(rollbackCases)(
    "rolls back and notifies when $name fails",
    async ({ mock, trigger, read, previous, next, failureMessage }) => {
      mock.mockRejectedValueOnce(new Error("backend unavailable"));

      const write = trigger();

      expect(read()).toBe(next);

      await expect(write).resolves.toBe(false);
      expect(read()).toBe(previous);
      expect(errorToasts().map((toast) => toast.message)).toEqual([
        `${failureMessage} backend unavailable`,
      ]);
    },
  );

  it("keeps the new value and skips error toasts when the write succeeds", async () => {
    mocks.setGpuAcceleration.mockResolvedValueOnce(undefined);

    await expect(
      useSettingsStore.getState().setGpuAcceleration(false),
    ).resolves.toBe(true);

    expect(useSettingsStore.getState().gpuAcceleration).toBe(false);
    expect(errorToasts()).toEqual([]);
  });

  it("ignores a stale failure after a newer write has been requested", async () => {
    let rejectFirst!: (error: Error) => void;
    const firstWrite = new Promise<void>((_, reject) => {
      rejectFirst = reject;
    });
    mocks.setGpuAcceleration
      .mockImplementationOnce(() => firstWrite)
      .mockResolvedValueOnce(undefined);

    const first = useSettingsStore.getState().setGpuAcceleration(false);
    const second = useSettingsStore.getState().setGpuAcceleration(true);
    expect(useSettingsStore.getState().gpuAcceleration).toBe(true);

    rejectFirst(new Error("older request failed"));

    await expect(first).resolves.toBe(false);
    await expect(second).resolves.toBe(true);
    expect(useSettingsStore.getState().gpuAcceleration).toBe(true);
    expect(errorToasts()).toEqual([]);
  });

  it("rolls back to the last confirmed backend value when a chained write fails", async () => {
    mocks.setGpuAcceleration
      .mockResolvedValueOnce(undefined)
      .mockRejectedValueOnce(new Error("backend unavailable"));

    const first = useSettingsStore.getState().setGpuAcceleration(false);
    const second = useSettingsStore.getState().setGpuAcceleration(true);

    await expect(first).resolves.toBe(false);
    await expect(second).resolves.toBe(false);

    expect(useSettingsStore.getState().gpuAcceleration).toBe(false);
    expect(errorToasts().map((toast) => toast.message)).toEqual([
      "Could not change GPU acceleration. backend unavailable",
    ]);
  });
});

it("pass2 failed Sound Check enable must not start analysis", async () => {
  mocks.setSoundCheckEnabled.mockRejectedValueOnce(new Error("unavailable"));
  await useSettingsStore.getState().setSoundCheckEnabled(true);
  expect(useSettingsStore.getState().soundCheckEnabled).toBe(false);
  expect(mocks.analyzeMissingNormalization).not.toHaveBeenCalled();
});

it("starts Sound Check analysis once a successful enable resolves", async () => {
  mocks.setSoundCheckEnabled.mockResolvedValueOnce(undefined);

  await expect(
    useSettingsStore.getState().setSoundCheckEnabled(true),
  ).resolves.toBe(true);

  expect(useSettingsStore.getState().soundCheckEnabled).toBe(true);
  expect(mocks.analyzeMissingNormalization).toHaveBeenCalledTimes(1);
});

it("rapid enable then disable must not start Sound Check analysis", async () => {
  let resolveFirst!: () => void;
  const firstWrite = new Promise<void>((resolve) => {
    resolveFirst = resolve;
  });
  mocks.setSoundCheckEnabled
    .mockImplementationOnce(() => firstWrite)
    .mockResolvedValueOnce(undefined);

  const enable = useSettingsStore.getState().setSoundCheckEnabled(true);
  const disable = useSettingsStore.getState().setSoundCheckEnabled(false);
  expect(useSettingsStore.getState().soundCheckEnabled).toBe(false);

  resolveFirst();

  await expect(enable).resolves.toBe(false);
  await expect(disable).resolves.toBe(true);
  expect(useSettingsStore.getState().soundCheckEnabled).toBe(false);
  expect(mocks.analyzeMissingNormalization).not.toHaveBeenCalled();
});
