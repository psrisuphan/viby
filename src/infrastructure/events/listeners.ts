import type { UnlistenFn } from "@tauri-apps/api/event";
import {
  events,
  type ArtworkCacheInvalidated,
  type PlaybackProgressPayload,
  type PlaybackState,
  type QueuePayload,
  type QueuePositionPayload,
  type ScanProgress,
} from "../../generated/bindings";

/** Listen for playback state changes (play/pause/stop) */
export function onPlaybackStateChange(
  callback: (state: PlaybackState) => void,
): Promise<UnlistenFn> {
  return events.playbackState.listen((event) => {
    callback(event.payload);
  });
}

export function onPlaybackProgressChange(
  callback: (progress: PlaybackProgressPayload) => void,
): Promise<UnlistenFn> {
  return events.playbackProgress.listen((event) => {
    callback(event.payload);
  });
}

/** Listen for library scan progress */
export function onScanProgress(
  callback: (progress: ScanProgress) => void,
): Promise<UnlistenFn> {
  return events.scanProgress.listen((event) => {
    callback(event.payload);
  });
}

/** Listen for queue updates */
export function onQueueChanged(
  callback: (payload: QueuePayload) => void,
): Promise<UnlistenFn> {
  return events.queueChanged.listen((event) => {
    callback(event.payload);
  });
}

/** Listen for lightweight queue cursor updates */
export function onQueuePositionChanged(
  callback: (payload: QueuePositionPayload) => void,
): Promise<UnlistenFn> {
  return events.queuePositionChanged.listen((event) => {
    callback(event.payload);
  });
}

/** Listen for explicit artwork invalidation across all webviews */
export function onArtworkCacheInvalidated(
  callback: (revision: ArtworkCacheInvalidated) => void,
): Promise<UnlistenFn> {
  return events.artworkCacheInvalidated.listen((event) => {
    callback(event.payload);
  });
}
