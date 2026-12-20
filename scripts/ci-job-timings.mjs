import { execFile } from "node:child_process";
import { pathToFileURL } from "node:url";
import { promisify } from "node:util";

const execFileAsync = promisify(execFile);

function parseArgs(argv) {
  const args = { limit: 60, workflow: "ci.yml" };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--limit") {
      index += 1;
      args.limit = Number.parseInt(argv[index], 10);
    } else if (arg === "--workflow") {
      index += 1;
      args.workflow = argv[index];
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  if (!Number.isInteger(args.limit) || args.limit <= 0) {
    throw new Error("--limit must be a positive integer");
  }
  return args;
}

async function ghJson(args) {
  const { stdout } = await execFileAsync("gh", args, {
    maxBuffer: 64 * 1024 * 1024,
  });
  return JSON.parse(stdout);
}

export function summarizeDurations(durations) {
  if (!durations.length) return null;
  const sorted = [...durations].sort((a, b) => a - b);
  const at = (fraction) =>
    sorted[
      Math.min(sorted.length - 1, Math.ceil(fraction * sorted.length) - 1)
    ];
  const median =
    sorted.length % 2
      ? sorted[(sorted.length - 1) / 2]
      : (sorted[sorted.length / 2 - 1] + sorted[sorted.length / 2]) / 2;
  return {
    count: sorted.length,
    median,
    p95: at(0.95),
    min: sorted[0],
    max: sorted[sorted.length - 1],
  };
}

export function formatDuration(seconds) {
  if (seconds == null || Number.isNaN(seconds)) return "—";
  const rounded = Math.round(seconds);
  if (rounded < 60) return `${rounded}s`;
  const minutes = Math.floor(rounded / 60);
  return `${minutes}m ${String(rounded % 60).padStart(2, "0")}s`;
}

function normalizeJobName(name) {
  return name.replace(/ \(unrelated label\)$/, "");
}

function jobDurationSeconds(job) {
  if (!job.started_at || !job.completed_at) return null;
  const seconds =
    (Date.parse(job.completed_at) - Date.parse(job.started_at)) / 1000;
  return seconds >= 0 ? seconds : null;
}

function rustCacheStepSeconds(job) {
  const step = (job.steps ?? []).find(
    (candidate) =>
      candidate.name.includes("Swatinem/rust-cache") &&
      !candidate.name.startsWith("Post Run"),
  );
  if (!step?.started_at || !step?.completed_at) return null;
  const seconds =
    (Date.parse(step.completed_at) - Date.parse(step.started_at)) / 1000;
  return seconds >= 0 ? seconds : null;
}

async function mapWithConcurrency(items, concurrency, worker) {
  const results = new Array(items.length);
  let next = 0;
  async function runner() {
    while (next < items.length) {
      const index = next;
      next += 1;
      results[index] = await worker(items[index], index);
    }
  }
  await Promise.all(
    Array.from({ length: Math.min(concurrency, items.length) }, runner),
  );
  return results;
}

const JOB_ORDER = [
  "Plan CI",
  "Frontend checks",
  "Rust checks",
  "Tauri package (macos-latest)",
  "Tauri package (ubuntu-22.04)",
  "Tauri package (windows-latest)",
  "CI gate",
];

async function collect({ limit, workflow }) {
  const { nameWithOwner } = await ghJson([
    "repo",
    "view",
    "--json",
    "nameWithOwner",
  ]);
  const runs = (
    await ghJson([
      "run",
      "list",
      "--workflow",
      workflow,
      "--limit",
      String(limit),
      "--json",
      "databaseId,event,status,conclusion,createdAt",
    ])
  ).filter((run) => run.status === "completed");
  const sampled = runs.slice(0, limit);

  const runsWithJobs = await mapWithConcurrency(sampled, 6, async (run) => {
    const { jobs } = await ghJson([
      "api",
      `repos/${nameWithOwner}/actions/runs/${run.databaseId}/jobs`,
    ]);
    return { run, jobs: jobs ?? [] };
  });

  const byJob = new Map();
  const stats = {
    prRuns: 0,
    prRunsWithPackage: 0,
    prPackageInstances: 0,
    pushRuns: 0,
    otherRuns: 0,
  };
  for (const { run, jobs } of runsWithJobs) {
    if (run.event === "pull_request") stats.prRuns += 1;
    else if (run.event === "push") stats.pushRuns += 1;
    else stats.otherRuns += 1;
    const packageJobs = jobs.filter(
      (job) =>
        job.conclusion !== "skipped" &&
        normalizeJobName(job.name).startsWith("Tauri package"),
    );
    if (run.event === "pull_request" && packageJobs.length) {
      stats.prRunsWithPackage += 1;
      stats.prPackageInstances += packageJobs.length;
    }
    for (const job of jobs) {
      if (job.conclusion === "skipped") continue;
      const duration = jobDurationSeconds(job);
      if (duration == null) continue;
      const name = normalizeJobName(job.name);
      const entry = byJob.get(name) ?? { durations: [], cacheSteps: [] };
      entry.durations.push(duration);
      const cacheSeconds = rustCacheStepSeconds(job);
      if (cacheSeconds != null) entry.cacheSteps.push(cacheSeconds);
      byJob.set(name, entry);
    }
  }
  return { nameWithOwner, sampled, byJob, stats };
}

