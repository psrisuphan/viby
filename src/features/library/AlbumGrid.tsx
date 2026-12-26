import { useVirtualizer } from "@tanstack/react-virtual";
import { ArrowUpToLine, Disc, Info, ListPlus } from "lucide-react";
import {
  type RefObject,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useUiStore } from "../../app/state/uiStore";
import {
  addTracksToQueue,
  addTracksToQueueNext,
  getAlbumTracks,
  playAlbum,
} from "../../infrastructure/ipc/tauri";
import ContextMenu, {
  type ContextMenuItem,
} from "../../shared/components/ContextMenu";
import ScrollArea from "../../shared/components/ScrollArea";
import { useArtwork } from "../../shared/hooks/useArtwork";
import type { Album } from "../../shared/types";
import { runActionWithFeedback } from "../../shared/utils/actionFeedback";
import AddMusicFolderButton from "./AddMusicFolderButton";
import AlbumInfoModal from "./AlbumInfoModal";
import { useLibraryStore } from "./libraryStore";
import { useListScrollMemory } from "./useListScrollMemory";
import "./AlbumGrid.css";

interface AlbumGridProps {
  albums: Album[];
  horizontal?: boolean;
  scrollRef?: RefObject<HTMLElement | null>;
}

function AlbumCard({
  album,
  onClick,
  onArtistClick,
  loadArtworkPaused,
}: {
  album: Album;
  onClick?: () => void;
  onArtistClick?: (artistName: string) => void;
  loadArtworkPaused?: boolean;
}) {
  const { artworkUrl, isLoading } = useArtwork(album.artwork_track_id, {
    paused: loadArtworkPaused,
  });
  const [contextMenu, setContextMenu] = useState<{
    x: number;
    y: number;
  } | null>(null);
  const [showInfo, setShowInfo] = useState(false);

  const handlePlayAlbum = (e: React.MouseEvent) => {
    e.stopPropagation();
    return runActionWithFeedback(
      async () => {
        await playAlbum(album.name, album.artist, false);
      },
      { failureMessage: `Couldn't play album "${album.name}".` },
    );
  };

  const handleAddToQueue = () =>
    runActionWithFeedback(
      async () => {
        const albumTracks = await getAlbumTracks(album.name, album.artist);
        if (albumTracks.length === 0) return 0;
        await addTracksToQueue(albumTracks.map(({ id }) => id));
        return albumTracks.length;
      },
      {
        failureMessage: `Couldn't add album "${album.name}" to the queue.`,
        successMessage: (count) =>
          count > 0
            ? `Added ${count} track${count !== 1 ? "s" : ""} to queue`
            : "",
      },
    );

  const handlePlayNext = () =>
    runActionWithFeedback(
      async () => {
        const albumTracks = await getAlbumTracks(album.name, album.artist);
        if (albumTracks.length === 0) return 0;
        await addTracksToQueueNext(albumTracks.map(({ id }) => id));
        return albumTracks.length;
      },
      {
        failureMessage: `Couldn't queue album "${album.name}" next.`,
        successMessage: (count) =>
          count > 0
            ? `Queued ${count} track${count !== 1 ? "s" : ""} to play next`
            : "",
      },
    );

  const contextMenuItems: ContextMenuItem[] = [
    {
      label: "Add to Queue",
      icon: <ListPlus size={14} />,
      onClick: handleAddToQueue,
    },
    {
      label: "Play Next",
      icon: <ArrowUpToLine size={14} />,
      onClick: handlePlayNext,
    },
    {
      label: "Album Info",
      icon: <Info size={14} />,
      onClick: () => setShowInfo(true),
    },
  ];

  return (
    <>
      <div
        className="album-card group"
        onContextMenu={(e) => {
          e.preventDefault();
          setContextMenu({ x: e.clientX, y: e.clientY });
        }}
      >
        <div className="album-art-container">
          <button
            type="button"
            className="album-open-control"
            aria-label={`Open album ${album.name}`}
            onClick={onClick}
          >
            {artworkUrl ? (
              <img src={artworkUrl} alt="" className="album-art-image" />
            ) : (
              <span className="album-art-placeholder">
                <Disc
                  size={48}
                  className={`text-tertiary ${!isLoading ? "group-hover:scale-110 transition-transform duration-300" : "animate-pulse"}`}
                />
              </span>
            )}
          </button>
          <div className="album-hover-overlay">
            <button
              type="button"
              className="play-album-btn"
              onClick={handlePlayAlbum}
              aria-label={`Play album ${album.name}`}
            >
              <svg
                viewBox="0 0 24 24"
                fill="currentColor"
                width="24"
                height="24"
              >
                <path d="M8 5v14l11-7z" />
              </svg>
            </button>
          </div>
        </div>
        <div className="album-info">
          <button
            type="button"
            className="album-title album-title-action truncate"
            title={album.name}
            aria-label={`Open album ${album.name}`}
            onClick={onClick}
          >
            {album.name}
          </button>
          <button
            type="button"
            className="album-artist truncate"
            title={album.artist}
            onClick={(e) => {
              e.stopPropagation();
              onArtistClick?.(album.artist);
            }}
          >
            {album.artist}
          </button>
        </div>
      </div>
      {contextMenu && (
        <ContextMenu
          x={contextMenu.x}
          y={contextMenu.y}
          items={contextMenuItems}
          onClose={() => setContextMenu(null)}
        />
      )}
      {showInfo && (
        <AlbumInfoModal album={album} onClose={() => setShowInfo(false)} />
      )}
    </>
  );
}

