import { describe, expect, it } from "vitest";
import { interpolateEqCurveDb, normalizeEqCurveAt1k } from "./curveMath";

describe("equalizer curve math", () => {
  it("interpolates linearly and clamps to endpoint values", () => {
    const points: [number, number][] = [
      [100, -4],
      [1000, 2],
      [10000, 8],
    ];

    expect(interpolateEqCurveDb([], 1000)).toBe(0);
    expect(interpolateEqCurveDb(points, 20)).toBe(-4);
    expect(interpolateEqCurveDb(points, 550)).toBe(-1);
    expect(interpolateEqCurveDb(points, 1000)).toBe(2);
    expect(interpolateEqCurveDb(points, 20000)).toBe(8);
  });

  it("sorts and normalizes curve points to 0 dB at 1 kHz without mutating input", () => {
    const points: [number, number][] = [
      [2000, 7],
      [500, 1],
      [1500, 5],
    ];

    expect(normalizeEqCurveAt1k(points)).toEqual([
      [500, -2],
      [1500, 2],
      [2000, 4],
    ]);
    expect(points).toEqual([
      [2000, 7],
      [500, 1],
      [1500, 5],
    ]);
    expect(interpolateEqCurveDb(normalizeEqCurveAt1k(points), 1000)).toBe(0);
  });

  it("normalizes curves that do not span 1 kHz using the nearest endpoint", () => {
    expect(
      normalizeEqCurveAt1k([
        [100, 4],
        [500, 6],
      ]),
    ).toEqual([
      [100, -2],
      [500, 0],
    ]);
  });
});
