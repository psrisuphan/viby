import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, describe, it } from "node:test";
import { fileURLToPath } from "node:url";

import { plan } from "./ci-plan.mjs";

const scriptPath = fileURLToPath(new URL("./ci-plan.mjs", import.meta.url));
const tempRoots = [];

after(() => {
  for (const root of tempRoots) rmSync(root, { recursive: true, force: true });
});

function fullPlan() {
  return { frontend: true, rust: true, package: true };
}

function skippedPlan() {
  return { frontend: false, rust: false, package: false };
}

describe("CI plan selection", () => {
  it("runs everything for pushes", () => {
    assert.deepEqual(plan("push", {}, []), fullPlan());
  });

  it("runs everything for tag pushes and other non-PR events", () => {
    // eventPlan fails closed: any non-pull_request event is a full plan,
    // regardless of paths (including a documentation-only path list).
    assert.deepEqual(
      plan("push", { ref_type: "tag" }, ["README.md"]),
      fullPlan(),
    );
    assert.deepEqual(
      plan("push", { ref_type: "branch" }, ["docs/guide.md"]),
      fullPlan(),
    );
    assert.deepEqual(plan("workflow_dispatch", {}, ["PRIVACY.md"]), fullPlan());
    assert.deepEqual(plan("schedule", {}, []), fullPlan());
  });

  it("skips documentation-only changes", () => {
    assert.deepEqual(
      plan("pull_request", { action: "opened" }, [
        "README.md",
        "docs/guide.md",
      ]),
      skippedPlan(),
    );
  });

  it("skips root meta documentation when it is the only change", () => {
    for (const file of [
      "README.md",
      "PRIVACY.md",
      "CONTRIBUTING.md",
      "CHANGELOG.md",
      "SECURITY.md",
      "docs/architecture.md",
      "docs/nested/guide.md",
    ]) {
      assert.deepEqual(
        plan("pull_request", { action: "opened" }, [file]),
        skippedPlan(),
        file,
      );
    }
    assert.deepEqual(
      plan("pull_request", { action: "opened" }, [
        "PRIVACY.md",
        "CONTRIBUTING.md",
        "CHANGELOG.md",
        "SECURITY.md",
        "README.md",
        "docs/guide.md",
      ]),
      skippedPlan(),
    );
  });

  it("lints the landing page without building the desktop app", () => {
    assert.deepEqual(
      plan("pull_request", { action: "opened" }, [
        "site/index.html",
        "site/js/main.js",
        "site/img/room.webp",
      ]),
      { frontend: true, rust: false, package: false },
    );
    // The deploy workflow itself still fails closed.
    assert.deepEqual(
      plan("pull_request", { action: "opened" }, [
        "site/index.html",
        ".github/workflows/pages.yml",
      ]),
      fullPlan(),
    );
  });

  it("lets code flags win when documentation is mixed with code", () => {
    // Documentation is a no-op in the loop, never a veto or a full() trigger.
    assert.deepEqual(
      plan("pull_request", { action: "opened" }, [
        "PRIVACY.md",
        "docs/guide.md",
        "src/app/App.tsx",
      ]),
      { frontend: true, rust: false, package: false },
    );
    assert.deepEqual(
      plan("pull_request", { action: "opened" }, [
        "CONTRIBUTING.md",
        "src-tauri/src/main.rs",
      ]),
      { frontend: true, rust: true, package: false },
    );
    assert.deepEqual(
      plan("pull_request", { action: "opened" }, [
        "docs/guide.md",
        "src-tauri/src/platform/window_modes.rs",
      ]),
      fullPlan(),
    );
  });

  it("does not skip non-markdown or unknown paths mixed with documentation", () => {
    for (const paths of [
      ["docs/guide.md", "docs/diagram.png"],
      ["PRIVACY.md", "unknown/file"],
    ]) {
      assert.deepEqual(
        plan("pull_request", { action: "opened" }, paths),
        fullPlan(),
        paths.join(","),
      );
    }
  });

  it("runs frontend only for frontend assets", () => {
    assert.deepEqual(
      plan("pull_request", { action: "opened" }, [
        "src/app/App.tsx",
        "tests/browser/routes/routes.tsx",
        "tests/browser/shims/core.ts",
        "index.html",
        "public/icon.svg",
      ]),
      {
        frontend: true,
        rust: false,
        package: false,
      },
    );
  });

  it("runs frontend and Rust for Rust sources, bindings, and scripts", () => {
    for (const file of [
      "src-tauri/src/main.rs",
      "src-tauri/src/error.rs",
      "src-tauri/examples/export_ipc_bindings.rs",
      "src/generated/bindings.ts",
      "scripts/ci-plan.mjs",
    ]) {
      assert.deepEqual(plan("pull_request", { action: "opened" }, [file]), {
        frontend: true,
        rust: true,
        package: false,
      });
    }
  });

  it("runs the full package matrix for platform-sensitive paths", () => {
    // The Rust job is Linux-only, so these paths need the package matrix
    // for Windows/macOS compile coverage; they must never silently
    // degrade to frontend+rust with package=false.
    for (const file of [
      "src-tauri/src/platform/window_modes.rs",
      "src-tauri/src/platform/desktop.rs",
      "src-tauri/src/platform/window_state.rs",
      "src-tauri/src/app/window_lifecycle.rs",
      "src-tauri/src/app/window_lifecycle/tests.rs",
      "src-tauri/src/app/runtime.rs",
      "src-tauri/src/app/media_controls.rs",
      "src-tauri/src/commands/library.rs",
      "src-tauri/src/integrations/discord.rs",
      "src-tauri/src/integrations/discord_artwork.rs",
      "src-tauri/tauri.conf.json",
      "src-tauri/tauri.linux.conf.json",
      "src-tauri/tauri.low-memory.conf.json",
      "src-tauri/Cargo.toml",
      "src-tauri/Cargo.lock",
      "src-tauri/build.rs",
      "src-tauri/capabilities/default.json",
    ]) {
      assert.deepEqual(
        plan("pull_request", { action: "opened" }, [file]),
        fullPlan(),
        file,
      );
    }
  });

  it("keeps package coverage when a platform path is mixed with other changes", () => {
    assert.deepEqual(
      plan("pull_request", { action: "opened" }, [
        "src/app/App.tsx",
        "src-tauri/src/platform/window_modes.rs",
      ]),
      fullPlan(),
    );
  });

  it("decides by paths for opened, synchronize, and reopened alike", () => {
    for (const action of ["opened", "synchronize", "reopened"]) {
      assert.deepEqual(
        plan("pull_request", { action }, ["src/app/App.tsx"]),
        { frontend: true, rust: false, package: false },
        action,
      );
      assert.deepEqual(
        plan("pull_request", { action }, ["PRIVACY.md"]),
        skippedPlan(),
        action,
      );
      assert.deepEqual(
        plan("pull_request", { action }, [
          "src-tauri/src/platform/window_modes.rs",
        ]),
        fullPlan(),
        action,
      );
    }
  });

  it("classifies renames from both diff sides (docs and code)", () => {
    // The CLI uses `git diff --no-renames`, so a rename reaches plan() as
    // the old path plus the new path. Both sides must count, fail-closed.
    assert.deepEqual(
      // docs renamed to frontend code
      plan("pull_request", { action: "opened" }, [
        "docs/guide.md",
        "src/app/App.tsx",
      ]),
      { frontend: true, rust: false, package: false },
    );
    assert.deepEqual(
      // frontend code renamed to docs still counts the deleted code path
      plan("pull_request", { action: "opened" }, [
        "src/app/App.tsx",
        "docs/guide.md",
      ]),
      { frontend: true, rust: false, package: false },
    );
    assert.deepEqual(
      // docs renamed to a platform Rust path needs package coverage
      plan("pull_request", { action: "opened" }, [
        "docs/guide.md",
        "src-tauri/src/platform/window_modes.rs",
      ]),
      fullPlan(),
    );
    assert.deepEqual(
      // platform Rust renamed to docs still counts the deleted platform path
      plan("pull_request", { action: "opened" }, [
        "src-tauri/src/platform/window_modes.rs",
        "docs/window_modes.md",
      ]),
      fullPlan(),
    );
    assert.deepEqual(
      // root meta doc renamed to another root meta doc stays a doc-only skip
      plan("pull_request", { action: "opened" }, ["PRIVACY.md", "README.md"]),
      skippedPlan(),
    );
  });

  it("runs everything for build configuration, unknown, and empty changes", () => {
    for (const paths of [["vite.config.ts"], ["unknown/file"], []]) {
      assert.deepEqual(
        plan("pull_request", { action: "opened" }, paths),
        fullPlan(),
      );
    }
  });

  it("runs everything when release-bundle is present on a normal PR", () => {
    const event = {
      action: "synchronize",
      pull_request: { labels: [{ name: "ReLeAsE-BuNdLe" }] },
    };
    assert.deepEqual(plan("pull_request", event, ["README.md"]), fullPlan());
  });

  it("ignores unrelated label events even when release-bundle remains present", () => {
    const event = {
      action: "labeled",
      label: { name: "needs-review" },
      pull_request: { labels: [{ name: "ReLeAsE-BuNdLe" }] },
    };
    assert.deepEqual(
      plan("pull_request", event, ["src/app/App.tsx"]),
      skippedPlan(),
    );
  });

  it("recomputes by paths when release-bundle is removed", () => {
    const event = {
      action: "unlabeled",
      label: { name: "ReLeAsE-BuNdLe" },
      pull_request: { labels: [] },
    };
    assert.deepEqual(plan("pull_request", event, ["README.md"]), skippedPlan());
    // Removal of release-bundle falls back to the path-based decision,
    // it does not skip the run outright.
    assert.deepEqual(plan("pull_request", event, ["src/app/App.tsx"]), {
      frontend: true,
      rust: false,
      package: false,
    });
    assert.deepEqual(
      plan("pull_request", event, ["src-tauri/src/platform/window_modes.rs"]),
      fullPlan(),
    );
  });

  it("skips runs for removal of an unrelated label", () => {
    const event = {
      action: "unlabeled",
      label: { name: "needs-review" },
      pull_request: { labels: [{ name: "release-bundle" }] },
    };
    assert.deepEqual(
      plan("pull_request", event, ["src/app/App.tsx"]),
      skippedPlan(),
    );
  });

  it("runs everything when release-bundle is added by a labeled event", () => {
    const event = {
      action: "labeled",
      label: { name: "release-bundle" },
      pull_request: { labels: [{ name: "release-bundle" }] },
    };
    assert.deepEqual(
      plan("pull_request", event, ["docs/guide.md"]),
      fullPlan(),
    );
  });

  it("treats label comparisons case-insensitively", () => {
    const changed = {
      action: "labeled",
      label: { name: "RELEASE-BUNDLE" },
      pull_request: { labels: [{ name: "release-bundle" }] },
    };
    assert.deepEqual(plan("pull_request", changed, ["README.md"]), fullPlan());
  });

  it("runs everything for unknown actions", () => {
    assert.deepEqual(
      plan("pull_request", { action: "edited" }, ["README.md"]),
      fullPlan(),
    );
  });

  it("only ever emits the three gate-consumed boolean outputs", () => {
    // ci.yml's gate job consumes exactly frontend/rust/package. A new
    // output would need job + gate wiring in the same change, so lock
    // the shape here instead of letting a job silently disappear.
    for (const paths of [
      ["PRIVACY.md"],
      ["src/app/App.tsx"],
      ["src-tauri/src/main.rs"],
      ["src-tauri/src/platform/window_modes.rs"],
      ["unknown/file"],
    ]) {
      const result = plan("pull_request", { action: "opened" }, paths);
      assert.deepEqual(Object.keys(result).sort(), [
        "frontend",
        "package",
        "rust",
      ]);
      for (const value of Object.values(result)) {
        assert.equal(typeof value, "boolean");
      }
    }
  });
});