// Minimum card width matches CSS minmax(170px, 1fr); gap is var(--space-lg) = 16px
const CARD_MIN_WIDTH = 170;
const GRID_GAP = 16;

function computeColumnCount(containerWidth: number): number {
  return Math.max(
    1,
    Math.floor((containerWidth + GRID_GAP) / (CARD_MIN_WIDTH + GRID_GAP)),
  );
}

function computeRowHeight(containerWidth: number, columnCount: number): number {
  const cardWidth =
    (containerWidth - (columnCount - 1) * GRID_GAP) / columnCount;
  // card padding (8 top + 8 bottom) + art (square) + gap (8) + info (~41px)
  return Math.round(8 + cardWidth + 8 + 41 + 8 + GRID_GAP);
}

function chunkArray<T>(arr: T[], size: number): T[][] {
  const rows: T[][] = [];
  for (let i = 0; i < arr.length; i += size) {
    rows.push(arr.slice(i, i + size));
  }
  return rows;
}

export default function AlbumGrid({
  albums,
  horizontal,
  scrollRef,
}: AlbumGridProps) {
  const setSelectedAlbum = useUiStore((s) => s.setSelectedAlbum);
  const setSelectedArtist = useUiStore((s) => s.setSelectedArtist);
  const artists = useLibraryStore((s) => s.artists);
  const isLibraryEmpty = useLibraryStore(
    (s) => s.isLoaded && s.tracks.length === 0,
  );
  const containerRef = useRef<HTMLDivElement>(null);
  // The empty state has no container, so measure once there are albums.
  const isEmpty = albums.length === 0;
  const [containerWidth, setContainerWidth] = useState(0);
  const [scrollMargin, setScrollMargin] = useState(0);

  // Measure container width for column count calculation, before the first
  // paint so a restored scroll position does not flash the top of the list.
  useLayoutEffect(() => {
    if (isEmpty || !containerRef.current) return;
    const observer = new ResizeObserver((entries) => {
      const width = entries[0]?.contentRect.width ?? 0;
      setContainerWidth(width);
    });
    observer.observe(containerRef.current);
    setContainerWidth(containerRef.current.getBoundingClientRect().width);
    return () => observer.disconnect();
  }, [isEmpty]);

  const columnCount =
    containerWidth > 0 ? computeColumnCount(containerWidth) : 4;
  const estimatedRowHeight =
    containerWidth > 0 ? computeRowHeight(containerWidth, columnCount) : 300;

  const rows = useMemo(
    () => chunkArray(albums, columnCount),
    [albums, columnCount],
  );

  const handleArtistClick = (artistName: string) => {
    const artist = artists.find((candidate) => candidate.name === artistName);
    if (artist) setSelectedArtist(artist);
  };

  useLayoutEffect(() => {
    if (isEmpty || !scrollRef?.current || !containerRef.current || horizontal)
      return;
    const update = () => {
      const listTop = containerRef.current!.getBoundingClientRect().top;
      const scrollTop = scrollRef!.current!.getBoundingClientRect().top;
      setScrollMargin(listTop - scrollTop + scrollRef!.current!.scrollTop);
    };
    update();
    const observer = new ResizeObserver(update);
    observer.observe(containerRef.current);
    return () => observer.disconnect();
  }, [scrollRef, horizontal, isEmpty]);

  const rowVirtualizer = useVirtualizer({
    initialOffset: 0,
    count: rows.length,
    getScrollElement: () =>
      horizontal ? null : (scrollRef?.current ?? containerRef.current),
    estimateSize: () => estimatedRowHeight,
    overscan: 3,
    scrollMargin: scrollRef && !horizontal ? scrollMargin : 0,
  });

  useListScrollMemory({
    list: "albums-grid",
    scrollRef: horizontal ? undefined : scrollRef,
    getContents: () =>
      albums.map(({ name, artist }) => `${artist}\u0000${name}`).join("\n"),
    rowHeight: rowVirtualizer.getTotalSize() / Math.max(1, rows.length),
    columnCount,
    isReady: containerWidth > 0 && rows.length > 0,
  });

  if (albums.length === 0) {
    return (
      <div className="empty-state">
        <p>No albums found in your library.</p>
        {isLibraryEmpty && <AddMusicFolderButton />}
      </div>
    );
  }

  // Horizontal mode: unchanged, no virtualization needed (small fixed list)
  if (horizontal) {
    return (
      <ScrollArea
        orientation="horizontal"
        controls
        className="album-grid-horizontal-wrapper"
        viewportClassName="album-grid horizontal"
      >
        {albums.map((album, idx) => (
          <AlbumCard
            key={`${album.name}-${album.artist}-${idx}`}
            album={album}
            onClick={() => setSelectedAlbum(album)}
            onArtistClick={handleArtistClick}
          />
        ))}
      </ScrollArea>
    );
  }

  // Vertical mode: virtualized rows
  const effectiveScrollMargin = scrollRef ? scrollMargin : 0;

  return (
    <div
      ref={containerRef}
      style={{
        position: "relative",
        height: `${rowVirtualizer.getTotalSize()}px`,
        padding: "8px 0",
      }}
    >
      {rowVirtualizer.getVirtualItems().map((virtualRow) => {
        const rowAlbums = rows[virtualRow.index];
        return (
          <div
            key={virtualRow.index}
            style={{
              position: "absolute",
              top: 0,
              left: 0,
              width: "100%",
              height: `${virtualRow.size}px`,
              transform: `translateY(${virtualRow.start - effectiveScrollMargin}px)`,
              display: "flex",
              gap: `${GRID_GAP}px`,
            }}
          >
            {rowAlbums.map((album, i) => {
              const globalIdx = virtualRow.index * columnCount + i;
              return (
                <div
                  key={`${album.name}-${album.artist}-${globalIdx}`}
                  style={{ flex: 1, minWidth: 0 }}
                >
                  <AlbumCard
                    album={album}
                    loadArtworkPaused={rowVirtualizer.isScrolling}
                    onClick={() => setSelectedAlbum(album)}
                    onArtistClick={handleArtistClick}
                  />
                </div>
              );
            })}
            {/* Fill empty slots in the last row so cards stay the same width */}
            {rowAlbums.length < columnCount &&
              Array.from({ length: columnCount - rowAlbums.length }).map(
                (_, i) => (
                  <div key={`empty-${i}`} style={{ flex: 1, minWidth: 0 }} />
                ),
              )}
          </div>
        );
      })}
    </div>
  );
}
