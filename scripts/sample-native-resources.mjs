import { execFileSync } from "node:child_process";
import { setTimeout as wait } from "node:timers/promises";
import { pathToFileURL } from "node:url";

// BSD ps uses M:SS.hh; procps uses [DD-]HH:MM:SS.
export function parseSample(output, pids) {
  return pids.map((pid) => {
    const row = output
      .split(/\r?\n/)
      .find((line) => line.trim().split(/\s+/)[0] === String(pid));
    const fields = row
      ?.trim()
      .match(/^(\d+)\s+(\d+)\s+(?:(\d+)-)?(?:(\d+):)?(\d+):(\d+(?:\.\d+)?)$/);
    if (!fields) throw new Error(`Missing or invalid ps row for PID ${pid}`);
    const [, , rss, days = "0", hours = "0", minutes, seconds] = fields;
    return {
      pid,
      rssKiB: Number(rss),
      cpuSeconds:
        Number(days) * 86400 +
        Number(hours) * 3600 +
        Number(minutes) * 60 +
        Number(seconds),
    };
  });
}

async function main([duration, ...args]) {
  const seconds = Number(duration);
  if (
    !Number.isFinite(seconds) ||
    seconds < 1 ||
    seconds > 300 ||
    !args.length ||
    args.some((pid) => !/^[1-9]\d{0,8}$/.test(pid)) ||
    new Set(args).size !== args.length
  ) {
    throw new Error(
      "Usage (macOS/Linux): node scripts/sample-native-resources.mjs <1-300 seconds> <pid> [pid...]",
    );
  }
  if (!["darwin", "linux"].includes(process.platform)) {
    throw new Error(
      "Use the Windows sampling instructions in docs/native-benchmark.md.",
    );
  }
  const pids = args.map(Number);
  const snapshot = () =>
    parseSample(
      execFileSync("ps", ["-p", args.join(","), "-o", "pid=,rss=,time="], {
        encoding: "utf8",
      }),
      pids,
    );
  const baseline = snapshot();
  const started = performance.now();
  await wait(seconds * 1000);
  const after = snapshot();
  const elapsedSeconds = (performance.now() - started) / 1000;
  const processes = after.map((proc, index) => {
    const before = baseline[index];
    const cpuSeconds = proc.cpuSeconds - before.cpuSeconds;
    if (cpuSeconds < 0)
      throw new Error(`CPU time decreased for PID ${proc.pid}`);
    return {
      pid: proc.pid,
      startRssKiB: before.rssKiB,
      endRssKiB: proc.rssKiB,
      meanCpuPercentOfOneCore: (100 * cpuSeconds) / elapsedSeconds,
    };
  });
  console.log(JSON.stringify({ elapsedSeconds, processes }, null, 2));
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href
) {
  main(process.argv.slice(2)).catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
