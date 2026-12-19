import { readFileSync } from "node:fs";

const versionPattern =
  /^(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)$/;
const isVersion = (value) =>
  typeof value === "string" && versionPattern.test(value);
const datePattern = /^\d{4}-\d{2}-\d{2}$/;

function isDate(value) {
  if (typeof value !== "string" || !datePattern.test(value)) return false;
  const [year, month, day] = value.split("-").map(Number);
  if (month < 1 || month > 12 || day < 1) return false;
  const leapYear = year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0);
  const daysInMonth = [
    31,
    leapYear ? 29 : 28,
    31,
    30,
    31,
    30,
    31,
    31,
    30,
    31,
    30,
    31,
  ][month - 1];
  return day <= daysInMonth;
}

function readXmlAttribute(attributes, name) {
  const match = attributes.match(
    new RegExp(`(?:^|\\s)${name}\\s*=\\s*(?:"([^"]*)"|'([^']*)')`),
  );
  return match ? (match[1] ?? match[2]) : undefined;
}

// AppStream lists the current release first. Only its version and date are
// part of the release guard; older release entries may remain in the file.
function releaseMetadata(content) {
  const withoutComments = content.replace(/<!--[\s\S]*?-->/g, "");
  const releases = withoutComments.match(
    /<releases(?:\s[^>]*)?>([\s\S]*?)<\/releases>/,
  );
  if (!releases) throw new Error("missing <releases> element");
  const release = releases[1].match(/<release\b([^>]*)>/);
  if (!release) throw new Error("missing <release> element in <releases>");
  return {
    version: readXmlAttribute(release[1], "version"),
    date: readXmlAttribute(release[1], "date"),
  };
}

// Cargo writes these fields as simple quoted strings. Read only the direct
// fields of the requested table, not dependency or nested-table versions.
function cargoTables(content, header) {
  const tables = [];
  let fields;
  for (const line of content.split(/\r?\n/)) {
    const table = line.match(/^\s*(\[\[[^[\]]+\]\]|\[[^[\]]+\])\s*(?:#.*)?$/);
    if (table) {
      fields = table[1] === header ? new Map() : undefined;
      if (fields) tables.push(fields);
      continue;
    }
    const field = line.match(
      /^\s*(name|version)\s*=\s*(?:"([^"\\]*)"|'([^']*)')\s*(?:#.*)?$/,
    );
    if (fields && field) {
      const [, key, basic, literal] = field;
      fields.set(key, fields.has(key) ? undefined : (basic ?? literal));
    }
  }
  return tables;
}

function read(path, parse) {
  try {
    return parse(readFileSync(new URL(`../${path}`, import.meta.url), "utf8"));
  } catch (error) {
    throw new Error(`${path}: ${error.message}`);
  }
}

function readVersion() {
  const manifest = read("package.json", JSON.parse);
  const lock = read("package-lock.json", JSON.parse);
  const cargo = read("src-tauri/Cargo.toml", (content) =>
    cargoTables(content, "[package]"),
  );
  const cargoLock = read("src-tauri/Cargo.lock", (content) =>
    cargoTables(content, "[[package]]"),
  );
  const viby = cargoLock.filter((fields) => fields.get("name") === "viby");
  const tauri = read("src-tauri/tauri.conf.json", JSON.parse);
  const metainfo = read("desktop/com.viby.app.metainfo.xml", releaseMetadata);

  if (cargo.length !== 1) {
    throw new Error(
      "src-tauri/Cargo.toml: expected exactly one [package] table",
    );
  }
  if (viby.length !== 1) {
    throw new Error(
      "src-tauri/Cargo.lock: expected exactly one [[package]] entry named viby",
    );
  }

  const versions = [
    ["package.json version", manifest?.version],
    ["package-lock.json version", lock?.version],
    ['package-lock.json packages[""].version', lock?.packages?.[""]?.version],
    ["src-tauri/Cargo.toml [package].version", cargo[0].get("version")],
    ["src-tauri/Cargo.lock viby version", viby[0].get("version")],
    ["src-tauri/tauri.conf.json version", tauri?.version],
    ["desktop/com.viby.app.metainfo.xml release version", metainfo.version],
  ];
  const expected = manifest?.version;
  const errors = [];
  for (const [field, value] of versions) {
    const actual = JSON.stringify(value) ?? "missing";
    if (!isVersion(value)) {
      errors.push(`${field}: expected X.Y.Z, found ${actual}`);
    } else if (isVersion(expected) && value !== expected) {
      errors.push(
        `${field}: expected ${JSON.stringify(expected)} (package.json), found ${actual}`,
      );
    }
  }
  if (!isDate(metainfo.date)) {
    const actual = JSON.stringify(metainfo.date) ?? "missing";
    errors.push(
      `desktop/com.viby.app.metainfo.xml release date: expected YYYY-MM-DD, found ${actual}`,
    );
  }
  if (errors.length) throw new Error(errors.join("\n"));
  return expected;
}

function main(args) {
  if (args.length > 1)
    throw new Error("Usage: node scripts/release-version.mjs [vX.Y.Z]");
  const [tag] = args;
  if (tag !== undefined && (!tag.startsWith("v") || !isVersion(tag.slice(1)))) {
    throw new Error(
      `Invalid release tag ${JSON.stringify(tag)}; expected vX.Y.Z`,
    );
  }

  const version = readVersion();
  if (tag !== undefined && tag !== `v${version}`) {
    throw new Error(
      `Release tag ${JSON.stringify(tag)} does not match v${version}`,
    );
  }
  console.log(`Release version verified: ${version}`);
}

try {
  main(process.argv.slice(2));
} catch (error) {
  console.error(error.message);
  process.exitCode = 1;
}
