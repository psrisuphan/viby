import assert from "node:assert/strict";
import { test } from "node:test";
import {
  collectSamples,
  parseArguments,
  parseSample,
  summarizeSamples,
} from "./sample-native-resources.mjs";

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

test("validates duration and unique numeric PIDs", () => {
  assert.deepEqual(parseArguments(["30", "123", "456"]), {
    seconds: 30,
    pids: [123, 456],
  });
  assert.deepEqual(parseArguments(["1.5", "7"]), {
    seconds: 1.5,
    pids: [7],
  });
  for (const args of [
    [],
    ["0", "7"],
    ["301", "7"],
    ["30"],
    ["30", "0"],
    ["30", "07"],
    ["30", "7", "7"],
    ["30", "abc"],
  ]) {
    assert.throws(() => parseArguments(args), /Usage/);
  }
});

test("collects samples across the interval instead of only endpoints", async () => {
  let nowMs = 0;
  let sampleIndex = 0;
  const snapshots = [
    [{ pid: 7, rssKiB: 100, cpuSeconds: 0 }],
    [{ pid: 7, rssKiB: 150, cpuSeconds: 0.1 }],
    [{ pid: 7, rssKiB: 500, cpuSeconds: 0.15 }],
    [{ pid: 7, rssKiB: 120, cpuSeconds: 0.2 }],
  ];
  const samples = await collectSamples({
    seconds: 3,
    snapshot: () => snapshots[sampleIndex++],
    now: () => nowMs,
    sleep: async (ms) => {
      nowMs += ms;
    },
  });
  assert.equal(samples.length, 4);
  assert.deepEqual(
    samples.map((sample) => sample.elapsedSeconds),
    [0, 1, 2, 3],
  );
});

test("reports peak RSS and peak interval CPU detected between endpoints", () => {
  const pids = [7];
  const samples = [
    {
      elapsedSeconds: 0,
      processes: [{ pid: 7, rssKiB: 100, cpuSeconds: 0 }],
    },
    {
      elapsedSeconds: 1,
      processes: [{ pid: 7, rssKiB: 150, cpuSeconds: 0.1 }],
    },
    {
      elapsedSeconds: 2,
      processes: [{ pid: 7, rssKiB: 500, cpuSeconds: 0.15 }],
    },
    {
      elapsedSeconds: 3,
      processes: [{ pid: 7, rssKiB: 120, cpuSeconds: 0.2 }],
    },
  ];
  const [summary] = summarizeSamples(pids, samples, 3);
  assert.equal(summary.startRssKiB, 100);
  assert.equal(summary.endRssKiB, 120);
  assert.equal(summary.peakRssKiB, 500);
  assert.ok(Math.abs(summary.meanCpuPercentOfOneCore - 6.6666667) < 0.001);
  assert.equal(summary.maxCpuPercentOfOneCore, 10);
});

test("rejects non-monotonic CPU or timestamp samples", () => {
  const samples = [
    {
      elapsedSeconds: 0,
      processes: [{ pid: 7, rssKiB: 100, cpuSeconds: 1 }],
    },
    {
      elapsedSeconds: 1,
      processes: [{ pid: 7, rssKiB: 100, cpuSeconds: 0.5 }],
    },
  ];
  assert.throws(
    () => summarizeSamples([7], samples, 1),
    /CPU time decreased for PID 7/,
  );
  const frozen = [
    {
      elapsedSeconds: 0,
      processes: [{ pid: 7, rssKiB: 100, cpuSeconds: 0 }],
    },
    {
      elapsedSeconds: 0,
      processes: [{ pid: 7, rssKiB: 100, cpuSeconds: 0.1 }],
    },
  ];
  assert.throws(
    () => summarizeSamples([7], frozen, 1),
    /timestamps must increase/,
  );
  assert.throws(() => summarizeSamples([7], [samples[0]], 1), /two samples/);
});
