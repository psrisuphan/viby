import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { parseRustToolchain } from "./rust-toolchain.mjs";

function assertPinnedExternalActions(source, file) {
  for (const [, rawTarget] of source.matchAll(
    /^\s*(?:-\s+)?uses:\s*([^#\r\n]+)/gm,
  )) {
    const target = rawTarget.trim().replace(/^(['"])(.*)\1$/, "$2");
    if (target.startsWith("./")) continue;
    assert.match(
      target,
      /^[\w.-]+\/[\w.-]+(?:\/[\w./-]+)?@[0-9a-f]{40}$/,
      `${file}: external action ${target} must use a full commit SHA`,
    );
  }
}

const workflowDir = ".github/workflows";
for (const file of readdirSync(workflowDir)) {
  if (!/\.ya?ml$/.test(file)) continue;
  assertPinnedExternalActions(
    readFileSync(`${workflowDir}/${file}`, "utf8"),
    file,
  );
}
const actionsDir = ".github/actions";
if (existsSync(actionsDir)) {
  for (const file of readdirSync(actionsDir, { recursive: true })) {
    if (!/\.ya?ml$/.test(file)) continue;
    assertPinnedExternalActions(
      readFileSync(`${actionsDir}/${file}`, "utf8"),
      `${actionsDir}/${file}`,
    );
  }
}
const rustToolchain = parseRustToolchain(
  readFileSync("rust-toolchain.toml", "utf8"),
);
assert.match(
  rustToolchain.channel,
  /^\d+\.\d+\.\d+$/,
  "Rust must use an exact compiler version",
);
for (const component of ["clippy", "rustfmt"]) {
  assert.ok(
    rustToolchain.components?.includes(component),
    `rust-toolchain.toml must include the ${component} component`,
  );
}

const workflow = readFileSync(".github/workflows/ci.yml", "utf8");

// Match the workflow's indentation so step fields cannot satisfy job checks.
function block(source, key, indent) {
  const heading = new RegExp(`^ {${indent}}${key}:[ \\t]*\\r?$`, "m");
  const match = heading.exec(source);
  assert.ok(match, `CI must declare ${key}`);
  return source
    .slice(match.index + match[0].length + 1)
    .split(new RegExp(`^ {0,${indent}}[^ #\\r\\n]`, "m"), 1)[0];
}

function nestedBlock(source, path) {
  return path.reduce(
    (current, [key, indent]) => block(current, key, indent),
    source,
  );
}

function jobBlock(workflowSource, jobName) {
  return nestedBlock(workflowSource, [
    ["jobs", 0],
    [jobName, 2],
  ]);
}

function splitSteps(stepsSource) {
  return stepsSource.split(/^ {6}- /m).slice(1);
}

function stepsOf(workflowSource, jobName) {
  return splitSteps(
    nestedBlock(workflowSource, [
      ["jobs", 0],
      [jobName, 2],
      ["steps", 4],
    ]),
  );
}

function field(source, key, indent) {
  return source
    .match(new RegExp(`^ {${indent}}${key}:[ \\t]*(.+)$`, "m"))?.[1]
    .trim();
}

function list(value) {
  assert.match(value ?? "", /^\[.*\]$/, "expected an inline YAML list");
  return value
    .slice(1, -1)
    .split(",")
    .map((item) => item.trim());
}

function condition(source) {
  return field(source, "if", 4)?.replace(/^\$\{\{\s*(.*?)\s*\}\}$/, "$1");
}

function pinnedActionStep(job, action) {
  const steps = splitSteps(block(job, "steps", 4));
  const prefix = `uses: ${action}@`;
  const matches = steps.filter((step) => step.startsWith(prefix));
  assert.equal(matches.length, 1, `expected exactly one ${action} step`);
  assert.match(
    matches[0].split(/\r?\n/, 1)[0].slice(prefix.length),
    /^[0-9a-f]{40}(?:[ \t]+#[^\r\n]*)?$/,
    `${action} must be pinned to a full commit SHA`,
  );
  return matches[0];
}

const labeler = readFileSync(".github/workflows/labeler.yml", "utf8");
const labelEvents = block(labeler, "on", 0);
assert.doesNotMatch(labelEvents, /pull_request_target/);
assert.deepEqual(
  list(field(block(labelEvents, "pull_request", 2), "types", 4)).sort(),
  ["opened", "reopened", "synchronize"],
);
const labelJob = jobBlock(labeler, "labeler");
assert.equal(
  condition(labelJob),
  "github.event.pull_request.head.repo.full_name == github.repository && github.event.pull_request.user.login != 'dependabot[bot]' && github.actor != 'dependabot[bot]'",
  "only same-repository PRs without a Dependabot author or actor may run the labeler",
);
assert.doesNotMatch(labelJob, /actions\/checkout@/);

const security = readFileSync(".github/workflows/security.yml", "utf8");
assert.equal(
  field(
    nestedBlock(security, [
      ["on", 0],
      ["push", 2],
    ]),
    "tags",
    4,
  ),
  '["v*"]',
  "release tags must trigger the Security workflow",
);
assert.equal(
  condition(jobBlock(security, "codeql")),
  "github.ref_type != 'tag'",
  "CodeQL must not run for release tags",
);
const securityConcurrency = block(security, "concurrency", 0);
assert.equal(
  field(securityConcurrency, "group", 2),
  `\${{ github.workflow }}-\${{ github.event_name == 'pull_request' && format('pr-{0}', github.event.pull_request.number) || format('run-{0}', github.run_id) }}`,
  "only runs of the same PR may share a Security concurrency group",
);
assert.equal(
  field(securityConcurrency, "cancel-in-progress", 2),
  `\${{ github.event_name == 'pull_request' }}`,
  "Security runs on main, tags and schedules must not be cancelled",
);
const scanSteps = stepsOf(security, "codeql");
const scanDecision = scanSteps.find((step) =>
  step.startsWith("name: Decide whether to scan"),
);
assert.ok(scanDecision, "CodeQL must decide whether to scan once");
assert.equal(field(scanDecision, "id", 8), "scan");
assert.equal(
  field(scanDecision, "if", 8),
  undefined,
  "CodeQL decision step must run on every event",
);
for (const action of ["init", "analyze"]) {
  const step = scanSteps.find((candidate) =>
    candidate.startsWith(`uses: github/codeql-action/${action}@`),
  );
  assert.equal(
    step ? field(step, "if", 8) : undefined,
    "steps.scan.outputs.required == 'true'",
    "CodeQL init and analyze must share the decision output",
  );
}
const auditSteps = stepsOf(security, "rustsec");
const auditDecision = auditSteps.find((step) =>
  step.startsWith("name: Decide whether to audit Cargo dependencies"),
);
assert.ok(auditDecision, "rustsec must decide whether to audit once");
assert.equal(
  field(auditDecision, "id", 8),
  "audit",
  "rustsec decision step must publish its output",
);
assert.equal(
  field(auditDecision, "if", 8),
  undefined,
  "rustsec decision step must run on every event",
);
assert.equal(
  field(auditDecision, "REF_TYPE", 10),
  `\${{ github.ref_type }}`,
  "rustsec decision must inspect the ref type",
);
assert.equal(
  field(auditDecision, "EVENT_NAME", 10),
  `\${{ github.event_name }}`,
  "rustsec decision must inspect the event name",
);
assert.match(
  auditDecision,
  /if \[\[ "\$REF_TYPE" == "tag" \|\| "\$EVENT_NAME" == "schedule" \|\| "\$EVENT_NAME" == "workflow_dispatch" \]\]; then\n\s+echo "required=true" >> "\$GITHUB_OUTPUT"/,
  "release tags and scheduled/manual runs must force the advisory audit",
);
for (const stepPrefix of [
  "uses: taiki-e/install-action@",
  "name: Audit Rust dependencies",
]) {
  const step = auditSteps.find((candidate) => candidate.startsWith(stepPrefix));
  assert.equal(
    step ? field(step, "if", 8) : undefined,
    "steps.audit.outputs.required == 'true'",
    "rustsec install and audit steps must share the decision output",
  );
}

const triggers = block(workflow, "on", 0);
const pullRequest = block(triggers, "pull_request", 2);
const push = block(triggers, "push", 2);
assert.deepEqual(list(field(pullRequest, "types", 4)).sort(), [
  "labeled",
  "opened",
  "reopened",
  "synchronize",
  "unlabeled",
]);
assert.deepEqual(list(field(push, "branches", 4)), ["main"]);
assert.equal(field(push, "tags", 4), '["v*"]');
assert.doesNotMatch(triggers, /^ {4}(?:paths(?:-ignore)?|branches-ignore):/m);
assert.doesNotMatch(pullRequest, /^ {4}branches:/m);

const isPullRequest = "github.event_name == 'pull_request'";
const isLabelChange =
  "(github.event.action == 'labeled' || github.event.action == 'unlabeled')";
const isNotLabelChange =
  "(github.event.action != 'labeled' && github.event.action != 'unlabeled')";
const labelName = "github.event.label.name";
const concurrency = block(workflow, "concurrency", 0);
assert.equal(
  field(concurrency, "group", 2),
  `\${{ github.workflow }}-` +
    `\${{ ${isPullRequest} && (${isNotLabelChange} || ${labelName} == 'release-bundle') && format('pr-{0}', github.event.pull_request.number) || format('run-{0}', github.run_id) }}`,
  "unrelated label events and pushes must not share the cancellable PR group",
);
assert.equal(
  field(concurrency, "cancel-in-progress", 2),
  `\${{ ${isPullRequest} }}`,
  "new runs must cancel older runs only for pull requests",
);

const jobs = block(workflow, "jobs", 0);
const plan = block(jobs, "plan", 2);
assert.equal(condition(plan), undefined, "plan must run on every CI trigger");
const work = ["frontend", "rust", "package"];
const outputs = block(plan, "outputs", 4);
assert.equal(
  field(outputs, "check-suffix", 6),
  `\${{ ${isPullRequest} && ${isLabelChange} && ${labelName} != 'release-bundle' && ' (unrelated label)' || '' }}`,
  "only unrelated PR label changes may get distinct check names",
);
const steps = splitSteps(block(plan, "steps", 4));
const checkoutIndex = steps.indexOf(pinnedActionStep(plan, "actions/checkout"));
assert.notEqual(checkoutIndex, -1, "plan must check out the repository");
assert.match(steps[checkoutIndex], /^ {10}fetch-depth: 0$/m);
const plannerIndex = steps.findIndex((step) =>
  /^(?: {8})?run: node scripts\/ci-plan\.mjs$/m.test(step),
);
assert.ok(plannerIndex > checkoutIndex, "plan must run the CLI after checkout");
const checkerIndex = steps.findIndex((step) =>
  /^(?: {8})?run: npm run check:workflow-triggers$/m.test(step),
);
assert.ok(
  checkerIndex > checkoutIndex && checkerIndex < plannerIndex,
  "plan must run the checker before the planner, including on skipped PRs",
);
const plannerId =
  steps[plannerIndex].match(/^ {8}id: ([\w-]+)$/m)?.[1] ??
  steps[plannerIndex].match(/^id: ([\w-]+)$/m)?.[1];
assert.ok(plannerId, "the planner step must have an output-producing ID");

function assertWorkJob(job, name) {
  const needs = field(job, "needs", 4);
  assert.deepEqual(needs === "plan" ? [needs] : list(needs), ["plan"]);
  assert.equal(
    condition(job),
    `needs.plan.outputs.${name} == 'true'`,
    `${name} must run only when its plan output is true`,
  );
}

for (const name of work) {
  assert.equal(
    field(outputs, name, 6),
    `\${{ steps.${plannerId}.outputs.${name} }}`,
    `plan must forward the CLI's ${name} output`,
  );
  assertWorkJob(block(jobs, name, 2), name);
}

const frontend = block(jobs, "frontend", 2);
const packageBlock = block(jobs, "package", 2);
const rustBlock = block(jobs, "rust", 2);
const gate = block(jobs, "gate", 2);
for (const [job, name] of [
  [frontend, "Frontend checks"],
  [rustBlock, "Rust checks"],
  [packageBlock, `Tauri package (\${{ matrix.os }})`],
  [gate, "CI gate"],
]) {
  assert.equal(
    field(job, "name", 4),
    `${name}\${{ needs.plan.outputs.check-suffix }}`,
    `${name} must keep its normal check name and append the planned suffix`,
  );
}
assert.deepEqual(list(field(gate, "needs", 4)).sort(), [
  "frontend",
  "package",
  "plan",
  "rust",
]);
assert.equal(
  condition(gate),
  "always()",
  "gate must run even after skips or failures",
);

function assertGateGuard(job) {
  // Verify the failure step as a unit; a plan failure must independently
  // trigger it, even when all downstream jobs were skipped.
  const guard = job.match(
    /^ {8}if: >-\n([\s\S]*?)^ {8}run: \|\n((?:^ {10}[^\n]*\n?)+)/m,
  );
  assert.ok(guard, "gate must have a conditional failure step");
  assert.doesNotMatch(job, /^ {4}(?: {4})?continue-on-error:/m);
  const success = [
    "needs.plan.result == 'success'",
    ...work.map(
      (name) =>
        `((needs.plan.outputs.${name} == 'true' && needs.${name}.result == 'success') || ` +
        `(needs.plan.outputs.${name} == 'false' && needs.${name}.result == 'skipped'))`,
    ),
  ].join(" && ");
  assert.equal(
    guard[1]
      .trim()
      .replace(/\s+/g, " ")
      .replace(/\( /g, "(")
      .replace(/ \)/g, ")"),
    `\${{ always() && !(${success}) }}`,
    "gate must reject planning failure and every job result that disagrees with the plan",
  );
  assert.match(guard[2], /^ {10}exit 1[ \t]*$/m);
}

assertGateGuard(gate);
assert.throws(
  () => assertGateGuard(gate.replace("needs.plan.result == 'success' &&", "")),
  /gate must reject planning failure/,
);
assert.throws(
  () => assertGateGuard(gate.replace("always() && !(", "!(")),
  /gate must reject planning failure/,
  "the failure step must bypass the implicit success() condition",
);

assert.throws(
  () => assertWorkJob(frontend.replace("== 'true'", "!= 'true'"), "frontend"),
  /frontend must run only/,
);

for (const job of [plan, frontend, rustBlock, packageBlock]) {
  const checkout = pinnedActionStep(job, "actions/checkout");
  assert.equal(
    field(block(checkout, "with", 8), "persist-credentials", 10),
    "false",
    "every checkout must avoid persisting credentials",
  );
  const setup = pinnedActionStep(job, "actions/setup-node");
  const inputs = block(setup, "with", 8);
  assert.equal(field(inputs, "node-version", 10), "22");
  assert.equal(field(inputs, "cache", 10), job === plan ? undefined : "npm");
  if (job === plan) {
    assert.equal(field(inputs, "package-manager-cache", 10), "false");
  }
}

function assertRustNpmInstallOrdering(jobBlock) {
  const setup = pinnedActionStep(jobBlock, "actions/setup-node");
  const nodeSetupIndex = jobBlock.indexOf(setup);

  const install = jobBlock.match(/^\s*- run:\s*npm ci\s*$/m);
  assert.ok(install, "Rust job must install npm dependencies with npm ci");
  assert.ok(
    nodeSetupIndex < install.index,
    "Rust job must run npm ci after Node setup",
  );

  const dependencyScripts = [
    ...jobBlock.matchAll(/^\s*- run:\s*npm run\s+[^\r\n]+/gm),
  ];
  assert.ok(
    dependencyScripts.length > 0,
    "Rust job must include dependency-using npm scripts",
  );
  for (const script of dependencyScripts) {
    assert.ok(
      install.index < script.index,
      "Rust job npm ci must precede every dependency-using npm script",
    );
  }
}

assertRustNpmInstallOrdering(rustBlock);

const rustNpmInstall = rustBlock.match(/^\s*- run:\s*npm ci\s*$/m);
const firstRustNpmScript = rustBlock.match(/^\s*- run:\s*npm run\s+[^\r\n]+/m);
assert.ok(rustNpmInstall && firstRustNpmScript);
const installAfterFirstScript = rustBlock
  .replace(`${rustNpmInstall[0]}\n`, "")
  .replace(
    firstRustNpmScript[0],
    `${firstRustNpmScript[0]}\n${rustNpmInstall[0]}`,
  );
assert.throws(
  () => assertRustNpmInstallOrdering(installAfterFirstScript),
  /npm ci must precede every dependency-using npm script/,
  "workflow fixtures must reject Rust scripts that run before npm ci",
);

function assertFrontendToolingSteps(jobBlock) {
  const install = jobBlock.match(/^\s*- run:\s*npm ci\s*$/m);
  assert.ok(install, "Frontend job must install npm dependencies with npm ci");
  for (const script of ["typecheck:tooling", "check:browser-test-isolation"]) {
    const step = jobBlock.match(
      new RegExp(`^\\s*- run:\\s*npm run ${script}\\s*$`, "m"),
    );
    assert.ok(step, `Frontend job must run npm run ${script}`);
    assert.ok(
      install.index < step.index,
      `Frontend job npm ci must precede npm run ${script}`,
    );
  }
}

assertFrontendToolingSteps(frontend);
assert.throws(
  () =>
    assertFrontendToolingSteps(
      frontend.replace("      - run: npm run typecheck:tooling\n", ""),
    ),
  /Frontend job must run npm run typecheck:tooling/,
  "workflow fixtures must reject a Frontend job missing tooling typecheck",
);
assert.throws(
  () =>
    assertFrontendToolingSteps(
      frontend.replace(
        "      - run: npm run check:browser-test-isolation\n",
        "",
      ),
    ),
  /Frontend job must run npm run check:browser-test-isolation/,
  "workflow fixtures must reject a Frontend job missing browser-test isolation",
);

const rustToolchainAction = readFileSync(
  ".github/actions/check-rust-toolchain/action.yml",
  "utf8",
);
assert.match(
  rustToolchainAction,
  /^\s+using: composite$/m,
  "Rust toolchain verification must be a composite action",
);
assert.match(
  rustToolchainAction,
  /^\s+run: bash scripts\/check-rust-toolchain\.sh$/m,
  "the composite action must run the checked-in toolchain verifier",
);

function assertRustCacheWorkspace(jobBlock, jobName) {
  const cacheStep = pinnedActionStep(jobBlock, "Swatinem/rust-cache");
  const verifySteps = splitSteps(block(jobBlock, "steps", 4)).filter((step) =>
    step
      .split(/\r?\n/)
      .some(
        (line) =>
          line.trim() === "uses: ./.github/actions/check-rust-toolchain",
      ),
  );
  assert.equal(
    verifySteps.length,
    1,
    `${jobName} must verify the pinned toolchain through the composite action`,
  );
  const verify = jobBlock.indexOf(verifySteps[0]);
  assert.ok(
    verify >= 0 && verify < jobBlock.indexOf(cacheStep),
    `${jobName} must select the pinned compiler before caching`,
  );
  assert.equal(
    field(block(cacheStep, "with", 8), "cache-on-failure", 10),
    "true",
    `${jobName} must save its Rust cache on failure`,
  );
  assert.match(
    cacheStep,
    /workspaces:\s*\|\n\s+src-tauri -> target(?:\s|$)/,
    `${jobName} must cache the nested Tauri target directory`,
  );
}

assertRustCacheWorkspace(rustBlock, "Rust job");
assertRustCacheWorkspace(packageBlock, "package job");

for (const [job, jobName, guard] of [
  [rustBlock, "Rust job", undefined],
  [packageBlock, "package job", "runner.os == 'Linux'"],
]) {
  const install = splitSteps(block(job, "steps", 4)).filter((step) =>
    /^ {8}uses: \.\/\.github\/actions\/install-linux-deps$/m.test(step),
  );
  assert.equal(
    install.length,
    1,
    `${jobName} must install Linux packages through the composite action`,
  );
  assert.equal(field(install[0], "if", 8), guard);
}
assert.doesNotMatch(
  workflow,
  /apt-get/,
  "Linux packages must come from scripts/install-linux-deps.sh",
);
const linuxDepsAction = readFileSync(
  ".github/actions/install-linux-deps/action.yml",
  "utf8",
);
assert.match(
  linuxDepsAction,
  /uses: actions\/cache@[^\n]+\n\s+if: github\.ref_type != 'tag'\n/,
  "release tags must install fresh Linux packages",
);

// Job level matters: rust-cache keys on CARGO_* only if its own step sees them.
const packageEnv = block(packageBlock, "env", 4);
const shipsBundle =
  "(github.ref_type == 'tag' || contains(github.event.pull_request.labels.*.name, 'release-bundle'))";
for (const [name, shipped, quick] of [
  ["CARGO_PROFILE_RELEASE_LTO", "true", "false"],
  ["CARGO_PROFILE_RELEASE_CODEGEN_UNITS", "1", "16"],
]) {
  assert.equal(
    field(packageEnv, name, 6),
    `\${{ ${shipsBundle} && '${shipped}' || '${quick}' }}`,
    `${name} must match the shipped profile for tags and release-bundle PRs`,
  );
}
const releaseProfile = readFileSync("src-tauri/Cargo.toml", "utf8")
  .split("[profile.release]")[1]
  ?.split(/^\[/m)[0];
assert.match(releaseProfile ?? "", /^lto = true$/m);
assert.match(releaseProfile ?? "", /^codegen-units = 1$/m);

assert.match(plan, /run: node scripts\/release-version\.mjs$/m);
assert.match(
  plan,
  /if: github\.ref_type == 'tag'\s+shell: bash\s+run: node scripts\/release-version\.mjs "\$GITHUB_REF_NAME"/,
);
const upload = pinnedActionStep(packageBlock, "actions/upload-artifact");
assert.deepEqual(
  list(
    field(
      nestedBlock(packageBlock, [
        ["strategy", 4],
        ["matrix", 6],
      ]),
      "os",
      8,
    ),
  ).sort(),
  ["macos-latest", "ubuntu-22.04", "windows-latest"],
);
const buildIndex = packageBlock.indexOf("npm run tauri build -- --ci");
const verifyIndex = packageBlock.search(
  /node scripts\/release-bundles\.mjs "\$\{\{ runner\.os \}\}"/,
);
assert.ok(buildIndex >= 0 && buildIndex < verifyIndex);
assert.ok(verifyIndex < packageBlock.indexOf(upload));
const artifact = block(upload, "with", 8);
assert.equal(field(artifact, "path", 10), "release-artifacts/");
assert.equal(field(artifact, "if-no-files-found", 10), "error");
assert.match(field(artifact, "name", 10), /runner\.os/);

const draft = block(jobs, "draft-release", 2);
assert.equal(field(draft, "needs", 4), "gate", "drafts must wait for the gate");
assert.equal(
  condition(draft),
  "github.event_name == 'push' && github.ref_type == 'tag'",
  "only pushed tags may draft a release",
);
assert.equal(field(block(workflow, "permissions", 0), "contents", 2), "read");
assert.equal(
  workflow.match(/^\s+[\w-]+: write\b/gm)?.length,
  1,
  "only the draft job may write",
);
assert.equal(field(block(draft, "permissions", 4), "contents", 6), "write");
assert.equal(
  field(
    block(pinnedActionStep(draft, "actions/checkout"), "with", 8),
    "persist-credentials",
    10,
  ),
  "false",
);
const draftOrder = [
  "gh run list --workflow security.yml",
  "uses: actions/download-artifact@",
  "node scripts/release-draft.mjs",
  "gh release create",
].map((text) => draft.indexOf(text));
assert.ok(
  draftOrder.every((at, index) => at > (draftOrder[index - 1] ?? 0)),
  "the draft job must check security, then verify installers, then draft",
);
assert.match(
  draft,
  /gh release create "\$GITHUB_REF_NAME" --draft --verify-tag/,
);
assert.match(
  draft,
  /gh release create [^\n]*--notes-file notes\.md --generate-notes /,
  "drafts must combine the changelog notes with the merged pull requests",
);
assert.doesNotMatch(
  workflow,
  /--draft=false|gh release edit/,
  "CI must never publish a release",
);

execFileSync(
  process.execPath,
  [
    "--test",
    "scripts/ci-plan.test.mjs",
    "scripts/check-clippy-baseline.test.mjs",
    "scripts/measure-memory.test.mjs",
    "scripts/rust-toolchain.test.mjs",
    "scripts/biome-budget.test.mjs",
    "scripts/release-version.test.mjs",
    "scripts/release-bundles.test.mjs",
    "scripts/release-draft.test.mjs",
    "scripts/sample-native-resources.test.mjs",
  ],
  { stdio: "inherit" },
);

console.info(
  "CI workflow wiring, gates, check names, concurrency, install ordering, and caches passed.",
);
