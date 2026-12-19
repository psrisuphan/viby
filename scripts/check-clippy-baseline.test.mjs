import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { test } from "node:test";

// Run the actual CLI in isolation, replacing only the Cargo subprocess.
function runClippy(status, lines, stderr = "") {
  const result = { status, stdout: lines.join("\r\n"), stderr };
  const script = new URL("./check-clippy-baseline.mjs", import.meta.url);
  const runner = `
    import childProcess from "node:child_process";
    import { syncBuiltinESMExports } from "node:module";
    childProcess.spawnSync = () => (${JSON.stringify(result)});
    syncBuiltinESMExports();
    await import(${JSON.stringify(script.href)});
  `;
  return spawnSync(process.execPath, ["--input-type=module", "-e", runner], {
    encoding: "utf8",
  });
}

function diagnostic(message) {
  return JSON.stringify({
    reason: "compiler-message",
    message: {
      message: "",
      spans: [],
      ...message,
    },
  });
}

function warning({ file = "src/clean.rs", code = "clippy::new_lint" } = {}) {
  return diagnostic({
    level: "warning",
    code: code ? { code } : null,
    rendered: "warning: noisy lint\n",
    spans: [{ file_name: file, is_primary: true }],
  });
}

test("failed Cargo reports errors without artifacts or warning noise", () => {
  const result = runClippy(
    101,
    [
      '{"reason":"compiler-artifact"}',
      warning(),
      diagnostic({
        level: "error",
        rendered: "error: broken\n --> lib.rs:3:2\n",
      }),
      diagnostic({
        level: "error",
        rendered: null,
        code: { code: "E0308" },
        message: "mismatched types",
      }),
      '{"reason":"build-finished","success":false}',
    ],
    "could not compile\n",
  );
  assert.equal(result.status, 101);
  assert.equal(result.stdout, "");
  assert.equal(
    result.stderr,
    "could not compile\nerror: broken\n --> lib.rs:3:2\nerror[E0308]: mismatched types\n",
  );
});

test("non-JSON failure output survives without dumping Cargo records", () => {
  const result = runClippy(2, [warning(), "wrapper failed"]);
  assert.equal(result.status, 2);
  assert.equal(result.stderr, "wrapper failed\n");
});

test("failure without useful output still reports the status", () => {
  const result = runClippy(101, [warning()]);
  assert.equal(result.status, 101);
  assert.match(result.stderr, /Clippy failed.*101/);
});

test("successful Cargo still fails for a lint above baseline", () => {
  const result = runClippy(0, [warning()]);
  assert.equal(result.status, 1);
  assert.match(
    result.stderr,
    /src\/clean\.rs clippy::new_lint: 1 \(baseline 0\)/,
  );
});

test("warnings cannot offset across files", () => {
  const result = runClippy(0, [
    warning({
      file: "src/other.rs",
      code: "clippy::while_let_on_iterator",
    }),
  ]);
  assert.equal(result.status, 1);
  assert.match(
    result.stderr,
    /src\/other\.rs clippy::while_let_on_iterator: 1 \(baseline 0\)/,
  );
});

test("warnings within the recorded per-file baseline pass", () => {
  const result = runClippy(0, [
    warning({
      file: "src/audio/normalization.rs",
      code: "clippy::while_let_on_iterator",
    }),
  ]);
  assert.equal(result.status, 0);
  assert.match(result.stdout, /Rust diagnostics: 1; recorded baseline: \d+\./);
  assert.equal(result.stderr, "");
});

test("non-clippy compiler warnings count against the baseline", () => {
  const result = runClippy(0, [warning({ code: "dead_code" })]);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /src\/clean\.rs dead_code: 1 \(baseline 0\)/);
  assert.match(result.stderr, /warning: noisy lint/);
});

test("uncoded compiler warnings cannot slip through", () => {
  const result = runClippy(0, [warning({ code: null })]);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /src\/clean\.rs \(uncoded\): 1 \(baseline 0\)/);
});

test("successful Cargo with no warnings passes", () => {
  const result = runClippy(0, ['{"reason":"build-finished","success":true}']);
  assert.equal(result.status, 0);
  assert.match(result.stdout, /Rust diagnostics: 0;/);
  assert.equal(result.stderr, "");
});
