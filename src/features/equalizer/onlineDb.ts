// Copyright (c) 2026 Bukutsu
// SPDX-License-Identifier: GPL-3.0-only

import {
  isFiniteNumberArray,
  isRecord,
  isValidFrequencyAxis,
  parseDatabaseTexts,
} from "./onlineDbParser";
import {
  idbRequest,
  ONLINE_DB_STORE_NAME,
  openDb,
  writeDatabasePayload,
} from "./onlineDbStorage";
import type {
  OnlineDbParseRequest,
  OnlineDbWorkerResponse,
} from "./onlineDbWorkerProtocol";

export { parseCurveDatabase, parseManifestData } from "./onlineDbParser";

const MAX_DATABASE_BYTES = 50 * 1024 * 1024;
const DOWNLOAD_TIMEOUT_MS = 30_000;
const CURVES_URL =
  "https://raw.githubusercontent.com/PEQHUB/Squig-Rank/main/public/data/curves.json";
const MANIFEST_URL =
  "https://raw.githubusercontent.com/PEQHUB/Squig-Rank/main/public/data/manifest.json";

export interface OnlineDevice {
  id: string;
  brand: string;
  name: string;
  price: number | null;
  source: string;
}

export interface OnlineDbWorkerLike {
  postMessage(message: unknown): void;
  terminate(): void;
  onmessage: ((event: MessageEvent) => void) | null;
  onerror: ((event: ErrorEvent) => void) | null;
  onmessageerror: ((event: MessageEvent) => void) | null;
}

export interface DownloadDatabaseOptions {
  signal?: AbortSignal;
  createWorker?: () => OnlineDbWorkerLike | null;
}

function createAbortError(): Error {
  const error = new Error("Operation aborted");
  error.name = "AbortError";
  return error;
}

function throwIfAborted(signal?: AbortSignal): void {
  if (signal?.aborted) throw createAbortError();
}

export async function isDatabaseDownloaded(): Promise<boolean> {
  try {
    const db = await openDb();
    const store = db
      .transaction(ONLINE_DB_STORE_NAME, "readonly")
      .objectStore(ONLINE_DB_STORE_NAME);
    return (await idbRequest(store.count())) > 10;
  } catch {
    return false;
  }
}

export async function clearCachedDatabase(): Promise<void> {
  const db = await openDb();
  const store = db
    .transaction(ONLINE_DB_STORE_NAME, "readwrite")
    .objectStore(ONLINE_DB_STORE_NAME);
  await idbRequest(store.clear());
}

function createDefaultWorker(): OnlineDbWorkerLike | null {
  if (typeof Worker === "undefined") return null;
  // Unit tests (and other non-browser runtimes) cannot load bundled workers.
  if (import.meta.url.startsWith("file:")) return null;
  return new Worker(new URL("./onlineDb.worker.ts", import.meta.url), {
    type: "module",
  }) as unknown as OnlineDbWorkerLike;
}

function downloadInWorker(
  worker: OnlineDbWorkerLike,
  curvesText: string,
  manifestText: string,
  signal?: AbortSignal,
): Promise<number> {
  return new Promise((resolve, reject) => {
    const requestId = 1;
    let settled = false;

    const cleanup = () => {
      signal?.removeEventListener("abort", onAbort);
      worker.onmessage = null;
      worker.onerror = null;
      worker.onmessageerror = null;
      worker.terminate();
    };
    const finish = (fn: () => void) => {
      if (settled) return;
      settled = true;
      cleanup();
      fn();
    };
    const onAbort = () => {
      finish(() => reject(createAbortError()));
    };

    if (signal?.aborted) {
      onAbort();
      return;
    }
    signal?.addEventListener("abort", onAbort, { once: true });

    worker.onmessage = (event) => {
      const message = event.data as OnlineDbWorkerResponse | undefined;
      if (!message || message.id !== requestId) return;
      if (message.ok) {
        finish(() => resolve(message.count));
        return;
      }
      const error = new Error(message.error.message);
      if (message.error.name) error.name = message.error.name;
      finish(() => reject(error));
    };
    worker.onerror = (event) => {
      event.preventDefault();
      finish(() =>
        reject(new Error(event.message || "Failed to process online database")),
      );
    };
    worker.onmessageerror = () => {
      finish(() => reject(new Error("Failed to process online database")));
    };

    const request: OnlineDbParseRequest = {
      id: requestId,
      curvesText,
      manifestText,
    };
    try {
      worker.postMessage(request);
    } catch (error) {
      finish(() => reject(error));
    }
  });
}

export async function downloadDatabase(
  onProgress: (percent: number) => void,
  options: DownloadDatabaseOptions = {},
): Promise<number> {
  const { signal } = options;
  throwIfAborted(signal);

  const [curvesText, manifestText] = await Promise.all([
    fetchJsonText(CURVES_URL, onProgress, signal),
    fetchJsonText(MANIFEST_URL, undefined, signal),
  ]);
  throwIfAborted(signal);

  const createWorker = options.createWorker ?? createDefaultWorker;
  const worker = createWorker();
  const count = worker
    ? await downloadInWorker(worker, curvesText, manifestText, signal)
    : await writeDatabasePayload(
        parseDatabaseTexts(curvesText, manifestText),
        signal,
      );

  onProgress(1.0);
  return count;
}

