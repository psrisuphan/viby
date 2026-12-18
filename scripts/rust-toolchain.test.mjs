import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  chmodSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { parseRustToolchain } from "./rust-toolchain.mjs";

test("parses the repository's pinned toolchain schema", () => {
  const toolchain = parseRustToolchain(
    readFileSync(new URL("../rust-toolchain.toml", import.meta.url), "utf8"),
  );
  assert.match(toolchain.channel, /^\d+\.\d+\.\d+$/);
  assert.equal(toolchain.profile, "minimal");
  assert.deepEqual(toolchain.components, ["clippy", "rustfmt"]);
});

test("rejects non-exact or malformed toolchain schemas", () => {
  const cases = [
    ['[toolchain]\nchannel = "stable"\n', /exact X\.Y\.Z/],
    ['[toolchain]\nchannel = "1.100"\n', /exact X\.Y\.Z/],
    ['[toolchain]\nchannel = "1.100.*"\n', /exact X\.Y\.Z/],
    ['channel = "1.100.1"\n', /only \[toolchain\]/],
    ['[toolchain]\nchannel = "1.100.1"\n[foo]\n', /only \[toolchain\]/],
    ['[toolchain]\nprofile = "minimal"\n', /missing toolchain channel/],
    [
      '[toolchain]\nchannel = "1.100.1"\nchannel = "1.100.2"\n',
      /duplicate key channel/,
    ],
    ['[toolchain]\nchannel = "1.100.1"\nprofile = "full"\n', /profile/],
    ['[toolchain]\nchannel = "1.100.1"\nunknown = "x"\n', /unknown key/],
    [
      '[toolchain]\nchannel = "1.100.1"\ntargets = ["x86_64-unknown-linux-gnu"]\n',
      /unknown key targets/,
    ],
    [
      '[toolchain]\nchannel = "1.100.1"\npath = "/opt/rust"\n',
      /unknown key path/,
    ],
    [
      '[toolchain]\nchannel = "1.100.1"\ncomponents = ["clippy", "clippy"]\n',
      /duplicate component/,
    ],
    [
      '[toolchain]\nchannel = "1.100.1"\ncomponents = ["clippy" "rustfmt"]\n',
      /comma-separated string array/,
    ],
    [
      '[toolchain]\nchannel = "1.100.1"\ncomponents = ["clippy",\n',
      /unterminated string array/,
    ],
  ];
  for (const [source, diagnostic] of cases) {
    assert.throws(() => parseRustToolchain(source), diagnostic);
  }
});

test("accepts comments and valid TOML string array forms", () => {
  assert.deepEqual(
    parseRustToolchain(
      '[toolchain] # pinned\nchannel = "1.100.1"\nprofile = "complete"\ncomponents = [\n  "clippy", # required\n  "rustfmt",\n]\n',
    ),
    {
      channel: "1.100.1",
      profile: "complete",
      components: ["clippy", "rustfmt"],
    },
  );
  assert.deepEqual(
    parseRustToolchain(
      '[toolchain]\nchannel = "1.100.1"\ncomponents = ["clippy",]\n',
    ),
    { channel: "1.100.1", profile: undefined, components: ["clippy"] },
  );
  assert.deepEqual(
    parseRustToolchain('[toolchain]\nchannel = "1.100.1"\ncomponents = []\n'),
    { channel: "1.100.1", profile: undefined, components: [] },
  );
});

test("check-rust-toolchain validates the repository toolchain from any cwd", {
  skip: process.platform === "win32",
}, () => {
  const tempRoot = mkdtempSync(path.join(tmpdir(), "viby-toolchain-"));
  const binDir = path.join(tempRoot, "bin");
  const logPath = path.join(tempRoot, "calls.log");
  const script = fileURLToPath(
    new URL("./check-rust-toolchain.sh", import.meta.url),
  );
  const repoRoot = realpathSync(fileURLToPath(new URL("..", import.meta.url)));
  try {
    mkdirSync(binDir);
    for (const tool of ["rustc", "cargo"]) {
      const toolPath = path.join(binDir, tool);
      writeFileSync(
        toolPath,
        `#!/usr/bin/env bash\nprintf '%s\\n' "$PWD" >> "$CHECK_LOG"\nprintf '${tool} 1.100.1 (test)\\n'\n`,
      );
      chmodSync(toolPath, 0o755);
    }
    const rustupPath = path.join(binDir, "rustup");
    writeFileSync(
      rustupPath,
      `#!/usr/bin/env bash\nprintf '%s %s\\n' "$PWD" "$*" >> "$CHECK_LOG"\nif [[ "$1" == "run" ]]; then\n  tool="$3"\n  printf '%s 1.100.1 (test)\\n' "$tool"\nelse\n  printf '1.100.1\\n'\nfi\n`,
    );
    chmodSync(rustupPath, 0o755);
    const result = spawnSync("bash", [script], {
      cwd: tempRoot,
      encoding: "utf8",
      env: {
        ...process.env,
        PATH: `${binDir}:${process.env.PATH}`,
        CHECK_LOG: logPath,
      },
    });
    assert.equal(result.status, 0, `${result.stdout}\n${result.stderr}`);
    const cwds = readFileSync(logPath, "utf8")
      .trim()
      .split("\n")
      .map((line) => realpathSync(line.split(" ")[0]));
    assert.ok(cwds.length > 0);
    for (const cwd of cwds) assert.equal(cwd, repoRoot);
  } finally {
    rmSync(tempRoot, { recursive: true, force: true });
  }
});
