import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  copyFileSync,
  mkdirSync,
  mkdtempSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

const version = "1.2.3";
const manifest = `[package]\nversion = "${version}" # release\nname = "viby"\n[dependencies]\nother = "2.0.0"\n[workspace.package]\nversion = "8.0.0"\n`;
const vibyEntry = `[[package]]\nname = "viby"\nversion = "${version}"\n`;
const cargoLock = `version = 4\n\n[[package]]\nname = "other"\nversion = "9.0.0"\n\n${vibyEntry}`;
const npmLock = { version, packages: { "": { version } } };
const metainfo = `<?xml version="1.0" encoding="UTF-8"?>
<component type="desktop-application">
  <id>com.viby.app</id>
  <releases>
    <release version="${version}" date="2026-07-27">
      <description>
        <p>Current release.</p>
      </description>
    </release>
  </releases>
</component>
`;
const changelog = `# Changelog\n\n## Unreleased\n\n## [${version}] - 2026-07-27\n\n- Current release.\n`;
const defaults = {
  "CHANGELOG.md": changelog,
  "package.json": JSON.stringify({ version }),
  "package-lock.json": JSON.stringify(npmLock),
  "src-tauri/Cargo.toml": manifest,
  "src-tauri/Cargo.lock": cargoLock,
  "src-tauri/tauri.conf.json": JSON.stringify({ version }),
  "desktop/com.viby.app.metainfo.xml": metainfo,
};

function fixture(t, overrides = {}) {
  const root = mkdtempSync(join(tmpdir(), "viby-release-version-"));
  t.after(() => rmSync(root, { force: true, recursive: true }));
  mkdirSync(join(root, "scripts"));
  mkdirSync(join(root, "src-tauri"));
  mkdirSync(join(root, "desktop"));
  const script = join(root, "scripts", "release-version.mjs");
  copyFileSync(new URL("./release-version.mjs", import.meta.url), script);
  for (const [path, content] of Object.entries({ ...defaults, ...overrides })) {
    if (content !== null) writeFileSync(join(root, path), content);
  }
  return (...args) => {
    const result = spawnSync(process.execPath, [script, ...args], {
      cwd: tmpdir(),
      encoding: "utf8",
    });
    assert.ifError(result.error);
    return result;
  };
}

function rejects(result, diagnostic) {
  assert.equal(result.status, 1, result.stderr);
  assert.equal(result.stdout, "");
  assert.match(result.stderr, diagnostic);
}

test("accepts matching manifests with or without a tag, independent of cwd", (t) => {
  const run = fixture(t, {
    "src-tauri/Cargo.toml": manifest.replaceAll("\n", "\r\n"),
  });
  for (const args of [[], ["v1.2.3"]]) {
    const result = run(...args);
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, /1\.2\.3/);
    assert.equal(result.stderr, "");
  }
});

test("allows an Unreleased-only changelog without a tag but rejects it with a tag", (t) => {
  const run = fixture(t, {
    "CHANGELOG.md": "# Changelog\n\n## Unreleased\n\n- Next change.\n",
  });
  const untagged = run();
  assert.equal(untagged.status, 0, untagged.stderr);
  rejects(run("v1.2.3"), /CHANGELOG\.md: missing heading for 1\.2\.3/);
  rejects(
    run("v1.2.3"),
    /expected a "## \[1\.2\.3\]" or "## 1\.2\.3" heading containing release date 2026-07-27/,
  );
});

test("accepts a plain unbracketed changelog heading with the AppStream date", (t) => {
  const result = fixture(t, {
    "CHANGELOG.md": `# Changelog\n\n## ${version} - 2026-07-27\n\n- Current release.\n`,
  })("v1.2.3");
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /1\.2\.3/);
});

test("rejects a changelog heading for a different version, a missing date, and a mismatched date", (t) => {
  rejects(
    fixture(t, {
      "CHANGELOG.md": "# Changelog\n\n## [1.2.4] - 2026-07-27\n",
    })("v1.2.3"),
    /missing heading for 1\.2\.3/,
  );
  rejects(
    fixture(t, {
      "CHANGELOG.md": `# Changelog\n\n## [${version}]\n\n- Current release.\n`,
    })("v1.2.3"),
    /release date mismatch for 1\.2\.3: expected 2026-07-27 .*found missing/,
  );
  rejects(
    fixture(t, {
      "CHANGELOG.md": `# Changelog\n\n## [${version}] - 2026-07-28\n`,
    })("v1.2.3"),
    /release date mismatch for 1\.2\.3: expected 2026-07-27 .*found 2026-07-28/,
  );
  rejects(
    fixture(t, { "CHANGELOG.md": null })("v1.2.3"),
    /CHANGELOG\.md: missing heading for 1\.2\.3/,
  );
});

test("rejects a different release tag and extra arguments", (t) => {
  const run = fixture(t);
  rejects(run("v1.2.4"), /does not match v1\.2\.3/);
  rejects(run("v1.2.3", "extra"), /Usage:/);
});

test("accepts AppStream release entries after the current release", (t) => {
  const older = metainfo.replace(
    "</releases>",
    '    <release version="1.0.0" date="2025-01-01"></release>\n  </releases>',
  );
  const result = fixture(t, {
    "desktop/com.viby.app.metainfo.xml": older,
  })("v1.2.3");
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /1\.2\.3/);
  assert.equal(result.stderr, "");
});

