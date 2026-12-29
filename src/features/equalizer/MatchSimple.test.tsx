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
  addHeadphoneMeasurement: vi.fn(),
  calculateEqResponseBackend: vi.fn(),
  getHeadphoneMeasurements: vi.fn(),
  getTargetCurves: vi.fn(),
  importHeadphoneMeasurement: vi.fn(),
  importTargetCurve: vi.fn(),
  runAutoEqBackend: vi.fn(),
  setEq: vi.fn(),
  setPeq: vi.fn(),
  downloadDatabase: vi.fn(),
  fetchManifest: vi.fn(),
  isDatabaseDownloaded: vi.fn(),
  loadDeviceCurvePoints: vi.fn(),
}));
vi.mock("../../infrastructure/ipc/tauri", () => mocks);
vi.mock("./onlineDb", () => mocks);

import { useSettingsStore } from "../settings/settingsStore";
import EqualizerTab from "./EqualizerTab";

const curve = (name: string) => ({
  name,
  points: [
    [20, -2],
    [1000, 0],
    [20_000, 2],
  ] as [number, number][],
});
const band = (freq: number, gain: number) => ({
  enabled: true,
  filterType: 0 as const,
  freq,
  gain,
  q: 1,
});
const button = (name: string | RegExp) =>
  screen.getByRole("button", { name }) as HTMLButtonElement;

async function open() {
  render(<EqualizerTab view="simple" />);
  await act(async () => {});
}

