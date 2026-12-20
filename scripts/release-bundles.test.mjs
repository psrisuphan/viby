import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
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
  const spawn = (envExtra, args) => {
    const env = { ...process.env };
    delete env.VIBY_EXPECTED_VERSION;
    Object.assign(env, envExtra);
    return spawnSync(process.execPath, [cli, ...args], {
      cwd,
      encoding: "utf8",
      env,
    });
  };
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
      return spawn({}, args);
    },
    runWithEnv(envExtra, ...args) {
      return spawn(envExtra, args);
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

test("warns when no expected version is set but stages as before", (t) => {
  const { output, put, run } = fixture(t);
  put("dmg/Viby_0.1.0_aarch64.dmg", "disk image");
  const result = run("macOS");
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stderr, /warning: no expected version set/);
  assertStaged(output, { "Viby_0.1.0_aarch64.dmg": "disk image" });
});

test("accepts installers carrying the expected version from the CLI flag", (t) => {
  const { output, put, run } = fixture(t);
  put("deb/Viby_0.1.0_amd64.deb", "deb");
  put("rpm/Viby-0.1.0-1.x86_64.rpm", "rpm");
  put("appimage/Viby_0.1.0_amd64.AppImage", "app image");
  const result = run("Linux", "--expected-version=0.1.0");
  assert.equal(result.status, 0, result.stderr);
  assert.doesNotMatch(result.stderr, /warning: no expected version/);
  assertStaged(output, {
    "Viby_0.1.0_amd64.AppImage": "app image",
    "Viby_0.1.0_amd64.deb": "deb",
    "Viby-0.1.0-1.x86_64.rpm": "rpm",
  });
});

test("accepts the expected version from VIBY_EXPECTED_VERSION and a v-prefixed CLI value", (t) => {
  const envFixture = fixture(t);
  envFixture.put("dmg/Viby_0.1.0_aarch64.dmg", "disk image");
  const fromEnv = envFixture.runWithEnv(
    { VIBY_EXPECTED_VERSION: "0.1.0" },
    "macOS",
  );
  assert.equal(fromEnv.status, 0, fromEnv.stderr);

  const cliFixture = fixture(t);
  cliFixture.put("dmg/Viby_0.1.0_x64.dmg", "disk image");
  const fromCli = cliFixture.run("macOS", "--expected-version", "v0.1.0");
  assert.equal(fromCli.status, 0, fromCli.stderr);
  assertStaged(cliFixture.output, { "Viby_0.1.0_x64.dmg": "disk image" });
});

