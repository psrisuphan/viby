/** Textbook EQ filters, close enough to the Rust engine to look at. */
interface Band {
  enabled: boolean;
  filter_type: number;
  freq: number;
  gain: number;
  q: number;
}

type Curve = { points: [number, number][] };

const GRAPHIC_FREQS = [32, 64, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
const RATE = 48_000;

function bandDb(band: Band, freq: number): number {
  if (!band.enabled) return 0;
  const a = 10 ** (band.gain / 40);
  const w = (2 * Math.PI * band.freq) / RATE;
  const c = Math.cos(w);
  const alpha = Math.sin(w) / 2 / band.q;
  const r = 2 * Math.sqrt(a) * alpha;
  let n: number[];
  let d: number[];
  if (band.filter_type === 0) {
    n = [1 + alpha * a, -2 * c, 1 - alpha * a];
    d = [1 + alpha / a, -2 * c, 1 - alpha / a];
  } else if (band.filter_type <= 2) {
    // A high shelf is a low shelf with the cosine terms negated.
    const s = band.filter_type === 1 ? 1 : -1;
    n = [
      a * (a + 1 - s * (a - 1) * c + r),
      s * 2 * a * (a - 1 - s * (a + 1) * c),
      a * (a + 1 - s * (a - 1) * c - r),
    ];
    d = [
      a + 1 + s * (a - 1) * c + r,
      s * -2 * (a - 1 + s * (a + 1) * c),
      a + 1 + s * (a - 1) * c - r,
    ];
  } else {
    const s = band.filter_type === 3 ? 1 : -1;
    const k = 1 - s * c;
    n = [k / 2, s * k, k / 2];
    d = [1 + alpha, -2 * c, 1 - alpha];
  }
  const z = (2 * Math.PI * freq) / RATE;
  const power = (v: number[]) =>
    (v[0] + v[1] * Math.cos(z) + v[2] * Math.cos(2 * z)) ** 2 +
    (v[1] * Math.sin(z) + v[2] * Math.sin(2 * z)) ** 2;
  return 10 * Math.log10(power(n) / power(d));
}

export function eqResponse(request: {
  frequencies?: number[];
  enabled?: boolean;
  preamp?: number;
  gains?: number[];
  bands?: Band[];
}): number[] {
  const bands =
    request.bands ??
    (request.gains ?? []).map((gain, i) => ({
      enabled: true,
      filter_type: i === 0 ? 1 : i === 9 ? 2 : 0,
      freq: GRAPHIC_FREQS[i],
      gain,
      q: i === 0 || i === 9 ? Math.SQRT1_2 : Math.SQRT2,
    }));
  return (request.frequencies ?? []).map((freq) =>
    request.enabled
      ? bands.reduce(
          (sum, band) => sum + bandDb(band, freq),
          request.preamp ?? 0,
        )
      : 0,
  );
}

function curveDb({ points }: Curve, freq: number): number {
  const next = points.findIndex(([f]) => f >= freq);
  if (next === 0) return points[0][1];
  if (next < 0) return points[points.length - 1][1];
  const [f0, db0] = points[next - 1];
  const [f1, db1] = points[next];
  return db0 + ((db1 - db0) * Math.log(freq / f0)) / Math.log(f1 / f0);
}

/** One peak filter per band, each cancelling the error at its frequency. */
export function fakeAutoEq(measurement: Curve, target: Curve, count: number) {
  const bands = Array.from({ length: count }, (_, i) => ({
    enabled: true,
    filter_type: 0,
    freq: Math.round(40 * 300 ** (i / Math.max(1, count - 1))),
    gain: 0,
    q: 1.2,
  }));
  for (let round = 0; round < 30; round++) {
    for (const band of bands) {
      const wanted =
        curveDb(target, band.freq) - curveDb(measurement, band.freq);
      const now = bands.reduce((sum, b) => sum + bandDb(b, band.freq), 0);
      const gain = band.gain + (wanted - now) * 0.5;
      band.gain = Math.round(Math.max(-12, Math.min(12, gain)) * 10) / 10;
    }
  }
  const frequencies = Array.from(
    { length: 200 },
    (_, i) => 20 * 1000 ** (i / 199),
  );
  const peak = Math.max(
    0,
    ...eqResponse({ frequencies, enabled: true, bands }),
  );
  return {
    bands: bands.map(({ filter_type, ...band }) => ({
      ...band,
      filterType: filter_type,
    })),
    preamp: -Math.ceil(peak * 10) / 10,
    loss: 0,
    maxResponseDb: peak,
  };
}
