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

export function isValidFrequencyAxis(frequencies: number[]): boolean {
  return frequencies.every(
    (frequency, index) =>
      frequency > 0 && (index === 0 || frequency > frequencies[index - 1]),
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
  if (!isValidFrequencyAxis(value.meta.frequencies)) {
    throw new Error(
      "Invalid database format: frequencies must be positive and strictly increasing",
    );
  }

  const frequencies = value.meta.frequencies;
  const curves: Record<string, { d: number[] }> = {};
  let skippedCount = 0;
  for (const [key, curve] of Object.entries(value.curves)) {
    if (
      !isRecord(curve) ||
      !isFiniteNumberArray(curve.d) ||
      curve.d.length !== frequencies.length
    ) {
      skippedCount += 1;
      continue;
    }
    curves[key] = { d: curve.d };
  }
  if (Object.keys(curves).length === 0) {
    throw new Error("Invalid database format: no valid curves found");
  }
  if (skippedCount > 0) {
    console.warn(
      `Skipped ${skippedCount} invalid or misaligned online database curves`,
    );
  }

  return { meta: { frequencies }, curves };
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

  const usableKeys = new Set(Object.keys(data.curves));
  const manifestEntries = isRecord(manifest.iems)
    ? Object.entries(manifest.iems)
    : [];
  const usableManifestEntries = manifestEntries.filter(([key]) =>
    usableKeys.has(key),
  );
  if (usableManifestEntries.length === 0) {
    throw new Error("Invalid database format: no usable curves found");
  }
  const excludedManifestCount =
    manifestEntries.length - usableManifestEntries.length;
  if (excludedManifestCount > 0) {
    console.warn(
      `Excluded ${excludedManifestCount} online database manifest entries without a usable curve`,
    );
  }

  return {
    frequencies: data.meta.frequencies,
    manifest: {
      ...manifest,
      iems: Object.fromEntries(usableManifestEntries),
    },
    curves: Object.entries(data.curves).map(([key, curve]) => [key, curve.d]),
  };
}