test("rejects a stale-version DMG staged beside the expected DMG and stages nothing", (t) => {
  const { output, put, run } = fixture(t);
  put("dmg/Viby_0.1.0_arm64.dmg", "current");
  put("dmg/Viby_0.0.9_x64.dmg", "stale");
  const result = run("macOS", "--expected-version", "0.1.0");
  assert.equal(result.status, 1);
  assert.match(
    result.stderr,
    /Installer filenames do not match expected version 0\.1\.0/,
  );
  assert.match(result.stderr, /Viby_0\.0\.9_x64\.dmg/);
  assert.doesNotMatch(result.stderr, /Viby_0\.1\.0_arm64\.dmg \(/);
  assert.throws(() => readdirSync(output), { code: "ENOENT" });
});

test("lists every offending installer across formats when the expected version is set", (t) => {
  const { output, put, run } = fixture(t);
  put("deb/Viby_0.0.9_amd64.deb", "old deb");
  put("rpm/Viby-0.1.0-1.x86_64.rpm", "rpm");
  put("appimage/Viby_0.2.0_amd64.AppImage", "newer app image");
  const result = run("Linux", "--expected-version", "0.1.0");
  assert.equal(result.status, 1);
  assert.match(result.stderr, /Viby_0\.0\.9_amd64\.deb/);
  assert.match(result.stderr, /Viby_0\.2\.0_amd64\.AppImage/);
  assert.throws(() => readdirSync(output), { code: "ENOENT" });
});

test("rejects a substring-decoy DMG version that merely contains the expected version", (t) => {
  const { output, put, run } = fixture(t);
  put("dmg/Viby_10.1.0_x64.dmg", "decoy");
  const result = run("macOS", "--expected-version", "0.1.0");
  assert.equal(result.status, 1);
  assert.match(
    result.stderr,
    /Installer filenames do not match expected version 0\.1\.0/,
  );
  assert.match(
    result.stderr,
    /Viby_10\.1\.0_x64\.dmg.*filename version 10\.1\.0 does not match expected version 0\.1\.0/,
  );
  assert.throws(() => readdirSync(output), { code: "ENOENT" });
});

test("rejects substring-decoy versions across Linux and Windows installer formats", (t) => {
  const linux = fixture(t);
  linux.put("deb/Viby_10.1.0_amd64.deb", "decoy deb");
  linux.put("rpm/Viby-10.1.0-1.x86_64.rpm", "decoy rpm");
  linux.put("appimage/Viby_10.1.0_amd64.AppImage", "decoy app image");
  const linuxResult = linux.run("Linux", "--expected-version", "0.1.0");
  assert.equal(linuxResult.status, 1);
  assert.match(
    linuxResult.stderr,
    /filename version 10\.1\.0 does not match expected version 0\.1\.0/,
  );
  for (const name of [
    "Viby_10.1.0_amd64.deb",
    "Viby-10.1.0-1.x86_64.rpm",
    "Viby_10.1.0_amd64.AppImage",
  ]) {
    assert.match(linuxResult.stderr, new RegExp(name.replaceAll(".", "\\.")));
  }
  assert.throws(() => readdirSync(linux.output), { code: "ENOENT" });

  const windows = fixture(t);
  windows.put("msi/Viby_10.1.0_x64_en-US.msi", "decoy msi");
  windows.put("nsis/Viby_10.1.0_x64-setup.exe", "decoy setup");
  const windowsResult = windows.run("Windows", "--expected-version", "0.1.0");
  assert.equal(windowsResult.status, 1);
  assert.match(windowsResult.stderr, /Viby_10\.1\.0_x64_en-US\.msi/);
  assert.match(windowsResult.stderr, /Viby_10\.1\.0_x64-setup\.exe/);
  assert.throws(() => readdirSync(windows.output), { code: "ENOENT" });
});

test("accepts exact Windows installer names carrying the expected version", (t) => {
  const { output, put, run } = fixture(t);
  put("msi/Viby_0.1.0_x64_en-US.msi", "msi");
  put("nsis/Viby_0.1.0_x64-setup.exe", "setup");
  const result = run("Windows", "--expected-version", "0.1.0");
  assert.equal(result.status, 0, result.stderr);
  assertStaged(output, {
    "Viby_0.1.0_x64-setup.exe": "setup",
    "Viby_0.1.0_x64_en-US.msi": "msi",
  });
});

test("rejects installers without an exact Viby_<version>_ field even when the expected version appears elsewhere", (t) => {
  for (const name of [
    "Viby_0.1.0.dmg",
    "Other_0.1.0_x64.dmg",
    "Viby_0.1.0.1_x64.dmg",
    "Viby_x64.dmg",
  ]) {
    const { output, put, run } = fixture(t);
    put(`dmg/${name}`, "disk image");
    const result = run("macOS", "--expected-version", "0.1.0");
    assert.equal(result.status, 1, name);
    assert.match(
      result.stderr,
      /Installer filenames do not match expected version 0\.1\.0/,
    );
    assert.match(result.stderr, new RegExp(name.replaceAll(".", "\\.")));
    assert.throws(() => readdirSync(output), { code: "ENOENT" });
  }
});

test("rejects a macOS DMG with the expected version but no recognized arch suffix", (t) => {
  const { output, put, run } = fixture(t);
  put("dmg/Viby_0.1.0_universal.dmg", "disk image");
  const result = run("macOS", "--expected-version", "0.1.0");
  assert.equal(result.status, 1);
  assert.match(result.stderr, /Viby_0\.1\.0_universal\.dmg/);
  assert.match(result.stderr, /_arm64, _aarch64, or _x64/);
  assert.throws(() => readdirSync(output), { code: "ENOENT" });
});

test("rejects disagreeing or invalid expected versions", (t) => {
  const { put, run, runWithEnv } = fixture(t);
  put("dmg/Viby_0.1.0_aarch64.dmg", "disk image");
  const disagreement = runWithEnv(
    { VIBY_EXPECTED_VERSION: "0.1.0" },
    "macOS",
    "--expected-version",
    "0.2.0",
  );
  assert.equal(disagreement.status, 1);
  assert.match(disagreement.stderr, /does not match VIBY_EXPECTED_VERSION/);
  for (const bad of ["0.1", "v0.1", "latest", "0.1.0-beta"]) {
    const result = run("macOS", "--expected-version", bad);
    assert.equal(result.status, 1, bad);
    assert.match(result.stderr, /Invalid expected version/);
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
