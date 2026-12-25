// biome-ignore-all lint/a11y/useSemanticElements: virtual rows are absolutely positioned, which <table> elements do not support
// biome-ignore-all lint/a11y/useFocusableInteractive: each row is one roving tab stop, so its cells and the header row are not
import {
  closestCenter,
  DndContext,
  type DragEndEvent,
  type DraggableSyntheticListeners,
  DragOverlay,
  MouseSensor,
  TouchSensor,
  useSensor,
  useSensors,
} from "@dnd-kit/core";
import {
  SortableContext,
  useSortable,
  verticalListSortingStrategy,
} from "@dnd-kit/sortable";
import {
  defaultRangeExtractor,
  type Range,
  useVirtualizer,
  type VirtualItem,
} from "@tanstack/react-virtual";
import {
  ArrowUpToLine,
  Disc,
  FolderOpen,
  Info,
  ListMusic,
  ListPlus,
  ListX,
  Mic2,
  Play,
  X,
} from "lucide-react";
import {
  memo,
  useCallback,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import { useUiStore } from "../../app/state/uiStore";
import type { PlaylistEntry } from "../../infrastructure/ipc/tauri";
import {
  addToQueue,
  addToQueueNext,
  addTracksToQueue,
  addTracksToQueueNext,
  playTracks,
  revealTrackInFolder,
} from "../../infrastructure/ipc/tauri";
import ContextMenu, {
  type ContextMenuItem,
} from "../../shared/components/ContextMenu";
import {
  type ContextMenuAnchor,
  getKeyboardContextMenuAnchor,
} from "../../shared/components/menuKeyboard";
import { useArtwork } from "../../shared/hooks/useArtwork";
import { useToastStore } from "../../shared/state/toastStore";
import type { Track } from "../../shared/types";
import { runActionWithFeedback } from "../../shared/utils/actionFeedback";
import { formatTime } from "../../shared/utils/formatTime";
import { getPlatform } from "../../shared/utils/platform";
import { usePlayerStore } from "../playback/playerStore";
import AddToPlaylistModal from "../playlist/AddToPlaylistModal";
import { findTrackAlbum } from "./findTrackAlbum";
import { useLibraryStore } from "./libraryStore";
import { moveRowsBy, moveRowsTo } from "./reorderRows";
import { revealTrackWithFeedback } from "./revealTrack";
import {
  getClickSelectionMode,
  getSelectedTracksInVisibleOrder,
  getSongRowKeyAction,
  isSelectAllShortcut,
  type SelectionMode,
  updateSongSelection,
} from "./songSelection";
import {
  createTrackComparator,
  cycleSort,
  type TrackSort,
  type TrackSortField,
} from "./sortTracks";
import TrackMetadataModal from "./TrackMetadataModal";
import "./SongTable.css";

function isInteractiveSongRowTarget(target: EventTarget): boolean {
  return (
    target instanceof Element &&
    target.closest(
      'button, input, select, textarea, a[href], [role="button"], [contenteditable="true"]',
    ) !== null
  );
}

interface SongSelectionState {
  selectedIds: ReadonlySet<string>;
  /** Fixed end of Shift ranges. */
  anchorId: string | null;
}

const EMPTY_SELECTION: SongSelectionState = {
  selectedIds: new Set(),
  anchorId: null,
};

type SongTableRow = Pick<PlaylistEntry, "id" | "track">;

// Row reordering is announced by the table's own status region.
const SILENT_DRAG_ACCESSIBILITY = {
  announcements: {
    onDragStart: () => undefined,
    onDragOver: () => undefined,
    onDragEnd: () => undefined,
    onDragCancel: () => undefined,
  },
};

type SongTableProps = (
  | {
      tracks: readonly Track[];
      playlistRows?: never;
      onRemoveRows?: never;
      onReorderRows?: never;
    }
  | {
      playlistRows: readonly SongTableRow[];
      tracks?: never;
      onRemoveRows?: (entryIds: string[]) => void;
      /** Receives every entry ID in its new order. */
      onReorderRows?: (entryIds: string[]) => void;
    }
) & {
  /** Pass with `onSortChange` when the parent also needs the order on screen. */
  sort?: TrackSort | null;
  onSortChange?: (sort: TrackSort | null) => void;
  isLibraryEmpty?: boolean;
  hideAlbumColumn?: boolean;
  hideArtwork?: boolean;
  /** Number rows by album track number instead of list position. */
  showTrackNumbers?: boolean;
  compact?: boolean;
  scrollRef?: React.RefObject<HTMLElement | null>;
};

interface SongRowProps {
  track: Track;
  isCurrent: boolean;
  isPlaying: boolean;
  virtualRow: VirtualItem;
  scrollMargin: number;
  hideAlbumColumn?: boolean;
  hideArtwork?: boolean;
  showTrackNumbers?: boolean;
  loadArtworkPaused?: boolean;
  onPlay: (index: number) => void;
  onContextMenu: (index: number, anchor: ContextMenuAnchor) => void;
  onSelect: (index: number, mode: SelectionMode) => void;
  onMove: (fromIndex: number, toIndex: number, extend: boolean) => void;
  onFocusRow: (index: number) => void;
  onBlurRow: (relatedTarget: EventTarget | null) => void;
  selected: boolean;
  focused: boolean;
  onAlbumClick?: (track: Track) => void;
  onArtistClick?: (track: Track) => void;
  onRemove?: () => void;
  onReorder?: (index: number, delta: -1 | 1) => void;
  dragRef?: (element: HTMLElement | null) => void;
  dragListeners?: DraggableSyntheticListeners;
  dragOffset?: number;
  dragTransition?: string;
  isDragging?: boolean;
}

const addedDateFormatter = new Intl.DateTimeFormat("en", {
  year: "numeric",
  month: "short",
  day: "numeric",
  timeZone: "UTC",
});

const platform = getPlatform();
const revealInFolderLabel =
  platform === "macos"
    ? "Show in Finder"
    : platform === "windows"
      ? "Show in Explorer"
      : "Show in File Manager";

function formatDateAdded(value: string): string {
  const timestamp = Date.parse(value);
  return Number.isFinite(timestamp)
    ? addedDateFormatter.format(timestamp)
    : "—";
}

const SongRow = memo(
  ({
    track,
    isCurrent,
    isPlaying,
    virtualRow,
    scrollMargin,
    hideAlbumColumn,
    hideArtwork,
    showTrackNumbers,
    loadArtworkPaused,
    onPlay,
    onContextMenu,
    onSelect,
    onMove,
    onFocusRow,
    onBlurRow,
    selected,
    focused,
    onAlbumClick,
    onArtistClick,
    onRemove,
    onReorder,
    dragRef,
    dragListeners,
    dragOffset,
    dragTransition,
    isDragging,
  }: SongRowProps) => {
    const { artworkUrl } = useArtwork(!hideArtwork ? track.id : null, {
      paused: loadArtworkPaused,
      size: 128,
    });

    return (
      <div
        role="row"
        ref={dragRef}
        {...dragListeners}
        className={`song-row ${isCurrent ? "active" : ""}${selected ? " selected" : ""}${isDragging ? " dragging" : ""}`}
        style={{
          position: "absolute",
          // Not a transform: WebKit misreports rects of stacked transforms,
          // which breaks drag collision detection (see QueuePanel).
          top: `${virtualRow.start - scrollMargin}px`,
          left: 0,
          width: "100%",
          height: `${virtualRow.size}px`,
          transform:
            dragOffset === undefined
              ? undefined
              : `translateY(${dragOffset}px)`,
          transition: dragTransition,
        }}
        data-song-index={virtualRow.index}
        // The header is row 1.
        aria-rowindex={virtualRow.index + 2}
        aria-selected={selected}
        aria-keyshortcuts={onReorder && "Alt+ArrowUp Alt+ArrowDown"}
        tabIndex={focused ? 0 : -1}
        onFocus={() => onFocusRow(virtualRow.index)}
        onBlur={(event) => onBlurRow(event.relatedTarget)}
        onKeyDown={(event) => {
          if (event.target === event.currentTarget) {
            const anchor = getKeyboardContextMenuAnchor(event);
            if (anchor) {
              onContextMenu(virtualRow.index, anchor);
              return;
            }
          }
          const action = getSongRowKeyAction(
            event.key,
            event.target === event.currentTarget,
            virtualRow.index,
            event,
            { canRemove: !!onRemove, canReorder: !!onReorder },
          );
          if (!action) return;
          event.preventDefault();
          if (action.type === "move") {
            onMove(virtualRow.index, action.index, action.extend);
          }
          if (action.type === "play") onPlay(virtualRow.index);
          if (action.type === "toggle") onSelect(virtualRow.index, "toggle");
          // Holding the key must not eat through the playlist.
          if (action.type === "remove" && !event.repeat) onRemove?.();
          if (action.type === "reorder") {
            onReorder?.(virtualRow.index, action.delta);
          }
        }}
        onClick={(event) => {
          const mode = getClickSelectionMode(event, platform);
          // A plain click on a link or button only runs that control.
          if (mode === "replace" && isInteractiveSongRowTarget(event.target)) {
            return;
          }
          event.currentTarget.focus({ preventScroll: true });
          onSelect(virtualRow.index, mode);
        }}
        onDoubleClick={(event) => {
          if (
            isInteractiveSongRowTarget(event.target) ||
            getClickSelectionMode(event, platform) !== "replace"
          ) {
            return;
          }
          onPlay(virtualRow.index);
        }}
        onContextMenu={(event) => {
          event.preventDefault();
          onContextMenu(virtualRow.index, {
            x: event.clientX,
            y: event.clientY,
            returnFocusTo: event.currentTarget,
          });
        }}
      >
        <div role="gridcell" className="col-play">
          <span className="track-number">
            {(showTrackNumbers && track.track_number) || virtualRow.index + 1}
          </span>
          <button
            type="button"
            className="row-play-btn"
            onClick={(event) => {
              event.stopPropagation();
              onPlay(virtualRow.index);
            }}
            aria-label={`Play ${track.title}`}
          >
            <Play size={16} fill="currentColor" />
          </button>
          {isCurrent && isPlaying && (
            <div className="playing-indicator">
              <div className="eq-bar" />
              <div className="eq-bar" />
              <div className="eq-bar" />
            </div>
          )}
        </div>
        <div role="gridcell" className="col-title truncate" title={track.title}>
          {!hideArtwork && (
            <div className="row-artwork">
              {artworkUrl ? (
                <img src={artworkUrl} alt="" className="row-artwork-img" />
              ) : (
                <div className="row-artwork-placeholder">
                  <Disc size={16} />
                </div>
              )}
            </div>
          )}
          <span>{track.title}</span>
        </div>
        <div role="gridcell" className="col-artist">
          <button
            type="button"
            className="truncate song-row-navigation"
            title={track.artist}
            aria-label={`Go to artist ${track.artist}`}
            onClick={(event) => {
              if (getClickSelectionMode(event, platform) !== "replace") return;
              event.stopPropagation();
              onArtistClick?.(track);
            }}
          >
            {track.artist}
          </button>
        </div>
        {!hideAlbumColumn && (
          <div role="gridcell" className="col-album">
            <button
              type="button"
              className="truncate song-row-navigation"
              title={track.album}
              aria-label={`Go to album ${track.album}`}
              onClick={(event) => {
                if (getClickSelectionMode(event, platform) !== "replace") {
                  return;
                }
                event.stopPropagation();
                onAlbumClick?.(track);
              }}
            >
              {track.album}
            </button>
          </div>
        )}
        <div role="gridcell" className="col-time">
          {formatTime(track.duration_secs)}
        </div>
        <div role="gridcell" className="col-added" title={track.date_added}>
          {formatDateAdded(track.date_added)}
        </div>
      </div>
    );
  },
);

/** Separate from SongRow so other lists do not pay for drag and drop. */
function SortableSongRow({
  rowId,
  ...props
}: SongRowProps & { rowId: string }) {
  // `attributes` is left out: it would replace the row's role and tab stop.
  const { setNodeRef, listeners, transform, transition, isDragging } =
    useSortable({ id: rowId, disabled: !props.onReorder });
  return (
    <SongRow
      {...props}
      dragRef={setNodeRef}
      dragListeners={listeners}
      dragOffset={transform?.y}
      dragTransition={transition}
      isDragging={isDragging}
    />
  );
}

export default function SongTable({
  tracks,
  playlistRows,
  onRemoveRows,
  onReorderRows,
  sort,
  onSortChange,
  isLibraryEmpty = false,
  hideAlbumColumn,
  hideArtwork,
  showTrackNumbers,
  compact = false,
  scrollRef,
}: SongTableProps) {
  const currentTrack = usePlayerStore((s) => s.currentTrack);
  const isPlaying = usePlayerStore((s) => s.isPlaying);
  const setSelectedAlbum = useUiStore((s) => s.setSelectedAlbum);
  const setSelectedArtist = useUiStore((s) => s.setSelectedArtist);
  const setActiveLibraryView = useUiStore((s) => s.setActiveLibraryView);
  const setActiveSection = useUiStore((s) => s.setActiveSection);
  const openFolderManagement = useUiStore((s) => s.openFolderManagement);
  const albums = useLibraryStore((s) => s.albums);
  const artists = useLibraryStore((s) => s.artists);
  const artistsByName = useMemo(
    () => new Map(artists.map((artist) => [artist.name, artist])),
    [artists],
  );
  const isPlaylist = playlistRows !== undefined;
  const parentRef = useRef<HTMLDivElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);

  const [contextMenu, setContextMenu] = useState<
    (ContextMenuAnchor & { rows: SongTableRow[] }) | null
  >(null);
  const [selection, setSelection] =
    useState<SongSelectionState>(EMPTY_SELECTION);
  const [focusedRowIndex, setFocusedRowIndex] = useState(0);
  const pendingFocusIndexRef = useRef<number | null>(null);
  const focusedRowIdRef = useRef<string | null>(
    playlistRows?.[0]?.id ?? tracks?.[0]?.id ?? null,
  );
  const songRowHadFocusRef = useRef(false);
  const previousRowsRef = useRef<readonly SongTableRow[]>([]);
  const previousSortRef = useRef<TrackSort | null>(null);
  const [tracksForPlaylist, setTracksForPlaylist] = useState<Track[] | null>(
    null,
  );
  const [moveStatus, setMoveStatus] = useState("");
  const [metadataTrack, setMetadataTrack] = useState<Track | null>(null);
  const [localSort, setLocalSort] = useState<TrackSort | null>(null);
  const sortConfig = sort === undefined ? localSort : sort;
  const visibleRows = useMemo(() => {
    const rows = playlistRows
      ? [...playlistRows]
      : tracks.map((track) => ({ id: track.id, track }));
    if (sortConfig) {
      const compare = createTrackComparator(
        sortConfig.field,
        sortConfig.direction,
      );
      rows.sort((left, right) => compare(left.track, right.track));
    }
    return rows;
  }, [tracks, playlistRows, sortConfig]);
  const getItemKey = useCallback(
    (index: number) => visibleRows[index].id,
    [visibleRows],
  );

  // Virtualizer for handling large lists (e.g. 20,000+ songs) smoothly
  const [scrollMargin, setScrollMargin] = useState(0);
  const isEmpty = visibleRows.length === 0;
  useLayoutEffect(() => {
    if (isEmpty || !scrollRef?.current || !parentRef.current) return;
    const update = () => {
      if (!bodyRef.current) return;
      const listTop = bodyRef.current.getBoundingClientRect().top;
      const scrollTop = scrollRef!.current!.getBoundingClientRect().top;
      setScrollMargin(listTop - scrollTop + scrollRef!.current!.scrollTop);
    };
    update();
    const observer = new ResizeObserver(update);
    observer.observe(parentRef.current);
    return () => observer.disconnect();
  }, [scrollRef, isEmpty]);

  const rowHeight = compact ? 36 : 48;
  const [draggedId, setDraggedId] = useState<string | null>(null);
  // Keep the dragged row mounted when it is auto-scrolled out of range.
  const rangeExtractor = useCallback(
    (range: Range) => {
      const indexes = defaultRangeExtractor(range);
      const draggedIndex = draggedId
        ? visibleRows.findIndex((row) => row.id === draggedId)
        : -1;
      return draggedIndex < 0 || indexes.includes(draggedIndex)
        ? indexes
        : [...indexes, draggedIndex].sort((left, right) => left - right);
    },
    [draggedId, visibleRows],
  );
  const rowVirtualizer = useVirtualizer({
    count: visibleRows.length,
    getItemKey,
    getScrollElement: () => (scrollRef ? scrollRef.current : parentRef.current),
    estimateSize: () => rowHeight,
    overscan: 6,
    rangeExtractor,
    scrollMargin: scrollRef ? scrollMargin : 0,
    // Keep keyboard-focused rows clear of the sticky header and floating bar,
    // which sits above the scroll container's own 24px bottom padding.
    scrollPaddingStart: compact ? 25 : 33,
    scrollPaddingEnd: selection.selectedIds.size > 1 ? 88 : 0,
  });
  const virtualItems = rowVirtualizer.getVirtualItems();
  const loadArtworkPaused = !!rowVirtualizer.isScrolling;

  // Switching Artwork/Compact keeps this table mounted, so keep the same songs
  // in view at the new row height.
  const measuredRowHeightRef = useRef(rowHeight);
  useLayoutEffect(() => {
    const previousHeight = measuredRowHeightRef.current;
    if (previousHeight === rowHeight) return;
    measuredRowHeightRef.current = rowHeight;
    rowVirtualizer.measure();
    const viewport = scrollRef?.current;
    if (viewport && viewport.scrollTop > scrollMargin) {
      viewport.scrollTop =
        scrollMargin +
        ((viewport.scrollTop - scrollMargin) * rowHeight) / previousHeight;
    }
  }, [rowHeight, rowVirtualizer, scrollMargin, scrollRef]);

  useLayoutEffect(() => {
    const previousRows = previousRowsRef.current;
    previousRowsRef.current = visibleRows;
    const sortChanged = previousSortRef.current !== sortConfig;
    previousSortRef.current = sortConfig;
    const isFirstRender = previousRows.length === 0;
    if (
      previousRows.length === visibleRows.length &&
      previousRows.every((row, index) => row.id === visibleRows[index].id)
    ) {
      return;
    }
    const visibleIds = new Set(visibleRows.map((row) => row.id));
    setSelection((current) => {
      const selectedIds = new Set(
        [...current.selectedIds].filter((id) => visibleIds.has(id)),
      );
      const anchorId =
        current.anchorId !== null && visibleIds.has(current.anchorId)
          ? current.anchorId
          : null;
      return selectedIds.size === current.selectedIds.size &&
        anchorId === current.anchorId
        ? current
        : { selectedIds, anchorId };
    });
    if (visibleRows.length === 0) {
      focusedRowIdRef.current = null;
      pendingFocusIndexRef.current = null;
      setFocusedRowIndex(0);
      songRowHadFocusRef.current = false;
      return;
    }
    const preservedIndex = isFirstRender
      ? 0
      : visibleRows.findIndex((row) => row.id === focusedRowIdRef.current);
    let nextIndex = Math.max(0, preservedIndex);
    if (isPlaylist && !isFirstRender && preservedIndex < 0) {
      // The focused entry was removed: continue from the one after it.
      const removedIndex = previousRows.findIndex(
        (row) => row.id === focusedRowIdRef.current,
      );
      const neighbor = previousRows
        .slice(Math.max(0, removedIndex))
        .find((row) => visibleIds.has(row.id));
      nextIndex = neighbor
        ? visibleRows.findIndex((row) => row.id === neighbor.id)
        : visibleRows.length - 1;
    }
    focusedRowIdRef.current = visibleRows[nextIndex].id;
    setFocusedRowIndex(nextIndex);
    pendingFocusIndexRef.current = songRowHadFocusRef.current
      ? nextIndex
      : null;
    // On first render this would scroll an album or artist header away, and
    // after a playlist edit it would move the rows being worked on.
    if (!isFirstRender && (!isPlaylist || sortChanged)) {
      rowVirtualizer.scrollToIndex(nextIndex, { align: "center" });
    }
  }, [visibleRows, sortConfig, isPlaylist, rowVirtualizer.scrollToIndex]);

  useLayoutEffect(() => {
    const pendingIndex = pendingFocusIndexRef.current;
    if (pendingIndex !== null) {
      const pendingRow = parentRef.current?.querySelector<HTMLElement>(
        `[data-song-index="${pendingIndex}"]`,
      );
      if (pendingRow) {
        pendingRow.focus();
        pendingFocusIndexRef.current = null;
      }
      rowVirtualizer.scrollToIndex(pendingIndex, { align: "auto" });
      return;
    }

    if (!parentRef.current || !visibleRows.length) return;
    const activeElement = document.activeElement;
    const activeRow =
      activeElement instanceof Element
        ? activeElement.closest<HTMLElement>("[data-song-index]")
        : null;

    const viewport = scrollRef?.current ?? parentRef.current;
    const viewportRect = viewport.getBoundingClientRect();
    const rowsInViewport: { row: HTMLElement; index: number }[] = [];
    for (const item of virtualItems) {
      const row = parentRef.current?.querySelector<HTMLElement>(
        `[data-song-index="${item.index}"]`,
      );
      if (!row) continue;
      const rect = row.getBoundingClientRect();
      if (rect.bottom > viewportRect.top && rect.top < viewportRect.bottom) {
        rowsInViewport.push({ row, index: item.index });
      }
    }
    const fallback =
      rowsInViewport.find(
        ({ index }) => visibleRows[index].id === focusedRowIdRef.current,
      ) ?? rowsInViewport[0];
    if (fallback) {
      if (visibleRows[fallback.index].id !== focusedRowIdRef.current) {
        focusedRowIdRef.current = visibleRows[fallback.index].id;
        setFocusedRowIndex(fallback.index);
      }
      const activeRowIsVisible = rowsInViewport.some(
        ({ row }) => row === activeRow,
      );
      const focusWasInSongList =
        songRowHadFocusRef.current &&
        (activeElement === document.body ||
          activeElement === document.documentElement ||
          !!activeRow);
      if (focusWasInSongList && !activeRowIsVisible) {
        fallback.row.focus({ preventScroll: true });
      }
    }
  }, [
    focusedRowIndex,
    virtualItems,
    visibleRows,
    scrollRef,
    rowVirtualizer.scrollToIndex,
  ]);
  const selectedRows = useMemo(
    () => getSelectedTracksInVisibleOrder(visibleRows, selection.selectedIds),
    [visibleRows, selection.selectedIds],
  );

  // Row callbacks stay referentially stable so memo(SongRow) can skip
  // unchanged rows; they read the latest render's state through this ref.
  const rowState = {
    visibleRows,
    selection,
    rowVirtualizer,
    onRemoveRows,
    onReorderRows,
  };
  const rowStateRef = useRef(rowState);
  rowStateRef.current = rowState;

  // Queue the whole list as shown, starting at this row. Rows are addressed by
  // index because a playlist can hold the same track twice.
  const handlePlay = useCallback((index: number) => {
    const { visibleRows: rows } = rowStateRef.current;
    return runActionWithFeedback(
      () =>
        playTracks(
          rows.map(({ track }) => track.id),
          index,
          usePlayerStore.getState().shuffle,
        ),
      { failureMessage: `Couldn't play "${rows[index].track.title}".` },
    );
  }, []);

  const handleSelect = useCallback((index: number, mode: SelectionMode) => {
    const {
      visibleRows: rows,
      selection: { selectedIds, anchorId },
    } = rowStateRef.current;
    const rowId = rows[index].id;
    setSelection(updateSongSelection(selectedIds, rows, rowId, anchorId, mode));
    setMoveStatus("");
    setFocusedRowIndex(index);
    focusedRowIdRef.current = rowId;
  }, []);

  const handleMove = useCallback(
    (fromIndex: number, toIndex: number, extend: boolean) => {
      const {
        visibleRows: rows,
        selection: { selectedIds, anchorId },
        rowVirtualizer: virtualizer,
      } = rowStateRef.current;
      if (toIndex < 0 || toIndex >= rows.length) return;
      const rowId = rows[toIndex].id;
      setSelection(
        updateSongSelection(
          selectedIds,
          rows,
          rowId,
          anchorId ?? rows[fromIndex].id,
          extend ? "range" : "replace",
        ),
      );
      setMoveStatus("");
      pendingFocusIndexRef.current = toIndex;
      setFocusedRowIndex(toIndex);
      focusedRowIdRef.current = rowId;
      virtualizer.scrollToIndex(toIndex, { align: "auto" });
    },
    [],
  );

  const handleRemoveSelected = useCallback(() => {
    const { visibleRows: rows, selection: current } = rowStateRef.current;
    const ids = getSelectedTracksInVisibleOrder(rows, current.selectedIds).map(
      (row) => row.id,
    );
    if (ids.length > 0) rowStateRef.current.onRemoveRows?.(ids);
  }, []);

  /** Moves one row, or the whole selection when the row belongs to it. */
  const reorderRows = useCallback(
    (
      row: SongTableRow,
      move: (ids: string[], moving: ReadonlySet<string>) => string[] | null,
    ) => {
      const { visibleRows: rows, selection: current } = rowStateRef.current;
      const moving = current.selectedIds.has(row.id)
        ? current.selectedIds
        : new Set([row.id]);
      const ids = move(
        rows.map(({ id }) => id),
        moving,
      );
      if (!ids) return;
      rowStateRef.current.onReorderRows?.(ids);
      const what = moving.size > 1 ? `${moving.size} songs` : row.track.title;
      const position = ids.findIndex((id) => moving.has(id)) + 1;
      setMoveStatus(`Moved ${what} to position ${position} of ${ids.length}`);
    },
    [],
  );

  const handleReorder = useCallback(
    (index: number, delta: -1 | 1) =>
      reorderRows(rowStateRef.current.visibleRows[index], (ids, moving) =>
        moveRowsBy(ids, moving, delta),
      ),
    [reorderRows],
  );

  const sensors = useSensors(
    useSensor(MouseSensor, { activationConstraint: { distance: 5 } }),
    useSensor(TouchSensor, {
      activationConstraint: { delay: 250, tolerance: 5 },
    }),
  );
  const rowIds = useMemo(() => visibleRows.map((row) => row.id), [visibleRows]);

  const handleDragEnd = ({ active, over }: DragEndEvent) => {
    setDraggedId(null);
    const row = visibleRows.find(({ id }) => id === active.id);
    if (!row || !over) return;
    reorderRows(row, (ids, moving) =>
      moveRowsTo(ids, moving, row.id, String(over.id)),
    );
  };

  const handleFocusRow = useCallback((index: number) => {
    const { visibleRows: rows } = rowStateRef.current;
    setFocusedRowIndex(index);
    focusedRowIdRef.current = rows[index]?.id ?? null;
    songRowHadFocusRef.current = true;
  }, []);

  const handleBlurRow = useCallback((relatedTarget: EventTarget | null) => {
    if (!relatedTarget) return;
    const nextElement = relatedTarget instanceof Element ? relatedTarget : null;
    if (
      nextElement === document.body ||
      nextElement === document.documentElement
    ) {
      return;
    }
    songRowHadFocusRef.current = !!(
      nextElement &&
      parentRef.current?.contains(nextElement) &&
      nextElement.closest("[data-song-index]")
    );
  }, []);

  // Handlers live on the grid and the toolbar, not on their shared parent:
  // React bubbles key events from portaled menus and dialogs to that parent.
  const handleClearKey = (event: React.KeyboardEvent) => {
    if (event.key !== "Escape" || event.defaultPrevented) return false;
    // While dragging, Escape cancels the drag.
    if (selection.selectedIds.size === 0 || draggedId) return false;
    event.preventDefault();
    setSelection(EMPTY_SELECTION);
    return true;
  };

  const focusCurrentRow = () =>
    parentRef.current
      ?.querySelector<HTMLElement>(`[data-song-index="${focusedRowIndex}"]`)
      ?.focus({ preventScroll: true });

  const handleGridKeyDown = (event: React.KeyboardEvent) => {
    if (handleClearKey(event)) return;
    if (isSelectAllShortcut(event.key, event, platform)) {
      event.preventDefault();
      setSelection((current) => ({
        selectedIds: new Set(visibleRows.map((row) => row.id)),
        anchorId: current.anchorId ?? focusedRowIdRef.current,
      }));
    }
  };

  const handleAddManyToQueue = (rows: readonly SongTableRow[]) =>
    runActionWithFeedback(
      () => addTracksToQueue(rows.map(({ track }) => track.id)),
      {
        failureMessage: "Couldn't add the selected songs to the queue.",
        successMessage: `Added ${rows.length} songs to queue`,
      },
    );

  const handleAddToQueue = useCallback(
    (track: Track) =>
      runActionWithFeedback(() => addToQueue(track.id), {
        failureMessage: `Couldn't add "${track.title}" to the queue.`,
        successMessage: `Added "${track.title}" to queue`,
      }),
    [],
  );

  const handleRevealTrack = useCallback(async (track: Track) => {
    await revealTrackWithFeedback(track, revealTrackInFolder, (message, type) =>
      useToastStore.getState().addToast(message, type),
    );
  }, []);

  const handleContextMenu = useCallback(
    (index: number, anchor: ContextMenuAnchor) => {
      const {
        visibleRows: rows,
        selection: { selectedIds },
      } = rowStateRef.current;
      const row = rows[index];
      if (selectedIds.has(row.id)) {
        setContextMenu({
          ...anchor,
          rows: getSelectedTracksInVisibleOrder(rows, selectedIds),
        });
        return;
      }
      handleSelect(index, "replace");
      setContextMenu({ ...anchor, rows: [row] });
    },
    [handleSelect],
  );

  const handleArtistClick = useCallback(
    (track: Track) => {
      const artistObj =
        artistsByName.get(track.artist) ||
        artistsByName.get(track.album_artist);
      if (artistObj) {
        setActiveSection("library");
        setActiveLibraryView("artists");
        setSelectedArtist(artistObj);
      }
    },
    [artistsByName, setActiveLibraryView, setActiveSection, setSelectedArtist],
  );

  const handleAlbumClick = useCallback(
    (track: Track) => {
      const albumObj = findTrackAlbum(albums, track);

      if (albumObj) {
        setActiveSection("library");
        setActiveLibraryView("albums");
        setSelectedAlbum(albumObj);
      }
    },
    [albums, setActiveLibraryView, setActiveSection, setSelectedAlbum],
  );

  const getRemoveMenuItem = (
    rows: readonly SongTableRow[],
    label: string,
  ): ContextMenuItem[] =>
    onRemoveRows
      ? [
          {
            label,
            icon: <ListX size={14} />,
            isDanger: true,
            onClick: () => onRemoveRows(rows.map((row) => row.id)),
          },
        ]
      : [];

  const getMultiContextMenuItems = (
    rows: readonly SongTableRow[],
  ): ContextMenuItem[] => [
    {
      label: `Play ${rows.length} Songs`,
      icon: <Play size={14} />,
      onClick: () =>
        runActionWithFeedback(
          () =>
            playTracks(
              rows.map(({ track }) => track.id),
              0,
              usePlayerStore.getState().shuffle,
            ),
          { failureMessage: "Couldn't play the selected songs." },
        ),
    },
    {
      label: `Add ${rows.length} Songs to Queue`,
      icon: <ListPlus size={14} />,
      onClick: () => handleAddManyToQueue(rows),
    },
    {
      label: `Play ${rows.length} Songs Next`,
      icon: <ArrowUpToLine size={14} />,
      onClick: () =>
        runActionWithFeedback(
          () => addTracksToQueueNext(rows.map(({ track }) => track.id)),
          {
            failureMessage: "Couldn't play the selected songs next.",
            successMessage: `Queued ${rows.length} songs to play next`,
          },
        ),
    },
    {
      label: `Add ${rows.length} Songs to Playlist...`,
      icon: <ListMusic size={14} />,
      onClick: () => setTracksForPlaylist(rows.map(({ track }) => track)),
    },
    ...getRemoveMenuItem(rows, `Remove ${rows.length} Songs from Playlist`),
  ];

  const getContextMenuItems = ({
    id,
    track,
  }: SongTableRow): ContextMenuItem[] => [
    {
      label: "Play",
      icon: <Play size={14} />,
      onClick: () => {
        const index = visibleRows.findIndex((row) => row.id === id);
        if (index >= 0) void handlePlay(index);
      },
    },
    {
      label: "Add to Queue",
      icon: <ListPlus size={14} />,
      onClick: () => handleAddToQueue(track),
    },
    {
      label: "Play Next",
      icon: <ArrowUpToLine size={14} />,
      onClick: () =>
        runActionWithFeedback(() => addToQueueNext(track.id), {
          failureMessage: `Couldn't play "${track.title}" next.`,
          successMessage: `Queued "${track.title}" to play next`,
        }),
    },
    {
      label: "Add to Playlist...",
      icon: <ListMusic size={14} />,
      onClick: () => setTracksForPlaylist([track]),
    },
    {
      label: "Go to Artist",
      icon: <Mic2 size={14} />,
      onClick: () => handleArtistClick(track),
    },
    {
      label: "Go to Album",
      icon: <Disc size={14} />,
      onClick: () => handleAlbumClick(track),
    },
    {
      label: revealInFolderLabel,
      icon: <FolderOpen size={14} />,
      onClick: () => handleRevealTrack(track),
    },
    {
      label: "Song Info",
      icon: <Info size={14} />,
      onClick: () => setMetadataTrack(track),
    },
    ...getRemoveMenuItem([{ id, track }], "Remove from Playlist"),
  ];

  const toggleSort = (field: TrackSortField) => {
    (onSortChange ?? setLocalSort)(cycleSort(sortConfig, field));
  };

  const sortHeader = (
    field: TrackSortField,
    label: string,
    className: string,
  ) => {
    const active = sortConfig?.field === field;
    const direction = active && sortConfig ? sortConfig.direction : "asc";
    const ariaSort = direction === "asc" ? "ascending" : "descending";
    return (
      <div
        role="columnheader"
        className={className}
        aria-sort={active ? ariaSort : undefined}
      >
        <button
          type="button"
          className="song-sort-button"
          aria-label={`Sort by ${label}, ${ariaSort}`}
          aria-pressed={active}
          onClick={() => toggleSort(field)}
        >
          {label}
          {active && (
            <span aria-hidden="true">{direction === "asc" ? "↑" : "↓"}</span>
          )}
        </button>
      </div>
    );
  };

  if (isEmpty) {
    return (
      <div
        className={`empty-state${isLibraryEmpty ? " empty-library-state" : ""}`}
      >
        {isLibraryEmpty ? (
          <>
            <h3>Your library is empty</h3>
            <p>Add a music folder to start building your library.</p>
            <button
              type="button"
              className="btn btn-primary"
              onClick={openFolderManagement}
            >
              <FolderOpen size={16} /> Add Music Folder
            </button>
          </>
        ) : (
          <p>No songs found.</p>
        )}
      </div>
    );
  }

  const draggedRow = draggedId
    ? visibleRows.find(({ id }) => id === draggedId)
    : undefined;
  const draggedCount =
    draggedId && selection.selectedIds.has(draggedId) ? selectedRows.length : 1;

  const grid = (
    <div
      role="grid"
      className="song-table-grid"
      aria-label="Songs"
      aria-multiselectable="true"
      aria-rowcount={visibleRows.length + 1}
      onKeyDown={handleGridKeyDown}
    >
      <div role="rowgroup" className="song-table-header-group">
        <div role="row" aria-rowindex={1} className="song-table-header">
          <div role="columnheader" className="col-play">
            #
          </div>
          {sortHeader("title", "Title", "col-title")}
          {sortHeader("artist", "Artist", "col-artist")}
          {!hideAlbumColumn && sortHeader("album", "Album", "col-album")}
          {sortHeader("duration", "Duration", "col-time")}
          {sortHeader("date_added", "Date Added", "col-added")}
        </div>
      </div>
      <div
        role="rowgroup"
        className="song-table-body"
        ref={bodyRef}
        style={{ height: `${visibleRows.length * rowHeight}px` }}
      >
        {rowVirtualizer.getVirtualItems().map((virtualRow) => {
          const { id, track } = visibleRows[virtualRow.index];
          const isCurrent = currentTrack?.id === track.id;

          const rowProps: SongRowProps = {
            track,
            isCurrent,
            isPlaying,
            virtualRow,
            scrollMargin,
            hideAlbumColumn,
            hideArtwork,
            showTrackNumbers,
            loadArtworkPaused,
            onPlay: handlePlay,
            onContextMenu: handleContextMenu,
            onSelect: handleSelect,
            onMove: handleMove,
            onFocusRow: handleFocusRow,
            onBlurRow: handleBlurRow,
            selected: selection.selectedIds.has(id),
            focused: focusedRowIndex === virtualRow.index,
            onAlbumClick: handleAlbumClick,
            onArtistClick: handleArtistClick,
            onRemove: onRemoveRows && handleRemoveSelected,
            onReorder: onReorderRows && !sortConfig ? handleReorder : undefined,
          };
          return onReorderRows ? (
            <SortableSongRow key={id} rowId={id} {...rowProps} />
          ) : (
            <SongRow key={id} {...rowProps} />
          );
        })}
      </div>
    </div>
  );

  return (
    <div
      className={`song-table-container${compact ? " song-table-container--compact" : ""}${hideAlbumColumn ? " song-table-container--no-album" : ""}`}
      ref={parentRef}
    >
      {onReorderRows ? (
        <DndContext
          sensors={sensors}
          collisionDetection={closestCenter}
          accessibility={SILENT_DRAG_ACCESSIBILITY}
          onDragStart={({ active }) => setDraggedId(String(active.id))}
          onDragEnd={handleDragEnd}
          onDragCancel={() => setDraggedId(null)}
        >
          <SortableContext
            items={rowIds}
            strategy={verticalListSortingStrategy}
          >
            {grid}
          </SortableContext>
          {/* An overlay tracks the pointer while the virtual list scrolls;
              dnd-kit mispositions the row itself once new rows mount. */}
          {createPortal(
            <DragOverlay dropAnimation={null}>
              {draggedRow && (
                <div className="song-drag-ghost">
                  <span className="truncate">
                    {draggedCount > 1
                      ? `${draggedCount} songs`
                      : draggedRow.track.title}
                  </span>
                </div>
              )}
            </DragOverlay>,
            document.body,
          )}
        </DndContext>
      ) : (
        grid
      )}

      {/* Always takes the same space, so the bar never moves or hides rows. */}
      <div className="song-selection-dock">
        {selectedRows.length > 1 && (
          <div
            className="song-selection-toolbar"
            role="toolbar"
            aria-label="Bulk actions for selected songs"
            onKeyDown={(event) => {
              if (handleClearKey(event)) focusCurrentRow();
            }}
          >
            <span className="song-selection-count">
              {selectedRows.length} selected
            </span>
            <button
              type="button"
              className="btn btn-ghost"
              onClick={() => handleAddManyToQueue(selectedRows)}
            >
              <ListPlus size={14} /> Add to Queue
            </button>
            <button
              type="button"
              className="btn btn-ghost"
              onClick={() =>
                setTracksForPlaylist(selectedRows.map(({ track }) => track))
              }
            >
              <ListMusic size={14} /> Add to Playlist
            </button>
            <button
              type="button"
              className="btn btn-ghost song-selection-clear"
              onClick={() => {
                setSelection(EMPTY_SELECTION);
                focusCurrentRow();
              }}
              aria-label="Clear selected songs"
            >
              <X size={14} />
            </button>
          </div>
        )}
      </div>
      {/* Mounted before it has text so screen readers announce changes. */}
      <div role="status" className="song-table-status">
        {selectedRows.length > 1 && (
          <span>{selectedRows.length} songs selected</span>
        )}
        {moveStatus && <span> {moveStatus}</span>}
      </div>

      {contextMenu && (
        <ContextMenu
          x={contextMenu.x}
          y={contextMenu.y}
          items={
            contextMenu.rows.length > 1
              ? getMultiContextMenuItems(contextMenu.rows)
              : getContextMenuItems(contextMenu.rows[0])
          }
          onClose={() => setContextMenu(null)}
          returnFocusTo={contextMenu.returnFocusTo}
        />
      )}

      {tracksForPlaylist && (
        <AddToPlaylistModal
          tracks={tracksForPlaylist}
          onClose={() => setTracksForPlaylist(null)}
        />
      )}

      {metadataTrack && (
        <TrackMetadataModal
          track={metadataTrack}
          onClose={() => setMetadataTrack(null)}
        />
      )}
    </div>
  );
}
