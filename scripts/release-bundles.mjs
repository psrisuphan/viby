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

async function sha256(path) {
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(path)) hash.update(chunk);
  return hash.digest("hex");
}

async function stageBundles(platform, bundleRoot, outputDir) {
  const installers = await findInstallers(bundleRoot, targets.get(platform));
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

async function main(args) {
  const [
    platform,
    bundleRoot = "src-tauri/target/release/bundle",
    outputDir = "release-artifacts",
  ] = args;
  if (!targets.has(platform) || args.length > 3 || !bundleRoot || !outputDir) {
    throw new Error(
      "Usage: node scripts/release-bundles.mjs Linux|Windows|macOS [bundleRoot] [outputDir]",
    );
  }
  await stageBundles(platform, bundleRoot, outputDir);
}

main(process.argv.slice(2)).catch((error) => {
  process.stderr.write(`release-bundles: ${error.message}\n`);
  process.exitCode = 1;
});
