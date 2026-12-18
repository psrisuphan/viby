import assert from "node:assert/strict";
import { test } from "node:test";
import { cleanupBrowserProfile } from "./measure-memory.mjs";

test("cleanup failure is reported without replacing the benchmark error", async () => {
  const benchmarkError = new Error("benchmark failed");
  const reported = [];
  await assert.rejects(
    async () => {
      try {
        throw benchmarkError;
      } finally {
        await cleanupBrowserProfile("/tmp/viby-profile", {
          remove: async () => {
            throw new Error("profile is busy");
          },
          reportError: (...args) => reported.push(args),
        });
      }
    },
    (error) => error === benchmarkError,
  );
  assert.equal(reported.length, 1);
  assert.match(reported[0][0], /Could not remove the browser profile/);
  assert.match(reported[0][1].message, /profile is busy/);
});

test("successful cleanup does not report an error", async () => {
  let removed;
  const reported = [];
  await cleanupBrowserProfile("/tmp/viby-profile", {
    remove: async (directory) => {
      removed = directory;
    },
    reportError: (...args) => reported.push(args),
  });
  assert.equal(removed, "/tmp/viby-profile");
  assert.deepEqual(reported, []);
});
