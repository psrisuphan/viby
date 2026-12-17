// @vitest-environment jsdom
import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { clearArtworkCache, invalidateArtwork, useArtwork } from "./useArtwork";

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

const requests: HTMLImageElement[] = [];

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("__TAURI_INTERNALS__", {});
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
  act(invalidateArtwork);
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

it("reconciles a missed invalidation when the webview regains focus", async () => {
  invoke.mockResolvedValue("10");
  await act(async () => {
    window.dispatchEvent(new Event("focus"));
    await Promise.resolve();
  });
  const { result } = renderHook(() => useArtwork("resumed-id"));
  await flush();
  requests[0].onload?.(new Event("load"));
  await flush();
  const oldUrl = result.current.artworkUrl;
  invoke.mockResolvedValue("11");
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
