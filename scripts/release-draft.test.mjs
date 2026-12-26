import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import {
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { releaseNotes, stageRelease } from "./release-draft.mjs";

const sha = "a".repeat(40);
const files = {
  macOS: ["Viby_1.2.3_aarch64.dmg"],
  Windows: ["Viby_1.2.3_x64-setup.exe", "Viby_1.2.3_x64_en-US.msi"],
  Linux: [
    "Viby-1.2.3-1.x86_64.rpm",
    "Viby_1.2.3_amd64.AppImage",
    "Viby_1.2.3_amd64.deb",
  ],
};

function fixture(t) {
  const root = mkdtempSync(join(tmpdir(), "viby-release-draft-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const artifacts = join(root, "artifacts");
  const output = join(root, "output");
  const path = (platform, attempt = 1) =>
    join(artifacts, `viby-${platform}-${sha}-${attempt}`);
  const put = (platform, attempt = 1) => {
    const directory = path(platform, attempt);
    mkdirSync(directory, { recursive: true });
    const sums = files[platform].map((name) => {
      const contents = `${name} attempt ${attempt}`;
      writeFileSync(join(directory, name), contents);
      return `${createHash("sha256").update(contents).digest("hex")}  ${name}\n`;
    });
    writeFileSync(join(directory, "SHA256SUMS"), sums.join(""));
  };
  for (const platform of Object.keys(files)) put(platform);
  return {
    output,
    path,
    put,
    stage: () => stageRelease(artifacts, output, "1.2.3", sha),
  };
}

test("stages every installer with one checksum file per system", (t) => {
  const { output, path, stage } = fixture(t);
  stage();
  assert.deepEqual(
    readdirSync(output).sort(),
    [
      ...Object.values(files).flat(),
      "SHA256SUMS-Linux",
      "SHA256SUMS-Windows",
      "SHA256SUMS-macOS",
    ].sort(),
  );
  assert.equal(
    readFileSync(join(output, "SHA256SUMS-Linux"), "utf8"),
    readFileSync(join(path("Linux"), "SHA256SUMS"), "utf8"),
  );
});

test("uses the newest attempt for each system after a partial re-run", (t) => {
  const { output, put, stage } = fixture(t);
  put("Windows", 2);
  put("Windows", 10);
  stage();
  const read = (name) => readFileSync(join(output, name), "utf8");
  assert.match(read(files.Windows[0]), /attempt 10$/);
  assert.match(read(files.macOS[0]), /attempt 1$/);
});

test("rejects missing, unexpected and altered files", async (t) => {
  await t.test("missing system", (t) => {
    const { path, stage } = fixture(t);
    rmSync(path("Linux"), { recursive: true });
    assert.throws(stage, /No Linux artifact/);
  });
  await t.test("missing installer", (t) => {
    const { path, stage } = fixture(t);
    rmSync(join(path("Windows"), files.Windows[1]));
    assert.throws(stage, /Windows: expected/);
  });
  await t.test("unexpected file", (t) => {
    const { path, stage } = fixture(t);
    writeFileSync(join(path("macOS"), "Viby_1.2.2_aarch64.dmg"), "old");
    assert.throws(stage, /macOS: expected/);
  });
  await t.test("altered installer", (t) => {
    const { path, stage } = fixture(t);
    writeFileSync(join(path("macOS"), files.macOS[0]), "changed");
    assert.throws(stage, /macOS: installers do not match SHA256SUMS/);
  });
});

const changelog = `# Changelog

## Unreleased

- Not yet.

## [1.2.3] - 2027-01-02

A short summary that
wraps.

### Fixed

- A long entry that
  wraps. See the [notice](PRIVACY.md) and [site](https://example.com/a).
- Another entry.

\`\`\`text
keep
these lines
\`\`\`

## [1.2.2] - 2027-01-01

- Older.
`;

test("writes notes from the matching changelog section only", () => {
  const notes = releaseNotes(changelog, "1.2.3");
  assert.match(notes, /^A short summary that wraps\.\n\n### Downloads\n/);
  assert.match(
    notes,
    /^- A long entry that wraps\. See the \[notice\]\(https:\/\/github\.com\/psrisuphan\/viby\/blob\/v1\.2\.3\/PRIVACY\.md\) and \[site\]\(https:\/\/example\.com\/a\)\.\n- Another entry\.$/m,
  );
  assert.match(notes, /```text\nkeep\nthese lines\n```/);
  for (const name of Object.values(files).flat()) {
    assert.ok(notes.includes(`\`${name}\``), name);
  }
  assert.doesNotMatch(notes, /Not yet|Older/);
});

test("rejects a version without changelog notes", () => {
  assert.throws(
    () => releaseNotes(changelog, "1.2.4"),
    /no section for 1\.2\.4/,
  );
  assert.throws(
    () => releaseNotes("## 1.2.3\n\n## 1.2.2\n\n- Older.\n", "1.2.3"),
    /empty section/,
  );
});
