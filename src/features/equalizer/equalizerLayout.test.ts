// @ts-expect-error Node types are only needed by Vitest, not the browser build.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const css: string = readFileSync(
  new URL("./EqualizerPeqWorkspace.css", import.meta.url),
  "utf8",
);

function rule(selector: string) {
  const start = css.indexOf(`\n${selector} {`);
  expect(start, `Missing ${selector}`).toBeGreaterThanOrEqual(0);
  return css.slice(start, css.indexOf("}", start));
}

describe("PEQ workspace layout", () => {
  it("wraps the AutoEQ options instead of scrolling them out of view", () => {
    for (const selector of [
      ".eq-right-autoeq-bar",
      ".eq-right-autoeq-settings",
    ]) {
      expect(rule(selector)).toMatch(/flex-wrap:\s*wrap/);
      expect(rule(selector)).not.toMatch(/overflow/);
    }
  });

  it("keeps the pre-amp label on one line", () => {
    const label = rule(".eq-peq-preamp-row-label");
    expect(label).toMatch(/white-space:\s*nowrap/);
    expect(label).not.toMatch(/\n\s*width:/);
  });
});
