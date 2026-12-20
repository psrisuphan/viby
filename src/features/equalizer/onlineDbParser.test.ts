import { describe, expect, it, vi } from "vitest";
import { parseDatabaseTexts } from "./onlineDbParser";

describe("parseDatabaseTexts", () => {
  it("parses and flattens valid curve and manifest payloads", () => {
    const payload = parseDatabaseTexts(
      JSON.stringify({
        meta: { frequencies: [20, 1000] },
        curves: {
          "source::Headphone A": { d: [1, 2] },
          malformed: { d: [1, "bad"] },
        },
      }),
      JSON.stringify({
        iems: { "source::Headphone A": { price: 100 } },
      }),
    );

    expect(payload).toEqual({
      frequencies: [20, 1000],
      manifest: { iems: { "source::Headphone A": { price: 100 } } },
      curves: [["source::Headphone A", [1, 2]]],
    });
  });

  it("rejects invalid JSON and malformed database shapes", () => {
    expect(() => parseDatabaseTexts("{bad", "{}")).toThrow();
    expect(() =>
      parseDatabaseTexts(
        JSON.stringify({ meta: { frequencies: [] }, curves: {} }),
        JSON.stringify({ iems: {} }),
      ),
    ).toThrow("frequencies are missing or invalid");
    expect(() =>
      parseDatabaseTexts(
        JSON.stringify({
          meta: { frequencies: [20] },
          curves: { valid: { d: [1] } },
        }),
        "{}",
      ),
    ).toThrow("missing measurements");
  });
});

it("pass2 reject a curve whose values cannot align with the frequency axis", () => {
  expect(() =>
    parseDatabaseTexts(
      JSON.stringify({
        meta: { frequencies: [20, 1000, 20000] },
        curves: { "s::A": { d: [1] } },
      }),
      JSON.stringify({ iems: { "s::A": {} } }),
    ),
  ).toThrow();
});

describe("curve alignment validation", () => {
  it("rejects non-positive or non-increasing frequencies", () => {
    const manifest = JSON.stringify({ iems: { "s::A": {} } });
    for (const frequencies of [
      [0, 1000],
      [-20, 1000],
      [1000, 20],
      [20, 20],
    ]) {
      expect(() =>
        parseDatabaseTexts(
          JSON.stringify({
            meta: { frequencies },
            curves: { "s::A": { d: [1, 2] } },
          }),
          manifest,
        ),
      ).toThrow("positive and strictly increasing");
    }
  });

  it("excludes misaligned curves from the payload and manifest", () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const payload = parseDatabaseTexts(
      JSON.stringify({
        meta: { frequencies: [20, 1000] },
        curves: {
          "s::Good": { d: [1, 2] },
          "s::Short": { d: [1] },
          "s::Long": { d: [1, 2, 3] },
        },
      }),
      JSON.stringify({
        iems: {
          "s::Good": { price: 10 },
          "s::Short": {},
          "s::Long": {},
          "s::Missing": {},
        },
      }),
    );

    expect(payload.curves).toEqual([["s::Good", [1, 2]]]);
    expect(payload.manifest).toEqual({
      iems: { "s::Good": { price: 10 } },
    });
    expect(warn).toHaveBeenCalledWith(expect.stringContaining("Skipped 2"));
    expect(warn).toHaveBeenCalledWith(expect.stringContaining("Excluded 3"));
    warn.mockRestore();
  });

  it("rejects when no manifest entry has a usable curve", () => {
    expect(() =>
      parseDatabaseTexts(
        JSON.stringify({
          meta: { frequencies: [20, 1000] },
          curves: { "s::A": { d: [1, 2] } },
        }),
        JSON.stringify({ iems: { "s::Other": {} } }),
      ),
    ).toThrow("no usable curves");
  });
});
