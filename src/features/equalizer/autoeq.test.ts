import { describe, expect, it } from "vitest";
import { parseAutoEqFilters } from "./autoeq";

describe("parseAutoEqFilters", () => {
  it("should parse a standard AutoEQ export filters text correctly", () => {
    const text = `
Preamp: -9.1 dB
Filter 1: ON PK Fc 50 Hz Gain -1.96 dB Q 0.421
Filter 2: ON PK Fc 183 Hz Gain -7.43 dB Q 0.454
Filter 3: ON PK Fc 739 Hz Gain 1.92 dB Q 1.265
Filter 4: ON PK Fc 1054 Hz Gain 0.93 dB Q 1.793
Filter 5: ON HSC Fc 3832 Hz Gain 0.36 dB Q 2.856
Filter 6: ON PK Fc 5194 Hz Gain 3.05 dB Q 1.750
Filter 7: ON PK Fc 9859 Hz Gain 6.06 dB Q 1.257
Filter 8: ON LSC Fc 12200 Hz Gain 4.71 dB Q 0.400
Filter 9: ON PK Fc 12395 Hz Gain -3.63 dB Q 0.545
Filter 10: ON PK Fc 16000 Hz Gain 4.84 dB Q 0.537
`;
    const result = parseAutoEqFilters(text);

    expect(result.preamp).toBe(-9.1);
    expect(result.bands.length).toBe(10);

    // Check PK
    expect(result.bands[0]).toEqual({
      enabled: true,
      filterType: 0,
      freq: 50,
      gain: -1.96,
      q: 0.421,
    });

    // Check HSC
    expect(result.bands[4]).toEqual({
      enabled: true,
      filterType: 2,
      freq: 3832,
      gain: 0.36,
      q: 2.856,
    });

    // Check LSC
    expect(result.bands[7]).toEqual({
      enabled: true,
      filterType: 1,
      freq: 12200,
      gain: 4.71,
      q: 0.4,
    });
  });

  it.each([
    ["PK", 0],
    ["LS", 1],
    ["LSC", 1],
    ["LSQ", 1],
    ["HS", 2],
    ["HSC", 2],
    ["HSQ", 2],
    ["LP", 3],
    ["LPQ", 3],
    ["HP", 4],
    ["HPQ", 4],
  ])("imports %s as filter type %i", (name, filterType) => {
    const result = parseAutoEqFilters(
      `Filter 1: ON ${name} Fc 100 Hz Gain 3 dB Q 0.8`,
    );
    expect(result.bands).toEqual([
      { enabled: true, filterType, freq: 100, gain: 3, q: 0.8 },
    ]);
    expect(result.unsupportedTypes).toEqual([]);
  });

  it("leaves out and reports filters Viby cannot play", () => {
    const result = parseAutoEqFilters(`
Filter 1: ON PK Fc 100 Hz Gain 3 dB Q 1
Filter 2: ON NO Fc 50 Hz
Filter 3: ON AP Fc 900 Hz Q 2
Filter 4: ON None
`);
    expect(result.bands).toHaveLength(1);
    expect(result.unsupportedTypes).toEqual(["NO", "AP"]);
  });

  it("works out Q when the file gives a slope, a bandwidth or nothing", () => {
    const q = (filter: string) =>
      parseAutoEqFilters(`Filter: ON ${filter}`).bands[0].q;
    expect(q("LPQ Fc 100 Hz")).toBeCloseTo(Math.SQRT1_2);
    expect(q("LS Fc 100 Hz Gain 6 dB")).toBeCloseTo(Math.SQRT1_2);
    expect(q("LSC 12 dB Fc 100 Hz Gain 6 dB")).toBeCloseTo(Math.SQRT1_2);
    expect(q("LSC 6 dB Fc 100 Hz Gain 6 dB")).toBeLessThan(0.51);
    expect(q("PK Fc 100 Hz Gain 6 dB BW Oct 1")).toBeCloseTo(Math.SQRT2);
  });
});
