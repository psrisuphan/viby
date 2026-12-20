import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { createServer } from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";

// HTTP-level smoke only: this starts the Vite dev server in browser-test
// mode and checks that `/` and the browser-test route pages are served
// with the app root marker. No real browser is executed; driving
// keyboard/ordering interactions needs a browser automation dependency,
// which is a separate decision.

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const ROUTES = ["/", "/?vibyTest=t14-keyboard", "/?vibyTest=t15-ordering"];
const START_TIMEOUT_MS = 30000;

function findFreePort() {
  return new Promise((resolve, reject) => {
    const server = createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
}

async function waitForServer(baseUrl, child, output) {
  const deadline = Date.now() + START_TIMEOUT_MS;
  while (Date.now() < deadline) {
    if (child.exitCode !== null) {
      throw new Error(
        `vite exited early (code ${child.exitCode}):\n${output()}`,
      );
    }
    try {
      const response = await fetch(baseUrl, {
        signal: AbortSignal.timeout(2000),
      });
      if (response.ok) return;
    } catch {
      // Server not up yet; keep polling until the deadline.
    }
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
  throw new Error(
    `vite did not start within ${START_TIMEOUT_MS}ms:\n${output()}`,
  );
}

async function stopChild(child) {
  if (child.exitCode !== null) return;
  child.kill("SIGTERM");
  const exited = await Promise.race([
    new Promise((resolve) => child.once("exit", () => resolve(true))),
    new Promise((resolve) => setTimeout(() => resolve(false), 5000)),
  ]);
  if (!exited && child.exitCode === null) child.kill("SIGKILL");
}

async function main() {
  const viteBin = path.join(ROOT, "node_modules/vite/bin/vite.js");
  if (!existsSync(viteBin)) {
    throw new Error("vite not found under node_modules; run `npm ci` first");
  }
  const port = await findFreePort();
  const baseUrl = `http://127.0.0.1:${port}`;
  let captured = "";
  const child = spawn(
    process.execPath,
    [
      viteBin,
      "--mode",
      "browser-test",
      "--host",
      "127.0.0.1",
      "--port",
      String(port),
      "--strictPort",
    ],
    {
      cwd: ROOT,
      env: { ...process.env },
      stdio: ["ignore", "pipe", "pipe"],
    },
  );
  const capture = (chunk) => {
    captured = `${captured}${chunk}`.slice(-8192);
  };
  child.stdout.on("data", capture);
  child.stderr.on("data", capture);
  try {
    await waitForServer(baseUrl, child, () => captured.trim());
    for (const route of ROUTES) {
      const response = await fetch(`${baseUrl}${route}`, {
        signal: AbortSignal.timeout(10000),
      });
      const body = await response.text();
      if (!response.ok) {
        throw new Error(`GET ${route} returned ${response.status}`);
      }
      if (!body.includes('id="root"')) {
        throw new Error(`GET ${route} did not contain the app root marker`);
      }
      console.info(
        `smoke: GET ${route} -> ${response.status} (root marker ok)`,
      );
    }
    console.info(
      "browser smoke passed (HTTP-level only; no real browser executed)",
    );
  } finally {
    await stopChild(child);
  }
}

main().catch((error) => {
  console.error(`browser smoke failed: ${error.stack ?? error}`);
  process.exitCode = 1;
});
