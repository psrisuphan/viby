import { useVirtualizer } from "@tanstack/react-virtual";
import { Mic2 } from "lucide-react";
import {
  type RefObject,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useUiStore } from "../../app/state/uiStore";
import { useArtwork } from "../../shared/hooks/useArtwork";
import type { Artist } from "../../shared/types";
import AddMusicFolderButton from "./AddMusicFolderButton";
import { useLibraryStore } from "./libraryStore";
import { useListScrollMemory } from "./useListScrollMemory";
import "./ArtistList.css";

interface ArtistListProps {
  artists: Artist[];
  scrollRef?: RefObject<HTMLElement | null>;
}

function ArtistRow({
  artist,
  artworkTrackId,
  onClick,
  loadArtworkPaused,
}: {
  artist: Artist;
  artworkTrackId: string | null;
  onClick: () => void;
  loadArtworkPaused?: boolean;
}) {
  const { artworkUrl } = useArtwork(artworkTrackId, {
    paused: loadArtworkPaused,
    size: 128,
  });

  return (
    <button
      type="button"
      className="artist-row"
      onClick={onClick}
      aria-label={`Open artist ${artist.name}`}
    >
      <span className="artist-avatar">
        {artworkUrl ? (
          <img src={artworkUrl} alt={artist.name} className="artist-list-img" />
        ) : (
          <Mic2 size={24} className="text-tertiary" />
        )}
      </span>
      <span className="artist-info">
        <span className="artist-name">{artist.name}</span>
        <span className="artist-stats">
          {artist.album_count} {artist.album_count === 1 ? "album" : "albums"} •{" "}
          {artist.track_count} {artist.track_count === 1 ? "song" : "songs"}
        </span>
      </span>
    </button>
  );
}

// Row height: 56px avatar + 12px padding top + 12px padding bottom + 1px border = 81px
const ITEM_HEIGHT = 81;

export default function ArtistList({ artists, scrollRef }: ArtistListProps) {
  const setSelectedArtist = useUiStore((s) => s.setSelectedArtist);
  const albums = useLibraryStore((s) => s.albums);
  const isLibraryEmpty = useLibraryStore(
    (s) => s.isLoaded && s.tracks.length === 0,
  );
  const listRef = useRef<HTMLDivElement>(null);
  // The empty state has no list, so measure once there are artists.
  const isEmpty = artists.length === 0;
  const [scrollMargin, setScrollMargin] = useState(0);

  const artistArtworkByName = useMemo(() => {
    const best = new Map<string, { year: number; artworkTrackId: string }>();
    for (const album of albums) {
      if (!album.artwork_track_id) continue;
      const year = album.year ?? 0;
      const current = best.get(album.artist);
      if (!current || year > current.year) {
        best.set(album.artist, {
          year,
          artworkTrackId: album.artwork_track_id,
        });
      }
    }
    return best;
  }, [albums]);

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
    count: artists.length,
    getScrollElement: () => scrollRef?.current ?? listRef.current,
    estimateSize: () => ITEM_HEIGHT,
    overscan: 5,
    scrollMargin: scrollRef ? scrollMargin : 0,
  });

  useListScrollMemory({
    list: "artists",
    scrollRef,
    getContents: () => artists.map(({ name }) => name).join("\n"),
    rowHeight: ITEM_HEIGHT,
    isReady: artists.length > 0,
  });

  if (artists.length === 0) {
    return (
      <div className="empty-state">
        <p>No artists found in your library.</p>
        {isLibraryEmpty && <AddMusicFolderButton />}
      </div>
    );
  }

  return (
    <div
      className="artist-list"
      ref={listRef}
      style={{
        position: "relative",
        height: `${rowVirtualizer.getTotalSize()}px`,
      }}
    >
      {rowVirtualizer.getVirtualItems().map((virtualRow) => {
        const artist = artists[virtualRow.index];
        return (
          <div
            key={`${artist.name}-${virtualRow.index}`}
            style={{
              position: "absolute",
              top: 0,
              left: 0,
              width: "100%",
              height: `${virtualRow.size}px`,
              transform: `translateY(${virtualRow.start - (scrollRef ? scrollMargin : 0)}px)`,
            }}
          >
            <ArtistRow
              artist={artist}
              artworkTrackId={
                artistArtworkByName.get(artist.name)?.artworkTrackId ?? null
              }
              loadArtworkPaused={rowVirtualizer.isScrolling}
              onClick={() => setSelectedArtist(artist)}
            />
          </div>
        );
      })}
    </div>
  );
}
