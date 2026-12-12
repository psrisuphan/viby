import { useCallback, useLayoutEffect, useRef, useState } from "react";
import { setVolume } from "../../infrastructure/ipc/tauri";
import { notifyActionFailure } from "../../shared/utils/actionFeedback";
import {
  clearRestartableTimeout,
  scheduleRestartableTimeout,
  type TimeoutRef,
} from "../../shared/utils/restartableTimeout";

const PREVIEW_RESET_MS = 300;
const FAILURE_COOLDOWN_MS = 1500;

export function useVolumeInteraction(
  volume: number,
  { keepCommitPreview = false }: { keepCommitPreview?: boolean } = {},
) {
  const [preview, setPreview] = useState<number | null>(null);
  const pendingPreview = useRef(volume);
  const frame = useRef<number | null>(null);
  const previewTimer = useRef<TimeoutRef["current"]>(null);
  const unmounting = useRef(false);
  const nextFailureAt = useRef(0);

  const clearPreviewWork = useCallback(() => {
    if (frame.current !== null) {
      cancelAnimationFrame(frame.current);
      frame.current = null;
    }
    clearRestartableTimeout(previewTimer);
  }, []);

  useLayoutEffect(() => {
    unmounting.current = false;
    return () => {
      // AccessibleSlider cancels its active pointer in passive cleanup.
      unmounting.current = true;
      clearPreviewWork();
    };
  }, [clearPreviewWork]);

  const persistVolume = (value: number, options?: { immediate?: boolean }) => {
    void setVolume(value, options).catch((error) => {
      const now = performance.now();
      if (now < nextFailureAt.current) return;
      nextFailureAt.current = now + FAILURE_COOLDOWN_MS;
      notifyActionFailure(error, "Could not change volume.");
    });
  };

  const finishPreview = (value: number, holdPreview: boolean) => {
    clearPreviewWork();
    // Still restore an interrupted drag in the backend after the view unmounts.
    persistVolume(value, { immediate: true });
    if (unmounting.current) return;
    setPreview(holdPreview ? value : null);
    if (holdPreview) {
      scheduleRestartableTimeout(
        previewTimer,
        () => setPreview(null),
        PREVIEW_RESET_MS,
      );
    }
  };

  return {
    displayVolume: preview ?? volume,
    persistVolume,
    onInteractionChange(active: boolean) {
      if (active) nextFailureAt.current = 0;
    },
    sliderHandlers: {
      onValueChange(value: number) {
        clearRestartableTimeout(previewTimer);
        pendingPreview.current = value;
        if (frame.current === null) {
          frame.current = requestAnimationFrame(() => {
            frame.current = null;
            setPreview(pendingPreview.current);
          });
        }
        persistVolume(value);
      },
      onValueCommit: (value: number) => finishPreview(value, keepCommitPreview),
      onValueCancel: (startingVolume: number) =>
        finishPreview(startingVolume, true),
    },
  };
}