// Mirrors the gate job predicate in .github/workflows/ci.yml, which
// check-workflow-triggers.mjs asserts against the YAML itself: the plan
// must succeed, and each planned-true job must succeed while each
// planned-false job must be skipped.
function gateAccepts(outputs, jobResults) {
  return Object.entries(outputs).every(([job, planned]) =>
    planned ? jobResults[job] === "success" : jobResults[job] === "skipped",
  );
}

describe("CI gate semantics for planned outputs", () => {
  it("accepts an all-skipped plan with every job skipped", () => {
    const outputs = plan("pull_request", { action: "opened" }, [
      "PRIVACY.md",
      "docs/guide.md",
    ]);
    assert.deepEqual(outputs, skippedPlan());
    assert.equal(
      gateAccepts(outputs, {
        frontend: "skipped",
        rust: "skipped",
        package: "skipped",
      }),
      true,
    );
  });

  it("accepts each non-empty plan shape with matching job results", () => {
    const cases = [
      [["src/app/App.tsx"], { frontend: "success" }],
      [["src-tauri/src/main.rs"], { frontend: "success", rust: "success" }],
    ];
    for (const [paths, succeeded] of cases) {
      const outputs = plan("pull_request", { action: "opened" }, paths);
      const jobResults = Object.fromEntries(
        Object.entries(outputs).map(([job, planned]) => [
          job,
          planned ? succeeded[job] : "skipped",
        ]),
      );
      assert.equal(gateAccepts(outputs, jobResults), true, paths.join(","));
    }
    const full = plan("pull_request", { action: "opened" }, [
      "src-tauri/src/platform/window_modes.rs",
    ]);
    assert.equal(
      gateAccepts(full, {
        frontend: "success",
        rust: "success",
        package: "success",
      }),
      true,
    );
  });

  it("rejects a planned job that disappeared or mismatched", () => {
    const outputs = plan("pull_request", { action: "opened" }, [
      "src-tauri/src/platform/window_modes.rs",
    ]);
    // A planned package job reporting "skipped" must not stay green.
    assert.equal(
      gateAccepts(outputs, {
        frontend: "success",
        rust: "success",
        package: "skipped",
      }),
      false,
    );
    // A skipped-plan job reporting success must not pass either.
    assert.equal(
      gateAccepts(skippedPlan(), {
        frontend: "success",
        rust: "skipped",
        package: "skipped",
      }),
      false,
    );
  });
});

