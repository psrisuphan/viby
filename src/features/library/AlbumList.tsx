import { useVirtualizer } from "@tanstack/react-virtual";
import { ArrowUpToLine, Disc, Info, ListPlus, Play } from "lucide-react";
import { type RefObject, useLayoutEffect, useRef, useState } from "react";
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
import { useArtwork } from "../../shared/hooks/useArtwork";
import type { Album } from "../../shared/types";
import { runActionWithFeedback } from "../../shared/utils/actionFeedback";
import AddMusicFolderButton from "./AddMusicFolderButton";
import AlbumInfoModal from "./AlbumInfoModal";
import { useLibraryStore } from "./libraryStore";
import { useListScrollMemory } from "./useListScrollMemory";
import "./AlbumList.css";

interface AlbumListProps {
  albums: Album[];
  scrollRef?: RefObject<HTMLElement | null>;
}

function AlbumRow({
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
    size: 128,
  });
  const [contextMenu, setContextMenu] = useState<{
    x: number;
    y: number;
  } | null>(null);
  const [showInfo, setShowInfo] = useState(false);

  const handlePlayAlbum = () =>
    runActionWithFeedback(
      async () => {
        await playAlbum(album.name, album.artist, false);
      },
      { failureMessage: `Couldn't play album "${album.name}".` },
    );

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
      label: "Play",
      icon: <Play size={14} />,
      onClick: handlePlayAlbum,
    },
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
        className="album-list-row group"
        onContextMenu={(e) => {
          e.preventDefault();
          setContextMenu({ x: e.clientX, y: e.clientY });
        }}
      >
        <div className="album-list-art-container">
          <button
            type="button"
            className="album-list-open-control"
            aria-label={`Open album ${album.name}`}
            onClick={onClick}
          >
            {artworkUrl ? (
              <img src={artworkUrl} alt="" className="album-list-art" />
            ) : (
              <span className="album-list-art-placeholder">
                <Disc
                  size={28}
                  className={`text-tertiary ${!isLoading ? "group-hover:scale-110 transition-transform duration-300" : "animate-pulse"}`}
                />
              </span>
            )}
          </button>
          <button
            type="button"
            className="album-list-play-btn"
            onClick={() => void handlePlayAlbum()}
            title="Play album"
            aria-label={`Play album ${album.name}`}
          >
            <Play size={16} fill="currentColor" />
          </button>
        </div>
        <div className="album-list-info">
          <button
            type="button"
            className="album-list-title album-list-title-action truncate"
            title={album.name}
            aria-label={`Open album ${album.name}`}
            onClick={onClick}
          >
            {album.name}
          </button>
          <button
            type="button"
            className="album-list-artist truncate"
            title={album.artist}
            onClick={() => onArtistClick?.(album.artist)}
          >
            {album.artist}
          </button>
          <p className="album-list-meta">
            {album.year ?? "Unknown year"}{" "}
            <span className="album-list-meta-separator">•</span>{" "}
            {album.track_count.toLocaleString()} songs
          </p>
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

const ROW_HEIGHT = 96;

export default function AlbumList({ albums, scrollRef }: AlbumListProps) {
  const setSelectedAlbum = useUiStore((s) => s.setSelectedAlbum);
  const setSelectedArtist = useUiStore((s) => s.setSelectedArtist);
  const artists = useLibraryStore((s) => s.artists);
  const isLibraryEmpty = useLibraryStore(
    (s) => s.isLoaded && s.tracks.length === 0,
  );
  const listRef = useRef<HTMLDivElement>(null);
  // The empty state has no list, so measure once there are albums.
  const isEmpty = albums.length === 0;
  const [scrollMargin, setScrollMargin] = useState(0);

  const handleArtistClick = (artistName: string) => {
    const artist = artists.find((candidate) => candidate.name === artistName);
    if (artist) setSelectedArtist(artist);
  };

  useLayoutEffect(() => {
    if (isEmpty || !scrollRef?.current || !listRef.current) return;
    const update = () => {
      const listTop = listRef.current!.getBoundingClientRect().top;
      const scrollTop = scrollRef!.current!.getBoundingClientRect().top;
      setScrollMargin(listTop - scrollTop + scrollRef!.current!.scrollTop);
    };
    update();
    const observer = new ResizeObserver(update);
    observer.observe(listRef.current);
    return () => observer.disconnect();
  }, [scrollRef, isEmpty]);

  const rowVirtualizer = useVirtualizer({
    initialOffset: 0,
    count: albums.length,
    getScrollElement: () => scrollRef?.current ?? listRef.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 4,
    scrollMargin: scrollRef ? scrollMargin : 0,
  });

  useListScrollMemory({
    list: "albums-list",
    scrollRef,
    getContents: () =>
      albums.map(({ name, artist }) => `${artist}\u0000${name}`).join("\n"),
    rowHeight: ROW_HEIGHT,
    isReady: albums.length > 0,
  });

  if (albums.length === 0) {
    return (
      <div className="empty-state">
        <p>No albums found in your library.</p>
        {isLibraryEmpty && <AddMusicFolderButton />}
      </div>
    );
  }

  return (
    <div
      className="album-list"
      ref={listRef}
      style={{
        position: "relative",
        height: `${rowVirtualizer.getTotalSize()}px`,
      }}
    >
      {rowVirtualizer.getVirtualItems().map((virtualRow) => {
        const album = albums[virtualRow.index];
        return (
          <div
            key={`${album.name}-${album.artist}-${virtualRow.index}`}
            style={{
              position: "absolute",
              top: 0,
              left: 0,
              width: "100%",
              height: `${virtualRow.size}px`,
              transform: `translateY(${virtualRow.start - scrollMargin}px)`,
            }}
          >
            <AlbumRow
              album={album}
              loadArtworkPaused={rowVirtualizer.isScrolling}
              onClick={() => setSelectedAlbum(album)}
              onArtistClick={handleArtistClick}
            />
          </div>
        );
      })}
    </div>
  );
}
