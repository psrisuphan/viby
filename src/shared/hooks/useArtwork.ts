import { useEffect, useState, useSyncExternalStore } from "react";
import {
  clearBackendArtworkCache,
  getArtworkCacheRevision,
  getTrackArtwork,
  onArtworkCacheInvalidated,
} from "../../infrastructure/ipc/tauri";
import { getPlatform } from "../utils/platform";
import { createTaskQueue } from "../utils/taskQueue";

// Cache sets for fast lookup without IPC
const hasArtworkSet = new Set<string>();

// On Windows we use IPC + data URIs, so we need to cache the actual data URL
// to avoid repeated IPC calls.
const dataUrlCache = new Map<string, string>();
const MAX_DATA_URL_CACHE_ENTRIES = 64;
const MAX_HAS_ARTWORK_CACHE_ENTRIES = 512;
const IS_WINDOWS = getPlatform() === "windows";
const runArtworkTask = createTaskQueue(4);
const artworkRequests = new Map<string, Promise<string | null>>();
let artworkCacheGeneration = 0;

function rememberArtwork(cacheKey: string, dataUrl?: string) {
  hasArtworkSet.delete(cacheKey);
  hasArtworkSet.add(cacheKey);
  if (IS_WINDOWS && dataUrl !== undefined) {
    dataUrlCache.delete(cacheKey);
    dataUrlCache.set(cacheKey, dataUrl);
  }
  while (dataUrlCache.size > MAX_DATA_URL_CACHE_ENTRIES) {
    const oldest = dataUrlCache.keys().next().value;
    if (!oldest) break;
    dataUrlCache.delete(oldest);
    hasArtworkSet.delete(oldest);
  }
  while (hasArtworkSet.size > MAX_HAS_ARTWORK_CACHE_ENTRIES) {
    const oldest = hasArtworkSet.values().next().value;
    if (!oldest) break;
    hasArtworkSet.delete(oldest);
    dataUrlCache.delete(oldest);
  }
}

function getCachedDataUrl(cacheKey: string) {
  const dataUrl = dataUrlCache.get(cacheKey);
  if (!dataUrl) return null;
  hasArtworkSet.delete(cacheKey);
  hasArtworkSet.add(cacheKey);
  dataUrlCache.delete(cacheKey);
  dataUrlCache.set(cacheKey, dataUrl);
  return dataUrl;
}

export function clearArtworkCache() {
  artworkCacheGeneration += 1;
  artworkRequests.clear();
  hasArtworkSet.clear();
  dataUrlCache.clear();
}

const listeners = new Set<() => void>();
let revision = 0;
const currentRevision = () => revision;
function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

function invalidateLocalArtwork() {
  clearArtworkCache();
  revision++;
  for (const listener of listeners) listener();
}

// Each webview owns a separate module cache. Broadcast only explicit
// invalidations, not memory-pressure evictions, and never rebroadcast a receipt.
const artworkInvalidationChannel =
  typeof BroadcastChannel === "undefined"
    ? null
    : new BroadcastChannel("viby-artwork-invalidation");
artworkInvalidationChannel?.addEventListener("message", (event) => {
  if (event.data === "invalidate") invalidateLocalArtwork();
});

let backendRevision: number | null = null;
let revisionRequest = 0;
function applyBackendRevision(latest: number) {
  if (!Number.isFinite(latest)) return;
  if (backendRevision !== null && latest < backendRevision) return;
  if (backendRevision === latest) return;
  backendRevision = latest;
  invalidateLocalArtwork();
}

async function reconcileArtworkRevision() {
  if (!("__TAURI_INTERNALS__" in window)) return;
  const request = ++revisionRequest;
  try {
    const latest = await getArtworkCacheRevision();
    if (request !== revisionRequest) return;
    applyBackendRevision(latest);
  } catch (error) {
    console.error("Failed to reconcile artwork revision:", error);
  }
}

