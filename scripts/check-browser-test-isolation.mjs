import { spawnSync } from "node:child_process";
import { mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const markers = [
  "ipcScenario",
  "scan-start-auto-busy",
  "resolveBrowserTestRoute",
];
const tempDir = mkdtempSync(
  path.join(os.tmpdir(), "viby-browser-test-isolation-"),
);

function bundleFiles(dir) {
  const files = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const entryPath = path.join(dir, entry.name);
    if (entry.isDirectory()) files.push(...bundleFiles(entryPath));
    else if (entry.isFile()) files.push(entryPath);
  }
  return files;
}

try {
  // Run Vite's Node entry point so Windows does not need the `.cmd` shim.
  // Building with --mode browser-test is the adversarial case: production
  // builds must exclude browser-test mocks/routes in every mode.
  const vite = path.join(root, "node_modules", "vite", "bin", "vite.js");
  const result = spawnSync(
    process.execPath,
    [
      vite,
      "build",
      "--mode",
      "browser-test",
      "--outDir",
      tempDir,
      "--emptyOutDir",
    ],
    { cwd: root, stdio: "inherit" },
  );
  if (result.error) throw result.error;
  if (result.status !== 0) {
    process.exitCode = result.status ?? 1;
  } else {
    const leaks = [];
    for (const file of bundleFiles(tempDir)) {
      const contents = readFileSync(file, "utf8");
      for (const marker of markers) {
        if (contents.includes(marker)) {
          leaks.push(
            `${path.relative(tempDir, file)} contains browser-test marker ${marker}`,
          );
        }
      }
    }
    if (leaks.length > 0) {
      console.error(
        "Browser-test code leaked into a production build (--mode browser-test):",
      );
      for (const leak of leaks) console.error(`  ${leak}`);
      process.exitCode = 1;
    } else {
      console.log(
        "Production build (--mode browser-test) contains no browser-test markers.",
      );
    }
  }
} finally {
  rmSync(tempDir, { recursive: true, force: true });
}
