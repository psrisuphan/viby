import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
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
    ['[toolchain]\nprofile = "minimal"\n', /missing toolchain channel/],
    [
      '[toolchain]\nchannel = "1.100.1"\nchannel = "1.100.2"\n',
      /duplicate key channel/,
    ],
    ['[toolchain]\nchannel = "1.100.1"\nprofile = "full"\n', /profile/],
    ['[toolchain]\nchannel = "1.100.1"\nunknown = "x"\n', /unknown key/],
    [
      '[toolchain]\nchannel = "1.100.1"\ncomponents = ["clippy", "clippy"]\n',
      /duplicate component/,
    ],
  ];
  for (const [source, diagnostic] of cases) {
    assert.throws(() => parseRustToolchain(source), diagnostic);
  }
});

test("accepts comments and optional schema fields", () => {
  assert.deepEqual(
    parseRustToolchain(
      '[toolchain] # pinned\nchannel = "1.100.1"\nprofile = "complete"\ncomponents = ["clippy"]\ntargets = ["x86_64-unknown-linux-gnu"]\n',
    ),
    {
      channel: "1.100.1",
      profile: "complete",
      components: ["clippy"],
      targets: ["x86_64-unknown-linux-gnu"],
      path: undefined,
      section: "toolchain",
    },
  );
});
