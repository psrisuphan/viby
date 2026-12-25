// @ts-expect-error Node types are only needed by Vitest, not the browser build.
import { readdirSync, readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const srcUrl = new URL("../../", import.meta.url);

const sources = (readdirSync(srcUrl, { recursive: true }) as string[])
  .map((path) => path.replace(/\\/g, "/"))
  .filter((path) => /\.(css|tsx?)$/.test(path) && !/\.test\.tsx?$/.test(path))
  .map((path) => ({
    path,
    text: (readFileSync(new URL(path, srcUrl), "utf8") as string).replace(
      /\/\*[\s\S]*?\*\//g,
      "",
    ),
  }));

// CSS declarations, inline style keys and setProperty() calls.
const DEFINITION =
  /(?:^|[\s{;,["'])(--[\w-]+)["']?\]?(?:\s+as\s+\w+\])?\s*:|setProperty\(\s*["'](--[\w-]+)["']/g;
// Only uses without a fallback: var(--x, fallback) is safe when undefined.
const REQUIRED_USE = /var\(\s*(--[\w-]+)\s*\)/g;

describe("CSS custom properties", () => {
  it("defines every variable that is used without a fallback", () => {
    const defined = new Set<string>();
    for (const { text } of sources) {
      for (const match of text.matchAll(DEFINITION)) {
        defined.add(match[1] ?? match[2]);
      }
    }
    expect(defined.has("--bg-primary")).toBe(true);

    const undefinedUses = sources.flatMap(({ path, text }) =>
      [...text.matchAll(REQUIRED_USE)]
        .map((match) => match[1])
        .filter((name) => !defined.has(name))
        .map((name) => `${path}: ${name}`),
    );
    expect(undefinedUses).toEqual([]);
  });

  it("softens the largest shadow wherever a theme softens the others", () => {
    const themes = sources.find(({ path }) => path.endsWith("/themes.css"));
    const blocks = themes?.text.split("}") ?? [];
    const softened = blocks.filter((block) => block.includes("--shadow-lg:"));
    expect(softened.length).toBeGreaterThan(0);
    for (const block of softened) expect(block).toContain("--shadow-xl:");
  });
});
