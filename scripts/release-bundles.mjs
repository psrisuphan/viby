import { createHash } from "node:crypto";
import { constants, createReadStream } from "node:fs";
import {
  copyFile,
  lstat,
  mkdir,
  open,
  readdir,
  unlink,
} from "node:fs/promises";
import { join } from "node:path";

const targets = new Map([
  [
    "Linux",
    [
      ["deb", ".deb"],
      ["rpm", ".rpm"],
      ["appimage", ".AppImage"],
    ],
  ],
  [
    "Windows",
    [
      ["msi", ".msi"],
      ["nsis", "-setup.exe"],
    ],
  ],
  ["macOS", [["dmg", ".dmg"]]],
]);

async function findInstallers(bundleRoot, formats) {
  const installers = new Map();
  for (const [subdir, suffix] of formats) {
    const directory = join(bundleRoot, subdir);
    const info = await lstat(directory).catch((error) => {
      if (error.code !== "ENOENT") throw error;
    });
    let found = false;
    if (info?.isDirectory()) {
      for (const name of await readdir(directory)) {
        if (!name.endsWith(suffix) || name.length === suffix.length) continue;
        const source = join(directory, name);
        const file = await lstat(source);
        if (!file.isFile() || file.size === 0) continue;
        // GNU-style checksum lines need unambiguous, single-line basenames.
        if (
          name.includes("\\") ||
          [...name].some((char) => char.charCodeAt(0) < 32)
        ) {
          throw new Error(`Unsafe installer basename: ${JSON.stringify(name)}`);
        }
        installers.set(name, source);
        found = true;
      }
    }
    if (!found) {
      throw new Error(
        `No nonempty regular *${suffix} installer in ${directory}`,
      );
    }
  }
  return installers;
}

const versionPattern =
  /^(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)$/;

function normalizeExpectedVersion(value, source) {
  const bare =
    typeof value === "string" && value.startsWith("v") ? value.slice(1) : value;
  if (typeof bare !== "string" || !versionPattern.test(bare)) {
    throw new Error(
      `Invalid expected version ${JSON.stringify(value)} from ${source}; expected X.Y.Z`,
    );
  }
  return bare;
}

// When an expected version is set, every staged installer must carry it as
// the exact Viby_<version>_ filename field, so a stale bundle from an
// earlier build cannot be published alongside the current one. Matching the
// whole field (rather than a substring) rejects decoys such as
// Viby_10.1.0_x64.dmg when 0.1.0 is expected. The CI workflow builds a
// single macOS runner (macos-latest, arm64); Tauri names that DMG
// *_aarch64.dmg. An _x64 suffix is also accepted for a local Intel build,
// but both are not required.
const installerVersionPattern =
  /^Viby_((?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*))_/;

function validateInstallers(installers, platform, expectedVersion) {
  const offenders = [];
  for (const name of [...installers.keys()].sort()) {
    const installerVersion = name.match(installerVersionPattern)?.[1];
    if (installerVersion !== expectedVersion) {
      offenders.push(
        `${name} (filename version ${installerVersion ?? "missing"} does not match expected version ${expectedVersion}; expected Viby_${expectedVersion}_...)`,
      );
    } else if (
      platform === "macOS" &&
      !/_(?:arm64|aarch64|x64)\.dmg$/i.test(name)
    ) {
      offenders.push(
        `${name} (macOS DMG filename must end with _arm64, _aarch64, or _x64 before .dmg)`,
      );
    }
  }
  if (offenders.length) {
    throw new Error(
      `Installer filenames do not match expected version ${expectedVersion}:\n${offenders.map((offender) => `  ${offender}`).join("\n")}`,
    );
  }
}

async function sha256(path) {
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(path)) hash.update(chunk);
  return hash.digest("hex");
}

async function stageBundles(platform, bundleRoot, outputDir, expectedVersion) {
  const installers = await findInstallers(bundleRoot, targets.get(platform));
  if (expectedVersion) {
    validateInstallers(installers, platform, expectedVersion);
  }
  await mkdir(outputDir, { recursive: true });
  if (
    !(await lstat(outputDir)).isDirectory() ||
    (await readdir(outputDir)).length
  ) {
    throw new Error(
      `Output directory must be empty and not a symlink: ${outputDir}`,
    );
  }

  const copied = [];
  try {
    const checksums = [];
    for (const name of [...installers.keys()].sort()) {
      const destination = join(outputDir, name);
      await copyFile(
        installers.get(name),
        destination,
        constants.COPYFILE_EXCL,
      );
      copied.push(destination);
      checksums.push(`${await sha256(destination)}  ${name}\n`);
    }
    const manifest = join(outputDir, "SHA256SUMS");
    const handle = await open(manifest, "wx");
    copied.push(manifest);
    try {
      await handle.writeFile(checksums.join(""));
    } finally {
      await handle.close();
    }
  } catch (error) {
    await Promise.all(copied.map((path) => unlink(path)));
    throw error;
  }
}

const usage =
  "Usage: node scripts/release-bundles.mjs Linux|Windows|macOS [bundleRoot] [outputDir] [--expected-version X.Y.Z]";

function parseArgs(args, envVersion) {
  const positional = [];
  let cliVersion;
  for (let index = 0; index < args.length; index += 1) {
    const arg = args[index];
    if (arg === "--expected-version") {
      if (cliVersion !== undefined || index + 1 >= args.length) {
        throw new Error(usage);
      }
      cliVersion = args[index + 1];
      index += 1;
    } else if (arg.startsWith("--expected-version=")) {
      if (
        cliVersion !== undefined ||
        arg.length === "--expected-version=".length
      ) {
        throw new Error(usage);
      }
      cliVersion = arg.slice("--expected-version=".length);
    } else if (arg.startsWith("--")) {
      throw new Error(usage);
    } else {
      positional.push(arg);
    }
  }
  const [
    platform,
    bundleRoot = "src-tauri/target/release/bundle",
    outputDir = "release-artifacts",
  ] = positional;
  if (
    !targets.has(platform) ||
    positional.length > 3 ||
    !bundleRoot ||
    !outputDir
  ) {
    throw new Error(usage);
  }

  const fromEnv = envVersion?.trim() ? envVersion.trim() : undefined;
  const cli = cliVersion
    ? normalizeExpectedVersion(cliVersion, "--expected-version")
    : undefined;
  const env = fromEnv
    ? normalizeExpectedVersion(fromEnv, "VIBY_EXPECTED_VERSION")
    : undefined;
  if (cli && env && cli !== env) {
    throw new Error(
      `Expected version mismatch: --expected-version ${cli} does not match VIBY_EXPECTED_VERSION ${env}`,
    );
  }
  return { platform, bundleRoot, outputDir, expectedVersion: cli ?? env };
}

async function main(args) {
  const { platform, bundleRoot, outputDir, expectedVersion } = parseArgs(
    args,
    process.env.VIBY_EXPECTED_VERSION,
  );
  if (!expectedVersion) {
    process.stderr.write(
      "release-bundles: warning: no expected version set; pass --expected-version X.Y.Z or set VIBY_EXPECTED_VERSION to validate installer filenames against the release version\n",
    );
  }
  await stageBundles(platform, bundleRoot, outputDir, expectedVersion);
}

main(process.argv.slice(2)).catch((error) => {
  process.stderr.write(`release-bundles: ${error.message}\n`);
  process.exitCode = 1;
});
