import { useCallback, useState } from "react";
import type { TrackSort } from "./sortTracks";

/**
 * Sort state shared by a song table and the view around it, so the view's Play
 * buttons follow the order on screen. A new scope (another album or playlist)
 * starts unsorted.
 */
export function useTrackSort(scope: string | null = null) {
  const [state, setState] = useState<{
    scope: string | null;
    sort: TrackSort | null;
  }>({ scope, sort: null });
  const setSort = useCallback(
    (sort: TrackSort | null) => setState({ scope, sort }),
    [scope],
  );
  return [state.scope === scope ? state.sort : null, setSort] as const;
}
