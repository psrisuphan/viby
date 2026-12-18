import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { test } from "node:test";
import { runMemoryBenchmark } from "./measure-memory.mjs";

function fakeBenchmarkHarness({ waitForPreview } = {}) {
  const events = [];
  const preview = {
    exitCode: null,
    kill(signal) {
      events.push(["preview.kill", signal]);
    },
  };
  const chrome = {
    pid: 1234,
    exitCode: null,
    kill(signal) {
      events.push(["chrome.kill", signal]);
    },
  };
  let spawnCount = 0;
  const spawnedCommands = [];
  return {
    events,
    spawnedCommands,
    options: {
      appDir: "/tmp/viby-app",
      createProfile: async () => {
        events.push(["createProfile"]);
        return "/tmp/viby-profile";
      },
      spawnProcess: (command) => {
        spawnedCommands.push(command);
        const child = spawnCount === 0 ? preview : chrome;
        spawnCount += 1;
        return child;
      },
      waitForPreviewProcess:
        waitForPreview ??
        (async () => {
          events.push(["preview.ready"]);
        }),
      waitForMeasurement: async () => {},
      measureProcesses: async (pid) => {
        events.push(["measure", pid]);
        return [];
      },
      log: (output) => events.push(["log", output]),
    },
  };
}

test("benchmark cleanup failure is reported without replacing the benchmark error", async () => {
  const benchmarkError = new Error("benchmark failed");
  const reported = [];
  const { events, spawnedCommands, options } = fakeBenchmarkHarness({
    waitForPreview: async () => {
      throw benchmarkError;
    },
  });
  await assert.rejects(
    () =>
      runMemoryBenchmark({
        ...options,
        cleanup: {
          remove: async (directory) => {
            events.push(["remove", directory]);
            throw new Error("profile is busy");
          },
          reportError: (...args) => reported.push(args),
        },
      }),
    (error) => error === benchmarkError,
  );
  assert.deepEqual(spawnedCommands, ["npm"]);
  assert.deepEqual(events, [
    ["createProfile"],
    ["preview.kill", "SIGTERM"],
    ["remove", "/tmp/viby-profile"],
  ]);
  assert.equal(reported.length, 1);
  assert.match(reported[0][0], /Could not remove the browser profile/);
  assert.match(reported[0][1].message, /profile is busy/);
});

test("successful benchmark kills helpers and cleans up the profile", async () => {
  const reported = [];
  const { events, spawnedCommands, options } = fakeBenchmarkHarness();
  await runMemoryBenchmark({
    ...options,
    cleanup: {
      remove: async (directory) => {
        events.push(["remove", directory]);
      },
      reportError: (...args) => reported.push(args),
    },
  });
  assert.deepEqual(spawnedCommands, ["npm", "google-chrome"]);
  assert.deepEqual(
    events.map(([kind]) => kind),
    [
      "createProfile",
      "preview.ready",
      "measure",
      "log",
      "chrome.kill",
      "preview.kill",
      "remove",
    ],
  );
  assert.deepEqual(
    events.find(([kind]) => kind === "remove"),
    ["remove", "/tmp/viby-profile"],
  );
  const result = JSON.parse(events.find(([kind]) => kind === "log")[1]);
  assert.equal(result.appDir, "/tmp/viby-app");
  assert.equal(result.chromeTreeProcessCount, 0);
  assert.deepEqual(reported, []);
});

test("successful benchmark reports cleanup failure without failing the run", async () => {
  const reported = [];
  const { events, options } = fakeBenchmarkHarness();
  await runMemoryBenchmark({
    ...options,
    cleanup: {
      remove: async (directory) => {
        events.push(["remove", directory]);
        throw new Error("profile is busy");
      },
      reportError: (...args) => reported.push(args),
    },
  });
  assert.deepEqual(events.at(-1), ["remove", "/tmp/viby-profile"]);
  assert.equal(reported.length, 1);
  assert.match(reported[0][0], /Could not remove the browser profile/);
  assert.match(reported[0][1].message, /profile is busy/);
});

test("default preview waiter matches the configured port", async () => {
  const { events, options } = fakeBenchmarkHarness();
  delete options.waitForPreviewProcess;
  const preview = {
    exitCode: null,
    stdout: new EventEmitter(),
    stderr: new EventEmitter(),
    kill(signal) {
      events.push(["preview.kill", signal]);
    },
  };
  const chrome = {
    pid: 1234,
    exitCode: null,
    kill(signal) {
      events.push(["chrome.kill", signal]);
    },
  };
  let spawnCount = 0;
  await runMemoryBenchmark({
    ...options,
    port: 4321,
    spawnProcess: () => {
      const child = spawnCount === 0 ? preview : chrome;
      spawnCount += 1;
      if (spawnCount === 1) {
        process.nextTick(() => {
          preview.stdout.emit(
            "data",
            "preview ready at http://127.0.0.1:4321/",
          );
        });
      }
      return child;
    },
    cleanup: {
      remove: async () => {},
    },
  });
  assert.deepEqual(
    events.map(([kind]) => kind),
    ["createProfile", "measure", "log", "chrome.kill", "preview.kill"],
  );
  assert.deepEqual(events.at(-1), ["preview.kill", "SIGTERM"]);
});
