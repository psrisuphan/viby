import type { PeqBand } from "../settings/settingsStore";

interface ParsedAutoEq {
  preamp: number;
  bands: PeqBand[];
  /** Type names of filters that were left out because Viby can't play them. */
  unsupportedTypes: string[];
}

const PEAK = 0;
const LOW_SHELF = 1;
const HIGH_SHELF = 2;
const LOW_PASS = 3;
const HIGH_PASS = 4;

// Names used by Equalizer APO, REW, AutoEq and squig.link exports.
const FILTER_TYPES = new Map<string, PeqBand["filterType"]>([
  ["PK", PEAK],
  ["PEQ", PEAK],
  ["LS", LOW_SHELF],
  ["LSC", LOW_SHELF],
  ["LSQ", LOW_SHELF],
  ["HS", HIGH_SHELF],
  ["HSC", HIGH_SHELF],
  ["HSQ", HIGH_SHELF],
  ["LP", LOW_PASS],
  ["LPQ", LOW_PASS],
  ["HP", HIGH_PASS],
  ["HPQ", HIGH_PASS],
]);

export function parseAutoEqFilters(text: string): ParsedAutoEq {
  const lines = text.split("\n");
  let preamp = 0;
  const bands: PeqBand[] = [];
  const unsupportedTypes: string[] = [];

  for (let line of lines) {
    line = line.trim();
    if (!line) continue;

    if (line.toLowerCase().startsWith("preamp:")) {
      const parts = line.split(":");
      if (parts[1]) {
        const value = Number.parseFloat(parts[1].trim());
        if (!Number.isNaN(value)) preamp = value;
      }
      continue;
    }

    if (!line.toLowerCase().startsWith("filter")) continue;

    const parts = line.split(":");
    if (!parts[1]) continue;

    const tokens = parts[1].trim().split(/\s+/);
    const enabled = tokens[0]?.toUpperCase() === "ON";
    const typeToken = tokens[1]?.toUpperCase();
    // REW writes unused slots as "None".
    if (!typeToken || typeToken === "NONE") continue;
    const filterType = FILTER_TYPES.get(typeToken);
    if (filterType === undefined) {
      unsupportedTypes.push(typeToken);
      continue;
    }

    const freq = readNumberAfter(tokens, "fc", 1000);
    const gain = readNumberAfter(tokens, "gain", 0);
    const q = readNumberAfter(tokens, "q", defaultQ(tokens, filterType, gain));

    bands.push({ enabled, filterType, freq, gain, q });
  }

  return { preamp, bands, unsupportedTypes };
}

/** Q for a filter line that gives its width another way, or not at all. */
function defaultQ(
  tokens: string[],
  filterType: PeqBand["filterType"],
  gain: number,
): number {
  const octaves = readNumberAfter(tokens, "oct", 0);
  if (octaves > 0) return 0.5 / Math.sinh((Math.LN2 / 2) * octaves);
  if (filterType === PEAK) return 1;

  // "LSC 6 dB Fc ..." gives the shelf slope in dB per octave.
  const slope = Number.parseFloat(tokens[2] ?? "") / 12;
  if (slope > 0 && (filterType === LOW_SHELF || filterType === HIGH_SHELF)) {
    const a = 10 ** (gain / 40);
    const inverseQSquared = (a + 1 / a) * (1 / slope - 1) + 2;
    if (inverseQSquared > 0) return 1 / Math.sqrt(inverseQSquared);
  }
  return Math.SQRT1_2;
}

function readNumberAfter(
  tokens: string[],
  key: string,
  fallback: number,
): number {
  const index = tokens.findIndex((token) => token.toLowerCase() === key);
  if (index === -1 || !tokens[index + 1]) return fallback;

  const value = Number.parseFloat(tokens[index + 1]);
  return Number.isNaN(value) ? fallback : value;
}
