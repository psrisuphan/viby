import { createHash } from "node:crypto";
import {
  copyFileSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const repository = "https://github.com/psrisuphan/viby";

// Every release ships exactly these files. A renamed or missing installer stops
// the draft, so update this list when the bundle targets change.
const installersFor = (version) => ({
  macOS: [[`Viby_${version}_aarch64.dmg`, "macOS, Apple silicon only"]],
  Windows: [
    [`Viby_${version}_x64-setup.exe`, "Windows, 64-bit"],
    [`Viby_${version}_x64_en-US.msi`, "Windows, 64-bit (MSI)"],
  ],
  Linux: [
    [`Viby_${version}_amd64.deb`, "Debian, Ubuntu (x86_64)"],
    [`Viby-${version}-1.x86_64.rpm`, "Fedora and other RPM systems (x86_64)"],
    [`Viby_${version}_amd64.AppImage`, "Other Linux (x86_64)"],
  ],
});

function changelogSection(changelog, version) {
  const lines = changelog.split(/\r?\n/);
  const isHeading = (line) => line.startsWith("## ");
  const start = lines.findIndex(
    (line) =>
      isHeading(line) &&
      line
        .slice(3)
        .trim()
        .split(/\s/)[0]
        .replace(/^\[|\]$/g, "") === version,
  );
  if (start === -1) throw new Error(`CHANGELOG.md: no section for ${version}`);
  const next = lines.findIndex(
    (line, index) => index > start && isHeading(line),
  );
  const section = lines
    .slice(start + 1, next === -1 ? undefined : next)
    .join("\n")
    .trim();
  if (!section) throw new Error(`CHANGELOG.md: empty section for ${version}`);
  return section;
}

// GitHub renders every newline in release notes as a line break, so join the
// lines that the changelog wraps for readability.
function unwrap(markdown) {
  const output = [];
  let fenced = false;
  let joinable = false;
  for (const line of markdown.split("\n")) {
    const fence = /^\s*(?:```|~~~)/.test(line);
    const startsBlock = /^\s*(?:[-*+] |\d+[.)] |#|>|\||$)/.test(line);
    if (joinable && !fenced && !fence && !startsBlock) {
      output[output.length - 1] += ` ${line.trim()}`;
      continue;
    }
    output.push(line);
    if (fence) fenced = !fenced;
    joinable = !fenced && !fence && !/^\s*(?:#|>|\||$)/.test(line);
  }
  return output.join("\n");
}

// Relative links work in the repository but not on the release page.
function absoluteLinks(markdown, tag) {
  return markdown.replace(
    /\]\((?![a-z][a-z0-9+.-]*:|#|\/)(?:\.\/)?([^)\s]+)\)/gi,
    `](${repository}/blob/${tag}/$1)`,
  );
}

export function releaseNotes(changelog, version) {
  const tag = `v${version}`;
  const section = absoluteLinks(
    unwrap(changelogSection(changelog, version)),
    tag,
  );
  const rows = Object.values(installersFor(version))
    .flat()
    .map(([name, system]) => `| ${system} | \`${name}\` |`);
  const downloads = [
    "### Downloads",
    "",
    "| System | File |",
    "| --- | --- |",
    ...rows,
    "",
    `The installers are **not signed**, so your system will warn you the first time you open Viby. The [install guide](${repository}/blob/${tag}/docs/installing.md) has the steps for each system and explains how to check your download against the \`SHA256SUMS\` files.`,
  ].join("\n");
  const heading = section.search(/^### /m);
  const [intro, changes] =
    heading === -1
      ? [section, ""]
      : [section.slice(0, heading), section.slice(heading)];
  return `${[intro.trim(), downloads, changes.trim()].filter(Boolean).join("\n\n")}\n`;
}

// Re-running only failed jobs leaves artifacts from several attempts. The
// newest attempt for each system is the one that passed.
function artifactFor(artifacts, platform, sha) {
  const prefix = `viby-${platform}-${sha}-`;
  const attempts = readdirSync(artifacts)
    .filter((name) => name.startsWith(prefix))
    .map((name) => Number(name.slice(prefix.length)))
    .filter((attempt) => Number.isInteger(attempt) && attempt > 0);
  if (!attempts.length) {
    throw new Error(`No ${platform} artifact for commit ${sha}`);
  }
  return join(artifacts, `${prefix}${Math.max(...attempts)}`);
}

export function stageRelease(artifacts, output, version, sha) {
  mkdirSync(output);
  for (const [platform, installers] of Object.entries(installersFor(version))) {
    const source = artifactFor(artifacts, platform, sha);
    const names = installers.map(([name]) => name);
    const expected = ["SHA256SUMS", ...names].sort();
    const found = readdirSync(source).sort();
    if (JSON.stringify(found) !== JSON.stringify(expected)) {
      throw new Error(
        `${platform}: expected ${expected.join(", ")}; found ${found.join(", ")}`,
      );
    }
    const manifest = readFileSync(join(source, "SHA256SUMS"), "utf8");
    const actual = names
      .map((name) => {
        const hash = createHash("sha256")
          .update(readFileSync(join(source, name)))
          .digest("hex");
        return `${hash}  ${name}`;
      })
      .sort();
    if (
      JSON.stringify(manifest.trimEnd().split("\n").sort()) !==
      JSON.stringify(actual)
    ) {
      throw new Error(`${platform}: installers do not match SHA256SUMS`);
    }
    for (const name of names) {
      copyFileSync(join(source, name), join(output, name));
    }
    copyFileSync(
      join(source, "SHA256SUMS"),
      join(output, `SHA256SUMS-${platform}`),
    );
  }
}

function main(args) {
  const [tag, sha, artifacts, output, notes] = args;
  if (
    args.length !== 5 ||
    !/^v\d+\.\d+\.\d+$/.test(tag) ||
    !/^[0-9a-f]{40}$/.test(sha)
  ) {
    throw new Error(
      "Usage: node scripts/release-draft.mjs vX.Y.Z <commit SHA> <artifacts dir> <new output dir> <notes file>",
    );
  }
  const version = tag.slice(1);
  const changelog = readFileSync(
    new URL("../CHANGELOG.md", import.meta.url),
    "utf8",
  );
  writeFileSync(notes, releaseNotes(changelog, version));
  stageRelease(artifacts, output, version, sha);
  console.log(`Release files verified for ${tag}`);
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href
) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    console.error(`release-draft: ${error.message}`);
    process.exitCode = 1;
  }
}
