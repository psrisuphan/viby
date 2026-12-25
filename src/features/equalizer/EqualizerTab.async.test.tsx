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

type RowProps = {
  index: number;
  onChange: (patch: Record<string, unknown>) => void;
  onRemove: () => void;
};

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
  rows: [] as RowProps[],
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
vi.mock("./EqGraph", () => ({
  default: () => null,
  getTargetColor: () => ({ color: "", glowClass: "" }),
}));
vi.mock("./OnlineDbModal", () => ({
  default: () => null,
}));
vi.mock("../../shared/components/CustomScrollbar", () => ({
  default: () => null,
}));
vi.mock("./PeqBandRow", () => ({
  default: (props: RowProps) => {
    mocks.rows[props.index] = props;
    return <div data-testid={`peq-row-${props.index}`} />;
  },
}));

import { useToastStore } from "../../shared/state/toastStore";
import { type PeqBand, useSettingsStore } from "../settings/settingsStore";
import EqualizerTab from "./EqualizerTab";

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

const toBackendBands = (bands: PeqBand[]) =>
  bands.map((item) => ({
    enabled: item.enabled,
    filter_type: item.filterType,
    freq: item.freq,
    gain: item.gain,
    q: item.q,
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

async function flushEffects() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

beforeEach(() => {
  vi.clearAllMocks();
  mocks.rows.length = 0;
  mocks.getTargetCurves.mockResolvedValue([
    curve("IE Target A"),
    curve("IE Target B"),
  ]);
  mocks.getHeadphoneMeasurements.mockResolvedValue([
    curve("Measurement A"),
    curve("Measurement B"),
  ]);
  mocks.setEq.mockResolvedValue(undefined);
  mocks.setPeq.mockResolvedValue(undefined);
  useSettingsStore.setState({
    eqEnabled: true,
    eqMode: "parametric",
    eqPreamp: 0,
    eqGains: Array(10).fill(0),
    eqPresets: [],
    peqBands: [band(100), band(200)],
    peqPresets: [],
    selectedPeqPresetName: "",
    selectedMeasurements: [],
    selectedTargets: [],
    autoEqConfig: "standard",
    autoEqSmooth: "none",
    autoEqSteps: 3000,
    autoEqFilterCount: 10,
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

describe("EqualizerTab AutoEQ async state", () => {
  it("disables AutoEQ while pending and ignores a result after the curves change", async () => {
    const first = deferred<{ preamp: number; bands: PeqBand[] }>();
    const second = deferred<{ preamp: number; bands: PeqBand[] }>();
    mocks.runAutoEqBackend
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise);
    useSettingsStore.setState({
      selectedTargets: ["IE Target A"],
      selectedMeasurements: ["Measurement A"],
      peqBands: [band(100, 1)],
    });

    render(<EqualizerTab isExpanded />);
    await waitFor(() =>
      expect(
        screen.getByRole("button", { name: "Measurement B" }),
      ).toBeTruthy(),
    );

    const autoEqButton = screen.getByRole("button", {
      name: /^AutoEQ$/,
    }) as HTMLButtonElement;
    fireEvent.click(autoEqButton);
    expect(mocks.runAutoEqBackend).toHaveBeenCalledTimes(1);
    expect(autoEqButton.disabled).toBe(true);

    fireEvent.click(autoEqButton);
    expect(mocks.runAutoEqBackend).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: "Measurement B" }));
    fireEvent.click(screen.getByRole("button", { name: "Measurement A" }));
    await waitFor(() =>
      expect(
        (screen.getByRole("button", { name: /^AutoEQ$/ }) as HTMLButtonElement)
          .disabled,
      ).toBe(false),
    );

    await act(async () => {
      first.resolve({ preamp: 5, bands: [band(400, 5)] });
    });
    expect(useSettingsStore.getState().peqBands).toEqual([band(100, 1)]);
    expect(useSettingsStore.getState().eqPreamp).toBe(0);
    expect(mocks.setPeq).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: /^AutoEQ$/ }));
    expect(mocks.runAutoEqBackend).toHaveBeenCalledTimes(2);
    await act(async () => {
      second.resolve({
        preamp: -3,
        bands: [band(600, -1), band(300, 2)],
      });
    });

    const nextBands = [band(300, 2), band(600, -1)];
    expect(useSettingsStore.getState().peqBands).toEqual(nextBands);
    expect(useSettingsStore.getState().eqPreamp).toBe(-3);
    expect(mocks.setPeq).toHaveBeenCalledTimes(1);
    expect(mocks.setPeq).toHaveBeenLastCalledWith(
      true,
      -3,
      toBackendBands(nextBands),
    );
    expect(
      useToastStore
        .getState()
        .toasts.some(
          (toast) =>
            toast.message.includes("Measurement B") &&
            toast.message.includes("IE Target A"),
        ),
    ).toBe(true);
  });

  it("ignores an AutoEQ failure after the selected curves change", async () => {
    const consoleError = vi
      .spyOn(console, "error")
      .mockImplementation(() => {});
    const request = deferred<{ preamp: number; bands: PeqBand[] }>();
    mocks.runAutoEqBackend.mockReturnValueOnce(request.promise);
    useSettingsStore.setState({
      selectedTargets: ["IE Target A"],
      selectedMeasurements: ["Measurement A"],
    });

    render(<EqualizerTab isExpanded />);
    await waitFor(() =>
      expect(
        screen.getByRole("button", { name: "Measurement B" }),
      ).toBeTruthy(),
    );
    fireEvent.click(screen.getByRole("button", { name: /^AutoEQ$/ }));
    fireEvent.click(screen.getByRole("button", { name: "Measurement B" }));
    fireEvent.click(screen.getByRole("button", { name: "Measurement A" }));

    await act(async () => {
      request.reject(new Error("stale optimization failure"));
    });
    expect(consoleError).not.toHaveBeenCalled();
    expect(useToastStore.getState().toasts).toHaveLength(0);
  });
});