beforeEach(() => {
  vi.resetAllMocks();
  vi.spyOn(console, "error").mockImplementation(() => {});
  mocks.calculateEqResponseBackend.mockResolvedValue(Array(360).fill(0));
  mocks.getHeadphoneMeasurements.mockResolvedValue([curve("Old Pair")]);
  mocks.getTargetCurves.mockResolvedValue(
    ["Harman IE 2019", "HiFiEndgame", "PEQdB Diamond β", "Harman OE 2018"].map(
      curve,
    ),
  );
  mocks.setEq.mockResolvedValue(undefined);
  mocks.setPeq.mockResolvedValue(undefined);
  mocks.isDatabaseDownloaded.mockResolvedValue(true);
  mocks.fetchManifest.mockResolvedValue([
    { id: "1", brand: "Demo", name: "One", source: "Lab A", price: null },
  ]);
  mocks.loadDeviceCurvePoints.mockResolvedValue(curve("x").points);
  mocks.addHeadphoneMeasurement.mockImplementation(async (name) => curve(name));
  mocks.runAutoEqBackend.mockResolvedValue({
    preamp: -3,
    bands: [band(200, 3)],
  });
  useSettingsStore.setState({
    eqEnabled: true,
    autoEqConfig: "standard",
    autoEqSmooth: useSettingsStore.getInitialState().autoEqSmooth,
    eqMode: "graphic",
    eqPreamp: 0,
    eqGains: Array(10).fill(1),
    peqBands: [band(100, 0)],
    selectedMeasurements: [],
    selectedTargets: [],
    headphoneMatch: null,
  });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("MatchSimple", () => {
  it("goes from a search to a match, then undoes it", async () => {
    await open();
    fireEvent.change(screen.getByLabelText("Search headphones"), {
      target: { value: "demo" },
    });
    fireEvent.click(button(/Demo One/));
    await screen.findByText("What kind are they?");
    expect(document.activeElement?.textContent).toBe("What kind are they?");
    expect(useSettingsStore.getState().selectedMeasurements).toEqual([
      "Demo One (Lab A)",
    ]);

    // Nothing is guessed about the headphones, and the reason is on screen.
    expect(button("Match my headphones").disabled).toBe(true);
    expect(screen.getByText("Choose In-ear or Over-ear.")).toBeTruthy();
    fireEvent.click(screen.getByLabelText("In-ear"));
    expect(
      (screen.getByRole("radio", { name: /^Balanced/ }) as HTMLInputElement)
        .checked,
    ).toBe(true);
    expect(screen.getByRole("radio", { name: /^Bright/ })).toBeTruthy();

    const smoothing = button("Smoothing");
    expect(smoothing.textContent).toBe("Off");
    expect(button("About smoothing").getAttribute("aria-describedby")).toBe(
      screen.getByRole("tooltip").id,
    );
    fireEvent.click(smoothing);
    fireEvent.click(screen.getByRole("option", { name: "In-ear" }));
    fireEvent.click(button("Match my headphones"));
    await screen.findByText("Your headphones are matched");
    expect(mocks.runAutoEqBackend).toHaveBeenCalledWith(
      expect.any(Object),
      expect.any(Object),
      expect.any(Array),
      expect.objectContaining({ smooth: "ie" }),
    );
    expect(useSettingsStore.getState().eqMode).toBe("parametric");

    fireEvent.click(button("Undo"));
    expect(screen.getByText("What kind are they?")).toBeTruthy();
    expect(useSettingsStore.getState()).toMatchObject({
      eqMode: "graphic",
      eqPreamp: 0,
    });
  });

  it("explains a failed match and stays on the same step", async () => {
    mocks.runAutoEqBackend.mockRejectedValue(new Error("no"));
    useSettingsStore.setState({
      selectedMeasurements: ["Old Pair"],
      selectedTargets: ["Harman OE 2018"],
    });
    await open();
    fireEvent.click(button("Match my headphones"));
    await screen.findByText("That didn't work");
    expect(screen.queryByText("Your headphones are matched")).toBeNull();
    expect(mocks.setPeq).not.toHaveBeenCalled();
  });

  it("works with the equalizer off and offers to turn it on", async () => {
    useSettingsStore.setState({
      eqEnabled: false,
      selectedMeasurements: ["Old Pair"],
      selectedTargets: ["Harman OE 2018"],
    });
    await open();
    fireEvent.click(button("Match my headphones"));
    await screen.findByText("Saved, but the equalizer is off");
    expect(button("Before").disabled).toBe(true);
    fireEvent.click(button("Turn on"));
    expect(useSettingsStore.getState().eqEnabled).toBe(true);
    expect(button("Before").disabled).toBe(false);
  });

  it.each(["My Target", "My OE Target"])(
    "imports %s in step 2 and matches with it",
    async (name) => {
      mocks.importTargetCurve.mockResolvedValue(curve(name));
      // The kind is only known from this target until the user picks one.
      useSettingsStore.setState({
        selectedMeasurements: ["Old Pair"],
        selectedTargets: ["Harman IE 2019"],
      });
      await open();
      await act(async () => {
        fireEvent.click(button("Use your own target"));
      });
      const card = screen.getByRole("radio", {
        name: new RegExp(`^${name}`),
      }) as HTMLInputElement;
      expect(card.checked).toBe(true);
      expect(screen.getByRole("radio", { name: /^Balanced/ })).toBeTruthy();

      fireEvent.click(button("Match my headphones"));
      await screen.findByText("Your headphones are matched");
      expect(mocks.runAutoEqBackend.mock.calls[0]?.[1].name).toBe(name);
      // Still offered next to Viby's own sounds.
      expect(button(name).getAttribute("aria-pressed")).toBe("true");
    },
  );

  it("keeps the chosen sound when picking a target file is cancelled or fails", async () => {
    useSettingsStore.setState({
      selectedMeasurements: ["Old Pair"],
      selectedTargets: ["Harman IE 2019"],
    });
    await open();
    const balanced = screen.getByRole("radio", {
      name: /^Balanced/,
    }) as HTMLInputElement;
    for (const result of [
      () => Promise.resolve(null),
      () => Promise.reject(new Error("not a curve")),
    ]) {
      mocks.importTargetCurve.mockImplementationOnce(result);
      await act(async () => {
        fireEvent.click(button("Use your own target"));
      });
      expect(balanced.checked).toBe(true);
    }
  });

  it("keeps a custom target when the headphone kind is chosen", async () => {
    mocks.getTargetCurves.mockResolvedValue(
      ["Harman IE 2019", "Harman OE 2018", "My Target"].map(curve),
    );
    useSettingsStore.setState({
      selectedMeasurements: ["Old Pair"],
      selectedTargets: ["My Target"],
    });
    await open();
    fireEvent.click(screen.getByLabelText("Over-ear"));
    expect(useSettingsStore.getState().selectedTargets).toEqual(["My Target"]);
  });

  it("offers saved headphones before the list is downloaded", async () => {
    let report: (part: number) => void = () => {};
    mocks.isDatabaseDownloaded.mockResolvedValue(false);
    mocks.downloadDatabase.mockImplementation((onProgress) => {
      report = onProgress;
      return new Promise(() => {});
    });
    await open();
    fireEvent.click(button("Get the headphone list"));
    act(() => report(0.4));
    expect(screen.getByText("40%")).toBeTruthy();
    fireEvent.click(button("Old Pair"));
    await waitFor(() =>
      expect(screen.getByText("What kind are they?")).toBeTruthy(),
    );
    // Leaving the step stops the download.
    expect(mocks.downloadDatabase.mock.calls[0]?.[1].signal.aborted).toBe(true);
  });
});
