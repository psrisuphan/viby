export type EqCurvePoints = [number, number][];

export function interpolateEqCurveDb(
  points: EqCurvePoints,
  freq: number,
): number {
  if (points.length === 0) return 0;
  if (freq <= points[0][0]) return points[0][1];
  if (freq >= points[points.length - 1][0]) return points[points.length - 1][1];

  let low = 0;
  let high = points.length - 1;
  while (low <= high) {
    const mid = (low + high) >> 1;
    if (points[mid][0] === freq) return points[mid][1];
    if (points[mid][0] < freq) {
      low = mid + 1;
    } else {
      high = mid - 1;
    }
  }

  const p0 = points[low - 1];
  const p1 = points[low];
  if (!p0 || !p1) return 0;
  const t = (freq - p0[0]) / (p1[0] - p0[0]);
  return p0[1] + t * (p1[1] - p0[1]);
}

export function normalizeEqCurveAt1k(points: EqCurvePoints): EqCurvePoints {
  const sortedPoints = [...points].sort((a, b) => a[0] - b[0]);
  const offset = interpolateEqCurveDb(sortedPoints, 1000);
  return sortedPoints.map(
    ([freq, db]) => [freq, db - offset] as [number, number],
  );
}
