import assert from "node:assert/strict";
import { test } from "node:test";
import { parseSample } from "./sample-native-resources.mjs";

test("parses macOS fractional and Linux long CPU times by explicit PID", () => {
  assert.deepEqual(
    parseSample(" 12 5000  0:03.25\n 123 9100  1-02:03:04\n", [123, 12]),
    [
      { pid: 123, rssKiB: 9100, cpuSeconds: 93784 },
      { pid: 12, rssKiB: 5000, cpuSeconds: 3.25 },
    ],
  );
  assert.equal(parseSample(" 42 2400 00:01:00", [42])[0].cpuSeconds, 60);
});

test("rejects missing or malformed samples rather than silently reporting zero", () => {
  assert.throws(() => parseSample(" 123 5000 00:00:00", [12]), /PID 12/);
  assert.throws(() => parseSample(" 12 ? 00:00:00", [12]), /PID 12/);
});
