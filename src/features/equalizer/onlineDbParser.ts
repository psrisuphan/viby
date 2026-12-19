export interface CurveDatabase {
  meta: { frequencies: number[] };
  curves: Record<string, { d: number[] }>;
}

export interface OnlineDatabasePayload {
  frequencies: number[];
  manifest: Record<string, unknown>;
  curves: Array<[string, number[]]>;
}

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

export function isFiniteNumberArray(value: unknown): value is number[] {
  return (
    Array.isArray(value) &&
    value.length > 0 &&
    value.every((item) => typeof item === "number" && Number.isFinite(item))
  );
}

export function parseCurveDatabase(value: unknown): CurveDatabase {
  if (!isRecord(value) || !isRecord(value.meta) || !isRecord(value.curves)) {
    throw new Error("Invalid database format: missing meta or curves");
  }

  if (!isFiniteNumberArray(value.meta.frequencies)) {
    throw new Error(
      "Invalid database format: frequencies are missing or invalid",
    );
  }

  const curves: Record<string, { d: number[] }> = {};
  for (const [key, curve] of Object.entries(value.curves)) {
    if (!isRecord(curve) || !isFiniteNumberArray(curve.d)) continue;
    curves[key] = { d: curve.d };
  }
  if (Object.keys(curves).length === 0) {
    throw new Error("Invalid database format: no valid curves found");
  }

  return { meta: { frequencies: value.meta.frequencies }, curves };
}

export function parseManifestData(value: unknown): Record<string, unknown> {
  if (!isRecord(value) || !isRecord(value.iems)) {
    throw new Error("Invalid database manifest: missing measurements");
  }
  return value;
}

export function parseDatabaseTexts(
  curvesText: string,
  manifestText: string,
): OnlineDatabasePayload {
  const rawData: unknown = JSON.parse(curvesText);
  const rawManifest: unknown = JSON.parse(manifestText);
  const data = parseCurveDatabase(rawData);
  const manifest = parseManifestData(rawManifest);

  return {
    frequencies: data.meta.frequencies,
    manifest,
    curves: Object.entries(data.curves).map(([key, curve]) => [key, curve.d]),
  };
}
