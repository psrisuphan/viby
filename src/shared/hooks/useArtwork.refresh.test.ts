// @vitest-environment jsdom
import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import {
  clearArtworkCache,
  getArtworkCacheSize,
  invalidateArtwork,
  useArtwork,
} from "./useArtwork";

const { invoke, eventListeners } = vi.hoisted(() => ({
  invoke: vi.fn(),
  eventListeners: new Map<string, Set<(event: { payload: unknown }) => void>>(),
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(
    async (name: string, callback: (event: { payload: unknown }) => void) => {
      const callbacks = eventListeners.get(name) ?? new Set();
      callbacks.add(callback);
      eventListeners.set(name, callbacks);
      return () => callbacks.delete(callback);
    },
  ),
  once: vi.fn(),
  emit: vi.fn(),
}));

function emitTauriEvent(name: string, payload: unknown) {
  for (const callback of [...(eventListeners.get(name) ?? [])]) {
    callback({ payload });
  }
}

const requests: HTMLImageElement[] = [];

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  invoke.mockReset().mockResolvedValue(1);
  vi.stubGlobal(
    "Image",
    class {
      constructor() {
        requests.push(this as unknown as HTMLImageElement);
      }
    },
  );
});

afterEach(() => {
  cleanup();
  clearArtworkCache();
  requests.length = 0;
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const flush = () =>
  act(async () => {
    await vi.advanceTimersByTimeAsync(100);
  });

it("reloads mounted covers and ignores an older in-flight response", async () => {
  const { result } = renderHook(() => useArtwork("stable-id"));
  await flush();
  await act(async () => {
    await invalidateArtwork();
  });
  await flush();
  expect(requests).toHaveLength(2);
  expect(requests[1].src).not.toBe(requests[0].src);
  requests[1].onload?.(new Event("load"));
  await flush();
  requests[0].onload?.(new Event("load"));
  await flush();
  expect(result.current.artworkUrl).toBe(requests[1].src);
});

it("retries a failed image on remount", async () => {
  const first = renderHook(() => useArtwork("retry"));
  await flush();
  requests[0].onerror?.(new Event("error"));
  await flush();
  first.unmount();
  const next = renderHook(() => useArtwork("retry"));
  await flush();
  expect(requests).toHaveLength(2);
  requests[1].onload?.(new Event("load"));
  await flush();
  expect(next.result.current.artworkUrl).toBe(requests[1].src);
});

it("refreshes mounted covers when another webview invalidates artwork", async () => {
  const channel = new BroadcastChannel("viby-artwork-invalidation");
  const { result } = renderHook(() => useArtwork("remote-id"));
  await flush();
  requests[0].onload?.(new Event("load"));
  await flush();
  const oldUrl = result.current.artworkUrl;
  const observer = new BroadcastChannel("viby-artwork-invalidation");
  const delivered = new Promise<void>((resolve) => {
    observer.addEventListener("message", () => resolve(), { once: true });
  });
  channel.postMessage("invalidate");
  await act(async () => {
    await delivered;
  });
  await flush();
  expect(requests).toHaveLength(2);
  requests[1].onload?.(new Event("load"));
  await flush();
  expect(result.current.artworkUrl).not.toBe(oldUrl);
  observer.close();
  channel.close();
});

it("refreshes mounted covers from the backend invalidation event without focus", async () => {
  const { result } = renderHook(() => useArtwork("event-id"));
  await flush();
  requests[0].onload?.(new Event("load"));
  await flush();
  const oldUrl = result.current.artworkUrl;

  await act(async () => {
    emitTauriEvent("artwork-cache-invalidated", 2);
  });
  await flush();
  expect(requests).toHaveLength(2);
  requests[1].onload?.(new Event("load"));
  await flush();
  expect(result.current.artworkUrl).not.toBe(oldUrl);
});

it("does not refresh mounted covers for a memory-pressure cache clear", async () => {
  renderHook(() => useArtwork("memory-id"));
  await flush();
  requests[0].onload?.(new Event("load"));
  await flush();
  act(clearArtworkCache);
  await flush();
  expect(requests).toHaveLength(1);
});

it("reconciles a missed invalidation when the webview regains focus", async () => {
  invoke.mockResolvedValue(10);
  await act(async () => {
    window.dispatchEvent(new Event("focus"));
    await Promise.resolve();
  });
  const { result } = renderHook(() => useArtwork("resumed-id"));
  await flush();
  requests[0].onload?.(new Event("load"));
  await flush();
  const oldUrl = result.current.artworkUrl;
  invoke.mockResolvedValue(11);
  await act(async () => {
    window.dispatchEvent(new Event("focus"));
    await Promise.resolve();
  });
  await flush();
  expect(requests).toHaveLength(2);
  requests[1].onload?.(new Event("load"));
  await flush();
  expect(result.current.artworkUrl).not.toBe(oldUrl);
});

it("rejects a failed backend clear without invalidating local artwork state", async () => {
  vi.spyOn(console, "error").mockImplementation(() => {});
  const { result } = renderHook(() => useArtwork("clear-failure"));
  await flush();
  requests[0].onload?.(new Event("load"));
  await flush();
  const oldUrl = result.current.artworkUrl;
  const sizeBefore = getArtworkCacheSize();
  expect(sizeBefore).toBeGreaterThan(0);

  invoke.mockRejectedValueOnce(new Error("backend cache unavailable"));
  await act(async () => {
    await expect(invalidateArtwork()).rejects.toThrow(
      "backend cache unavailable",
    );
  });
  await flush();

  expect(requests).toHaveLength(1);
  expect(result.current.artworkUrl).toBe(oldUrl);
  expect(getArtworkCacheSize()).toBe(sizeBefore);
});
