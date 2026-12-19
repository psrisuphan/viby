import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const result = spawnSync(
  "cargo",
  [
    "clippy",
    "--manifest-path",
    "src-tauri/Cargo.toml",
    "--lib",
    "--locked",
    "--message-format=json",
    "--",
    "-W",
    "clippy::all",
  ],
  {
    cwd: root,
    encoding: "utf8",
    maxBuffer: 100 * 1024 * 1024,
  },
);

if (result.error) {
  console.error(`Could not run Clippy: ${result.error.message}`);
  process.exit(1);
}

const plainOutput = [];
const diagnostics = (result.stdout ?? "")
  .split(/\r?\n/)
  .filter(Boolean)
  .flatMap((line) => {
    try {
      const message = JSON.parse(line);
      return message?.reason === "compiler-message" ? [message.message] : [];
    } catch {
      plainOutput.push(line);
      return [];
    }
  });

if (result.status !== 0) {
  // Let stderr drain before exiting, even when CI captures it through a pipe.
  process.exitCode = result.status ?? 1;
  if (result.stderr) console.error(result.stderr.trimEnd());
  for (const line of plainOutput) console.error(line);
  const errors = diagnostics.filter((d) => d?.level === "error");
  for (const error of errors) {
    const code = error.code?.code;
    console.error(
      error.rendered?.trimEnd() ||
        `error${code ? `[${code}]` : ""}: ${error.message}`,
    );
  }
  if (!errors.length && !result.stderr && !plainOutput.length) {
    console.error(`Clippy failed (${result.signal ?? result.status}).`);
  }
} else {
  checkBaseline(diagnostics);
}

function diagnosticFile(diagnostic) {
  const primary = (diagnostic.spans ?? []).find((span) => span?.is_primary);
  if (!primary || typeof primary.file_name !== "string" || !primary.file_name) {
    return "(unknown file)";
  }
  return primary.file_name.replaceAll("\\", "/").replace(/^\.\//, "");
}

function diagnosticCode(diagnostic) {
  const code = diagnostic.code?.code;
  return typeof code === "string" && code ? code : "(uncoded)";
}

function checkBaseline(diagnostics) {
  const actualCounts = new Map();
  for (const diagnostic of diagnostics) {
    if (diagnostic.level !== "warning") continue;
    const file = diagnosticFile(diagnostic);
    const code = diagnosticCode(diagnostic);
    const byCode = actualCounts.get(file) ?? new Map();
    byCode.set(code, (byCode.get(code) ?? 0) + 1);
    actualCounts.set(file, byCode);
  }

  const baseline = JSON.parse(
    readFileSync(resolve(root, "scripts/clippy-baseline.json"), "utf8"),
  );
  const budgets = baseline.diagnosticsByFile;
  if (!budgets || typeof budgets !== "object" || Array.isArray(budgets)) {
    console.error("scripts/clippy-baseline.json is missing diagnosticsByFile.");
    process.exit(1);
  }
  let baselineTotal = 0;
  for (const [file, byCode] of Object.entries(budgets)) {
    if (!byCode || typeof byCode !== "object" || Array.isArray(byCode)) {
      console.error(`Invalid Clippy baseline entry for ${file}.`);
      process.exit(1);
    }
    for (const [lint, count] of Object.entries(byCode)) {
      if (!Number.isSafeInteger(count) || count < 0) {
        console.error(`Invalid Clippy baseline count for ${file} ${lint}.`);
        process.exit(1);
      }
      baselineTotal += count;
    }
  }

  const regressions = [];
  for (const [file, byCode] of actualCounts) {
    for (const [lint, actual] of byCode) {
      const allowed = budgets[file]?.[lint] ?? 0;
      if (actual > allowed) regressions.push({ file, lint, actual, allowed });
    }
  }

  if (regressions.length > 0) {
    console.error("Rust diagnostics exceed the per-file baseline:");
    for (const regression of regressions) {
      console.error(
        `  ${regression.file} ${regression.lint}: ${regression.actual} (baseline ${regression.allowed})`,
      );
    }
    const regressed = new Set(
      regressions.map(({ file, lint }) => `${file}\0${lint}`),
    );
    for (const diagnostic of diagnostics) {
      if (
        diagnostic.level === "warning" &&
        diagnostic.rendered &&
        regressed.has(
          `${diagnosticFile(diagnostic)}\0${diagnosticCode(diagnostic)}`,
        )
      ) {
        process.stderr.write(diagnostic.rendered);
      }
    }
    process.exit(1);
  }

  let total = 0;
  for (const byCode of actualCounts.values()) {
    for (const count of byCode.values()) total += count;
  }
  console.log(
    `Rust diagnostics: ${total}; recorded baseline: ${baselineTotal}.`,
  );
}
