import { afterEach, describe, expect, it, vi } from "vitest";
import {
  downloadDatabase,
  parseCurveDatabase,
  parseManifestData,
  readBoundedResponse,
} from "./onlineDb";
import { writeDatabasePayload } from "./onlineDbStorage";

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("readBoundedResponse", () => {
  it("returns bounded content and rejects oversized streams", async () => {
    await expect(
      readBoundedResponse(new Response("curve-data"), 32),
    ).resolves.toBe("curve-data");
    await expect(
      readBoundedResponse(new Response("too-large"), 4),
    ).rejects.toThrow("50 MB");
  });
});

describe("online database validation", () => {
  it("accepts valid curves and ignores malformed entries", () => {
    expect(
      parseCurveDatabase({
        meta: { frequencies: [20, 1000] },
        curves: {
          valid: { d: [1, 2] },
          malformed: { d: [1, "bad"] },
        },
      }),
    ).toEqual({
      meta: { frequencies: [20, 1000] },
      curves: { valid: { d: [1, 2] } },
    });
  });

  it("rejects malformed database and manifest roots", () => {
    expect(() => parseCurveDatabase({ meta: {}, curves: {} })).toThrow(
      "frequencies are missing or invalid",
    );
    expect(() => parseManifestData({})).toThrow("missing measurements");
  });
});

describe("downloadDatabase alignment validation", () => {
  it("rejects misaligned curves before writing the cached database", async () => {
    const curvesPayload = {
      meta: { frequencies: [20, 1000, 20000] },
      curves: { "s::A": { d: [1] } },
    };
    const manifestPayload = { iems: { "s::A": {} } };
    vi.stubGlobal(
      "fetch",
      vi.fn((input: RequestInfo | URL) =>
        Promise.resolve(
          new Response(
            JSON.stringify(
              String(input).includes("curves.json")
                ? curvesPayload
                : manifestPayload,
            ),
          ),
        ),
      ),
    );

    await expect(
      downloadDatabase(vi.fn(), { createWorker: () => null }),
    ).rejects.toThrow("no valid curves found");
  });

  it("refuses to write an empty or misaligned payload", async () => {
    await expect(
      writeDatabasePayload({
        frequencies: [20, 1000],
        manifest: { iems: {} },
        curves: [],
      }),
    ).rejects.toThrow("no usable curves found");
    await expect(
      writeDatabasePayload({
        frequencies: [20, 1000],
        manifest: { iems: {} },
        curves: [["s::A", [1]]],
      }),
    ).rejects.toThrow("no usable curves found");
    await expect(
      writeDatabasePayload({
        frequencies: [1000, 20],
        manifest: { iems: {} },
        curves: [["s::A", [1, 2]]],
      }),
    ).rejects.toThrow("no usable curves found");
  });
});
