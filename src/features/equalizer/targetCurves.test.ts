// @ts-expect-error Node types are only needed by Vitest, not the browser build.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import {
  BUNDLED_TARGET_CURVES,
  getTargetCurveGroup,
  isImportedTargetCurve,
} from "./targetCurves";

describe("getTargetCurveGroup", () => {
  it.each([
    ["Harman IE 2019", "ie"],
    ["IEF Preference 2025", "ie"],
    ["HiFiEndgame", "ie"],
    ["Harman OE 2018", "oe"],
    ["PEQdB Diamond β", "other"],
  ])("puts the bundled %s curve in the %s group", (name, group) => {
    expect(getTargetCurveGroup(name)).toBe(group);
  });

  it.each([
    ["my_ie_target", "ie"],
    ["Target (IE)", "ie"],
    ["IE2019", "ie"],
    ["oe-custom", "oe"],
    ["Diffuse Field", "other"],
    ["My IEF Copy", "other"],
    ["Phoebe", "other"],
    ["Série", "other"],
  ])("puts the imported %s curve in the %s group", (name, group) => {
    expect(getTargetCurveGroup(name)).toBe(group);
  });
});

describe("isImportedTargetCurve", () => {
  it("lists exactly the curves embedded in the backend", () => {
    const rust: string = readFileSync(
      new URL(
        "../../../src-tauri/src/audio/embedded_curves.rs",
        import.meta.url,
      ),
      "utf8",
    );
    const embedded = [...rust.matchAll(/name: "([^"]+)"/g)].map((m) => m[1]);
    expect([...BUNDLED_TARGET_CURVES.keys()].sort()).toEqual(embedded.sort());
  });

  it("treats every other name as imported", () => {
    expect(isImportedTargetCurve("Harman IE 2019")).toBe(false);
    expect(isImportedTargetCurve("My IE Target")).toBe(true);
    // Listed by the backend only when it differs from the bundled β curve.
    expect(isImportedTargetCurve("PEQdB Diamond Beta")).toBe(true);
  });
});
