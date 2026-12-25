// @ts-expect-error Node types are only needed by Vitest, not the browser build.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { THEMES } from "../../features/settings/themeStore";

const themesCss = readFileSync(
  new URL("./themes.css", import.meta.url),
  "utf8",
);

const textTokens = [
  "text-primary",
  "text-secondary",
  "text-tertiary",
  "accent-text",
  "danger",
  "color-info",
  "color-success",
  "color-warning",
  "color-link",
] as const;

const designTokensCss = readFileSync(
  new URL("./design-tokens.css", import.meta.url),
  "utf8",
);

/** The default theme lives in :root; every other theme has its own block. */
function themeBlock(id: string) {
  const [css, selector] =
    id === "viby"
      ? [designTokensCss, ":root"]
      : [themesCss, `[data-theme="${id}"]`];
  const start = css.indexOf(selector);
  expect(start, `Missing CSS for ${id}`).toBeGreaterThanOrEqual(0);
  return css.slice(start, css.indexOf("\n}", start));
}

/** Resolves an opaque hsl() token to hex so both notations can be compared. */
function hslToHex(h: number, s: number, l: number) {
  const a = s * Math.min(l, 1 - l);
  return `#${[0, 8, 4]
    .map((n) => {
      const k = (n + h / 30) % 12;
      const value = l - a * Math.max(-1, Math.min(k - 3, 9 - k, 1));
      return Math.round(value * 255)
        .toString(16)
        .padStart(2, "0");
    })
    .join("")}`;
}

function token(block: string, name: string) {
  const hsl = block.match(
    new RegExp(`--${name}:\\s*hsl\\(([\\d.]+), ([\\d.]+)%, ([\\d.]+)%\\)`),
  );
  if (hsl) return hslToHex(+hsl[1], +hsl[2] / 100, +hsl[3] / 100);
  const value = block.match(
    new RegExp(`--${name}:\\s*(#[\\da-f]{6})`, "i"),
  )?.[1];
  if (!value) throw new Error(`Missing --${name}`);
  return value;
}

function luminance(hex: string) {
  const channels = hex
    .match(/[\da-f]{2}/gi)!
    .map((value) => Number.parseInt(value, 16) / 255);
  return channels.reduce((sum, value, index) => {
    const linear =
      value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
    return sum + linear * [0.2126, 0.7152, 0.0722][index];
  }, 0);
}

function contrast(a: string, b: string) {
  const [lighter, darker] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (lighter + 0.05) / (darker + 0.05);
}

describe("light theme contrast", () => {
  for (const theme of THEMES.filter(({ group }) => group === "light")) {
    it(`${theme.name} meets WCAG contrast targets`, () => {
      const start = themesCss.indexOf(`[data-theme="${theme.id}"]`);
      expect(start, `Missing CSS for ${theme.id}`).toBeGreaterThanOrEqual(0);
      const block = themesCss.slice(start, themesCss.indexOf("}", start));

      const background = token(block, "bg-primary");
      for (const name of textTokens) {
        expect(
          contrast(token(block, name), background),
          `${theme.name} --${name}`,
        ).toBeGreaterThanOrEqual(4.5);
      }
      expect(
        contrast(token(block, "accent"), background),
        `${theme.name} --accent`,
      ).toBeGreaterThanOrEqual(3);
      expect(
        contrast(token(block, "text-on-accent"), token(block, "accent")),
        `${theme.name} --text-on-accent`,
      ).toBeGreaterThanOrEqual(4.5);
    });
  }
});

// Muted themes whose raised surfaces are too light for a third text level:
// tertiary text there would have to be as strong as secondary text.
const TERTIARY_ELEVATED_EXCEPTIONS = [
  "catppuccin-frappe",
  "everforest",
  "one-dark-pro",
];

describe("muted text contrast", () => {
  it("covers every theme block in the stylesheet", () => {
    const ids = [...themesCss.matchAll(/^\[data-theme="([\w-]+)"\]/gm)].map(
      (match) => match[1],
    );
    expect([...new Set(ids), "viby"].sort()).toEqual(
      THEMES.map(({ id }) => id).sort(),
    );
  });

  for (const theme of THEMES) {
    it(`${theme.name} keeps secondary and tertiary text readable`, () => {
      const block = themeBlock(theme.id);
      for (const name of ["text-secondary", "text-tertiary"]) {
        for (const surface of ["bg-primary", "bg-secondary"]) {
          expect(
            contrast(token(block, name), token(block, surface)),
            `${theme.name} --${name} on --${surface}`,
          ).toBeGreaterThanOrEqual(4.5);
        }
      }
    });
  }

  for (const theme of THEMES.filter(({ group }) => group === "dark")) {
    it(`${theme.name} keeps three distinct text levels`, () => {
      const block = themeBlock(theme.id);
      const on = (name: string, surface: string) =>
        contrast(token(block, name), token(block, surface));

      expect(on("text-secondary", "bg-elevated")).toBeGreaterThanOrEqual(4.5);
      if (!TERTIARY_ELEVATED_EXCEPTIONS.includes(theme.id)) {
        expect(on("text-tertiary", "bg-elevated")).toBeGreaterThanOrEqual(4.5);
      }
      const [primary, secondary, tertiary] = [
        "text-primary",
        "text-secondary",
        "text-tertiary",
      ].map((name) => on(name, "bg-primary"));
      expect(secondary / tertiary).toBeGreaterThanOrEqual(1.18);
      expect(primary / secondary).toBeGreaterThanOrEqual(1.15);
    });
  }
});

/** Declarations of one rule in a stylesheet under src/features. */
function featureRule(file: string, selector: string) {
  const css = readFileSync(
    new URL(`../../features/${file}`, import.meta.url),
    "utf8",
  ) as string;
  const start = css.indexOf(`\n${selector} {`);
  expect(start, `Missing ${selector}`).toBeGreaterThanOrEqual(0);
  return css.slice(start, css.indexOf("}", start));
}

describe("off switches", () => {
  it.each([
    ["settings/SettingsModal.css", ".settings-switch"],
    ["equalizer/EqualizerGraphic.css", ".eq-switch"],
    ["equalizer/TrackGraphicEqModal.css", ".track-eq-toggle"],
  ])("%s outlines the track in a readable color", (file, prefix) => {
    expect(featureRule(file, `${prefix}-track`)).toContain(
      "border: 1px solid var(--text-tertiary)",
    );
    const root = prefix === ".track-eq-toggle" ? `${prefix}-switch` : prefix;
    expect(featureRule(file, `${root}:hover ${prefix}-track`)).toContain(
      "border-color: var(--text-secondary)",
    );
  });

  it("has at least 3:1 track contrast on every surface of every theme", () => {
    for (const theme of THEMES) {
      const block = themeBlock(theme.id);
      for (const surface of ["bg-primary", "bg-secondary", "bg-elevated"]) {
        expect(
          contrast(token(block, "text-tertiary"), token(block, surface)),
          `${theme.name} on --${surface}`,
        ).toBeGreaterThanOrEqual(3);
      }
    }
  });
});

describe("theme picker", () => {
  it("lets columns shrink below the longest theme name", () => {
    expect(
      featureRule("settings/ThemePicker.css", ".theme-group-grid"),
    ).toContain("repeat(4, minmax(0, 1fr))");
    expect(
      featureRule("settings/ThemePicker.css", ".theme-swatch-name"),
    ).toMatch(/text-overflow: ellipsis/);
  });
});
