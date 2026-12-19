import { useVirtualizer, type VirtualItem } from "@tanstack/react-virtual";
import {
  ArrowUpToLine,
  Disc,
  FolderOpen,
  Info,
  ListMusic,
  ListPlus,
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
import { useUiStore } from "../../app/state/uiStore";
import type { PlaylistEntry } from "../../infrastructure/ipc/tauri";
import {
  addToQueue,
  addToQueueNext,
  addTracksToQueue,
  playTrack,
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
import { revealTrackWithFeedback } from "./revealTrack";
import {
  getSelectedTracksInVisibleOrder,
  getSongRowKeyAction,
  type SelectionModifiers,
  updateSongSelection,
} from "./songSelection";
import {
  createTrackComparator,
  cycleSort,
  type SortDirection,
  type TrackSortField,
} from "./sortTracks";
import TrackMetadataModal from "./TrackMetadataModal";
import "./SongTable.css";

function isInteractiveSongRowTarget(target: EventTarget): boolean {
  return (
    target instanceof Element &&
    target.closest(
      'button, input, select, textarea, a[href], [role="button"], [role="checkbox"], [contenteditable="true"]',
    ) !== null
  );
}

type SongTableProps = (
  | { tracks: readonly Track[]; playlistRows?: never }
  | {
      playlistRows: readonly Pick<PlaylistEntry, "id" | "track">[];
      tracks?: never;
    }
) & {
  defaultSort?: { field: TrackSortField; direction: SortDirection } | null;
  isLibraryEmpty?: boolean;
  hideAlbumColumn?: boolean;
  hideArtwork?: boolean;
  compact?: boolean;
  scrollRef?: React.RefObject<HTMLElement | null>;
};

interface SongRowProps {
  track: Track;
  isCurrent: boolean;
  isPlaying: boolean;
  virtualRow: VirtualItem;
  totalTracks: number;
  scrollMargin: number;
  hideAlbumColumn?: boolean;
  hideArtwork?: boolean;
  loadArtworkPaused?: boolean;
  onPlay: (track: Track) => void;
  onContextMenu: (track: Track, anchor: ContextMenuAnchor) => void;
  onSelect: (
    index: number,
    checked: boolean,
    modifiers: SelectionModifiers,
  ) => void;
  onMoveFocus: (index: number) => void;
  onFocusRow: (index: number) => void;
  onBlurRow: (relatedTarget: EventTarget | null) => void;
  selected: boolean;
  focused: boolean;
  onAlbumClick?: (track: Track) => void;
  onArtistClick?: (track: Track) => void;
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
    totalTracks,
    scrollMargin,
    hideAlbumColumn,
    hideArtwork,
    loadArtworkPaused,
    onPlay,
    onContextMenu,
    onSelect,
    onMoveFocus,
    onFocusRow,
    onBlurRow,
    selected,
    focused,
    onAlbumClick,
    onArtistClick,
  }: SongRowProps) => {
    const { artworkUrl } = useArtwork(!hideArtwork ? track.id : null, {
      paused: loadArtworkPaused,
      size: 128,
    });

    return (
      <li
        className={`song-row ${isCurrent ? "active" : ""}${selected ? " selected" : ""}`}
        style={{
          position: "absolute",
          top: 0,
          left: 0,
          width: "100%",
          height: `${virtualRow.size}px`,
          transform: `translateY(${virtualRow.start - scrollMargin}px)`,
        }}
        data-song-index={virtualRow.index}
        aria-posinset={virtualRow.index + 1}
        aria-setsize={totalTracks}
        tabIndex={focused ? 0 : -1}
        onFocus={() => onFocusRow(virtualRow.index)}
        onBlur={(event) => onBlurRow(event.relatedTarget)}
        onKeyDown={(event) => {
          if (event.target === event.currentTarget) {
            const anchor = getKeyboardContextMenuAnchor(event);
            if (anchor) {
              onContextMenu(track, anchor);
              return;
            }
          }
          const action = getSongRowKeyAction(
            event.key,
            event.target === event.currentTarget,
            virtualRow.index,
            selected,
            {
              shiftKey: event.shiftKey,
              ctrlKey: event.ctrlKey,
              metaKey: event.metaKey,
              altKey: event.altKey,
            },
          );
          if (!action) return;
          event.preventDefault();
          if (action.type === "move-focus") onMoveFocus(action.index);
          if (action.type === "play") onPlay(track);
          if (action.type === "select") {
            onSelect(virtualRow.index, action.checked, action.modifiers);
          }
        }}
        onDoubleClick={(event) => {
          if (isInteractiveSongRowTarget(event.target)) return;
          onPlay(track);
        }}
        onContextMenu={(event) => {
          event.preventDefault();
          onContextMenu(track, {
            x: event.clientX,
            y: event.clientY,
            returnFocusTo: event.currentTarget,
          });
        }}
      >
        <div className="col-play">
          <span className="track-number">
            {track.track_number || virtualRow.index + 1}
          </span>
          <button
            type="button"
            className="row-play-btn"
            onClick={() => onPlay(track)}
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
        <div className="col-title truncate" title={track.title}>
          <input
            type="checkbox"
            className="song-select-checkbox"
            checked={selected}
            aria-label={`Select ${track.title}`}
            onChange={(event) => {
              const nativeEvent = event.nativeEvent as MouseEvent;
              onSelect(virtualRow.index, event.currentTarget.checked, {
                shiftKey: nativeEvent.shiftKey,
                ctrlKey: nativeEvent.ctrlKey,
                metaKey: nativeEvent.metaKey,
                altKey: nativeEvent.altKey,
              });
            }}
            onKeyDown={(event) => {
              if (event.key === " " && event.shiftKey) {
                event.preventDefault();
                onSelect(virtualRow.index, true, {
                  shiftKey: true,
                  ctrlKey: event.ctrlKey,
                  metaKey: event.metaKey,
                  altKey: event.altKey,
                });
              }
            }}
          />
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
        <button
          type="button"
          className="col-artist truncate clickable song-row-navigation"
          title={track.artist}
          aria-label={`Go to artist ${track.artist}`}
          onClick={(e) => {
            if (onArtistClick) {
              e.stopPropagation();
              onArtistClick(track);
            }
          }}
        >
          {track.artist}
        </button>
        {!hideAlbumColumn && (
          <button
            type="button"
            className="col-album truncate clickable song-row-navigation"
            title={track.album}
            aria-label={`Go to album ${track.album}`}
            onClick={(e) => {
              if (onAlbumClick) {
                e.stopPropagation();
                onAlbumClick(track);
              }
            }}
          >
            {track.album}
          </button>
        )}
        <div className="col-time">{formatTime(track.duration_secs)}</div>
        <div className="col-added" title={track.date_added}>
          {formatDateAdded(track.date_added)}
        </div>
      </li>
    );
  },
);

