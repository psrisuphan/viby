import { describe, expect, it } from "vitest";
import {
  backendToDisplayVolume,
  displayToBackendVolume,
  parseLegacyPlaybackPreferences,
} from "./playerPreferences";

describe("legacy playback preference migration", () => {
  it("converts the saved display volume to backend linear volume", () => {
    const raw = JSON.stringify({
      state: {
        volume: 0.5,
        previousVolume: 0.8,
        isMuted: false,
        shuffle: true,
        repeatMode: "all",
      },
    });

    expect(parseLegacyPlaybackPreferences(raw, true)).toEqual({
      volume: 0.125,
      isMuted: false,
      previousVolume: 0.5120000000000001,
      shuffle: true,
      repeatMode: "all",
    });
  });

  it("preserves the previous audible level when migrating muted state", () => {
    const raw = JSON.stringify({
      state: { volume: 0, previousVolume: 0.4, isMuted: true },
    });

    expect(parseLegacyPlaybackPreferences(raw, false)).toMatchObject({
      volume: 0,
      isMuted: true,
      previousVolume: 0.4,
    });
  });

  it("converts a previous volume under the new curve when muted", () => {
    // Natural display 0.8 is backend 0.512; under Linear that amplitude is
    // shown at 0.512, and converting back restores the same loudness.
    const backendPreviousVolume = displayToBackendVolume(0.8, true);
    expect(backendPreviousVolume).toBeCloseTo(0.512);
    expect(backendToDisplayVolume(backendPreviousVolume, false)).toBeCloseTo(
      0.512,
    );
    expect(backendToDisplayVolume(backendPreviousVolume, true)).toBeCloseTo(
      0.8,
    );
    // A zero previous volume stays zero under either curve.
    expect(displayToBackendVolume(0, true)).toBe(0);
    expect(backendToDisplayVolume(0, false)).toBe(0);
  });

  it("ignores malformed or unrelated persisted state", () => {
    expect(parseLegacyPlaybackPreferences("{", false)).toBeNull();
    expect(
      parseLegacyPlaybackPreferences(
        JSON.stringify({ state: { theme: "dark" } }),
        false,
      ),
    ).toBeNull();
  });
});

describe("volume curve conversions", () => {
  it("is the identity for the linear curve", () => {
    for (const value of [0, 0.125, 0.5, 1]) {
      expect(displayToBackendVolume(value, false)).toBe(value);
      expect(backendToDisplayVolume(value, false)).toBe(value);
    }
  });

  it("cubes display volumes and cube-roots backend amplitudes for Natural", () => {
    expect(displayToBackendVolume(0, true)).toBe(0);
    expect(displayToBackendVolume(0.5, true)).toBe(0.125);
    expect(displayToBackendVolume(1, true)).toBe(1);
    expect(backendToDisplayVolume(0, true)).toBe(0);
    expect(backendToDisplayVolume(0.125, true)).toBeCloseTo(0.5);
    expect(backendToDisplayVolume(1, true)).toBe(1);
  });

  it("round-trips display volumes under both curves", () => {
    for (const exponentialVolume of [false, true]) {
      for (const displayVolume of [0, 0.125, 0.5, 0.8, 1]) {
        const backendVolume = displayToBackendVolume(
          displayVolume,
          exponentialVolume,
        );
        expect(
          backendToDisplayVolume(backendVolume, exponentialVolume),
        ).toBeCloseTo(displayVolume);
      }
    }
  });

  it("preserves the backend amplitude when switching curves", () => {
    // Natural 50% display is a 0.125 backend amplitude, shown as 0.125
    // on the Linear slider; Linear 0.125 is shown as 0.5 on Natural.
    const backendFromNatural = displayToBackendVolume(0.5, true);
    expect(backendFromNatural).toBe(0.125);
    expect(backendToDisplayVolume(backendFromNatural, false)).toBe(0.125);

    const backendFromLinear = displayToBackendVolume(0.125, false);
    expect(backendFromLinear).toBe(0.125);
    expect(backendToDisplayVolume(backendFromLinear, true)).toBeCloseTo(0.5);

    // The endpoints are fixed points of both curves.
    for (const value of [0, 1]) {
      expect(backendToDisplayVolume(value, true)).toBe(value);
      expect(backendToDisplayVolume(value, false)).toBe(value);
    }
  });

  it("clamps out-of-range inputs to the unit interval", () => {
    expect(displayToBackendVolume(2, true)).toBe(1);
    expect(displayToBackendVolume(-1, false)).toBe(0);
    expect(backendToDisplayVolume(2, true)).toBe(1);
    expect(backendToDisplayVolume(-1, false)).toBe(0);
  });
});
