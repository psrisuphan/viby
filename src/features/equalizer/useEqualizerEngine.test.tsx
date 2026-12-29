// @vitest-environment jsdom
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  deleteHeadphoneMeasurement: vi.fn(),
  deleteTargetCurve: vi.fn(),
  getHeadphoneMeasurements: vi.fn(),
  getTargetCurves: vi.fn(),
  importHeadphoneMeasurement: vi.fn(),
  importTargetCurve: vi.fn(),
  pickEqFilterFile: vi.fn(),
  runAutoEqBackend: vi.fn(),
  setEq: vi.fn(),
  setPeq: vi.fn(),
}));

vi.mock("../../infrastructure/ipc/tauri", () => ({
  deleteHeadphoneMeasurement: mocks.deleteHeadphoneMeasurement,
  deleteTargetCurve: mocks.deleteTargetCurve,
  getHeadphoneMeasurements: mocks.getHeadphoneMeasurements,
  getTargetCurves: mocks.getTargetCurves,
  importHeadphoneMeasurement: mocks.importHeadphoneMeasurement,
  importTargetCurve: mocks.importTargetCurve,
  pickEqFilterFile: mocks.pickEqFilterFile,
  runAutoEqBackend: mocks.runAutoEqBackend,
  setEq: mocks.setEq,
  setPeq: mocks.setPeq,
}));

import { useToastStore } from "../../shared/state/toastStore";
import { type PeqBand, useSettingsStore } from "../settings/settingsStore";
import { useEqualizerEngine } from "./useEqualizerEngine";

const band = (freq: number, gain = 0): PeqBand => ({
  enabled: true,
  filterType: 0,
  freq,
  gain,
  q: 1,
});

