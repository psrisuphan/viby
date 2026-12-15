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

  it("skips documentation-only changes", () => {
    assert.deepEqual(
      plan("pull_request", { action: "opened" }, [
        "README.md",
        "docs/guide.md",
      ]),
      skippedPlan(),
    );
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