function git(repo, args) {
  const result = spawnSync("git", args, { cwd: repo, encoding: "utf8" });
  assert.equal(result.status, 0, result.stderr);
}

function writeRepoFile(repo, relativePath, contents) {
  const absolutePath = path.join(repo, relativePath);
  mkdirSync(path.dirname(absolutePath), { recursive: true });
  writeFileSync(absolutePath, contents);
}

function makeRepo() {
  const repo = mkdtempSync(path.join(os.tmpdir(), "ci-plan-test-"));
  tempRoots.push(repo);
  git(repo, ["init", "-q"]);
  git(repo, ["config", "user.name", "CI plan test"]);
  git(repo, ["config", "user.email", "ci-plan@example.invalid"]);
  writeRepoFile(repo, "README.md", "base\n");
  git(repo, ["add", "--", "."]);
  git(repo, ["-c", "commit.gpgsign=false", "commit", "-qm", "base"]);
  return repo;
}

function commit(repo, message) {
  git(repo, ["add", "--", "."]);
  git(repo, ["-c", "commit.gpgsign=false", "commit", "-qm", message]);
  return spawnSync("git", ["rev-parse", "HEAD"], {
    cwd: repo,
    encoding: "utf8",
  }).stdout.trim();
}

function invokeCli(repo, baseSha, headSha) {
  const eventPath = path.join(repo, ".git", "event.json");
  const outputPath = path.join(repo, ".git", "github-output");
  writeFileSync(
    eventPath,
    JSON.stringify({
      action: "synchronize",
      pull_request: {
        base: { sha: baseSha },
        head: { sha: headSha },
        labels: [],
      },
    }),
  );
  writeFileSync(outputPath, "");
  const result = spawnSync(process.execPath, [scriptPath], {
    cwd: repo,
    encoding: "utf8",
    env: {
      ...process.env,
      GITHUB_EVENT_NAME: "pull_request",
      GITHUB_EVENT_PATH: eventPath,
      GITHUB_OUTPUT: outputPath,
    },
  });
  return { result, output: readFileSync(outputPath, "utf8") };
}

