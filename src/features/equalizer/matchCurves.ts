import type { TargetCurve } from "../../infrastructure/ipc/tauri";
import { interpolateEqCurveDb } from "./curveMath";
import { RESPONSE_FREQS } from "./useEqResponse";

const mean = (values: number[]) =>
  values.reduce((sum, value) => sum + value, 0) / values.length;

const averageBetween = (values: number[], low: number, high: number) =>
  mean(
    values.filter(
      (_, i) => RESPONSE_FREQS[i] >= low && RESPONSE_FREQS[i] < high,
    ),
  );

export interface MatchCurves {
  before: number[] | null;
  target: number[] | null;
  after: number[] | null;
}

/**
 * The curves to compare, sampled at `RESPONSE_FREQS`. A match only cares about
 * the shape, so before and after are moved to the target's overall level.
 * Otherwise a loudness difference would look like a tuning mistake.
 */
export function getMatchCurves(
  measurement: TargetCurve | undefined,
  target: TargetCurve | undefined,
  responseDb: number[],
): MatchCurves {
  const sample = (curve: TargetCurve) =>
    RESPONSE_FREQS.map((freq) => interpolateEqCurveDb(curve.points, freq));
  const targetDb = target ? sample(target) : null;
  if (!measurement)
    return { before: null, target: targetDb, after: responseDb };

  const level = (values: number[]) => {
    const offset = targetDb
      ? averageBetween(
          values.map((db, i) => db - targetDb[i]),
          100,
          10_000,
        )
      : 0;
    return values.map((db) => db - offset);
  };
  const before = sample(measurement);
  return {
    before: level(before),
    target: targetDb,
    after: level(before.map((db, i) => db + responseDb[i])),
  };
}

/** One plain sentence about what the filters change. */
export function describeChange(responseDb: number[]): string {
  const overall = mean(responseDb);
  const changes = (
    [
      ["bass", 20, 250],
      ["vocals", 250, 4000],
      ["treble", 4000, 16_000],
    ] as const
  )
    .map(([name, low, high]) => ({
      name,
      change: averageBetween(responseDb, low, high) - overall,
    }))
    .filter(({ change }) => Math.abs(change) > 0.6)
    .map(({ name, change }) => `${change > 0 ? "stronger" : "softer"} ${name}`);
  if (changes.length === 0) return "Small dips and peaks are evened out.";
  const last = changes.pop();
  return `You should hear ${changes.length > 0 ? `${changes.join(", ")} and ` : ""}${last}.`;
}
