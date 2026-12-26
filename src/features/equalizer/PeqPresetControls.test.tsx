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
  setPeq: vi.fn(),
}));

vi.mock("../../infrastructure/ipc/tauri", () => ({
  setPeq: mocks.setPeq,
}));

import { useToastStore } from "../../shared/state/toastStore";
import { type PeqBand, useSettingsStore } from "../settings/settingsStore";
import PeqPresetControls from "./PeqPresetControls";

const band = (freq: number, gain = 0): PeqBand => ({
  enabled: true,
  filterType: 0,
  freq,
  gain,
  q: 1,
});

async function loadPreset(name: string) {
  fireEvent.click(screen.getByLabelText("PEQ preset"));
  fireEvent.click(await screen.findByRole("option", { name }));
}

beforeEach(() => {
  vi.clearAllMocks();
  vi.spyOn(console, "error").mockImplementation(() => {});
  mocks.setPeq.mockResolvedValue(undefined);
  useSettingsStore.setState({
    eqEnabled: true,
    eqMode: "graphic",
    eqPreamp: 0,
    peqBands: [band(100)],
    peqPresets: [],
    selectedPeqPresetName: "",
    selectedMeasurements: ["Measurement A"],
    selectedTargets: ["IE Target A"],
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

describe("PeqPresetControls load", () => {
  it("rejects an out-of-range preset before persisting it", async () => {
    useSettingsStore.setState({
      peqPresets: [{ name: "Bad", preamp: -5, bands: [band(1000, 17)] }],
    });
    render(<PeqPresetControls />);
    await loadPreset("Bad");

    await waitFor(() =>
      expect(
        useToastStore
          .getState()
          .toasts.some((t) => t.message.includes("Failed to load PEQ preset")),
      ).toBe(true),
    );
    expect(useSettingsStore.getState().peqBands).toEqual([band(100)]);
    expect(useSettingsStore.getState().eqPreamp).toBe(0);
    expect(useSettingsStore.getState().selectedPeqPresetName).toBe("");
    expect(mocks.setPeq).not.toHaveBeenCalled();
  });

  it("rolls back to confirmed settings when the backend rejects the load", async () => {
    mocks.setPeq.mockRejectedValueOnce(new Error("backend down"));
    useSettingsStore.setState({
      peqPresets: [{ name: "Good", preamp: -2, bands: [band(200, 3)] }],
    });
    render(<PeqPresetControls />);
    await loadPreset("Good");

    await waitFor(() =>
      expect(
        useToastStore
          .getState()
          .toasts.some((t) => t.message.includes("Failed to load PEQ preset")),
      ).toBe(true),
    );
    expect(useSettingsStore.getState().peqBands).toEqual([band(100)]);
    expect(useSettingsStore.getState().eqPreamp).toBe(0);
    expect(useSettingsStore.getState().selectedPeqPresetName).toBe("");
    expect(useSettingsStore.getState().eqMode).toBe("graphic");
    expect(
      useToastStore
        .getState()
        .toasts.some((t) => t.message.includes("Loaded PEQ preset")),
    ).toBe(false);
  });

  it("applies a valid preset and only then reports success", async () => {
    useSettingsStore.setState({
      peqPresets: [{ name: "Good", preamp: -2, bands: [band(200, 3)] }],
    });
    render(<PeqPresetControls />);
    await loadPreset("Good");

    await waitFor(() =>
      expect(useSettingsStore.getState().selectedPeqPresetName).toBe("Good"),
    );
    expect(useSettingsStore.getState().peqBands).toEqual([band(200, 3)]);
    // The backend now plays these filters, so the mode has to say so.
    expect(useSettingsStore.getState().eqMode).toBe("parametric");
    expect(useSettingsStore.getState().eqPreamp).toBe(-2);
    expect(mocks.setPeq).toHaveBeenCalledWith(true, -2, [
      expect.objectContaining({ freq: 200, gain: 3 }),
    ]);
    expect(
      useToastStore
        .getState()
        .toasts.some((t) => t.message.includes("Loaded PEQ preset: Good")),
    ).toBe(true);
  });
});
