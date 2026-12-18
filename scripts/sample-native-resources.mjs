import { execFileSync } from "node:child_process";
import { setTimeout as wait } from "node:timers/promises";
import { pathToFileURL } from "node:url";

const USAGE =
  "Usage (macOS/Linux): node scripts/sample-native-resources.mjs <1-300 seconds> <pid> [pid...]";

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

export function parseArguments(args) {
  const [duration, ...pidArgs] = args;
  const seconds = Number(duration);
  if (
    !Number.isFinite(seconds) ||
    seconds < 1 ||
    seconds > 300 ||
    !pidArgs.length ||
    pidArgs.some((pid) => !/^[1-9]\d{0,8}$/.test(pid)) ||
    new Set(pidArgs).size !== pidArgs.length
  ) {
    throw new Error(USAGE);
  }
  return { seconds, pids: pidArgs.map(Number) };
}

export async function collectSamples({
  seconds,
  snapshot,
  now,
  sleep,
  intervalMs = 1000,
}) {
  const started = now();
  const samples = [{ elapsedSeconds: 0, processes: snapshot() }];
  while (true) {
    const elapsed = (now() - started) / 1000;
    const remaining = seconds - elapsed;
    if (remaining <= 0) break;
    await sleep(Math.min(intervalMs, remaining * 1000));
    samples.push({
      elapsedSeconds: (now() - started) / 1000,
      processes: snapshot(),
    });
  }
  return samples;
}

export function summarizeSamples(pids, samples, elapsedSeconds) {
  if (samples.length < 2) {
    throw new Error("At least two samples are required");
  }
  if (!Number.isFinite(elapsedSeconds) || elapsedSeconds <= 0) {
    throw new Error("Elapsed time must be positive");
  }
  for (const sample of samples) {
    const processes = sample.processes;
    if (
      processes.length !== pids.length ||
      processes.some((proc, index) => proc.pid !== pids[index])
    ) {
      throw new Error("Sample PIDs do not match the requested processes");
    }
  }

  const baseline = samples[0].processes;
  const after = samples.at(-1).processes;
  return after.map((proc, index) => {
    const before = baseline[index];
    let peakRssKiB = before.rssKiB;
    let previousCpu = before.cpuSeconds;
    let previousElapsed = samples[0].elapsedSeconds;
    let maxCpuPercentOfOneCore = 0;
    for (let sampleIndex = 1; sampleIndex < samples.length; sampleIndex += 1) {
      const sample = samples[sampleIndex];
      const current = sample.processes[index];
      peakRssKiB = Math.max(peakRssKiB, current.rssKiB);
      const cpuDelta = current.cpuSeconds - previousCpu;
      if (cpuDelta < 0) {
        throw new Error(`CPU time decreased for PID ${proc.pid}`);
      }
      const intervalSeconds = sample.elapsedSeconds - previousElapsed;
      if (intervalSeconds <= 0) {
        throw new Error("Sample timestamps must increase");
      }
      maxCpuPercentOfOneCore = Math.max(
        maxCpuPercentOfOneCore,
        (100 * cpuDelta) / intervalSeconds,
      );
      previousCpu = current.cpuSeconds;
      previousElapsed = sample.elapsedSeconds;
    }
    const cpuSeconds = proc.cpuSeconds - before.cpuSeconds;
    return {
      pid: proc.pid,
      startRssKiB: before.rssKiB,
      endRssKiB: proc.rssKiB,
      peakRssKiB,
      meanCpuPercentOfOneCore: (100 * cpuSeconds) / elapsedSeconds,
      maxCpuPercentOfOneCore,
    };
  });
}

async function main(argv) {
  const { seconds, pids } = parseArguments(argv);
  if (!["darwin", "linux"].includes(process.platform)) {
    throw new Error(
      "Use the Windows sampling instructions in docs/native-benchmark.md.",
    );
  }
  const pidArgs = pids.map(String);
  const snapshot = () =>
    parseSample(
      execFileSync("ps", ["-p", pidArgs.join(","), "-o", "pid=,rss=,time="], {
        encoding: "utf8",
      }),
      pids,
    );
  const samples = await collectSamples({
    seconds,
    snapshot,
    now: () => performance.now(),
    sleep: wait,
  });
  const elapsedSeconds = samples.at(-1).elapsedSeconds;
  const processes = summarizeSamples(pids, samples, elapsedSeconds);
  console.log(
    JSON.stringify(
      { elapsedSeconds, sampleCount: samples.length, processes },
      null,
      2,
    ),
  );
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
