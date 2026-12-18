import { readFileSync } from "node:fs";
import { fileURLToPath, pathToFileURL } from "node:url";

const EXACT_VERSION = /^\d+\.\d+\.\d+$/;
const PROFILES = new Set(["minimal", "default", "complete"]);
const TOOLCHAIN_KEYS = new Set([
  "channel",
  "components",
  "profile",
  "targets",
  "path",
]);

function parseString(value, key) {
  const match = value.match(/^"([^"\\]*)"$/);
  if (!match) throw new Error(`${key} must be a quoted string`);
  return match[1];
}

function parseStringArray(value, key) {
  if (!/^\[.*\]$/.test(value)) {
    throw new Error(`${key} must be an inline string array`);
  }
  const body = value.slice(1, -1).trim();
  if (!body) return [];
  return body.split(",").map((item) => parseString(item.trim(), key));
}

function stripComment(line) {
  let inString = false;
  for (let index = 0; index < line.length; index += 1) {
    const char = line[index];
    if (char === '"' && line[index - 1] !== "\\") inString = !inString;
    if (char === "#" && !inString) return line.slice(0, index);
  }
  return line;
}

export function parseRustToolchain(source, file = "rust-toolchain.toml") {
  let section = null;
  let toolchainSections = 0;
  let inToolchain = false;
  const values = new Map();

  for (const [index, rawLine] of source.split(/\r?\n/).entries()) {
    const line = stripComment(rawLine).trim();
    if (!line) continue;
    const lineNumber = index + 1;
    if (line.startsWith("[")) {
      const match = line.match(/^\[([A-Za-z0-9_-]+)\]$/);
      if (!match) {
        throw new Error(`${file}:${lineNumber}: invalid section header`);
      }
      section = match[1];
      inToolchain = section === "toolchain";
      if (inToolchain) toolchainSections += 1;
      continue;
    }
    if (!inToolchain) {
      throw new Error(`${file}:${lineNumber}: only [toolchain] is supported`);
    }
    const assignment = line.match(/^([A-Za-z0-9_-]+)\s*=\s*(.+)$/);
    if (!assignment) {
      throw new Error(`${file}:${lineNumber}: invalid assignment`);
    }
    const [, key, value] = assignment;
    if (!TOOLCHAIN_KEYS.has(key)) {
      throw new Error(`${file}:${lineNumber}: unknown key ${key}`);
    }
    if (values.has(key)) {
      throw new Error(`${file}:${lineNumber}: duplicate key ${key}`);
    }
    values.set(key, { value: value.trim(), lineNumber });
  }

  if (toolchainSections !== 1) {
    throw new Error(`${file}: expected exactly one [toolchain] section`);
  }
  const channelEntry = values.get("channel");
  if (!channelEntry) {
    throw new Error(`${file}: missing toolchain channel`);
  }
  const channel = parseString(channelEntry.value, "channel");
  if (!EXACT_VERSION.test(channel)) {
    throw new Error(`${file}: channel must be an exact X.Y.Z version`);
  }

  let profile;
  if (values.has("profile")) {
    profile = parseString(values.get("profile").value, "profile");
    if (!PROFILES.has(profile)) {
      throw new Error(`${file}: unsupported profile ${profile}`);
    }
  }

  let components;
  if (values.has("components")) {
    components = parseStringArray(
      values.get("components").value,
      "components",
    );
    if (new Set(components).size !== components.length) {
      throw new Error(`${file}: duplicate component`);
    }
  }

  let targets;
  if (values.has("targets")) {
    targets = parseStringArray(values.get("targets").value, "targets");
  }

  let path;
  if (values.has("path")) {
    path = parseString(values.get("path").value, "path");
  }

  return { channel, profile, components, targets, path, section };
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href
) {
  const file = fileURLToPath(new URL("../rust-toolchain.toml", import.meta.url));
  const toolchain = parseRustToolchain(readFileSync(file, "utf8"));
  console.log(toolchain.channel);
}
