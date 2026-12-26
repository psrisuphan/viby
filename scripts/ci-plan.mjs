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

// Pure-documentation paths have no build impact on their own. Mixed with
// code paths they are simply ignored, so the code flags still win.
const DOC_PATHS = new Set([
  "README.md",
  "PRIVACY.md",
  "CONTRIBUTING.md",
  "CHANGELOG.md",
  "SECURITY.md",
]);
const isDocumentation = (path) =>
  DOC_PATHS.has(path) || /^docs\/.+\.md$/s.test(path);

// OS-specific Rust/Tauri config only gets Windows/macOS compile coverage
// from the package matrix (the Rust job is Linux-only), so these paths
// fail closed to a full plan until a dedicated platform output exists.
const isPlatformSensitive = (path) =>
  path.startsWith("src-tauri/src/platform/") ||
  path.startsWith("src-tauri/src/integrations/") ||
  path === "src-tauri/src/app/window_lifecycle.rs" ||
  path.startsWith("src-tauri/src/app/window_lifecycle/") ||
  path === "src-tauri/src/app/runtime.rs" ||
  path === "src-tauri/src/app/media_controls.rs" ||
  path === "src-tauri/src/commands/library.rs" ||
  /^src-tauri\/tauri[^/]*\.json$/.test(path) ||
  path === "src-tauri/Cargo.toml" ||
  path === "src-tauri/Cargo.lock" ||
  path === "src-tauri/build.rs" ||
  path.startsWith("src-tauri/capabilities/");

export function plan(eventName, event, paths) {
  const override = eventPlan(eventName, event);
  if (override) return override;
  if (!paths.length) return full();

  let frontend = false;
  let rust = false;
  for (const path of paths) {
    if (isDocumentation(path)) continue;
    if (isPlatformSensitive(path)) return full();
    if (
      path === "src/generated/bindings.ts" ||
      path.startsWith("scripts/") ||
      /^src-tauri\/(?:src|examples)\/.+\.rs$/s.test(path)
    ) {
      frontend = rust = true;
    } else if (
      path.startsWith("src/") ||
      path.startsWith("tests/browser/") ||
      path === "index.html" ||
      path.startsWith("public/") ||
      // The landing page is static, but the frontend job lints it.
      path.startsWith("site/")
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
