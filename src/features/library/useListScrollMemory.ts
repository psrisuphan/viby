import { type RefObject, useLayoutEffect, useRef } from "react";
import { useUiStore } from "../../app/state/uiStore";

type ListName = "albums-grid" | "albums-list" | "artists";

interface SavedPosition {
  list: ListName;
  /** The rows the list showed, so a different filter never matches. */
  contents: string;
  /** Item at the top, which survives a change of column count. */
  itemIndex: number;
  /** How much of that item's row was scrolled past, from 0 to 1. */
  rowFraction: number;
}

let saved: SavedPosition | null = null;

const viewOf = (list: ListName) => (list === "artists" ? "artists" : "albums");

// The position only serves the trip into details and back: going to any other
// view forgets it.
useUiStore.subscribe(({ activeSection, activeLibraryView }) => {
  if (
    saved &&
    (activeSection !== "library" || activeLibraryView !== viewOf(saved.list))
  )
    saved = null;
});

/** Whether the details page this list opens is showing. */
function isDetailsOpen(list: ListName) {
  const state = useUiStore.getState();
  if (state.activeSection !== "library") return false;
  return list === "artists"
    ? state.selectedArtist !== null
    : state.selectedAlbum !== null;
}

/**
 * Restores a list's scroll position when returning from the details it opened.
 * Call after useVirtualizer with initialOffset: 0 so a newly mounted list
 * starts at the top instead of inheriting the shared scroller's position.
 */
export function useListScrollMemory({
  list,
  scrollRef,
  getContents,
  rowHeight,
  columnCount = 1,
  isReady,
}: {
  list: ListName;
  scrollRef?: RefObject<HTMLElement | null>;
  getContents: () => string;
  rowHeight: number;
  columnCount?: number;
  /** False until rows have their final height. */
  isReady: boolean;
}) {
  const layoutRef = useRef({ getContents, rowHeight, columnCount });
  layoutRef.current = { getContents, rowHeight, columnCount };
  // undefined: not decided yet. The grid inside artist details shares the
  // page's scroller, so it neither saves nor restores.
  const isPageListRef = useRef<boolean | undefined>(undefined);
  const restoreRef = useRef<SavedPosition | null>(null);

  useLayoutEffect(() => {
    if (isPageListRef.current === undefined) {
      isPageListRef.current = useUiStore.getState().selectedArtist === null;
      if (isPageListRef.current) {
        if (
          saved?.list === list &&
          saved.contents === layoutRef.current.getContents()
        )
          restoreRef.current = saved;
        saved = null;
      }
    }
    const scroller = scrollRef?.current;
    if (!isPageListRef.current || !isReady || !scroller) return;

    const restore = restoreRef.current;
    if (restore) {
      const { rowHeight, columnCount } = layoutRef.current;
      const row = Math.floor(restore.itemIndex / columnCount);
      scroller.scrollTop = (row + restore.rowFraction) * rowHeight;
    }

    // Tracked instead of read on unmount, when the browser may already have
    // clamped it to the details page.
    let offset = scroller.scrollTop;
    const handleScroll = () => {
      offset = scroller.scrollTop;
      restoreRef.current = null;
    };
    scroller.addEventListener("scroll", handleScroll, { passive: true });
    return () => {
      scroller.removeEventListener("scroll", handleScroll);
      if (!isDetailsOpen(list)) return;
      const { rowHeight, columnCount } = layoutRef.current;
      const rows = offset / rowHeight;
      saved = {
        list,
        contents: layoutRef.current.getContents(),
        itemIndex: Math.floor(rows) * columnCount,
        rowFraction: rows % 1,
      };
    };
  }, [list, scrollRef, isReady]);
}