let eventListenerStarted = false;
function ensureArtworkEventListener() {
  if (
    eventListenerStarted ||
    typeof window === "undefined" ||
    !("__TAURI_INTERNALS__" in window)
  ) {
    return;
  }
  eventListenerStarted = true;
  void onArtworkCacheInvalidated((revision) => {
    revisionRequest += 1;
    applyBackendRevision(revision);
  }).catch((error) => {
    eventListenerStarted = false;
    console.error("Failed to listen for artwork invalidation:", error);
  });
}

if (typeof window !== "undefined") {
  ensureArtworkEventListener();
  void reconcileArtworkRevision();
  window.addEventListener("focus", () => void reconcileArtworkRevision());
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "visible") void reconcileArtworkRevision();
  });
}

// Unlike memory eviction, a rescan or explicit user clear must refresh mounted
// images in every webview, including visible but unfocused mini/theater windows.
export async function invalidateArtwork(): Promise<void> {
  if ("__TAURI_INTERNALS__" in window) {
    try {
      const revision = await clearBackendArtworkCache();
      applyBackendRevision(revision);
      return;
    } catch (error) {
      console.error("Failed to invalidate backend artwork cache:", error);
      // The backend cache still holds stale entries, so reporting success or
      // clearing only the local set would disguise a failed invalidation.
      throw error;
    }
  }
  invalidateLocalArtwork();
  artworkInvalidationChannel?.postMessage("invalidate");
}

export function getArtworkCacheSize() {
  return hasArtworkSet.size;
}

export type ArtworkSize = 128 | 384 | 768;

export function artworkCacheKey(artworkKey: string, size: ArtworkSize) {
  return `${artworkKey}@${size}`;
}

function getArtworkUrl(trackId: string, size: ArtworkSize): string {
  if (!("__TAURI_INTERNALS__" in window)) {
    if (trackId === "track-1") {
      return 'data:image/svg+xml;utf8,<svg xmlns="http://www.w3.org/2000/svg" width="300" height="300"><defs><linearGradient id="g" x1="0%" y1="0%" x2="100%" y2="100%"><stop offset="0%" stop-color="%238a2be2"/><stop offset="100%" stop-color="%234a00e0"/></linearGradient></defs><rect width="300" height="300" fill="url(%23g)"/></svg>';
    }
    if (trackId === "track-2") {
      return 'data:image/svg+xml;utf8,<svg xmlns="http://www.w3.org/2000/svg" width="300" height="300"><defs><linearGradient id="g" x1="0%" y1="0%" x2="100%" y2="100%"><stop offset="0%" stop-color="%23f12711"/><stop offset="100%" stop-color="%23f5af19"/></linearGradient></defs><rect width="300" height="300" fill="url(%23g)"/></svg>';
    }
    if (trackId === "track-3") {
      return 'data:image/svg+xml;utf8,<svg xmlns="http://www.w3.org/2000/svg" width="300" height="300"><defs><linearGradient id="g" x1="0%" y1="0%" x2="100%" y2="100%"><stop offset="0%" stop-color="%2311998e"/><stop offset="100%" stop-color="%2338ef7d"/></linearGradient></defs><rect width="300" height="300" fill="url(%23g)"/></svg>';
    }
    return 'data:image/svg+xml;utf8,<svg xmlns="http://www.w3.org/2000/svg" width="300" height="300"><defs><linearGradient id="g" x1="0%" y1="0%" x2="100%" y2="100%"><stop offset="0%" stop-color="%238a2be2"/><stop offset="100%" stop-color="%234a00e0"/></linearGradient></defs><rect width="300" height="300" fill="url(%23g)"/></svg>';
  }
  if (IS_WINDOWS) {
    return `http://viby-artwork.localhost/${trackId}?size=${size}&revision=${revision}`;
  }
  return `viby-artwork://localhost/${trackId}?size=${size}&revision=${revision}`;
}