test("accepts a leap-day AppStream release date", (t) => {
  const result = fixture(t, {
    "desktop/com.viby.app.metainfo.xml": metainfo.replace(
      "2026-07-27",
      "2024-02-29",
    ),
  })();
  assert.equal(result.status, 0, result.stderr);
});

test("rejects tags outside the exact vX.Y.Z form", (t) => {
  const run = fixture(t);
  for (const tag of [
    "",
    "1.2.3",
    "V1.2.3",
    "v1.2",
    "v1.2.3.4",
    "v01.2.3",
    "v1.02.3",
    "v1.2.03",
    "v1.2.3-rc.1",
    "v1.2.3+build",
    " v1.2.3",
    "v1.2.3\n",
    "refs/tags/v1.2.3",
  ]) {
    rejects(run(tag), /Invalid release tag/);
  }
});

const mismatches = [
  [
    "package-lock.json",
    JSON.stringify({ ...npmLock, version: "1.2.4" }),
    /package-lock\.json version:/,
  ],
  [
    "package-lock.json",
    JSON.stringify({ ...npmLock, packages: { "": { version: "1.2.4" } } }),
    /packages\[""\]\.version:/,
  ],
  [
    "src-tauri/Cargo.toml",
    manifest.replace(version, "1.2.4"),
    /Cargo\.toml \[package\]\.version:/,
  ],
  [
    "src-tauri/Cargo.lock",
    cargoLock.replace(version, "1.2.4"),
    /Cargo\.lock viby version:/,
  ],
  [
    "src-tauri/tauri.conf.json",
    JSON.stringify({ version: "1.2.4" }),
    /tauri\.conf\.json version:/,
  ],
  [
    "desktop/com.viby.app.metainfo.xml",
    metainfo.replace(version, "1.2.4"),
    /metainfo\.xml release version:/,
  ],
];

for (const [path, content, diagnostic] of mismatches) {
  test(`reports mismatched ${diagnostic.source}`, (t) => {
    const result = fixture(t, { [path]: content })("v1.2.3");
    rejects(result, diagnostic);
    assert.match(
      result.stderr,
      /expected "1\.2\.3" \(package\.json\), found "1\.2\.4"/,
    );
  });
}

const invalidInputs = [
  [
    "package.json",
    '{"version":"01.2.3"}',
    /package\.json version: expected X\.Y\.Z/,
  ],
  [
    "package-lock.json",
    JSON.stringify({ version }),
    /packages\[""\]\.version:.*missing/,
  ],
  [
    "src-tauri/Cargo.toml",
    manifest.replace(`version = "${version}" # release\n`, ""),
    /Cargo\.toml \[package\]\.version:.*missing/,
  ],
  [
    "src-tauri/Cargo.lock",
    cargoLock.replace(vibyEntry, ""),
    /expected exactly one .* named viby/,
  ],
  [
    "src-tauri/Cargo.lock",
    `${cargoLock}\n${vibyEntry}`,
    /expected exactly one .* named viby/,
  ],
  [
    "src-tauri/tauri.conf.json",
    '{"version":123}',
    /tauri\.conf\.json version:.*found 123/,
  ],
  ["src-tauri/tauri.conf.json", "{", /src-tauri\/tauri\.conf\.json:/],
  ["src-tauri/tauri.conf.json", null, /src-tauri\/tauri\.conf\.json:.*ENOENT/],
  [
    "desktop/com.viby.app.metainfo.xml",
    metainfo.replace(`version="${version}" `, ""),
    /metainfo\.xml release version:.*missing/,
  ],
  [
    "desktop/com.viby.app.metainfo.xml",
    metainfo.replace(version, "01.2.3"),
    /metainfo\.xml release version: expected X\.Y\.Z/,
  ],
  [
    "desktop/com.viby.app.metainfo.xml",
    metainfo.replace('date="2026-07-27"', 'date="2026-7-27"'),
    /metainfo\.xml release date: expected YYYY-MM-DD/,
  ],
  [
    "desktop/com.viby.app.metainfo.xml",
    metainfo.replace('date="2026-07-27"', 'date="2025-02-29"'),
    /metainfo\.xml release date: expected YYYY-MM-DD/,
  ],
  [
    "desktop/com.viby.app.metainfo.xml",
    metainfo.replace(' date="2026-07-27"', ""),
    /metainfo\.xml release date: expected YYYY-MM-DD, found missing/,
  ],
  [
    "desktop/com.viby.app.metainfo.xml",
    metainfo.replace(/<releases>[\s\S]*<\/releases>/, ""),
    /metainfo\.xml: missing <releases> element/,
  ],
  [
    "desktop/com.viby.app.metainfo.xml",
    metainfo.replace(/<release\b[\s\S]*<\/release>/, ""),
    /metainfo\.xml: missing <release> element/,
  ],
  [
    "desktop/com.viby.app.metainfo.xml",
    null,
    /desktop\/com\.viby\.app\.metainfo\.xml:.*ENOENT/,
  ],
];

for (const [index, [path, content, diagnostic]] of invalidInputs.entries()) {
  test(`reports invalid input ${index + 1} in ${path}`, (t) => {
    rejects(fixture(t, { [path]: content })(), diagnostic);
  });
}
