import { readFileSync } from "node:fs";
import { fileURLToPath, pathToFileURL } from "node:url";

const EXACT_VERSION = /^\d+\.\d+\.\d+$/;
const PROFILES = new Set(["minimal", "default", "complete"]);
const TOOLCHAIN_KEYS = new Set(["channel", "components", "profile"]);

function parseString(value, key) {
  const match = value.match(/^"([^"\\]*)"$/);
  if (!match) throw new Error(`${key} must be a quoted string`);
  return match[1];
}

function parseStringArray(value, key) {
  const trimmed = value.trim();
  if (!trimmed.startsWith("[") || !trimmed.endsWith("]")) {
    throw new Error(`${key} must be a string array`);
  }
  const body = trimmed.slice(1, -1);
  const items = [];
  let index = 0;

  const skipWhitespace = () => {
    while (index < body.length && /\s/.test(body[index])) index += 1;
  };
  const parseItem = () => {
    skipWhitespace();
    if (body[index] !== '"') {
      throw new Error(`${key} must contain only quoted strings`);
    }
    const start = index;
    index += 1;
    while (index < body.length && body[index] !== '"') {
      if (body[index] === "\\") {
        throw new Error(`${key} must contain only quoted strings`);
      }
      index += 1;
    }
    if (body[index] !== '"') {
      throw new Error(`${key} must contain only quoted strings`);
    }
    index += 1;
    items.push(parseString(body.slice(start, index), key));
  };

  skipWhitespace();
  if (index >= body.length) return [];
  while (index < body.length) {
    parseItem();
    skipWhitespace();
    if (index >= body.length) break;
    if (body[index] !== ",") {
      throw new Error(`${key} must be a comma-separated string array`);
    }
    index += 1;
    skipWhitespace();
    if (index >= body.length) break;
  }
  return items;
}

function bracketDepth(value) {
  let depth = 0;
  let inString = false;
  for (let index = 0; index < value.length; index += 1) {
    const char = value[index];
    if (char === '"' && value[index - 1] !== "\\") inString = !inString;
    if (!inString) {
      if (char === "[") depth += 1;
      if (char === "]") depth -= 1;
    }
  }
  return depth;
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
  const values = new Map();
  let pendingArray = null;

  for (const [index, rawLine] of source.split(/\r?\n/).entries()) {
    const line = stripComment(rawLine).trim();
    if (!line) continue;
    const lineNumber = index + 1;

    if (pendingArray) {
      pendingArray.value += `\n${line}`;
      pendingArray.depth += bracketDepth(line);
      if (pendingArray.depth < 0) {
        throw new Error(`${file}:${lineNumber}: invalid string array`);
      }
      if (pendingArray.depth === 0) {
        values.set(pendingArray.key, {
          value: pendingArray.value,
          lineNumber: pendingArray.lineNumber,
        });
        pendingArray = null;
      }
      continue;
    }

    if (line.startsWith("[")) {
      const match = line.match(/^\[([A-Za-z0-9_-]+)\]$/);
      if (!match) {
        throw new Error(`${file}:${lineNumber}: invalid section header`);
      }
      section = match[1];
      if (section !== "toolchain") {
        throw new Error(`${file}:${lineNumber}: only [toolchain] is supported`);
      }
      toolchainSections += 1;
      continue;
    }
    if (section !== "toolchain") {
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
    const trimmedValue = value.trim();
    if (trimmedValue.startsWith("[")) {
      const depth = bracketDepth(trimmedValue);
      if (depth < 0) {
        throw new Error(`${file}:${lineNumber}: invalid string array`);
      }
      if (depth > 0) {
        pendingArray = { key, value: trimmedValue, lineNumber, depth };
        continue;
      }
    }
    values.set(key, { value: trimmedValue, lineNumber });
  }

  if (pendingArray) {
    throw new Error(
      `${file}:${pendingArray.lineNumber}: unterminated string array`,
    );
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
    components = parseStringArray(values.get("components").value, "components");
    if (new Set(components).size !== components.length) {
      throw new Error(`${file}: duplicate component`);
    }
  }

  return { channel, profile, components };
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href
) {
  const file = fileURLToPath(
    new URL("../rust-toolchain.toml", import.meta.url),
  );
  const toolchain = parseRustToolchain(readFileSync(file, "utf8"));
  console.log(toolchain.channel);
}