function requestArtwork(trackId: string, cacheKey: string, size: ArtworkSize) {
  const existing = artworkRequests.get(cacheKey);
  if (existing) return existing;

  const generation = artworkCacheGeneration;
  const request = runArtworkTask(async () => {
    if (generation !== artworkCacheGeneration) return null;
    if (IS_WINDOWS) {
      const payload = await getTrackArtwork(trackId, size);
      return payload
        ? `data:${payload.mime_type};base64,${payload.data}`
        : null;
    }

    const url = getArtworkUrl(trackId, size);
    return new Promise<string | null>((resolve) => {
      const image = new Image();
      image.onload = () => resolve(url);
      image.onerror = () => resolve(null);
      image.src = url;
    });
  })
    .then((url) => {
      if (generation !== artworkCacheGeneration) return null;
      if (url) rememberArtwork(cacheKey, IS_WINDOWS ? url : undefined);
      return url;
    })
    // Image errors cannot distinguish missing artwork from a temporary I/O failure.
    .catch(() => null)
    .finally(() => {
      if (artworkRequests.get(cacheKey) === request)
        artworkRequests.delete(cacheKey);
    });

  artworkRequests.set(cacheKey, request);
  return request;
}

// The protocol loads by track ID. Only the backend can safely share album hits.
interface UseArtworkOptions {
  paused?: boolean;
  delayMs?: number;
  size?: ArtworkSize;
}

export function useArtwork(
  trackId: string | null,
  options: UseArtworkOptions = {},
) {
  ensureArtworkEventListener();
  const version = useSyncExternalStore(subscribe, currentRevision);
  const size = options.size ?? 384;
  const cacheKey = trackId
    ? `${version}:${artworkCacheKey(trackId, size)}`
    : null;
  const paused = options.paused ?? false;
  const delayMs = options.delayMs ?? 80;

  // Key the stored artwork/loading state by cacheKey and derive the return
  // value synchronously below, so when trackId/size/cacheKey changes the
  // previous track's artwork can never paint for one frame before the
  // effect below resets it.
  const [artworkState, setArtworkState] = useState<{
    cacheKey: string | null;
    artworkUrl: string | null;
  }>(() => {
    let initialUrl: string | null = null;
    if (trackId && cacheKey && hasArtworkSet.has(cacheKey)) {
      // On Windows, return cached data URL; on other platforms, return protocol URL
      if (IS_WINDOWS) {
        initialUrl = getCachedDataUrl(cacheKey);
      } else {
        rememberArtwork(cacheKey);
        initialUrl = getArtworkUrl(trackId, size);
      }
    }
    return { cacheKey, artworkUrl: initialUrl };
  });
  const [loadingState, setLoadingState] = useState<{
    cacheKey: string | null;
    isLoading: boolean;
  }>(() => ({ cacheKey, isLoading: false }));

  useEffect(() => {
    if (!trackId || !cacheKey) {
      setArtworkState({ cacheKey, artworkUrl: null });
      setLoadingState({ cacheKey, isLoading: false });
      return;
    }

    // Cache hit - positive
    if (hasArtworkSet.has(cacheKey)) {
      if (IS_WINDOWS) {
        const cached = getCachedDataUrl(cacheKey);
        if (cached) {
          setArtworkState({ cacheKey, artworkUrl: cached });
          setLoadingState({ cacheKey, isLoading: false });
          return;
        }
        hasArtworkSet.delete(cacheKey);
      } else {
        rememberArtwork(cacheKey);
        setArtworkState({ cacheKey, artworkUrl: getArtworkUrl(trackId, size) });
        setLoadingState({ cacheKey, isLoading: false });
        return;
      }
    }

    setArtworkState({ cacheKey, artworkUrl: null });
    if (paused) {
      setLoadingState({ cacheKey, isLoading: false });
      return;
    }

    let isMounted = true;

    // Delay the fetch so items that scroll through quickly never load.
    const timer = setTimeout(() => {
      if (!isMounted) return;

      setLoadingState({ cacheKey, isLoading: true });

      requestArtwork(trackId, cacheKey, size).then((url) => {
        if (!isMounted) return;
        setArtworkState({ cacheKey, artworkUrl: url });
        setLoadingState({ cacheKey, isLoading: false });
      });
    }, delayMs);

    return () => {
      isMounted = false;
      clearTimeout(timer);
    };
  }, [trackId, cacheKey, paused, delayMs, size]);

  return {
    artworkUrl:
      artworkState.cacheKey === cacheKey ? artworkState.artworkUrl : null,
    isLoading:
      loadingState.cacheKey === cacheKey ? loadingState.isLoading : false,
  };
}
