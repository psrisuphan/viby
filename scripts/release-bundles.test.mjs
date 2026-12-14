import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const cli = fileURLToPath(new URL("./release-bundles.mjs", import.meta.url));

function fixture(t) {
  const cwd = mkdtempSync(join(tmpdir(), "viby-release-bundles-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const bundle = join(cwd, "src-tauri", "target", "release", "bundle");
  const output = join(cwd, "release-artifacts");
  return {
    bundle,
    output,
    put(relative, contents = relative) {
      const file = join(bundle, relative);
      mkdirSync(dirname(file), { recursive: true });
      writeFileSync(file, contents);
      return file;
    },
    run(...args) {
      return spawnSync(process.execPath, [cli, ...args], {
        cwd,
        encoding: "utf8",
      });
    },
  };
}

function assertStaged(output, expected) {
  const names = Object.keys(expected).sort();
  assert.deepEqual(readdirSync(output).sort(), ["SHA256SUMS", ...names].sort());
  for (const name of names) {
    assert.equal(readFileSync(join(output, name), "utf8"), expected[name]);
  }
  assert.equal(
    readFileSync(join(output, "SHA256SUMS"), "utf8"),
    names
      .map(
        (name) =>
          `${createHash("sha256").update(expected[name]).digest("hex")}  ${name}\n`,
      )
      .join(""),
  );
}

test("stages all Linux installer types from their immediate bundle directories", (t) => {
  const { output, put, run } = fixture(t);
  put("appimage/Viby x64.AppImage", "app image");
  put("deb/Viby.deb", "deb");
  put("rpm/Viby.rpm", "rpm");
  put("deb/Viby arm64.deb", "arm deb");
  put("Viby.deb");
  put("rpm/foreign.deb");
  put("rpm/nested/Viby.rpm");
  put("appimage/Viby.AppDir/usr/bin/viby");
  put("appimage/Viby.AppImage.sig");
  put("deb/empty.deb", "");

  const result = run("Linux");
  assert.equal(result.status, 0, result.stderr);
  assertStaged(output, {
    "Viby arm64.deb": "arm deb",
    "Viby x64.AppImage": "app image",
    "Viby.deb": "deb",
    "Viby.rpm": "rpm",
  });
});

test("stages MSI and NSIS setup executables only, using custom paths", (t) => {
  const { bundle, output, put, run } = fixture(t);
  put("msi/Viby_x64_en-US.msi", "msi");
  put("nsis/Viby_x64-setup.exe", "setup");
  put("nsis/uninstaller.exe");
  put("nsis/nested/Viby_x64-setup.exe");
  put("msi/foreign-setup.exe");
  put("msi/Viby.wixpdb");
  const custom = join(output, "windows installers");
  mkdirSync(custom, { recursive: true });

  const result = run("Windows", bundle, custom);
  assert.equal(result.status, 0, result.stderr);
  assertStaged(custom, {
    "Viby_x64-setup.exe": "setup",
    "Viby_x64_en-US.msi": "msi",
  });
});

test("stages macOS DMGs, excluding app bundles and helper files", (t) => {
  const { output, put, run } = fixture(t);
  put("dmg/Viby_aarch64.dmg", "disk image");
  put("dmg/bundle_dmg.sh");
  put("dmg/not-a-file.dmg/child");
  put("macos/Viby.app/Contents/MacOS/Viby");
  put("macos/foreign.dmg");

  const result = run("macOS");
  assert.equal(result.status, 0, result.stderr);
  assertStaged(output, { "Viby_aarch64.dmg": "disk image" });
});

test("fails before staging when any required format has no valid installer", (t) => {
  const { output, put, run } = fixture(t);
  put("deb/Viby.deb");
  put("rpm/Viby.rpm");
  put("appimage/empty.AppImage", "");
  put("appimage/nested/Viby.AppImage");
  put("Viby.AppImage");

  const result = run("Linux");
  assert.equal(result.status, 1);
  assert.match(result.stderr, /No nonempty regular \*\.AppImage installer/);
  assert.throws(() => readdirSync(output), { code: "ENOENT" });
});

test("refuses a nonempty destination without changing existing files", (t) => {
  const { output, put, run } = fixture(t);
  put("dmg/Viby.dmg", "new");
  mkdirSync(output);
  writeFileSync(join(output, "Viby.dmg"), "old");
  writeFileSync(join(output, "SHA256SUMS"), "old manifest");
  writeFileSync(join(output, "stale.exe"), "stale");

  const result = run("macOS");
  assert.equal(result.status, 1);
  assert.match(result.stderr, /Output directory must be empty/);
  assert.deepEqual(readdirSync(output).sort(), [
    "SHA256SUMS",
    "Viby.dmg",
    "stale.exe",
  ]);
  assert.equal(readFileSync(join(output, "Viby.dmg"), "utf8"), "old");
  assert.equal(
    readFileSync(join(output, "SHA256SUMS"), "utf8"),
    "old manifest",
  );
});

test("does not follow installer or output symlinks", {
  skip: process.platform === "win32",
}, (t) => {
  const { bundle, output, put, run } = fixture(t);
  const other = put("other/Viby.dmg");
  const dmg = join(bundle, "dmg");
  symlinkSync(dirname(other), dmg);
  assert.equal(run("macOS").status, 1);
  rmSync(dmg);
  mkdirSync(dmg);
  symlinkSync(other, join(dmg, "link.dmg"));
  assert.equal(run("macOS").status, 1);

  put("dmg/Viby.dmg");
  const destination = join(bundle, "receiver");
  mkdirSync(destination);
  symlinkSync(destination, output);
  const result = run("macOS");
  assert.equal(result.status, 1);
  assert.match(result.stderr, /not a symlink/);
  assert.deepEqual(readdirSync(destination), []);
});

test("rejects basenames that could corrupt checksum lines", {
  skip: process.platform === "win32",
}, (t) => {
  const { output, put, run } = fixture(t);
  for (const unsafe of ["bad\nname.dmg", "bad\\name.dmg"]) {
    const file = put(`dmg/${unsafe}`);
    const result = run("macOS");
    assert.equal(result.status, 1);
    assert.match(result.stderr, /Unsafe installer basename/);
    assert.throws(() => readdirSync(output), { code: "ENOENT" });
    rmSync(file);
  }
});

test("rejects unsupported platforms and extra arguments", (t) => {
  const { run } = fixture(t);
  for (const args of [[], ["FreeBSD"], ["macOS", "bundle", "out", "extra"]]) {
    const result = run(...args);
    assert.equal(result.status, 1);
    assert.match(result.stderr, /Usage:/);
  }
});
