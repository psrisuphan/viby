// @vitest-environment jsdom

// @ts-expect-error Node types are only needed by Vitest, not the browser build.
import { readFileSync } from "node:fs";
import { beforeAll, expect, it } from "vitest";
import { applyTheme, THEMES } from "../settings/themeStore";

beforeAll(() => {
  const style = document.createElement("style");
  const readPlayer = (name: string): string =>
    readFileSync(`src/features/playback/${name}.css`, "utf8");
  // Resolve the local import without requiring a network loader in jsdom.
  style.textContent = [
    readFileSync("src/shared/styles/design-tokens.css", "utf8"),
    readFileSync("src/shared/styles/themes.css", "utf8"),
    readPlayer("FullscreenPlayer"),
    readPlayer("MiniPlayer"),
  ]
    .join("\n")
    .replace(
      /@import ["']\.\/ArtworkPlayer\.css["'];/g,
      readPlayer("ArtworkPlayer"),
    );
  document.head.append(style);
});

function composite(css: string, background: number[]) {
  const [r, g, b, alpha = 1] = (css.match(/[\d.]+/g) ?? []).map(Number);
  return [r, g, b].map(
    (channel, i) => channel * alpha + background[i] * (1 - alpha),
  );
}

function luminance(rgb: number[]) {
  return rgb.reduce((sum, channel, i) => {
    const c = channel / 255;
    const linear = c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
    return sum + linear * [0.2126, 0.7152, 0.0722][i];
  }, 0);
}

for (const prefix of ["fs", "mini"]) {
  it.each(THEMES)(
    `$name keeps ${prefix} artwork colours local to light themes`,
    ({ id, group }) => {
      applyTheme(id);
      document.body.innerHTML = `<div class="${prefix}-player">
      <div class="${prefix}-backdrop-overlay"></div>
      <span class="${prefix}-time"></span>
      <button class="${prefix === "fs" ? "fs-ctrl-btn" : "mini-icon-btn"}"></button>
      ${
        prefix === "fs"
          ? `<div class="fs-queue-item active">
        <span class="fs-queue-title"></span>
        <span class="fs-queue-artist"></span>
      </div><span class="fs-queue-section-label"></span>`
          : '<span class="mini-artist"></span>'
      }
    </div>`;
      const player = document.body.children[0];
      const inherited = getComputedStyle(document.body).getPropertyValue(
        "--text-secondary",
      );
      if (group === "dark") {
        expect(
          getComputedStyle(player).getPropertyValue("--text-secondary"),
        ).toBe(inherited);
        expect(
          getComputedStyle(player).getPropertyValue("--player-overlay"),
        ).toBe("");
        return;
      }

      // White bounds every channel even with a transparent window over a bright desktop.
      const backdrop = composite(
        getComputedStyle(player.children[0]).backgroundColor,
        [255, 255, 255],
      );
      for (const element of player.querySelectorAll("span, button")) {
        const background = composite(
          getComputedStyle(element.parentElement ?? player).backgroundColor,
          backdrop,
        );
        const foreground = composite(
          getComputedStyle(element).color,
          background,
        );
        const ratio =
          (luminance(foreground) + 0.05) / (luminance(background) + 0.05);
        expect(ratio, element.className).toBeGreaterThanOrEqual(
          element.matches("button") ? 3 : 4.5,
        );
      }
    },
  );
}
