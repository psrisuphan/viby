import { describe, expect, it } from "vitest";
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
