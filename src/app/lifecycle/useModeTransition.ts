import { useCallback, useEffect, useRef, useState } from "react";
import { runActionWithFeedback } from "../../shared/utils/actionFeedback";
import {
  clearRestartableTimeout,
  scheduleRestartableTimeout,
  type TimeoutRef,
} from "../../shared/utils/restartableTimeout";

export const WINDOW_MODE_TRANSITION_MS = 180;

export function useModeTransition(
  action: () => unknown,
  failureMessage: string,
  transitionMs = WINDOW_MODE_TRANSITION_MS,
) {
  const [isTransitioning, setIsTransitioning] = useState(false);
  const timeoutRef = useRef<TimeoutRef>({ current: null });
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      clearRestartableTimeout(timeoutRef.current);
    };
  }, []);

  const startTransition = useCallback(() => {
    setIsTransitioning(true);
    scheduleRestartableTimeout(
      timeoutRef.current,
      () => {
        void runActionWithFeedback(action, { failureMessage }).finally(() => {
          if (mountedRef.current) setIsTransitioning(false);
        });
      },
      transitionMs,
    );
  }, [action, failureMessage, transitionMs]);

  return [isTransitioning, startTransition] as const;
}
