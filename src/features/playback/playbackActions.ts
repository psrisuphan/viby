import { pausePlayback, resumePlayback } from "../../infrastructure/ipc/tauri";
import { runActionWithFeedback } from "../../shared/utils/actionFeedback";

/**
 * Toggle playback on the backend. Local `isPlaying` is only updated by
 * authoritative backend snapshots, so a failed request leaves controls intact.
 */
export function togglePlayback(isPlaying: boolean) {
  return runActionWithFeedback(
    () => (isPlaying ? pausePlayback() : resumePlayback()),
    { failureMessage: "Could not change playback state." },
  );
}