export default function SongTable({
  tracks,
  playlistRows,
  defaultSort = null,
  isLibraryEmpty = false,
  hideAlbumColumn,
  hideArtwork,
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
  const parentRef = useRef<HTMLDivElement>(null);

  const [contextMenu, setContextMenu] = useState<
    (ContextMenuAnchor & { track: Track }) | null
  >(null);
  const [selectedRowIds, setSelectedRowIds] = useState<Set<string>>(
    () => new Set(),
  );
  const [selectionAnchorId, setSelectionAnchorId] = useState<string | null>(
    null,
  );
  const [focusedRowIndex, setFocusedRowIndex] = useState(0);
  const pendingFocusIndexRef = useRef<number | null>(null);
  const pendingSelectionLayoutRef = useRef<{
    rowIndex: number;
    rowTop: number;
    viewport: HTMLElement;
  } | null>(null);
  const focusedRowIdRef = useRef<string | null>(
    playlistRows?.[0]?.id ?? tracks?.[0]?.id ?? null,
  );
  const songRowHadFocusRef = useRef(false);
  const [tracksForPlaylist, setTracksForPlaylist] = useState<Track[] | null>(
    null,
  );
  const [metadataTrack, setMetadataTrack] = useState<Track | null>(null);
  const [sortConfig, setSortConfig] = useState<{
    field: TrackSortField;
    direction: SortDirection;
  } | null>(defaultSort);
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
  useLayoutEffect(() => {
    if (!scrollRef?.current || !parentRef.current) return;
    const update = () => {
      const listTop = parentRef.current!.getBoundingClientRect().top;
      const scrollTop = scrollRef!.current!.getBoundingClientRect().top;
      setScrollMargin(listTop - scrollTop + scrollRef!.current!.scrollTop);
    };
    update();
    const observer = new ResizeObserver(update);
    observer.observe(parentRef.current);
    return () => observer.disconnect();
  }, [scrollRef]);

  const rowVirtualizer = useVirtualizer({
    count: visibleRows.length,
    getItemKey,
    getScrollElement: () => (scrollRef ? scrollRef.current : parentRef.current),
    estimateSize: () => (compact ? 36 : 48),
    overscan: 6,
    scrollMargin: scrollRef ? scrollMargin : 0,
  });
  const virtualItems = rowVirtualizer.getVirtualItems();
  const loadArtworkPaused = !!rowVirtualizer.isScrolling;

  useLayoutEffect(() => {
    const visibleIds = new Set(visibleRows.map((row) => row.id));
    setSelectedRowIds((current) => {
      const next = new Set([...current].filter((id) => visibleIds.has(id)));
      return next.size === current.size ? current : next;
    });
    setSelectionAnchorId((current) =>
      current && visibleIds.has(current) ? current : null,
    );
    if (visibleRows.length === 0) {
      focusedRowIdRef.current = null;
      pendingFocusIndexRef.current = null;
      setFocusedRowIndex(0);
      songRowHadFocusRef.current = false;
      return;
    }
    const preservedIndex = visibleRows.findIndex(
      (row) => row.id === focusedRowIdRef.current,
    );
    const nextIndex = Math.max(0, preservedIndex);
    focusedRowIdRef.current = visibleRows[nextIndex].id;
    setFocusedRowIndex(nextIndex);
    pendingFocusIndexRef.current = songRowHadFocusRef.current
      ? nextIndex
      : null;
    rowVirtualizer.scrollToIndex(nextIndex, { align: "center" });
  }, [visibleRows, rowVirtualizer.scrollToIndex]);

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
      if (focusWasInSongList && !activeRowIsVisible) fallback.row.focus();
    }
  }, [
    focusedRowIndex,
    virtualItems,
    visibleRows,
    scrollRef,
    rowVirtualizer.scrollToIndex,
  ]);
  const selectedTracks = useMemo(
    () =>
      getSelectedTracksInVisibleOrder(visibleRows, selectedRowIds).map(
        ({ track }) => track,
      ),
    [visibleRows, selectedRowIds],
  );

  const captureSelectionLayout = useCallback(
    (rowIndex: number) => {
      const row = parentRef.current?.querySelector<HTMLElement>(
        `[data-song-index="${rowIndex}"]`,
      );
      const viewport = scrollRef?.current ?? parentRef.current;
      if (row && viewport) {
        pendingSelectionLayoutRef.current = {
          rowIndex,
          rowTop: row.getBoundingClientRect().top,
          viewport,
        };
      }
    },
    [scrollRef],
  );

  useLayoutEffect(() => {
    const pending = pendingSelectionLayoutRef.current;
    if (!pending) return;
    pendingSelectionLayoutRef.current = null;
    const row = parentRef.current?.querySelector<HTMLElement>(
      `[data-song-index="${pending.rowIndex}"]`,
    );
    if (!row || !pending.viewport.isConnected) return;
    const shift = row.getBoundingClientRect().top - pending.rowTop;
    if (shift !== 0) pending.viewport.scrollTop += shift;
  }, [selectedRowIds]);

  // Row callbacks stay referentially stable so memo(SongRow) can skip
  // unchanged rows; they read the latest render's state through this ref.
  const rowStateRef = useRef({
    visibleRows,
    selectedRowIds,
    selectionAnchorId,
    rowVirtualizer,
  });
  rowStateRef.current = {
    visibleRows,
    selectedRowIds,
    selectionAnchorId,
    rowVirtualizer,
  };

  const handlePlay = useCallback(
    (track: Track) =>
      runActionWithFeedback(() => playTrack(track.id), {
        failureMessage: `Couldn't play "${track.title}".`,
      }),
    [],
  );

  const handleSelect = useCallback(
    (index: number, checked: boolean, modifiers: SelectionModifiers) => {
      const {
        visibleRows: rows,
        selectedRowIds: selected,
        selectionAnchorId: anchorId,
      } = rowStateRef.current;
      const rowId = rows[index].id;
      const selection = updateSongSelection(
        selected,
        rows,
        rowId,
        checked,
        anchorId,
        modifiers,
      );
      if ((selected.size === 0) !== (selection.selectedIds.size === 0)) {
        captureSelectionLayout(index);
      }
      setSelectedRowIds(selection.selectedIds);
      setSelectionAnchorId(selection.anchorTrackId);
      setFocusedRowIndex(index);
      focusedRowIdRef.current = rowId;
    },
    [captureSelectionLayout],
  );

  const handleMoveFocus = useCallback((index: number) => {
    const { visibleRows: rows, rowVirtualizer: virtualizer } =
      rowStateRef.current;
    if (index < 0 || index >= rows.length) return;
    pendingFocusIndexRef.current = index;
    setFocusedRowIndex(index);
    focusedRowIdRef.current = rows[index].id;
    virtualizer.scrollToIndex(index, { align: "auto" });
  }, []);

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

  const handleBulkAddToQueue = () => {
    if (selectedTracks.length === 0) return;
    return runActionWithFeedback(
      () => addTracksToQueue(selectedTracks.map((track) => track.id)),
      {
        failureMessage: "Couldn't add the selected songs to the queue.",
        successMessage: `Added ${selectedTracks.length} songs to queue`,
      },
    );
  };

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
    (track: Track, anchor: ContextMenuAnchor) => {
      setContextMenu({ ...anchor, track });
    },
    [],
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

  const getContextMenuItems = (track: Track): ContextMenuItem[] => [
    {
      label: "Play",
      icon: <Play size={14} />,
      onClick: () => handlePlay(track),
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
  ];

  const toggleSort = (field: TrackSortField) => {
    setSortConfig((current) => cycleSort(current, field));
  };

  const sortButton = (field: TrackSortField, label: string) => {
    const active = sortConfig?.field === field;
    const direction = active && sortConfig ? sortConfig.direction : "asc";
    return (
      <button
        type="button"
        className="song-sort-button"
        aria-label={`Sort by ${label}, ${direction === "asc" ? "ascending" : "descending"}`}
        aria-pressed={active}
        onClick={() => toggleSort(field)}
      >
        {label}
        {active && (
          <span aria-hidden="true">{direction === "asc" ? "↑" : "↓"}</span>
        )}
      </button>
    );
  };

  if (visibleRows.length === 0) {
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

  return (
    <div
      className={`song-table-container${compact ? " song-table-container--compact" : ""}`}
      ref={parentRef}
    >
      <div className="song-table-header">
        <div className="col-play">#</div>
        <div className="col-title">{sortButton("title", "Title")}</div>
        <div className="col-artist">{sortButton("artist", "Artist")}</div>
        {!hideAlbumColumn && (
          <div className="col-album">{sortButton("album", "Album")}</div>
        )}
        <div className="col-time">{sortButton("duration", "Duration")}</div>
        <div className="col-added">
          {sortButton("date_added", "Date Added")}
        </div>
      </div>
      {selectedTracks.length > 0 && (
        <div
          className="song-selection-toolbar"
          role="toolbar"
          aria-label="Bulk actions for selected songs"
        >
          <span className="song-selection-count" aria-live="polite">
            {selectedTracks.length} selected
          </span>
          <button
            type="button"
            className="btn btn-ghost"
            onClick={handleBulkAddToQueue}
          >
            <ListPlus size={14} /> Add to Queue
          </button>
          <button
            type="button"
            className="btn btn-ghost"
            onClick={() => setTracksForPlaylist(selectedTracks)}
          >
            <ListMusic size={14} /> Add to Playlist
          </button>
          <button
            type="button"
            className="btn btn-ghost song-selection-clear"
            onClick={() => {
              pendingFocusIndexRef.current = focusedRowIndex;
              captureSelectionLayout(focusedRowIndex);
              setSelectedRowIds(new Set());
              setSelectionAnchorId(null);
            }}
            aria-label="Clear selected songs"
          >
            <X size={14} />
          </button>
        </div>
      )}

      <ul
        className="song-table-body"
        // biome-ignore lint/a11y/noRedundantRoles: CSS-reset lists may lose VoiceOver semantics
        role="list"
        aria-label="Songs"
        style={{ height: `${rowVirtualizer.getTotalSize()}px` }}
      >
        {rowVirtualizer.getVirtualItems().map((virtualRow) => {
          const { id, track } = visibleRows[virtualRow.index];
          const isCurrent = currentTrack?.id === track.id;

          return (
            <SongRow
              key={id}
              track={track}
              isCurrent={isCurrent}
              isPlaying={isPlaying}
              virtualRow={virtualRow}
              totalTracks={visibleRows.length}
              scrollMargin={scrollMargin}
              hideAlbumColumn={hideAlbumColumn}
              hideArtwork={hideArtwork}
              loadArtworkPaused={loadArtworkPaused}
              onPlay={handlePlay}
              onContextMenu={handleContextMenu}
              onSelect={handleSelect}
              onMoveFocus={handleMoveFocus}
              onFocusRow={handleFocusRow}
              onBlurRow={handleBlurRow}
              selected={selectedRowIds.has(id)}
              focused={focusedRowIndex === virtualRow.index}
              onAlbumClick={handleAlbumClick}
              onArtistClick={handleArtistClick}
            />
          );
        })}
      </ul>

      {contextMenu && (
        <ContextMenu
          x={contextMenu.x}
          y={contextMenu.y}
          items={getContextMenuItems(contextMenu.track)}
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
