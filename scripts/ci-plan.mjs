import { execFileSync } from "node:child_process";
import { appendFileSync, readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const isReleaseLabel = (label) =>
  label?.name?.toLowerCase() === "release-bundle";
const flags = (frontend, rust, packageBuild) => ({
  frontend,
  rust,
  package: packageBuild,
});
const full = () => flags(true, true, true);
const skip = () => flags(false, false, false);

// Undefined means the decision depends on changed paths.
function eventPlan(eventName, event) {
  if (eventName !== "pull_request") return full();
  switch (event.action) {
    case "labeled":
      return isReleaseLabel(event.label) ? full() : skip();
    case "unlabeled":
      return isReleaseLabel(event.label) ? undefined : skip();
    case "opened":
    case "synchronize":
    case "reopened":
      if (event.pull_request?.labels?.some(isReleaseLabel)) {
        return full();
      }
      return undefined;
    default:
      return full();
  }
}

export function plan(eventName, event, paths) {
  const override = eventPlan(eventName, event);
  if (override) return override;
  if (!paths.length) return full();

  let frontend = false;
  let rust = false;
  for (const path of paths) {
    if (path === "README.md" || /^docs\/.+\.md$/s.test(path)) continue;
    if (
      path === "src/generated/bindings.ts" ||
      path.startsWith("scripts/") ||
      /^src-tauri\/src\/.+\.rs$/s.test(path)
    ) {
      frontend = rust = true;
    } else if (
      path.startsWith("src/") ||
      path.startsWith("tests/browser/") ||
      path === "index.html" ||
      path.startsWith("public/")
    ) {
      frontend = true;
    } else {
      return full();
    }
  }
  return flags(frontend, rust, false);
}

function main() {
  const { GITHUB_EVENT_NAME, GITHUB_EVENT_PATH, GITHUB_OUTPUT } = process.env;
  const event = JSON.parse(readFileSync(GITHUB_EVENT_PATH, "utf8"));
  let result = eventPlan(GITHUB_EVENT_NAME, event);
  if (!result) {
    const { base, head } = event.pull_request;
    const diff = execFileSync(
      "git",
      [
        "diff",
        "--no-renames",
        "--name-only",
        "-z",
        `${base.sha}...${head.sha}`,
        "--",
      ],
      { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
    );
    result = plan(
      GITHUB_EVENT_NAME,
      event,
      diff ? diff.slice(0, -1).split("\0") : [],
    );
  }
  appendFileSync(
    GITHUB_OUTPUT,
    Object.entries(result)
      .map(([key, value]) => `${key}=${value}\n`)
      .join(""),
  );
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href
) {
  main();
}