function renderReport({
  nameWithOwner,
  sampled,
  byJob,
  stats,
  workflow,
  limit,
}) {
  const lines = [];
  const generated = new Date().toISOString().slice(0, 10);
  const created = sampled
    .map((run) => run.createdAt)
    .filter(Boolean)
    .sort();
  lines.push("# CI job timings", "");
  lines.push(
    `Baseline snapshot generated ${generated} from the GitHub Actions API`,
    `for \`${nameWithOwner}\` (workflow \`${workflow}\`), via`,
    "`node scripts/ci-job-timings.mjs`. Durations are job wall-clock",
    "(`completed_at - started_at`); skipped jobs are excluded.",
    "",
  );
  if (created.length) {
    lines.push(
      `Sample: ${sampled.length} completed runs, ${created[0]} to ${created[created.length - 1]}.`,
      "",
    );
  }

  lines.push("## Per-job durations", "");
  lines.push(
    "| Job | Samples | Median | p95 | Min | Max | Median rust-cache step |",
    "| --- | ---: | ---: | ---: | ---: | ---: | ---: |",
  );
  const names = [...byJob.keys()].sort((a, b) => {
    const orderA = JOB_ORDER.indexOf(a);
    const orderB = JOB_ORDER.indexOf(b);
    if (orderA !== -1 || orderB !== -1) {
      return (orderA === -1 ? 99 : orderA) - (orderB === -1 ? 99 : orderB);
    }
    return a.localeCompare(b);
  });
  for (const name of names) {
    const entry = byJob.get(name);
    const summary = summarizeDurations(entry.durations);
    const cache = summarizeDurations(entry.cacheSteps);
    lines.push(
      `| ${name} | ${summary.count} | ${formatDuration(summary.median)} | ${formatDuration(summary.p95)} | ${formatDuration(summary.min)} | ${formatDuration(summary.max)} | ${cache ? formatDuration(cache.median) : "—"} |`,
    );
  }
  lines.push("");

  lines.push("## Package jobs per pull request", "");
  const rate = stats.prRuns
    ? Math.round((stats.prRunsWithPackage / stats.prRuns) * 100)
    : 0;
  lines.push(
    `- Completed pull_request runs sampled: ${stats.prRuns}`,
    `- PR runs with at least one Tauri package job: ${stats.prRunsWithPackage} (${rate}%)`,
    `- Tauri package job instances in PR runs: ${stats.prPackageInstances}`,
    `- Push runs sampled (all include the full package matrix): ${stats.pushRuns}`,
  );
  if (stats.otherRuns)
    lines.push(`- Other-event runs sampled: ${stats.otherRuns}`);
  lines.push("");

  lines.push("## Cold vs warm cache", "");
  lines.push(
    "Not discernible from the jobs API: it exposes step timings but no",
    "rust-cache hit/miss signal, so this snapshot does not label runs",
    "cold or warm. The median rust-cache step duration above is context",
    "only. Measure cache behaviour (hit rate, restore/save time) before",
    "investing in further caching changes.",
    "",
  );

  lines.push(
    "## Refresh",
    "",
    "```sh",
    `node scripts/ci-job-timings.mjs --limit ${limit} > docs/ci-timings.md && npx biome check --write docs/ci-timings.md`,
    "```",
    "",
  );
  return `${lines.join("\n")}\n`;
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const data = await collect(args);
  process.stdout.write(
    renderReport({ ...data, workflow: args.workflow, limit: args.limit }),
  );
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href
) {
  main().catch((error) => {
    console.error(`ci-job-timings: ${error.message}`);
    process.exitCode = 1;
  });
}