const curve = (name: string) => ({
  name,
  points: [
    [20, -2],
    [1000, 0],
    [20000, 2],
  ] as [number, number][],
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

const lastSetPeqCall = () =>
  mocks.setPeq.mock.calls[mocks.setPeq.mock.calls.length - 1];

const lastSetEqCall = () =>
  mocks.setEq.mock.calls[mocks.setEq.mock.calls.length - 1];

beforeEach(() => {
  vi.clearAllMocks();
  mocks.getTargetCurves.mockResolvedValue([curve("IE Target A")]);
  mocks.getHeadphoneMeasurements.mockResolvedValue([curve("Measurement A")]);
  mocks.setEq.mockResolvedValue(undefined);
  // Drop queued one-time results that an earlier test did not use.
  mocks.setPeq.mockReset();
  mocks.setPeq.mockResolvedValue(undefined);
  useSettingsStore.setState({
    eqEnabled: true,
    eqMode: "parametric",
    eqPreamp: 0,
    eqGains: Array(10).fill(0),
    eqPresets: [],
    peqBands: [band(100)],
    peqPresets: [],
    selectedPeqPresetName: "",
    selectedMeasurements: ["Measurement A"],
    selectedTargets: ["IE Target A"],
    autoEqConfig: "standard",
    autoEqSmooth: "none",
    autoEqSteps: 3000,
    autoEqFilterCount: 10,
    headphoneMatch: null,
  });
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

describe("useEqualizerEngine", () => {
  it("loads normalized curves and selects an imported measurement", async () => {
    mocks.importHeadphoneMeasurement.mockResolvedValue(curve("Measurement B"));
    const { result } = renderHook(() => useEqualizerEngine());

    await waitFor(() => {
      expect(result.current.targets).toHaveLength(1);
      expect(result.current.measurements).toHaveLength(1);
    });
    expect(result.current.canAutoEq).toBe(true);

    await act(async () => {
      await result.current.handleImportMeasurement();
    });

    expect(result.current.measurements.map((m) => m.name)).toEqual([
      "Measurement A",
      "Measurement B",
    ]);
    // A match uses one headphone, so the new one replaces the old choice.
    expect(useSettingsStore.getState().selectedMeasurements).toEqual([
      "Measurement B",
    ]);
  });

  it("reports import failures through the shared formatted error toast", async () => {
    const consoleError = vi
      .spyOn(console, "error")
      .mockImplementation(() => {});
    mocks.importHeadphoneMeasurement.mockRejectedValue({
      kind: "Io",
      message: "Permission denied",
    });
    const { result } = renderHook(() => useEqualizerEngine());

    await act(async () => {
      await result.current.handleImportMeasurement();
    });

    expect(consoleError).toHaveBeenCalled();
    expect(useToastStore.getState().toasts).toEqual([
      expect.objectContaining({
        type: "error",
        duration: 0,
        message: "Failed to import curve IO error: Permission denied",
      }),
    ]);
  });

  it("surfaces a curve load failure and clears it after a successful reload", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    mocks.getTargetCurves.mockRejectedValueOnce(new Error("backend down"));
    const { result } = renderHook(() => useEqualizerEngine());

    await waitFor(() =>
      expect(result.current.curveLoadError).toContain("target curves"),
    );
    expect(
      useToastStore
        .getState()
        .toasts.some(
          (toast) =>
            toast.type === "error" &&
            toast.message.includes("Couldn't load target curves."),
        ),
    ).toBe(true);

    await act(async () => {
      await result.current.reloadCurves();
    });

    expect(result.current.curveLoadError).toBeNull();
    expect(result.current.targets).toHaveLength(1);
  });

  it("does not report AutoEQ success when applying the EQ fails", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    mocks.runAutoEqBackend.mockResolvedValue({
      preamp: -3,
      bands: [band(400, 4)],
    });
    mocks.setPeq.mockRejectedValue(new Error("backend down"));
    const { result } = renderHook(() => useEqualizerEngine());

    await waitFor(() => expect(result.current.canAutoEq).toBe(true));
    let outcome: string | undefined;
    await act(async () => {
      outcome = await result.current.matchHeadphones();
    });
    expect(outcome).toBe("failed");
    expect(result.current.matchError).not.toBeNull();
    expect(useSettingsStore.getState().peqBands).toEqual([band(100)]);
    expect(useSettingsStore.getState().headphoneMatch).toBeNull();

    const toasts = useToastStore.getState().toasts;
    expect(
      toasts.some(
        (toast) =>
          toast.type === "error" &&
          toast.message.includes("Couldn't apply EQ settings."),
      ),
    ).toBe(true);
  });

  it("does not report an EQ import success when applying the EQ fails", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    mocks.pickEqFilterFile.mockResolvedValue({
      name: "filters.txt",
      content: "Preamp: -2 dB\nFilter 1: ON PK Fc 1000 Hz Gain 3 dB Q 1.4",
    });
    mocks.setPeq.mockRejectedValue(new Error("backend down"));
    const { result } = renderHook(() => useEqualizerEngine());

    await waitFor(() => expect(result.current.canAutoEq).toBe(true));
    await act(async () => {
      await result.current.handleImportEq();
    });

    const toasts = useToastStore.getState().toasts;
    expect(
      toasts.some(
        (toast) =>
          toast.type === "success" && toast.message.includes("Imported"),
      ),
    ).toBe(false);
    expect(
      toasts.some(
        (toast) =>
          toast.type === "error" &&
          toast.message.includes("Couldn't apply EQ settings."),
      ),
    ).toBe(true);
  });

  it("ignores a pending AutoEQ result after the optimizer config changes", async () => {
    const request = deferred<{ preamp: number; bands: PeqBand[] }>();
    mocks.runAutoEqBackend.mockReturnValueOnce(request.promise);
    const { result } = renderHook(() => useEqualizerEngine());

    await waitFor(() => expect(result.current.canAutoEq).toBe(true));
    act(() => {
      void result.current.matchHeadphones();
    });
    expect(result.current.autoEqRunning).toBe(true);

    act(() => {
      useSettingsStore.getState().setAutoEqConfig("precise");
    });
    expect(result.current.autoEqRunning).toBe(false);

    await act(async () => {
      request.resolve({ preamp: 4, bands: [band(400, 4)] });
    });

    expect(useSettingsStore.getState().peqBands).toEqual([band(100)]);
    expect(useSettingsStore.getState().eqPreamp).toBe(0);
    expect(mocks.setPeq).not.toHaveBeenCalled();
  });
});
it("pass2 AutoEQ cannot turn processing back on after disable", async () => {
  const pending = deferred<{ preamp: number; bands: PeqBand[] }>();
  mocks.runAutoEqBackend.mockReturnValueOnce(pending.promise);
  const { result } = renderHook(() => useEqualizerEngine());
  await waitFor(() => expect(result.current.canAutoEq).toBe(true));
  act(() => {
    void result.current.matchHeadphones();
  });
  act(() => result.current.handleEnabled(false));
  await act(async () => pending.resolve({ preamp: -2, bands: [band(200, 2)] }));
  expect(useSettingsStore.getState().eqEnabled).toBe(false);
  expect(lastSetPeqCall()?.[0]).toBe(false);
});

it("AutoEQ applies with the latest enabled state after enable mid-run", async () => {
  useSettingsStore.setState({ eqEnabled: false });
  const pending = deferred<{ preamp: number; bands: PeqBand[] }>();
  mocks.runAutoEqBackend.mockReturnValueOnce(pending.promise);
  const { result } = renderHook(() => useEqualizerEngine());
  await waitFor(() => expect(result.current.canAutoEq).toBe(true));
  act(() => {
    void result.current.matchHeadphones();
  });
  act(() => result.current.handleEnabled(true));
  await act(async () => pending.resolve({ preamp: -2, bands: [band(200, 2)] }));
  expect(useSettingsStore.getState().eqEnabled).toBe(true);
  expect(lastSetPeqCall()?.[0]).toBe(true);
  expect(lastSetPeqCall()?.[2]).toEqual([
    expect.objectContaining({ freq: 200, gain: 2 }),
  ]);
});

it("AutoEQ preserves the previous bands and preamp across a switch to Graphic and back", async () => {
  const pending = deferred<{ preamp: number; bands: PeqBand[] }>();
  mocks.runAutoEqBackend.mockReturnValueOnce(pending.promise);
  const { result } = renderHook(() => useEqualizerEngine());
  await waitFor(() => expect(result.current.canAutoEq).toBe(true));
  act(() => {
    void result.current.matchHeadphones();
  });
  act(() => result.current.handleModeChange("graphic"));
  await act(async () => pending.resolve({ preamp: -2, bands: [band(200, 2)] }));
  expect(useSettingsStore.getState().eqPreamp).toBe(lastSetEqCall()?.[1]);
  expect(useSettingsStore.getState().eqMode).toBe("graphic");
  expect(useSettingsStore.getState().peqBands).toEqual([band(100)]);
  expect(mocks.setPeq).not.toHaveBeenCalled();

  act(() => result.current.handleModeChange("parametric"));
  expect(lastSetPeqCall()?.[1]).toBe(0);
  expect(lastSetPeqCall()?.[2]).toEqual([
    expect.objectContaining({ freq: 100, gain: 0 }),
  ]);
});

it("pass2 stale preset references must not silently discard AutoEQ", async () => {
  useSettingsStore.setState({
    selectedMeasurements: ["Measurement A", "Deleted"],
  });
  mocks.runAutoEqBackend.mockResolvedValue({
    preamp: -2,
    bands: [band(200, 2)],
  });
  const { result } = renderHook(() => useEqualizerEngine());
  await waitFor(() => expect(result.current.measurements.length).toBe(1));
  expect(result.current.missingMeasurementNames).toEqual(["Deleted"]);
  expect(result.current.canAutoEq).toBe(true);
  await act(async () => {
    await result.current.matchHeadphones();
  });
  expect(mocks.setPeq).toHaveBeenCalled();
  expect(
    useToastStore
      .getState()
      .toasts.some((toast) => toast.message.includes("Deleted")),
  ).toBe(true);
});

it("pass2 rejects band twenty-one before persisting", async () => {
  useSettingsStore.setState({
    peqBands: Array.from({ length: 20 }, (_, i) => band(100 + i)),
  });
  const { result } = renderHook(() => useEqualizerEngine());
  await waitFor(() => expect(result.current.canAutoEq).toBe(true));
  act(() => result.current.handlePeqAdd());
  expect(useSettingsStore.getState().peqBands.length).toBe(20);
});

it("turning EQ off still pushes legacy over-limit bands to the backend", async () => {
  useSettingsStore.setState({
    peqBands: Array.from({ length: 21 }, (_, i) => band(100 + i)),
  });
  const { result } = renderHook(() => useEqualizerEngine());
  await waitFor(() => expect(result.current.canAutoEq).toBe(true));
  act(() => result.current.handleEnabled(false));
  expect(lastSetPeqCall()?.[0]).toBe(false);
  expect(lastSetPeqCall()?.[2]).toHaveLength(21);
});

it("imports and sends all 20 parametric bands to playback", async () => {
  const content = Array.from(
    { length: 20 },
    (_, i) => `Filter ${i + 1}: ON PK Fc ${1000 + i} Hz Gain -2 dB Q 1.4`,
  ).join("\n");
  mocks.pickEqFilterFile.mockResolvedValue({ name: "filter.txt", content });
  const { result } = renderHook(() => useEqualizerEngine());
  await waitFor(() => expect(result.current.canAutoEq).toBe(true));
  await act(async () => result.current.handleImportEq());
  expect(useSettingsStore.getState().peqBands).toHaveLength(20);
  expect(lastSetPeqCall()?.[2]).toHaveLength(20);
});

it("pass2 rejected imports preserve confirmed settings", async () => {
  mocks.pickEqFilterFile.mockResolvedValue({
    name: "filter.txt",
    content: "Preamp: -5 dB\nFilter 1: ON PK Fc 1000 Hz Gain 17 dB Q 1.4",
  });
  mocks.setPeq.mockRejectedValueOnce(new Error("invalid parametric EQ band"));
  const { result } = renderHook(() => useEqualizerEngine());
  await waitFor(() => expect(result.current.canAutoEq).toBe(true));
  await act(async () => result.current.handleImportEq());
  expect(useSettingsStore.getState().peqBands).toEqual([band(100)]);
  expect(useSettingsStore.getState().eqPreamp).toBe(0);
});

it("pass2 old load does not erase newly imported measurement", async () => {
  const pending = deferred<ReturnType<typeof curve>[]>();
  mocks.getHeadphoneMeasurements.mockReturnValueOnce(pending.promise);
  mocks.importHeadphoneMeasurement.mockResolvedValue(curve("B"));
  const { result } = renderHook(() => useEqualizerEngine());
  await act(async () => result.current.handleImportMeasurement());
  await act(async () => pending.resolve([curve("Measurement A")]));
  expect(result.current.measurements.map((c) => c.name)).toContain(
    "Measurement A",
  );
  expect(result.current.measurements.map((c) => c.name)).toContain("B");
});

it("old load does not erase newly imported target", async () => {
  const pending = deferred<ReturnType<typeof curve>[]>();
  mocks.getTargetCurves.mockReturnValueOnce(pending.promise);
  mocks.importTargetCurve.mockResolvedValue(curve("B"));
  const { result } = renderHook(() => useEqualizerEngine());
  await act(async () => result.current.handleImportTarget());
  await act(async () => pending.resolve([curve("IE Target A")]));
  expect(result.current.targets.map((c) => c.name)).toContain("IE Target A");
  expect(result.current.targets.map((c) => c.name)).toContain("B");
});

it("load resolving after a delete during the load does not resurrect the measurement", async () => {
  const pending = deferred<ReturnType<typeof curve>[]>();
  mocks.getHeadphoneMeasurements
    .mockResolvedValueOnce([curve("Measurement A"), curve("Measurement B")])
    .mockReturnValueOnce(pending.promise);
  mocks.deleteHeadphoneMeasurement.mockResolvedValue(undefined);
  const { result } = renderHook(() => useEqualizerEngine());
  await waitFor(() => expect(result.current.measurements).toHaveLength(2));

  act(() => {
    void result.current.loadHeadphoneMeasurements();
  });
  await act(async () =>
    result.current.handleDeleteMeasurement("Measurement A"),
  );
  await act(async () =>
    pending.resolve([curve("Measurement A"), curve("Measurement B")]),
  );

  expect(result.current.measurements.map((c) => c.name)).toEqual([
    "Measurement B",
  ]);
});

it("load resolving after a delete during the load does not resurrect the target", async () => {
  const pending = deferred<ReturnType<typeof curve>[]>();
  mocks.getTargetCurves
    .mockResolvedValueOnce([curve("IE Target A"), curve("Target B")])
    .mockReturnValueOnce(pending.promise);
  mocks.deleteTargetCurve.mockResolvedValue(undefined);
  const { result } = renderHook(() => useEqualizerEngine());
  await waitFor(() => expect(result.current.targets).toHaveLength(2));

  act(() => {
    void result.current.loadTargetCurves();
  });
  await act(async () => result.current.handleDeleteTarget("IE Target A"));
  await act(async () =>
    pending.resolve([curve("IE Target A"), curve("Target B")]),
  );

  expect(result.current.targets.map((c) => c.name)).toEqual(["Target B"]);
});

it("selects a measurement added from the online database", async () => {
  const { result } = renderHook(() => useEqualizerEngine());
  await waitFor(() => expect(result.current.measurements).toHaveLength(1));
  act(() => result.current.addMeasurement(curve("Online B")));
  expect(result.current.measurements.map((m) => m.name)).toContain("Online B");
  expect(useSettingsStore.getState().selectedMeasurements).toContain(
    "Online B",
  );
});

it("tells the user which imported filters were left out", async () => {
  vi.spyOn(console, "error").mockImplementation(() => {});
  mocks.pickEqFilterFile.mockResolvedValue({
    name: "eq.txt",
    content:
      "Filter 1: ON LSQ Fc 100 Hz Gain 3 dB Q 0.8\nFilter 2: ON NO Fc 50 Hz",
  });
  const { result } = renderHook(() => useEqualizerEngine());
  await act(async () => result.current.handleImportEq());
  expect(useSettingsStore.getState().peqBands).toMatchObject([
    { enabled: true, filterType: 1, freq: 100, gain: 3, q: 0.8 },
  ]);
  const toasts = useToastStore.getState().toasts;
  expect(toasts.map((toast) => toast.type)).toEqual(["error"]);
  expect(toasts[0].message).toContain("NO");
});

describe("matching headphones", () => {
  const matchedBands = [band(200, 2)];
  const graphicGains = [3, 0, 0, 0, 0, 0, 0, 0, 0, -2];

  async function startMatched() {
    mocks.runAutoEqBackend.mockResolvedValue({
      preamp: -2,
      bands: matchedBands,
    });
    const view = renderHook(() => useEqualizerEngine());
    await waitFor(() => expect(view.result.current.canAutoEq).toBe(true));
    await act(async () => {
      expect(await view.result.current.matchHeadphones()).toBe("matched");
    });
    return view;
  }

  it("matches from graphic mode, and Undo brings the graphic EQ back", async () => {
    useSettingsStore.setState({
      eqMode: "graphic",
      eqPreamp: -4,
      eqGains: graphicGains,
    });
    const { result } = await startMatched();
    expect(useSettingsStore.getState()).toMatchObject({
      eqMode: "parametric",
      eqPreamp: -2,
      peqBands: matchedBands,
    });
    expect(result.current.isMatched).toBe(true);

    act(() => result.current.undoMatch());
    expect(useSettingsStore.getState()).toMatchObject({
      eqMode: "graphic",
      eqPreamp: -4,
      eqGains: graphicGains,
      peqBands: [band(100)],
      headphoneMatch: null,
    });
    expect(lastSetEqCall()).toEqual([true, -4, graphicGains]);
  });

  it("undoes to the EQ from before the first match after trying another sound", async () => {
    mocks.getTargetCurves.mockResolvedValue([
      curve("IE Target A"),
      curve("IE Target B"),
    ]);
    const { result } = await startMatched();
    mocks.runAutoEqBackend.mockResolvedValue({
      preamp: -5,
      bands: [band(300, 5)],
    });
    // The target is passed in directly, before any render has selected it.
    await act(async () => {
      expect(
        await result.current.matchHeadphones(undefined, curve("IE Target B")),
      ).toBe("matched");
    });
    expect(useSettingsStore.getState().selectedTargets).toEqual([
      "IE Target B",
    ]);

    act(() => result.current.undoMatch());
    expect(useSettingsStore.getState().peqBands).toEqual([band(100)]);
    expect(lastSetPeqCall()?.[1]).toBe(0);
  });

  it("stops calling it a match once a filter changes", async () => {
    const { result } = await startMatched();
    act(() => result.current.handlePeqBand(0, { gain: 1 }));
    expect(result.current.isMatched).toBe(false);
  });

  it("plays Before at the same preamp without saving it", async () => {
    const { result } = await startMatched();
    act(() => result.current.listenTo("before"));
    expect(result.current.listening).toBe("before");
    expect(lastSetPeqCall()?.slice(0, 2)).toEqual([true, -2]);
    expect(lastSetPeqCall()?.[2]).toEqual([
      expect.objectContaining({ enabled: false }),
    ]);
    expect(useSettingsStore.getState().peqBands).toEqual(matchedBands);

    act(() => result.current.listenTo("after"));
    expect(lastSetPeqCall()?.[2]).toEqual([
      expect.objectContaining({ enabled: true }),
    ]);
  });

  it("brings the match back when closed while Before plays", async () => {
    const { result, unmount } = await startMatched();
    act(() => result.current.listenTo("before"));
    unmount();
    expect(lastSetPeqCall()).toEqual([
      true,
      -2,
      [expect.objectContaining({ enabled: true, freq: 200, gain: 2 })],
    ]);
  });

  it("matches while the equalizer is off without turning it on", async () => {
    useSettingsStore.setState({ eqEnabled: false });
    const { result } = await startMatched();
    expect(useSettingsStore.getState().eqEnabled).toBe(false);
    expect(lastSetPeqCall()?.[0]).toBe(false);
    act(() => result.current.listenTo("before"));
    expect(result.current.listening).toBe("after");
  });

  it("uses the last headphone and target of an older multiple selection", async () => {
    mocks.getHeadphoneMeasurements.mockResolvedValue([
      curve("Measurement A"),
      curve("Measurement B"),
    ]);
    useSettingsStore.setState({
      selectedMeasurements: ["Measurement A", "Measurement B"],
    });
    await startMatched();
    expect(mocks.runAutoEqBackend.mock.calls[0]?.[0].name).toBe(
      "Measurement B",
    );
    expect(useSettingsStore.getState().selectedMeasurements).toEqual([
      "Measurement B",
    ]);
  });
});
