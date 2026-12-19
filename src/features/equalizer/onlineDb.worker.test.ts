import { afterEach, describe, expect, it, vi } from "vitest";
import { downloadDatabase, type OnlineDbWorkerLike } from "./onlineDb";
import type {
  OnlineDbParseRequest,
  OnlineDbWorkerResponse,
} from "./onlineDbWorkerProtocol";

const databasePayload = {
  meta: { frequencies: [20, 1000] },
  curves: {
    "source::Headphone A": { d: [1, 2] },
    "source::Headphone B": { d: [3, 4] },
  },
};
const manifestPayload = {
  iems: { "source::Headphone A": { price: 100 } },
};

class FakeWorker implements OnlineDbWorkerLike {
  onmessage: ((event: MessageEvent) => void) | null = null;
  onerror: ((event: ErrorEvent) => void) | null = null;
  onmessageerror: ((event: MessageEvent) => void) | null = null;
  requests: OnlineDbParseRequest[] = [];
  terminated = false;

  postMessage(message: unknown): void {
    this.requests.push(message as OnlineDbParseRequest);
  }

  terminate(): void {
    this.terminated = true;
  }

  respond(message: OnlineDbWorkerResponse): void {
    this.onmessage?.({ data: message } as MessageEvent);
  }
}

function jsonResponse(value: unknown): Response {
  const body = JSON.stringify(value);
  return new Response(body, {
    status: 200,
    headers: {
      "content-length": String(new TextEncoder().encode(body).length),
    },
  });
}

function mockDatabaseFetch() {
  vi.stubGlobal(
    "fetch",
    vi.fn((input: RequestInfo | URL) => {
      const url = String(input);
      return Promise.resolve(
        url.includes("curves.json")
          ? jsonResponse(databasePayload)
          : jsonResponse(manifestPayload),
      );
    }),
  );
}

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("downloadDatabase worker processing", () => {
  it("sends fetched text to the worker and reports completion from its result", async () => {
    mockDatabaseFetch();
    const worker = new FakeWorker();
    const onProgress = vi.fn();
    const promise = downloadDatabase(onProgress, {
      createWorker: () => worker,
    });

    await vi.waitFor(() => expect(worker.requests).toHaveLength(1));
    const request = worker.requests[0];
    if (!request) throw new Error("expected worker request");
    expect(JSON.parse(request.curvesText)).toEqual(databasePayload);
    expect(JSON.parse(request.manifestText)).toEqual(manifestPayload);

    worker.respond({ id: request.id, ok: true, count: 2 });

    await expect(promise).resolves.toBe(2);
    expect(worker.terminated).toBe(true);
    expect(onProgress).toHaveBeenLastCalledWith(1);
  });

  it("rejects with the worker error and terminates it", async () => {
    mockDatabaseFetch();
    const worker = new FakeWorker();
    const promise = downloadDatabase(vi.fn(), {
      createWorker: () => worker,
    });

    await vi.waitFor(() => expect(worker.requests).toHaveLength(1));
    const request = worker.requests[0];
    if (!request) throw new Error("expected worker request");
    worker.respond({
      id: request.id,
      ok: false,
      error: {
        name: "Error",
        message: "Invalid database format: no valid curves found",
      },
    });

    await expect(promise).rejects.toThrow(
      "Invalid database format: no valid curves found",
    );
    expect(worker.terminated).toBe(true);
  });

  it("terminates the worker and ignores late results after cancellation", async () => {
    mockDatabaseFetch();
    const worker = new FakeWorker();
    const controller = new AbortController();
    const promise = downloadDatabase(vi.fn(), {
      signal: controller.signal,
      createWorker: () => worker,
    });

    await vi.waitFor(() => expect(worker.requests).toHaveLength(1));
    const request = worker.requests[0];
    if (!request) throw new Error("expected worker request");
    const onMessage = worker.onmessage;
    controller.abort();

    await expect(promise).rejects.toMatchObject({ name: "AbortError" });
    expect(worker.terminated).toBe(true);
    expect(worker.onmessage).toBeNull();
    onMessage?.({
      data: { id: request.id, ok: true, count: 2 },
    } as MessageEvent);
  });

  it("aborts before starting a worker when already cancelled", async () => {
    mockDatabaseFetch();
    const createWorker = vi.fn(() => new FakeWorker());
    const controller = new AbortController();
    controller.abort();

    await expect(
      downloadDatabase(vi.fn(), {
        signal: controller.signal,
        createWorker,
      }),
    ).rejects.toMatchObject({ name: "AbortError" });
    expect(createWorker).not.toHaveBeenCalled();
  });

  it("normalizes fetch cancellation while the download is in flight", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn((_input: RequestInfo | URL, init?: RequestInit) => {
        return new Promise<Response>((_resolve, reject) => {
          init?.signal?.addEventListener("abort", () => {
            reject(new Error("fetch aborted"));
          });
        });
      }),
    );
    const worker = new FakeWorker();
    const controller = new AbortController();
    const promise = downloadDatabase(vi.fn(), {
      signal: controller.signal,
      createWorker: () => worker,
    });

    controller.abort();

    await expect(promise).rejects.toMatchObject({ name: "AbortError" });
    expect(worker.requests).toHaveLength(0);
  });
});