describe("CI planner CLI Git diff", () => {
  it("reports both sides of a cross-category rename and deletion", () => {
    const repo = makeRepo();
    writeRepoFile(repo, "src-tauri/src/file.rs", "content\n");
    const base = commit(repo, "add old path");
    mkdirSync(path.join(repo, "src"), { recursive: true });
    git(repo, ["mv", "src-tauri/src/file.rs", "src/new.ts"]);
    const renamed = commit(repo, "rename source");
    const renameResult = invokeCli(repo, base, renamed);
    assert.equal(renameResult.result.status, 0, renameResult.result.stderr);
    assert.match(renameResult.output, /frontend=true/);
    assert.match(renameResult.output, /rust=true/);
    assert.match(renameResult.output, /package=false/);

    const beforeDeletion = renamed;
    git(repo, ["rm", "src/new.ts"]);
    const deleted = commit(repo, "delete source");
    const deletionResult = invokeCli(repo, beforeDeletion, deleted);
    assert.equal(deletionResult.result.status, 0, deletionResult.result.stderr);
    assert.match(deletionResult.output, /frontend=true/);
    assert.match(deletionResult.output, /rust=false/);
    assert.match(deletionResult.output, /package=false/);
  });

  it("keeps package coverage when a doc is renamed to a platform path", () => {
    const repo = makeRepo();
    writeRepoFile(repo, "docs/guide.md", "guide\n");
    const base = commit(repo, "add docs");
    mkdirSync(path.join(repo, "src-tauri/src/platform"), { recursive: true });
    git(repo, [
      "mv",
      "docs/guide.md",
      "src-tauri/src/platform/window_modes.rs",
    ]);
    const head = commit(repo, "rename docs to platform source");
    const { result, output } = invokeCli(repo, base, head);
    assert.equal(result.status, 0, result.stderr);
    assert.match(output, /frontend=true/);
    assert.match(output, /rust=true/);
    assert.match(output, /package=true/);
  });

  it("skips a rename between documentation paths via the CLI diff", () => {
    const repo = makeRepo();
    writeRepoFile(repo, "PRIVACY.md", "policy\n");
    const base = commit(repo, "add meta doc");
    mkdirSync(path.join(repo, "docs"), { recursive: true });
    git(repo, ["mv", "PRIVACY.md", "docs/privacy.md"]);
    const head = commit(repo, "rename meta doc into docs");
    const { result, output } = invokeCli(repo, base, head);
    assert.equal(result.status, 0, result.stderr);
    assert.match(output, /frontend=false/);
    assert.match(output, /rust=false/);
    assert.match(output, /package=false/);
  });

  it("handles filenames containing newlines without splitting or losing paths", () => {
    const repo = makeRepo();
    const base = spawnSync("git", ["rev-parse", "HEAD"], {
      cwd: repo,
      encoding: "utf8",
    }).stdout.trim();
    writeRepoFile(repo, "src/file\nname.ts", "content\n");
    const head = commit(repo, "add newline path");
    const { result, output } = invokeCli(repo, base, head);
    assert.equal(result.status, 0, result.stderr);
    assert.match(output, /frontend=true/);
    assert.match(output, /rust=false/);
  });

  it("fails closed when a PR diff ref is missing", () => {
    const repo = makeRepo();
    const head = spawnSync("git", ["rev-parse", "HEAD"], {
      cwd: repo,
      encoding: "utf8",
    }).stdout.trim();
    const eventPath = path.join(repo, ".git", "event.json");
    const outputPath = path.join(repo, ".git", "github-output");
    writeFileSync(
      eventPath,
      JSON.stringify({
        action: "synchronize",
        pull_request: {
          base: { sha: "missing-ref" },
          head: { sha: head },
          labels: [],
        },
      }),
    );
    writeFileSync(outputPath, "");
    const result = spawnSync(process.execPath, [scriptPath], {
      cwd: repo,
      encoding: "utf8",
      env: {
        ...process.env,
        GITHUB_EVENT_NAME: "pull_request",
        GITHUB_EVENT_PATH: eventPath,
        GITHUB_OUTPUT: outputPath,
      },
    });
    assert.notEqual(result.status, 0);
    assert.equal(readFileSync(outputPath, "utf8"), "");
  });
});