describe("EqualizerTab PEQ store synchronization", () => {
  it("pushes the latest store bands for rapid edits and removals", async () => {
    useSettingsStore.setState({
      peqBands: [band(100), band(200), band(300)],
    });
    render(<EqualizerTab isExpanded />);
    await flushEffects();

    const initialRows = mocks.rows.slice(0, 3);
    act(() => {
      initialRows[0]?.onChange({ gain: 3 });
      initialRows[2]?.onChange({ gain: -4 });
    });

    const editedBands = useSettingsStore.getState().peqBands;
    expect(editedBands.map((item) => item.gain)).toEqual([3, 0, -4]);
    expect(mocks.setPeq).toHaveBeenCalledTimes(2);
    expect(
      mocks.setPeq.mock.calls[mocks.setPeq.mock.calls.length - 1]?.[2],
    ).toEqual(toBackendBands(editedBands));

    act(() => {
      initialRows[1]?.onRemove();
      initialRows[1]?.onRemove();
    });
    const removedBands = useSettingsStore.getState().peqBands;
    expect(removedBands).toEqual([band(100, 3)]);
    expect(mocks.setPeq).toHaveBeenCalledTimes(4);
    expect(
      mocks.setPeq.mock.calls[mocks.setPeq.mock.calls.length - 1]?.[2],
    ).toEqual(toBackendBands(removedBands));
  });

  it("keeps rapid add actions in sync with the store", async () => {
    render(<EqualizerTab isExpanded />);
    await flushEffects();

    const addButton = screen.getByTitle("Add new filter band");
    act(() => {
      addButton.click();
      addButton.click();
    });

    const bands = useSettingsStore.getState().peqBands;
    expect(bands).toHaveLength(4);
    expect(mocks.setPeq).toHaveBeenCalledTimes(2);
    expect(
      mocks.setPeq.mock.calls[mocks.setPeq.mock.calls.length - 1]?.[2],
    ).toEqual(toBackendBands(bands));
  });
});

describe("EqualizerTab target curves", () => {
  it("offers delete for imported curves in every group but not bundled ones", async () => {
    mocks.deleteTargetCurve.mockResolvedValue(undefined);
    mocks.getTargetCurves.mockResolvedValue([
      curve("Diffuse Field"),
      curve("Harman IE 2019"),
      curve("Harman OE 2018"),
      curve("My IE Target"),
      curve("My OE Target"),
      curve("PEQdB Diamond β"),
    ]);
    render(<EqualizerTab isExpanded />);
    await screen.findByRole("button", { name: "Diffuse Field" });

    const deletable = screen
      .getAllByRole("button", { name: /^Delete target curve / })
      .map((button) => button.getAttribute("aria-label"));
    expect(deletable).toEqual([
      "Delete target curve My IE Target",
      "Delete target curve My OE Target",
      "Delete target curve Diffuse Field",
    ]);

    fireEvent.click(
      screen.getByRole("button", { name: "Delete target curve My IE Target" }),
    );
    fireEvent.click(screen.getByRole("button", { name: "Delete curve" }));
    await waitFor(() =>
      expect(mocks.deleteTargetCurve).toHaveBeenCalledWith("My IE Target"),
    );
  });

  it("titles the band checkbox column by what a tick means", async () => {
    render(<EqualizerTab isExpanded />);
    await flushEffects();
    expect(screen.getByText("On")).toBeTruthy();
    expect(screen.queryByText("Bypass")).toBeNull();
  });
});
