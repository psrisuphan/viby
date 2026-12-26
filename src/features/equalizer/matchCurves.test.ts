import { describe, expect, it } from "vitest";
import { describeChange, getMatchCurves } from "./matchCurves";
import { getSoundsFor } from "./soundStyles";
import { RESPONSE_FREQS } from "./useEqResponse";

const flat = (name: string, db: number) => ({
  name,
  points: [
    [20, db],
    [20_000, db],
  ] as [number, number][],
});

describe("match curves", () => {
  it("compares shapes, not overall loudness", () => {
    const response = RESPONSE_FREQS.map(() => -6);
    const curves = getMatchCurves(flat("h", 5), flat("t", 0), response);
    for (const values of [curves.before, curves.after, curves.target]) {
      expect(values?.every((db) => Math.abs(db) < 1e-9)).toBe(true);
    }
  });

  it("describes what the filters change", () => {
    expect(describeChange(RESPONSE_FREQS.map(() => 3))).toBe(
      "Small dips and peaks are evened out.",
    );
    expect(
      describeChange(RESPONSE_FREQS.map((freq) => (freq < 250 ? 6 : 0))),
    ).toBe("You should hear stronger bass, softer vocals and softer treble.");
  });

  it("lists the sounds for one kind, Viby's own first", () => {
    const names = ["A custom one", "PEQdB Diamond β", "Harman OE 2018"];
    expect(getSoundsFor("ie", [...names, "Harman IE 2019"])).toEqual([
      "Harman IE 2019",
      "PEQdB Diamond β",
      "A custom one",
    ]);
    expect(getSoundsFor("oe", names)).toEqual([
      "Harman OE 2018",
      "A custom one",
    ]);
  });
});