async function fetchJsonText(
  url: string,
  onProgress?: (percent: number) => void,
  signal?: AbortSignal,
): Promise<string> {
  const controller = new AbortController();
  const timeout = setTimeout(() => controller.abort(), DOWNLOAD_TIMEOUT_MS);
  const onAbort = () => controller.abort();
  if (signal?.aborted) {
    clearTimeout(timeout);
    throw createAbortError();
  }
  signal?.addEventListener("abort", onAbort, { once: true });
  try {
    const response = await fetch(url, { signal: controller.signal });
    if (!response.ok) {
      throw new Error(`Failed to fetch database: ${response.statusText}`);
    }

    const contentLength = response.headers.get("content-length");
    const totalBytes = contentLength ? parseInt(contentLength, 10) : 0;
    if (totalBytes > MAX_DATABASE_BYTES) {
      throw new Error("Database download exceeds the 50 MB limit");
    }
    const text = await readBoundedResponse(
      response,
      MAX_DATABASE_BYTES,
      (loadedBytes) => {
        if (onProgress && totalBytes > 0) {
          onProgress(Math.min(0.99, loadedBytes / totalBytes));
        }
      },
    );
    if (signal?.aborted) throw createAbortError();

    onProgress?.(0.99); // Parsing JSON next
    return text;
  } catch (error) {
    if (signal?.aborted) throw createAbortError();
    throw error;
  } finally {
    clearTimeout(timeout);
    signal?.removeEventListener("abort", onAbort);
  }
}

export async function readBoundedResponse(
  response: Response,
  maxBytes: number,
  onChunk?: (loadedBytes: number) => void,
): Promise<string> {
  let loadedBytes = 0;
  const reader = response.body?.getReader?.();
  if (reader) {
    const chunks: Uint8Array[] = [];
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      if (value) {
        loadedBytes += value.length;
        if (loadedBytes > maxBytes) {
          await reader.cancel();
          throw new Error("Database download exceeds the 50 MB limit");
        }
        chunks.push(value);
        onChunk?.(loadedBytes);
      }
    }

    const bytes = new Uint8Array(loadedBytes);
    let offset = 0;
    for (const chunk of chunks) {
      bytes.set(chunk, offset);
      offset += chunk.length;
    }
    return new TextDecoder().decode(bytes);
  }

  const text = await response.text();
  if (new TextEncoder().encode(text).length > maxBytes) {
    throw new Error("Database download exceeds the 50 MB limit");
  }
  return text;
}

export async function fetchManifest(): Promise<OnlineDevice[]> {
  const db = await openDb();
  const store = db
    .transaction(ONLINE_DB_STORE_NAME, "readonly")
    .objectStore(ONLINE_DB_STORE_NAME);
  const data = await idbRequest<unknown>(store.get("meta:manifest"));

  if (!isRecord(data) || !isRecord(data.iems)) {
    throw new Error(
      "Search manifest not cached. Please download the database.",
    );
  }

  const devices: OnlineDevice[] = [];
  for (const [key, details] of Object.entries(data.iems)) {
    const parts = key.split("::");
    if (parts.length < 2) continue;
    const source = parts[0];
    const fullName = parts[1];

    let brand = source;
    let name = fullName;
    const firstSpace = fullName.indexOf(" ");
    if (firstSpace > 0) {
      brand = fullName.substring(0, firstSpace);
      name = fullName.substring(firstSpace + 1);
    }

    const price =
      isRecord(details) &&
      typeof details.price === "number" &&
      Number.isFinite(details.price)
        ? details.price
        : null;

    devices.push({
      id: key,
      brand,
      name,
      price,
      source,
    });
  }

  return devices.sort((a, b) =>
    `${a.brand} ${a.name}`.localeCompare(`${b.brand} ${b.name}`),
  );
}

export async function loadDeviceCurvePoints(
  deviceId: string,
): Promise<[number, number][]> {
  const db = await openDb();

  const store = db
    .transaction(ONLINE_DB_STORE_NAME, "readonly")
    .objectStore(ONLINE_DB_STORE_NAME);
  const [rawFrequencies, rawDbValues] = await Promise.all([
    idbRequest<unknown>(store.get("meta:frequencies")),
    idbRequest<unknown>(store.get(deviceId)),
  ]);
  const frequencies = isFiniteNumberArray(rawFrequencies) ? rawFrequencies : [];
  const dbValues = isFiniteNumberArray(rawDbValues) ? rawDbValues : [];

  if (frequencies.length === 0 || dbValues.length === 0) {
    throw new Error(
      "Curve not found in local cache. Please download the database.",
    );
  }
  if (
    !isValidFrequencyAxis(frequencies) ||
    dbValues.length !== frequencies.length
  ) {
    throw new Error(
      "Curve data in local cache is misaligned. Please download the database again.",
    );
  }

  return frequencies.map(
    (frequency, index) => [frequency, dbValues[index]] as [number, number],
  );
}
