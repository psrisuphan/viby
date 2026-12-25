import { expect, it } from "vitest";
import { moveRowsBy, moveRowsTo } from "./reorderRows";

const ids = ["a", "b", "c", "d", "e"];
const only = (...moving: string[]) => new Set(moving);

it("drops a row after the target going down and before it going up", () => {
  expect(moveRowsTo(ids, only("a"), "a", "c")?.join("")).toBe("bcade");
  expect(moveRowsTo(ids, only("d"), "d", "b")?.join("")).toBe("adbce");
});

it("moves a scattered selection as one block in its visible order", () => {
  expect(moveRowsTo(ids, only("a", "c"), "c", "d")?.join("")).toBe("bdace");
  expect(moveRowsTo(ids, only("b", "e"), "e", "a")?.join("")).toBe("beacd");
});

it("ignores drops that change nothing", () => {
  expect(moveRowsTo(ids, only("a"), "a", "a")).toBeNull();
  expect(moveRowsTo(ids, only("a", "b"), "a", "b")).toBeNull();
  expect(moveRowsTo(ids, only("a"), "a", "missing")).toBeNull();
});

it("steps rows up and down and stops at the ends", () => {
  expect(moveRowsBy(ids, only("b"), 1)?.join("")).toBe("acbde");
  expect(moveRowsBy(ids, only("b", "c"), -1)?.join("")).toBe("bcade");
  expect(moveRowsBy(ids, only("a"), -1)).toBeNull();
  expect(moveRowsBy(ids, only("d", "e"), 1)).toBeNull();
});
