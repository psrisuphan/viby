import assert from "node:assert/strict";
import { test } from "node:test";
import { compareDiagnostics } from "./biome-budget.mjs";

const budgets = { "src/old.ts": { format: 1 } };
const finding = (path, category = "format") => ({
  location: { path },
  category,
});

test("moving a violation to a clean file fails even at the same total", () => {
  const result = compareDiagnostics([finding("src/new.ts")], budgets);
  assert.equal(result.allowedTotal, 1);
  assert.deepEqual(result.regressions, [
    { file: "src/new.ts", category: "format", actual: 1, allowed: 0 },
  ]);
});

test("counts by rule and normalizes Windows reporter paths", () => {
  const result = compareDiagnostics(
    [
      finding(".\\src\\old.ts"),
      finding("src/old.ts"),
      finding("src/old.ts", "lint/x"),
    ],
    budgets,
  );
  assert.deepEqual(result.regressions, [
    { file: "src/old.ts", category: "format", actual: 2, allowed: 1 },
    { file: "src/old.ts", category: "lint/x", actual: 1, allowed: 0 },
  ]);
});

test("allows improvements and rejects malformed reports or budgets", () => {
  assert.deepEqual(compareDiagnostics([], budgets).regressions, []);
  assert.throws(
    () => compareDiagnostics([finding(null)], budgets),
    /file path/,
  );
  assert.throws(
    () => compareDiagnostics([], { file: { format: -1 } }),
    /budget/,
  );
});
