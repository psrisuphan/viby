// @vitest-environment jsdom
import { cleanup, render } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

vi.mock("../../infrastructure/ipc/tauri", () => ({
  calculateEqResponseBackend: vi.fn(),
}));

import MatchGraph from "./MatchGraph";
import { RESPONSE_FREQS } from "./useEqResponse";

afterEach(cleanup);

// Harman's in-ear target drops about 40 dB between 17.6 and 20 kHz.
const flat = RESPONSE_FREQS.map(() => 0);
const plunging = RESPONSE_FREQS.map((freq) => (freq > 16_000 ? -40 : 0));

function afterCurve(plain: boolean) {
  const { container } = render(
    <MatchGraph
      curves={{ before: flat, target: plunging, after: flat }}
      difference
      plain={plain}
    />,
  );
  const d =
    container.querySelector(".mg-curve--after")?.getAttribute("d") ?? "";
  return d
    .slice(1)
    .split("L")
    .map((point) => point.split(" ").map(Number));
}

it("leaves the end of the treble out of the simple graph only", () => {
  const simple = afterCurve(true);
  expect(simple.every(([, y]) => y === 140)).toBe(true);
  // The line still reaches the right edge.
  expect(simple[simple.length - 1][0]).toBeGreaterThan(990);

  const advanced = afterCurve(false);
  expect(advanced[advanced.length - 1][0]).toBe(1000);
  expect(advanced[advanced.length - 1][1]).toBeLessThan(0);
});
